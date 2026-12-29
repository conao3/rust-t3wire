//! One WebSocket connection carrying Effect RPC messages as JSON.

use crate::auth::Token;
use crate::error::{Error, Result, RpcError};
use crate::policy::model::{CauseKind, Recovery, classify_exit};
use crate::server::{Endpoint, Failure, http_failure, root_cause};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderValue, header::AUTHORIZATION};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error as SocketError, Message};
use tokio_tungstenite::{Connector, MaybeTlsStream, WebSocketStream};

pub const PING_INTERVAL: Duration = Duration::from_secs(5);
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const CLOSE_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// The id of the only request on each connection.
const REQUEST_ID: &str = "1";

/// Records when bytes last arrived, so a large message on a slow link counts as traffic.
struct Traffic {
    stream: TcpStream,
    last: Arc<Mutex<Instant>>,
}

impl AsyncRead for Traffic {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buffer.filled().len();
        let result = Pin::new(&mut self.stream).poll_read(cx, buffer);
        if buffer.filled().len() > before {
            *self.last.lock().expect("the traffic clock") = Instant::now();
        }
        result
    }
}

impl AsyncWrite for Traffic {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// How the server ended the request.
#[derive(Debug)]
pub enum Exit {
    Success(Value),
    Failure(Failure),
}

#[derive(Debug)]
pub enum Frame {
    Chunk(Vec<Value>),
    Exit(Exit),
}

pub struct Socket {
    stream: WebSocketStream<MaybeTlsStream<Traffic>>,
    last: Arc<Mutex<Instant>>,
}

/// TLS with the pure Rust `ring` provider and the bundled Mozilla roots.
fn tls_connector() -> Result<Connector> {
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    #[expect(deprecated, reason = "ring builds without a C++ or CMake toolchain")]
    let provider = rustls::crypto::ring::default_provider();
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::internal(format!("cannot set up TLS: {e}")))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Connector::Rustls(Arc::new(config)))
}

/// The status of a refused upgrade, or another reason why there is no connection.
pub enum Refusal {
    Unauthorized,
    Other(Failure),
}

