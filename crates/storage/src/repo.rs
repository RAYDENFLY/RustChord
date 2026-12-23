use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::StorageError;
use crate::migrations::run_migrations;
use crate::models::{
    AlbumSummary, ArtistSummary, DownloadedTrackRecord, PlaybackSessionState, PlaylistRecord,
    ScrobbleOutboxItem, StoredTrack, TrackSort,
};

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Clone)]
pub struct LibraryDatabase {
    conn: Arc<Mutex<Connection>>,
}

impl LibraryDatabase {
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        run_migrations(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        run_migrations(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>, StorageError> {
        self.conn.lock().map_err(|_| StorageError::LockPoisoned)
    }

    pub fn add_library_folder(&self, path: &str) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT OR IGNORE INTO library_folders(path, added_at_secs) VALUES (?1, ?2)",
            params![path, now_secs()],
        )?;
        Ok(())
    }

    pub fn remove_library_folder(&self, path: &str) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute("DELETE FROM library_folders WHERE path = ?1", params![path])?;
        Ok(())
    }

    pub fn list_library_folders(&self) -> Result<Vec<String>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare("SELECT path FROM library_folders ORDER BY path ASC")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn upsert_track(&self, t: &StoredTrack) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO tracks (
                track_key, source_id, source_kind, external_id, file_path, file_mtime_secs,
                title, artist, album, album_artist, track_number, disc_number, year, genre,
                duration_secs, codec, bitrate_kbps, sample_rate_hz, bit_depth, artwork_key,
                play_count, date_added_secs, last_played_secs
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6,
                ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                ?15, ?16, ?17, ?18, ?19, ?20,
                ?21, ?22, ?23
             )
             ON CONFLICT(track_key) DO UPDATE SET
                file_path = COALESCE(excluded.file_path, tracks.file_path),
                file_mtime_secs = COALESCE(excluded.file_mtime_secs, tracks.file_mtime_secs),
                title = excluded.title,
                artist = excluded.artist,
                album = excluded.album,
                album_artist = COALESCE(excluded.album_artist, tracks.album_artist),
                track_number = COALESCE(excluded.track_number, tracks.track_number),
                disc_number = COALESCE(excluded.disc_number, tracks.disc_number),
                year = COALESCE(excluded.year, tracks.year),
                genre = COALESCE(excluded.genre, tracks.genre),
                duration_secs = COALESCE(excluded.duration_secs, tracks.duration_secs),
                codec = COALESCE(excluded.codec, tracks.codec),
                bitrate_kbps = COALESCE(excluded.bitrate_kbps, tracks.bitrate_kbps),
                sample_rate_hz = COALESCE(excluded.sample_rate_hz, tracks.sample_rate_hz),
                bit_depth = COALESCE(excluded.bit_depth, tracks.bit_depth),
                artwork_key = COALESCE(excluded.artwork_key, tracks.artwork_key)",
            params![
                t.track_key,
                t.source_id,
                t.source_kind,
                t.external_id,
                t.file_path,
                t.file_mtime_secs,
                t.title,
                t.artist,
                t.album,
                t.album_artist,
                t.track_number,
                t.disc_number,
                t.year,
                t.genre,
                t.duration_secs,
                t.codec,
                t.bitrate_kbps,
                t.sample_rate_hz,
                t.bit_depth.map(i64::from),
                t.artwork_key,
                t.play_count,
                t.date_added_secs,
                t.last_played_secs,
            ],
        )?;
        Ok(())
    }

    pub fn get_track_by_key(&self, track_key: &str) -> Result<Option<StoredTrack>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare("SELECT * FROM tracks WHERE track_key = ?1")?;
        stmt.query_row(params![track_key], map_track)
            .optional()
            .map_err(Into::into)
    }

    pub fn get_local_mtime(&self, file_path: &str) -> Result<Option<i64>, StorageError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT file_mtime_secs FROM tracks WHERE file_path = ?1",
            params![file_path],
            |r| r.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn remove_missing_local_files_under(
        &self,
        folder_prefix: &str,
        present_paths: &std::collections::HashSet<String>,
    ) -> Result<usize, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, file_path FROM tracks WHERE source_kind = 'local' AND file_path IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        let mut to_delete = Vec::new();
        for row in rows {
            let (id, p) = row?;
            if p.starts_with(folder_prefix) && !present_paths.contains(&p) {
                to_delete.push(id);
            }
        }
        drop(stmt);
        let count = to_delete.len();
        for id in to_delete {
            conn.execute("DELETE FROM tracks WHERE id = ?1", params![id])?;
        }
        Ok(count)
    }

    pub fn count_tracks(&self) -> Result<usize, StorageError> {
        let conn = self.lock()?;
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))?;
        Ok(n.max(0) as usize)
    }

    pub fn query_tracks(
        &self,
        filter: &str,
        sort: TrackSort,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<StoredTrack>, StorageError> {
        let conn = self.lock()?;
        let order = match sort {
            TrackSort::TitleAsc => "title COLLATE NOCASE ASC",
            TrackSort::ArtistAsc => {
                "artist COLLATE NOCASE ASC, album COLLATE NOCASE ASC, track_number ASC"
            }
            TrackSort::AlbumAsc => "album COLLATE NOCASE ASC, disc_number ASC, track_number ASC",
            TrackSort::DurationDesc => "COALESCE(duration_secs, 0) DESC",
            TrackSort::DateAddedDesc => "date_added_secs DESC",
            TrackSort::PlayCountDesc => "play_count DESC, last_played_secs DESC",
        };
        let trimmed = filter.trim();
        let sql = if trimmed.is_empty() {
            format!("SELECT * FROM tracks ORDER BY {order} LIMIT ?1 OFFSET ?2")
        } else {
            format!(
                "SELECT * FROM tracks
                 WHERE title LIKE ?1 OR artist LIKE ?1 OR album LIKE ?1
                 ORDER BY {order} LIMIT ?2 OFFSET ?3"
            )
        };
        let mut stmt = conn.prepare(&sql)?;
        let mut out = Vec::new();
        if trimmed.is_empty() {
            let rows = stmt.query_map(params![limit as i64, offset as i64], map_track)?;
            for r in rows {
                out.push(r?);
            }
        } else {
            let pattern = format!("%{trimmed}%");
            let rows = stmt.query_map(params![pattern, limit as i64, offset as i64], map_track)?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    pub fn query_recently_played(&self, limit: usize) -> Result<Vec<StoredTrack>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT * FROM tracks WHERE last_played_secs IS NOT NULL
             ORDER BY last_played_secs DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], map_track)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn query_albums(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<AlbumSummary>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT album, MIN(COALESCE(album_artist, artist)) AS artist, MAX(year) AS yr,
                    COUNT(*) AS cnt, SUM(COALESCE(duration_secs, 0)) AS dur,
                    MAX(artwork_key) AS art
             FROM tracks
             WHERE TRIM(album) != ''
             GROUP BY album
             ORDER BY album COLLATE NOCASE ASC
             LIMIT ?1 OFFSET ?2",
        )?;
        let rows = stmt.query_map(params![limit as i64, offset as i64], |r| {
            Ok(AlbumSummary {
                title: r.get(0)?,
                artist: r.get(1)?,
                year: r.get::<_, Option<u32>>(2)?,
                track_count: r.get::<_, u32>(3)?,
                total_duration_secs: r.get::<_, u32>(4)?,
                artwork_key: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn query_artists(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<ArtistSummary>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT artist, COUNT(DISTINCT album) AS albums, COUNT(*) AS tracks
             FROM tracks
             WHERE TRIM(artist) != ''
             GROUP BY artist
             ORDER BY artist COLLATE NOCASE ASC
             LIMIT ?1 OFFSET ?2",
        )?;
        let rows = stmt.query_map(params![limit as i64, offset as i64], |r| {
            Ok(ArtistSummary {
                name: r.get(0)?,
                album_count: r.get(1)?,
                track_count: r.get(2)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn toggle_favorite(&self, track_key: &str) -> Result<bool, StorageError> {
        let conn = self.lock()?;
        let exists: bool = conn
            .query_row(
                "SELECT 1 FROM favorites WHERE track_key = ?1",
                params![track_key],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if exists {
            conn.execute(
                "DELETE FROM favorites WHERE track_key = ?1",
                params![track_key],
            )?;
            Ok(false)
        } else {
            conn.execute(
                "INSERT INTO favorites(track_key, added_at_secs) VALUES (?1, ?2)",
                params![track_key, now_secs()],
            )?;
            Ok(true)
        }
    }

    pub fn is_favorite(&self, track_key: &str) -> Result<bool, StorageError> {
        let conn = self.lock()?;
        Ok(conn
            .query_row(
                "SELECT 1 FROM favorites WHERE track_key = ?1",
                params![track_key],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false))
    }

    pub fn query_favorites(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<StoredTrack>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT t.* FROM tracks t
             INNER JOIN favorites f ON f.track_key = t.track_key
             ORDER BY f.added_at_secs DESC
             LIMIT ?1 OFFSET ?2",
        )?;
        let rows = stmt.query_map(params![limit as i64, offset as i64], map_track)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn record_play(&self, track_key: &str, played_at_secs: i64) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE tracks SET play_count = play_count + 1, last_played_secs = ?2 WHERE track_key = ?1",
            params![track_key, played_at_secs],
        )?;
        conn.execute(
            "INSERT INTO listening_history(track_key, played_at_secs) VALUES (?1, ?2)",
            params![track_key, played_at_secs],
        )?;
        Ok(())
    }

    pub fn create_playlist(&self, name: &str) -> Result<i64, StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO playlists(name, created_at_secs) VALUES (?1, ?2)",
            params![name.trim(), now_secs()],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn rename_playlist(&self, playlist_id: i64, new_name: &str) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE playlists SET name = ?2 WHERE id = ?1",
            params![playlist_id, new_name.trim()],
        )?;
        Ok(())
    }

    pub fn delete_playlist(&self, playlist_id: i64) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute("DELETE FROM playlists WHERE id = ?1", params![playlist_id])?;
        Ok(())
    }

    pub fn list_playlists(&self) -> Result<Vec<PlaylistRecord>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT p.id, p.name, COUNT(pt.track_key) AS cnt, p.created_at_secs
             FROM playlists p
             LEFT JOIN playlist_tracks pt ON pt.playlist_id = p.id
             GROUP BY p.id
             ORDER BY p.created_at_secs DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(PlaylistRecord {
                id: r.get(0)?,
                name: r.get(1)?,
                track_count: r.get(2)?,
                created_at_secs: r.get(3)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn add_track_to_playlist(
        &self,
        playlist_id: i64,
        track_key: &str,
    ) -> Result<(), StorageError> {
        let conn = self.lock()?;
        let next_pos: i64 = conn.query_row(
            "SELECT COALESCE(MAX(position) + 1, 0) FROM playlist_tracks WHERE playlist_id = ?1",
            params![playlist_id],
            |r| r.get(0),
        )?;
        conn.execute(
            "INSERT INTO playlist_tracks(playlist_id, position, track_key) VALUES (?1, ?2, ?3)",
            params![playlist_id, next_pos, track_key],
        )?;
        Ok(())
    }

    pub fn remove_track_from_playlist(
        &self,
        playlist_id: i64,
        position: i64,
    ) -> Result<(), StorageError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM playlist_tracks WHERE playlist_id = ?1 AND position = ?2",
            params![playlist_id, position],
        )?;
        tx.execute(
            "UPDATE playlist_tracks SET position = position - 1 WHERE playlist_id = ?1 AND position > ?2",
            params![playlist_id, position],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn duplicate_playlist(
        &self,
        playlist_id: i64,
        new_name: &str,
    ) -> Result<i64, StorageError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO playlists(name, created_at_secs) VALUES (?1, ?2)",
            params![new_name.trim(), now_secs()],
        )?;
        let new_id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO playlist_tracks(playlist_id, position, track_key)
             SELECT ?1, position, track_key FROM playlist_tracks WHERE playlist_id = ?2 ORDER BY position ASC",
            params![new_id, playlist_id],
        )?;
        tx.commit()?;
        Ok(new_id)
    }

    pub fn get_playlist_tracks(&self, playlist_id: i64) -> Result<Vec<StoredTrack>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT t.* FROM tracks t
             INNER JOIN playlist_tracks pt ON pt.track_key = t.track_key
             WHERE pt.playlist_id = ?1
             ORDER BY pt.position ASC",
        )?;
        let rows = stmt.query_map(params![playlist_id], map_track)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_scrobble(
        &self,
        provider: &str,
        track_key: &str,
        title: &str,
        artist: &str,
        album: &str,
        duration_secs: Option<u32>,
        played_at_secs: i64,
    ) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT OR IGNORE INTO scrobble_outbox
             (provider, track_key, title, artist, album, duration_secs, played_at_secs, attempts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0)",
            params![
                provider,
                track_key,
                title,
                artist,
                album,
                duration_secs,
                played_at_secs
            ],
        )?;
        Ok(())
    }

    pub fn pending_scrobbles(
        &self,
        provider: &str,
        limit: usize,
    ) -> Result<Vec<ScrobbleOutboxItem>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, provider, track_key, title, artist, album, duration_secs, played_at_secs, attempts
             FROM scrobble_outbox
             WHERE provider = ?1 AND attempts < 10
             ORDER BY played_at_secs ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![provider, limit as i64], |r| {
            Ok(ScrobbleOutboxItem {
                id: r.get(0)?,
                provider: r.get(1)?,
                track_key: r.get(2)?,
                title: r.get(3)?,
                artist: r.get(4)?,
                album: r.get(5)?,
                duration_secs: r.get(6)?,
                played_at_secs: r.get(7)?,
                attempts: r.get(8)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn mark_scrobble_sent(&self, id: i64) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute("DELETE FROM scrobble_outbox WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn increment_scrobble_attempt(&self, id: i64) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE scrobble_outbox SET attempts = attempts + 1 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn record_search(&self, query: &str) -> Result<(), StorageError> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(());
        }
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO search_history(query, searched_at_secs) VALUES (?1, ?2)
             ON CONFLICT(query) DO UPDATE SET searched_at_secs = excluded.searched_at_secs",
            params![q, now_secs()],
        )?;
        Ok(())
    }

    pub fn list_search_history(&self, limit: usize) -> Result<Vec<String>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("SELECT query FROM search_history ORDER BY searched_at_secs DESC LIMIT ?1")?;
        let rows = stmt.query_map(params![limit as i64], |r| r.get(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn clear_search_history(&self) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute("DELETE FROM search_history", [])?;
        Ok(())
    }

    pub fn delete_search_query(&self, query: &str) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "DELETE FROM search_history WHERE query = ?1",
            params![query],
        )?;
        Ok(())
    }

    pub fn record_search_played(
        &self,
        track_key: &str,
        track_json: &str,
    ) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO search_played_tracks(track_key, track_json, played_at_secs) VALUES (?1, ?2, ?3)
             ON CONFLICT(track_key) DO UPDATE SET track_json = excluded.track_json, played_at_secs = excluded.played_at_secs",
            params![track_key, track_json, now_secs()],
        )?;
        conn.execute(
            "DELETE FROM search_played_tracks WHERE track_key NOT IN (
                SELECT track_key FROM search_played_tracks ORDER BY played_at_secs DESC LIMIT 20
            )",
            [],
        )?;
        Ok(())
    }

    pub fn list_search_played(&self, limit: usize) -> Result<Vec<String>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT track_json FROM search_played_tracks ORDER BY played_at_secs DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |r| r.get(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn save_playback_session(
        &self,
        session: &PlaybackSessionState,
    ) -> Result<(), StorageError> {
        let json = serde_json::to_string(session)?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO playback_session(id, session_json, updated_at_secs) VALUES (1, ?1, ?2)
             ON CONFLICT(id) DO UPDATE SET session_json = excluded.session_json, updated_at_secs = excluded.updated_at_secs",
            params![json, session.updated_at_secs],
        )?;
        Ok(())
    }

    pub fn load_playback_session(&self) -> Result<Option<PlaybackSessionState>, StorageError> {
        let conn = self.lock()?;
        let raw: Option<String> = conn
            .query_row(
                "SELECT session_json FROM playback_session WHERE id = 1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        raw.map(|s| serde_json::from_str(&s).map_err(StorageError::from))
            .transpose()
    }

    // ---------------------------------------------------------------------
    // Play History (all sources: YouTube Music, Addons, Local)
    // ---------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn record_play_history(
        &self,
        track_key: &str,
        track_id: &str,
        title: &str,
        artist: &str,
        album: &str,
        duration_secs: Option<u32>,
        artwork_url: Option<&str>,
        source_kind: &str,
        track_json: &str,
    ) -> Result<(), StorageError> {
        let now = now_secs();
        let conn = self.lock()?;
        // If same track was played within 30 minutes (1800s), update its timestamp instead of duplicating.
        let recent_id: Option<i64> = conn
            .query_row(
                "SELECT id FROM play_history_entries
                 WHERE (track_key = ?1 OR (track_id != '' AND track_id = ?2))
                   AND played_at_secs >= ?3
                 ORDER BY played_at_secs DESC LIMIT 1",
                params![track_key, track_id, now - 1800],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = recent_id {
            conn.execute(
                "UPDATE play_history_entries SET played_at_secs = ?1, track_json = ?2 WHERE id = ?3",
                params![now, track_json, id],
            )?;
        } else {
            conn.execute(
                "INSERT INTO play_history_entries
                    (track_key, track_id, title, artist, album, duration_secs, artwork_url, source_kind, track_json, played_at_secs)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    track_key,
                    track_id,
                    title,
                    artist,
                    album,
                    duration_secs.map(i64::from),
                    artwork_url,
                    source_kind,
                    track_json,
                    now
                ],
            )?;
        }
        Ok(())
    }

    pub fn list_play_history(&self, limit: usize) -> Result<Vec<(i64, String, i64)>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, track_json, played_at_secs FROM play_history_entries
             ORDER BY played_at_secs DESC, id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn delete_play_history_item(&self, id: i64) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "DELETE FROM play_history_entries WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn clear_play_history(&self) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute("DELETE FROM play_history_entries", [])?;
        Ok(())
    }

    // ---------------------------------------------------------------------
    // Local Liked Tracks ("Lagu yang Disukai")
    // ---------------------------------------------------------------------

    pub fn toggle_liked_track(
        &self,
        track_key: &str,
        track_id: &str,
        track_json: &str,
    ) -> Result<bool, StorageError> {
        let conn = self.lock()?;
        let existing: Option<String> = conn
            .query_row(
                "SELECT track_key FROM liked_tracks
                 WHERE track_key = ?1 OR (track_id != '' AND track_id = ?2)
                 LIMIT 1",
                params![track_key, track_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(key) = existing {
            conn.execute(
                "DELETE FROM liked_tracks WHERE track_key = ?1",
                params![key],
            )?;
            Ok(false)
        } else {
            conn.execute(
                "INSERT INTO liked_tracks(track_key, track_id, track_json, liked_at_secs)
                 VALUES (?1, ?2, ?3, ?4)",
                params![track_key, track_id, track_json, now_secs()],
            )?;
            Ok(true)
        }
    }

    pub fn is_track_liked(&self, track_key: &str, track_id: &str) -> Result<bool, StorageError> {
        let conn = self.lock()?;
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM liked_tracks
                 WHERE track_key = ?1 OR (track_id != '' AND track_id = ?2)
                 LIMIT 1",
                params![track_key, track_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    pub fn list_liked_tracks(&self) -> Result<Vec<(String, i64)>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT track_json, liked_at_secs FROM liked_tracks ORDER BY liked_at_secs DESC",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    // ---------------------------------------------------------------------
    // User Playlists (local, source-independent)
    // ---------------------------------------------------------------------

    pub fn create_user_playlist(&self, name: &str, description: &str) -> Result<i64, StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO user_playlists(name, description, created_at_secs) VALUES (?1, ?2, ?3)",
            params![name.trim(), description.trim(), now_secs()],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn rename_user_playlist(
        &self,
        playlist_id: i64,
        new_name: &str,
    ) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE user_playlists SET name = ?1 WHERE id = ?2",
            params![new_name.trim(), playlist_id],
        )?;
        Ok(())
    }

    pub fn delete_user_playlist(&self, playlist_id: i64) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "DELETE FROM user_playlists WHERE id = ?1",
            params![playlist_id],
        )?;
        Ok(())
    }

    pub fn list_user_playlists(&self) -> Result<Vec<(i64, String, String, i64)>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT p.id, p.name, p.description, COUNT(pi.track_key) AS cnt
             FROM user_playlists p
             LEFT JOIN user_playlist_items pi ON pi.playlist_id = p.id
             GROUP BY p.id
             ORDER BY p.created_at_secs DESC, p.id DESC",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Returns `Ok(true)` if inserted, `Ok(false)` if duplicate already exists in playlist.
    pub fn add_track_to_user_playlist(
        &self,
        playlist_id: i64,
        track_key: &str,
        track_id: &str,
        track_json: &str,
    ) -> Result<bool, StorageError> {
        let conn = self.lock()?;
        let dup: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM user_playlist_items
                 WHERE playlist_id = ?1 AND (track_key = ?2 OR (track_id != '' AND track_id = ?3))
                 LIMIT 1",
                params![playlist_id, track_key, track_id],
                |r| r.get(0),
            )
            .optional()?;
        if dup.is_some() {
            return Ok(false);
        }
        let next_pos: i64 = conn.query_row(
            "SELECT COALESCE(MAX(position) + 1, 0) FROM user_playlist_items WHERE playlist_id = ?1",
            params![playlist_id],
            |r| r.get(0),
        )?;
        conn.execute(
            "INSERT INTO user_playlist_items(playlist_id, position, track_key, track_id, track_json, added_at_secs)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![playlist_id, next_pos, track_key, track_id, track_json, now_secs()],
        )?;
        Ok(true)
    }

    pub fn remove_track_from_user_playlist(
        &self,
        playlist_id: i64,
        position: i64,
    ) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "DELETE FROM user_playlist_items WHERE playlist_id = ?1 AND position = ?2",
            params![playlist_id, position],
        )?;
        // Re-compact positions sequentially
        let mut stmt = conn.prepare(
            "SELECT position FROM user_playlist_items WHERE playlist_id = ?1 ORDER BY position ASC",
        )?;
        let positions: Vec<i64> = stmt
            .query_map(params![playlist_id], |r| r.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        for (idx, old_pos) in positions.into_iter().enumerate() {
            if old_pos != idx as i64 {
                conn.execute(
                    "UPDATE user_playlist_items SET position = ?1 WHERE playlist_id = ?2 AND position = ?3",
                    params![idx as i64, playlist_id, old_pos],
                )?;
            }
        }
        Ok(())
    }

    pub fn move_user_playlist_track(
        &self,
        playlist_id: i64,
        from_pos: usize,
        to_pos: usize,
    ) -> Result<(), StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT track_key, track_id, track_json, added_at_secs
             FROM user_playlist_items WHERE playlist_id = ?1 ORDER BY position ASC",
        )?;
        let mut items: Vec<(String, String, String, i64)> = stmt
            .query_map(params![playlist_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        if from_pos >= items.len() || to_pos >= items.len() || from_pos == to_pos {
            return Ok(());
        }
        let moved = items.remove(from_pos);
        items.insert(to_pos, moved);
        conn.execute(
            "DELETE FROM user_playlist_items WHERE playlist_id = ?1",
            params![playlist_id],
        )?;
        for (idx, (tk, tid, tj, at)) in items.into_iter().enumerate() {
            conn.execute(
                "INSERT INTO user_playlist_items(playlist_id, position, track_key, track_id, track_json, added_at_secs)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![playlist_id, idx as i64, tk, tid, tj, at],
            )?;
        }
        Ok(())
    }

    pub fn get_user_playlist_tracks(
        &self,
        playlist_id: i64,
    ) -> Result<Vec<(i64, String)>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT position, track_json FROM user_playlist_items
             WHERE playlist_id = ?1 ORDER BY position ASC",
        )?;
        let rows = stmt.query_map(params![playlist_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn upsert_downloaded_track(&self, rec: &DownloadedTrackRecord) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO downloaded_tracks (
                track_key, track_id, title, artist, album, duration_secs, artwork_url,
                file_path, format_ext, codec, bitrate_kbps, file_size_bytes,
                status, error_message, track_json, downloaded_at_secs
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                ?8, ?9, ?10, ?11, ?12,
                ?13, ?14, ?15, ?16
             )
             ON CONFLICT(track_key) DO UPDATE SET
                track_id = excluded.track_id,
                title = excluded.title,
                artist = excluded.artist,
                album = excluded.album,
                duration_secs = excluded.duration_secs,
                artwork_url = COALESCE(excluded.artwork_url, downloaded_tracks.artwork_url),
                file_path = excluded.file_path,
                format_ext = excluded.format_ext,
                codec = COALESCE(excluded.codec, downloaded_tracks.codec),
                bitrate_kbps = COALESCE(excluded.bitrate_kbps, downloaded_tracks.bitrate_kbps),
                file_size_bytes = excluded.file_size_bytes,
                status = excluded.status,
                error_message = excluded.error_message,
                track_json = excluded.track_json,
                downloaded_at_secs = excluded.downloaded_at_secs",
            params![
                rec.track_key,
                rec.track_id,
                rec.title,
                rec.artist,
                rec.album,
                rec.duration_secs,
                rec.artwork_url,
                rec.file_path,
                rec.format_ext,
                rec.codec,
                rec.bitrate_kbps,
                rec.file_size_bytes as i64,
                rec.status,
                rec.error_message,
                rec.track_json,
                rec.downloaded_at_secs,
            ],
        )?;
        Ok(())
    }

    pub fn list_downloaded_tracks(&self) -> Result<Vec<DownloadedTrackRecord>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT track_key, track_id, title, artist, album, duration_secs, artwork_url,
                    file_path, format_ext, codec, bitrate_kbps, file_size_bytes,
                    status, error_message, track_json, downloaded_at_secs
             FROM downloaded_tracks
             ORDER BY downloaded_at_secs DESC",
        )?;
        let rows = stmt.query_map([], map_downloaded_track)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_downloaded_track_by_key(
        &self,
        track_key: &str,
    ) -> Result<Option<DownloadedTrackRecord>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT track_key, track_id, title, artist, album, duration_secs, artwork_url,
                    file_path, format_ext, codec, bitrate_kbps, file_size_bytes,
                    status, error_message, track_json, downloaded_at_secs
             FROM downloaded_tracks
             WHERE track_key = ?1
             LIMIT 1",
        )?;
        stmt.query_row(params![track_key], map_downloaded_track)
            .optional()
            .map_err(Into::into)
    }

    pub fn get_downloaded_track_by_id(
        &self,
        track_id: &str,
    ) -> Result<Option<DownloadedTrackRecord>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT track_key, track_id, title, artist, album, duration_secs, artwork_url,
                    file_path, format_ext, codec, bitrate_kbps, file_size_bytes,
                    status, error_message, track_json, downloaded_at_secs
             FROM downloaded_tracks
             WHERE track_id = ?1 AND status = 'completed'
             LIMIT 1",
        )?;
        stmt.query_row(params![track_id], map_downloaded_track)
            .optional()
            .map_err(Into::into)
    }

    pub fn delete_downloaded_track(&self, track_key: &str) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "DELETE FROM downloaded_tracks WHERE track_key = ?1",
            params![track_key],
        )?;
        Ok(())
    }
}

