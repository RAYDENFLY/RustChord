use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::{info, warn};

/// Errors produced while resolving or writing application settings.
#[derive(Debug, Error)]
pub enum SettingsError {
    #[error("failed to resolve configuration directory")]
    ConfigDirUnavailable,
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to serialize settings: {0}")]
    Serialize(#[from] toml::ser::Error),
}

/// Visual theme preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    Dark,
    Light,
    System,
}

/// Optional right-hand contextual panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SidePanelKind {
    #[default]
    None,
    Queue,
    Lyrics,
    TrackInfo,
    AudioOutput,
}

/// Persisted ecosystem integration preferences (secrets are stored via DPAPI, never in `settings.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IntegrationSettings {
    pub lastfm_enabled: bool,
    pub lastfm_endpoint: String,
    pub listenbrainz_enabled: bool,
    pub listenbrainz_endpoint: String,
    pub discord_rpc_enabled: bool,
    pub discord_app_id: String,
    pub discord_privacy_hide_details: bool,
    pub discord_show_cover: bool,
    pub discord_hide_when_paused: bool,
    pub discord_status_display: String,
    pub listen_together_server_url: Option<String>,
    pub check_updates_on_startup: bool,
}

impl Default for IntegrationSettings {
    fn default() -> Self {
        Self {
            lastfm_enabled: false,
            lastfm_endpoint: String::new(),
            listenbrainz_enabled: false,
            listenbrainz_endpoint: String::new(),
            discord_rpc_enabled: true,
            discord_app_id: String::new(),
            discord_privacy_hide_details: false,
            discord_show_cover: true,
            discord_hide_when_paused: false,
            discord_status_display: "track".to_string(),
            listen_together_server_url: None,
            check_updates_on_startup: false,
        }
    }
}

/// Persisted mini-player window geometry and behavior.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MiniPlayerSettings {
    pub width: f32,
    pub height: f32,
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub always_on_top: bool,
    pub show_lyrics: bool,
    pub compact_mode: bool,
}

impl Default for MiniPlayerSettings {
    fn default() -> Self {
        Self {
            width: 420.0,
            height: 170.0,
            x: None,
            y: None,
            always_on_top: true,
            show_lyrics: true,
            compact_mode: false,
        }
    }
}

/// Persisted main window geometry and state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSettings {
    pub width: f32,
    pub height: f32,
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub maximized: bool,
}

impl Default for WindowSettings {
    fn default() -> Self {
        Self {
            width: 1240.0,
            height: 800.0,
            x: None,
            y: None,
            maximized: false,
        }
    }
}

/// Persisted single EQ band configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistedEqBand {
    pub enabled: bool,
    pub filter_type: String,
    pub frequency_hz: f32,
    pub gain_db: f32,
    pub q: f32,
}

impl Default for PersistedEqBand {
    fn default() -> Self {
        Self {
            enabled: true,
            filter_type: "Peaking".to_string(),
            frequency_hz: 1000.0,
            gain_db: 0.0,
            q: 1.41,
        }
    }
}

/// Persisted EQ & IEM profile (separate from global audio config).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PersistedEqProfile {
    pub enabled: bool,
    pub graphic_mode: bool,
    pub preset: String,
    pub preamp_db: f32,
    pub auto_preamp: bool,
    pub iem_model: Option<String>,
    pub target_curve: Option<String>,
    pub bands: Vec<PersistedEqBand>,
    #[serde(default)]
    pub raw_apo_text: String,
    #[serde(default)]
    pub geq_enabled: bool,
    #[serde(default = "default_true_bool")]
    pub geq_31_mode: bool,
    #[serde(default)]
    pub geq_gains_db: Vec<f32>,
    #[serde(default)]
    pub conv_enabled: bool,
    #[serde(default)]
    pub conv_ir_path: String,
    #[serde(default)]
    pub conv_channel_mode: String,
    #[serde(default = "default_true_bool")]
    pub conv_normalize: bool,
}

fn default_true_bool() -> bool {
    true
}

/// Named user custom EQ preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CustomEqPreset {
    pub name: String,
    pub gains_db: Vec<f32>,
}

