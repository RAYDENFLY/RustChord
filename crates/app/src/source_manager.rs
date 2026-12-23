use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use bitchord_library::LocalLibrarySource;
use bitchord_settings::{AppSettings, PersistedAddonConfig, ProxyMode, ProxyProtocol};
use bitchord_storage::LibraryDatabase;
use bitchord_streaming::addon::models::normalize_base_url;
use bitchord_streaming::addon::{AddonAuth, AddonClient, AddonConfig, AddonProvider};
use bitchord_streaming::youtube::player::PlayerApiClient;
use bitchord_streaming::youtube::{
    InnertubeAuthState, InnertubeClient, StoredYoutubeAccount, YouTubeMusicProvider,
    YouTubeStreamResolver, YoutubeSessionStore,
};
use bitchord_streaming::{
    AudioCodec, AudioStreamMeta, MusicSource, ProxyRouter, QualityTier, ResolvedStream,
    SourceError, SourceResolver, SourceTrack, StreamTarget,
};
use bitchord_ui::{AddonUiItem, SearchResultItem, TrackDetailsModel};
use slint::{Image, ModelRc, SharedString, VecModel};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct AddonRuntimeStatus {
    pub health_status: String,
    pub auth_required: bool,
    pub last_connected: String,
    pub quality_options: Vec<String>,
}

impl Default for AddonRuntimeStatus {
    fn default() -> Self {
        Self {
            health_status: "Belum diuji".to_string(),
            auth_required: false,
            last_connected: String::new(),
            quality_options: Vec::new(),
        }
    }
}

/// Manages `ProxyRouter`, `InnertubeClient`, configured `AddonProvider`s, and `SourceResolver`.
pub struct SourceManager {
    pub proxy_router: Arc<ProxyRouter>,
    pub yt_auth: Arc<InnertubeAuthState>,
    pub yt_session_store: YoutubeSessionStore,
    pub yt_account: Option<StoredYoutubeAccount>,
    pub addon_auth: Option<Arc<AddonAuth>>,
    pub db: Option<LibraryDatabase>,
    pub resolver: Arc<SourceResolver>,
    pub addon_status: HashMap<String, AddonRuntimeStatus>,
    pub yt_health: String,
    pub yt_last_connected: String,
    pub current_results: Vec<SourceTrack>,
    pub home_tracks: HashMap<String, SourceTrack>,
    pub search_cancel: Option<CancellationToken>,
    pub search_generation: u64,
}

impl SourceManager {
    pub fn from_settings(settings: &AppSettings) -> Self {
        let proxy_router = Arc::new(ProxyRouter::new(settings.proxy.clone()));
        let yt_session_store = YoutubeSessionStore::new(YoutubeSessionStore::default_path());
        let yt_account = yt_session_store.load();
        let yt_auth = if let Some(ref acct) = yt_account {
            Arc::new(InnertubeAuthState::new(acct.session.clone()))
        } else {
            Arc::new(InnertubeAuthState::default())
        };
        {
            let store_for_cb = YoutubeSessionStore::new(YoutubeSessionStore::default_path());
            yt_auth.set_on_cookie_rotated(move |updated_session| {
                if let Some(mut acct) = store_for_cb.load() {
                    acct.session = updated_session;
                    acct.updated_at_secs = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(acct.updated_at_secs);
                    if let Err(err) = store_for_cb.save(&acct) {
                        tracing::warn!(
                            target: "bitchord::youtube",
                            error = %err,
                            "Failed to persist rotated YouTube session cookies"
                        );
                    }
                }
            });
        }
        let addon_auth = std::env::var("BITCHORD_ADDON_AUTH_URL")
            .ok()
            .or_else(|| option_env!("BITCHORD_ADDON_AUTH_URL").map(str::to_string))
            .filter(|u| !u.trim().is_empty())
            .map(|url| {
                let store_path = bitchord_settings::default_settings_path()
                    .ok()
                    .and_then(|p| p.parent().map(|dir| dir.join("addon_auth.dpapi")));
                Arc::new(AddonAuth::with_store(
                    url,
                    env!("CARGO_PKG_VERSION"),
                    store_path,
                ))
            });
        let mut mgr = Self {
            proxy_router,
            yt_auth,
            yt_session_store,
            yt_account,
            addon_auth,
            db: None,
            resolver: Arc::new(SourceResolver::default()),
            addon_status: HashMap::new(),
            yt_health: if settings.sources.youtube_music_enabled {
                "Siap".to_string()
            } else {
                "Nonaktif".to_string()
            },
            yt_last_connected: "Belum dikueri".to_string(),
            current_results: Vec::new(),
            home_tracks: HashMap::new(),
            search_cancel: None,
            search_generation: 0,
        };
        mgr.rebuild_resolver(settings);
        mgr
    }

