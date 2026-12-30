//! Connecting: server resolution, the protocol check, tokens and the upgrade.

use crate::auth::{Access, Token, TokenCache};
use crate::error::{Error, Result};
use crate::policy::model::{Recovery, classify_http};
use crate::server::{self, Descriptor, Endpoint, Failure};
use crate::socket::{Exit, Frame, PING_INTERVAL, Refusal, Socket};
use serde_json::Value;
use std::path::PathBuf;
use url::Url;

pub struct Client {
    pub server_url: Option<Url>,
    pub base_dir: PathBuf,
    /// The token of `--token` or `T3_TOKEN`. Without one, a reading command uses the read-only
    /// token of a local server.
    pub token: Option<Token>,
    pub debug: bool,
    access: Access,
    http: reqwest::Client,
    warned: bool,
    connected: bool,
    reissued: bool,
}

pub struct Connection {
    pub endpoint: Endpoint,
    pub descriptor: Descriptor,
    pub socket: Socket,
}

fn operate_token_missing() -> Error {
    Error::usage(
        "this command needs a token with the orchestration:operate scope in --token file://... or T3_TOKEN",
    )
}

impl Client {
    pub fn new(
        server_url: Option<Url>,
        base_dir: PathBuf,
        access: Access,
        token: Option<Token>,
        debug: bool,
    ) -> Result<Self> {
        if access == Access::Write && token.is_none() {
            return Err(operate_token_missing());
        }
        Ok(Self {
            server_url,
            base_dir,
            token,
            debug,
            access,
            http: server::http_client()?,
            warned: false,
            connected: false,
            reissued: false,
        })
    }

    pub fn debug(&self, message: impl std::fmt::Display) {
        if self.debug {
            eprintln!("[debug] {message}");
        }
    }

    fn endpoint(&self) -> std::result::Result<Endpoint, Failure> {
        if let Some(origin) = &self.server_url {
            return Ok(Endpoint {
                origin: origin.clone(),
                local: false,
            });
        }
        server::local_endpoint(&self.base_dir).map_err(|error| {
            // A server that ran a moment ago is probably restarting.
            if self.connected {
                Failure::retry(error)
            } else {
                Failure::permanent(error)
            }
        })
    }

    /// Makes one connection attempt. Every attempt resolves the server again, because a restarted
    /// server can have another port and other capabilities.
    pub async fn connect(&mut self) -> std::result::Result<Connection, Failure> {
        let endpoint = self.endpoint()?;
        let cache = match (&self.token, self.access.read_only()) {
            (Some(_), _) => None,
            (None, None) => return Err(Failure::permanent(operate_token_missing())),
            (None, Some(read_only)) if endpoint.local && endpoint.is_loopback() => Some(
                TokenCache::new(read_only, &self.base_dir, &endpoint)
                    .map_err(Failure::permanent)?,
            ),
            (None, Some(_)) => {
                return Err(Failure::permanent(Error::usage(format!(
                    "{} needs --token file://... or T3_TOKEN",
                    endpoint.display()
                ))));
            }
        };
        if endpoint.exposes_token() && !self.warned {
            self.warned = true;
            eprintln!(
                "t3wire: warning: {} is not encrypted, so the network can read the token; use https or wss",
                endpoint.display()
            );
        }
        let descriptor = server::describe(&self.http, &endpoint).await?;
        self.debug(format_args!(
            "{} runs version {}",
            endpoint.display(),
            descriptor.server_version.as_deref().unwrap_or("unknown")
        ));
        let mut rejected: Option<Token> = None;
        loop {
            let token = match (&self.token, &cache) {
                (Some(token), _) => token.clone(),
                (None, Some(cache)) => cache
                    .token(rejected.as_ref())
                    .await
                    .map_err(Failure::permanent)?,
                (None, None) => unreachable!("checked above"),
            };
            match Socket::connect(&endpoint, &token).await {
                Ok(socket) => {
                    self.connected = true;
                    self.reissued = false;
                    return Ok(Connection {
                        endpoint,
                        descriptor,
                        socket,
                    });
                }
                Err(Refusal::Unauthorized) => {
                    if classify_http(401, cache.is_some(), self.reissued) != Recovery::Reissue {
                        return Err(Failure::permanent(Error::http(
                            401,
                            format!("{} rejected the token (HTTP 401)", endpoint.display()),
                        )));
                    }
                    self.debug("the server rejected the cached token; issuing another");
                    self.reissued = true;
                    rejected = Some(token);
                }
                Err(Refusal::Other(failure)) => return Err(failure),
            }
        }
    }

    /// Calls a method that answers once. A lost connection is an error, because the caller cannot
    /// tell whether the server ran the request.
    pub async fn call(&mut self, method: &str, payload: Value) -> Result<Value> {
        let mut socket = self
            .connect()
            .await
            .map_err(|failure| failure.error)?
            .socket;
        self.debug(format_args!("calling {method}"));
        let result = exchange(&mut socket, method, payload).await;
        socket.interrupt().await;
        result.map_err(|failure| failure.error)
    }
}

async fn exchange(
    socket: &mut Socket,
    method: &str,
    payload: Value,
) -> std::result::Result<Value, Failure> {
    socket.request(method, payload).await?;
    let mut ping = tokio::time::interval(PING_INTERVAL);
    let traffic = socket.traffic();
    loop {
        tokio::select! {
            frames = socket.receive() => {
                for frame in frames? {
                    match frame {
                        Frame::Exit(Exit::Success(value)) => return Ok(value),
                        Frame::Exit(Exit::Failure(failure)) => return Err(failure),
                        Frame::Chunk(_) => socket.acknowledge().await?,
                    }
                }
            }
            _ = ping.tick() => socket.ping().await?,
            () = Socket::idle(traffic.clone()) => {
                return Err(Failure::retry(Error::target("connection lost: the server went silent")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_writing_client_never_falls_back_to_the_issued_token() {
        let client = |token| Client::new(None, "/nonexistent".into(), Access::Write, token, false);
        assert!(matches!(client(None), Err(Error::Usage(_))));
    }
}
