use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bitchord_streaming::ProxyRouter;
use bitchord_streaming::youtube::InnertubeClient;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::lrc::{ParsedLyrics, parse_lrc, parse_plain_lyrics};
use crate::normalize::{duration_matches, normalize_artist, normalize_title, primary_artist};
use crate::rate_limit::HostRateLimiter;

const PROVIDER_TIMEOUT: Duration = Duration::from_secs(5);
const LYRICS_OVH_TIMEOUT: Duration = Duration::from_secs(4);
const USER_AGENT_HEADER: &str = "RustCord/0.1.0 (https://github.com/kushagrasinghx/BitChord)";

#[derive(Debug, Clone, Default)]
pub struct LyricsQuery {
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub duration_secs: Option<u64>,
    pub video_id: Option<String>,
    pub local_audio_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricsResult {
    pub parsed: ParsedLyrics,
    pub source_id: String,
    pub source_name: String,
    pub instrumental: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum LyricsError {
    #[error("network error: {0}")]
    Network(String),
    #[error("cancelled")]
    Cancelled,
}

#[async_trait]
pub trait LyricsProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    async fn fetch(
        &self,
        query: &LyricsQuery,
        cancel: CancellationToken,
    ) -> Result<Option<LyricsResult>, LyricsError>;
}

// -----------------------------------------------------------------------------
// 1. LRCLIB Provider (https://lrclib.net) — Primary, Synced + Plain, No API key
// -----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrclibRecord {
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    instrumental: bool,
    #[serde(default)]
    plain_lyrics: Option<String>,
    #[serde(default)]
    synced_lyrics: Option<String>,
}

pub struct LrclibProvider {
    proxy_router: Arc<ProxyRouter>,
    rate_limiter: Arc<HostRateLimiter>,
}

impl LrclibProvider {
    pub fn new(proxy_router: Arc<ProxyRouter>, rate_limiter: Arc<HostRateLimiter>) -> Self {
        Self {
            proxy_router,
            rate_limiter,
        }
    }

    fn client(&self, url: &str) -> Result<reqwest::Client, LyricsError> {
        self.proxy_router
            .client_for(Some("lyrics"), Some(url))
            .map_err(|e| LyricsError::Network(e.to_string()))
    }

    fn record_to_result(&self, rec: LrclibRecord) -> Option<LyricsResult> {
        if rec.instrumental {
            return Some(LyricsResult {
                parsed: ParsedLyrics {
                    lines: Vec::new(),
                    synced: false,
                },
                source_id: self.id().to_string(),
                source_name: self.display_name().to_string(),
                instrumental: true,
            });
        }
        if let Some(synced) = rec
            .synced_lyrics
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            let parsed = parse_lrc(synced);
            if !parsed.lines.is_empty() {
                return Some(LyricsResult {
                    parsed,
                    source_id: self.id().to_string(),
                    source_name: self.display_name().to_string(),
                    instrumental: false,
                });
            }
        }
        if let Some(plain) = rec.plain_lyrics.as_deref().filter(|s| !s.trim().is_empty()) {
            let parsed = parse_plain_lyrics(plain);
            if !parsed.lines.is_empty() {
                return Some(LyricsResult {
                    parsed,
                    source_id: self.id().to_string(),
                    source_name: self.display_name().to_string(),
                    instrumental: false,
                });
            }
        }
        None
    }

    async fn get_exact(
        &self,
        title: &str,
        artist: &str,
        album: Option<&str>,
        duration: u64,
        cancel: &CancellationToken,
    ) -> Result<Option<LyricsResult>, LyricsError> {
        let mut url = url::Url::parse("https://lrclib.net/api/get")
            .map_err(|e| LyricsError::Network(e.to_string()))?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("track_name", title);
            pairs.append_pair("artist_name", artist);
            if let Some(al) = album.filter(|a| !a.trim().is_empty()) {
                pairs.append_pair("album_name", al);
            }
            pairs.append_pair("duration", &duration.to_string());
        }
        self.rate_limiter.wait_turn("lrclib.net").await;
        if cancel.is_cancelled() {
            return Err(LyricsError::Cancelled);
        }
        let client = self.client(url.as_str())?;
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(LyricsError::Cancelled),
            r = client.get(url).header("User-Agent", USER_AGENT_HEADER).timeout(PROVIDER_TIMEOUT).send() => {
                r.map_err(|e| LyricsError::Network(e.to_string()))?
            }
        };
        if !resp.status().is_success() {
            return Ok(None);
        }
        let rec: LrclibRecord = resp
            .json()
            .await
            .map_err(|e| LyricsError::Network(e.to_string()))?;
        Ok(self.record_to_result(rec))
    }

    async fn search_fallback(
        &self,
        q: &str,
        target_duration: Option<u64>,
        cancel: &CancellationToken,
    ) -> Result<Option<LyricsResult>, LyricsError> {
        let mut url = url::Url::parse("https://lrclib.net/api/search")
            .map_err(|e| LyricsError::Network(e.to_string()))?;
        url.query_pairs_mut().append_pair("q", q);

        self.rate_limiter.wait_turn("lrclib.net").await;
        if cancel.is_cancelled() {
            return Err(LyricsError::Cancelled);
        }
        let client = self.client(url.as_str())?;
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(LyricsError::Cancelled),
            r = client.get(url).header("User-Agent", USER_AGENT_HEADER).timeout(PROVIDER_TIMEOUT).send() => {
                r.map_err(|e| LyricsError::Network(e.to_string()))?
            }
        };
        if !resp.status().is_success() {
            return Ok(None);
        }
        let records: Vec<LrclibRecord> = resp
            .json()
            .await
            .map_err(|e| LyricsError::Network(e.to_string()))?;

        // Prefer synced + duration-matched, then plain/instrumental + duration-matched
        let mut best_plain: Option<LyricsResult> = None;
        for rec in records {
            if !duration_matches(target_duration, rec.duration) {
                continue;
            }
            if let Some(res) = self.record_to_result(rec) {
                if res.parsed.synced || res.instrumental {
                    return Ok(Some(res));
                }
                if best_plain.is_none() {
                    best_plain = Some(res);
                }
            }
        }
        Ok(best_plain)
    }
}

