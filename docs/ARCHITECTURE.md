# BitChord Desktop — Architecture & Technology Selection

> **Phase 0 Deliverable** | Target Toolchain: `rustc 1.100.1` / `cargo 1.100.1` | Primary Target: Windows 10/11 (`x86_64-pc-windows-msvc`), modularized for future Linux and macOS support.

---

## 1. Native Rust GUI Framework Comparison

We evaluated the three candidate native Rust GUI frameworks against the seven required criteria, with particular emphasis on achieving an **Apple Music Desktop-inspired** interface (crisp typography, large artwork, smooth state transitions, low idle resource usage, and zero WebView).

| Criterion | **Slint (`1.19.0`)** | **Iced (`0.14.0`)** | **egui / eframe (`0.38.1`)** |
| :--- | :--- | :--- | :--- |
| **Visual Flexibility** | **High.** Declarative `.slint` DSL with custom `Path`, `Clip`, `BorderRadius`, gradients, shadows, Skia/FemtoVG/WGPU backends, and crisp text rendering. | **Medium-High.** Pure Rust `wgpu`/`tiny-skia` widgets, custom `Canvas` and `Shader` support, though complex layered styling requires verbose container nesting. | **Low-Medium.** Immediate-mode layout makes pixel-accurate Apple Music spacing, typography hierarchy, and custom scrollables noticeably harder; tends to look like a developer tool. |
| **Desktop-Native Interaction** | **High.** Native Win32/Winit windowing, AccessKit accessibility, IME, HiDPI scaling, keyboard focus chains, and mouse/touchpad smooth scrolling. | **Medium-High.** Winit-based windowing, good HiDPI, keyboard events; accessibility and multi-window/tray coordination require manual plumbing. | **Medium.** Good mouse/keyboard input, weaker native accessibility, text selection, and IME compared to retained-mode toolkits. |
| **Performance & Idle CPU** | **Excellent.** Retained-mode scene graph; redraws only on property changes or active animations. Ideal for a background music player. | **Very Good.** Reactive Elm update loop; redraws only on messages/subscriptions. | **Moderate.** Immediate-mode frame rebuilds; continuous repaints during subtle hover/progress animations can spike idle GPU/CPU usage. |
| **Animation Support** | **Excellent.** First-class declarative `animate` blocks, easing curves (`ease-in-out`, cubic-bezier), and `states`/`transitions`. | **Moderate.** Possible via `iced::animation` or manual `Subscription` frame ticks, but noticeably more boilerplate. | **Basic.** `ctx.animate_value_with_time` works for simple floats, not structured layout transitions. |
| **Windows Compatibility** | **Excellent.** Mature Win32 + Skia/FemtoVG/WGPU support on Windows 10/11, including software fallback. | **Good.** `wgpu` (DX12/Vulkan) with `tiny-skia` fallback; occasional GPU driver quirks on older Windows setups. | **Good.** `glow` (OpenGL) or `wgpu` via `eframe`. |
| **Maintainability** | **High.** Clean separation between `.slint` presentation files and Rust view-models; compile-time type-checked bindings via `build.rs`. | **High.** 100% Rust with strong type safety, though `0.x` breaking changes (`0.13` → `0.14`) require periodic migration. | **Medium.** Large immediate-mode `ui()` functions become hard to maintain as views grow. |
| **Music-Player Polish** | **Best fit.** Effortlessly achieves Apple Music's clean sidebar, album grid, smooth hover states, and now-playing bar. | **Strong runner-up.** Capable, especially for pure-Rust fans, but requires more custom widget code for Apple Music polish. | **Weakest fit** for consumer media-player aesthetics. |

### Selected Framework: **Slint (`1.19.0`)**

**Reasoning:**
1. **Visual & Animation Fidelity:** Slint's declarative `animate` system, Skia/FemtoVG rendering, and `Clip`/`BorderRadius` primitives directly support Apple Music Desktop's clean typography, large rounded-square artwork, and smooth hover/panel transitions.
2. **License Alignment:** Slint is dual-licensed under **GPLv3** and commercial/royalty-free licenses. Because BitChord is **GPL-3.0**, Slint's GPLv3 license integrates with zero licensing friction.
3. **Low Idle Overhead:** Retained-mode rendering ensures <1% CPU when minimized or sitting static on a track, solving Electron's memory/CPU bloat.
4. **Clean Decoupling:** `.slint` files live in `crates/ui`, strictly separated from `crates/audio-engine`, `crates/playback`, and `crates/library`.

*(Note: Should any unforeseen Slint limitation arise for a custom visualizer or virtualized table, `Slint` supports embedding custom WGPU/software pixel buffers directly into `Image` elements.)*

---

