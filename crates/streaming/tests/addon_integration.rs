use std::sync::Arc;
use std::time::Duration;

use bitchord_streaming::addon::models::{
    canonical_duplicate_key, decode_share_blob, normalize_base_url,
};
use bitchord_streaming::addon::{AddonAuth, AddonClient, AddonConfig, AddonProvider};
use bitchord_streaming::{
    AudioCodec, ManifestKind, MusicSource, QualityTier, SourceError, SourceHealth, SourceResolver,
    StreamRequest, StreamTarget,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header_exists, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const FIXTURE_MANIFEST: &str =
    include_str!("../../../upstream/BitChord-PC/fixtures/addon/manifest.json");
const FIXTURE_SEARCH: &str =
    include_str!("../../../upstream/BitChord-PC/fixtures/addon/search-let-down.json");
const FIXTURE_STREAM: &str =
    include_str!("../../../upstream/BitChord-PC/fixtures/addon/stream-let-down.json");

fn make_client(id: &str, raw_url: &str, auth: Option<Arc<AddonAuth>>) -> Arc<AddonClient> {
    let cfg = AddonConfig {
        id: id.to_string(),
        raw_url: raw_url.to_string(),
        picked_quality: None,
        enabled: true,
    };
    Arc::new(AddonClient::new(cfg, reqwest::Client::new(), "0.1.0", auth).expect("valid url"))
}

#[test]
fn url_normalization_share_blobs_and_dedup() {
    assert_eq!(
        normalize_base_url("https://addon.example.com/manifest.json/").unwrap(),
        "https://addon.example.com"
    );
    assert_eq!(
        normalize_base_url("https://addon.example.com/sub/custom.json?token=AbC").unwrap(),
        "https://addon.example.com/sub?token=AbC"
    );
    assert_eq!(
        decode_share_blob(r#"{"url":"https://addon.example.com/v1"}"#),
        "https://addon.example.com/v1"
    );
    // Dedup lowercases host but preserves case-sensitive path/query
    assert_eq!(
        canonical_duplicate_key("HTTPS://ADDON.EXAMPLE.COM/Api?Key=AbC"),
        Some("https://addon.example.com/Api?Key=AbC".to_string())
    );
}

#[tokio::test]
async fn upstream_fixtures_manifest_search_and_stream() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/manifest.json"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(FIXTURE_MANIFEST, "application/json"))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("q", "Let Down"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(FIXTURE_SEARCH, "application/json"))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/stream/tidal:58990515"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(FIXTURE_STREAM, "application/json"))
        .mount(&server)
        .await;

    let client = make_client("unified", &server.uri(), None);
    let cancel = CancellationToken::new();

    let manifest = client
        .discover_manifest(cancel.clone())
        .await
        .expect("manifest");
    assert_eq!(manifest.id, "com.unified.music.quality");
    assert!(manifest.check_valid_lossless);
    assert!(manifest.is_playable());

    let provider = AddonProvider::new(client, "0.1.0");
    let req = StreamRequest {
        quality_tier: QualityTier::Lossless,
        ..Default::default()
    };

    let tracks = provider
        .search("Let Down", &req, cancel.clone())
        .await
        .expect("search");
    assert_eq!(tracks.len(), 6);
    assert_eq!(tracks[0].title, "Let Down");
    assert_eq!(tracks[0].artist, "Radiohead");
    assert_eq!(tracks[0].track_key, "src:unified::tidal:58990515");

    let resolved = provider
        .resolve_stream(&tracks[0], &req, cancel)
        .await
        .expect("stream");
    assert_eq!(resolved.metadata.codec, AudioCodec::Flac);
    assert_eq!(resolved.metadata.bit_depth, Some(16));
    assert!(matches!(
        resolved.target,
        StreamTarget::Manifest {
            kind: ManifestKind::Dash,
            ..
        }
    ));
    assert!(resolved.headers.contains_key("User-Agent"));
    assert!(!resolved.headers.contains_key("Origin"));
}

#[tokio::test]
async fn manifest_404_falls_back_to_search_probe() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/manifest.json"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("q", "music"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "tracks": [] })))
        .mount(&server)
        .await;

    let client = make_client("probe", &server.uri(), None);
    let manifest = client
        .discover_manifest(CancellationToken::new())
        .await
        .expect("fallback probe succeeds");
    assert_eq!(manifest.resources, vec!["search", "stream"]);
}

#[tokio::test]
async fn auth_handshake_challenge_attest_and_proof() {
    let auth_server = MockServer::start().await;
    let addon_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/v1/challenge"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "challenge": "nonce-123",
            "serverTime": 1_700_000_000_000i64
        })))
        .mount(&auth_server)
        .await;

    Mock::given(method("POST"))
        .and(path("/v1/attest-desktop"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "token": "tok_desktop_abc",
            "expiresAt": 4_102_444_800_000i64
        })))
        .mount(&auth_server)
        .await;

    // First unauthenticated request returns 401 WWW-Authenticate: BitChord
    Mock::given(method("GET"))
        .and(path("/search"))
        .and(header_exists("X-BitChord-Token"))
        .and(header_exists("X-BitChord-Proof"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(FIXTURE_SEARCH, "application/json"))
        .with_priority(1)
        .mount(&addon_server)
        .await;

    Mock::given(method("GET"))
        .and(path("/search"))
        .respond_with(
            ResponseTemplate::new(401)
                .insert_header("WWW-Authenticate", "BitChord realm=\"addon\""),
        )
        .with_priority(2)
        .mount(&addon_server)
        .await;

    let auth = Arc::new(AddonAuth::new(auth_server.uri(), "0.1.0"));
    let client = make_client("authed", &addon_server.uri(), Some(auth));
    let tracks = client
        .search(
            "Let Down",
            None,
            None,
            QualityTier::Lossless,
            false,
            CancellationToken::new(),
        )
        .await
        .expect("401 handshake should succeed on retry");
    assert_eq!(tracks.len(), 6);
}

