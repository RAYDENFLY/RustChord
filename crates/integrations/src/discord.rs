use std::io::{Read, Write};

use serde_json::json;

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
    pub is_playing: bool,
    pub position_secs: u64,
    pub duration_secs: Option<u64>,
}

/// Official local Discord IPC client (never uses user-token gateway spoofing).
pub struct DiscordRpcClient {
    app_id: String,
    enabled: bool,
    privacy_hide_details: bool,
}

impl DiscordRpcClient {
    pub fn new(app_id: impl Into<String>, enabled: bool, privacy_hide_details: bool) -> Self {
        Self {
            app_id: app_id.into(),
            enabled,
            privacy_hide_details,
        }
    }

    pub fn update_activity(&self, activity: &DiscordActivity) -> DiscordStatus {
        if !self.enabled || self.app_id.trim().is_empty() {
            return DiscordStatus::Disabled;
        }
        let Some(mut pipe) = open_discord_ipc_pipe() else {
            return DiscordStatus::Disconnected;
        };

        let handshake = json!({
            "v": 1,
            "client_id": self.app_id,
        });
        if write_ipc_frame(&mut pipe, 0, &handshake.to_string()).is_err() {
            return DiscordStatus::Disconnected;
        }
        let _ = read_ipc_frame(&mut pipe);

        let details = if self.privacy_hide_details {
            "Listening to music".to_string()
        } else {
            activity.title.clone()
        };
        let state = if self.privacy_hide_details {
            "BitChord".to_string()
        } else if activity.is_playing {
            format!("by {}", activity.artist)
        } else {
            format!("Paused · {}", activity.artist)
        };

        let cmd = json!({
            "cmd": "SET_ACTIVITY",
            "args": {
                "pid": std::process::id(),
                "activity": {
                    "type": 2,
                    "details": details,
                    "state": state,
                    "assets": {
                        "large_text": if self.privacy_hide_details { "BitChord" } else { &activity.album }
                    }
                }
            },
            "nonce": "bitchord-1"
        });
        if write_ipc_frame(&mut pipe, 1, &cmd.to_string()).is_err() {
            return DiscordStatus::Disconnected;
        }
        DiscordStatus::Connected
    }
}

fn write_ipc_frame<W: Write>(w: &mut W, op: u32, payload: &str) -> std::io::Result<()> {
    let bytes = payload.as_bytes();
    w.write_all(&op.to_le_bytes())?;
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(bytes)?;
    w.flush()
}

fn read_ipc_frame<R: Read>(r: &mut R) -> std::io::Result<Vec<u8>> {
    let mut header = [0_u8; 8];
    r.read_exact(&mut header)?;
    let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    let capped = len.min(64 * 1024);
    let mut buf = vec![0_u8; capped];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

#[cfg(target_os = "windows")]
fn open_discord_ipc_pipe() -> Option<std::fs::File> {
    for i in 0..10 {
        let path = format!(r"\\?\pipe\discord-ipc-{i}");
        if let Ok(f) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
        {
            return Some(f);
        }
    }
    None
}

#[cfg(not(target_os = "windows"))]
fn open_discord_ipc_pipe() -> Option<std::fs::File> {
    None
}
