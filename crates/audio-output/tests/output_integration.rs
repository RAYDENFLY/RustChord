use std::sync::Arc;

use bitchord_audio_engine::{ChannelLayout, PcmBuffer, PcmSamples, PcmSpec, SampleFormat};
use bitchord_audio_output::{
    AudioOutputBackend, AudioOutputConfig, AudioOutputDevice, AudioOutputStream, BitPerfectStatus,
    CpalSharedBackend, DeviceFormatRange, FallbackPolicy, NegotiatedOutputFormat,
    OutputBackendKind, OutputError, OutputMode, OutputProfile, OutputSampleFormat,
    OutputSharedState, OutputStatus, PcmResampler, PcmRingConsumer, build_bit_perfect_diagnostics,
    build_device_capability_report, create_pcm_ring, fill_f32_output, fill_i16_output,
    fill_i32_output, negotiate_output_format, push_pcm_buffer,
};

fn mock_device(
    id: &str,
    backend: OutputBackendKind,
    modes: Vec<OutputMode>,
    formats: Vec<DeviceFormatRange>,
    is_default: bool,
) -> AudioOutputDevice {
    AudioOutputDevice {
        id: id.to_string(),
        name: format!("Mock {id}"),
        backend,
        is_default,
        supported_modes: modes,
        supported_formats: formats,
    }
}

#[test]
fn format_negotiation_exact_fallback_and_bit_perfect_rules() {
    let pcm_192_24 = PcmSpec {
        sample_rate_hz: 192_000,
        channels: 2,
        channel_layout: ChannelLayout::Stereo,
        sample_format: SampleFormat::S24,
        valid_bit_depth: Some(24),
        interleaved: true,
    };

    let hi_res_dac = mock_device(
        "dac-192",
        OutputBackendKind::WasapiExclusive,
        vec![OutputMode::Exclusive],
        vec![DeviceFormatRange {
            channels: 2,
            min_sample_rate_hz: 44_100,
            max_sample_rate_hz: 192_000,
            sample_format: OutputSampleFormat::I24In32,
        }],
        true,
    );

    // 1. Exact match in Exclusive mode with software volume bypassed & DSP off -> PossibleUnverified
    let cfg_bp = AudioOutputConfig {
        profile: OutputProfile::BitPerfect,
        mode: OutputMode::Exclusive,
        fallback_policy: FallbackPolicy::ExactOnly,
        bypass_software_volume: true,
        dsp_enabled: false,
        preferred_device_id: None,
    };
    let neg = negotiate_output_format(&pcm_192_24, &hi_res_dac, &cfg_bp).unwrap();
    assert_eq!(neg.sample_rate_hz, 192_000);
    assert_eq!(neg.sample_format, OutputSampleFormat::I24In32);
    assert!(!neg.resampling_required);
    assert!(!neg.bit_depth_converted);
    assert_eq!(neg.bit_perfect_status, BitPerfectStatus::PossibleUnverified);

    // 2. Enhanced Exclusive with software volume active -> Unavailable
    let cfg_vol = AudioOutputConfig {
        profile: OutputProfile::Enhanced,
        bypass_software_volume: false,
        ..cfg_bp.clone()
    };
    let neg_vol = negotiate_output_format(&pcm_192_24, &hi_res_dac, &cfg_vol).unwrap();
    assert!(matches!(
        neg_vol.bit_perfect_status,
        BitPerfectStatus::Unavailable(_)
    ));

    // 3. 48 kHz-only device with ExactOnly -> UnsupportedFormat
    let basic_48k = mock_device(
        "basic-48k",
        OutputBackendKind::WasapiExclusive,
        vec![OutputMode::Exclusive],
        vec![DeviceFormatRange {
            channels: 2,
            min_sample_rate_hz: 44_100,
            max_sample_rate_hz: 48_000,
            sample_format: OutputSampleFormat::I16,
        }],
        true,
    );
    let err = negotiate_output_format(&pcm_192_24, &basic_48k, &cfg_bp).unwrap_err();
    assert!(matches!(err, OutputError::UnsupportedFormat(_)));

    // 4. 48 kHz-only device with ClosestSupported -> records conversion honestly
    let cfg_fallback = AudioOutputConfig {
        profile: OutputProfile::Enhanced,
        fallback_policy: FallbackPolicy::ClosestSupported,
        ..cfg_bp
    };
    let neg_fb = negotiate_output_format(&pcm_192_24, &basic_48k, &cfg_fallback).unwrap();
    assert_eq!(neg_fb.sample_rate_hz, 48_000);
    assert_eq!(neg_fb.sample_format, OutputSampleFormat::I16);
    assert!(neg_fb.resampling_required);
    assert!(neg_fb.bit_depth_converted);
    assert!(neg_fb.conversion_reason.is_some());
    assert!(matches!(
        neg_fb.bit_perfect_status,
        BitPerfectStatus::ConversionRequired(_)
    ));

    // 5. Shared mode -> NotApplicableSharedMode
    let shared_dev = mock_device(
        "shared",
        OutputBackendKind::CpalShared,
        vec![OutputMode::Shared],
        vec![DeviceFormatRange {
            channels: 2,
            min_sample_rate_hz: 48_000,
            max_sample_rate_hz: 48_000,
            sample_format: OutputSampleFormat::F32,
        }],
        true,
    );
    let cfg_shared = AudioOutputConfig::default();
    let neg_shared = negotiate_output_format(&pcm_192_24, &shared_dev, &cfg_shared).unwrap();
    assert_eq!(
        neg_shared.bit_perfect_status,
        BitPerfectStatus::NotApplicableSharedMode
    );
}

