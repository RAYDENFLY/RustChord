# Phase 2 — Album Artwork Implementation Report

**Date:** 2026-12-21  
**Workspace:** `D:/bitcord-rs/`

---

## 1. Root Causes Fixed

1. `AppController._artwork_cache` was initialized but unused.
2. `source_tracks_to_ui()` hardcoded `artwork: Image::default(), has_artwork: false`.
3. `NowPlayingBar.slint` and `MiniPlayerWindow.slint` rendered only static `IconPaths.songs` vector icons with no `<Image />` elements.
4. No image decoding crate was present to decode JPEG, PNG, or WebP bytes into `slint::Image`.

---

## 2. Changes Implemented

- **Workspace Dependency (`Cargo.toml`, `crates/app/Cargo.toml`):**
  - Added pure-Rust `image = { version = "0.25", default-features = false, features = ["jpeg", "png", "webp"] }`.
- **Async Artwork Pipeline (`crates/app/src/artwork_loader.rs`):**
  - `decode_artwork_rgba()` decodes JPEG, PNG, and WebP bytes, enforces an 8 MiB size cap, bounds dimensions to `600×600` to keep RAM low, and converts to `slint::SharedPixelBuffer<slint::Rgba8Pixel>`.
  - `ArtworkPipeline` checks `ArtworkCache` first (covering local library embedded artwork keys and previously fetched URLs), then fetches remote URLs over `ProxyRouter` with bounded concurrency (`Semaphore(4)`), 10s timeout, and cancellation support.
- **Slint & App Bindings (`NowPlayingBar.slint`, `MiniPlayerWindow.slint`, `MainWindow.slint`, `main.rs`):**
  - Added `track-artwork` + `has-track-artwork` properties and `<Image image-fit: cover; />` with `IconPaths.songs` fallback.
  - Wired `spawn_track_artwork_load` on track change (updating `MainWindow` and `MiniPlayerWindow`) and `spawn_search_artwork_loads` for search results (updating `VecModel<SearchResultItem>` rows asynchronously without blocking the UI thread).

---

## 3. Verification Results

- `cargo fmt --all -- --check`: **PASS**
- `cargo clippy -p bitchord-app -p bitchord-ui --all-targets -- -D warnings`: **PASS**
- `cargo test -p bitchord-app -p bitchord-library`: **10 passed, 0 failed** (`bitchord-app` 8/8 including `decodes_png_jpeg_and_webp_and_rejects_invalid_bytes` and `artwork_pipeline_serves_cached_entry_without_network`; `bitchord-library` 2/2).