#[async_trait]
impl LyricsProvider for LrclibProvider {
    fn id(&self) -> &'static str {
        "lrclib"
    }

    fn display_name(&self) -> &'static str {
        "LRCLIB"
    }

    async fn fetch(
        &self,
        query: &LyricsQuery,
        cancel: CancellationToken,
    ) -> Result<Option<LyricsResult>, LyricsError> {
        let title = normalize_title(&query.title);
        let artist = normalize_artist(&query.artist);
        let prim_artist = primary_artist(&query.artist);
        if title.is_empty() {
            return Ok(None);
        }

        if let Some(dur) = query.duration_secs.filter(|&d| d > 0)
            && !artist.is_empty()
            && let Ok(Some(res)) = self
                .get_exact(&title, &artist, query.album.as_deref(), dur, &cancel)
                .await
        {
            return Ok(Some(res));
        }

        let search_q = if artist.is_empty() {
            title.clone()
        } else {
            format!("{title} {artist}")
        };
        if let Some(res) = self
            .search_fallback(&search_q, query.duration_secs, &cancel)
            .await?
        {
            return Ok(Some(res));
        }

        if !prim_artist.is_empty() && prim_artist != artist {
            let prim_q = format!("{title} {prim_artist}");
            return self
                .search_fallback(&prim_q, query.duration_secs, &cancel)
                .await;
        }
        Ok(None)
    }
}

// -----------------------------------------------------------------------------
// 2. YouTube Music Built-in Lyrics Provider (MPLY browse tab, plain text)
// -----------------------------------------------------------------------------

pub struct YoutubeMusicLyricsProvider {
    client: Arc<InnertubeClient>,
    rate_limiter: Arc<HostRateLimiter>,
}

impl YoutubeMusicLyricsProvider {
    pub fn new(client: Arc<InnertubeClient>, rate_limiter: Arc<HostRateLimiter>) -> Self {
        Self {
            client,
            rate_limiter,
        }
    }
}

#[async_trait]
impl LyricsProvider for YoutubeMusicLyricsProvider {
    fn id(&self) -> &'static str {
        "youtube-music"
    }

    fn display_name(&self) -> &'static str {
        "YouTube Music"
    }

    async fn fetch(
        &self,
        query: &LyricsQuery,
        cancel: CancellationToken,
    ) -> Result<Option<LyricsResult>, LyricsError> {
        let Some(video_id) = query.video_id.as_deref().filter(|v| !v.trim().is_empty()) else {
            return Ok(None);
        };
        self.rate_limiter.wait_turn("music.youtube.com").await;
        if cancel.is_cancelled() {
            return Err(LyricsError::Cancelled);
        }
        let res = tokio::time::timeout(
            PROVIDER_TIMEOUT,
            self.client.fetch_lyrics_by_video_id(video_id, cancel),
        )
        .await
        .map_err(|_| LyricsError::Network("youtube lyrics timeout".into()))?
        .map_err(|e| LyricsError::Network(e.to_string()))?;

        let Some(text) = res else {
            return Ok(None);
        };
        let parsed = parse_plain_lyrics(&text);
        if parsed.lines.is_empty() {
            return Ok(None);
        }
        Ok(Some(LyricsResult {
            parsed,
            source_id: self.id().to_string(),
            source_name: self.display_name().to_string(),
            instrumental: false,
        }))
    }
}

