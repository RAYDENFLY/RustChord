# BitChord Desktop (Native Rust) — Project Audit

> **Phase 0 Deliverable** | Audited on `2026-12-20` against local clones in `upstream/BitChord` and `upstream/BitChord-PC`.  
> Every finding below was verified directly in source files, build manifests, and dependency lockfiles—not inferred from README claims.

---

## 1. Primary Upstream: `BitChord` (Android)

**Repository:** `https://github.com/kushagrasinghx/BitChord` (`upstream/BitChord`)  
**Version:** `1.11.1` (`bitchordVersionCode = 47` in `build.gradle.kts`)  
**License:** **GNU General Public License v3.0 (GPLv3)** (`LICENSE`, FSF Version 3, 29 June 2007).  
Native/JNI components under `app/src/main/cpp/` and `app/src/main/java/com/music/bitchord/playback/audio/bitperfect/` carry additional notices for Apache-2.0 (`oboe`), LGPL-2.1 (`libusb`), LGPL-3.0 (`exclusive_output.cpp`, `usb_transport.cpp`), and MIT (`signalsmith-stretch`, `signalsmith-linear`, Beat This! ONNX).

### 1.1 Gradle Module Architecture (`settings.gradle.kts`)

Note: `gradle/libs.versions.toml` does **not** exist; dependency versions are declared inline in `build.gradle.kts` (`AGP 8.10.1`, `Kotlin 2.4.21`, `Compose Multiplatform 1.10.3`).

| Module | Role | Key Contents |
| :--- | :--- | :--- |
| `:shared` | Kotlin Multiplatform (`androidTarget` + `jvm`) | Domain models, `Innertube`, `StreamResolver`, `InnerTubeXResolver`, `ProxyRouter`, `LyricsRepository`, `SpotifyLibrary`, `SpotifyImporter`, `TransitionPlanner`, `EqualizerCurve`, `PartyModels` |
| `:sharedUi` | Compose Multiplatform (`androidTarget` + `jvm`) | Shared UI (`PlayerHost`, `SyncedLyricsPanel`, `PlayerQueue`, `ArtworkPalette`), `HomeScreen`, `ExploreScreen`, `LibraryScreen`, `SearchScreen`, `MixesScreen` |
| `:app` | Android mobile/tablet app (`minSdk 26`, `targetSdk 36`, `compileSdk 37`) | `PlaybackService`, `BitPerfect*`, `DspChain`, `DownloadService`, `LocalMediaRepository`, `DiscordRPC`, `LastFM`, `ListenBrainzManager`, `ResonanceManager`, CMake native libs (`bitchord_analysis`, `bitchord_loopmix`, `bitchord_dsd`, `bitchord_dst`, `bitchord_exclusive`, `bitchord_usb`), ONNX Runtime AAR, stripped `NewPipeExtractor:v0.26.3` |
| `:tv` | Android TV app | Reuses `:app` sources with TV-specific overrides + `androidx.tv:tv-material:1.0.0` |
| `:wearos` | Wear OS remote companion (`minSdk 30`) | Shares `wearos/protocol` with `:app`; bundled as `wear/BitChordWear.apk` |
| `native/` | C++ DSP/analysis sources | Track beat/downbeat analyzer and Signalsmith Stretch loop-mix engine |
| `backend/` | Go server | Listen Together / presence WebSocket backend |

### 1.2 Application Architecture & Persistence

- **Dependency Injection:** None (no Hilt, Dagger, or Koin). Uses Kotlin `object` singletons initialized in `BitChordApplication.onCreate()` alongside `MainViewModel`.
- **UI & Navigation:** Jetpack Compose + Material 3 + `haze:1.3.1`. Navigation uses a custom Compose back stack (`AppNavigator` + `AppRoute` sealed interface) interleaved with `MainViewModel.detailStack` rather than `navigation-compose`.
- **Database & Storage:** **No Room or SQLite.**
  - Settings: `SharedPreferences` (`"bitchord_prefs"`) wrapped in `AppSettings` exposing `StateFlow`s.
  - Credentials: `EncryptedSharedPreferences` (AES256-SIV/GCM) via `EncryptedPrefs` for `AuthStore` (`"bitchord_auth"`) and `SourceRegistry`.
  - Structured data (downloads, listening stats, search history, queue snapshots): JSON/file-based persistence (`Downloads`, `ListeningStats`, `SearchHistory`, `LastPlayed`).

### 1.3 Playback Engine & Audio Pipeline

- **Core Player:** `PlaybackService : MediaLibraryService()` wrapping `ExoPlayer` (`media3:1.11.1`) with `media3-exoplayer-hls`, `media3-exoplayer-dash`, `media3-datasource-okhttp`, vendored `FfmpegAudioRenderer` (`libffmpegJNI.so` for ALAC, AC-4, E-AC-3, AC-3, TrueHD, DTS), and `DsdExtractorsFactory` (DSF/DFF/DST).
- **DSP Chain (`DspChain.kt`):** Float32 `AudioBlock` pipeline:
  `KaraokeProcessor` → `SpatialAudioProcessor` → `EqualizerProcessor` (10-band SVF parametric EQ + preamp + L/R balance + `PeakLimiter`) → `TransitionFilterProcessor` → `LoudnessProcessor`, plus `SilenceSkippingAudioProcessor` on `DefaultAudioSink`.
