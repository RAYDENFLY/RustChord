use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use discord_rich_presence::{
    DiscordIpc, DiscordIpcClient,
    activity::{Activity, ActivityType, Assets, Button, Timestamps},
};

/// Public Discord Application ID (17-20 digit numeric ID from Discord Developer Portal).
pub const DEFAULT_DISCORD_APP_ID: &str = "1321000000000000000";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscordStatus {
    Disabled,
    Connected,
    Disconnected,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiscordActivity {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub artwork_url: Option<String>,
    pub video_id: Option<String>,
    pub is_playing: bool,
    pub position_secs: u64,
    pub duration_secs: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscordPresenceConfig {
    pub app_id: String,
    pub enabled: bool,
    pub show_cover: bool,
    pub hide_when_paused: bool,
    pub privacy_hide_details: bool,
}

impl Default for DiscordPresenceConfig {
    fn default() -> Self {
        Self {
            app_id: DEFAULT_DISCORD_APP_ID.to_string(),
            enabled: true,
            show_cover: true,
            hide_when_paused: false,
            privacy_hide_details: false,
        }
    }
}

enum WorkerMsg {
    UpdateConfig(DiscordPresenceConfig),
    UpdateActivity(Option<DiscordActivity>),
    ReconnectNow,
    Shutdown,
}

/// Non-blocking Discord Rich Presence manager running on a dedicated IPC thread.
pub struct DiscordPresenceManager {
    tx: Sender<WorkerMsg>,
    status_text: Arc<Mutex<String>>,
}

impl DiscordPresenceManager {
    pub fn spawn(initial_cfg: DiscordPresenceConfig) -> Self {
        let (tx, rx) = mpsc::channel::<WorkerMsg>();
        let status_text = Arc::new(Mutex::new(if initial_cfg.enabled {
            "Menghubungkan ke Discord desktop...".to_string()
        } else {
            "Nonaktif".to_string()
        }));
        let st_clone = Arc::clone(&status_text);
        thread::Builder::new()
            .name("rustcord-discord-rpc".to_string())
            .spawn(move || discord_worker_loop(initial_cfg, rx, st_clone))
            .ok();
        Self { tx, status_text }
    }

    pub fn update_config(&self, cfg: DiscordPresenceConfig) {
        let _ = self.tx.send(WorkerMsg::UpdateConfig(cfg));
    }

    pub fn update_activity(&self, activity: Option<DiscordActivity>) {
        let _ = self.tx.send(WorkerMsg::UpdateActivity(activity));
    }

    pub fn reconnect(&self) {
        let _ = self.tx.send(WorkerMsg::ReconnectNow);
    }

    pub fn status_text(&self) -> String {
        self.status_text
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "Status tidak tersedia".to_string())
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(WorkerMsg::Shutdown);
    }
}

fn effective_app_id(raw: &str) -> &str {
    raw.trim()
}

fn is_valid_app_id(app_id: &str) -> bool {
    if app_id.is_empty() || app_id == DEFAULT_DISCORD_APP_ID {
        return false;
    }
    let len = app_id.len();
    (17..=20).contains(&len) && app_id.bytes().all(|b| b.is_ascii_digit())
}

fn normalize_discord_text(s: &str, fallback: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    let base = if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    };
    let count = base.chars().count();
    if count < 2 {
        format!("{base} ·")
    } else if count <= max_chars {
        base.to_string()
    } else {
        let mut out: String = base.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(target_os = "windows")]
fn list_discord_pipes() -> Vec<String> {
    let mut pipes = Vec::new();
    if let Ok(entries) = std::fs::read_dir(r"\\.\pipe\") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("discord-ipc-") {
                pipes.push(format!(r"\\.\pipe\{name}"));
            }
        }
    }
    pipes.sort();
    pipes
}

#[cfg(not(target_os = "windows"))]
fn list_discord_pipes() -> Vec<String> {
    Vec::new()
}

#[cfg(target_os = "windows")]
fn diagnose_discord_pipes(connect_err: &str) -> String {
    let pipes = list_discord_pipes();
    let mut saw_permission_denied = false;
    for i in 0..10 {
        let path = format!(r"\\.\pipe\discord-ipc-{i}");
        if !pipes.is_empty() && !pipes.contains(&path) {
            continue;
        }
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
        {
            Ok(_) => {}
            Err(err) => {
                if err.kind() == std::io::ErrorKind::PermissionDenied {
                    saw_permission_denied = true;
                }
            }
        }
    }
    if saw_permission_denied {
        "Beda hak akses (jalankan RustCord & Discord dengan level hak akses yang sama)".to_string()
    } else if pipes.is_empty() {
        "Discord tidak terdeteksi (pastikan Discord desktop berjalan)".to_string()
    } else {
        format!("Gagal terhubung ({connect_err})")
    }
}

