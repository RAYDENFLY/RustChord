pub mod migrations;
pub mod models;
pub mod repo;

pub use migrations::CURRENT_SCHEMA_VERSION;
pub use models::{
    AlbumSummary, ArtistSummary, DownloadedTrackRecord, PlaybackSessionState, PlaylistRecord,
    ScrobbleOutboxItem, StoredTrack, TrackSort,
};
pub use repo::LibraryDatabase;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("storage lock poisoned")]
    LockPoisoned,
}