impl Socket {
    pub async fn connect(endpoint: &Endpoint, token: &Token) -> std::result::Result<Self, Refusal> {
        let retry = |message: String| {
            Refusal::Other(Failure::retry(Error::target(format!(
                "cannot connect to {}: {message}",
                endpoint.display()
            ))))
        };
        let stop = |error: Error| Refusal::Other(Failure::permanent(error));
        let url = endpoint.socket_url();
        let mut request = url
            .as_str()
            .into_client_request()
            .map_err(|e| stop(Error::target(e.to_string())))?;
        let mut header = HeaderValue::from_str(&token.header())
            .map_err(|_| stop(Error::usage("the token is not a header value")))?;
        header.set_sensitive(true);
        request.headers_mut().insert(AUTHORIZATION, header);

        let host = url.host_str().unwrap_or_default();
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let port = url.port_or_known_default().unwrap_or(80);
        let stream = timeout(CONNECT_TIMEOUT, TcpStream::connect((host, port)))
            .await
            .map_err(|_| retry("timed out".into()))?
            .map_err(|e| retry(e.to_string()))?;
        let _ = stream.set_nodelay(true);
        let last = Arc::new(Mutex::new(Instant::now()));
        let traffic = Traffic {
            stream,
            last: last.clone(),
        };
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE_BYTES))
            .max_frame_size(Some(MAX_MESSAGE_BYTES));
        let handshake = tokio_tungstenite::client_async_tls_with_config(
            request,
            traffic,
            Some(config),
            Some(tls_connector().map_err(stop)?),
        );
        match timeout(CONNECT_TIMEOUT, handshake).await {
            Ok(Ok((stream, _))) => Ok(Self { stream, last }),
            Ok(Err(SocketError::Http(response))) if response.status() == 401 => {
                Err(Refusal::Unauthorized)
            }
            Ok(Err(SocketError::Http(response))) => Err(Refusal::Other(http_failure(
                response.status().as_u16(),
                &format!("{} refused the connection", endpoint.display()),
            ))),
            Ok(Err(e)) => Err(retry(root_cause(&e))),
            Err(_) => Err(retry("the handshake timed out".into())),
        }
    }

    async fn send(&mut self, message: Value) -> std::result::Result<(), Failure> {
        let send = self.stream.send(Message::text(message.to_string()));
        match timeout(IDLE_TIMEOUT, send).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(lost(&root_cause(&e))),
            Err(_) => Err(lost("the server stopped reading")),
        }
    }

    pub async fn request(
        &mut self,
        method: &str,
        payload: Value,
    ) -> std::result::Result<(), Failure> {
        self.send(json!({
            "_tag": "Request",
            "id": REQUEST_ID,
            "tag": method,
            "payload": payload,
            "headers": [],
        }))
        .await
    }

    pub async fn acknowledge(&mut self) -> std::result::Result<(), Failure> {
        self.send(json!({"_tag": "Ack", "requestId": REQUEST_ID}))
            .await
    }

    pub async fn ping(&mut self) -> std::result::Result<(), Failure> {
        self.send(json!({"_tag": "Ping"})).await
    }

    /// Stops the request and closes the connection, without insisting on either.
    pub async fn interrupt(mut self) {
        let _ = timeout(CLOSE_TIMEOUT, async {
            let _ = self
                .send(json!({"_tag": "Interrupt", "requestId": REQUEST_ID}))
                .await;
            let _ = self.stream.close(None).await;
            // Leaving with unread data resets the connection, and the server may then miss the
            // interrupt. Its close frame ends the stream.
            while let Some(Ok(_)) = self.stream.next().await {}
        })
        .await;
    }

    /// Resolves once nothing has arrived for the idle timeout. Cancel safe.
    pub async fn idle(last: Arc<Mutex<Instant>>) {
        loop {
            let deadline = *last.lock().expect("the traffic clock") + IDLE_TIMEOUT;
            if Instant::now() >= deadline {
                return;
            }
            tokio::time::sleep_until(deadline).await;
        }
    }

    pub fn traffic(&self) -> Arc<Mutex<Instant>> {
        self.last.clone()
    }

    /// Receives the next message. A message holds one RPC frame or an array of them; keepalive
    /// frames give an empty list. Cancel safe.
    pub async fn receive(&mut self) -> std::result::Result<Vec<Frame>, Failure> {
        let text = loop {
            match self.stream.next().await {
                Some(Ok(Message::Text(text))) => break text,
                Some(Ok(Message::Close(frame))) => {
                    let reason = frame.map_or_else(String::new, |frame| frame.reason.to_string());
                    return Err(lost(if reason.is_empty() {
                        "the server closed the connection"
                    } else {
                        &reason
                    }));
                }
                Some(Ok(_)) => {}
                Some(Err(SocketError::Capacity(e))) => {
                    return Err(Failure::permanent(Error::target(format!(
                        "a server message exceeds {MAX_MESSAGE_BYTES} bytes: {e}"
                    ))));
                }
                Some(Err(e)) => return Err(lost(&root_cause(&e))),
                None => return Err(lost("the server closed the connection")),
            }
        };
        parse_message(&text)
    }
}

fn lost(reason: &str) -> Failure {
    Failure::retry(Error::target(format!("connection lost: {reason}")))
}

pub fn parse_message(text: &str) -> std::result::Result<Vec<Frame>, Failure> {
    let message: Value = serde_json::from_str(text).map_err(|e| {
        Failure::permanent(Error::target(format!("the server sent invalid JSON: {e}")))
    })?;
    let messages = match message {
        Value::Array(messages) => messages,
        message => vec![message],
    };
    let mut frames = Vec::new();
    for mut message in messages {
        match message["_tag"].as_str() {
            Some("Chunk") if is_current(&message) => {
                if let Value::Array(values) = message["values"].take() {
                    frames.push(Frame::Chunk(values));
                }
            }
            Some("Exit") if is_current(&message) => {
                frames.push(Frame::Exit(parse_exit(message["exit"].take())));
            }
            Some("Defect") => {
                let cause = json!([{"_tag": "Die", "defect": message["defect"].take()}]);
                frames.push(Frame::Exit(Exit::Failure(rpc_failure(cause))));
            }
            Some("ClientProtocolError") => {
                let cause = json!([{"_tag": "Die", "defect": message["error"].take()}]);
                frames.push(Frame::Exit(Exit::Failure(rpc_failure(cause))));
            }
            _ => {}
        }
    }
    Ok(frames)
}

