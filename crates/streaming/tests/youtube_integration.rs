use std::sync::Arc;
use std::time::Duration;

use bitchord_streaming::youtube::auth::{
    compute_sapisid_hash, extract_sapisid, extract_visitor_id_from_sw_js, parse_ytcfg_session,
};
use bitchord_streaming::youtube::models::BrowseItemKind;
use bitchord_streaming::youtube::parser::{
    extract_continuation_token, has_explicit_badge, parse_artist_page, parse_duration_secs,
    parse_home, parse_playlist_or_album, parse_search_page, parse_search_suggestions,
};
use bitchord_streaming::youtube::{
    InnertubeAuthState, InnertubeClient, InnertubeError, InnertubeSession, SearchFilter,
    YouTubeMusicProvider,
};
use bitchord_streaming::{MusicSource, ProxyRouter, SourceKind, StreamRequest};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header, header_exists, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[test]
fn auth_sapisid_visitor_id_and_ytcfg_parsing() {
    let cookie = "PREF=f1; __Secure-3PAPISID=secret3p; SAPISID=primary_sap; SID=abc";
    // Priority is SAPISID first
    assert_eq!(extract_sapisid(cookie), Some("primary_sap"));

    let hash = compute_sapisid_hash("abc", "https://music.youtube.com", 1_700_000_000);
    assert!(hash.starts_with("SAPISIDHASH 1700000000_"));
    assert_eq!(hash.len(), "SAPISIDHASH 1700000000_".len() + 40);

    let sw_js = ")]}'\n[\"ok\", [\"CgtxY3Zmc2R0b2t3NxIkCg1VmZ1ZmZ1ZmZ1ZmZ1ZmZ1ZmZ1ZmZ1ZmZ1ZmZ1ZmZ1ZmY%3D\"]]";
    let vd = extract_visitor_id_from_sw_js(sw_js).expect("visitor id");
    assert!(vd.starts_with("Cg"));

    let html = r#"
        <script>ytcfg.set({
            "LOGGED_IN": true,
            "DATASYNC_ID": "abc||def_normalized",
            "DELEGATED_SESSION_ID": "page_123",
            "SESSION_INDEX": "2",
            "VISITOR_DATA": "CgtxY3Zmc2R0b2t3NxIkCg1VmZ1ZmZ1ZmZ1ZmZ1ZmZ1ZmZ1ZmZ1ZmZ1ZmZ1ZmZ1ZmY",
            "INNERTUBE_CLIENT_VERSION": "1.20260101.01.00"
        });</script>
    "#;
    let sess = parse_ytcfg_session(html);
    assert_eq!(sess.data_sync_id.as_deref(), Some("def_normalized"));
    assert_eq!(sess.page_id.as_deref(), Some("page_123"));
    assert_eq!(sess.auth_user, "2");
    assert_eq!(sess.client_version.as_deref(), Some("1.20260101.01.00"));
    assert!(sess.visitor_data_is_session_bound);

    // Debug output must never leak cookies
    let sensitive = InnertubeSession {
        cookie: Some("SAPISID=do-not-leak".into()),
        ..sess
    };
    let dbg = format!("{sensitive:?}");
    assert!(!dbg.contains("do-not-leak"));
}

