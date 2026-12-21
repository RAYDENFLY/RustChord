# BitChord Desktop — Source Compatibility & Provider Architecture

> **Source of Truth:** Audited from `upstream/BitChord` (`MusicSource.kt`, `SourceResolver.kt`, `Innertube.kt`, `InnerTubeXResolver.kt`, `StreamResolver.kt`, `ProxyRouter.kt`) and `upstream/BitChord-PC` (`app/src/playback/youtube/*`, `app/src/addons/*`).

---

## 1. Unified Source Provider Abstraction

The playback engine (`audio-engine` / `playback`) **never** depends on YouTube Music, an Addon client, or local filesystem details. All music sources implement a unified `MusicSource` trait and return a common `ResolvedStream` contract.

```text
                    ┌──────────────────────┐
                    │    SourceResolver    │  (Priority, concurrency, cancellation,
                    │   (crates/streaming) │   isolation, fallback, format ranking)
                    └──────────┬───────────┘
                               │
       ┌───────────────────────┼───────────────────────┐
       ▼                       ▼                       ▼
┌──────────────┐       ┌───────────────┐       ┌──────────────┐
│ YouTubeMusic │       │ AddonProvider │       │ LocalSource  │
│   Provider   │       │ (N instances) │       │  (Phase 5)   │
└──────────────┘       └───────────────┘       └──────────────┘
```

### Core Interfaces (`crates/streaming`)
- **`MusicSource` trait:**
  - `id() -> &SourceId` / `kind() -> SourceKind` (`Addon`, `YouTubeMusic`, `Local`)
  - `search(query, target, cancel_token) -> Result<Vec<SourceTrack>, SourceError>`
  - `track_details(track_id, cancel_token) -> Result<SourceTrack, SourceError>`
  - `resolve_stream(track_id, request, cancel_token) -> Result<ResolvedStream, SourceError>`
  - `health() -> SourceHealth` (`Healthy`, `RateLimited(until)`, `Unavailable(reason)`)
- **Failure Isolation:**
  - Every `MusicSource` call runs with an independent timeout and `CancellationToken`.
  - One failing Addon (`AddonUnavailable`, `429`, DNS/TLS error, malformed JSON) is caught per-source and never aborts sibling Addons or YouTube Music.

---

## 2. YouTube Music Compatibility (`Innertube` + Stream Resolution)

### 2.1 Browse, Search & Metadata (`Innertube`)
- **Endpoint:** `https://music.youtube.com/youtubei/v1/{endpoint}?prettyPrint=false&hl={hl}`
- **Primary Client:** `WEB_REMIX` (`clientId = "67"`, live `INNERTUBE_CLIENT_VERSION` scraped from `https://music.youtube.com/` `ytcfg`, fallback `"1.20250101.01.00"`).
- **Auxiliary Clients:**
  - `WEB` (`clientId = "1"`): Anonymous `youtubei/v1/next` for heat markers.
  - `ANDROID_MUSIC` (`clientId = "21"`, `"7.21.50"`): Anonymous `browseMobile` for timed lyrics models.
- **Required Headers:** `X-Origin: https://music.youtube.com`, `Origin`, `Referer`, `X-YouTube-Client-Name`, `X-YouTube-Client-Version`, `X-Goog-Visitor-Id` (from `https://www.youtube.com/sw.js_data`).
- **Signed-in Headers:** `Cookie`, `X-Goog-AuthUser` (multi-account index `0..9`), `X-Goog-PageId` (brand channel), and `Authorization: SAPISIDHASH {ts}_{sha1("{ts} {sapisid} {origin}")}` using `SAPISID` / `__Secure-3PAPISID` / `__Secure-1PAPISID`.
- **Implemented in Stage 2B (`crates/streaming/src/youtube/` & `proxy.rs`):**
  - `ProxyRouter` (`HTTP`, `HTTPS`, `SOCKS5`, global + per-source + per-host routing, fail-closed, credential redaction, reusable `reqwest::Client` pool).
  - `InnertubeClient` (`WEB_REMIX` `clientId = "67"`, `prettyPrint=false`, `hl`/`gl`, `sw.js_data` Visitor ID, `SAPISIDHASH`, `ytcfg` session parser, search, search suggestions, browse home/album/artist/playlist, continuations, explicit `InnertubeError`, and `YouTubeMusicProvider`).
- **Implemented in Stage 2C (`crates/streaming/src/youtube/player/`):**
  - `PlayerApiClient` (`POST /player` for `VISIONOS` and `WEB_REMIX`, omitting `adPlaybackContext`).
  - Adaptive format selector & `AudioStreamMeta` normalizer (`Opus`, `AAC`/`M4A`, bitrate, sample rate, channels, duration, content length, `loudnessDb`, `expire` TTL, never fabricating PCM bit depth).
  - `PlayerCipherSolver` trait + `PlayerJsCache` (max 3 entries) + `BoaCipherSolver` (`boa_engine 0.22`, pure Rust—chosen after `rquickjs-sys 0.11` failed C compilation on `x86_64-pc-windows-gnu`).
  - `PoTokenProvider` trait + `PoTokenCache` (max 64 entries, TTL expiry, redacted `Debug`) + `UnavailablePoTokenProvider`.
  - `ProgressiveRangeTransport` (`Range` probing past `1 MiB`, `206` `Content-Range` validation, `200` fallback, `403`/`416` handling, `ProxyRouter::remember_stream_host`).
  - `YouTubeStreamResolver` wired into `YouTubeMusicProvider::resolve_stream`.