- **Crossfade & Automix:**
  - `CrossfadeController` runs two peer `ExoPlayer` instances (`active` and `standby`) for cue-accurate crossfades.
  - `TrackAnalyzer` + `bitchord_analysis` + ONNX Runtime (`AutomixModels`) compute beat/downbeat grids; `LoopMixRenderer` + `bitchord_loopmix` (`Signalsmith Stretch`) perform tempo-stretched bar looping.
- **Bit-Perfect Output (`playback/audio/bitperfect/`):**
  - `BitPerfectRoutingSink` → `BitPerfectAudioSink` → `BitPerfectOutput` with 3 modes: `USB_DIRECT` (`libusb` userspace UAC driver + hardware DAC volume), `DAP_EXCLUSIVE` (Oboe AAudio exclusive), and `USB_ANDROID` (Android 14+ `AudioMixerAttributes`). Bypasses EQ, loudness, crossfade, Automix, speed, and software volume.
- **Queue, Local, Cache & Downloads:**
  - `SleepTimer` (15/30/45/60m presets, 5–720m slider, `afterTrack`, 30s fade-out).
  - `QueueCoordinator`, `QueueShuffle`, `BoundedQueuePlanner`, `Autoplay`.
  - `LocalMediaRepository` (`MediaStore` + `dsf`/`dff`), SMB2/3 (`smbj`), and WebDAV (`data/webdav/`).
  - `AudioCache` (Media3 `SimpleCache` + LRU) and `DownloadService` (progressive, HLS, DASH) with embedded tagging (`FlacTagger`, `Mp4Tagger`, `WebmTagger`, `LyricsTag`).

### 1.4 Streaming, Sources & Proxy

- **YouTube Music / Innertube:** `Innertube.kt` calls `https://music.youtube.com/youtubei/v1` (`WEB_REMIX` client) using Ktor `3.5.2` + OkHttp with `SAPISIDHASH` cookie signing.
- **Stream Resolution (`StreamResolver.kt`):**
  1. Primary: `InnerTubeXResolver` (`com.metrolist.innertubex:innertubex-android:v0.14.0`, QuickJS EJS cipher solver) + `PoTokenWebView` / `PoTokenGenerator` for BotGuard PoToken minting.
  2. Fallback: `NewPipeExtractor:v0.26.3` (patched `Utils.java` + Rhino `1.8.1`).
- **Source Modules (`SourceKind.kt`):**
  - `ADDON`: Plain HTTP JSON servers (`/manifest.json`, `/search`, `/stream`) with optional `AddonAuth`.
  - `MODULE` / `CUSTOM_MODULE`: Legacy JS plugins executed in sandboxed QuickJS (`quickjs-kt-android`).
  - `JIOSAAVN`: `JioSaavnSource` (up to 320kbps AAC/MP4).
  - `YOUTUBE`: Fallback Opus.
  - **Piped:** Not present in codebase.
- **Proxy (`ProxyRouter.kt`):** Full HTTP & SOCKS5 proxy with optional auth, fail-closed `ProxySelector`, and per-source/per-CDN routing overrides.

### 1.5 Authentication & Integrations

- **Google / YT Music:** `YtMusicLoginScreen.kt` (WebView -> `ytcfg` + cookies), multi-account & brand-channel support, `SAPISIDHASH` signing.
- **Spotify:** `SpotifyLoginScreen.kt` + `SpotifyToken.kt` + `SpotifyLibrary.kt` (`api-partner.spotify.com/pathfinder/v2/query` for Liked Songs/playlists) + `SpotifyImporter.kt` (`open.spotify.com/embed/playlist/...`) + `SpotifyCanvas.kt` (motion art). **No Spotify audio playback** — tracks are matched via `TrackMatcher` and played from YouTube/configured sources.
- **Discord RPC:** `DiscordLoginScreen.kt` captures user token; `DiscordRPC.kt` (`KizzyRPC` over Ktor WebSockets) spoofs Discord Android (`SuperProperties.kt`) to set activity, timestamps, quality line, and artwork.
- **Scrobblers:** `LastFM.kt` (MD5 `api_sig` + `ScrobbleRetry.kt` queue, supports Libre.fm), `ListenBrainzManager.kt` (`api.listenbrainz.org/1/submit-listens`), and `ResonanceManager.kt` (self-hosted).
- **Lyrics:** `LyricsRepository.kt` queries concurrent prioritized providers: `LrcRed`, `BiniLyrics`, `BetterLyrics` (+ `Portato`), `LyricsPlus`, `Unison`, `YouTubeLyrics`, `KuGou`, `LrcLib`, `Genius`, plus `EmbeddedLyrics` and `LyricsTranslation`. (`SIMP_MUSIC` and `MEGALOBIZ` are marked `hidden = true`).
- **Other:** Google Drive backup (`DriveBackup.kt`), Listen Together (`backend/`), LanConnect (Ktor CIO WebSocket). **SponsorBlock is absent.**

