use std::collections::HashSet;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use bitchord_storage::{LibraryDatabase, StoredTrack};
use lofty::file::AudioFile;
use lofty::prelude::{Accessor, TaggedFileExt};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use walkdir::WalkDir;

use crate::artwork::ArtworkCache;

const SUPPORTED_EXTS: &[&str] = &["flac", "wav", "mp3", "m4a", "aac", "ogg"];

#[derive(Debug, Clone, Default)]
pub struct ScanProgress {
    pub scanned_files: usize,
    pub updated_files: usize,
    pub skipped_unchanged: usize,
    pub errors: usize,
}

#[derive(Debug, Clone, Default)]
pub struct ScanSummary {
    pub scanned_files: usize,
    pub updated_files: usize,
    pub skipped_unchanged: usize,
    pub removed_missing: usize,
    pub errors: usize,
    pub cancelled: bool,
}

pub fn is_supported_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| SUPPORTED_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
}

fn file_mtime_secs(path: &Path) -> Option<i64> {
    std::fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
}

fn stable_local_track_key(path_str: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(path_str.as_bytes());
    let hex = format!("{:x}", hasher.finalize());
    format!("local:{}", &hex[..16])
}

/// Incrementally scan explicitly selected `folders` into `db`, extracting metadata & embedded artwork.
pub fn scan_folders(
    db: &LibraryDatabase,
    artwork: Option<&ArtworkCache>,
    folders: &[String],
    cancel: &CancellationToken,
    mut on_progress: impl FnMut(&ScanProgress),
) -> ScanSummary {
    let mut summary = ScanSummary::default();
    let mut progress = ScanProgress::default();
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    for folder in folders {
        if cancel.is_cancelled() {
            summary.cancelled = true;
            break;
        }
        let mut present_paths = HashSet::new();
        for entry in WalkDir::new(folder)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            if cancel.is_cancelled() {
                summary.cancelled = true;
                break;
            }
            let path = entry.path();
            if !path.is_file() || !is_supported_audio_file(path) {
                continue;
            }
            let path_str = path.to_string_lossy().to_string();
            present_paths.insert(path_str.clone());
            progress.scanned_files += 1;

            let mtime = file_mtime_secs(path);
            if let Ok(Some(existing_mtime)) = db.get_local_mtime(&path_str)
                && Some(existing_mtime) == mtime
            {
                progress.skipped_unchanged += 1;
                if progress.scanned_files.is_multiple_of(25) {
                    on_progress(&progress);
                }
                continue;
            }

            match extract_local_track(path, &path_str, mtime, now_secs, artwork) {
                Ok(track) => {
                    if db.upsert_track(&track).is_ok() {
                        progress.updated_files += 1;
                    } else {
                        progress.errors += 1;
                    }
                }
                Err(_) => {
                    progress.errors += 1;
                }
            }
            if progress.scanned_files.is_multiple_of(10) {
                on_progress(&progress);
            }
        }

        if !cancel.is_cancelled()
            && let Ok(removed) = db.remove_missing_local_files_under(folder, &present_paths)
        {
            summary.removed_missing += removed;
        }
    }

    on_progress(&progress);
    summary.scanned_files = progress.scanned_files;
    summary.updated_files = progress.updated_files;
    summary.skipped_unchanged = progress.skipped_unchanged;
    summary.errors = progress.errors;
    summary
}

fn extract_local_track(
    path: &Path,
    path_str: &str,
    mtime: Option<i64>,
    now_secs: i64,
    artwork: Option<&ArtworkCache>,
) -> Result<StoredTrack, String> {
    let tagged = lofty::read_from_path(path).map_err(|e| e.to_string())?;
    let props = tagged.properties();
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());

    let fallback_title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown Track")
        .to_string();

    let title = tag
        .and_then(|t| t.title().map(|s| s.to_string()))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_title);
    let artist = tag
        .and_then(|t| t.artist().map(|s| s.to_string()))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Unknown Artist".to_string());
    let album = tag
        .and_then(|t| t.album().map(|s| s.to_string()))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Unknown Album".to_string());
    let genre = tag.and_then(|t| t.genre().map(|s| s.to_string()));
    let track_number = tag.and_then(|t| t.track());
    let disc_number = tag.and_then(|t| t.disk());
    let year = tag.and_then(|t| t.date().map(|d| u32::from(d.year)));

    let track_key = stable_local_track_key(path_str);
    let mut artwork_key = None;
    if let Some(cache) = artwork
        && let Some(t) = tag
        && let Some(pic) = t.pictures().first()
    {
        let art_id = format!("emb:{track_key}");
        if cache.store_bytes(&art_id, pic.data()).is_ok() {
            artwork_key = Some(art_id);
        }
    }

    let codec = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());

    Ok(StoredTrack {
        id: 0,
        track_key: track_key.clone(),
        source_id: "local".to_string(),
        source_kind: "local".to_string(),
        external_id: path_str.to_string(),
        file_path: Some(path_str.to_string()),
        file_mtime_secs: mtime,
        title,
        artist,
        album,
        album_artist: None,
        track_number,
        disc_number,
        year,
        genre,
        duration_secs: Some(props.duration().as_secs() as u32),
        codec,
        bitrate_kbps: props.audio_bitrate(),
        sample_rate_hz: props.sample_rate(),
        bit_depth: props.bit_depth(),
        artwork_key,
        play_count: 0,
        date_added_secs: now_secs,
        last_played_secs: None,
    })
}