#[tokio::test]
async fn web_remix_request_construction_and_search_parsing() {
    let server = MockServer::start().await;

    let search_fixture = json!({
        "responseContext": { "visitorData": "Cgt2aXNpdG9yX2Zyb21fcmVzcG9uc2VfMTIzNDU2Nzg5MDEyMzQ1Njc4OTA" },
        "contents": {
            "tabbedSearchResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "content": {
                            "sectionListRenderer": {
                                "contents": [
                                    {
                                        "musicCardShelfRenderer": {
                                            "title": { "runs": [{ "text": "Let Down" }] },
                                            "subtitle": { "runs": [{ "text": "Song • Radiohead • 4:59" }] },
                                            "onTap": { "watchEndpoint": { "videoId": "ZVgH8_12345" } },
                                            "subtitleBadges": [{
                                                "musicInlineBadgeRenderer": {
                                                    "icon": { "iconType": "MUSIC_EXPLICIT_BADGE" }
                                                }
                                            }],
                                            "thumbnail": {
                                                "musicThumbnailRenderer": {
                                                    "thumbnail": { "thumbnails": [{ "url": "https://lh3.googleusercontent.com/art=w544-h544" }] }
                                                }
                                            }
                                        }
                                    },
                                    {
                                        "musicShelfRenderer": {
                                            "contents": [
                                                {
                                                    "musicResponsiveListItemRenderer": {
                                                        "playlistItemData": { "videoId": "abc12345678" },
                                                        "flexColumns": [
                                                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Paranoid Android" }] } } },
                                                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Radiohead • OK Computer • 6:23" }] } } }
                                                        ],
                                                        "thumbnail": {
                                                            "musicThumbnailRenderer": {
                                                                "thumbnail": { "thumbnails": [{ "url": "https://lh3.googleusercontent.com/small" }, { "url": "https://lh3.googleusercontent.com/large" }] }
                                                            }
                                                        }
                                                    }
                                                }
                                            ],
                                            "continuations": [{
                                                "nextContinuationData": { "continuation": "cont_tok_1" }
                                            }]
                                        }
                                    }
                                ]
                            }
                        }
                    }
                }]
            }
        }
    });

    Mock::given(method("POST"))
        .and(path("/search"))
        .and(query_param("prettyPrint", "false"))
        .and(query_param("hl", "en"))
        .and(header("x-youtube-client-name", "67"))
        .and(header("x-origin", "https://music.youtube.com"))
        .and(header("origin", "https://music.youtube.com"))
        .respond_with(ResponseTemplate::new(200).set_body_json(search_fixture))
        .mount(&server)
        .await;

    let router = Arc::new(ProxyRouter::default());
    let auth = Arc::new(InnertubeAuthState::default());
    let client = Arc::new(InnertubeClient::with_base_urls(
        server.uri(),
        format!("{}/sw.js_data", server.uri()),
        router,
        auth,
    ));

    let page = client
        .search(
            "Let Down",
            Some(SearchFilter::Songs),
            CancellationToken::new(),
        )
        .await
        .expect("search succeeds");
    assert_eq!(page.tracks.len(), 2);
    assert_eq!(page.continuation.as_deref(), Some("cont_tok_1"));

    assert_eq!(page.tracks[0].video_id, "ZVgH8_12345");
    assert!(page.tracks[0].explicit);
    assert_eq!(page.tracks[0].duration_secs, Some(299));

    assert_eq!(page.tracks[1].video_id, "abc12345678");
    assert_eq!(page.tracks[1].album.as_deref(), Some("OK Computer"));
    assert_eq!(page.tracks[1].duration_secs, Some(383));
    assert_eq!(
        page.tracks[1].thumbnail_url.as_deref(),
        Some("https://lh3.googleusercontent.com/large")
    );

    let provider = YouTubeMusicProvider::new(client);
    let src_tracks = provider
        .search(
            "Let Down",
            &StreamRequest::default(),
            CancellationToken::new(),
        )
        .await
        .expect("provider search");
    assert_eq!(src_tracks[0].source_kind, SourceKind::YouTubeMusic);
    assert_eq!(src_tracks[0].track_key, "yt:ZVgH8_12345");
}

