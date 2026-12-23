use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bitchord_audio_output::{
    AudioOutputBackend, AudioOutputDevice, AudioOutputStream, DeviceFormatRange,
    NegotiatedOutputFormat, OutputBackendKind, OutputError, OutputMode, OutputSampleFormat,
    OutputSharedState, OutputStatus, PcmRingConsumer, fill_f32_output, fill_i16_output,
    fill_i32_output,
};
use bitchord_playback::{PlaybackController, PlaybackEngineCommand, PlaybackQueue, PlaybackState};
use bitchord_streaming::addon::{AddonClient, AddonConfig, AddonProvider};
use bitchord_streaming::{
    AudioCodec, AudioStreamMeta, MusicSource, ProxyRouter, QualityTier, ResolvedStream, SourceKind,
    SourceResolver, SourceTrack, StreamRequest, StreamTarget,
};
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

struct MockOutputBackend;

impl AudioOutputBackend for MockOutputBackend {
    fn kind(&self) -> OutputBackendKind {
        OutputBackendKind::Mock
    }

    fn enumerate_devices(&self) -> Result<Vec<AudioOutputDevice>, OutputError> {
        Ok(vec![AudioOutputDevice {
            id: "mock:default".into(),
            name: "Mock Studio DAC".into(),
            backend: OutputBackendKind::Mock,
            is_default: true,
            supported_modes: vec![OutputMode::Shared, OutputMode::Exclusive],
            supported_formats: vec![
                DeviceFormatRange {
                    channels: 2,
                    min_sample_rate_hz: 44_100,
                    max_sample_rate_hz: 192_000,
                    sample_format: OutputSampleFormat::I16,
                },
                DeviceFormatRange {
                    channels: 2,
                    min_sample_rate_hz: 44_100,
                    max_sample_rate_hz: 192_000,
                    sample_format: OutputSampleFormat::F32,
                },
            ],
        }])
    }

    fn open_stream(
        &self,
        device: &AudioOutputDevice,
        negotiated: &NegotiatedOutputFormat,
        mut consumer: PcmRingConsumer,
        shared: Arc<OutputSharedState>,
    ) -> Result<Box<dyn AudioOutputStream>, OutputError> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);
        let shared_clone = Arc::clone(&shared);
        let ch = usize::from(negotiated.channels);
        let fmt = negotiated.sample_format;

        let join = thread::spawn(move || {
            let mut f32_buf = [0.0_f32; 512];
            let mut i16_buf = [0_i16; 512];
            let mut i32_buf = [0_i32; 512];
            while !stop_clone.load(Ordering::Acquire) {
                match (fmt, &mut consumer) {
                    (OutputSampleFormat::F32, PcmRingConsumer::F32(c)) => {
                        fill_f32_output(c, &mut f32_buf, ch, &shared_clone);
                    }
                    (OutputSampleFormat::I16, PcmRingConsumer::I32(c)) => {
                        fill_i16_output(c, &mut i16_buf, ch, &shared_clone);
                    }
                    (_, PcmRingConsumer::I32(c)) => {
                        fill_i32_output(c, &mut i32_buf, ch, &shared_clone);
                    }
                    _ => {}
                }
                thread::sleep(Duration::from_millis(5));
            }
        });

        Ok(Box::new(MockOutputStream {
            device_name: device.name.clone(),
            negotiated: negotiated.clone(),
            shared,
            stop_flag,
            join: Some(join),
        }))
    }
}

