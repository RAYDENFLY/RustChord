# YouTube Music Real-World Test Report
## Google Authentication, Session Management & Stream Resolution

**Date:** 2026-12-21  
**Workspace:** `D:/bitcord-rs`  
**Upstream Reference:** `upstream/BitChord` (`YtMusicLoginScreen.kt`, `WebSession.kt`, `AuthStore.kt`, `PoTokenWebView.kt`, `PoTokenPage.kt`, `InnerTubeXResolver.kt`, `PlayerClient.kt`)

---

## 1. Component Status Summary

| Component | Status | Evidence & Notes |
|---|---|---|
| **Login UI (Settings + Win32 WebView2 Window)** | **PARTIAL** | Slint Settings controls (`Connect Account`, `Channel`, `Validate`, `Disconnect`) and on-demand Win32 `webview2-com 0.39.1` window compiled & linked cleanly; interactive human sign-in not executed in automated session. |
| **Google Authentication (`accounts.google.com`)** | **NOT TESTED** | Official `GOOGLE_YTM_LOGIN_URL` + isolated `%LOCALAPPDATA%\BitChord\WebView2Auth` profile implemented without credential capture or UA spoofing; requires interactive user credentials / 2FA / passkey. |
| **Session Capture (`YTCFG_PROBE_JS` + cookies)** | **PASS** (unit) / **NOT TESTED** (live) | `parse_ytcfg_probe_json` verified for Personal (`DATASYNC_ID` normalization) and Brand (`DELEGATED_SESSION_ID`) accounts, `SAPISID` validation, and `LOGGED_IN=false` rejection. |
| **Secure Persistence (Windows DPAPI)** | **PASS** | `YoutubeSessionStore` verified with `CryptProtectData` / `CryptUnprotectData` (`%APPDATA%\BitChord\youtube_session.dpapi`), plaintext absence on disk, `Debug` redaction, and `clear()`. |
| **Innertube Search (`WEB_REMIX`)** | **PASS** (unauthenticated live) / **NOT TESTED** (authenticated) | Live probe returned `visitor_data_ok=true` and `search_songs=ok(tracks=20, cont=true)` for `"Daft Punk Get Lucky"`. Offline mocked tests cover songs, albums, artists, playlists, suggestions, and errors (`401`/`429`/`5xx`). |
| **Browse & Continuations** | **PASS** (unauthenticated live) / **NOT TESTED** (authenticated) | Live probe returned `browse_home=ok(shelves=2, cont=true)` and `browse_home_cont=ok(shelves=3)`. |
| **Player API** | **PASS** (unauthenticated live) | Live `PlayerApiClient` resolved `4D7u5KF7SP8` (`"Get Lucky (feat. Pharrell Williams and Nile Rodgers)"`) via `VISIONOS` / `WEB_REMIX` player response parsing. |
| **PoToken (`PoTokenProvider` / `WebView2PoTokenProvider`)** | **PARTIAL** | `PoTokenCache` TTL + redaction verified in offline tests; on-demand hidden `WebView2PoTokenProvider` (`jnn/v1/Create` -> WebView2 BotGuard -> `jnn/v1/GenerateIT`) compiled cleanly, not invoked live (live `4D7u5KF7SP8` resolved without requiring PoToken). |
| **BotGuard** | **PARTIAL** | Implemented on-demand hidden WebView2 runner; not exercised live against `jnn-pa` / `youtube.com/api/jnn/v1`. |
| **Stream Resolution (`YouTubeStreamResolver`)** | **PASS** (live progressive Opus) / **BLOCKED** (SABR) | Live resolution succeeded for `4D7u5KF7SP8`: `mime=Some("audio/webm")`, `codec=Opus`, `bitrate=Some(134)`, `seekable=true`. SABR segmented streaming remains unimplemented/deferred. |
| **Decoder (`bitchord-audio-engine`)** | **PARTIAL** | Symphonia 0.6.1 decoding verified offline for FLAC (16/24-bit up to 192 kHz), WAV, MP3, AAC/M4A, Ogg Vorbis; live YouTube `audio/webm` Opus stream decode was not run end-to-end. |
| **Audio Output (`bitchord-audio-output`)** | **PASS** (offline callback tests) / **NOT TESTED** (live YT stream) | CPAL Shared & WASAPI Exclusive backends implemented; live audio output of a YouTube Music stream was not run. |
| **End-to-End Playback (YouTube Music)** | **NOT TESTED** | Full interactive live playback (`Innertube -> Player -> Transport -> Symphonia -> DSP -> Audio Output`) using a real YouTube Music stream has not yet been executed end-to-end. |

