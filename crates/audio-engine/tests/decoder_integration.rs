use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bitchord_audio_engine::{
    AudioDecoder, DecodeError, PcmSamples, SampleFormat, open_media_source,
};
use bitchord_streaming::{
    AudioCodec, AudioStreamMeta, ProxyRouter, ResolvedStream, SourceKind, StreamTarget,
};
use symphonia::core::io::MediaSource;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header_exists, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn local_stream(name: &str) -> ResolvedStream {
    ResolvedStream {
        source_id: "local".into(),
        source_kind: SourceKind::Local,
        track_key: format!("local:{name}"),
        target: StreamTarget::LocalPath(fixture_path(name)),
        headers: BTreeMap::new(),
        metadata: AudioStreamMeta::default(),
        resolved_at: Instant::now(),
        ttl: Duration::from_secs(60),
    }
}

struct BytesMediaSource {
    cursor: Cursor<Vec<u8>>,
    seekable: bool,
}

impl std::io::Read for BytesMediaSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.cursor.read(buf)
    }
}

impl std::io::Seek for BytesMediaSource {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        if !self.seekable {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "not seekable",
            ));
        }
        self.cursor.seek(pos)
    }
}

impl MediaSource for BytesMediaSource {
    fn is_seekable(&self) -> bool {
        self.seekable
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.cursor.get_ref().len() as u64)
    }
}

#[tokio::test]
async fn decodes_flac_24bit_96khz_without_downsampling_or_truncation() {
    let rt = tokio::runtime::Handle::current();
    let router = Arc::new(ProxyRouter::default());
    let cancel = CancellationToken::new();

    let (ms, ext) = open_media_source(
        &local_stream("sine_24bit_96000.flac"),
        router,
        rt,
        cancel.clone(),
    )
    .unwrap();
    let mut dec = AudioDecoder::open(ms, ext.as_deref(), cancel).unwrap();

    let fmt = dec.source_format().clone();
    assert_eq!(fmt.codec, AudioCodec::Flac);
    assert_eq!(fmt.sample_rate_hz, 96_000);
    assert_eq!(fmt.channels, 2);
    assert_eq!(fmt.bits_per_sample, Some(24));

    let buf = dec.decode_next_packet().unwrap().unwrap();
    assert_eq!(buf.spec.sample_rate_hz, 96_000);
    assert_eq!(buf.spec.valid_bit_depth, Some(24));
    assert!(matches!(buf.samples, PcmSamples::I32(_)));
}

#[tokio::test]
async fn decodes_flac_16bit_44100_preserving_integer_samples() {
    let rt = tokio::runtime::Handle::current();
    let router = Arc::new(ProxyRouter::default());
    let cancel = CancellationToken::new();

    let (ms, ext) = open_media_source(
        &local_stream("sine_16bit_44100.flac"),
        router,
        rt,
        cancel.clone(),
    )
    .unwrap();
    let mut dec = AudioDecoder::open(ms, ext.as_deref(), cancel).unwrap();

    let fmt = dec.source_format().clone();
    assert_eq!(fmt.codec, AudioCodec::Flac);
    assert_eq!(fmt.sample_rate_hz, 44_100);
    assert_eq!(fmt.channels, 2);
    assert_eq!(fmt.bits_per_sample, Some(16));
    assert!(fmt.duration_secs.unwrap() > 0.20);
    assert!(fmt.seekable);

    let mut total_frames = 0usize;
    while let Some(buf) = dec.decode_next_packet().unwrap() {
        assert_eq!(buf.spec.sample_rate_hz, 44_100);
        assert_eq!(buf.spec.channels, 2);
        assert_eq!(buf.spec.sample_format, SampleFormat::S32);
        assert_eq!(buf.spec.valid_bit_depth, Some(16));
        assert!(matches!(buf.samples, PcmSamples::I32(_)));
        total_frames += buf.frames;
    }
    assert!(total_frames >= 10_000);
}

#[tokio::test]
async fn decodes_flac_24bit_192khz_without_downsampling_or_truncation() {
    let rt = tokio::runtime::Handle::current();
    let router = Arc::new(ProxyRouter::default());
    let cancel = CancellationToken::new();

    let (ms, ext) = open_media_source(
        &local_stream("sine_24bit_192000.flac"),
        router,
        rt,
        cancel.clone(),
    )
    .unwrap();
    let mut dec = AudioDecoder::open(ms, ext.as_deref(), cancel).unwrap();

    let fmt = dec.source_format().clone();
    assert_eq!(fmt.codec, AudioCodec::Flac);
    assert_eq!(fmt.sample_rate_hz, 192_000);
    assert_eq!(fmt.channels, 2);
    assert_eq!(fmt.bits_per_sample, Some(24));

    let first = dec.decode_next_packet().unwrap().expect("first packet");
    assert_eq!(first.spec.sample_rate_hz, 192_000);
    assert_eq!(first.spec.sample_format, SampleFormat::S32);
    assert_eq!(first.spec.valid_bit_depth, Some(24));
    assert!(matches!(first.samples, PcmSamples::I32(_)));
}