    pub fn rebuild_resolver(&mut self, settings: &AppSettings) {
        self.proxy_router = Arc::new(ProxyRouter::new(settings.proxy.clone()));
        let mut sources: Vec<Arc<dyn MusicSource>> = Vec::new();
        if let Some(ref db) = self.db {
            sources.push(Arc::new(LocalLibrarySource::new(db.clone())));
        }

        for addon in &settings.sources.addons {
            self.addon_status
                .entry(addon.id.clone())
                .or_insert_with(|| AddonRuntimeStatus {
                    auth_required: addon.auth_required,
                    health_status: if addon.enabled {
                        "Terkonfigurasi".to_string()
                    } else {
                        "Nonaktif".to_string()
                    },
                    ..Default::default()
                });

            if !addon.enabled {
                continue;
            }
            let cfg = AddonConfig {
                id: addon.id.clone(),
                raw_url: addon.install_url.clone(),
                picked_quality: addon.picked_quality.clone(),
                enabled: addon.enabled,
            };
            if let Ok(client) = AddonClient::with_proxy_router(
                cfg,
                Arc::clone(&self.proxy_router),
                env!("CARGO_PKG_VERSION"),
                self.addon_auth.clone(),
            ) {
                sources.push(Arc::new(AddonProvider::new(
                    Arc::new(client),
                    env!("CARGO_PKG_VERSION"),
                )));
            }
        }

        if settings.sources.youtube_music_enabled {
            let yt_client = Arc::new(InnertubeClient::new(
                Arc::clone(&self.proxy_router),
                Arc::clone(&self.yt_auth),
            ));
            let player_api = Arc::new(PlayerApiClient::new(
                Arc::clone(&self.proxy_router),
                Arc::clone(&self.yt_auth),
            ));
            let stream_resolver = Arc::new(
                YouTubeStreamResolver::new(
                    player_api,
                    Arc::clone(&self.proxy_router),
                    Arc::clone(&self.yt_auth),
                )
                .with_potoken(Arc::new(
                    crate::youtube_webview::WebView2PoTokenProvider::new(),
                )),
            );
            let yt_provider = Arc::new(
                YouTubeMusicProvider::new(yt_client).with_stream_resolver(stream_resolver),
            );
            sources.push(yt_provider);
        }

        self.resolver = Arc::new(SourceResolver::new(sources));
    }

    pub fn cancel_search(&mut self) -> u64 {
        if let Some(tok) = self.search_cancel.take() {
            tok.cancel();
        }
        self.search_generation = self.search_generation.wrapping_add(1);
        self.search_generation
    }

    pub fn build_addon_ui_items(&self, settings: &AppSettings) -> Vec<AddonUiItem> {
        settings
            .sources
            .addons
            .iter()
            .map(|a| {
                let st = self.addon_status.get(&a.id);
                let quality_label = a
                    .picked_quality
                    .clone()
                    .unwrap_or_else(|| "Default".to_string());
                AddonUiItem {
                    id: SharedString::from(&a.id),
                    name: SharedString::from(if a.name.is_empty() { &a.id } else { &a.name }),
                    version: SharedString::from(&a.version),
                    description: SharedString::from(&a.description),
                    install_url: SharedString::from(&a.install_url),
                    enabled: a.enabled,
                    auth_required: st.map(|s| s.auth_required).unwrap_or(a.auth_required),
                    health_status: SharedString::from(
                        st.map(|s| s.health_status.as_str())
                            .unwrap_or(if a.enabled {
                                "Terkonfigurasi"
                            } else {
                                "Nonaktif"
                            }),
                    ),
                    quality_label: SharedString::from(quality_label),
                    last_connected: SharedString::from(
                        st.map(|s| s.last_connected.as_str()).unwrap_or(""),
                    ),
                }
            })
            .collect()
    }