---

## 2. Audit Findings: Rust vs. Upstream

| Aspect | Upstream (`BitChord`) | Rust (`D:/bitcord-rs`) |
|---|---|---|
| Login URL | `https://accounts.google.com/ServiceLogin?ltmpl=music&service=youtube&prompt=select_account&continue=https%3A%2F%2Fmusic.youtube.com%2F` | Identical (`GOOGLE_YTM_LOGIN_URL` in `session_store.rs`) |
| Channel Picker | Manual confirmation after redirect to `music.youtube.com` so user can pick Personal or Brand channel | Identical (`Confirm & Save Session` Win32 toolbar button in `youtube_webview.rs`) |
| `ytcfg` Extraction | `LOGGED_IN`, `DELEGATED_SESSION_ID`, `DATASYNC_ID` (split on `\|\|`), `SESSION_INDEX`, `VISITOR_DATA`, `INNERTUBE_CLIENT_VERSION` | Identical (`YTCFG_PROBE_JS` + `parse_ytcfg_probe_json`) |
| Secure Storage | `EncryptedPrefs` (`bitchord_auth`) | Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`) in `%APPDATA%\BitChord\youtube_session.dpapi` |
| Cookie Isolation | Separate WebView cookie jar, cleared before `SIGN_IN` | Isolated `%LOCALAPPDATA%\BitChord\WebView2Auth`, cleared via `DeleteAllCookies()` on `SignIn` |
| Browser Lifecycle | On-demand Android `WebView` / `PoTokenWebView` | On-demand `webview2-com 0.39.1` STA thread; destroyed immediately on close/mint |

---

## 3. Automated & Live Verification Results

### Automated Checks
- `cargo fmt --all -- --check`: **PASS**
- `cargo clippy --workspace --all-targets -- -D warnings`: **PASS**
- `cargo test -p bitchord-streaming`: **27 passed, 0 failed, 0 ignored**
  - Includes `session_capture_dpapi_redaction_and_live_validation` (Personal & Brand `ytcfg` probe parsing, Windows DPAPI encryption/decryption round-trip, plaintext-on-disk assertion, `Debug` secret redaction, and mock HTTP 200/401 session validation).
- `cargo build --release -p bitchord-app`: **PASS**
- Release launch (`target/release/bitchord.exe`, 3s idle check):
  - `Responding`: `True`
  - `WorkingSet`: `82.7 MB`
  - `PrivateBytes`: `137.83 MB`
  - `Threads`: `23`

### Live Unauthenticated Probe (`live_unauthenticated_innertube_and_player_probe`)
```text
visitor_data_ok=true
search_songs=ok(tracks=20, cont=true)
browse_home=ok(shelves=2, cont=true)
browse_home_cont=ok(shelves=3)
probe_video_id=4D7u5KF7SP8 title="Get Lucky (feat. Pharrell Williams and Nile Rodgers)"
stream_resolve=OK mime=Some("audio/webm") codec=Opus bitrate=Some(134) seekable=true
test live_unauthenticated_innertube_and_player_probe ... ok
```

---

## 4. Security Checklist

- No Google passwords read, logged, or stored.
- No Chrome/Edge user profile cookies accessed (`WebView2Auth` uses dedicated `%LOCALAPPDATA%\BitChord\WebView2Auth`).
- Cookies, `SAPISID`, `dataSyncId`, `pageId`, and `visitorData` are redacted in `Debug` implementations and never written to `settings.toml` or `bitchord.log`.
- TLS certificate verification remains enabled across all `reqwest` clients and WebView2.
- No fake PoTokens or fabricated authentication responses are generated.
