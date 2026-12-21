# BitChord Desktop — Figma Inspection, Media Engine & Artwork Audit Report

**Date:** 2026-12-21  
**Repository:** `D:/bitcord-rs/`  
**Mode:** Audit Only (No source code modifications performed)

---

## 1. Executive Status Summary

| Audit Area | Status | Summary |
|---|---|---|
| **Phase 1 — Figma Design Inspection** | **PASS** | Inspected all 5 Figma frames (`2001:5`, `2002:49`, `2006:258`, `2006:541`, `2006:617`) via Figma MCP (`get_design_context`, `get_variable_defs`, and rendered screenshots). |
| **Phase 2 — Existing Codebase Audit** | **PASS** | Inspected `crates/ui`, `crates/app`, `crates/streaming`, `crates/audio-engine`, `crates/playback`, `crates/library`, and `Cargo.lock`. |
| **Phase 3 — Media Playback (`Unsupported media`)** | **FAILED** (Root Cause Identified) | `YouTubeStreamResolver` selects `audio/webm; codecs="opus"` (`itag 251`), which `symphonia 0.6.1` + `decoder.rs` cannot decode (`CODEC_ID_OPUS` unmapped, no `symphonia-codec-opus` crate). |
| **Phase 4 — Missing Album Artwork** | **FAILED** (Root Cause Identified) | `ArtworkCache` is unused (`_artwork_cache`), `source_tracks_to_ui()` hardcodes `has_artwork: false`, `NowPlayingBar.slint` & `MiniPlayerWindow.slint` have no `<Image />` component, and no `image` crate is configured to decode remote JPEG/PNG/WebP bytes. |
| **Phase 5 — Design-to-Slint Mapping** | **PASS** | Complete mapping defined between all 5 Figma frames and existing/new Slint components while preserving all Rust backend callbacks. |
| **Issue 3 — Google Authentication (Read-Only)** | **PASS** | Windows DPAPI `YoutubeSessionStore`, `InnertubeAuthState`, `youtube_webview.rs`, and UI sync are intact and untouched. |

---

## 2. Phase 1 — Figma Design Audit (`MGp7sGbh71NSnw79bTAKMM`)

All 5 frames target a `1440 × 1024` desktop canvas using a dark crimson-tinted glass aesthetic.

### 2.1 Shared Design Tokens (Observed from Figma)
- **Window Background:** Vertical gradient `#000000` → `#4C0909`, overlaid below the `59px` top bar with `#000000BD`.
- **Title Bar (`59px` height):** Centered `RUSTCORD` (`Inter Bold`, `15px`, `#FFFFFF`), top-left window controls (`left: 44px, top: 21px`).
- **Card / Section Surface:** `#03030399`, `border-radius: 20px`, `padding: 16px 10px`.
- **Active Pill / Primary Accent Fill:** `#2B0000` (`41px` height / `radius: 30px` in Home nav; `36px` height / `radius: 18px` in Fullscreen/Lirik switcher).
- **Transport Controls (Fullscreen/Lirik):**
  - Prev / Next buttons: `48 × 48px`, `radius: 24px`, `#342430` fill, `1px solid #593C48`.
  - Play / Pause button: `64 × 64px`, `radius: 32px`, `#2B0000` fill, `1px solid #5E5E5E9E`.