#[cfg(not(target_os = "windows"))]
fn diagnose_discord_pipes(connect_err: &str) -> String {
    format!("Discord tidak terdeteksi ({connect_err})")
}

fn set_status(status: &Arc<Mutex<String>>, msg: &str) {
    if let Ok(mut guard) = status.lock() {
        *guard = msg.to_string();
    }
}

fn discord_worker_loop(
    mut cfg: DiscordPresenceConfig,
    rx: mpsc::Receiver<WorkerMsg>,
    status: Arc<Mutex<String>>,
) {
    let mut client: Option<DiscordIpcClient> = None;
    let mut connected = false;
    let mut current_activity: Option<DiscordActivity> = None;
    let mut last_reconnect_attempt = Instant::now() - Duration::from_secs(30);
    let mut last_sent = Instant::now() - Duration::from_secs(10);
    let mut dirty = false;

    loop {
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(WorkerMsg::Shutdown) => {
                if connected && let Some(ref mut c) = client {
                    let _ = c.clear_activity();
                    let _ = c.close();
                }
                break;
            }
            Ok(WorkerMsg::UpdateConfig(new_cfg)) => {
                let app_changed =
                    effective_app_id(&cfg.app_id) != effective_app_id(&new_cfg.app_id);
                cfg = new_cfg;
                if !cfg.enabled || app_changed {
                    if connected && let Some(ref mut c) = client {
                        let _ = c.clear_activity();
                        let _ = c.close();
                    }
                    client = None;
                    connected = false;
                    if !cfg.enabled {
                        set_status(&status, "Nonaktif");
                    } else {
                        last_reconnect_attempt = Instant::now() - Duration::from_secs(30);
                    }
                }
                dirty = true;
            }
            Ok(WorkerMsg::UpdateActivity(act)) => {
                current_activity = act;
                dirty = true;
            }
            Ok(WorkerMsg::ReconnectNow) => {
                if connected && let Some(ref mut c) = client {
                    let _ = c.close();
                }
                client = None;
                connected = false;
                last_reconnect_attempt = Instant::now() - Duration::from_secs(30);
                dirty = true;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        if !cfg.enabled {
            continue;
        }

        if !connected && last_reconnect_attempt.elapsed() >= Duration::from_secs(10) {
            last_reconnect_attempt = Instant::now();
            let app_id = effective_app_id(&cfg.app_id);
            if !is_valid_app_id(app_id) {
                tracing::warn!(target: "rustcord::discord", app_id = %app_id, "Invalid or placeholder Discord Application ID");
                set_status(
                    &status,
                    "Application ID tidak valid (isi ID 17-20 digit di Pengaturan > Umum)",
                );
                continue;
            }
            let detected_pipes = list_discord_pipes();
            tracing::info!(
                target: "rustcord::discord",
                app_id = %app_id,
                pipes = ?detected_pipes,
                "Attempting Discord IPC connect"
            );
            let mut new_client = DiscordIpcClient::new(app_id);
            match new_client.connect() {
                Ok(()) => {
                    tracing::info!(target: "rustcord::discord", app_id = %app_id, "Connected to Discord IPC");
                    set_status(&status, "Tersambung");
                    client = Some(new_client);
                    connected = true;
                    dirty = true;
                    last_sent = Instant::now() - Duration::from_secs(10);
                }
                Err(err) => {
                    let err_str = err.to_string();
                    let diag = diagnose_discord_pipes(&err_str);
                    tracing::warn!(
                        target: "rustcord::discord",
                        app_id = %app_id,
                        pipes = ?detected_pipes,
                        error = %err_str,
                        diagnosis = %diag,
                        "Discord IPC connect failed"
                    );
                    set_status(&status, &diag);
                }
            }
        }

        if connected
            && dirty
            && last_sent.elapsed() >= Duration::from_secs(1)
            && let Some(ref mut c) = client
        {
            let res = match &current_activity {
                Some(act) if !(cfg.hide_when_paused && !act.is_playing) => {
                    send_discord_activity_staged(c, &cfg, act)
                }
                _ => c.clear_activity().map_err(|e| e.to_string()),
            };
            match res {
                Ok(()) => {
                    last_sent = Instant::now();
                    dirty = false;
                    set_status(&status, "Tersambung");
                }
                Err(err) => {
                    tracing::warn!(target: "rustcord::discord", error = %err, "Discord set_activity failed");
                    if err.starts_with("IPC_DISCONNECTED:") {
                        let raw = err.trim_start_matches("IPC_DISCONNECTED:").trim();
                        let _ = c.close();
                        client = None;
                        connected = false;
                        set_status(&status, &format!("IPC terputus ({raw}), mencoba ulang..."));
                    } else if err.starts_with("Payload ditolak") {
                        last_sent = Instant::now();
                        dirty = false;
                        set_status(&status, &err);
                    } else {
                        let _ = c.close();
                        client = None;
                        connected = false;
                        set_status(&status, &format!("Terputus ({err}), mencoba ulang..."));
                    }
                }
            }
        }
    }
}

fn is_ipc_transport_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("failed to write")
        || lower.contains("failed to read")
        || lower.contains("broken pipe")
        || lower.contains("ipc socket")
        || lower.contains("os error")
        || lower.contains("eof")
        || lower.contains("not connected")
}

