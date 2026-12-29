use std::sync::Arc;
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, SampleFormat as CpalSampleFormat, Stream, StreamConfig};

use crate::backend::{AudioOutputBackend, AudioOutputStream};
use crate::error::OutputError;
use crate::ring::{
    OutputSharedState, PcmRingConsumer, fill_f32_output, fill_i16_output, fill_i32_output,
};
use crate::types::{
    AudioOutputDevice, DeviceFormatRange, NegotiatedOutputFormat, OutputBackendKind, OutputMode,
    OutputSampleFormat, OutputStatus,
};

/// Cross-platform shared-mode audio output backend powered by CPAL.
pub struct CpalSharedBackend;

impl AudioOutputBackend for CpalSharedBackend {
    fn kind(&self) -> OutputBackendKind {
        OutputBackendKind::CpalShared
    }

    fn enumerate_devices(&self) -> Result<Vec<AudioOutputDevice>, OutputError> {
        let host = cpal::default_host();
        let default_name = host
            .default_output_device()
            .and_then(|d| d.description().ok().map(|desc| desc.name().to_string()));

        let devices = host
            .output_devices()
            .map_err(|e| OutputError::DeviceEnumerationFailed(e.to_string()))?;

        let mut out = Vec::new();
        for (idx, dev) in devices.enumerate() {
            let name = dev
                .description()
                .map(|d| d.name().to_string())
                .unwrap_or_else(|_| format!("CPAL Output #{idx}"));
            let is_default = default_name.as_deref() == Some(name.as_str());

            let mut supported_formats = Vec::new();
            if let Ok(configs) = dev.supported_output_configs() {
                for cfg in configs {
                    if let Some(sample_format) = map_cpal_sample_format(cfg.sample_format()) {
                        supported_formats.push(DeviceFormatRange {
                            channels: cfg.channels(),
                            min_sample_rate_hz: cfg.min_sample_rate(),
                            max_sample_rate_hz: cfg.max_sample_rate(),
                            sample_format,
                        });
                    }
                }
            }

            if supported_formats.is_empty()
                && let Ok(def_cfg) = dev.default_output_config()
                && let Some(sample_format) = map_cpal_sample_format(def_cfg.sample_format())
            {
                supported_formats.push(DeviceFormatRange {
                    channels: def_cfg.channels(),
                    min_sample_rate_hz: def_cfg.sample_rate(),
                    max_sample_rate_hz: def_cfg.sample_rate(),
                    sample_format,
                });
            }

            out.push(AudioOutputDevice {
                id: format!("cpal:{name}"),
                name,
                backend: OutputBackendKind::CpalShared,
                is_default,
                supported_modes: vec![OutputMode::Shared],
                supported_formats,
            });
        }
        Ok(out)
    }