#[tokio::test]
async fn decodes_wav_mp3_aac_and_vorbis_fixtures() {
    let rt = tokio::runtime::Handle::current();
    let router = Arc::new(ProxyRouter::default());

    for (file, expected_codec, expected_rate) in [
        ("sine_16bit_48000.wav", AudioCodec::Wav, 48_000),
        ("sine_44100.mp3", AudioCodec::Mp3, 44_100),
        ("sine_44100.m4a", AudioCodec::Aac, 44_100),
        ("sine_44100.ogg", AudioCodec::Vorbis, 44_100),
    ] {
        let cancel = CancellationToken::new();
        let (ms, ext) = open_media_source(
            &local_stream(file),
            router.clone(),
            rt.clone(),
            cancel.clone(),
        )
        .unwrap();
        let mut dec = AudioDecoder::open(ms, ext.as_deref(), cancel).unwrap();
        assert_eq!(dec.source_format().codec, expected_codec, "file={file}");
        assert_eq!(
            dec.source_format().sample_rate_hz,
            expected_rate,
            "file={file}"
        );

        let mut total_frames = 0usize;
        while let Some(buf) = dec.decode_next_packet().unwrap() {
            assert_eq!(buf.spec.sample_rate_hz, expected_rate);
            assert_eq!(buf.spec.channels, 2);
            total_frames += buf.frames;
        }
        assert!(total_frames > 0, "no frames decoded for {file}");
    }
}

#[tokio::test]
async fn seek_and_non_seekable_and_cancellation() {
    let rt = tokio::runtime::Handle::current();
    let router = Arc::new(ProxyRouter::default());
    let cancel = CancellationToken::new();

    // Seekable FLAC
    let (ms, ext) = open_media_source(
        &local_stream("sine_16bit_44100.flac"),
        router,
        rt,
        cancel.clone(),
    )
    .unwrap();
    let mut dec = AudioDecoder::open(ms, ext.as_deref(), cancel.clone()).unwrap();
    let actual = dec.seek(0.10).expect("seek should succeed");
    assert!(actual >= 0.0);
    assert!(dec.decode_next_packet().unwrap().is_some());

    // Cancellation stops decoding immediately
    cancel.cancel();
    assert!(matches!(
        dec.decode_next_packet(),
        Err(DecodeError::Cancelled)
    ));

    // Non-seekable stream rejects seek honestly
    let bytes = std::fs::read(fixture_path("sine_16bit_48000.wav")).unwrap();
    let non_seek = Box::new(BytesMediaSource {
        cursor: Cursor::new(bytes),
        seekable: false,
    });
    let mut non_seek_dec =
        AudioDecoder::open(non_seek, Some("wav"), CancellationToken::new()).unwrap();
    assert!(!non_seek_dec.source_format().seekable);
    assert!(matches!(
        non_seek_dec.seek(0.05),
        Err(DecodeError::NotSeekable)
    ));
}

#[test]
fn corrupted_and_unsupported_files_fail_cleanly() {
    let garbage = Box::new(BytesMediaSource {
        cursor: Cursor::new(b"not valid audio data at all".to_vec()),
        seekable: true,
    });
    let res = AudioDecoder::open(garbage, Some("flac"), CancellationToken::new());
    assert!(res.is_err());

    let empty = Box::new(BytesMediaSource {
        cursor: Cursor::new(Vec::new()),
        seekable: true,
    });
    assert!(AudioDecoder::open(empty, None, CancellationToken::new()).is_err());
}

