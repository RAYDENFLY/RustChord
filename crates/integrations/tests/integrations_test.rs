use std::collections::BTreeMap;

use bitchord_integrations::{
    ActivityDiffKind, DiscordActivity, DiscordRateLimiter, DiscordRpcClient, DiscordStatus,
    DiscordStatusDisplay, LastFmClient, LastFmConfig, ListenBrainzClient, ListenBrainzConfig,
    classify_activity_diff, compute_api_sig, normalize_discord_cover_url,
    validate_listen_together_url,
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
            quality_text: None,
            is_playing: true,
            position_secs: 0,
            duration_secs: Some(120),
        }),
        DiscordStatus::Disabled
    );

    assert_eq!(
        normalize_discord_cover_url(
            Some("https://lh3.googleusercontent.com/abc123=w1200-h1200-l90-rj?foo=bar"),
            None
        )
        .as_deref(),
        Some("https://lh3.googleusercontent.com/abc123=w512-h512-l90-rj")
    );
    assert_eq!(
        normalize_discord_cover_url(
            Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/maxresdefault.jpg?sqp=xyz"),
            Some("dQw4w9WgXcQ")
        )
        .as_deref(),
        Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg")
    );
    assert_eq!(
        normalize_discord_cover_url(Some("http://insecure.local/cover.jpg"), None),
        None
    );
    assert_eq!(
        DiscordStatusDisplay::from_str_lossy("artist"),
        DiscordStatusDisplay::ArtistName
    );
    assert_eq!(
        DiscordStatusDisplay::from_str_lossy("app"),
        DiscordStatusDisplay::AppName
    );
    assert_eq!(
        DiscordStatusDisplay::from_str_lossy("track"),
        DiscordStatusDisplay::TrackName
    );

    assert!(validate_listen_together_url("https://lt.example.com").is_ok());
    assert!(validate_listen_together_url("https://lt.example.com/bad").is_err());
    assert!(validate_listen_together_url("ftp://lt.example.com").is_err());
}

#[test]
fn discord_rate_limiter_allows_5_per_20s_and_diff_ignores_tick_drift() {
    let mut rl = DiscordRateLimiter::new(5, std::time::Duration::from_secs(20));
    let t0 = std::time::Instant::now();
    for i in 0..5 {
        let now = t0 + std::time::Duration::from_millis(i * 100);
        assert!(rl.can_send(now));
        rl.record_sent(now);
    }
    let at_500ms = t0 + std::time::Duration::from_millis(500);
    assert!(!rl.can_send(at_500ms));
    let next_slot = rl.next_slot_at(at_500ms).unwrap();
    assert_eq!(next_slot, t0 + std::time::Duration::from_secs(20));
    assert!(rl.can_send(t0 + std::time::Duration::from_secs(20)));

    let act = DiscordActivity {
        title: "Track A".into(),
        artist: "Artist A".into(),
        album: "Album A".into(),
        artwork_url: None,
        video_id: Some("vid1".into()),
        quality_text: Some("Opus 48 kHz".into()),
        is_playing: true,
        position_secs: 10,
        duration_secs: Some(200),
    };
    let anchor0 = 1_700_000_000i64 - 10;
    let mut act_tick = act.clone();
    act_tick.position_secs = 11;
    let (diff_tick, _) =
        classify_activity_diff(Some((&act, anchor0)), Some(&act_tick), 1_700_000_001);
    assert_eq!(diff_tick, ActivityDiffKind::Unchanged);

    let mut act_seek = act.clone();
    act_seek.position_secs = 65;
    let (diff_seek, _) =
        classify_activity_diff(Some((&act, anchor0)), Some(&act_seek), 1_700_000_002);
    assert_eq!(diff_seek, ActivityDiffKind::Seek);

    let mut act_pause = act.clone();
    act_pause.is_playing = false;
    let (diff_pause, _) =
        classify_activity_diff(Some((&act, anchor0)), Some(&act_pause), 1_700_000_003);
    assert_eq!(diff_pause, ActivityDiffKind::Immediate);
}
