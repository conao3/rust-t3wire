#![allow(dead_code)]
//! A T3 Code server on a local port, and a runner for the binary that isolates it from the host.

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::future::Future;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

/// The token that the server accepts unless `Setup::tokens` says otherwise.
pub const TOKEN: &str = "secret-token";

pub fn descriptor() -> Value {
    json!({"serverVersion": "0.1.17", "orchestrationProtocolVersion": 2,
        "capabilities": {"shellThreadFamilies": true, "shellOlderSettled": true, "wsAckWindow": 4}})
}

/// The server side of one accepted WebSocket.
pub struct Peer {
    stream: WebSocketStream<TcpStream>,
    log: Arc<Mutex<Log>>,
    /// Counts accepted connections from zero.
    pub index: usize,
}

impl Peer {
    pub async fn send(&mut self, message: Value) {
        let _ = self.stream.send(Message::text(message.to_string())).await;
    }

    pub async fn chunk(&mut self, values: Value) {
        self.send(json!({"_tag": "Chunk", "requestId": "1", "values": values}))
            .await;
    }

    pub async fn succeed(&mut self, value: Value) {
        self.send(
            json!({"_tag": "Exit", "requestId": "1", "exit": {"_tag": "Success", "value": value}}),
        )
        .await;
    }

    pub async fn fail(&mut self, cause: Value) {
        self.send(json!({"_tag": "Exit", "requestId": "1", "exit": {"_tag": "Failure", "cause": [cause]}}))
            .await;
    }

    /// The next message other than `Ping`, or `None` once the client is gone.
    pub async fn receive(&mut self) -> Option<Value> {
        loop {
            match self.stream.next().await {
                Some(Ok(Message::Text(text))) => {
                    let message: Value = serde_json::from_str(&text).unwrap();
                    self.log.lock().unwrap().messages.push(message.clone());
                    if message["_tag"] != "Ping" {
                        return Some(message);
                    }
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => return None,
                Some(Ok(_)) => {}
            }
        }
    }

    pub async fn expect(&mut self, tag: &str) -> Value {
        let message = self.receive().await.unwrap_or(Value::Null);
        assert_eq!(message["_tag"], tag, "{message}");
        message
    }

    /// Reads until the client leaves.
    pub async fn drain(&mut self) {
        while self.receive().await.is_some() {}
    }
}

#[derive(Default)]
pub struct Log {
    /// Everything the client sent over WebSockets, `Ping` included.
    pub messages: Vec<Value>,
    /// Tokens of the upgrade requests.
    pub tokens: Vec<String>,
    /// Upgrade requests, refused ones included.
    pub upgrades: usize,
}

pub struct Setup {
    pub descriptor: Value,
    pub tokens: Vec<String>,
    /// Statuses that refuse the first upgrade requests, before tokens are checked.
    pub refusals: Vec<u16>,
    /// Statuses that refuse the first descriptor requests.
    pub descriptor_refusals: Vec<u16>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            descriptor: descriptor(),
            tokens: vec![TOKEN.into()],
            refusals: vec![],
            descriptor_refusals: vec![],
        }
    }
}

pub struct Server {
    pub origin: String,
    pub log: Arc<Mutex<Log>>,
}

type Script = Arc<dyn Fn(Peer) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

impl Server {
    pub fn start<F, R>(script: F) -> Self
    where
        F: Fn(Peer) -> R + Send + Sync + 'static,
        R: Future<Output = ()> + Send + 'static,
    {
        Self::with(Setup::default(), script)
    }

    pub fn with<F, R>(setup: Setup, script: F) -> Self
    where
        F: Fn(Peer) -> R + Send + Sync + 'static,
        R: Future<Output = ()> + Send + 'static,
    {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let log = Arc::new(Mutex::new(Log::default()));
        let script: Script = Arc::new(move |peer| Box::pin(script(peer)));
        let shared = log.clone();
        std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(serve(listener, setup, shared, script));
        });
        Self { origin, log }
    }

    /// The payloads of the `Request` messages.
    pub fn requests(&self) -> Vec<Value> {
        self.sent("Request")
    }

    pub fn sent(&self, tag: &str) -> Vec<Value> {
        let log = self.log.lock().unwrap();
        log.messages
            .iter()
            .filter(|message| message["_tag"] == tag)
            .cloned()
            .collect()
    }
}

