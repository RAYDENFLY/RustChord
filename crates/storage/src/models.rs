use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrackSort {
    #[default]
    TitleAsc,
    ArtistAsc,
    AlbumAsc,
    DurationDesc,
    DateAddedDesc,
    PlayCountDesc,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredTrack {
    pub id: i64,
    pub track_key: String,
    pub source_id: String,
    pub source_kind: String,
    pub external_id: String,
    pub file_path: Option<String>,
    pub file_mtime_secs: Option<i64>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub year: Option<u32>,
    pub genre: Option<String>,
    pub duration_secs: Option<u32>,
    pub codec: Option<String>,
    pub bitrate_kbps: Option<u32>,
    pub sample_rate_hz: Option<u32>,
    pub bit_depth: Option<u8>,
    pub artwork_key: Option<String>,
    pub play_count: u32,
    pub date_added_secs: i64,
    pub last_played_secs: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumSummary {
    pub title: String,
    pub artist: String,
    pub year: Option<u32>,
    pub track_count: u32,
    pub total_duration_secs: u32,
    pub artwork_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistSummary {
    pub name: String,
    pub album_count: u32,
    pub track_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistRecord {
    pub id: i64,
    pub name: String,
    pub track_count: u32,
    pub created_at_secs: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrobbleOutboxItem {
    pub id: i64,
    pub provider: String,
    pub track_key: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: Option<u32>,
    pub played_at_secs: i64,
    pub attempts: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaybackSessionState {
    pub track_key: Option<String>,
    pub position_secs: f64,
    pub queue_keys: Vec<String>,
    pub queue_cursor: Option<usize>,
    pub updated_at_secs: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadedTrackRecord {
    pub track_key: String,
    pub track_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: Option<u32>,
    pub artwork_url: Option<String>,
    pub file_path: String,
    pub format_ext: String,
    pub codec: Option<String>,
    pub bitrate_kbps: Option<u32>,
    pub file_size_bytes: u64,
    pub status: String,
    pub error_message: Option<String>,
    pub track_json: String,
    pub downloaded_at_secs: i64,
}