fn wrap_stage_err(err: String) -> String {
    if is_ipc_transport_error(&err) {
        format!("IPC_DISCONNECTED: {err}")
    } else {
        err
    }
}

fn send_discord_activity_staged(
    client: &mut DiscordIpcClient,
    cfg: &DiscordPresenceConfig,
    act: &DiscordActivity,
) -> Result<(), String> {
    if let Err(err_full) = send_discord_activity_with_opts(client, cfg, act, true, true, true, true)
    {
        let err_full = wrap_stage_err(err_full);
        if err_full.starts_with("IPC_DISCONNECTED:") {
            return Err(err_full);
        }
        tracing::warn!(target: "rustcord::discord", stage = "full", error = %err_full, "Discord payload rejected; retrying without buttons");

        if let Err(err_no_btn) =
            send_discord_activity_with_opts(client, cfg, act, true, true, true, false)
        {
            let err_no_btn = wrap_stage_err(err_no_btn);
            if err_no_btn.starts_with("IPC_DISCONNECTED:") {
                return Err(err_no_btn);
            }
            tracing::warn!(target: "rustcord::discord", stage = "no_buttons", error = %err_no_btn, "Discord payload rejected without buttons; retrying with asset key 'rustcord'");

            // Cover URL rejected -> try asset key "rustcord"
            if let Err(err_asset_key) =
                send_discord_activity_with_opts(client, cfg, act, true, false, true, false)
            {
                let err_asset_key = wrap_stage_err(err_asset_key);
                if err_asset_key.starts_with("IPC_DISCONNECTED:") {
                    return Err(err_asset_key);
                }
                tracing::warn!(
                    target: "rustcord::discord",
                    stage = "asset_key_rustcord",
                    error = %err_asset_key,
                    "Discord rejected cover/asset 'rustcord' (unggah aset 'rustcord' 512x512 PNG ke Developer Portal > Rich Presence > Art Assets); retrying without assets"
                );

                // Omit assets completely, keep timestamps
                if let Err(err_no_assets) =
                    send_discord_activity_with_opts(client, cfg, act, false, false, true, false)
                {
                    let err_no_assets = wrap_stage_err(err_no_assets);
                    if err_no_assets.starts_with("IPC_DISCONNECTED:") {
                        return Err(err_no_assets);
                    }
                    tracing::warn!(target: "rustcord::discord", stage = "no_assets", error = %err_no_assets, "Discord rejected timestamps; retrying minimal (details + state)");

                    send_discord_activity_with_opts(client, cfg, act, false, false, false, false)
                        .map_err(|err_min| {
                        let w = wrap_stage_err(err_min);
                        if w.starts_with("IPC_DISCONNECTED:") {
                            w
                        } else {
                            format!("Payload ditolak Discord: {w}")
                        }
                    })?;
                    tracing::info!(target: "rustcord::discord", "Discord accepted minimal payload (details+state only)");
                    return Ok(());
                }
                tracing::info!(target: "rustcord::discord", "Discord accepted payload without assets");
                return Ok(());
            }
            tracing::info!(target: "rustcord::discord", "Discord accepted payload with asset key 'rustcord'");
            return Ok(());
        }
        tracing::info!(target: "rustcord::discord", "Discord accepted payload without buttons");
    }
    Ok(())
}