- **Artwork Frames:** `#2A1922` fill, `1px solid #704854`, `radius: 22px` (Fullscreen/Lirik); `radius: 20px` (Home featured cards); `42 × 42px`, `radius: 3px` (Track rows).
- **Floating Mini Player (`538 × 73px`, `radius: 29px`):** Liquid Glass surface (`#95747717` → `#5232391c` → `#200f1624`), `1px solid #FFF5F5A3`, shadow `0 8px 22px #12030863`, circular `52 × 52px` artwork (`border: 1px solid #FFFFFF57`), `440px` embedded progress bar.
- **Search Pill:** `353 × 41px`, `radius: 20px`, `#D9D9D9` / `#D9D9D9FC` fill, dark icon + `16px Bold` text.
- **Typography (`Inter`):**
  - Fullscreen Hero Title: `104px ExtraBold`, `#FFF4EF`, `line-height: 106px`, `letter-spacing: -5px`
  - Lirik Mode Title: `56px ExtraBold`, `#FFF4EF`, `line-height: 60px`, `letter-spacing: -2.5px`
  - Track Row Title / Artist / Duration: `17px Bold` (`#F5F5F5`) / `15px Regular` (`#ACACAC`) / `16px Regular` (`#ACACAC`)
  - Section Headings: `24px Bold` (`#FFFFFF`)
  - Micro Labels (`SEDANG DIPUTAR`, `KUALITAS AUDIO`, `OUTPUT`): `11px`–`15px` uppercase, `letter-spacing: 1.7px`–`2.3px`
  - Explicit Badge (`E`): `14 × 14px`, `radius: 2px`, `#AEAEAE` fill, `#030303` `10px Bold`

### 2.2 Frame Specifications
1. **Home (`2001:5`):**
   - Header: `57 × 57px` circular user avatar + greeting (`Halo, Selamat Pagi` / account name), centered pill navigation (`Home`, `Album`, `Playlist`), right-aligned search pill (`Cari musik favoritmu`).
   - Featured Row: 5 large square-ish album cards (`252 × 259px`, `radius: 20px`).
   - 3-Column Track Lists (`Dengarkan Lagi`, `Musik Untuk Kamu`, `Musik Hits`): `#03030399` cards with `60px` rows separated by `1px #1D1D1D` dividers.
   - Floating bottom-centered Liquid Glass mini player.
2. **Fullscreen Mode (`2002:49`):**
   - Top drag handle (`176 × 4px`, `#D9D9D999`), centered `250 × 44px` mode switcher (`Layar penuh` active / `Lirik`).
   - 2-column hero: Left `548 × 526px` artwork; Right `SEDANG DIPUTAR`, `104px` title, `33px` subtitle, `23px` artist, active lyric block (`3 × 84px` white vertical bar + `24px` line + `Tampilkan Seluruh lirik >`).
   - Footer: Full-width `1228px` progress bar + timestamps (`#C7A7AE`), left `KUALITAS AUDIO` readout (live `AudioStreamMeta` / `AudioOutputUiModel`), center transport buttons, right `OUTPUT` device name.
3. **Lirik Mode (`2006:258`):**
   - Same top handle + mode switcher (`Lirik` active).
   - Left column (`418px`): `418 × 401px` artwork + `56px` title, `21px` subtitle, `18px` artist.
   - Right column (`722px`): Synced lyrics list (`33px SemiBold`, `line-height: 42px`), active/sung lines `#FFF4EF`, upcoming lines `#787575` (preserving click-to-seek).
   - Same bottom progress bar + `KUALITAS AUDIO` / transport / `OUTPUT` footer.
4. **Settings (`2006:541`):**
   - Top bar + `Settings` (`24px Bold`) + profile row (`57 × 57px` avatar, account name, `Log out →`). Existing BitChord Settings panels (Addons, YouTube Music Account, Proxy, Audio Output, Equalizer) integrate directly below this header.
5. **Search Mode (`2006:617`):**
   - Centered `353 × 41px` search pill at `top: 103px`, full-width `60px` track result rows with `#1D1D1D` dividers, and bottom-centered Liquid Glass mini player.

---

## 3. Phase 3 — Media Playback (`Unsupported media`) Root-Cause Investigation

