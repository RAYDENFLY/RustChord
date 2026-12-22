use std::fmt;

use bitchord_audio_engine::SampleFormat;

/// Audio output backend implementation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutputBackendKind {
    CpalShared,
    WasapiExclusive,
    Mock,
}

impl fmt::Display for OutputBackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CpalShared => write!(f, "CPAL Shared"),
            Self::WasapiExclusive => write!(f, "WASAPI Exclusive"),
            Self::Mock => write!(f, "Mock Output"),
        }
    }
}

/// Output sharing mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutputMode {
    Shared,
    Exclusive,
}

impl fmt::Display for OutputMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Shared => write!(f, "Shared"),
            Self::Exclusive => write!(f, "Exclusive"),
        }
    }
}

/// Sample representation negotiated with the output device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutputSampleFormat {
    I16,
    /// 24-bit valid PCM packed in 32-bit container (MSB-aligned in `i32` / `wBitsPerSample=32, wValidBitsPerSample=24`).
    I24In32,
    I32,
    F32,
}

impl OutputSampleFormat {
    pub fn container_bits(self) -> u8 {
        match self {
            Self::I16 => 16,
            Self::I24In32 | Self::I32 | Self::F32 => 32,
        }
    }

    pub fn valid_bits(self) -> u8 {
        match self {
            Self::I16 => 16,
            Self::I24In32 => 24,
            Self::I32 => 32,
            Self::F32 => 32,
        }
    }

    pub fn from_pcm_format(fmt: SampleFormat, valid_bit_depth: Option<u8>) -> Self {
        match fmt {
            SampleFormat::S16 => Self::I16,
            SampleFormat::S24 => Self::I24In32,
            SampleFormat::S32 => match valid_bit_depth {
                Some(16) => Self::I16,
                Some(24) => Self::I24In32,
                _ => Self::I32,
            },
            SampleFormat::F32 => Self::F32,
        }
    }
}

impl fmt::Display for OutputSampleFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::I16 => write!(f, "16-bit PCM"),
            Self::I24In32 => write!(f, "24-bit PCM (32-bit container)"),
            Self::I32 => write!(f, "32-bit PCM"),
            Self::F32 => write!(f, "32-bit Float"),
        }
    }
}

/// Supported device format capability range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceFormatRange {
    pub channels: u16,
    pub min_sample_rate_hz: u32,
    pub max_sample_rate_hz: u32,
    pub sample_format: OutputSampleFormat,
}

impl DeviceFormatRange {
    pub fn supports_rate(&self, rate_hz: u32) -> bool {
        rate_hz >= self.min_sample_rate_hz && rate_hz <= self.max_sample_rate_hz
    }
}

/// Discovered audio output device metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioOutputDevice {
    pub id: String,
    pub name: String,
    pub backend: OutputBackendKind,
    pub is_default: bool,
    pub supported_modes: Vec<OutputMode>,
    pub supported_formats: Vec<DeviceFormatRange>,
}

/// Output profile distinguishing strict Bit-Perfect mode from Enhanced (DSP/fallback-capable) mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputProfile {
    /// Strict Bit-Perfect: requires Exclusive mode, exact sample rate, exact channel count,
    /// preserved sample precision, software volume bypassed, DSP disabled, and no resampling.
    BitPerfect,
    /// Standard / Enhanced: allows Shared mode, ClosestSupported fallback, software volume,
    /// and future DSP stages.
    #[default]
    Enhanced,
}

impl fmt::Display for OutputProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BitPerfect => write!(f, "Bit-Perfect"),
            Self::Enhanced => write!(f, "Enhanced"),
        }
    }
}

/// Policy when the selected device does not support the exact decoded PCM format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FallbackPolicy {
    /// Fail explicitly with `OutputError::UnsupportedFormat` if exact match is unavailable.
    ExactOnly,
    /// Select the highest-precision supported format on the device and record the conversion.
    #[default]
    ClosestSupported,
}

/// Resampler quality preset for Shared / non-bit-perfect resampling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResamplerPreset {
    Fast,
    #[default]
    Balanced,
    High,
}

/// Buffer size preset balancing latency vs glitch resistance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BufferPreset {
    LowLatency,
    #[default]
    Balanced,
    SafeAntiGlitch,
}

impl BufferPreset {
    pub fn ring_ms(self) -> u32 {
        match self {
            Self::LowLatency => 80,
            Self::Balanced => 180,
            Self::SafeAntiGlitch => 350,
        }
    }
}