/// Persisted Enhanced Audio settings (per-device and global).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistedEnhancedProfile {
    pub enabled: bool,
    pub intensity: f32,
    pub style: String,
    pub bass_enhancer: bool,
    pub bass_reduce: bool,
    pub clarity_exciter: bool,
    pub stereo_widener: bool,
    pub crossfeed: String,
    pub dynamic_loudness: bool,
}

impl Default for PersistedEnhancedProfile {
    fn default() -> Self {
        Self {
            enabled: false,
            intensity: 0.35,
            style: "Natural".to_string(),
            bass_enhancer: false,
            bass_reduce: false,
            clarity_exciter: true,
            stereo_widener: false,
            crossfeed: "Mati".to_string(),
            dynamic_loudness: false,
        }
    }
}

/// Per-device audio output, DSP, and EQ configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceAudioProfile {
    pub device_id: String,
    pub exclusive_mode: bool,
    pub bit_perfect_profile: bool,
    pub preferred_sample_rate_hz: Option<u32>,
    pub preferred_channels: Option<u16>,
    pub loudness_enabled: bool,
    pub loudness_intensity: f32,
    pub limiter_enabled: bool,
    pub limiter_ceiling_db: f32,
    pub crossfade_enabled: bool,
    pub crossfade_secs: f32,
    pub eq: PersistedEqProfile,
    pub enhanced: PersistedEnhancedProfile,
}

impl Default for DeviceAudioProfile {
    fn default() -> Self {
        Self {
            device_id: String::new(),
            exclusive_mode: false,
            bit_perfect_profile: false,
            preferred_sample_rate_hz: None,
            preferred_channels: None,
            loudness_enabled: false,
            loudness_intensity: 0.4,
            limiter_enabled: false,
            limiter_ceiling_db: -0.3,
            crossfade_enabled: false,
            crossfade_secs: 4.0,
            eq: PersistedEqProfile::default(),
            enhanced: PersistedEnhancedProfile::default(),
        }
    }
}

/// Persisted audio output & volume preferences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioPreferences {
    /// Linear UI volume in `0.0..=1.0`.
    pub volume: f32,
    pub muted: bool,
    pub preferred_device: Option<String>,
    pub bit_perfect_exclusive: bool,
    pub autoplay_enabled: bool,
    pub auto_eq_by_genre: bool,
    pub enhanced: PersistedEnhancedProfile,
    pub custom_eq_presets: Vec<CustomEqPreset>,
    #[serde(default)]
    pub eq_profile: PersistedEqProfile,
    pub device_profiles: BTreeMap<String, DeviceAudioProfile>,
}

impl Default for AudioPreferences {
    fn default() -> Self {
        Self {
            volume: 0.75,
            muted: false,
            preferred_device: None,
            bit_perfect_exclusive: false,
            autoplay_enabled: true,
            auto_eq_by_genre: false,
            enhanced: PersistedEnhancedProfile::default(),
            custom_eq_presets: Vec::new(),
            eq_profile: PersistedEqProfile::default(),
            device_profiles: BTreeMap::new(),
        }
    }
}

impl AudioPreferences {
    pub fn device_profile(&self, device_id: &str) -> Option<&DeviceAudioProfile> {
        self.device_profiles.get(device_id)
    }

    pub fn save_device_profile(&mut self, profile: DeviceAudioProfile) {
        if !profile.device_id.is_empty() {
            self.device_profiles
                .insert(profile.device_id.clone(), profile);
        }
    }
}

