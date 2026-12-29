use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{
    ACCEPT_LANGUAGE, AUTHORIZATION, CONTENT_TYPE, COOKIE, HeaderMap, HeaderName, HeaderValue,
    ORIGIN, REFERER, RETRY_AFTER, USER_AGENT,
};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::proxy::ProxyRouter;
use crate::source::{
    MusicSource, ResolvedStream, SourceError, SourceHealth, SourceKind, SourceTrack, StreamRequest,
};
use crate::youtube::auth::{
    InnertubeAuthState, MUSIC_ORIGIN, compute_sapisid_hash, current_unix_secs, extract_sapisid,
    extract_visitor_id_from_sw_js,
};
use crate::youtube::error::InnertubeError;
use crate::youtube::models::{
    InnertubeArtistPage, InnertubeClientContext, InnertubeContext, InnertubeHomePage,
    InnertubePlaylistPage, InnertubeRequestContext, InnertubeSearchPage,
    InnertubeSearchSuggestions, InnertubeUserContext, MUSIC_BASE_URL, SearchFilter,
    WEB_REMIX_CLIENT_ID, WEB_REMIX_CLIENT_NAME, WEB_REMIX_FALLBACK_VERSION, WEB_USER_AGENT,
};
use crate::youtube::parser::{
    InnertubeWatchPage, parse_artist_page, parse_home, parse_playlist_or_album, parse_search_page,
    parse_search_suggestions, parse_watch_next_page,
};
use crate::youtube::player::YouTubeStreamResolver;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const RETRY_ATTEMPTS: usize = 3;

/// YouTube Music `WEB_REMIX` Innertube client.
pub struct InnertubeClient {
    base_url: String,
    sw_js_url: String,
    proxy_router: Arc<ProxyRouter>,
    auth: Arc<InnertubeAuthState>,
    hl: String,
    gl: String,
}

impl InnertubeClient {
    pub fn new(proxy_router: Arc<ProxyRouter>, auth: Arc<InnertubeAuthState>) -> Self {
        Self::with_base_urls(
            MUSIC_BASE_URL,
            "https://www.youtube.com/sw.js_data",
            proxy_router,
            auth,
        )
    }

