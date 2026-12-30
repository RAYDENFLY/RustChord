use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::Duration;

use bitchord_audio_engine::dsp::{DspConfig, DspProcessor};
use bitchord_audio_engine::{
    AudioStreamDecoder, DecoderRegistry, PcmSpec, SampleFormat, SourceAudioFormat,
    open_media_source,
};
#[cfg(target_os = "windows")]
use bitchord_audio_output::WasapiExclusiveBackend;
use bitchord_audio_output::{
    AudioOutputBackend, AudioOutputConfig, AudioOutputDevice, AudioOutputStream, CpalSharedBackend,
    NegotiatedOutputFormat, OutputBackendKind, OutputError, OutputProfile, OutputSharedState,
    OutputStatus, PcmResampler, PcmRingConsumer, PcmRingProducer, build_bit_perfect_diagnostics,
    create_pcm_ring, negotiate_output_format, push_pcm_buffer,
};
use bitchord_streaming::ProxyRouter;
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::queue::PlaybackQueue;
use crate::state::{PlaybackEngineCommand, PlaybackState, PlaybackStatusSnapshot};

/// Maximum SPSC PCM ring buffer capacity: ~0.5s of 192 kHz stereo (192,000 samples).
/// Actual capacity is sized dynamically to 350 ms at the negotiated rate & channel count.
pub const PCM_RING_CAPACITY_SAMPLES: usize = 192_000;
const MIN_RING_CAPACITY_SAMPLES: usize = 16_384;
const RING_BACKPRESSURE_THRESHOLD: usize = 8_192;

fn compute_ring_capacity_samples(sample_rate_hz: u32, channels: u16) -> usize {
    let target = (sample_rate_hz as usize)
        .saturating_mul(usize::from(channels.max(1)))
        .saturating_mul(350)
        / 1000;
    target.clamp(MIN_RING_CAPACITY_SAMPLES, PCM_RING_CAPACITY_SAMPLES)
}

/// Default host output router selecting CPAL Shared or WASAPI Exclusive by requested mode.
pub struct HostOutputRouter;

impl AudioOutputBackend for HostOutputRouter {
    fn kind(&self) -> OutputBackendKind {
        OutputBackendKind::CpalShared
    }

    fn enumerate_devices(&self) -> Result<Vec<AudioOutputDevice>, OutputError> {
        bitchord_audio_output::enumerate_all_devices()
    }

    fn open_stream(
        &self,
        device: &AudioOutputDevice,
        negotiated: &NegotiatedOutputFormat,
        consumer: PcmRingConsumer,
        shared: Arc<OutputSharedState>,
    ) -> Result<Box<dyn AudioOutputStream>, OutputError> {
        match device.backend {
            OutputBackendKind::CpalShared => {
                CpalSharedBackend.open_stream(device, negotiated, consumer, shared)
            }
            OutputBackendKind::WasapiExclusive => {
                #[cfg(target_os = "windows")]
                {
                    WasapiExclusiveBackend.open_stream(device, negotiated, consumer, shared)
                }
                #[cfg(not(target_os = "windows"))]
                {
                    let _ = (negotiated, consumer, shared);
                    Err(OutputError::BackendUnavailable(
                        "WASAPI Exclusive is only available on Windows".to_string(),
                    ))
                }
            }
            OutputBackendKind::Mock => Err(OutputError::BackendUnavailable(
                "Mock backend cannot open real host streams".to_string(),
            )),
        }
    }
}

/// Non-blocking, thread-safe playback controller driving `AudioDecoder` and `AudioOutputStream`
/// on a dedicated worker thread without blocking the UI thread.
pub struct PlaybackController {
    cmd_tx: mpsc::Sender<PlaybackEngineCommand>,
    snapshot: Arc<RwLock<PlaybackStatusSnapshot>>,
    queue: Arc<Mutex<PlaybackQueue>>,
    active_cancel: Arc<Mutex<Option<CancellationToken>>>,
}

impl PlaybackController {
    pub fn new(proxy_router: Arc<ProxyRouter>, rt_handle: Handle) -> Self {
        Self::with_backend(proxy_router, rt_handle, Arc::new(HostOutputRouter))
    }

