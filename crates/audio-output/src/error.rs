use thiserror::Error;

/// Errors produced by audio output discovery, format negotiation, and stream backends.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum OutputError {
    #[error("audio output device not found: {0}")]
    DeviceNotFound(String),
    #[error("failed to enumerate audio output devices: {0}")]
    DeviceEnumerationFailed(String),
    #[error("unsupported audio output format: {0}")]
    UnsupportedFormat(String),
    #[error("audio output device is busy (in use by another exclusive client)")]
    DeviceBusy,
    #[error("WASAPI exclusive initialization failed: {0}")]
    ExclusiveInitFailed(String),
    #[error("failed to build or start output stream: {0}")]
    StreamBuildFailed(String),
    #[error("audio output device disconnected: {0}")]
    StreamDisconnected(String),
    #[error("audio output backend unavailable on this platform: {0}")]
    BackendUnavailable(String),
    #[error("Windows COM/WASAPI error: {0}")]
    ComError(String),
}
