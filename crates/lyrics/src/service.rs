use std::path::PathBuf;
use std::sync::Arc;

use bitchord_settings::LyricsSettings;
use bitchord_streaming::ProxyRouter;
use bitchord_streaming::youtube::InnertubeClient;
use tokio_util::sync::CancellationToken;

use crate::cache::{CachedOutcome, LyricsDiskCache};
use crate::normalize::{normalize_artist, normalize_title};
use crate::provider::{
    LocalLrcProvider, LrclibProvider, LyricsOvhProvider, LyricsProvider, LyricsQuery, LyricsResult,
    YoutubeMusicLyricsProvider,
};
use crate::rate_limit::HostRateLimiter;

#[derive(Debug, Clone)]
pub enum LyricsLookupOutcome {
    Found(LyricsResult),
    NotFound,
    Cancelled,
}

#[derive(Clone)]
pub struct LyricsService {
    cache: LyricsDiskCache,
    rate_limiter: Arc<HostRateLimiter>,
    proxy_router: Arc<ProxyRouter>,
    yt_client: Arc<InnertubeClient>,
}

impl LyricsService {
    pub fn new(
        cache: LyricsDiskCache,
        proxy_router: Arc<ProxyRouter>,
        yt_client: Arc<InnertubeClient>,
    ) -> Self {
        Self {
            cache,
            rate_limiter: Arc::new(HostRateLimiter::new()),
            proxy_router,
            yt_client,
        }
    }

    pub fn cache(&self) -> &LyricsDiskCache {
        &self.cache
    }

    fn build_providers(&self, settings: &LyricsSettings) -> Vec<Box<dyn LyricsProvider>> {
        let mut out: Vec<Box<dyn LyricsProvider>> = Vec::new();
        for id in &settings.priority_order {
            match id.as_str() {
                "lrclib" if settings.lrclib_enabled => {
                    out.push(Box::new(LrclibProvider::new(
                        Arc::clone(&self.proxy_router),
                        Arc::clone(&self.rate_limiter),
                    )));
                }
                "youtube-music" if settings.youtube_enabled => {
                    out.push(Box::new(YoutubeMusicLyricsProvider::new(
                        Arc::clone(&self.yt_client),
                        Arc::clone(&self.rate_limiter),
                    )));
                }
                "lyrics-ovh" if settings.lyrics_ovh_enabled => {
                    out.push(Box::new(LyricsOvhProvider::new(
                        Arc::clone(&self.proxy_router),
                        Arc::clone(&self.rate_limiter),
                    )));
                }
                "local" if settings.local_enabled => {
                    let dir = settings
                        .local_lyrics_dir
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .map(PathBuf::from);
                    out.push(Box::new(LocalLrcProvider::new(dir)));
                }
                _ => {}
            }
        }
        out
    }

    pub async fn lookup(
        &self,
        query: &LyricsQuery,
        settings: &LyricsSettings,
        force_refresh: bool,
        cancel: CancellationToken,
    ) -> LyricsLookupOutcome {
        let norm_title = normalize_title(&query.title);
        let norm_artist = normalize_artist(&query.artist);
        let key = LyricsDiskCache::cache_key(
            query.video_id.as_deref(),
            &norm_title,
            &norm_artist,
            query.duration_secs,
        );

        if !force_refresh && let Some(cached) = self.cache.get(&key) {
            return match cached {
                CachedOutcome::Found(res) => LyricsLookupOutcome::Found(res),
                CachedOutcome::NotFound => LyricsLookupOutcome::NotFound,
            };
        }

        let providers = self.build_providers(settings);
        let mut fallback_plain: Option<LyricsResult> = None;

        for provider in providers {
            if cancel.is_cancelled() {
                return LyricsLookupOutcome::Cancelled;
            }
            match provider.fetch(query, cancel.clone()).await {
                Ok(Some(res)) => {
                    if res.instrumental || res.parsed.synced || !settings.prefer_synced {
                        self.cache.put(&key, CachedOutcome::Found(res.clone()));
                        return LyricsLookupOutcome::Found(res);
                    }
                    if fallback_plain.is_none() {
                        fallback_plain = Some(res);
                    }
                }
                Ok(None) => {}
                Err(crate::provider::LyricsError::Cancelled) => {
                    return LyricsLookupOutcome::Cancelled;
                }
                Err(err) => {
                    tracing::debug!(
                        target: "bitchord::lyrics",
                        provider = provider.id(),
                        error = %err,
                        "Lyrics provider failed silently; trying next"
                    );
                }
            }
        }

        if let Some(plain) = fallback_plain {
            self.cache.put(&key, CachedOutcome::Found(plain.clone()));
            return LyricsLookupOutcome::Found(plain);
        }

        self.cache.put(&key, CachedOutcome::NotFound);
        LyricsLookupOutcome::NotFound
    }
}
