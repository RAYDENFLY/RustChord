use std::sync::Arc;

use bitchord_settings::{
    ProxyConfig, ProxyMode, ProxyProtocol, ProxySettings, SourceProxyOverride,
};
use bitchord_streaming::addon::{AddonClient, AddonConfig};
use bitchord_streaming::{ProxyRouter, SourceError};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn direct_connection_works_without_proxy() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "tracks": [] })))
        .mount(&server)
        .await;

    let router = Arc::new(ProxyRouter::default());
    let client = Arc::new(
        AddonClient::with_proxy_router(
            AddonConfig {
                id: "direct-addon".into(),
                raw_url: server.uri(),
                picked_quality: None,
                enabled: true,
            },
            router,
            "0.1.0",
            None,
        )
        .unwrap(),
    );

    let tracks = client
        .search(
            "test",
            None,
            None,
            bitchord_streaming::QualityTier::Lossless,
            false,
            CancellationToken::new(),
        )
        .await
        .expect("direct request should succeed");
    assert!(tracks.is_empty());
}

#[tokio::test]
async fn http_proxy_routes_traffic_and_sends_proxy_auth() {
    // Minimal local HTTP proxy stub that captures the request line & Proxy-Authorization header
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_port = listener.local_addr().unwrap().port();

    let server_task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 4096];
        let n = socket.read(&mut buf).await.unwrap();
        let req_text = String::from_utf8_lossy(&buf[..n]).to_string();
        let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{\"tracks\":[]}";
        socket.write_all(resp.as_bytes()).await.unwrap();
        req_text
    });

    let router = Arc::new(ProxyRouter::new(ProxySettings {
        global: ProxyConfig {
            enabled: true,
            protocol: ProxyProtocol::Http,
            host: "127.0.0.1".into(),
            port: proxy_port,
            username: "alice".into(),
            password: "super-secret-password".into(),
        },
        ..Default::default()
    }));

    let client = router
        .client_for(Some("any-source"), Some("http://example.invalid/search"))
        .expect("valid proxy client");
    let res = client
        .get("http://example.invalid/search")
        .send()
        .await
        .expect("proxy stub should respond");
    assert_eq!(res.status().as_u16(), 200);

    let captured = server_task.await.unwrap();
    assert!(captured.contains("GET http://example.invalid/search"));
    assert!(
        captured
            .to_ascii_lowercase()
            .contains("proxy-authorization: basic")
    );
}

#[tokio::test]
async fn socks5_proxy_client_builds_and_fails_closed_when_unreachable() {
    let router = ProxyRouter::new(ProxySettings {
        global: ProxyConfig {
            enabled: true,
            protocol: ProxyProtocol::Socks5,
            host: "127.0.0.1".into(),
            port: 1, // unreachable port
            username: "bob".into(),
            password: "secret".into(),
        },
        ..Default::default()
    });

    let client = router
        .client_for(Some("youtube-music"), Some("https://music.youtube.com/"))
        .expect("SOCKS5 client builds");
    let err = client
        .get("http://127.0.0.1:9/test")
        .send()
        .await
        .expect_err("unreachable SOCKS5 proxy must fail closed");
    assert!(err.is_connect() || err.is_request());
}

#[tokio::test]
async fn per_source_override_and_global_fallback_and_fail_closed() {
    let mut settings = ProxySettings {
        global: ProxyConfig {
            enabled: true,
            protocol: ProxyProtocol::Http,
            host: "".into(), // invalid global proxy!
            port: 0,
            username: String::new(),
            password: String::new(),
        },
        youtube_music: SourceProxyOverride {
            mode: ProxyMode::Direct,
            config: ProxyConfig::default(),
        },
        ..Default::default()
    };
    settings.addons.insert(
        "inherit-addon".into(),
        SourceProxyOverride {
            mode: ProxyMode::Inherit,
            config: ProxyConfig::default(),
        },
    );
    settings.addons.insert(
        "disabled-custom".into(),
        SourceProxyOverride {
            mode: ProxyMode::Custom,
            config: ProxyConfig {
                enabled: false,
                host: "127.0.0.1".into(),
                port: 8080,
                ..Default::default()
            },
        },
    );

    let router = ProxyRouter::new(settings);

    // Per-source Direct override succeeds even when global proxy is invalid
    assert!(
        router
            .client_for(Some("youtube-music"), Some("https://music.youtube.com/"))
            .is_ok()
    );

    // Inherit falls back to global and fails closed on invalid global config
    let inherit_err = router
        .client_for(Some("inherit-addon"), Some("https://addon.example.com/"))
        .expect_err("inherit must fail closed");
    assert!(matches!(inherit_err, SourceError::ProxyFailure(_)));

    // Custom mode with enabled=false fails closed
    let custom_err = router
        .client_for(Some("disabled-custom"), Some("https://addon.example.com/"))
        .expect_err("disabled custom proxy must fail closed");
    assert!(matches!(custom_err, SourceError::ProxyFailure(_)));
}

#[test]
fn proxy_credentials_are_redacted_in_debug_and_not_serialized() {
    let cfg = ProxyConfig {
        enabled: true,
        protocol: ProxyProtocol::Socks5,
        host: "proxy.example.com".into(),
        port: 1080,
        username: "user1".into(),
        password: "top-secret-password-123".into(),
    };
    let debug_str = format!("{cfg:?}");
    assert!(!debug_str.contains("top-secret-password-123"));
    assert!(debug_str.contains("<REDACTED>"));

    let toml_str = toml::to_string(&cfg).expect("serialize");
    assert!(!toml_str.contains("top-secret-password-123"));
}
