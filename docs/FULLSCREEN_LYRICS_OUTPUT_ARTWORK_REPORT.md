# RustCord — Fullscreen Player, Audio Output, Lyrics & High-Res Artwork Improvement Report

**Date:** 2026-12-21  
**Workspace:** `D:\bitcord-rs`  
**Status:** Implemented, Unit-Tested, Release-Built, and Live Windows Launch Verified

---

## 1. Root Causes Identified (Phase 1 Audit)

1. **Fullscreen Lyrics (`FullscreenPlayerView.slint`) & Normal Lyrics (`SidePanel.slint`)**:
   - `FullscreenPlayerView.slint` already received `lyrics-lines`, `lyrics-synced`, `lyrics-state`, and `active-lyric-index`, but used a fixed font size, lacked `"Ikuti Lirik"` (Follow Lyrics) resume controls and `A-`/`A+` font-size adjustment, and displayed `IconPaths.more-horiz` (`⋯`) on the Audio Output button instead of a dedicated Audio Output icon.
   - `SidePanel.slint` (normal lyrics view) used small `12px`/`13px` typography, had **no** `active-lyric-index` auto-scroll, **no** 3-second manual-scroll pause / `"Ikuti Lirik"` resume button, and **no** font-size controls.
2. **Audio Output Accessibility (`NowPlayingBar.slint` & `FullscreenPlayerView.slint`)**:
   - `NowPlayingBar.slint` hid the Audio Output button behind `if !root.compact-width:`, making device selection inaccessible on narrower window widths.
   - `FullscreenPlayerView.slint` rendered `IconPaths.more-horiz` on the Audio Output button instead of `IconPaths.audio-output`.
   - `sync_audio_devices_to_ui` in `crates/app/src/main.rs` did not explicitly annotate a persisted device that is no longer present in the enumerated system device list.
3. **Lyrics Auto-Scroll & Font Sizing (`crates/settings`, `MainWindow.slint`, `FullscreenPlayerView.slint`, `SidePanel.slint`)**:
   - `LyricsSettings` in `crates/settings/src/lib.rs` had no persisted `lyrics_font_size` preference, and neither `SidePanel.slint` nor `FullscreenPlayerView.slint` shared a synchronized font-size setting or `"Ikuti Lirik"` auto-scroll recovery control.
4. **Blurry / Low-Resolution Album Artwork (`crates/app/src/artwork_loader.rs`)**:
   - `spawn_track_artwork_load` only called `fetch_and_decode_sized(url, 800)`, which failed or returned low-resolution thumbnails when provider URLs were missing or smaller than `500x500`, without inspecting embedded tags (`lofty`) or falling back to high-resolution metadata providers (Deezer, iTunes Search, MusicBrainz + Cover Art Archive).

---

## 2. Files Changed

- `crates/settings/src/lib.rs`: Added `pub lyrics_font_size: f32` (default `22.0`) to `LyricsSettings` (with `PartialEq` instead of `Eq`).
- `crates/ui/ui/MainWindow.slint`: Added `in-out property <float> lyrics-font-size: 22.0;` and `callback set-lyrics-font-size(float);`, wired to both `SidePanel` and `FullscreenPlayerView`.
- `crates/ui/ui/components/FullscreenPlayerView.slint`:
  - Added `lyrics-font-size` and `set-lyrics-font-size(float)` bindings.
  - Replaced `IconPaths.more-horiz` with `IconPaths.audio-output` on the Audio Output button.
  - Added `"Ikuti Lirik"` pill button (shown when manual scroll pauses auto-follow) and `A-`/`A+` font-size buttons.
  - Added reactive `following-active` scroll restore inside `lyr-flick` (`350ms` `ease-out` animation, `3s` manual-scroll pause, click-to-seek).
- `crates/ui/ui/components/SidePanel.slint`:
  - Added `active-lyric-index`, `lyrics-font-size`, and `set-lyrics-font-size(float)`.
  - Added `sp-lyr-flick` auto-scroll (`350ms` `ease-out`) centering the active line, `3s` `lyrics-user-scrolling` pause timer, `"Ikuti Lirik"` resume pill, `A-`/`A+` font-size controls, and larger responsive font sizes (`max(16px, ...)` active / `max(14px, ...)` inactive).
- `crates/ui/ui/components/NowPlayingBar.slint`:
  - Removed the `if !root.compact-width:` guard on the Audio Output button so it remains accessible at all window widths.
- `crates/app/Cargo.toml`: Added `lofty.workspace = true`.
- `crates/app/src/artwork_loader.rs`:
  - Added `#[derive(Debug)]` to `DecodedArtwork`.
  - Added `ArtworkMetadataQuery`, `ArtworkResolution`, `extract_embedded_artwork` (via `lofty`), `ArtworkPipeline::resolve_high_res`, `metadata_matches`, `upgrade_itunes_artwork_url`, `artwork_meta_key`, and unit tests.
- `crates/app/src/main.rs`:
  - Wired `on_set_lyrics_font_size` (clamped `14.0..=34.0`) and persisted `lyrics_font_size` in `apply_initial_state`.
  - Updated `sync_audio_devices_to_ui` to surface unavailable persisted devices as `"{sel} (Tidak Tersedia)"`.
  - Updated `spawn_track_artwork_load` to call `pipeline.resolve_high_res(&query, 1000, cancel)` with cancellation guards and construct `slint::Image` on the Slint event loop thread.

---

## 3. Architecture & Data Flow

