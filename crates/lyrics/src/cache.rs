use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::LyricsResult;

const NEGATIVE_CACHE_TTL_SECS: u64 = 7 * 24 * 60 * 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum CachedOutcome {
    Found(LyricsResult),
    NotFound,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedLyricsFile {
    outcome: CachedOutcome,
    cached_at_unix: u64,
}

#[derive(Debug, Clone)]
pub struct LyricsDiskCache {
    dir: PathBuf,
}

impl LyricsDiskCache {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn default_dir() -> PathBuf {
        #[cfg(target_os = "windows")]
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("BitChord").join("lyrics_cache");
        }
        std::env::temp_dir().join("bitchord_lyrics_cache")
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn cache_key(
        video_id: Option<&str>,
        norm_title: &str,
        norm_artist: &str,
        duration_secs: Option<u64>,
    ) -> String {
        if let Some(vid) = video_id.map(str::trim).filter(|v| !v.is_empty()) {
            let clean: String = vid
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            return format!("vid_{clean}");
        }
        let mut hasher = Sha256::new();
        hasher.update(norm_title.to_ascii_lowercase().as_bytes());
        hasher.update(b"|");
        hasher.update(norm_artist.to_ascii_lowercase().as_bytes());
        hasher.update(b"|");
        hasher.update(duration_secs.unwrap_or(0).to_string().as_bytes());
        let digest = hasher.finalize();
        let hex: String = digest.iter().take(16).map(|b| format!("{b:02x}")).collect();
        format!("trk_{hex}")
    }

    pub fn get(&self, key: &str) -> Option<CachedOutcome> {
        let path = self.dir.join(format!("{key}.json"));
        let bytes = std::fs::read(&path).ok()?;
        let entry: CachedLyricsFile = serde_json::from_slice(&bytes).ok()?;
        let now = now_unix_secs();
        if matches!(entry.outcome, CachedOutcome::NotFound)
            && now.saturating_sub(entry.cached_at_unix) > NEGATIVE_CACHE_TTL_SECS
        {
            let _ = std::fs::remove_file(&path);
            return None;
        }
        Some(entry.outcome)
    }

    pub fn put(&self, key: &str, outcome: CachedOutcome) {
        if std::fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        let entry = CachedLyricsFile {
            outcome,
            cached_at_unix: now_unix_secs(),
        };
        if let Ok(json) = serde_json::to_vec(&entry) {
            let path = self.dir.join(format!("{key}.json"));
            let _ = std::fs::write(path, json);
        }
    }

    pub fn clear_all(&self) -> std::io::Result<usize> {
        if !self.dir.exists() {
            return Ok(0);
        }
        let mut removed = 0usize;
        for entry in std::fs::read_dir(&self.dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json")
                && std::fs::remove_file(&path).is_ok()
            {
                removed += 1;
            }
        }
        Ok(removed)
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