/// Truthful bit-perfect eligibility status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BitPerfectStatus {
    /// Exclusive mode with exact rate/bit-depth/channels, software volume bypassed, and DSP off.
    /// Pipeline bit-identity is verified in software; physical DAC loopback is unverified.
    PossibleUnverified,
    /// Lossy source codec (e.g. Opus/AAC from YouTube Music): decoded cleanly without extra DSP,
    /// but not bit-perfect against an original lossless master.
    LossySource(String),
    /// Sample-rate, bit-depth, or channel conversion is required by the selected device.
    ConversionRequired(String),
    /// Bit-perfect is unavailable for the current stream due to an explicit setting or constraint.
    Unavailable(String),
    /// Shared mode passes through the OS mixer.
    NotApplicableSharedMode,
    /// Physical hardware verification passed (never emitted without actual capture evidence).
    Verified,
}

impl fmt::Display for BitPerfectStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PossibleUnverified => write!(f, "Bit-perfect terverifikasi (pipeline software)"),
            Self::LossySource(codec) => {
                write!(
                    f,
                    "Tidak berlaku (sumber lossy: {codec}, hanya decode bersih)"
                )
            }
            Self::ConversionRequired(reason) => write!(f, "Bukan bit-perfect ({reason})"),
            Self::Unavailable(reason) => write!(f, "Bukan bit-perfect ({reason})"),
            Self::NotApplicableSharedMode => write!(f, "Bukan bit-perfect (Mode Shared)"),
            Self::Verified => write!(f, "Bit-perfect terverifikasi (hardware)"),
        }
    }
}

/// Output configuration requested by the playback controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioOutputConfig {
    pub preferred_device_id: Option<String>,
    pub profile: OutputProfile,
    pub mode: OutputMode,
    pub fallback_policy: FallbackPolicy,
    pub bypass_software_volume: bool,
    pub dsp_enabled: bool,
}

impl Default for AudioOutputConfig {
    fn default() -> Self {
        Self {
            preferred_device_id: None,
            profile: OutputProfile::Enhanced,
            mode: OutputMode::Shared,
            fallback_policy: FallbackPolicy::ClosestSupported,
            bypass_software_volume: false,
            dsp_enabled: false,
        }
    }
}

/// Actual format negotiated between decoded `PcmSpec` and the selected `AudioOutputDevice`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NegotiatedOutputFormat {
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub sample_format: OutputSampleFormat,
    pub valid_bit_depth: u8,
    pub mode: OutputMode,
    pub backend: OutputBackendKind,
    pub resampling_required: bool,
    pub bit_depth_converted: bool,
    pub channel_mapping_applied: bool,
    pub conversion_reason: Option<String>,
    pub bit_perfect_status: BitPerfectStatus,
}

/// Per-device capability inspection report (never inferred from device name).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCapabilityReport {
    pub device_id: String,
    pub device_name: String,
    pub backend: OutputBackendKind,
    pub supported_modes: Vec<OutputMode>,
    pub supported_sample_rates_hz: Vec<u32>,
    pub supported_channels: Vec<u16>,
    pub supported_sample_formats: Vec<OutputSampleFormat>,
    pub default_format: Option<DeviceFormatRange>,
    pub active_format: Option<NegotiatedOutputFormat>,
}

/// Full pipeline diagnostics distinguishing software verification from physical hardware verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitPerfectDiagnostics {
    pub source_sample_rate_hz: u32,
    pub source_channels: u8,
    pub source_valid_bit_depth: Option<u8>,
    pub decoded_sample_format: SampleFormat,
    pub requested_profile: OutputProfile,
    pub negotiated: NegotiatedOutputFormat,
    pub resampling_active: bool,
    pub bit_depth_converted: bool,
    pub channel_mapping_applied: bool,
    pub software_volume_bypassed: bool,
    pub dsp_enabled: bool,
    pub exclusive_active: bool,
    pub hardware_verified: bool,
}

/// Live output diagnostics snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputStatus {
    pub connected: bool,
    pub device_name: String,
    pub backend: OutputBackendKind,
    pub mode: OutputMode,
    pub negotiated: Option<NegotiatedOutputFormat>,
    pub buffer_frames: Option<u32>,
    pub buffer_duration_ms: Option<f32>,
    pub underrun_count: u64,
    pub played_frames: u64,
    pub last_error: Option<String>,
}

impl Default for OutputStatus {
    fn default() -> Self {
        Self {
            connected: false,
            device_name: "None".to_string(),
            backend: OutputBackendKind::CpalShared,
            mode: OutputMode::Shared,
            negotiated: None,
            buffer_frames: None,
            buffer_duration_ms: None,
            underrun_count: 0,
            played_frames: 0,
            last_error: None,
        }
    }
}
