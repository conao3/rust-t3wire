//! Connecting: server resolution, the protocol check, tokens and the upgrade.

use crate::auth::{Token, TokenCache};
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
    /// The token of `--token` or `T3_TOKEN`. Without one, a local server's read-only token is used.
    pub token: Option<Token>,
    pub debug: bool,
    http: reqwest::Client,
    connected: bool,
    reissued: bool,
}

pub struct Connection {
    pub endpoint: Endpoint,
    pub descriptor: Descriptor,
    pub socket: Socket,
}

impl Client {
    pub fn new(
        server_url: Option<Url>,
        base_dir: PathBuf,
        token: Option<Token>,
        debug: bool,
    ) -> Result<Self> {
        Ok(Self {
            server_url,
            base_dir,
            token,
            debug,
            http: server::http_client()?,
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
        let cache = match &self.token {
            Some(_) => None,
            None if endpoint.local && endpoint.is_loopback() => {
                Some(TokenCache::new(&self.base_dir, &endpoint).map_err(Failure::permanent)?)
            }
            None => {
                return Err(Failure::permanent(Error::usage(format!(
                    "{} needs --token file://... or T3_TOKEN",
                    endpoint.display()
                ))));
            }
        };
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
                        return Err(Failure::permanent(Error::target(format!(
                            "{} rejected the token (HTTP 401)",
                            endpoint.display()
                        ))));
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