#[tokio::test]
async fn browse_home_album_artist_playlist_suggestions_and_continuations() {
    let server = MockServer::start().await;

    let home_json = json!({
        "contents": {
            "singleColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "content": {
                            "sectionListRenderer": {
                                "contents": [{
                                    "musicCarouselShelfRenderer": {
                                        "header": { "musicCarouselShelfBasicHeaderRenderer": { "title": { "runs": [{ "text": "Quick picks" }] } } },
                                        "contents": [{
                                            "musicTwoRowItemRenderer": {
                                                "title": { "runs": [{ "text": "OK Computer" }] },
                                                "subtitle": { "runs": [{ "text": "Album • Radiohead" }] },
                                                "navigationEndpoint": {
                                                    "browseEndpoint": {
                                                        "browseId": "MPREb_okcomputer",
                                                        "browseEndpointContextSupportedConfigs": {
                                                            "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ALBUM" }
                                                        }
                                                    }
                                                }
                                            }
                                        }]
                                    }
                                }],
                                "continuations": [{ "nextContinuationData": { "continuation": "home_cont_2" } }]
                            }
                        }
                    }
                }]
            }
        }
    });

    let suggestions_json = json!({
        "contents": [{
            "searchSuggestionsSectionRenderer": {
                "contents": [
                    { "searchSuggestionRenderer": { "navigationEndpoint": { "searchEndpoint": { "query": "radiohead let down" } } } }
                ]
            }
        }]
    });

    let album_json = json!({
        "header": {
            "musicResponsiveHeaderRenderer": {
                "title": { "runs": [{ "text": "OK Computer" }] },
                "straplineTextOne": { "runs": [{ "text": "Radiohead" }] }
            }
        },
        "contents": {
            "twoColumnBrowseResultsRenderer": {
                "secondaryContents": {
                    "musicShelfRenderer": {
                        "contents": [{
                            "musicResponsiveListItemRenderer": {
                                "playlistItemData": { "videoId": "trk_1", "playlistSetVideoId": "set_1" },
                                "flexColumns": [
                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Airbag" }] } } },
                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Radiohead • 4:44" }] } } }
                                ]
                            }
                        }],
                        "continuations": [{ "nextContinuationData": { "continuation": "alb_cont_2" } }]
                    }
                }
            }
        }
    });

    let artist_json = json!({
        "header": {
            "musicImmersiveHeaderRenderer": {
                "title": { "runs": [{ "text": "Radiohead" }] },
                "subscriptionButton": { "subscribeButtonRenderer": { "subscriberCountText": { "runs": [{ "text": "4.2M subscribers" }] } } }
            }
        },
        "contents": {
            "singleColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "content": {
                            "sectionListRenderer": {
                                "contents": [{
                                    "musicShelfRenderer": {
                                        "title": { "runs": [{ "text": "Songs" }] },
                                        "contents": [{
                                            "musicResponsiveListItemRenderer": {
                                                "playlistItemData": { "videoId": "top_1" },
                                                "flexColumns": [
                                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Creep" }] } } },
                                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "3:58" }] } } }
                                                ]
                                            }
                                        }]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        }
    });

    Mock::given(method("POST"))
        .and(path("/music/get_search_suggestions"))
        .and(header_exists("authorization"))
        .respond_with(ResponseTemplate::new(200).set_body_json(suggestions_json))
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/browse"))
        .and(query_param("ctoken", "home_cont_2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(home_json.clone()))
        .with_priority(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/browse"))
        .respond_with(ResponseTemplate::new(200).set_body_json(home_json))
        .with_priority(2)
        .mount(&server)
        .await;

    let auth = Arc::new(InnertubeAuthState::new(InnertubeSession {
        cookie: Some("SAPISID=test_sap_value".into()),
        auth_user: "0".into(),
        ..Default::default()
    }));
    let client = InnertubeClient::with_base_urls(
        server.uri(),
        format!("{}/sw.js_data", server.uri()),
        Arc::new(ProxyRouter::default()),
        auth,
    );

    let cancel = CancellationToken::new();
    let home = client.browse_home(cancel.clone()).await.expect("home");
    assert_eq!(home.shelves.len(), 1);
    assert_eq!(home.shelves[0].items[0].kind, BrowseItemKind::Album);
    assert_eq!(home.continuation.as_deref(), Some("home_cont_2"));

    let cont = client
        .browse_home_continuation("home_cont_2", cancel.clone())
        .await
        .expect("home continuation");
    assert_eq!(cont.shelves.len(), 1);

    let sugg = client
        .search_suggestions("radio", cancel.clone())
        .await
        .expect("suggestions");
    assert_eq!(sugg.queries, vec!["radiohead let down"]);

    // Direct parser checks for album/playlist & artist
    let album = parse_playlist_or_album(&album_json);
    assert_eq!(album.title.as_deref(), Some("OK Computer"));
    assert_eq!(album.tracks.len(), 1);
    assert_eq!(album.tracks[0].set_video_id.as_deref(), Some("set_1"));
    assert_eq!(album.continuation.as_deref(), Some("alb_cont_2"));

    let artist = parse_artist_page(&artist_json, "UC123");
    assert_eq!(artist.artist.as_ref().unwrap().name, "Radiohead");
    assert_eq!(artist.top_songs.len(), 1);
    assert_eq!(artist.top_songs[0].artists, vec!["Radiohead"]);

    // Empty continuation token returns MissingContinuationToken
    let missing_err = client
        .search_continuation("  ", cancel)
        .await
        .expect_err("empty token");
    assert_eq!(missing_err, InnertubeError::MissingContinuationToken);
}

#[tokio::test]
async fn innertube_errors_malformed_401_429_5xx_and_cancellation() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "12"))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    let client = InnertubeClient::with_base_urls(
        server.uri(),
        format!("{}/sw.js_data", server.uri()),
        Arc::new(ProxyRouter::default()),
        Arc::new(InnertubeAuthState::default()),
    );

    let err_429 = client
        .search("a", None, CancellationToken::new())
        .await
        .expect_err("429");
    assert_eq!(
        err_429,
        InnertubeError::RateLimited {
            retry_after: Some(Duration::from_secs(12))
        }
    );

    server.reset().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let err_401 = client
        .search("b", None, CancellationToken::new())
        .await
        .expect_err("401");
    assert!(matches!(err_401, InnertubeError::Authentication(_)));

    server.reset().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let err_5xx = client
        .search("c", None, CancellationToken::new())
        .await
        .expect_err("503");
    assert_eq!(err_5xx, InnertubeError::ServiceUnavailable { status: 503 });

    server.reset().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{broken json"))
        .mount(&server)
        .await;
    let err_json = client
        .search("d", None, CancellationToken::new())
        .await
        .expect_err("malformed json");
    assert!(matches!(err_json, InnertubeError::InvalidResponse(_)));

    // Missing optional fields degrade gracefully
    let empty_page = parse_search_page(&json!({ "unexpected": 123 }));
    assert!(empty_page.tracks.is_empty());
    assert!(empty_page.continuation.is_none());
    assert_eq!(extract_continuation_token(&json!({})), None);
    assert_eq!(parse_duration_secs("1:02:03"), Some(3723));
    assert!(!has_explicit_badge(&json!({ "a": 1 })));
    assert_eq!(parse_search_suggestions(&json!({})).queries.len(), 0);
    assert_eq!(parse_home(&json!({})).shelves.len(), 0);

    // Cancellation mid-flight
    server.reset().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_secs(5))
                .set_body_json(json!({})),
        )
        .mount(&server)
        .await;
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        c2.cancel();
    });
    let err_cancel = client
        .search("slow", None, cancel)
        .await
        .expect_err("cancelled");
    assert_eq!(err_cancel, InnertubeError::Cancelled);
}

