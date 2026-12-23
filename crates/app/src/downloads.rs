use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use bitchord_storage::{DownloadedTrackRecord, LibraryDatabase, StoredTrack};
use bitchord_streaming::{
    AudioCodec, QualityTier, SourceError, SourceKind, SourceResolver, SourceTrack, StreamRequest,
    StreamTarget,
};
use lofty::config::WriteOptions;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::*;
use lofty::probe::Probe;
use lofty::tag::{Tag, TagType};
use tokio::io::AsyncWriteExt;
use tokio::runtime::Runtime;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadStatus {
    Queued,
    Downloading,
    Paused,
    Completed,
    Failed,
}

impl DownloadStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Downloading => "downloading",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "queued" => Self::Queued,
            "downloading" => Self::Downloading,
            "paused" => Self::Paused,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            _ => Self::Failed,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DownloadItemState {
    pub track_key: String,
    pub track_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: Option<u32>,
    pub artwork_url: Option<String>,
    pub track: SourceTrack,
    pub status: DownloadStatus,
    pub progress: f32,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub file_path: Option<PathBuf>,
    pub format_ext: String,
    pub codec: Option<String>,
    pub bitrate_kbps: Option<u32>,
    pub error: Option<String>,
    pub cancel_token: CancellationToken,
}

#[derive(Clone)]
pub struct DownloadManager {
    db: Arc<LibraryDatabase>,
    semaphore: Arc<Semaphore>,
    items: Arc<Mutex<Vec<DownloadItemState>>>,
    client: reqwest::Client,
}

impl DownloadManager {
    pub fn new(db: Arc<LibraryDatabase>) -> Self {
        let client = reqwest::Client::builder()
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) RustCord/0.1.7")
            .connect_timeout(std::time::Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let mgr = Self {
            db,
            semaphore: Arc::new(Semaphore::new(2)),
            items: Arc::new(Mutex::new(Vec::new())),
            client,
        };
        mgr.load_from_db();
        mgr
    }

    pub fn load_from_db(&self) {
        let Ok(records) = self.db.list_downloaded_tracks() else {
            return;
        };
        let mut loaded = Vec::with_capacity(records.len());
        for rec in records {
            let track =
                serde_json::from_str::<SourceTrack>(&rec.track_json).unwrap_or(SourceTrack {
                    source_id: "youtube-music".to_string(),
                    source_kind: SourceKind::YouTubeMusic,
                    track_id: rec.track_id.clone(),
                    track_key: rec.track_key.clone(),
                    title: rec.title.clone(),
                    artist: rec.artist.clone(),
                    album: rec.album.clone(),
                    duration_secs: rec.duration_secs,
                    artwork_url: rec.artwork_url.clone(),
                    format_hint: rec.codec.clone(),
                    quality_hint: None,
                    provider: Some("Offline".to_string()),
                    is_atmos: false,
                    is_hi_res: false,
                    fallback_stream_url: None,
                    artist_id: None,
                });
            let mut status = DownloadStatus::from_str_lossy(&rec.status);
            let mut error = rec.error_message.clone();
            let file_exists = !rec.file_path.is_empty() && Path::new(&rec.file_path).exists();
            if status == DownloadStatus::Completed && !file_exists {
                status = DownloadStatus::Failed;
                error = Some("File unduhan tidak ditemukan di disk".to_string());
            } else if matches!(status, DownloadStatus::Queued | DownloadStatus::Downloading) {
                status = DownloadStatus::Paused;
            }
            let progress = if status == DownloadStatus::Completed {
                1.0
            } else {
                0.0
            };
            loaded.push(DownloadItemState {
                track_key: rec.track_key,
                track_id: rec.track_id,
                title: rec.title,
                artist: rec.artist,
                album: rec.album,
                duration_secs: rec.duration_secs,
                artwork_url: rec.artwork_url,
                track,
                status,
                progress,
                downloaded_bytes: rec.file_size_bytes,
                total_bytes: Some(rec.file_size_bytes).filter(|&b| b > 0),
                file_path: if rec.file_path.is_empty() {
                    None
                } else {
                    Some(PathBuf::from(rec.file_path))
                },
                format_ext: rec.format_ext,
                codec: rec.codec,
                bitrate_kbps: rec.bitrate_kbps,
                error,
                cancel_token: CancellationToken::new(),
            });
        }
        if let Ok(mut guard) = self.items.lock() {
            *guard = loaded;
        }
    }

