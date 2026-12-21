# Stage 6 — Ecosystem Integrations Architecture

- **Last.fm (`crates/integrations/src/lastfm.rs`)**: MD5 `api_sig` signing, `track.updateNowPlaying`, `track.scrobble`, secret redaction in `Debug`, and SQLite `scrobble_outbox` offline retry queue.
- **ListenBrainz (`crates/integrations/src/listenbrainz.rs`)**: `POST /1/submit-listens` (`playing_now` & `single`) with `Authorization: Token` header and `scrobble_outbox` retry.
- **Discord Rich Presence (`crates/integrations/src/discord.rs`)**: Native Windows named pipe IPC (`\\?\pipe\discord-ipc-0..9`) sending `HANDSHAKE` and `SET_ACTIVITY` frames with privacy toggle and graceful `Disconnected` handling when Discord is closed.
- **Listen Together (`crates/integrations/src/listen_together.rs`)**: URL validator matching `upstream/BitChord/.../ListenTogether.kt` (`validate_listen_together_url`) and session state model; live sync server requires an operator-configured WebSocket backend.
- **Addon Auth (`crates/streaming/src/addon/auth.rs`)**: Windows DPAPI encrypted credential store (`addon_auth.dpapi`), 64-entry proof cache bound, and `BITCHORD_ADDON_AUTH_URL` support.