/// Persisted UI layout preferences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPreferences {
    pub active_panel: SidePanelKind,
    pub compact_sidebar: bool,
    pub last_search_query: String,
    /// `"glass"` (Klasik, default) or `"clean"`.
    pub ui_style: String,
    /// `"dark"`, `"light"`, or `"system"` (applies to Clean style).
    pub clean_theme_mode: String,
    /// `"burgundy"`, `"crimson"`, `"amber"`, `"emerald"`, `"cobalt"`, `"graphite"`, or `"cover"`.
    pub clean_accent: String,
    /// `"comfortable"` or `"compact"`.
    pub clean_density: String,
    /// `"small"`, `"normal"`, or `"large"`.
    pub clean_font_scale: String,
    /// UI language (`"id"`, `"en"`, `"ja"`).
    #[serde(default = "default_ui_lang")]
    pub language: String,
    /// Hidden flag enabling the next-gen Liquid Glass UI shell (`--ui-next`).
    pub ui_next: bool,
    /// Windows backdrop effect for Liquid Glass: `"off"`, `"mica"`, or `"acrylic"`.
    pub glass_vibrancy_mode: String,
    /// Accessibility: make all glass panels opaque solid surfaces.
    pub reduce_transparency: bool,
    /// Pinned sidebar playlist IDs (`local:<id>` or `yt:<browse_id>`).
    #[serde(default)]
    pub pinned_playlists: Vec<String>,
    /// Hidden sidebar playlist IDs.
    #[serde(default)]
    pub hidden_playlists: Vec<String>,
    /// Most recently opened/played sidebar playlist IDs (front = most recent).
    #[serde(default)]
    pub recent_playlists: Vec<String>,
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            active_panel: SidePanelKind::None,
            compact_sidebar: false,
            last_search_query: String::new(),
            ui_style: "glass".to_string(),
            clean_theme_mode: "dark".to_string(),
            clean_accent: "burgundy".to_string(),
            clean_density: "comfortable".to_string(),
            clean_font_scale: "normal".to_string(),
            language: default_ui_lang(),
            ui_next: true,
            glass_vibrancy_mode: "off".to_string(),
            reduce_transparency: false,
            pinned_playlists: Vec::new(),
            hidden_playlists: Vec::new(),
            recent_playlists: Vec::new(),
        }
    }
}

/// Supported proxy transport protocols.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProxyProtocol {
    #[default]
    Http,
    Https,
    Socks5,
}

/// Per-source proxy routing mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    #[default]
    Inherit,
    Direct,
    Custom,
}

/// Proxy endpoint configuration. Passwords are never serialized to `settings.toml`
/// and are always redacted in `Debug` output.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ProxyConfig {
    pub enabled: bool,
    pub protocol: ProxyProtocol,
    pub host: String,
    pub port: u16,
    pub username: String,
    #[serde(skip)]
    pub password: String,
}

impl fmt::Debug for ProxyConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyConfig")
            .field("enabled", &self.enabled)
            .field("protocol", &self.protocol)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field(
                "password",
                &if self.password.is_empty() {
                    ""
                } else {
                    "<REDACTED>"
                },
            )
            .finish()
    }
}

/// Per-source proxy override entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SourceProxyOverride {
    pub mode: ProxyMode,
    pub config: ProxyConfig,
}

/// Global and per-source proxy configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ProxySettings {
    pub global: ProxyConfig,
    pub youtube_music: SourceProxyOverride,
    pub addons: BTreeMap<String, SourceProxyOverride>,
}

/// Persisted Addon configuration preserving original ID, installation URL, and settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PersistedAddonConfig {
    pub id: String,
    pub install_url: String,
    pub enabled: bool,
    pub picked_quality: Option<String>,
    pub custom_settings: BTreeMap<String, String>,
    pub name: String,
    pub version: String,
    pub description: String,
    pub auth_required: bool,
}

/// Music source configuration (YouTube Music + ordered Addons).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceSettings {
    pub youtube_music_enabled: bool,
    pub youtube_music_priority: u8,
    pub addons: Vec<PersistedAddonConfig>,
}

impl Default for SourceSettings {
    fn default() -> Self {
        Self {
            youtube_music_enabled: true,
            youtube_music_priority: 3,
            addons: Vec::new(),
        }
    }
}

impl SourceSettings {
    pub fn move_addon(&mut self, index: usize, delta: isize) -> bool {
        let new_idx = index as isize + delta;
        if index >= self.addons.len() || new_idx < 0 || new_idx as usize >= self.addons.len() {
            return false;
        }
        self.addons.swap(index, new_idx as usize);
        true
    }