#[tokio::test]
async fn progressive_http_range_flac_decoding() {
    let server = MockServer::start().await;
    let flac_bytes = std::fs::read(fixture_path("sine_16bit_44100.flac")).unwrap();
    let total = flac_bytes.len();

    Mock::given(method("GET"))
        .and(path("/track.flac"))
        .and(header_exists("range"))
        .respond_with(
            ResponseTemplate::new(206)
                .insert_header("Content-Type", "audio/flac")
                .insert_header("Content-Range", format!("bytes 0-{}/{total}", total - 1))
                .set_body_bytes(flac_bytes),
        )
        .mount(&server)
        .await;

    let stream = ResolvedStream {
        source_id: "addon".into(),
        source_kind: SourceKind::Addon,
        track_key: "src:addon::1".into(),
        target: StreamTarget::HttpUrl(format!("{}/track.flac", server.uri())),
        headers: BTreeMap::new(),
        metadata: AudioStreamMeta {
            mime_type: Some("audio/flac".into()),
            codec: AudioCodec::Flac,
            content_length: Some(total as u64),
            seekable: true,
            ..Default::default()
        },
        resolved_at: Instant::now(),
        ttl: Duration::from_secs(60),
    };

    let rt = tokio::runtime::Handle::current();
    let router = Arc::new(ProxyRouter::default());
    let cancel = CancellationToken::new();

    // open_media_source & AudioDecoder::open call block_on inside decoder thread in production;
    // spawn_blocking here mimics the dedicated decoder thread cleanly.
    let decoded_frames = tokio::task::spawn_blocking(move || {
        let (ms, ext) = open_media_source(&stream, router, rt, cancel.clone()).unwrap();
        let mut dec = AudioDecoder::open(ms, ext.as_deref(), cancel).unwrap();
        assert_eq!(dec.source_format().codec, AudioCodec::Flac);
        assert_eq!(dec.source_format().sample_rate_hz, 44_100);
        let mut frames = 0usize;
        while let Some(buf) = dec.decode_next_packet().unwrap() {
            frames += buf.frames;
        }
        frames
    })
    .await
    .unwrap();

    assert!(decoded_frames >= 10_000);
}