    pub fn snapshot(&self) -> Vec<DownloadItemState> {
        self.items.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn status_for_track(&self, track_key: &str, track_id: &str) -> (String, f32) {
        if let Ok(guard) = self.items.lock()
            && let Some(item) = guard.iter().find(|i| {
                i.track_key == track_key || (!track_id.is_empty() && i.track_id == track_id)
            })
        {
            return (item.status.as_str().to_string(), item.progress);
        }
        ("none".to_string(), 0.0)
    }

    pub fn completed_local_path(
        &self,
        track_key: &str,
        track_id: &str,
    ) -> Option<(PathBuf, Option<String>, Option<u32>)> {
        let guard = self.items.lock().ok()?;
        let item = guard.iter().find(|i| {
            i.status == DownloadStatus::Completed
                && (i.track_key == track_key || (!track_id.is_empty() && i.track_id == track_id))
        })?;
        let path = item.file_path.as_ref()?;
        if path.exists() {
            Some((path.clone(), item.codec.clone(), item.bitrate_kbps))
        } else {
            None
        }
    }

    pub fn enqueue_track<F>(
        &self,
        track: SourceTrack,
        resolver: Arc<SourceResolver>,
        download_dir: PathBuf,
        rt: &Runtime,
        on_update: F,
    ) -> Result<(), String>
    where
        F: Fn() + Send + Sync + 'static,
    {
        if track.source_kind == SourceKind::Local {
            return Err("Lagu lokal sudah tersedia di perangkat.".to_string());
        }
        if track.track_id.trim().is_empty() || track.title.trim().is_empty() {
            return Err("Metadata lagu tidak lengkap untuk diunduh.".to_string());
        }

        let token = CancellationToken::new();
        {
            let mut guard = self
                .items
                .lock()
                .map_err(|_| "Lock unduhan error".to_string())?;
            if let Some(existing) = guard.iter_mut().find(|i| i.track_key == track.track_key) {
                match existing.status {
                    DownloadStatus::Completed => {
                        if existing.file_path.as_ref().is_some_and(|p| p.exists()) {
                            return Ok(());
                        }
                    }
                    DownloadStatus::Queued | DownloadStatus::Downloading => {
                        return Ok(());
                    }
                    DownloadStatus::Paused | DownloadStatus::Failed => {
                        existing.status = DownloadStatus::Queued;
                        existing.error = None;
                        existing.cancel_token = token.clone();
                    }
                }
            } else {
                guard.insert(
                    0,
                    DownloadItemState {
                        track_key: track.track_key.clone(),
                        track_id: track.track_id.clone(),
                        title: track.title.clone(),
                        artist: track.artist.clone(),
                        album: track.album.clone(),
                        duration_secs: track.duration_secs,
                        artwork_url: track.artwork_url.clone(),
                        track: track.clone(),
                        status: DownloadStatus::Queued,
                        progress: 0.0,
                        downloaded_bytes: 0,
                        total_bytes: None,
                        file_path: None,
                        format_ext: "m4a".to_string(),
                        codec: track.format_hint.clone(),
                        bitrate_kbps: None,
                        error: None,
                        cancel_token: token.clone(),
                    },
                );
            }
        }

        let on_update = Arc::new(on_update);
        on_update();

        let mgr = self.clone();
        rt.spawn(async move {
            mgr.run_download_task(track, resolver, download_dir, token, on_update)
                .await;
        });

        Ok(())
    }

    pub fn pause(&self, track_key: &str) {
        if let Ok(mut guard) = self.items.lock()
            && let Some(item) = guard.iter_mut().find(|i| i.track_key == track_key)
            && matches!(
                item.status,
                DownloadStatus::Queued | DownloadStatus::Downloading
            )
        {
            item.cancel_token.cancel();
            item.status = DownloadStatus::Paused;
            item.error = None;
            self.persist_item_locked(item);
        }
    }

    pub fn cancel_and_remove(&self, track_key: &str, delete_file: bool) {
        let mut removed_path: Option<PathBuf> = None;
        if let Ok(mut guard) = self.items.lock()
            && let Some(pos) = guard.iter().position(|i| i.track_key == track_key)
        {
            let item = guard.remove(pos);
            item.cancel_token.cancel();
            removed_path = item.file_path;
        }
        let _ = self.db.delete_downloaded_track(track_key);
        if delete_file && let Some(path) = removed_path {
            let _ = std::fs::remove_file(&path);
            let part = part_path_for(&path);
            let _ = std::fs::remove_file(part);
        }
    }

    pub fn resume_or_retry<F>(
        &self,
        track_key: &str,
        resolver: Arc<SourceResolver>,
        download_dir: PathBuf,
        rt: &Runtime,
        on_update: F,
    ) -> Result<(), String>
    where
        F: Fn() + Send + Sync + 'static,
    {
        let track = {
            let guard = self
                .items
                .lock()
                .map_err(|_| "Lock unduhan error".to_string())?;
            guard
                .iter()
                .find(|i| i.track_key == track_key)
                .map(|i| i.track.clone())
                .ok_or_else(|| "Item unduhan tidak ditemukan".to_string())?
        };
        self.enqueue_track(track, resolver, download_dir, rt, on_update)
    }

    fn persist_item_locked(&self, item: &DownloadItemState) {
        let track_json = serde_json::to_string(&item.track).unwrap_or_default();
        let rec = DownloadedTrackRecord {
            track_key: item.track_key.clone(),
            track_id: item.track_id.clone(),
            title: item.title.clone(),
            artist: item.artist.clone(),
            album: item.album.clone(),
            duration_secs: item.duration_secs,
            artwork_url: item.artwork_url.clone(),
            file_path: item
                .file_path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            format_ext: item.format_ext.clone(),
            codec: item.codec.clone(),
            bitrate_kbps: item.bitrate_kbps,
            file_size_bytes: item.downloaded_bytes,
            status: item.status.as_str().to_string(),
            error_message: item.error.clone(),
            track_json,
            downloaded_at_secs: now_secs(),
        };
        let _ = self.db.upsert_downloaded_track(&rec);
    }

    fn update_item<F>(&self, track_key: &str, f: F)
    where
        F: FnOnce(&mut DownloadItemState),
    {
        if let Ok(mut guard) = self.items.lock()
            && let Some(item) = guard.iter_mut().find(|i| i.track_key == track_key)
        {
            f(item);
        }
    }

    fn mark_failed(&self, track_key: &str, msg: String, on_update: &Arc<dyn Fn() + Send + Sync>) {
        self.update_item(track_key, |item| {
            if item.status != DownloadStatus::Paused {
                item.status = DownloadStatus::Failed;
                item.error = Some(msg);
                self.persist_item_locked(item);
            }
        });
        on_update();
    }

    async fn run_download_task(
        self,
        track: SourceTrack,
        resolver: Arc<SourceResolver>,
        download_dir: PathBuf,
        token: CancellationToken,
        on_update: Arc<dyn Fn() + Send + Sync>,
    ) {
        let Ok(_permit) = self.semaphore.acquire().await else {
            return;
        };
        if token.is_cancelled() {
            return;
        }

        self.update_item(&track.track_key, |item| {
            item.status = DownloadStatus::Downloading;
            item.error = None;
        });
        on_update();

        let req = StreamRequest {
            quality_tier: QualityTier::High,
            target_title: Some(track.title.clone()),
            target_artist: Some(track.artist.clone()),
            ..Default::default()
        };

        let resolved = match tokio::time::timeout(
            std::time::Duration::from_secs(15),
            resolver.resolve_track(&track, &req, token.clone()),
        )
        .await
        {
            Ok(Ok(r)) => r,
            Ok(Err(SourceError::AuthRequired | SourceError::AuthRejected(_))) => {
                self.mark_failed(
                    &track.track_key,
                    "Sesi atau izin sumber tidak valid. Hubungkan ulang akun terlebih dahulu."
                        .to_string(),
                    &on_update,
                );
                return;
            }
            Ok(Err(e)) => {
                self.mark_failed(
                    &track.track_key,
                    format!("Gagal menyiapkan stream: {e}"),
                    &on_update,
                );
                return;
            }
            Err(_) => {
                self.mark_failed(
                    &track.track_key,
                    "Timeout saat menyiapkan stream unduhan".to_string(),
                    &on_update,
                );
                return;
            }
        };

        if token.is_cancelled() {
            return;
        }

        let (url, extra_headers) = match &resolved.target {
            StreamTarget::HttpUrl(u) => (u.clone(), resolved.headers.clone()),
            StreamTarget::Manifest { .. } => {
                self.mark_failed(
                    &track.track_key,
                    "Stream manifest HLS/DASH tidak didukung untuk unduhan langsung.".to_string(),
                    &on_update,
                );
                return;
            }
            StreamTarget::LocalPath(_) => {
                self.mark_failed(
                    &track.track_key,
                    "Lagu lokal tidak perlu diunduh.".to_string(),
                    &on_update,
                );
                return;
            }
        };

        let ext = infer_extension(
            resolved.metadata.codec,
            resolved.metadata.mime_type.as_deref(),
            &url,
        );
        let codec_label = format_codec_name(resolved.metadata.codec, ext);

        if let Err(e) = std::fs::create_dir_all(&download_dir) {
            self.mark_failed(
                &track.track_key,
                format!("Gagal membuat folder unduhan: {e}"),
                &on_update,
            );
            return;
        }

        let file_name = build_safe_filename(&track.artist, &track.title, &track.track_id, ext);
        let final_path = download_dir.join(file_name);
        let part_path = part_path_for(&final_path);

        self.update_item(&track.track_key, |item| {
            item.file_path = Some(final_path.clone());
            item.format_ext = ext.to_string();
            item.codec = Some(codec_label.clone());
            item.bitrate_kbps = resolved.metadata.bitrate_kbps;
        });

        let mut existing_len = std::fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
        let mut req_builder = self.client.get(&url);
        for (k, v) in &extra_headers {
            req_builder = req_builder.header(k.as_str(), v.as_str());
        }
        if existing_len > 0 {
            req_builder =
                req_builder.header(reqwest::header::RANGE, format!("bytes={existing_len}-"));
        }

        let mut resp = match req_builder.send().await {
            Ok(r) => r,
            Err(e) => {
                self.mark_failed(
                    &track.track_key,
                    format!("Kesalahan jaringan: {e}"),
                    &on_update,
                );
                return;
            }
        };

        if resp.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
            let _ = std::fs::remove_file(&part_path);
            existing_len = 0;
            let mut retry_builder = self.client.get(&url);
            for (k, v) in &extra_headers {
                retry_builder = retry_builder.header(k.as_str(), v.as_str());
            }
            match retry_builder.send().await {
                Ok(r) => resp = r,
                Err(e) => {
                    self.mark_failed(
                        &track.track_key,
                        format!("Kesalahan jaringan: {e}"),
                        &on_update,
                    );
                    return;
                }
            }
        }

        if !resp.status().is_success() {
            self.mark_failed(
                &track.track_key,
                format!("Server menolak unduhan (HTTP {})", resp.status()),
                &on_update,
            );
            return;
        }

        let append_mode = resp.status() == reqwest::StatusCode::PARTIAL_CONTENT && existing_len > 0;
        let content_len = resp.content_length();
        let total_bytes = content_len
            .map(|len| if append_mode { existing_len + len } else { len })
            .or(resolved.metadata.content_length);

        let mut file = match if append_mode {
            tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&part_path)
                .await
        } else {
            existing_len = 0;
            tokio::fs::File::create(&part_path).await
        } {
            Ok(f) => f,
            Err(e) => {
                self.mark_failed(
                    &track.track_key,
                    format!("Gagal menulis file sementara: {e}"),
                    &on_update,
                );
                return;
            }
        };

