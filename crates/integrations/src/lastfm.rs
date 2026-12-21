use std::collections::BTreeMap;
use std::fmt;

use bitchord_storage::LibraryDatabase;
use md5::{Digest, Md5};
use reqwest::Client;
use thiserror::Error;

pub const DEFAULT_LASTFM_ENDPOINT: &str = "https://ws.audioscrobbler.com/2.0/";

#[derive(Debug, Error)]
pub enum LastFmError {
    #[error("Last.fm is disabled or missing credentials")]
    NotConfigured,
    #[error("network error: {0}")]
    Network(#[from] reqwest::Error),
    #[error("Last.fm API error {0}")]
    Api(String),
}

#[derive(Clone, Default)]
pub struct LastFmConfig {
    pub enabled: bool,
    pub endpoint: String,
    pub api_key: String,
    pub api_secret: String,
    pub session_key: String,
}

impl fmt::Debug for LastFmConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LastFmConfig")
            .field("enabled", &self.enabled)
            .field("endpoint", &self.endpoint)
            .field(
                "api_key",
                &if self.api_key.is_empty() {
                    ""
                } else {
                    "<REDACTED>"
                },
            )
            .field(
                "api_secret",
                &if self.api_secret.is_empty() {
                    ""
                } else {
                    "<REDACTED>"
                },
            )
            .field(
                "session_key",
                &if self.session_key.is_empty() {
                    ""
                } else {
                    "<REDACTED>"
                },
            )
            .finish()
    }
}

/// Computes Last.fm `api_sig` (sorted keys concatenated with values + secret, MD5 hex).
pub fn compute_api_sig(params: &BTreeMap<&str, String>, secret: &str) -> String {
    let mut raw = String::new();
    for (k, v) in params {
        if *k == "format" || *k == "callback" {
            continue;
        }
        raw.push_str(k);
        raw.push_str(v);
    }
    raw.push_str(secret);
    let digest = Md5::digest(raw.as_bytes());
    let mut hex = String::with_capacity(32);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

pub struct LastFmClient {
    http: Client,
    config: LastFmConfig,
}

impl LastFmClient {
    pub fn new(config: LastFmConfig) -> Self {
        Self {
            http: Client::new(),
            config,
        }
    }

    pub fn is_ready(&self) -> bool {
        self.config.enabled
            && !self.config.api_key.is_empty()
            && !self.config.api_secret.is_empty()
            && !self.config.session_key.is_empty()
    }

    fn endpoint(&self) -> &str {
        if self.config.endpoint.trim().is_empty() {
            DEFAULT_LASTFM_ENDPOINT
        } else {
            &self.config.endpoint
        }
    }

    pub async fn update_now_playing(
        &self,
        artist: &str,
        track: &str,
        album: &str,
        duration_secs: Option<u32>,
    ) -> Result<(), LastFmError> {
        if !self.is_ready() {
            return Err(LastFmError::NotConfigured);
        }
        let mut params = BTreeMap::new();
        params.insert("method", "track.updateNowPlaying".to_string());
        params.insert("api_key", self.config.api_key.clone());
        params.insert("sk", self.config.session_key.clone());
        params.insert("artist", artist.to_string());
        params.insert("track", track.to_string());
        if !album.is_empty() {
            params.insert("album", album.to_string());
        }
        if let Some(d) = duration_secs {
            params.insert("duration", d.to_string());
        }
        let sig = compute_api_sig(&params, &self.config.api_secret);
        params.insert("api_sig", sig);
        params.insert("format", "json".to_string());

        let resp = self.http.post(self.endpoint()).form(&params).send().await?;
        if !resp.status().is_success() {
            return Err(LastFmError::Api(format!("HTTP {}", resp.status().as_u16())));
        }
        Ok(())
    }

    pub async fn scrobble(
        &self,
        artist: &str,
        track: &str,
        album: &str,
        timestamp_secs: i64,
    ) -> Result<(), LastFmError> {
        if !self.is_ready() {
            return Err(LastFmError::NotConfigured);
        }
        let mut params = BTreeMap::new();
        params.insert("method", "track.scrobble".to_string());
        params.insert("api_key", self.config.api_key.clone());
        params.insert("sk", self.config.session_key.clone());
        params.insert("artist", artist.to_string());
        params.insert("track", track.to_string());
        params.insert("timestamp", timestamp_secs.to_string());
        if !album.is_empty() {
            params.insert("album", album.to_string());
        }
        let sig = compute_api_sig(&params, &self.config.api_secret);
        params.insert("api_sig", sig);
        params.insert("format", "json".to_string());

        let resp = self.http.post(self.endpoint()).form(&params).send().await?;
        if !resp.status().is_success() {
            return Err(LastFmError::Api(format!("HTTP {}", resp.status().as_u16())));
        }
        Ok(())
    }

    pub async fn flush_outbox(&self, db: &LibraryDatabase) -> usize {
        if !self.is_ready() {
            return 0;
        }
        let Ok(items) = db.pending_scrobbles("lastfm", 20) else {
            return 0;
        };
        let mut sent = 0;
        for item in items {
            match self
                .scrobble(&item.artist, &item.title, &item.album, item.played_at_secs)
                .await
            {
                Ok(()) => {
                    let _ = db.mark_scrobble_sent(item.id);
                    sent += 1;
                }
                Err(_) => {
                    let _ = db.increment_scrobble_attempt(item.id);
                }
            }
        }
        sent
    }
}
