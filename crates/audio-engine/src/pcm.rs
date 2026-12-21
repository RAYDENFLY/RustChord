use bitchord_streaming::AudioCodec;

/// Decoded PCM sample representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    /// Signed 16-bit integer PCM.
    S16,
    /// Signed 24-bit integer PCM (stored in 32-bit container without precision loss).
    S24,
    /// Signed 32-bit integer PCM.
    S32,
    /// 32-bit IEEE floating-point PCM.
    F32,
}

/// Speaker channel layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelLayout {
    Mono,
    Stereo,
    Surround51,
    Custom(u8),
}

impl ChannelLayout {
    pub fn from_count(channels: u8) -> Self {
        match channels {
            1 => Self::Mono,
            2 => Self::Stereo,
            6 => Self::Surround51,
            n => Self::Custom(n),
        }
    }
}

/// Metadata describing the *encoded source* before any output conversion.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceAudioFormat {
    pub codec: AudioCodec,
    pub sample_rate_hz: u32,
    pub channels: u8,
    pub channel_layout: ChannelLayout,
    pub bits_per_sample: Option<u8>,
    pub duration_secs: Option<f64>,
    pub seekable: bool,
}

/// Metadata describing the *decoded PCM* buffer emitted by `AudioDecoder`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcmSpec {
    pub sample_rate_hz: u32,
    pub channels: u8,
    pub channel_layout: ChannelLayout,
    pub sample_format: SampleFormat,
    /// Original valid bit depth when preserved from integer source (e.g. 16 or 24 for FLAC).
    pub valid_bit_depth: Option<u8>,
    pub interleaved: bool,
}

/// Interleaved PCM sample payload preserving integer bit-depth or native float.
#[derive(Debug, Clone, PartialEq)]
pub enum PcmSamples {
    /// Signed integer samples (for `S16`, `S24`, `S32` — preserves 24-bit FLAC without float rounding).
    I32(Vec<i32>),
    /// 32-bit float samples in `-1.0..=1.0`.
    F32(Vec<f32>),
}

impl PcmSamples {
    pub fn len(&self) -> usize {
        match self {
            Self::I32(v) => v.len(),
            Self::F32(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A bounded decoded PCM audio buffer.
#[derive(Debug, Clone, PartialEq)]
pub struct PcmBuffer {
    pub spec: PcmSpec,
    pub frames: usize,
    pub samples: PcmSamples,
    pub pts_secs: f64,
}

impl PcmBuffer {
    /// Explicit conversion to `f32` interleaved samples for shared-mode mixers/DSP.
    ///
    /// Note: For 24-bit integer sources (`S24`), `f32` has 24 bits of significand precision
    /// (23 explicit + 1 implicit), which preserves full 24-bit dynamic range, whereas
    /// `PcmSamples::I32` preserves exact integer bit-identity for future bit-perfect WASAPI Exclusive.
    pub fn to_f32_interleaved(&self) -> Vec<f32> {
        match &self.samples {
            PcmSamples::F32(v) => v.clone(),
            PcmSamples::I32(v) => {
                let scale = match self.spec.sample_format {
                    SampleFormat::S16 => 32_768.0_f32,
                    SampleFormat::S24 => 8_388_608.0_f32,
                    SampleFormat::S32 | SampleFormat::F32 => 2_147_483_648.0_f32,
                };
                v.iter()
                    .map(|&s| (s as f32 / scale).clamp(-1.0, 1.0))
                    .collect()
            }
        }
    }
}