    pub fn update_health_from_outcome(
        &mut self,
        errors: &[(String, SourceError)],
        settings: &AppSettings,
    ) {
        let now_str = format_utc_hms();
        let err_map: HashMap<&str, &SourceError> =
            errors.iter().map(|(id, e)| (id.as_str(), e)).collect();

        for addon in &settings.sources.addons {
            if !addon.enabled {
                continue;
            }
            let entry = self.addon_status.entry(addon.id.clone()).or_default();
            if let Some(err) = err_map.get(addon.id.as_str()) {
                match err {
                    SourceError::AuthRequired | SourceError::AuthRejected(_) => {
                        entry.auth_required = true;
                        entry.health_status = "Perlu Autentikasi (401)".to_string();
                    }
                    SourceError::RateLimited { .. } => {
                        entry.health_status = "Batas Laju (429)".to_string();
                    }
                    other => {
                        entry.health_status = format!("Galat: {other}");
                    }
                }
            } else {
                entry.health_status = "Sehat".to_string();
                entry.last_connected = now_str.clone();
            }
        }

        if settings.sources.youtube_music_enabled {
            if let Some(err) = err_map.get("youtube-music") {
                self.yt_health = match err {
                    SourceError::AuthRequired | SourceError::AuthRejected(_) => {
                        "Perlu Autentikasi".to_string()
                    }
                    SourceError::RateLimited { .. } => "Batas Laju (429)".to_string(),
                    other => format!("Galat: {other}"),
                };
            } else {
                self.yt_health = "Sehat".to_string();
                self.yt_last_connected = now_str;
            }
        } else {
            self.yt_health = "Nonaktif".to_string();
        }
    }
}

/// Validates a user-pasted Addon URL (`http://` or `https://`).
pub fn validate_addon_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter an Addon installation URL".to_string());
    }
    let normalized = normalize_base_url(trimmed).map_err(|e| format!("Invalid URL: {e}"))?;
    let parsed = url::Url::parse(&normalized).map_err(|e| format!("Invalid URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Addon URL must use http:// or https://".to_string());
    }
    Ok(trimmed.to_string())
}

/// Probes an Addon URL's `/manifest.json` (with `/search?q=music` fallback) and builds `PersistedAddonConfig`.
pub async fn discover_and_test_addon(
    raw_url: String,
    proxy_router: Arc<ProxyRouter>,
) -> Result<(PersistedAddonConfig, AddonRuntimeStatus), String> {
    let validated = validate_addon_url(&raw_url)?;
    let cfg = AddonConfig {
        id: validated.clone(),
        raw_url: validated.clone(),
        picked_quality: None,
        enabled: true,
    };
    let client = Arc::new(
        AddonClient::with_proxy_router(cfg, proxy_router, env!("CARGO_PKG_VERSION"), None)
            .map_err(|e| e.to_string())?,
    );
    let manifest = client
        .discover_manifest(CancellationToken::new())
        .await
        .map_err(|e| e.to_string())?;

    let quality_options: Vec<String> = manifest
        .quality_options()
        .into_iter()
        .map(|o| o.value.clone())
        .collect();
    let default_quality = manifest
        .settings
        .iter()
        .find(|s| s.key == "quality")
        .and_then(|s| s.default_value.clone())
        .or_else(|| quality_options.first().cloned());

    let mut custom_settings = std::collections::BTreeMap::new();
    for s in &manifest.settings {
        if let Some(def) = &s.default_value {
            custom_settings.insert(s.key.clone(), def.clone());
        }
    }

    let persisted = PersistedAddonConfig {
        id: if manifest.id.is_empty() {
            validated.clone()
        } else {
            manifest.id.clone()
        },
        install_url: validated,
        enabled: true,
        picked_quality: default_quality,
        custom_settings,
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        description: manifest.description.clone(),
        auth_required: manifest.bitchord_auth,
    };

    let status = AddonRuntimeStatus {
        health_status: if manifest.bitchord_auth {
            "Manifes OK (Perlu Autentikasi)".to_string()
        } else {
            "Terhubung".to_string()
        },
        auth_required: manifest.bitchord_auth,
        last_connected: format_utc_hms(),
        quality_options,
    };

    Ok((persisted, status))
}