    pub fn with_base_urls(
        base_url: impl Into<String>,
        sw_js_url: impl Into<String>,
        proxy_router: Arc<ProxyRouter>,
        auth: Arc<InnertubeAuthState>,
    ) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            sw_js_url: sw_js_url.into(),
            proxy_router,
            auth,
            hl: "en".to_string(),
            gl: "US".to_string(),
        }
    }

    /// Fetches an anonymous `X-Goog-Visitor-Id` from `sw.js_data` if none is cached.
    pub async fn ensure_visitor_data(
        &self,
        cancel: CancellationToken,
    ) -> Result<Option<String>, InnertubeError> {
        if let Some(existing) = self.auth.snapshot().visitor_data {
            return Ok(Some(existing));
        }
        if cancel.is_cancelled() {
            return Err(InnertubeError::Cancelled);
        }

        let client = self
            .proxy_router
            .client_for(Some("youtube-music"), Some(&self.sw_js_url))
            .map_err(|e| InnertubeError::Proxy(e.to_string()))?;

        let fut = client
            .get(&self.sw_js_url)
            .header(USER_AGENT, WEB_USER_AGENT)
            .timeout(REQUEST_TIMEOUT)
            .send();

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(InnertubeError::Cancelled),
            res = fut => res.map_err(|e| InnertubeError::Network(e.to_string()))?,
        };

        if !resp.status().is_success() {
            return Ok(None);
        }
        let body = resp
            .text()
            .await
            .map_err(|e| InnertubeError::Network(e.to_string()))?;
        if let Some(vd) = extract_visitor_id_from_sw_js(&body) {
            self.auth.set_visitor_data(vd.clone(), false);
            return Ok(Some(vd));
        }
        Ok(None)
    }

    pub async fn search(
        &self,
        query: &str,
        filter: Option<SearchFilter>,
        cancel: CancellationToken,
    ) -> Result<InnertubeSearchPage, InnertubeError> {
        let mut extras = Map::new();
        extras.insert("query".to_string(), json!(query));
        if let Some(f) = filter {
            extras.insert("params".to_string(), json!(f.params()));
        }
        let val = self
            .post_music("search", &[], extras, false, false, cancel)
            .await?;
        Ok(parse_search_page(&val))
    }

    pub async fn search_continuation(
        &self,
        token: &str,
        cancel: CancellationToken,
    ) -> Result<InnertubeSearchPage, InnertubeError> {
        if token.trim().is_empty() {
            return Err(InnertubeError::MissingContinuationToken);
        }
        let mut extras = Map::new();
        extras.insert("continuation".to_string(), json!(token));
        let query_params = [("ctoken", token), ("continuation", token), ("type", "next")];
        let val = self
            .post_music("search", &query_params, extras, false, false, cancel)
            .await?;
        Ok(parse_search_page(&val))
    }

    pub async fn search_suggestions(
        &self,
        input: &str,
        cancel: CancellationToken,
    ) -> Result<InnertubeSearchSuggestions, InnertubeError> {
        let mut extras = Map::new();
        extras.insert("input".to_string(), json!(input));
        let val = self
            .post_music(
                "music/get_search_suggestions",
                &[],
                extras,
                true,
                false,
                cancel,
            )
            .await?;
        Ok(parse_search_suggestions(&val))
    }

    pub async fn browse_home(
        &self,
        cancel: CancellationToken,
    ) -> Result<InnertubeHomePage, InnertubeError> {
        let mut extras = Map::new();
        extras.insert("browseId".to_string(), json!("FEmusic_home"));
        let val = self
            .post_music("browse", &[], extras, true, true, cancel)
            .await?;
        let page = parse_home(&val);
        tracing::info!(
            target: "bitchord::youtube",
            shelves = page.shelves.len(),
            has_continuation = page.continuation.is_some(),
            "FEmusic_home parsed"
        );
        Ok(page)
    }

    /// Generic authenticated or public `browse` call (e.g. `FEmusic_history`, `FEmusic_liked_playlists`,
    /// `FEmusic_liked_albums`, `FEmusic_library_corpus_artists`, `FEmusic_liked_videos`).
    pub async fn browse_section(
        &self,
        browse_id: &str,
        authenticated: bool,
        cancel: CancellationToken,
    ) -> Result<InnertubeHomePage, InnertubeError> {
        let mut extras = Map::new();
        extras.insert("browseId".to_string(), json!(browse_id));
        let val = self
            .post_music("browse", &[], extras, authenticated, true, cancel)
            .await?;
        Ok(parse_home(&val))
    }

    /// Fetches Up Next / Radio recommendations for a playing `video_id`.
    pub async fn next_watch_tracks(
        &self,
        video_id: &str,
        cancel: CancellationToken,
    ) -> Result<Vec<crate::youtube::models::InnertubeTrack>, InnertubeError> {
        let page = self
            .next_watch_radio(video_id, None, None, None, cancel)
            .await?;
        Ok(page.tracks)
    }

    /// Fetches Up Next / Radio (`RDAMVM<videoId>`) tracks and continuation token.
    pub async fn next_watch_radio(
        &self,
        video_id: &str,
        playlist_id: Option<&str>,
        params: Option<&str>,
        continuation: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<InnertubeWatchPage, InnertubeError> {
        let mut extras = Map::new();
        if let Some(tok) = continuation.filter(|s| !s.trim().is_empty()) {
            extras.insert("continuation".to_string(), json!(tok));
            let query_params = [("ctoken", tok), ("continuation", tok), ("type", "next")];
            let val = self
                .post_music("next", &query_params, extras, true, true, cancel)
                .await?;
            return Ok(parse_watch_next_page(&val));
        }

        extras.insert("videoId".to_string(), json!(video_id));
        let radio_pl = playlist_id
            .map(str::to_string)
            .unwrap_or_else(|| format!("RDAMVM{video_id}"));
        extras.insert("playlistId".to_string(), json!(radio_pl));
        if let Some(p) = params.filter(|s| !s.trim().is_empty()) {
            extras.insert("params".to_string(), json!(p));
        }
        extras.insert("isAudioOnly".to_string(), json!(true));
        let val = self
            .post_music("next", &[], extras, true, true, cancel)
            .await?;
        Ok(parse_watch_next_page(&val))
    }

    pub async fn browse_home_continuation(
        &self,
        token: &str,
        cancel: CancellationToken,
    ) -> Result<InnertubeHomePage, InnertubeError> {
        if token.trim().is_empty() {
            return Err(InnertubeError::MissingContinuationToken);
        }
        let mut extras = Map::new();
        extras.insert("continuation".to_string(), json!(token));
        let query_params = [("ctoken", token), ("continuation", token), ("type", "next")];
        let val = self
            .post_music("browse", &query_params, extras, true, true, cancel)
            .await?;
        Ok(parse_home(&val))
    }

    pub async fn browse_album(
        &self,
        browse_id: &str,
        cancel: CancellationToken,
    ) -> Result<InnertubePlaylistPage, InnertubeError> {
        let mut extras = Map::new();
        extras.insert("browseId".to_string(), json!(browse_id));
        let val = self
            .post_music("browse", &[], extras, true, true, cancel)
            .await?;
        Ok(parse_playlist_or_album(&val))
    }

    pub async fn browse_playlist(
        &self,
        browse_id: &str,
        cancel: CancellationToken,
    ) -> Result<InnertubePlaylistPage, InnertubeError> {
        self.browse_with_params(browse_id, None, cancel).await
    }

    pub async fn browse_with_params(
        &self,
        browse_id: &str,
        params: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<InnertubePlaylistPage, InnertubeError> {
        let mut extras = Map::new();
        extras.insert("browseId".to_string(), json!(browse_id));
        if let Some(p) = params.filter(|s| !s.trim().is_empty()) {
            extras.insert("params".to_string(), json!(p));
        }
        let val = self
            .post_music("browse", &[], extras, true, true, cancel)
            .await?;
        Ok(parse_playlist_or_album(&val))
    }

    /// Fetches a playlist/album/artist-songs browse endpoint and follows all `continuation` pages up to `max_pages`.
    pub async fn browse_playlist_all(
        &self,
        browse_id: &str,
        params: Option<&str>,
        max_pages: usize,
        cancel: CancellationToken,
    ) -> Result<InnertubePlaylistPage, InnertubeError> {
        let mut page = self
            .browse_with_params(browse_id, params, cancel.clone())
            .await?;
        let mut seen_tokens = std::collections::HashSet::new();
        let mut pages_fetched = 1usize;
        while pages_fetched < max_pages {
            let Some(tok) = page.continuation.take() else {
                break;
            };
            if tok.trim().is_empty() || !seen_tokens.insert(tok.clone()) {
                break;
            }
            match self
                .browse_playlist_continuation(&tok, cancel.clone())
                .await
            {
                Ok(next) => {
                    if next.tracks.is_empty() && next.continuation.is_none() {
                        break;
                    }
                    page.tracks.extend(next.tracks);
                    page.continuation = next.continuation;
                    pages_fetched += 1;
                }
                Err(_) => break,
            }
        }
        page.continuation = None;
        Ok(page)
    }

    pub async fn browse_playlist_continuation(
        &self,
        token: &str,
        cancel: CancellationToken,
    ) -> Result<InnertubePlaylistPage, InnertubeError> {
        if token.trim().is_empty() {
            return Err(InnertubeError::MissingContinuationToken);
        }
        let mut extras = Map::new();
        extras.insert("continuation".to_string(), json!(token));
        let query_params = [("ctoken", token), ("continuation", token), ("type", "next")];
        let val = self
            .post_music("browse", &query_params, extras, true, true, cancel)
            .await?;
        Ok(parse_playlist_or_album(&val))
    }

    pub async fn browse_artist(
        &self,
        browse_id: &str,
        cancel: CancellationToken,
    ) -> Result<InnertubeArtistPage, InnertubeError> {
        let mut extras = Map::new();
        extras.insert("browseId".to_string(), json!(browse_id));
        let val = self
            .post_music("browse", &[], extras, true, true, cancel)
            .await?;
        Ok(parse_artist_page(&val, browse_id))
    }

    /// Fetches unsynced plain lyrics from YouTube Music's watch `Lyrics` tab (`browseId` starting with `MPLY`).
    pub async fn fetch_lyrics_by_video_id(
        &self,
        video_id: &str,
        cancel: CancellationToken,
    ) -> Result<Option<String>, InnertubeError> {
        let mut next_extras = Map::new();
        next_extras.insert("videoId".to_string(), json!(video_id));
        next_extras.insert("isAudioOnly".to_string(), json!(true));
        let next_val = self
            .post_music("next", &[], next_extras, false, true, cancel.clone())
            .await?;

        let Some(browse_id) = find_mply_browse_id(&next_val) else {
            return Ok(None);
        };

        let mut browse_extras = Map::new();
        browse_extras.insert("browseId".to_string(), json!(browse_id));
        let browse_val = self
            .post_music("browse", &[], browse_extras, false, true, cancel)
            .await?;

        Ok(extract_lyrics_description(&browse_val))
    }

    /// Fetches authenticated user profile (display name, email, avatar URL) from
    /// YouTube Music `account/account_menu`.
    pub async fn fetch_account_menu(
        &self,
        cancel: CancellationToken,
    ) -> Result<(Option<String>, Option<String>, Option<String>), InnertubeError> {
        let mut extras = Map::new();
        extras.insert("deviceOutput".to_string(), json!("DEVICE_OUTPUT_NONE"));
        let val = self
            .post_music("account/account_menu", &[], extras, true, true, cancel)
            .await?;
        let header = val
            .get("actions")
            .and_then(|a| a.as_array())
            .and_then(|arr| arr.first())
            .and_then(|a| a.pointer("/openPopupAction/popup/multiPageMenuRenderer/header/activeAccountHeaderRenderer"));
        let Some(hdr) = header else {
            return Ok((None, None, None));
        };
        let extract_runs = |v: Option<&Value>| -> Option<String> {
            v.and_then(|x| x.get("runs"))
                .and_then(|r| r.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|t| t.get("text").and_then(|s| s.as_str()))
                        .collect::<String>()
                })
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        let name = extract_runs(hdr.get("accountName"));
        let email = extract_runs(hdr.get("email"));
        let avatar = hdr
            .pointer("/accountPhoto/thumbnails")
            .and_then(|t| t.as_array())
            .and_then(|arr| arr.last())
            .and_then(|t| t.get("url"))
            .and_then(|u| u.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Ok((name, email, avatar))
    }

    /// Refreshes rotating Google/YouTube Music session cookies (`__Secure-1PSIDTS`,
    /// `__Secure-3PSIDTS`, `SIDCC`, etc.) by performing a lightweight authenticated GET to
    /// `https://music.youtube.com/` and merging any returned `Set-Cookie` headers.
    /// Returns `Ok(Some(updated_cookie))` when the cookie string changed.
    pub async fn refresh_rotating_cookies(
        &self,
        cancel: CancellationToken,
    ) -> Result<Option<String>, InnertubeError> {
        let mut sess = self.auth.snapshot();
        let Some(existing_cookie) = sess.cookie.clone() else {
            return Ok(None);
        };
        let client = self
            .proxy_router
            .client_for(Some("youtube-music"), Some("https://music.youtube.com/"))
            .map_err(|e| InnertubeError::Proxy(e.to_string()))?;
        let req = client
            .get("https://music.youtube.com/")
            .header("Cookie", &existing_cookie)
            .header(
                "User-Agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
            )
            .timeout(std::time::Duration::from_secs(10));
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(InnertubeError::Cancelled),
            res = req.send() => res.map_err(|e| InnertubeError::Network(e.to_string()))?,
        };
        let set_cookies: Vec<String> = resp
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(|raw| raw.split(';').next().map(|kv| kv.trim().to_string()))
            .filter(|kv| kv.contains('='))
            .collect();
        if set_cookies.is_empty() {
            return Ok(None);
        }
        let mut pairs: Vec<(String, String)> = existing_cookie
            .split(';')
            .filter_map(|part| {
                let (k, v) = part.trim().split_once('=')?;
                Some((k.trim().to_string(), v.trim().to_string()))
            })
            .collect();
        let mut changed = false;
        for kv in set_cookies {
            if let Some((k, v)) = kv.split_once('=') {
                let k = k.trim();
                let v = v.trim();
                if let Some(slot) = pairs.iter_mut().find(|(ek, _)| ek == k) {
                    if slot.1 != v && !v.is_empty() {
                        slot.1 = v.to_string();
                        changed = true;
                    }
                } else if !v.is_empty() {
                    pairs.push((k.to_string(), v.to_string()));
                    changed = true;
                }
            }
        }
        if !changed {
            return Ok(None);
        }
        let merged = pairs
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        sess.cookie = Some(merged.clone());
        self.auth.set_session(sess);
        Ok(Some(merged))
    }

    pub fn build_headers(&self, authenticated: bool) -> HeaderMap {
        let session = self.auth.snapshot();
        let client_version = session
            .client_version
            .as_deref()
            .unwrap_or(WEB_REMIX_FALLBACK_VERSION);

        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(WEB_USER_AGENT));
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            HeaderName::from_static("x-origin"),
            HeaderValue::from_static(MUSIC_ORIGIN),
        );
        headers.insert(ORIGIN, HeaderValue::from_static(MUSIC_ORIGIN));
        headers.insert(
            REFERER,
            HeaderValue::from_static("https://music.youtube.com/"),
        );
        headers.insert(
            HeaderName::from_static("x-youtube-client-name"),
            HeaderValue::from_static(WEB_REMIX_CLIENT_ID),
        );
        if let Ok(v) = HeaderValue::from_str(client_version) {
            headers.insert(HeaderName::from_static("x-youtube-client-version"), v);
        }
        if let Ok(lang) = HeaderValue::from_str(&self.hl) {
            headers.insert(ACCEPT_LANGUAGE, lang);
        }
        if let Some(vd) = &session.visitor_data
            && let Ok(v) = HeaderValue::from_str(vd)
        {
            headers.insert(HeaderName::from_static("x-goog-visitor-id"), v);
        }

        if authenticated && let Some(cookie) = &session.cookie {
            if let Ok(c) = HeaderValue::from_str(cookie) {
                headers.insert(COOKIE, c);
            }
            if let Ok(au) = HeaderValue::from_str(&session.auth_user) {
                headers.insert(HeaderName::from_static("x-goog-authuser"), au);
            }
            if let Some(page_id) = &session.page_id
                && let Ok(pid) = HeaderValue::from_str(page_id)
            {
                headers.insert(HeaderName::from_static("x-goog-pageid"), pid);
            }
            if let Some(sapisid) = extract_sapisid(cookie) {
                let auth_header = compute_sapisid_hash(sapisid, MUSIC_ORIGIN, current_unix_secs());
                if let Ok(val) = HeaderValue::from_str(&auth_header) {
                    headers.insert(AUTHORIZATION, val);
                }
            }
        }

        headers
    }

    pub fn build_body(
        &self,
        extras: &Map<String, Value>,
        include_gl: bool,
        authenticated: bool,
    ) -> Value {
        let session = self.auth.snapshot();
        let client_version = session
            .client_version
            .as_deref()
            .unwrap_or(WEB_REMIX_FALLBACK_VERSION);

        let user = if authenticated {
            session
                .data_sync_id
                .as_deref()
                .map(|dsid| InnertubeUserContext {
                    locked_safety_mode: false,
                    on_behalf_of_user: Some(dsid),
                })
        } else {
            None
        };

        let context = InnertubeContext {
            client: InnertubeClientContext {
                client_name: WEB_REMIX_CLIENT_NAME,
                client_version,
                hl: &self.hl,
                gl: if include_gl { Some(&self.gl) } else { None },
                visitor_data: session.visitor_data.as_deref(),
            },
            user,
            request: InnertubeRequestContext { use_ssl: true },
        };

        let mut root = match serde_json::to_value(context) {
            Ok(Value::Object(m)) => {
                let mut outer = Map::new();
                outer.insert("context".to_string(), Value::Object(m));
                outer
            }
            _ => Map::new(),
        };
        for (k, v) in extras {
            root.insert(k.clone(), v.clone());
        }
        Value::Object(root)
    }

    async fn post_music(
        &self,
        endpoint: &str,
        extra_query: &[(&str, &str)],
        extras: Map<String, Value>,
        authenticated: bool,
        include_gl: bool,
        cancel: CancellationToken,
    ) -> Result<Value, InnertubeError> {
        if cancel.is_cancelled() {
            return Err(InnertubeError::Cancelled);
        }

        let mut url = Url::parse(&format!("{}/{endpoint}", self.base_url))
            .map_err(|e| InnertubeError::Network(e.to_string()))?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("prettyPrint", "false");
            pairs.append_pair("hl", &self.hl);
            for (k, v) in extra_query {
                pairs.append_pair(k, v);
            }
        }

        let client = self
            .proxy_router
            .client_for(Some("youtube-music"), Some(url.as_str()))
            .map_err(|e| InnertubeError::Proxy(e.to_string()))?;

        let body = self.build_body(&extras, include_gl, authenticated);

        let mut attempt = 0;
        loop {
            if cancel.is_cancelled() {
                return Err(InnertubeError::Cancelled);
            }

            // Recompute headers each attempt so SAPISIDHASH timestamp stays fresh.
            let headers = self.build_headers(authenticated);
            let req_fut = client
                .post(url.clone())
                .headers(headers)
                .json(&body)
                .timeout(REQUEST_TIMEOUT)
                .send();

            let resp = tokio::select! {
                _ = cancel.cancelled() => return Err(InnertubeError::Cancelled),
                res = req_fut => match res {
                    Ok(r) => r,
                    Err(err) => {
                        if err.is_timeout() || attempt + 1 >= RETRY_ATTEMPTS {
                            return Err(InnertubeError::Network(err.to_string()));
                        }
                        attempt += 1;
                        let backoff = Duration::from_millis(500 * attempt as u64);
                        tokio::select! {
                            _ = cancel.cancelled() => return Err(InnertubeError::Cancelled),
                            _ = tokio::time::sleep(backoff) => {}
                        }
                        continue;
                    }
                }
            };

            let status = resp.status();
            let set_cookies: Vec<String> = resp
                .headers()
                .get_all(reqwest::header::SET_COOKIE)
                .iter()
                .filter_map(|v| v.to_str().ok().map(str::to_string))
                .collect();
            if !set_cookies.is_empty() && self.auth.apply_set_cookies(&set_cookies) {
                tracing::debug!(
                    target: "bitchord::youtube",
                    endpoint,
                    count = set_cookies.len(),
                    "Captured rotated YouTube Music cookies"
                );
            }
            if status.as_u16() == 401 || status.as_u16() == 403 {
                let err_body = resp.text().await.unwrap_or_default();
                let preview: String = err_body.chars().take(500).collect();
                let snap = self.auth.snapshot();
                let cookie_str = snap.cookie.as_deref().unwrap_or("");
                let cookie_keys: Vec<&str> = [
                    "SAPISID",
                    "__Secure-3PAPISID",
                    "__Secure-1PAPISID",
                    "__Secure-1PSIDTS",
                    "__Secure-3PSIDTS",
                    "SIDCC",
                    "SID",
                ]
                .into_iter()
                .filter(|k| {
                    cookie_str
                        .split(';')
                        .any(|p| p.trim().starts_with(&format!("{k}=")))
                })
                .collect();
                let sapisid_ts = extract_sapisid(cookie_str).map(|s| {
                    let h = compute_sapisid_hash(s, MUSIC_ORIGIN, current_unix_secs());
                    h.chars().take(24).collect::<String>()
                });
                tracing::warn!(
                    target: "bitchord::youtube",
                    endpoint,
                    status = status.as_u16(),
                    authenticated,
                    origin = MUSIC_ORIGIN,
                    auth_user = %snap.auth_user,
                    has_page_id = snap.page_id.is_some(),
                    has_visitor_data = snap.visitor_data.is_some(),
                    cookie_keys = ?cookie_keys,
                    sapisidhash_prefix = ?sapisid_ts,
                    body = %preview,
                    "Innertube authentication rejected"
                );
                return Err(InnertubeError::Authentication(format!(
                    "HTTP {}",
                    status.as_u16()
                )));
            }
            if status.as_u16() == 429 {
                let retry_after = resp
                    .headers()
                    .get(RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .map(Duration::from_secs);
                tracing::warn!(
                    target: "bitchord::youtube",
                    endpoint,
                    status = 429,
                    "Innertube rate limited"
                );
                return Err(InnertubeError::RateLimited { retry_after });
            }
            if status.is_server_error() {
                let err_body = resp.text().await.unwrap_or_default();
                let preview: String = err_body.chars().take(280).collect();
                tracing::warn!(
                    target: "bitchord::youtube",
                    endpoint,
                    status = status.as_u16(),
                    body = %preview,
                    "Innertube server error"
                );
                return Err(InnertubeError::ServiceUnavailable {
                    status: status.as_u16(),
                });
            }
            if !status.is_success() {
                let err_body = resp.text().await.unwrap_or_default();
                let preview: String = err_body.chars().take(280).collect();
                tracing::warn!(
                    target: "bitchord::youtube",
                    endpoint,
                    status = status.as_u16(),
                    body = %preview,
                    "Innertube unexpected HTTP status"
                );
                return Err(InnertubeError::InvalidResponse(format!(
                    "HTTP {}",
                    status.as_u16()
                )));
            }

            let text = resp
                .text()
                .await
                .map_err(|e| InnertubeError::Network(e.to_string()))?;
            let parsed: Value = serde_json::from_str(&text).map_err(|e| {
                let preview: String = text.chars().take(280).collect();
                tracing::warn!(
                    target: "bitchord::youtube",
                    endpoint,
                    error = %e,
                    body = %preview,
                    "Innertube JSON parse error"
                );
                InnertubeError::InvalidResponse(e.to_string())
            })?;

            if let Some(vd) = parsed
                .get("responseContext")
                .and_then(|rc| rc.get("visitorData"))
                .and_then(Value::as_str)
            {
                self.auth.set_visitor_data(vd.to_string(), false);
            }

            return Ok(parsed);
        }
    }
}