        let mut downloaded = existing_len;
        let mut last_ui_emit = std::time::Instant::now();

        loop {
            if token.is_cancelled() {
                let _ = file.flush().await;
                return;
            }
            let chunk = tokio::select! {
                _ = token.cancelled() => {
                    let _ = file.flush().await;
                    return;
                }
                res = resp.chunk() => res,
            };
            match chunk {
                Ok(Some(bytes)) => {
                    if let Err(e) = file.write_all(&bytes).await {
                        self.mark_failed(
                            &track.track_key,
                            format!("Gagal menulis data ke disk: {e}"),
                            &on_update,
                        );
                        return;
                    }
                    downloaded += bytes.len() as u64;
                    if last_ui_emit.elapsed() >= std::time::Duration::from_millis(200) {
                        let progress = total_bytes
                            .filter(|&t| t > 0)
                            .map(|t| (downloaded as f32 / t as f32).clamp(0.0, 0.99))
                            .unwrap_or(0.0);
                        self.update_item(&track.track_key, |item| {
                            item.downloaded_bytes = downloaded;
                            item.total_bytes = total_bytes;
                            item.progress = progress;
                        });
                        on_update();
                        last_ui_emit = std::time::Instant::now();
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    let _ = file.flush().await;
                    self.mark_failed(
                        &track.track_key,
                        format!("Unduhan terputus: {e}"),
                        &on_update,
                    );
                    return;
                }
            }
        }

        if let Err(e) = file.flush().await {
            self.mark_failed(
                &track.track_key,
                format!("Gagal menyelesaikan penulisan file: {e}"),
                &on_update,
            );
            return;
        }
        drop(file);

        let cover_bytes = if let Some(art_url) = track.artwork_url.as_deref() {
            fetch_cover_bytes(&self.client, art_url).await
        } else {
            None
        };

        let part_for_tag = part_path.clone();
        let track_for_tag = track.clone();
        let _ = tokio::task::spawn_blocking(move || {
            embed_metadata_with_lofty(&part_for_tag, &track_for_tag, cover_bytes.as_deref());
        })
        .await;

        if final_path.exists() {
            let _ = std::fs::remove_file(&final_path);
        }
        if let Err(e) = std::fs::rename(&part_path, &final_path) {
            self.mark_failed(
                &track.track_key,
                format!("Gagal memindahkan file final: {e}"),
                &on_update,
            );
            return;
        }

        let final_size = std::fs::metadata(&final_path)
            .map(|m| m.len())
            .unwrap_or(downloaded);
        let stored = StoredTrack {
            id: 0,
            track_key: format!("local:{}", final_path.to_string_lossy()),
            source_id: "local-library".to_string(),
            source_kind: "local".to_string(),
            external_id: final_path.to_string_lossy().into_owned(),
            file_path: Some(final_path.to_string_lossy().into_owned()),
            file_mtime_secs: Some(now_secs()),
            title: track.title.clone(),
            artist: track.artist.clone(),
            album: track.album.clone(),
            album_artist: None,
            track_number: None,
            disc_number: None,
            year: None,
            genre: None,
            duration_secs: track.duration_secs,
            codec: Some(codec_label.clone()),
            bitrate_kbps: resolved.metadata.bitrate_kbps,
            sample_rate_hz: resolved.metadata.sample_rate_hz,
            bit_depth: resolved.metadata.bit_depth,
            artwork_key: track.artwork_url.clone(),
            play_count: 0,
            date_added_secs: now_secs(),
            last_played_secs: None,
        };
        let _ = self.db.upsert_track(&stored);

        self.update_item(&track.track_key, |item| {
            item.status = DownloadStatus::Completed;
            item.progress = 1.0;
            item.downloaded_bytes = final_size;
            item.total_bytes = Some(final_size);
            item.file_path = Some(final_path.clone());
            item.error = None;
            self.persist_item_locked(item);
        });
        tracing::info!(
            target: "rustcord::downloads",
            title = %track.title,
            path = %final_path.display(),
            bytes = final_size,
            "[DOWNLOAD] Offline track saved"
        );
        on_update();
    }
}