async fn serve(
    listener: std::net::TcpListener,
    setup: Setup,
    log: Arc<Mutex<Log>>,
    script: Script,
) {
    let listener = TcpListener::from_std(listener).unwrap();
    let setup = Arc::new(Mutex::new(setup));
    let accepted = Arc::new(Mutex::new(0));
    loop {
        let (mut stream, _) = listener.accept().await.unwrap();
        let (setup, log) = (setup.clone(), log.clone());
        let (script, accepted) = (script.clone(), accepted.clone());
        tokio::spawn(async move {
            let head = peek_head(&stream).await;
            if head.starts_with("GET /.well-known/t3/environment ") {
                let (status, body) = {
                    let mut setup = setup.lock().unwrap();
                    match setup.descriptor_refusals.is_empty() {
                        true => (200, setup.descriptor.to_string()),
                        false => (setup.descriptor_refusals.remove(0), "{}".into()),
                    }
                };
                return respond(&mut stream, head.len(), status, &body).await;
            }
            assert!(
                head.starts_with("GET /ws?orchestrationProtocol=2 "),
                "{head}"
            );
            let token = head
                .lines()
                .find_map(|line| {
                    line.to_lowercase()
                        .starts_with("authorization: bearer ")
                        .then(|| line["authorization: bearer ".len()..].to_string())
                })
                .unwrap_or_default();
            let refusal = {
                let mut setup = setup.lock().unwrap();
                let mut log = log.lock().unwrap();
                log.upgrades += 1;
                log.tokens.push(token.clone());
                if !setup.refusals.is_empty() {
                    Some(setup.refusals.remove(0))
                } else if setup.tokens.contains(&token) {
                    None
                } else {
                    Some(401)
                }
            };
            if let Some(status) = refusal {
                return respond(&mut stream, head.len(), status, "{}").await;
            }
            let stream = tokio_tungstenite::accept_async(stream).await.unwrap();
            let index = {
                let mut accepted = accepted.lock().unwrap();
                *accepted += 1;
                *accepted - 1
            };
            script(Peer { stream, log, index }).await;
        });
    }
}

