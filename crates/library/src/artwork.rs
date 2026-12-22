use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

const MAX_MEM_ARTWORK_ENTRIES: usize = 32;
const MAX_MEM_ARTWORK_BYTES: usize = 16 * 1024 * 1024;
const MAX_DISK_ARTWORK_FILES: usize = 512;

/// Bounded in-memory + disk artwork cache for embedded and remote album art.
#[derive(Clone)]
pub struct ArtworkCache {
    dir: PathBuf,
    mem: Arc<Mutex<MemCache>>,
    http: reqwest::Client,
}

struct MemCache {
    map: HashMap<String, Vec<u8>>,
    order: VecDeque<String>,
    total_bytes: usize,
}

impl ArtworkCache {
    pub fn new(cache_dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&cache_dir);
        Self {
            dir: cache_dir,
            mem: Arc::new(Mutex::new(MemCache {
                map: HashMap::new(),
                order: VecDeque::new(),
                total_bytes: 0,
            })),
            http: reqwest::Client::new(),
        }
    }

    /// Returns `(entry_count, total_bytes)` currently held in the in-memory encoded artwork cache.
    pub fn mem_stats(&self) -> (usize, usize) {
        self.mem
            .lock()
            .map(|g| (g.map.len(), g.total_bytes))
            .unwrap_or((0, 0))
    }

    /// Clears the in-memory encoded artwork cache (disk cache is preserved).
    pub fn clear_mem(&self) {
        if let Ok(mut g) = self.mem.lock() {
            g.map.clear();
            g.order.clear();
            g.total_bytes = 0;
        }
    }

    pub fn key_path(&self, key: &str) -> PathBuf {
        let mut h = Sha256::new();
        h.update(key.as_bytes());
        let hex = format!("{:x}", h.finalize());
        self.dir.join(format!("{}.img", &hex[..24]))
    }

    pub fn store_bytes(&self, key: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
        if bytes.len() > 8 * 1024 * 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "artwork exceeds 8 MiB bound",
            ));
        }
        let path = self.key_path(key);
        std::fs::write(&path, bytes)?;
        self.put_mem(key, bytes.to_vec());
        self.evict_disk_if_needed();
        Ok(path)
    }

    pub fn get_cached(&self, key: &str) -> Option<Vec<u8>> {
        if let Ok(mut g) = self.mem.lock()
            && let Some(v) = g.map.get(key).cloned()
        {
            if let Some(pos) = g.order.iter().position(|k| k == key) {
                g.order.remove(pos);
                g.order.push_back(key.to_string());
            }
            return Some(v);
        }
        let path = self.key_path(key);
        if let Ok(bytes) = std::fs::read(&path) {
            self.put_mem(key, bytes.clone());
            return Some(bytes);
        }
        None
    }

    pub async fn fetch_or_get(&self, url: &str) -> Option<Vec<u8>> {
        if let Some(cached) = self.get_cached(url) {
            return Some(cached);
        }
        let resp = self.http.get(url).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let bytes = resp.bytes().await.ok()?;
        if bytes.len() > 8 * 1024 * 1024 {
            return None;
        }
        let _ = self.store_bytes(url, &bytes);
        Some(bytes.to_vec())
    }

    fn put_mem(&self, key: &str, bytes: Vec<u8>) {
        if bytes.len() > MAX_MEM_ARTWORK_BYTES {
            return;
        }
        if let Ok(mut g) = self.mem.lock() {
            if let Some(old) = g.map.remove(key) {
                g.total_bytes = g.total_bytes.saturating_sub(old.len());
                if let Some(pos) = g.order.iter().position(|k| k == key) {
                    g.order.remove(pos);
                }
            }
            while g.order.len() >= MAX_MEM_ARTWORK_ENTRIES
                || g.total_bytes.saturating_add(bytes.len()) > MAX_MEM_ARTWORK_BYTES
            {
                let Some(oldest) = g.order.pop_front() else {
                    break;
                };
                if let Some(removed) = g.map.remove(&oldest) {
                    g.total_bytes = g.total_bytes.saturating_sub(removed.len());
                }
            }
            g.total_bytes = g.total_bytes.saturating_add(bytes.len());
            g.order.push_back(key.to_string());
            g.map.insert(key.to_string(), bytes);
        }
    }

    fn evict_disk_if_needed(&self) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let mut files: Vec<(PathBuf, std::time::SystemTime)> = entries
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let m = e.metadata().ok()?.modified().ok()?;
                Some((p, m))
            })
            .collect();
        if files.len() <= MAX_DISK_ARTWORK_FILES {
            return;
        }
        files.sort_by_key(|(_, t)| *t);
        let to_remove = files.len() - MAX_DISK_ARTWORK_FILES;
        for (p, _) in files.into_iter().take(to_remove) {
            let _ = std::fs::remove_file(Path::new(&p));
        }
    }
}
