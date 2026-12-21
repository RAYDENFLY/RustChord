use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use discord_rich_presence::{
    DiscordIpc, DiscordIpcClient,
    activity::{Activity, ActivityType, Assets, Button, Timestamps},
};

/// Public Discord Application ID (non-secret; replace with your Discord Developer Portal App ID).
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
    Shutdown,
}

/// Non-blocking Discord Rich Presence manager running on a dedicated IPC thread.
pub struct DiscordPresenceManager {
    tx: Sender<WorkerMsg>,
}

impl DiscordPresenceManager {
    pub fn spawn(initial_cfg: DiscordPresenceConfig) -> Self {
        let (tx, rx) = mpsc::channel::<WorkerMsg>();
        thread::Builder::new()
            .name("rustcord-discord-rpc".to_string())
            .spawn(move || discord_worker_loop(initial_cfg, rx))
            .ok();
        Self { tx }
    }

    pub fn update_config(&self, cfg: DiscordPresenceConfig) {
        let _ = self.tx.send(WorkerMsg::UpdateConfig(cfg));
    }

    pub fn update_activity(&self, activity: Option<DiscordActivity>) {
        let _ = self.tx.send(WorkerMsg::UpdateActivity(activity));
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

fn discord_worker_loop(mut cfg: DiscordPresenceConfig, rx: mpsc::Receiver<WorkerMsg>) {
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
                }
                dirty = true;
            }
            Ok(WorkerMsg::UpdateActivity(act)) => {
                current_activity = act;
                dirty = true;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        if !cfg.enabled {
            continue;
        }

        if !connected && last_reconnect_attempt.elapsed() >= Duration::from_secs(12) {
            last_reconnect_attempt = Instant::now();
            let app_id = effective_app_id(&cfg.app_id);
            let mut new_client = DiscordIpcClient::new(app_id);
            if new_client.connect().is_ok() {
                client = Some(new_client);
                connected = true;
                dirty = true;
            }
        }

        if connected
            && dirty
            && last_sent.elapsed() >= Duration::from_secs(5)
            && let Some(ref mut c) = client
        {
            let ok = match &current_activity {
                Some(act) if !(cfg.hide_when_paused && !act.is_playing) => {
                    send_discord_activity(c, &cfg, act).is_ok()
                }
                _ => c.clear_activity().is_ok(),
            };
            if ok {
                last_sent = Instant::now();
                dirty = false;
            } else {
                let _ = c.close();
                client = None;
                connected = false;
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
        act.title.clone()
    };

    let state = if cfg.privacy_hide_details {
        "RustChord".to_string()
    } else if act.is_playing {
        act.artist.clone()
    } else {
        format!("Dijeda · {}", act.artist)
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
        "RustChord".to_string()
    } else {
        act.album.clone()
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

    if let Some(ref url) = watch_url {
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
        let mut client = DiscordIpcClient::new(effective_app_id(&self.cfg.app_id));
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