fn map_downloaded_track(r: &Row<'_>) -> rusqlite::Result<DownloadedTrackRecord> {
    Ok(DownloadedTrackRecord {
        track_key: r.get(0)?,
        track_id: r.get(1)?,
        title: r.get(2)?,
        artist: r.get(3)?,
        album: r.get(4)?,
        duration_secs: r.get(5)?,
        artwork_url: r.get(6)?,
        file_path: r.get(7)?,
        format_ext: r.get(8)?,
        codec: r.get(9)?,
        bitrate_kbps: r.get(10)?,
        file_size_bytes: r.get::<_, i64>(11)?.max(0) as u64,
        status: r.get(12)?,
        error_message: r.get(13)?,
        track_json: r.get(14)?,
        downloaded_at_secs: r.get(15)?,
    })
}

fn map_track(r: &Row<'_>) -> rusqlite::Result<StoredTrack> {
    Ok(StoredTrack {
        id: r.get("id")?,
        track_key: r.get("track_key")?,
        source_id: r.get("source_id")?,
        source_kind: r.get("source_kind")?,
        external_id: r.get("external_id")?,
        file_path: r.get("file_path")?,
        file_mtime_secs: r.get("file_mtime_secs")?,
        title: r.get("title")?,
        artist: r.get("artist")?,
        album: r.get("album")?,
        album_artist: r.get("album_artist")?,
        track_number: r.get("track_number")?,
        disc_number: r.get("disc_number")?,
        year: r.get("year")?,
        genre: r.get("genre")?,
        duration_secs: r.get("duration_secs")?,
        codec: r.get("codec")?,
        bitrate_kbps: r.get("bitrate_kbps")?,
        sample_rate_hz: r.get("sample_rate_hz")?,
        bit_depth: r.get::<_, Option<i64>>("bit_depth")?.map(|v| v as u8),
        artwork_key: r.get("artwork_key")?,
        play_count: r.get("play_count")?,
        date_added_secs: r.get("date_added_secs")?,
        last_played_secs: r.get("last_played_secs")?,
    })
}