    pub fn set_addon_enabled(&mut self, id: &str, enabled: bool) -> bool {
        if let Some(a) = self.addons.iter_mut().find(|a| a.id == id) {
            a.enabled = enabled;
            return true;
        }
        false
    }

    pub fn remove_addon(&mut self, id: &str) -> bool {
        let before = self.addons.len();
        self.addons.retain(|a| a.id != id);
        self.addons.len() != before
    }
}

/// Persisted multi-source lyrics preferences (no API keys required).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LyricsSettings {
    pub lrclib_enabled: bool,
    pub youtube_enabled: bool,
    pub lyrics_ovh_enabled: bool,
    pub local_enabled: bool,
    pub priority_order: Vec<String>,
    pub prefer_synced: bool,
    pub local_lyrics_dir: Option<String>,
    pub lyrics_font_size: f32,
    pub translate_enabled: bool,
    pub translate_target_lang: String,
    pub translate_bilingual: bool,
}

impl Default for LyricsSettings {
    fn default() -> Self {
        Self {
            lrclib_enabled: true,
            youtube_enabled: true,
            lyrics_ovh_enabled: true,
            local_enabled: true,
            priority_order: vec![
                "lrclib".to_string(),
                "youtube-music".to_string(),
                "lyrics-ovh".to_string(),
                "local".to_string(),
            ],
            prefer_synced: true,
            local_lyrics_dir: None,
            lyrics_font_size: 22.0,
            translate_enabled: false,
            translate_target_lang: "id".to_string(),
            translate_bilingual: true,
        }
    }
}

/// Auto-update preferences (GitHub Releases, no custom server).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    pub auto_check: bool,
    pub accept_beta: bool,
    pub skipped_version: String,
    pub last_checked_unix: i64,
    pub etag: String,
    pub repo_slug: String,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto_check: true,
            accept_beta: false,
            skipped_version: String::new(),
            last_checked_unix: 0,
            etag: String::new(),
            repo_slug: "RAYDENFLY/RustChord".to_string(),
        }
    }
}

fn default_ui_lang() -> String {
    "id".to_string()
}

pub const CURRENT_DATA_VERSION: u32 = 2;

/// Offline download preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadSettings {
    pub download_dir: String,
    pub prefer_offline_playback: bool,
}

impl Default for DownloadSettings {
    fn default() -> Self {
        Self {
            download_dir: default_download_dir().to_string_lossy().into_owned(),
            prefer_offline_playback: true,
        }
    }
}

pub fn default_download_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(user_profile) = std::env::var_os("USERPROFILE") {
            return PathBuf::from(user_profile).join("Music").join("RustCord");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join("Music").join("RustCord");
    }
    PathBuf::from("Music").join("RustCord")
}

fn default_data_version() -> u32 {
    CURRENT_DATA_VERSION
}

/// Performance, GPU/CPU power-saving, and renderer preferences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PerformanceSettings {
    pub power_saver_mode: bool,
    pub reduced_motion: bool,
    pub auto_power_saver_on_battery: bool,
    /// `"auto"`, `"femtovg"`, `"skia"`, or `"software"` (applied on next launch).
    pub renderer_backend: String,
    pub close_main_on_mini: bool,
    pub start_in_background: bool,
    /// `"ask"`, `"tray"`, or `"quit"`.
    pub close_action: String,
    pub tray_notifications: bool,
    pub hotkeys_enabled: bool,
    /// Manual `"Mode ringan"`: forces Shared output, DSP off, EcoQoS, and stops unfocused UI rendering.
    pub light_mode: bool,
    /// Audio thread priority: `"normal"`, `"high"`, or `"pro"`.
    pub audio_priority: String,
    /// Set per-app `UserGpuPreferences` to Power Saving (integrated GPU) on Windows.
    pub prefer_integrated_gpu: bool,
}

impl Default for PerformanceSettings {
    fn default() -> Self {
        Self {
            power_saver_mode: false,
            reduced_motion: false,
            auto_power_saver_on_battery: true,
            renderer_backend: "auto".to_string(),
            close_main_on_mini: true,
            start_in_background: false,
            close_action: "ask".to_string(),
            tray_notifications: false,
            hotkeys_enabled: false,
            light_mode: false,
            audio_priority: "normal".to_string(),
            prefer_integrated_gpu: true,
        }
    }
}

