use thiserror::Error;

use crate::source::SourceError;

/// Explicit errors for YouTube `/player` resolution, ciphering, PoToken, and Range transport.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum PlayerError {
    #[error("network error: {0}")]
    Network(String),
    #[error("proxy error: {0}")]
    Proxy(String),
    #[error("playability refused ({status}): {reason}")]
    PlayabilityRefused { status: String, reason: String },
    #[error("signature or n-parameter cipher required: {0}")]
    CipherRequired(String),
    #[error("PoToken required for client {0}")]
    PoTokenRequired(String),
    #[error("no playable audio formats in player response")]
    NoAudioFormats,
    #[error("unsupported audio codec: {0}")]
    UnsupportedCodec(String),
    #[error("stream URL expired or refused (HTTP {status})")]
    ExpiredOrRefused { status: u16 },
    #[error("invalid HTTP Range (HTTP 416)")]
    InvalidRange,
    #[error("invalid Content-Range header: {0}")]
    InvalidContentRange(String),
    #[error("invalid player response: {0}")]
    InvalidResponse(String),
    #[error("SABR streaming is not implemented in Stage 2C")]
    SabrNotSupported,
    #[error("request cancelled")]
    Cancelled,
}

impl From<PlayerError> for SourceError {
    fn from(err: PlayerError) -> Self {
        match err {
            PlayerError::Network(m) => Self::Network(m),
            PlayerError::Proxy(m) => Self::ProxyFailure(m),
            PlayerError::PlayabilityRefused { status, reason } => {
                Self::Unavailable(format!("{status}: {reason}"))
            }
            PlayerError::CipherRequired(m) => Self::Unavailable(format!("cipher: {m}")),
            PlayerError::PoTokenRequired(_c) => Self::AuthRequired,
            PlayerError::NoAudioFormats => Self::NotFound,
            PlayerError::UnsupportedCodec(c) => Self::UnsupportedCodec(c),
            PlayerError::ExpiredOrRefused { status } => {
                Self::Unavailable(format!("stream HTTP {status}"))
            }
            PlayerError::InvalidRange | PlayerError::InvalidContentRange(_) => {
                Self::MalformedResponse(err.to_string())
            }
            PlayerError::InvalidResponse(m) => Self::MalformedResponse(m),
            PlayerError::SabrNotSupported => {
                Self::Unavailable("SABR streaming is not supported in Stage 2C".into())
            }
            PlayerError::Cancelled => Self::Cancelled,
        }
    }
}