    fn open_stream(
        &self,
        device: &AudioOutputDevice,
        negotiated: &NegotiatedOutputFormat,
        consumer: PcmRingConsumer,
        shared: Arc<OutputSharedState>,
    ) -> Result<Box<dyn AudioOutputStream>, OutputError> {
        let host = cpal::default_host();
        let cpal_device = if device.is_default {
            host.default_output_device().ok_or_else(|| {
                OutputError::DeviceNotFound("no default output device".to_string())
            })?
        } else {
            host.output_devices()
                .map_err(|e| OutputError::DeviceEnumerationFailed(e.to_string()))?
                .find(|d| {
                    d.description()
                        .map(|desc| desc.name() == device.name)
                        .unwrap_or(false)
                })
                .ok_or_else(|| OutputError::DeviceNotFound(device.name.clone()))?
        };

        let stream_config = StreamConfig {
            channels: negotiated.channels,
            sample_rate: negotiated.sample_rate_hz,
            buffer_size: BufferSize::Default,
        };
        let channels = usize::from(negotiated.channels);

        let err_state = Arc::clone(&shared);
        let err_cb = move |err| {
            err_state.mark_disconnected(format!("{err}"));
        };

        #[cfg(windows)]
        fn ensure_audio_callback_qos_exempt(flag: &AtomicBool) {
            if !flag.swap(true, Ordering::AcqRel) {
                #[repr(C)]
                struct ThreadPowerThrottlingState {
                    version: u32,
                    control_mask: u32,
                    state_mask: u32,
                }
                unsafe extern "system" {
                    fn GetCurrentThread() -> *mut std::ffi::c_void;
                    fn SetThreadPriority(h_thread: *mut std::ffi::c_void, n_priority: i32) -> i32;
                    fn SetThreadInformation(
                        h_thread: *mut std::ffi::c_void,
                        class: i32,
                        info: *const std::ffi::c_void,
                        size: u32,
                    ) -> i32;
                }
                let state = ThreadPowerThrottlingState {
                    version: 1,
                    control_mask: 0x1,
                    state_mask: 0,
                };
                unsafe {
                    let _ = SetThreadInformation(
                        GetCurrentThread(),
                        4, // ThreadPowerThrottling
                        (&state as *const ThreadPowerThrottlingState).cast(),
                        std::mem::size_of::<ThreadPowerThrottlingState>() as u32,
                    );
                    let _ = SetThreadPriority(GetCurrentThread(), 2); // THREAD_PRIORITY_HIGHEST
                }
            }
        }

        let stream = match (negotiated.sample_format, consumer) {
            (OutputSampleFormat::F32, PcmRingConsumer::F32(mut cons)) => {
                let st = Arc::clone(&shared);
                #[cfg(windows)]
                let qos_done = Arc::new(AtomicBool::new(false));
                cpal_device
                    .build_output_stream(
                        stream_config,
                        move |data: &mut [f32], _| {
                            #[cfg(windows)]
                            ensure_audio_callback_qos_exempt(&qos_done);
                            fill_f32_output(&mut cons, data, channels, &st);
                        },
                        err_cb,
                        None,
                    )
                    .map_err(|e| OutputError::StreamBuildFailed(e.to_string()))?
            }
            (OutputSampleFormat::I16, PcmRingConsumer::I32(mut cons)) => {
                let st = Arc::clone(&shared);
                #[cfg(windows)]
                let qos_done = Arc::new(AtomicBool::new(false));
                cpal_device
                    .build_output_stream(
                        stream_config,
                        move |data: &mut [i16], _| {
                            #[cfg(windows)]
                            ensure_audio_callback_qos_exempt(&qos_done);
                            fill_i16_output(&mut cons, data, channels, &st);
                        },
                        err_cb,
                        None,
                    )
                    .map_err(|e| OutputError::StreamBuildFailed(e.to_string()))?
            }
            (
                OutputSampleFormat::I32 | OutputSampleFormat::I24In32,
                PcmRingConsumer::I32(mut cons),
            ) => {
                let st = Arc::clone(&shared);
                #[cfg(windows)]
                let qos_done = Arc::new(AtomicBool::new(false));
                cpal_device
                    .build_output_stream(
                        stream_config,
                        move |data: &mut [i32], _| {
                            #[cfg(windows)]
                            ensure_audio_callback_qos_exempt(&qos_done);
                            fill_i32_output(&mut cons, data, channels, &st);
                        },
                        err_cb,
                        None,
                    )
                    .map_err(|e| OutputError::StreamBuildFailed(e.to_string()))?
            }
            _ => {
                return Err(OutputError::StreamBuildFailed(
                    "ring buffer sample format mismatch with CPAL stream".to_string(),
                ));
            }
        };

        stream
            .play()
            .map_err(|e| OutputError::StreamBuildFailed(e.to_string()))?;

        Ok(Box::new(CpalOutputStream {
            stream,
            device_name: device.name.clone(),
            negotiated: negotiated.clone(),
            shared,
        }))
    }
}

struct CpalOutputStream {
    stream: Stream,
    device_name: String,
    negotiated: NegotiatedOutputFormat,
    shared: Arc<OutputSharedState>,
}

impl AudioOutputStream for CpalOutputStream {
    fn negotiated_format(&self) -> &NegotiatedOutputFormat {
        &self.negotiated
    }

    fn status(&self) -> OutputStatus {
        OutputStatus {
            connected: !self.shared.is_disconnected(),
            device_name: self.device_name.clone(),
            backend: OutputBackendKind::CpalShared,
            mode: OutputMode::Shared,
            negotiated: Some(self.negotiated.clone()),
            buffer_frames: None,
            buffer_duration_ms: None,
            underrun_count: self.shared.underrun_count(),
            played_frames: self.shared.played_frames(),
            last_error: self.shared.last_error(),
        }
    }

    fn pause(&self) {
        self.shared.set_paused(true);
        let _ = self.stream.pause();
    }

    fn resume(&self) {
        self.shared.set_paused(false);
        let _ = self.stream.play();
    }

    fn set_volume(&self, volume: f32) {
        self.shared.set_volume(volume);
    }

    fn set_muted(&self, muted: bool) {
        self.shared.set_muted(muted);
    }

    fn request_flush(&self) {
        self.shared.request_flush();
    }

    fn stop(self: Box<Self>) {
        self.shared.set_paused(true);
        let _ = self.stream.pause();
        drop(self.stream);
    }
}

fn map_cpal_sample_format(fmt: CpalSampleFormat) -> Option<OutputSampleFormat> {
    match fmt {
        CpalSampleFormat::I16 => Some(OutputSampleFormat::I16),
        CpalSampleFormat::I32 => Some(OutputSampleFormat::I32),
        CpalSampleFormat::F32 => Some(OutputSampleFormat::F32),
        _ => None,
    }
}