/// Root typed application configuration persisted to `%APPDATA%\RustCord\settings.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    #[serde(default = "default_data_version")]
    pub data_version: u32,
    pub theme: ThemePreference,
    pub window: WindowSettings,
    pub mini_player: MiniPlayerSettings,
    pub audio: AudioPreferences,
    pub integrations: IntegrationSettings,
    pub ui: UiPreferences,
    pub proxy: ProxySettings,
    pub sources: SourceSettings,
    pub lyrics: LyricsSettings,
    pub performance: PerformanceSettings,
    pub downloads: DownloadSettings,
    pub updates: UpdateSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            data_version: CURRENT_DATA_VERSION,
            theme: ThemePreference::default(),
            window: WindowSettings::default(),
            mini_player: MiniPlayerSettings::default(),
            audio: AudioPreferences::default(),
            integrations: IntegrationSettings::default(),
            ui: UiPreferences::default(),
            proxy: ProxySettings::default(),
            sources: SourceSettings::default(),
            lyrics: LyricsSettings::default(),
            performance: PerformanceSettings::default(),
            downloads: DownloadSettings::default(),
            updates: UpdateSettings::default(),
        }
    }
}

impl AppSettings {
    /// Returns the effective directory for offline downloaded tracks.
    pub fn effective_download_dir(&self) -> PathBuf {
        let trimmed = self.downloads.download_dir.trim();
        if trimmed.is_empty() {
            default_download_dir()
        } else {
            PathBuf::from(trimmed)
        }
    }
    /// Clamps numeric fields to safe ranges after deserialization or mutation.
    pub fn sanitize(&mut self) {
        self.audio.volume = self.audio.volume.clamp(0.0, 1.0);
        if !self.window.width.is_finite() || self.window.width < 840.0 {
            self.window.width = WindowSettings::default().width;
        }
        if !self.window.height.is_finite() || self.window.height < 560.0 {
            self.window.height = WindowSettings::default().height;
        }
        let slug = self.updates.repo_slug.trim();
        if slug.is_empty() || slug.eq_ignore_ascii_case("RayExtended/RustCord") {
            self.updates.repo_slug = "RAYDENFLY/RustChord".to_string();
        }
        if self.ui.language.trim().is_empty() {
            self.ui.language = default_ui_lang();
        }
        if self.data_version < 2 {
            self.ui.ui_next = true;
            self.data_version = CURRENT_DATA_VERSION;
        }
    }
}

fn resolve_app_dir(app_name: &str) -> Result<PathBuf, SettingsError> {
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return Ok(PathBuf::from(appdata).join(app_name));
        }
        if let Some(user_profile) = std::env::var_os("USERPROFILE") {
            return Ok(PathBuf::from(user_profile)
                .join("AppData")
                .join("Roaming")
                .join(app_name));
        }
        Err(SettingsError::ConfigDirUnavailable)
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            return Ok(PathBuf::from(xdg).join(app_name));
        }
        if let Some(home) = std::env::var_os("HOME") {
            return Ok(PathBuf::from(home).join(".config").join(app_name));
        }
        Err(SettingsError::ConfigDirUnavailable)
    }
}

/// Resolves the unified RustCord application data directory (`%APPDATA%\RustCord` on Windows).
pub fn rustcord_data_dir() -> Result<PathBuf, SettingsError> {
    resolve_app_dir("RustCord")
}

/// Legacy BitChord data directory (`%APPDATA%\BitChord`) for automatic non-destructive migration.
pub fn legacy_bitchord_data_dir() -> Result<PathBuf, SettingsError> {
    resolve_app_dir("BitChord")
}

fn copy_dir_non_destructive(src: &Path, dst: &Path) -> std::io::Result<()> {
    if !src.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let dst_path = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_non_destructive(&entry.path(), &dst_path)?;
        } else if !dst_path.exists() {
            fs::copy(entry.path(), &dst_path)?;
        }
    }
    Ok(())
}

