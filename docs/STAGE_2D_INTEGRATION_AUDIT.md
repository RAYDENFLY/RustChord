# Stage 2D Pre-Implementation Integration Audit

> **Audit Date:** `2026-12-20` | Audited `crates/app`, `crates/ui`, `crates/settings`, `crates/streaming`, and Slint UI components.

---

## 1. Current State & Integration Gaps

### `crates/settings` (`crates/settings/src/lib.rs`)
- **Implemented:** `AppSettings`, `ThemePreference`, `WindowSettings`, `AudioPreferences`, `UiPreferences`, `ProxySettings` (`global`, `youtube_music`, `addons`), atomic TOML persistence under `%APPDATA%\BitChord\settings.toml`, `.toml.corrupt` backup recovery.
- **Missing for Stage 2D:**
  - Persisted `addons: Vec<PersistedAddonConfig>` (ordered list storing `id`, `install_url`, `enabled`, `picked_quality`, `custom_settings: BTreeMap<String, String>`, `last_known_name`, `last_known_version`, `last_known_description`, `auth_required`).
  - Persisted `sources: SourceSettings` (`youtube_music_enabled: bool`, `youtube_music_priority: u8`, `addon_order` preserved by `Vec` index).
  - Clean `#[serde(default)]` so existing Phase 1 `settings.toml` files migrate seamlessly without errors.

### `crates/streaming` (`crates/streaming/src/`)
- **Implemented:** `MusicSource`, `SourceResolver`, `AddonClient`, `AddonAuth`, `AddonProvider`, `ProxyRouter`, `InnertubeClient`, `YouTubeMusicProvider`, `YouTubeStreamResolver`, `ProgressiveRangeTransport`.
- **Integration Points Needed:**
  - `AddonProvider::display_name()` currently returns `config.id`; should use `manifest.name` when discovered (falling back to `config.id`).
  - `SourceTrack` should optionally carry `provider: Option<String>` (e.g. `"Tidal"`, `"Deezer"`, `"YouTube Music"`) so search results and Track Info can display the underlying provider alongside `source_id`.
  - `SourceResolver` should support rebuilding cleanly when Addons are added/reordered/enabled/disabled, and deduplicating identical tracks across sources only when reliable identifiers match (e.g., identical `(track_key)` or `(source_id, track_id)`), preserving distinct versions/providers.

### `crates/ui` (`crates/ui/ui/` & `crates/ui/src/lib.rs`)
- **Implemented:** `MainWindow.slint`, `Sidebar.slint`, `TopBar.slint`, `NowPlayingBar.slint`, `SidePanel.slint`, `ContentViews.slint`, `NavigationHistory`.
- **Missing for Stage 2D:**
  - **Search Results View:** When `search-query` is non-empty (or on a dedicated `search` / active view overlay), display live `SearchResultItem` rows (artwork placeholder/lazy image, title, artist, album, duration, source/provider badge, advertised quality), loading indicator, per-source error/status banner, and click-to-select track intent.
  - **Settings — Sources & Addons Management:** Addon URL input, Validate/Test & Add button, ordered Addon list (name, version, description, health/auth-required badge, enable/disable toggle, move up/down, remove, select settings e.g. `quality`/`atmos` with defaults), YouTube Music enable/disable + priority + proxy mode, and Global Proxy host/port/protocol controls.
  - **Track Information Panel (`SidePanel.slint`):** Separate **Requested Quality**, **Advertised Quality**, and **Actual Resolved Stream Quality**, plus `Source ID`, `Track ID`, `Provider`, `Artist`, `Album`, `Duration`, `Codec`, `Bitrate`, `Sample Rate`, `Bit Depth`, `Channels`, `Transport` — showing `"—"` when unavailable rather than fabricating values.

### `crates/app` (`crates/app/src/main.rs`)
- **Implemented:** `AppController`, `DisconnectedPlaybackGateway`, synchronous Slint event loop.
- **Missing for Stage 2D:**
  - Background `tokio::runtime::Runtime` (multi-thread, bounded) for async `SourceResolver::search_all`, `AddonClient::discover_manifest`, and `MusicSource::resolve_stream` without ever blocking the Slint UI thread.
  - Debounced search (`180ms` timer) with `CancellationToken` cancelling obsolete in-flight searches, pushing results back to the UI via `slint::invoke_from_event_loop`.
  - Track selection -> `resolve_stream()` intent handler that preserves `ResolvedStream` metadata into the Track Info panel and `NowPlayingBar`, while keeping `DisconnectedPlaybackGateway` honest that audio playback connects in Stage 3 / Phase 3.
