use std::collections::BTreeMap;

use bitchord_integrations::{
    DiscordActivity, DiscordRpcClient, DiscordStatus, LastFmClient, LastFmConfig,
    ListenBrainzClient, ListenBrainzConfig, compute_api_sig, validate_listen_together_url,
};
use bitchord_storage::LibraryDatabase;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[test]
fn lastfm_api_sig_and_secret_redaction() {
    let mut params = BTreeMap::new();
    params.insert("api_key", "key123".to_string());
    params.insert("method", "track.scrobble".to_string());
    params.insert("format", "json".to_string());
    let sig = compute_api_sig(&params, "sec456");
    assert_eq!(sig.len(), 32);

    let cfg = LastFmConfig {
        enabled: true,
        endpoint: String::new(),
        api_key: "secret-key".into(),
        api_secret: "secret-sec".into(),
        session_key: "secret-sk".into(),
    };
    let dbg = format!("{cfg:?}");
    assert!(!dbg.contains("secret-key"));
    assert!(!dbg.contains("secret-sk"));
    assert!(dbg.contains("<REDACTED>"));
}

#[tokio::test]
async fn lastfm_and_listenbrainz_scrobble_and_outbox_flush() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/2.0/"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/1/submit-listens"))
        .and(header("Authorization", "Token lb-tok"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"status":"ok"}"#))
        .mount(&server)
        .await;

    let db = LibraryDatabase::open_in_memory().unwrap();
    db.enqueue_scrobble(
        "lastfm",
        "k1",
        "Song A",
        "Artist A",
        "Album A",
        Some(180),
        1_700_000_000,
    )
    .unwrap();
    db.enqueue_scrobble(
        "listenbrainz",
        "k1",
        "Song A",
        "Artist A",
        "Album A",
        Some(180),
        1_700_000_000,
    )
    .unwrap();

    let lfm = LastFmClient::new(LastFmConfig {
        enabled: true,
        endpoint: format!("{}/2.0/", server.uri()),
        api_key: "k".into(),
        api_secret: "s".into(),
        session_key: "sk".into(),
    });
    assert_eq!(lfm.flush_outbox(&db).await, 1);
    assert!(db.pending_scrobbles("lastfm", 10).unwrap().is_empty());

    let lb = ListenBrainzClient::new(ListenBrainzConfig {
        enabled: true,
        endpoint: format!("{}/1/submit-listens", server.uri()),
        user_token: "lb-tok".into(),
    });
    lb.submit_playing_now("Artist A", "Song A", "Album A")
        .await
        .unwrap();
    assert_eq!(lb.flush_outbox(&db).await, 1);
    assert!(db.pending_scrobbles("listenbrainz", 10).unwrap().is_empty());
}

#[test]
fn discord_ipc_graceful_when_disabled_or_closed_and_listen_together_validation() {
    let disabled = DiscordRpcClient::new("", false, false);
    assert_eq!(
        disabled.update_activity(&DiscordActivity {
            title: "T".into(),
            artist: "A".into(),
            album: "Al".into(),
            artwork_url: None,
            video_id: None,
            is_playing: true,
            position_secs: 0,
            duration_secs: Some(120),
        }),
        DiscordStatus::Disabled
    );

    assert!(validate_listen_together_url("https://lt.example.com").is_ok());
    assert!(validate_listen_together_url("https://lt.example.com/bad").is_err());
    assert!(validate_listen_together_url("ftp://lt.example.com").is_err());
}