## 2. Dependency Compatibility Assessment

All core crates below are compatible with `rustc 1.100.1` and `x86_64-pc-windows-msvc`:

| Domain | Crate & Target Version | Role | Compatibility & Notes |
| :--- | :--- | :--- | :--- |
| **Async Runtime** | `tokio` (`1.x`, `rt-multi-thread`, `sync`, `time`, `fs`) | Background tasks, networking, timers | Industry standard; must **never** be called on the real-time audio callback thread. |
| **GUI** | `slint` (`1.19.0`, `backend-winit`, `renderer-skia` / `femtovg`) | Native Rust UI | Compiles `.slint` via `slint-build` in `build.rs`. |
| **Audio Decoding** | `symphonia` (`0.6.1`, `all-codecs` / `aac`, `flac`, `mp3`, `vorbis`, `alac`, `pcm`, `wav`, `isomp4`, `ogg`) | Pure-Rust demuxing & decoding | Covers FLAC, MP3, AAC/M4A, ALAC, OGG/Vorbis, WAV. Opus requires `symphonia-adapter-libopus` or `audiopus`. |
| **Audio Output (Cross-platform)** | `cpal` (`0.15+`) | Shared-mode WASAPI (Win), CoreAudio (macOS), ALSA/PipeWire (Linux) | Reliable cross-platform output; handles device enumeration & hot-plugging. |
| **Bit-Perfect Output (Windows)** | `wasapi` (`0.28.0`) | WASAPI Exclusive mode (`ShareMode::Exclusive`) | Pure Rust Win32 COM wrapper; replaces `BitChord-PC`'s `wasapi_exclusive.cpp` + Media Foundation loopback hack. |
| **Resampling** | `rubato` (`0.16+`) | High-quality sample-rate conversion | Needed in shared mode when track sample rate != OS mixer rate. |
| **Metadata & Art** | `lofty` (`0.26.0`) | Read/write ID3v2, Vorbis/FLAC, MP4, APE tags & cover art | Pure Rust; replaces `mediaTags.ts`, `FlacTagger`, and `Mp4Tagger`. |
| **Persistence** | `rusqlite` (`0.44.0`, `bundled`) | Local SQLite library, playlists, queue, scrobble retry | `bundled` compiles SQLite statically—zero external DLLs on Windows. |
| **Serialization** | `serde` (`1.x`), `serde_json`, `toml` | Settings, IPC/API payloads, manifests | Standard. |
| **Networking** | `reqwest` (`0.12+`, `rustls-tls`, `socks`, `stream`) | Innertube, Addons, Lyrics, Last.fm, ListenBrainz, Proxy | `socks` feature provides native HTTP/SOCKS5 proxy support. |
| **Logging** | `tracing` + `tracing-subscriber` + `tracing-appender` | Structured logging & rolling crash/diagnostic logs | Writes to `AppData/Local/BitChord/logs/`. |
| **OS Media Controls** | `souvlaki` (`0.2.0`) | Windows SMTC, Linux MPRIS, macOS `MPNowPlayingInfoCenter` | Replaces Chromium's `navigator.mediaSession`. |
| **System Tray** | `tray-icon` (`0.19+`) | Native Windows tray icon & context menu | Pairs with `winit`/Slint event loop. |
| **Discord IPC** | `discord-rich-presence` (`0.2+`) | Official local Discord IPC (`\\?\pipe\discord-ipc-*`) | Safe, ToS-compliant alternative to user-token gateway spoofing. |

---

## 3. Rust Workspace Structure

```text
bitchord-desktop/
├── Cargo.toml                  # Workspace manifest (resolver = "2", shared deps, GPL-3.0)
├── README.md
├── LICENSE                     # GPL-3.0
├── docs/                       # Audit, Addon protocol, Streaming & Source architecture, Roadmap
├── upstream/                   # Tracked read-only upstream references (BitChord, BitChord-PC)
├── crates/
│   ├── app/                    # Binary entry point, wiring, Tokio runtime, Slint event loop, SMTC/tray
│   ├── ui/                     # Slint (.slint) views, design tokens, themes, Rust view-models
│   ├── settings/               # Typed AppSettings, TOML/JSON persistence, theme/audio/source prefs
│   ├── streaming/              # Phase 2: MusicSource trait, AddonClient/Auth, ProxyRouter, Innertube WEB_REMIX, SourceResolver
│   ├── audio-engine/           # Phase 3: Symphonia progressive decoder, HTTP Range reader, ring buffer, DSP, CPAL/WASAPI
│   ├── playback/               # Phase 3: PlaybackController, unified queue, shuffle/repeat, sleep timer
│   ├── storage/                # Phase 2/5: SQLite (sources/secrets/playlists/cache/retry queues)
│   ├── metadata/               # Phase 5: Lofty tag & artwork extraction, bounded LRU artwork cache
│   ├── library/                # Phase 5: Local folder scanner as an additional MusicSource
│   └── integrations/           # Phase 6: Discord IPC, Last.fm, ListenBrainz, Lyrics providers, Spotify import
├── assets/
│   ├── icons/                  # App icon (.ico), monochrome vector UI icons
│   ├── fonts/                  # Bundled fallback UI fonts
│   └── artwork/                # Default album placeholder
├── tests/                      # Workspace integration tests
└── scripts/                    # Build, packaging, and Windows installer scripts
```