### Observed Pipeline Trace
From live `music.youtube.com` probe (`live_unauthenticated_innertube_and_player_probe`) on `4D7u5KF7SP8`:
1. **Innertube Search & Player API:** `PASS` — resolved `StreamTarget::HttpUrl(...)` with `mime_type: Some("audio/webm")`, `codec: AudioCodec::Opus`, `bitrate_kbps: Some(134)`, `seekable: true`.
2. **Decoder Failure (`crates/audio-engine/src/decoder.rs:198-211` & `Cargo.lock:5988-6173`):**
   - `symphonia 0.6.1` (`features = ["all"]`) compiles `symphonia-format-mkv` (WebM demuxer) **without an Opus decoder crate**.
   - `build_source_format()` only maps `FLAC`, `MP3`, `AAC`, `ALAC`, `VORBIS`, and `PCM_*`, returning `DecodeError::Unsupported("unsupported codec id: ...")` for `CODEC_ID_OPUS`.
   - `select_best_audio_format()` (`crates/streaming/src/youtube/player/formats.rs:112-160`) ranks `audio/webm; codecs="opus"` (`134 kbps`) higher than `audio/mp4` AAC (`128 kbps`), causing YouTube Music tracks to fail at decoder open even though Symphonia's `symphonia-format-isomp4` + `symphonia-codec-aac` works.
3. **Secondary Cases:**
   - `StreamTarget::Manifest { kind: Hls | Dash | Sabr, .. }` returns `DecodeError::Unsupported` (`source_adapter.rs:228`).
   - Unknown `Content-Length` causes `SeekFrom::End(_)` to return `io::ErrorKind::Unsupported` (`source_adapter.rs:165`).

### Proposed Fix for Issue 1
1. Update `select_best_audio_format()` in `crates/streaming/src/youtube/player/formats.rs` to prefer decoder-supported formats (`AudioCodec::Aac`, `M4a`, `Flac`, `Vorbis`, `Mp3`) over `AudioCodec::Opus` while Opus decoding is unsupported in `audio-engine` (or implement native Opus decoding separately if desired).
2. Add stage-specific playback error reporting in `crates/audio-engine` and `crates/playback` (`HttpTransportError`, `ContainerProbeError`, `UnsupportedCodecError`, `AudioOutputError`).

---

## 4. Phase 4 — Missing Album Artwork Root-Cause Investigation

### Observed Gaps
1. `AppController._artwork_cache` (`crates/app/src/main.rs:133, 184`) is unused.
2. `source_tracks_to_ui()` (`crates/app/src/source_manager.rs:377-378`) hardcodes `artwork: Image::default(), has_artwork: false`.
3. `NowPlayingBar.slint:86-101` and `MiniPlayerWindow.slint:31-45` render only a static `IconPaths.songs` vector icon with no `<Image />` element.
4. `Cargo.toml` lacks an `image` decoding crate to convert remote HTTP JPEG/PNG/WebP bytes into `slint::SharedPixelBuffer<slint::Rgba8Pixel>`.

### Proposed Fix for Issue 2
1. Add `image` crate (pure-Rust `jpeg`, `png`, `webp` features) to workspace dependencies.
2. Wire `ArtworkCache` + `ProxyRouter` async image fetching/decoding in `crates/app` with bounded concurrency and stale-search cancellation, updating `SearchResultItem`, `NowPlayingBar`, `MiniPlayerWindow`, `HomeView`, and `FullscreenPlayerView`.
3. Keep `IconPaths.songs` as clean fallback when `artwork_url` is missing or fails to decode.

---

## 5. Phase 5 — Design-to-Slint Component Mapping

