# BitChord Desktop — Feature Matrix

Classification of features audited from `upstream/BitChord` (Android, primary source of truth) and `upstream/BitChord-PC` (Desktop reference).

## Classification Legend

| Tag | Meaning |
| :--- | :--- |
| **Upstream** | Verified as implemented in `BitChord` and/or `BitChord-PC` |
| **R1 (MVP)** | Implementable in the first desktop release (Phases 1–4) |
| **Investigate** | Requires additional technical investigation or prototype spike |
| **N/A (Desktop)** | Mobile/TV/Wear-specific; not applicable to desktop |
| **Blocked / Restricted** | Constrained by external APIs, DRM, ToS, or missing native bindings |

---

## 1. Core UI, Navigation & Desktop Shell

| Feature | Upstream Status | Desktop Target | Notes |
| :--- | :--- | :--- | :--- |
| Apple Music-inspired main layout (Sidebar, Top Bar, Now Playing Bar) | `BitChord-PC` (React/Tailwind) | **R1 (MVP)** | Rebuilt natively in Rust (Slint) with dark/light theme tokens |
| Navigation views: Listen Now, Browse, Radio, Library, Recently Added, Artists, Albums, Songs, Playlists | `BitChord` & `BitChord-PC` | **R1 (MVP)** | Local library views live in R1; online Listen Now/Browse/Radio populated in Phase 5 |
| Back / Forward navigation history & context-aware header | `BitChord-PC` | **R1 (MVP)** | Navigation stack in Rust app state |
| Search field & sortable Songs table | `BitChord` & `BitChord-PC` | **R1 (MVP)** | Local search in R1; online search in Phase 5 |
| Dark / Light / System themes | `BitChord` & `BitChord-PC` | **R1 (MVP)** | Tokenized dark & light palettes in `ui` |
| Keyboard navigation & desktop shortcuts (`Space`, arrows, `Ctrl+F`, `M`, `L`) | `BitChord-PC` (in-window) | **R1 (MVP)** | Add global media key support in Phase 4/6 |
| Responsive window resizing | `BitChord-PC` | **R1 (MVP)** | Native window constraints & responsive breakpoints |
| Optional side/overlay panels (Up Next Queue, Lyrics, Track Info, Audio Settings) | `BitChord` & `BitChord-PC` | **R1 (MVP)** | Queue & Track Info & Audio Settings in R1; live Lyrics in Phase 5/6 |
| System tray icon & close-to-tray | `BitChord-PC` | **R1 (MVP)** (Phase 7 polish) | `tray-icon` crate on Windows |
| Windows Taskbar Thumbar / Media Overlay (SMTC) | `BitChord-PC` (Thumbar only) | **R1 (MVP)** (Phase 3/4) | Windows SMTC (`souvlaki` / `windows` crate) + optional Thumbar |
| Custom auto-updater (GitHub Releases) | `BitChord-PC` | **R1 (MVP)** (Phase 7) | Deferred to Phase 7 Windows Release |

---

## 2. Online Streaming, Addons & Unified Sources (Primary Ecosystem)

