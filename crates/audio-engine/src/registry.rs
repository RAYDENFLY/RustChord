use bitchord_streaming::AudioCodec;
use symphonia::core::io::MediaSource;
use tokio_util::sync::CancellationToken;

use crate::decoder::AudioDecoder;
use crate::error::DecodeError;
use crate::pcm::{PcmBuffer, SourceAudioFormat};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecoderBackendId {
    SymphoniaPrimary,
    SecondaryFallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContainerKind {
    Flac,
    Mp4M4a,
    WebmMkv,
    Ogg,
    Mp3,
    WavRiff,
    Caf,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoderCapabilities {
    pub backend_id: DecoderBackendId,
    pub name: &'static str,
    pub containers: &'static [ContainerKind],
    pub codecs: &'static [AudioCodec],
    pub min_sample_rate_hz: u32,
    pub max_sample_rate_hz: u32,
    pub max_channels: u8,
    pub preserves_bit_depth: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DecoderProbeResult {
    pub backend: DecoderBackendId,
    pub source_format: SourceAudioFormat,
    pub bit_depth_preserved: bool,
    pub conversion_reason: Option<String>,
}

/// Unified decoder trait implemented by Primary (Symphonia + Opus) and Secondary fallback backends.
pub trait AudioStreamDecoder: Send {
    fn backend_id(&self) -> DecoderBackendId;
    fn source_format(&self) -> &SourceAudioFormat;
    fn decode_next_packet(&mut self) -> Result<Option<PcmBuffer>, DecodeError>;
    fn seek(&mut self, position_secs: f64) -> Result<f64, DecodeError>;
}

/// Pluggable secondary decoder backend interface (e.g., FFmpeg/librempeg or platform Media Foundation).
pub trait SecondaryDecoderBackend: Send + Sync {
    fn capabilities(&self) -> DecoderCapabilities;
    fn try_open(
        &self,
        media_source: Box<dyn MediaSource>,
        ext_hint: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<(Box<dyn AudioStreamDecoder>, DecoderProbeResult), DecodeError>;
}

/// Default unavailable secondary backend when no external FFmpeg/platform decoder is attached.
pub struct UnavailableSecondaryBackend;

impl SecondaryDecoderBackend for UnavailableSecondaryBackend {
    fn capabilities(&self) -> DecoderCapabilities {
        DecoderCapabilities {
            backend_id: DecoderBackendId::SecondaryFallback,
            name: "UnavailableSecondary",
            containers: &[],
            codecs: &[],
            min_sample_rate_hz: 0,
            max_sample_rate_hz: 0,
            max_channels: 0,
            preserves_bit_depth: false,
        }
    }

    fn try_open(
        &self,
        _media_source: Box<dyn MediaSource>,
        _ext_hint: Option<&str>,
        _cancel: CancellationToken,
    ) -> Result<(Box<dyn AudioStreamDecoder>, DecoderProbeResult), DecodeError> {
        Err(DecodeError::Unsupported(
            "no secondary decoder backend supports this stream".into(),
        ))
    }
}

/// Capability-aware registry coordinating Primary (Symphonia + symphonia-opus) and Secondary backends.
pub struct DecoderRegistry {
    primary_caps: DecoderCapabilities,
    secondary: Box<dyn SecondaryDecoderBackend>,
}

impl Default for DecoderRegistry {
    fn default() -> Self {
        Self::new(Box::new(UnavailableSecondaryBackend))
    }
}

impl DecoderRegistry {
    pub fn new(secondary: Box<dyn SecondaryDecoderBackend>) -> Self {
        Self {
            primary_caps: DecoderCapabilities {
                backend_id: DecoderBackendId::SymphoniaPrimary,
                name: "Symphonia 0.6.1 + symphonia-opus 0.1.3",
                containers: &[
                    ContainerKind::Flac,
                    ContainerKind::Mp4M4a,
                    ContainerKind::WebmMkv,
                    ContainerKind::Ogg,
                    ContainerKind::Mp3,
                    ContainerKind::WavRiff,
                    ContainerKind::Caf,
                ],
                codecs: &[
                    AudioCodec::Flac,
                    AudioCodec::Alac,
                    AudioCodec::Opus,
                    AudioCodec::Aac,
                    AudioCodec::M4a,
                    AudioCodec::Vorbis,
                    AudioCodec::Mp3,
                    AudioCodec::Wav,
                ],
                min_sample_rate_hz: 8_000,
                max_sample_rate_hz: 384_000,
                max_channels: 8,
                preserves_bit_depth: true,
            },
            secondary,
        }
    }

    pub fn capabilities(&self) -> Vec<DecoderCapabilities> {
        let mut caps = vec![self.primary_caps.clone()];
        let sec = self.secondary.capabilities();
        if !sec.codecs.is_empty() {
            caps.push(sec);
        }
        caps
    }

    pub fn supports_codec(&self, codec: AudioCodec) -> bool {
        self.primary_caps.codecs.contains(&codec)
            || self.secondary.capabilities().codecs.contains(&codec)
    }

    pub fn preferred_codecs(&self) -> Vec<AudioCodec> {
        let mut out = self.primary_caps.codecs.to_vec();
        for &c in self.secondary.capabilities().codecs {
            if !out.contains(&c) {
                out.push(c);
            }
        }
        out
    }

    /// Opens a media source using Primary first, falling back to Secondary only on non-cancelled errors
    /// when a secondary backend is registered and capable.
    pub fn open_with_fallback<F>(
        &self,
        open_source: F,
        cancel: CancellationToken,
    ) -> Result<(Box<dyn AudioStreamDecoder>, DecoderProbeResult), DecodeError>
    where
        F: Fn() -> Result<(Box<dyn MediaSource>, Option<String>), DecodeError>,
    {
        let (ms, ext) = open_source()?;
        match AudioDecoder::open(ms, ext.as_deref(), cancel.clone()) {
            Ok(dec) => {
                let fmt = dec.source_format().clone();
                let bit_depth_preserved = fmt.bits_per_sample.is_some();
                Ok((
                    Box::new(dec),
                    DecoderProbeResult {
                        backend: DecoderBackendId::SymphoniaPrimary,
                        source_format: fmt,
                        bit_depth_preserved,
                        conversion_reason: None,
                    },
                ))
            }
            Err(DecodeError::Cancelled) => Err(DecodeError::Cancelled),
            Err(primary_err) => {
                if self.secondary.capabilities().codecs.is_empty() {
                    return Err(primary_err);
                }
                let (ms2, ext2) = open_source()?;
                self.secondary
                    .try_open(ms2, ext2.as_deref(), cancel)
                    .map_err(|_| primary_err)
            }
        }
    }
}