/// Adapts `InnertubeClient` and `YouTubeStreamResolver` into the unified `MusicSource` trait.
pub struct YouTubeMusicProvider {
    client: Arc<InnertubeClient>,
    stream_resolver: Option<Arc<YouTubeStreamResolver>>,
    last_health: std::sync::RwLock<SourceHealth>,
}

impl YouTubeMusicProvider {
    pub fn new(client: Arc<InnertubeClient>) -> Self {
        Self {
            client,
            stream_resolver: None,
            last_health: std::sync::RwLock::new(SourceHealth::Healthy),
        }
    }

    pub fn with_stream_resolver(mut self, resolver: Arc<YouTubeStreamResolver>) -> Self {
        self.stream_resolver = Some(resolver);
        self
    }

    pub fn client(&self) -> &Arc<InnertubeClient> {
        &self.client
    }

    fn set_health(&self, h: SourceHealth) {
        if let Ok(mut w) = self.last_health.write() {
            *w = h;
        }
    }
}

#[async_trait]
impl MusicSource for YouTubeMusicProvider {
    fn id(&self) -> &str {
        "youtube-music"
    }

    fn display_name(&self) -> &str {
        "YouTube Music"
    }

    fn kind(&self) -> SourceKind {
        SourceKind::YouTubeMusic
    }