fn send_discord_activity(
    client: &mut DiscordIpcClient,
    cfg: &DiscordPresenceConfig,
    act: &DiscordActivity,
) -> Result<(), Box<dyn std::error::Error>> {
    send_discord_activity_with_opts(client, cfg, act, true, true, true, true)
        .map_err(|e| std::io::Error::other(e).into())
}

fn send_discord_activity_with_opts(
    client: &mut DiscordIpcClient,
    cfg: &DiscordPresenceConfig,
    act: &DiscordActivity,
    include_assets: bool,
    include_cover_url: bool,
    include_timestamps: bool,
    include_buttons: bool,
) -> Result<(), String> {
    let details = if cfg.privacy_hide_details {
        "Listening to music".to_string()
    } else {
        normalize_discord_text(&act.title, "Memutar Musik", 128)
    };

    let state = if cfg.privacy_hide_details {
        "RustCord".to_string()
    } else if act.is_playing {
        normalize_discord_text(&act.artist, "Artis Tidak Diketahui", 128)
    } else {
        normalize_discord_text(&format!("Dijeda · {}", act.artist), "Dijeda", 128)
    };

    let large_text = if cfg.privacy_hide_details || act.album.trim().is_empty() {
        "RustCord".to_string()
    } else {
        normalize_discord_text(&act.album, "RustCord", 128)
    };

    let mut payload = Activity::new()
        .activity_type(ActivityType::Listening)
        .details(&details)
        .state(&state);

    if include_assets {
        let large_image_url = if include_cover_url && cfg.show_cover && !cfg.privacy_hide_details {
            act.artwork_url
                .as_deref()
                .filter(|u| u.starts_with("https://") && u.len() <= 256)
        } else {
            None
        };
        let large_key = large_image_url.unwrap_or("rustcord");
        payload = payload.assets(Assets::new().large_image(large_key).large_text(&large_text));
    }

    if include_timestamps
        && act.is_playing
        && let Ok(now_epoch) = SystemTime::now().duration_since(UNIX_EPOCH)
    {
        let start = now_epoch.as_secs().saturating_sub(act.position_secs) as i64;
        let ts = if let Some(dur) = act.duration_secs.filter(|&d| d > 0) {
            Timestamps::new().start(start).end(start + dur as i64)
        } else {
            Timestamps::new().start(start)
        };
        payload = payload.timestamps(ts);
    }

    let watch_url = if include_buttons {
        act.video_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .map(|id| format!("https://music.youtube.com/watch?v={id}"))
            .filter(|u| u.starts_with("https://") && u.len() <= 512)
    } else {
        None
    };

    if let Some(ref url) = watch_url {
        payload = payload.buttons(vec![Button::new("Dengarkan di YouTube Music", url)]);
    }

    client.set_activity(payload).map_err(|e| e.to_string())
}

/// Synchronous wrapper kept for compatibility and unit tests.
pub struct DiscordRpcClient {
    cfg: DiscordPresenceConfig,
}

impl DiscordRpcClient {
    pub fn new(app_id: impl Into<String>, enabled: bool, privacy_hide_details: bool) -> Self {
        Self {
            cfg: DiscordPresenceConfig {
                app_id: app_id.into(),
                enabled,
                show_cover: true,
                hide_when_paused: false,
                privacy_hide_details,
            },
        }
    }

    pub fn update_activity(&self, activity: &DiscordActivity) -> DiscordStatus {
        if !self.cfg.enabled || self.cfg.app_id.trim().is_empty() {
            return DiscordStatus::Disabled;
        }
        let app_id = effective_app_id(&self.cfg.app_id);
        if !is_valid_app_id(app_id) {
            return DiscordStatus::Disconnected;
        }
        let mut client = DiscordIpcClient::new(app_id);
        if client.connect().is_err() {
            return DiscordStatus::Disconnected;
        }
        let res = send_discord_activity(&mut client, &self.cfg, activity);
        let _ = client.close();
        if res.is_ok() {
            DiscordStatus::Connected
        } else {
            DiscordStatus::Disconnected
        }
    }
}