#[tokio::test]
async fn invalid_auth_stale_proof_fails_immediately() {
    let auth_server = MockServer::start().await;
    let addon_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/v1/challenge"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "challenge": "nonce-xyz"
        })))
        .mount(&auth_server)
        .await;

    Mock::given(method("POST"))
        .and(path("/v1/attest-desktop"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "token": "tok_bad",
            "expiresAt": 4_102_444_800_000i64
        })))
        .mount(&auth_server)
        .await;

    Mock::given(method("GET"))
        .and(path("/search"))
        .respond_with(
            ResponseTemplate::new(401)
                .insert_header("WWW-Authenticate", "BitChord error=\"stale_proof\""),
        )
        .mount(&addon_server)
        .await;

    let auth = Arc::new(AddonAuth::new(auth_server.uri(), "0.1.0"));
    let client = make_client("bad-auth", &addon_server.uri(), Some(auth));
    let err = client
        .search(
            "test",
            None,
            None,
            QualityTier::Lossless,
            false,
            CancellationToken::new(),
        )
        .await
        .expect_err("stale_proof should reject");
    assert!(matches!(err, SourceError::AuthRejected(_)));
}

#[tokio::test]
async fn http_429_retry_after_and_5xx_and_404() {
    let server = MockServer::start().await;

    // 429 once with Retry-After: 0, then 200
    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("q", "ratelimit"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("q", "ratelimit"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "tracks": [] })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("q", "boom"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("q", "missing"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;

    let client = make_client("err-test", &server.uri(), None);
    let cancel = CancellationToken::new();

    let ok = client
        .search(
            "ratelimit",
            None,
            None,
            QualityTier::Lossless,
            false,
            cancel.clone(),
        )
        .await
        .expect("429 should retry and succeed");
    assert!(ok.is_empty());

    let err_5xx = client
        .search(
            "boom",
            None,
            None,
            QualityTier::Lossless,
            false,
            cancel.clone(),
        )
        .await
        .expect_err("503 should return Unavailable");
    assert!(matches!(err_5xx, SourceError::Unavailable(_)));

    // 404 on /search is treated as empty miss, not fault
    let miss_404 = client
        .search("missing", None, None, QualityTier::Lossless, false, cancel)
        .await
        .expect("404 search is empty");
    assert!(miss_404.is_empty());
}

#[tokio::test]
async fn malformed_json_and_missing_optional_metadata() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("q", "corrupt"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{not valid json"))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("q", "minimal"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "tracks": [
                { "id": "t1", "title": "Minimal Track" },
                { "id": "", "title": "Blank ID Ignored" }
            ]
        })))
        .mount(&server)
        .await;

    let client = make_client("lenient", &server.uri(), None);
    let cancel = CancellationToken::new();

    let err = client
        .search(
            "corrupt",
            None,
            None,
            QualityTier::Lossless,
            false,
            cancel.clone(),
        )
        .await
        .expect_err("invalid JSON fails cleanly");
    assert!(matches!(err, SourceError::MalformedResponse(_)));

    let tracks = client
        .search("minimal", None, None, QualityTier::Lossless, false, cancel)
        .await
        .expect("minimal track parses cleanly");
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].title, "Minimal Track");
    assert_eq!(tracks[0].artist, "");
}

#[tokio::test]
async fn multi_addon_fault_isolation_and_cancellation() {
    let broken_server = MockServer::start().await;
    let healthy_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&broken_server)
        .await;

    Mock::given(method("GET"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(FIXTURE_SEARCH, "application/json"))
        .mount(&healthy_server)
        .await;

    let broken = Arc::new(AddonProvider::new(
        make_client("broken", &broken_server.uri(), None),
        "0.1.0",
    ));
    let healthy = Arc::new(AddonProvider::new(
        make_client("healthy", &healthy_server.uri(), None),
        "0.1.0",
    ));

    let resolver = SourceResolver::new(vec![broken.clone(), healthy.clone()]);
    let outcome = resolver
        .search_all(
            "Let Down",
            &StreamRequest::default(),
            CancellationToken::new(),
        )
        .await;

    assert_eq!(outcome.tracks.len(), 6);
    assert_eq!(outcome.errors.len(), 1);
    assert_eq!(outcome.errors[0].0, "broken");
    assert!(matches!(broken.health(), SourceHealth::Unavailable { .. }));
    assert_eq!(healthy.health(), SourceHealth::Healthy);

    // Pre-cancelled search returns immediately with zero tracks
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let cancel_outcome = resolver
        .search_all("Let Down", &StreamRequest::default(), cancelled)
        .await;
    assert!(cancel_outcome.tracks.is_empty());

    // Slow server cancellation mid-flight
    let slow_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_secs(5))
                .set_body_json(json!({ "tracks": [] })),
        )
        .mount(&slow_server)
        .await;
    let slow = Arc::new(AddonProvider::new(
        make_client("slow", &slow_server.uri(), None),
        "0.1.0",
    ));
    let slow_resolver = SourceResolver::new(vec![slow]);
    let tok = CancellationToken::new();
    let tok_abort = tok.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        tok_abort.cancel();
    });
    let slow_res = slow_resolver
        .search_all("Let Down", &StreamRequest::default(), tok)
        .await;
    assert!(slow_res.tracks.is_empty());
    assert!(matches!(
        slow_res.errors.first(),
        Some((_, SourceError::Cancelled))
    ));
}
