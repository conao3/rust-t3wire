use crate::policy::model::{self, Outcome};
use serde_json::{Value, json};

#[derive(Debug, Clone, thiserror::Error)]
pub enum Error {
    /// Bad command line or parameter value.
    #[error("{0}")]
    Usage(String),
    /// The server, its credentials or its answer.
    #[error("{0}")]
    Target(String),
    /// An HTTP refusal from the server.
    #[error("{message}")]
    Http { status: u16, message: String },
    /// A failure the server reported for one RPC.
    #[error("{}", .0.message)]
    Rpc(Box<RpcError>),
    /// Anything else, such as the token cache or standard output.
    #[error("{0}")]
    Internal(String),
}

#[derive(Debug, Clone)]
pub struct RpcError {
    pub tag: String,
    pub message: String,
    /// The Effect cause as the server sent it.
    pub cause: Value,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn usage(message: impl Into<String>) -> Self {
        Self::Usage(message.into())
    }

    pub fn target(message: impl Into<String>) -> Self {
        Self::Target(message.into())
    }

    pub fn http(status: u16, message: impl Into<String>) -> Self {
        Self::Http {
            status,
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }

    pub fn exit_code(&self) -> u8 {
        model::exit_code(match self {
            Self::Usage(_) => Outcome::Usage,
            Self::Target(_) | Self::Http { .. } | Self::Rpc(_) => Outcome::Target,
            Self::Internal(_) => Outcome::Internal,
        })
    }

    /// The `error` line written to standard output.
    pub fn line(&self) -> Value {
        match self {
            Self::Rpc(error) => json!({
                "Type": "error",
                "Code": "rpc_error",
                "Tag": error.tag,
                "Message": error.message,
                "Cause": error.cause,
            }),
            Self::Http {
                status: 401,
                message,
            } => json!({
                "Type": "error",
                "Code": "unauthorized",
                "HttpStatus": 401,
                "Message": message,
            }),
            Self::Http { status, message } => json!({
                "Type": "error",
                "Code": "http_error",
                "HttpStatus": status,
                "Message": message,
            }),
            Self::Target(message) => json!({
                "Type": "error",
                "Code": "target_error",
                "Message": message,
            }),
            _ => json!({"Type": "error", "Message": self.to_string()}),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_lines_carry_a_machine_readable_code() {
        assert_eq!(
            Error::http(401, "denied").line(),
            json!({"Type": "error", "Code": "unauthorized", "HttpStatus": 401, "Message": "denied"})
        );
        assert_eq!(
            Error::http(503, "busy").line(),
            json!({"Type": "error", "Code": "http_error", "HttpStatus": 503, "Message": "busy"})
        );
        assert_eq!(
            Error::Rpc(Box::new(RpcError {
                tag: "NoThread".into(),
                message: "gone".into(),
                cause: json!([]),
            }))
            .line(),
            json!({"Type": "error", "Code": "rpc_error", "Tag": "NoThread", "Message": "gone", "Cause": []})
        );
        assert_eq!(
            Error::target("lost").line(),
            json!({"Type": "error", "Code": "target_error", "Message": "lost"})
        );
        assert_eq!(Error::http(401, "denied").exit_code(), 254);
    }
}