| Feature | Upstream Status | Desktop Target | Notes |
| :--- | :--- | :--- | :--- |
| External 3-endpoint JSON Addon protocol (`/manifest.json`, `/search`, `/stream/{id}`) | `BitChord` & `BitChord-PC` | **R1 (MVP)** (Phase 2) | 100% wire-compatible native Rust `AddonClient` + multi-addon isolation (see `ADDON_PROTOCOL.md`) |
| `AddonAuth` & Desktop Attestation (`X-BitChord-Token`, `X-BitChord-Proof`) | `BitChord` & `BitChord-PC` | **R1 (MVP)** (Phase 2) | Native `p256` ECDSA + `/v1/challenge` + `/v1/attest-desktop` |
| Unified `MusicSource` / `SourceResolver` abstraction | `BitChord` (`MusicSource`, `SourceResolver`) | **R1 (MVP)** (Phase 2) | Priority ranking, concurrent fan-out, per-source fault isolation, cancellation |
| YouTube Music browse, search, artist/album/radio (`Innertube` `WEB_REMIX`) | `BitChord` & `BitChord-PC` | **R1 (MVP)** (Phase 2/5) | Native Rust `reqwest` + `InnertubeParser` (`SAPISIDHASH` + `X-Goog-Visitor-Id`) |
| YouTube stream extraction, Cipher (`sig`/`n`), BotGuard PoToken & SABR | `BitChord` (`InnerTubeX` + `PoTokenWebView`) & `BitChord-PC` (`youtubei.js` + `bgutils-js`) | **Investigate** (Phase 2 spike / Phase 3) | Embedded `rquickjs` for player cipher + isolated on-demand WebView2 helper for Google auth / BotGuard PoToken (no permanent browser) |
| HTTP / SOCKS5 `ProxyRouter` (global + per-source + CDN host routing) | `BitChord` (`ProxyRouter.kt`) | **R1 (MVP)** (Phase 2) | Native `reqwest::Proxy` with fail-closed behavior |
| Offline downloads + embedded metadata/art/lyrics tagging | `BitChord` & `BitChord-PC` | **R1 (MVP)** (Phase 5) | Progressive download + `lofty` tagger |
| JioSaavn & Legacy JS `CUSTOM_MODULE` | `BitChord` | **Investigate** | Optional post-MVP `MusicSource` adapters |

---

## 3. Local Music Library (Additional Source) & Persistence

| Feature | Upstream Status | Desktop Target | Notes |
| :--- | :--- | :--- | :--- |
| Local folder scanning (FLAC, MP3, M4A/AAC, OGG, Opus, WAV) | `BitChord` (`MediaStore`) & `BitChord-PC` (downloaded files) | **R1 (MVP)** (Phase 5) | Implemented as a `MusicSource` adapter backed by `rusqlite` |
| Audio metadata & embedded cover art extraction | `BitChord` (`FlacTagger`/`Mp4Tagger`) & `BitChord-PC` (`mediaTags.ts`) | **R1 (MVP)** (Phase 5) | `lofty` crate + bounded artwork LRU cache |
| Album, Artist, Song, Recently Added organization & Playlists | `BitChord` & `BitChord-PC` | **R1 (MVP)** (Phase 5) | Unified across online & local sources in SQLite (`rusqlite`) |
| Instant search with obsolete-request cancellation | `BitChord` & `BitChord-PC` | **R1 (MVP)** (Phase 2/5) | Debounced + `CancellationToken` across all active sources |
| SMB2/3 & WebDAV network share playback | `BitChord` (`smbj`, `webdav`) | **Investigate** | Post-MVP |
| DSD / DFF / DSF playback | `BitChord` (`bitchord_dsd`/`dst`) | **Investigate** | `symphonia` does not natively decode DSD; requires DoP / custom decoder |

---

## 3. Audio Engine & Playback

