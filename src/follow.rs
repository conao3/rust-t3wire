//! The streaming loop: write, flush, acknowledge, and resume after a lost connection.

use crate::client::{Client, Connection};
use crate::envelope::{Batch, Source};
use crate::error::{Error, Result};
use crate::output::{Writer, reader_gone};
use crate::policy::model::{Recovery, initial_backoff_ms, next_backoff_ms};
use crate::resume::model::{self as resume, Cursor};
use crate::server::{Capabilities, Failure};
use crate::socket::{Exit, Frame, PING_INTERVAL, Socket};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io;
use std::time::Duration;
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::time::{Interval, interval, sleep};

const READER_CHECK_INTERVAL: Duration = Duration::from_secs(1);

pub struct Options {
    pub source: Source,
    pub after_sequence: Option<u64>,
    pub reconnect: bool,
    pub max_events: Option<u64>,
}

/// Resolves when nobody wants more output: a termination signal, or a closed reader.
struct Shutdown {
    interrupt: Signal,
    terminate: Signal,
    hangup: Signal,
    check: Interval,
}

impl Shutdown {
    fn new() -> io::Result<Self> {
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
            hangup: signal(SignalKind::hangup())?,
            check: interval(READER_CHECK_INTERVAL),
        })
    }

    /// Cancel safe.
    async fn requested(&mut self) {
        loop {
            tokio::select! {
                _ = self.interrupt.recv() => return,
                _ = self.terminate.recv() => return,
                _ = self.hangup.recv() => return,
                _ = self.check.tick() => if reader_gone() { return },
            }
        }
    }
}

struct Follower<'a> {
    client: &'a mut Client,
    options: Options,
    writer: Writer,
    shutdown: Shutdown,
    cursor: Cursor,
    counted: u64,
    reconnected: bool,
    backoff: u64,
}

pub async fn follow(client: &mut Client, options: Options) -> Result<()> {
    let shutdown =
        Shutdown::new().map_err(|e| Error::internal(format!("cannot watch signals: {e}")))?;
    let cursor = resume::start(options.after_sequence);
    let mut follower = Follower {
        client,
        options,
        writer: Writer::spawn(),
        shutdown,
        cursor,
        counted: 0,
        reconnected: false,
        backoff: initial_backoff_ms(),
    };
    let error = match follower.run().await {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };
    if !matches!(error, Error::Usage(_) | Error::Internal(_)) {
        let mut batch = Batch::new(0, None);
        batch.line(&error.line());
        follower.writer.start(batch.bytes);
        tokio::select! {
            _ = follower.writer.flushed() => {}
            () = follower.shutdown.requested() => {}
        }
    }
    Err(error)
}

