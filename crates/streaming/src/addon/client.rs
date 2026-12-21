use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use reqwest::header::{
    ACCEPT, HeaderMap, HeaderValue, LOCATION, RETRY_AFTER, USER_AGENT, WWW_AUTHENTICATE,
};
use serde_json::Value;
use tokio::sync::{Mutex, broadcast};
use tokio_util::sync::CancellationToken;
use tracing::warn;
use url::Url;

use crate::addon::auth::{AddonAuth, parse_bitchord_www_authenticate};
use crate::addon::models::{
    AddonManifest, AddonStream, AddonTrack, build_settings_params, normalize_base_url,
    parse_search_response,
};
use crate::proxy::ProxyRouter;
use crate::source::{QualityTier, SourceError};

const MANIFEST_TTL: Duration = Duration::from_secs(10 * 60);
const SEARCH_TTL: Duration = Duration::from_secs(10 * 60);
const STREAM_TTL: Duration = Duration::from_secs(5 * 60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(45);
const MAX_RATE_LIMIT_RETRIES: u32 = 2;
const MAX_AUTH_RETRIES: u32 = 2;
const MAX_REDIRECTS: usize = 3;
const MAX_CACHE_ENTRIES: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddonConfig {
    pub id: String,
    pub raw_url: String,
    pub picked_quality: Option<String>,
    pub enabled: bool,
}

#[derive(Clone)]
struct CachedEntry<T> {
    value: T,
    inserted_at: Instant,
    ttl: Duration,
}

type SharedOutcome = Result<Value, SourceError>;
type InFlightMap = HashMap<String, broadcast::Sender<SharedOutcome>>;

/// Bounded TTL cache + in-flight call deduplication (`SharedCalls`).
struct SharedCalls {
    in_flight: Mutex<InFlightMap>,
    cache: Mutex<HashMap<String, CachedEntry<Value>>>,
}

impl SharedCalls {
    fn new() -> Self {
        Self {
            in_flight: Mutex::new(HashMap::new()),
            cache: Mutex::new(HashMap::new()),
        }
    }

    async fn clear_prefix(&self, prefix: &str) {
        let mut cache = self.cache.lock().await;
        cache.retain(|k, _| !k.starts_with(prefix));
    }

    async fn get_or_fetch<F, Fut>(
        &self,
        key: &str,
        ttl: Duration,
        fetch: F,
    ) -> Result<Value, SourceError>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<Value, SourceError>> + Send + 'static,
    {
        {
            let mut cache = self.cache.lock().await;
            if let Some(entry) = cache.get(key) {
                if entry.inserted_at.elapsed() < entry.ttl {
                    return Ok(entry.value.clone());
                }
                cache.remove(key);
            }
        }

        let mut rx = {
            let mut in_flight = self.in_flight.lock().await;
            if let Some(tx) = in_flight.get(key) {
                Some(tx.subscribe())
            } else {
                let (tx, _) = broadcast::channel(1);
                in_flight.insert(key.to_string(), tx);
                None
            }
        };

        if let Some(ref mut receiver) = rx {
            return match receiver.recv().await {
                Ok(res) => res,
                Err(_) => Err(SourceError::Cancelled),
            };
        }

        // Run fetch on a detached task so caller cancellation doesn't abort shared work.
        let result = tokio::spawn(fetch())
            .await
            .unwrap_or_else(|_| Err(SourceError::Unavailable("task panicked".into())));

        if let Ok(ref val) = result {
            let mut cache = self.cache.lock().await;
            if cache.len() >= MAX_CACHE_ENTRIES
                && let Some(oldest_key) = cache
                    .iter()
                    .min_by_key(|(_, v)| v.inserted_at)
                    .map(|(k, _)| k.clone())
            {
                cache.remove(&oldest_key);
            }
            cache.insert(
                key.to_string(),
                CachedEntry {
                    value: val.clone(),
                    inserted_at: Instant::now(),
                    ttl,
                },
            );
        }

        let mut in_flight = self.in_flight.lock().await;
        if let Some(tx) = in_flight.remove(key) {
            let _ = tx.send(result.clone());
        }

        result
    }
}

/// Wire-compatible BitChord 3-endpoint JSON Addon HTTP client.
pub struct AddonClient {
    config: AddonConfig,
    base_url: String,
    http: reqwest::Client,
    proxy_router: Option<Arc<ProxyRouter>>,
    user_agent: String,
    auth: Option<Arc<AddonAuth>>,
    auth_required: RwLock<bool>,
    manifest_cache: RwLock<Option<AddonManifest>>,
    quiet_until: Mutex<Option<Instant>>,
    shared: SharedCalls,
}

impl AddonClient {
    pub fn new(
        config: AddonConfig,
        http: reqwest::Client,
        app_version: &str,
        auth: Option<Arc<AddonAuth>>,
    ) -> Result<Self, SourceError> {
        let base_url = normalize_base_url(&config.raw_url)
            .map_err(|e| SourceError::MalformedUrl(e.to_string()))?;

        Ok(Self {
            config,
            base_url,
            http,
            proxy_router: None,
            user_agent: format!(
                "BitChord/v{app_version} (desktop; {})",
                std::env::consts::OS
            ),
            auth,
            auth_required: RwLock::new(false),
            manifest_cache: RwLock::new(None),
            quiet_until: Mutex::new(None),
            shared: SharedCalls::new(),
        })
    }

    pub fn with_proxy_router(
        config: AddonConfig,
        proxy_router: Arc<ProxyRouter>,
        app_version: &str,
        auth: Option<Arc<AddonAuth>>,
    ) -> Result<Self, SourceError> {
        let base_url = normalize_base_url(&config.raw_url)
            .map_err(|e| SourceError::MalformedUrl(e.to_string()))?;

        Ok(Self {
            config,
            base_url,
            http: reqwest::Client::new(),
            proxy_router: Some(proxy_router),
            user_agent: format!(
                "BitChord/v{app_version} (desktop; {})",
                std::env::consts::OS
            ),
            auth,
            auth_required: RwLock::new(false),
            manifest_cache: RwLock::new(None),
            quiet_until: Mutex::new(None),
            shared: SharedCalls::new(),
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn config(&self) -> &AddonConfig {
        &self.config
    }

    pub fn cached_manifest(&self) -> Option<AddonManifest> {
        self.manifest_cache.read().ok().and_then(|g| g.clone())
    }

    pub async fn clear_stream_cache(&self) {
        self.shared.clear_prefix("stream:").await;
    }

    /// Discovers manifest via `/manifest.json` (and `*.json` if provided), falling back to `/search?q=music`.
    pub async fn discover_manifest(
        self: &Arc<Self>,
        cancel: CancellationToken,
    ) -> Result<AddonManifest, SourceError> {
        if cancel.is_cancelled() {
            return Err(SourceError::Cancelled);
        }

        let mut candidates = vec![format!("{}/manifest.json", self.base_url)];
        if let Ok(raw_parsed) = Url::parse(self.config.raw_url.trim()) {
            let last_seg = raw_parsed.path().rsplit('/').next().unwrap_or("");
            if last_seg.to_ascii_lowercase().ends_with(".json")
                && !last_seg.eq_ignore_ascii_case("manifest.json")
            {
                candidates.push(format!("{}/{}", self.base_url, last_seg));
            }
        }

        let mut last_err = None;
        for url_str in candidates {
            let key = format!("manifest:{url_str}");
            let this = Arc::clone(self);
            let url_owned = url_str.clone();
            match self
                .shared
                .get_or_fetch(&key, MANIFEST_TTL, move || async move {
                    this.fetch_json(&url_owned).await
                })
                .await
            {
                Ok(val) => {
                    if let Some(manifest) = AddonManifest::from_json_lenient(&val)
                        && !manifest.id.is_empty()
                    {
                        if manifest.bitchord_auth
                            && let Ok(mut w) = self.auth_required.write()
                        {
                            *w = true;
                        }
                        if let Ok(mut w) = self.manifest_cache.write() {
                            *w = Some(manifest.clone());
                        }
                        return Ok(manifest);
                    }
                    last_err = Some(SourceError::MalformedResponse(
                        "manifest missing non-blank id".into(),
                    ));
                }
                Err(SourceError::NotFound) => {
                    last_err = Some(SourceError::MalformedResponse(
                        "No manifest at that URL".into(),
                    ));
                }
                Err(err) => {
                    last_err = Some(err);
                }
            }
        }

        // Fallback probe: GET /search?q=music
        if !cancel.is_cancelled()
            && self
                .search("music", None, None, QualityTier::Lossless, false, cancel)
                .await
                .is_ok()
        {
            let host = Url::parse(&self.base_url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
                .unwrap_or_default();
            let synth = AddonManifest {
                id: self.base_url.clone(),
                name: host,
                resources: vec!["search".to_string(), "stream".to_string()],
                allow_downloads: true,
                ..Default::default()
            };
            if let Ok(mut w) = self.manifest_cache.write() {
                *w = Some(synth.clone());
            }
            return Ok(synth);
        }

        Err(last_err
            .unwrap_or_else(|| SourceError::Unavailable("manifest discovery failed".into())))
    }

    /// Queries `GET {base}/search` with exact upstream query parameters.
    pub async fn search(
        self: &Arc<Self>,
        query: &str,
        target_title: Option<&str>,
        target_artist: Option<&str>,
        tier: QualityTier,
        stereo_only: bool,
        cancel: CancellationToken,
    ) -> Result<Vec<AddonTrack>, SourceError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        if cancel.is_cancelled() {
            return Err(SourceError::Cancelled);
        }

        let mut url = Url::parse(&format!("{}/search", self.base_url))
            .map_err(|e| SourceError::MalformedUrl(e.to_string()))?;

        let manifest = self.cached_manifest();
        let params = build_settings_params(
            manifest.as_ref(),
            self.config.picked_quality.as_deref(),
            tier,
            stereo_only,
        );

        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("q", trimmed);
            for (k, v) in &params {
                pairs.append_pair(k, v);
            }
            if let Some(t) = target_title.map(str::trim).filter(|s| !s.is_empty()) {
                pairs.append_pair("title", t);
            }
            if let Some(a) = target_artist.map(str::trim).filter(|s| !s.is_empty()) {
                pairs.append_pair("artist", a);
            }
        }

        let url_str = url.to_string();
        let key = format!("search:{url_str}");
        let this = Arc::clone(self);

        let fut = self
            .shared
            .get_or_fetch(&key, SEARCH_TTL, move || async move {
                this.fetch_json(&url_str).await
            });

        let val = tokio::select! {
            _ = cancel.cancelled() => return Err(SourceError::Cancelled),
            res = fut => match res {
                Ok(v) => v,
                Err(SourceError::NotFound) => return Ok(Vec::new()),
                Err(e) => return Err(e),
            }
        };

        Ok(parse_search_response(&val))
    }

    /// Queries `GET {base}/stream/{trackId}` with encoded `trackId` path segment.
    pub async fn stream(
        self: &Arc<Self>,
        track_id: &str,
        tier: QualityTier,
        stereo_only: bool,
        cancel: CancellationToken,
    ) -> Result<AddonStream, SourceError> {
        if cancel.is_cancelled() {
            return Err(SourceError::Cancelled);
        }

        let mut url =
            Url::parse(&self.base_url).map_err(|e| SourceError::MalformedUrl(e.to_string()))?;
        url.path_segments_mut()
            .map_err(|_| SourceError::MalformedUrl("cannot modify base URL path".into()))?
            .push("stream")
            .push(track_id);

        let manifest = self.cached_manifest();
        let params = build_settings_params(
            manifest.as_ref(),
            self.config.picked_quality.as_deref(),
            tier,
            stereo_only,
        );
        {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in &params {
                pairs.append_pair(k, v);
            }
        }

        let url_str = url.to_string();
        let key = format!("stream:{url_str}");
        let this = Arc::clone(self);

        let fut = self
            .shared
            .get_or_fetch(&key, STREAM_TTL, move || async move {
                this.fetch_json(&url_str).await
            });

        let val = tokio::select! {
            _ = cancel.cancelled() => return Err(SourceError::Cancelled),
            res = fut => res?,
        };

        AddonStream::from_json_lenient(&val).ok_or_else(|| {
            SourceError::MalformedResponse("stream response is not a JSON object".into())
        })
    }

    fn fetch_json<'a>(
        &'a self,
        url_str: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Value, SourceError>> + Send + 'a>> {
        Box::pin(async move { self.fetch_json_inner(url_str, 0, 0, None).await })
    }

    async fn fetch_json_inner(
        &self,
        url_str: &str,
        rate_attempt: u32,
        auth_attempt: u32,
        rejected_token: Option<String>,
    ) -> Result<Value, SourceError> {
        // Respect per-client 429 quiet window
        let wait_dur = {
            let guard = self.quiet_until.lock().await;
            guard.and_then(|until| until.checked_duration_since(Instant::now()))
        };
        if let Some(d) = wait_dur {
            tokio::time::sleep(d).await;
        }

        let mut current_url =
            Url::parse(url_str).map_err(|e| SourceError::MalformedUrl(e.to_string()))?;
        let mut send_auth = self.auth_required.read().map(|g| *g).unwrap_or(false);
        let mut current_rejected = rejected_token;

        for redirect_hop in 0..=MAX_REDIRECTS {
            let mut headers = HeaderMap::new();
            headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
            if let Ok(ua) = HeaderValue::from_str(&self.user_agent) {
                headers.insert(USER_AGENT, ua);
            }

            let mut used_token: Option<String> = None;
            if send_auth && let Some(auth) = &self.auth {
                let auth_headers = auth
                    .headers_for(&current_url, current_rejected.as_deref())
                    .await
                    .map_err(|e| SourceError::AuthRejected(e.to_string()))?;
                used_token = Some(auth_headers[0].1.clone());
                for (k, v) in auth_headers {
                    if let (Ok(name), Ok(val)) = (
                        reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                        HeaderValue::from_str(&v),
                    ) {
                        headers.insert(name, val);
                    }
                }
            }

            let http_client = match &self.proxy_router {
                Some(router) => {
                    router.client_for(Some(&self.config.id), Some(current_url.as_str()))?
                }
                None => self.http.clone(),
            };

            let resp = http_client
                .get(current_url.clone())
                .headers(headers)
                .timeout(REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(|e| SourceError::Network(e.to_string()))?;

            let status = resp.status();

            // Manual redirect handling to strip auth headers cross-origin
            if status.is_redirection()
                && redirect_hop < MAX_REDIRECTS
                && let Some(loc) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok())
                && let Ok(next_url) = current_url.join(loc)
            {
                if !same_origin(&current_url, &next_url) {
                    send_auth = false;
                }
                current_url = next_url;
                continue;
            }

            if status.as_u16() == 401
                && let Some(www_auth) = resp
                    .headers()
                    .get(WWW_AUTHENTICATE)
                    .and_then(|v| v.to_str().ok())
                && let Some(err_code) = parse_bitchord_www_authenticate(www_auth)
            {
                if auth_attempt >= MAX_AUTH_RETRIES || self.auth.is_none() {
                    return Err(SourceError::AuthRejected(
                        err_code.unwrap_or_else(|| "unauthorized".to_string()),
                    ));
                }

                let was_enabled = self.auth_required.read().map(|g| *g).unwrap_or(false);
                if !was_enabled {
                    if let Ok(mut w) = self.auth_required.write() {
                        *w = true;
                    }
                    return Box::pin(self.fetch_json_inner(
                        current_url.as_str(),
                        rate_attempt,
                        auth_attempt + 1,
                        None,
                    ))
                    .await;
                }

                if matches!(err_code.as_deref(), Some("expired") | Some("invalid_token")) {
                    current_rejected = used_token;
                    return Box::pin(self.fetch_json_inner(
                        current_url.as_str(),
                        rate_attempt,
                        auth_attempt + 1,
                        current_rejected,
                    ))
                    .await;
                }

                return Err(SourceError::AuthRejected(
                    err_code.unwrap_or_else(|| "auth_challenge_failed".to_string()),
                ));
            }

            if status.as_u16() == 404 {
                return Err(SourceError::NotFound);
            }

            if status.as_u16() == 429 {
                let retry_after = resp
                    .headers()
                    .get(RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .map(Duration::from_secs);

                if rate_attempt >= MAX_RATE_LIMIT_RETRIES {
                    return Err(SourceError::RateLimited { retry_after });
                }

                let backoff = retry_after.unwrap_or_else(|| {
                    let ms = (500u64 << rate_attempt).clamp(500, 8000);
                    Duration::from_millis(ms)
                });
                {
                    let mut guard = self.quiet_until.lock().await;
                    *guard = Some(Instant::now() + backoff);
                }
                warn!(url = %current_url, ?backoff, "Addon returned 429; backing off");
                return Box::pin(self.fetch_json_inner(
                    current_url.as_str(),
                    rate_attempt + 1,
                    auth_attempt,
                    current_rejected,
                ))
                .await;
            }

            if status.is_server_error() {
                return Err(SourceError::Unavailable(format!(
                    "HTTP {}",
                    status.as_u16()
                )));
            }

            if !status.is_success() {
                return Err(SourceError::Unavailable(format!(
                    "HTTP {}",
                    status.as_u16()
                )));
            }

            let text = resp
                .text()
                .await
                .map_err(|e| SourceError::Network(e.to_string()))?;
            if text.trim().is_empty() {
                return Err(SourceError::MalformedResponse("Empty response".into()));
            }
            return serde_json::from_str::<Value>(&text)
                .map_err(|e| SourceError::MalformedResponse(e.to_string()));
        }

        Err(SourceError::Unavailable("Too many redirects".into()))
    }
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}
