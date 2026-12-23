use rusqlite::Connection;

use crate::StorageError;

pub const CURRENT_SCHEMA_VERSION: i32 = 1;

pub fn run_migrations(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;
         PRAGMA synchronous = NORMAL;",
    )?;

    let version: i32 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version < 1 {
        conn.execute_batch(
            "BEGIN IMMEDIATE;
            CREATE TABLE IF NOT EXISTS library_folders (
                path TEXT PRIMARY KEY,
                added_at_secs INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS tracks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                track_key TEXT NOT NULL UNIQUE,
                source_id TEXT NOT NULL,
                source_kind TEXT NOT NULL,
                external_id TEXT NOT NULL,
                file_path TEXT UNIQUE,
                file_mtime_secs INTEGER,
                title TEXT NOT NULL,
                artist TEXT NOT NULL,
                album TEXT NOT NULL,
                album_artist TEXT,
                track_number INTEGER,
                disc_number INTEGER,
                year INTEGER,
                genre TEXT,
                duration_secs INTEGER,
                codec TEXT,
                bitrate_kbps INTEGER,
                sample_rate_hz INTEGER,
                bit_depth INTEGER,
                artwork_key TEXT,
                play_count INTEGER NOT NULL DEFAULT 0,
                date_added_secs INTEGER NOT NULL,
                last_played_secs INTEGER
            );
            CREATE INDEX IF NOT EXISTS idx_tracks_title ON tracks(title);
            CREATE INDEX IF NOT EXISTS idx_tracks_artist ON tracks(artist);
            CREATE INDEX IF NOT EXISTS idx_tracks_album ON tracks(album);
            CREATE INDEX IF NOT EXISTS idx_tracks_added ON tracks(date_added_secs DESC);
            CREATE INDEX IF NOT EXISTS idx_tracks_source ON tracks(source_kind, source_id);

            CREATE TABLE IF NOT EXISTS favorites (
                track_key TEXT PRIMARY KEY,
                added_at_secs INTEGER NOT NULL,
                FOREIGN KEY(track_key) REFERENCES tracks(track_key) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS playlists (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                created_at_secs INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS playlist_tracks (
                playlist_id INTEGER NOT NULL,
                position INTEGER NOT NULL,
                track_key TEXT NOT NULL,
                PRIMARY KEY (playlist_id, position),
                FOREIGN KEY(playlist_id) REFERENCES playlists(id) ON DELETE CASCADE,
                FOREIGN KEY(track_key) REFERENCES tracks(track_key) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_playlist_tracks_pid ON playlist_tracks(playlist_id, position);

            CREATE TABLE IF NOT EXISTS listening_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                track_key TEXT NOT NULL,
                played_at_secs INTEGER NOT NULL,
                FOREIGN KEY(track_key) REFERENCES tracks(track_key) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_history_played ON listening_history(played_at_secs DESC);

            CREATE TABLE IF NOT EXISTS scrobble_outbox (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                provider TEXT NOT NULL,
                track_key TEXT NOT NULL,
                title TEXT NOT NULL,
                artist TEXT NOT NULL,
                album TEXT NOT NULL,
                duration_secs INTEGER,
                played_at_secs INTEGER NOT NULL,
                attempts INTEGER NOT NULL DEFAULT 0,
                UNIQUE(provider, track_key, played_at_secs)
            );

            CREATE TABLE IF NOT EXISTS search_history (
                query TEXT PRIMARY KEY,
                searched_at_secs INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS search_played_tracks (
                track_key TEXT PRIMARY KEY,
                track_json TEXT NOT NULL,
                played_at_secs INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS playback_session (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                session_json TEXT NOT NULL,
                updated_at_secs INTEGER NOT NULL
            );

            PRAGMA user_version = 1;
            COMMIT;",
        )?;
    }

    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS search_played_tracks (
            track_key TEXT PRIMARY KEY,
            track_json TEXT NOT NULL,
            played_at_secs INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS play_history_entries (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            track_key TEXT NOT NULL,
            track_id TEXT NOT NULL,
            title TEXT NOT NULL,
            artist TEXT NOT NULL,
            album TEXT NOT NULL,
            duration_secs INTEGER,
            artwork_url TEXT,
            source_kind TEXT NOT NULL,
            track_json TEXT NOT NULL,
            played_at_secs INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_play_history_entries_at
            ON play_history_entries(played_at_secs DESC);
        CREATE INDEX IF NOT EXISTS idx_play_history_entries_key
            ON play_history_entries(track_key, played_at_secs DESC);

        CREATE TABLE IF NOT EXISTS liked_tracks (
            track_key TEXT PRIMARY KEY,
            track_id TEXT NOT NULL,
            track_json TEXT NOT NULL,
            liked_at_secs INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_liked_tracks_at ON liked_tracks(liked_at_secs DESC);
        CREATE INDEX IF NOT EXISTS idx_liked_tracks_tid ON liked_tracks(track_id);

        CREATE TABLE IF NOT EXISTS user_playlists (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            created_at_secs INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS user_playlist_items (
            playlist_id INTEGER NOT NULL,
            position INTEGER NOT NULL,
            track_key TEXT NOT NULL,
            track_id TEXT NOT NULL,
            track_json TEXT NOT NULL,
            added_at_secs INTEGER NOT NULL,
            PRIMARY KEY (playlist_id, position),
            FOREIGN KEY(playlist_id) REFERENCES user_playlists(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_user_playlist_items_pid
            ON user_playlist_items(playlist_id, position);

        CREATE TABLE IF NOT EXISTS downloaded_tracks (
            track_key TEXT PRIMARY KEY,
            track_id TEXT NOT NULL,
            title TEXT NOT NULL,
            artist TEXT NOT NULL,
            album TEXT NOT NULL,
            duration_secs INTEGER,
            artwork_url TEXT,
            file_path TEXT NOT NULL,
            format_ext TEXT NOT NULL,
            codec TEXT,
            bitrate_kbps INTEGER,
            file_size_bytes INTEGER NOT NULL DEFAULT 0,
            status TEXT NOT NULL DEFAULT 'completed',
            error_message TEXT,
            track_json TEXT NOT NULL,
            downloaded_at_secs INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_downloaded_tracks_at
            ON downloaded_tracks(downloaded_at_secs DESC);
        CREATE INDEX IF NOT EXISTS idx_downloaded_tracks_tid
            ON downloaded_tracks(track_id);",
    )?;

    Ok(())
}
