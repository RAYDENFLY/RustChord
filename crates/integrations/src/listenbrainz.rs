use std::fmt;

use bitchord_storage::LibraryDatabase;
use reqwest::Client;
use serde_json::json;
use thiserror::Error;

pub const DEFAULT_LISTENBRAINZ_ENDPOINT: &str = "https://api.listenbrainz.org/1/submit-listens";

#[derive(Debug, Error)]
pub enum ListenBrainzError {
    #[error("ListenBrainz is disabled or missing user token")]
    NotConfigured,
    #[error("network error: {0}")]
    Network(#[from] reqwest::Error),
    #[error("ListenBrainz API error {0}")]
    Api(String),
}

#[derive(Clone, Default)]
pub struct ListenBrainzConfig {
    pub enabled: bool,
    pub endpoint: String,
    pub user_token: String,
}

impl fmt::Debug for ListenBrainzConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ListenBrainzConfig")
            .field("enabled", &self.enabled)
            .field("endpoint", &self.endpoint)
            .field(
                "user_token",
                &if self.user_token.is_empty() {
                    ""
                } else {
                    "<REDACTED>"
                },
            )
            .finish()
    }
}

pub struct ListenBrainzClient {
    http: Client,
    config: ListenBrainzConfig,
}

impl ListenBrainzClient {
    pub fn new(config: ListenBrainzConfig) -> Self {
        Self {
            http: Client::new(),
            config,
        }
    }

    pub fn is_ready(&self) -> bool {
        self.config.enabled && !self.config.user_token.is_empty()
    }

    fn endpoint(&self) -> &str {
        if self.config.endpoint.trim().is_empty() {
            DEFAULT_LISTENBRAINZ_ENDPOINT
        } else {
            &self.config.endpoint
        }
    }

    pub async fn submit_playing_now(
        &self,
        artist: &str,
        track: &str,
        album: &str,
    ) -> Result<(), ListenBrainzError> {
        if !self.is_ready() {
            return Err(ListenBrainzError::NotConfigured);
        }
        let payload = json!({
            "listen_type": "playing_now",
            "payload": [{
                "track_metadata": {
                    "artist_name": artist,
                    "track_name": track,
                    "release_name": album,
                }
            }]
        });
        let resp = self
            .http
            .post(self.endpoint())
            .header("Authorization", format!("Token {}", self.config.user_token))
            .json(&payload)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(ListenBrainzError::Api(format!(
                "HTTP {}",
                resp.status().as_u16()
            )));
        }
        Ok(())
    }

    pub async fn submit_listen(
        &self,
        artist: &str,
        track: &str,
        album: &str,
        listened_at_secs: i64,
    ) -> Result<(), ListenBrainzError> {
        if !self.is_ready() {
            return Err(ListenBrainzError::NotConfigured);
        }
        let payload = json!({
            "listen_type": "single",
            "payload": [{
                "listened_at": listened_at_secs,
                "track_metadata": {
                    "artist_name": artist,
                    "track_name": track,
                    "release_name": album,
                }
            }]
        });
        let resp = self
            .http
            .post(self.endpoint())
            .header("Authorization", format!("Token {}", self.config.user_token))
            .json(&payload)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(ListenBrainzError::Api(format!(
                "HTTP {}",
                resp.status().as_u16()
            )));
        }
        Ok(())
    }

    pub async fn flush_outbox(&self, db: &LibraryDatabase) -> usize {
        if !self.is_ready() {
            return 0;
        }
        let Ok(items) = db.pending_scrobbles("listenbrainz", 20) else {
            return 0;
        };
        let mut sent = 0;
        for item in items {
            match self
                .submit_listen(&item.artist, &item.title, &item.album, item.played_at_secs)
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
