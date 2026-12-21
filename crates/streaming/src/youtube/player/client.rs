use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, ORIGIN, REFERER};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::proxy::ProxyRouter;
use crate::youtube::auth::InnertubeAuthState;
use crate::youtube::models::MUSIC_BASE_URL;
use crate::youtube::player::error::PlayerError;
use crate::youtube::player::models::{PlayerClientKind, PlayerResponse};

const PLAYER_TIMEOUT: Duration = Duration::from_secs(20);

/// Calls `POST /youtubei/v1/player` with verified upstream client payloads (never sending `adPlaybackContext`).
pub struct PlayerApiClient {
    base_url: String,
    proxy_router: Arc<ProxyRouter>,
    auth: Arc<InnertubeAuthState>,
}

impl PlayerApiClient {
    pub fn new(proxy_router: Arc<ProxyRouter>, auth: Arc<InnertubeAuthState>) -> Self {
        Self::with_base_url(MUSIC_BASE_URL, proxy_router, auth)
    }

    pub fn with_base_url(
        base_url: impl Into<String>,
        proxy_router: Arc<ProxyRouter>,
        auth: Arc<InnertubeAuthState>,
    ) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            proxy_router,
            auth,
        }
    }

    pub async fn fetch_player(
        &self,
        video_id: &str,
        client_kind: PlayerClientKind,
        po_token: Option<&str>,
        signature_timestamp: Option<u32>,
        cancel: CancellationToken,
    ) -> Result<PlayerResponse, PlayerError> {
        if cancel.is_cancelled() {
            return Err(PlayerError::Cancelled);
        }

        let mut url = Url::parse(&format!("{}/player", self.base_url))
            .map_err(|e| PlayerError::Network(e.to_string()))?;
        url.query_pairs_mut().append_pair("prettyPrint", "false");

        let session = self.auth.snapshot();
        let mut client_obj = serde_json::Map::new();
        client_obj.insert("clientName".into(), json!(client_kind.client_name()));
        client_obj.insert("clientVersion".into(), json!(client_kind.client_version()));
        client_obj.insert("hl".into(), json!("en"));
        client_obj.insert("gl".into(), json!("US"));
        if client_kind == PlayerClientKind::VisionOs {
            client_obj.insert("osName".into(), json!("VISION_OS"));
            client_obj.insert("deviceModel".into(), json!("RealityDevice14,1"));
            client_obj.insert("platform".into(), json!("MOBILE"));
        }
        if let Some(vd) = &session.visitor_data {
            client_obj.insert("visitorData".into(), json!(vd));
        }

        let mut content_playback_ctx = serde_json::Map::new();
        content_playback_ctx.insert("html5Preference".into(), json!("HTML5_PREF_WANTS"));
        if let Some(sts) = signature_timestamp {
            content_playback_ctx.insert("signatureTimestamp".into(), json!(sts));
        }

        let mut body = serde_json::Map::new();
        body.insert(
            "context".into(),
            json!({
                "client": serde_json::Value::Object(client_obj),
                "request": { "useSsl": true }
            }),
        );
        body.insert("videoId".into(), json!(video_id));
        body.insert("contentCheckOk".into(), json!(true));
        body.insert("racyCheckOk".into(), json!(true));
        body.insert(
            "playbackContext".into(),
            json!({
                "contentPlaybackContext": serde_json::Value::Object(content_playback_ctx)
            }),
        );
        if let Some(pot) = po_token {
            body.insert(
                "serviceIntegrityDimensions".into(),
                json!({ "poToken": pot }),
            );
        }

        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            HeaderName::from_static("x-youtube-client-name"),
            HeaderValue::from_static(client_kind.client_id()),
        );
        headers.insert(
            HeaderName::from_static("x-youtube-client-version"),
            HeaderValue::from_static(client_kind.client_version()),
        );
        if client_kind.is_browser_shaped() {
            headers.insert(
                ORIGIN,
                HeaderValue::from_static("https://music.youtube.com"),
            );
            headers.insert(
                REFERER,
                HeaderValue::from_static("https://music.youtube.com/"),
            );
        }

        let client = self
            .proxy_router
            .client_for(Some("youtube-music"), Some(url.as_str()))
            .map_err(|e| PlayerError::Proxy(e.to_string()))?;

        let fut = client
            .post(url)
            .headers(headers)
            .json(&serde_json::Value::Object(body))
            .timeout(PLAYER_TIMEOUT)
            .send();

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(PlayerError::Cancelled),
            res = fut => res.map_err(|e| PlayerError::Network(e.to_string()))?,
        };

        let status = resp.status();
        if !status.is_success() {
            return Err(PlayerError::Network(format!("HTTP {}", status.as_u16())));
        }

        let text = resp
            .text()
            .await
            .map_err(|e| PlayerError::Network(e.to_string()))?;
        serde_json::from_str::<PlayerResponse>(&text)
            .map_err(|e| PlayerError::InvalidResponse(e.to_string()))
    }
}