async fn peek_head(stream: &TcpStream) -> String {
    let mut buffer = vec![0; 16 * 1024];
    loop {
        let size = stream.peek(&mut buffer).await.unwrap();
        let text = String::from_utf8_lossy(&buffer[..size]);
        if let Some(end) = text.find("\r\n\r\n") {
            return text[..end + 4].to_string();
        }
        assert!(size > 0, "the client closed early");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn respond(stream: &mut TcpStream, head: usize, status: u16, body: &str) {
    stream.read_exact(&mut vec![0; head]).await.unwrap();
    let text = format!(
        "HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(text.as_bytes()).await;
}

/// A home directory with a fake `t3`, for runs that cannot touch the host's T3 Code.
pub struct Host {
    pub dir: tempfile::TempDir,
}

pub struct Outcome {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Outcome {
    pub fn lines(&self) -> Vec<Value> {
        self.stdout
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    pub fn json(&self) -> Value {
        serde_json::from_str(&self.stdout).unwrap()
    }
}

/// Issues `issued-1`, `issued-2`, ... and lists their sessions `session-1`, `session-2`, ... after
/// sessions of other clients and of another server.
const FAKE_T3: &str = r#"#!/bin/sh
echo "$*" >>"$HOME/t3.log"
case "$3" in
list)
  printf '[{"sessionId":"app","client":{"label":"other"}},{"sessionId":"plain","client":{"label":"t3wire-read"}}'
  printf ',{"sessionId":"elsewhere","client":{"label":"t3wire-read-000000000000"}}'
  count=1
  while [ -e "$HOME/issued-$count" ]; do
    read -r label <"$HOME/issued-$count"
    printf ',{"sessionId":"session-%s","client":{"label":"%s"}}' "$count" "$label"
    count=$((count + 1))
  done
  echo ']'
  ;;
revoke) echo "Revoked" ;;
issue)
  count=1
  while [ -e "$HOME/issued-$count" ]; do count=$((count + 1)); done
  while [ "$1" != --label ]; do shift; done
  echo "$2" >"$HOME/issued-$count"
  echo "issued-$count"
  ;;
esac
"#;

impl Host {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let host = Self { dir };
        std::fs::create_dir_all(host.path("bin")).unwrap();
        std::fs::write(host.path("bin/t3"), FAKE_T3).unwrap();
        std::fs::set_permissions(host.path("bin/t3"), PermissionsExt::from_mode(0o755)).unwrap();
        std::fs::write(host.path("token"), format!("{TOKEN}\n")).unwrap();
        host
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Writes the runtime file of a server that runs as `pid`.
    pub fn run_server(&self, origin: &str, pid: u32) {
        std::fs::create_dir_all(self.path(".t3/userdata")).unwrap();
        let state = json!({"version": 1, "pid": pid, "port": 1, "origin": origin});
        std::fs::write(
            self.path(".t3/userdata/server-runtime.json"),
            state.to_string(),
        )
        .unwrap();
    }

    /// The calls of the fake `t3`.
    pub fn t3_calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.path("t3.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_t3wire"));
        command
            .args(args)
            .env_clear()
            .env("HOME", self.dir.path())
            .env("PATH", self.path("bin"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// Arguments that select a server and the accepted token.
    pub fn connect(&self, server: &Server) -> Vec<String> {
        vec![
            "--server-url".into(),
            server.origin.clone(),
            "--token".into(),
            format!("file://{}", self.path("token").display()),
        ]
    }

    pub fn run(&self, args: &[&str]) -> Outcome {
        finish(self.command(args).spawn().unwrap())
    }

    pub fn run_with_stdin(&self, args: &[&str], stdin: &str) -> Outcome {
        let mut child = self.command(args).stdin(Stdio::piped()).spawn().unwrap();
        let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
        finish(child)
    }

    /// Runs `args` against `server` with the accepted token.
    pub fn run_on(&self, server: &Server, args: &[&str]) -> Outcome {
        let connection = self.connect(server);
        let args: Vec<&str> = args
            .iter()
            .copied()
            .chain(connection.iter().map(String::as_str))
            .collect();
        self.run(&args)
    }

    pub fn follow(self, server: &Server, args: &[&str]) -> Following {
        let mut command = self.command(args);
        command.args(self.connect(server));
        Following::spawn(command, self)
    }
}

pub fn finish(child: Child) -> Outcome {
    let output = child.wait_with_output().unwrap();
    Outcome {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

/// A running stream whose output is read line by line.
pub struct Following {
    child: Child,
    stdout: BufReader<ChildStdout>,
    /// Keeps the home directory until the process has ended.
    pub host: Host,
}

impl Following {
    pub fn spawn(mut command: Command, host: Host) -> Self {
        let mut child = command.spawn().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdout,
            host,
        }
    }

    pub fn line(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"))
    }

    pub fn signal(&self, signal: i32) {
        // SAFETY: the child has not been waited for, so its id is still its own.
        assert_eq!(unsafe { libc::kill(self.child.id() as i32, signal) }, 0);
    }

    /// Closes the read end and waits for the exit code.
    pub fn close(mut self) -> i32 {
        drop(self.stdout);
        self.child.wait().unwrap().code().unwrap_or(-1)
    }

    /// Reads the remaining output and waits for the exit code.
    pub fn finish(mut self) -> (i32, String, String) {
        let (mut stdout, mut stderr) = (String::new(), String::new());
        self.stdout.read_to_string(&mut stdout).unwrap();
        self.child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        let code = self.child.wait().unwrap().code().unwrap_or(-1);
        (code, stdout, stderr)
    }
}