1. **Lyrics Synchronization**:
   - `PlaybackController` remains the single source of truth for playback position (`position_ms`).
   - Both `FullscreenPlayerView` and `SidePanel` bind to the same `lyrics-lines`, `lyrics-synced`, `lyrics-state`, `active-lyric-index`, and `lyrics-font-size` properties on `MainWindow`.
   - When `active-lyric-index` updates, `Flickable` animates `viewport-y` (`350ms`, `ease-out`) unless `user-scrolling` is active (`3s` timer), and clicking any synced line triggers `seek-to-ms(line.time-ms)` and re-enables auto-follow.
2. **Audio Output Selection**:
   - `NowPlayingBar` (all widths) and `FullscreenPlayerView` (`IconPaths.audio-output`) open the Audio Output panel (`SidePanel` Audio tab) where devices, backend (`Shared` vs `WASAPI Exclusive`), sample rate/format, `BitPerfectStatus`, and unavailable persisted devices (`(Tidak Tersedia)`) are displayed.
   - Switching output devices preserves playback position through the existing `PlaybackController` / `AppController` flow.
3. **High-Res Artwork Pipeline**:
   - On track change (`SourceKind::Local` passes `local_path`), `spawn_track_artwork_load` immediately clears stale artwork, cancels any prior in-flight load via `CancellationToken`, and executes `ArtworkPipeline::resolve_high_res` asynchronously.
   - `slint::Image` is constructed on the UI thread inside `slint::invoke_from_event_loop` only if `!cancel.is_cancelled()`.

---

## 4. Artwork Providers & Fallback Order

`ArtworkPipeline::resolve_high_res` resolves artwork in the following deterministic priority order:

1. **Embedded Artwork (`lofty`)**: Reads front cover / picture frames from local audio files.
2. **Provider / Source URL**: Upgrades known thumbnail URLs (e.g. YouTube `lh3.googleusercontent.com` / `ytimg.com` to `w1200-h1200`) and accepts images with dimensions `>= 500x500`.
3. **Metadata Disk Cache**: Checks cached high-res image keyed by normalized `artist | album | title` (`artwork_meta_key`).
4. **Deezer Public API**: Queries `https://api.deezer.com/search` with metadata matching (`metadata_matches`) and fetches `cover_xl` (`1000x1000`).
5. **iTunes Search API**: Queries `https://itunes.apple.com/search` with metadata matching and upgrades `artworkUrl100` to `1000x1000bb` (`upgrade_itunes_artwork_url`).
6. **MusicBrainz + Cover Art Archive**: Queries MusicBrainz recording/release search and fetches `front-1200` from `coverartarchive.org`.
7. **Graceful Fallback**: If a low-res provider image (`< 500x500`) was decoded and all high-res fallbacks fail, returns the decoded image with `is_high_res = false` (never upscaling and falsely marking `is_high_res = true`), or returns an error leaving the UI placeholder intact.

---

## 5. Audio Output & Lyrics Sync Behavior

- **Implemented**:
  - Accessible Audio Output trigger on `NowPlayingBar` at all widths and dedicated `audio-output` icon on `FullscreenPlayerView`.
  - Unavailable persisted device annotation (`"{sel} (Tidak Tersedia)"`).
  - Synchronized `lyrics-font-size` (`14.0..=34.0`, default `22.0`) persisted in `settings.toml` (`LyricsSettings`).
  - `350ms` smooth auto-scroll, `3s` manual-scroll pause, `"Ikuti Lirik"` resume button, `A-`/`A+` buttons, and click-to-seek in both `FullscreenPlayerView` and `SidePanel`.
- **Untouched / Preserved**:
  - Google authentication, session management, and `youtube_webview.rs` were not modified.
  - Core `playback` engine and `audio-engine` / `audio-output` backends were not replaced.

---

## 6. Verification & Observed Test Results

All checks below were executed **after the final code edit**:

| Check | Command | Result | Status |
|---|---|---|---|
| Formatting | `cargo fmt --all -- --check` | Exit code 0 | **Passed (Verified)** |
| Lints | `cargo clippy --workspace --all-targets -- -D warnings` | Exit code 0 | **Passed (Verified)** |
| Workspace Tests | `cargo test --workspace` | **95 passed, 0 failed, 4 ignored** | **Passed (Unit-tested)** |
| Release Build | `cargo build --release -p bitchord-app` | Exit code 0 (`target\release\bitchord.exe`) | **Passed (Verified)** |
| Live Windows Launch | `Start-Process D:\bitcord-rs\target\release\bitchord.exe` + screenshot | `PID=2944`, `Responding=True`, `Title=RustCord`, `1936x1066` rendered with Home feed, artwork, and `NowPlayingBar` Audio Output icon | **Passed (Live-tested)** |

*New `artwork_loader` unit tests verified in `cargo test --workspace`*:
- `artwork_loader::tests::metadata_matching_and_itunes_upgrade_reject_unrelated_releases` — **ok**
- `artwork_loader::tests::resolve_high_res_uses_metadata_cache_and_never_fabricates_hires` — **ok**

---

## 7. Remaining Limitations & Hardware Verification Items

- **Not Tested (Live Interactive Playback / Network Fallbacks)**:
  - Live interactive clicking through `FullscreenPlayerView` lyrics scroll, `A-`/`A+`, `"Ikuti Lirik"`, and live network calls to Deezer / iTunes / MusicBrainz Cover Art Archive during active track playback were not automated in the live GUI smoke launch (the 4 ignored tests in the workspace are existing hardware/live-network gated tests).
- **Requires Physical Audio Hardware Verification**:
  - `BitPerfectStatus::Verified` and physical WASAPI Exclusive bit-exact output (`24-bit/192 kHz` or external DAC sample-rate switching) are **not** claimed and still require physical DAC + loopback/analyzer verification.