| Feature | Upstream Status | Desktop Target | Notes |
| :--- | :--- | :--- | :--- |
| Background non-blocking audio decoding & output | `BitChord` (ExoPlayer) & `BitChord-PC` | **R1 (MVP)** | Dedicated audio thread + `symphonia` + `cpal` |
| Play / Pause / Stop / Seek / Previous / Next | `BitChord` & `BitChord-PC` | **R1 (MVP)** | Lock-free/channel command queue to audio engine |
| Playback queue (Add, Play Next, Reorder, Remove, Clear) | `BitChord` & `BitChord-PC` | **R1 (MVP)** | `playback` crate state machine |
| Volume control & Mute | `BitChord` & `BitChord-PC` | **R1 (MVP)** | Logarithmic gain scaling in DSP stage |
| Shuffle & Repeat (Off / All / One) | `BitChord` & `BitChord-PC` | **R1 (MVP)** | Non-destructive shuffle order in `playback` |
| Gapless playback | `BitChord` (ExoPlayer) | **R1 (MVP)** (Phase 4) | Pre-decoded next-track ring buffer handoff when sample rate/channels match |
| Crossfade | `BitChord` (`CrossfadeController`) & `BitChord-PC` | **R1 (MVP)** (Phase 4) | Dual-decoder equal-power fade in Rust mixer |
| Audio output device selection | `BitChord-PC` | **R1 (MVP)** (Phase 4) | Enumerate `cpal` / `wasapi` output endpoints |
| Parametric / 10-band Equalizer & Preamp | `BitChord` (`EqualizerProcessor`); absent in `BitChord-PC` | **R1 (MVP)** (Phase 4) | Biquad/SVF filter bank in `audio-engine` DSP chain |
| Bit-perfect WASAPI Exclusive output (Windows) | `BitChord-PC` (`wasapi_exclusive.cpp`); `BitChord` (USB/Oboe) | **R1 (MVP)** (Phase 4) | Pure Rust `wasapi` crate (`ShareMode::Exclusive`), bypassing Windows mixer |
| Sleep timer | `BitChord` (`SleepTimer.kt`) | **R1 (MVP)** (Phase 4) | Tokio timer with optional 30s fade-out & end-of-track mode |
| Automix (beat/key analysis + Signalsmith tempo-stretch transitions) | `BitChord` & `BitChord-PC` (ONNX + Signalsmith) | **Investigate** | Heavy DSP/ML dependency (`ort` + tempo-stretch); target post-MVP |
| Karaoke / Real-time vocal removal | `BitChord` & `BitChord-PC` (ONNX + STFT) | **Investigate** | Requires `ort` + FFT (`rustfft`); post-MVP |

---

## 4. Online Streaming, Sources & Downloads

| Feature | Upstream Status | Desktop Target | Notes |
| :--- | :--- | :--- | :--- |
| YouTube Music search, browse, artist/album pages (Innertube `WEB_REMIX`) | `BitChord` & `BitChord-PC` | **Investigate** (Phase 5) | Innertube JSON API is straightforward via `reqwest`, but stream URLs require cipher/PoToken |
| YouTube stream extraction, BotGuard PoToken & SABR | `BitChord` (`InnerTubeX` + `PoTokenWebView`) & `BitChord-PC` (`youtubei.js` + `bgutils-js`) | **Blocked / Restricted** (needs JS/WebView solver) | Pure Rust cannot execute Google's obfuscated BotGuard VM or player JS without an embedded JS runtime (`deno_core`/`quickjs`) or hidden WebView2 |
| Offline downloads + embedded metadata/art/lyrics tagging | `BitChord` & `BitChord-PC` | **R1 (MVP)** (Phase 5, once streams resolve) | `reqwest` streaming download + `lofty` tagger |
| Pluggable HTTP Addon sources (`/manifest.json`, `/search`, `/stream`) | `BitChord` (`AddonSource`) & `BitChord-PC` | **R1 (MVP)** (Phase 5) | Clean HTTP JSON client in `streaming` crate |
| Legacy JS `CUSTOM_MODULE` plugins | `BitChord` (`quickjs-kt-android`) | **Investigate** | Requires embedded QuickJS (`rquickjs`) if needed |
| JioSaavn source | `BitChord` (`JioSaavnSource`) | **Investigate** | Optional Phase 5 source module |
| HTTP / SOCKS5 Proxy support | `BitChord` (`ProxyRouter.kt`) | **R1 (MVP)** (Phase 5) | Native `reqwest::Proxy` support |

---

## 5. Authentication & Third-Party Integrations

