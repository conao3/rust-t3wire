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

    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }

    pub fn exit_code(&self) -> u8 {
        model::exit_code(match self {
            Self::Usage(_) => Outcome::Usage,
            Self::Target(_) | Self::Rpc(_) => Outcome::Target,
            Self::Internal(_) => Outcome::Internal,
        })
    }

    /// The `error` line written to standard output.
    pub fn line(&self) -> Value {
        match self {
            Self::Rpc(error) => json!({
                "Type": "error",
                "Tag": error.tag,
                "Message": error.message,
                "Cause": error.cause,
            }),
            _ => json!({"Type": "error", "Message": self.to_string()}),
        }
    }
}