fn part_path_for(final_path: &Path) -> PathBuf {
    let mut os = final_path.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn infer_extension(codec: AudioCodec, mime: Option<&str>, url: &str) -> &'static str {
    let mime_low = mime.unwrap_or("").to_ascii_lowercase();
    if codec == AudioCodec::Flac || mime_low.contains("flac") {
        "flac"
    } else if codec == AudioCodec::Opus || mime_low.contains("opus") {
        if mime_low.contains("ogg") {
            "opus"
        } else {
            "webm"
        }
    } else if codec == AudioCodec::Mp3 || mime_low.contains("mpeg") {
        "mp3"
    } else if matches!(
        codec,
        AudioCodec::Aac | AudioCodec::HeAac | AudioCodec::M4a | AudioCodec::Mp4
    ) || mime_low.contains("mp4")
        || mime_low.contains("m4a")
        || mime_low.contains("aac")
    {
        "m4a"
    } else if url.contains("mime=audio%2Fwebm") || url.contains("mime=audio/webm") {
        "webm"
    } else {
        "m4a"
    }
}

fn format_codec_name(codec: AudioCodec, ext: &str) -> String {
    match codec {
        AudioCodec::Flac => "FLAC".to_string(),
        AudioCodec::Opus => "Opus".to_string(),
        AudioCodec::Aac | AudioCodec::HeAac | AudioCodec::M4a | AudioCodec::Mp4 => {
            "AAC".to_string()
        }
        AudioCodec::Mp3 => "MP3".to_string(),
        _ => ext.to_ascii_uppercase(),
    }
}