pub fn source_tracks_to_ui(tracks: &[SourceTrack]) -> ModelRc<SearchResultItem> {
    let items: Vec<SearchResultItem> = tracks
        .iter()
        .map(|t| {
            let duration_text = t
                .duration_secs
                .map(format_duration)
                .unwrap_or_else(|| "--".to_string());
            let advertised = [t.quality_hint.as_deref(), t.format_hint.as_deref()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");

            SearchResultItem {
                track_key: SharedString::from(&t.track_key),
                track_id: SharedString::from(&t.track_id),
                title: SharedString::from(&t.title),
                artist: SharedString::from(&t.artist),
                artist_id: SharedString::from(t.artist_id.as_deref().unwrap_or("")),
                album: SharedString::from(&t.album),
                duration_text: SharedString::from(duration_text),
                source_id: SharedString::from(&t.source_id),
                source_label: SharedString::from(&t.source_id),
                provider: SharedString::from(t.provider.as_deref().unwrap_or("")),
                advertised_quality: SharedString::from(advertised),
                download_status: SharedString::from("none"),
                download_progress: 0.0,
                browse_id: SharedString::default(),
                item_kind: SharedString::from("song"),
                artwork: Image::default(),
                has_artwork: false,
            }
        })
        .collect();
    VecModel::from_slice(&items)
}

/// Builds `TrackDetailsModel` separating Requested, Advertised, and Actual Resolved stream quality.
/// Never fabricates missing bit depth, sample rate, bitrate, or codec.
pub fn build_track_details(
    track: &SourceTrack,
    requested: QualityTier,
    resolved: Result<&ResolvedStream, &SourceError>,
) -> TrackDetailsModel {
    let advertised = [track.quality_hint.as_deref(), track.format_hint.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");

    let base = TrackDetailsModel {
        source_id: SharedString::from(&track.source_id),
        track_id: SharedString::from(&track.track_id),
        provider: SharedString::from(track.provider.as_deref().unwrap_or("")),
        title: SharedString::from(&track.title),
        artist: SharedString::from(&track.artist),
        album: SharedString::from(&track.album),
        duration: SharedString::from(track.duration_secs.map(format_duration).unwrap_or_default()),
        requested_quality: SharedString::from(requested.as_str()),
        advertised_quality: SharedString::from(advertised),
        resolved_quality: SharedString::default(),
        codec: SharedString::default(),
        bitrate: SharedString::default(),
        sample_rate: SharedString::default(),
        bit_depth: SharedString::default(),
        channels: SharedString::default(),
        transport: SharedString::default(),
        resolution_status: SharedString::default(),
    };

    match resolved {
        Ok(stream) => {
            let meta = &stream.metadata;
            let transport = match &stream.target {
                StreamTarget::HttpUrl(_) => "Progressive HTTP",
                StreamTarget::Manifest { kind, .. } => match kind {
                    bitchord_streaming::ManifestKind::Hls => "HLS Manifest",
                    bitchord_streaming::ManifestKind::Dash => "DASH Manifest",
                },
                StreamTarget::LocalPath(_) => "Local File",
            };
            let resolved_quality = format_resolved_quality(meta);
            TrackDetailsModel {
                resolved_quality: SharedString::from(resolved_quality),
                codec: SharedString::from(format!("{:?}", meta.codec)),
                bitrate: SharedString::from(
                    meta.bitrate_kbps
                        .map(|k| format!("{k} kbps"))
                        .unwrap_or_default(),
                ),
                sample_rate: SharedString::from(
                    meta.sample_rate_hz
                        .map(|hz| format!("{hz} Hz"))
                        .unwrap_or_default(),
                ),
                bit_depth: SharedString::from(
                    meta.bit_depth
                        .map(|b| format!("{b}-bit"))
                        .unwrap_or_default(),
                ),
                channels: SharedString::from(
                    meta.channels.map(|c| format!("{c} ch")).unwrap_or_default(),
                ),
                transport: SharedString::from(transport),
                resolution_status: SharedString::from("Stream siap diputar"),
                ..base
            }
        }
        Err(err) => TrackDetailsModel {
            resolution_status: SharedString::from(format!("Not resolved: {err}")),
            ..base
        },
    }
}

fn format_codec_display(codec: &AudioCodec) -> String {
    match codec {
        AudioCodec::Flac => "FLAC".to_string(),
        AudioCodec::Alac => "ALAC".to_string(),
        AudioCodec::Wav => "WAV".to_string(),
        AudioCodec::Aac => "AAC".to_string(),
        AudioCodec::Mp3 => "MP3".to_string(),
        AudioCodec::Opus => "Opus".to_string(),
        AudioCodec::Vorbis => "Vorbis".to_string(),
        other => format!("{other:?}"),
    }
}

/// Formats resolved stream quality cleanly without exposing raw `AUDIO_QUALITY_*` enums.
pub fn format_resolved_quality(meta: &AudioStreamMeta) -> String {
    let tier = match meta.quality_label.as_deref().map(str::trim) {
        Some("AUDIO_QUALITY_TINY") => Some("Hemat".to_string()),
        Some("AUDIO_QUALITY_LOW") => Some("Rendah".to_string()),
        Some("AUDIO_QUALITY_MEDIUM") => Some("Sedang".to_string()),
        Some("AUDIO_QUALITY_HIGH") => Some("Tinggi".to_string()),
        Some("HI_RES") | Some("HI_RES_LOSSLESS") => Some("Hi-Res".to_string()),
        Some("LOSSLESS") => Some("Lossless".to_string()),
        Some(other) if !other.is_empty() && !other.starts_with("AUDIO_QUALITY_") => {
            Some(other.to_string())
        }
        Some(raw_enum) => {
            let suffix = raw_enum
                .trim_start_matches("AUDIO_QUALITY_")
                .to_ascii_lowercase();
            Some(match suffix.as_str() {
                "tiny" => "Hemat".to_string(),
                "low" => "Rendah".to_string(),
                "medium" => "Sedang".to_string(),
                "high" => "Tinggi".to_string(),
                _ => suffix,
            })
        }
        None => None,
    };

    let mut parts: Vec<String> = Vec::new();
    if let Some(t) = tier {
        parts.push(t);
    } else {
        parts.push(format_codec_display(&meta.codec));
    }

    if let (Some(bd), Some(sr)) = (meta.bit_depth, meta.sample_rate_hz) {
        let khz = if sr % 1000 == 0 {
            format!("{} kHz", sr / 1000)
        } else {
            format!("{:.1} kHz", sr as f32 / 1000.0)
        };
        parts.push(format!("{bd}-bit · {khz}"));
    } else if let Some(kbps) = meta.bitrate_kbps {
        parts.push(format!("{kbps} kbps"));
    }

    parts.join(" · ")
}

pub fn format_duration(secs: u32) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

pub fn proxy_mode_label(mode: ProxyMode) -> &'static str {
    match mode {
        ProxyMode::Inherit => "Inherit",
        ProxyMode::Direct => "Direct",
        ProxyMode::Custom => "Custom",
    }
}

pub fn cycle_proxy_mode(mode: ProxyMode) -> ProxyMode {
    match mode {
        ProxyMode::Inherit => ProxyMode::Direct,
        ProxyMode::Direct => ProxyMode::Custom,
        ProxyMode::Custom => ProxyMode::Inherit,
    }
}

pub fn cycle_proxy_protocol(proto: ProxyProtocol) -> ProxyProtocol {
    match proto {
        ProxyProtocol::Http => ProxyProtocol::Https,
        ProxyProtocol::Https => ProxyProtocol::Socks5,
        ProxyProtocol::Socks5 => ProxyProtocol::Http,
    }
}

fn format_utc_hms() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() % 86400)
        .unwrap_or(0);
    format!(
        "{:02}:{:02}:{:02} UTC",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}
