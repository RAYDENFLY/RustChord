pub mod backend;
pub mod cpal_backend;
pub mod error;
pub mod negotiation;
pub mod resampler;
pub mod ring;
pub mod types;

#[cfg(target_os = "windows")]
pub mod wasapi_exclusive;

pub use backend::{AudioOutputBackend, AudioOutputStream};
pub use cpal_backend::CpalSharedBackend;
pub use error::OutputError;
pub use negotiation::{
    BitPerfectSelfTestResult, build_bit_perfect_diagnostics, build_device_capability_report,
    evaluate_bit_perfect_for_source, negotiate_output_format, run_bit_perfect_self_test,
};
pub use resampler::PcmResampler;
pub use ring::{
    OutputSharedState, PcmRingConsumer, PcmRingProducer, create_pcm_ring, fill_f32_output,
    fill_i16_output, fill_i32_output, push_pcm_buffer,
};
pub use types::{
    AudioOutputConfig, AudioOutputDevice, BitPerfectDiagnostics, BitPerfectStatus, BufferPreset,
    DeviceCapabilityReport, DeviceFormatRange, FallbackPolicy, NegotiatedOutputFormat,
    OutputBackendKind, OutputMode, OutputProfile, OutputSampleFormat, OutputStatus,
    ResamplerPreset,
};

#[cfg(target_os = "windows")]
pub use wasapi_exclusive::WasapiExclusiveBackend;

/// Enumerate audio output devices across all available backends on the host OS.
pub fn enumerate_all_devices() -> Result<Vec<AudioOutputDevice>, OutputError> {
    let mut devices = CpalSharedBackend.enumerate_devices()?;
    #[cfg(target_os = "windows")]
    if let Ok(wasapi_devs) = WasapiExclusiveBackend.enumerate_devices() {
        devices.extend(wasapi_devs);
    }
    Ok(devices)
}