#[test]
fn sample_format_conversion_and_channel_mapping() {
    // Mono S16 -> Stereo F32
    let mono_buf = PcmBuffer {
        spec: PcmSpec {
            sample_rate_hz: 44_100,
            channels: 1,
            channel_layout: ChannelLayout::Mono,
            sample_format: SampleFormat::S16,
            valid_bit_depth: Some(16),
            interleaved: true,
        },
        frames: 2,
        samples: PcmSamples::I32(vec![16_384, -16_384]),
        pts_secs: 0.0,
    };
    let (mut prod, mut cons) = create_pcm_ring(OutputSampleFormat::F32, 32);
    let pushed = push_pcm_buffer(&mut prod, &mono_buf, 2, OutputSampleFormat::F32);
    assert_eq!(pushed, 4);

    let state = OutputSharedState::new(1.0, false, false);
    state.set_paused(false);
    let mut out = [0.0_f32; 4];
    if let PcmRingConsumer::F32(ref mut c) = cons {
        fill_f32_output(c, &mut out, 2, &state);
    }
    assert!((out[0] - 0.5).abs() < 1e-4);
    assert!((out[1] - 0.5).abs() < 1e-4);
    assert!((out[2] + 0.5).abs() < 1e-4);
    assert!((out[3] + 0.5).abs() < 1e-4);

    // Stereo S24 -> I24In32 preserves 24-bit integer precision shifted into 32-bit container
    let s24_buf = PcmBuffer {
        spec: PcmSpec {
            sample_rate_hz: 192_000,
            channels: 2,
            channel_layout: ChannelLayout::Stereo,
            sample_format: SampleFormat::S24,
            valid_bit_depth: Some(24),
            interleaved: true,
        },
        frames: 1,
        samples: PcmSamples::I32(vec![0x0012_3456, -0x0012_3456]),
        pts_secs: 0.0,
    };
    let (mut prod_i32, mut cons_i32) = create_pcm_ring(OutputSampleFormat::I24In32, 32);
    let pushed_i32 = push_pcm_buffer(&mut prod_i32, &s24_buf, 2, OutputSampleFormat::I24In32);
    assert_eq!(pushed_i32, 2);

    let state_bp = OutputSharedState::new(0.5, false, true);
    state_bp.set_paused(false);
    let mut out_i32 = [0_i32; 2];
    if let PcmRingConsumer::I32(ref mut c) = cons_i32 {
        fill_i32_output(c, &mut out_i32, 2, &state_bp);
    }
    // Software volume bypassed -> exact bit-shifted integer value preserved
    assert_eq!(out_i32[0], 0x1234_5600);
    assert_eq!(out_i32[1], -0x1234_5600);
}