---

## 2. Desktop Reference: `BitChord-PC`

**Repository:** `https://github.com/TeamBitChord/BitChord-PC` (`upstream/BitChord-PC`)  
**Version:** `1.11.0` (`desktop/package.json`)  
**License:** **GNU General Public License v3.0 (GPLv3)** (`LICENSE`).

### 2.1 Tech Stack & Architecture

- **Framework:** Electron `^45.5.0` hosting `@bitchord/app` (React 19 + TypeScript + Vite 8 + Tailwind CSS v4 + Zustand + TanStack Query v5 + React Router v8). **Zero Rust code exists.**
- **Extension-Shim IPC:** `desktop/src/browserShim.ts` polyfills WebExtension `browser.*` APIs (`cookies`, `storage.local`, `declarativeNetRequest`, `tabs`) in Electron main so `extension/lib/*` runs unmodified alongside desktop-native IPC (`bitchord-desktop:*`, `bitchord-exclusive:*`, `bitchord-downloads:*`, `bitchord-connect:*`, `bitchord-update:*`).
- **Persistence:** JSON files (`FileStorage`) in `userData` + `Music/BitChord/{songs,lyrics,thumbnails}` + IndexedDB (`idb`) in renderer for Automix cache.

### 2.2 Playback Engine & Bit-Perfect Audio

- **YouTube Streaming (`app/src/playback/youtube/`):** `youtubei.js/web`, `googlevideo/sabr-streaming-adapter`, `shaka-player`, `hls.js`, and `bgutils-js` (`botguard.ts`) for WebPO/BotGuard token minting. Client order: `['VISIONOS', 'YTMUSIC', 'WEB', 'MWEB']`.
- **Dual-Deck Web Audio:** Two `HTMLAudioElement`s routed through Web Audio (`createAutomixGraph`) for equal-power crossfade, Automix (`essentia.js` + `onnxruntime-web` + `signalsmith-stretch`), and Karaoke (`AudioWorklet` + open-unmix ONNX).
- **Windows WASAPI Exclusive (`desktop/native/wasapi_exclusive.cpp`, `desktop/src/exclusiveAudio.ts`):**
  - C++ N-API addon using `IAudioClient` (WASAPI Exclusive) + `IMFSourceReader` (Windows Media Foundation).
  - Excludes built-in speakers and Bluetooth devices.
  - Feeds remote URLs to Media Foundation via an ephemeral `127.0.0.1` loopback HTTP proxy, polling state every 50 ms.
  - **Not supported on macOS/Linux** (`backend: 'none'`).

### 2.3 Desktop-Specific Features & Verified Gaps

- **Implemented:** Frameless window + custom `WindowControls` (macOS traffic lights), close-to-tray with `268×290` glass tray popup (`tray.html`), Windows taskbar 5-button Thumbar (`thumbar.ts`), working-set memory trimmer (`memory.ts`, excluding Chromium Audio Service PID), BitChord Connect mDNS LAN handoff (`desktop/src/connect/*`), in-app child `BrowserWindow` auth for Google/Spotify/Discord, custom GitHub Releases auto-updater (`updates.ts`), 11-provider word-synced TTML/LRC lyrics (`@uimaxbai/am-lyrics`), and offline downloads + tagger.
- **Verified Gaps (Absent in `BitChord-PC`):**
  - **Last.fm / ListenBrainz scrobbling:** Absent.
  - **User-facing Equalizer:** Absent (`BiquadFilterNode` is only internal to Automix).
  - **Native SMTC / MPRIS / `globalShortcut`:** Absent (relies on Chromium `navigator.mediaSession` and in-window `keydown` listeners).
  - **Dedicated Mini-Player Window:** Absent.

---

## 3. Key Takeaways for Native Rust Rewrite

1. **Decoupling Audio from UI Eliminates Electron Pain Points:** `BitChord-PC` devotes significant complexity to fighting Chromium background throttling, running `--expose-gc`, trimming Windows working sets via PowerShell, and proxying remote streams over `127.0.0.1` into Media Foundation. A native Rust audio engine (`symphonia` + `cpal` / `wasapi`) eliminates these hacks entirely.
2. **YouTube BotGuard / PoToken / SABR is the #1 External Blocker:** Both upstreams rely on executing Google's BotGuard JS/VM challenge (`PoTokenWebView` on Android, `bgutils-js` in Electron) and SABR/EJS cipher solving. A pure-Rust HTTP client alone cannot mint BotGuard tokens without an embedded JS runtime or WebView helper.
3. **Discord RPC Strategy:** Both upstreams use user-token gateway spoofing, which risks Discord account flags. Native Rust should default to standard local Discord IPC (`discord-rich-presence`) and treat user-token mode carefully if ever considered.
4. **OS Media Controls:** Moving audio out of Chromium means we must explicitly implement Windows SMTC (and later Linux MPRIS / macOS `MPNowPlayingInfoCenter`) via `souvlaki` or native WinRT bindings.
5. **GPL-3.0 Compliance:** Both upstreams are GPL-3.0. Derivative/ported work must retain GPL-3.0 licensing, copyright notices, and corresponding source availability.