    pub fn with_backend(
        proxy_router: Arc<ProxyRouter>,
        rt_handle: Handle,
        backend: Arc<dyn AudioOutputBackend>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<PlaybackEngineCommand>(32);
        let snapshot = Arc::new(RwLock::new(PlaybackStatusSnapshot::default()));
        let queue = Arc::new(Mutex::new(PlaybackQueue::default()));
        let active_cancel = Arc::new(Mutex::new(None));

        let snap_clone = Arc::clone(&snapshot);
        let cancel_clone = Arc::clone(&active_cancel);

        thread::Builder::new()
            .name("bitchord-decoder".to_string())
            .spawn(move || {
                #[cfg(windows)]
                {
                    #[repr(C)]
                    struct ThreadPowerThrottlingState {
                        version: u32,
                        control_mask: u32,
                        state_mask: u32,
                    }
                    unsafe extern "system" {
                        fn GetCurrentThread() -> *mut std::ffi::c_void;
                        fn SetThreadPriority(
                            h_thread: *mut std::ffi::c_void,
                            n_priority: i32,
                        ) -> i32;
                        fn SetThreadInformation(
                            h_thread: *mut std::ffi::c_void,
                            thread_information_class: i32,
                            thread_information: *const std::ffi::c_void,
                            thread_information_size: u32,
                        ) -> i32;
                    }
                    // Audio decode/DSP must never be throttled by EcoQoS or starved under load.
                    const THREAD_PRIORITY_ABOVE_NORMAL: i32 = 1;
                    const THREAD_POWER_THROTTLING: i32 = 4;
                    const THREAD_POWER_THROTTLING_CURRENT_VERSION: u32 = 1;
                    const THREAD_POWER_THROTTLING_EXECUTION_SPEED: u32 = 0x1;
                    let state = ThreadPowerThrottlingState {
                        version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
                        control_mask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
                        state_mask: 0,
                    };
                    unsafe {
                        let _ = SetThreadInformation(
                            GetCurrentThread(),
                            THREAD_POWER_THROTTLING,
                            (&state as *const ThreadPowerThrottlingState).cast(),
                            std::mem::size_of::<ThreadPowerThrottlingState>() as u32,
                        );
                        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
                    }
                }
                decoder_worker_loop(
                    cmd_rx,
                    snap_clone,
                    cancel_clone,
                    proxy_router,
                    rt_handle,
                    backend,
                );
            })
            .expect("spawn decoder worker thread");

        Self {
            cmd_tx,
            snapshot,
            queue,
            active_cancel,
        }
    }

    pub fn send(&self, cmd: PlaybackEngineCommand) -> bool {
        if matches!(
            cmd,
            PlaybackEngineCommand::Cancel | PlaybackEngineCommand::Stop
        ) && let Ok(mut guard) = self.active_cancel.lock()
            && let Some(tok) = guard.take()
        {
            tok.cancel();
        }
        self.cmd_tx.try_send(cmd).is_ok()
    }