fn is_current(message: &Value) -> bool {
    // Effect writes ids as text, but its type allows numbers.
    message["requestId"] == REQUEST_ID || message["requestId"].as_u64() == REQUEST_ID.parse().ok()
}

fn parse_exit(mut exit: Value) -> Exit {
    if exit["_tag"] == "Success" {
        return Exit::Success(exit["value"].take());
    }
    Exit::Failure(rpc_failure(exit["cause"].take()))
}

fn rpc_failure(cause: Value) -> Failure {
    let causes = cause.as_array().map_or(&[][..], Vec::as_slice);
    let kinds = causes
        .iter()
        .map(|cause| match cause["_tag"].as_str() {
            Some("Fail") => CauseKind::Fail,
            Some("Die") => CauseKind::Die,
            Some("Interrupt") => CauseKind::Interrupt,
            _ => CauseKind::Other,
        })
        .collect();
    let recovery: Recovery = classify_exit(kinds);
    let first = causes.first().unwrap_or(&Value::Null);
    let detail = if first["_tag"] == "Fail" {
        &first["error"]
    } else {
        &first["defect"]
    };
    let kind = first["_tag"].as_str().unwrap_or("Failure");
    let tag = detail["_tag"].as_str().unwrap_or(kind).to_string();
    let message = detail
        .as_str()
        .or_else(|| detail["message"].as_str())
        .filter(|message| !message.is_empty())
        .map_or_else(
            || format!("the server ended the request with {tag}"),
            str::to_string,
        );
    Failure {
        error: Error::Rpc(Box::new(RpcError {
            tag,
            message,
            cause,
        })),
        recovery,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(text: &str) -> Failure {
        match parse_message(text).unwrap().pop() {
            Some(Frame::Exit(Exit::Failure(failure))) => failure,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn tls_uses_the_ring_provider() {
        assert!(matches!(tls_connector(), Ok(Connector::Rustls(_))));
    }

    #[test]
    fn fail_and_die_are_permanent_and_interrupts_are_not() {
        let fail = failure(
            r#"{"_tag":"Exit","requestId":"1","exit":{"_tag":"Failure","cause":[{"_tag":"Fail","error":{"_tag":"NoThread","message":"gone"}}]}}"#,
        );
        assert_eq!(fail.recovery, Recovery::Permanent);
        assert_eq!(fail.error.line()["Tag"], "NoThread");
        assert_eq!(fail.error.to_string(), "gone");
        let die = failure(
            r#"{"_tag":"Exit","requestId":"1","exit":{"_tag":"Failure","cause":[{"_tag":"Die","defect":"Expected string"}]}}"#,
        );
        assert_eq!(die.recovery, Recovery::Permanent);
        assert_eq!(die.error.to_string(), "Expected string");
        let interrupt = failure(
            r#"{"_tag":"Exit","requestId":"1","exit":{"_tag":"Failure","cause":[{"_tag":"Interrupt"}]}}"#,
        );
        assert_eq!(interrupt.recovery, Recovery::Retry);
        let defect = failure(r#"{"_tag":"Defect","defect":{"message":"boom"}}"#);
        assert_eq!(defect.recovery, Recovery::Permanent);
    }

    #[test]
    fn messages_hold_one_frame_or_an_array() {
        let frames = parse_message(
            r#"[{"_tag":"Pong"},{"_tag":"Chunk","requestId":"1","values":[1,2]},{"_tag":"Chunk","requestId":"9","values":[3]},{"_tag":"Later"}]"#,
        )
        .unwrap();
        assert_eq!(frames.len(), 1);
        assert!(matches!(&frames[0], Frame::Chunk(values) if values.len() == 2));
    }
}
