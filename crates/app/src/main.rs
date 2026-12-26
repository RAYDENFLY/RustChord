#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(all(target_os = "windows", feature = "use-mimalloc"))]
#[global_allocator]
static GLOBAL_ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod artwork_loader;
mod diagnostics;
mod downloads;
#[cfg(windows)]
mod frameless_win;
#[cfg(windows)]
mod perf_win;
mod source_manager;
#[cfg(windows)]
mod tray;
mod updater;
mod youtube_webview;

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::artwork_loader::ArtworkPipeline;
use bitchord_audio_engine::dsp::{
    CrossfeedLevel, DspConfig, EnhancedConfig, EnhancedStyle, EqConfig, EqMode, EqPreset,
    FilterType, parse_autoeq_peq, sample_frequency_response_curve,
};
use bitchord_audio_output::{
    AudioOutputConfig, FallbackPolicy, OutputMode, OutputProfile, enumerate_all_devices,
};
use bitchord_integrations::{
    DEFAULT_DISCORD_APP_ID, DiscordActivity, DiscordPresenceConfig, DiscordPresenceManager,
    DiscordStatusDisplay, MediaControlsBridge,
};
use bitchord_library::ArtworkCache;
use bitchord_playback::{PlaybackController, PlaybackEngineCommand, PlaybackState};
use bitchord_settings::{
    AppSettings, DeviceAudioProfile, PersistedEnhancedProfile, PersistedEqBand, PersistedEqProfile,
    ProxyProtocol, SidePanelKind, ThemePreference, default_settings_path, load_settings,
    save_settings,
};
use bitchord_storage::{LibraryDatabase, PlaybackSessionState};
use bitchord_streaming::{QualityTier, SourceTrack, StreamRequest};
use bitchord_ui::motion::{
    AmbientColorAnimator, AmbientRgb, DampedSpring, ProgressInterpolator, SpringParams, TimedTween,
};
use bitchord_ui::ports::{PlaybackCommand, PlaybackGateway, PlaybackSnapshot};
use bitchord_ui::{
    AddonUiItem, ArtistPageUiModel, ArtistShelfUiItem, AudioDeviceUiItem, AudioOutputUiModel,
    AutoplayUiItem, CollectionPageUiModel, DownloadUiItem, EnhancedUiModel, EqBandUiItem,
    EqUiModel, HistoryUiItem, HomeShelfUiItem, LyricLineUiItem, MainWindow, MiniPlayerWindow,
    NavRoute, NavigationHistory, PlaylistTrackUiItem, QueueUiItem, SearchResultItem, ThemeTokens,
    UserPlaylistUiItem, parse_side_panel, side_panel_to_str,
};
use slint::{ComponentHandle, Model, ModelRc, PhysicalSize, SharedString, VecModel};
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use crate::source_manager::{
    SourceManager, build_track_details, cycle_proxy_mode, cycle_proxy_protocol,
    discover_and_test_addon, proxy_mode_label, source_tracks_to_ui,
};

/// Connected playback gateway backed by `PlaybackController` + `bitchord-audio-output`.
struct ConnectedPlaybackGateway {
    ctrl: Arc<PlaybackController>,
}

impl PlaybackGateway for ConnectedPlaybackGateway {
    fn dispatch(&self, command: PlaybackCommand) {
        let snap = self.ctrl.snapshot();
        match command {
            PlaybackCommand::TogglePlayPause => {
                if snap.state == PlaybackState::Playing {
                    self.ctrl.send(PlaybackEngineCommand::Pause);
                } else {
                    self.ctrl.send(PlaybackEngineCommand::Play);
                }
            }
            PlaybackCommand::NextTrack => {
                self.ctrl.send(PlaybackEngineCommand::NextTrack);
            }
            PlaybackCommand::PreviousTrack => {
                self.ctrl.send(PlaybackEngineCommand::Seek(0.0));
            }
            PlaybackCommand::SeekNormalized(ratio) => {
                if let Some(dur) = snap.duration_secs {
                    let target = (f64::from(ratio.clamp(0.0, 1.0)) * dur).max(0.0);
                    self.ctrl.send(PlaybackEngineCommand::Seek(target));
                }
            }
            PlaybackCommand::SetVolume(vol) => {
                self.ctrl.send(PlaybackEngineCommand::SetVolume(vol));
            }
            PlaybackCommand::SetMuted(muted) => {
                self.ctrl.send(PlaybackEngineCommand::SetMuted(muted));
            }
            PlaybackCommand::ToggleShuffle | PlaybackCommand::CycleRepeat => {}
        }
    }

    fn snapshot(&self) -> PlaybackSnapshot {
        let snap = self.ctrl.snapshot();
        let (title, subtitle) = match &snap.current_track {
            Some(t) => (t.title.clone(), t.artist.clone()),
            None => (
                "Tidak Memutar".to_string(),
                "Pilih lagu untuk diputar".to_string(),
            ),
        };
        let duration_seconds = snap.duration_secs.unwrap_or(0.0).max(0.0) as u32;
        let elapsed_seconds = snap.position_secs.max(0.0) as u32;
        let progress = snap
            .duration_secs
            .filter(|d| *d > 0.0)
            .map(|d| (snap.position_secs / d).clamp(0.0, 1.0) as f32)
            .unwrap_or(0.0);
        let status_label = match &snap.state {
            PlaybackState::Idle => "Siap".to_string(),
            PlaybackState::Loading => "Memuat stream...".to_string(),
            PlaybackState::Ready => "Siap".to_string(),
            PlaybackState::Playing => "Memutar".to_string(),
            PlaybackState::Paused => "Dijeda".to_string(),
            PlaybackState::Buffering => "Menyangga...".to_string(),
            PlaybackState::Seeking => "Mencari posisi...".to_string(),
            PlaybackState::Ended => "Selesai".to_string(),
            PlaybackState::Error(e) => format!("Galat: {e}"),
        };
        PlaybackSnapshot {
            title,
            subtitle,
            status_label,
            is_playing: snap.state == PlaybackState::Playing,
            progress,
            elapsed_seconds,
            duration_seconds,
            engine_connected: snap.output_attached,
        }
    }
}

struct AppController {
    settings: AppSettings,
    settings_path: Option<PathBuf>,
    history: NavigationHistory,
    search_query: String,
    shuffle_enabled: bool,
    repeat_mode: i32,
    playback: Box<dyn PlaybackGateway>,
    playback_ctrl: Arc<PlaybackController>,
    db: LibraryDatabase,
    artwork_pipeline: ArtworkPipeline,
    lyrics_service: Arc<bitchord_lyrics::LyricsService>,
    current_lyrics_query: Option<bitchord_lyrics::LyricsQuery>,
    dsp: DspConfig,
    autoeq_status: String,
    resolve_cancel: Option<CancellationToken>,
    resolve_generation: u64,
    consecutive_resolve_failures: u8,
    auto_advancing: bool,
    sources: SourceManager,
    runtime: Arc<Runtime>,
    autoplay_queue: Vec<SourceTrack>,
    autoplay_loading: bool,
    autoplay_error: String,
    autoplay_seed_video_id: String,
    autoplay_seed_title: String,
    autoplay_continuation: Option<String>,
    autoplay_cache: HashMap<String, (Instant, Vec<SourceTrack>, Option<String>)>,
    recent_played_ids: VecDeque<String>,
    history_recorded_key: Option<String>,
    search_played_tracks: Vec<SourceTrack>,
    discord_rpc: DiscordPresenceManager,
    downloads: crate::downloads::DownloadManager,
    artist_id_index: HashMap<String, String>,
    artist_cache: HashMap<String, (Instant, bitchord_streaming::youtube::InnertubeArtistPage)>,
    collection_cache:
        HashMap<String, (Instant, bitchord_streaming::youtube::InnertubePlaylistPage)>,
    current_artist_page_tracks: Vec<SourceTrack>,
    current_collection_tracks: Vec<SourceTrack>,
    followed_artists: std::collections::HashSet<String>,
    latest_release: Option<updater::ReleaseInfo>,
    update_cancel: Option<CancellationToken>,
}

impl AppController {
    fn new(settings: AppSettings, settings_path: Option<PathBuf>, runtime: Arc<Runtime>) -> Self {
        let mut sources = SourceManager::from_settings(&settings);
        let db = settings_path
            .as_deref()
            .and_then(|p| p.parent().map(|d| d.join("library.db")))
            .and_then(|p| LibraryDatabase::open(&p).ok())
            .unwrap_or_else(|| {
                LibraryDatabase::open_in_memory().expect("in-memory SQLite library database")
            });
        sources.db = Some(db.clone());
        sources.rebuild_resolver(&settings);
        let art_dir = settings_path
            .as_deref()
            .and_then(|p| p.parent().map(|d| d.join("cache").join("artwork")))
            .unwrap_or_else(|| std::env::temp_dir().join("bitchord-artwork-cache"));
        let artwork_cache = ArtworkCache::new(art_dir);
        let artwork_pipeline =
            ArtworkPipeline::new(artwork_cache, Arc::clone(&sources.proxy_router));
        let lyrics_dir = settings_path
            .as_deref()
            .and_then(|p| p.parent().map(|d| d.join("lyrics_cache")))
            .unwrap_or_else(bitchord_lyrics::LyricsDiskCache::default_dir);
        let yt_client = Arc::new(bitchord_streaming::youtube::InnertubeClient::new(
            Arc::clone(&sources.proxy_router),
            Arc::clone(&sources.yt_auth),
        ));
        let lyrics_service = Arc::new(bitchord_lyrics::LyricsService::new(
            bitchord_lyrics::LyricsDiskCache::new(lyrics_dir),
            Arc::clone(&sources.proxy_router),
            yt_client,
        ));
        let playback_ctrl = Arc::new(PlaybackController::new(
            Arc::clone(&sources.proxy_router),
            runtime.handle().clone(),
        ));
        let output_cfg = build_output_config(&settings);
        playback_ctrl.send(PlaybackEngineCommand::SetOutputConfig(output_cfg));
        playback_ctrl.send(PlaybackEngineCommand::SetVolume(settings.audio.volume));
        playback_ctrl.send(PlaybackEngineCommand::SetMuted(settings.audio.muted));
        let dsp = DspConfig {
            bit_perfect_bypass: settings.audio.bit_perfect_exclusive,
            enhanced: EnhancedConfig {
                enabled: settings.audio.enhanced.enabled,
                intensity: settings.audio.enhanced.intensity.clamp(0.0, 1.0),
                style: EnhancedStyle::from_label(&settings.audio.enhanced.style)
                    .unwrap_or(EnhancedStyle::Natural),
                bass_enhancer_enabled: settings.audio.enhanced.bass_enhancer,
                bass_reduce_enabled: settings.audio.enhanced.bass_reduce,
                clarity_exciter_enabled: settings.audio.enhanced.clarity_exciter,
                stereo_widener_enabled: settings.audio.enhanced.stereo_widener,
                crossfeed_level: CrossfeedLevel::from_label(&settings.audio.enhanced.crossfeed)
                    .unwrap_or(CrossfeedLevel::Off),
                dynamic_loudness_enabled: settings.audio.enhanced.dynamic_loudness,
                ab_compare_bypass: false,
                playback_volume: settings.audio.volume,
            },
            ..Default::default()
        };
        playback_ctrl.send(PlaybackEngineCommand::SetDspConfig(dsp.clone()));
        let search_played_tracks: Vec<SourceTrack> = db
            .list_search_played(20)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|json| serde_json::from_str::<SourceTrack>(&json).ok())
            .collect();
        let discord_rpc = DiscordPresenceManager::spawn(build_discord_presence_config(&settings));
        let downloads = crate::downloads::DownloadManager::new(Arc::new(db.clone()));
        Self {
            settings,
            settings_path,
            history: NavigationHistory::default(),
            search_query: String::new(),
            shuffle_enabled: false,
            repeat_mode: 0,
            playback: Box::new(ConnectedPlaybackGateway {
                ctrl: Arc::clone(&playback_ctrl),
            }),
            playback_ctrl,
            db,
            artwork_pipeline,
            lyrics_service,
            current_lyrics_query: None,
            dsp,
            autoeq_status: String::new(),
            resolve_cancel: None,
            resolve_generation: 0,
            consecutive_resolve_failures: 0,
            auto_advancing: false,
            sources,
            runtime,
            autoplay_queue: Vec::new(),
            autoplay_loading: false,
            autoplay_error: String::new(),
            autoplay_seed_video_id: String::new(),
            autoplay_seed_title: String::new(),
            autoplay_continuation: None,
            autoplay_cache: HashMap::new(),
            recent_played_ids: VecDeque::with_capacity(30),
            history_recorded_key: None,
            search_played_tracks,
            discord_rpc,
            downloads,
            artist_id_index: HashMap::new(),
            artist_cache: HashMap::new(),
            collection_cache: HashMap::new(),
            current_artist_page_tracks: Vec::new(),
            current_collection_tracks: Vec::new(),
            followed_artists: std::collections::HashSet::new(),
            latest_release: None,
            update_cancel: None,
        }
    }

    fn collect_memory_diagnostics(
        &self,
        lyrics_lines_len: usize,
        lyrics_bytes_est: usize,
    ) -> crate::diagnostics::MemoryDiagnosticsSnapshot {
        let proc_mem = crate::diagnostics::read_process_memory();
        let snap = self.playback_ctrl.snapshot();
        let (img_enc_cnt, img_enc_bytes, img_dec_cnt, img_dec_bytes) =
            self.artwork_pipeline.cache_stats();
        let queue_len = self
            .playback_ctrl
            .queue()
            .lock()
            .map(|q| q.items().len())
            .unwrap_or(0);
        crate::diagnostics::MemoryDiagnosticsSnapshot {
            working_set_bytes: proc_mem.working_set_bytes,
            private_bytes: proc_mem.private_bytes,
            stream_buffer_bytes: bitchord_audio_engine::current_stream_buffer_bytes(),
            ring_buffer_bytes: snap.ring_buffer_bytes,
            pcm_held_bytes: snap.pcm_scratch_bytes,
            image_encoded_count: img_enc_cnt,
            image_encoded_bytes: img_enc_bytes,
            image_decoded_count: img_dec_cnt,
            image_decoded_bytes: img_dec_bytes,
            lyrics_cache_count: if lyrics_lines_len > 0 { 1 } else { 0 },
            lyrics_cache_bytes: lyrics_bytes_est,
            queue_len,
            autoplay_len: self.autoplay_queue.len(),
        }
    }

    fn record_recent_played(&mut self, track: &SourceTrack) {
        let key = if !track.track_id.is_empty() {
            track.track_id.clone()
        } else {
            track.track_key.clone()
        };
        if key.is_empty() {
            return;
        }
        self.recent_played_ids.retain(|k| k != &key);
        self.recent_played_ids.push_back(key);
        while self.recent_played_ids.len() > 30 {
            self.recent_played_ids.pop_front();
        }
    }

    fn is_recently_played(&self, track: &SourceTrack) -> bool {
        let key = if !track.track_id.is_empty() {
            &track.track_id
        } else {
            &track.track_key
        };
        self.recent_played_ids.iter().any(|k| k == key)
    }

    fn persist_settings(&self) {
        let Some(path) = &self.settings_path else {
            return;
        };
        if let Err(err) = save_settings(path, &self.settings) {
            warn!(%err, ?path, "Failed to persist settings");
        }
    }

    fn is_dark(&self) -> bool {
        match self.settings.theme {
            ThemePreference::Dark | ThemePreference::System => true,
            ThemePreference::Light => false,
        }
    }

    fn toggle_theme(&mut self) -> bool {
        self.settings.theme = if self.is_dark() {
            ThemePreference::Light
        } else {
            ThemePreference::Dark
        };
        self.persist_settings();
        self.is_dark()
    }

    fn toggle_panel(&mut self, requested: SidePanelKind) -> SidePanelKind {
        if self.settings.ui.active_panel == requested {
            self.settings.ui.active_panel = SidePanelKind::None;
        } else {
            self.settings.ui.active_panel = requested;
        }
        self.persist_settings();
        self.settings.ui.active_panel
    }

    fn close_panel(&mut self) -> SidePanelKind {
        self.settings.ui.active_panel = SidePanelKind::None;
        self.persist_settings();
        SidePanelKind::None
    }

    fn set_volume(&mut self, volume: f32) -> f32 {
        let clamped = volume.clamp(0.0, 1.0);
        self.settings.audio.volume = clamped;
        if clamped > 0.0 && self.settings.audio.muted {
            self.settings.audio.muted = false;
        }
        self.playback.dispatch(PlaybackCommand::SetVolume(clamped));
        self.persist_settings();
        clamped
    }

    fn toggle_mute(&mut self) -> bool {
        self.settings.audio.muted = !self.settings.audio.muted;
        self.playback
            .dispatch(PlaybackCommand::SetMuted(self.settings.audio.muted));
        self.persist_settings();
        self.settings.audio.muted
    }

    fn toggle_bit_perfect(&mut self) -> bool {
        self.settings.audio.bit_perfect_exclusive = !self.settings.audio.bit_perfect_exclusive;
        self.dsp.bit_perfect_bypass = self.settings.audio.bit_perfect_exclusive;
        self.playback_ctrl
            .send(PlaybackEngineCommand::SetOutputConfig(build_output_config(
                &self.settings,
            )));
        self.playback_ctrl
            .send(PlaybackEngineCommand::SetDspConfig(self.dsp.clone()));
        self.persist_settings();
        self.settings.audio.bit_perfect_exclusive
    }

    fn push_dsp_config(&mut self) {
        self.dsp.bit_perfect_bypass = self.settings.audio.bit_perfect_exclusive;
        self.playback_ctrl
            .send(PlaybackEngineCommand::SetDspConfig(self.dsp.clone()));
        if let Some(ref dev_id) = self.settings.audio.preferred_device.clone() {
            let prof = snapshot_device_profile(dev_id, &self.settings, &self.dsp);
            self.settings.audio.save_device_profile(prof);
            self.persist_settings();
        }
    }

    fn select_audio_device(&mut self, device_id: Option<String>) {
        if let Some(ref prev_id) = self.settings.audio.preferred_device.clone() {
            let prof = snapshot_device_profile(prev_id, &self.settings, &self.dsp);
            self.settings.audio.save_device_profile(prof);
        }
        self.settings.audio.preferred_device = device_id.clone();
        if let Some(ref next_id) = device_id
            && let Some(prof) = self.settings.audio.device_profile(next_id).cloned()
        {
            self.settings.audio.bit_perfect_exclusive = prof.bit_perfect_profile;
            apply_device_profile(&prof, &mut self.dsp);
        }
        self.dsp.bit_perfect_bypass = self.settings.audio.bit_perfect_exclusive;
        self.playback_ctrl
            .send(PlaybackEngineCommand::SetOutputConfig(build_output_config(
                &self.settings,
            )));
        self.playback_ctrl
            .send(PlaybackEngineCommand::SetDspConfig(self.dsp.clone()));
        self.persist_settings();
    }
}

fn snapshot_device_profile(
    device_id: &str,
    settings: &AppSettings,
    dsp: &DspConfig,
) -> DeviceAudioProfile {
    DeviceAudioProfile {
        device_id: device_id.to_string(),
        exclusive_mode: settings.audio.bit_perfect_exclusive,
        bit_perfect_profile: settings.audio.bit_perfect_exclusive,
        preferred_sample_rate_hz: None,
        preferred_channels: None,
        loudness_enabled: dsp.loudness.enabled,
        loudness_intensity: dsp.loudness.intensity,
        limiter_enabled: dsp.limiter.enabled,
        limiter_ceiling_db: dsp.limiter.ceiling_db,
        crossfade_enabled: dsp.crossfade.enabled,
        crossfade_secs: dsp.crossfade.duration_secs,
        eq: PersistedEqProfile {
            enabled: dsp.eq.enabled,
            graphic_mode: dsp.eq.mode == EqMode::Graphic,
            preset: dsp.eq.preset.as_str().to_string(),
            preamp_db: dsp.eq.preamp_db,
            auto_preamp: dsp.eq.auto_preamp,
            iem_model: None,
            target_curve: None,
            bands: dsp
                .eq
                .bands
                .iter()
                .map(|b| PersistedEqBand {
                    enabled: b.enabled,
                    filter_type: b.filter_type.as_str().to_string(),
                    frequency_hz: b.frequency_hz,
                    gain_db: b.gain_db,
                    q: b.q,
                })
                .collect(),
        },
        enhanced: PersistedEnhancedProfile {
            enabled: dsp.enhanced.enabled,
            intensity: dsp.enhanced.intensity,
            style: dsp.enhanced.style.as_str().to_string(),
            bass_enhancer: dsp.enhanced.bass_enhancer_enabled,
            bass_reduce: dsp.enhanced.bass_reduce_enabled,
            clarity_exciter: dsp.enhanced.clarity_exciter_enabled,
            stereo_widener: dsp.enhanced.stereo_widener_enabled,
            crossfeed: dsp.enhanced.crossfeed_level.as_str().to_string(),
            dynamic_loudness: dsp.enhanced.dynamic_loudness_enabled,
        },
    }
}

fn apply_device_profile(prof: &DeviceAudioProfile, dsp: &mut DspConfig) {
    dsp.loudness.enabled = prof.loudness_enabled;
    dsp.loudness.intensity = prof.loudness_intensity;
    dsp.limiter.enabled = prof.limiter_enabled;
    dsp.limiter.ceiling_db = prof.limiter_ceiling_db;
    dsp.crossfade.enabled = prof.crossfade_enabled;
    dsp.crossfade.duration_secs = prof.crossfade_secs;
    dsp.enhanced.enabled = prof.enhanced.enabled;
    dsp.enhanced.intensity = prof.enhanced.intensity.clamp(0.0, 1.0);
    dsp.enhanced.style =
        EnhancedStyle::from_label(&prof.enhanced.style).unwrap_or(EnhancedStyle::Natural);
    dsp.enhanced.bass_enhancer_enabled = prof.enhanced.bass_enhancer;
    dsp.enhanced.bass_reduce_enabled = prof.enhanced.bass_reduce;
    dsp.enhanced.clarity_exciter_enabled = prof.enhanced.clarity_exciter;
    dsp.enhanced.stereo_widener_enabled = prof.enhanced.stereo_widener;
    dsp.enhanced.crossfeed_level =
        CrossfeedLevel::from_label(&prof.enhanced.crossfeed).unwrap_or(CrossfeedLevel::Off);
    dsp.enhanced.dynamic_loudness_enabled = prof.enhanced.dynamic_loudness;
    dsp.eq.enabled = prof.eq.enabled;
    dsp.eq.mode = if prof.eq.graphic_mode {
        EqMode::Graphic
    } else {
        EqMode::Parametric
    };
    dsp.eq.preset = EqPreset::from_label(&prof.eq.preset).unwrap_or(EqPreset::Custom);
    dsp.eq.preamp_db = prof.eq.preamp_db;
    dsp.eq.auto_preamp = prof.eq.auto_preamp;
    for (idx, b) in prof.eq.bands.iter().take(dsp.eq.bands.len()).enumerate() {
        dsp.eq.bands[idx].enabled = b.enabled;
        dsp.eq.bands[idx].filter_type =
            FilterType::from_label(&b.filter_type).unwrap_or(FilterType::Peaking);
        dsp.eq.bands[idx].frequency_hz = b.frequency_hz;
        dsp.eq.bands[idx].gain_db = b.gain_db;
        dsp.eq.bands[idx].q = b.q;
    }
}

fn build_output_config(settings: &AppSettings) -> AudioOutputConfig {
    let exclusive = settings.audio.bit_perfect_exclusive;
    AudioOutputConfig {
        preferred_device_id: settings.audio.preferred_device.clone(),
        profile: if exclusive {
            OutputProfile::BitPerfect
        } else {
            OutputProfile::Enhanced
        },
        mode: if exclusive {
            OutputMode::Exclusive
        } else {
            OutputMode::Shared
        },
        fallback_policy: if exclusive {
            FallbackPolicy::ExactOnly
        } else {
            FallbackPolicy::ClosestSupported
        },
        bypass_software_volume: exclusive,
        dsp_enabled: false,
    }
}

fn format_mm_ss(secs: u32) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

fn sync_playback_to_ui(window: &MainWindow, controller: &AppController) {
    let snap = controller.playback.snapshot();
    let safe_progress = if snap.duration_seconds > 0 && snap.progress.is_finite() {
        snap.progress.clamp(0.0, 1.0)
    } else {
        0.0
    };
    sync_playback_motion_snapshot(
        &snap.title,
        safe_progress,
        snap.duration_seconds as f32,
        snap.is_playing,
        snap.status_label == "Mencari posisi...",
    );
    if window.get_track_title().as_str() != snap.title {
        window.set_track_title(SharedString::from(&snap.title));
    }
    if window.get_track_subtitle().as_str() != snap.subtitle {
        window.set_track_subtitle(SharedString::from(&snap.subtitle));
    }
    if window.get_playback_status().as_str() != snap.status_label {
        window.set_playback_status(SharedString::from(&snap.status_label));
    }
    if window.get_is_playing() != snap.is_playing {
        window.set_is_playing(snap.is_playing);
    }
    if (!snap.is_playing || snap.duration_seconds == 0)
        && (window.get_progress() - safe_progress).abs() >= 0.0015
    {
        window.set_progress(safe_progress);
    }
    let elapsed_str = format_mm_ss(snap.elapsed_seconds);
    if window.get_elapsed_text().as_str() != elapsed_str {
        window.set_elapsed_text(SharedString::from(elapsed_str));
    }
    let duration_str = format_mm_ss(snap.duration_seconds);
    if window.get_duration_text().as_str() != duration_str {
        window.set_duration_text(SharedString::from(duration_str));
    }
    if snap.is_playing {
        // Lyrics are synced exclusively from the single monotonic clock in the UI timer.
    } else if window.get_active_lyric_index() < 0 && window.get_lyrics_synced() {
        let elapsed_est = UI_MOTION.with(|m| m.borrow().progress_interp.elapsed_secs);
        let mini_opt = UI_MOTION.with(|m| m.borrow().mini_ui.as_ref().and_then(|w| w.upgrade()));
        sync_active_lyric(window, mini_opt.as_ref(), elapsed_est, true, "paused_init");
    }

    let pb_snap = controller.playback_ctrl.snapshot();
    sync_discord_presence(controller, &pb_snap);
    let discord_status = controller.discord_rpc.status_text();
    if window.get_discord_status_text().as_str() != discord_status {
        window.set_discord_status_text(SharedString::from(discord_status));
    }
    let discord_diag = controller.discord_rpc.diagnostics_text();
    if window.get_discord_diagnostics_text().as_str() != discord_diag {
        window.set_discord_diagnostics_text(SharedString::from(discord_diag));
    }
    let mode = if controller.settings.audio.bit_perfect_exclusive {
        OutputMode::Exclusive
    } else {
        OutputMode::Shared
    };
    let model = match pb_snap.output_status {
        Some(st) => {
            let source_codec = pb_snap
                .source_format
                .as_ref()
                .map(|sf| format!("{:?}", sf.codec));
            let out_cfg = build_output_config(&controller.settings);
            let (rate, fmt, ch, bp, conv) = match st.negotiated {
                Some(neg) => {
                    let bp_status = bitchord_audio_output::evaluate_bit_perfect_for_source(
                        source_codec.as_deref(),
                        &out_cfg,
                        &neg,
                    );
                    (
                        format!("{} Hz", neg.sample_rate_hz),
                        neg.sample_format.to_string(),
                        neg.channels.to_string(),
                        bp_status.to_string(),
                        neg.conversion_reason
                            .unwrap_or_else(|| "None (Native)".to_string()),
                    )
                }
                None => (
                    "--".to_string(),
                    "--".to_string(),
                    "--".to_string(),
                    "Siap".to_string(),
                    "--".to_string(),
                ),
            };
            AudioOutputUiModel {
                backend: SharedString::from(st.backend.to_string()),
                device_name: SharedString::from(st.device_name),
                mode: SharedString::from(st.mode.to_string()),
                sample_rate: SharedString::from(rate),
                sample_format: SharedString::from(fmt),
                channels: SharedString::from(ch),
                connection_status: SharedString::from(if st.connected {
                    "Terhubung"
                } else {
                    "Terputus"
                }),
                underrun_count: SharedString::from(st.underrun_count.to_string()),
                bit_perfect_status: SharedString::from(bp),
                conversion_status: SharedString::from(conv),
                error_message: SharedString::from(st.last_error.unwrap_or_default()),
            }
        }
        None => AudioOutputUiModel {
            backend: SharedString::from(if mode == OutputMode::Exclusive {
                "WASAPI Eksklusif"
            } else {
                "CPAL Berbagi"
            }),
            device_name: SharedString::from(
                controller
                    .settings
                    .audio
                    .preferred_device
                    .as_deref()
                    .unwrap_or("Default Sistem"),
            ),
            mode: SharedString::from(mode.to_string()),
            sample_rate: SharedString::from("--"),
            sample_format: SharedString::from("--"),
            channels: SharedString::from("--"),
            connection_status: SharedString::from("Siap"),
            underrun_count: SharedString::from("0"),
            bit_perfect_status: SharedString::from(if mode == OutputMode::Exclusive {
                "Siap (Belum terverifikasi)"
            } else {
                "Tidak berlaku (Mode Berbagi)"
            }),
            conversion_status: SharedString::from("--"),
            error_message: SharedString::from(""),
        },
    };
    window.set_audio_output(model);
}

fn best_track_cover_url(track: &SourceTrack) -> Option<String> {
    if let Some(url) = track
        .artwork_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        return Some(url.to_string());
    }
    if track.source_kind == bitchord_streaming::SourceKind::YouTubeMusic
        && !track.track_id.trim().is_empty()
    {
        return Some(format!(
            "https://i.ytimg.com/vi/{}/hqdefault.jpg",
            track.track_id.trim()
        ));
    }
    None
}

fn spawn_queue_artwork_loads(
    tracks: &[SourceTrack],
    pipeline: ArtworkPipeline,
    rt: &Runtime,
    weak_ui: slint::Weak<MainWindow>,
) {
    for (idx, track) in tracks.iter().take(40).enumerate() {
        let Some(url) = best_track_cover_url(track) else {
            continue;
        };
        let pip = pipeline.clone();
        let w = weak_ui.clone();
        rt.spawn(async move {
            if let Ok(decoded) = pip
                .fetch_and_decode_sized(&url, 128, CancellationToken::new())
                .await
            {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = w.upgrade() {
                        let model = win.get_queue_items();
                        if let Some(vm) = model.as_any().downcast_ref::<VecModel<QueueUiItem>>()
                            && let Some(mut row) = vm.row_data(idx)
                        {
                            row.artwork = decoded.to_slint_image();
                            row.has_artwork = true;
                            vm.set_row_data(idx, row);
                        }
                    }
                });
            }
        });
    }
}

const MAX_AUTOPLAY_QUEUE_LEN: usize = 50;
const MAX_AUTOPLAY_CACHE_ENTRIES: usize = 5;
const HISTORY_PAGE_SIZE: usize = 50;

fn replace_vec_model<T: Clone + 'static>(model: &ModelRc<T>, items: Vec<T>) -> Option<ModelRc<T>> {
    if let Some(vm) = model.as_any().downcast_ref::<VecModel<T>>() {
        vm.set_vec(items);
        None
    } else {
        Some(ModelRc::new(VecModel::from(items)))
    }
}

fn sync_queue_to_ui(window: &MainWindow, controller: &AppController) {
    let mut raw_tracks = Vec::new();
    let items: Vec<QueueUiItem> = if let Ok(q) = controller.playback_ctrl.queue().lock() {
        let cur = q.cursor();
        raw_tracks = q.items().to_vec();
        q.items()
            .iter()
            .enumerate()
            .map(|(idx, t)| QueueUiItem {
                title: SharedString::from(&t.title),
                artist: SharedString::from(&t.artist),
                artist_id: SharedString::from(t.artist_id.as_deref().unwrap_or("")),
                source: SharedString::from(t.provider.as_deref().unwrap_or(&t.source_id)),
                is_current: cur == Some(idx),
                duration_text: SharedString::from(
                    t.duration_secs.map(format_mm_ss).unwrap_or_default(),
                ),
                artwork: slint::Image::default(),
                has_artwork: false,
            })
            .collect()
    } else {
        Vec::new()
    };
    if let Some(new_model) = replace_vec_model(&window.get_queue_items(), items) {
        window.set_queue_items(new_model);
    }
    spawn_queue_artwork_loads(
        &raw_tracks,
        controller.artwork_pipeline.clone(),
        &controller.runtime,
        window.as_weak(),
    );
    sync_autoplay_to_ui(window, controller);
}

fn sync_autoplay_to_ui(window: &MainWindow, controller: &AppController) {
    window.set_autoplay_enabled(controller.settings.audio.autoplay_enabled);
    window.set_autoplay_loading(controller.autoplay_loading);
    window.set_autoplay_error(SharedString::from(&controller.autoplay_error));
    window.set_autoplay_seed_title(SharedString::from(&controller.autoplay_seed_title));
    let ap_items: Vec<AutoplayUiItem> = controller
        .autoplay_queue
        .iter()
        .take(MAX_AUTOPLAY_QUEUE_LEN)
        .map(|t| AutoplayUiItem {
            title: SharedString::from(&t.title),
            artist: SharedString::from(&t.artist),
            artist_id: SharedString::from(t.artist_id.as_deref().unwrap_or("")),
            duration_text: SharedString::from(
                t.duration_secs.map(format_mm_ss).unwrap_or_default(),
            ),
            artwork: slint::Image::default(),
            has_artwork: false,
        })
        .collect();
    if let Some(new_model) = replace_vec_model(&window.get_autoplay_items(), ap_items) {
        window.set_autoplay_items(new_model);
    }
}

/// Pure next-track selector: manual queue first, then `autoplay_queue` when `repeat_mode == 0` and `autoplay_enabled`.
/// Returns `(selected_track, need_continuation_refill)`.
fn select_next_track_with_autoplay(
    queue: &mut bitchord_playback::PlaybackQueue,
    autoplay_queue: &mut Vec<SourceTrack>,
    repeat_mode: i32,
    shuffle: bool,
    autoplay_enabled: bool,
) -> (Option<SourceTrack>, bool) {
    if let Some(track) = queue.advance_with_repeat(repeat_mode, shuffle).cloned() {
        return (Some(track), false);
    }
    if repeat_mode != 0 || !autoplay_enabled || autoplay_queue.is_empty() {
        return (None, false);
    }
    let idx = if shuffle && autoplay_queue.len() > 1 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as usize)
            .unwrap_or(0);
        nanos % autoplay_queue.len()
    } else {
        0
    };
    let next = autoplay_queue.remove(idx);
    queue.append_and_advance(next.clone());
    let need_refill = autoplay_queue.len() <= 5;
    (Some(next), need_refill)
}

fn sync_lyrics_settings_to_ui(window: &MainWindow, cfg: &bitchord_settings::LyricsSettings) {
    window.set_lyrics_lrclib_enabled(cfg.lrclib_enabled);
    window.set_lyrics_yt_enabled(cfg.youtube_enabled);
    window.set_lyrics_ovh_enabled(cfg.lyrics_ovh_enabled);
    window.set_lyrics_local_enabled(cfg.local_enabled);
    window.set_lyrics_prefer_synced(cfg.prefer_synced);
    let labels: Vec<&str> = cfg
        .priority_order
        .iter()
        .map(|id| match id.as_str() {
            "lrclib" => "LRCLIB",
            "youtube-music" => "YouTube Music",
            "lyrics-ovh" => "Lyrics.ovh",
            "local" => "Lokal",
            other => other,
        })
        .collect();
    window.set_lyrics_priority_text(SharedString::from(labels.join(" -> ")));
    window.set_lyrics_font_size(cfg.lyrics_font_size.clamp(14.0, 34.0));
}

fn spawn_lyrics_lookup(
    query: bitchord_lyrics::LyricsQuery,
    service: Arc<bitchord_lyrics::LyricsService>,
    settings: bitchord_settings::LyricsSettings,
    force_refresh: bool,
    rt: &Runtime,
    weak_ui: slint::Weak<MainWindow>,
    cancel: CancellationToken,
) {
    if let Some(win) = weak_ui.upgrade() {
        // Hold previous lyrics briefly until new lyrics resolve so MiniPlayer does not flicker
        win.set_lyrics_status(SharedString::from("Memuat lirik..."));
    }
    rt.spawn(async move {
        let outcome = service
            .lookup(&query, &settings, force_refresh, cancel.clone())
            .await;
        if cancel.is_cancelled() {
            return;
        }
        let _ = slint::invoke_from_event_loop(move || {
            let Some(win) = weak_ui.upgrade() else {
                return;
            };
            match outcome {
                bitchord_lyrics::LyricsLookupOutcome::Found(res) => {
                    let synced = res.parsed.synced;
                    let line_count = res.parsed.lines.len();
                    let src_name = res.source_name.clone();
                    tracing::info!(
                        target: "bitchord::lyrics",
                        title = %query.title,
                        artist = %query.artist,
                        source = %src_name,
                        lines = line_count,
                        synced = synced,
                        instrumental = res.instrumental,
                        "Lyrics loaded and applied to Slint UI"
                    );
                    let items: Vec<LyricLineUiItem> = res
                        .parsed
                        .lines
                        .into_iter()
                        .map(|l| LyricLineUiItem {
                            text: SharedString::from(if l.text.is_empty() {
                                "• • •".to_string()
                            } else {
                                l.text
                            }),
                            start_secs: l.time_ms as f32 / 1000.0,
                            has_timestamp: synced,
                            is_active: false,
                        })
                        .collect();
                    win.set_lyrics_lines(ModelRc::new(VecModel::from(items)));
                    win.set_lyrics_synced(synced);
                    win.set_lyrics_instrumental(res.instrumental);
                    win.set_lyrics_source_name(SharedString::from(res.source_name));
                    win.set_active_lyric_index(-1);
                    win.set_lyrics_status(SharedString::from(if res.instrumental {
                        "Lagu instrumental"
                    } else if synced {
                        "Lirik tersinkron"
                    } else {
                        "Lirik tidak tersinkron"
                    }));
                    let (elapsed_est, mini_opt) = UI_MOTION.with(|m| {
                        let mut g = m.borrow_mut();
                        let pos = g.progress_interp.elapsed_secs;
                        g.last_lyric_elapsed_secs = pos;
                        (pos, g.mini_ui.as_ref().and_then(|w| w.upgrade()))
                    });
                    sync_active_lyric(&win, mini_opt.as_ref(), elapsed_est, true, "lyrics_loaded");
                }
                bitchord_lyrics::LyricsLookupOutcome::NotFound => {
                    tracing::info!(
                        target: "bitchord::lyrics",
                        title = %query.title,
                        artist = %query.artist,
                        "Lyrics not found across providers"
                    );
                    win.set_lyrics_lines(ModelRc::new(VecModel::from(
                        Vec::<LyricLineUiItem>::new(),
                    )));
                    win.set_lyrics_synced(false);
                    win.set_lyrics_instrumental(false);
                    win.set_lyrics_source_name(SharedString::from(""));
                    win.set_active_lyric_index(-1);
                    win.set_lyrics_status(SharedString::from(
                        "Lirik tidak tersedia untuk lagu ini.",
                    ));
                }
                bitchord_lyrics::LyricsLookupOutcome::Cancelled => {}
            }
        });
    });
}

struct UiMotionCoordinator {
    fullscreen_spring: DampedSpring,
    ambient: AmbientColorAnimator,
    mesh_phase: f32,
    eq_phase: f32,
    reduced_motion: bool,
    page_tween: TimedTween,
    page_stagger_ms: f32,
    search_tween: TimedTween,
    search_stagger_ms: f32,
    search_open: bool,
    track_tween: TimedTween,
    last_track_title: String,
    fav_burst_tween: TimedTween,
    toast_tween: TimedTween,
    toast_hold_secs: f32,
    toast_dismissing: bool,
    progress_interp: ProgressInterpolator,
    last_lyric_elapsed_secs: f32,
    last_tick: Option<Instant>,
    timer: slint::Timer,
    drift_timer: slint::Timer,
    weak_ui: Option<slint::Weak<MainWindow>>,
    mini_ui: Option<slint::Weak<MiniPlayerWindow>>,
}

impl Default for UiMotionCoordinator {
    fn default() -> Self {
        Self {
            fullscreen_spring: DampedSpring::new(0.0, SpringParams::sheet()),
            ambient: AmbientColorAnimator::new(AmbientRgb::DEFAULT_DARK),
            mesh_phase: 0.0,
            eq_phase: 0.0,
            reduced_motion: false,
            page_tween: TimedTween::settled(0.30),
            page_stagger_ms: 500.0,
            search_tween: TimedTween::settled(0.20),
            search_stagger_ms: 500.0,
            search_open: false,
            track_tween: TimedTween::settled(0.30),
            last_track_title: String::new(),
            fav_burst_tween: TimedTween::settled(0.35),
            toast_tween: TimedTween::settled(0.25),
            toast_hold_secs: 0.0,
            toast_dismissing: false,
            progress_interp: ProgressInterpolator::default(),
            last_lyric_elapsed_secs: 0.0,
            last_tick: None,
            timer: slint::Timer::default(),
            drift_timer: slint::Timer::default(),
            weak_ui: None,
            mini_ui: None,
        }
    }
}

const LYRIC_SYNC_OFFSET_SECS: f32 = 0.15;
const LYRIC_HYSTERESIS_SECS: f32 = 0.12;

/// Compute the active lyric index using binary search with constant offset,
/// 120ms boundary hysteresis, and monotonic forward-only clamping during normal playback.
pub(crate) fn compute_active_lyric_index(
    timestamps_secs: &[Option<f32>],
    current_idx: i32,
    prev_elapsed_secs: f32,
    new_elapsed_secs: f32,
    explicit_seek_or_track_change: bool,
) -> i32 {
    if timestamps_secs.is_empty() {
        return -1;
    }
    let target = new_elapsed_secs + LYRIC_SYNC_OFFSET_SECS;
    let mut lo = 0usize;
    let mut hi = timestamps_secs.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if let Some(ts) = timestamps_secs[mid]
            && ts <= target
        {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let candidate = if lo > 0 { (lo - 1) as i32 } else { -1 };
    let allow_backward =
        explicit_seek_or_track_change || (new_elapsed_secs - prev_elapsed_secs) < -1.0;

    if !allow_backward && candidate < current_idx {
        return current_idx;
    }
    if allow_backward
        && !explicit_seek_or_track_change
        && candidate < current_idx
        && let Some(cur_ts) = usize::try_from(current_idx)
            .ok()
            .and_then(|i| timestamps_secs.get(i).copied().flatten())
        && target >= cur_ts - LYRIC_HYSTERESIS_SECS
    {
        return current_idx;
    }
    candidate
}

fn sync_active_lyric(
    win: &MainWindow,
    mini: Option<&MiniPlayerWindow>,
    elapsed_secs: f32,
    explicit_seek_or_track_change: bool,
    source: &'static str,
) {
    let model = win.get_lyrics_lines();
    let current_idx = win.get_active_lyric_index();
    let prev_elapsed = UI_MOTION.with(|m| {
        let mut g = m.borrow_mut();
        let prev = g.last_lyric_elapsed_secs;
        if explicit_seek_or_track_change || elapsed_secs > prev || (elapsed_secs - prev) < -1.0 {
            g.last_lyric_elapsed_secs = elapsed_secs;
        }
        prev
    });

    let mut active_idx: i32 = -1;
    let mut active_text = String::new();
    if let Some(vm) = model.as_any().downcast_ref::<VecModel<LyricLineUiItem>>() {
        let count = vm.row_count();
        if count > 0 && win.get_lyrics_synced() {
            let timestamps: Vec<Option<f32>> = (0..count)
                .map(|i| {
                    vm.row_data(i).and_then(|r| {
                        if r.has_timestamp {
                            Some(r.start_secs)
                        } else {
                            None
                        }
                    })
                })
                .collect();
            active_idx = compute_active_lyric_index(
                &timestamps,
                current_idx,
                prev_elapsed,
                elapsed_secs,
                explicit_seek_or_track_change,
            );
            if let Ok(idx) = usize::try_from(active_idx)
                && let Some(row) = vm.row_data(idx)
            {
                active_text = row.text.to_string();
            }
        }
        if current_idx != active_idx {
            tracing::info!(
                target: "bitchord::lyrics",
                source,
                elapsed_secs = %format!("{:.3}", elapsed_secs),
                prev_idx = current_idx,
                new_idx = active_idx,
                "Active lyric index changed"
            );
            for i in 0..vm.row_count() {
                if let Some(mut row) = vm.row_data(i) {
                    let should_be_active = (i as i32) == active_idx;
                    if row.is_active != should_be_active {
                        row.is_active = should_be_active;
                        vm.set_row_data(i, row);
                    }
                }
            }
            win.set_active_lyric_index(active_idx);
        }
    } else if current_idx != active_idx {
        win.set_active_lyric_index(active_idx);
    }
    if let Some(m) = mini
        && m.window().is_visible()
    {
        m.set_track_title(win.get_track_title());
        m.set_track_subtitle(win.get_track_subtitle());
        m.set_track_artist(win.get_track_artist());
        m.set_track_artist_id(win.get_track_artist_id());
        m.set_track_artists(win.get_track_artists());
        m.set_is_playing(win.get_is_playing());
        m.set_progress(win.get_progress());
        m.set_elapsed_text(win.get_elapsed_text());
        m.set_duration_text(win.get_duration_text());
        m.set_track_artwork(win.get_track_artwork());
        m.set_ambient_artwork(win.get_ambient_artwork());
        m.set_has_track_artwork(win.get_has_track_artwork());
        m.set_is_favorite(win.get_is_favorite());
        m.set_volume(win.get_volume());
        m.set_muted(win.get_muted());
        m.set_has_lyrics(win.get_lyrics_lines().row_count() > 0);
        m.set_lyrics_synced(win.get_lyrics_synced());
        m.set_lyrics_instrumental(win.get_lyrics_instrumental());
        m.set_window_visible(true);
        if current_idx != active_idx
            && !active_text.is_empty()
            && m.get_active_lyric_text().as_str() != active_text
        {
            m.set_active_lyric_text(SharedString::from(active_text));
        }
    }
}

#[cfg(windows)]
fn detect_os_reduced_motion() -> bool {
    unsafe extern "system" {
        fn SystemParametersInfoW(
            ui_action: u32,
            ui_param: u32,
            pv_param: *mut i32,
            f_win_ini: u32,
        ) -> i32;
    }
    const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
    let mut enabled: i32 = 1;
    let ok = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &mut enabled, 0) };
    ok != 0 && enabled == 0
}

#[cfg(not(windows))]
fn detect_os_reduced_motion() -> bool {
    false
}

thread_local! {
    static UI_MOTION: RefCell<UiMotionCoordinator> = RefCell::new(UiMotionCoordinator::default());
}

fn greeting_for_hour(hour: u16) -> &'static str {
    match hour % 24 {
        4..=10 => "Selamat pagi",
        11..=14 => "Selamat siang",
        15..=17 => "Selamat sore",
        _ => "Selamat malam",
    }
}

#[cfg(windows)]
fn current_local_hour() -> u16 {
    #[repr(C)]
    #[derive(Default)]
    struct SysTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    unsafe extern "system" {
        fn GetLocalTime(lp_system_time: *mut SysTime);
    }
    let mut st = SysTime::default();
    unsafe {
        GetLocalTime(&mut st);
    }
    st.hour
}

#[cfg(not(windows))]
fn current_local_hour() -> u16 {
    9
}

fn current_local_greeting() -> &'static str {
    greeting_for_hour(current_local_hour())
}

fn push_mesh_frame(st: &mut UiMotionCoordinator, win: &MainWindow) {
    let primary = st.ambient.current();
    win.global::<ThemeTokens>()
        .set_ambient_tint(primary.to_slint_color(255));
}

fn init_ui_motion(window: &MainWindow) {
    let reduced = detect_os_reduced_motion();
    window.global::<ThemeTokens>().set_reduced_motion(reduced);
    UI_MOTION.with(|m| {
        let mut guard = m.borrow_mut();
        guard.reduced_motion = reduced;
        guard.weak_ui = Some(window.as_weak());
        push_mesh_frame(&mut guard, window);
        // Low-overhead skeleton shimmer timer only when Beranda feed or search is loading.
        guard.drift_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(90),
            || {
                UI_MOTION.with(|m_inner| {
                    let mut st = m_inner.borrow_mut();
                    if st.timer.running() {
                        return;
                    }
                    let Some(weak) = st.weak_ui.clone() else {
                        return;
                    };
                    let Some(win) = weak.upgrade() else {
                        return;
                    };
                    if !win.window().is_visible()
                        || win.window().is_minimized()
                        || !win.get_window_focused()
                        || win.get_light_mode()
                    {
                        return;
                    }
                    let feed_empty = (win.get_home_featured().row_count() == 0
                        && win.get_home_listen_again().row_count() == 0
                        && win.get_active_route().as_str() == "listen-now"
                        && win.get_search_query().is_empty())
                        || win.get_search_loading();
                    if feed_empty {
                        st.mesh_phase += 0.09;
                        let shimmer = 0.5 + 0.5 * (st.mesh_phase * 2.1).sin();
                        win.global::<ThemeTokens>().set_shimmer_phase(shimmer);
                    }
                });
            },
        );
    });
}

fn ensure_motion_timer_running() {
    let should_start = UI_MOTION.with(|m| {
        let mut guard = m.borrow_mut();
        let active = !guard.fullscreen_spring.is_settled()
            || guard.ambient.is_active()
            || guard.page_tween.active
            || guard.page_stagger_ms < 500.0
            || guard.search_tween.active
            || guard.search_stagger_ms < 500.0
            || guard.track_tween.active
            || guard.fav_burst_tween.active
            || guard.toast_tween.active
            || guard.toast_hold_secs > 0.0;
        if !active || guard.timer.running() {
            return false;
        }
        guard.last_tick = Some(Instant::now());
        true
    });
    if !should_start {
        return;
    }
    UI_MOTION.with(|m| {
        let guard = m.borrow();
        guard.timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(16),
            || {
                UI_MOTION.with(|m_inner| {
                    let mut st = m_inner.borrow_mut();
                    let now = Instant::now();
                    let dt = st
                        .last_tick
                        .map(|t| now.saturating_duration_since(t).as_secs_f32())
                        .unwrap_or(1.0 / 60.0);
                    st.last_tick = Some(now);

                    let fs_active = st.fullscreen_spring.step(dt);
                    let amb_active = st.ambient.step(dt);
                    let page_active = st.page_tween.step(dt);
                    let stagger_active = st.page_stagger_ms < 500.0;
                    if stagger_active {
                        st.page_stagger_ms = (st.page_stagger_ms + dt * 1000.0).min(500.0);
                    }
                    let search_active = st.search_tween.step(dt);
                    let search_stagger_active = st.search_stagger_ms < 500.0;
                    if search_stagger_active {
                        st.search_stagger_ms = (st.search_stagger_ms + dt * 1000.0).min(500.0);
                    }
                    let track_active = st.track_tween.step(dt);
                    let fav_active = st.fav_burst_tween.step(dt);

                    let mut toast_active = st.toast_tween.step(dt);
                    if !toast_active && st.toast_hold_secs > 0.0 {
                        st.toast_hold_secs = (st.toast_hold_secs - dt).max(0.0);
                        toast_active = true;
                        if st.toast_hold_secs <= 0.0 {
                            st.toast_dismissing = true;
                            let dur = if st.reduced_motion { 0.10 } else { 0.20 };
                            st.toast_tween.restart(dur);
                        }
                    }

                    if let Some(weak) = st.weak_ui.clone()
                        && let Some(win) = weak.upgrade()
                    {
                        if !win.window().is_visible() || win.window().is_minimized() {
                            st.timer.stop();
                            return;
                        }
                        let fs_val = st.fullscreen_spring.value.clamp(0.0, 1.0);
                        if (win.get_fullscreen_morph() - fs_val).abs() > 0.0005 {
                            win.set_fullscreen_morph(fs_val);
                        }
                        let pm = st.page_tween.eased();
                        if (win.get_page_motion() - pm).abs() > 0.0005 {
                            win.set_page_motion(pm);
                        }
                        if (win.get_page_stagger_ms() - st.page_stagger_ms).abs() > 0.1 {
                            win.set_page_stagger_ms(st.page_stagger_ms);
                        }
                        let sm = if st.search_open {
                            st.search_tween.eased()
                        } else {
                            1.0 - st.search_tween.eased()
                        }
                        .clamp(0.0, 1.0);
                        if (win.get_search_motion() - sm).abs() > 0.0005 {
                            win.set_search_motion(sm);
                        }
                        if (win.get_search_stagger_ms() - st.search_stagger_ms).abs() > 0.1 {
                            win.set_search_stagger_ms(st.search_stagger_ms);
                        }
                        let tt = st.track_tween.eased();
                        if (win.get_track_transition() - tt).abs() > 0.0005 {
                            win.set_track_transition(tt);
                        }
                        let fb = if st.fav_burst_tween.active {
                            st.fav_burst_tween.linear()
                        } else {
                            0.0
                        };
                        if (win.get_fav_burst_progress() - fb).abs() > 0.0005 {
                            win.set_fav_burst_progress(fb);
                        }
                        let toast_p = if st.toast_dismissing {
                            1.0 - st.toast_tween.eased()
                        } else if st.toast_hold_secs > 0.0 || st.toast_tween.active {
                            st.toast_tween.eased()
                        } else {
                            0.0
                        }
                        .clamp(0.0, 1.0);
                        if (win.get_toast_progress() - toast_p).abs() > 0.0005 {
                            win.set_toast_progress(toast_p);
                        }
                        if amb_active || fs_active {
                            push_mesh_frame(&mut st, &win);
                        }
                        if !fs_active
                            && !amb_active
                            && !page_active
                            && !stagger_active
                            && !search_active
                            && !search_stagger_active
                            && !track_active
                            && !fav_active
                            && !toast_active
                        {
                            st.timer.stop();
                            st.last_tick = None;
                        }
                        return;
                    }

                    if !fs_active
                        && !amb_active
                        && !page_active
                        && !stagger_active
                        && !search_active
                        && !search_stagger_active
                        && !track_active
                        && !fav_active
                        && !toast_active
                    {
                        st.timer.stop();
                        st.last_tick = None;
                    }
                });
            },
        );
    });
}

fn trigger_mesh_refresh() {
    UI_MOTION.with(|m| {
        let mut st = m.borrow_mut();
        if let Some(weak) = st.weak_ui.clone()
            && let Some(win) = weak.upgrade()
        {
            push_mesh_frame(&mut st, &win);
        }
    });
}

fn trigger_fullscreen_spring(open: bool) {
    UI_MOTION.with(|m| {
        let mut guard = m.borrow_mut();
        // Open: ~400ms ease-out/sheet, Close: faster ~300ms downward return
        guard.fullscreen_spring.params = if guard.reduced_motion {
            SpringParams {
                stiffness: 900.0,
                damping: 60.0,
                rest_epsilon: 0.002,
            }
        } else if open {
            SpringParams::sheet()
        } else {
            SpringParams {
                stiffness: 340.0,
                damping: 36.8,
                rest_epsilon: 0.001,
            }
        };
        guard
            .fullscreen_spring
            .set_target(if open { 1.0 } else { 0.0 });
    });
    ensure_motion_timer_running();
}

fn trigger_page_transition() {
    UI_MOTION.with(|m| {
        let mut guard = m.borrow_mut();
        let dur = if guard.reduced_motion { 0.10 } else { 0.30 };
        guard.page_tween.restart(dur);
        guard.page_stagger_ms = if guard.reduced_motion { 500.0 } else { 0.0 };
    });
    ensure_motion_timer_running();
}

fn trigger_search_transition(open: bool) {
    UI_MOTION.with(|m| {
        let mut guard = m.borrow_mut();
        if guard.search_open == open {
            if open {
                guard.search_stagger_ms = if guard.reduced_motion { 500.0 } else { 0.0 };
            }
            return;
        }
        guard.search_open = open;
        let dur = if guard.reduced_motion {
            0.10
        } else if open {
            0.20
        } else {
            0.12
        };
        guard.search_tween.restart(dur);
        guard.search_stagger_ms = if guard.reduced_motion || !open {
            500.0
        } else {
            0.0
        };
    });
    ensure_motion_timer_running();
}

fn sync_playback_motion_snapshot(
    title: &str,
    progress: f32,
    duration_secs: f32,
    is_playing: bool,
    is_seeking: bool,
) {
    let mut track_changed = false;
    UI_MOTION.with(|m| {
        let mut guard = m.borrow_mut();
        if !title.is_empty() && guard.last_track_title != title {
            if !guard.last_track_title.is_empty() {
                let dur = if guard.reduced_motion { 0.10 } else { 0.30 };
                guard.track_tween.restart(dur);
                track_changed = true;
            }
            guard.last_track_title = title.to_string();
            guard.last_lyric_elapsed_secs = 0.0;
        }
        guard.progress_interp.sync_snapshot_with_seek(
            progress,
            duration_secs,
            is_playing,
            track_changed || is_seeking,
        );
    });
    if is_playing || track_changed {
        ensure_motion_timer_running();
    }
}

fn trigger_fav_burst() {
    UI_MOTION.with(|m| {
        let mut guard = m.borrow_mut();
        let dur = if guard.reduced_motion { 0.10 } else { 0.35 };
        guard.fav_burst_tween.restart(dur);
    });
    ensure_motion_timer_running();
}

fn trigger_toast(window: &MainWindow, msg: &str) {
    window.set_toast_message(SharedString::from(msg));
    UI_MOTION.with(|m| {
        let mut guard = m.borrow_mut();
        let dur = if guard.reduced_motion { 0.10 } else { 0.25 };
        guard.toast_dismissing = false;
        guard.toast_hold_secs = 2.2;
        guard.toast_tween.restart(dur);
    });
    ensure_motion_timer_running();
}

fn trigger_ambient_color(rgb: AmbientRgb) {
    UI_MOTION.with(|m| {
        let mut guard = m.borrow_mut();
        guard.ambient.transition_to(rgb);
    });
    ensure_motion_timer_running();
}

#[allow(clippy::too_many_arguments)]
fn artwork_query_for_track(track: &SourceTrack) -> crate::artwork_loader::ArtworkMetadataQuery {
    let local_audio_path = if track.source_kind == bitchord_streaming::SourceKind::Local {
        Some(PathBuf::from(&track.track_id))
    } else {
        None
    };
    crate::artwork_loader::ArtworkMetadataQuery {
        title: track.title.clone(),
        artist: track.artist.clone(),
        album: if track.album.is_empty() {
            None
        } else {
            Some(track.album.clone())
        },
        source_url: track.artwork_url.clone(),
        local_audio_path,
    }
}

fn spawn_track_artwork_load(
    query: crate::artwork_loader::ArtworkMetadataQuery,
    pipeline: ArtworkPipeline,
    rt: &Runtime,
    weak_ui: slint::Weak<MainWindow>,
    cancel: CancellationToken,
) {
    if let Some(win) = weak_ui.upgrade() {
        if win.get_has_track_artwork() {
            win.set_prev_track_artwork(win.get_track_artwork());
            win.set_has_prev_track_artwork(true);
        }
        win.set_has_track_artwork(false);
        win.set_ambient_artwork(slint::Image::default());
    }
    trigger_ambient_color(AmbientRgb::DEFAULT_DARK);
    rt.spawn(async move {
        if let Ok(resolved) = pipeline
            .resolve_high_res(&query, 1000, cancel.clone())
            .await
        {
            if cancel.is_cancelled() {
                return;
            }
            tracing::debug!(
                source = %resolved.source_name,
                high_res = resolved.is_high_res,
                width = resolved.decoded.width,
                height = resolved.decoded.height,
                "Resolved track artwork"
            );
            let ambient = resolved.decoded.extract_ambient_rgb();
            let decoded = resolved.decoded;
            let _ = slint::invoke_from_event_loop(move || {
                if cancel.is_cancelled() {
                    return;
                }
                if let Some(win) = weak_ui.upgrade() {
                    let img = decoded.to_slint_image();
                    let amb_img = decoded.to_blurred_ambient_image();
                    win.set_track_artwork(img);
                    win.set_ambient_artwork(amb_img);
                    win.set_has_track_artwork(true);
                    let max_c = (ambient.r.max(ambient.g).max(ambient.b).max(1)) as f32;
                    let scale = (196.0 / max_c).clamp(1.0, 6.0);
                    let cr = ((ambient.r as f32 * scale).round() as u8).max(48);
                    let cg = ((ambient.g as f32 * scale).round() as u8).max(24);
                    let cb = ((ambient.b as f32 * scale).round() as u8).max(32);
                    win.global::<ThemeTokens>()
                        .set_clean_cover_accent(slint::Color::from_rgb_u8(cr, cg, cb));
                }
                trigger_ambient_color(ambient);
            });
        }
    });
}

fn spawn_search_artwork_loads(
    tracks: &[SourceTrack],
    pipeline: ArtworkPipeline,
    rt: &Runtime,
    weak_ui: slint::Weak<MainWindow>,
    cancel: CancellationToken,
) {
    for (idx, track) in tracks.iter().take(24).enumerate() {
        let Some(url) = track.artwork_url.clone().filter(|u| !u.trim().is_empty()) else {
            continue;
        };
        let pip = pipeline.clone();
        let w = weak_ui.clone();
        let c = cancel.clone();
        rt.spawn(async move {
            if let Ok(decoded) = pip.fetch_and_decode_sized(&url, 226, c.clone()).await {
                if c.is_cancelled() {
                    return;
                }
                let _ = slint::invoke_from_event_loop(move || {
                    if c.is_cancelled() {
                        return;
                    }
                    if let Some(win) = w.upgrade() {
                        let model = win.get_search_results();
                        if let Some(vec_model) =
                            model.as_any().downcast_ref::<VecModel<SearchResultItem>>()
                            && let Some(mut row) = vec_model.row_data(idx)
                        {
                            row.artwork = decoded.to_slint_image();
                            row.has_artwork = true;
                            vec_model.set_row_data(idx, row);
                        }
                    }
                });
            }
        });
    }
}

#[derive(Clone)]
struct HomeShelfData {
    title: String,
    category: String,
    tracks: Vec<SourceTrack>,
}

#[derive(Clone)]
struct CachedHomeFeed {
    fetched_at: Instant,
    shelves: Vec<HomeShelfData>,
    recents: Vec<SourceTrack>,
    liked: Vec<SourceTrack>,
    continuation: Option<String>,
}

#[derive(Default)]
struct HomeContinuationState {
    token: Option<String>,
    loading: bool,
    seen_keys: std::collections::HashSet<String>,
}

static HOME_FEED_CACHE: std::sync::OnceLock<Mutex<Option<CachedHomeFeed>>> =
    std::sync::OnceLock::new();

static HOME_CONTINUATION_STATE: std::sync::OnceLock<Mutex<HomeContinuationState>> =
    std::sync::OnceLock::new();

const HOME_CACHE_TTL: Duration = Duration::from_secs(12 * 60);

fn classify_home_shelf_category(title: &str) -> &'static str {
    let lower = title.to_lowercase();
    if lower.contains("album") || lower.contains("rilis") || lower.contains("release") {
        "album"
    } else if lower.contains("playlist") || lower.contains("mix") || lower.contains("daftar") {
        "playlist"
    } else {
        "music"
    }
}

fn stored_track_to_source(st: &bitchord_storage::StoredTrack) -> SourceTrack {
    let kind = match st.source_kind.as_str() {
        "Local" | "local" => bitchord_streaming::SourceKind::Local,
        "Addon" | "addon" => bitchord_streaming::SourceKind::Addon,
        _ => bitchord_streaming::SourceKind::YouTubeMusic,
    };
    SourceTrack {
        source_id: st.source_id.clone(),
        source_kind: kind,
        track_id: st.external_id.clone(),
        track_key: st.track_key.clone(),
        title: st.title.clone(),
        artist: st.artist.clone(),
        album: st.album.clone(),
        duration_secs: st.duration_secs,
        artwork_url: st.artwork_key.clone(),
        format_hint: None,
        quality_hint: None,
        provider: Some(if kind == bitchord_streaming::SourceKind::YouTubeMusic {
            "YouTube Music".to_string()
        } else {
            st.source_id.clone()
        }),
        is_atmos: false,
        is_hi_res: false,
        fallback_stream_url: None,
        artist_id: None,
    }
}

fn innertube_track_to_source(
    trk: bitchord_streaming::youtube::InnertubeTrack,
    default_album: &str,
) -> SourceTrack {
    let key = format!("src:youtube-music::{}", trk.video_id);
    SourceTrack {
        source_id: "youtube-music".into(),
        source_kind: bitchord_streaming::SourceKind::YouTubeMusic,
        track_id: trk.video_id,
        track_key: key,
        title: trk.title,
        artist: if trk.artists.is_empty() {
            "YouTube Music".to_string()
        } else {
            trk.artists.join(", ")
        },
        album: trk.album.unwrap_or_else(|| default_album.to_string()),
        duration_secs: trk.duration_secs,
        artwork_url: trk.thumbnail_url,
        format_hint: None,
        quality_hint: None,
        provider: Some("YouTube Music".into()),
        is_atmos: false,
        is_hi_res: false,
        fallback_stream_url: None,
        artist_id: trk.artist_id,
    }
}

fn push_unique_yt_track(
    out: &mut Vec<SourceTrack>,
    trk: bitchord_streaming::youtube::InnertubeTrack,
    default_album: &str,
) {
    let src = innertube_track_to_source(trk, default_album);
    if !out.iter().any(|t| t.track_key == src.track_key) {
        out.push(src);
    }
}

fn dedupe_home_shelves(
    raw_shelves: Vec<HomeShelfData>,
    seen_keys: &mut std::collections::HashSet<String>,
) -> Vec<HomeShelfData> {
    let mut out = Vec::new();
    for shelf in raw_shelves {
        let mut unique_tracks = Vec::new();
        for trk in shelf.tracks {
            if seen_keys.insert(trk.track_key.clone()) {
                unique_tracks.push(trk);
            }
        }
        if !unique_tracks.is_empty() {
            out.push(HomeShelfData {
                title: shelf.title,
                category: shelf.category,
                tracks: unique_tracks,
            });
        }
    }
    out
}

fn home_shelves_to_ui(shelves: &[HomeShelfData]) -> ModelRc<HomeShelfUiItem> {
    let rows: Vec<HomeShelfUiItem> = shelves
        .iter()
        .map(|s| HomeShelfUiItem {
            title: SharedString::from(&s.title),
            category: SharedString::from(&s.category),
            items: source_tracks_to_ui(&s.tracks),
        })
        .collect();
    ModelRc::new(VecModel::from(rows))
}

struct HomeShelvesUpdate {
    shelves: Vec<HomeShelfData>,
    recents: Vec<SourceTrack>,
    liked_tracks: Vec<SourceTrack>,
    continuation: Option<String>,
    error_msg: String,
    append_mode: bool,
}

fn apply_home_shelves_to_ui(
    ctrl_arc: &Arc<Mutex<AppController>>,
    weak_ui: &slint::Weak<MainWindow>,
    art_pipeline: ArtworkPipeline,
    update: HomeShelvesUpdate,
) {
    let HomeShelvesUpdate {
        shelves,
        recents,
        liked_tracks,
        continuation,
        error_msg,
        append_mode,
    } = update;
    let mut art_targets: Vec<(String, String)> = Vec::new();
    for t in &recents {
        if let Some(u) = t.artwork_url.clone()
            && !art_targets.iter().any(|(k, _)| k == &t.track_key)
        {
            art_targets.push((t.track_key.clone(), u));
        }
    }
    for shelf in &shelves {
        for t in &shelf.tracks {
            if let Some(u) = t.artwork_url.clone()
                && !art_targets.iter().any(|(k, _)| k == &t.track_key)
            {
                art_targets.push((t.track_key.clone(), u));
            }
        }
    }
    for t in liked_tracks.iter().take(12) {
        if let Some(u) = t.artwork_url.clone()
            && !art_targets.iter().any(|(k, _)| k == &t.track_key)
        {
            art_targets.push((t.track_key.clone(), u));
        }
    }

    let (featured, rilis_terbaru, lagu_teratas, hits, display_shelves) = if append_mode {
        (
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            shelves.clone(),
        )
    } else {
        let featured_pool = shelves
            .first()
            .map(|s| s.tracks.clone())
            .unwrap_or_default();
        let rilis_pool = shelves
            .iter()
            .find(|s| s.category == "album")
            .map(|s| s.tracks.clone())
            .unwrap_or_default();
        let top_songs = shelves
            .iter()
            .find(|s| s.title.to_lowercase().contains("teratas"))
            .map(|s| s.tracks.clone())
            .unwrap_or_default();
        let hits_pool = shelves
            .iter()
            .find(|s| s.title.to_lowercase().contains("trending"))
            .map(|s| s.tracks.clone())
            .unwrap_or_default();

        (
            featured_pool,
            rilis_pool,
            top_songs,
            hits_pool,
            shelves.clone(),
        )
    };

    let ctrl_for_map = Arc::clone(ctrl_arc);
    let weak_for_ui = weak_ui.clone();
    let recents_for_ui = recents.clone();
    let liked_for_ui = liked_tracks.clone();
    let has_more = continuation.is_some();
    let _ = slint::invoke_from_event_loop(move || {
        if let Ok(mut st) = ctrl_for_map.lock() {
            for t in recents_for_ui
                .iter()
                .chain(shelves.iter().flat_map(|s| s.tracks.iter()))
                .chain(liked_for_ui.iter())
            {
                st.sources
                    .home_tracks
                    .insert(t.track_key.clone(), t.clone());
            }
        }
        if let Some(win) = weak_for_ui.upgrade() {
            win.set_home_loading(false);
            win.set_home_continuation_loading(false);
            win.set_home_has_more(has_more);
            if !error_msg.is_empty() {
                win.set_home_error(SharedString::from(error_msg));
            }
            if append_mode {
                let existing = win.get_home_shelves();
                if let Some(vm) = existing
                    .as_any()
                    .downcast_ref::<VecModel<HomeShelfUiItem>>()
                {
                    for s in &display_shelves {
                        vm.push(HomeShelfUiItem {
                            title: SharedString::from(&s.title),
                            category: SharedString::from(&s.category),
                            items: source_tracks_to_ui(&s.tracks),
                        });
                    }
                } else {
                    win.set_home_shelves(home_shelves_to_ui(&display_shelves));
                }
            } else {
                if !recents_for_ui.is_empty() {
                    win.set_home_recents(source_tracks_to_ui(&recents_for_ui));
                }
                if !featured.is_empty() || !rilis_terbaru.is_empty() || !display_shelves.is_empty()
                {
                    win.set_home_featured(source_tracks_to_ui(&featured));
                    win.set_home_listen_again(source_tracks_to_ui(&rilis_terbaru));
                    win.set_home_for_you(source_tracks_to_ui(&lagu_teratas));
                    win.set_home_hits(source_tracks_to_ui(&hits));
                    win.set_home_shelves(home_shelves_to_ui(&display_shelves));
                }
                if !liked_for_ui.is_empty() {
                    win.set_home_liked(source_tracks_to_ui(&liked_for_ui));
                }
            }
        }
    });

    // HD grayscale Hero banner load for featured[0] on initial load
    if !append_mode && let Some((_, hero_url)) = art_targets.first() {
        let pip = art_pipeline.clone();
        let w = weak_ui.clone();
        let url = hero_url.clone();
        tokio::spawn(async move {
            if let Ok(decoded) = pip
                .fetch_and_decode_hero(&url, CancellationToken::new())
                .await
            {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = w.upgrade() {
                        if let Some(img) = decoded.to_grayscale_hero_image() {
                            win.set_home_hero_artwork(img);
                            win.set_has_home_hero_artwork(true);
                        } else {
                            win.set_home_hero_artwork(slint::Image::default());
                            win.set_has_home_hero_artwork(false);
                        }
                    }
                });
            }
        });
    }

    for (key, url) in art_targets {
        let pip = art_pipeline.clone();
        let w = weak_ui.clone();
        tokio::spawn(async move {
            if let Ok(decoded) = pip
                .fetch_and_decode_sized(&url, 340, CancellationToken::new())
                .await
            {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = w.upgrade() {
                        let img = decoded.to_slint_image();
                        for model in [
                            win.get_home_recents(),
                            win.get_home_featured(),
                            win.get_home_listen_again(),
                            win.get_home_for_you(),
                            win.get_home_hits(),
                            win.get_home_liked(),
                        ] {
                            if let Some(vm) =
                                model.as_any().downcast_ref::<VecModel<SearchResultItem>>()
                            {
                                for i in 0..vm.row_count() {
                                    if let Some(mut row) = vm.row_data(i)
                                        && row.track_key.as_str() == key
                                    {
                                        row.artwork = img.clone();
                                        row.has_artwork = true;
                                        vm.set_row_data(i, row);
                                    }
                                }
                            }
                        }
                        let shelves_rc = win.get_home_shelves();
                        if let Some(shelves_vm) = shelves_rc
                            .as_any()
                            .downcast_ref::<VecModel<HomeShelfUiItem>>()
                        {
                            for s_idx in 0..shelves_vm.row_count() {
                                if let Some(shelf_row) = shelves_vm.row_data(s_idx)
                                    && let Some(items_vm) = shelf_row
                                        .items
                                        .as_any()
                                        .downcast_ref::<VecModel<SearchResultItem>>()
                                {
                                    for i in 0..items_vm.row_count() {
                                        if let Some(mut row) = items_vm.row_data(i)
                                            && row.track_key.as_str() == key
                                        {
                                            row.artwork = img.clone();
                                            row.has_artwork = true;
                                            items_vm.set_row_data(i, row);
                                        }
                                    }
                                }
                            }
                        }
                    }
                });
            }
        });
    }
}

fn spawn_home_feed_load(
    ctrl_arc: Arc<Mutex<AppController>>,
    weak_ui: slint::Weak<MainWindow>,
    force_refresh: bool,
) {
    let (
        rt,
        yt_enabled,
        proxy_router,
        yt_auth,
        art_pipeline,
        db_history,
        db_most_played,
        db_top_artist,
        db_liked,
        db_playlist_tracks,
    ) = {
        let st = ctrl_arc.lock().unwrap();
        let history: Vec<SourceTrack> = st
            .db
            .query_recently_played(16)
            .unwrap_or_default()
            .iter()
            .map(stored_track_to_source)
            .collect();
        let most_played: Vec<SourceTrack> = st
            .db
            .query_tracks("", bitchord_storage::TrackSort::PlayCountDesc, 16, 0)
            .unwrap_or_default()
            .iter()
            .filter(|t| t.play_count > 0)
            .map(stored_track_to_source)
            .collect();
        let top_artist = st
            .db
            .query_artists(1, 0)
            .unwrap_or_default()
            .into_iter()
            .next()
            .map(|a| a.name)
            .filter(|n| !n.trim().is_empty() && n != "Unknown Artist");
        let liked: Vec<SourceTrack> = st
            .db
            .query_favorites(16, 0)
            .unwrap_or_default()
            .iter()
            .map(stored_track_to_source)
            .collect();
        let mut pl_tracks: Vec<SourceTrack> = Vec::new();
        if let Ok(playlists) = st.db.list_playlists() {
            for pl in playlists.into_iter().take(3) {
                if let Ok(pts) = st.db.get_playlist_tracks(pl.id) {
                    for pt in pts.into_iter().take(6) {
                        let src = stored_track_to_source(&pt);
                        if !pl_tracks.iter().any(|t| t.track_key == src.track_key) {
                            pl_tracks.push(src);
                        }
                    }
                }
            }
        }
        (
            Arc::clone(&st.runtime),
            st.settings.sources.youtube_music_enabled,
            Arc::clone(&st.sources.proxy_router),
            Arc::clone(&st.sources.yt_auth),
            st.artwork_pipeline.clone(),
            history,
            most_played,
            top_artist,
            liked,
            pl_tracks,
        )
    };

    if !force_refresh {
        let cache = HOME_FEED_CACHE.get_or_init(|| Mutex::new(None));
        if let Ok(guard) = cache.lock()
            && let Some(cached) = guard.as_ref()
            && cached.fetched_at.elapsed() < HOME_CACHE_TTL
        {
            let shelves = cached.shelves.clone();
            let recents = cached.recents.clone();
            let liked = cached.liked.clone();
            let cont = cached.continuation.clone();
            let c = Arc::clone(&ctrl_arc);
            let w = weak_ui.clone();
            let p = art_pipeline.clone();
            rt.spawn(async move {
                apply_home_shelves_to_ui(
                    &c,
                    &w,
                    p,
                    HomeShelvesUpdate {
                        shelves,
                        recents,
                        liked_tracks: liked,
                        continuation: cont,
                        error_msg: String::new(),
                        append_mode: false,
                    },
                );
            });
            return;
        }
    }

    if let Some(win) = weak_ui.upgrade() {
        win.set_home_loading(true);
        win.set_home_error(SharedString::default());
    }

    if !yt_enabled {
        let mut seen = std::collections::HashSet::new();
        let mut raw = Vec::new();
        if !db_most_played.is_empty() {
            raw.push(HomeShelfData {
                title: "Lagu teratas".to_string(),
                category: "music".to_string(),
                tracks: db_most_played,
            });
        }
        if !db_liked.is_empty() {
            raw.push(HomeShelfData {
                title: "Disukai".to_string(),
                category: "music".to_string(),
                tracks: db_liked.clone(),
            });
        }
        if !db_playlist_tracks.is_empty() {
            raw.push(HomeShelfData {
                title: "Playlist Kamu".to_string(),
                category: "playlist".to_string(),
                tracks: db_playlist_tracks,
            });
        }
        let deduped = dedupe_home_shelves(raw, &mut seen);
        let c = Arc::clone(&ctrl_arc);
        let w = weak_ui.clone();
        let p = art_pipeline.clone();
        rt.spawn(async move {
            apply_home_shelves_to_ui(
                &c,
                &w,
                p,
                HomeShelvesUpdate {
                    shelves: deduped,
                    recents: db_history,
                    liked_tracks: db_liked,
                    continuation: None,
                    error_msg: String::new(),
                    append_mode: false,
                },
            );
        });
        return;
    }

    rt.spawn(async move {
        let client = bitchord_streaming::youtube::InnertubeClient::new(proxy_router, yt_auth.clone());
        let is_auth = yt_auth.snapshot().cookie.is_some();
        let mut raw_shelves: Vec<HomeShelfData> = Vec::new();
        let mut liked_tracks: Vec<SourceTrack> = db_liked;
        let mut home_err = String::new();
        let mut continuation: Option<String> = None;

        match client.browse_home(CancellationToken::new()).await {
            Ok(home) => {
                continuation = home.continuation.clone();
                for shelf in home.shelves {
                    let title = if shelf.title.trim().is_empty() {
                        "Rekomendasi".to_string()
                    } else {
                        shelf.title.clone()
                    };
                    let category = classify_home_shelf_category(&title).to_string();
                    let tracks: Vec<SourceTrack> = shelf
                        .tracks
                        .into_iter()
                        .map(|t| innertube_track_to_source(t, &title))
                        .collect();
                    if !tracks.is_empty() {
                        raw_shelves.push(HomeShelfData {
                            title,
                            category,
                            tracks,
                        });
                    }
                }
            }
            Err(err) => {
                tracing::warn!(target: "bitchord::youtube", error = %err, authenticated = is_auth, "browse_home failed");
                home_err = format!("Gagal memuat Beranda YouTube Music: {err}");
            }
        }

        let mut recents_tracks: Vec<SourceTrack> = Vec::new();
        for t in db_history {
            if !recents_tracks.iter().any(|x| x.track_key == t.track_key) {
                recents_tracks.push(t);
            }
        }

        if is_auth {
            if let Ok(hist) = client
                .browse_section("FEmusic_history", true, CancellationToken::new())
                .await
            {
                for shelf in hist.shelves {
                    for trk in shelf.tracks {
                        let src = innertube_track_to_source(trk, "Terputar terakhir");
                        if !recents_tracks.iter().any(|x| x.track_key == src.track_key) {
                            recents_tracks.push(src);
                        }
                    }
                }
            }
            if let Ok(liked_page) = client
                .browse_section("FEmusic_liked_videos", true, CancellationToken::new())
                .await
            {
                for shelf in liked_page.shelves {
                    for trk in shelf.tracks {
                        push_unique_yt_track(&mut liked_tracks, trk, "Disukai");
                    }
                }
            }
        }

        // Distinct non-repeating fallbacks when YouTube Music returns few sections (e.g. 401):
        // "Album & single", "Lagu teratas", "Trending", "Disukai"
        if raw_shelves.len() < 3 {
            let album_query = match &db_top_artist {
                Some(a) => format!("{a} album"),
                None => "album single hits".to_string(),
            };
            if let Ok(album_page) = client
                .search(
                    &album_query,
                    Some(bitchord_streaming::youtube::SearchFilter::Albums),
                    CancellationToken::new(),
                )
                .await
            {
                let mut album_tracks = Vec::new();
                for trk in album_page.tracks {
                    let mut src = innertube_track_to_source(trk, "Album & single");
                    if !src.artist.starts_with("Album ·") && !src.artist.starts_with("Single ·") {
                        src.artist = format!("Album · {}", src.artist);
                    }
                    if !album_tracks.iter().any(|x: &SourceTrack| x.track_key == src.track_key) {
                        album_tracks.push(src);
                    }
                }
                if !album_tracks.is_empty() {
                    raw_shelves.push(HomeShelfData {
                        title: "Album & single".to_string(),
                        category: "album".to_string(),
                        tracks: album_tracks,
                    });
                }
            }
        }
        if raw_shelves.len() < 3 {
            if !db_most_played.is_empty() {
                raw_shelves.push(HomeShelfData {
                    title: "Lagu teratas".to_string(),
                    category: "music".to_string(),
                    tracks: db_most_played.clone(),
                });
            } else if let Ok(hits_page) = client
                .search(
                    "top hits indonesia",
                    Some(bitchord_streaming::youtube::SearchFilter::Songs),
                    CancellationToken::new(),
                )
                .await
            {
                let mut pop_tracks = Vec::new();
                for trk in hits_page.tracks {
                    push_unique_yt_track(&mut pop_tracks, trk, "Lagu teratas");
                }
                if !pop_tracks.is_empty() {
                    raw_shelves.push(HomeShelfData {
                        title: "Lagu teratas".to_string(),
                        category: "music".to_string(),
                        tracks: pop_tracks,
                    });
                }
            }
        }
        if raw_shelves.len() < 3
            && let Ok(trending_page) = client
                .search(
                    "trending music",
                    Some(bitchord_streaming::youtube::SearchFilter::Songs),
                    CancellationToken::new(),
                )
                .await
        {
            let mut tr_tracks = Vec::new();
            for trk in trending_page.tracks {
                push_unique_yt_track(&mut tr_tracks, trk, "Trending");
            }
            if !tr_tracks.is_empty() {
                raw_shelves.push(HomeShelfData {
                    title: "Trending".to_string(),
                    category: "music".to_string(),
                    tracks: tr_tracks,
                });
            }
        }
        if !liked_tracks.is_empty() {
            raw_shelves.push(HomeShelfData {
                title: "Disukai".to_string(),
                category: "music".to_string(),
                tracks: liked_tracks.clone(),
            });
        }
        if raw_shelves.len() < 3 && !db_playlist_tracks.is_empty() {
            raw_shelves.push(HomeShelfData {
                title: "Playlist Kamu".to_string(),
                category: "playlist".to_string(),
                tracks: db_playlist_tracks,
            });
        }

        let mut seen_keys = std::collections::HashSet::new();
        let deduped_shelves = dedupe_home_shelves(raw_shelves, &mut seen_keys);

        // Ensure recents is capped at 16 and seeded if local play history is empty
        if recents_tracks.is_empty() {
            for t in liked_tracks
                .iter()
                .chain(db_most_played.iter())
                .chain(deduped_shelves.iter().flat_map(|s| s.tracks.iter()))
            {
                if !recents_tracks.iter().any(|x| x.track_key == t.track_key) {
                    recents_tracks.push(t.clone());
                }
                if recents_tracks.len() >= 16 {
                    break;
                }
            }
        }
        recents_tracks.truncate(16);

        let cont_state = HOME_CONTINUATION_STATE.get_or_init(|| Mutex::new(HomeContinuationState::default()));
        if let Ok(mut guard) = cont_state.lock() {
            guard.token = continuation.clone();
            guard.loading = false;
            guard.seen_keys = seen_keys;
        }

        if !deduped_shelves.is_empty() {
            let cache = HOME_FEED_CACHE.get_or_init(|| Mutex::new(None));
            if let Ok(mut guard) = cache.lock() {
                *guard = Some(CachedHomeFeed {
                    fetched_at: Instant::now(),
                    shelves: deduped_shelves.clone(),
                    recents: recents_tracks.clone(),
                    liked: liked_tracks.clone(),
                    continuation: continuation.clone(),
                });
            }
        }

        apply_home_shelves_to_ui(
            &ctrl_arc,
            &weak_ui,
            art_pipeline,
            HomeShelvesUpdate {
                shelves: deduped_shelves,
                recents: recents_tracks,
                liked_tracks,
                continuation,
                error_msg: home_err,
                append_mode: false,
            },
        );
    });
}

fn spawn_home_continuation_load(
    ctrl_arc: Arc<Mutex<AppController>>,
    weak_ui: slint::Weak<MainWindow>,
) {
    let token = {
        let cont_state =
            HOME_CONTINUATION_STATE.get_or_init(|| Mutex::new(HomeContinuationState::default()));
        let mut guard = match cont_state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if guard.loading {
            return;
        }
        let Some(tok) = guard.token.clone() else {
            return;
        };
        guard.loading = true;
        tok
    };

    if let Some(win) = weak_ui.upgrade() {
        win.set_home_continuation_loading(true);
    }

    let (rt, proxy_router, yt_auth, art_pipeline) = {
        let st = ctrl_arc.lock().unwrap();
        (
            Arc::clone(&st.runtime),
            Arc::clone(&st.sources.proxy_router),
            Arc::clone(&st.sources.yt_auth),
            st.artwork_pipeline.clone(),
        )
    };

    rt.spawn(async move {
        let client = bitchord_streaming::youtube::InnertubeClient::new(proxy_router, yt_auth);
        let mut next_cont: Option<String> = None;
        let mut new_shelves: Vec<HomeShelfData> = Vec::new();

        if let Ok(more) = client
            .browse_home_continuation(&token, CancellationToken::new())
            .await
        {
            next_cont = more.continuation;
            for shelf in more.shelves {
                let title = if shelf.title.trim().is_empty() {
                    "Rekomendasi Lainnya".to_string()
                } else {
                    shelf.title.clone()
                };
                let category = classify_home_shelf_category(&title).to_string();
                let tracks: Vec<SourceTrack> = shelf
                    .tracks
                    .into_iter()
                    .map(|t| innertube_track_to_source(t, &title))
                    .collect();
                if !tracks.is_empty() {
                    new_shelves.push(HomeShelfData {
                        title,
                        category,
                        tracks,
                    });
                }
            }
        }

        let cont_state =
            HOME_CONTINUATION_STATE.get_or_init(|| Mutex::new(HomeContinuationState::default()));
        let deduped = if let Ok(mut guard) = cont_state.lock() {
            guard.token = next_cont.clone();
            guard.loading = false;
            dedupe_home_shelves(new_shelves, &mut guard.seen_keys)
        } else {
            Vec::new()
        };

        apply_home_shelves_to_ui(
            &ctrl_arc,
            &weak_ui,
            art_pipeline,
            HomeShelvesUpdate {
                shelves: deduped,
                recents: Vec::new(),
                liked_tracks: Vec::new(),
                continuation: next_cont,
                error_msg: String::new(),
                append_mode: true,
            },
        );
    });
}

fn normalize_autoplay_title_key(title: &str) -> String {
    let mut s = title.trim().to_ascii_lowercase();
    for suffix in [" - topic", " – topic"] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            s = stripped.to_string();
        }
    }
    // Remove bracketed/parenthesized tags like (Official Video), (Lyrics), (feat. ...), [HD]
    let mut out = String::with_capacity(s.len());
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    for ch in s.chars() {
        match ch {
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            _ if paren_depth == 0 && bracket_depth == 0 => out.push(ch),
            _ => {}
        }
    }
    // Strip trailing "feat. ..." or "ft. ..." outside parens
    for marker in [" feat.", " feat ", " ft.", " ft "] {
        if let Some(pos) = out.find(marker) {
            out.truncate(pos);
        }
    }
    out.chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

fn primary_autoplay_artist_key(artist: &str) -> String {
    let lower = artist.trim().to_ascii_lowercase();
    let lower = lower.strip_suffix(" - topic").unwrap_or(&lower);
    let first = lower
        .split([',', '&', '•'])
        .next()
        .unwrap_or(lower)
        .split(" feat.")
        .next()
        .unwrap_or(lower)
        .split(" ft.")
        .next()
        .unwrap_or(lower);
    first
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn dedup_and_rank_autoplay(
    candidates: Vec<(SourceTrack, bool)>,
    seed_video_id: &str,
    manual_queue: &[SourceTrack],
    recent_ids: &[String],
    already_shown_ids: &[String],
    liked_keys: &std::collections::HashSet<String>,
    history_counts: &HashMap<String, usize>,
    frequent_artists: &std::collections::HashSet<String>,
) -> Vec<SourceTrack> {
    let mut excluded_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    if !seed_video_id.is_empty() {
        excluded_ids.insert(seed_video_id.to_string());
    }
    for t in manual_queue {
        if !t.track_id.is_empty() {
            excluded_ids.insert(t.track_id.clone());
        }
        excluded_ids.insert(t.track_key.clone());
    }
    for id in recent_ids.iter().take(30) {
        excluded_ids.insert(id.clone());
    }
    for id in already_shown_ids {
        excluded_ids.insert(id.clone());
    }

    let mut seen_ids = std::collections::HashSet::<String>::new();
    // Map: (norm_title, primary_artist) -> index in `unique` + (duration_secs, is_official_song)
    let mut unique: Vec<(SourceTrack, bool)> = Vec::new();
    type KeySlotMap = HashMap<(String, String), Vec<(usize, Option<u32>, bool)>>;
    let mut key_slots: KeySlotMap = HashMap::new();

    for (trk, is_official) in candidates {
        if (!trk.track_id.is_empty() && excluded_ids.contains(&trk.track_id))
            || excluded_ids.contains(&trk.track_key)
        {
            continue;
        }
        if !trk.track_id.is_empty() && !seen_ids.insert(trk.track_id.clone()) {
            continue;
        }
        let norm_t = normalize_autoplay_title_key(&trk.title);
        let norm_a = primary_autoplay_artist_key(&trk.artist);
        let key = (norm_t, norm_a);
        let dur = trk.duration_secs;
        let mut duplicate_idx: Option<(usize, bool)> = None;
        if let Some(existing_list) = key_slots.get(&key) {
            for &(idx, ex_dur, ex_official) in existing_list {
                let dur_match = match (dur, ex_dur) {
                    (Some(a), Some(b)) => a.abs_diff(b) <= 3,
                    _ => true,
                };
                if dur_match {
                    duplicate_idx = Some((idx, ex_official));
                    break;
                }
            }
        }
        if let Some((idx, ex_official)) = duplicate_idx {
            // Prefer official audio version over video clip
            if is_official && !ex_official {
                unique[idx] = (trk, true);
                if let Some(list) = key_slots.get_mut(&key) {
                    for entry in list.iter_mut() {
                        if entry.0 == idx {
                            entry.1 = dur;
                            entry.2 = true;
                        }
                    }
                }
            }
            continue;
        }
        let idx = unique.len();
        unique.push((trk, is_official));
        key_slots
            .entry(key)
            .or_default()
            .push((idx, dur, is_official));
    }

    // Score & partition into familiar vs discovery
    let mut familiar: Vec<(i32, usize, SourceTrack)> = Vec::new();
    let mut discovery: Vec<(i32, usize, SourceTrack)> = Vec::new();
    for (orig_idx, (trk, is_official)) in unique.into_iter().enumerate() {
        let is_liked = liked_keys.contains(&trk.track_key);
        let play_cnt = history_counts.get(&trk.track_key).copied().unwrap_or(0) as i32;
        let artist_key = primary_autoplay_artist_key(&trk.artist);
        let artist_freq = frequent_artists.contains(&artist_key);
        let mut score = if is_official { 10 } else { 0 };
        if is_liked {
            score += 40;
        }
        score += (play_cnt * 8).min(32);
        if artist_freq {
            score += 15;
        }
        if is_liked || play_cnt > 0 || artist_freq {
            familiar.push((score, orig_idx, trk));
        } else {
            discovery.push((score, orig_idx, trk));
        }
    }
    familiar.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    discovery.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));

    // Interleave: insert 1-2 discovery tracks every 5 slots
    let mut merged: Vec<SourceTrack> = Vec::with_capacity(familiar.len() + discovery.len());
    let mut fi = 0usize;
    let mut di = 0usize;
    let mut slot = 0usize;
    while fi < familiar.len() || di < discovery.len() {
        let pick_discovery = (slot % 5 == 3 || slot % 5 == 4) && di < discovery.len();
        if pick_discovery || fi >= familiar.len() {
            if di < discovery.len() {
                merged.push(discovery[di].2.clone());
                di += 1;
            }
        } else {
            merged.push(familiar[fi].2.clone());
            fi += 1;
        }
        slot += 1;
    }

    // Enforce max 2 consecutive tracks per primary artist in the first 10 slots
    let mut ordered: Vec<SourceTrack> = Vec::with_capacity(merged.len());
    let mut deferred: Vec<SourceTrack> = Vec::new();
    for trk in merged {
        if ordered.len() < 10 {
            let a_cur = primary_autoplay_artist_key(&trk.artist);
            let n = ordered.len();
            if n >= 2
                && !a_cur.is_empty()
                && primary_autoplay_artist_key(&ordered[n - 1].artist) == a_cur
                && primary_autoplay_artist_key(&ordered[n - 2].artist) == a_cur
            {
                deferred.push(trk);
                continue;
            }
        }
        ordered.push(trk);
    }
    ordered.extend(deferred);
    ordered.truncate(MAX_AUTOPLAY_QUEUE_LEN);
    ordered
}

fn spawn_autoplay_load(
    video_id: String,
    track_title: String,
    force_refresh: bool,
    continuation_override: Option<String>,
    ctrl_arc: Arc<Mutex<AppController>>,
    weak_ui: slint::Weak<MainWindow>,
) {
    let (
        rt,
        yt_enabled,
        ap_enabled,
        proxy_router,
        yt_auth,
        art_pipeline,
        cached,
        recent_ids,
        manual_queue,
        already_shown,
        liked_tracks_raw,
        history_rows_raw,
    ) = {
        let mut st = ctrl_arc.lock().unwrap();
        let ap_enabled = st.settings.audio.autoplay_enabled;
        let yt_enabled = st.settings.sources.youtube_music_enabled;
        if !ap_enabled || !yt_enabled {
            return;
        }
        let cached = if !force_refresh && continuation_override.is_none() {
            st.autoplay_cache
                .get(&video_id)
                .filter(|(ts, _, _)| ts.elapsed() < Duration::from_secs(300))
                .map(|(_, tracks, cont)| (tracks.clone(), cont.clone()))
        } else {
            None
        };
        let already_shown: Vec<String> = if force_refresh {
            st.autoplay_queue
                .iter()
                .filter(|t| !t.track_id.is_empty())
                .map(|t| t.track_id.clone())
                .collect()
        } else {
            Vec::new()
        };
        if cached.is_none() && continuation_override.is_none() {
            st.autoplay_loading = true;
            st.autoplay_error.clear();
            st.autoplay_seed_video_id = video_id.clone();
            st.autoplay_seed_title = track_title.clone();
        }
        let manual_q = st
            .playback_ctrl
            .queue()
            .lock()
            .map(|q| q.items().to_vec())
            .unwrap_or_default();
        let liked_raw = st.db.list_liked_tracks().unwrap_or_default();
        let hist_raw = st.db.list_play_history(100).unwrap_or_default();
        (
            Arc::clone(&st.runtime),
            yt_enabled,
            ap_enabled,
            Arc::clone(&st.sources.proxy_router),
            Arc::clone(&st.sources.yt_auth),
            st.artwork_pipeline.clone(),
            cached,
            st.recent_played_ids
                .iter()
                .cloned()
                .collect::<Vec<String>>(),
            manual_q,
            already_shown,
            liked_raw,
            hist_raw,
        )
    };
    if !ap_enabled || !yt_enabled {
        return;
    }

    if let Some((cached_tracks, cached_cont)) = cached {
        let ctrl_c = Arc::clone(&ctrl_arc);
        let w_c = weak_ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let mut st = ctrl_c.lock().unwrap();
            st.autoplay_queue = cached_tracks;
            st.autoplay_continuation = cached_cont;
            st.autoplay_seed_video_id = video_id;
            st.autoplay_seed_title = track_title;
            st.autoplay_loading = false;
            st.autoplay_error.clear();
            if let Some(win) = w_c.upgrade() {
                sync_autoplay_to_ui(&win, &st);
            }
        });
        return;
    }

    if let Some(win) = weak_ui.upgrade() {
        sync_autoplay_to_ui(&win, &ctrl_arc.lock().unwrap());
    }

    rt.spawn(async move {
        let client = bitchord_streaming::youtube::InnertubeClient::new(proxy_router, yt_auth);
        let first_res = client
            .next_watch_radio(
                &video_id,
                None,
                None,
                continuation_override.as_deref(),
                CancellationToken::new(),
            )
            .await;

        let mut liked_keys = std::collections::HashSet::new();
        let mut liked_tracks = Vec::new();
        for (json, _) in &liked_tracks_raw {
            if let Ok(t) = serde_json::from_str::<SourceTrack>(json) {
                liked_keys.insert(t.track_key.clone());
                liked_tracks.push(t);
            }
        }
        let mut history_counts: HashMap<String, usize> = HashMap::new();
        let mut artist_counts: HashMap<String, usize> = HashMap::new();
        let mut history_tracks = Vec::new();
        for (_, json, _) in &history_rows_raw {
            if let Ok(t) = serde_json::from_str::<SourceTrack>(json) {
                *history_counts.entry(t.track_key.clone()).or_insert(0) += 1;
                *artist_counts
                    .entry(primary_autoplay_artist_key(&t.artist))
                    .or_insert(0) += 1;
                history_tracks.push(t);
            }
        }
        let frequent_artists: std::collections::HashSet<String> = artist_counts
            .into_iter()
            .filter(|(k, cnt)| !k.is_empty() && *cnt >= 2)
            .map(|(k, _)| k)
            .collect();

        let (raw_tracks, mut next_cont, source_label) = match first_res {
            Ok(p) => (p.tracks, p.continuation, "youtube_watch_radio"),
            Err(err) => {
                tracing::warn!(target: "rustcord::autoplay", error = %err, "Watch radio failed; falling back to local liked/history");
                let mut local_candidates: Vec<(SourceTrack, bool)> = Vec::new();
                for t in liked_tracks {
                    local_candidates.push((t, true));
                }
                for t in history_tracks {
                    local_candidates.push((t, true));
                }
                let fallback = dedup_and_rank_autoplay(
                    local_candidates,
                    &video_id,
                    &manual_queue,
                    &recent_ids,
                    &already_shown,
                    &liked_keys,
                    &history_counts,
                    &frequent_artists,
                );
                if !fallback.is_empty() {
                    let ctrl_fb = Arc::clone(&ctrl_arc);
                    let w_fb = weak_ui.clone();
                    let vid_fb = video_id.clone();
                    let title_fb = track_title.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        let mut st = ctrl_fb.lock().unwrap();
                        st.autoplay_loading = false;
                        st.autoplay_error.clear();
                        st.autoplay_seed_video_id = vid_fb;
                        st.autoplay_seed_title = title_fb;
                        st.autoplay_queue = fallback;
                        if let Some(win) = w_fb.upgrade() {
                            sync_autoplay_to_ui(&win, &st);
                        }
                    });
                    return;
                }
                let err_msg = match err {
                    bitchord_streaming::youtube::InnertubeError::Authentication(_) => {
                        "Autoplay belum tersedia (sesi perlu Hubungkan Ulang)".to_string()
                    }
                    _ => "Autoplay belum tersedia".to_string(),
                };
                let ctrl_e = Arc::clone(&ctrl_arc);
                let w_e = weak_ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let mut st = ctrl_e.lock().unwrap();
                    st.autoplay_loading = false;
                    st.autoplay_error = err_msg;
                    if let Some(win) = w_e.upgrade() {
                        sync_autoplay_to_ui(&win, &st);
                    }
                });
                return;
            }
        };

        let mut all_raw = raw_tracks;

        // Fetch a second batch via continuation if initial batch has < 20 tracks
        if all_raw.len() < 20
            && let Some(ref tok) = next_cont
            && let Ok(more) = client
                .next_watch_radio(&video_id, None, None, Some(tok), CancellationToken::new())
                .await
        {
            all_raw.extend(more.tracks);
            next_cont = more.continuation;
        }

        let before_cnt = all_raw.len();
        let mut candidates: Vec<(SourceTrack, bool)> = all_raw
            .into_iter()
            .map(|trk| {
                let is_official =
                    trk.track_type == bitchord_streaming::youtube::InnertubeTrackType::Song;
                (trk.into_source_track(), is_official)
            })
            .collect();
        // Mix in a few local liked tracks as candidates for familiarity/ranking
        for t in liked_tracks.into_iter().take(10) {
            candidates.push((t, true));
        }

        let mut filtered = dedup_and_rank_autoplay(
            candidates,
            &video_id,
            &manual_queue,
            &recent_ids,
            &already_shown,
            &liked_keys,
            &history_counts,
            &frequent_artists,
        );
        filtered.truncate(25);
        tracing::info!(
            target: "rustcord::autoplay",
            source = source_label,
            before = before_cnt,
            after = filtered.len(),
            "Autoplay list filtered and ranked"
        );

        let art_targets: Vec<(usize, String)> = filtered
            .iter()
            .enumerate()
            .filter_map(|(i, t)| t.artwork_url.clone().map(|u| (i, u)))
            .collect();

        let is_append = continuation_override.is_some();
        let ctrl_ok = Arc::clone(&ctrl_arc);
        let w_ok = weak_ui.clone();
        let vid_for_cache = video_id.clone();
        let title_for_ui = track_title.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let mut st = ctrl_ok.lock().unwrap();
            st.autoplay_loading = false;
            st.autoplay_error.clear();
            st.autoplay_seed_video_id = vid_for_cache.clone();
            st.autoplay_seed_title = title_for_ui;
            st.autoplay_continuation = next_cont.clone();
            if is_append {
                for t in &filtered {
                    if st.autoplay_queue.len() >= MAX_AUTOPLAY_QUEUE_LEN {
                        break;
                    }
                    if !st.autoplay_queue.iter().any(|x| x.track_id == t.track_id)
                        && !st.is_recently_played(t)
                    {
                        st.autoplay_queue.push(t.clone());
                    }
                }
            } else {
                let mut capped = filtered.clone();
                capped.truncate(MAX_AUTOPLAY_QUEUE_LEN);
                st.autoplay_queue = capped.clone();
                while st.autoplay_cache.len() >= MAX_AUTOPLAY_CACHE_ENTRIES {
                    if let Some(oldest) = st
                        .autoplay_cache
                        .iter()
                        .min_by_key(|(_, (ts, _, _))| *ts)
                        .map(|(k, _)| k.clone())
                    {
                        st.autoplay_cache.remove(&oldest);
                    } else {
                        break;
                    }
                }
                st.autoplay_cache
                    .insert(vid_for_cache, (Instant::now(), capped, next_cont));
            }
            if let Some(win) = w_ok.upgrade() {
                sync_autoplay_to_ui(&win, &st);
            }
        });

        for (idx, url) in art_targets {
            let pip = art_pipeline.clone();
            let w = weak_ui.clone();
            tokio::spawn(async move {
                if let Ok(decoded) = pip
                    .fetch_and_decode_sized(&url, 160, CancellationToken::new())
                    .await
                {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = w.upgrade() {
                            let img = decoded.to_slint_image();
                            let model = win.get_autoplay_items();
                            if let Some(vm) =
                                model.as_any().downcast_ref::<VecModel<AutoplayUiItem>>()
                                && let Some(mut row) = vm.row_data(idx)
                            {
                                row.artwork = img;
                                row.has_artwork = true;
                                vm.set_row_data(idx, row);
                            }
                        }
                    });
                }
            });
        }
    });
}

fn spawn_watch_similar_load(
    video_id: String,
    track_title: String,
    ctrl_arc: Arc<Mutex<AppController>>,
    weak_ui: slint::Weak<MainWindow>,
) {
    let (rt, yt_enabled, proxy_router, yt_auth, art_pipeline) = {
        let st = ctrl_arc.lock().unwrap();
        (
            Arc::clone(&st.runtime),
            st.settings.sources.youtube_music_enabled,
            Arc::clone(&st.sources.proxy_router),
            Arc::clone(&st.sources.yt_auth),
            st.artwork_pipeline.clone(),
        )
    };
    if !yt_enabled {
        return;
    }
    rt.spawn(async move {
        let client = bitchord_streaming::youtube::InnertubeClient::new(proxy_router, yt_auth);
        let Ok(next_tracks) = client
            .next_watch_tracks(&video_id, CancellationToken::new())
            .await
        else {
            return;
        };
        let mut similar: Vec<SourceTrack> = Vec::new();
        for trk in next_tracks.into_iter().skip(1).take(12) {
            push_unique_yt_track(&mut similar, trk, &format!("Mirip dengan {track_title}"));
        }
        if similar.is_empty() {
            return;
        }
        let art_targets: Vec<(String, String)> = similar
            .iter()
            .filter_map(|t| t.artwork_url.clone().map(|u| (t.track_key.clone(), u)))
            .collect();
        let ctrl_map = Arc::clone(&ctrl_arc);
        let weak_for_ui = weak_ui.clone();
        let section_title = format!("Mirip dengan {track_title}");
        let _ = slint::invoke_from_event_loop(move || {
            if let Ok(mut st) = ctrl_map.lock() {
                for t in &similar {
                    st.sources
                        .home_tracks
                        .insert(t.track_key.clone(), t.clone());
                }
            }
            if let Some(win) = weak_for_ui.upgrade() {
                win.set_home_similar_title(SharedString::from(section_title));
                win.set_home_similar(source_tracks_to_ui(&similar));
            }
        });
        // HD grayscale Hero banner load for featured[0]
        if let Some((_, hero_url)) = art_targets.first() {
            let pip = art_pipeline.clone();
            let w = weak_ui.clone();
            let url = hero_url.clone();
            tokio::spawn(async move {
                if let Ok(decoded) = pip
                    .fetch_and_decode_hero(&url, CancellationToken::new())
                    .await
                {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = w.upgrade() {
                            if let Some(img) = decoded.to_grayscale_hero_image() {
                                win.set_home_hero_artwork(img);
                                win.set_has_home_hero_artwork(true);
                            } else {
                                win.set_home_hero_artwork(slint::Image::default());
                                win.set_has_home_hero_artwork(false);
                            }
                        }
                    });
                }
            });
        }

        for (key, url) in art_targets {
            let pip = art_pipeline.clone();
            let w = weak_ui.clone();
            tokio::spawn(async move {
                if let Ok(decoded) = pip
                    .fetch_and_decode_sized(&url, 544, CancellationToken::new())
                    .await
                {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = w.upgrade()
                            && let Some(vm) = win
                                .get_home_similar()
                                .as_any()
                                .downcast_ref::<VecModel<SearchResultItem>>()
                        {
                            let img = decoded.to_slint_image();
                            for i in 0..vm.row_count() {
                                if let Some(mut row) = vm.row_data(i)
                                    && row.track_key.as_str() == key
                                {
                                    row.artwork = img.clone();
                                    row.has_artwork = true;
                                    vm.set_row_data(i, row);
                                }
                            }
                        }
                    });
                }
            });
        }
    });
}

fn spawn_resolve_and_play(
    track: SourceTrack,
    resolver: Arc<bitchord_streaming::SourceResolver>,
    rt: Arc<Runtime>,
    pb_ctrl: Arc<PlaybackController>,
    weak_ui: slint::Weak<MainWindow>,
    cancel: CancellationToken,
    ctrl_arc: Arc<Mutex<AppController>>,
) {
    let generation = if let Ok(mut st) = ctrl_arc.lock() {
        st.resolve_generation = st.resolve_generation.wrapping_add(1);
        st.resolve_generation
    } else {
        0
    };
    tracing::info!(
        target: "rustcord::playback",
        gen = generation,
        title = %track.title,
        artist = %track.artist,
        track_id = %track.track_id,
        "[PLAYBACK] Starting track resolve"
    );
    if let Some(win) = weak_ui.upgrade() {
        win.set_is_resolving(true);
        win.set_track_title(SharedString::from(&track.title));
        win.set_track_artist(SharedString::from(&track.artist));
        win.set_track_artist_id(SharedString::from(track.artist_id.as_deref().unwrap_or("")));
        win.set_track_artists(split_artist_parts(&track.artist));
        if let Ok(st) = ctrl_arc.lock() {
            let (dl_status, _) = st
                .downloads
                .status_for_track(&track.track_key, &track.track_id);
            win.set_current_track_download_status(SharedString::from(dl_status));
        }
        win.set_track_subtitle(SharedString::from(format!(
            "{} · Menyiapkan stream...",
            track.artist
        )));
        win.set_track_details(build_track_details(
            &track,
            QualityTier::Lossless,
            Err(&bitchord_streaming::SourceError::Cancelled),
        ));
    }
    if track.source_kind == bitchord_streaming::SourceKind::YouTubeMusic
        && !track.track_id.is_empty()
    {
        spawn_watch_similar_load(
            track.track_id.clone(),
            track.title.clone(),
            Arc::clone(&ctrl_arc),
            weak_ui.clone(),
        );
    }

    if let Ok(mut state) = ctrl_arc.lock() {
        state.record_recent_played(&track);
        let manual_remaining = state
            .playback_ctrl
            .queue()
            .lock()
            .ok()
            .map(|q| q.cursor().map(|c| c + 1 < q.items().len()).unwrap_or(false))
            .unwrap_or(false);
        let should_fetch_autoplay = state.settings.audio.autoplay_enabled
            && track.source_kind == bitchord_streaming::SourceKind::YouTubeMusic
            && !track.track_id.is_empty()
            && (!manual_remaining
                || (state.autoplay_queue.is_empty()
                    && state.autoplay_seed_video_id != track.track_id));
        if should_fetch_autoplay && state.autoplay_seed_video_id != track.track_id {
            let vid = track.track_id.clone();
            let ttl = track.title.clone();
            let ctrl_ap = Arc::clone(&ctrl_arc);
            let w_ap = weak_ui.clone();
            drop(state);
            spawn_autoplay_load(vid, ttl, false, None, ctrl_ap, w_ap);
        } else {
            drop(state);
        }
    }

    if let Ok(mut state) = ctrl_arc.lock() {
        let local_path = if track.source_kind == bitchord_streaming::SourceKind::Local {
            Some(std::path::PathBuf::from(&track.track_id))
        } else {
            None
        };
        spawn_track_artwork_load(
            crate::artwork_loader::ArtworkMetadataQuery {
                title: track.title.clone(),
                artist: track.artist.clone(),
                album: if track.album.is_empty() {
                    None
                } else {
                    Some(track.album.clone())
                },
                source_url: track.artwork_url.clone(),
                local_audio_path: local_path.clone(),
            },
            state.artwork_pipeline.clone(),
            &rt,
            weak_ui.clone(),
            cancel.clone(),
        );
        let lyr_query = bitchord_lyrics::LyricsQuery {
            title: track.title.clone(),
            artist: track.artist.clone(),
            album: if track.album.is_empty() {
                None
            } else {
                Some(track.album.clone())
            },
            duration_secs: track.duration_secs.map(u64::from),
            video_id: if track.source_kind == bitchord_streaming::SourceKind::YouTubeMusic {
                Some(track.track_id.clone())
            } else {
                None
            },
            local_audio_path: None,
        };
        state.current_lyrics_query = Some(lyr_query.clone());
        spawn_lyrics_lookup(
            lyr_query,
            Arc::clone(&state.lyrics_service),
            state.settings.lyrics.clone(),
            false,
            &rt,
            weak_ui.clone(),
            cancel.clone(),
        );
    }

    let offline_override: Option<(PathBuf, Option<String>, Option<u32>)> =
        ctrl_arc.lock().ok().and_then(|st| {
            if st.settings.downloads.prefer_offline_playback {
                st.downloads
                    .completed_local_path(&track.track_key, &track.track_id)
            } else {
                None
            }
        });

    rt.spawn(async move {
        let req = StreamRequest {
            quality_tier: QualityTier::Lossless,
            target_title: Some(track.title.clone()),
            target_artist: Some(track.artist.clone()),
            ..Default::default()
        };

        let mut res = if let Some((local_path, codec_opt, bitrate_opt)) = offline_override {
            tracing::info!(
                target: "rustcord::downloads",
                title = %track.title,
                path = %local_path.display(),
                "[PLAYBACK] Using verified offline downloaded file"
            );
            let codec = codec_opt
                .as_deref()
                .and_then(bitchord_streaming::AudioCodec::from_token)
                .unwrap_or(bitchord_streaming::AudioCodec::Aac);
            Ok(bitchord_streaming::ResolvedStream {
                source_id: "offline-download".to_string(),
                source_kind: bitchord_streaming::SourceKind::Local,
                track_key: track.track_key.clone(),
                target: bitchord_streaming::StreamTarget::LocalPath(local_path),
                headers: std::collections::BTreeMap::new(),
                metadata: bitchord_streaming::AudioStreamMeta {
                    codec,
                    bitrate_kbps: bitrate_opt,
                    duration_secs: track.duration_secs.map(f64::from),
                    seekable: true,
                    quality_label: Some("Offline".to_string()),
                    ..Default::default()
                },
                resolved_at: Instant::now(),
                ttl: Duration::from_secs(3600),
            })
        } else {
            match tokio::time::timeout(
                Duration::from_secs(10),
                resolver.resolve_track(&track, &req, cancel.clone()),
            )
            .await
            {
                Ok(r) => r,
                Err(_) => {
                    tracing::warn!(target: "rustcord::playback", gen = generation, title = %track.title, "[PLAYBACK] Resolve attempt 1 timed out (10s)");
                    Err(bitchord_streaming::SourceError::Network(
                        "Timeout menyiapkan stream (10 detik)".to_string(),
                    ))
                }
            }
        };

        if res.is_err() && !cancel.is_cancelled() {
            tracing::warn!(
                target: "rustcord::playback",
                gen = generation,
                title = %track.title,
                error = ?res.as_ref().err(),
                "[PLAYBACK] Resolve attempt 1 failed; retrying once"
            );
            res = match tokio::time::timeout(
                Duration::from_secs(10),
                resolver.resolve_track(&track, &req, cancel.clone()),
            )
            .await
            {
                Ok(r) => r,
                Err(_) => Err(bitchord_streaming::SourceError::Network(
                    "Timeout menyiapkan stream pada percobaan ulang".to_string(),
                )),
            };
        }

        if cancel.is_cancelled() {
            tracing::debug!(target: "rustcord::playback", gen = generation, "[PLAYBACK] Cancelled before dispatch");
            return;
        }
        let still_current = ctrl_arc
            .lock()
            .map(|st| st.resolve_generation == generation)
            .unwrap_or(false);
        if !still_current {
            tracing::debug!(target: "rustcord::playback", gen = generation, "[PLAYBACK] Stale generation ignored");
            return;
        }

        if let Ok(ref stream) = res {
            tracing::info!(
                target: "rustcord::playback",
                gen = generation,
                title = %track.title,
                "[PLAYBACK] Stream resolved; dispatching LoadTrack + Play"
            );
            pb_ctrl.send(PlaybackEngineCommand::LoadTrack {
                track: Box::new(track.clone()),
                stream: Box::new(stream.clone()),
            });
            pb_ctrl.send(PlaybackEngineCommand::Play);
        } else {
            tracing::error!(
                target: "rustcord::playback",
                gen = generation,
                title = %track.title,
                error = ?res.as_ref().err(),
                "[PLAYBACK] Resolve failed after retry"
            );
        }

        let _ = slint::invoke_from_event_loop(move || {
            let mut should_skip_next = false;
            if let Ok(mut state) = ctrl_arc.lock() {
                if state.resolve_generation != generation {
                    return;
                }
                state.auto_advancing = false;
                if res.is_ok() {
                    state.consecutive_resolve_failures = 0;
                } else {
                    state.consecutive_resolve_failures =
                        state.consecutive_resolve_failures.saturating_add(1);
                    if state.consecutive_resolve_failures <= 3 {
                        should_skip_next = true;
                    }
                }
            }
            if let Some(win) = weak_ui.upgrade() {
                win.set_is_resolving(false);
                let details = build_track_details(&track, QualityTier::Lossless, res.as_ref());
                win.set_track_details(details);
                match &res {
                    Ok(_) => {
                        win.set_track_subtitle(SharedString::from(format!(
                            "{} · {}",
                            track.artist, track.album
                        )));
                    }
                    Err(err) => {
                        win.set_track_subtitle(SharedString::from(format!(
                            "{} · {err}",
                            track.artist
                        )));
                        trigger_toast(
                            &win,
                            &if should_skip_next {
                                "Gagal memutar lagu, melewati ke berikutnya...".to_string()
                            } else {
                                format!("Gagal memutar: {err}")
                            },
                        );
                        if should_skip_next {
                            win.invoke_next_track();
                        }
                    }
                }
            }
        });
    });
}

fn sync_audio_devices_to_ui(window: &MainWindow, controller: &AppController) {
    let target_mode = if controller.settings.audio.bit_perfect_exclusive {
        OutputMode::Exclusive
    } else {
        OutputMode::Shared
    };
    let selected = controller.settings.audio.preferred_device.as_deref();
    let mut items: Vec<AudioDeviceUiItem> = enumerate_all_devices()
        .unwrap_or_default()
        .into_iter()
        .filter(|d| d.supported_modes.contains(&target_mode))
        .map(|d| {
            let is_selected = match selected {
                Some(sel) => d.id == sel || d.name == sel,
                None => d.is_default,
            };
            AudioDeviceUiItem {
                id: SharedString::from(d.id),
                name: SharedString::from(d.name),
                is_default: d.is_default,
                is_selected,
            }
        })
        .collect();
    if let Some(sel) = selected
        && !items.iter().any(|d| d.is_selected)
    {
        items.push(AudioDeviceUiItem {
            id: SharedString::from(sel),
            name: SharedString::from(format!("{sel} (Tidak Tersedia)")),
            is_default: false,
            is_selected: true,
        });
    }
    window.set_using_system_default(controller.settings.audio.preferred_device.is_none());
    window.set_audio_devices(ModelRc::new(VecModel::from(items)));
}

fn sync_eq_to_ui(window: &MainWindow, controller: &AppController) {
    let pb_snap = controller.playback_ctrl.snapshot();
    sync_discord_presence(controller, &pb_snap);
    let discord_status = controller.discord_rpc.status_text();
    if window.get_discord_status_text().as_str() != discord_status {
        window.set_discord_status_text(SharedString::from(discord_status));
    }
    let discord_diag = controller.discord_rpc.diagnostics_text();
    if window.get_discord_diagnostics_text().as_str() != discord_diag {
        window.set_discord_diagnostics_text(SharedString::from(discord_diag));
    }
    let sample_rate = pb_snap
        .source_format
        .as_ref()
        .map(|f| f.sample_rate_hz)
        .unwrap_or(48_000);
    let curve = sample_frequency_response_curve(&controller.dsp.eq, sample_rate, 96);

    let min_log = 20.0_f32.ln();
    let max_log = 20_000.0_f32.ln();
    let mut svg = String::with_capacity(1024);
    for (idx, (freq, db)) in curve.iter().enumerate() {
        let x_norm = ((freq.max(20.0).ln() - min_log) / (max_log - min_log)).clamp(0.0, 1.0);
        let y_norm = (0.5_f32 - (db / 36.0)).clamp(0.0, 1.0);
        let x = x_norm * 600.0;
        let y = y_norm * 200.0;
        if idx == 0 {
            svg.push_str(&format!("M {x:.1} {y:.1}"));
        } else {
            svg.push_str(&format!(" L {x:.1} {y:.1}"));
        }
    }

    let band_items: Vec<EqBandUiItem> = controller
        .dsp
        .eq
        .bands
        .iter()
        .map(|b| {
            let x_norm =
                ((b.frequency_hz.max(20.0).ln() - min_log) / (max_log - min_log)).clamp(0.0, 1.0);
            let y_norm = (0.5_f32 - (b.gain_db / 36.0)).clamp(0.0, 1.0);
            EqBandUiItem {
                enabled: b.enabled,
                filter_type: SharedString::from(b.filter_type.as_str()),
                frequency_hz: b.frequency_hz,
                gain_db: b.gain_db,
                q: b.q,
                x_norm,
                y_norm,
            }
        })
        .collect();
    if let Some(new_model) = replace_vec_model(&window.get_eq_bands(), band_items) {
        window.set_eq_bands(new_model);
    }
    let custom_names: Vec<SharedString> = controller
        .settings
        .audio
        .custom_eq_presets
        .iter()
        .map(|p| SharedString::from(&p.name))
        .collect();
    if let Some(new_model) = replace_vec_model(&window.get_custom_eq_presets(), custom_names) {
        window.set_custom_eq_presets(new_model);
    }

    let active_preamp = controller.dsp.eq.effective_preamp_db(sample_rate);
    window.set_eq(EqUiModel {
        enabled: controller.dsp.eq.enabled,
        graphic_mode: controller.dsp.eq.mode == EqMode::Graphic,
        preset: SharedString::from(controller.dsp.eq.preset.as_str()),
        preamp_db: controller.dsp.eq.preamp_db,
        auto_preamp: controller.dsp.eq.auto_preamp,
        active_preamp_db: active_preamp,
        clipped: pb_snap.dsp_telemetry.clipped,
        bit_perfect_active: controller.settings.audio.bit_perfect_exclusive,
        loudness_enabled: controller.dsp.loudness.enabled,
        loudness_intensity: controller.dsp.loudness.intensity,
        limiter_enabled: controller.dsp.limiter.enabled,
        limiter_ceiling_db: controller.dsp.limiter.ceiling_db,
        crossfade_enabled: controller.dsp.crossfade.enabled,
        crossfade_secs: controller.dsp.crossfade.duration_secs,
        curve_svg: SharedString::from(svg),
        autoeq_status: SharedString::from(&controller.autoeq_status),
    });

    let status_summary = if controller.settings.audio.bit_perfect_exclusive {
        "Enhanced dan EQ nonaktif (Bit-perfect)".to_string()
    } else {
        let enh_part = if controller.dsp.enhanced.enabled {
            if controller.dsp.enhanced.ab_compare_bypass {
                "A/B: Asli (Level-Matched)".to_string()
            } else {
                format!(
                    "Enhanced: {} {}%",
                    controller.dsp.enhanced.style.as_str(),
                    (controller.dsp.enhanced.intensity * 100.0).round() as u32
                )
            }
        } else {
            "Enhanced nonaktif".to_string()
        };
        let eq_part = if controller.dsp.eq.enabled {
            format!("EQ: {}", controller.dsp.eq.preset.as_str())
        } else {
            format!("EQ: {} (Mati)", controller.dsp.eq.preset.as_str())
        };
        let lim_part = if controller.dsp.limiter.enabled || controller.dsp.enhanced.enabled {
            "Limiter aktif"
        } else {
            "Limiter mati"
        };
        format!("{enh_part} · {eq_part} · {lim_part}")
    };
    let lu_diff_text = format!(
        "Level vs asli: {:+.1} LU",
        pb_snap.dsp_telemetry.enhanced_lu_diff
    );
    window.set_enhanced(EnhancedUiModel {
        enabled: controller.dsp.enhanced.enabled,
        intensity: controller.dsp.enhanced.intensity,
        style: SharedString::from(controller.dsp.enhanced.style.as_str()),
        bass_enhancer: controller.dsp.enhanced.bass_enhancer_enabled,
        clarity_exciter: controller.dsp.enhanced.clarity_exciter_enabled,
        stereo_widener: controller.dsp.enhanced.stereo_widener_enabled,
        crossfeed: SharedString::from(controller.dsp.enhanced.crossfeed_level.as_str()),
        dynamic_loudness: controller.dsp.enhanced.dynamic_loudness_enabled,
        ab_bypass: controller.dsp.enhanced.ab_compare_bypass,
        status_summary: SharedString::from(status_summary),
        lu_diff_text: SharedString::from(lu_diff_text),
        mono_drop_db: pb_snap.dsp_telemetry.enhanced_mono_drop_db,
        auto_eq_genre: controller.settings.audio.auto_eq_by_genre,
    });
}

fn sync_navigation_to_ui(window: &MainWindow, history: &NavigationHistory) {
    let route = history.current();
    window.set_active_route(SharedString::from(route.as_str()));
    window.set_page_title(SharedString::from(route.title()));
    window.set_can_go_back(history.can_go_back());
    window.set_can_go_forward(history.can_go_forward());
}

fn sync_sources_to_ui(window: &MainWindow, controller: &AppController) {
    let items: Vec<AddonUiItem> = controller
        .sources
        .build_addon_ui_items(&controller.settings);
    window.set_addons(ModelRc::new(VecModel::from_slice(&items)));
    window.set_yt_enabled(controller.settings.sources.youtube_music_enabled);
    window.set_yt_health(SharedString::from(&controller.sources.yt_health));
    window.set_yt_last_connected(SharedString::from(&controller.sources.yt_last_connected));
    window.set_yt_proxy_mode(SharedString::from(proxy_mode_label(
        controller.settings.proxy.youtube_music.mode,
    )));
    if let Some(ref acct) = controller.sources.yt_account {
        let kind = if acct.is_brand_account {
            "Brand"
        } else {
            "Personal"
        };
        let display_name = acct
            .channel_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Akun Google");
        let label = format!("Terhubung ({kind}: {display_name})");
        window.set_yt_signed_in(true);
        window.set_yt_account_status(SharedString::from(label));
        window.set_yt_account_name(SharedString::from(display_name));
        window.set_yt_account_email(SharedString::from(
            acct.account_email.as_deref().unwrap_or(""),
        ));
        window.set_home_greeting_name(SharedString::from(
            acct.channel_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Pendengar RustCord"),
        ));
    } else {
        window.set_yt_signed_in(false);
        window.set_yt_account_status(SharedString::from("Belum masuk"));
        window.set_yt_account_name(SharedString::from("Belum masuk"));
        window.set_yt_account_email(SharedString::from(""));
        window.set_has_yt_account_avatar(false);
        window.set_home_greeting_name(SharedString::from("Pendengar RustCord"));
    }
    window.set_global_proxy_enabled(controller.settings.proxy.global.enabled);
    let proto_str = match controller.settings.proxy.global.protocol {
        ProxyProtocol::Http => "http",
        ProxyProtocol::Https => "https",
        ProxyProtocol::Socks5 => "socks5",
    };
    window.set_global_proxy_protocol(SharedString::from(proto_str));
    window.set_global_proxy_host(SharedString::from(&controller.settings.proxy.global.host));
    window.set_global_proxy_port(SharedString::from(
        if controller.settings.proxy.global.port == 0 {
            String::new()
        } else {
            controller.settings.proxy.global.port.to_string()
        },
    ));
}

fn build_discord_presence_config(settings: &AppSettings) -> DiscordPresenceConfig {
    DiscordPresenceConfig {
        app_id: if settings.integrations.discord_app_id.trim().is_empty() {
            DEFAULT_DISCORD_APP_ID.to_string()
        } else {
            settings.integrations.discord_app_id.clone()
        },
        enabled: settings.integrations.discord_rpc_enabled,
        show_cover: settings.integrations.discord_show_cover,
        hide_when_paused: settings.integrations.discord_hide_when_paused,
        privacy_hide_details: settings.integrations.discord_privacy_hide_details,
        status_display: DiscordStatusDisplay::from_str_lossy(
            &settings.integrations.discord_status_display,
        ),
    }
}

fn format_discord_quality_text(
    pb_snap: &bitchord_playback::PlaybackStatusSnapshot,
    trk: &SourceTrack,
) -> Option<String> {
    if let Some(fmt) = pb_snap.source_format.as_ref() {
        let codec_raw = format!("{:?}", fmt.codec).to_ascii_lowercase();
        let codec = match codec_raw.as_str() {
            "flac" => "FLAC",
            "opus" => "Opus",
            "aac" | "heaac" | "m4a" | "mp4" => "AAC",
            "mp3" => "MP3",
            "vorbis" => "Vorbis",
            "wav" | "pcm" => "PCM",
            "alac" => "ALAC",
            other if !other.is_empty() && other != "unknown" => {
                return Some(format!(
                    "{} {:.1} kHz",
                    other.to_uppercase(),
                    fmt.sample_rate_hz as f64 / 1000.0
                ));
            }
            _ => "",
        };
        if !codec.is_empty() {
            let sr_khz = if fmt.sample_rate_hz % 1000 == 0 {
                format!("{} kHz", fmt.sample_rate_hz / 1000)
            } else {
                format!("{:.1} kHz", fmt.sample_rate_hz as f64 / 1000.0)
            };
            let is_lossless = matches!(codec, "FLAC" | "PCM" | "ALAC");
            let depth_part = if is_lossless {
                fmt.bits_per_sample
                    .map(|b| format!(" / {b}-bit"))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            return Some(format!("{codec} {sr_khz}{depth_part}"));
        }
    }
    let parts: Vec<&str> = [trk.format_hint.as_deref(), trk.quality_hint.as_deref()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" · "))
    }
}

fn sync_discord_presence(
    controller: &AppController,
    pb_snap: &bitchord_playback::PlaybackStatusSnapshot,
) {
    let act = pb_snap.current_track.as_ref().map(|trk| {
        let artwork_url = trk
            .artwork_url
            .as_deref()
            .map(|u| bitchord_streaming::youtube::upgrade_thumbnail_url(u, 512))
            .filter(|u| !u.is_empty());
        let video_id = if trk.source_kind == bitchord_streaming::SourceKind::YouTubeMusic
            && !trk.track_id.is_empty()
        {
            Some(trk.track_id.clone())
        } else {
            None
        };
        let quality_text = format_discord_quality_text(pb_snap, trk);
        DiscordActivity {
            title: trk.title.clone(),
            artist: trk.artist.clone(),
            album: trk.album.clone(),
            artwork_url,
            video_id,
            quality_text,
            is_playing: pb_snap.state == PlaybackState::Playing,
            position_secs: pb_snap.position_secs.max(0.0).floor() as u64,
            duration_secs: trk.duration_secs.map(u64::from),
        }
    });
    controller.discord_rpc.update_activity(act);
}

fn sync_discord_settings_to_ui(window: &MainWindow, controller: &AppController) {
    window.set_discord_rpc_enabled(controller.settings.integrations.discord_rpc_enabled);
    window.set_discord_show_cover(controller.settings.integrations.discord_show_cover);
    window.set_discord_hide_when_paused(controller.settings.integrations.discord_hide_when_paused);
    window.set_discord_status_display(SharedString::from(
        DiscordStatusDisplay::from_str_lossy(
            &controller.settings.integrations.discord_status_display,
        )
        .as_str(),
    ));
    window.set_discord_app_id(SharedString::from(
        &controller.settings.integrations.discord_app_id,
    ));
    window.set_discord_status_text(SharedString::from(controller.discord_rpc.status_text()));
    window.set_discord_diagnostics_text(SharedString::from(
        controller.discord_rpc.diagnostics_text(),
    ));
}

fn sync_update_settings_to_ui(window: &MainWindow, controller: &AppController) {
    window.set_update_auto_check(controller.settings.updates.auto_check);
    window.set_update_accept_beta(controller.settings.updates.accept_beta);
    window.set_update_skipped_version(SharedString::from(
        &controller.settings.updates.skipped_version,
    ));
    window.set_update_is_portable(!updater::is_installed_mode());
}

fn spawn_update_check(
    manual: bool,
    ctrl_arc: Arc<Mutex<AppController>>,
    weak_ui: slint::Weak<MainWindow>,
) {
    let (repo_slug, accept_beta, cached_etag, skipped_version, rt) = {
        let st = ctrl_arc.lock().unwrap();
        (
            st.settings.updates.repo_slug.clone(),
            st.settings.updates.accept_beta,
            if st.settings.updates.etag.is_empty() {
                None
            } else {
                Some(st.settings.updates.etag.clone())
            },
            if manual || st.settings.updates.skipped_version.is_empty() {
                None
            } else {
                Some(st.settings.updates.skipped_version.clone())
            },
            Arc::clone(&st.runtime),
        )
    };
    if let Some(win) = weak_ui.upgrade() {
        win.set_update_checking(true);
        if manual {
            win.set_update_status_text(SharedString::from("Memeriksa pembaruan..."));
        }
    }
    let current_ver = env!("CARGO_PKG_VERSION");
    rt.spawn(async move {
        let res = updater::check_github_releases_with_options(
            updater::DEFAULT_GITHUB_API_BASE,
            &repo_slug,
            current_ver,
            accept_beta,
            cached_etag.as_deref(),
            skipped_version.as_deref(),
        )
        .await;
        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let _ = slint::invoke_from_event_loop(move || {
            let mut st = ctrl_arc.lock().unwrap();
            st.settings.updates.last_checked_unix = now_unix;
            match res {
                Ok(updater::UpdateCheckOutcome::Available { release, etag }) => {
                    if let Some(et) = etag {
                        st.settings.updates.etag = et;
                    }
                    st.persist_settings();
                    let ver = release.version.clone();
                    let notes = release.notes.clone();
                    st.latest_release = Some(release);
                    if let Some(win) = weak_ui.upgrade() {
                        win.set_update_checking(false);
                        win.set_update_version(SharedString::from(&ver));
                        win.set_update_notes(SharedString::from(&notes));
                        win.set_update_error(SharedString::default());
                        win.set_update_status_text(SharedString::from(format!(
                            "Versi v{ver} tersedia"
                        )));
                        win.set_update_banner_visible(true);
                    }
                }
                Ok(updater::UpdateCheckOutcome::UpToDate { etag }) => {
                    if let Some(et) = etag {
                        st.settings.updates.etag = et;
                    }
                    st.persist_settings();
                    if let Some(win) = weak_ui.upgrade() {
                        win.set_update_checking(false);
                        win.set_update_status_text(SharedString::from(
                            "Aplikasi sudah versi terbaru.",
                        ));
                        if manual {
                            trigger_toast(&win, "RustCord sudah versi terbaru.");
                        }
                    }
                }
                Ok(updater::UpdateCheckOutcome::NotModified) => {
                    st.persist_settings();
                    if let Some(win) = weak_ui.upgrade() {
                        win.set_update_checking(false);
                        if manual {
                            win.set_update_status_text(SharedString::from(
                                "Aplikasi sudah versi terbaru (ETag).",
                            ));
                            trigger_toast(&win, "RustCord sudah versi terbaru.");
                        }
                    }
                }
                Err(err) => {
                    tracing::debug!(target: "rustcord::updater", error = %err, "Update check failed");
                    if let Some(win) = weak_ui.upgrade() {
                        win.set_update_checking(false);
                        if manual {
                            win.set_update_status_text(SharedString::from(format!(
                                "Gagal memeriksa: {err}"
                            )));
                        }
                    }
                }
            }
        });
    });
}

fn sync_search_history_to_ui(window: &MainWindow, controller: &AppController) {
    let queries: Vec<SharedString> = controller
        .db
        .list_search_history(10)
        .unwrap_or_default()
        .into_iter()
        .map(SharedString::from)
        .collect();
    window.set_recent_search_queries(ModelRc::new(VecModel::from(queries)));
    window.set_search_played_items(source_tracks_to_ui(&controller.search_played_tracks));
}

fn format_date_group(played_at_secs: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let today_day = now / 86_400;
    let item_day = played_at_secs / 86_400;
    if item_day == today_day {
        "Hari ini".to_string()
    } else if item_day + 1 == today_day {
        "Kemarin".to_string()
    } else {
        let days_ago = (today_day - item_day).max(2);
        format!("{days_ago} hari lalu")
    }
}

fn format_duration_opt(secs: Option<u32>) -> String {
    match secs {
        Some(s) if s > 0 => format!("{}:{:02}", s / 60, s % 60),
        _ => "--:--".to_string(),
    }
}

fn spawn_recents_artwork_loads(
    tracks: &[SourceTrack],
    pipeline: ArtworkPipeline,
    rt: &Runtime,
    weak_ui: slint::Weak<MainWindow>,
) {
    for (idx, track) in tracks.iter().take(16).enumerate() {
        let Some(url) = best_track_cover_url(track) else {
            continue;
        };
        let pip = pipeline.clone();
        let w = weak_ui.clone();
        rt.spawn(async move {
            if let Ok(decoded) = pip
                .fetch_and_decode_sized(&url, 128, CancellationToken::new())
                .await
            {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = w.upgrade() {
                        let model = win.get_home_recents();
                        if let Some(vm) =
                            model.as_any().downcast_ref::<VecModel<SearchResultItem>>()
                            && let Some(mut row) = vm.row_data(idx)
                        {
                            row.artwork = decoded.to_slint_image();
                            row.has_artwork = true;
                            vm.set_row_data(idx, row);
                        }
                    }
                });
            }
        });
    }
}

fn spawn_history_artwork_loads(
    tracks: &[SourceTrack],
    pipeline: ArtworkPipeline,
    rt: &Runtime,
    weak_ui: slint::Weak<MainWindow>,
) {
    for (idx, track) in tracks.iter().take(HISTORY_PAGE_SIZE).enumerate() {
        let Some(url) = best_track_cover_url(track) else {
            continue;
        };
        let pip = pipeline.clone();
        let w = weak_ui.clone();
        rt.spawn(async move {
            if let Ok(decoded) = pip
                .fetch_and_decode_sized(&url, 128, CancellationToken::new())
                .await
            {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = w.upgrade() {
                        let model = win.get_history_items();
                        if let Some(vm) = model.as_any().downcast_ref::<VecModel<HistoryUiItem>>()
                            && let Some(mut row) = vm.row_data(idx)
                        {
                            row.artwork = decoded.to_slint_image();
                            row.has_artwork = true;
                            vm.set_row_data(idx, row);
                        }
                    }
                });
            }
        });
    }
}

fn spawn_playlist_detail_artwork_loads(
    tracks: &[SourceTrack],
    pipeline: ArtworkPipeline,
    rt: &Runtime,
    weak_ui: slint::Weak<MainWindow>,
) {
    for (idx, track) in tracks.iter().take(80).enumerate() {
        let Some(url) = best_track_cover_url(track) else {
            continue;
        };
        let pip = pipeline.clone();
        let w = weak_ui.clone();
        rt.spawn(async move {
            if let Ok(decoded) = pip
                .fetch_and_decode_sized(&url, 128, CancellationToken::new())
                .await
            {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = w.upgrade() {
                        let model = win.get_selected_playlist_tracks();
                        if let Some(vm) = model
                            .as_any()
                            .downcast_ref::<VecModel<PlaylistTrackUiItem>>()
                            && let Some(mut row) = vm.row_data(idx)
                        {
                            row.artwork = decoded.to_slint_image();
                            row.has_artwork = true;
                            vm.set_row_data(idx, row);
                        }
                    }
                });
            }
        });
    }
}

fn spawn_user_playlists_cover_loads(
    playlist_covers: Vec<(usize, Vec<SourceTrack>)>,
    pipeline: ArtworkPipeline,
    rt: &Runtime,
    weak_ui: slint::Weak<MainWindow>,
) {
    for (pl_idx, tracks) in playlist_covers {
        for (slot, track) in tracks.into_iter().take(4).enumerate() {
            let Some(url) = best_track_cover_url(&track) else {
                continue;
            };
            let pip = pipeline.clone();
            let w = weak_ui.clone();
            rt.spawn(async move {
                if let Ok(decoded) = pip
                    .fetch_and_decode_sized(&url, 160, CancellationToken::new())
                    .await
                {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = w.upgrade() {
                            let model = win.get_user_playlists();
                            if let Some(vm) = model
                                .as_any()
                                .downcast_ref::<VecModel<UserPlaylistUiItem>>()
                                && let Some(mut row) = vm.row_data(pl_idx)
                            {
                                let img = decoded.to_slint_image();
                                match slot {
                                    0 => {
                                        row.cover0 = img;
                                        row.has_cover0 = true;
                                    }
                                    1 => {
                                        row.cover1 = img;
                                        row.has_cover1 = true;
                                    }
                                    2 => {
                                        row.cover2 = img;
                                        row.has_cover2 = true;
                                    }
                                    _ => {
                                        row.cover3 = img;
                                        row.has_cover3 = true;
                                    }
                                }
                                vm.set_row_data(pl_idx, row);
                            }
                        }
                    });
                }
            });
        }
    }
}

fn sync_history_to_ui(window: &MainWindow, controller: &AppController) {
    let rows = controller
        .db
        .list_play_history(HISTORY_PAGE_SIZE)
        .unwrap_or_default();
    let mut ui_items = Vec::with_capacity(rows.len());
    let mut history_tracks = Vec::with_capacity(rows.len());
    let mut recents = Vec::new();
    for (id, json, played_at) in rows {
        if let Ok(trk) = serde_json::from_str::<SourceTrack>(&json) {
            if recents.len() < 16 {
                recents.push(trk.clone());
            }
            history_tracks.push(trk.clone());
            ui_items.push(HistoryUiItem {
                id: id as i32,
                track_key: SharedString::from(&trk.track_key),
                title: SharedString::from(&trk.title),
                artist: SharedString::from(&trk.artist),
                artist_id: SharedString::from(trk.artist_id.as_deref().unwrap_or("")),
                album: SharedString::from(&trk.album),
                duration_text: SharedString::from(format_duration_opt(trk.duration_secs)),
                date_group: SharedString::from(format_date_group(played_at)),
                artwork: slint::Image::default(),
                has_artwork: false,
            });
        }
    }
    if let Some(new_model) = replace_vec_model(&window.get_history_items(), ui_items) {
        window.set_history_items(new_model);
    }
    spawn_history_artwork_loads(
        &history_tracks,
        controller.artwork_pipeline.clone(),
        &controller.runtime,
        window.as_weak(),
    );
    if !recents.is_empty() {
        window.set_home_recents(source_tracks_to_ui(&recents));
        spawn_recents_artwork_loads(
            &recents,
            controller.artwork_pipeline.clone(),
            &controller.runtime,
            window.as_weak(),
        );
    }
}

fn format_total_duration_summary(total_secs: u64) -> String {
    if total_secs == 0 {
        return "0 mnt".to_string();
    }
    let mins = total_secs / 60;
    if mins >= 60 {
        format!("{} jam {} mnt", mins / 60, mins % 60)
    } else {
        format!("{} mnt", mins.max(1))
    }
}

fn sync_playlist_detail_to_ui(window: &MainWindow, controller: &AppController, playlist_id: i32) {
    sync_playlist_detail_filtered(window, controller, playlist_id, "", "recent");
}

fn sync_playlist_detail_filtered(
    window: &MainWindow,
    controller: &AppController,
    playlist_id: i32,
    query: &str,
    sort_mode: &str,
) {
    window.set_selected_playlist_id(playlist_id);
    if playlist_id == 0 {
        window.set_selected_playlist_tracks(ModelRc::new(VecModel::from(
            Vec::<PlaylistTrackUiItem>::new(),
        )));
        window.set_selected_playlist_duration(SharedString::from("0 mnt"));
        return;
    }
    let q_lower = query.trim().to_ascii_lowercase();
    let liked_keys: std::collections::HashSet<String> = controller
        .db
        .list_liked_tracks()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(json, _)| {
            serde_json::from_str::<SourceTrack>(&json)
                .ok()
                .map(|t| t.track_key)
        })
        .collect();

    if playlist_id == -1 {
        let rows = controller.db.list_liked_tracks().unwrap_or_default();
        let mut entries: Vec<(i32, SourceTrack, String)> = Vec::new();
        let mut total_secs = 0_u64;
        for (idx, (json, liked_at)) in rows.into_iter().enumerate() {
            if let Ok(trk) = serde_json::from_str::<SourceTrack>(&json) {
                total_secs = total_secs.saturating_add(u64::from(trk.duration_secs.unwrap_or(0)));
                if q_lower.is_empty()
                    || trk.title.to_ascii_lowercase().contains(&q_lower)
                    || trk.artist.to_ascii_lowercase().contains(&q_lower)
                    || trk.album.to_ascii_lowercase().contains(&q_lower)
                {
                    entries.push((idx as i32, trk, format_date_group(liked_at)));
                }
            }
        }
        match sort_mode {
            "title" => entries.sort_by_key(|a| a.1.title.to_lowercase()),
            "artist" => entries.sort_by_key(|a| a.1.artist.to_lowercase()),
            _ => {}
        }
        let mut raw_tracks = Vec::with_capacity(entries.len());
        let items: Vec<PlaylistTrackUiItem> = entries
            .into_iter()
            .map(|(pos, trk, added_text)| {
                raw_tracks.push(trk.clone());
                PlaylistTrackUiItem {
                    position: pos,
                    track_key: SharedString::from(&trk.track_key),
                    title: SharedString::from(&trk.title),
                    artist: SharedString::from(&trk.artist),
                    artist_id: SharedString::from(trk.artist_id.as_deref().unwrap_or("")),
                    album: SharedString::from(&trk.album),
                    duration_text: SharedString::from(format_duration_opt(trk.duration_secs)),
                    added_text: SharedString::from(added_text),
                    is_liked: true,
                    download_status: SharedString::from(
                        controller
                            .downloads
                            .status_for_track(&trk.track_key, &trk.track_id)
                            .0,
                    ),
                    download_progress: controller
                        .downloads
                        .status_for_track(&trk.track_key, &trk.track_id)
                        .1,
                    artwork: slint::Image::default(),
                    has_artwork: false,
                }
            })
            .collect();
        window.set_selected_playlist_name(SharedString::from("Lagu yang Disukai"));
        window.set_selected_playlist_desc(SharedString::from(
            "Daftar lagu yang disukai secara lokal",
        ));
        window.set_selected_playlist_duration(SharedString::from(format_total_duration_summary(
            total_secs,
        )));
        window.set_selected_playlist_is_system(true);
        window.set_selected_playlist_tracks(ModelRc::new(VecModel::from(items)));
        spawn_playlist_detail_artwork_loads(
            &raw_tracks,
            controller.artwork_pipeline.clone(),
            &controller.runtime,
            window.as_weak(),
        );
        return;
    }
    let playlists = controller.db.list_user_playlists().unwrap_or_default();
    if let Some((_, name, desc, _)) = playlists
        .into_iter()
        .find(|(id, _, _, _)| *id == i64::from(playlist_id))
    {
        window.set_selected_playlist_name(SharedString::from(name));
        window.set_selected_playlist_desc(SharedString::from(desc));
        window.set_selected_playlist_is_system(false);
    }
    let rows = controller
        .db
        .get_user_playlist_tracks(i64::from(playlist_id))
        .unwrap_or_default();
    let mut entries: Vec<(i32, SourceTrack)> = Vec::new();
    let mut total_secs = 0_u64;
    for (pos, json) in rows {
        if let Ok(trk) = serde_json::from_str::<SourceTrack>(&json) {
            total_secs = total_secs.saturating_add(u64::from(trk.duration_secs.unwrap_or(0)));
            if q_lower.is_empty()
                || trk.title.to_ascii_lowercase().contains(&q_lower)
                || trk.artist.to_ascii_lowercase().contains(&q_lower)
                || trk.album.to_ascii_lowercase().contains(&q_lower)
            {
                entries.push((pos as i32, trk));
            }
        }
    }
    match sort_mode {
        "title" => entries.sort_by_key(|a| a.1.title.to_lowercase()),
        "artist" => entries.sort_by_key(|a| a.1.artist.to_lowercase()),
        _ => {}
    }
    let mut raw_tracks = Vec::with_capacity(entries.len());
    let items: Vec<PlaylistTrackUiItem> = entries
        .into_iter()
        .map(|(pos, trk)| {
            let liked = liked_keys.contains(&trk.track_key);
            raw_tracks.push(trk.clone());
            PlaylistTrackUiItem {
                position: pos,
                track_key: SharedString::from(&trk.track_key),
                title: SharedString::from(&trk.title),
                artist: SharedString::from(&trk.artist),
                artist_id: SharedString::from(trk.artist_id.as_deref().unwrap_or("")),
                album: SharedString::from(&trk.album),
                duration_text: SharedString::from(format_duration_opt(trk.duration_secs)),
                added_text: SharedString::from("Koleksi"),
                is_liked: liked,
                download_status: SharedString::from(
                    controller
                        .downloads
                        .status_for_track(&trk.track_key, &trk.track_id)
                        .0,
                ),
                download_progress: controller
                    .downloads
                    .status_for_track(&trk.track_key, &trk.track_id)
                    .1,
                artwork: slint::Image::default(),
                has_artwork: false,
            }
        })
        .collect();
    window.set_selected_playlist_duration(SharedString::from(format_total_duration_summary(
        total_secs,
    )));
    window.set_selected_playlist_tracks(ModelRc::new(VecModel::from(items)));
    spawn_playlist_detail_artwork_loads(
        &raw_tracks,
        controller.artwork_pipeline.clone(),
        &controller.runtime,
        window.as_weak(),
    );
}

fn sync_user_playlists_to_ui(window: &MainWindow, controller: &AppController) {
    let liked_rows = controller.db.list_liked_tracks().unwrap_or_default();
    let mut cover_targets: Vec<(usize, Vec<SourceTrack>)> = Vec::new();
    let liked_tracks: Vec<SourceTrack> = liked_rows
        .iter()
        .take(4)
        .filter_map(|(json, _)| serde_json::from_str::<SourceTrack>(json).ok())
        .collect();
    cover_targets.push((0, liked_tracks));
    let mut playlists_ui = Vec::new();
    playlists_ui.push(UserPlaylistUiItem {
        id: -1,
        name: SharedString::from("Lagu yang Disukai"),
        description: SharedString::from("Lagu yang disukai secara lokal"),
        track_count: liked_rows.len() as i32,
        is_system: true,
        cover0: slint::Image::default(),
        has_cover0: false,
        cover1: slint::Image::default(),
        has_cover1: false,
        cover2: slint::Image::default(),
        has_cover2: false,
        cover3: slint::Image::default(),
        has_cover3: false,
    });
    for (id, name, desc, count) in controller.db.list_user_playlists().unwrap_or_default() {
        let pl_tracks: Vec<SourceTrack> = controller
            .db
            .get_user_playlist_tracks(id)
            .unwrap_or_default()
            .into_iter()
            .take(4)
            .filter_map(|(_, json)| serde_json::from_str::<SourceTrack>(&json).ok())
            .collect();
        let pl_idx = playlists_ui.len();
        cover_targets.push((pl_idx, pl_tracks));
        playlists_ui.push(UserPlaylistUiItem {
            id: id as i32,
            name: SharedString::from(name),
            description: SharedString::from(desc),
            track_count: count as i32,
            is_system: false,
            cover0: slint::Image::default(),
            has_cover0: false,
            cover1: slint::Image::default(),
            has_cover1: false,
            cover2: slint::Image::default(),
            has_cover2: false,
            cover3: slint::Image::default(),
            has_cover3: false,
        });
    }
    window.set_user_playlists(ModelRc::new(VecModel::from(playlists_ui)));
    spawn_user_playlists_cover_loads(
        cover_targets,
        controller.artwork_pipeline.clone(),
        &controller.runtime,
        window.as_weak(),
    );
    let cur_pid = window.get_selected_playlist_id();
    if cur_pid != 0 {
        sync_playlist_detail_to_ui(window, controller, cur_pid);
    }
}

fn find_track_by_key(controller: &AppController, key: &str) -> Option<SourceTrack> {
    if let Some(trk) = controller.playback_ctrl.snapshot().current_track
        && (trk.track_key == key || trk.track_id == key)
    {
        return Some(trk);
    }
    if let Some(trk) = controller
        .sources
        .current_results
        .iter()
        .find(|t| t.track_key == key || t.track_id == key)
    {
        return Some(trk.clone());
    }
    if let Some(trk) = controller
        .autoplay_queue
        .iter()
        .find(|t| t.track_key == key || t.track_id == key)
    {
        return Some(trk.clone());
    }
    if let Some(trk) = controller
        .search_played_tracks
        .iter()
        .find(|t| t.track_key == key || t.track_id == key)
    {
        return Some(trk.clone());
    }
    for (_, json, _) in controller.db.list_play_history(200).unwrap_or_default() {
        if let Ok(trk) = serde_json::from_str::<SourceTrack>(&json)
            && (trk.track_key == key || trk.track_id == key)
        {
            return Some(trk);
        }
    }
    for (json, _) in controller.db.list_liked_tracks().unwrap_or_default() {
        if let Ok(trk) = serde_json::from_str::<SourceTrack>(&json)
            && (trk.track_key == key || trk.track_id == key)
        {
            return Some(trk);
        }
    }
    None
}

fn spawn_account_profile_fetch(ctrl: Arc<Mutex<AppController>>, weak: slint::Weak<MainWindow>) {
    let (rt, proxy_router, yt_auth) = {
        let st = ctrl.lock().unwrap();
        if st.sources.yt_account.is_none() {
            return;
        }
        (
            st.runtime.clone(),
            Arc::clone(&st.sources.proxy_router),
            Arc::clone(&st.sources.yt_auth),
        )
    };
    rt.spawn(async move {
        let client = bitchord_streaming::youtube::InnertubeClient::new(proxy_router, yt_auth);
        let Ok((name, email, avatar_url)) =
            client.fetch_account_menu(CancellationToken::new()).await
        else {
            return;
        };
        let updated = {
            let mut st = ctrl.lock().unwrap();
            if let Some(ref mut acct) = st.sources.yt_account {
                if name.is_some() {
                    acct.channel_name = name;
                }
                if email.is_some() {
                    acct.account_email = email;
                }
                if avatar_url.is_some() {
                    acct.avatar_url = avatar_url;
                }
                let acct_clone = acct.clone();
                let _ = st.sources.yt_session_store.save(&acct_clone);
                true
            } else {
                false
            }
        };
        if updated {
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(win) = weak.upgrade() {
                    let st = ctrl.lock().unwrap();
                    sync_sources_to_ui(&win, &st);
                }
            });
        }
    });
}

fn is_windows_on_battery() -> bool {
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        #[derive(Default)]
        struct SystemPowerStatus {
            ac_line_status: u8,
            battery_flag: u8,
            battery_life_percent: u8,
            system_status_flag: u8,
            battery_life_time: u32,
            battery_full_life_time: u32,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetSystemPowerStatus(lp_system_power_status: *mut SystemPowerStatus) -> i32;
        }
        let mut status = SystemPowerStatus::default();
        if unsafe { GetSystemPowerStatus(&mut status) } != 0 {
            // ACLineStatus == 0 means Offline (running on battery)
            return status.ac_line_status == 0;
        }
    }
    false
}

fn sync_performance_settings_to_ui(window: &MainWindow, controller: &AppController) {
    let battery_saver =
        controller.settings.performance.auto_power_saver_on_battery && is_windows_on_battery();
    let light_mode = controller.settings.performance.light_mode;
    let effective_power_saver =
        controller.settings.performance.power_saver_mode || battery_saver || light_mode;
    let effective_reduced = controller.settings.performance.reduced_motion || effective_power_saver;
    window.set_power_saver_mode(effective_power_saver);
    window.set_reduced_motion_enabled(controller.settings.performance.reduced_motion);
    window.set_auto_power_saver_on_battery(
        controller.settings.performance.auto_power_saver_on_battery,
    );
    window.set_light_mode(light_mode);
    window.set_prefer_integrated_gpu(controller.settings.performance.prefer_integrated_gpu);
    window.set_audio_priority(SharedString::from(
        controller.settings.performance.audio_priority.clone(),
    ));
    window.set_renderer_backend(SharedString::from(
        match controller.settings.performance.renderer_backend.as_str() {
            "femtovg" => "FemtoVG (GPU)",
            "skia" => "Skia",
            "software" => "Software (CPU)",
            _ => "Auto",
        },
    ));
    window.set_close_main_on_mini(controller.settings.performance.close_main_on_mini);
    window.set_start_in_background(controller.settings.performance.start_in_background);
    window.set_close_action(SharedString::from(
        controller.settings.performance.close_action.clone(),
    ));
    window.set_tray_notifications(controller.settings.performance.tray_notifications);
    window.set_hotkeys_enabled(controller.settings.performance.hotkeys_enabled);
    let tokens = window.global::<ThemeTokens>();
    tokens.set_power_saver_mode(effective_power_saver);
    tokens.set_reduced_motion(effective_reduced);
    tokens.set_style(if controller.settings.ui.ui_style == "clean" {
        bitchord_ui::UiStyle::Clean
    } else {
        bitchord_ui::UiStyle::Glass
    });
    tokens.set_clean_theme_mode(SharedString::from(
        controller.settings.ui.clean_theme_mode.clone(),
    ));
    tokens.set_clean_accent_id(SharedString::from(
        controller.settings.ui.clean_accent.clone(),
    ));
    tokens.set_clean_density(SharedString::from(
        controller.settings.ui.clean_density.clone(),
    ));
    tokens.set_clean_font_scale(SharedString::from(
        controller.settings.ui.clean_font_scale.clone(),
    ));
    #[cfg(windows)]
    tokens.set_system_is_dark(perf_win::is_windows_system_dark());
    UI_MOTION.with(|m| {
        m.borrow_mut().reduced_motion = effective_reduced;
    });
}

fn trigger_style_crossfade(win: &MainWindow) {
    win.set_style_fade(0.75);
    let weak = win.as_weak();
    slint::Timer::single_shot(Duration::from_millis(20), move || {
        if let Some(w) = weak.upgrade() {
            w.set_style_fade(1.0);
        }
    });
}

fn apply_initial_state(window: &MainWindow, controller: &AppController) {
    window
        .global::<ThemeTokens>()
        .set_is_dark(controller.is_dark());
    sync_performance_settings_to_ui(window, controller);
    window.set_active_panel(SharedString::from(side_panel_to_str(
        controller.settings.ui.active_panel,
    )));
    window.set_volume(controller.settings.audio.volume);
    window.set_muted(controller.settings.audio.muted);
    window.set_bit_perfect_exclusive(controller.settings.audio.bit_perfect_exclusive);
    window.set_autoplay_enabled(controller.settings.audio.autoplay_enabled);
    window.set_home_time_greeting(SharedString::from(current_local_greeting()));
    sync_lyrics_settings_to_ui(window, &controller.settings.lyrics);

    let snapshot = controller.playback.snapshot();
    window.set_track_title(SharedString::from(snapshot.title));
    window.set_track_subtitle(SharedString::from(snapshot.subtitle));
    window.set_playback_status(SharedString::from(snapshot.status_label));
    window.set_is_playing(snapshot.is_playing);
    window.set_progress(snapshot.progress);

    if let Some(path) = &controller.settings_path {
        window.set_settings_path(SharedString::from(path.display().to_string()));
    }
    sync_navigation_to_ui(window, &controller.history);
    sync_sources_to_ui(window, controller);
    let mem_diag = controller.collect_memory_diagnostics(0, 0);
    window.set_memory_diagnostics_text(SharedString::from(mem_diag.format_ui_summary()));
    sync_search_history_to_ui(window, controller);
    sync_discord_settings_to_ui(window, controller);
    sync_playback_to_ui(window, controller);
    sync_audio_devices_to_ui(window, controller);
    sync_eq_to_ui(window, controller);
    sync_downloads_to_ui(window, controller);
    sync_update_settings_to_ui(window, controller);
}

fn split_artist_parts(artist: &str) -> ModelRc<SharedString> {
    let mut parts: Vec<SharedString> = Vec::new();
    let normalized = artist
        .replace(" feat. ", ", ")
        .replace(" ft. ", ", ")
        .replace(" Feat. ", ", ")
        .replace(" Ft. ", ", ")
        .replace(" & ", ", ");
    for seg in normalized.split(',') {
        let trimmed = seg.trim();
        if !trimmed.is_empty()
            && !parts
                .iter()
                .any(|p| p.as_str().eq_ignore_ascii_case(trimmed))
        {
            parts.push(SharedString::from(trimmed));
        }
    }
    ModelRc::new(VecModel::from(parts))
}

fn format_bytes_human(bytes: u64) -> String {
    if bytes == 0 {
        return String::new();
    }
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn sync_downloads_to_ui(window: &MainWindow, controller: &AppController) {
    let dir_str = controller
        .settings
        .effective_download_dir()
        .to_string_lossy()
        .into_owned();
    window.set_download_dir(SharedString::from(dir_str));
    window.set_prefer_offline_playback(controller.settings.downloads.prefer_offline_playback);

    let items = controller.downloads.snapshot();
    let ui_items: Vec<DownloadUiItem> = items
        .iter()
        .map(|d| DownloadUiItem {
            track_key: SharedString::from(&d.track_key),
            track_id: SharedString::from(&d.track_id),
            title: SharedString::from(&d.title),
            artist: SharedString::from(&d.artist),
            artist_id: SharedString::from(d.track.artist_id.as_deref().unwrap_or("")),
            album: SharedString::from(&d.album),
            duration_text: SharedString::from(
                d.duration_secs.map(format_mm_ss).unwrap_or_default(),
            ),
            artwork: slint::Image::default(),
            has_artwork: false,
            status: SharedString::from(d.status.as_str()),
            progress: d.progress,
            format_label: SharedString::from(
                d.codec
                    .clone()
                    .unwrap_or_else(|| d.format_ext.to_ascii_uppercase()),
            ),
            size_text: SharedString::from(format_bytes_human(d.downloaded_bytes)),
            error_message: SharedString::from(d.error.as_deref().unwrap_or("")),
        })
        .collect();
    if let Some(new_model) = replace_vec_model(&window.get_download_items(), ui_items) {
        window.set_download_items(new_model);
    }

    if let Some(cur) = controller
        .playback_ctrl
        .queue()
        .lock()
        .ok()
        .and_then(|q| q.current().cloned())
    {
        let (st, _) = controller
            .downloads
            .status_for_track(&cur.track_key, &cur.track_id);
        window.set_current_track_download_status(SharedString::from(st));
    } else {
        window.set_current_track_download_status(SharedString::from("none"));
    }

    let weak_art = window.as_weak();
    let pipeline = controller.artwork_pipeline.clone();
    for (idx, d) in items.iter().enumerate() {
        let Some(url) = d.artwork_url.clone() else {
            continue;
        };
        let key = d.track_key.clone();
        let w = weak_art.clone();
        let p = pipeline.clone();
        let rt_handle = controller.runtime.handle().clone();
        rt_handle.spawn(async move {
            if let Ok(art) = p
                .fetch_and_decode_sized(&url, 96, CancellationToken::new())
                .await
            {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = w.upgrade() {
                        let model = win.get_download_items();
                        if let Some(mut row) = model.row_data(idx)
                            && row.track_key.as_str() == key
                        {
                            row.artwork = art.to_slint_image();
                            row.has_artwork = true;
                            model.set_row_data(idx, row);
                        }
                    }
                });
            }
        });
    }
}

fn find_track_by_key_anywhere(controller: &AppController, track_key: &str) -> Option<SourceTrack> {
    if let Ok(q) = controller.playback_ctrl.queue().lock()
        && let Some(t) = q.items().iter().find(|t| t.track_key == track_key)
    {
        return Some(t.clone());
    }
    if let Some(t) = controller.sources.home_tracks.get(track_key) {
        return Some(t.clone());
    }
    for list in [
        &controller.sources.current_results,
        &controller.current_artist_page_tracks,
        &controller.current_collection_tracks,
        &controller.search_played_tracks,
        &controller.autoplay_queue,
    ] {
        if let Some(t) = list.iter().find(|t| t.track_key == track_key) {
            return Some(t.clone());
        }
    }
    if let Ok(entries) = controller.db.list_play_history(200) {
        for (_, json, _) in entries {
            if let Ok(trk) = serde_json::from_str::<SourceTrack>(&json)
                && trk.track_key == track_key
            {
                return Some(trk);
            }
        }
    }
    None
}

fn browse_item_to_card_ui(
    item: &bitchord_streaming::youtube::InnertubeBrowseItem,
) -> SearchResultItem {
    let kind_str = match item.kind {
        bitchord_streaming::youtube::BrowseItemKind::Album => "album",
        bitchord_streaming::youtube::BrowseItemKind::Playlist => "playlist",
        bitchord_streaming::youtube::BrowseItemKind::Artist => "artist",
        bitchord_streaming::youtube::BrowseItemKind::Other => "playlist",
    };
    SearchResultItem {
        track_key: SharedString::from(format!("browse:{}", item.browse_id)),
        track_id: SharedString::from(&item.browse_id),
        title: SharedString::from(&item.title),
        artist: SharedString::from(&item.subtitle),
        artist_id: SharedString::from(if kind_str == "artist" {
            item.browse_id.as_str()
        } else {
            ""
        }),
        album: SharedString::default(),
        duration_text: SharedString::default(),
        source_id: SharedString::from("youtube-music"),
        source_label: SharedString::from("YouTube Music"),
        provider: SharedString::from("YouTube Music"),
        advertised_quality: SharedString::default(),
        download_status: SharedString::from("none"),
        download_progress: 0.0,
        browse_id: SharedString::from(&item.browse_id),
        item_kind: SharedString::from(kind_str),
        artwork: slint::Image::default(),
        has_artwork: false,
    }
}

fn build_artist_ui_from_page(
    page: &bitchord_streaming::youtube::InnertubeArtistPage,
    fallback_name: &str,
    browse_id: &str,
    is_followed: bool,
) -> (ArtistPageUiModel, Vec<SourceTrack>) {
    let artist_name = page
        .artist
        .as_ref()
        .map(|a| a.name.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| fallback_name.to_string());
    let subscribers = page
        .artist
        .as_ref()
        .and_then(|a| a.subscriber_count.clone())
        .unwrap_or_default();

    let mut collected_tracks = Vec::new();
    let top_sources: Vec<SourceTrack> = page
        .top_songs
        .iter()
        .cloned()
        .map(|mut t| {
            if t.artist_id.is_none() && !browse_id.is_empty() {
                t.artist_id = Some(browse_id.to_string());
            }
            let st = innertube_track_to_source(t, "");
            collected_tracks.push(st.clone());
            st
        })
        .collect();
    let top_ui = source_tracks_to_ui(&top_sources);

    let mut shelves_ui = Vec::new();
    for shelf in &page.shelves {
        if shelf.tracks.is_empty() && shelf.items.is_empty() {
            continue;
        }
        let mut cards: Vec<SearchResultItem> = Vec::new();
        if !shelf.items.is_empty() {
            for item in &shelf.items {
                cards.push(browse_item_to_card_ui(item));
            }
        } else {
            let s_tracks: Vec<SourceTrack> = shelf
                .tracks
                .iter()
                .cloned()
                .map(|t| {
                    let st = innertube_track_to_source(t, "");
                    collected_tracks.push(st.clone());
                    st
                })
                .collect();
            let ui_m = source_tracks_to_ui(&s_tracks);
            for i in 0..ui_m.row_count() {
                if let Some(row) = ui_m.row_data(i) {
                    cards.push(row);
                }
            }
        }
        if !cards.is_empty() {
            shelves_ui.push(ArtistShelfUiItem {
                title: SharedString::from(&shelf.title),
                items: ModelRc::new(VecModel::from(cards)),
            });
        }
    }

    (
        ArtistPageUiModel {
            browse_id: SharedString::from(browse_id),
            name: SharedString::from(artist_name),
            subscribers: SharedString::from(subscribers),
            about: SharedString::default(),
            hero_artwork: slint::Image::default(),
            has_hero_artwork: false,
            is_local: false,
            is_followed,
            loading: false,
            error: SharedString::default(),
            top_songs: top_ui,
            shelves: ModelRc::new(VecModel::from(shelves_ui)),
        },
        collected_tracks,
    )
}

fn spawn_open_artist_page(
    artist_name: String,
    artist_id: String,
    ctrl_arc: Arc<Mutex<AppController>>,
    weak_ui: slint::Weak<MainWindow>,
) {
    let clean_name = artist_name.trim().to_string();
    if clean_name.is_empty() && artist_id.trim().is_empty() {
        return;
    }

    let (yt_client, cached_page, resolved_id, is_followed, local_matches, rt, art_pipeline) = {
        let mut st = ctrl_arc.lock().unwrap();
        let effective_id = if !artist_id.trim().is_empty() {
            artist_id.trim().to_string()
        } else {
            st.artist_id_index
                .get(&clean_name.to_ascii_lowercase())
                .cloned()
                .unwrap_or_default()
        };
        if !effective_id.is_empty() && !clean_name.is_empty() {
            st.artist_id_index
                .insert(clean_name.to_ascii_lowercase(), effective_id.clone());
        }
        st.history.push(NavRoute::Artist);
        if let Some(win) = weak_ui.upgrade() {
            win.set_search_query(SharedString::default());
            sync_navigation_to_ui(&win, &st.history);
            win.set_artist_page(ArtistPageUiModel {
                browse_id: SharedString::from(&effective_id),
                name: SharedString::from(&clean_name),
                loading: true,
                ..Default::default()
            });
        }
        let cached = if !effective_id.is_empty() {
            st.artist_cache.get(&effective_id).and_then(|(ts, page)| {
                if ts.elapsed() < Duration::from_secs(15 * 60) {
                    Some(page.clone())
                } else {
                    None
                }
            })
        } else {
            None
        };
        let local_tracks: Vec<SourceTrack> = st
            .db
            .query_tracks(&clean_name, bitchord_storage::TrackSort::TitleAsc, 100, 0)
            .unwrap_or_default()
            .into_iter()
            .filter(|t| {
                t.artist
                    .to_ascii_lowercase()
                    .contains(&clean_name.to_ascii_lowercase())
            })
            .map(|t| stored_track_to_source(&t))
            .collect();
        let followed = st
            .followed_artists
            .contains(&clean_name.to_ascii_lowercase());
        let yt_client = Some(Arc::new(bitchord_streaming::youtube::InnertubeClient::new(
            Arc::clone(&st.sources.proxy_router),
            Arc::clone(&st.sources.yt_auth),
        )));
        (
            yt_client,
            cached,
            effective_id,
            followed,
            local_tracks,
            Arc::clone(&st.runtime),
            st.artwork_pipeline.clone(),
        )
    };

    if let Some(page) = cached_page {
        let (model, tracks) =
            build_artist_ui_from_page(&page, &clean_name, &resolved_id, is_followed);
        if let Ok(mut st) = ctrl_arc.lock() {
            st.current_artist_page_tracks = tracks;
        }
        if let Some(win) = weak_ui.upgrade() {
            win.set_artist_page(model);
        }
        spawn_artist_page_artworks(page, art_pipeline, &rt, weak_ui);
        return;
    }

    Arc::clone(&rt).spawn(async move {
        let cancel = CancellationToken::new();
        let mut target_id: String = resolved_id;
        if target_id.is_empty()
            && let Some(ref yt) = yt_client
            && !clean_name.is_empty()
            && let Ok(search_page) = yt.search(&clean_name, None, cancel.clone()).await
            && let Some(found) = search_page
                .items
                .iter()
                .find(|it| {
                    it.kind == bitchord_streaming::youtube::BrowseItemKind::Artist
                        && it.title.eq_ignore_ascii_case(&clean_name)
                })
                .or_else(|| {
                    search_page
                        .items
                        .iter()
                        .find(|it| it.kind == bitchord_streaming::youtube::BrowseItemKind::Artist)
                })
        {
            target_id = found.browse_id.clone();
        }

        if target_id.is_empty() {
            if !local_matches.is_empty() {
                let c_arc = Arc::clone(&ctrl_arc);
                let w = weak_ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let ui_tracks = source_tracks_to_ui(&local_matches);
                    if let Ok(mut st) = c_arc.lock() {
                        st.current_artist_page_tracks = local_matches;
                    }
                    if let Some(win) = w.upgrade() {
                        win.set_artist_page(ArtistPageUiModel {
                            name: SharedString::from(clean_name),
                            is_local: true,
                            is_followed,
                            top_songs: ui_tracks,
                            ..Default::default()
                        });
                    }
                });
                return;
            }
            let w = weak_ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(win) = w.upgrade() {
                    win.set_artist_page(ArtistPageUiModel {
                        name: SharedString::from(clean_name),
                        loading: false,
                        error: SharedString::from(
                            "Artis tidak ditemukan di YouTube Music maupun pustaka lokal.",
                        ),
                        ..Default::default()
                    });
                }
            });
            return;
        }

        let Some(yt) = yt_client else {
            return;
        };
        match yt.browse_artist(&target_id, cancel).await {
            Ok(page) => {
                let c_arc = Arc::clone(&ctrl_arc);
                let tid = target_id.clone();
                let cname = clean_name.clone();
                let p_clone = page.clone();
                let w = weak_ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let (model, tracks) =
                        build_artist_ui_from_page(&p_clone, &cname, &tid, is_followed);
                    if let Ok(mut st) = c_arc.lock() {
                        st.artist_id_index
                            .insert(cname.to_ascii_lowercase(), tid.clone());
                        st.artist_cache.insert(tid, (Instant::now(), p_clone));
                        st.current_artist_page_tracks = tracks;
                    }
                    if let Some(win) = w.upgrade() {
                        win.set_artist_page(model);
                    }
                });
                spawn_artist_page_artworks(page, art_pipeline, &rt, weak_ui);
            }
            Err(err) => {
                let w = weak_ui.clone();
                let err_msg = format!("Tidak dapat memuat profil artis: {err}");
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = w.upgrade() {
                        win.set_artist_page(ArtistPageUiModel {
                            browse_id: SharedString::from(target_id),
                            name: SharedString::from(clean_name),
                            loading: false,
                            error: SharedString::from(err_msg),
                            ..Default::default()
                        });
                    }
                });
            }
        }
    });
}

fn spawn_artist_page_artworks(
    page: bitchord_streaming::youtube::InnertubeArtistPage,
    pipeline: ArtworkPipeline,
    rt: &Runtime,
    weak_ui: slint::Weak<MainWindow>,
) {
    if let Some(hero_url) = page.artist.as_ref().and_then(|a| a.thumbnail_url.clone()) {
        let p = pipeline.clone();
        let w = weak_ui.clone();
        rt.spawn(async move {
            if let Ok(art) = p
                .fetch_and_decode_sized(&hero_url, 512, CancellationToken::new())
                .await
            {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = w.upgrade() {
                        let mut model = win.get_artist_page();
                        model.hero_artwork = art.to_slint_image();
                        model.has_hero_artwork = true;
                        win.set_artist_page(model);
                    }
                });
            }
        });
    }
    for (idx, trk) in page.top_songs.iter().enumerate() {
        let Some(url) = trk.thumbnail_url.clone() else {
            continue;
        };
        let p = pipeline.clone();
        let w = weak_ui.clone();
        rt.spawn(async move {
            if let Ok(art) = p
                .fetch_and_decode_sized(&url, 96, CancellationToken::new())
                .await
            {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = w.upgrade() {
                        let model = win.get_artist_page();
                        if let Some(mut row) = model.top_songs.row_data(idx) {
                            row.artwork = art.to_slint_image();
                            row.has_artwork = true;
                            model.top_songs.set_row_data(idx, row);
                        }
                    }
                });
            }
        });
    }
    for (sh_idx, shelf) in page.shelves.iter().enumerate() {
        let urls: Vec<Option<String>> = if !shelf.items.is_empty() {
            shelf
                .items
                .iter()
                .map(|i| i.thumbnail_url.clone())
                .collect()
        } else {
            shelf
                .tracks
                .iter()
                .map(|t| t.thumbnail_url.clone())
                .collect()
        };
        for (c_idx, url_opt) in urls.into_iter().enumerate() {
            let Some(url) = url_opt else {
                continue;
            };
            let p = pipeline.clone();
            let w = weak_ui.clone();
            rt.spawn(async move {
                if let Ok(art) = p
                    .fetch_and_decode_sized(&url, 240, CancellationToken::new())
                    .await
                {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = w.upgrade() {
                            let model = win.get_artist_page();
                            if let Some(shelf_row) = model.shelves.row_data(sh_idx)
                                && let Some(mut card) = shelf_row.items.row_data(c_idx)
                            {
                                card.artwork = art.to_slint_image();
                                card.has_artwork = true;
                                shelf_row.items.set_row_data(c_idx, card);
                            }
                        }
                    });
                }
            });
        }
    }
}

fn spawn_open_collection_page(
    browse_id: String,
    title: String,
    kind: String,
    ctrl_arc: Arc<Mutex<AppController>>,
    weak_ui: slint::Weak<MainWindow>,
) {
    if browse_id.trim().is_empty() {
        return;
    }
    let (yt_client, cached, rt, art_pipeline) = {
        let mut st = ctrl_arc.lock().unwrap();
        st.history.push(NavRoute::Collection);
        if let Some(win) = weak_ui.upgrade() {
            win.set_search_query(SharedString::default());
            sync_navigation_to_ui(&win, &st.history);
            win.set_collection_page(CollectionPageUiModel {
                browse_id: SharedString::from(&browse_id),
                kind: SharedString::from(&kind),
                title: SharedString::from(&title),
                loading: true,
                ..Default::default()
            });
        }
        let cached = st.collection_cache.get(&browse_id).and_then(|(ts, p)| {
            if ts.elapsed() < Duration::from_secs(15 * 60) {
                Some(p.clone())
            } else {
                None
            }
        });
        let yt_client = Some(Arc::new(bitchord_streaming::youtube::InnertubeClient::new(
            Arc::clone(&st.sources.proxy_router),
            Arc::clone(&st.sources.yt_auth),
        )));
        (
            yt_client,
            cached,
            Arc::clone(&st.runtime),
            st.artwork_pipeline.clone(),
        )
    };

    let b_id_req = browse_id.clone();
    let k_req = kind.clone();
    let rt_spawn = Arc::clone(&rt);
    let apply_page = move |page: bitchord_streaming::youtube::InnertubePlaylistPage,
                           c_arc: Arc<Mutex<AppController>>,
                           w: slint::Weak<MainWindow>,
                           p_art: ArtworkPipeline,
                           r_time: Arc<Runtime>| {
        let page_title = page.title.clone().unwrap_or_else(|| title.clone());
        let subtitle = page.subtitle.clone().unwrap_or_default();
        let mut raw_tracks = Vec::new();
        for t in &page.tracks {
            raw_tracks.push(innertube_track_to_source(t.clone(), &page_title));
        }
        let ui_tracks = source_tracks_to_ui(&raw_tracks);
        let art_url = page.thumbnail_url.clone();
        let b_id = browse_id.clone();
        let k_str = kind.clone();
        let track_urls: Vec<Option<String>> =
            raw_tracks.iter().map(|t| t.artwork_url.clone()).collect();
        if let Ok(mut st) = c_arc.lock() {
            st.current_collection_tracks = raw_tracks;
            st.collection_cache
                .insert(b_id.clone(), (Instant::now(), page));
        }
        if let Some(win) = w.upgrade() {
            win.set_collection_page(CollectionPageUiModel {
                browse_id: SharedString::from(&b_id),
                kind: SharedString::from(&k_str),
                title: SharedString::from(&page_title),
                subtitle: SharedString::from(&subtitle),
                artist_id: SharedString::default(),
                artwork: slint::Image::default(),
                has_artwork: false,
                loading: false,
                error: SharedString::default(),
                tracks: ui_tracks,
            });
        }
        if let Some(u) = art_url {
            let p = p_art.clone();
            let w_cover = w.clone();
            r_time.spawn(async move {
                if let Ok(art) = p
                    .fetch_and_decode_sized(&u, 320, CancellationToken::new())
                    .await
                {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = w_cover.upgrade() {
                            let mut col = win.get_collection_page();
                            col.artwork = art.to_slint_image();
                            col.has_artwork = true;
                            win.set_collection_page(col);
                        }
                    });
                }
            });
        }
        for (idx, url_opt) in track_urls.into_iter().enumerate() {
            let Some(u) = url_opt else {
                continue;
            };
            let p = p_art.clone();
            let w_row = w.clone();
            r_time.spawn(async move {
                if let Ok(art) = p
                    .fetch_and_decode_sized(&u, 96, CancellationToken::new())
                    .await
                {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = w_row.upgrade() {
                            let col = win.get_collection_page();
                            if let Some(mut row) = col.tracks.row_data(idx) {
                                row.artwork = art.to_slint_image();
                                row.has_artwork = true;
                                col.tracks.set_row_data(idx, row);
                            }
                        }
                    });
                }
            });
        }
    };

    if let Some(page) = cached {
        apply_page(page, ctrl_arc, weak_ui, art_pipeline, rt);
        return;
    }

    let Some(yt) = yt_client else {
        return;
    };
    rt_spawn.spawn(async move {
        let cancel = CancellationToken::new();
        let res = if k_req == "album" {
            yt.browse_album(&b_id_req, cancel).await
        } else {
            yt.browse_playlist(&b_id_req, cancel).await
        };
        match res {
            Ok(page) => {
                let w = weak_ui.clone();
                let c = Arc::clone(&ctrl_arc);
                let p = art_pipeline.clone();
                let r = Arc::clone(&rt);
                let _ = slint::invoke_from_event_loop(move || {
                    apply_page(page, c, w, p, r);
                });
            }
            Err(err) => {
                let w = weak_ui.clone();
                let msg = format!("Gagal memuat koleksi: {err}");
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = w.upgrade() {
                        let mut col = win.get_collection_page();
                        col.loading = false;
                        col.error = SharedString::from(msg);
                        win.set_collection_page(col);
                    }
                });
            }
        }
    });
}

fn pick_download_folder_dialog(initial_dir: &str) -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        let escaped = initial_dir.replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.FolderBrowserDialog; $d.Description = 'Pilih folder penyimpanan unduhan offline RustCord'; $d.SelectedPath = '{}'; if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ Write-Output $d.SelectedPath }}",
            escaped
        );
        if let Ok(out) = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .output()
            && out.status.success()
        {
            let selected = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !selected.is_empty() {
                return Some(selected);
            }
        }
    }
    let _ = initial_dir;
    None
}

#[derive(Default)]
struct UiShellState {
    main_window: Option<MainWindow>,
    main_lyric_timer: Option<slint::Timer>,
    main_playback_timer: Option<slint::Timer>,
    mini_window: Option<MiniPlayerWindow>,
    mini_timer: Option<slint::Timer>,
    bg_timer: Option<slint::Timer>,
    controller: Option<Arc<Mutex<AppController>>>,
    #[cfg(windows)]
    tray: Option<tray::TrayHandle>,
    cached_lyrics_track_key: Option<String>,
    cached_lyrics_lines: Vec<LyricLineUiItem>,
    cached_lyrics_synced: bool,
    cached_lyrics_instrumental: bool,
    cached_active_lyric_idx: i32,
    last_tray_track_key: Option<String>,
    last_tray_playing: Option<bool>,
    last_tray_background_mode: bool,
}

thread_local! {
    static UI_SHELL: RefCell<UiShellState> = RefCell::new(UiShellState::default());
}

fn save_main_window_geometry(win: &MainWindow, state: &mut AppController) {
    let size = win.window().size();
    let pos = win.window().position();
    state.settings.window.maximized = win.window().is_maximized();
    if !state.settings.window.maximized {
        state.settings.window.width = (size.width as f32).max(840.0);
        state.settings.window.height = (size.height as f32).max(560.0);
        state.settings.window.x = Some(pos.x as f32);
        state.settings.window.y = Some(pos.y as f32);
    }
}

fn sync_tray_snapshot(force_balloon: bool) {
    #[cfg(windows)]
    UI_SHELL.with(|cell| {
        let mut sh = cell.borrow_mut();
        let Some(tray) = sh.tray.clone() else {
            return;
        };
        let Some(ctrl) = sh.controller.clone() else {
            return;
        };
        let (track_key, title, artist, is_playing, notify_enabled, hotkeys_enabled, is_clean_style) =
            {
                let st = ctrl.lock().unwrap();
                let snap = st.playback_ctrl.snapshot();
                let (tk, ttl, art) = match snap.current_track {
                    Some(ref t) => (Some(t.track_key.clone()), t.title.clone(), t.artist.clone()),
                    None => (None, String::new(), String::new()),
                };
                (
                    tk,
                    ttl,
                    art,
                    snap.state == PlaybackState::Playing,
                    st.settings.performance.tray_notifications,
                    st.settings.performance.hotkeys_enabled,
                    st.settings.ui.ui_style == "clean",
                )
            };
        let bg_mode = sh.main_window.is_none();
        let changed = force_balloon
            || sh.last_tray_track_key != track_key
            || sh.last_tray_playing != Some(is_playing)
            || sh.last_tray_background_mode != bg_mode;
        if !changed {
            return;
        }
        let track_changed = sh.last_tray_track_key != track_key && track_key.is_some();
        sh.last_tray_track_key = track_key;
        sh.last_tray_playing = Some(is_playing);
        sh.last_tray_background_mode = bg_mode;

        let balloon = if notify_enabled && track_changed && !title.is_empty() {
            Some((title.clone(), artist.clone()))
        } else {
            None
        };
        let tooltip = if !title.is_empty() {
            format!("RustCord — {title} · {artist}")
        } else {
            "RustCord".to_string()
        };
        let track_label = if !title.is_empty() {
            format!("{title} — {artist}")
        } else {
            "Tidak ada lagu diputar".to_string()
        };
        tray.update_state(
            tray::TrayStateSnapshot {
                tooltip,
                track_label,
                is_playing,
                background_mode: bg_mode,
                is_clean_style,
                hotkeys_enabled,
            },
            balloon,
        );
    });
}

fn destroy_main_window(reason: &str) {
    let mem_before =
        diagnostics::read_process_memory().working_set_bytes as f64 / (1024.0 * 1024.0);
    let ctrl_opt = UI_SHELL.with(|cell| {
        let mut sh = cell.borrow_mut();
        sh.main_lyric_timer = None;
        sh.main_playback_timer = None;
        if let Some(win) = sh.main_window.take() {
            if let Some(ref ctrl) = sh.controller {
                let mut state = ctrl.lock().unwrap();
                save_main_window_geometry(&win, &mut state);
                state.persist_settings();
            }
            // Cache lyrics state for MiniPlayerWindow and fast MainWindow restore
            let model = win.get_lyrics_lines();
            let mut cached = Vec::with_capacity(model.row_count());
            for i in 0..model.row_count() {
                if let Some(row) = model.row_data(i) {
                    cached.push(row);
                }
            }
            sh.cached_lyrics_lines = cached;
            sh.cached_lyrics_synced = win.get_lyrics_synced();
            sh.cached_lyrics_instrumental = win.get_lyrics_instrumental();
            sh.cached_active_lyric_idx = win.get_active_lyric_index();
            sh.cached_lyrics_track_key = sh.controller.as_ref().and_then(|ctrl| {
                ctrl.lock()
                    .unwrap()
                    .playback_ctrl
                    .snapshot()
                    .current_track
                    .map(|t| t.track_key)
            });
            let _ = win.hide();
            drop(win);
            #[cfg(windows)]
            frameless_win::clear_main_hwnd();
        }
        sh.controller.clone()
    });
    UI_MOTION.with(|m| {
        let mut g = m.borrow_mut();
        g.weak_ui = None;
        g.timer.stop();
        g.drift_timer.stop();
    });
    if let Some(ctrl) = ctrl_opt {
        let mut st = ctrl.lock().unwrap();
        st.artwork_pipeline.clear_mem_caches();
        st.artist_cache.clear();
        st.collection_cache.clear();
        st.sources.current_results.clear();
        drop(st);
    }
    diagnostics::trim_process_working_set(true);
    let mem_after = diagnostics::read_process_memory().working_set_bytes as f64 / (1024.0 * 1024.0);
    tracing::info!(
        target: "rustcord::perf",
        reason,
        working_set_before_mb = %format!("{mem_before:.1}"),
        working_set_after_mb = %format!("{mem_after:.1}"),
        "MainWindow destroyed and memory trimmed"
    );
    ensure_background_timer();
    sync_tray_snapshot(false);
}

fn ensure_background_timer() {
    UI_SHELL.with(|cell| {
        let mut sh = cell.borrow_mut();
        if sh.main_window.is_some() {
            sh.bg_timer = None;
            return;
        }
        if sh.bg_timer.is_some() {
            return;
        }
        let Some(ctrl) = sh.controller.clone() else {
            return;
        };
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(1000),
            move || {
                let maybe_next = {
                    let Ok(mut state) = ctrl.try_lock() else {
                        return;
                    };
                    let snap = state.playback_ctrl.snapshot();
                    sync_discord_presence(&state, &snap);
                    if let Some(ref trk) = snap.current_track {
                        let threshold_met = snap.state == PlaybackState::Playing
                            && (snap.position_secs >= 30.0
                                || snap
                                    .duration_secs
                                    .is_some_and(|d| d > 0.0 && snap.position_secs >= d * 0.5));
                        if threshold_met
                            && state.history_recorded_key.as_deref() != Some(&trk.track_key)
                        {
                            state.history_recorded_key = Some(trk.track_key.clone());
                            let json = serde_json::to_string(trk).unwrap_or_default();
                            let source_label = match trk.source_kind {
                                bitchord_streaming::SourceKind::YouTubeMusic => "YouTube Music",
                                bitchord_streaming::SourceKind::Addon => "Addon",
                                bitchord_streaming::SourceKind::Local => "Lokal",
                            };
                            let _ = state.db.record_play_history(
                                &trk.track_key,
                                &trk.track_id,
                                &trk.title,
                                &trk.artist,
                                &trk.album,
                                trk.duration_secs,
                                trk.artwork_url.as_deref(),
                                source_label,
                                &json,
                            );
                        }
                    }
                    if snap.state == PlaybackState::Ended && !state.auto_advancing {
                        let repeat = state.repeat_mode;
                        let shuffle = state.shuffle_enabled;
                        let ap_enabled = state.settings.audio.autoplay_enabled;
                        let pb_queue = Arc::clone(state.playback_ctrl.queue());
                        let (next_track, _need_refill) = if let Ok(mut q) = pb_queue.lock() {
                            select_next_track_with_autoplay(
                                &mut q,
                                &mut state.autoplay_queue,
                                repeat,
                                shuffle,
                                ap_enabled,
                            )
                        } else {
                            (None, false)
                        };
                        if let Some(track) = next_track {
                            state.auto_advancing = true;
                            if let Some(prev_c) = state.resolve_cancel.take() {
                                prev_c.cancel();
                            }
                            let cancel = CancellationToken::new();
                            state.resolve_cancel = Some(cancel.clone());
                            Some((
                                track,
                                Arc::clone(&state.sources.resolver),
                                Arc::clone(&state.runtime),
                                Arc::clone(&state.playback_ctrl),
                                cancel,
                            ))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                if let Some((track, resolver, rt, pb_ctrl, cancel)) = maybe_next {
                    spawn_resolve_and_play(
                        track,
                        resolver,
                        rt,
                        pb_ctrl,
                        slint::Weak::default(),
                        cancel,
                        Arc::clone(&ctrl),
                    );
                }
                sync_tray_snapshot(false);
            },
        );
        sh.bg_timer = Some(timer);
    });
}

fn dispatch_toggle_play_from_anywhere(ctrl: &Arc<Mutex<AppController>>) {
    let main_weak = UI_SHELL.with(|c| {
        c.borrow()
            .main_window
            .as_ref()
            .map(|w| w.as_weak())
            .unwrap_or_default()
    });
    if let Some(win) = main_weak.upgrade() {
        win.invoke_toggle_play();
        sync_tray_snapshot(false);
        return;
    }
    let re_resolve = {
        let mut state = ctrl.lock().unwrap();
        let pb_snap = state.playback_ctrl.snapshot();
        let needs_reload = matches!(
            pb_snap.state,
            PlaybackState::Idle | PlaybackState::Ended | PlaybackState::Error(_)
        ) || pb_snap.current_track.is_none();
        if needs_reload {
            let cur_track = state
                .playback_ctrl
                .queue()
                .lock()
                .ok()
                .and_then(|q| q.current().cloned());
            if let Some(trk) = cur_track {
                state.consecutive_resolve_failures = 0;
                if let Some(prev_c) = state.resolve_cancel.take() {
                    prev_c.cancel();
                }
                let cancel = CancellationToken::new();
                state.resolve_cancel = Some(cancel.clone());
                Some((
                    trk,
                    Arc::clone(&state.sources.resolver),
                    Arc::clone(&state.runtime),
                    Arc::clone(&state.playback_ctrl),
                    cancel,
                ))
            } else {
                state.playback.dispatch(PlaybackCommand::TogglePlayPause);
                None
            }
        } else {
            state.playback.dispatch(PlaybackCommand::TogglePlayPause);
            None
        }
    };
    if let Some((trk, resolver, rt, pb_ctrl, cancel)) = re_resolve {
        spawn_resolve_and_play(
            trk,
            resolver,
            rt,
            pb_ctrl,
            main_weak,
            cancel,
            Arc::clone(ctrl),
        );
    }
    sync_tray_snapshot(false);
}

fn dispatch_next_track_from_anywhere(ctrl: &Arc<Mutex<AppController>>) {
    let main_weak = UI_SHELL.with(|c| {
        c.borrow()
            .main_window
            .as_ref()
            .map(|w| w.as_weak())
            .unwrap_or_default()
    });
    if let Some(win) = main_weak.upgrade() {
        win.invoke_next_track();
        sync_tray_snapshot(false);
        return;
    }
    let next = {
        let mut state = ctrl.lock().unwrap();
        let repeat = state.repeat_mode;
        let shuffle = state.shuffle_enabled;
        let ap_enabled = state.settings.audio.autoplay_enabled;
        let pb_queue = Arc::clone(state.playback_ctrl.queue());
        let (next_track, _need_refill) = if let Ok(mut q) = pb_queue.lock() {
            select_next_track_with_autoplay(
                &mut q,
                &mut state.autoplay_queue,
                repeat,
                shuffle,
                ap_enabled,
            )
        } else {
            (None, false)
        };
        let Some(track) = next_track else {
            state.playback.dispatch(PlaybackCommand::NextTrack);
            return;
        };
        if let Some(prev_c) = state.resolve_cancel.take() {
            prev_c.cancel();
        }
        let cancel = CancellationToken::new();
        state.resolve_cancel = Some(cancel.clone());
        (
            track,
            Arc::clone(&state.sources.resolver),
            Arc::clone(&state.runtime),
            Arc::clone(&state.playback_ctrl),
            cancel,
        )
    };
    spawn_resolve_and_play(
        next.0,
        next.1,
        next.2,
        next.3,
        main_weak,
        next.4,
        Arc::clone(ctrl),
    );
    sync_tray_snapshot(false);
}

fn dispatch_prev_track_from_anywhere(ctrl: &Arc<Mutex<AppController>>) {
    let main_weak = UI_SHELL.with(|c| {
        c.borrow()
            .main_window
            .as_ref()
            .map(|w| w.as_weak())
            .unwrap_or_default()
    });
    if let Some(win) = main_weak.upgrade() {
        win.invoke_previous_track();
        sync_tray_snapshot(false);
        return;
    }
    let prev = {
        let mut state = ctrl.lock().unwrap();
        let pos = state.playback_ctrl.snapshot().position_secs;
        if pos > 3.0 {
            state.playback.dispatch(PlaybackCommand::PreviousTrack);
            return;
        }
        let prev_track = state
            .playback_ctrl
            .queue()
            .lock()
            .ok()
            .and_then(|mut q| q.move_previous().cloned());
        let Some(track) = prev_track else {
            state.playback.dispatch(PlaybackCommand::PreviousTrack);
            return;
        };
        if let Some(prev_c) = state.resolve_cancel.take() {
            prev_c.cancel();
        }
        let cancel = CancellationToken::new();
        state.resolve_cancel = Some(cancel.clone());
        (
            track,
            Arc::clone(&state.sources.resolver),
            Arc::clone(&state.runtime),
            Arc::clone(&state.playback_ctrl),
            cancel,
        )
    };
    spawn_resolve_and_play(
        prev.0,
        prev.1,
        prev.2,
        prev.3,
        main_weak,
        prev.4,
        Arc::clone(ctrl),
    );
    sync_tray_snapshot(false);
}

fn create_or_restore_main_window(steal_focus: bool) -> Result<(), slint::PlatformError> {
    let t0 = Instant::now();
    let existing = UI_SHELL.with(|c| c.borrow().main_window.as_ref().map(|w| w.as_weak()));
    if let Some(weak) = existing
        && let Some(win) = weak.upgrade()
    {
        if steal_focus {
            let _ = win.show();
            #[cfg(windows)]
            frameless_win::restore_and_focus_main_window();
        } else {
            #[cfg(windows)]
            if let Some(hwnd) = frameless_win::main_hwnd() {
                frameless_win::show_window_no_activate(hwnd);
            } else {
                let _ = win.show();
            }
            #[cfg(not(windows))]
            let _ = win.show();
        }
        UI_SHELL.with(|c| {
            c.borrow_mut().bg_timer = None;
        });
        sync_tray_snapshot(false);
        return Ok(());
    }

    let ctrl = UI_SHELL
        .with(|c| c.borrow().controller.clone())
        .expect("controller initialized");
    let window = MainWindow::new()?;
    let (w, h, max_flag, saved_pos) = {
        let st = ctrl.lock().unwrap();
        let w = st.settings.window.width.round().max(840.0) as u32;
        let h = st.settings.window.height.round().max(560.0) as u32;
        let max_flag = st.settings.window.maximized;
        let pos = st
            .settings
            .window
            .x
            .zip(st.settings.window.y)
            .map(|(x, y)| slint::PhysicalPosition::new(x.round() as i32, y.round() as i32));
        (w, h, max_flag, pos)
    };
    window.window().set_size(PhysicalSize::new(w, h));
    if let Some(pos) = saved_pos {
        window.window().set_position(pos);
    }
    if max_flag {
        window.window().set_maximized(true);
    }

    let restore_artwork_args = {
        let st = ctrl.lock().unwrap();
        apply_initial_state(&window, &st);
        sync_history_to_ui(&window, &st);
        sync_user_playlists_to_ui(&window, &st);
        sync_queue_to_ui(&window, &st);
        st.playback_ctrl.snapshot().current_track.map(|trk| {
            (
                trk,
                st.artwork_pipeline.clone(),
                Arc::clone(&st.runtime),
                CancellationToken::new(),
            )
        })
    };
    if let Some((trk, pipeline, rt, cancel)) = restore_artwork_args {
        spawn_track_artwork_load(
            artwork_query_for_track(&trk),
            pipeline,
            &rt,
            window.as_weak(),
            cancel,
        );
    }
    init_ui_motion(&window);
    let (lyric_timer, playback_timer) = attach_main_window(&window, Arc::clone(&ctrl));

    // Restore cached lyrics if the same track is still playing
    UI_SHELL.with(|c| {
        let sh = c.borrow();
        let cur_key = ctrl
            .lock()
            .unwrap()
            .playback_ctrl
            .snapshot()
            .current_track
            .map(|t| t.track_key);
        if cur_key.is_some()
            && cur_key == sh.cached_lyrics_track_key
            && !sh.cached_lyrics_lines.is_empty()
        {
            window.set_lyrics_lines(ModelRc::new(VecModel::from(sh.cached_lyrics_lines.clone())));
            window.set_lyrics_synced(sh.cached_lyrics_synced);
            window.set_lyrics_instrumental(sh.cached_lyrics_instrumental);
            window.set_active_lyric_index(sh.cached_active_lyric_idx);
        }
    });

    // Populate Home shelves from cache/DB immediately
    spawn_home_feed_load(Arc::clone(&ctrl), window.as_weak(), false);

    window.show()?;
    #[cfg(windows)]
    if let Some(hwnd) = frameless_win::find_and_store_main_hwnd() {
        frameless_win::configure_frameless_window(hwnd);
        if steal_focus {
            frameless_win::restore_and_focus_main_window();
            window.set_window_focused(true);
        } else {
            frameless_win::show_window_no_activate(hwnd);
        }
    }

    UI_SHELL.with(|c| {
        let mut sh = c.borrow_mut();
        sh.main_window = Some(window);
        sh.main_lyric_timer = Some(lyric_timer);
        sh.main_playback_timer = Some(playback_timer);
        sh.bg_timer = None;
    });
    sync_tray_snapshot(false);
    tracing::info!(
        target: "rustcord::perf",
        restore_ms = %format!("{:.1}", t0.elapsed().as_secs_f64() * 1000.0),
        steal_focus,
        "MainWindow created/restored"
    );
    Ok(())
}

fn destroy_mini_window() {
    UI_SHELL.with(|c| {
        let mut sh = c.borrow_mut();
        sh.mini_timer = None;
        if let Some(m) = sh.mini_window.take() {
            if let Some(ref ctrl) = sh.controller {
                let scale = m.window().scale_factor().max(1.0);
                let sz = m.window().size();
                let pos = m.window().position();
                let mut st = ctrl.lock().unwrap();
                st.settings.mini_player.width = (sz.width as f32 / scale).max(360.0);
                st.settings.mini_player.height = (sz.height as f32 / scale).max(150.0);
                st.settings.mini_player.x = Some(pos.x as f32);
                st.settings.mini_player.y = Some(pos.y as f32);
                st.persist_settings();
            }
            m.set_window_visible(false);
            let _ = m.hide();
            drop(m);
        }
    });
    UI_MOTION.with(|m| {
        m.borrow_mut().mini_ui = None;
    });
}

fn create_or_show_mini_window(steal_focus: bool) {
    let existing = UI_SHELL.with(|c| c.borrow().mini_window.as_ref().map(|m| m.as_weak()));
    if let Some(weak) = existing
        && let Some(mini) = weak.upgrade()
    {
        mini.set_window_visible(true);
        let _ = mini.show();
        #[cfg(windows)]
        if let Some(hwnd) = frameless_win::find_mini_hwnd() {
            frameless_win::configure_mini_frameless_window(hwnd);
            if !steal_focus {
                frameless_win::show_window_no_activate(hwnd);
            }
        }
        return;
    }

    let Some(ctrl) = UI_SHELL.with(|c| c.borrow().controller.clone()) else {
        return;
    };
    let Ok(mini) = MiniPlayerWindow::new() else {
        return;
    };
    {
        let st = ctrl.lock().unwrap();
        mini.set_stay_on_top(st.settings.mini_player.always_on_top);
        mini.set_show_lyrics(st.settings.mini_player.show_lyrics);
        mini.set_compact_mode(st.settings.mini_player.compact_mode);
        let mw_size = slint::LogicalSize::new(
            st.settings.mini_player.width.max(360.0),
            st.settings.mini_player.height.max(150.0),
        );
        let saved_pos = st
            .settings
            .mini_player
            .x
            .zip(st.settings.mini_player.y)
            .map(|(x, y)| slint::PhysicalPosition::new(x.round() as i32, y.round() as i32));
        let snap = st.playback.snapshot();
        mini.set_track_title(SharedString::from(snap.title));
        mini.set_track_subtitle(SharedString::from(snap.subtitle));
        mini.set_is_playing(snap.is_playing);
        mini.set_progress(snap.progress);
        mini.set_elapsed_text(SharedString::from(format_mm_ss(snap.elapsed_seconds)));
        mini.set_duration_text(SharedString::from(format_mm_ss(snap.duration_seconds)));
        mini.set_volume(st.settings.audio.volume);
        mini.set_muted(st.settings.audio.muted);
        mini.set_bit_perfect_exclusive(st.settings.audio.bit_perfect_exclusive);
        if let Some(ref trk) = st.playback_ctrl.snapshot().current_track {
            mini.set_track_artist(SharedString::from(trk.artist.clone()));
            mini.set_track_artist_id(SharedString::from(
                trk.artist_id.clone().unwrap_or_default(),
            ));
            mini.set_track_artists(split_artist_parts(&trk.artist));
            mini.set_is_favorite(
                st.db
                    .is_track_liked(&trk.track_key, &trk.track_id)
                    .unwrap_or(false),
            );
        }
        mini.window().set_size(mw_size);
        if let Some(pos) = saved_pos {
            mini.window().set_position(pos);
        }
    }

    // Copy artwork/lyrics from MainWindow if currently alive, otherwise from cache
    UI_SHELL.with(|c| {
        let sh = c.borrow();
        if let Some(ref main_w) = sh.main_window {
            mini.set_track_artwork(main_w.get_track_artwork());
            mini.set_ambient_artwork(main_w.get_ambient_artwork());
            mini.set_has_track_artwork(main_w.get_has_track_artwork());
            let model = main_w.get_lyrics_lines();
            mini.set_has_lyrics(model.row_count() > 0);
            mini.set_lyrics_synced(main_w.get_lyrics_synced());
            mini.set_lyrics_instrumental(main_w.get_lyrics_instrumental());
            if let Ok(idx) = usize::try_from(main_w.get_active_lyric_index())
                && let Some(row) = model.row_data(idx)
            {
                mini.set_active_lyric_text(row.text);
            }
        } else {
            mini.set_has_lyrics(!sh.cached_lyrics_lines.is_empty());
            mini.set_lyrics_synced(sh.cached_lyrics_synced);
            mini.set_lyrics_instrumental(sh.cached_lyrics_instrumental);
            if let Ok(idx) = usize::try_from(sh.cached_active_lyric_idx)
                && let Some(row) = sh.cached_lyrics_lines.get(idx)
            {
                mini.set_active_lyric_text(row.text.clone());
            }
        }
    });

    UI_MOTION.with(|m| {
        m.borrow_mut().mini_ui = Some(mini.as_weak());
    });

    let c_art = Arc::clone(&ctrl);
    mini.on_artist_clicked(move |name, id| {
        let _ = create_or_restore_main_window(true);
        UI_SHELL.with(|c| {
            if let Some(ref win) = c.borrow().main_window {
                win.invoke_artist_clicked(name, id);
            }
        });
        let _ = &c_art;
    });

    let c_play = Arc::clone(&ctrl);
    mini.on_toggle_play(move || {
        dispatch_toggle_play_from_anywhere(&c_play);
    });
    let c_prev = Arc::clone(&ctrl);
    mini.on_previous_track(move || {
        dispatch_prev_track_from_anywhere(&c_prev);
    });
    let c_next = Arc::clone(&ctrl);
    mini.on_next_track(move || {
        dispatch_next_track_from_anywhere(&c_next);
    });
    let c_vol = Arc::clone(&ctrl);
    let mw_vol = mini.as_weak();
    mini.on_volume_changed(move |v| {
        let mut st = c_vol.lock().unwrap();
        let clamped = st.set_volume(v);
        let muted_now = st.settings.audio.muted;
        drop(st);
        if let Some(m) = mw_vol.upgrade() {
            m.set_volume(clamped);
            m.set_muted(muted_now);
        }
        UI_SHELL.with(|c| {
            if let Some(ref win) = c.borrow().main_window {
                win.set_volume(clamped);
                win.set_muted(muted_now);
            }
        });
    });
    let c_mute = Arc::clone(&ctrl);
    let mw_mute = mini.as_weak();
    mini.on_toggle_mute(move || {
        let muted = c_mute.lock().unwrap().toggle_mute();
        if let Some(m) = mw_mute.upgrade() {
            m.set_muted(muted);
        }
        UI_SHELL.with(|c| {
            if let Some(ref win) = c.borrow().main_window {
                win.set_muted(muted);
            }
        });
    });
    let c_seek = Arc::clone(&ctrl);
    mini.on_seek_requested(move |ratio| {
        let clamped = ratio.clamp(0.0, 1.0);
        c_seek
            .lock()
            .unwrap()
            .playback
            .dispatch(PlaybackCommand::SeekNormalized(clamped));
        let (elapsed_est, mini_opt) = UI_MOTION.with(|m| {
            let mut g = m.borrow_mut();
            let dur = g.progress_interp.duration_secs;
            let playing = g.progress_interp.is_playing;
            g.progress_interp
                .sync_snapshot_with_seek(clamped, dur, playing, true);
            g.last_lyric_elapsed_secs = g.progress_interp.elapsed_secs;
            (
                g.progress_interp.elapsed_secs,
                g.mini_ui.as_ref().and_then(|w| w.upgrade()),
            )
        });
        UI_SHELL.with(|c| {
            if let Some(ref win) = c.borrow().main_window {
                win.set_progress(clamped);
                sync_active_lyric(win, mini_opt.as_ref(), elapsed_est, true, "mini_seek");
            }
        });
    });
    let c4 = Arc::clone(&ctrl);
    let mw = mini.as_weak();
    mini.on_toggle_always_on_top(move || {
        let mut st = c4.lock().unwrap();
        st.settings.mini_player.always_on_top = !st.settings.mini_player.always_on_top;
        let pin = st.settings.mini_player.always_on_top;
        st.persist_settings();
        if let Some(m) = mw.upgrade() {
            m.set_stay_on_top(pin);
        }
    });
    let c_fav = Arc::clone(&ctrl);
    let mw_fav = mini.as_weak();
    mini.on_toggle_favorite(move || {
        let st = c_fav.lock().unwrap();
        if let Some(track) = st.playback_ctrl.snapshot().current_track {
            let json = serde_json::to_string(&track).unwrap_or_default();
            let is_fav = st
                .db
                .toggle_liked_track(&track.track_key, &track.track_id, &json)
                .unwrap_or(false);
            if let Some(m) = mw_fav.upgrade() {
                m.set_is_favorite(is_fav);
            }
            UI_SHELL.with(|c| {
                if let Some(ref win) = c.borrow().main_window {
                    win.set_is_favorite(is_fav);
                    sync_user_playlists_to_ui(win, &st);
                }
            });
        }
    });
    let c_sl = Arc::clone(&ctrl);
    let mw_sl = mini.as_weak();
    mini.on_toggle_show_lyrics(move || {
        let mut st = c_sl.lock().unwrap();
        st.settings.mini_player.show_lyrics = !st.settings.mini_player.show_lyrics;
        let val = st.settings.mini_player.show_lyrics;
        st.persist_settings();
        if let Some(m) = mw_sl.upgrade() {
            m.set_show_lyrics(val);
        }
    });
    let c_cmp = Arc::clone(&ctrl);
    let mw_cmp = mini.as_weak();
    mini.on_toggle_compact_mode(move || {
        let mut st = c_cmp.lock().unwrap();
        st.settings.mini_player.compact_mode = !st.settings.mini_player.compact_mode;
        let val = st.settings.mini_player.compact_mode;
        st.persist_settings();
        if let Some(m) = mw_cmp.upgrade() {
            m.set_compact_mode(val);
        }
    });
    mini.on_open_lyrics_panel(move || {
        destroy_mini_window();
        if create_or_restore_main_window(true).is_ok() {
            UI_SHELL.with(|c| {
                if let Some(ref win) = c.borrow().main_window
                    && win.get_active_panel().as_str() != "lyrics"
                {
                    win.invoke_toggle_panel(SharedString::from("lyrics"));
                }
            });
        }
    });
    mini.on_start_drag(move || {
        #[cfg(windows)]
        frameless_win::start_mini_drag();
    });
    mini.on_start_resize(move |dir| {
        #[cfg(windows)]
        frameless_win::start_mini_resize(dir.as_str());
    });
    mini.on_close_mini_player(move || {
        tracing::debug!(target: "rustcord::mini", "Mini top-row close button clicked — restoring MainWindow");
        destroy_mini_window();
        let _ = create_or_restore_main_window(true);
    });
    mini.on_restore_main_window(move || {
        tracing::debug!(target: "rustcord::mini", "Mini top-row expand button clicked");
        destroy_mini_window();
        let _ = create_or_restore_main_window(true);
    });

    mini.set_window_visible(true);
    let _ = mini.show();
    #[cfg(windows)]
    if let Some(hwnd) = frameless_win::find_mini_hwnd() {
        frameless_win::configure_mini_frameless_window(hwnd);
        if !steal_focus {
            frameless_win::show_window_no_activate(hwnd);
        }
    }

    let mini_timer = slint::Timer::default();
    {
        let mw_t = mini.as_weak();
        let ctrl_t = Arc::clone(&ctrl);
        mini_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(250),
            move || {
                let Some(m) = mw_t.upgrade() else {
                    return;
                };
                // Only drive mini directly when MainWindow is destroyed
                let main_alive = UI_SHELL.with(|c| c.borrow().main_window.is_some());
                if main_alive {
                    return;
                }
                let Ok(st) = ctrl_t.try_lock() else {
                    return;
                };
                let snap = st.playback.snapshot();
                let pb_snap = st.playback_ctrl.snapshot();
                if m.get_track_title().as_str() != snap.title {
                    m.set_track_title(SharedString::from(snap.title));
                }
                if m.get_track_subtitle().as_str() != snap.subtitle {
                    m.set_track_subtitle(SharedString::from(snap.subtitle));
                }
                if m.get_is_playing() != snap.is_playing {
                    m.set_is_playing(snap.is_playing);
                }
                m.set_progress(snap.progress);
                m.set_elapsed_text(SharedString::from(format_mm_ss(snap.elapsed_seconds)));
                m.set_duration_text(SharedString::from(format_mm_ss(snap.duration_seconds)));
                if let Some(ref trk) = pb_snap.current_track {
                    if m.get_track_artist().as_str() != trk.artist {
                        m.set_track_artist(SharedString::from(trk.artist.clone()));
                        m.set_track_artists(split_artist_parts(&trk.artist));
                    }
                    let elapsed = pb_snap.position_secs.max(0.0) as f32;
                    UI_SHELL.with(|c| {
                        let sh = c.borrow();
                        if sh.cached_lyrics_track_key.as_deref() == Some(&trk.track_key)
                            && sh.cached_lyrics_synced
                            && !sh.cached_lyrics_lines.is_empty()
                        {
                            let ts: Vec<Option<f32>> = sh
                                .cached_lyrics_lines
                                .iter()
                                .map(|r| {
                                    if r.has_timestamp {
                                        Some(r.start_secs)
                                    } else {
                                        None
                                    }
                                })
                                .collect();
                            let idx = compute_active_lyric_index(&ts, -1, elapsed, elapsed, false);
                            if let Ok(u) = usize::try_from(idx)
                                && let Some(row) = sh.cached_lyrics_lines.get(u)
                            {
                                let next_line = row.text.clone();
                                if m.get_active_lyric_text() != next_line {
                                    m.set_active_lyric_text(next_line);
                                }
                            }
                        }
                    });
                }
            },
        );
    }

    UI_SHELL.with(|c| {
        let mut sh = c.borrow_mut();
        sh.mini_window = Some(mini);
        sh.mini_timer = Some(mini_timer);
    });
    sync_tray_snapshot(false);
}

fn enter_mini_mode() {
    create_or_show_mini_window(true);
    let close_main = UI_SHELL
        .with(|c| c.borrow().controller.clone())
        .map(|ctrl| ctrl.lock().unwrap().settings.performance.close_main_on_mini)
        .unwrap_or(true);
    if close_main {
        destroy_main_window("mini_mode");
    }
}

fn enter_tray_only_mode() {
    destroy_mini_window();
    destroy_main_window("tray_mode");
    ensure_background_timer();
    sync_tray_snapshot(false);
}

fn quit_app_cleanly() {
    UI_SHELL.with(|c| {
        let mut sh = c.borrow_mut();
        sh.main_lyric_timer = None;
        sh.main_playback_timer = None;
        sh.mini_timer = None;
        sh.bg_timer = None;
        if let Some(win) = sh.main_window.take()
            && let Some(ref ctrl) = sh.controller
        {
            let mut state = ctrl.lock().unwrap();
            save_main_window_geometry(&win, &mut state);
        }
        if let Some(ctrl) = sh.controller.clone() {
            let state = ctrl.lock().unwrap();
            let snap = state.playback_ctrl.snapshot();
            let (queue_keys, queue_cursor) = if let Ok(q) = state.playback_ctrl.queue().lock() {
                (
                    q.items().iter().map(|t| t.track_key.clone()).collect(),
                    q.cursor(),
                )
            } else {
                (Vec::new(), None)
            };
            let _ = state.db.save_playback_session(&PlaybackSessionState {
                track_key: snap.current_track.as_ref().map(|t| t.track_key.clone()),
                position_secs: snap.position_secs,
                queue_keys,
                queue_cursor,
                updated_at_secs: 0,
            });
            state.discord_rpc.shutdown();
            if let Some(log_path) = diagnostics::default_log_path() {
                diagnostics::append_rotated_log(&log_path, "Clean shutdown completed");
            }
            state.persist_settings();
        }
        #[cfg(windows)]
        if let Some(tray) = sh.tray.take() {
            tray.shutdown();
        }
    });
    let _ = slint::quit_event_loop();
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let log_dir = crate::diagnostics::rustcord_log_dir();
    let log_path = log_dir.join("rustcord.log");
    let log_writer = crate::diagnostics::RotatingLogMakeWriter::new(log_path.clone());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(log_writer)
        .init();
    info!(log_path = %log_path.display(), "RustCord logging initialized");

    let runtime = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .on_thread_start(|| {
                #[cfg(windows)]
                perf_win::set_current_thread_low_priority(true);
            })
            .enable_all()
            .build()?,
    );

    let settings_path = match default_settings_path() {
        Ok(p) => Some(p),
        Err(err) => {
            warn!(%err, "Could not resolve settings path; running with in-memory defaults");
            None
        }
    };
    let settings = settings_path
        .as_deref()
        .map(load_settings)
        .unwrap_or_default();

    if std::env::var_os("SLINT_BACKEND").is_none() {
        match settings.performance.renderer_backend.as_str() {
            "software" => unsafe { std::env::set_var("SLINT_BACKEND", "software") },
            "skia" => unsafe { std::env::set_var("SLINT_BACKEND", "winit-skia") },
            "femtovg" => unsafe { std::env::set_var("SLINT_BACKEND", "winit-femtovg") },
            _ => {}
        }
    }
    #[cfg(windows)]
    {
        perf_win::apply_integrated_gpu_preference(settings.performance.prefer_integrated_gpu);
        if settings.performance.light_mode {
            perf_win::set_process_eco_qos(true);
        }
    }

    let start_in_background = settings.performance.start_in_background;
    let hotkeys_enabled = settings.performance.hotkeys_enabled;

    let controller = Arc::new(Mutex::new(AppController::new(
        settings,
        settings_path,
        Arc::clone(&runtime),
    )));

    UI_SHELL.with(|c| {
        c.borrow_mut().controller = Some(Arc::clone(&controller));
    });

    // Optional OS Media Controls (Windows SMTC)
    let _media_bridge = {
        let pb_ctrl = Arc::clone(&controller.lock().unwrap().playback_ctrl);
        MediaControlsBridge::attach(None, pb_ctrl).ok()
    };

    // System Tray + optional global hotkeys
    #[cfg(windows)]
    {
        let ctrl_tray = Arc::clone(&controller);
        let initial_snap = {
            let st = controller.lock().unwrap();
            let pb = st.playback_ctrl.snapshot();
            let (t, a) = pb
                .current_track
                .as_ref()
                .map(|tr| (tr.title.clone(), tr.artist.clone()))
                .unwrap_or_default();
            tray::TrayStateSnapshot {
                tooltip: if !t.is_empty() {
                    format!("RustCord — {t} · {a}")
                } else {
                    "RustCord".to_string()
                },
                track_label: if !t.is_empty() {
                    format!("{t} — {a}")
                } else {
                    "Tidak ada lagu diputar".to_string()
                },
                is_playing: pb.state == PlaybackState::Playing,
                background_mode: start_in_background,
                is_clean_style: st.settings.ui.ui_style == "clean",
                hotkeys_enabled,
            }
        };
        let tray_handle = tray::TrayHandle::spawn(initial_snap, move |cmd| {
            let ctrl_inner = Arc::clone(&ctrl_tray);
            let _ = slint::invoke_from_event_loop(move || match cmd {
                tray::TrayCommand::PlayPause => dispatch_toggle_play_from_anywhere(&ctrl_inner),
                tray::TrayCommand::Next => dispatch_next_track_from_anywhere(&ctrl_inner),
                tray::TrayCommand::Prev => dispatch_prev_track_from_anywhere(&ctrl_inner),
                tray::TrayCommand::OpenMain => {
                    let _ = create_or_restore_main_window(true);
                }
                tray::TrayCommand::OpenMini => {
                    enter_mini_mode();
                }
                tray::TrayCommand::ToggleMini => {
                    let mini_open = UI_SHELL.with(|c| c.borrow().mini_window.is_some());
                    if mini_open {
                        destroy_mini_window();
                        if UI_SHELL.with(|c| c.borrow().main_window.is_none()) {
                            let _ = create_or_restore_main_window(true);
                        }
                    } else {
                        enter_mini_mode();
                    }
                }
                tray::TrayCommand::ToggleBackgroundMode => {
                    let in_bg = UI_SHELL.with(|c| c.borrow().main_window.is_none());
                    if in_bg {
                        let _ = create_or_restore_main_window(true);
                    } else {
                        enter_tray_only_mode();
                    }
                }
                tray::TrayCommand::ToggleUiStyle => {
                    let (next_style, weak_main) = {
                        let mut st = ctrl_inner.lock().unwrap();
                        let next = if st.settings.ui.ui_style == "clean" {
                            "glass"
                        } else {
                            "clean"
                        };
                        st.settings.ui.ui_style = next.to_string();
                        st.persist_settings();
                        let w =
                            UI_SHELL.with(|c| c.borrow().main_window.as_ref().map(|m| m.as_weak()));
                        (next.to_string(), w)
                    };
                    if let Some(w) = weak_main
                        && let Some(win) = w.upgrade()
                    {
                        let st = ctrl_inner.lock().unwrap();
                        sync_performance_settings_to_ui(&win, &st);
                        trigger_style_crossfade(&win);
                        trigger_toast(&win, &format!("Gaya UI: {next_style}"));
                    }
                    sync_tray_snapshot(false);
                }
                tray::TrayCommand::Quit => {
                    quit_app_cleanly();
                }
            });
        });
        UI_SHELL.with(|c| {
            c.borrow_mut().tray = Some(tray_handle);
        });
    }

    // One-time startup background tasks (profile, updates, YouTube keepalive)
    updater::cleanup_old_temp_installers();
    {
        let (should_check, proxy_router, yt_auth) = {
            let st = controller.lock().unwrap();
            let now_u = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            (
                st.settings.updates.auto_check
                    && updater::should_auto_check(st.settings.updates.last_checked_unix, now_u),
                Arc::clone(&st.sources.proxy_router),
                Arc::clone(&st.sources.yt_auth),
            )
        };
        if should_check {
            let weak_u = UI_SHELL
                .with(|c| c.borrow().main_window.as_ref().map(|w| w.as_weak()))
                .unwrap_or_default();
            spawn_update_check(false, Arc::clone(&controller), weak_u);
        }
        let ctrl_yt = Arc::clone(&controller);
        runtime.spawn(async move {
            use bitchord_streaming::youtube::{SessionValidationStatus, YoutubeSessionStore};
            let backoffs = [
                Duration::from_secs(1),
                Duration::from_secs(3),
                Duration::from_secs(10),
            ];
            if yt_auth.snapshot().cookie.is_some() {
                let mut attempt = 0usize;
                let mut refreshed_after_401 = false;
                loop {
                    let client = bitchord_streaming::youtube::InnertubeClient::new(
                        Arc::clone(&proxy_router),
                        Arc::clone(&yt_auth),
                    );
                    let session = yt_auth.snapshot();
                    let status = YoutubeSessionStore::validate_live(
                        &client,
                        &session,
                        CancellationToken::new(),
                    )
                    .await;
                    match status {
                        SessionValidationStatus::Valid => {
                            if let Ok(Some(new_cookie)) =
                                client.refresh_rotating_cookies(CancellationToken::new()).await
                            {
                                let mut st = ctrl_yt.lock().unwrap();
                                if let Some(ref mut acct) = st.sources.yt_account {
                                    acct.session.cookie = Some(new_cookie);
                                    acct.updated_at_secs = std::time::SystemTime::now()
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .map(|d| d.as_secs())
                                        .unwrap_or(acct.updated_at_secs);
                                    let acct_clone = acct.clone();
                                    let _ = st.sources.yt_session_store.save(&acct_clone);
                                }
                            }
                            break;
                        }
                        SessionValidationStatus::NetworkError(_) => {
                            if attempt < backoffs.len() {
                                tokio::time::sleep(backoffs[attempt]).await;
                                attempt += 1;
                                continue;
                            }
                            break;
                        }
                        SessionValidationStatus::ExpiredOrRejected
                        | SessionValidationStatus::MissingSapisid => {
                            if !refreshed_after_401
                                && matches!(status, SessionValidationStatus::ExpiredOrRejected)
                            {
                                refreshed_after_401 = true;
                                if let Ok(Some(new_cookie)) =
                                    client.refresh_rotating_cookies(CancellationToken::new()).await
                                {
                                    let mut st = ctrl_yt.lock().unwrap();
                                    if let Some(ref mut acct) = st.sources.yt_account {
                                        acct.session.cookie = Some(new_cookie);
                                        acct.updated_at_secs = std::time::SystemTime::now()
                                            .duration_since(std::time::UNIX_EPOCH)
                                            .map(|d| d.as_secs())
                                            .unwrap_or(acct.updated_at_secs);
                                        let acct_clone = acct.clone();
                                        let _ = st.sources.yt_session_store.save(&acct_clone);
                                    }
                                    continue;
                                }
                            }
                            let _ = slint::invoke_from_event_loop(move || {
                                UI_SHELL.with(|c| {
                                    if let Some(ref win) = c.borrow().main_window {
                                        win.set_yt_signed_in(false);
                                        win.set_yt_account_status(SharedString::from(
                                            "Perlu Hubungkan Ulang",
                                        ));
                                        trigger_toast(
                                            win,
                                            "Sesi YouTube Music kedaluwarsa — silakan Hubungkan Ulang",
                                        );
                                    }
                                });
                            });
                            break;
                        }
                    }
                }
            }
            loop {
                tokio::time::sleep(Duration::from_secs(40 * 60)).await;
                if yt_auth.snapshot().cookie.is_none() {
                    continue;
                }
                let client = bitchord_streaming::youtube::InnertubeClient::new(
                    Arc::clone(&proxy_router),
                    Arc::clone(&yt_auth),
                );
                if let Ok(Some(new_cookie)) =
                    client.refresh_rotating_cookies(CancellationToken::new()).await
                {
                    let mut st = ctrl_yt.lock().unwrap();
                    if let Some(ref mut acct) = st.sources.yt_account {
                        acct.session.cookie = Some(new_cookie);
                        acct.updated_at_secs = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(acct.updated_at_secs);
                        let acct_clone = acct.clone();
                        let _ = st.sources.yt_session_store.save(&acct_clone);
                    }
                }
                if let Err(bitchord_streaming::youtube::InnertubeError::Authentication(_)) =
                    client.browse_home(CancellationToken::new()).await
                {
                    let _ = client.refresh_rotating_cookies(CancellationToken::new()).await;
                }
            }
        });
    }

    if start_in_background {
        enter_tray_only_mode();
        info!("RustCord Desktop launched in background (tray-only)");
    } else {
        create_or_restore_main_window(true)?;
        UI_SHELL.with(|c| {
            if let Some(ref win) = c.borrow().main_window {
                spawn_account_profile_fetch(Arc::clone(&controller), win.as_weak());
            }
        });
        info!("RustCord Desktop launched");
    }

    slint::run_event_loop_until_quit()?;
    Ok(())
}

fn attach_main_window(
    window: &MainWindow,
    controller: Arc<Mutex<AppController>>,
) -> (slint::Timer, slint::Timer) {
    // Navigation callbacks
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_navigate(move |route_id| {
            let t0 = Instant::now();
            if let Some(route) = NavRoute::parse(route_id.as_str()) {
                {
                    let mut state = ctrl.lock().unwrap();
                    if state.history.push(route)
                        && let Some(win) = weak.upgrade()
                    {
                        sync_navigation_to_ui(&win, &state.history);
                        trigger_page_transition();
                        match route {
                            NavRoute::Search => {
                                win.set_search_query(SharedString::default());
                                win.set_search_results(ModelRc::new(VecModel::from(Vec::<
                                    SearchResultItem,
                                >::new(
                                ))));
                            }
                            NavRoute::RecentlyAdded => {
                                sync_history_to_ui(&win, &state);
                            }
                            NavRoute::Playlists | NavRoute::Albums => {
                                sync_user_playlists_to_ui(&win, &state);
                            }
                            NavRoute::Songs => {
                                sync_downloads_to_ui(&win, &state);
                            }
                            _ => {}
                        }
                    }
                }
                tracing::info!(
                    target: "rustcord::nav",
                    route = %route.as_str(),
                    frame_ms = %format!("{:.2}", t0.elapsed().as_secs_f64() * 1000.0),
                    "Page navigation completed"
                );
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_go_back(move || {
            let mut state = ctrl.lock().unwrap();
            if state.history.go_back().is_some()
                && let Some(win) = weak.upgrade()
            {
                sync_navigation_to_ui(&win, &state.history);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_go_forward(move || {
            let mut state = ctrl.lock().unwrap();
            if state.history.go_forward().is_some()
                && let Some(win) = weak.upgrade()
            {
                sync_navigation_to_ui(&win, &state.history);
            }
        });
    }

    // Discord Log Copy & Auto-Updater Callbacks
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let w_copy = weak.clone();
        let c_copy = Arc::clone(&ctrl);
        window.on_copy_discord_log(move || {
            let mut text = {
                let st = c_copy.lock().unwrap();
                st.discord_rpc.diagnostics_text()
            };
            let log_file = crate::diagnostics::rustcord_log_dir().join("rustcord.log");
            if let Ok(content) = std::fs::read_to_string(&log_file) {
                let recent: Vec<&str> = content
                    .lines()
                    .filter(|l| l.contains("discord"))
                    .rev()
                    .take(25)
                    .collect();
                if !recent.is_empty() {
                    text.push_str("\n\n--- Log Discord Terbaru ---\n");
                    for line in recent.into_iter().rev() {
                        text.push_str(line);
                        text.push('\n');
                    }
                }
            }
            #[cfg(target_os = "windows")]
            {
                use std::io::Write;
                if let Ok(mut child) = std::process::Command::new("clip")
                    .stdin(std::process::Stdio::piped())
                    .spawn()
                    && let Some(mut stdin) = child.stdin.take()
                {
                    let _ = stdin.write_all(text.as_bytes());
                }
            }
            if let Some(win) = w_copy.upgrade() {
                trigger_toast(&win, "Log diagnosa Discord disalin ke clipboard.");
            }
        });

        let w_chk = weak.clone();
        let c_chk = Arc::clone(&ctrl);
        window.on_check_for_updates(move || {
            spawn_update_check(true, Arc::clone(&c_chk), w_chk.clone());
        });

        let w_dl = weak.clone();
        let c_dl = Arc::clone(&ctrl);
        window.on_download_and_install_update(move || {
            let (release_opt, rt, cancel) = {
                let mut st = c_dl.lock().unwrap();
                let cancel = CancellationToken::new();
                if let Some(prev) = st.update_cancel.replace(cancel.clone()) {
                    prev.cancel();
                }
                (st.latest_release.clone(), Arc::clone(&st.runtime), cancel)
            };
            let Some(rel) = release_opt else {
                return;
            };
            if let Some(win) = w_dl.upgrade() {
                win.set_update_downloading(true);
                win.set_update_progress(0.0);
                win.set_update_error(SharedString::default());
            }
            let w_prog = w_dl.clone();
            let w_done = w_dl.clone();
            let c_done = Arc::clone(&c_dl);
            rt.spawn(async move {
                let dest = std::env::temp_dir();
                let res =
                    updater::download_and_verify_update(&rel, &dest, true, cancel, move |p| {
                        let w2 = w_prog.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(win) = w2.upgrade() {
                                win.set_update_progress(p);
                            }
                        });
                    })
                    .await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = w_done.upgrade() {
                        win.set_update_downloading(false);
                        match res {
                            Ok(installer_path) => {
                                if let Err(err) = updater::launch_silent_installer(&installer_path)
                                {
                                    win.set_update_error(SharedString::from(&err));
                                } else {
                                    if let Ok(st) = c_done.lock() {
                                        st.persist_settings();
                                        st.discord_rpc.shutdown();
                                    }
                                    let _ = slint::quit_event_loop();
                                }
                            }
                            Err(err) => {
                                win.set_update_error(SharedString::from(&err));
                                trigger_toast(&win, &err);
                            }
                        }
                    }
                });
            });
        });

        let w_can = weak.clone();
        let c_can = Arc::clone(&ctrl);
        window.on_cancel_update_download(move || {
            if let Ok(mut st) = c_can.lock()
                && let Some(c) = st.update_cancel.take()
            {
                c.cancel();
            }
            if let Some(win) = w_can.upgrade() {
                win.set_update_downloading(false);
                win.set_update_progress(0.0);
            }
        });

        let w_dis = weak.clone();
        window.on_dismiss_update_banner(move || {
            if let Some(win) = w_dis.upgrade() {
                win.set_update_banner_visible(false);
            }
        });

        let w_skp = weak.clone();
        let c_skp = Arc::clone(&ctrl);
        window.on_skip_update_version(move || {
            if let Some(win) = w_skp.upgrade() {
                let ver = win.get_update_version().to_string();
                let mut st = c_skp.lock().unwrap();
                st.settings.updates.skipped_version = ver;
                st.persist_settings();
                win.set_update_banner_visible(false);
                sync_update_settings_to_ui(&win, &st);
            }
        });

        let w_rst = weak.clone();
        let c_rst = Arc::clone(&ctrl);
        window.on_reset_skipped_update(move || {
            let mut st = c_rst.lock().unwrap();
            st.settings.updates.skipped_version.clear();
            st.persist_settings();
            if let Some(win) = w_rst.upgrade() {
                sync_update_settings_to_ui(&win, &st);
            }
        });

        let w_ac = weak.clone();
        let c_ac = Arc::clone(&ctrl);
        window.on_toggle_update_auto_check(move || {
            let mut st = c_ac.lock().unwrap();
            st.settings.updates.auto_check = !st.settings.updates.auto_check;
            st.persist_settings();
            if let Some(win) = w_ac.upgrade() {
                sync_update_settings_to_ui(&win, &st);
            }
        });

        let w_beta = weak.clone();
        let c_beta = Arc::clone(&ctrl);
        window.on_toggle_update_accept_beta(move || {
            let mut st = c_beta.lock().unwrap();
            st.settings.updates.accept_beta = !st.settings.updates.accept_beta;
            st.settings.updates.etag.clear();
            st.persist_settings();
            if let Some(win) = w_beta.upgrade() {
                sync_update_settings_to_ui(&win, &st);
            }
        });

        let c_open = Arc::clone(&ctrl);
        window.on_open_update_release_page(move || {
            if let Some(rel) = c_open.lock().ok().and_then(|st| st.latest_release.clone()) {
                #[cfg(target_os = "windows")]
                {
                    let _ = std::process::Command::new("cmd")
                        .args(["/C", "start", "", &rel.html_url])
                        .spawn();
                }
            }
        });
    }

    // Download & Artist/Collection Navigation Callbacks
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let make_on_update = |w: slint::Weak<MainWindow>, c: Arc<Mutex<AppController>>| {
            move || {
                let w2 = w.clone();
                let c2 = Arc::clone(&c);
                let _ = slint::invoke_from_event_loop(move || {
                    if let (Some(win), Ok(st)) = (w2.upgrade(), c2.lock()) {
                        sync_downloads_to_ui(&win, &st);
                    }
                });
            }
        };

        let w_cur = weak.clone();
        let c_cur = Arc::clone(&ctrl);
        window.on_download_current_track(move || {
            let Some(trk) = c_cur.lock().ok().and_then(|st| {
                st.playback_ctrl
                    .queue()
                    .lock()
                    .ok()
                    .and_then(|q| q.current().cloned())
            }) else {
                return;
            };
            let (dl_mgr, resolver, dir, rt, status) = {
                let st = c_cur.lock().unwrap();
                let (s, _) = st.downloads.status_for_track(&trk.track_key, &trk.track_id);
                (
                    st.downloads.clone(),
                    Arc::clone(&st.sources.resolver),
                    st.settings.effective_download_dir(),
                    Arc::clone(&st.runtime),
                    s,
                )
            };
            if status == "downloading" || status == "queued" {
                dl_mgr.pause(&trk.track_key);
                if let (Some(win), Ok(st)) = (w_cur.upgrade(), c_cur.lock()) {
                    sync_downloads_to_ui(&win, &st);
                }
                return;
            }
            let cb = make_on_update(w_cur.clone(), Arc::clone(&c_cur));
            if let Err(err) = dl_mgr.enqueue_track(trk, resolver, dir, &rt, cb)
                && let Some(win) = w_cur.upgrade()
            {
                trigger_toast(&win, &err);
            } else if let Some(win) = w_cur.upgrade() {
                trigger_toast(&win, "Mengunduh lagu untuk pemutaran offline...");
            }
        });

        let w_trk = weak.clone();
        let c_trk = Arc::clone(&ctrl);
        window.on_download_track(move |track_key| {
            let (trk_opt, dl_mgr, resolver, dir, rt) = {
                let st = c_trk.lock().unwrap();
                (
                    find_track_by_key_anywhere(&st, track_key.as_str()),
                    st.downloads.clone(),
                    Arc::clone(&st.sources.resolver),
                    st.settings.effective_download_dir(),
                    Arc::clone(&st.runtime),
                )
            };
            let Some(trk) = trk_opt else {
                if let Some(win) = w_trk.upgrade() {
                    trigger_toast(&win, "Lagu tidak ditemukan untuk diunduh.");
                }
                return;
            };
            let cb = make_on_update(w_trk.clone(), Arc::clone(&c_trk));
            if let Err(err) = dl_mgr.enqueue_track(trk, resolver, dir, &rt, cb)
                && let Some(win) = w_trk.upgrade()
            {
                trigger_toast(&win, &err);
            } else if let Some(win) = w_trk.upgrade() {
                trigger_toast(&win, "Ditambahkan ke antrean unduhan.");
            }
        });

        let w_pl = weak.clone();
        let c_pl = Arc::clone(&ctrl);
        window.on_download_playlist_all(move |playlist_id| {
            let (tracks, dl_mgr, resolver, dir, rt) = {
                let st = c_pl.lock().unwrap();
                let list: Vec<SourceTrack> = if playlist_id == -1 {
                    st.db
                        .list_liked_tracks()
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|(json, _)| serde_json::from_str::<SourceTrack>(&json).ok())
                        .collect()
                } else {
                    st.db
                        .get_user_playlist_tracks(i64::from(playlist_id))
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|(_, json)| serde_json::from_str::<SourceTrack>(&json).ok())
                        .collect()
                };
                (
                    list,
                    st.downloads.clone(),
                    Arc::clone(&st.sources.resolver),
                    st.settings.effective_download_dir(),
                    Arc::clone(&st.runtime),
                )
            };
            let mut count = 0usize;
            for trk in tracks {
                let cb = make_on_update(w_pl.clone(), Arc::clone(&c_pl));
                if dl_mgr
                    .enqueue_track(trk, Arc::clone(&resolver), dir.clone(), &rt, cb)
                    .is_ok()
                {
                    count += 1;
                }
            }
            if let Some(win) = w_pl.upgrade() {
                trigger_toast(&win, &format!("Mengunduh {count} lagu dari playlist..."));
            }
        });

        let w_pause = weak.clone();
        let c_pause = Arc::clone(&ctrl);
        window.on_pause_download(move |track_key| {
            let st = c_pause.lock().unwrap();
            st.downloads.pause(track_key.as_str());
            if let Some(win) = w_pause.upgrade() {
                sync_downloads_to_ui(&win, &st);
            }
        });

        let w_res = weak.clone();
        let c_res = Arc::clone(&ctrl);
        window.on_resume_download(move |track_key| {
            let (dl_mgr, resolver, dir, rt) = {
                let st = c_res.lock().unwrap();
                (
                    st.downloads.clone(),
                    Arc::clone(&st.sources.resolver),
                    st.settings.effective_download_dir(),
                    Arc::clone(&st.runtime),
                )
            };
            let cb = make_on_update(w_res.clone(), Arc::clone(&c_res));
            let _ = dl_mgr.resume_or_retry(track_key.as_str(), resolver, dir, &rt, cb);
        });

        let w_can = weak.clone();
        let c_can = Arc::clone(&ctrl);
        window.on_cancel_download(move |track_key| {
            let st = c_can.lock().unwrap();
            st.downloads.cancel_and_remove(track_key.as_str(), true);
            if let Some(win) = w_can.upgrade() {
                sync_downloads_to_ui(&win, &st);
            }
        });

        let w_rem = weak.clone();
        let c_rem = Arc::clone(&ctrl);
        window.on_remove_download(move |track_key, delete_file| {
            let st = c_rem.lock().unwrap();
            st.downloads
                .cancel_and_remove(track_key.as_str(), delete_file);
            if let Some(win) = w_rem.upgrade() {
                sync_downloads_to_ui(&win, &st);
            }
        });

        let w_play = weak.clone();
        let c_play = Arc::clone(&ctrl);
        window.on_play_download(move |track_key| {
            let (trk_opt, resolver, rt, pb_ctrl, cancel) = {
                let mut st = c_play.lock().unwrap();
                let trk = st
                    .downloads
                    .snapshot()
                    .into_iter()
                    .find(|d| d.track_key == track_key.as_str())
                    .map(|d| d.track)
                    .or_else(|| find_track_by_key_anywhere(&st, track_key.as_str()));
                let cancel = CancellationToken::new();
                if let Some(old) = st.resolve_cancel.replace(cancel.clone()) {
                    old.cancel();
                }
                if let Some(ref t) = trk
                    && let Ok(mut q) = st.playback_ctrl.queue().lock()
                {
                    q.set_items(vec![t.clone()], 0);
                }
                (
                    trk,
                    Arc::clone(&st.sources.resolver),
                    Arc::clone(&st.runtime),
                    Arc::clone(&st.playback_ctrl),
                    cancel,
                )
            };
            if let Some(trk) = trk_opt {
                spawn_resolve_and_play(
                    trk,
                    resolver,
                    rt,
                    pb_ctrl,
                    w_play.clone(),
                    cancel,
                    Arc::clone(&c_play),
                );
            }
        });

        let w_browse = weak.clone();
        let c_browse = Arc::clone(&ctrl);
        window.on_browse_download_dir(move || {
            let cur_dir = c_browse
                .lock()
                .unwrap()
                .settings
                .effective_download_dir()
                .to_string_lossy()
                .into_owned();
            if let Some(selected) = pick_download_folder_dialog(&cur_dir) {
                let mut st = c_browse.lock().unwrap();
                st.settings.downloads.download_dir = selected;
                st.persist_settings();
                if let Some(win) = w_browse.upgrade() {
                    sync_downloads_to_ui(&win, &st);
                    trigger_toast(&win, "Folder unduhan diperbarui.");
                }
            }
        });

        let c_open = Arc::clone(&ctrl);
        window.on_open_download_dir(move || {
            let dir = c_open.lock().unwrap().settings.effective_download_dir();
            let _ = std::fs::create_dir_all(&dir);
            #[cfg(target_os = "windows")]
            {
                let _ = std::process::Command::new("explorer").arg(&dir).spawn();
            }
        });

        let w_pref = weak.clone();
        let c_pref = Arc::clone(&ctrl);
        window.on_toggle_prefer_offline(move || {
            let mut st = c_pref.lock().unwrap();
            st.settings.downloads.prefer_offline_playback =
                !st.settings.downloads.prefer_offline_playback;
            st.persist_settings();
            if let Some(win) = w_pref.upgrade() {
                sync_downloads_to_ui(&win, &st);
            }
        });

        let w_art = weak.clone();
        let c_art = Arc::clone(&ctrl);
        window.on_artist_clicked(move |name, artist_id| {
            spawn_open_artist_page(
                name.to_string(),
                artist_id.to_string(),
                Arc::clone(&c_art),
                w_art.clone(),
            );
        });

        let w_col = weak.clone();
        let c_col = Arc::clone(&ctrl);
        window.on_open_collection(move |browse_id, title, kind| {
            spawn_open_collection_page(
                browse_id.to_string(),
                title.to_string(),
                kind.to_string(),
                Arc::clone(&c_col),
                w_col.clone(),
            );
        });

        let w_aplay = weak.clone();
        let c_aplay = Arc::clone(&ctrl);
        window.on_play_artist_top(move |shuffle| {
            let (first, resolver, rt, pb_ctrl, cancel) = {
                let mut st = c_aplay.lock().unwrap();
                let mut list = st.current_artist_page_tracks.clone();
                if list.is_empty() {
                    return;
                }
                if shuffle {
                    st.shuffle_enabled = true;
                    if let Some(win) = w_aplay.upgrade() {
                        win.set_shuffle_enabled(true);
                    }
                }
                let first = list.first().cloned();
                let cancel = CancellationToken::new();
                if let Some(old) = st.resolve_cancel.replace(cancel.clone()) {
                    old.cancel();
                }
                if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                    q.set_items(std::mem::take(&mut list), 0);
                }
                (
                    first,
                    Arc::clone(&st.sources.resolver),
                    Arc::clone(&st.runtime),
                    Arc::clone(&st.playback_ctrl),
                    cancel,
                )
            };
            if let Some(trk) = first {
                spawn_resolve_and_play(
                    trk,
                    resolver,
                    rt,
                    pb_ctrl,
                    w_aplay.clone(),
                    cancel,
                    Arc::clone(&c_aplay),
                );
            }
        });

        let w_fol = weak.clone();
        let c_fol = Arc::clone(&ctrl);
        window.on_toggle_follow_artist(move || {
            if let Some(win) = w_fol.upgrade() {
                let mut model = win.get_artist_page();
                let key = model.name.to_string().to_ascii_lowercase();
                let mut st = c_fol.lock().unwrap();
                if st.followed_artists.contains(&key) {
                    st.followed_artists.remove(&key);
                    model.is_followed = false;
                } else {
                    st.followed_artists.insert(key);
                    model.is_followed = true;
                }
                win.set_artist_page(model);
            }
        });

        let w_cplay = weak.clone();
        let c_cplay = Arc::clone(&ctrl);
        window.on_play_collection(move |shuffle| {
            let (first, resolver, rt, pb_ctrl, cancel) = {
                let mut st = c_cplay.lock().unwrap();
                let mut list = st.current_collection_tracks.clone();
                if list.is_empty() {
                    return;
                }
                if shuffle {
                    st.shuffle_enabled = true;
                    if let Some(win) = w_cplay.upgrade() {
                        win.set_shuffle_enabled(true);
                    }
                }
                let first = list.first().cloned();
                let cancel = CancellationToken::new();
                if let Some(old) = st.resolve_cancel.replace(cancel.clone()) {
                    old.cancel();
                }
                if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                    q.set_items(std::mem::take(&mut list), 0);
                }
                (
                    first,
                    Arc::clone(&st.sources.resolver),
                    Arc::clone(&st.runtime),
                    Arc::clone(&st.playback_ctrl),
                    cancel,
                )
            };
            if let Some(trk) = first {
                spawn_resolve_and_play(
                    trk,
                    resolver,
                    rt,
                    pb_ctrl,
                    w_cplay.clone(),
                    cancel,
                    Arc::clone(&c_cplay),
                );
            }
        });

        let w_cdl = weak.clone();
        let c_cdl = Arc::clone(&ctrl);
        window.on_download_collection_all(move || {
            let (tracks, dl_mgr, resolver, dir, rt) = {
                let st = c_cdl.lock().unwrap();
                (
                    st.current_collection_tracks.clone(),
                    st.downloads.clone(),
                    Arc::clone(&st.sources.resolver),
                    st.settings.effective_download_dir(),
                    Arc::clone(&st.runtime),
                )
            };
            let mut count = 0usize;
            for trk in tracks {
                let cb = make_on_update(w_cdl.clone(), Arc::clone(&c_cdl));
                if dl_mgr
                    .enqueue_track(trk, Arc::clone(&resolver), dir.clone(), &rt, cb)
                    .is_ok()
                {
                    count += 1;
                }
            }
            if let Some(win) = w_cdl.upgrade() {
                trigger_toast(&win, &format!("Mengunduh {count} lagu dari koleksi..."));
            }
        });
    }

    // Debounced, cancellable source-aware search
    {
        window.on_trigger_page_transition(move || {
            trigger_page_transition();
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_search_changed(move |query| {
            let q = query.trim().to_string();
            let (generation, resolver, rt, cancel) = {
                let mut state = ctrl.lock().unwrap();
                state.search_query = q.clone();
                let generation = state.sources.cancel_search();
                if q.is_empty() {
                    state.sources.current_results.clear();
                    if let Some(win) = weak.upgrade() {
                        win.set_search_loading(false);
                        win.set_search_error(SharedString::default());
                        win.set_search_results(ModelRc::new(
                            VecModel::<SearchResultItem>::default(),
                        ));
                    }
                    trigger_search_transition(false);
                    return;
                }
                let cancel = CancellationToken::new();
                state.sources.search_cancel = Some(cancel.clone());
                state.settings.ui.last_search_query = q.clone();
                (
                    generation,
                    Arc::clone(&state.sources.resolver),
                    Arc::clone(&state.runtime),
                    cancel,
                )
            };

            if let Some(win) = weak.upgrade() {
                win.set_search_loading(true);
                win.set_search_error(SharedString::default());
            }
            trigger_search_transition(true);

            let weak_ui = weak.clone();
            let ctrl_weak = Arc::downgrade(&ctrl);
            rt.spawn(async move {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_millis(180)) => {}
                }
                if cancel.is_cancelled() {
                    return;
                }

                let outcome = resolver
                    .search_all(&q, &StreamRequest::default(), cancel.clone())
                    .await;
                if cancel.is_cancelled() {
                    return;
                }

                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ctrl_rc) = ctrl_weak.upgrade() else {
                        return;
                    };
                    let mut state = ctrl_rc.lock().unwrap();
                    if state.sources.search_generation != generation {
                        return;
                    }
                    if !outcome.tracks.is_empty() && !state.search_query.trim().is_empty() {
                        let _ = state.db.record_search(&state.search_query);
                        state.persist_settings();
                    }
                    let AppController {
                        settings,
                        sources,
                        artwork_pipeline,
                        runtime,
                        ..
                    } = &mut *state;
                    sources.current_results = outcome.tracks.clone();
                    sources.update_health_from_outcome(&outcome.errors, settings);
                    let art_cancel = sources
                        .search_cancel
                        .clone()
                        .unwrap_or_else(CancellationToken::new);

                    if let Some(win) = weak_ui.upgrade() {
                        win.set_search_loading(false);
                        if outcome.errors.is_empty() {
                            win.set_search_error(SharedString::default());
                        } else {
                            let summary: Vec<String> = outcome
                                .errors
                                .iter()
                                .map(|(id, e)| format!("{id}: {e}"))
                                .collect();
                            win.set_search_error(SharedString::from(summary.join(" · ")));
                        }
                        win.set_search_results(source_tracks_to_ui(&outcome.tracks));
                        spawn_search_artwork_loads(
                            &outcome.tracks,
                            artwork_pipeline.clone(),
                            runtime,
                            weak_ui.clone(),
                            art_cancel,
                        );
                        sync_sources_to_ui(&win, &state);
                        sync_search_history_to_ui(&win, &state);
                    }
                });
            });
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_delete_search_history_item(move |query| {
            let state = ctrl.lock().unwrap();
            let _ = state.db.delete_search_query(query.as_str());
            if let Some(win) = weak.upgrade() {
                sync_search_history_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_clear_search_history(move || {
            let state = ctrl.lock().unwrap();
            let _ = state.db.clear_search_history();
            if let Some(win) = weak.upgrade() {
                sync_search_history_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_play_search_played_item(move |idx| {
            let setup = {
                let mut state = ctrl.lock().unwrap();
                let Some(track) = state.search_played_tracks.get(idx as usize).cloned() else {
                    return;
                };
                if let Ok(mut q) = state.playback_ctrl.queue().lock() {
                    q.set_items(vec![track.clone()], 0);
                }
                if let Some(prev) = state.resolve_cancel.take() {
                    prev.cancel();
                }
                let cancel = CancellationToken::new();
                state.resolve_cancel = Some(cancel.clone());
                (
                    track,
                    Arc::clone(&state.sources.resolver),
                    Arc::clone(&state.runtime),
                    Arc::clone(&state.playback_ctrl),
                    cancel,
                )
            };
            if let Some(win) = weak.upgrade() {
                sync_queue_to_ui(&win, &ctrl.lock().unwrap());
            }
            let (track, resolver, rt, pb_ctrl, cancel) = setup;
            spawn_resolve_and_play(
                track,
                resolver,
                rt,
                pb_ctrl,
                weak.clone(),
                cancel,
                Arc::clone(&ctrl),
            );
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_discord_rpc(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.integrations.discord_rpc_enabled =
                !state.settings.integrations.discord_rpc_enabled;
            state
                .discord_rpc
                .update_config(build_discord_presence_config(&state.settings));
            state.persist_settings();
            let pb_snap = state.playback_ctrl.snapshot();
            sync_discord_presence(&state, &pb_snap);
            if let Some(win) = weak.upgrade() {
                sync_discord_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_reduced_motion(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.reduced_motion = !state.settings.performance.reduced_motion;
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_auto_power_saver_battery(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.auto_power_saver_on_battery =
                !state.settings.performance.auto_power_saver_on_battery;
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_cycle_renderer_backend(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.renderer_backend =
                match state.settings.performance.renderer_backend.as_str() {
                    "auto" => "femtovg",
                    "femtovg" => "skia",
                    "skia" => "software",
                    _ => "auto",
                }
                .to_string();
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
                trigger_toast(
                    &win,
                    "Renderer diperbarui — restart aplikasi untuk menerapkan",
                );
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_light_mode(move || {
            let mut state = ctrl.lock().unwrap();
            let next = !state.settings.performance.light_mode;
            state.settings.performance.light_mode = next;
            if next {
                // Force Shared mode, DSP off, and EcoQoS
                if state.settings.audio.bit_perfect_exclusive {
                    state.toggle_bit_perfect();
                }
                state.settings.audio.enhanced.enabled = false;
                state.dsp.eq.enabled = false;
                state.dsp.enhanced.enabled = false;
                state.push_dsp_config();
                #[cfg(windows)]
                perf_win::set_process_eco_qos(true);
            } else {
                #[cfg(windows)]
                perf_win::set_process_eco_qos(false);
            }
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                win.set_bit_perfect_exclusive(state.settings.audio.bit_perfect_exclusive);
                sync_performance_settings_to_ui(&win, &state);
                sync_eq_to_ui(&win, &state);
                trigger_toast(
                    &win,
                    if next {
                        "Mode ringan aktif (Shared, DSP mati, EcoQoS)"
                    } else {
                        "Mode ringan dimatikan"
                    },
                );
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_prefer_integrated_gpu(move || {
            let mut state = ctrl.lock().unwrap();
            let next = !state.settings.performance.prefer_integrated_gpu;
            state.settings.performance.prefer_integrated_gpu = next;
            #[cfg(windows)]
            perf_win::apply_integrated_gpu_preference(next);
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
                trigger_toast(&win, "Preferensi GPU disimpan (berlaku setelah restart)");
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_cycle_audio_priority(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.audio_priority =
                match state.settings.performance.audio_priority.as_str() {
                    "normal" => "high",
                    "high" => "pro",
                    _ => "normal",
                }
                .to_string();
            let prio = state.settings.performance.audio_priority.clone();
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
                trigger_toast(&win, &format!("Prioritas audio: {prio}"));
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_close_main_on_mini(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.close_main_on_mini =
                !state.settings.performance.close_main_on_mini;
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_start_in_background(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.start_in_background =
                !state.settings.performance.start_in_background;
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_cycle_close_action(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.close_action =
                match state.settings.performance.close_action.as_str() {
                    "ask" => "tray",
                    "tray" => "quit",
                    _ => "ask",
                }
                .to_string();
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_tray_notifications(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.tray_notifications =
                !state.settings.performance.tray_notifications;
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_hotkeys_enabled(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.hotkeys_enabled =
                !state.settings.performance.hotkeys_enabled;
            let enabled = state.settings.performance.hotkeys_enabled;
            state.persist_settings();
            #[cfg(windows)]
            sync_tray_snapshot(false);
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
                trigger_toast(
                    &win,
                    if enabled {
                        "Pintasan global diaktifkan (Ctrl+Alt+Spasi/Kanan/Kiri/M)"
                    } else {
                        "Pintasan global dimatikan"
                    },
                );
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_discord_show_cover(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.integrations.discord_show_cover =
                !state.settings.integrations.discord_show_cover;
            state
                .discord_rpc
                .update_config(build_discord_presence_config(&state.settings));
            state.persist_settings();
            let pb_snap = state.playback_ctrl.snapshot();
            sync_discord_presence(&state, &pb_snap);
            if let Some(win) = weak.upgrade() {
                sync_discord_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_reduced_motion(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.reduced_motion = !state.settings.performance.reduced_motion;
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_auto_power_saver_battery(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.auto_power_saver_on_battery =
                !state.settings.performance.auto_power_saver_on_battery;
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_cycle_renderer_backend(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.renderer_backend =
                match state.settings.performance.renderer_backend.as_str() {
                    "auto" => "femtovg",
                    "femtovg" => "skia",
                    "skia" => "software",
                    _ => "auto",
                }
                .to_string();
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
                trigger_toast(
                    &win,
                    "Renderer diperbarui — restart aplikasi untuk menerapkan",
                );
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_light_mode(move || {
            let mut state = ctrl.lock().unwrap();
            let next = !state.settings.performance.light_mode;
            state.settings.performance.light_mode = next;
            if next {
                // Force Shared mode, DSP off, and EcoQoS
                if state.settings.audio.bit_perfect_exclusive {
                    state.toggle_bit_perfect();
                }
                state.settings.audio.enhanced.enabled = false;
                state.dsp.eq.enabled = false;
                state.dsp.enhanced.enabled = false;
                state.push_dsp_config();
                #[cfg(windows)]
                perf_win::set_process_eco_qos(true);
            } else {
                #[cfg(windows)]
                perf_win::set_process_eco_qos(false);
            }
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                win.set_bit_perfect_exclusive(state.settings.audio.bit_perfect_exclusive);
                sync_performance_settings_to_ui(&win, &state);
                sync_eq_to_ui(&win, &state);
                trigger_toast(
                    &win,
                    if next {
                        "Mode ringan aktif (Shared, DSP mati, EcoQoS)"
                    } else {
                        "Mode ringan dimatikan"
                    },
                );
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_prefer_integrated_gpu(move || {
            let mut state = ctrl.lock().unwrap();
            let next = !state.settings.performance.prefer_integrated_gpu;
            state.settings.performance.prefer_integrated_gpu = next;
            #[cfg(windows)]
            perf_win::apply_integrated_gpu_preference(next);
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
                trigger_toast(&win, "Preferensi GPU disimpan (berlaku setelah restart)");
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_cycle_audio_priority(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.audio_priority =
                match state.settings.performance.audio_priority.as_str() {
                    "normal" => "high",
                    "high" => "pro",
                    _ => "normal",
                }
                .to_string();
            let prio = state.settings.performance.audio_priority.clone();
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
                trigger_toast(&win, &format!("Prioritas audio: {prio}"));
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_close_main_on_mini(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.close_main_on_mini =
                !state.settings.performance.close_main_on_mini;
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_start_in_background(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.start_in_background =
                !state.settings.performance.start_in_background;
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_cycle_close_action(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.close_action =
                match state.settings.performance.close_action.as_str() {
                    "ask" => "tray",
                    "tray" => "quit",
                    _ => "ask",
                }
                .to_string();
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_tray_notifications(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.tray_notifications =
                !state.settings.performance.tray_notifications;
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_hotkeys_enabled(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.hotkeys_enabled =
                !state.settings.performance.hotkeys_enabled;
            let enabled = state.settings.performance.hotkeys_enabled;
            state.persist_settings();
            #[cfg(windows)]
            sync_tray_snapshot(false);
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
                trigger_toast(
                    &win,
                    if enabled {
                        "Pintasan global diaktifkan (Ctrl+Alt+Spasi/Kanan/Kiri/M)"
                    } else {
                        "Pintasan global dimatikan"
                    },
                );
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_discord_hide_when_paused(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.integrations.discord_hide_when_paused =
                !state.settings.integrations.discord_hide_when_paused;
            state
                .discord_rpc
                .update_config(build_discord_presence_config(&state.settings));
            state.persist_settings();
            let pb_snap = state.playback_ctrl.snapshot();
            sync_discord_presence(&state, &pb_snap);
            if let Some(win) = weak.upgrade() {
                sync_discord_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_set_discord_status_display(move |mode| {
            let mut state = ctrl.lock().unwrap();
            let normalized = DiscordStatusDisplay::from_str_lossy(mode.as_str()).as_str();
            state.settings.integrations.discord_status_display = normalized.to_string();
            state
                .discord_rpc
                .update_config(build_discord_presence_config(&state.settings));
            state.persist_settings();
            let pb_snap = state.playback_ctrl.snapshot();
            sync_discord_presence(&state, &pb_snap);
            if let Some(win) = weak.upgrade() {
                sync_discord_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_reduced_motion(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.reduced_motion = !state.settings.performance.reduced_motion;
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_auto_power_saver_battery(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.auto_power_saver_on_battery =
                !state.settings.performance.auto_power_saver_on_battery;
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_cycle_renderer_backend(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.renderer_backend =
                match state.settings.performance.renderer_backend.as_str() {
                    "auto" => "femtovg",
                    "femtovg" => "skia",
                    "skia" => "software",
                    _ => "auto",
                }
                .to_string();
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
                trigger_toast(
                    &win,
                    "Renderer diperbarui — restart aplikasi untuk menerapkan",
                );
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_light_mode(move || {
            let mut state = ctrl.lock().unwrap();
            let next = !state.settings.performance.light_mode;
            state.settings.performance.light_mode = next;
            if next {
                // Force Shared mode, DSP off, and EcoQoS
                if state.settings.audio.bit_perfect_exclusive {
                    state.toggle_bit_perfect();
                }
                state.settings.audio.enhanced.enabled = false;
                state.dsp.eq.enabled = false;
                state.dsp.enhanced.enabled = false;
                state.push_dsp_config();
                #[cfg(windows)]
                perf_win::set_process_eco_qos(true);
            } else {
                #[cfg(windows)]
                perf_win::set_process_eco_qos(false);
            }
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                win.set_bit_perfect_exclusive(state.settings.audio.bit_perfect_exclusive);
                sync_performance_settings_to_ui(&win, &state);
                sync_eq_to_ui(&win, &state);
                trigger_toast(
                    &win,
                    if next {
                        "Mode ringan aktif (Shared, DSP mati, EcoQoS)"
                    } else {
                        "Mode ringan dimatikan"
                    },
                );
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_prefer_integrated_gpu(move || {
            let mut state = ctrl.lock().unwrap();
            let next = !state.settings.performance.prefer_integrated_gpu;
            state.settings.performance.prefer_integrated_gpu = next;
            #[cfg(windows)]
            perf_win::apply_integrated_gpu_preference(next);
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
                trigger_toast(&win, "Preferensi GPU disimpan (berlaku setelah restart)");
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_cycle_audio_priority(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.audio_priority =
                match state.settings.performance.audio_priority.as_str() {
                    "normal" => "high",
                    "high" => "pro",
                    _ => "normal",
                }
                .to_string();
            let prio = state.settings.performance.audio_priority.clone();
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
                trigger_toast(&win, &format!("Prioritas audio: {prio}"));
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_close_main_on_mini(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.close_main_on_mini =
                !state.settings.performance.close_main_on_mini;
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_start_in_background(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.start_in_background =
                !state.settings.performance.start_in_background;
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_cycle_close_action(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.close_action =
                match state.settings.performance.close_action.as_str() {
                    "ask" => "tray",
                    "tray" => "quit",
                    _ => "ask",
                }
                .to_string();
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_tray_notifications(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.tray_notifications =
                !state.settings.performance.tray_notifications;
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_hotkeys_enabled(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.performance.hotkeys_enabled =
                !state.settings.performance.hotkeys_enabled;
            let enabled = state.settings.performance.hotkeys_enabled;
            state.persist_settings();
            #[cfg(windows)]
            sync_tray_snapshot(false);
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
                trigger_toast(
                    &win,
                    if enabled {
                        "Pintasan global diaktifkan (Ctrl+Alt+Spasi/Kanan/Kiri/M)"
                    } else {
                        "Pintasan global dimatikan"
                    },
                );
            }
        });
    }

    // Track selection -> Populate queue, resolve stream, and start playback
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_select_search_result(move |idx| {
            let (track, resolver, rt, pb_ctrl, cancel) = {
                let mut state = ctrl.lock().unwrap();
                let Some(track) = state.sources.current_results.get(idx as usize).cloned() else {
                    return;
                };
                if let Ok(json) = serde_json::to_string(&track) {
                    let _ = state.db.record_search_played(&track.track_key, &json);
                    state
                        .search_played_tracks
                        .retain(|t| t.track_key != track.track_key);
                    state.search_played_tracks.insert(0, track.clone());
                    state.search_played_tracks.truncate(20);
                }
                if let Some(prev) = state.resolve_cancel.take() {
                    prev.cancel();
                }
                let cancel = CancellationToken::new();
                state.resolve_cancel = Some(cancel.clone());
                let results = state.sources.current_results.clone();
                if let Ok(mut q) = state.playback_ctrl.queue().lock() {
                    q.set_items(results, idx as usize);
                }
                (
                    track,
                    Arc::clone(&state.sources.resolver),
                    Arc::clone(&state.runtime),
                    Arc::clone(&state.playback_ctrl),
                    cancel,
                )
            };

            if let Some(win) = weak.upgrade() {
                let state = ctrl.lock().unwrap();
                sync_queue_to_ui(&win, &state);
                sync_search_history_to_ui(&win, &state);
            }

            spawn_resolve_and_play(
                track,
                resolver,
                rt,
                pb_ctrl,
                weak.clone(),
                cancel,
                Arc::clone(&ctrl),
            );
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_autoplay(move || {
            let mut st = ctrl.lock().unwrap();
            st.settings.audio.autoplay_enabled = !st.settings.audio.autoplay_enabled;
            st.persist_settings();
            let seed_vid = st.autoplay_seed_video_id.clone();
            let seed_ttl = st.autoplay_seed_title.clone();
            let need_fetch = st.settings.audio.autoplay_enabled
                && st.autoplay_queue.is_empty()
                && !seed_vid.is_empty();
            if let Some(win) = weak.upgrade() {
                sync_autoplay_to_ui(&win, &st);
            }
            drop(st);
            if need_fetch {
                spawn_autoplay_load(
                    seed_vid,
                    seed_ttl,
                    false,
                    None,
                    Arc::clone(&ctrl),
                    weak.clone(),
                );
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_refresh_autoplay(move || {
            let (vid, ttl) = {
                let st = ctrl.lock().unwrap();
                let cur = st
                    .playback_ctrl
                    .queue()
                    .lock()
                    .ok()
                    .and_then(|q| q.current().cloned());
                match cur {
                    Some(t) if !t.track_id.is_empty() => (t.track_id, t.title),
                    _ => (
                        st.autoplay_seed_video_id.clone(),
                        st.autoplay_seed_title.clone(),
                    ),
                }
            };
            if !vid.is_empty() {
                spawn_autoplay_load(vid, ttl, true, None, Arc::clone(&ctrl), weak.clone());
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_remove_manual_queue_item(move |idx| {
            let st = ctrl.lock().unwrap();
            if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                let _ = q.remove_at(idx as usize);
            }
            if let Some(win) = weak.upgrade() {
                sync_queue_to_ui(&win, &st);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_move_manual_queue_item(move |idx, delta| {
            let st = ctrl.lock().unwrap();
            if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                let from = idx as usize;
                let to_signed = idx as isize + delta as isize;
                let cur_idx = q.cursor().unwrap_or(0);
                if to_signed > cur_idx as isize && (to_signed as usize) < q.len() {
                    q.move_item(from, to_signed as usize);
                }
            }
            if let Some(win) = weak.upgrade() {
                sync_queue_to_ui(&win, &st);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_play_autoplay_item(move |idx| {
            let (track, resolver, rt, pb_ctrl, cancel, refill) = {
                let mut st = ctrl.lock().unwrap();
                let i = idx as usize;
                if i >= st.autoplay_queue.len() {
                    return;
                }
                let track = st.autoplay_queue.remove(i);
                if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                    q.append_and_advance(track.clone());
                }
                if let Some(prev) = st.resolve_cancel.take() {
                    prev.cancel();
                }
                let cancel = CancellationToken::new();
                st.resolve_cancel = Some(cancel.clone());
                let refill = if st.autoplay_queue.len() <= 5 {
                    st.autoplay_continuation.clone().map(|tok| {
                        (
                            st.autoplay_seed_video_id.clone(),
                            st.autoplay_seed_title.clone(),
                            tok,
                        )
                    })
                } else {
                    None
                };
                (
                    track,
                    Arc::clone(&st.sources.resolver),
                    Arc::clone(&st.runtime),
                    Arc::clone(&st.playback_ctrl),
                    cancel,
                    refill,
                )
            };
            if let Some(win) = weak.upgrade() {
                let state = ctrl.lock().unwrap();
                sync_queue_to_ui(&win, &state);
                sync_search_history_to_ui(&win, &state);
            }
            spawn_resolve_and_play(
                track,
                resolver,
                rt,
                pb_ctrl,
                weak.clone(),
                cancel,
                Arc::clone(&ctrl),
            );
            if let Some((vid, ttl, tok)) = refill {
                spawn_autoplay_load(vid, ttl, false, Some(tok), Arc::clone(&ctrl), weak.clone());
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_autoplay_play_next(move |idx| {
            let mut st = ctrl.lock().unwrap();
            let i = idx as usize;
            if i < st.autoplay_queue.len() {
                let track = st.autoplay_queue.remove(i);
                if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                    q.insert_after_current(track);
                }
            }
            if let Some(win) = weak.upgrade() {
                sync_queue_to_ui(&win, &st);
                trigger_toast(&win, "Akan diputar berikutnya");
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_autoplay_add_to_queue(move |idx| {
            let mut st = ctrl.lock().unwrap();
            let i = idx as usize;
            if i < st.autoplay_queue.len() {
                let track = st.autoplay_queue.remove(i);
                if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                    q.enqueue(track);
                }
            }
            if let Some(win) = weak.upgrade() {
                sync_queue_to_ui(&win, &st);
                trigger_toast(&win, "Ditambahkan ke antrean");
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_remove_autoplay_item(move |idx| {
            let mut st = ctrl.lock().unwrap();
            let i = idx as usize;
            if i < st.autoplay_queue.len() {
                st.autoplay_queue.remove(i);
            }
            if let Some(win) = weak.upgrade() {
                sync_autoplay_to_ui(&win, &st);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_select_queue_item(move |idx| {
            let (track, resolver, rt, pb_ctrl, cancel) = {
                let mut state = ctrl.lock().unwrap();
                let next_track = state
                    .playback_ctrl
                    .queue()
                    .lock()
                    .ok()
                    .and_then(|mut q| q.jump_to(idx as usize).cloned());
                let Some(track) = next_track else {
                    return;
                };
                if let Some(prev) = state.resolve_cancel.take() {
                    prev.cancel();
                }
                let cancel = CancellationToken::new();
                state.resolve_cancel = Some(cancel.clone());
                (
                    track,
                    Arc::clone(&state.sources.resolver),
                    Arc::clone(&state.runtime),
                    Arc::clone(&state.playback_ctrl),
                    cancel,
                )
            };
            if let Some(win) = weak.upgrade() {
                let state = ctrl.lock().unwrap();
                sync_queue_to_ui(&win, &state);
                sync_search_history_to_ui(&win, &state);
            }
            spawn_resolve_and_play(
                track,
                resolver,
                rt,
                pb_ctrl,
                weak.clone(),
                cancel,
                Arc::clone(&ctrl),
            );
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_autoplay(move || {
            let mut st = ctrl.lock().unwrap();
            st.settings.audio.autoplay_enabled = !st.settings.audio.autoplay_enabled;
            st.persist_settings();
            let seed_vid = st.autoplay_seed_video_id.clone();
            let seed_ttl = st.autoplay_seed_title.clone();
            let need_fetch = st.settings.audio.autoplay_enabled
                && st.autoplay_queue.is_empty()
                && !seed_vid.is_empty();
            if let Some(win) = weak.upgrade() {
                sync_autoplay_to_ui(&win, &st);
            }
            drop(st);
            if need_fetch {
                spawn_autoplay_load(
                    seed_vid,
                    seed_ttl,
                    false,
                    None,
                    Arc::clone(&ctrl),
                    weak.clone(),
                );
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_refresh_autoplay(move || {
            let (vid, ttl) = {
                let st = ctrl.lock().unwrap();
                let cur = st
                    .playback_ctrl
                    .queue()
                    .lock()
                    .ok()
                    .and_then(|q| q.current().cloned());
                match cur {
                    Some(t) if !t.track_id.is_empty() => (t.track_id, t.title),
                    _ => (
                        st.autoplay_seed_video_id.clone(),
                        st.autoplay_seed_title.clone(),
                    ),
                }
            };
            if !vid.is_empty() {
                spawn_autoplay_load(vid, ttl, true, None, Arc::clone(&ctrl), weak.clone());
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_remove_manual_queue_item(move |idx| {
            let st = ctrl.lock().unwrap();
            if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                let _ = q.remove_at(idx as usize);
            }
            if let Some(win) = weak.upgrade() {
                sync_queue_to_ui(&win, &st);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_move_manual_queue_item(move |idx, delta| {
            let st = ctrl.lock().unwrap();
            if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                let from = idx as usize;
                let to_signed = idx as isize + delta as isize;
                let cur_idx = q.cursor().unwrap_or(0);
                if to_signed > cur_idx as isize && (to_signed as usize) < q.len() {
                    q.move_item(from, to_signed as usize);
                }
            }
            if let Some(win) = weak.upgrade() {
                sync_queue_to_ui(&win, &st);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_play_autoplay_item(move |idx| {
            let (track, resolver, rt, pb_ctrl, cancel, refill) = {
                let mut st = ctrl.lock().unwrap();
                let i = idx as usize;
                if i >= st.autoplay_queue.len() {
                    return;
                }
                let track = st.autoplay_queue.remove(i);
                if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                    q.append_and_advance(track.clone());
                }
                if let Some(prev) = st.resolve_cancel.take() {
                    prev.cancel();
                }
                let cancel = CancellationToken::new();
                st.resolve_cancel = Some(cancel.clone());
                let refill = if st.autoplay_queue.len() <= 5 {
                    st.autoplay_continuation.clone().map(|tok| {
                        (
                            st.autoplay_seed_video_id.clone(),
                            st.autoplay_seed_title.clone(),
                            tok,
                        )
                    })
                } else {
                    None
                };
                (
                    track,
                    Arc::clone(&st.sources.resolver),
                    Arc::clone(&st.runtime),
                    Arc::clone(&st.playback_ctrl),
                    cancel,
                    refill,
                )
            };
            if let Some(win) = weak.upgrade() {
                let state = ctrl.lock().unwrap();
                sync_queue_to_ui(&win, &state);
                sync_search_history_to_ui(&win, &state);
            }
            spawn_resolve_and_play(
                track,
                resolver,
                rt,
                pb_ctrl,
                weak.clone(),
                cancel,
                Arc::clone(&ctrl),
            );
            if let Some((vid, ttl, tok)) = refill {
                spawn_autoplay_load(vid, ttl, false, Some(tok), Arc::clone(&ctrl), weak.clone());
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_autoplay_play_next(move |idx| {
            let mut st = ctrl.lock().unwrap();
            let i = idx as usize;
            if i < st.autoplay_queue.len() {
                let track = st.autoplay_queue.remove(i);
                if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                    q.insert_after_current(track);
                }
            }
            if let Some(win) = weak.upgrade() {
                sync_queue_to_ui(&win, &st);
                trigger_toast(&win, "Akan diputar berikutnya");
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_autoplay_add_to_queue(move |idx| {
            let mut st = ctrl.lock().unwrap();
            let i = idx as usize;
            if i < st.autoplay_queue.len() {
                let track = st.autoplay_queue.remove(i);
                if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                    q.enqueue(track);
                }
            }
            if let Some(win) = weak.upgrade() {
                sync_queue_to_ui(&win, &st);
                trigger_toast(&win, "Ditambahkan ke antrean");
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_remove_autoplay_item(move |idx| {
            let mut st = ctrl.lock().unwrap();
            let i = idx as usize;
            if i < st.autoplay_queue.len() {
                st.autoplay_queue.remove(i);
            }
            if let Some(win) = weak.upgrade() {
                sync_autoplay_to_ui(&win, &st);
            }
        });
    }

    // Addon Management callbacks
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_add_addon(move |url_input| {
            let raw = url_input.to_string();
            let (proxy_router, rt) = {
                let state = ctrl.lock().unwrap();
                (
                    Arc::clone(&state.sources.proxy_router),
                    Arc::clone(&state.runtime),
                )
            };

            if let Some(win) = weak.upgrade() {
                win.set_addon_busy(true);
                win.set_addon_status_message(SharedString::from("Fetching manifest..."));
            }

            let weak_ui = weak.clone();
            let ctrl_weak = Arc::downgrade(&ctrl);
            rt.spawn(async move {
                let res = discover_and_test_addon(raw, proxy_router).await;
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ctrl_rc) = ctrl_weak.upgrade() else {
                        return;
                    };
                    let mut state = ctrl_rc.lock().unwrap();
                    if let Some(win) = weak_ui.upgrade() {
                        win.set_addon_busy(false);
                        match res {
                            Ok((persisted, status)) => {
                                state
                                    .sources
                                    .addon_status
                                    .insert(persisted.id.clone(), status);
                                if let Some(existing) = state
                                    .settings
                                    .sources
                                    .addons
                                    .iter_mut()
                                    .find(|a| a.id == persisted.id)
                                {
                                    *existing = persisted;
                                } else {
                                    state.settings.sources.addons.push(persisted);
                                }
                                state.persist_settings();
                                let settings_clone = state.settings.clone();
                                state.sources.rebuild_resolver(&settings_clone);
                                win.set_addon_url_input(SharedString::default());
                                win.set_addon_status_message(SharedString::from(
                                    "Addon manifest verified and saved.",
                                ));
                                sync_sources_to_ui(&win, &state);
                            }
                            Err(err) => {
                                win.set_addon_status_message(SharedString::from(err));
                            }
                        }
                    }
                });
            });
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_addon_enabled(move |idx| {
            let mut state = ctrl.lock().unwrap();
            if let Some(addon) = state.settings.sources.addons.get_mut(idx as usize) {
                addon.enabled = !addon.enabled;
                state.persist_settings();
                let settings_clone = state.settings.clone();
                state.sources.rebuild_resolver(&settings_clone);
                if let Some(win) = weak.upgrade() {
                    sync_sources_to_ui(&win, &state);
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_move_addon(move |idx, delta| {
            let mut state = ctrl.lock().unwrap();
            if idx >= 0
                && state
                    .settings
                    .sources
                    .move_addon(idx as usize, delta as isize)
            {
                state.persist_settings();
                let settings_clone = state.settings.clone();
                state.sources.rebuild_resolver(&settings_clone);
                if let Some(win) = weak.upgrade() {
                    sync_sources_to_ui(&win, &state);
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_test_addon(move |idx| {
            let (url, proxy_router, rt) = {
                let state = ctrl.lock().unwrap();
                let Some(addon) = state.settings.sources.addons.get(idx as usize) else {
                    return;
                };
                (
                    addon.install_url.clone(),
                    Arc::clone(&state.sources.proxy_router),
                    Arc::clone(&state.runtime),
                )
            };

            let weak_ui = weak.clone();
            let ctrl_weak = Arc::downgrade(&ctrl);
            rt.spawn(async move {
                let res = discover_and_test_addon(url, proxy_router).await;
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ctrl_rc) = ctrl_weak.upgrade() else {
                        return;
                    };
                    let mut state = ctrl_rc.lock().unwrap();
                    match res {
                        Ok((persisted, status)) => {
                            state
                                .sources
                                .addon_status
                                .insert(persisted.id.clone(), status);
                            if let Some(slot) = state
                                .settings
                                .sources
                                .addons
                                .iter_mut()
                                .find(|a| a.id == persisted.id)
                            {
                                slot.name = persisted.name;
                                slot.version = persisted.version;
                                slot.description = persisted.description;
                                slot.auth_required = persisted.auth_required;
                            }
                            state.persist_settings();
                        }
                        Err(err) => {
                            if let Some(addon) = state.settings.sources.addons.get(idx as usize) {
                                let id = addon.id.clone();
                                state
                                    .sources
                                    .addon_status
                                    .entry(id)
                                    .or_default()
                                    .health_status = format!("Error: {err}");
                            }
                        }
                    }
                    if let Some(win) = weak_ui.upgrade() {
                        sync_sources_to_ui(&win, &state);
                    }
                });
            });
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_cycle_addon_quality(move |idx| {
            let mut state = ctrl.lock().unwrap();
            let Some(addon_id) = state
                .settings
                .sources
                .addons
                .get(idx as usize)
                .map(|a| a.id.clone())
            else {
                return;
            };
            let opts = state
                .sources
                .addon_status
                .get(&addon_id)
                .map(|s| s.quality_options.clone())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| {
                    vec![
                        "lossless".to_string(),
                        "high".to_string(),
                        "low".to_string(),
                    ]
                });
            if let Some(addon) = state.settings.sources.addons.get_mut(idx as usize) {
                let next_idx = addon
                    .picked_quality
                    .as_deref()
                    .and_then(|cur| opts.iter().position(|o| o == cur))
                    .map(|i| (i + 1) % opts.len())
                    .unwrap_or(0);
                addon.picked_quality = Some(opts[next_idx].clone());
                state.persist_settings();
                let settings_clone = state.settings.clone();
                state.sources.rebuild_resolver(&settings_clone);
                if let Some(win) = weak.upgrade() {
                    sync_sources_to_ui(&win, &state);
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_remove_addon(move |idx| {
            let mut state = ctrl.lock().unwrap();
            if (idx as usize) < state.settings.sources.addons.len() {
                let removed = state.settings.sources.addons.remove(idx as usize);
                state.sources.addon_status.remove(&removed.id);
                state.persist_settings();
                let settings_clone = state.settings.clone();
                state.sources.rebuild_resolver(&settings_clone);
                if let Some(win) = weak.upgrade() {
                    sync_sources_to_ui(&win, &state);
                }
            }
        });
    }

    // YouTube Music & Global Proxy controls
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_yt_enabled(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.sources.youtube_music_enabled =
                !state.settings.sources.youtube_music_enabled;
            state.sources.yt_health = if state.settings.sources.youtube_music_enabled {
                "Ready".to_string()
            } else {
                "Disabled".to_string()
            };
            state.persist_settings();
            let settings_clone = state.settings.clone();
            state.sources.rebuild_resolver(&settings_clone);
            if let Some(win) = weak.upgrade() {
                sync_sources_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_cycle_yt_proxy_mode(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.proxy.youtube_music.mode =
                cycle_proxy_mode(state.settings.proxy.youtube_music.mode);
            state.persist_settings();
            let settings_clone = state.settings.clone();
            state.sources.rebuild_resolver(&settings_clone);
            if let Some(win) = weak.upgrade() {
                sync_sources_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_connect_yt_account(move || {
            let weak_c = weak.clone();
            let ctrl_c = Arc::clone(&ctrl);
            let runtime = ctrl.lock().unwrap().runtime.clone();
            if let Some(win) = weak.upgrade() {
                win.set_yt_account_status(SharedString::from("Opening Google Sign-In WebView2..."));
            }
            runtime.spawn(async move {
                let res = crate::youtube_webview::open_google_login_window(
                    crate::youtube_webview::LoginWindowMode::SignIn,
                )
                .await;
                let status_msg = match res {
                    Ok(account) => {
                        let mut state = ctrl_c.lock().unwrap();
                        if let Err(e) = state.sources.yt_session_store.save(&account) {
                            Some(format!("Session save failed: {e}"))
                        } else {
                            state.sources.yt_auth.set_session(account.session.clone());
                            state.sources.yt_account = Some(account);
                            state.autoplay_cache.clear();
                            let settings_clone = state.settings.clone();
                            state.sources.rebuild_resolver(&settings_clone);
                            if let Some(cache) = HOME_FEED_CACHE.get()
                                && let Ok(mut guard) = cache.lock()
                            {
                                *guard = None;
                            }
                            None
                        }
                    }
                    Err(err) => Some(err),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = weak_c.upgrade() {
                        let should_refresh = status_msg.is_none();
                        {
                            let state = ctrl_c.lock().unwrap();
                            sync_sources_to_ui(&win, &state);
                            if let Some(msg) = status_msg {
                                win.set_yt_account_status(SharedString::from(msg));
                            }
                        }
                        if should_refresh {
                            win.set_home_error(SharedString::default());
                            win.set_home_loading(true);
                            trigger_toast(&win, "Berhasil terhubung");
                            spawn_account_profile_fetch(Arc::clone(&ctrl_c), weak_c.clone());
                            spawn_home_feed_load(Arc::clone(&ctrl_c), weak_c.clone(), true);
                        }
                    }
                });
            });
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_switch_yt_channel(move || {
            let weak_c = weak.clone();
            let ctrl_c = Arc::clone(&ctrl);
            let runtime = ctrl.lock().unwrap().runtime.clone();
            if let Some(win) = weak.upgrade() {
                win.set_yt_account_status(SharedString::from(
                    "Opening YouTube Music channel switcher...",
                ));
            }
            runtime.spawn(async move {
                let res = crate::youtube_webview::open_google_login_window(
                    crate::youtube_webview::LoginWindowMode::SwitchChannel,
                )
                .await;
                let status_msg = match res {
                    Ok(account) => {
                        let mut state = ctrl_c.lock().unwrap();
                        if let Err(e) = state.sources.yt_session_store.save(&account) {
                            Some(format!("Channel save failed: {e}"))
                        } else {
                            state.sources.yt_auth.set_session(account.session.clone());
                            state.sources.yt_account = Some(account);
                            state.autoplay_cache.clear();
                            let settings_clone = state.settings.clone();
                            state.sources.rebuild_resolver(&settings_clone);
                            if let Some(cache) = HOME_FEED_CACHE.get()
                                && let Ok(mut guard) = cache.lock()
                            {
                                *guard = None;
                            }
                            None
                        }
                    }
                    Err(err) => Some(err),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = weak_c.upgrade() {
                        let should_refresh = status_msg.is_none();
                        {
                            let state = ctrl_c.lock().unwrap();
                            sync_sources_to_ui(&win, &state);
                            if let Some(msg) = status_msg {
                                win.set_yt_account_status(SharedString::from(msg));
                            }
                        }
                        if should_refresh {
                            win.set_home_error(SharedString::default());
                            win.set_home_loading(true);
                            trigger_toast(&win, "Berhasil terhubung");
                            spawn_account_profile_fetch(Arc::clone(&ctrl_c), weak_c.clone());
                            spawn_home_feed_load(Arc::clone(&ctrl_c), weak_c.clone(), true);
                        }
                    }
                });
            });
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_validate_yt_account(move || {
            let weak_c = weak.clone();
            let (runtime, proxy_router, yt_auth) = {
                let st = ctrl.lock().unwrap();
                (
                    st.runtime.clone(),
                    Arc::clone(&st.sources.proxy_router),
                    Arc::clone(&st.sources.yt_auth),
                )
            };
            if let Some(win) = weak.upgrade() {
                win.set_yt_account_status(SharedString::from("Memvalidasi sesi YouTube Music..."));
            }
            runtime.spawn(async move {
                let client = bitchord_streaming::youtube::InnertubeClient::new(
                    proxy_router,
                    Arc::clone(&yt_auth),
                );
                let session = yt_auth.snapshot();
                let status = bitchord_streaming::youtube::YoutubeSessionStore::validate_live(
                    &client,
                    &session,
                    tokio_util::sync::CancellationToken::new(),
                )
                .await;
                let msg = match status {
                    bitchord_streaming::youtube::SessionValidationStatus::Valid => {
                        "Sesi valid (Innertube WEB_REMIX terautentikasi)".to_string()
                    }
                    bitchord_streaming::youtube::SessionValidationStatus::MissingSapisid => {
                        "Sesi tidak valid: cookie SAPISID tidak ditemukan".to_string()
                    }
                    bitchord_streaming::youtube::SessionValidationStatus::ExpiredOrRejected => {
                        "Sesi kedaluwarsa atau ditolak (HTTP 401), klik Hubungkan Ulang".to_string()
                    }
                    bitchord_streaming::youtube::SessionValidationStatus::NetworkError(e) => {
                        format!("Galat jaringan saat validasi: {e}")
                    }
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = weak_c.upgrade() {
                        win.set_yt_account_status(SharedString::from(msg));
                    }
                });
            });
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_disconnect_yt_account(move || {
            let mut state = ctrl.lock().unwrap();
            let _ = state.sources.yt_session_store.clear();
            state.sources.yt_account = None;
            state
                .sources
                .yt_auth
                .set_session(bitchord_streaming::youtube::InnertubeSession::default());
            let settings_clone = state.settings.clone();
            state.sources.rebuild_resolver(&settings_clone);
            if let Some(win) = weak.upgrade() {
                sync_sources_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_global_proxy(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.proxy.global.enabled = !state.settings.proxy.global.enabled;
            state.persist_settings();
            let settings_clone = state.settings.clone();
            state.sources.rebuild_resolver(&settings_clone);
            if let Some(win) = weak.upgrade() {
                sync_sources_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_cycle_global_proxy_protocol(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.proxy.global.protocol =
                cycle_proxy_protocol(state.settings.proxy.global.protocol);
            state.persist_settings();
            let settings_clone = state.settings.clone();
            state.sources.rebuild_resolver(&settings_clone);
            if let Some(win) = weak.upgrade() {
                sync_sources_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_save_global_proxy(move |host, port| {
            let mut state = ctrl.lock().unwrap();
            state.settings.proxy.global.host = host.trim().to_string();
            state.settings.proxy.global.port = port.trim().parse::<u16>().unwrap_or(0);
            state.persist_settings();
            let settings_clone = state.settings.clone();
            state.sources.rebuild_resolver(&settings_clone);
            if let Some(win) = weak.upgrade() {
                sync_sources_to_ui(&win, &state);
            }
        });
    }

    // Theme switching
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_theme(move || {
            let is_dark = ctrl.lock().unwrap().toggle_theme();
            if let Some(win) = weak.upgrade() {
                win.global::<ThemeTokens>().set_is_dark(is_dark);
                trigger_mesh_refresh();
            }
        });
    }

    // Side panels
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_panel(move |panel_id| {
            let target = parse_side_panel(panel_id.as_str());
            let next = ctrl.lock().unwrap().toggle_panel(target);
            if let Some(win) = weak.upgrade() {
                win.set_active_panel(SharedString::from(side_panel_to_str(next)));
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_close_panel(move || {
            let next = ctrl.lock().unwrap().close_panel();
            if let Some(win) = weak.upgrade() {
                win.set_active_panel(SharedString::from(side_panel_to_str(next)));
            }
        });
    }

    // Audio preferences & playback interface
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_bit_perfect(move || {
            let mut state = ctrl.lock().unwrap();
            let enabled = state.toggle_bit_perfect();
            if let Some(win) = weak.upgrade() {
                win.set_bit_perfect_exclusive(enabled);
                sync_audio_devices_to_ui(&win, &state);
                sync_playback_to_ui(&win, &state);
                sync_eq_to_ui(&win, &state);
                trigger_toast(&win, "Perangkat output diperbarui");
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_copy_settings_path(move || {
            let path_text = {
                let state = ctrl.lock().unwrap();
                state
                    .settings_path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "%APPDATA%\\BitChord\\settings.toml".to_string())
            };
            #[cfg(target_os = "windows")]
            {
                use std::io::Write;
                use std::os::windows::process::CommandExt;
                if let Ok(mut child) = std::process::Command::new("clip")
                    .creation_flags(0x0800_0000)
                    .stdin(std::process::Stdio::piped())
                    .spawn()
                {
                    if let Some(mut stdin) = child.stdin.take() {
                        let _ = stdin.write_all(path_text.as_bytes());
                    }
                    let _ = child.wait();
                }
            }
            if let Some(win) = weak.upgrade() {
                trigger_toast(&win, "Path konfigurasi disalin");
            }
        });
    }

    // Equalizer & DSP callbacks
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_switch_to_enhanced(move || {
            let mut state = ctrl.lock().unwrap();
            if state.settings.audio.bit_perfect_exclusive {
                let enabled = state.toggle_bit_perfect();
                if let Some(win) = weak.upgrade() {
                    win.set_bit_perfect_exclusive(enabled);
                    sync_audio_devices_to_ui(&win, &state);
                    sync_playback_to_ui(&win, &state);
                    sync_eq_to_ui(&win, &state);
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_eq_enabled(move || {
            let mut state = ctrl.lock().unwrap();
            state.dsp.eq.enabled = !state.dsp.eq.enabled;
            state.push_dsp_config();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_eq_mode(move || {
            let mut state = ctrl.lock().unwrap();
            let next = match state.dsp.eq.mode {
                EqMode::Parametric => EqMode::Graphic,
                EqMode::Graphic => EqMode::Parametric,
            };
            state.dsp.eq.set_mode(next);
            state.push_dsp_config();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_cycle_eq_preset(move || {
            let mut state = ctrl.lock().unwrap();
            let presets = EqPreset::all();
            let cur_idx = presets
                .iter()
                .position(|p| *p == state.dsp.eq.preset)
                .unwrap_or(0);
            let next_preset = presets[(cur_idx + 1) % (presets.len() - 1)]; // cycle built-in presets before Custom
            let was_enabled = state.dsp.eq.enabled;
            let mode = state.dsp.eq.mode;
            let auto_preamp = state.dsp.eq.auto_preamp;
            state.dsp.eq = EqConfig::from_preset(next_preset);
            state.dsp.eq.enabled = was_enabled;
            state.dsp.eq.mode = mode;
            state.dsp.eq.auto_preamp = auto_preamp;
            state.push_dsp_config();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_select_eq_preset(move |label| {
            let mut state = ctrl.lock().unwrap();
            let mode = state.dsp.eq.mode;
            let auto_preamp = state.dsp.eq.auto_preamp;
            if let Some(preset) = EqPreset::from_label(label.as_str()) {
                state.dsp.eq = EqConfig::from_preset(preset);
                state.dsp.eq.enabled = preset != EqPreset::Flat;
                state.dsp.eq.mode = mode;
                state.dsp.eq.auto_preamp = auto_preamp;
                if preset == EqPreset::BassStrong {
                    state.dsp.limiter.enabled = true;
                }
                state.push_dsp_config();
                if let Some(win) = weak.upgrade() {
                    sync_eq_to_ui(&win, &state);
                    trigger_toast(&win, &format!("Preset EQ: {}", preset.as_str()));
                }
                return;
            }
            if let Some(custom) = state
                .settings
                .audio
                .custom_eq_presets
                .iter()
                .find(|p| p.name == label.as_str())
                .cloned()
            {
                state.dsp.eq.enabled = true;
                state.dsp.eq.preset = EqPreset::Custom;
                for (i, band) in state.dsp.eq.bands.iter_mut().enumerate() {
                    if let Some(&g) = custom.gains_db.get(i) {
                        band.gain_db = g.clamp(-18.0, 18.0);
                    }
                }
                state.push_dsp_config();
                if let Some(win) = weak.upgrade() {
                    sync_eq_to_ui(&win, &state);
                    trigger_toast(&win, &format!("Preset Kustom: {}", custom.name));
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_convert_eq_to_parametric(move || {
            let mut state = ctrl.lock().unwrap();
            state.dsp.eq.set_mode(EqMode::Parametric);
            state.dsp.eq.enabled = true;
            state.push_dsp_config();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
                trigger_toast(&win, "Preset dikonversi ke mode Parametrik");
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_auto_eq_genre(move || {
            let mut state = ctrl.lock().unwrap();
            state.settings.audio.auto_eq_by_genre = !state.settings.audio.auto_eq_by_genre;
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_enhanced(move || {
            let mut state = ctrl.lock().unwrap();
            let mut turned_off_bp = false;
            if state.settings.audio.bit_perfect_exclusive {
                state.toggle_bit_perfect();
                state.dsp.enhanced.enabled = true;
                turned_off_bp = true;
            } else {
                state.dsp.enhanced.enabled = !state.dsp.enhanced.enabled;
            }
            if state.dsp.enhanced.enabled {
                state.dsp.limiter.enabled = true;
            }
            state.settings.audio.enhanced.enabled = state.dsp.enhanced.enabled;
            state.push_dsp_config();
            if let Some(win) = weak.upgrade() {
                win.set_bit_perfect_exclusive(state.settings.audio.bit_perfect_exclusive);
                sync_audio_devices_to_ui(&win, &state);
                sync_playback_to_ui(&win, &state);
                sync_eq_to_ui(&win, &state);
                if turned_off_bp {
                    trigger_toast(
                        &win,
                        "Mode Bit-perfect dimatikan untuk mengaktifkan Enhanced Audio",
                    );
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_set_enhanced_intensity(move |val| {
            let mut state = ctrl.lock().unwrap();
            let clamped = val.clamp(0.0, 1.0);
            state.dsp.enhanced.intensity = clamped;
            state.settings.audio.enhanced.intensity = clamped;
            state.push_dsp_config();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_set_enhanced_style(move |style_str| {
            let Some(style) = EnhancedStyle::from_label(style_str.as_str()) else {
                return;
            };
            let mut state = ctrl.lock().unwrap();
            let was_enabled = state.dsp.enhanced.enabled;
            let intensity = state.dsp.enhanced.intensity;
            let crossfeed = state.dsp.enhanced.crossfeed_level;
            let dyn_loud = state.dsp.enhanced.dynamic_loudness_enabled;
            let vol = state.settings.audio.volume;
            let mut next = EnhancedConfig::for_style(style, intensity);
            next.enabled = was_enabled;
            next.crossfeed_level = crossfeed;
            next.dynamic_loudness_enabled = dyn_loud;
            next.playback_volume = vol;
            state.dsp.enhanced = next;
            state.settings.audio.enhanced.style = style.as_str().to_string();
            state.settings.audio.enhanced.bass_enhancer = state.dsp.enhanced.bass_enhancer_enabled;
            state.settings.audio.enhanced.bass_reduce = state.dsp.enhanced.bass_reduce_enabled;
            state.settings.audio.enhanced.clarity_exciter =
                state.dsp.enhanced.clarity_exciter_enabled;
            state.settings.audio.enhanced.stereo_widener =
                state.dsp.enhanced.stereo_widener_enabled;
            state.push_dsp_config();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_enhanced_effect(move |eff| {
            let mut state = ctrl.lock().unwrap();
            match eff.as_str() {
                "bass" => {
                    state.dsp.enhanced.bass_enhancer_enabled =
                        !state.dsp.enhanced.bass_enhancer_enabled;
                    state.settings.audio.enhanced.bass_enhancer =
                        state.dsp.enhanced.bass_enhancer_enabled;
                }
                "clarity" => {
                    state.dsp.enhanced.clarity_exciter_enabled =
                        !state.dsp.enhanced.clarity_exciter_enabled;
                    state.settings.audio.enhanced.clarity_exciter =
                        state.dsp.enhanced.clarity_exciter_enabled;
                }
                "widener" => {
                    state.dsp.enhanced.stereo_widener_enabled =
                        !state.dsp.enhanced.stereo_widener_enabled;
                    state.settings.audio.enhanced.stereo_widener =
                        state.dsp.enhanced.stereo_widener_enabled;
                }
                "loudness" => {
                    state.dsp.enhanced.dynamic_loudness_enabled =
                        !state.dsp.enhanced.dynamic_loudness_enabled;
                    state.settings.audio.enhanced.dynamic_loudness =
                        state.dsp.enhanced.dynamic_loudness_enabled;
                }
                _ => {}
            }
            state.push_dsp_config();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_cycle_enhanced_crossfeed(move || {
            let mut state = ctrl.lock().unwrap();
            let next = match state.dsp.enhanced.crossfeed_level {
                CrossfeedLevel::Off => CrossfeedLevel::Light,
                CrossfeedLevel::Light => CrossfeedLevel::Medium,
                CrossfeedLevel::Medium => CrossfeedLevel::Strong,
                CrossfeedLevel::Strong => CrossfeedLevel::Off,
            };
            state.dsp.enhanced.crossfeed_level = next;
            state.settings.audio.enhanced.crossfeed = next.as_str().to_string();
            state.push_dsp_config();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_ab_compare(move || {
            let mut state = ctrl.lock().unwrap();
            state.dsp.enhanced.ab_compare_bypass = !state.dsp.enhanced.ab_compare_bypass;
            state.push_dsp_config();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_reset_eq(move || {
            let mut state = ctrl.lock().unwrap();
            let was_enabled = state.dsp.eq.enabled;
            state.dsp.eq = EqConfig::from_preset(EqPreset::Flat);
            state.dsp.eq.enabled = was_enabled;
            state.autoeq_status.clear();
            state.push_dsp_config();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_auto_preamp(move || {
            let mut state = ctrl.lock().unwrap();
            state.dsp.eq.auto_preamp = !state.dsp.eq.auto_preamp;
            state.push_dsp_config();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_set_preamp_db(move |db| {
            let mut state = ctrl.lock().unwrap();
            state.dsp.eq.auto_preamp = false;
            state.dsp.eq.preamp_db = db.clamp(-24.0, 12.0);
            state.push_dsp_config();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_band_enabled(move |idx| {
            let mut state = ctrl.lock().unwrap();
            if let Some(b) = state.dsp.eq.bands.get_mut(idx as usize) {
                b.enabled = !b.enabled;
                state.dsp.eq.preset = EqPreset::Custom;
                state.push_dsp_config();
                if let Some(win) = weak.upgrade() {
                    sync_eq_to_ui(&win, &state);
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_cycle_band_filter(move |idx| {
            let mut state = ctrl.lock().unwrap();
            if let Some(b) = state.dsp.eq.bands.get_mut(idx as usize) {
                b.filter_type = match b.filter_type {
                    FilterType::Peaking => FilterType::LowShelf,
                    FilterType::LowShelf => FilterType::HighShelf,
                    FilterType::HighShelf => FilterType::HighPass,
                    FilterType::HighPass => FilterType::LowPass,
                    FilterType::LowPass => FilterType::Notch,
                    FilterType::Notch => FilterType::Peaking,
                };
                state.dsp.eq.preset = EqPreset::Custom;
                state.push_dsp_config();
                if let Some(win) = weak.upgrade() {
                    sync_eq_to_ui(&win, &state);
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_update_band(move |idx, freq, gain, q| {
            let mut state = ctrl.lock().unwrap();
            if let Some(b) = state.dsp.eq.bands.get_mut(idx as usize) {
                b.frequency_hz = freq.clamp(10.0, 22_000.0);
                b.gain_db = gain.clamp(-24.0, 24.0);
                b.q = q.clamp(0.1, 24.0);
                state.dsp.eq.preset = EqPreset::Custom;
                state.push_dsp_config();
                if let Some(win) = weak.upgrade() {
                    sync_eq_to_ui(&win, &state);
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_loudness(move || {
            let mut state = ctrl.lock().unwrap();
            state.dsp.loudness.enabled = !state.dsp.loudness.enabled;
            state.push_dsp_config();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_limiter(move || {
            let mut state = ctrl.lock().unwrap();
            state.dsp.limiter.enabled = !state.dsp.limiter.enabled;
            state.push_dsp_config();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_crossfade(move || {
            let mut state = ctrl.lock().unwrap();
            state.dsp.crossfade.enabled = !state.dsp.crossfade.enabled;
            state.push_dsp_config();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_import_autoeq(move |text| {
            let mut state = ctrl.lock().unwrap();
            match parse_autoeq_peq(&text) {
                Ok(cfg) => {
                    state.dsp.eq = cfg;
                    state.autoeq_status = "AutoEQ PEQ imported cleanly.".to_string();
                    state.push_dsp_config();
                }
                Err(err) => {
                    state.autoeq_status = format!("AutoEQ import failed: {err}");
                }
            }
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_pick_autoeq_file(move || {
            let w = weak.clone();
            let c = Arc::clone(&ctrl);
            std::thread::spawn(move || {
                #[cfg(target_os = "windows")]
                let selected_path = {
                    let ps = r#"Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.OpenFileDialog; $d.Filter = 'AutoEQ / JSON (*.txt;*.json)|*.txt;*.json|All Files (*.*)|*.*'; if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { Write-Output $d.FileName }"#;
                    std::process::Command::new("powershell")
                        .args(["-NoProfile", "-STA", "-Command", ps])
                        .output()
                        .ok()
                        .and_then(|o| String::from_utf8(o.stdout).ok())
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                };
                #[cfg(not(target_os = "windows"))]
                let selected_path: Option<String> = None;

                let Some(path) = selected_path else {
                    return;
                };
                let Ok(content) = std::fs::read_to_string(&path) else {
                    return;
                };
                let _ = slint::invoke_from_event_loop(move || {
                    let mut state = c.lock().unwrap();
                    if path.to_ascii_lowercase().ends_with(".json")
                        && let Ok(parsed) = serde_json::from_str::<PersistedEqProfile>(&content)
                    {
                        state.dsp.eq.enabled = parsed.enabled;
                        state.dsp.eq.mode = if parsed.graphic_mode {
                            EqMode::Graphic
                        } else {
                            EqMode::Parametric
                        };
                        state.dsp.eq.preamp_db = parsed.preamp_db;
                        state.dsp.eq.auto_preamp = parsed.auto_preamp;
                        for (i, b) in parsed.bands.iter().enumerate() {
                            if let Some(target) = state.dsp.eq.bands.get_mut(i) {
                                target.enabled = b.enabled;
                                target.frequency_hz = b.frequency_hz;
                                target.gain_db = b.gain_db;
                                target.q = b.q;
                            }
                        }
                        state.autoeq_status = format!("Profil JSON diimpor dari {}", path);
                        state.push_dsp_config();
                    } else {
                        match parse_autoeq_peq(&content) {
                            Ok(cfg) => {
                                state.dsp.eq = cfg;
                                state.autoeq_status =
                                    format!("AutoEQ PEQ diimpor dari {}", path);
                                state.push_dsp_config();
                            }
                            Err(err) => {
                                state.autoeq_status = format!("Gagal impor file: {err}");
                            }
                        }
                    }
                    if let Some(win) = w.upgrade() {
                        sync_eq_to_ui(&win, &state);
                    }
                });
            });
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_save_custom_eq_preset(move |name| {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                if let Some(win) = weak.upgrade() {
                    trigger_toast(&win, "Masukkan nama preset terlebih dahulu");
                }
                return;
            }
            let mut state = ctrl.lock().unwrap();
            let gains: Vec<f32> = state.dsp.eq.bands.iter().map(|b| b.gain_db).collect();
            if let Some(existing) = state
                .settings
                .audio
                .custom_eq_presets
                .iter_mut()
                .find(|p| p.name.eq_ignore_ascii_case(trimmed))
            {
                existing.gains_db = gains;
            } else {
                state
                    .settings
                    .audio
                    .custom_eq_presets
                    .push(bitchord_settings::CustomEqPreset {
                        name: trimmed.to_string(),
                        gains_db: gains,
                    });
            }
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
                trigger_toast(&win, &format!("Preset '{trimmed}' disimpan"));
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_rename_custom_eq_preset(move |new_name| {
            let trimmed = new_name.trim();
            if trimmed.is_empty() {
                if let Some(win) = weak.upgrade() {
                    trigger_toast(&win, "Masukkan nama baru untuk preset");
                }
                return;
            }
            let mut state = ctrl.lock().unwrap();
            if let Some(last) = state.settings.audio.custom_eq_presets.last_mut() {
                last.name = trimmed.to_string();
                state.persist_settings();
                if let Some(win) = weak.upgrade() {
                    sync_eq_to_ui(&win, &state);
                    trigger_toast(&win, &format!("Preset diganti nama menjadi '{trimmed}'"));
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_duplicate_custom_eq_preset(move |name| {
            let mut state = ctrl.lock().unwrap();
            let base = if name.trim().is_empty() {
                format!("{} Salinan", state.dsp.eq.preset.as_str())
            } else {
                format!("{} Salinan", name.trim())
            };
            let gains: Vec<f32> = state.dsp.eq.bands.iter().map(|b| b.gain_db).collect();
            state
                .settings
                .audio
                .custom_eq_presets
                .push(bitchord_settings::CustomEqPreset {
                    name: base.clone(),
                    gains_db: gains,
                });
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
                trigger_toast(&win, &format!("Preset diduplikat: '{base}'"));
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_delete_custom_eq_preset(move |name| {
            let mut state = ctrl.lock().unwrap();
            let before = state.settings.audio.custom_eq_presets.len();
            state
                .settings
                .audio
                .custom_eq_presets
                .retain(|p| p.name != name.as_str());
            let removed = state.settings.audio.custom_eq_presets.len() < before;
            if !removed && !state.settings.audio.custom_eq_presets.is_empty() {
                state.settings.audio.custom_eq_presets.pop();
            }
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_eq_to_ui(&win, &state);
                trigger_toast(&win, "Preset kustom dihapus");
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_export_eq_json(move || {
            let state = ctrl.lock().unwrap();
            let profile = PersistedEqProfile {
                enabled: state.dsp.eq.enabled,
                graphic_mode: state.dsp.eq.mode == EqMode::Graphic,
                preset: state.dsp.eq.preset.as_str().to_string(),
                preamp_db: state.dsp.eq.preamp_db,
                auto_preamp: state.dsp.eq.auto_preamp,
                iem_model: None,
                target_curve: None,
                bands: state
                    .dsp
                    .eq
                    .bands
                    .iter()
                    .map(|b| PersistedEqBand {
                        enabled: b.enabled,
                        filter_type: b.filter_type.as_str().to_string(),
                        frequency_hz: b.frequency_hz,
                        gain_db: b.gain_db,
                        q: b.q,
                    })
                    .collect(),
            };
            let out_dir = crate::diagnostics::rustcord_log_dir()
                .parent()
                .map(|p| p.join("eq_export.json"))
                .unwrap_or_else(|| std::env::temp_dir().join("rustcord_eq_export.json"));
            if let Ok(json) = serde_json::to_string_pretty(&profile)
                && std::fs::write(&out_dir, json).is_ok()
                && let Some(win) = weak.upgrade()
            {
                trigger_toast(&win, &format!("EQ diekspor ke {}", out_dir.display()));
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_import_eq_json(move |json_text| {
            let mut state = ctrl.lock().unwrap();
            if let Ok(parsed) = serde_json::from_str::<PersistedEqProfile>(&json_text) {
                state.dsp.eq.enabled = parsed.enabled;
                state.dsp.eq.mode = if parsed.graphic_mode {
                    EqMode::Graphic
                } else {
                    EqMode::Parametric
                };
                state.dsp.eq.preamp_db = parsed.preamp_db;
                state.dsp.eq.auto_preamp = parsed.auto_preamp;
                for (i, b) in parsed.bands.iter().enumerate() {
                    if let Some(target) = state.dsp.eq.bands.get_mut(i) {
                        target.enabled = b.enabled;
                        target.frequency_hz = b.frequency_hz;
                        target.gain_db = b.gain_db;
                        target.q = b.q;
                    }
                }
                state.autoeq_status = "Profil EQ JSON berhasil diimpor.".to_string();
                state.push_dsp_config();
                if let Some(win) = weak.upgrade() {
                    sync_eq_to_ui(&win, &state);
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_refresh_audio_devices(move || {
            let state = ctrl.lock().unwrap();
            if let Some(win) = weak.upgrade() {
                win.set_bit_perfect_exclusive(state.settings.audio.bit_perfect_exclusive);
                sync_audio_devices_to_ui(&win, &state);
                sync_playback_to_ui(&win, &state);
                sync_eq_to_ui(&win, &state);
                trigger_toast(&win, "Perangkat output diperbarui");
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_select_audio_device(move |dev_id| {
            let mut state = ctrl.lock().unwrap();
            let next_device = if dev_id.trim().is_empty() {
                None
            } else {
                Some(dev_id.to_string())
            };
            state.select_audio_device(next_device);
            if let Some(win) = weak.upgrade() {
                win.set_bit_perfect_exclusive(state.settings.audio.bit_perfect_exclusive);
                sync_audio_devices_to_ui(&win, &state);
                sync_playback_to_ui(&win, &state);
                sync_eq_to_ui(&win, &state);
                trigger_toast(&win, "Perangkat output diperbarui");
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_volume_changed(move |vol| {
            let mut state = ctrl.lock().unwrap();
            let clamped = state.set_volume(vol);
            if let Some(win) = weak.upgrade() {
                win.set_volume(clamped);
                win.set_muted(state.settings.audio.muted);
            }
            let muted_now = state.settings.audio.muted;
            UI_MOTION.with(|m| {
                if let Some(mini) = m.borrow().mini_ui.as_ref().and_then(|w| w.upgrade()) {
                    mini.set_volume(clamped);
                    mini.set_muted(muted_now);
                }
            });
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_mute(move || {
            let muted = ctrl.lock().unwrap().toggle_mute();
            if let Some(win) = weak.upgrade() {
                win.set_muted(muted);
            }
            UI_MOTION.with(|m| {
                if let Some(mini) = m.borrow().mini_ui.as_ref().and_then(|w| w.upgrade()) {
                    mini.set_muted(muted);
                }
            });
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_play(move || {
            let re_resolve = {
                let mut state = ctrl.lock().unwrap();
                let pb_snap = state.playback_ctrl.snapshot();
                let needs_reload = matches!(
                    pb_snap.state,
                    PlaybackState::Idle | PlaybackState::Ended | PlaybackState::Error(_)
                ) || pb_snap.current_track.is_none();
                if needs_reload {
                    let cur_track = state
                        .playback_ctrl
                        .queue()
                        .lock()
                        .ok()
                        .and_then(|q| q.current().cloned());
                    if let Some(trk) = cur_track {
                        state.consecutive_resolve_failures = 0;
                        if let Some(prev_c) = state.resolve_cancel.take() {
                            prev_c.cancel();
                        }
                        let cancel = CancellationToken::new();
                        state.resolve_cancel = Some(cancel.clone());
                        Some((
                            trk,
                            Arc::clone(&state.sources.resolver),
                            Arc::clone(&state.runtime),
                            Arc::clone(&state.playback_ctrl),
                            cancel,
                        ))
                    } else {
                        state.playback.dispatch(PlaybackCommand::TogglePlayPause);
                        if let Some(win) = weak.upgrade() {
                            sync_playback_to_ui(&win, &state);
                        }
                        None
                    }
                } else {
                    state.playback.dispatch(PlaybackCommand::TogglePlayPause);
                    if let Some(win) = weak.upgrade() {
                        sync_playback_to_ui(&win, &state);
                    }
                    None
                }
            };
            if let Some((trk, resolver, rt, pb_ctrl, cancel)) = re_resolve {
                tracing::info!(target: "rustcord::playback", title = %trk.title, "[PLAYBACK] Play recovery re-resolving current queue track");
                spawn_resolve_and_play(
                    trk,
                    resolver,
                    rt,
                    pb_ctrl,
                    weak.clone(),
                    cancel,
                    Arc::clone(&ctrl),
                );
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_previous_track(move || {
            let prev = {
                let mut state = ctrl.lock().unwrap();
                let pos = state.playback_ctrl.snapshot().position_secs;
                if pos > 3.0 {
                    state.playback.dispatch(PlaybackCommand::PreviousTrack);
                    return;
                }
                let prev_track = state
                    .playback_ctrl
                    .queue()
                    .lock()
                    .ok()
                    .and_then(|mut q| q.move_previous().cloned());
                let Some(track) = prev_track else {
                    state.playback.dispatch(PlaybackCommand::PreviousTrack);
                    return;
                };
                if let Some(prev_c) = state.resolve_cancel.take() {
                    prev_c.cancel();
                }
                let cancel = CancellationToken::new();
                state.resolve_cancel = Some(cancel.clone());
                (
                    track,
                    Arc::clone(&state.sources.resolver),
                    Arc::clone(&state.runtime),
                    Arc::clone(&state.playback_ctrl),
                    cancel,
                )
            };
            if let Some(win) = weak.upgrade() {
                let state = ctrl.lock().unwrap();
                sync_queue_to_ui(&win, &state);
                sync_search_history_to_ui(&win, &state);
            }
            spawn_resolve_and_play(
                prev.0,
                prev.1,
                prev.2,
                prev.3,
                weak.clone(),
                prev.4,
                Arc::clone(&ctrl),
            );
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_next_track(move || {
            let next = {
                let mut state = ctrl.lock().unwrap();
                let repeat = state.repeat_mode;
                let shuffle = state.shuffle_enabled;
                let ap_enabled = state.settings.audio.autoplay_enabled;
                let pb_queue = Arc::clone(state.playback_ctrl.queue());
                let (next_track, need_refill) = if let Ok(mut q) = pb_queue.lock() {
                    select_next_track_with_autoplay(
                        &mut q,
                        &mut state.autoplay_queue,
                        repeat,
                        shuffle,
                        ap_enabled,
                    )
                } else {
                    (None, false)
                };
                let Some(track) = next_track else {
                    tracing::info!(target: "rustcord::playback", "[PLAYBACK] Next requested at end of queue");
                    state.playback.dispatch(PlaybackCommand::NextTrack);
                    if let Some(win) = weak.upgrade() {
                        trigger_toast(&win, "Antrean selesai");
                    }
                    return;
                };
                tracing::info!(target: "rustcord::playback", next_title = %track.title, "[PLAYBACK] Next track selected");
                if let Some(prev_c) = state.resolve_cancel.take() {
                    prev_c.cancel();
                }
                let cancel = CancellationToken::new();
                state.resolve_cancel = Some(cancel.clone());
                let refill = if need_refill {
                    state.autoplay_continuation.clone().map(|tok| {
                        (
                            state.autoplay_seed_video_id.clone(),
                            state.autoplay_seed_title.clone(),
                            tok,
                        )
                    })
                } else {
                    None
                };
                (
                    track,
                    Arc::clone(&state.sources.resolver),
                    Arc::clone(&state.runtime),
                    Arc::clone(&state.playback_ctrl),
                    cancel,
                    refill,
                )
            };
            if let Some(win) = weak.upgrade() {
                let state = ctrl.lock().unwrap();
                sync_queue_to_ui(&win, &state);
                sync_search_history_to_ui(&win, &state);
            }
            spawn_resolve_and_play(
                next.0,
                next.1,
                next.2,
                next.3,
                weak.clone(),
                next.4,
                Arc::clone(&ctrl),
            );
            if let Some((vid, ttl, tok)) = next.5 {
                spawn_autoplay_load(vid, ttl, false, Some(tok), Arc::clone(&ctrl), weak.clone());
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_shuffle(move || {
            let mut state = ctrl.lock().unwrap();
            state.shuffle_enabled = !state.shuffle_enabled;
            state.playback.dispatch(PlaybackCommand::ToggleShuffle);
            if let Some(win) = weak.upgrade() {
                win.set_shuffle_enabled(state.shuffle_enabled);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_cycle_repeat(move || {
            let mut state = ctrl.lock().unwrap();
            state.repeat_mode = (state.repeat_mode + 1) % 3;
            state.playback.dispatch(PlaybackCommand::CycleRepeat);
            if let Some(win) = weak.upgrade() {
                win.set_repeat_mode(state.repeat_mode);
            }
        });
    }

    {
        let ctrl = Arc::clone(&controller);
        let weak_seek = window.as_weak();
        window.on_seek_requested(move |ratio| {
            let clamped = ratio.clamp(0.0, 1.0);
            {
                let st = ctrl.lock().unwrap();
                st.playback
                    .dispatch(PlaybackCommand::SeekNormalized(clamped));
                let mut pb_snap = st.playback_ctrl.snapshot();
                if let Some(dur) = pb_snap.duration_secs.filter(|&d| d > 0.0) {
                    pb_snap.position_secs = f64::from(clamped) * dur;
                }
                sync_discord_presence(&st, &pb_snap);
            }
            let (elapsed_est, mini_opt) = UI_MOTION.with(|m| {
                let mut g = m.borrow_mut();
                let dur = g.progress_interp.duration_secs;
                let playing = g.progress_interp.is_playing;
                g.progress_interp
                    .sync_snapshot_with_seek(clamped, dur, playing, true);
                g.last_lyric_elapsed_secs = g.progress_interp.elapsed_secs;
                (
                    g.progress_interp.elapsed_secs,
                    g.mini_ui.as_ref().and_then(|w| w.upgrade()),
                )
            });
            if let Some(win) = weak_seek.upgrade() {
                win.set_progress(clamped);
                sync_active_lyric(&win, mini_opt.as_ref(), elapsed_est, true, "seek");
            }
        });
    }

    // Periodic UI sync for playback progress, queue auto-advance, and audio output diagnostics
    let lyric_sync_timer = slint::Timer::default();
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let mut unfocused_lyric_tick: u8 = 0;
        lyric_sync_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(125),
            move || {
                let Some(win) = weak.upgrade() else {
                    return;
                };
                if win.window().is_minimized() || !win.window().is_visible() {
                    return;
                }
                if !win.get_window_focused() {
                    if win.get_light_mode() {
                        return;
                    }
                    unfocused_lyric_tick = unfocused_lyric_tick.wrapping_add(1);
                    if !unfocused_lyric_tick.is_multiple_of(2) {
                        return;
                    }
                }
                if !win.get_is_playing()
                    || !win.get_lyrics_synced()
                    || win.get_lyrics_lines().row_count() == 0
                {
                    return;
                }
                let mini_open = UI_MOTION.with(|m| m.borrow().mini_ui.is_some());
                let lyrics_visible = win.get_active_panel().as_str() == "lyrics"
                    || win.get_fullscreen_open()
                    || mini_open;
                if !lyrics_visible {
                    return;
                }
                let snap = {
                    let Ok(st) = ctrl.try_lock() else {
                        return;
                    };
                    st.playback_ctrl.snapshot()
                };
                if snap.current_track.is_none() {
                    return;
                }
                let live_pos = snap.position_secs.max(0.0) as f32;
                let (elapsed_est, mini_opt) = UI_MOTION.with(|m| {
                    let g = m.borrow();
                    let est = if (g.progress_interp.elapsed_secs - live_pos).abs() > 0.35 {
                        live_pos
                    } else {
                        g.progress_interp.elapsed_secs.max(live_pos)
                    };
                    (est, g.mini_ui.as_ref().and_then(|w| w.upgrade()))
                });
                sync_active_lyric(&win, mini_opt.as_ref(), elapsed_est, false, "lyric_timer");
            },
        );
    }

    let playback_timer = slint::Timer::default();
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let mut last_ui_artwork_key: Option<String> = None;
        let mut unfocused_pb_tick: u8 = 0;
        playback_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(250),
            move || {
                let Some(win) = weak.upgrade() else {
                    return;
                };
                let ui_hidden = win.window().is_minimized() || !win.window().is_visible();
                #[cfg(windows)]
                let focused_now = if ui_hidden {
                    false
                } else {
                    frameless_win::is_window_focused()
                };
                #[cfg(not(windows))]
                let focused_now = !ui_hidden;
                #[cfg(windows)]
                {
                    let want_eco = ui_hidden || !focused_now || win.get_light_mode();
                    perf_win::set_process_eco_qos(want_eco);
                }
                let skip_unfocused_ui = if !ui_hidden && !focused_now {
                    if win.get_light_mode() {
                        true
                    } else {
                        unfocused_pb_tick = unfocused_pb_tick.wrapping_add(1);
                        !unfocused_pb_tick.is_multiple_of(2)
                    }
                } else {
                    false
                };
                let mut restore_artwork: Option<(
                    SourceTrack,
                    ArtworkPipeline,
                    Arc<Runtime>,
                    CancellationToken,
                )> = None;
                let maybe_next = {
                    let Ok(mut state) = ctrl.try_lock() else {
                        return;
                    };
                    if !ui_hidden && !skip_unfocused_ui {
                        if !win.get_has_track_artwork()
                            && let Some(ref trk) = state.playback_ctrl.snapshot().current_track
                            && last_ui_artwork_key.as_deref() != Some(&trk.track_key)
                        {
                            last_ui_artwork_key = Some(trk.track_key.clone());
                            sync_queue_to_ui(&win, &state);
                            restore_artwork = Some((
                                trk.clone(),
                                state.artwork_pipeline.clone(),
                                Arc::clone(&state.runtime),
                                CancellationToken::new(),
                            ));
                        } else if win.get_has_track_artwork()
                            && let Some(ref trk) = state.playback_ctrl.snapshot().current_track
                        {
                            last_ui_artwork_key = Some(trk.track_key.clone());
                        }
                        #[cfg(windows)]
                        {
                            let focused = frameless_win::is_window_focused();
                            if win.get_window_focused() != focused {
                                win.set_window_focused(focused);
                            }
                        }
                        let maximized = win.window().is_maximized();
                        if win.get_window_maximized() != maximized {
                            win.set_window_maximized(maximized);
                        }
                        sync_playback_to_ui(&win, &state);
                        if win.get_is_playing() {
                            let (next_progress, eq_phase) = UI_MOTION.with(|m| {
                                let mut st = m.borrow_mut();
                                st.eq_phase = (st.eq_phase + 0.25 * 1.65).fract();
                                let p = st.progress_interp.step(0.25);
                                (p, st.eq_phase)
                            });
                            if (win.get_progress() - next_progress).abs() >= 0.0015 {
                                win.set_progress(next_progress);
                            }
                            let queue_visible = win.get_active_panel().as_str() == "queue"
                                || (win.get_fullscreen_open()
                                    && win.get_fullscreen_right_tab().as_str() == "queue");
                            if queue_visible
                                && win.get_window_focused()
                                && !win.get_power_saver_mode()
                                && !win.get_reduced_motion_enabled()
                            {
                                win.global::<ThemeTokens>().set_eq_bar_phase(eq_phase);
                            }
                        }
                    } else {
                        let snap = state.playback.snapshot();
                        let pb_snap = state.playback_ctrl.snapshot();
                        sync_discord_presence(&state, &pb_snap);
                        let _ = snap;
                    }
                    let snap = state.playback_ctrl.snapshot();
                    if let Some(ref trk) = snap.current_track {
                        let liked_now = state
                            .db
                            .is_track_liked(&trk.track_key, &trk.track_id)
                            .unwrap_or(false);
                        if win.get_is_favorite() != liked_now {
                            win.set_is_favorite(liked_now);
                        }
                        let threshold_met = snap.state == PlaybackState::Playing
                            && (snap.position_secs >= 30.0
                                || snap
                                    .duration_secs
                                    .is_some_and(|d| d > 0.0 && snap.position_secs >= d * 0.5));
                        if threshold_met
                            && state.history_recorded_key.as_deref() != Some(&trk.track_key)
                        {
                            state.history_recorded_key = Some(trk.track_key.clone());
                            let json = serde_json::to_string(trk).unwrap_or_default();
                            let source_label = match trk.source_kind {
                                bitchord_streaming::SourceKind::YouTubeMusic => "YouTube Music",
                                bitchord_streaming::SourceKind::Addon => "Addon",
                                bitchord_streaming::SourceKind::Local => "Lokal",
                            };
                            match state.db.record_play_history(
                                &trk.track_key,
                                &trk.track_id,
                                &trk.title,
                                &trk.artist,
                                &trk.album,
                                trk.duration_secs,
                                trk.artwork_url.as_deref(),
                                source_label,
                                &json,
                            ) {
                                Ok(()) => {
                                    tracing::info!(
                                        target: "rustcord::history",
                                        track_key = %trk.track_key,
                                        title = %trk.title,
                                        pos_secs = %format!("{:.1}", snap.position_secs),
                                        "Recorded play history entry"
                                    );
                                    sync_history_to_ui(&win, &state);
                                }
                                Err(err) => {
                                    tracing::error!(
                                        target: "rustcord::history",
                                        track_key = %trk.track_key,
                                        error = %err,
                                        "Failed to record play history entry"
                                    );
                                }
                            }
                        }
                    }
                    let pb_state = snap.state;
                    if pb_state == PlaybackState::Ended && !state.auto_advancing {
                        let repeat = state.repeat_mode;
                        let shuffle = state.shuffle_enabled;
                        let ap_enabled = state.settings.audio.autoplay_enabled;
                        let pb_queue = Arc::clone(state.playback_ctrl.queue());
                        let (next_track, need_refill) = if let Ok(mut q) = pb_queue.lock() {
                            select_next_track_with_autoplay(
                                &mut q,
                                &mut state.autoplay_queue,
                                repeat,
                                shuffle,
                                ap_enabled,
                            )
                        } else {
                            (None, false)
                        };
                        if let Some(track) = next_track {
                            state.auto_advancing = true;
                            if let Some(prev_c) = state.resolve_cancel.take() {
                                prev_c.cancel();
                            }
                            let cancel = CancellationToken::new();
                            state.resolve_cancel = Some(cancel.clone());
                            let refill = if need_refill {
                                state.autoplay_continuation.clone().map(|tok| {
                                    (
                                        state.autoplay_seed_video_id.clone(),
                                        state.autoplay_seed_title.clone(),
                                        tok,
                                    )
                                })
                            } else {
                                None
                            };
                            Some((
                                track,
                                Arc::clone(&state.sources.resolver),
                                Arc::clone(&state.runtime),
                                Arc::clone(&state.playback_ctrl),
                                cancel,
                                refill,
                            ))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                if let Some((trk, pipeline, rt, cancel)) = restore_artwork {
                    spawn_track_artwork_load(
                        artwork_query_for_track(&trk),
                        pipeline,
                        &rt,
                        weak.clone(),
                        cancel,
                    );
                }
                if let Some((track, resolver, rt, pb_ctrl, cancel, refill)) = maybe_next {
                    sync_queue_to_ui(&win, &ctrl.lock().unwrap());
                    spawn_resolve_and_play(
                        track,
                        resolver,
                        rt,
                        pb_ctrl,
                        weak.clone(),
                        cancel,
                        Arc::clone(&ctrl),
                    );
                    if let Some((vid, ttl, tok)) = refill {
                        spawn_autoplay_load(
                            vid,
                            ttl,
                            false,
                            Some(tok),
                            Arc::clone(&ctrl),
                            weak.clone(),
                        );
                    }
                }
            },
        );
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_favorite(move || {
            let state = ctrl.lock().unwrap();
            if let Some(track) = state.playback_ctrl.snapshot().current_track {
                let json = serde_json::to_string(&track).unwrap_or_default();
                let is_fav = state
                    .db
                    .toggle_liked_track(&track.track_key, &track.track_id, &json)
                    .unwrap_or(false);
                if let Some(win) = weak.upgrade() {
                    win.set_is_favorite(is_fav);
                    sync_user_playlists_to_ui(&win, &state);
                    if is_fav {
                        trigger_fav_burst();
                        trigger_toast(&win, "Ditambahkan ke Lagu yang Disukai");
                    } else {
                        trigger_toast(&win, "Dihapus dari Lagu yang Disukai");
                    }
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_play_history_item(move |idx| {
            let rows = {
                let st = ctrl.lock().unwrap();
                st.db.list_play_history(200).unwrap_or_default()
            };
            if let Some((_, json, _)) = rows.get(idx as usize)
                && let Ok(track) = serde_json::from_str::<SourceTrack>(json)
            {
                let (resolver, rt, pb_ctrl, cancel) = {
                    let mut st = ctrl.lock().unwrap();
                    st.history_recorded_key = None;
                    if let Some(prev) = st.resolve_cancel.take() {
                        prev.cancel();
                    }
                    let c = CancellationToken::new();
                    st.resolve_cancel = Some(c.clone());
                    (
                        Arc::clone(&st.sources.resolver),
                        Arc::clone(&st.runtime),
                        Arc::clone(&st.playback_ctrl),
                        c,
                    )
                };
                spawn_resolve_and_play(
                    track,
                    resolver,
                    rt,
                    pb_ctrl,
                    weak.clone(),
                    cancel,
                    Arc::clone(&ctrl),
                );
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_play_all_history(move || {
            let tracks: Vec<SourceTrack> = {
                let st = ctrl.lock().unwrap();
                st.db
                    .list_play_history(200)
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|(_, json, _)| serde_json::from_str::<SourceTrack>(&json).ok())
                    .collect()
            };
            if let Some(first) = tracks.first().cloned() {
                let (resolver, rt, pb_ctrl, cancel) = {
                    let mut st = ctrl.lock().unwrap();
                    st.history_recorded_key = None;
                    if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                        q.clear();
                        for t in tracks.iter().skip(1) {
                            q.enqueue(t.clone());
                        }
                    }
                    if let Some(prev) = st.resolve_cancel.take() {
                        prev.cancel();
                    }
                    let c = CancellationToken::new();
                    st.resolve_cancel = Some(c.clone());
                    (
                        Arc::clone(&st.sources.resolver),
                        Arc::clone(&st.runtime),
                        Arc::clone(&st.playback_ctrl),
                        c,
                    )
                };
                if let Some(win) = weak.upgrade() {
                    sync_queue_to_ui(&win, &ctrl.lock().unwrap());
                }
                spawn_resolve_and_play(
                    first,
                    resolver,
                    rt,
                    pb_ctrl,
                    weak.clone(),
                    cancel,
                    Arc::clone(&ctrl),
                );
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_delete_history_item(move |id| {
            let st = ctrl.lock().unwrap();
            let _ = st.db.delete_play_history_item(i64::from(id));
            if let Some(win) = weak.upgrade() {
                sync_history_to_ui(&win, &st);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_clear_all_history(move || {
            let st = ctrl.lock().unwrap();
            let _ = st.db.clear_play_history();
            if let Some(win) = weak.upgrade() {
                sync_history_to_ui(&win, &st);
                trigger_toast(&win, "Seluruh riwayat putar dihapus");
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_open_user_playlist(move |pid| {
            let st = ctrl.lock().unwrap();
            if let Some(win) = weak.upgrade() {
                sync_playlist_detail_to_ui(&win, &st, pid);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_filter_playlist(move |q, sort_mode| {
            let st = ctrl.lock().unwrap();
            if let Some(win) = weak.upgrade() {
                let pid = win.get_selected_playlist_id();
                sync_playlist_detail_filtered(&win, &st, pid, q.as_str(), sort_mode.as_str());
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_track_like(move |key| {
            let st = ctrl.lock().unwrap();
            if let Some(trk) = find_track_by_key(&st, key.as_str()) {
                let json = serde_json::to_string(&trk).unwrap_or_default();
                let now_liked = st
                    .db
                    .toggle_liked_track(&trk.track_key, &trk.track_id, &json)
                    .unwrap_or(false);
                if let Some(win) = weak.upgrade() {
                    let pid = win.get_selected_playlist_id();
                    sync_playlist_detail_to_ui(&win, &st, pid);
                    sync_user_playlists_to_ui(&win, &st);
                    trigger_toast(
                        &win,
                        if now_liked {
                            "Ditambahkan ke Lagu yang Disukai"
                        } else {
                            "Dihapus dari Lagu yang Disukai"
                        },
                    );
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_create_user_playlist(move |name, desc| {
            let st = ctrl.lock().unwrap();
            if !name.trim().is_empty() {
                let _ = st.db.create_user_playlist(name.as_str(), desc.as_str());
                if let Some(win) = weak.upgrade() {
                    sync_user_playlists_to_ui(&win, &st);
                    trigger_toast(&win, &format!("Playlist '{}' dibuat", name.trim()));
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_rename_user_playlist(move |pid, new_name| {
            let st = ctrl.lock().unwrap();
            if !new_name.trim().is_empty() {
                let _ = st
                    .db
                    .rename_user_playlist(i64::from(pid), new_name.as_str());
                if let Some(win) = weak.upgrade() {
                    sync_user_playlists_to_ui(&win, &st);
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_delete_user_playlist(move |pid| {
            let st = ctrl.lock().unwrap();
            let _ = st.db.delete_user_playlist(i64::from(pid));
            if let Some(win) = weak.upgrade() {
                win.set_selected_playlist_id(0);
                sync_user_playlists_to_ui(&win, &st);
                trigger_toast(&win, "Playlist dihapus");
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_play_user_playlist(move |pid, shuffle| {
            let mut tracks: Vec<SourceTrack> = {
                let st = ctrl.lock().unwrap();
                if pid == -1 {
                    st.db
                        .list_liked_tracks()
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|(json, _)| serde_json::from_str::<SourceTrack>(&json).ok())
                        .collect()
                } else {
                    st.db
                        .get_user_playlist_tracks(i64::from(pid))
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|(_, json)| serde_json::from_str::<SourceTrack>(&json).ok())
                        .collect()
                }
            };
            if shuffle && tracks.len() > 1 {
                tracks.reverse();
            }
            if let Some(first) = tracks.first().cloned() {
                let (resolver, rt, pb_ctrl, cancel) = {
                    let mut st = ctrl.lock().unwrap();
                    st.shuffle_enabled = shuffle;
                    st.history_recorded_key = None;
                    if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                        q.clear();
                        for t in tracks.iter().skip(1) {
                            q.enqueue(t.clone());
                        }
                    }
                    if let Some(prev) = st.resolve_cancel.take() {
                        prev.cancel();
                    }
                    let c = CancellationToken::new();
                    st.resolve_cancel = Some(c.clone());
                    (
                        Arc::clone(&st.sources.resolver),
                        Arc::clone(&st.runtime),
                        Arc::clone(&st.playback_ctrl),
                        c,
                    )
                };
                if let Some(win) = weak.upgrade() {
                    win.set_shuffle_enabled(shuffle);
                    sync_queue_to_ui(&win, &ctrl.lock().unwrap());
                }
                spawn_resolve_and_play(
                    first,
                    resolver,
                    rt,
                    pb_ctrl,
                    weak.clone(),
                    cancel,
                    Arc::clone(&ctrl),
                );
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_play_user_playlist_track(move |pid, pos| {
            let tracks: Vec<SourceTrack> = {
                let st = ctrl.lock().unwrap();
                if pid == -1 {
                    st.db
                        .list_liked_tracks()
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|(json, _)| serde_json::from_str::<SourceTrack>(&json).ok())
                        .collect()
                } else {
                    st.db
                        .get_user_playlist_tracks(i64::from(pid))
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|(_, json)| serde_json::from_str::<SourceTrack>(&json).ok())
                        .collect()
                }
            };
            if let Some(first) = tracks.get(pos as usize).cloned() {
                let (resolver, rt, pb_ctrl, cancel) = {
                    let mut st = ctrl.lock().unwrap();
                    st.history_recorded_key = None;
                    if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                        q.clear();
                        for t in tracks.iter().skip(pos as usize + 1) {
                            q.enqueue(t.clone());
                        }
                    }
                    if let Some(prev) = st.resolve_cancel.take() {
                        prev.cancel();
                    }
                    let c = CancellationToken::new();
                    st.resolve_cancel = Some(c.clone());
                    (
                        Arc::clone(&st.sources.resolver),
                        Arc::clone(&st.runtime),
                        Arc::clone(&st.playback_ctrl),
                        c,
                    )
                };
                if let Some(win) = weak.upgrade() {
                    sync_queue_to_ui(&win, &ctrl.lock().unwrap());
                }
                spawn_resolve_and_play(
                    first,
                    resolver,
                    rt,
                    pb_ctrl,
                    weak.clone(),
                    cancel,
                    Arc::clone(&ctrl),
                );
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_remove_user_playlist_track(move |pid, pos| {
            let st = ctrl.lock().unwrap();
            if pid == -1 {
                let rows = st.db.list_liked_tracks().unwrap_or_default();
                if let Some((json, _)) = rows.get(pos as usize)
                    && let Ok(trk) = serde_json::from_str::<SourceTrack>(json)
                {
                    let _ = st
                        .db
                        .toggle_liked_track(&trk.track_key, &trk.track_id, json);
                }
            } else {
                let _ = st
                    .db
                    .remove_track_from_user_playlist(i64::from(pid), i64::from(pos));
            }
            if let Some(win) = weak.upgrade() {
                sync_user_playlists_to_ui(&win, &st);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_move_user_playlist_track(move |pid, from_pos, to_pos| {
            let st = ctrl.lock().unwrap();
            let _ = st.db.move_user_playlist_track(
                i64::from(pid),
                from_pos.max(0) as usize,
                to_pos.max(0) as usize,
            );
            if let Some(win) = weak.upgrade() {
                sync_user_playlists_to_ui(&win, &st);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_add_track_to_user_playlist(move |pid, key| {
            let st = ctrl.lock().unwrap();
            if let Some(trk) = find_track_by_key(&st, key.as_str()) {
                let json = serde_json::to_string(&trk).unwrap_or_default();
                let added = st
                    .db
                    .add_track_to_user_playlist(
                        i64::from(pid),
                        &trk.track_key,
                        &trk.track_id,
                        &json,
                    )
                    .unwrap_or(false);
                if let Some(win) = weak.upgrade() {
                    sync_user_playlists_to_ui(&win, &st);
                    if added {
                        trigger_toast(&win, &format!("Ditambahkan: {}", trk.title));
                    } else {
                        trigger_toast(&win, "Lagu sudah ada di playlist ini");
                    }
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_queue_add_track(move |key| {
            let st = ctrl.lock().unwrap();
            if let Some(trk) = find_track_by_key(&st, key.as_str())
                && let Ok(mut q) = st.playback_ctrl.queue().lock()
            {
                q.enqueue(trk.clone());
                drop(q);
                if let Some(win) = weak.upgrade() {
                    sync_queue_to_ui(&win, &st);
                    trigger_toast(&win, &format!("Ditambahkan ke antrean: {}", trk.title));
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_queue_play_next_track(move |key| {
            let st = ctrl.lock().unwrap();
            if let Some(trk) = find_track_by_key(&st, key.as_str())
                && let Ok(mut q) = st.playback_ctrl.queue().lock()
            {
                q.insert_after_current(trk.clone());
                drop(q);
                if let Some(win) = weak.upgrade() {
                    sync_queue_to_ui(&win, &st);
                    trigger_toast(&win, &format!("Diputar berikutnya: {}", trk.title));
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_export_liked_json(move || {
            let st = ctrl.lock().unwrap();
            let rows = st.db.list_liked_tracks().unwrap_or_default();
            let tracks: Vec<SourceTrack> = rows
                .into_iter()
                .filter_map(|(json, _)| serde_json::from_str::<SourceTrack>(&json).ok())
                .collect();
            if let Ok(json) = serde_json::to_string_pretty(&tracks) {
                let out_path = crate::diagnostics::rustcord_log_dir()
                    .parent()
                    .map(|p| p.join("liked_tracks_backup.json"))
                    .unwrap_or_else(|| PathBuf::from("liked_tracks_backup.json"));
                let _ = std::fs::write(&out_path, json);
                if let Some(win) = weak.upgrade() {
                    trigger_toast(&win, &format!("Diekspor ke {}", out_path.display()));
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        window.on_toggle_fullscreen(move || {
            if let Some(win) = weak.upgrade() {
                let next_open = !win.get_fullscreen_open();
                if !next_open {
                    win.set_fullscreen_output_popover(false);
                }
                win.set_fullscreen_open(next_open);
                trigger_fullscreen_spring(next_open);
            }
        });
    }

    {
        let weak = window.as_weak();
        window.on_set_fullscreen_lyrics_mode(move |lyrics| {
            if let Some(win) = weak.upgrade() {
                win.set_fullscreen_lyrics_mode(lyrics);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_play_home_track(move |track_key| {
            let key = track_key.to_string();
            let (track, resolver, rt, pb_ctrl, cancel) = {
                let mut state = ctrl.lock().unwrap();
                let Some(track) = state.sources.home_tracks.get(&key).cloned() else {
                    return;
                };
                if let Ok(mut q) = state.playback_ctrl.queue().lock() {
                    q.set_items(vec![track.clone()], 0);
                }
                if let Some(prev) = state.resolve_cancel.take() {
                    prev.cancel();
                }
                let cancel = CancellationToken::new();
                state.resolve_cancel = Some(cancel.clone());
                (
                    track,
                    Arc::clone(&state.sources.resolver),
                    Arc::clone(&state.runtime),
                    Arc::clone(&state.playback_ctrl),
                    cancel,
                )
            };
            if let Some(win) = weak.upgrade() {
                let state = ctrl.lock().unwrap();
                sync_queue_to_ui(&win, &state);
                sync_search_history_to_ui(&win, &state);
            }
            spawn_resolve_and_play(
                track,
                resolver,
                rt,
                pb_ctrl,
                weak.clone(),
                cancel,
                Arc::clone(&ctrl),
            );
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_autoplay(move || {
            let mut st = ctrl.lock().unwrap();
            st.settings.audio.autoplay_enabled = !st.settings.audio.autoplay_enabled;
            st.persist_settings();
            let seed_vid = st.autoplay_seed_video_id.clone();
            let seed_ttl = st.autoplay_seed_title.clone();
            let need_fetch = st.settings.audio.autoplay_enabled
                && st.autoplay_queue.is_empty()
                && !seed_vid.is_empty();
            if let Some(win) = weak.upgrade() {
                sync_autoplay_to_ui(&win, &st);
            }
            drop(st);
            if need_fetch {
                spawn_autoplay_load(
                    seed_vid,
                    seed_ttl,
                    false,
                    None,
                    Arc::clone(&ctrl),
                    weak.clone(),
                );
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_refresh_autoplay(move || {
            let (vid, ttl) = {
                let st = ctrl.lock().unwrap();
                let cur = st
                    .playback_ctrl
                    .queue()
                    .lock()
                    .ok()
                    .and_then(|q| q.current().cloned());
                match cur {
                    Some(t) if !t.track_id.is_empty() => (t.track_id, t.title),
                    _ => (
                        st.autoplay_seed_video_id.clone(),
                        st.autoplay_seed_title.clone(),
                    ),
                }
            };
            if !vid.is_empty() {
                spawn_autoplay_load(vid, ttl, true, None, Arc::clone(&ctrl), weak.clone());
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_remove_manual_queue_item(move |idx| {
            let st = ctrl.lock().unwrap();
            if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                let _ = q.remove_at(idx as usize);
            }
            if let Some(win) = weak.upgrade() {
                sync_queue_to_ui(&win, &st);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_move_manual_queue_item(move |idx, delta| {
            let st = ctrl.lock().unwrap();
            if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                let from = idx as usize;
                let to_signed = idx as isize + delta as isize;
                let cur_idx = q.cursor().unwrap_or(0);
                if to_signed > cur_idx as isize && (to_signed as usize) < q.len() {
                    q.move_item(from, to_signed as usize);
                }
            }
            if let Some(win) = weak.upgrade() {
                sync_queue_to_ui(&win, &st);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_play_autoplay_item(move |idx| {
            let (track, resolver, rt, pb_ctrl, cancel, refill) = {
                let mut st = ctrl.lock().unwrap();
                let i = idx as usize;
                if i >= st.autoplay_queue.len() {
                    return;
                }
                let track = st.autoplay_queue.remove(i);
                if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                    q.append_and_advance(track.clone());
                }
                if let Some(prev) = st.resolve_cancel.take() {
                    prev.cancel();
                }
                let cancel = CancellationToken::new();
                st.resolve_cancel = Some(cancel.clone());
                let refill = if st.autoplay_queue.len() <= 5 {
                    st.autoplay_continuation.clone().map(|tok| {
                        (
                            st.autoplay_seed_video_id.clone(),
                            st.autoplay_seed_title.clone(),
                            tok,
                        )
                    })
                } else {
                    None
                };
                (
                    track,
                    Arc::clone(&st.sources.resolver),
                    Arc::clone(&st.runtime),
                    Arc::clone(&st.playback_ctrl),
                    cancel,
                    refill,
                )
            };
            if let Some(win) = weak.upgrade() {
                let state = ctrl.lock().unwrap();
                sync_queue_to_ui(&win, &state);
                sync_search_history_to_ui(&win, &state);
            }
            spawn_resolve_and_play(
                track,
                resolver,
                rt,
                pb_ctrl,
                weak.clone(),
                cancel,
                Arc::clone(&ctrl),
            );
            if let Some((vid, ttl, tok)) = refill {
                spawn_autoplay_load(vid, ttl, false, Some(tok), Arc::clone(&ctrl), weak.clone());
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_autoplay_play_next(move |idx| {
            let mut st = ctrl.lock().unwrap();
            let i = idx as usize;
            if i < st.autoplay_queue.len() {
                let track = st.autoplay_queue.remove(i);
                if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                    q.insert_after_current(track);
                }
            }
            if let Some(win) = weak.upgrade() {
                sync_queue_to_ui(&win, &st);
                trigger_toast(&win, "Akan diputar berikutnya");
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_autoplay_add_to_queue(move |idx| {
            let mut st = ctrl.lock().unwrap();
            let i = idx as usize;
            if i < st.autoplay_queue.len() {
                let track = st.autoplay_queue.remove(i);
                if let Ok(mut q) = st.playback_ctrl.queue().lock() {
                    q.enqueue(track);
                }
            }
            if let Some(win) = weak.upgrade() {
                sync_queue_to_ui(&win, &st);
                trigger_toast(&win, "Ditambahkan ke antrean");
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_remove_autoplay_item(move |idx| {
            let mut st = ctrl.lock().unwrap();
            let i = idx as usize;
            if i < st.autoplay_queue.len() {
                st.autoplay_queue.remove(i);
            }
            if let Some(win) = weak.upgrade() {
                sync_autoplay_to_ui(&win, &st);
            }
        });
    }

    // Home feed & YouTube keepalive are initialized once in main() / create_or_restore_main_window().
    {
        let weak_home = window.as_weak();
        let ctrl_home = Arc::clone(&controller);
        window.on_retry_home_feed(move || {
            spawn_home_feed_load(Arc::clone(&ctrl_home), weak_home.clone(), true);
        });
    }
    {
        let weak_more = window.as_weak();
        let ctrl_more = Arc::clone(&controller);
        window.on_load_more_home(move || {
            spawn_home_continuation_load(Arc::clone(&ctrl_more), weak_more.clone());
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_reconnect_discord(move || {
            let state = ctrl.lock().unwrap();
            state.discord_rpc.reconnect();
            if let Some(win) = weak.upgrade() {
                sync_discord_settings_to_ui(&win, &state);
                trigger_toast(&win, "Mencoba menyambungkan ulang Discord...");
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_save_discord_app_id(move |raw_id| {
            let trimmed = raw_id.trim().to_string();
            let mut state = ctrl.lock().unwrap();
            state.settings.integrations.discord_app_id = trimmed;
            state
                .discord_rpc
                .update_config(build_discord_presence_config(&state.settings));
            state.discord_rpc.reconnect();
            state.persist_settings();
            let pb_snap = state.playback_ctrl.snapshot();
            sync_discord_presence(&state, &pb_snap);
            if let Some(win) = weak.upgrade() {
                sync_discord_settings_to_ui(&win, &state);
                trigger_toast(&win, "Application ID Discord disimpan");
            }
        });
    }

    {
        let weak = window.as_weak();
        window.on_open_log_folder(move || {
            let log_dir = crate::diagnostics::rustcord_log_dir();
            let _ = std::fs::create_dir_all(&log_dir);
            #[cfg(target_os = "windows")]
            {
                let _ = std::process::Command::new("explorer").arg(&log_dir).spawn();
            }
            if let Some(win) = weak.upgrade() {
                trigger_toast(&win, &format!("Folder log: {}", log_dir.display()));
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_refresh_memory_diagnostics(move || {
            if let Some(win) = weak.upgrade() {
                let lyrics_model = win.get_lyrics_lines();
                let lyrics_len = lyrics_model.row_count();
                let lyrics_bytes = (0..lyrics_len)
                    .filter_map(|i| lyrics_model.row_data(i))
                    .map(|r| r.text.len() + 16)
                    .sum();
                let diag = ctrl
                    .lock()
                    .unwrap()
                    .collect_memory_diagnostics(lyrics_len, lyrics_bytes);
                tracing::info!(
                    target: "rustcord::mem",
                    ws_mb = diag.working_set_bytes as f64 / (1024.0 * 1024.0),
                    priv_mb = diag.private_bytes as f64 / (1024.0 * 1024.0),
                    stream_bytes = diag.stream_buffer_bytes,
                    ring_bytes = diag.ring_buffer_bytes,
                    pcm_bytes = diag.pcm_held_bytes,
                    img_enc = diag.image_encoded_bytes,
                    img_dec = diag.image_decoded_bytes,
                    "Memory diagnostics snapshot"
                );
                win.set_memory_diagnostics_text(SharedString::from(diag.format_ui_summary()));
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_trim_memory_now(move || {
            let trimmed = crate::diagnostics::trim_process_working_set(true);
            if let Some(win) = weak.upgrade() {
                let lyrics_model = win.get_lyrics_lines();
                let lyrics_len = lyrics_model.row_count();
                let lyrics_bytes = (0..lyrics_len)
                    .filter_map(|i| lyrics_model.row_data(i))
                    .map(|r| r.text.len() + 16)
                    .sum();
                let state = ctrl.lock().unwrap();
                state.artwork_pipeline.clear_mem_caches();
                let diag = state.collect_memory_diagnostics(lyrics_len, lyrics_bytes);
                win.set_memory_diagnostics_text(SharedString::from(diag.format_ui_summary()));
                if trimmed {
                    trigger_toast(&win, "Memori dan cache gambar dalam RAM dibersihkan");
                }
            }
        });
    }

    {
        let ctrl = Arc::clone(&controller);
        let weak_lyric_seek = window.as_weak();
        window.on_seek_lyric(move |secs| {
            let target_secs = secs.max(0.0);
            ctrl.lock()
                .unwrap()
                .playback_ctrl
                .send(PlaybackEngineCommand::Seek(f64::from(target_secs)));
            let mini_opt = UI_MOTION.with(|m| {
                let mut g = m.borrow_mut();
                let dur = g.progress_interp.duration_secs;
                let playing = g.progress_interp.is_playing;
                if dur > 0.0 {
                    g.progress_interp.sync_snapshot_with_seek(
                        (target_secs / dur).clamp(0.0, 1.0),
                        dur,
                        playing,
                        true,
                    );
                }
                g.last_lyric_elapsed_secs = target_secs;
                g.mini_ui.as_ref().and_then(|w| w.upgrade())
            });
            if let Some(win) = weak_lyric_seek.upgrade() {
                sync_active_lyric(&win, mini_opt.as_ref(), target_secs, true, "lyric_seek");
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_refresh_lyrics(move |custom_title, custom_artist| {
            let mut st = ctrl.lock().unwrap();
            let mut query = st.current_lyrics_query.clone().unwrap_or_default();
            if !custom_title.trim().is_empty() {
                query.title = custom_title.trim().to_string();
                query.video_id = None;
            }
            if !custom_artist.trim().is_empty() {
                query.artist = custom_artist.trim().to_string();
                query.video_id = None;
            }
            if query.title.trim().is_empty() {
                return;
            }
            st.current_lyrics_query = Some(query.clone());
            let svc = Arc::clone(&st.lyrics_service);
            let cfg = st.settings.lyrics.clone();
            let rt = Arc::clone(&st.runtime);
            drop(st);
            spawn_lyrics_lookup(
                query,
                svc,
                cfg,
                true,
                &rt,
                weak.clone(),
                CancellationToken::new(),
            );
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_lyrics_source(move |id| {
            let mut st = ctrl.lock().unwrap();
            match id.as_str() {
                "lrclib" => st.settings.lyrics.lrclib_enabled = !st.settings.lyrics.lrclib_enabled,
                "youtube-music" => {
                    st.settings.lyrics.youtube_enabled = !st.settings.lyrics.youtube_enabled
                }
                "lyrics-ovh" => {
                    st.settings.lyrics.lyrics_ovh_enabled = !st.settings.lyrics.lyrics_ovh_enabled
                }
                "local" => st.settings.lyrics.local_enabled = !st.settings.lyrics.local_enabled,
                _ => {}
            }
            st.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_lyrics_settings_to_ui(&win, &st.settings.lyrics);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_move_lyrics_source(move |id, delta| {
            let mut st = ctrl.lock().unwrap();
            if let Some(pos) = st
                .settings
                .lyrics
                .priority_order
                .iter()
                .position(|x| x == id.as_str())
            {
                let target = (pos as isize + delta as isize)
                    .clamp(0, st.settings.lyrics.priority_order.len() as isize - 1)
                    as usize;
                st.settings.lyrics.priority_order.swap(pos, target);
                st.persist_settings();
                if let Some(win) = weak.upgrade() {
                    sync_lyrics_settings_to_ui(&win, &st.settings.lyrics);
                }
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_lyrics_prefer_synced(move || {
            let mut st = ctrl.lock().unwrap();
            st.settings.lyrics.prefer_synced = !st.settings.lyrics.prefer_synced;
            st.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_lyrics_settings_to_ui(&win, &st.settings.lyrics);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_set_lyrics_font_size(move |delta| {
            let mut st = ctrl.lock().unwrap();
            let next = (st.settings.lyrics.lyrics_font_size + delta).clamp(14.0, 34.0);
            st.settings.lyrics.lyrics_font_size = next;
            st.persist_settings();
            if let Some(win) = weak.upgrade() {
                win.set_lyrics_font_size(next);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_clear_lyrics_cache(move || {
            let st = ctrl.lock().unwrap();
            let removed = st.lyrics_service.cache().clear_all().unwrap_or(0);
            if let Some(win) = weak.upgrade() {
                trigger_toast(&win, &format!("Cache lirik dihapus ({removed} berkas)"));
            }
        });
    }

    {
        window.on_open_mini_player(move || {
            enter_mini_mode();
        });
    }

    {
        window.on_quit_app(move || {
            quit_app_cleanly();
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_resolve_close_prompt(move |action, remember| {
            if remember {
                let mut state = ctrl.lock().unwrap();
                state.settings.performance.close_action = action.to_string();
                state.persist_settings();
                if let Some(win) = weak.upgrade() {
                    sync_performance_settings_to_ui(&win, &state);
                }
            }
            if action.as_str() == "tray" {
                enter_tray_only_mode();
            } else {
                quit_app_cleanly();
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.window().on_close_requested(move || {
            let (close_action, is_playing) = {
                let st = ctrl.lock().unwrap();
                (
                    st.settings.performance.close_action.clone(),
                    st.playback_ctrl.snapshot().state == PlaybackState::Playing,
                )
            };
            match close_action.as_str() {
                "tray" => {
                    enter_tray_only_mode();
                    slint::CloseRequestResponse::HideWindow
                }
                "ask" if is_playing => {
                    if let Some(win) = weak.upgrade() {
                        win.set_close_prompt_open(true);
                    }
                    slint::CloseRequestResponse::KeepWindowShown
                }
                _ => {
                    quit_app_cleanly();
                    slint::CloseRequestResponse::HideWindow
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_window_close_clicked(move || {
            let (close_action, is_playing) = {
                let st = ctrl.lock().unwrap();
                (
                    st.settings.performance.close_action.clone(),
                    st.playback_ctrl.snapshot().state == PlaybackState::Playing,
                )
            };
            match close_action.as_str() {
                "tray" => enter_tray_only_mode(),
                "ask" if is_playing => {
                    if let Some(win) = weak.upgrade() {
                        win.set_close_prompt_open(true);
                    }
                }
                _ => quit_app_cleanly(),
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_set_ui_style(move |style_id| {
            let normalized = if style_id.as_str() == "clean" {
                "clean"
            } else {
                "glass"
            };
            let mut state = ctrl.lock().unwrap();
            if state.settings.ui.ui_style != normalized {
                state.settings.ui.ui_style = normalized.to_string();
                state.persist_settings();
                if let Some(win) = weak.upgrade() {
                    sync_performance_settings_to_ui(&win, &state);
                    trigger_style_crossfade(&win);
                }
                drop(state);
                sync_tray_snapshot(false);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_toggle_ui_style(move || {
            let mut state = ctrl.lock().unwrap();
            let next = if state.settings.ui.ui_style == "clean" {
                "glass"
            } else {
                "clean"
            };
            state.settings.ui.ui_style = next.to_string();
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
                trigger_style_crossfade(&win);
                trigger_toast(
                    &win,
                    if next == "clean" {
                        "Gaya antarmuka: Clean"
                    } else {
                        "Gaya antarmuka: Glass (Klasik)"
                    },
                );
            }
            drop(state);
            sync_tray_snapshot(false);
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_set_clean_theme_mode(move |mode| {
            let mut state = ctrl.lock().unwrap();
            state.settings.ui.clean_theme_mode = mode.to_string();
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_set_clean_accent(move |accent| {
            let mut state = ctrl.lock().unwrap();
            state.settings.ui.clean_accent = accent.to_string();
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_set_clean_density(move |density| {
            let mut state = ctrl.lock().unwrap();
            state.settings.ui.clean_density = density.to_string();
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        window.on_set_clean_font_scale(move |scale| {
            let mut state = ctrl.lock().unwrap();
            state.settings.ui.clean_font_scale = scale.to_string();
            state.persist_settings();
            if let Some(win) = weak.upgrade() {
                sync_performance_settings_to_ui(&win, &state);
            }
        });
    }
    window.on_window_minimize_clicked(|| {
        #[cfg(windows)]
        frameless_win::minimize_window();
    });
    {
        let weak = window.as_weak();
        window.on_window_toggle_maximize(move || {
            if let Some(win) = weak.upgrade() {
                let next = !win.window().is_maximized();
                win.window().set_maximized(next);
                win.set_window_maximized(next);
            }
        });
    }
    window.on_window_start_drag(|| {
        #[cfg(windows)]
        frameless_win::start_window_drag();
    });
    window.on_window_start_resize(|dir| {
        #[cfg(windows)]
        frameless_win::start_window_resize(dir.as_str());
    });

    (lyric_sync_timer, playback_timer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitchord_settings::PersistedAddonConfig;
    use bitchord_streaming::{
        AudioCodec, AudioStreamMeta, ResolvedStream, SourceError, SourceKind, SourceTrack,
        StreamTarget,
    };

    fn test_runtime() -> Arc<Runtime> {
        Arc::new(
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
        )
    }

    #[test]
    fn controller_toggles_theme_and_panels() {
        let mut ctrl = AppController::new(AppSettings::default(), None, test_runtime());
        assert!(ctrl.is_dark());
        assert!(!ctrl.toggle_theme());
        assert!(!ctrl.is_dark());

        assert_eq!(
            ctrl.toggle_panel(SidePanelKind::Queue),
            SidePanelKind::Queue
        );
        assert_eq!(
            ctrl.toggle_panel(SidePanelKind::Lyrics),
            SidePanelKind::Lyrics
        );
        assert_eq!(
            ctrl.toggle_panel(SidePanelKind::Lyrics),
            SidePanelKind::None
        );
    }

    #[test]
    fn controller_clamps_volume_and_unmutes_on_change() {
        let mut ctrl = AppController::new(AppSettings::default(), None, test_runtime());
        assert!(ctrl.toggle_mute());
        assert_eq!(ctrl.set_volume(1.5), 1.0);
        assert!(!ctrl.settings.audio.muted);
    }

    #[test]
    fn connected_gateway_reports_non_playing_idle_state() {
        let rt = test_runtime();
        let ctrl = Arc::new(PlaybackController::new(
            Arc::new(bitchord_streaming::ProxyRouter::default()),
            rt.handle().clone(),
        ));
        let gw = ConnectedPlaybackGateway { ctrl };
        let snap = gw.snapshot();
        assert!(!snap.is_playing);
        assert!(!snap.engine_connected);
    }

    #[test]
    fn addon_url_validation_and_track_details_never_fabricate() {
        assert!(source_manager::validate_addon_url("").is_err());
        assert!(source_manager::validate_addon_url("ftp://bad.example.com").is_err());
        assert!(
            source_manager::validate_addon_url("https://addon.example.com/manifest.json").is_ok()
        );

        let track = SourceTrack {
            source_id: "jepa".into(),
            source_kind: SourceKind::Addon,
            track_id: "dz:123".into(),
            track_key: "src:jepa::dz:123".into(),
            title: "Let Down".into(),
            artist: "Radiohead".into(),
            album: "OK Computer".into(),
            duration_secs: Some(299),
            artwork_url: None,
            format_hint: Some("flac".into()),
            quality_hint: Some("LOSSLESS".into()),
            provider: Some("Deezer".into()),
            is_atmos: false,
            is_hi_res: false,
            fallback_stream_url: None,
            artist_id: None,
        };

        // Error case: resolved fields stay empty, error is propagated honestly
        let err = SourceError::AuthRequired;
        let details_err = build_track_details(&track, QualityTier::Lossless, Err(&err));
        assert_eq!(details_err.requested_quality.as_str(), "LOSSLESS");
        assert_eq!(details_err.advertised_quality.as_str(), "LOSSLESS · flac");
        assert_eq!(details_err.resolved_quality.as_str(), "");
        assert_eq!(details_err.bit_depth.as_str(), "");
        assert!(
            details_err
                .resolution_status
                .contains("authentication required")
        );

        // Resolved case: actual stream metadata shown without fabricating bit_depth
        let resolved = ResolvedStream {
            source_id: "jepa".into(),
            source_kind: SourceKind::Addon,
            track_key: track.track_key.clone(),
            target: StreamTarget::HttpUrl("https://cdn.example.com/a.mp3".into()),
            headers: Default::default(),
            metadata: AudioStreamMeta {
                codec: AudioCodec::Mp3,
                bitrate_kbps: Some(320),
                sample_rate_hz: Some(44100),
                bit_depth: None,
                channels: Some(2),
                ..Default::default()
            },
            resolved_at: std::time::Instant::now(),
            ttl: Duration::from_secs(300),
        };
        let details_ok = build_track_details(&track, QualityTier::Lossless, Ok(&resolved));
        assert_eq!(details_ok.codec.as_str(), "Mp3");
        assert_eq!(details_ok.bitrate.as_str(), "320 kbps");
        assert_eq!(details_ok.bit_depth.as_str(), "");
        assert_eq!(details_ok.transport.as_str(), "Progressive HTTP");
    }

    #[test]
    fn source_settings_ordering_enable_disable_and_controller_rebuild() {
        let mut settings = AppSettings::default();
        settings.sources.addons.push(PersistedAddonConfig {
            id: "a1".into(),
            install_url: "https://a1.example.com".into(),
            enabled: true,
            ..Default::default()
        });
        settings.sources.addons.push(PersistedAddonConfig {
            id: "a2".into(),
            install_url: "https://a2.example.com".into(),
            enabled: true,
            ..Default::default()
        });

        assert!(settings.sources.move_addon(0, 1));
        assert_eq!(settings.sources.addons[0].id, "a2");
        assert!(settings.sources.set_addon_enabled("a2", false));

        let ctrl = AppController::new(settings, None, test_runtime());
        // local + a1 + youtube-music active (a2 disabled)
        assert_eq!(ctrl.sources.resolver.sources().len(), 3);
    }

    #[test]
    fn diagnostics_redaction_and_updater_verification() {
        let scrubbed = diagnostics::redact_secrets("GET https://example.com?token=secret123");
        assert!(!scrubbed.contains("secret123"));
        assert!(scrubbed.contains("<REDACTED>"));

        assert!(updater::is_newer_version("0.1.0", "v0.2.0"));
        assert!(!updater::is_newer_version("0.2.0", "v0.1.9"));

        // SHA-256 of b"abc"
        assert!(updater::verify_sha256_hex(
            b"abc",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        ));
        assert!(!updater::verify_sha256_hex(b"abc", "0000"));
    }

    #[test]
    fn quality_label_formats_raw_enums_cleanly() {
        let meta = AudioStreamMeta {
            codec: AudioCodec::Aac,
            bitrate_kbps: Some(128),
            quality_label: Some("AUDIO_QUALITY_MEDIUM".to_string()),
            ..Default::default()
        };
        assert_eq!(
            source_manager::format_resolved_quality(&meta),
            "Sedang · 128 kbps"
        );

        let hires = AudioStreamMeta {
            codec: AudioCodec::Flac,
            bit_depth: Some(24),
            sample_rate_hz: Some(96_000),
            quality_label: None,
            ..Default::default()
        };
        assert_eq!(
            source_manager::format_resolved_quality(&hires),
            "FLAC · 24-bit · 96 kHz"
        );
    }

    #[test]
    fn greeting_for_hour_matches_indonesian_dayparts() {
        assert_eq!(greeting_for_hour(6), "Selamat pagi");
        assert_eq!(greeting_for_hour(12), "Selamat siang");
        assert_eq!(greeting_for_hour(16), "Selamat sore");
        assert_eq!(greeting_for_hour(21), "Selamat malam");
        assert_eq!(greeting_for_hour(2), "Selamat malam");
    }

    fn dummy_track(id: &str) -> SourceTrack {
        SourceTrack {
            track_key: format!("yt:{id}"),
            source_id: "youtube-music".to_string(),
            source_kind: bitchord_streaming::SourceKind::YouTubeMusic,
            track_id: id.to_string(),
            title: format!("Title {id}"),
            artist: "Artist".to_string(),
            album: String::new(),
            duration_secs: Some(180),
            artwork_url: None,
            quality_hint: None,
            format_hint: None,
            provider: None,
            is_atmos: false,
            is_hi_res: false,
            fallback_stream_url: None,
            artist_id: None,
        }
    }

    #[test]
    fn next_track_selection_respects_manual_queue_repeat_and_autoplay() {
        let mut q = bitchord_playback::PlaybackQueue::default();
        q.set_items(vec![dummy_track("cur"), dummy_track("man1")], 0);
        let mut ap = vec![dummy_track("ap1"), dummy_track("ap2")];

        // 1. Manual queue takes priority over autoplay
        let (sel1, _) = select_next_track_with_autoplay(&mut q, &mut ap, 0, false, true);
        assert_eq!(sel1.unwrap().track_id, "man1");
        assert_eq!(ap.len(), 2);

        // 2. Repeat-one (2) does not advance to autoplay
        let (sel_r1, _) = select_next_track_with_autoplay(&mut q, &mut ap, 2, false, true);
        assert_eq!(sel_r1.unwrap().track_id, "man1");
        assert_eq!(ap.len(), 2);

        // 3. Repeat-queue (1) wraps to manual queue and disables autoplay
        let (sel_rq, _) = select_next_track_with_autoplay(&mut q, &mut ap, 1, false, true);
        assert_eq!(sel_rq.unwrap().track_id, "cur");
        assert_eq!(ap.len(), 2);

        // 4. Autoplay disabled stops when manual queue ends
        q.jump_to(1);
        let (sel_off, _) = select_next_track_with_autoplay(&mut q, &mut ap, 0, false, false);
        assert!(sel_off.is_none());

        // 5. Autoplay enabled pops from autoplay_queue when manual queue ends
        let (sel_ap, refill) = select_next_track_with_autoplay(&mut q, &mut ap, 0, false, true);
        assert_eq!(sel_ap.unwrap().track_id, "ap1");
        assert_eq!(ap.len(), 1);
        assert!(refill);
    }

    #[test]
    fn home_shelves_deduplicate_across_sections_and_classify_categories() {
        assert_eq!(classify_home_shelf_category("Album untuk kamu"), "album");
        assert_eq!(classify_home_shelf_category("Rilis baru"), "album");
        assert_eq!(classify_home_shelf_category("Mix kamu"), "playlist");
        assert_eq!(classify_home_shelf_category("Putar ulang"), "music");

        let mk = |id: &str| SourceTrack {
            source_id: "youtube-music".into(),
            source_kind: bitchord_streaming::SourceKind::YouTubeMusic,
            track_id: id.into(),
            track_key: format!("src:youtube-music::{id}"),
            title: format!("Track {id}"),
            artist: "Artist".into(),
            album: "Album".into(),
            duration_secs: Some(180),
            artwork_url: None,
            format_hint: None,
            quality_hint: None,
            provider: Some("YouTube Music".into()),
            is_atmos: false,
            is_hi_res: false,
            fallback_stream_url: None,
            artist_id: None,
        };

        let raw = vec![
            HomeShelfData {
                title: "Putar ulang".into(),
                category: "music".into(),
                tracks: vec![mk("a"), mk("b")],
            },
            HomeShelfData {
                title: "Mix kamu".into(),
                category: "playlist".into(),
                tracks: vec![mk("b"), mk("c")],
            },
            HomeShelfData {
                title: "Duplikat Penuh".into(),
                category: "music".into(),
                tracks: vec![mk("a"), mk("b")],
            },
        ];

        let mut seen = std::collections::HashSet::new();
        let deduped = dedupe_home_shelves(raw, &mut seen);
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[0].title, "Putar ulang");
        assert_eq!(deduped[0].tracks.len(), 2);
        assert_eq!(deduped[1].title, "Mix kamu");
        assert_eq!(deduped[1].tracks.len(), 1);
        assert_eq!(deduped[1].tracks[0].track_id, "c");
    }

    #[test]
    fn lyric_index_monotonic_on_200ms_jitter_and_seeks_back_on_5s() {
        let timestamps = vec![Some(2.0), Some(6.0), Some(10.0), Some(15.0), Some(20.0)];
        // Normal playback at 10.20s -> index 2 (10.0 <= 10.35)
        let idx = compute_active_lyric_index(&timestamps, 1, 10.0, 10.20, false);
        assert_eq!(idx, 2);

        // 200ms backward jitter (10.20 -> 9.80, before 10.0s boundary even with 0.15s offset)
        // must NOT move active lyric index backwards
        let jitter_idx = compute_active_lyric_index(&timestamps, idx, 10.20, 9.80, false);
        assert_eq!(jitter_idx, 2);

        // 5s backward seek (10.20 -> 5.20) MUST move active lyric index back to 0 (2.0s)
        let seek_back_idx = compute_active_lyric_index(&timestamps, idx, 10.20, 5.20, false);
        assert_eq!(seek_back_idx, 0);

        // Explicit seek back to 5.20s also updates index to 0
        let explicit_seek_idx = compute_active_lyric_index(&timestamps, idx, 10.20, 5.20, true);
        assert_eq!(explicit_seek_idx, 0);
    }

    #[test]
    fn lyrics_arrive_late_mid_song_computes_immediately() {
        let timestamps = vec![Some(5.0), Some(15.0), Some(30.0), Some(42.0), Some(60.0)];
        // Lyrics finish loading when playback is already at 43.2s and current_idx is -1.
        let idx = compute_active_lyric_index(&timestamps, -1, 0.0, 43.2, true);
        assert_eq!(idx, 3);
    }

    #[test]
    fn lyrics_resume_after_pause_and_rapid_track_switch() {
        let track_a = vec![Some(2.0), Some(10.0), Some(25.0), Some(40.0)];
        let at_pause = compute_active_lyric_index(&track_a, -1, 0.0, 26.0, true);
        assert_eq!(at_pause, 2);

        // Resume after pause at 26.3s -> still index 2, then advances to 3 at 40.1s.
        let resumed = compute_active_lyric_index(&track_a, at_pause, 26.0, 26.3, false);
        assert_eq!(resumed, 2);
        let advanced = compute_active_lyric_index(&track_a, resumed, 26.3, 40.1, false);
        assert_eq!(advanced, 3);

        // Rapid track switch to Track B at 0.3s: explicit_seek_or_track_change=true resets index!
        let track_b = vec![Some(3.0), Some(8.0), Some(14.0)];
        let switched = compute_active_lyric_index(&track_b, -1, 0.0, 0.3, true);
        assert_eq!(switched, -1);
        let first_line = compute_active_lyric_index(&track_b, switched, 0.3, 3.1, false);
        assert_eq!(first_line, 0);
    }

    #[test]
    fn autoplay_dedup_handles_official_video_feat_and_artist_cap() {
        let mk = |id: &str, title: &str, artist: &str, dur: u32| SourceTrack {
            source_id: "youtube_music".into(),
            source_kind: bitchord_streaming::SourceKind::YouTubeMusic,
            track_key: format!("yt:{id}"),
            track_id: id.into(),
            title: title.into(),
            artist: artist.into(),
            album: String::new(),
            duration_secs: Some(dur),
            artwork_url: None,
            format_hint: None,
            quality_hint: None,
            provider: Some("YouTube Music".into()),
            is_atmos: false,
            is_hi_res: false,
            fallback_stream_url: None,
            artist_id: None,
        };

        let candidates = vec![
            (
                mk("id_vid", "Neon Night (Official Video)", "Artist A", 201),
                false,
            ),
            (mk("id_aud", "Neon Night", "Artist A", 200), true),
            (
                mk("id_feat", "Neon Night (feat. Guest)", "Artist A", 202),
                true,
            ),
            (mk("a2", "Track Two", "Artist A", 190), true),
            (mk("a3", "Track Three", "Artist A", 195), true),
            (mk("a4", "Track Four", "Artist A", 185), true),
            (mk("b1", "Other Song", "Artist B", 210), true),
        ];

        let out = dedup_and_rank_autoplay(
            candidates,
            "seed_id",
            &[],
            &[],
            &[],
            &std::collections::HashSet::new(),
            &HashMap::new(),
            &std::collections::HashSet::new(),
        );

        // "Neon Night" appears only once and prefers the official audio version ("id_aud")
        let neon_hits: Vec<_> = out
            .iter()
            .filter(|t| t.title.contains("Neon Night"))
            .collect();
        assert_eq!(neon_hits.len(), 1);
        assert_eq!(neon_hits[0].track_id, "id_aud");

        // No more than 2 consecutive tracks by Artist A in the top 10
        let mut run = 0;
        for t in out.iter().take(10) {
            if primary_autoplay_artist_key(&t.artist) == "artista" {
                run += 1;
                assert!(run <= 2, "Artist A exceeded 2 consecutive tracks");
            } else {
                run = 0;
            }
        }
    }

    #[test]
    fn low_ram_cache_clear_and_trim_100_cycles_no_growth() {
        let rt = Arc::new(
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
        );
        let mut ctrl = AppController::new(AppSettings::default(), None, rt);
        let baseline = diagnostics::read_process_memory().working_set_bytes;
        for i in 0..100 {
            ctrl.sources.current_results.push(SourceTrack {
                source_id: "youtube_music".into(),
                source_kind: bitchord_streaming::SourceKind::YouTubeMusic,
                track_key: format!("yt:cycle_{i}"),
                track_id: format!("cycle_{i}"),
                title: format!("Cycle Track {i}"),
                artist: "Artist".into(),
                album: String::new(),
                duration_secs: Some(180),
                artwork_url: None,
                format_hint: None,
                quality_hint: None,
                provider: Some("YouTube Music".into()),
                is_atmos: false,
                is_hi_res: false,
                fallback_stream_url: None,
                artist_id: None,
            });
            ctrl.artwork_pipeline.clear_mem_caches();
            ctrl.artist_cache.clear();
            ctrl.collection_cache.clear();
            ctrl.sources.current_results.clear();
        }
        diagnostics::trim_process_working_set(true);
        let after = diagnostics::read_process_memory().working_set_bytes;
        assert!(ctrl.sources.current_results.is_empty());
        assert!(ctrl.artist_cache.is_empty());
        assert!(ctrl.collection_cache.is_empty());
        // Working set after 100 clear+trim cycles must stay bounded
        assert!(
            after <= baseline + 32 * 1024 * 1024,
            "working set grew unexpectedly: before={baseline}, after={after}"
        );
    }

    #[test]
    fn live_ui_style_switch_30_cycles_preserves_state_and_bounds_memory() {
        let rt = Arc::new(
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
        );
        let mut ctrl = AppController::new(AppSettings::default(), None, rt);
        ctrl.settings.audio.volume = 0.62;
        ctrl.shuffle_enabled = true;
        assert_eq!(ctrl.settings.ui.ui_style, "glass");

        let baseline = diagnostics::read_process_memory().working_set_bytes;
        for cycle in 0..30 {
            let next_style = if cycle % 2 == 0 { "clean" } else { "glass" };
            ctrl.settings.ui.ui_style = next_style.to_string();
            ctrl.settings.ui.clean_theme_mode =
                if cycle % 3 == 0 { "light" } else { "dark" }.to_string();
            ctrl.settings.ui.clean_accent =
                if cycle % 4 == 0 { "ocean" } else { "burgundy" }.to_string();
            assert_eq!(ctrl.settings.audio.volume, 0.62);
            assert!(ctrl.shuffle_enabled);
        }
        diagnostics::trim_process_working_set(true);
        let after = diagnostics::read_process_memory().working_set_bytes;
        assert_eq!(ctrl.settings.ui.ui_style, "glass");
        assert!(
            after <= baseline + 16 * 1024 * 1024,
            "working set grew unexpectedly across 30 style switches: before={baseline}, after={after}"
        );
    }
}