/// Migrates data files from `%APPDATA%\BitChord` into `%APPDATA%\RustCord` once without deleting
/// the legacy directory before migration succeeds.
pub fn migrate_legacy_data_if_needed() {
    let Ok(dst_dir) = rustcord_data_dir() else {
        return;
    };
    let version_marker = dst_dir.join(".data_version");
    if version_marker.exists() {
        return;
    }
    let Ok(src_dir) = legacy_bitchord_data_dir() else {
        return;
    };
    if fs::create_dir_all(&dst_dir).is_err() {
        return;
    }
    if src_dir.exists() {
        for fname in ["settings.toml", "library.db", "youtube_session.dpapi"] {
            let src_file = src_dir.join(fname);
            let dst_file = dst_dir.join(fname);
            if src_file.is_file()
                && !dst_file.exists()
                && let Err(err) = fs::copy(&src_file, &dst_file)
            {
                warn!(?src_file, ?dst_file, %err, "Failed to migrate legacy data file");
                return;
            }
        }
        for dname in ["lyrics_cache", "cache"] {
            let src_sub = src_dir.join(dname);
            let dst_sub = dst_dir.join(dname);
            if src_sub.is_dir()
                && let Err(err) = copy_dir_non_destructive(&src_sub, &dst_sub)
            {
                warn!(?src_sub, ?dst_sub, %err, "Failed to migrate legacy data folder");
                return;
            }
        }
        info!(
            ?src_dir,
            ?dst_dir,
            "Migrated legacy BitChord data to RustCord"
        );
    }
    let _ = fs::write(&version_marker, CURRENT_DATA_VERSION.to_string());
}

/// Resolves the canonical settings file path (`%APPDATA%\RustCord\settings.toml` on Windows).
pub fn default_settings_path() -> Result<PathBuf, SettingsError> {
    migrate_legacy_data_if_needed();
    Ok(rustcord_data_dir()?.join("settings.toml"))
}

/// Loads settings from `path`, falling back safely to defaults when missing or corrupted.
pub fn load_settings(path: &Path) -> AppSettings {
    match fs::read_to_string(path) {
        Ok(contents) => match toml::from_str::<AppSettings>(&contents) {
            Ok(mut parsed) => {
                parsed.sanitize();
                info!(?path, "Loaded settings");
                parsed
            }
            Err(err) => {
                warn!(?path, %err, "Settings file is corrupted; using defaults");
                preserve_corrupted_backup(path);
                AppSettings::default()
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            info!(?path, "Settings file not found; using defaults");
            AppSettings::default()
        }
        Err(err) => {
            warn!(?path, %err, "Failed to read settings file; using defaults");
            AppSettings::default()
        }
    }
}

/// Persists settings atomically via a temporary sibling file.
pub fn save_settings(path: &Path, settings: &AppSettings) -> Result<(), SettingsError> {
    let mut clean = settings.clone();
    clean.sanitize();

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| SettingsError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    let serialized = toml::to_string_pretty(&clean)?;
    let tmp_path = path.with_extension("toml.tmp");
    fs::write(&tmp_path, serialized).map_err(|source| SettingsError::Io {
        path: tmp_path.clone(),
        source,
    })?;

    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp_path, path).map_err(|source| SettingsError::Io {
        path: path.to_path_buf(),
        source,
    })?;

    Ok(())
}

