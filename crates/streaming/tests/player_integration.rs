use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bitchord_settings::{ProxyConfig, ProxyProtocol, ProxySettings};
use bitchord_streaming::youtube::player::cipher::{
    BoaCipherSolver, CipherFunctions, PlayerCipherSolver, PlayerJsCache,
};
use bitchord_streaming::youtube::player::formats::{
    extract_n_param, format_to_audio_meta, parse_signature_cipher, select_best_audio_format,
};
use bitchord_streaming::youtube::player::models::{PlayerResponse, compute_expiry_ttl};
use bitchord_streaming::youtube::player::potoken::{
    PoToken, PoTokenCache, PoTokenProvider, UnavailablePoTokenProvider,
};
use bitchord_streaming::youtube::player::{
    ContentRange, PlayerApiClient, PlayerError, ProgressiveRangeTransport, YouTubeStreamResolver,
};
use bitchord_streaming::youtube::{InnertubeAuthState, InnertubeClient, YouTubeMusicProvider};
use bitchord_streaming::{
    AudioCodec, MusicSource, ProxyRouter, SourceKind, SourceTrack, StreamRequest, StreamTarget,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header_exists, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn sample_player_response(stream_url: &str) -> serde_json::Value {
    json!({
        "playabilityStatus": { "status": "OK" },
        "videoDetails": {
            "videoId": "vid123",
            "lengthSeconds": "245",
            "isLiveContent": false
        },
        "playerConfig": {
            "audioConfig": { "loudnessDb": -4.2 }
        },
        "streamingData": {
            "expiresInSeconds": "21540",
            "adaptiveFormats": [
                {
                    "itag": 251,
                    "url": stream_url,
                    "mimeType": "audio/webm; codecs=\"opus\"",
                    "bitrate": 134000,
                    "averageBitrate": 129000,
                    "audioSampleRate": "48000",
                    "audioChannels": 2,
                    "contentLength": "3950000",
                    "approxDurationMs": "245120",
                    "audioQuality": "AUDIO_QUALITY_MEDIUM"
                },
                {
                    "itag": 140,
                    "url": stream_url,
                    "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                    "bitrate": 128000,
                    "audioSampleRate": "44100",
                    "audioChannels": 2,
                    "contentLength": "3800000",
                    "approxDurationMs": "245000",
                    "audioQuality": "AUDIO_QUALITY_MEDIUM"
                }
            ]
        }
    })
}

#[test]
fn player_format_parsing_and_metadata_accuracy() {
    let resp: PlayerResponse = serde_json::from_value(sample_player_response(
        "https://cdn.example.com/a?expire=4102444800",
    ))
    .unwrap();
    let streaming = resp.streaming_data.as_ref().unwrap();
    let best = select_best_audio_format(&streaming.adaptive_formats, None).unwrap();
    assert_eq!(best.itag, 251);

    let meta = format_to_audio_meta(best, &resp);
    assert_eq!(meta.codec, AudioCodec::Opus);
    assert_eq!(meta.mime_type.as_deref(), Some("audio/webm"));
    assert_eq!(meta.bitrate_kbps, Some(129));
    assert_eq!(meta.sample_rate_hz, Some(48_000));
    assert_eq!(meta.bit_depth, None); // Not fabricated for lossy Opus
    assert_eq!(meta.channels, Some(2));
    assert_eq!(meta.content_length, Some(3_950_000));
    assert!((meta.duration_secs.unwrap() - 245.12).abs() < 0.01);
    assert_eq!(meta.loudness_db, Some(-4.2));
    assert!(meta.seekable);

    // Stream format fallback excludes Opus and selects AAC itag 140
    let fallback =
        bitchord_streaming::youtube::player::formats::select_best_audio_format_excluding(
            &streaming.adaptive_formats,
            None,
            &[AudioCodec::Opus],
        )
        .unwrap();
    assert_eq!(fallback.itag, 140);
}

#[test]
fn missing_formats_unsupported_codecs_and_expired_urls() {
    let empty_resp: PlayerResponse = serde_json::from_value(json!({
        "playabilityStatus": { "status": "OK" },
        "streamingData": { "adaptiveFormats": [] }
    }))
    .unwrap();
    assert_eq!(
        select_best_audio_format(&empty_resp.streaming_data.unwrap().adaptive_formats, None)
            .unwrap_err(),
        PlayerError::NoAudioFormats
    );

    let atmos_only: PlayerResponse = serde_json::from_value(json!({
        "streamingData": {
            "adaptiveFormats": [{
                "itag": 328,
                "url": "https://cdn.example.com/a",
                "mimeType": "audio/mp4; codecs=\"ec-3\""
            }]
        }
    }))
    .unwrap();
    assert!(matches!(
        select_best_audio_format(&atmos_only.streaming_data.unwrap().adaptive_formats, None),
        Err(PlayerError::UnsupportedCodec(_))
    ));

    // Expired URL (epoch 1000) returns Duration::ZERO
    let ttl = compute_expiry_ttl(Some("https://cdn.example.com/a?expire=1000"), None);
    assert_eq!(ttl, Some(Duration::ZERO));
}

#[tokio::test]
async fn boa_cipher_solver_deciphers_sig_and_n_and_caches_bounded() {
    let cache = PlayerJsCache::default();
    for i in 0..5 {
        cache.insert(CipherFunctions {
            player_id: format!("p{i}"),
            sig_script: Some(
                "function decipherSig(s) { return s.split('').reverse().join(''); }".into(),
            ),
            n_script: Some("function transformN(n) { return n + '_ok'; }".into()),
            cached_at: Instant::now(),
        });
    }
    // Bounded to MAX_CACHED_PLAYERS = 3
    assert_eq!(cache.len(), 3);

    let solver = BoaCipherSolver::new(cache);
    let sig = solver.decipher_sig("p4", "abcd").await.expect("sig");
    assert_eq!(sig, "dcba");

    let n_val = solver.transform_n("p4", "xyz").await.expect("n");
    assert_eq!(n_val, "xyz_ok");

    let parts =
        parse_signature_cipher("s=abcd&sp=sig&url=https%3A%2F%2Fcdn.example.com%2Fa%3Fn%3Dxyz")
            .unwrap();
    assert_eq!(parts.encrypted_sig, "abcd");
    assert_eq!(extract_n_param(&parts.base_url).as_deref(), Some("xyz"));
}

#[tokio::test]
async fn potoken_cache_expiration_and_redaction() {
    let cache = PoTokenCache::default();
    let expired = PoToken {
        value: "secret-expired".into(),
        minted_at: Instant::now() - Duration::from_secs(120),
        ttl: Duration::from_secs(60),
    };
    cache.insert("k1", expired);
    assert!(cache.get("k1").is_none());

    let valid = PoToken {
        value: "secret-valid-token".into(),
        minted_at: Instant::now(),
        ttl: Duration::from_secs(300),
    };
    let dbg = format!("{valid:?}");
    assert!(!dbg.contains("secret-valid-token"));
    assert!(dbg.contains("<REDACTED>"));

    cache.insert("k2", valid);
    assert_eq!(cache.get("k2").unwrap().value, "secret-valid-token");

    let unavail = UnavailablePoTokenProvider;
    assert!(matches!(
        unavail.mint_player_token("vd").await,
        Err(PlayerError::PoTokenRequired(_))
    ));
}

#[tokio::test]
async fn progressive_range_transport_206_200_403_416_and_content_range() {
    let server = MockServer::start().await;
    let router = ProxyRouter::default();
    let headers = BTreeMap::new();
    let cancel = CancellationToken::new();

    // Invalid Content-Range checks
    assert!(ContentRange::parse("bytes 10-5/100").is_err());
    assert!(ContentRange::parse("bytes 0-100/100").is_err());
    assert!(ContentRange::parse("items 0-5/10").is_err());
    assert_eq!(
        ContentRange::parse("bytes 0-99/1000").unwrap(),
        ContentRange {
            start: 0,
            end: 99,
            total: Some(1000)
        }
    );

    // 206 Partial Content
    Mock::given(method("GET"))
        .and(path("/ok206"))
        .and(header_exists("range"))
        .respond_with(
            ResponseTemplate::new(206)
                .insert_header("Content-Type", "audio/webm")
                .insert_header("Content-Range", "bytes 0-3/1000")
                .set_body_bytes(b"ABCD".to_vec()),
        )
        .mount(&server)
        .await;

    let p206 = ProgressiveRangeTransport::probe_stream(
        &format!("{}/ok206", server.uri()),
        &headers,
        &router,
        "youtube-music",
        cancel.clone(),
    )
    .await
    .expect("206 probe");
    assert_eq!(p206.status, 206);
    assert!(p206.seekable);
    assert_eq!(p206.total_length, Some(1000));
    assert_eq!(p206.bytes_read, 4);

    // 200 fallback without Accept-Ranges -> non-seekable
    Mock::given(method("GET"))
        .and(path("/ok200"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Content-Type", "audio/mp4")
                .set_body_bytes(b"12345".to_vec()),
        )
        .mount(&server)
        .await;

    let p200 = ProgressiveRangeTransport::probe_stream(
        &format!("{}/ok200", server.uri()),
        &headers,
        &router,
        "youtube-music",
        cancel.clone(),
    )
    .await
    .expect("200 probe");
    assert_eq!(p200.status, 200);
    assert!(!p200.seekable);

    // 403 Expired/Refused
    Mock::given(method("GET"))
        .and(path("/err403"))
        .respond_with(ResponseTemplate::new(403))
        .mount(&server)
        .await;
    assert_eq!(
        ProgressiveRangeTransport::probe_stream(
            &format!("{}/err403", server.uri()),
            &headers,
            &router,
            "youtube-music",
            cancel.clone(),
        )
        .await
        .unwrap_err(),
        PlayerError::ExpiredOrRefused { status: 403 }
    );

    // 416 Invalid Range
    Mock::given(method("GET"))
        .and(path("/err416"))
        .respond_with(ResponseTemplate::new(416))
        .mount(&server)
        .await;
    assert_eq!(
        ProgressiveRangeTransport::probe_stream(
            &format!("{}/err416", server.uri()),
            &headers,
            &router,
            "youtube-music",
            cancel.clone(),
        )
        .await
        .unwrap_err(),
        PlayerError::InvalidRange
    );

    // Invalid Content-Range on 206
    Mock::given(method("GET"))
        .and(path("/badcr"))
        .respond_with(ResponseTemplate::new(206).insert_header("Content-Range", "bytes 50-10/100"))
        .mount(&server)
        .await;
    assert!(matches!(
        ProgressiveRangeTransport::probe_stream(
            &format!("{}/badcr", server.uri()),
            &headers,
            &router,
            "youtube-music",
            cancel,
        )
        .await,
        Err(PlayerError::InvalidContentRange(_))
    ));
}

#[tokio::test]
async fn unified_resolver_direct_cipher_sabr_proxy_and_cancellation() {
    let server = MockServer::start().await;

    let stream_url = format!("{}/audio.webm?expire=4102444800", server.uri());
    Mock::given(method("GET"))
        .and(path("/audio.webm"))
        .respond_with(
            ResponseTemplate::new(206)
                .insert_header("Content-Type", "audio/webm")
                .insert_header("Content-Range", "bytes 0-3/3950000")
                .set_body_bytes(b"OPUS".to_vec()),
        )
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/player"))
        .respond_with(ResponseTemplate::new(200).set_body_json(sample_player_response(&stream_url)))
        .mount(&server)
        .await;

    let router = Arc::new(ProxyRouter::default());
    let auth = Arc::new(InnertubeAuthState::default());
    let player_api = Arc::new(PlayerApiClient::with_base_url(
        server.uri(),
        router.clone(),
        auth.clone(),
    ));
    let resolver = Arc::new(YouTubeStreamResolver::new(
        player_api,
        router.clone(),
        auth.clone(),
    ));
    let yt_client = Arc::new(InnertubeClient::with_base_urls(
        server.uri(),
        format!("{}/sw.js_data", server.uri()),
        router,
        auth,
    ));
    let provider = YouTubeMusicProvider::new(yt_client).with_stream_resolver(resolver.clone());

    let track = SourceTrack {
        source_id: "youtube-music".into(),
        source_kind: SourceKind::YouTubeMusic,
        track_id: "vid123".into(),
        track_key: "yt:vid123".into(),
        title: "Let Down".into(),
        artist: "Radiohead".into(),
        album: "OK Computer".into(),
        duration_secs: Some(245),
        artwork_url: None,
        format_hint: None,
        quality_hint: None,
        provider: Some("YouTube Music".into()),
        is_atmos: false,
        is_hi_res: false,
        fallback_stream_url: None,
        artist_id: None,
    };

    let resolved = provider
        .resolve_stream(&track, &StreamRequest::default(), CancellationToken::new())
        .await
        .expect("resolved stream");
    assert_eq!(resolved.metadata.codec, AudioCodec::Opus);
    assert!(resolved.metadata.seekable);
    assert!(matches!(resolved.target, StreamTarget::HttpUrl(_)));

    // SABR-only response returns SabrNotSupported without faking
    server.reset().await;
    Mock::given(method("POST"))
        .and(path("/player"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "playabilityStatus": { "status": "OK" },
            "streamingData": {
                "adaptiveFormats": [],
                "serverAbrStreamingUrl": "https://rr1.googlevideo.com/videoplayback?sabr=1"
            }
        })))
        .mount(&server)
        .await;
    let sabr_err = resolver
        .resolve(
            "sabr_vid",
            &StreamRequest::default(),
            CancellationToken::new(),
        )
        .await
        .expect_err("SABR not supported");
    assert_eq!(sabr_err, PlayerError::SabrNotSupported);

    // Proxy failure propagates cleanly
    let bad_proxy_router = Arc::new(ProxyRouter::new(ProxySettings {
        global: ProxyConfig {
            enabled: true,
            protocol: ProxyProtocol::Http,
            host: "".into(),
            port: 0,
            ..Default::default()
        },
        ..Default::default()
    }));
    let bad_auth = Arc::new(InnertubeAuthState::default());
    let bad_api = Arc::new(PlayerApiClient::with_base_url(
        server.uri(),
        bad_proxy_router.clone(),
        bad_auth.clone(),
    ));
    let bad_resolver = YouTubeStreamResolver::new(bad_api, bad_proxy_router, bad_auth);
    assert!(matches!(
        bad_resolver
            .resolve("v1", &StreamRequest::default(), CancellationToken::new())
            .await,
        Err(PlayerError::Proxy(_))
    ));

    // Cancellation works cleanly
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(
        resolver
            .resolve("v2", &StreamRequest::default(), cancelled)
            .await
            .unwrap_err(),
        PlayerError::Cancelled
    );
}