    fn health(&self) -> SourceHealth {
        self.last_health
            .read()
            .map(|g| g.clone())
            .unwrap_or(SourceHealth::Healthy)
    }

    async fn search(
        &self,
        query: &str,
        _request: &StreamRequest,
        cancel: CancellationToken,
    ) -> Result<Vec<SourceTrack>, SourceError> {
        match self
            .client
            .search(query, Some(SearchFilter::Songs), cancel)
            .await
        {
            Ok(page) => {
                self.set_health(SourceHealth::Healthy);
                Ok(page
                    .tracks
                    .into_iter()
                    .map(super::models::InnertubeTrack::into_source_track)
                    .collect())
            }
            Err(err) => {
                let se: SourceError = err.into();
                match &se {
                    SourceError::RateLimited { retry_after } => {
                        self.set_health(SourceHealth::RateLimited {
                            retry_after: *retry_after,
                        });
                    }
                    SourceError::AuthRejected(_) | SourceError::AuthRequired => {
                        self.set_health(SourceHealth::AuthRequired);
                    }
                    SourceError::Unavailable(r)
                    | SourceError::ProxyFailure(r)
                    | SourceError::Network(r) => {
                        self.set_health(SourceHealth::Unavailable { reason: r.clone() });
                    }
                    _ => {}
                }
                Err(se)
            }
        }
    }

