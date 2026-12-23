use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bitchord_storage::{LibraryDatabase, StoredTrack, TrackSort};
use bitchord_streaming::{
    AudioCodec, AudioStreamMeta, MusicSource, ResolvedStream, SourceError, SourceHealth,
    SourceKind, SourceTrack, StreamRequest, StreamTarget,
};
use tokio_util::sync::CancellationToken;

/// Exposes local SQLite-indexed tracks through the unified `MusicSource` trait.
pub struct LocalLibrarySource {
    db: LibraryDatabase,
}

impl LocalLibrarySource {
    pub fn new(db: LibraryDatabase) -> Self {
        Self { db }
    }

    pub fn stored_to_source_track(t: &StoredTrack) -> SourceTrack {
        SourceTrack {
            source_id: t.source_id.clone(),
            source_kind: SourceKind::Local,
            track_id: t.external_id.clone(),
            track_key: t.track_key.clone(),
            title: t.title.clone(),
            artist: t.artist.clone(),
            album: t.album.clone(),
            duration_secs: t.duration_secs,
            artwork_url: t.artwork_key.clone(),
            format_hint: t.codec.clone(),
            quality_hint: t.bit_depth.map(|b| format!("{b}-bit")),
            provider: Some("Local Library".to_string()),
            is_atmos: false,
            is_hi_res: t.sample_rate_hz.is_some_and(|r| r > 48_000),
            fallback_stream_url: None,
            artist_id: None,
        }
    }
}

#[async_trait]
impl MusicSource for LocalLibrarySource {
    fn id(&self) -> &str {
        "local"
    }

    fn display_name(&self) -> &str {
        "Local Music Library"
    }

    fn kind(&self) -> SourceKind {
        SourceKind::Local
    }

    fn health(&self) -> SourceHealth {
        SourceHealth::Healthy
    }

    async fn search(
        &self,
        query: &str,
        _request: &StreamRequest,
        cancel: CancellationToken,
    ) -> Result<Vec<SourceTrack>, SourceError> {
        if cancel.is_cancelled() {
            return Err(SourceError::Cancelled);
        }
        let rows = self
            .db
            .query_tracks(query, TrackSort::TitleAsc, 50, 0)
            .map_err(|e| SourceError::MalformedResponse(e.to_string()))?;
        Ok(rows.iter().map(Self::stored_to_source_track).collect())
    }

    async fn track_details(
        &self,
        track_id: &str,
        cancel: CancellationToken,
    ) -> Result<SourceTrack, SourceError> {
        if cancel.is_cancelled() {
            return Err(SourceError::Cancelled);
        }
        let stored = self
            .db
            .get_track_by_key(track_id)
            .map_err(|e| SourceError::MalformedResponse(e.to_string()))?
            .ok_or(SourceError::NotFound)?;
        Ok(Self::stored_to_source_track(&stored))
    }

    async fn resolve_stream(
        &self,
        track: &SourceTrack,
        _request: &StreamRequest,
        cancel: CancellationToken,
    ) -> Result<ResolvedStream, SourceError> {
        if cancel.is_cancelled() {
            return Err(SourceError::Cancelled);
        }
        let stored = self
            .db
            .get_track_by_key(&track.track_key)
            .map_err(|e| SourceError::MalformedResponse(e.to_string()))?
            .ok_or(SourceError::NotFound)?;
        let path_str = stored.file_path.ok_or(SourceError::NotFound)?;
        let path = PathBuf::from(&path_str);
        if !path.exists() {
            return Err(SourceError::NotFound);
        }
        let codec = match stored.codec.as_deref() {
            Some("flac") => AudioCodec::Flac,
            Some("wav") => AudioCodec::Wav,
            Some("mp3") => AudioCodec::Mp3,
            Some("m4a") | Some("aac") => AudioCodec::Aac,
            Some("ogg") => AudioCodec::Vorbis,
            _ => AudioCodec::Unknown,
        };
        Ok(ResolvedStream {
            source_id: "local".to_string(),
            source_kind: SourceKind::Local,
            track_key: track.track_key.clone(),
            target: StreamTarget::LocalPath(path),
            headers: BTreeMap::new(),
            metadata: AudioStreamMeta {
                codec,
                bitrate_kbps: stored.bitrate_kbps,
                sample_rate_hz: stored.sample_rate_hz,
                bit_depth: stored.bit_depth,
                duration_secs: stored.duration_secs.map(f64::from),
                seekable: true,
                ..Default::default()
            },
            resolved_at: Instant::now(),
            ttl: Duration::from_secs(24 * 3600),
        })
    }
}