    pub fn snapshot(&self) -> PlaybackStatusSnapshot {
        self.snapshot.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn queue(&self) -> &Arc<Mutex<PlaybackQueue>> {
        &self.queue
    }
}

struct ActiveOutput {
    stream: Box<dyn AudioOutputStream>,
    prod: PcmRingProducer,
    shared: Arc<OutputSharedState>,
    negotiated: NegotiatedOutputFormat,
    resampler: Option<PcmResampler>,
    seek_base_secs: f64,
    ring_capacity_samples: usize,
    ring_bytes: usize,
}

fn decoder_worker_loop(
    mut cmd_rx: mpsc::Receiver<PlaybackEngineCommand>,
    snapshot: Arc<RwLock<PlaybackStatusSnapshot>>,
    active_cancel: Arc<Mutex<Option<CancellationToken>>>,
    proxy_router: Arc<ProxyRouter>,
    rt_handle: Handle,
    backend: Arc<dyn AudioOutputBackend>,
) {
    let decoder_registry = DecoderRegistry::default();
    let mut decoder: Option<Box<dyn AudioStreamDecoder>> = None;
    let mut active_output: Option<ActiveOutput> = None;
    let mut current_cancel: Option<CancellationToken> = None;
    let mut output_config = AudioOutputConfig::default();
    let mut dsp_config = DspConfig::default();
    let mut dsp = DspProcessor::new(48_000);
    let mut dsp_scratch: Vec<f32> = Vec::new();
    let mut volume: f32 = 0.75;
    let mut muted = false;
    let mut pending_cmd: Option<PlaybackEngineCommand> = None;
    let mut resume_after_output_reconfig = false;

    loop {
        let cmd = if let Some(c) = pending_cmd.take() {
            c
        } else {
            let Some(c) = cmd_rx.blocking_recv() else {
                break;
            };
            c
        };

        match cmd {
            PlaybackEngineCommand::SetVolume(v) => {
                volume = v.clamp(0.0, 1.0);
                if let Some(out) = active_output.as_ref() {
                    out.stream.set_volume(volume);
                }
            }
            PlaybackEngineCommand::SetMuted(m) => {
                muted = m;
                if let Some(out) = active_output.as_ref() {
                    out.stream.set_muted(muted);
                }
            }
            PlaybackEngineCommand::SetOutputConfig(cfg) => {
                let needs_reopen = output_config.mode != cfg.mode
                    || output_config.preferred_device_id != cfg.preferred_device_id
                    || output_config.bypass_software_volume != cfg.bypass_software_volume
                    || active_output
                        .as_ref()
                        .is_some_and(|o| o.shared.is_disconnected());
                output_config = cfg;
                let mut effective_dsp = dsp_config.clone();
                if output_config.profile == OutputProfile::BitPerfect {
                    effective_dsp.bit_perfect_bypass = true;
                }
                if needs_reopen && let Some(dec) = decoder.as_ref() {
                    let was_playing = std::mem::take(&mut resume_after_output_reconfig);
                    if let Some(old_out) = active_output.take() {
                        old_out.stream.stop();
                    }
                    let fmt = dec.source_format();
                    let pcm_spec = expected_pcm_spec(&fmt);
                    match open_negotiated_output(
                        backend.as_ref(),
                        &pcm_spec,
                        &output_config,
                        volume,
                        muted,
                    ) {
                        Ok(out) => {
                            dsp.reset();
                            dsp.update_config(effective_dsp, fmt.sample_rate_hz);
                            let status = out.stream.status();
                            let diag = build_bit_perfect_diagnostics(
                                &fmt,
                                &pcm_spec,
                                &output_config,
                                &out.negotiated,
                            );
                            let ring_bytes = out.ring_bytes;
                            active_output = Some(out);
                            update_snapshot(&snapshot, |s| {
                                s.state = if was_playing {
                                    PlaybackState::Playing
                                } else {
                                    PlaybackState::Paused
                                };
                                s.output_attached = true;
                                s.output_status = Some(status);
                                s.diagnostics = Some(diag);
                                s.ring_buffer_bytes = ring_bytes;
                            });
                            if was_playing {
                                pending_cmd = Some(PlaybackEngineCommand::Play);
                            }
                        }
                        Err(err) => {
                            update_snapshot(&snapshot, |s| {
                                s.state = PlaybackState::Error(err.to_string());
                                s.output_attached = false;
                                s.output_status = Some(OutputStatus {
                                    connected: false,
                                    backend: backend.kind(),
                                    mode: output_config.mode,
                                    last_error: Some(err.to_string()),
                                    ..Default::default()
                                });
                            });
                        }
                    }
                } else {
                    let sr = active_output
                        .as_ref()
                        .map(|o| o.negotiated.sample_rate_hz)
                        .unwrap_or(48_000);
                    dsp.update_config(effective_dsp, sr);
                    if std::mem::take(&mut resume_after_output_reconfig) {
                        pending_cmd = Some(PlaybackEngineCommand::Play);
                    }
                }
            }
            PlaybackEngineCommand::SetDspConfig(cfg) => {
                dsp_config = cfg;
                let mut effective_dsp = dsp_config.clone();
                if output_config.profile == OutputProfile::BitPerfect {
                    effective_dsp.bit_perfect_bypass = true;
                }
                let sr = active_output
                    .as_ref()
                    .map(|o| o.negotiated.sample_rate_hz)
                    .unwrap_or(48_000);
                dsp.update_config(effective_dsp, sr);
            }
            PlaybackEngineCommand::LoadTrack { track, stream } => {
                if let Some(prev) = current_cancel.take() {
                    prev.cancel();
                }
                if let Some(out) = active_output.take() {
                    out.stream.stop();
                }
                decoder = None;
                dsp.reset();
                dsp_scratch.clear();
                dsp_scratch.shrink_to_fit();

                let cancel = CancellationToken::new();
                if let Ok(mut g) = active_cancel.lock() {
                    *g = Some(cancel.clone());
                }
                current_cancel = Some(cancel.clone());

                update_snapshot(&snapshot, |s| {
                    s.state = PlaybackState::Loading;
                    s.current_track = Some((*track).clone());
                    s.source_format = None;
                    s.position_secs = 0.0;
                    s.duration_secs = stream.metadata.duration_secs;
                    s.output_attached = false;
                    s.output_status = None;
                    s.diagnostics = None;
                    s.decoded_frames_total = 0;
                });

                let opened = decoder_registry.open_with_fallback(
                    || {
                        open_media_source(
                            &stream,
                            Arc::clone(&proxy_router),
                            rt_handle.clone(),
                            cancel.clone(),
                        )
                    },
                    cancel.clone(),
                );

                match opened {
                    Ok((dec, probe)) => {
                        let fmt = probe.source_format;
                        let pcm_spec = expected_pcm_spec(&fmt);
                        let dur = fmt.duration_secs.or(stream.metadata.duration_secs);

                        match open_negotiated_output(
                            backend.as_ref(),
                            &pcm_spec,
                            &output_config,
                            volume,
                            muted,
                        ) {
                            Ok(out) => {
                                let mut effective_dsp = dsp_config.clone();
                                if output_config.profile == OutputProfile::BitPerfect {
                                    effective_dsp.bit_perfect_bypass = true;
                                }
                                dsp.reset();
                                dsp.update_config(effective_dsp, fmt.sample_rate_hz);
                                let status = out.stream.status();
                                let diag = build_bit_perfect_diagnostics(
                                    &fmt,
                                    &pcm_spec,
                                    &output_config,
                                    &out.negotiated,
                                );
                                let ring_bytes = out.ring_bytes;
                                decoder = Some(dec);
                                active_output = Some(out);
                                update_snapshot(&snapshot, |s| {
                                    s.state = PlaybackState::Ready;
                                    s.source_format = Some(fmt);
                                    s.duration_secs = dur;
                                    s.output_attached = true;
                                    s.output_status = Some(status);
                                    s.diagnostics = Some(diag);
                                    s.ring_buffer_bytes = ring_bytes;
                                    s.pcm_scratch_bytes =
                                        dsp_scratch.capacity() * std::mem::size_of::<f32>();
                                });
                            }
                            Err(err) => {
                                update_snapshot(&snapshot, |s| {
                                    s.state = PlaybackState::Error(err.to_string());
                                    s.source_format = Some(fmt);
                                    s.duration_secs = dur;
                                    s.output_attached = false;
                                    s.output_status = Some(OutputStatus {
                                        connected: false,
                                        backend: backend.kind(),
                                        mode: output_config.mode,
                                        last_error: Some(err.to_string()),
                                        ..Default::default()
                                    });
                                });
                            }
                        }
                    }
                    Err(err) => {
                        update_snapshot(&snapshot, |s| {
                            s.state = PlaybackState::Error(err.to_string());
                        });
                    }
                }
            }
            PlaybackEngineCommand::Play => {
                let Some(dec) = decoder.as_mut() else {
                    continue;
                };
                let disconnected = active_output
                    .as_ref()
                    .is_none_or(|o| o.shared.is_disconnected());
                if disconnected {
                    if let Some(old_out) = active_output.take() {
                        old_out.stream.stop();
                    }
                    let fmt = dec.source_format();
                    let pcm_spec = expected_pcm_spec(&fmt);
                    match open_negotiated_output(
                        backend.as_ref(),
                        &pcm_spec,
                        &output_config,
                        volume,
                        muted,
                    ) {
                        Ok(out) => {
                            let mut effective_dsp = dsp_config.clone();
                            if output_config.profile == OutputProfile::BitPerfect {
                                effective_dsp.bit_perfect_bypass = true;
                            }
                            dsp.reset();
                            dsp.update_config(effective_dsp, fmt.sample_rate_hz);
                            let diag = build_bit_perfect_diagnostics(
                                &fmt,
                                &pcm_spec,
                                &output_config,
                                &out.negotiated,
                            );
                            let ring_bytes = out.ring_bytes;
                            active_output = Some(out);
                            update_snapshot(&snapshot, |s| {
                                s.output_attached = true;
                                s.diagnostics = Some(diag);
                                s.ring_buffer_bytes = ring_bytes;
                            });
                        }
                        Err(err) => {
                            update_snapshot(&snapshot, |s| {
                                s.state = PlaybackState::Error(err.to_string());
                                s.output_attached = false;
                            });
                            continue;
                        }
                    }
                }
                let Some(out) = active_output.as_mut() else {
                    continue;
                };
                out.stream.resume();
                let mut stream_status = out.stream.status();
                update_snapshot(&snapshot, |s| {
                    s.state = PlaybackState::Playing;
                    s.output_status = Some(stream_status);
                });

                let mut eof_reached = false;
                loop {
                    if let Ok(next_cmd) = cmd_rx.try_recv() {
                        match next_cmd {
                            PlaybackEngineCommand::SetVolume(v) => {
                                volume = v.clamp(0.0, 1.0);
                                out.stream.set_volume(volume);
                            }
                            PlaybackEngineCommand::SetMuted(m) => {
                                muted = m;
                                out.stream.set_muted(muted);
                            }
                            PlaybackEngineCommand::SetDspConfig(cfg) => {
                                dsp_config = cfg;
                                let mut effective_dsp = dsp_config.clone();
                                if output_config.profile == OutputProfile::BitPerfect {
                                    effective_dsp.bit_perfect_bypass = true;
                                }
                                dsp.update_config(
                                    effective_dsp,
                                    dec.source_format().sample_rate_hz,
                                );
                            }
                            PlaybackEngineCommand::Pause => {
                                out.stream.pause();
                                stream_status = out.stream.status();
                                update_snapshot(&snapshot, |s| {
                                    s.state = PlaybackState::Paused;
                                    s.output_status = Some(stream_status);
                                });
                                break;
                            }
                            PlaybackEngineCommand::Stop | PlaybackEngineCommand::Cancel => {
                                pending_cmd = Some(next_cmd);
                                break;
                            }
                            PlaybackEngineCommand::Seek(target) => {
                                update_snapshot(&snapshot, |s| s.state = PlaybackState::Seeking);
                                match dec.seek(target) {
                                    Ok(actual) => {
                                        out.stream.request_flush();
                                        if let Some(r) = out.resampler.as_mut() {
                                            r.reset();
                                        }
                                        out.shared.reset_played_frames(0);
                                        out.seek_base_secs = actual;
                                        eof_reached = false;
                                        update_snapshot(&snapshot, |s| {
                                            s.position_secs = actual;
                                            s.state = PlaybackState::Playing;
                                        });
                                    }
                                    Err(e) => {
                                        out.stream.pause();
                                        update_snapshot(&snapshot, |s| {
                                            s.state = PlaybackState::Error(e.to_string());
                                        });
                                        break;
                                    }
                                }
                            }
                            PlaybackEngineCommand::SetOutputConfig(cfg) => {
                                resume_after_output_reconfig = true;
                                pending_cmd = Some(PlaybackEngineCommand::SetOutputConfig(cfg));
                                break;
                            }
                            other => {
                                pending_cmd = Some(other);
                                break;
                            }
                        }
                    }

                    if out.shared.is_disconnected() {
                        let msg = out
                            .shared
                            .last_error()
                            .unwrap_or_else(|| "audio output disconnected".to_string());
                        stream_status = out.stream.status();
                        update_snapshot(&snapshot, |s| {
                            s.state = PlaybackState::Error(msg);
                            s.output_attached = false;
                            s.output_status = Some(stream_status);
                        });
                        break;
                    }

                    if eof_reached {
                        // Wait briefly for remaining ring samples to drain or for a new command.
                        if out.prod.vacant_len() + 256 >= out.ring_capacity_samples {
                            out.stream.pause();
                            stream_status = out.stream.status();
                            update_snapshot(&snapshot, |s| {
                                s.state = PlaybackState::Ended;
                                s.output_status = Some(stream_status);
                            });
                            break;
                        }
                        thread::sleep(Duration::from_millis(10));
                        continue;
                    }

                    if out.prod.vacant_len() < RING_BACKPRESSURE_THRESHOLD {
                        stream_status = out.stream.status();
                        let pos = out.seek_base_secs
                            + (out.shared.played_frames() as f64
                                / f64::from(out.negotiated.sample_rate_hz.max(1)));
                        update_snapshot(&snapshot, |s| {
                            s.position_secs = pos;
                            s.output_status = Some(stream_status);
                        });
                        thread::sleep(Duration::from_millis(4));
                        continue;
                    }

                    match dec.decode_next_packet() {
                        Ok(Some(mut raw_buf)) => {
                            dsp.process_pcm_buffer_in_place(&mut raw_buf, &mut dsp_scratch);
                            let telemetry = dsp.telemetry();
                            if let Some(r) = out.resampler.as_mut() {
                                match r.process(&raw_buf) {
                                    Ok(buffers) => {
                                        for b in &buffers {
                                            let needed = b.frames.saturating_mul(usize::from(
                                                out.negotiated.channels,
                                            ));
                                            while out.prod.vacant_len() < needed
                                                && !out.shared.is_disconnected()
                                            {
                                                thread::sleep(Duration::from_millis(2));
                                            }
                                            push_pcm_buffer(
                                                &mut out.prod,
                                                b,
                                                out.negotiated.channels,
                                                out.negotiated.sample_format,
                                            );
                                            update_snapshot(&snapshot, |s| {
                                                s.decoded_frames_total = s
                                                    .decoded_frames_total
                                                    .saturating_add(b.frames as u64);
                                            });
                                        }
                                    }
                                    Err(err) => {
                                        out.stream.pause();
                                        update_snapshot(&snapshot, |s| {
                                            s.state = PlaybackState::Error(err.to_string());
                                        });
                                        break;
                                    }
                                }
                            } else {
                                let needed = raw_buf
                                    .frames
                                    .saturating_mul(usize::from(out.negotiated.channels));
                                while out.prod.vacant_len() < needed
                                    && !out.shared.is_disconnected()
                                {
                                    thread::sleep(Duration::from_millis(2));
                                }
                                push_pcm_buffer(
                                    &mut out.prod,
                                    &raw_buf,
                                    out.negotiated.channels,
                                    out.negotiated.sample_format,
                                );
                                update_snapshot(&snapshot, |s| {
                                    s.decoded_frames_total = s
                                        .decoded_frames_total
                                        .saturating_add(raw_buf.frames as u64);
                                });
                            }
                            let scratch_bytes = dsp_scratch.capacity() * std::mem::size_of::<f32>();
                            let pos = out.seek_base_secs
                                + (out.shared.played_frames() as f64
                                    / f64::from(out.negotiated.sample_rate_hz.max(1)));
                            stream_status = out.stream.status();
                            update_snapshot(&snapshot, |s| {
                                s.position_secs = pos;
                                s.output_status = Some(stream_status);
                                s.dsp_telemetry = telemetry;
                                s.pcm_scratch_bytes = scratch_bytes;
                            });
                        }
                        Ok(None) => {
                            if let Some(r) = out.resampler.as_mut()
                                && let Ok(Some(tail)) = r.flush(0.0)
                            {
                                let needed = tail
                                    .frames
                                    .saturating_mul(usize::from(out.negotiated.channels));
                                while out.prod.vacant_len() < needed
                                    && !out.shared.is_disconnected()
                                {
                                    thread::sleep(Duration::from_millis(2));
                                }
                                push_pcm_buffer(
                                    &mut out.prod,
                                    &tail,
                                    out.negotiated.channels,
                                    out.negotiated.sample_format,
                                );
                            }
                            eof_reached = true;
                        }
                        Err(err) => {
                            out.stream.pause();
                            stream_status = out.stream.status();
                            update_snapshot(&snapshot, |s| {
                                s.state = PlaybackState::Error(err.to_string());
                                s.output_status = Some(stream_status);
                            });
                            break;
                        }
                    }
                }
            }
            PlaybackEngineCommand::Pause => {
                if let Some(out) = active_output.as_ref() {
                    out.stream.pause();
                }
                update_snapshot(&snapshot, |s| {
                    if matches!(s.state, PlaybackState::Playing | PlaybackState::Ready) {
                        s.state = PlaybackState::Paused;
                    }
                });
            }
            PlaybackEngineCommand::Stop | PlaybackEngineCommand::Cancel => {
                if let Some(prev) = current_cancel.take() {
                    prev.cancel();
                }
                if let Some(out) = active_output.take() {
                    out.stream.stop();
                }
                decoder = None;
                dsp.reset();
                dsp_scratch.clear();
                dsp_scratch.shrink_to_fit();
                update_snapshot(&snapshot, |s| {
                    s.state = PlaybackState::Idle;
                    s.position_secs = 0.0;
                    s.output_attached = false;
                    s.output_status = None;
                    s.diagnostics = None;
                    s.decoded_frames_total = 0;
                    s.ring_buffer_bytes = 0;
                    s.pcm_scratch_bytes = 0;
                });
            }
            PlaybackEngineCommand::Seek(target) => {
                if let Some(dec) = decoder.as_mut() {
                    update_snapshot(&snapshot, |s| s.state = PlaybackState::Seeking);
                    match dec.seek(target) {
                        Ok(actual) => {
                            if let Some(out) = active_output.as_mut() {
                                out.stream.request_flush();
                                if let Some(r) = out.resampler.as_mut() {
                                    r.reset();
                                }
                                out.shared.reset_played_frames(0);
                                out.seek_base_secs = actual;
                            }
                            update_snapshot(&snapshot, |s| {
                                s.position_secs = actual;
                                s.state = PlaybackState::Paused;
                            });
                        }
                        Err(err) => {
                            update_snapshot(&snapshot, |s| {
                                s.state = PlaybackState::Error(err.to_string());
                            });
                        }
                    }
                }
            }
            PlaybackEngineCommand::NextTrack => {
                if let Some(out) = active_output.take() {
                    out.stream.stop();
                }
                decoder = None;
                dsp.reset();
                dsp_scratch.clear();
                dsp_scratch.shrink_to_fit();
                update_snapshot(&snapshot, |s| {
                    s.state = PlaybackState::Ended;
                    s.output_attached = false;
                    s.ring_buffer_bytes = 0;
                    s.pcm_scratch_bytes = 0;
                });
            }
        }
    }

    if let Some(out) = active_output.take() {
        out.stream.stop();
    }
}

fn open_negotiated_output(
    backend: &dyn AudioOutputBackend,
    pcm_spec: &bitchord_audio_engine::PcmSpec,
    config: &AudioOutputConfig,
    volume: f32,
    muted: bool,
) -> Result<ActiveOutput, OutputError> {
    let all_devices = backend.enumerate_devices()?;
    let matching_mode: Vec<AudioOutputDevice> = all_devices
        .into_iter()
        .filter(|d| d.supported_modes.contains(&config.mode))
        .collect();

    if matching_mode.is_empty() {
        return Err(OutputError::DeviceNotFound(format!(
            "no audio output device supports {} mode",
            config.mode
        )));
    }

    let device = if let Some(ref pref) = config.preferred_device_id {
        matching_mode
            .iter()
            .find(|d| &d.id == pref || &d.name == pref)
            .cloned()
            .ok_or_else(|| OutputError::DeviceNotFound(pref.clone()))?
    } else {
        matching_mode
            .iter()
            .find(|d| d.is_default)
            .cloned()
            .unwrap_or_else(|| matching_mode[0].clone())
    };

    let negotiated = negotiate_output_format(pcm_spec, &device, config)?;
    let resampler = if negotiated.resampling_required {
        Some(PcmResampler::new(
            pcm_spec.sample_rate_hz,
            negotiated.sample_rate_hz,
            pcm_spec.channels,
        )?)
    } else {
        None
    };
    let ring_capacity_samples =
        compute_ring_capacity_samples(negotiated.sample_rate_hz, negotiated.channels);
    let ring_bytes = ring_capacity_samples.saturating_mul(std::mem::size_of::<f32>());
    let (prod, cons) = create_pcm_ring(negotiated.sample_format, ring_capacity_samples);
    let shared = Arc::new(OutputSharedState::new(
        volume,
        muted,
        config.bypass_software_volume,
    ));
    let stream = backend.open_stream(&device, &negotiated, cons, Arc::clone(&shared))?;

    Ok(ActiveOutput {
        stream,
        prod,
        shared,
        negotiated,
        resampler,
        seek_base_secs: 0.0,
        ring_capacity_samples,
        ring_bytes,
    })
}

fn expected_pcm_spec(fmt: &SourceAudioFormat) -> PcmSpec {
    let sample_format = match fmt.bits_per_sample {
        Some(16) => SampleFormat::S16,
        Some(24) => SampleFormat::S24,
        Some(32) => SampleFormat::S32,
        _ => SampleFormat::F32,
    };
    PcmSpec {
        sample_rate_hz: fmt.sample_rate_hz,
        channels: fmt.channels,
        channel_layout: fmt.channel_layout,
        sample_format,
        valid_bit_depth: fmt.bits_per_sample,
        interleaved: true,
    }
}

fn update_snapshot(
    snapshot: &Arc<RwLock<PlaybackStatusSnapshot>>,
    f: impl FnOnce(&mut PlaybackStatusSnapshot),
) {
    if let Ok(mut w) = snapshot.write() {
        f(&mut w);
    }
}
