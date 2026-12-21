use std::collections::HashMap;
use std::sync::RwLock;
use std::time::Instant;

use async_trait::async_trait;
use boa_engine::{Context, Source};

use crate::youtube::player::error::PlayerError;

const MAX_CACHED_PLAYERS: usize = 3;

/// Pre-extracted JavaScript transform functions for a specific YouTube player version.
#[derive(Debug, Clone)]
pub struct CipherFunctions {
    pub player_id: String,
    /// JavaScript defining `function decipherSig(s) { ... }`.
    pub sig_script: Option<String>,
    /// JavaScript defining `function transformN(n) { ... }`.
    pub n_script: Option<String>,
    pub cached_at: Instant,
}

/// Bounded cache of preprocessed YouTube player JS transform scripts (max 3 entries).
pub struct PlayerJsCache {
    entries: RwLock<HashMap<String, CipherFunctions>>,
}

impl Default for PlayerJsCache {
    fn default() -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
        }
    }
}

impl PlayerJsCache {
    pub fn get(&self, player_id: &str) -> Option<CipherFunctions> {
        self.entries
            .read()
            .ok()
            .and_then(|g| g.get(player_id).cloned())
    }

    pub fn insert(&self, entry: CipherFunctions) {
        if let Ok(mut w) = self.entries.write() {
            if !w.contains_key(&entry.player_id)
                && w.len() >= MAX_CACHED_PLAYERS
                && let Some(oldest) = w
                    .iter()
                    .min_by_key(|(_, v)| v.cached_at)
                    .map(|(k, _)| k.clone())
            {
                w.remove(&oldest);
            }
            w.insert(entry.player_id.clone(), entry);
        }
    }

    pub fn len(&self) -> usize {
        self.entries.read().map(|g| g.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Clean abstraction for signature deciphering and `n` parameter transformation.
#[async_trait]
pub trait PlayerCipherSolver: Send + Sync {
    async fn decipher_sig(
        &self,
        player_id: &str,
        encrypted_sig: &str,
    ) -> Result<String, PlayerError>;

    async fn transform_n(&self, player_id: &str, n_param: &str) -> Result<String, PlayerError>;
}

/// Default solver when no player JS functions are available: fails explicitly without faking.
pub struct NoopCipherSolver;

#[async_trait]
impl PlayerCipherSolver for NoopCipherSolver {
    async fn decipher_sig(
        &self,
        player_id: &str,
        _encrypted_sig: &str,
    ) -> Result<String, PlayerError> {
        Err(PlayerError::CipherRequired(format!(
            "No signature cipher solver configured for player {player_id}"
        )))
    }

    async fn transform_n(&self, player_id: &str, _n_param: &str) -> Result<String, PlayerError> {
        Err(PlayerError::CipherRequired(format!(
            "No n-parameter solver configured for player {player_id}"
        )))
    }
}

/// Pure-Rust `boa_engine` ECMAScript cipher solver backed by `PlayerJsCache`.
pub struct BoaCipherSolver {
    cache: PlayerJsCache,
}

impl Default for BoaCipherSolver {
    fn default() -> Self {
        Self::new(PlayerJsCache::default())
    }
}

impl BoaCipherSolver {
    pub fn new(cache: PlayerJsCache) -> Self {
        Self { cache }
    }

    pub fn cache(&self) -> &PlayerJsCache {
        &self.cache
    }

    fn eval_js_fn(script: &str, fn_name: &str, arg: &str) -> Result<String, PlayerError> {
        let arg_json =
            serde_json::to_string(arg).map_err(|e| PlayerError::CipherRequired(e.to_string()))?;
        let full = format!("{script}\n{fn_name}({arg_json});");
        let mut ctx = Context::default();
        let val = ctx
            .eval(Source::from_bytes(full.as_bytes()))
            .map_err(|e| PlayerError::CipherRequired(format!("JS eval error: {e}")))?;
        val.as_string()
            .map(|s| s.to_std_string_escaped())
            .ok_or_else(|| {
                PlayerError::CipherRequired(format!("{fn_name} did not return a string"))
            })
    }
}

#[async_trait]
impl PlayerCipherSolver for BoaCipherSolver {
    async fn decipher_sig(
        &self,
        player_id: &str,
        encrypted_sig: &str,
    ) -> Result<String, PlayerError> {
        let entry = self.cache.get(player_id).ok_or_else(|| {
            PlayerError::CipherRequired(format!("Missing cached player JS for {player_id}"))
        })?;
        let script = entry.sig_script.as_deref().ok_or_else(|| {
            PlayerError::CipherRequired(format!("Missing sigScript for {player_id}"))
        })?;
        Self::eval_js_fn(script, "decipherSig", encrypted_sig)
    }

    async fn transform_n(&self, player_id: &str, n_param: &str) -> Result<String, PlayerError> {
        let entry = self.cache.get(player_id).ok_or_else(|| {
            PlayerError::CipherRequired(format!("Missing cached player JS for {player_id}"))
        })?;
        let script = entry.n_script.as_deref().ok_or_else(|| {
            PlayerError::CipherRequired(format!("Missing nScript for {player_id}"))
        })?;
        Self::eval_js_fn(script, "transformN", n_param)
    }
}
