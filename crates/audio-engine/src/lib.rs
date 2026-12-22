pub mod decoder;
pub mod dsp;
pub mod error;
pub mod pcm;
pub mod registry;
pub mod source_adapter;

pub use decoder::AudioDecoder;
pub use error::DecodeError;
pub use pcm::{ChannelLayout, PcmBuffer, PcmSamples, PcmSpec, SampleFormat, SourceAudioFormat};
pub use registry::{
    AudioStreamDecoder, ContainerKind, DecoderBackendId, DecoderCapabilities, DecoderProbeResult,
    DecoderRegistry, SecondaryDecoderBackend, UnavailableSecondaryBackend,
};
pub use source_adapter::{
    ProgressiveHttpMediaSource, current_stream_buffer_bytes, open_media_source,
};
