use std::collections::HashMap;
use std::fmt;
use std::sync::RwLock;
use std::time::{Duration, Instant};

use async_trait::async_trait;

use crate::youtube::player::error::PlayerError;

const MAX_CACHED_TOKENS: usize = 64;

/// A minted BotGuard PoToken with explicit expiration. Redacted in `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct PoToken {
    pub value: String,
    pub minted_at: Instant,
    pub ttl: Duration,
}

impl PoToken {
    pub fn is_expired(&self) -> bool {
        self.minted_at.elapsed() >= self.ttl
    }
}

impl fmt::Debug for PoToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PoToken")
            .field("value", &"<REDACTED>")
            .field("expired", &self.is_expired())
            .field("ttl", &self.ttl)
            .finish()
    }
}

/// Bounded cache for minted `PoToken`s (keyed by `visitorData` or `videoId`).
pub struct PoTokenCache {
    entries: RwLock<HashMap<String, PoToken>>,
}

impl Default for PoTokenCache {
    fn default() -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
        }
    }
}

impl PoTokenCache {
    pub fn get(&self, binding_key: &str) -> Option<PoToken> {
        let guard = self.entries.read().ok()?;
        let tok = guard.get(binding_key)?;
        if tok.is_expired() {
            return None;
        }
        Some(tok.clone())
    }

    pub fn insert(&self, binding_key: impl Into<String>, token: PoToken) {
        let key = binding_key.into();
        if let Ok(mut w) = self.entries.write() {
            w.retain(|_, v| !v.is_expired());
            if !w.contains_key(&key)
                && w.len() >= MAX_CACHED_TOKENS
                && let Some(oldest) = w
                    .iter()
                    .min_by_key(|(_, v)| v.minted_at)
                    .map(|(k, _)| k.clone())
            {
                w.remove(&oldest);
            }
            w.insert(key, token);
        }
    }

    pub fn len(&self) -> usize {
        self.entries.read().map(|g| g.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Clean interface for BotGuard / PoToken acquisition (e.g., on-demand WebView2 helper).
#[async_trait]
pub trait PoTokenProvider: Send + Sync {
    async fn mint_player_token(&self, visitor_data: &str) -> Result<PoToken, PlayerError>;
    async fn mint_stream_token(&self, video_id: &str) -> Result<PoToken, PlayerError>;
}

/// Explicit default provider when no BotGuard/WebView2 helper is configured.
/// Never fabricates tokens or keeps a background browser alive.
pub struct UnavailablePoTokenProvider;

#[async_trait]
impl PoTokenProvider for UnavailablePoTokenProvider {
    async fn mint_player_token(&self, _visitor_data: &str) -> Result<PoToken, PlayerError> {
        Err(PlayerError::PoTokenRequired(
            "BotGuard WebView2 helper not configured".into(),
        ))
    }

    async fn mint_stream_token(&self, _video_id: &str) -> Result<PoToken, PlayerError> {
        Err(PlayerError::PoTokenRequired(
            "BotGuard WebView2 helper not configured".into(),
        ))
    }
}
