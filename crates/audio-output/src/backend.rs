use std::sync::Arc;

use crate::error::OutputError;
use crate::ring::{OutputSharedState, PcmRingConsumer};
use crate::types::{AudioOutputDevice, NegotiatedOutputFormat, OutputBackendKind, OutputStatus};

/// Active audio output stream handle.
pub trait AudioOutputStream: Send {
    fn negotiated_format(&self) -> &NegotiatedOutputFormat;
    fn status(&self) -> OutputStatus;
    fn pause(&self);
    fn resume(&self);
    fn set_volume(&self, volume: f32);
    fn set_muted(&self, muted: bool);
    fn request_flush(&self);
    fn stop(self: Box<Self>);
}

/// Pluggable OS / driver audio output backend (CPAL Shared, WASAPI Exclusive, Mock).
pub trait AudioOutputBackend: Send + Sync {
    fn kind(&self) -> OutputBackendKind;
    fn enumerate_devices(&self) -> Result<Vec<AudioOutputDevice>, OutputError>;
    fn open_stream(
        &self,
        device: &AudioOutputDevice,
        negotiated: &NegotiatedOutputFormat,
        consumer: PcmRingConsumer,
        shared: Arc<OutputSharedState>,
    ) -> Result<Box<dyn AudioOutputStream>, OutputError>;
}