#[test]
fn realtime_callback_pause_volume_mute_flush_and_underruns() {
    let (mut prod, mut cons) = create_pcm_ring(OutputSampleFormat::F32, 16);
    let buf = PcmBuffer {
        spec: PcmSpec {
            sample_rate_hz: 48_000,
            channels: 2,
            channel_layout: ChannelLayout::Stereo,
            sample_format: SampleFormat::F32,
            valid_bit_depth: None,
            interleaved: true,
        },
        frames: 2,
        samples: PcmSamples::F32(vec![0.8, 0.8, 0.8, 0.8]),
        pts_secs: 0.0,
    };
    push_pcm_buffer(&mut prod, &buf, 2, OutputSampleFormat::F32);

    let state = OutputSharedState::new(0.5, false, false);
    let mut out = [99.0_f32; 4];

    let PcmRingConsumer::F32(ref mut c) = cons else {
        panic!("expected F32 consumer");
    };

    // Paused -> silence, zero underruns, frames preserved
    fill_f32_output(c, &mut out, 2, &state);
    assert_eq!(out, [0.0; 4]);
    assert_eq!(state.underrun_count(), 0);
    assert_eq!(state.played_frames(), 0);

    // Resumed -> 0.8 * 0.5 = 0.4, 2 frames played
    state.set_paused(false);
    fill_f32_output(c, &mut out, 2, &state);
    assert!((out[0] - 0.4).abs() < 1e-6);
    assert_eq!(state.played_frames(), 2);
    assert_eq!(state.underrun_count(), 0);

    // Next callback on empty ring -> underrun recorded & zero-filled
    fill_f32_output(c, &mut out, 2, &state);
    assert_eq!(out, [0.0; 4]);
    assert_eq!(state.underrun_count(), 1);

    // Push more, mute -> consumes frames silently
    push_pcm_buffer(&mut prod, &buf, 2, OutputSampleFormat::F32);
    state.set_muted(true);
    fill_f32_output(c, &mut out, 2, &state);
    assert_eq!(out, [0.0; 4]);
    assert_eq!(state.played_frames(), 4);

    // Push more, request_flush -> drains buffer before reading -> underrun
    push_pcm_buffer(&mut prod, &buf, 2, OutputSampleFormat::F32);
    state.set_muted(false);
    state.request_flush();
    fill_f32_output(c, &mut out, 2, &state);
    assert_eq!(out, [0.0; 4]);
    assert_eq!(state.underrun_count(), 2);

    // Verify i16 callback helper too
    let (mut p16, mut c16) = create_pcm_ring(OutputSampleFormat::I16, 16);
    let b16 = PcmBuffer {
        spec: PcmSpec {
            sample_rate_hz: 44_100,
            channels: 2,
            channel_layout: ChannelLayout::Stereo,
            sample_format: SampleFormat::S16,
            valid_bit_depth: Some(16),
            interleaved: true,
        },
        frames: 1,
        samples: PcmSamples::I32(vec![10_000, -10_000]),
        pts_secs: 0.0,
    };
    push_pcm_buffer(&mut p16, &b16, 2, OutputSampleFormat::I16);
    let st16 = OutputSharedState::new(0.5, false, false);
    st16.set_paused(false);
    let mut o16 = [0_i16; 2];
    if let PcmRingConsumer::I32(ref mut c) = c16 {
        fill_i16_output(c, &mut o16, 2, &st16);
    }
    assert_eq!(o16, [5_000, -5_000]);
}

struct BusyFailingBackend;

impl AudioOutputBackend for BusyFailingBackend {
    fn kind(&self) -> OutputBackendKind {
        OutputBackendKind::Mock
    }

    fn enumerate_devices(&self) -> Result<Vec<AudioOutputDevice>, OutputError> {
        Ok(vec![mock_device(
            "busy-dac",
            OutputBackendKind::Mock,
            vec![OutputMode::Exclusive],
            vec![DeviceFormatRange {
                channels: 2,
                min_sample_rate_hz: 44_100,
                max_sample_rate_hz: 44_100,
                sample_format: OutputSampleFormat::I16,
            }],
            true,
        )])
    }

    fn open_stream(
        &self,
        _device: &AudioOutputDevice,
        _negotiated: &NegotiatedOutputFormat,
        _consumer: PcmRingConsumer,
        shared: Arc<OutputSharedState>,
    ) -> Result<Box<dyn AudioOutputStream>, OutputError> {
        shared.mark_disconnected("simulated device busy".to_string());
        Err(OutputError::DeviceBusy)
    }
}

