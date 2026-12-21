# Stage 6 Implementation Report

| Integration | Status | Notes |
| --- | --- | --- |
| Addon Protocol & `jepa` (manifest/search/stream) | **PASS** | Live HTTP 200 verified + 8 `addon_integration` tests passed |
| Addon `juanjob` & `confih` | **BLOCKED** | HTTP 401 (`WWW-Authenticate: BitChord`); official `ADDON_AUTH_URL` not published in open-source repos |
| Last.fm scrobbling & outbox | **PASS** | `lastfm_api_sig_and_secret_redaction` & mock HTTP `lastfm_and_listenbrainz_scrobble_and_outbox_flush` passed |
| ListenBrainz scrobbling & outbox | **PASS** | Mock HTTP `submit_playing_now` & `flush_outbox` passed |
| Discord Rich Presence IPC | **PARTIAL** | Named-pipe IPC implemented & disabled/closed paths tested; live Discord desktop client not running in test env |
| Listen Together | **PARTIAL** | URL validation & session state implemented; live WebSocket backend URL not configured |
| YouTube Music PoToken / WebView2 / SABR | **BLOCKED** | Deferred; direct progressive streams supported, PoToken/SABR return explicit errors |