struct MockOutputStream {
    device_name: String,
    negotiated: NegotiatedOutputFormat,
    shared: Arc<OutputSharedState>,
    stop_flag: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl AudioOutputStream for MockOutputStream {
    fn negotiated_format(&self) -> &NegotiatedOutputFormat {
        &self.negotiated
    }

    fn status(&self) -> OutputStatus {
        OutputStatus {
            connected: !self.shared.is_disconnected(),
            device_name: self.device_name.clone(),
            backend: OutputBackendKind::Mock,
            mode: self.negotiated.mode,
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
    }

    fn resume(&self) {
        self.shared.set_paused(false);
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

    fn stop(mut self: Box<Self>) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for MockOutputStream {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("audio-engine")
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn sample_track(id: &str) -> SourceTrack {
    SourceTrack {
        source_id: "local".into(),
        source_kind: SourceKind::Local,
        track_id: id.into(),
        track_key: format!("local:{id}"),
        title: format!("Track {id}"),
        artist: "Test Artist".into(),
        album: "Test Album".into(),
        duration_secs: Some(1),
        artwork_url: None,
        format_hint: Some("flac".into()),
        quality_hint: Some("LOSSLESS".into()),
        provider: Some("Local".into()),
        is_atmos: false,
        is_hi_res: false,
        fallback_stream_url: None,
        artist_id: None,
    }
}

fn sample_stream(file: &str) -> ResolvedStream {
    ResolvedStream {
        source_id: "local".into(),
        source_kind: SourceKind::Local,
        track_key: format!("local:{file}"),
        target: StreamTarget::LocalPath(fixture_path(file)),
        headers: BTreeMap::new(),
        metadata: AudioStreamMeta {
            codec: AudioCodec::Flac,
            seekable: true,
            ..Default::default()
        },
        resolved_at: Instant::now(),
        ttl: Duration::from_secs(60),
    }
}

#[test]
fn queue_navigation_and_clear() {
    let mut q = PlaybackQueue::default();
    assert!(q.is_empty());

    q.enqueue(sample_track("1"));
    q.enqueue(sample_track("2"));
    assert_eq!(q.len(), 2);
    assert_eq!(q.current().unwrap().track_id, "1");
    assert_eq!(q.advance_next().unwrap().track_id, "2");
    assert!(q.advance_next().is_none());
    assert_eq!(q.move_previous().unwrap().track_id, "1");
    q.clear();
    assert!(q.is_empty());

    // Test set_items, jump_to, and advance_with_repeat (Off, RepeatAll, RepeatOne, Shuffle)
    q.set_items(
        vec![sample_track("a"), sample_track("b"), sample_track("c")],
        0,
    );
    assert_eq!(q.jump_to(1).unwrap().track_id, "b");
    assert_eq!(q.advance_with_repeat(2, false).unwrap().track_id, "b"); // RepeatOne
    assert_eq!(q.advance_with_repeat(0, false).unwrap().track_id, "c"); // Off -> c
    assert!(q.advance_with_repeat(0, false).is_none()); // End of queue
    assert_eq!(q.advance_with_repeat(1, false).unwrap().track_id, "a"); // RepeatAll wraps
    assert!(q.advance_with_repeat(0, true).is_some()); // Shuffle moves to another track
}

#[tokio::test]
async fn end_to_end_mock_addon_progressive_http_and_local_wav_hires_playback() {
    let flac_bytes = std::fs::read(fixture_path("sine_16bit_44100.flac")).unwrap();
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/manifest.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "mock-addon",
            "name": "Mock Hi-Res Addon",
            "version": "1.0.0",
            "resources": ["search", "stream"],
            "auth": { "required": false }
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "tracks": [{
                "id": "trk-1",
                "title": "Addon Test Tone",
                "artist": "BitChord",
                "album": "Fixtures",
                "duration": 1,
                "format": "flac",
                "quality": "LOSSLESS"
            }]
        })))
        .mount(&server)
        .await;

    let stream_url = format!("{}/audio/test.flac", server.uri());
    Mock::given(method("GET"))
        .and(path("/stream/trk-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "url": stream_url,
            "mimeType": "audio/flac",
            "codec": "flac",
            "sampleRate": 44100,
            "bitDepth": 16,
            "channels": 2,
            "seekable": true,
            "contentLength": flac_bytes.len()
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/audio/test.flac"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("accept-ranges", "bytes")
                .insert_header("content-length", flac_bytes.len().to_string().as_str())
                .set_body_bytes(flac_bytes),
        )
        .mount(&server)
        .await;

    let proxy = Arc::new(ProxyRouter::default());
    let addon = AddonClient::new(
        AddonConfig {
            id: "mock-addon".into(),
            raw_url: server.uri(),
            picked_quality: None,
            enabled: true,
        },
        reqwest::Client::new(),
        "0.1.0",
        None,
    )
    .unwrap();
    let provider = Arc::new(AddonProvider::new(Arc::new(addon), "0.1.0"));
    let resolver = SourceResolver::new(vec![provider as Arc<dyn MusicSource>]);
    let search = resolver
        .search_all("tone", &StreamRequest::default(), CancellationToken::new())
        .await;
    assert_eq!(search.tracks.len(), 1);

    let track = search.tracks[0].clone();
    let resolved = resolver
        .resolve_track(
            &track,
            &StreamRequest {
                quality_tier: QualityTier::Lossless,
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let ctrl = PlaybackController::with_backend(
        proxy,
        tokio::runtime::Handle::current(),
        Arc::new(MockOutputBackend),
    );
    ctrl.send(PlaybackEngineCommand::LoadTrack {
        track: Box::new(track),
        stream: Box::new(resolved),
    });
    for _ in 0..40 {
        if ctrl.snapshot().state == PlaybackState::Ready {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(ctrl.snapshot().state, PlaybackState::Ready);
    assert!(ctrl.snapshot().output_attached);

    ctrl.send(PlaybackEngineCommand::Play);
    for _ in 0..80 {
        if ctrl.snapshot().state == PlaybackState::Ended {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(ctrl.snapshot().state, PlaybackState::Ended);

    // Also verify 24-bit/192kHz local FLAC and local WAV playback
    for (file, expected_rate) in [
        ("sine_24bit_192000.flac", 192_000_u32),
        ("sine_16bit_48000.wav", 48_000_u32),
    ] {
        let mut st = sample_stream(file);
        if file.ends_with(".wav") {
            st.metadata.codec = AudioCodec::Wav;
        }
        ctrl.send(PlaybackEngineCommand::LoadTrack {
            track: Box::new(sample_track(file)),
            stream: Box::new(st),
        });
        for _ in 0..40 {
            let snap = ctrl.snapshot();
            if snap.state == PlaybackState::Ready
                && snap.current_track.as_ref().map(|t| t.track_id.as_str()) == Some(file)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let snap = ctrl.snapshot();
        assert_eq!(snap.state, PlaybackState::Ready);
        assert_eq!(
            snap.source_format.as_ref().unwrap().sample_rate_hz,
            expected_rate
        );
    }
}

#[tokio::test]
async fn controller_loads_decodes_seeks_stops_and_recovers_from_error() {
    let ctrl = PlaybackController::with_backend(
        Arc::new(ProxyRouter::default()),
        tokio::runtime::Handle::current(),
        Arc::new(MockOutputBackend),
    );
    assert_eq!(ctrl.snapshot().state, PlaybackState::Idle);
    assert!(!ctrl.snapshot().output_attached);

    // Load valid 16-bit FLAC
    ctrl.send(PlaybackEngineCommand::LoadTrack {
        track: Box::new(sample_track("1")),
        stream: Box::new(sample_stream("sine_16bit_44100.flac")),
    });

    for _ in 0..40 {
        if ctrl.snapshot().state == PlaybackState::Ready {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let snap = ctrl.snapshot();
    assert_eq!(snap.state, PlaybackState::Ready);
    assert_eq!(snap.source_format.as_ref().unwrap().sample_rate_hz, 44_100);
    assert!(snap.output_attached);
    assert_eq!(
        snap.output_status.as_ref().unwrap().device_name,
        "Mock Studio DAC"
    );

    // Seek while paused/ready
    ctrl.send(PlaybackEngineCommand::Seek(0.2));
    for _ in 0..40 {
        if matches!(ctrl.snapshot().state, PlaybackState::Paused) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(ctrl.snapshot().state, PlaybackState::Paused);

    // Play to end of fixture
    ctrl.send(PlaybackEngineCommand::Play);
    for _ in 0..80 {
        if ctrl.snapshot().state == PlaybackState::Ended {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(ctrl.snapshot().state, PlaybackState::Ended);
    assert!(ctrl.snapshot().decoded_frames_total > 0);

    // Stop resets to Idle and detaches output
    ctrl.send(PlaybackEngineCommand::Stop);
    for _ in 0..40 {
        if ctrl.snapshot().state == PlaybackState::Idle {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(ctrl.snapshot().state, PlaybackState::Idle);
    assert!(!ctrl.snapshot().output_attached);

    // Load nonexistent file -> Error state, then recover by loading valid file
    ctrl.send(PlaybackEngineCommand::LoadTrack {
        track: Box::new(sample_track("bad")),
        stream: Box::new(sample_stream("does_not_exist.flac")),
    });
    for _ in 0..40 {
        if matches!(ctrl.snapshot().state, PlaybackState::Error(_)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(matches!(ctrl.snapshot().state, PlaybackState::Error(_)));

    ctrl.send(PlaybackEngineCommand::LoadTrack {
        track: Box::new(sample_track("ok")),
        stream: Box::new(sample_stream("sine_16bit_44100.flac")),
    });
    for _ in 0..40 {
        if ctrl.snapshot().state == PlaybackState::Ready {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(ctrl.snapshot().state, PlaybackState::Ready);
}