#[test]
fn backend_init_failure_and_disconnection_propagation() {
    let backend = BusyFailingBackend;
    let devs = backend.enumerate_devices().unwrap();
    let cfg = AudioOutputConfig {
        mode: OutputMode::Exclusive,
        ..Default::default()
    };
    let pcm = PcmSpec {
        sample_rate_hz: 44_100,
        channels: 2,
        channel_layout: ChannelLayout::Stereo,
        sample_format: SampleFormat::S16,
        valid_bit_depth: Some(16),
        interleaved: true,
    };
    let neg = negotiate_output_format(&pcm, &devs[0], &cfg).unwrap();
    let (_p, c) = create_pcm_ring(neg.sample_format, 64);
    let shared = Arc::new(OutputSharedState::new(1.0, false, false));
    let res = backend.open_stream(&devs[0], &neg, c, Arc::clone(&shared));
    assert!(matches!(res, Err(OutputError::DeviceBusy)));
    assert!(shared.is_disconnected());
    assert_eq!(
        shared.last_error().as_deref(),
        Some("simulated device busy")
    );
    let _unused: Option<OutputStatus> = None;
}

#[test]
fn bit_perfect_profile_enforcement_capability_report_and_resampler() {
    let dac_192 = mock_device(
        "dac-192",
        OutputBackendKind::WasapiExclusive,
        vec![OutputMode::Exclusive],
        vec![DeviceFormatRange {
            channels: 2,
            min_sample_rate_hz: 44_100,
            max_sample_rate_hz: 192_000,
            sample_format: OutputSampleFormat::I24In32,
        }],
        true,
    );
    let report = build_device_capability_report(&dac_192, None);
    assert_eq!(
        report.supported_sample_rates_hz,
        vec![44_100, 48_000, 88_200, 96_000, 176_400, 192_000]
    );
    assert_eq!(report.supported_channels, vec![2]);
    assert_eq!(
        report.supported_sample_formats,
        vec![OutputSampleFormat::I24In32]
    );

    let pcm = PcmSpec {
        sample_rate_hz: 192_000,
        channels: 2,
        channel_layout: ChannelLayout::Stereo,
        sample_format: SampleFormat::S24,
        valid_bit_depth: Some(24),
        interleaved: true,
    };

    // BitPerfect profile forbids Shared mode
    let bad_shared = AudioOutputConfig {
        profile: OutputProfile::BitPerfect,
        mode: OutputMode::Shared,
        bypass_software_volume: true,
        ..Default::default()
    };
    assert!(matches!(
        negotiate_output_format(&pcm, &dac_192, &bad_shared),
        Err(OutputError::UnsupportedFormat(_))
    ));

    // BitPerfect profile enforces ExactOnly even if ClosestSupported is passed
    let dac_48 = mock_device(
        "dac-48",
        OutputBackendKind::WasapiExclusive,
        vec![OutputMode::Exclusive],
        vec![DeviceFormatRange {
            channels: 2,
            min_sample_rate_hz: 48_000,
            max_sample_rate_hz: 48_000,
            sample_format: OutputSampleFormat::I16,
        }],
        true,
    );
    let bp_cfg = AudioOutputConfig {
        profile: OutputProfile::BitPerfect,
        mode: OutputMode::Exclusive,
        fallback_policy: FallbackPolicy::ClosestSupported,
        bypass_software_volume: true,
        dsp_enabled: false,
        preferred_device_id: None,
    };
    assert!(matches!(
        negotiate_output_format(&pcm, &dac_48, &bp_cfg),
        Err(OutputError::UnsupportedFormat(_))
    ));

    // Diagnostics report for exact 192/24 match
    let neg = negotiate_output_format(&pcm, &dac_192, &bp_cfg).unwrap();
    let src_fmt = bitchord_audio_engine::SourceAudioFormat {
        codec: bitchord_streaming::AudioCodec::Flac,
        sample_rate_hz: 192_000,
        channels: 2,
        channel_layout: ChannelLayout::Stereo,
        bits_per_sample: Some(24),
        duration_secs: Some(1.0),
        seekable: true,
    };
    let diag = build_bit_perfect_diagnostics(&src_fmt, &pcm, &bp_cfg, &neg);
    assert!(diag.exclusive_active);
    assert!(diag.software_volume_bypassed);
    assert!(!diag.resampling_active);
    assert!(!diag.hardware_verified);

    // PcmResampler: 192 kHz -> 48 kHz (2048 input frames -> ~512 output frames)
    let mut resampler = PcmResampler::new(192_000, 48_000, 2).unwrap();
    let in_buf = PcmBuffer {
        spec: pcm,
        frames: 2048,
        samples: PcmSamples::I32(vec![0; 2048 * 2]),
        pts_secs: 0.0,
    };
    let out_bufs = resampler.process(&in_buf).unwrap();
    assert!(!out_bufs.is_empty());
    let total_out_frames: usize = out_bufs.iter().map(|b| b.frames).sum();
    assert!((480..=540).contains(&total_out_frames));
    assert_eq!(out_bufs[0].spec.sample_rate_hz, 48_000);
    let _flushed = resampler.flush(0.0).unwrap();
}

