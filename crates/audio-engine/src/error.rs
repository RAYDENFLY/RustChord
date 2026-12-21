use thiserror::Error;

/// Errors produced during media opening, progressive transport, or audio decoding.
#[derive(Debug, Error)]
pub enum DecodeError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("unsupported media or codec: {0}")]
    Unsupported(String),
    #[error("stream is not seekable")]
    NotSeekable,
    #[error("corrupted or invalid audio stream: {0}")]
    Corrupted(String),
    #[error("remote stream expired or refused (HTTP {status})")]
    ExpiredOrRefused { status: u16 },
    #[error("transport error: {0}")]
    Transport(String),
    #[error("decoding cancelled")]
    Cancelled,
}