    async fn track_details(
        &self,
        track_id: &str,
        cancel: CancellationToken,
    ) -> Result<SourceTrack, SourceError> {
        let page = self
            .client
            .search(track_id, Some(SearchFilter::Songs), cancel)
            .await
            .map_err(SourceError::from)?;
        page.tracks
            .into_iter()
            .find(|t| t.video_id == track_id)
            .map(super::models::InnertubeTrack::into_source_track)
            .ok_or(SourceError::NotFound)
    }

    async fn resolve_stream(
        &self,
        track: &SourceTrack,
        request: &StreamRequest,
        cancel: CancellationToken,
    ) -> Result<ResolvedStream, SourceError> {
        let Some(resolver) = &self.stream_resolver else {
            return Err(SourceError::Unavailable(
                "YouTube stream resolver not configured".into(),
            ));
        };
        resolver
            .resolve(&track.track_id, request, cancel)
            .await
            .map_err(SourceError::from)
    }
}

fn find_mply_browse_id(val: &Value) -> Option<String> {
    match val {
        Value::String(s) if s.starts_with("MPLY") => Some(s.clone()),
        Value::Array(arr) => arr.iter().find_map(find_mply_browse_id),
        Value::Object(obj) => obj.values().find_map(find_mply_browse_id),
        _ => None,
    }
}

fn extract_lyrics_description(val: &Value) -> Option<String> {
    if let Some(obj) = val.as_object() {
        if let Some(shelf) = obj.get("musicDescriptionShelfRenderer")
            && let Some(runs) = shelf
                .pointer("/description/runs")
                .and_then(|v| v.as_array())
        {
            let joined: String = runs
                .iter()
                .filter_map(|r| r.get("text").and_then(|t| t.as_str()))
                .collect();
            let trimmed = joined.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        for v in obj.values() {
            if let Some(found) = extract_lyrics_description(v) {
                return Some(found);
            }
        }
    } else if let Some(arr) = val.as_array() {
        for v in arr {
            if let Some(found) = extract_lyrics_description(v) {
                return Some(found);
            }
        }
    }
    None
}