fn preserve_corrupted_backup(path: &Path) {
    let backup = path.with_extension("toml.corrupt");
    if let Err(err) = fs::copy(path, &backup) {
        warn!(?path, ?backup, %err, "Could not back up corrupted settings file");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_settings_path(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        std::env::temp_dir()
            .join(format!("bitchord_settings_test_{name}_{nonce}"))
            .join("settings.toml")
    }

    #[test]
    fn missing_file_returns_defaults() {
        let path = temp_settings_path("missing");
        let loaded = load_settings(&path);
        assert_eq!(loaded, AppSettings::default());
    }

    #[test]
    fn round_trip_save_and_load() {
        let path = temp_settings_path("roundtrip");
        let mut settings = AppSettings {
            theme: ThemePreference::Light,
            window: WindowSettings {
                width: 1440.0,
                height: 900.0,
                maximized: true,
                ..Default::default()
            },
            ..Default::default()
        };
        settings.audio.volume = 0.42;
        settings.audio.muted = true;
        settings.ui.active_panel = SidePanelKind::Lyrics;

        save_settings(&path, &settings).expect("save settings");
        let loaded = load_settings(&path);
        assert_eq!(loaded, settings);

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn corrupted_file_falls_back_to_defaults_and_creates_backup() {
        let path = temp_settings_path("corrupt");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "theme = [invalid toml ===").unwrap();

        let loaded = load_settings(&path);
        assert_eq!(loaded, AppSettings::default());
        assert!(path.with_extension("toml.corrupt").exists());

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn sanitize_clamps_out_of_range_values() {
        let mut settings = AppSettings::default();
        settings.audio.volume = 2.5;
        settings.window.width = 100.0;
        settings.window.height = f32::NAN;
        settings.sanitize();

        assert_eq!(settings.audio.volume, 1.0);
        assert_eq!(settings.window.width, WindowSettings::default().width);
        assert_eq!(settings.window.height, WindowSettings::default().height);
    }

    #[test]
    fn phase1_settings_toml_migrates_cleanly_with_source_defaults() {
        let path = temp_settings_path("migrate_p1");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            "theme = \"light\"\n\n[window]\nwidth = 1100.0\nheight = 700.0\n",
        )
        .unwrap();

        let loaded = load_settings(&path);
        assert_eq!(loaded.theme, ThemePreference::Light);
        assert!(loaded.sources.youtube_music_enabled);
        assert!(loaded.sources.addons.is_empty());

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn addon_persistence_ordering_and_enable_disable() {
        let path = temp_settings_path("addons_persist");
        let mut settings = AppSettings::default();
        settings.sources.addons.push(PersistedAddonConfig {
            id: "my.jepa.addons".into(),
            install_url: "https://addon1.example.com".into(),
            enabled: true,
            picked_quality: Some("lossless".into()),
            name: "jepa Addons".into(),
            version: "1.9.23".into(),
            auth_required: true,
            ..Default::default()
        });
        settings.sources.addons.push(PersistedAddonConfig {
            id: "second.addon".into(),
            install_url: "https://addon2.example.com".into(),
            enabled: false,
            ..Default::default()
        });

        assert!(settings.sources.move_addon(0, 1));
        assert_eq!(settings.sources.addons[0].id, "second.addon");
        assert!(settings.sources.set_addon_enabled("second.addon", true));

        save_settings(&path, &settings).expect("save");
        let loaded = load_settings(&path);
        assert_eq!(loaded.sources.addons.len(), 2);
        assert_eq!(loaded.sources.addons[0].id, "second.addon");
        assert!(loaded.sources.addons[0].enabled);
        assert!(loaded.sources.addons[1].auth_required);

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn per_device_audio_and_eq_profile_round_trip() {
        let path = temp_settings_path("device-profiles");
        let mut settings = AppSettings::default();
        settings.audio.save_device_profile(DeviceAudioProfile {
            device_id: "wasapi-excl:usb-dac-1".into(),
            exclusive_mode: true,
            bit_perfect_profile: true,
            preferred_sample_rate_hz: Some(192_000),
            preferred_channels: Some(2),
            eq: PersistedEqProfile {
                enabled: false,
                iem_model: Some("Custom Reference".into()),
                target_curve: Some("Harman 2019".into()),
                bands: vec![PersistedEqBand::default()],
                ..Default::default()
            },
            ..Default::default()
        });
        save_settings(&path, &settings).expect("save");
        let loaded = load_settings(&path);
        let prof = loaded
            .audio
            .device_profile("wasapi-excl:usb-dac-1")
            .expect("profile");
        assert!(prof.bit_perfect_profile);
        assert_eq!(prof.preferred_sample_rate_hz, Some(192_000));
        assert_eq!(prof.eq.iem_model.as_deref(), Some("Custom Reference"));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
