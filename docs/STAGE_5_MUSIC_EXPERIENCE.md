# Stage 5 — Complete Music Experience Architecture

## 1. SQLite Persistence (`crates/storage`)

- Backed by Windows `winsqlite3.dll` via `rusqlite` (`PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;`) with versioned migrations (`PRAGMA user_version = 1`).
- Tables: `library_folders`, `tracks`, `favorites`, `playlists`, `playlist_tracks`, `listening_history`, `scrobble_outbox`, `search_history`, `playback_session`.
- All track/album/artist queries use SQL `LIMIT` / `OFFSET` pagination so large libraries do not load into RAM.

## 2. Local Library Scanner, Artwork, Lyrics & Playlists (`crates/library`)

- **Scanner (`scanner.rs`)**: Uses `walkdir` + `lofty` to recursively scan explicitly user-selected folders (`.flac`, `.wav`, `.mp3`, `.m4a`, `.aac`, `.ogg`), with `mtime` incremental skip, missing-file cleanup, cancellation (`CancellationToken`), and embedded artwork extraction.
- **MusicSource (`source.rs`)**: `LocalLibrarySource` exposes local SQLite tracks through `SourceResolver`.
- **ArtworkCache (`artwork.rs`)**: Bounded 64-entry in-memory LRU + 512-file disk cache (`%APPDATA%\BitChord\cache\artwork`).
- **Lyrics (`lyrics.rs`)**: Parses LRC, Enhanced LRC (`<mm:ss.xx>`), TTML (`<p begin="...">`), and plain text fallback, with `active_line_index(position_secs)` and clickable seek in `SidePanel.slint`.
- **Playlists (`playlist.rs`)**: SQLite playlist CRUD + `.m3u` / `.m3u8` import/export.
- **Mini-Player (`MiniPlayerWindow.slint`)**: Shares the single `PlaybackController` instance with always-on-top pin and main-window restore.