fn ogg_crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0;
    for &b in data {
        crc ^= u32::from(b) << 24;
        for _ in 0..8 {
            if (crc & 0x8000_0000) != 0 {
                crc = (crc << 1) ^ 0x04C1_1DB7;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn build_ogg_page(serial: u32, seq: u32, header_type: u8, granule: u64, packet: &[u8]) -> Vec<u8> {
    assert!(packet.len() < 255);
    let mut page = Vec::with_capacity(28 + packet.len());
    page.extend_from_slice(b"OggS");
    page.push(0); // version
    page.push(header_type);
    page.extend_from_slice(&granule.to_le_bytes());
    page.extend_from_slice(&serial.to_le_bytes());
    page.extend_from_slice(&seq.to_le_bytes());
    page.extend_from_slice(&0u32.to_le_bytes()); // crc placeholder
    page.push(1); // 1 segment
    page.push(packet.len() as u8);
    page.extend_from_slice(packet);
    let crc = ogg_crc32(&page);
    page[22..26].copy_from_slice(&crc.to_le_bytes());
    page
}

fn build_minimal_ogg_opus() -> Vec<u8> {
    let serial = 0x1234_5678;
    let mut opus_head = Vec::new();
    opus_head.extend_from_slice(b"OpusHead");
    opus_head.push(1); // version
    opus_head.push(2); // channels
    opus_head.extend_from_slice(&0u16.to_le_bytes()); // pre-skip
    opus_head.extend_from_slice(&48_000u32.to_le_bytes()); // input sample rate
    opus_head.extend_from_slice(&0i16.to_le_bytes()); // output gain
    opus_head.push(0); // mapping family 0

    let mut opus_tags = Vec::new();
    opus_tags.extend_from_slice(b"OpusTags");
    opus_tags.extend_from_slice(&7u32.to_le_bytes());
    opus_tags.extend_from_slice(b"BitCord");
    opus_tags.extend_from_slice(&0u32.to_le_bytes()); // 0 comments

    // Valid RFC 6716 20ms stereo CELT silence frame (TOC=0xF8 + 2-byte zeroed frame)
    let opus_frame = [0xF8u8, 0xFF, 0xFE];

    let mut ogg = Vec::new();
    ogg.extend_from_slice(&build_ogg_page(serial, 0, 0x02, 0, &opus_head));
    ogg.extend_from_slice(&build_ogg_page(serial, 1, 0x00, 0, &opus_tags));
    ogg.extend_from_slice(&build_ogg_page(serial, 2, 0x04, 960, &opus_frame));
    ogg
}

#[test]
fn decodes_opus_in_ogg_via_symphonia_primary_and_tests_registry_fallback() {
    use bitchord_audio_engine::{
        AudioStreamDecoder, ChannelLayout, ContainerKind, DecoderBackendId, DecoderCapabilities,
        DecoderProbeResult, DecoderRegistry, PcmBuffer, PcmSamples, PcmSpec, SampleFormat,
        SecondaryDecoderBackend, SourceAudioFormat,
    };

    let registry = DecoderRegistry::default();
    assert!(registry.supports_codec(AudioCodec::Opus));
    assert!(registry.supports_codec(AudioCodec::Flac));
    assert!(registry.supports_codec(AudioCodec::Aac));
    assert!(registry.supports_codec(AudioCodec::Alac));

    // 1. Decode real Opus in Ogg via SymphoniaPrimary + symphonia-opus
    let ogg_bytes = build_minimal_ogg_opus();
    let (dec, probe) = registry
        .open_with_fallback(
            || {
                let src = BytesMediaSource {
                    cursor: Cursor::new(ogg_bytes.clone()),
                    seekable: true,
                };
                Ok((Box::new(src), Some("ogg".to_string())))
            },
            CancellationToken::new(),
        )
        .expect("Ogg Opus opens via SymphoniaPrimary");

    assert_eq!(probe.backend, DecoderBackendId::SymphoniaPrimary);
    assert_eq!(probe.source_format.codec, AudioCodec::Opus);
    assert_eq!(probe.source_format.sample_rate_hz, 48_000);
    assert_eq!(probe.source_format.channels, 2);

    let mut dec = dec;
    let mut frames = 0usize;
    while let Some(buf) = dec.decode_next_packet().expect("decode Opus packet") {
        frames += buf.frames;
    }
    assert!(frames > 0, "Opus decoder must produce PCM frames");

    // 2. Secondary decoder fallback when Primary fails on unsupported container
    struct MockSecondary;
    struct MockSecDecoder(SourceAudioFormat);
    impl AudioStreamDecoder for MockSecDecoder {
        fn backend_id(&self) -> DecoderBackendId {
            DecoderBackendId::SecondaryFallback
        }
        fn source_format(&self) -> &SourceAudioFormat {
            &self.0
        }
        fn decode_next_packet(&mut self) -> Result<Option<PcmBuffer>, DecodeError> {
            Ok(Some(PcmBuffer {
                spec: PcmSpec {
                    sample_rate_hz: 48_000,
                    channels: 2,
                    channel_layout: ChannelLayout::Stereo,
                    sample_format: SampleFormat::F32,
                    valid_bit_depth: None,
                    interleaved: true,
                },
                samples: PcmSamples::F32(vec![0.0; 960 * 2]),
                frames: 960,
                pts_secs: 0.0,
            }))
        }
        fn seek(&mut self, pos: f64) -> Result<f64, DecodeError> {
            Ok(pos)
        }
    }
    impl SecondaryDecoderBackend for MockSecondary {
        fn capabilities(&self) -> DecoderCapabilities {
            DecoderCapabilities {
                backend_id: DecoderBackendId::SecondaryFallback,
                name: "MockSecondary",
                containers: &[ContainerKind::Unknown],
                codecs: &[AudioCodec::Eac3Joc],
                min_sample_rate_hz: 8_000,
                max_sample_rate_hz: 192_000,
                max_channels: 8,
                preserves_bit_depth: false,
            }
        }
        fn try_open(
            &self,
            _ms: Box<dyn MediaSource>,
            _ext: Option<&str>,
            _cancel: CancellationToken,
        ) -> Result<(Box<dyn AudioStreamDecoder>, DecoderProbeResult), DecodeError> {
            let fmt = SourceAudioFormat {
                codec: AudioCodec::Eac3Joc,
                sample_rate_hz: 48_000,
                channels: 2,
                channel_layout: ChannelLayout::Stereo,
                bits_per_sample: None,
                duration_secs: Some(10.0),
                seekable: false,
            };
            Ok((
                Box::new(MockSecDecoder(fmt.clone())),
                DecoderProbeResult {
                    backend: DecoderBackendId::SecondaryFallback,
                    source_format: fmt,
                    bit_depth_preserved: false,
                    conversion_reason: Some("Secondary float conversion".into()),
                },
            ))
        }
    }

    let sec_registry = DecoderRegistry::new(Box::new(MockSecondary));
    assert!(sec_registry.supports_codec(AudioCodec::Eac3Joc));
    let (mut sec_dec, sec_probe) = sec_registry
        .open_with_fallback(
            || {
                let src = BytesMediaSource {
                    cursor: Cursor::new(b"NOT_SYMPHONIA".to_vec()),
                    seekable: false,
                };
                Ok((Box::new(src), None))
            },
            CancellationToken::new(),
        )
        .expect("Secondary fallback succeeds");
    assert_eq!(sec_probe.backend, DecoderBackendId::SecondaryFallback);
    assert!(!sec_probe.bit_depth_preserved);
    assert!(sec_dec.decode_next_packet().unwrap().is_some());
}
