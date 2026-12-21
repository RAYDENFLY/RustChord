# BitChord Desktop — Revised Implementation Roadmap

> **Revised Architecture Alignment:** Preserves the original BitChord online ecosystem (YouTube Music + 3-endpoint JSON Addons) as first-class sources from Phase 2 onward, while targeting a lean, low-memory native Rust + Slint runtime.

---

## Overview of Phases

| Phase | Name | Primary Goal | Gate Criteria |
| :--- | :--- | :--- | :--- |
| **Phase 0** | **Repository Audit** | Audit `BitChord` & `BitChord-PC`, document Addon/YT protocols & architecture | `PROJECT_AUDIT.md`, `FEATURE_MATRIX.md`, `ARCHITECTURE.md`, `ADDON_PROTOCOL.md`, `SOURCE_COMPATIBILITY.md`, `STREAMING_ARCHITECTURE.md` complete |
| **Phase 1** | **Native Desktop Foundation** | Rust workspace (`app`, `ui`, `settings`), Slint main window, Apple Music layout, themes | **Completed & Visually Verified** (9 unit tests passing, Dark/Light & resize verified on Windows) |
| **Phase 2** | **Source Compatibility Foundation** | **2A, 2B & 2C Done:** `crates/streaming` (`MusicSource`, `AddonClient`+`AddonAuth`, `ProxyRouter`, `InnertubeClient`, `YouTubeStreamResolver` + `boa_engine` cipher + `ProgressiveRangeTransport`). **Next: 2D** (UI integration) | Mocked Addon, Proxy, Innertube, and Player/Range tests pass; Stage 2D UI search/addon management complete |
| **Phase 3** | **Unified Audio Engine** | `crates/audio-engine` & `crates/playback`: progressive HTTP Range + local decoding (`symphonia`), `cpal` output, unified queue, seek, volume, SMTC | Streams Addon + YT + local tracks with bounded 1–4 MiB buffers, zero UI blocking, memory benchmarked vs `BitChord-PC` |
| **Phase 4** | **Advanced Playback** | Gapless playback, crossfade, shuffle/repeat, 10-band EQ, device selection, WASAPI Exclusive bit-perfect output, sleep timer | Gapless & crossfade verified, EQ DSP tested, WASAPI Exclusive outputs natively to DAC on Windows |
| **Phase 5** | **Music Experience** | Album/artist pages, Lyrics (LRCLIB/KuGou/TTML), bounded artwork LRU, Listen Now/Browse discovery, Local music library (`rusqlite` + `lofty`), Playlists | Online & local music unified in Apple Music views; offline downloads & playlists work |
| **Phase 6** | **Integrations** | Discord IPC (`discord-rich-presence`), Last.fm/Libre.fm, ListenBrainz, Spotify playlist import, BitChord Connect | Scrobblers pass mocked API + retry queue tests, Discord IPC updates live |
| **Phase 7** | **Windows Release** | Release build, `.ico` & PE version info, NSIS/WiX installer, portable `.exe`, rolling crash/diagnostic logs, final memory benchmark report | Clean `cargo build --release`, installer & portable build tested on clean Windows 10/11 |

---

## Revised Phase 2 — Implementation Proposal (Next Step)

1. **Create `crates/streaming`:**
   - **Unified Contracts (`source.rs`):** `MusicSource` trait, `SourceKind` (`Addon`, `YouTubeMusic`, `Local`), `SourceTrack`, `ResolvedStream`, `AudioStreamMeta`, `SourceError`, `SourceHealth`, and `SourceResolver` (priority ranking, concurrent fan-out, per-source fault isolation, `CancellationToken`).
   - **External Addon Client (`addon/`):** Exact 3-endpoint implementation (`/manifest.json`, `/search`, `/stream/{id}`), `settingsFor` query builder, lenient JSON models (`AddonManifest`, `AddonTrack`, `AddonStream`), 6-step `formatOf` metadata normalization, `SharedCalls` deduplication/TTL cache, `429` `Retry-After`/backoff, and `AddonAuth` (`p256` ECDSA P-256 `X-BitChord-Proof` + `/v1/challenge` + `/v1/attest-desktop`).
   - **Proxy Support (`proxy.rs`):** `ProxyRouter` supporting global and per-source HTTP/HTTPS/SOCKS5 proxies with fail-closed `reqwest::Client` construction.
   - **YouTube Music (`youtube/`):** `Innertube` (`WEB_REMIX` client, `X-Goog-Visitor-Id`, `SAPISIDHASH` signing, `InnertubeParser` for search/browse/album/artist) + architectural spike for player cipher (`rquickjs`) and on-demand WebView2 PoToken/login helper.
2. **Extend `crates/settings`:**
   - Persist configured `AddonConfig` list (ordered, with `picked_quality`), proxy settings, and source priority without storing raw secrets in plain TOML logs.
3. **Wire Search & Source Config into `crates/ui` & `crates/app`:**
   - Add an Addon/Sources configuration section in `Settings` (add/test/reorder/remove Addons using `/manifest.json` + `/search?q=music` discovery).
   - Wire the TopBar `Search (Ctrl+F)` input (debounced, cancelling obsolete in-flight searches) to `SourceResolver::search` and render live results in the main content area.
4. **Tests & Memory Baseline:**
   - Add `wiremock`/mock HTTP integration tests for all 3 Addon endpoints, `401` auth handshake, `429` backoff, and multi-addon fault isolation.
   - Record initial Phase 2 Working Set / Private Bytes / thread count baseline.


---

## Stage 5–7 Completion Status

- **Stage 5 (Complete Music Experience):** Implemented `crates/storage` (`LibraryDatabase`), `crates/library` (`scan_folders`, `ArtworkCache`, `LyricsDocument`, M3U/M3U8, `LocalLibrarySource`), UI favorites/lyrics/session restore, and documented in `docs/STAGE_5_MUSIC_EXPERIENCE.md` and `docs/STAGE_5_IMPLEMENTATION_REPORT.md`.
- **Stage 6 (Ecosystem Integrations):** Implemented `crates/integrations` (`LastFmClient`, `ListenBrainzClient`, `DiscordRpcClient`, `validate_listen_together_url`, `MediaControlsBridge`) and `MiniPlayerWindow`, documented in `docs/STAGE_6_ECOSYSTEM_INTEGRATION.md` and `docs/STAGE_6_IMPLEMENTATION_REPORT.md`.
- **Stage 7 (Production Hardening & Release):** Implemented `diagnostics.rs`, `updater.rs`, and `scripts/installer.iss`, documented in `docs/STAGE_7_PRODUCTION_HARDENING.md`, `docs/STAGE_7_SECURITY_AUDIT.md`, `docs/STAGE_7_PERFORMANCE_REPORT.md`, and `docs/STAGE_7_RELEASE_REPORT.md`.