| Feature | Upstream Status | Desktop Target | Notes |
| :--- | :--- | :--- | :--- |
| Lyrics (LRCLIB, KuGou, BetterLyrics, Genius, embedded `.lrc`/`.ttml`) | `BitChord` & `BitChord-PC` | **R1 (MVP)** (Phase 5/6) | LRCLIB & embedded lyrics are trivial in Rust; word-synced TTML parser needed for `am-lyrics` parity |
| Discord Rich Presence | `BitChord` & `BitChord-PC` (user-token WS) | **R1 (MVP)** (Phase 6) | Use safe local Discord IPC (`discord-rich-presence`). User-token WS spoofing violates Discord ToS (**Blocked / Restricted** by policy unless explicitly opted in) |
| Last.fm & Libre.fm scrobbling | `BitChord` only (absent in `BitChord-PC`) | **R1 (MVP)** (Phase 6) | Standard REST API (`ws.audioscrobbler.com/2.0/`) + SQLite retry queue |
| ListenBrainz & Resonance scrobbling | `BitChord` only (absent in `BitChord-PC`) | **R1 (MVP)** (Phase 6) | Standard Bearer-token HTTP JSON API |
| Google / YouTube Music authentication (`SAPISIDHASH` cookies) | `BitChord` & `BitChord-PC` (WebView cookie capture) | **Blocked / Restricted** (needs WebView2 login) | Google blocks non-browser OAuth/cookie flows; requires a minimal WebView2 login window solely for auth cookie capture |
| Spotify library browse & playlist import | `BitChord` & `BitChord-PC` (`sp_dc` / WebView token) | **Blocked / Restricted** (unofficial API + cookie) | Uses private `pathfinder/v2` + `sp_dc` cookie; no official playback; fragile to Spotify changes |
| BitChord Connect (LAN mDNS handoff) & Listen Together | `BitChord` & `BitChord-PC` | **Investigate** (Phase 6+) | `mdns-sd` + `tokio-tungstenite` |
| Google Drive backup | `BitChord` | **Investigate** | Desktop can export/import local SQLite/JSON backups first |
| Android Auto, Wear OS APK, Android TV, Home Widgets, Quick Settings Tile, Google Cast mobile SDK | `BitChord` | **N/A (Desktop)** | Android-only platform features |
| SponsorBlock | Missing in both upstreams | **N/A (Not in upstream)** | Not present in upstream codebase |


---

## Stage 5–7 Verified Matrix Update

| Feature | Status | Notes |
|---|---|---|
| SQLite Music Library (`crates/storage`) | **PASS** | Migrations, playlists, favorites, history, scrobble outbox, session restore |
| Local Library Scanner & `ArtworkCache` (`crates/library`) | **PASS** | Incremental `mtime` scan (`lofty`), bounded LRU/disk cache, `LocalLibrarySource` |
| Lyrics (LRC / Enhanced LRC / TTML / Plain) | **PASS** (parser) / **PARTIAL** (UI) | Parser unit-tested; Slint `SidePanel` lyrics + click-to-seek wired |
| M3U / M3U8 Playlists | **PASS** | Export & import implemented in `crates/library` |
| Last.fm & ListenBrainz Scrobbling | **PASS** (mocked HTTP) / **NOT TESTED** (live) | `api_sig` + outbox flush verified via `wiremock` |
| Discord Rich Presence (Local IPC) | **PARTIAL** | Named-pipe client implemented & graceful-failure tested; live Discord client not attached |
| Windows SMTC (`souvlaki`) | **PARTIAL** | Wired in `crates/app`; interactive Windows Flyout test pending manual check |
| Mini-Player (`MiniPlayerWindow`) | **PARTIAL** | Slint window & callbacks wired; interactive visual check pending |
| Listen Together | **PARTIAL** | `validate_listen_together_url` parity verified; live WebSocket room client deferred |
| Diagnostics & Update Checker | **PASS** | 2 MiB log rotation, secret redaction, semver + SHA-256 verification unit-tested |
| Windows Installer (`scripts/installer.iss`) | **NOT TESTED** | Inno Setup script authored; `.exe` installer build & clean-VM install not run |