**Core Architectural Invariants:**
- **Source-Agnostic Playback:** `audio-engine` and `playback` never depend on `Innertube` or `AddonClient`; they consume a unified `ResolvedStream` contract (see [STREAMING_ARCHITECTURE.md](STREAMING_ARCHITECTURE.md)).
- **First-Class Online Ecosystem:** YouTube Music (`Innertube`) and 3-endpoint JSON Addons (`ADDON_PROTOCOL.md`) are primary sources; local files plug in via the same `MusicSource` trait.
- **Strict Memory Discipline:** No permanent Chromium/Electron runtime, bounded 1–4 MiB HTTP chunk buffers, lazy/bounded artwork LRU, cancellation of obsolete searches, and zero idle polling.
- **Strict UI Decoupling:** `ui` never touches `audio-engine`, `storage`, or `reqwest` directly; it dispatches `AppCommand`s and binds to reactive view-model snapshots.

---

## 4. Decoupled Audio Engine Architecture

```text
[UI / PlaybackController]
        │  AudioCommand (Load, Play, Pause, Seek, SetVolume, SetEq, SetDevice)
        ▼
[Decoder / Mixer Thread]  ──(Symphonia + Optional Rubato + DspChain)──▶ [SPSC RingBuffer (f32)]
        │                                                                        │
        │  AudioEvent (PositionTick, TrackEnded, Buffering, Error, DeviceLost)   ▼
        ▼                                                              [OS Audio Callback Thread]
[PlaybackController]                                                    (CPAL Shared OR WASAPI Exclusive)
```

1. **Real-Time Safety:** The OS audio callback thread performs **no** heap allocations, **no** file/network I/O, **no** mutex locks, and **no** decoding—it only reads interleaved `f32` frames from the SPSC `ringbuf` (and applies hardware/software volume).
2. **Gapless & Crossfade:** The decoder thread holds `active_decoder` and `next_decoder`. For gapless playback, when `active_decoder` hits EOF and formats match, it seamlessly pulls samples from `next_decoder` into the same ring buffer. For crossfade, both decoders mix with an equal-power curve over `N` seconds.
3. **Bit-Perfect Mode (Windows):** When enabled in settings and an eligible wired/USB DAC is selected, `audio-engine` opens `wasapi::Device` in `ShareMode::Exclusive`, bypasses `DspChain` (EQ/loudness/crossfade) and resampling, and matches the device's native sample rate/bit depth.
4. **Error Recovery:** Device disconnection (`AUDCLNT_E_DEVICE_INVALIDATED`) emits `AudioEvent::DeviceLost`, pauses cleanly, and falls back to the default output device without crashing the UI.

---

## 5. Apple Music Desktop-Inspired UI & Design Tokens

### 5.1 Main Window Layout
- **Left Sidebar (`220px` fixed width):** Translucent/tinted navigation rail with section headers:
  - *Apple Music / Discovery:* `Listen Now`, `Browse`, `Radio`
  - *Library:* `Recently Added`, `Artists`, `Albums`, `Songs`
  - *Playlists:* `All Playlists` + user playlist list
- **Top Navigation Bar (`52px` height):** Back/Forward history buttons, context-aware page title, centered/right-aligned Search input (`Ctrl+F`), and view controls (e.g., Grid/List toggle, Theme toggle, Settings).
- **Main Content Area (flexible):** Dynamic view host (Album Grid with 160–200px square artwork, Artist split-view, sortable Songs table with alternating subtle row hover, Playlist detail header with large artwork + Play/Shuffle CTAs).
- **Bottom Now Playing Bar (`76px` height):**
  - *Left:* 48×48 rounded-square (`6px`) album art, Track title (semibold), Artist name (muted).
  - *Center:* Shuffle, Previous, Play/Pause, Next, Repeat + thin scrubbable progress bar with `mm:ss` / `-mm:ss` timestamps.
  - *Right:* Volume slider + mute, Lyrics panel toggle, Up Next Queue panel toggle, Audio Output/Info button.
