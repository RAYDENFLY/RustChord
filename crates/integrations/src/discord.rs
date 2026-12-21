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
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        DEFAULT_DISCORD_APP_ID
    } else {
        trimmed
    }
}

fn is_valid_app_id(app_id: &str) -> bool {
    let len = app_id.len();
    (17..=20).contains(&len) && app_id.bytes().all(|b| b.is_ascii_digit())
}

fn truncate_discord_field(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(target_os = "windows")]
fn diagnose_discord_pipes() -> &'static str {
    let mut saw_permission_denied = false;
    let mut saw_any_pipe = false;
    for i in 0..10 {
        let path = format!(r"\\.\pipe\discord-ipc-{i}");
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
        {
            Ok(_) => {
                saw_any_pipe = true;
                break;
            }
            Err(err) => {
                if err.kind() == std::io::ErrorKind::PermissionDenied {
                    saw_permission_denied = true;
                    saw_any_pipe = true;
                }
            }
        }
    }
    if saw_permission_denied {
        "Beda hak akses (jalankan RustCord & Discord di level yang sama)"
    } else if !saw_any_pipe {
        "Discord tidak terdeteksi (pastikan Discord desktop berjalan)"
    } else {
        "Gagal terhubung ke pipe IPC Discord"
    }
}

#[cfg(not(target_os = "windows"))]
fn diagnose_discord_pipes() -> &'static str {
    "Discord tidak terdeteksi"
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
                tracing::warn!(target: "rustcord::discord", app_id = %app_id, "Invalid Discord Application ID");
                set_status(
                    &status,
                    "Application ID tidak valid (harus 17-20 digit angka)",
                );
                continue;
            }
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
                    let diag = diagnose_discord_pipes();
                    tracing::warn!(target: "rustcord::discord", error = %err, diagnosis = %diag, "Discord IPC connect failed");
                    set_status(&status, diag);
                }
            }
        }

        if connected
            && dirty
            && last_sent.elapsed() >= Duration::from_secs(5)
            && let Some(ref mut c) = client
        {
            let res = match &current_activity {
                Some(act) if !(cfg.hide_when_paused && !act.is_playing) => {
                    send_discord_activity(c, &cfg, act)
                }
                _ => c
                    .clear_activity()
                    .map_err(|e| Box::new(e) as Box<dyn std::error::Error>),
            };
            match res {
                Ok(()) => {
                    last_sent = Instant::now();
                    dirty = false;
                }
                Err(err) => {
                    tracing::warn!(target: "rustcord::discord", error = %err, "Discord set_activity failed");
                    let _ = c.close();
                    client = None;
                    connected = false;
                    set_status(&status, "Terputus, mencoba ulang...");
                }
            }
        }
    }
}

fn send_discord_activity(
    client: &mut DiscordIpcClient,
    cfg: &DiscordPresenceConfig,
    act: &DiscordActivity,
) -> Result<(), Box<dyn std::error::Error>> {
    let details = if cfg.privacy_hide_details {
        "Listening to music".to_string()
    } else {
        truncate_discord_field(&act.title, 128)
    };

    let state = if cfg.privacy_hide_details {
        "RustCord".to_string()
    } else if act.is_playing {
        truncate_discord_field(&act.artist, 128)
    } else {
        truncate_discord_field(&format!("Dijeda · {}", act.artist), 128)
    };

    let large_image_url = if cfg.show_cover && !cfg.privacy_hide_details {
        act.artwork_url
            .as_deref()
            .filter(|u| (u.starts_with("https://") || u.starts_with("http://")) && u.len() <= 256)
    } else {
        None
    };

    let large_key = large_image_url.unwrap_or("rustcord_icon");
    let large_text = if cfg.privacy_hide_details || act.album.trim().is_empty() {
        "RustCord".to_string()
    } else {
        truncate_discord_field(&act.album, 128)
    };

    let mut payload = Activity::new()
        .activity_type(ActivityType::Listening)
        .details(&details)
        .state(&state)
        .assets(Assets::new().large_image(large_key).large_text(&large_text));

    if act.is_playing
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

    let watch_url = act
        .video_id
        .as_deref()
        .filter(|id| !id.trim().is_empty())
        .map(|id| format!("https://music.youtube.com/watch?v={id}"));

    if let Some(ref url) = watch_url
        && url.starts_with("https://")
    {
        payload = payload.buttons(vec![Button::new("Dengarkan di YouTube Music", url)]);
    }

    client.set_activity(payload)?;
    Ok(())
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
