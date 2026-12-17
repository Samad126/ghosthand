//! Error type shared by every Ghostwright crate.

use thiserror::Error;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("platform error: {0}")]
    Platform(String),
    #[error("model error: {0}")]
    Model(String),
    #[error("invalid action: {0}")]
    InvalidAction(String),
    #[error("denied by safety policy: {0}")]
    Denied(String),
    #[error("configuration error: {0}")]
    Config(String),
    #[error("unsupported on this platform: {0}")]
    Unsupported(String),
    #[error("session stopped")]
    Stopped,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Other(String),
}

impl Error {
    pub fn platform(msg: impl std::fmt::Display) -> Self {
        Error::Platform(msg.to_string())
    }
    pub fn model(msg: impl std::fmt::Display) -> Self {
        Error::Model(msg.to_string())
    }
}