impl Follower<'_> {
    /// Returns `Ok` for a reached limit, the last output frame, a signal or a closed pipe.
    async fn run(&mut self) -> Result<()> {
        loop {
            let attempt = tokio::select! {
                attempt = self.client.connect() => attempt,
                () = self.shutdown.requested() => return Ok(()),
            };
            let failure = match attempt {
                Ok(connection) => match self.stream(connection).await? {
                    Ok(()) => return Ok(()),
                    Err(failure) => failure,
                },
                Err(failure) => failure,
            };
            if failure.recovery == Recovery::Permanent || !self.options.reconnect {
                return Err(failure.error);
            }
            eprintln!(
                "t3wire: {}; trying again in {} ms",
                failure.error, self.backoff
            );
            tokio::select! {
                () = sleep(Duration::from_millis(self.backoff)) => {}
                () = self.shutdown.requested() => return Ok(()),
            }
            self.backoff = next_backoff_ms(self.backoff);
            self.cursor = resume::reconnect(self.cursor.clone());
        }
    }

    /// Runs one connection. The outer error is one of this process, the inner one of the server.
    async fn stream(&mut self, connection: Connection) -> Result<std::result::Result<(), Failure>> {
        let Connection {
            endpoint,
            descriptor,
            mut socket,
        } = connection;
        let after = resume::resume_after(self.cursor.clone());
        let (method, payload) = subscription(&self.options.source, after, &descriptor.capabilities);
        self.client
            .debug(format_args!("calling {method} {payload}"));
        if let Err(failure) = socket.request(method, payload).await {
            return Ok(Err(failure));
        }
        let mut greeting = Batch::new(0, None);
        greeting.line(&self.options.source.connected(
            endpoint.display(),
            descriptor.server_version.as_deref(),
            after,
            self.reconnected,
        ));
        self.reconnected = true;
        self.writer.start(greeting.bytes);

        let mut writing = Some(Written::Greeting);
        let mut queue: VecDeque<Frame> = VecDeque::new();
        let mut lost: Option<Failure> = None;
        let mut ping = interval(PING_INTERVAL);
        let traffic = socket.traffic();
        loop {
            // Frames that arrived before a lost connection are still written.
            while writing.is_none() {
                match queue.pop_front() {
                    Some(Frame::Chunk(values)) => {
                        self.backoff = initial_backoff_ms();
                        let mut batch = Batch::new(self.counted, self.options.max_events);
                        for value in values {
                            self.cursor =
                                self.options
                                    .source
                                    .write(self.cursor.clone(), value, &mut batch);
                            if batch.complete {
                                break;
                            }
                        }
                        self.counted = batch.counted;
                        writing = Some(Written::Chunk {
                            last: batch.complete,
                        });
                        self.writer.start(batch.bytes);
                    }
                    Some(Frame::Exit(Exit::Success(_))) => {
                        if self.options.reconnect
                            && !matches!(self.options.source, Source::Output { .. })
                        {
                            return Ok(Err(Failure::retry(Error::target(
                                "the server ended the subscription",
                            ))));
                        }
                        return Ok(Ok(()));
                    }
                    Some(Frame::Exit(Exit::Failure(failure))) => return Ok(Err(failure)),
                    None => match lost.take() {
                        Some(failure) => return Ok(Err(failure)),
                        None => break,
                    },
                }
            }
            let open = lost.is_none();
            let sent = tokio::select! {
                result = self.writer.flushed(), if writing.is_some() => {
                    match result {
                        Ok(()) => {}
                        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {
                            socket.interrupt().await;
                            return Ok(Ok(()));
                        }
                        Err(e) => {
                            return Err(Error::internal(format!("cannot write standard output: {e}")));
                        }
                    }
                    match writing.take() {
                        Some(Written::Chunk { last }) => {
                            self.cursor = resume::flush(self.cursor.clone());
                            let sent = if open { socket.acknowledge().await } else { Ok(()) };
                            if last {
                                socket.interrupt().await;
                                return Ok(Ok(()));
                            }
                            sent
                        }
                        _ => Ok(()),
                    }
                }
                frames = socket.receive(), if open => frames.map(|frames| queue.extend(frames)),
                _ = ping.tick(), if open => socket.ping().await,
                () = Socket::idle(traffic.clone()), if open => {
                    Err(Failure::retry(Error::target("connection lost: the server went silent")))
                }
                () = self.shutdown.requested() => {
                    socket.interrupt().await;
                    return Ok(Ok(()));
                }
            };
            if let Err(failure) = sent {
                lost.get_or_insert(failure);
            }
        }
    }
}

/// The batch that the writer thread is working on.
enum Written {
    Greeting,
    Chunk { last: bool },
}

/// The subscription without any opt-in wire compression, so every item arrives whole.
fn subscription(
    source: &Source,
    after: Option<u64>,
    capabilities: &Capabilities,
) -> (&'static str, Value) {
    let (method, mut payload) = match source {
        Source::Shell {
            omit_idle_subagents,
            omit_older_settled,
        } => {
            let mut payload = json!({"requestCompletionMarker": true});
            if *omit_idle_subagents && capabilities.shell_thread_families {
                payload["omitIdleSubagents"] = true.into();
            }
            if *omit_older_settled && capabilities.shell_older_settled {
                payload["omitOlderSettled"] = true.into();
            }
            ("orchestration.subscribeShell", payload)
        }
        Source::Thread { thread_id, .. } => (
            "orchestration.subscribeThread",
            json!({"threadId": thread_id, "requestCompletionMarker": true}),
        ),
        Source::Output { thread_id, item_id } => {
            return (
                "orchestration.subscribeCommandOutput",
                json!({"threadId": thread_id, "itemId": item_id}),
            );
        }
    };
    if let Some(after) = after {
        payload["afterSequence"] = after.into();
    }
    (method, payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_omissions_need_the_capability() {
        let source = Source::Shell {
            omit_idle_subagents: true,
            omit_older_settled: true,
        };
        let old = subscription(&source, None, &Capabilities::default());
        assert_eq!(
            old,
            (
                "orchestration.subscribeShell",
                json!({"requestCompletionMarker": true})
            )
        );
        let new = Capabilities {
            shell_thread_families: true,
            shell_older_settled: true,
        };
        assert_eq!(
            subscription(&source, Some(5), &new).1,
            json!({"requestCompletionMarker": true, "omitIdleSubagents": true, "omitOlderSettled": true, "afterSequence": 5})
        );
    }
}