#[test]
#[ignore = "requires live Windows audio device"]
fn windows_default_device_enumeration_and_short_playback() {
    let all = bitchord_audio_output::enumerate_all_devices().expect("enumerate_all_devices");
    assert!(!all.is_empty(), "expected at least one host audio device");
    for d in &all {
        let cap = build_device_capability_report(d, None);
        println!(
            "DEVICE: {} [{}] default={} rates={:?} ch={:?} fmts={:?}",
            cap.device_name,
            cap.backend,
            d.is_default,
            cap.supported_sample_rates_hz,
            cap.supported_channels,
            cap.supported_sample_formats
        );
    }

    let shared_devs = CpalSharedBackend.enumerate_devices().expect("cpal devices");
    let default_dev = shared_devs
        .into_iter()
        .find(|d| d.is_default)
        .expect("default CPAL output device");

    let pcm = PcmSpec {
        sample_rate_hz: 48_000,
        channels: 2,
        channel_layout: ChannelLayout::Stereo,
        sample_format: SampleFormat::F32,
        valid_bit_depth: None,
        interleaved: true,
    };
    let neg = negotiate_output_format(&pcm, &default_dev, &AudioOutputConfig::default())
        .expect("negotiate default CPAL format");
    let (_prod, cons) = create_pcm_ring(neg.sample_format, 48_000);
    let shared = Arc::new(OutputSharedState::new(0.0, true, false));
    let stream = CpalSharedBackend
        .open_stream(&default_dev, &neg, cons, shared)
        .expect("open CPAL shared stream");
    stream.resume();
    std::thread::sleep(std::time::Duration::from_millis(120));
    let st = stream.status();
    println!(
        "CPAL_STATUS: connected={} rate={} fmt={} ch={} underruns={} played_frames={}",
        st.connected,
        neg.sample_rate_hz,
        neg.sample_format,
        neg.channels,
        st.underrun_count,
        st.played_frames
    );
    assert!(st.connected);
    stream.stop();
}

#[test]
fn bit_perfect_source_codec_awareness_and_dsp_conditions() {
    use bitchord_audio_output::{evaluate_bit_perfect_for_source, run_bit_perfect_self_test};

    let dac = mock_device(
        "dac",
        OutputBackendKind::WasapiExclusive,
        vec![OutputMode::Exclusive],
        vec![DeviceFormatRange {
            channels: 2,
            min_sample_rate_hz: 44_100,
            max_sample_rate_hz: 192_000,
            sample_format: OutputSampleFormat::I24In32,
        }],
        true,
    );
    let pcm_96_24 = PcmSpec {
        sample_rate_hz: 96_000,
        channels: 2,
        channel_layout: ChannelLayout::Stereo,
        sample_format: SampleFormat::S32,
        valid_bit_depth: Some(24),
        interleaved: true,
    };
    let cfg = AudioOutputConfig {
        profile: OutputProfile::BitPerfect,
        mode: OutputMode::Exclusive,
        fallback_policy: FallbackPolicy::ExactOnly,
        bypass_software_volume: true,
        dsp_enabled: false,
        preferred_device_id: None,
    };
    let neg = negotiate_output_format(&pcm_96_24, &dac, &cfg).unwrap();

    // Lossless FLAC: verified in software pipeline.
    assert_eq!(
        evaluate_bit_perfect_for_source(Some("FLAC"), &cfg, &neg),
        BitPerfectStatus::PossibleUnverified
    );

    // Lossy YouTube Music Opus / AAC: not applicable (clean decode only).
    assert!(matches!(
        evaluate_bit_perfect_for_source(Some("Opus"), &cfg, &neg),
        BitPerfectStatus::LossySource(_)
    ));
    assert!(matches!(
        evaluate_bit_perfect_for_source(Some("AAC"), &cfg, &neg),
        BitPerfectStatus::LossySource(_)
    ));

    // Internal 24-bit sine checksum self-test: zero bit loss.
    let self_test = run_bit_perfect_self_test();
    assert!(self_test.passed);
    assert_eq!(self_test.frames_tested, 4096);
    assert_eq!(self_test.input_checksum, self_test.output_checksum);
}