- **Deferred / Unsupported:**
  - On-demand WebView2 helper for interactive Google sign-in & live BotGuard PoToken minting.
  - `SABR` (`application/vnd.yt-ump`): isolated behind explicit `PlayerError::SabrNotSupported` without faking.

### 2.2 Stream URL Resolution, Cipher, PoToken & Fallback
Both upstreams prove that pure-Rust HTTP requests **cannot** reliably resolve YouTube audio streams alone:
1. **Player JS Cipher / `n`-param Deobfuscation:** YouTube player URLs require evaluating obfuscated JS `sig` and `n` transform functions (`InnerTubeX` uses QuickJS + remote `player_configs.json`; `BitChord-PC` uses `youtubei.js` `Platform.shim.eval`; `NewPipeExtractor` uses Rhino).
2. **BotGuard / PoToken (`serviceIntegrityDimensions.poToken`):** `WEB_REMIX` / `YTMUSIC` / `WEB` / `MWEB` require BotGuard attestation (`https://www.youtube.com/api/jnn/v1/Create` → execute BotGuard VM → `.../GenerateIT` → `WebPoMinter`) bound to `visitorData` (player request) and `videoId` (streaming URL `?pot=`).
3. **Client Strategy & Hedging (`StreamResolver`):**
   - `VISIONOS` often yields direct progressive/DASH audio URLs without WebPO.
   - `WEB_REMIX` / `YTMUSIC` with signed-in Premium yields high-bitrate Opus (`itag 774`, ~256 kbps).
   - `StreamResolver` hedges primary asks after `1500ms` (`HEDGE_DELAY_MS`) and probes candidate URLs with a bounded `Range` request past `1 MiB` (`AUTH_BOUNDARY_BYTES`) to verify `2xx/416`, `audio/*` Content-Type, and 16 KiB readability within `6s`.
   - `googlevideo.com` throttles unbounded sequential reads to ~15.5 kB/s; upstream `ChunkedDataSource` bypasses this by fetching in **1 MiB** (`512 KiB` for `ANDROID_VR`/`TVHTML5`) bounded HTTP `Range` chunks.

### 2.3 Lightweight Helper Strategy (No Permanent Browser Runtime)
- **Ordinary Playback:** Runs 100% in native Rust (`reqwest` + `symphonia` + `cpal`/`wasapi`) with **no** Electron or Chromium process.
- **Cipher Solving:** Embed a tiny, bounded JS engine (`rquickjs`) invoked only on player script updates (caching extracted transform functions, ~2–5 MB transient memory, zero DOM).
- **Google Sign-In & BotGuard PoToken:** When an operation genuinely requires a browser environment (interactive Google login cookie capture or BotGuard VM execution), spawn an **isolated, on-demand WebView2 helper process** (or ephemeral window) that mints the session/PoToken and exits or suspends immediately—never kept alive as the main UI or during ordinary playback.

---

## 3. External Addons, Local Music & Other Sources

| Source | Status in Upstream | Rust Phase 2–5 Strategy |
| :--- | :--- | :--- |
| **External Addons (3-endpoint JSON)** | Primary lossless/custom source (`AddonClient`) | **Phase 2:** 100% native Rust (`reqwest` + `p256` ECDSA + `serde_json`), full multi-addon & `AddonAuth` parity |
| **YouTube Music (`Innertube` + Stream)** | Primary catalog & fallback audio (`Innertube`, `StreamResolver`) | **Phase 2:** `Innertube` browse/search + `SourceResolver` contracts + cipher/PoToken spike |
| **Local Music Library** | Secondary source (`LocalMediaRepository`) | **Phase 5:** Implemented as a `MusicSource` backed by `rusqlite` + `lofty` |
| **JioSaavn** | Optional source (`JioSaavnSource`, up to 320 kbps MP4) | **Post-MVP / Optional:** Clean `MusicSource` adapter if needed |
| **Legacy JS `CUSTOM_MODULE`** | Legacy QuickJS plugins | **Post-MVP / Optional:** Could reuse `rquickjs` if user demand warrants |

---

## 4. Proxy Routing (`ProxyRouter`)

Ported directly from `shared/.../data/proxy/ProxyRouter.kt`:
- **Protocols:** `HTTP`, `HTTPS`, `SOCKS5` (with optional username/password auth via `reqwest::Proxy`).
- **Modes:** `Inherit` (system), `Direct` (bypass), `Custom`.
- **Per-Source & Per-CDN Routing:** `SourceRoute` binds a proxy config to a source ID and remembers resolved CDN stream hosts (`rememberStreamHost`) so redirects and `googlevideo`/CDN chunk fetches use the same proxy.
- **Fail-Closed:** Misconfigured custom proxies fail immediately rather than silently leaking traffic over direct connections.