| Figma Frame / Element | Existing Slint File / Component | Planned Target / Extension |
|---|---|---|
| Global Theme & Gradient Tokens | `crates/ui/ui/tokens.slint` | Extend `ThemeTokens` with Figma dark gradient (`#000000` → `#4C0909`), card surface (`#03030399`), pill active (`#2B0000`), `#FFF4EF`, `#C7A7AE`, `#1D1D1D` |
| Top Bar + Navigation Pills | `crates/ui/ui/components/TopBar.slint` & `Sidebar.slint` | Add compact Figma-aligned top header (`RUSTCORD` / `BitChord`, centered `Home` / `Album` / `Playlist` pills, `353×41` search pill) while preserving `Sidebar` & `Equalizer` / `Settings` access |
| Home (`2001:5`) | `crates/ui/ui/components/ContentViews.slint` (`listen-now`) | Extract `HomeView.slint` with greeting + avatar, 5-card featured artwork row, and 3-column track list cards (`Dengarkan Lagi`, `Musik Untuk Kamu`, `Musik Hits`) fed by `InnertubeHomePage` & `LibraryDatabase` |
| Fullscreen Mode (`2002:49`) & Lirik Mode (`2006:258`) | `crates/ui/ui/components/SidePanel.slint` (lyrics logic) | Create `FullscreenPlayerView.slint` with `Layar penuh` / `Lirik` pill switcher, `548×526` / `418×401` artwork, live `KUALITAS AUDIO` + `OUTPUT` labels, and `33px` synced click-to-seek lyrics |
| Floating Mini Player (in Home/Search) | `crates/ui/ui/components/NowPlayingBar.slint` & `MiniPlayerWindow.slint` | Add `<Image />` artwork binding + Liquid Glass styling to `NowPlayingBar` & `MiniPlayerWindow` |
| Settings (`2006:541`) | `crates/ui/ui/components/ContentViews.slint` (`settings`) | Add account profile header (`avatar`, account name, `Disconnect` / `Connect Account`) above existing Addons, YouTube Music, Proxy, and Audio Output sections |
| Search Mode (`2006:617`) | `crates/ui/ui/components/ContentViews.slint` (`search`) | Update `SearchResultItem` rows to `60px` Figma layout (`42×42` artwork, explicit `E` badge, `#1D1D1D` dividers, source badge) |

---

## 6. Phase 6 — Implementation Plan & Regression Risks

### Files to Modify (Upon Approval)
- `Cargo.toml`, `crates/app/Cargo.toml` — add `image` crate (`jpeg`, `png`, `webp`, no default features)
- `crates/streaming/src/youtube/player/formats.rs` — prefer Symphonia-supported codecs (`AAC`/`M4A`/`FLAC`/`Vorbis`) over unimplemented `Opus`
- `crates/audio-engine/src/decoder.rs`, `crates/audio-engine/src/source_adapter.rs`, `crates/playback/src/controller.rs` — clearer stage-level error messages
- `crates/app/src/artwork_loader.rs` (new) + `crates/app/src/source_manager.rs` + `crates/app/src/main.rs` — async `ArtworkCache` + `ProxyRouter` image loading, `HomeView` data feeding, `FullscreenPlayerView` bindings
- `crates/ui/ui/tokens.slint`, `MainWindow.slint`, `MiniPlayerWindow.slint`, `NowPlayingBar.slint`, `ContentViews.slint`, and new `FullscreenPlayerView.slint`

### Regression Risks & Mitigations
- **Risk:** Filtering out `Opus` could fail if a video only provides `Opus`. **Mitigation:** Prefer `AAC`/`M4A`/`FLAC`/`Vorbis` first and only fall back to `Opus` with an explicit `UnsupportedCodec("opus")` error if no other format exists.
- **Risk:** Fetching many artwork images simultaneously could spike RAM or bypass proxy settings. **Mitigation:** Route HTTP image fetches through `ProxyRouter`, cap concurrent downloads (e.g. 4), and enforce `ArtworkCache` 64-entry RAM / 512-disk bounds.
- **Risk:** Changing `MainWindow.slint` layout could break existing callbacks (`Equalizer`, `Settings`, `SidePanel`, `MiniPlayerWindow`, `YouTube Auth`). **Mitigation:** Keep all existing Slint properties/callbacks intact and verify with `cargo test --workspace` + live app launch.
