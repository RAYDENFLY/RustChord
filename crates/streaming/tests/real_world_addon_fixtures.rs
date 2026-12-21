use std::sync::Arc;

use bitchord_streaming::addon::format::extract_audio_meta;
use bitchord_streaming::addon::models::{AddonManifest, AddonStream, build_settings_params};
use bitchord_streaming::addon::{AddonClient, AddonConfig, AddonProvider};
use bitchord_streaming::{AudioCodec, MusicSource, QualityTier, SourceError, StreamRequest};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const JEPA_MANIFEST: &str = include_str!("fixtures/jepa_manifest.json");
const JUANJOB_MANIFEST: &str = include_str!("fixtures/juanjob_manifest.json");
const CONFIH_MANIFEST: &str = include_str!("fixtures/confih_manifest.json");

#[test]
fn real_world_manifests_preserve_all_metadata_and_settings() {
    let jepa_val: serde_json::Value = serde_json::from_str(JEPA_MANIFEST).unwrap();
    let jepa = AddonManifest::from_json_lenient(&jepa_val).unwrap();
    assert_eq!(jepa.id, "my.jepa.addons");
    assert_eq!(jepa.name, "jepa Addons");
    assert_eq!(jepa.version, "1.9.23");
    assert!(jepa.description.contains("Qobuz hi-res"));
    assert!(jepa.bitchord_auth);
    assert!(jepa.check_valid_lossless);
    assert!(jepa.allow_downloads);
    assert_eq!(jepa.quality_options().len(), 3);
    assert_eq!(jepa.settings[1].key, "atmos");
    assert_eq!(jepa.settings[1].default_value.as_deref(), Some("stereo"));

    let juanjob_val: serde_json::Value = serde_json::from_str(JUANJOB_MANIFEST).unwrap();
    let juanjob = AddonManifest::from_json_lenient(&juanjob_val).unwrap();
    assert_eq!(juanjob.id, "dev.akira.bitchord-hires");
    assert_eq!(juanjob.version, "1.2.3");
    assert!(juanjob.bitchord_auth);

    let confih_val: serde_json::Value = serde_json::from_str(CONFIH_MANIFEST).unwrap();
    let confih = AddonManifest::from_json_lenient(&confih_val).unwrap();
    assert_eq!(confih.id, "app.bitchord.confih");
    assert_eq!(confih.version, "2.6.1");
    assert_eq!(confih.settings[0].label.as_deref(), Some("Audio quality"));
    assert_eq!(confih.settings[0].setting_type.as_deref(), Some("select"));
    assert_eq!(confih.quality_options().len(), 4);

    // Quality parameter semantics on Confih
    let max_params = build_settings_params(Some(&confih), None, QualityTier::Lossless, false);
    assert_eq!(max_params.get("quality").map(String::as_str), Some("max"));

    let high_params = build_settings_params(Some(&confih), None, QualityTier::High, false);
    assert_eq!(high_params.get("quality").map(String::as_str), Some("high"));

    let stereo_params = build_settings_params(Some(&jepa), None, QualityTier::Lossless, true);
    assert_eq!(
        stereo_params.get("atmos").map(String::as_str),
        Some("stereo")
    );

    // Unknown metadata is preserved in `extra`
    let with_unknown = json!({
        "id": "test.extra",
        "name": "Extra",
        "customVendorField": { "region": "eu" }
    });
    let parsed_extra = AddonManifest::from_json_lenient(&with_unknown).unwrap();
    assert!(parsed_extra.extra.contains_key("customVendorField"));
}

#[test]
fn atmos_is_never_classified_as_stereo_and_missing_meta_is_not_fabricated() {
    let atmos_stream = AddonStream::from_json_lenient(&json!({
        "url": "https://cdn.example.com/stream",
        "audioMode": "DOLBY_ATMOS",
        "audioModes": ["DOLBY_ATMOS"]
    }))
    .unwrap();
    let meta = extract_audio_meta(&atmos_stream);
    assert!(meta.is_atmos);
    assert_eq!(meta.codec, AudioCodec::Eac3Joc);
    assert_eq!(meta.bit_depth, None);
    assert_eq!(meta.sample_rate_hz, None);
    assert_eq!(meta.bitrate_kbps, None);

    // Lossless requested, but actual stream only reports mp3 -> never report lossless
    let lossy_stream = AddonStream::from_json_lenient(&json!({
        "url": "https://cdn.example.com/track.mp3",
        "format": "mp3"
    }))
    .unwrap();
    let lossy_meta = extract_audio_meta(&lossy_stream);
    assert!(!lossy_meta.is_lossless());
    assert_eq!(lossy_meta.codec, AudioCodec::Mp3);
    assert_eq!(lossy_meta.bit_depth, None);
}

#[tokio::test]
async fn real_world_401_challenge_and_jepa_search_shape() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/manifest.json"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(JUANJOB_MANIFEST, "application/json"))
        .mount(&server)
        .await;

    // Exact 401 response observed from juanjob & confih
    Mock::given(method("GET"))
        .and(path("/search"))
        .respond_with(
            ResponseTemplate::new(401)
                .insert_header(
                    "WWW-Authenticate",
                    "BitChord realm=\"bitchord-addons\", error=\"missing\", error_description=\"This addon only works in the official BitChord app\"",
                )
                .set_body_json(json!({
                    "error": "bitchord_auth",
                    "code": "missing",
                    "message": "This addon only works in the official BitChord app"
                })),
        )
        .mount(&server)
        .await;

    let client = Arc::new(
        AddonClient::new(
            AddonConfig {
                id: "juanjob".into(),
                raw_url: server.uri(),
                picked_quality: None,
                enabled: true,
            },
            reqwest::Client::new(),
            "0.1.0",
            None,
        )
        .unwrap(),
    );
    let manifest = client
        .discover_manifest(CancellationToken::new())
        .await
        .unwrap();
    assert!(manifest.bitchord_auth);

    let provider = AddonProvider::new(client, "0.1.0");
    let err = provider
        .search(
            "Let Down",
            &StreamRequest::default(),
            CancellationToken::new(),
        )
        .await
        .expect_err("unauthenticated search on bitchordAuth addon must reject");
    assert!(matches!(err, SourceError::AuthRejected(_)));
}
