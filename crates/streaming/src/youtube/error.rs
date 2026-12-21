use std::time::Duration;

use thiserror::Error;

use crate::source::SourceError;

/// Explicit error type for YouTube Music Innertube operations.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum InnertubeError {
    #[error("network failure: {0}")]
    Network(String),
    #[error("proxy failure: {0}")]
    Proxy(String),
    #[error("authentication failed: {0}")]
    Authentication(String),
    #[error("rate limited by YouTube Music (HTTP 429)")]
    RateLimited { retry_after: Option<Duration> },
    #[error("invalid response from YouTube Music: {0}")]
    InvalidResponse(String),
    #[error("unsupported response format: {0}")]
    UnsupportedFormat(String),
    #[error("missing continuation token")]
    MissingContinuationToken,
    #[error("YouTube Music service unavailable (HTTP {status})")]
    ServiceUnavailable { status: u16 },
    #[error("request cancelled")]
    Cancelled,
}

impl From<InnertubeError> for SourceError {
    fn from(err: InnertubeError) -> Self {
        match err {
            InnertubeError::Network(msg) => Self::Network(msg),
            InnertubeError::Proxy(msg) => Self::ProxyFailure(msg),
            InnertubeError::Authentication(msg) => Self::AuthRejected(msg),
            InnertubeError::RateLimited { retry_after } => Self::RateLimited { retry_after },
            InnertubeError::InvalidResponse(msg) | InnertubeError::UnsupportedFormat(msg) => {
                Self::MalformedResponse(msg)
            }
            InnertubeError::MissingContinuationToken => Self::NotFound,
            InnertubeError::ServiceUnavailable { status } => {
                Self::Unavailable(format!("HTTP {status}"))
            }
            InnertubeError::Cancelled => Self::Cancelled,
        }
    }
}