// -----------------------------------------------------------------------------
// 3. Lyrics.ovh Provider (https://api.lyrics.ovh/v1/{artist}/{title})
// -----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct LyricsOvhResponse {
    #[serde(default)]
    lyrics: Option<String>,
}

pub struct LyricsOvhProvider {
    proxy_router: Arc<ProxyRouter>,
    rate_limiter: Arc<HostRateLimiter>,
}

impl LyricsOvhProvider {
    pub fn new(proxy_router: Arc<ProxyRouter>, rate_limiter: Arc<HostRateLimiter>) -> Self {
        Self {
            proxy_router,
            rate_limiter,
        }
    }
}

#[async_trait]
impl LyricsProvider for LyricsOvhProvider {
    fn id(&self) -> &'static str {
        "lyrics-ovh"
    }

    fn display_name(&self) -> &'static str {
        "Lyrics.ovh"
    }

    async fn fetch(
        &self,
        query: &LyricsQuery,
        cancel: CancellationToken,
    ) -> Result<Option<LyricsResult>, LyricsError> {
        let title = normalize_title(&query.title);
        let artist = primary_artist(&query.artist);
        if title.is_empty() || artist.is_empty() {
            return Ok(None);
        }
        let mut url = url::Url::parse("https://api.lyrics.ovh/v1/")
            .map_err(|e| LyricsError::Network(e.to_string()))?;
        if let Ok(mut segs) = url.path_segments_mut() {
            segs.push(&artist);
            segs.push(&title);
        }

        self.rate_limiter.wait_turn("api.lyrics.ovh").await;
        if cancel.is_cancelled() {
            return Err(LyricsError::Cancelled);
        }
        let client = self
            .proxy_router
            .client_for(Some("lyrics"), Some(url.as_str()))
            .map_err(|e| LyricsError::Network(e.to_string()))?;
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(LyricsError::Cancelled),
            r = client.get(url).header("User-Agent", USER_AGENT_HEADER).timeout(LYRICS_OVH_TIMEOUT).send() => {
                r.map_err(|e| LyricsError::Network(e.to_string()))?
            }
        };
        if !resp.status().is_success() {
            return Ok(None);
        }
        let body: LyricsOvhResponse = resp
            .json()
            .await
            .map_err(|e| LyricsError::Network(e.to_string()))?;
        let Some(raw) = body.lyrics.filter(|s| !s.trim().is_empty()) else {
            return Ok(None);
        };
        let parsed = parse_plain_lyrics(&raw);
        if parsed.lines.is_empty() {
            return Ok(None);
        }
        Ok(Some(LyricsResult {
            parsed,
            source_id: self.id().to_string(),
            source_name: self.display_name().to_string(),
            instrumental: false,
        }))
    }
}

// -----------------------------------------------------------------------------
// 4. Local .lrc Provider (adjacent to audio file or user-configured directory)
// -----------------------------------------------------------------------------

pub struct LocalLrcProvider {
    lyrics_dir: Option<PathBuf>,
}

impl LocalLrcProvider {
    pub fn new(lyrics_dir: Option<PathBuf>) -> Self {
        Self { lyrics_dir }
    }

    fn candidate_paths(&self, query: &LyricsQuery) -> Vec<PathBuf> {
        let mut candidates = Vec::new();
        if let Some(audio) = &query.local_audio_path {
            candidates.push(audio.with_extension("lrc"));
        }
        if let Some(dir) = &self.lyrics_dir {
            let title = normalize_title(&query.title);
            let artist = primary_artist(&query.artist);
            if !artist.is_empty() && !title.is_empty() {
                candidates.push(dir.join(format!("{artist} - {title}.lrc")));
            }
            if !title.is_empty() {
                candidates.push(dir.join(format!("{title}.lrc")));
            }
        }
        candidates
    }
}

#[async_trait]
impl LyricsProvider for LocalLrcProvider {
    fn id(&self) -> &'static str {
        "local"
    }

    fn display_name(&self) -> &'static str {
        "Lokal (.lrc)"
    }

    async fn fetch(
        &self,
        query: &LyricsQuery,
        _cancel: CancellationToken,
    ) -> Result<Option<LyricsResult>, LyricsError> {
        for path in self.candidate_paths(query) {
            if let Some(res) = read_local_lrc(&path, self.id(), self.display_name()) {
                return Ok(Some(res));
            }
        }
        Ok(None)
    }
}

fn read_local_lrc(path: &Path, id: &str, name: &str) -> Option<LyricsResult> {
    let text = std::fs::read_to_string(path).ok()?;
    let parsed = parse_lrc(&text);
    if parsed.lines.is_empty() {
        return None;
    }
    Some(LyricsResult {
        parsed,
        source_id: id.to_string(),
        source_name: name.to_string(),
        instrumental: false,
    })
}