#[tokio::test]
async fn session_capture_dpapi_redaction_and_live_validation() {
    use bitchord_streaming::youtube::{
        SessionValidationStatus, YoutubeSessionStore, parse_ytcfg_probe_json,
    };

    // 1. Rejects missing SAPISID or LOGGED_IN=false
    assert!(parse_ytcfg_probe_json(r#"{"loggedIn":"true"}"#, "VISITOR=abc").is_err());
    assert!(
        parse_ytcfg_probe_json(
            r#"{"loggedIn":"false"}"#,
            "SAPISID=secret_sapisid_val; SID=secret_sid"
        )
        .is_err()
    );

    // 2. Personal vs Brand channel probe parsing
    let personal_probe = r#"{
        "loggedIn": "true",
        "pageId": null,
        "dataSyncId": "12345||67890",
        "authUser": "0",
        "visitorData": "Cgtabcdef123456789012345678901234567890123456",
        "clientVersion": "1.20260707.12.00",
        "channelName": "Personal Listener"
    }"#;
    let personal = parse_ytcfg_probe_json(
        personal_probe,
        "SAPISID=personal_secret_token; __Secure-3PAPISID=p3",
    )
    .expect("personal capture");
    assert!(!personal.is_brand_account);
    assert_eq!(personal.session.data_sync_id.as_deref(), Some("67890"));
    assert_eq!(personal.session.page_id, None);
    assert_eq!(personal.channel_name.as_deref(), Some("Personal Listener"));

    let brand_probe = r#"{
        "loggedIn": "true",
        "pageId": "109876543210",
        "dataSyncId": "12345||67890",
        "authUser": "1",
        "visitorData": "Cgtabcdef123456789012345678901234567890123456",
        "clientVersion": "1.20260707.12.00",
        "channelName": "My Brand Channel"
    }"#;
    let brand =
        parse_ytcfg_probe_json(brand_probe, "SAPISID=brand_secret_token").expect("brand capture");
    assert!(brand.is_brand_account);
    assert_eq!(brand.session.page_id.as_deref(), Some("109876543210"));
    assert_eq!(brand.session.data_sync_id.as_deref(), Some("109876543210"));
    assert_eq!(brand.session.auth_user, "1");

    // 3. Debug formatting redacts cookies and visitorData
    let dbg = format!("{brand:?}");
    assert!(!dbg.contains("brand_secret_token"));
    assert!(!dbg.contains("Cgtabcdef"));
    assert!(!dbg.contains("109876543210"));

    // 4. Windows DPAPI save -> load -> clear round-trip
    #[cfg(target_os = "windows")]
    {
        let tmp_path = std::env::temp_dir().join("bitchord_test_yt_session.dpapi");
        let store = YoutubeSessionStore::new(tmp_path.clone());
        store.save(&brand).expect("DPAPI save");
        let raw_disk = std::fs::read(&tmp_path).expect("encrypted file exists");
        assert!(
            !String::from_utf8_lossy(&raw_disk).contains("brand_secret_token"),
            "DPAPI file must not contain plaintext cookie"
        );
        let loaded = store.load().expect("DPAPI load");
        assert_eq!(loaded.account_id, brand.account_id);
        assert_eq!(loaded.session, brand.session);
        store.clear().expect("DPAPI clear");
        assert!(store.load().is_none());
    }

    // 5. Live validation against mock Innertube (200 Valid vs 401 Expired)
    let server = MockServer::start().await;
    let router = Arc::new(ProxyRouter::default());
    let auth = Arc::new(InnertubeAuthState::new(brand.session.clone()));
    let client = InnertubeClient::with_base_urls(
        server.uri(),
        format!("{}/sw.js_data", server.uri()),
        router,
        auth,
    );

    Mock::given(method("POST"))
        .and(path("/browse"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&server)
        .await;
    let valid_status =
        YoutubeSessionStore::validate_live(&client, &brand.session, CancellationToken::new()).await;
    assert_eq!(valid_status, SessionValidationStatus::Valid);

    server.reset().await;
    Mock::given(method("POST"))
        .and(path("/browse"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let expired_status =
        YoutubeSessionStore::validate_live(&client, &brand.session, CancellationToken::new()).await;
    assert_eq!(expired_status, SessionValidationStatus::ExpiredOrRejected);
}

#[tokio::test]
#[ignore = "live YouTube Music network probe"]
async fn live_unauthenticated_innertube_and_player_probe() {
    use bitchord_streaming::source::{QualityTier, StreamRequest};
    use bitchord_streaming::youtube::SearchFilter;
    use bitchord_streaming::youtube::player::{PlayerApiClient, YouTubeStreamResolver};

    let router = Arc::new(ProxyRouter::default());
    let auth = Arc::new(InnertubeAuthState::default());
    let client = InnertubeClient::new(Arc::clone(&router), Arc::clone(&auth));
    let cancel = CancellationToken::new();

    // 1. Visitor data
    let vd = client.ensure_visitor_data(cancel.clone()).await;
    println!(
        "visitor_data_ok={}",
        vd.as_ref().map(|o| o.is_some()).unwrap_or(false)
    );

    // 2. Search songs, albums, artists, playlists
    let songs = client
        .search(
            "Daft Punk Get Lucky",
            Some(SearchFilter::Songs),
            cancel.clone(),
        )
        .await;
    println!(
        "search_songs={}",
        songs
            .as_ref()
            .map(|p| format!(
                "ok(tracks={}, cont={})",
                p.tracks.len(),
                p.continuation.is_some()
            ))
            .unwrap_or_else(|e| format!("err({e})"))
    );
    let albums = client
        .search(
            "Random Access Memories",
            Some(SearchFilter::Albums),
            cancel.clone(),
        )
        .await;
    println!(
        "search_albums={}",
        albums
            .as_ref()
            .map(|p| format!("ok(tracks={})", p.tracks.len()))
            .unwrap_or_else(|e| format!("err({e})"))
    );
    let artists = client
        .search("Daft Punk", Some(SearchFilter::Artists), cancel.clone())
        .await;
    println!(
        "search_artists={}",
        artists
            .as_ref()
            .map(|p| format!("ok(tracks={})", p.tracks.len()))
            .unwrap_or_else(|e| format!("err({e})"))
    );
    let playlists = client
        .search(
            "Electronic Classics",
            Some(SearchFilter::Playlists),
            cancel.clone(),
        )
        .await;
    println!(
        "search_playlists={}",
        playlists
            .as_ref()
            .map(|p| format!("ok(tracks={})", p.tracks.len()))
            .unwrap_or_else(|e| format!("err({e})"))
    );

    // 3. Browse home & continuation
    let home = client.browse_home(cancel.clone()).await;
    println!(
        "browse_home={}",
        home.as_ref()
            .map(|h| format!(
                "ok(shelves={}, cont={})",
                h.shelves.len(),
                h.continuation.is_some()
            ))
            .unwrap_or_else(|e| format!("err({e})"))
    );
    if let Ok(ref h) = home
        && let Some(ref tok) = h.continuation
    {
        let cont = client.browse_home_continuation(tok, cancel.clone()).await;
        println!(
            "browse_home_cont={}",
            cont.as_ref()
                .map(|c| format!("ok(shelves={})", c.shelves.len()))
                .unwrap_or_else(|e| format!("err({e})"))
        );
    }

    // 4. Player API & stream resolution on first found track
    if let Ok(ref s) = songs
        && let Some(first) = s.tracks.first()
    {
        println!("probe_video_id={} title={:?}", first.video_id, first.title);
        let player_api = Arc::new(PlayerApiClient::new(Arc::clone(&router), Arc::clone(&auth)));
        let resolver = YouTubeStreamResolver::new(player_api, router, auth);
        let req = StreamRequest {
            quality_tier: QualityTier::High,
            target_title: Some(first.title.clone()),
            ..Default::default()
        };
        let res = resolver.resolve(&first.video_id, &req, cancel).await;
        match res {
            Ok(stream) => {
                println!(
                    "stream_resolve=OK mime={:?} codec={:?} bitrate={:?} seekable={}",
                    stream.metadata.mime_type,
                    stream.metadata.codec,
                    stream.metadata.bitrate_kbps,
                    stream.metadata.seekable
                );
            }
            Err(e) => {
                println!("stream_resolve=ERR({e})");
            }
        }
    }
}