fn build_safe_filename(artist: &str, title: &str, track_id: &str, ext: &str) -> String {
    let sanitize = |s: &str| -> String {
        let cleaned: String = s
            .chars()
            .map(|c| match c {
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
                c if c.is_control() => '_',
                _ => c,
            })
            .collect();
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            "Unknown".to_string()
        } else {
            trimmed.chars().take(64).collect()
        }
    };
    let a = sanitize(artist);
    let t = sanitize(title);
    let id_part: String = track_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(16)
        .collect();
    if id_part.is_empty() {
        format!("{a} - {t}.{ext}")
    } else {
        format!("{a} - {t} [{id_part}].{ext}")
    }
}

async fn fetch_cover_bytes(client: &reqwest::Client, url: &str) -> Option<Vec<u8>> {
    let resp = tokio::time::timeout(std::time::Duration::from_secs(8), client.get(url).send())
        .await
        .ok()?
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    if bytes.is_empty() || bytes.len() > 8 * 1024 * 1024 {
        return None;
    }
    Some(bytes.to_vec())
}

fn embed_metadata_with_lofty(path: &Path, track: &SourceTrack, cover_bytes: Option<&[u8]>) {
    let Ok(probe) = Probe::open(path) else {
        return;
    };
    let Ok(mut tagged_file) = probe.read() else {
        return;
    };
    let tag_type = tagged_file.primary_tag_type();
    if tagged_file.tag(tag_type).is_none() {
        tagged_file.insert_tag(Tag::new(tag_type));
    }
    let Some(tag) = tagged_file.tag_mut(tag_type) else {
        return;
    };
    tag.set_title(track.title.clone());
    tag.set_artist(track.artist.clone());
    if !track.album.trim().is_empty() {
        tag.set_album(track.album.clone());
    }
    if let Some(bytes) = cover_bytes {
        let mime = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
            MimeType::Png
        } else {
            MimeType::Jpeg
        };
        let pic = Picture::unchecked(bytes.to_vec())
            .pic_type(PictureType::CoverFront)
            .mime_type(mime)
            .build();
        if tag_type != TagType::Id3v1 {
            tag.push_picture(pic);
        }
    }
    let _ = tagged_file.save_to_path(path, WriteOptions::default());
}