- **Optional Right Slide-Over Panel (`320px` width):** Hosts `Up Next` queue, `Lyrics`, `Track Info`, or `Audio Output & EQ` without leaving the current library view.

### 5.2 Design Tokens (Dark & Light Themes)

| Token | Dark Theme | Light Theme | Usage |
| :--- | :--- | :--- | :--- |
| `bg-window` | `#1C1C1E` | `#FFFFFF` | Main content background |
| `bg-sidebar` | `#161618` | `#F5F5F7` | Left navigation rail |
| `bg-bar` | `#242426` | `#FAFAFC` | Top & Now Playing bars |
| `bg-elevated` | `#2C2C2E` | `#FFFFFF` | Popovers, right panel, hover rows |
| `border-subtle` | `#FFFFFF14` | `#00000012` | 1px hairlines between regions |
| `text-primary` | `#F5F5F7` | `#1D1D1F` | Titles, active items |
| `text-secondary` | `#98989D` | `#6E6E73` | Artist names, timestamps, headers |
| `accent` | `#FA243C` | `#FA243C` | Active nav, play/shuffle CTA, progress fill |
| `radius-art` | `6px` / `8px` | `6px` / `8px` | Album artwork (avoid excessive 20px+ rounding) |
| `font-ui` | `Segoe UI Variable` / `Inter` | `Segoe UI Variable` / `Inter` | Clean sans-serif hierarchy (`13px` body, `24px` page title) |

---

## 6. Risks, External API Restrictions & Technical Blockers

1. **YouTube BotGuard / PoToken & SABR (High Risk):**
   - *Blocker:* YouTube Music stream resolution requires executing Google's obfuscated BotGuard VM (`bgutils-js` / `PoTokenWebView`) and player JS signature/n-param deobfuscation.
   - *Mitigation:* Phase 5 will evaluate either embedding a lightweight JS engine (`rquickjs` / `deno_core`) for EJS cipher solving + a minimal on-demand WebView2 helper for BotGuard/Google login, or delegating stream resolution to a local sidecar/addon protocol.
2. **Google & Spotify Authentication (Medium Risk):**
   - *Blocker:* Google rejects automated/non-browser sign-ins; Spotify's `pathfinder/v2` API is undocumented and relies on `sp_dc` cookies.
   - *Mitigation:* Keep Phase 1–4 100% functional offline/locally; in Phase 5–6, use an isolated ephemeral WebView2 login window strictly for OAuth/cookie capture (never for the main UI).
3. **Discord Rich Presence ToS (Policy Risk):**
   - *Blocker:* Upstream's user-token gateway spoofing violates Discord ToS.
   - *Mitigation:* Default to official local Discord IPC (`discord-rich-presence`).
4. **Automix / Karaoke ML Complexity (Scope Risk):**
   - *Blocker:* Porting Essentia + ONNX beat-tracking + Signalsmith Stretch is non-trivial.
   - *Mitigation:* Explicitly defer Automix/Karaoke to post-MVP after core playback, gapless, crossfade, EQ, and WASAPI Exclusive are rock-solid.
5. **GPL-3.0 Licensing Obligations (Compliance):**
   - *Requirement:* Retain `GPL-3.0` license, preserve upstream copyright notices, and ensure all dependencies (including Slint under GPLv3, `symphonia` MPL-2.0, `rusqlite` MIT, `cpal`/`wasapi` Apache-2.0/MIT) are GPL-3.0 compatible.


---

## 7. Stage 5–7 Workspace Additions

- **`crates/storage`**: SQLite (`winsqlite3`, WAL + foreign keys) persistence with schema migrations for `library_folders`, `tracks`, `favorites`, `playlists`, `playlist_tracks`, `listening_history`, `scrobble_outbox`, `search_history`, and `playback_session`.
- **`crates/library`**: Recursive incremental local library scanner (`lofty` + `walkdir`), bounded LRU/disk `ArtworkCache` (64-entry RAM / 512 disk files), synced/unsynced lyrics parser (LRC, Enhanced LRC, TTML, plain), M3U/M3U8 import/export, and `LocalLibrarySource` (`MusicSource`).
- **`crates/integrations`**: Last.fm (`api_sig` MD5), ListenBrainz, Windows Discord IPC (`\\?\pipe\discord-ipc-0..9`), Listen Together server URL validation, and Windows SMTC (`souvlaki`).
- **`crates/ui` & `crates/app`**: Synced lyrics click-to-seek, favorite toggle, `MiniPlayerWindow`, rotated diagnostics log (`bitchord.log`, 2 MiB max with secret redaction), GitHub Releases update checker with SHA-256 verification, and `scripts/installer.iss` for Windows 10/11 x64 packaging.
