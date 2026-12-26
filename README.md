# RustChord

<p align="center">
  <img src="assets/icons/rustcord-512.png" width="128" alt="RustCord Logo">
</p>

**A lightweight, native Rust music player built for audio quality, performance, and freedom.**

[![License: GPL-3.0](https://img.shields.io/badge/License-GPL--3.0-blue.svg)](LICENSE)
[![Language: Rust](https://img.shields.io/badge/Language-Rust%202024-orange.svg)](Cargo.toml)
[![UI: Slint](https://img.shields.io/badge/UI-Slint%201.19-green.svg)](crates/ui/Cargo.toml)

RustChord is an independent, open-source desktop music player built primarily with **Rust** and **[Slint](https://slint.dev/)**. It is designed as a native alternative to browser-based and Electron-based music players—focusing on low runtime overhead, clean audio decoding, configurable DSP, and an extensible source architecture.

> [!NOTE]
> **Independence Notice:** RustChord is an independent community project with its own Rust architecture, audio engine, playback pipeline, and desktop UI. It is **not** an official BitChord release, official continuation, or affiliated product.

---

## Table of Contents

- [Disclaimer](#disclaimer)
- [Features](#features)
- [Performance & Memory Usage](#performance--memory-usage)
- [Architecture](#architecture)
- [Technology Stack](#technology-stack)
- [Screenshots](#screenshots)
- [Installation](#installation)
- [Build from Source](#build-from-source)
- [Community & Support](#community--support)
- [Credits & Acknowledgements](#credits--acknowledgements)
- [License](#license)

---

## Disclaimer

- RustChord is an **independent third-party project**.
- It is **not** affiliated with, endorsed by, or sponsored by Google, YouTube Music, Deezer, Discord, Telegram, BitChord, or any of their parent companies.
- RustChord does **not** operate a centralized media-hosting service. It plays local audio files and connects to user-configured third-party providers or BitChord-compatible Addons.
- Streaming availability depends on each provider, user authentication, API compatibility, and applicable terms of service. Permanent access to any third-party service is not guaranteed.
- RustChord does **not** claim to bypass advertisements, DRM, or platform restrictions.
- Users are solely responsible for ensuring that their use of RustChord and any connected sources complies with applicable laws and third-party terms of service.

---

## Features

Statuses reflect the current codebase (`v0.2.0`):

### Native Desktop Experience (Style Matrix: Glass vs Clean)
| Feature | Glass (Klasik) | Clean | Notes |
|---|---|---|---|
| Native Rust + Slint desktop UI | **Implemented** | **Implemented** | Shared `MainWindow` state, zero inactive shell instances |
| Live style switch (`Ctrl+Shift+T`, Header, Settings, Tray) | **Implemented** | **Implemented** | `200ms` crossfade, zero restart, preserves playback & queue |
| Navigation shell | Floating icon sidebar (`64px`) | Collapsible sidebar (`232px` / `72px`) + `56px` sticky header | Persisted `sidebar_collapsed` |
| Color & accent customization | Fixed `#000000 → #4C0909` liquid glass | Dark / Light / System + 6 accents + Cover-adaptive + Density + Font scale | Persisted in `settings.toml` (`UiPreferences`) |
| Home & Track lists | `4×4` Recents + `150px` shelves | Filter chips + `2×4` Recents + `168px` shelves + `52px` table | Shared `ContentArea` models |
| Artist / Album / Playlist pages | Desaturated hero backdrop | Flat `200px` cover header (`36px` bold title) | Shared `ArtistPageUiModel` / `CollectionPageUiModel` |
| Fullscreen Player & Mini Window | Blurred ambient + `170px` glass mini | Solid + `<=10%` static cover tint + `150px` (`72px` cover) flat mini | Shared `FullscreenPlayerView` & `MiniPlayerWindow` |
| Custom macOS-style frameless title bar | **Implemented** | **Implemented** | `no-frame: true`, traffic-light controls, Win32 drag/resize |
| Dedicated Search page & persistent history | **Implemented** | **Implemented** | Recent search query chips & played items in SQLite |
| Synced lyrics & Autoplay queue | **Implemented** | **Implemented** | Monotonic `Instant` sync, LRCLIB / YT Music / Lyrics.ovh / Local |
| Queue, autoplay & resilient track switching | **Implemented** | Manual queue + YouTube Music radio autoplay, generation-guarded `Next`/`Prev`/`Play` recovery with 10s timeout & retry |

### Music Sources
| Feature | Status | Notes |
|---|---|---|
| Local music library | **Implemented** | Folder scanning (`lofty` + `walkdir`), metadata indexing, embedded cover extraction |
| BitChord-compatible HTTP Addons | **Implemented** | 3-endpoint JSON protocol, multi-addon management, ECDSA P-256 auth foundation |
| YouTube Music Innertube (`WEB_REMIX`) | **Implemented** | Home feed, search, continuation pagination, radio/autoplay |
| Google account login (on-demand WebView2) | **Implemented** | Windows WebView2 session capture stored with Windows DPAPI |
| Proxy routing (HTTP / HTTPS / SOCKS5) | **Implemented** | Global and per-source proxy overrides via `ProxyRouter` |
| YouTube Music PoToken / BotGuard & SABR | **In Progress** | Player cipher (`boa_engine`) implemented; full BotGuard/SABR transport incomplete |
| Official closed Addon attestation servers | **In Progress** | Some third-party Addons require closed attestation services unavailable in open-source builds |

### Audio Engine & DSP
| Feature | Status | Notes |
|---|---|---|
| Symphonia + Opus decoding | **Implemented** | `symphonia 0.6.1` + `symphonia-opus 0.1.3` (FLAC, WAV, MP3, AAC/M4A, Ogg Vorbis, WebM/Opus) |
| Progressive HTTP Range streaming | **Implemented** | Bounded streaming transport without downloading full files upfront |
| 10-band Graphic EQ & Parametric EQ | **Implemented** | RBJ biquad filters, Auto-Preamp, AutoEQ profile import |
| Loudness compensation, Peak Limiter, Crossfade | **Implemented** | Integrated into the `bitchord-audio-engine` DSP pipeline |
| FFmpeg / librempeg secondary decoder fallback | **Planned** | Documented in architecture; not yet integrated into the build |

### Audio Output
| Feature | Status | Notes |
|---|---|---|
| CPAL Shared output & device enumeration | **Implemented** | Cross-platform `cpal 0.18.2` backend with lock-free `ringbuf` SPSC buffer |
| Windows WASAPI Exclusive mode | **Implemented** | Format negotiation, per-device profiles, and `rubato` off-callback resampling |
| Physical hardware Bit-Perfect verification | **Planned** | Software reports `BitPerfectStatus::PossibleUnverified`; physical DAC/loopback capture not yet verified |

### Music Experience
| Feature | Status | Notes |
|---|---|---|
| Multi-provider lyrics (LRCLIB, YouTube Music, Lyrics.ovh, local `.lrc`) | **Implemented** | Synced LRC, Enhanced LRC, TTML, plain-text, instrumental detection, disk cache |
| High-resolution artwork pipeline & disk cache | **Implemented** | Embedded (`lofty`) → Provider URL → Cache → Deezer → iTunes → MusicBrainz/CAA |
| Favorites, playlists, and listening history | **Implemented** | SQLite persistence via `rusqlite` (`winsqlite3`) |

### Integrations
| Feature | Status | Notes |
|---|---|---|
| Windows Media Controls (SMTC) | **Implemented** | System transport controls and metadata via `souvlaki` |
| Discord Rich Presence | **Implemented** | Discord IPC (`\\.\pipe\discord-ipc-0..9` diagnostics, 17–20 digit App ID validation, auto-reconnect, live status in Settings) |
| Last.fm & ListenBrainz scrobbling | **Implemented** | Scrobble client and persistent outbox in `bitchord-storage` |
| Listen Together | **In Progress** | URL validation and session state scaffolding in `crates/integrations` |
| Discord Community Support | **Available** | Community server on [Discord](https://discord.gg/ga72jZQFba) |

---

## Performance & Memory Usage

One of RustChord's primary engineering goals is reducing desktop memory overhead compared with browser-hosted and Electron-based music players.

### Understanding Memory Metrics

- **Working Set:** Physical RAM currently mapped and resident for the process.
- **Private Bytes:** Committed private virtual memory attributed to the process (not shared with other processes).
- These metrics measure different aspects of memory allocation and **are not interchangeable**.

### Comparison Table

| Application | Architecture | Working Set | Private Bytes | Status |
|---|---|---:|---:|---|
| YouTube Music Browser | Browser (multi-process) | Not measured | Not measured | Pending |
| YouTube Music Electron | Electron (multi-process) | Not measured | Not measured | Pending |
| BitChord Desktop 1.8-beta1 | Electron | ~722 MB (reported) | Not measured | User observation (not independently benchmarked) |
| RustChord (`0.1.0` release, idle w/ home feed) | Native Rust + Slint | 132.55 MB | 228.98 MB | Measured on Windows 10/11 x64 (`2026-12-21`, 10s idle, 27 threads) |
| RustChord (`0.1.0` minimal idle baseline) | Native Rust + Slint | 75.74 MB | 127.24 MB | Previous idle measurement (22 threads) |

> [!IMPORTANT]
> Browser-based YouTube Music and Electron YouTube Music process trees were not measured in this environment and remain marked **Not measured**. The `~722 MB` figure for BitChord Desktop 1.8-beta1 is a user-reported observation rather than a controlled same-session benchmark.

### Working Set Comparison (Available Values Only)

```mermaid
xychart-beta
    title "Working Set Memory (MB) — Non-Controlled Comparison (Available Values Only)"
    x-axis ["BitChord 1.8-beta1 (User-Reported)", "RustChord Current Idle (w/ Feed)", "RustChord Previous Idle"]
    y-axis "Working Set (MB)" 0 --> 800
    bar [722, 132.55, 75.74]
```

---

## Architecture

RustChord is organized as an 11-crate Rust workspace:

```mermaid
flowchart TD
    App["crates/app (bitchord-app)\nOrchestration, Artwork Pipeline, WebView2 Auth"] --> UI["crates/ui\nSlint 1.19 Native UI & Motion"]
    App --> Settings["crates/settings\nTOML Config (%APPDATA%\\BitChord)"]
    App --> Playback["crates/playback\nPlaybackController & Queue"]
    App --> Streaming["crates/streaming\nAddon Client, Innertube, ProxyRouter"]
    App --> Library["crates/library\nLocal Scanner, ArtworkCache, M3U"]
    App --> Lyrics["crates/lyrics\nLRCLIB, YT, Lyrics.ovh, Local LRC"]
    App --> Storage["crates/storage\nSQLite (rusqlite / winsqlite3)"]
    App --> Integrations["crates/integrations\nSMTC, Discord RPC, Last.fm, ListenBrainz"]
    Playback --> AudioEngine["crates/audio-engine\nSymphonia 0.6.1, Opus, 10-Band EQ & DSP"]
    Playback --> AudioOutput["crates/audio-output\nCPAL Shared, WASAPI Exclusive, Rubato"]
    AudioEngine --> Streaming
```

- [`crates/app`](crates/app) — Desktop entry point (`bitchord`), `AppController`, artwork resolution pipeline, Win32 frameless window integration (`frameless_win`), and Windows WebView2 login helper.
- [`crates/ui`](crates/ui) — Native [Slint](https://slint.dev/) UI components, dark/light theme tokens, motion primitives, and `MiniPlayerWindow` / `FullscreenPlayerView`.
- [`crates/settings`](crates/settings) — Typed settings (`settings.toml`) and device audio profiles persisted under `%APPDATA%\BitChord`.
- [`crates/streaming`](crates/streaming) — `SourceResolver`, BitChord 3-endpoint Addon client, YouTube Music Innertube/player client (`boa_engine` cipher), and `ProxyRouter`.
- [`crates/audio-engine`](crates/audio-engine) — `Symphonia 0.6.1` + `symphonia-opus` decoders, progressive HTTP Range `MediaSource`, and DSP (10-band Parametric/Graphic EQ, Auto-Preamp, AutoEQ, Loudness, Limiter, Crossfade).
- [`crates/audio-output`](crates/audio-output) — `CPAL` Shared and Windows `WASAPI Exclusive` output backends, lock-free SPSC PCM ring buffer, and `rubato` resampling.
- [`crates/playback`](crates/playback) — Non-blocking `PlaybackController`, queue state, and playback lifecycle.
- [`crates/storage`](crates/storage) — SQLite storage (`winsqlite3`) for library metadata, playlists, favorites, history, and scrobble outbox.
- [`crates/library`](crates/library) — Local folder scanner (`lofty` + `walkdir`), bounded artwork cache, and playlist import/export.
- [`crates/lyrics`](crates/lyrics) — Multi-provider lyrics service (`LRCLIB`, YouTube Music, `Lyrics.ovh`, local `.lrc`) with rate limiting and disk caching.
- [`crates/integrations`](crates/integrations) — Windows SMTC (`souvlaki`), Discord Rich Presence, Last.fm, ListenBrainz, and Listen Together scaffolding.

---

## Technology Stack

- **Language:** Rust (Edition 2024)
- **UI Framework:** [Slint](https://slint.dev/) `1.19.0` (`backend-winit`, `renderer-femtovg`, `renderer-software`, `accessibility`)
- **Async Runtime:** `tokio` `1.43`, `tokio-util` `0.7`
- **Audio Decoding:** `symphonia` `0.6.1`, `symphonia-opus` `0.1.3`
- **Audio Output & DSP:** `cpal` `0.18.2`, `rubato` `5.1.1`, `ringbuf` `0.6`, `windows` `0.62` (WASAPI / COM / DPAPI)
- **Networking & Serialization:** `reqwest` `0.12` (TLS + SOCKS5), `serde` `1.0`, `serde_json` `1.0`, `toml` `0.8`
- **Metadata & Media:** `lofty` `0.26.0`, `image` `0.25`, `walkdir` `3.1.1`, `rusqlite` `0.29` (`winsqlite3`)
- **JavaScript & WebView:** `boa_engine` `0.22` (player cipher evaluation), `webview2-com` `0.39.1` (on-demand Google sign-in)
- **OS & Ecosystem Integrations:** `souvlaki` `0.9.3` (SMTC), `p256` `0.13`, `sha1`, `sha2`, `md-5`

---

## Screenshots

The user interface is independently implemented in Slint and visually inspired by community desktop music player designs.

<!--
Add verified RustChord screenshots to docs/screenshots/ and embed them here, for example:
![RustChord Home](docs/screenshots/home.png)
![RustChord Fullscreen Player](docs/screenshots/fullscreen.png)
-->

*Screenshots will be added once finalized release captures are committed to the repository.*

---

## Installation

### Windows Installer (Recommended)
1. Download `RustCord-Setup-0.1.0.exe` from the [Releases](../../releases) page.
2. Run the installer (per-user installation under `%LOCALAPPDATA%\Programs\RustCord`, no administrator privileges required).
3. **SmartScreen Notice:** Because the `.exe` is not digitally signed, Windows SmartScreen may show a warning. Click **"More info"** and then **"Run anyway"**.

### Portable ZIP
1. Download `RustCord-0.1.0-portable.zip` and extract it to any folder.
2. Run `rustcord.exe`.
3. Note: User settings, SQLite library, cache, and DPAPI-encrypted sessions are stored under `%APPDATA%\BitChord`.

### Verify Downloads
Compare SHA256 hashes against `checksums.txt` included in each release:
```powershell
Get-FileHash .\RustCord-Setup-0.1.0.exe -Algorithm SHA256
```

---

## Build from Source

### Prerequisites

- **Rust toolchain** (stable, supporting Rust Edition 2024)
- **Windows 10 / 11 x64** (primary target; modular architecture allows future Linux/macOS support)
- Visual Studio C++ Build Tools / Windows SDK (required by native Windows crates)

### Commands

> [!NOTE]
> The Cargo package and executable are currently named `bitchord-app` / `bitchord.exe` for workspace compatibility.

```bash
git clone <repository-url>
cd <repository-folder>
cargo build --release -p bitchord-app
```

Run the application in debug mode or execute the workspace test suite:

```bash
cargo run -p bitchord-app
cargo test --workspace
```

The compiled release binary will be located at `target\release\rustcord.exe`. To build the Windows installer, portable ZIP, and `checksums.txt` locally:

```powershell
.\scripts\build-release.ps1
```

---

## Community & Support

Join the RustChord Discord community to discuss development, report bugs, share feedback, test audio quality and device compatibility, and follow progress:

- **Discord Community:** [Join RustChord Discord](https://discord.gg/ga72jZQFba)

### Support RustChord

If you would like to support ongoing maintenance, testing, infrastructure, and future improvements:

- **Saweria:** [saweria.co/raydenfly](https://saweria.co/raydenfly)
- **Tako:** [tako.id/rayextended/gift](https://tako.id/rayextended/gift)

> Donations are entirely optional—RustChord remains free and open-source to use. Contributions support RustChord development directly, do not represent donations to upstream or inspiration projects, and do not grant ownership or special control over the project.

---

## Credits & Acknowledgements

- **Original BitChord Project:** [kushagrasinghx/BitChord](https://github.com/kushagrasinghx/BitChord) — acknowledged for pioneering the BitChord ecosystem and Addon protocol direction that inspired RustChord's compatibility goals.
- **Design Inspiration:** [Bntagaaa/BitChord-Desktop-Revived](https://github.com/Bntagaaa/BitChord-Desktop-Revived) — acknowledged as a visual and desktop layout reference. RustChord is an independent Rust implementation with its own codebase, Slint UI, media engine, and playback pipeline.
- **Lyrics Providers:** [LRCLIB](https://lrclib.net/) and [Lyrics.ovh](https://lyrics.ovh/) for open lyric lookup support.
- **Third-Party Dependencies:** Grateful thanks to the maintainers of Rust, Slint, Symphonia, CPAL, Rubato, Tokio, Reqwest, Lofty, Rusqlite, Boa, Souvlaki, and all other crates listed in [`Cargo.toml`](Cargo.toml).

---

## License

RustChord is licensed under the **GNU General Public License v3.0** (`GPL-3.0-only`). See [`LICENSE`](LICENSE) for full terms. Third-party dependencies remain subject to their respective open-source licenses.
