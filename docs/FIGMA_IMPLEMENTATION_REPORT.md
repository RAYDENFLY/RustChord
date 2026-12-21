# Phase 3 — Figma to Slint Implementation Report

**Date:** 2026-12-21  
**Workspace:** `D:/bitcord-rs/`  
**Figma Source:** `MGp7sGbh71NSnw79bTAKMM` (`2001:5`, `2002:49`, `2006:258`, `2006:541`, `2006:617`)

---

## 1. Design Tokens & Components Implemented

- **`crates/ui/ui/tokens.slint`:**
  - Added Figma RustCord / BitChord dark theme tokens: `#000000` → `#4C0909` vertical gradient, `#000000BD` scrim, `#03030399` card surface, `#2B0000` active pill, `#2A1922`/`#704854` artwork frame, `#FFF4EF`/`#F5F5F5`/`#ACACAC`/`#C7A7AE`/`#787575` typography palette, `#1D1D1D` row divider, and `#342430`/`#593C48` transport buttons.
- **`crates/ui/ui/components/FullscreenPlayerView.slint` (New):**
  - Implements both **Fullscreen Mode (`2002:49`)** and **Lyrics Mode (`2006:258`)** with top drag-handle dismiss, `Layar penuh | Lirik` pill switcher, large/compact artwork container, `SEDANG DIPUTAR` hero typography, active lyric preview + `"Tampilkan Seluruh lirik >"` trigger, full scrollable click-to-seek synced lyrics, seek bar, live `KUALITAS AUDIO` + `OUTPUT` labels, and `48/64/48` transport controls.
- **`crates/ui/ui/components/ContentViews.slint`:**
  - **Home (`2001:5`):** Greeting header (`Halo, Selamat Pagi` + account name), `Home | Album | Playlist` pill tabs, 5-card featured artwork row, and 3-column music sections (`Dengarkan Lagi`, `Musik Untuk Kamu`, `Musik Hits`) fed asynchronously from `InnertubeClient::browse_home` + `ArtworkPipeline`.
  - **Settings (`2006:541`):** Account profile header above existing Addons, YouTube Music, Proxy, and Audio Output panels.
  - **Dark Theme Canvas:** Black-to-burgundy gradient while preserving Light Theme toggle.
- **`crates/ui/ui/components/NowPlayingBar.slint` & `crates/ui/ui/MainWindow.slint`:**
  - Clickable artwork container & Fullscreen toggle button (`⛶`) opening `FullscreenPlayerView`.
  - All existing Sidebar, TopBar, Equalizer, SidePanel, MiniPlayer, Addon, Proxy, and YouTube Auth callbacks preserved.
