use std::collections::VecDeque;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use discord_rich_presence::{DiscordIpc, DiscordIpcClient};
use serde_json::{Value, json};

/// Official RustCord Discord Application ID (IPC local Rich Presence only).
pub const DEFAULT_DISCORD_APP_ID: &str = "1585226156221669508";

const RATE_LIMIT_MAX: usize = 5;
const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(20);
const SEEK_DEBOUNCE: Duration = Duration::from_millis(500);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);
const RECONNECT_BACKOFF_SECS: [u64; 5] = [2, 5, 10, 20, 30];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscordStatus {
    Disabled,
    Disconnected,
    Connected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiscordStatusDisplay {
    AppName,
    ArtistName,
    #[default]
    TrackName,
}

impl DiscordStatusDisplay {
    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "app" | "app_name" | "name" => Self::AppName,
            "artist" | "artist_name" | "state" => Self::ArtistName,
            _ => Self::TrackName,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::AppName => "app",
            Self::ArtistName => "artist",
            Self::TrackName => "track",
        }
    }

    pub fn as_ipc_u8(self) -> u8 {
        match self {
            Self::AppName => 0,
            Self::ArtistName => 1,
            Self::TrackName => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscordPresenceConfig {
    pub app_id: String,
    pub enabled: bool,
    pub show_cover: bool,
    pub hide_when_paused: bool,
    pub privacy_hide_details: bool,
    pub status_display: DiscordStatusDisplay,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscordActivity {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub artwork_url: Option<String>,
    pub video_id: Option<String>,
    pub quality_text: Option<String>,
    pub is_playing: bool,
    pub position_secs: u64,
    pub duration_secs: Option<u64>,
}

enum WorkerMsg {
    UpdateConfig(DiscordPresenceConfig),
    UpdateActivity {
        activity: Option<DiscordActivity>,
        reason: String,
    },
    ReconnectNow,
    Shutdown,
}

/// Sliding-window Discord IPC rate limiter (max 5 `SET_ACTIVITY` updates per 20s).
#[derive(Debug, Clone)]
pub struct DiscordRateLimiter {
    sent_at: VecDeque<Instant>,
    max_updates: usize,
    window: Duration,
}

impl Default for DiscordRateLimiter {
    fn default() -> Self {
        Self::new(RATE_LIMIT_MAX, RATE_LIMIT_WINDOW)
    }
}

impl DiscordRateLimiter {
    pub fn new(max_updates: usize, window: Duration) -> Self {
        Self {
            sent_at: VecDeque::with_capacity(max_updates + 1),
            max_updates,
            window,
        }
    }

    pub fn prune(&mut self, now: Instant) {
        while let Some(&front) = self.sent_at.front() {
            if now.saturating_duration_since(front) >= self.window {
                self.sent_at.pop_front();
            } else {
                break;
            }
        }
    }

    pub fn can_send(&mut self, now: Instant) -> bool {
        self.prune(now);
        self.sent_at.len() < self.max_updates
    }

    pub fn next_slot_at(&mut self, now: Instant) -> Option<Instant> {
        self.prune(now);
        if self.sent_at.len() < self.max_updates {
            None
        } else {
            self.sent_at.front().map(|&oldest| oldest + self.window)
        }
    }

    pub fn record_sent(&mut self, now: Instant) {
        self.prune(now);
        self.sent_at.push_back(now);
    }

    pub fn in_window_count(&mut self, now: Instant) -> usize {
        self.prune(now);
        self.sent_at.len()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityDiffKind {
    Unchanged,
    Seek,
    Immediate,
}

/// Classifies an incoming `DiscordActivity` against the previous accepted state so normal
/// 1-second playback progress ticks do not waste Discord's 5-per-20s rate limit.
pub fn classify_activity_diff(
    prev: Option<(&DiscordActivity, i64)>,
    next: Option<&DiscordActivity>,
    now_unix: i64,
) -> (ActivityDiffKind, i64) {
    let Some(next_act) = next else {
        return if prev.is_some() {
            (ActivityDiffKind::Immediate, 0)
        } else {
            (ActivityDiffKind::Unchanged, 0)
        };
    };
    let next_anchor = now_unix - next_act.position_secs as i64;
    let Some((prev_act, prev_anchor)) = prev else {
        return (ActivityDiffKind::Immediate, next_anchor);
    };

    let meta_changed = prev_act.title != next_act.title
        || prev_act.artist != next_act.artist
        || prev_act.album != next_act.album
        || prev_act.artwork_url != next_act.artwork_url
        || prev_act.video_id != next_act.video_id
        || prev_act.quality_text != next_act.quality_text
        || prev_act.is_playing != next_act.is_playing
        || prev_act.duration_secs != next_act.duration_secs;

    if meta_changed {
        return (ActivityDiffKind::Immediate, next_anchor);
    }

    if !next_act.is_playing {
        return (ActivityDiffKind::Unchanged, prev_anchor);
    }

    let anchor_drift = (next_anchor - prev_anchor).abs();
    if anchor_drift > 2 {
        (ActivityDiffKind::Seek, next_anchor)
    } else {
        (ActivityDiffKind::Unchanged, prev_anchor)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscordDiagnosticsSnapshot {
    pub pipe_results: Vec<(String, String)>,
    pub connected_pipe: Option<String>,
    pub handshake_status: String,
    pub last_discord_error: Option<String>,
    pub last_success_unix: Option<i64>,
    pub dropped_updates_count: u64,
    pub rustcord_elevated: bool,
    pub discord_processes: Vec<(String, bool)>,
    pub elevation_mismatch: bool,
}

impl DiscordDiagnosticsSnapshot {
    pub fn format_summary(&self) -> String {
        let mut lines = Vec::new();
        if self.elevation_mismatch {
            lines.push(
                "PERINGATAN: Discord dan RustCord harus berjalan dengan hak akses yang sama."
                    .to_string(),
            );
        }
        lines.push(format!(
            "Pipe tersambung: {} | Handshake: {}",
            self.connected_pipe.as_deref().unwrap_or("Tidak ada"),
            if self.handshake_status.is_empty() {
                "Belum"
            } else {
                &self.handshake_status
            }
        ));
        if let Some(ref err) = self.last_discord_error {
            lines.push(format!("Error Discord terakhir: {err}"));
        }
        let last_ok = self
            .last_success_unix
            .map(format_unix_hms)
            .unwrap_or_else(|| "Belum ada".to_string());
        lines.push(format!(
            "Update berhasil terakhir: {last_ok} | Update digabung/dibuang: {}",
            self.dropped_updates_count
        ));
        let proc_str = if self.discord_processes.is_empty() {
            "Tidak terdeteksi".to_string()
        } else {
            self.discord_processes
                .iter()
                .map(|(n, elev)| format!("{n} ({})", if *elev { "Admin" } else { "Normal" }))
                .collect::<Vec<_>>()
                .join(", ")
        };
        lines.push(format!(
            "Hak akses RustCord: {} | Proses Discord: {proc_str}",
            if self.rustcord_elevated {
                "Admin"
            } else {
                "Normal"
            }
        ));
        if !self.pipe_results.is_empty() {
            let pipes_line = self
                .pipe_results
                .iter()
                .map(|(p, r)| format!("{}: {r}", p.trim_start_matches(r"\\.\pipe\")))
                .collect::<Vec<_>>()
                .join(" | ");
            lines.push(format!("Hasil pipe 0-9: {pipes_line}"));
        }
        lines.join("\n")
    }
}

#[derive(Clone)]
pub struct DiscordPresenceManager {
    tx: mpsc::Sender<WorkerMsg>,
    status_text: Arc<Mutex<String>>,
    diagnostics: Arc<Mutex<DiscordDiagnosticsSnapshot>>,
}

impl DiscordPresenceManager {
    pub fn spawn(cfg: DiscordPresenceConfig) -> Self {
        let (tx, rx) = mpsc::channel();
        let initial_status = if cfg.enabled {
            "Menunggu Discord desktop".to_string()
        } else {
            "Nonaktif".to_string()
        };
        let status_text = Arc::new(Mutex::new(initial_status));
        let diagnostics = Arc::new(Mutex::new(DiscordDiagnosticsSnapshot {
            rustcord_elevated: is_current_process_elevated(),
            discord_processes: detect_discord_processes(),
            handshake_status: "Belum".to_string(),
            ..Default::default()
        }));
        let status_clone = Arc::clone(&status_text);
        let diag_clone = Arc::clone(&diagnostics);
        thread::Builder::new()
            .name("discord-rpc".into())
            .spawn(move || discord_worker_loop(cfg, rx, status_clone, diag_clone))
            .ok();
        Self {
            tx,
            status_text,
            diagnostics,
        }
    }

    pub fn update_config(&self, cfg: DiscordPresenceConfig) {
        let _ = self.tx.send(WorkerMsg::UpdateConfig(cfg));
    }

    pub fn update_activity(&self, activity: Option<DiscordActivity>) {
        self.update_activity_with_reason(activity, "playback_event");
    }

    pub fn update_activity_with_reason(&self, activity: Option<DiscordActivity>, reason: &str) {
        let _ = self.tx.send(WorkerMsg::UpdateActivity {
            activity,
            reason: reason.to_string(),
        });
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

    pub fn diagnostics_snapshot(&self) -> DiscordDiagnosticsSnapshot {
        self.diagnostics
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn diagnostics_text(&self) -> String {
        self.diagnostics_snapshot().format_summary()
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(WorkerMsg::Shutdown);
    }
}

fn effective_app_id(raw: &str) -> &str {
    raw.trim()
}

fn is_valid_app_id(app_id: &str) -> bool {
    if app_id.is_empty() || app_id == "1321000000000000000" {
        return false;
    }
    let len = app_id.len();
    (17..=20).contains(&len) && app_id.bytes().all(|b| b.is_ascii_digit())
}

/// Normalizes artwork URLs into short, public HTTPS URLs accepted by Discord Rich Presence:
/// - `lh3.googleusercontent.com` / `yt3.ggpht.com` -> stripped query + `=w512-h512-l90-rj`
/// - `i.ytimg.com` -> `https://i.ytimg.com/vi/<id>/hqdefault.jpg`
/// - Returns `None` for non-HTTPS, local, or overly long URLs (caller falls back to `"rustcord"`).
pub fn normalize_discord_cover_url(raw: Option<&str>, video_id: Option<&str>) -> Option<String> {
    if let Some(url) = raw.map(str::trim).filter(|u| u.starts_with("https://")) {
        let base = url.split('?').next().unwrap_or(url);
        if base.contains("lh3.googleusercontent.com") || base.contains("yt3.ggpht.com") {
            let root = base.rfind('=').map(|i| &base[..i]).unwrap_or(base);
            let normalized = format!("{root}=w512-h512-l90-rj");
            if normalized.len() <= 256 {
                return Some(normalized);
            }
        }
        if base.contains("i.ytimg.com") {
            if let Some(vid) = video_id.map(str::trim).filter(|v| !v.is_empty()) {
                return Some(format!("https://i.ytimg.com/vi/{vid}/hqdefault.jpg"));
            }
            if base.len() <= 256 {
                return Some(base.to_string());
            }
        }
        if base.len() <= 256 && !base.contains("127.0.0.1") && !base.contains("localhost") {
            return Some(base.to_string());
        }
    }
    video_id
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(|vid| format!("https://i.ytimg.com/vi/{vid}/hqdefault.jpg"))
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
fn is_current_process_elevated() -> bool {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn CloseHandle(h: *mut c_void) -> i32;
    }
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(proc: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
        fn GetTokenInformation(
            token: *mut c_void,
            class: u32,
            info: *mut c_void,
            len: u32,
            ret_len: *mut u32,
        ) -> i32;
    }
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_ELEVATION: u32 = 20;
    let mut token: *mut c_void = std::ptr::null_mut();
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 || token.is_null() {
            return false;
        }
        let mut elevated: u32 = 0;
        let mut ret_len: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TOKEN_ELEVATION,
            (&mut elevated as *mut u32).cast::<c_void>(),
            4,
            &mut ret_len,
        );
        CloseHandle(token);
        ok != 0 && elevated != 0
    }
}

#[cfg(not(target_os = "windows"))]
fn is_current_process_elevated() -> bool {
    false
}

#[cfg(target_os = "windows")]
fn detect_discord_processes() -> Vec<(String, bool)> {
    use std::ffi::c_void;
    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Process32FirstW(snap: *mut c_void, entry: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(snap: *mut c_void, entry: *mut ProcessEntry32W) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn CloseHandle(h: *mut c_void) -> i32;
    }
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(proc: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
        fn GetTokenInformation(
            token: *mut c_void,
            class: u32,
            info: *mut c_void,
            len: u32,
            ret_len: *mut u32,
        ) -> i32;
    }
    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_ELEVATION: u32 = 20;

    let mut found: Vec<(String, bool)> = Vec::new();
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap.is_null() || snap as isize == -1 {
        return found;
    }
    let mut entry: ProcessEntry32W = unsafe { std::mem::zeroed() };
    entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
    if unsafe { Process32FirstW(snap, &mut entry) } != 0 {
        loop {
            let end = entry
                .sz_exe_file
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.sz_exe_file.len());
            let name = String::from_utf16_lossy(&entry.sz_exe_file[..end]);
            let is_discord = name.eq_ignore_ascii_case("Discord.exe")
                || name.eq_ignore_ascii_case("DiscordPTB.exe")
                || name.eq_ignore_ascii_case("DiscordCanary.exe");
            if is_discord && !found.iter().any(|(n, _)| n.eq_ignore_ascii_case(&name)) {
                let mut is_elev = false;
                let h_proc = unsafe {
                    OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32_process_id)
                };
                if !h_proc.is_null() {
                    let mut tok: *mut c_void = std::ptr::null_mut();
                    if unsafe { OpenProcessToken(h_proc, TOKEN_QUERY, &mut tok) } != 0
                        && !tok.is_null()
                    {
                        let mut elev: u32 = 0;
                        let mut ret: u32 = 0;
                        if unsafe {
                            GetTokenInformation(
                                tok,
                                TOKEN_ELEVATION,
                                (&mut elev as *mut u32).cast::<c_void>(),
                                4,
                                &mut ret,
                            )
                        } != 0
                        {
                            is_elev = elev != 0;
                        }
                        unsafe { CloseHandle(tok) };
                    }
                    unsafe { CloseHandle(h_proc) };
                } else if std::io::Error::last_os_error().raw_os_error() == Some(5) {
                    // ERROR_ACCESS_DENIED opening Discord process from non-elevated RustCord -> Discord is elevated
                    is_elev = true;
                }
                found.push((name, is_elev));
            }
            if unsafe { Process32NextW(snap, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe { CloseHandle(snap) };
    found
}

#[cfg(not(target_os = "windows"))]
fn detect_discord_processes() -> Vec<(String, bool)> {
    Vec::new()
}

fn format_unix_hms(unix_secs: i64) -> String {
    let secs = unix_secs.rem_euclid(86_400);
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02} UTC")
}

#[cfg(target_os = "windows")]
fn probe_discord_pipes_detailed() -> (Vec<(String, String)>, bool) {
    let pipes = list_discord_pipes();
    let mut results = Vec::with_capacity(10);
    let mut saw_permission_denied = false;
    for i in 0..10 {
        let path = format!(r"\\.\pipe\discord-ipc-{i}");
        if !pipes.is_empty() && !pipes.contains(&path) {
            results.push((path, "Tidak ada".to_string()));
            continue;
        }
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
        {
            Ok(_) => results.push((path, "Tersedia".to_string())),
            Err(err) => {
                if err.kind() == std::io::ErrorKind::PermissionDenied {
                    saw_permission_denied = true;
                    results.push((path, "Izin ditolak".to_string()));
                } else {
                    results.push((path, format!("Gagal ({})", err.kind())));
                }
            }
        }
    }
    (results, saw_permission_denied)
}

#[cfg(not(target_os = "windows"))]
fn probe_discord_pipes_detailed() -> (Vec<(String, String)>, bool) {
    (Vec::new(), false)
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

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
struct PendingUpdate {
    reason: String,
    ready_at: Instant,
    activity: Option<DiscordActivity>,
    received_at: Instant,
}

fn queue_coalesced(
    pending: &mut Option<PendingUpdate>,
    reason: String,
    ready_at: Instant,
    activity: Option<DiscordActivity>,
    now: Instant,
    diagnostics: &Arc<Mutex<DiscordDiagnosticsSnapshot>>,
) {
    if let Some(prev) = pending.take() {
        if let Ok(mut d) = diagnostics.lock() {
            d.dropped_updates_count = d.dropped_updates_count.saturating_add(1);
        }
        tracing::debug!(
            target: "rustcord::discord",
            dropped_reason = %prev.reason,
            new_reason = %reason,
            "Coalesced pending Discord presence update to latest state"
        );
    }
    *pending = Some(PendingUpdate {
        reason,
        ready_at,
        activity,
        received_at: now,
    });
}

fn refresh_elevation_diag(diagnostics: &Arc<Mutex<DiscordDiagnosticsSnapshot>>) -> bool {
    let rustcord_elev = is_current_process_elevated();
    let procs = detect_discord_processes();
    let mismatch = procs.iter().any(|(_, elev)| *elev != rustcord_elev);
    if let Ok(mut d) = diagnostics.lock() {
        d.rustcord_elevated = rustcord_elev;
        d.discord_processes = procs;
        d.elevation_mismatch = mismatch;
    }
    mismatch
}

fn discord_worker_loop(
    mut cfg: DiscordPresenceConfig,
    rx: mpsc::Receiver<WorkerMsg>,
    status: Arc<Mutex<String>>,
    diagnostics: Arc<Mutex<DiscordDiagnosticsSnapshot>>,
) {
    let mut client: Option<DiscordIpcClient> = None;
    let mut connected = false;
    let mut current_activity: Option<DiscordActivity> = None;
    let mut last_accepted: Option<(DiscordActivity, i64)> = None;
    let mut pending: Option<PendingUpdate> = None;
    let mut rate_limiter = DiscordRateLimiter::default();
    let mut backoff_idx: usize = 0;
    let mut next_reconnect_at = Instant::now();
    let mut next_heartbeat_at = Instant::now() + HEARTBEAT_INTERVAL;

    loop {
        let now = Instant::now();
        let mut next_deadline: Option<Instant> = None;

        if cfg.enabled && !connected {
            next_deadline = Some(match next_deadline {
                Some(d) => d.min(next_reconnect_at),
                None => next_reconnect_at,
            });
        }
        if connected && let Some(ref p) = pending {
            let slot_at = rate_limiter.next_slot_at(now).unwrap_or(now);
            let dispatch_at = p.ready_at.max(slot_at);
            next_deadline = Some(match next_deadline {
                Some(d) => d.min(dispatch_at),
                None => dispatch_at,
            });
        }
        if connected {
            next_deadline = Some(match next_deadline {
                Some(d) => d.min(next_heartbeat_at),
                None => next_heartbeat_at,
            });
        }

        let msg_opt = match next_deadline {
            Some(deadline) => {
                let timeout = deadline.saturating_duration_since(now);
                match rx.recv_timeout(timeout) {
                    Ok(m) => Some(m),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            None => match rx.recv() {
                Ok(m) => Some(m),
                Err(_) => break,
            },
        };

        // Drain all currently queued messages in a single burst so rapid actions coalesce immediately.
        let mut burst = Vec::new();
        if let Some(m) = msg_opt {
            burst.push(m);
        }
        while let Ok(m) = rx.try_recv() {
            burst.push(m);
        }

        let mut should_exit = false;
        for msg in burst {
            match msg {
                WorkerMsg::Shutdown => {
                    if connected && let Some(ref mut c) = client {
                        let _ = send_clear_activity_raw(c);
                        let _ = c.close();
                    }
                    should_exit = true;
                    break;
                }
                WorkerMsg::UpdateConfig(new_cfg) => {
                    let app_changed =
                        effective_app_id(&cfg.app_id) != effective_app_id(&new_cfg.app_id);
                    let was_enabled = cfg.enabled;
                    cfg = new_cfg;
                    if !cfg.enabled || app_changed {
                        if connected && let Some(ref mut c) = client {
                            let _ = send_clear_activity_raw(c);
                            let _ = c.close();
                        }
                        client = None;
                        connected = false;
                        pending = None;
                        backoff_idx = 0;
                        if !cfg.enabled {
                            set_status(&status, "Nonaktif");
                        } else {
                            next_reconnect_at = Instant::now();
                        }
                    } else if !was_enabled || current_activity.is_some() {
                        queue_coalesced(
                            &mut pending,
                            "config_change".to_string(),
                            Instant::now(),
                            current_activity.clone(),
                            Instant::now(),
                            &diagnostics,
                        );
                    }
                }
                WorkerMsg::UpdateActivity { activity, reason } => {
                    let now_u = now_unix_secs();
                    let prev_ref = last_accepted.as_ref().map(|(a, anch)| (a, *anch));
                    let (diff_kind, next_anchor) =
                        classify_activity_diff(prev_ref, activity.as_ref(), now_u);
                    match diff_kind {
                        ActivityDiffKind::Unchanged => {}
                        ActivityDiffKind::Seek => {
                            if let Some(ref act) = activity {
                                last_accepted = Some((act.clone(), next_anchor));
                            }
                            current_activity = activity.clone();
                            queue_coalesced(
                                &mut pending,
                                format!("seek({reason})"),
                                Instant::now() + SEEK_DEBOUNCE,
                                activity,
                                Instant::now(),
                                &diagnostics,
                            );
                        }
                        ActivityDiffKind::Immediate => {
                            if let Some(ref act) = activity {
                                last_accepted = Some((act.clone(), next_anchor));
                            } else {
                                last_accepted = None;
                            }
                            current_activity = activity.clone();
                            queue_coalesced(
                                &mut pending,
                                reason,
                                Instant::now(),
                                activity,
                                Instant::now(),
                                &diagnostics,
                            );
                        }
                    }
                }
                WorkerMsg::ReconnectNow => {
                    if connected && let Some(ref mut c) = client {
                        let _ = c.close();
                    }
                    client = None;
                    connected = false;
                    backoff_idx = 0;
                    next_reconnect_at = Instant::now();
                    queue_coalesced(
                        &mut pending,
                        "manual_reconnect".to_string(),
                        Instant::now(),
                        current_activity.clone(),
                        Instant::now(),
                        &diagnostics,
                    );
                }
            }
        }
        if should_exit {
            break;
        }

        if !cfg.enabled {
            continue;
        }

        let now = Instant::now();

        // 1. Reconnect with exponential backoff [2, 5, 10, 20, 30s]
        if !connected && now >= next_reconnect_at {
            let app_id = effective_app_id(&cfg.app_id);
            if !is_valid_app_id(app_id) {
                tracing::warn!(target: "rustcord::discord", app_id = %app_id, "Invalid Discord Application ID");
                set_status(
                    &status,
                    "Application ID tidak valid (isi ID 17-20 digit di Pengaturan > Umum)",
                );
                next_reconnect_at = now + Duration::from_secs(30);
                continue;
            }
            let detected_pipes = list_discord_pipes();
            let mismatch = refresh_elevation_diag(&diagnostics);
            let (pipe_probe, _) = probe_discord_pipes_detailed();
            if let Ok(mut d) = diagnostics.lock() {
                d.pipe_results = pipe_probe;
            }
            tracing::info!(
                target: "rustcord::discord",
                app_id = %app_id,
                pipes = ?detected_pipes,
                backoff_step = backoff_idx,
                elevation_mismatch = mismatch,
                "Attempting Discord IPC connect"
            );
            let mut new_client = DiscordIpcClient::new(app_id);
            match new_client.connect() {
                Ok(()) => {
                    tracing::info!(target: "rustcord::discord", app_id = %app_id, "Connected to Discord IPC");
                    set_status(&status, "Tersambung");
                    if let Ok(mut d) = diagnostics.lock() {
                        d.connected_pipe = detected_pipes
                            .first()
                            .cloned()
                            .or_else(|| Some(r"\\.\pipe\discord-ipc-0".to_string()));
                        d.handshake_status = "OK (READY)".to_string();
                        d.last_discord_error = None;
                    }
                    client = Some(new_client);
                    connected = true;
                    backoff_idx = 0;
                    next_heartbeat_at = now + HEARTBEAT_INTERVAL;
                    if current_activity.is_some() && pending.is_none() {
                        queue_coalesced(
                            &mut pending,
                            "reconnected_sync".to_string(),
                            now,
                            current_activity.clone(),
                            now,
                            &diagnostics,
                        );
                    }
                }
                Err(err) => {
                    let err_str = err.to_string();
                    let diag = if mismatch {
                        "Discord dan RustCord harus berjalan dengan hak akses yang sama".to_string()
                    } else {
                        diagnose_discord_pipes(&err_str)
                    };
                    if let Ok(mut d) = diagnostics.lock() {
                        d.connected_pipe = None;
                        d.handshake_status = format!("Gagal: {err_str}");
                        d.last_discord_error = Some(diag.clone());
                    }
                    let wait_secs =
                        RECONNECT_BACKOFF_SECS[backoff_idx.min(RECONNECT_BACKOFF_SECS.len() - 1)];
                    backoff_idx = (backoff_idx + 1).min(RECONNECT_BACKOFF_SECS.len() - 1);
                    next_reconnect_at = now + Duration::from_secs(wait_secs);
                    tracing::warn!(
                        target: "rustcord::discord",
                        app_id = %app_id,
                        error = %err_str,
                        diagnosis = %diag,
                        next_retry_secs = wait_secs,
                        "Discord IPC connect failed"
                    );
                    set_status(&status, &diag);
                }
            }
        }

        // 2. Dispatch coalesced pending update if debounce + 5-per-20s rate limit allow
        if connected
            && let Some(ref p) = pending
            && now >= p.ready_at
        {
            if !rate_limiter.can_send(now) {
                let slot_at = rate_limiter.next_slot_at(now).unwrap_or(now);
                tracing::debug!(
                    target: "rustcord::discord",
                    reason = %p.reason,
                    wait_ms = slot_at.saturating_duration_since(now).as_millis() as u64,
                    in_window = rate_limiter.in_window_count(now),
                    "Discord rate limit (5/20s) reached; deferring latest coalesced update"
                );
            } else if let Some(ref mut c) = client {
                let item = pending.take().unwrap();
                let latency_ms = now.saturating_duration_since(item.received_at).as_millis() as u64;
                let res = match &item.activity {
                    Some(act) if !(cfg.hide_when_paused && !act.is_playing) => {
                        send_discord_activity_staged(c, &cfg, act, &item.reason, latency_ms)
                    }
                    _ => send_clear_activity_raw(c),
                };
                match res {
                    Ok(()) => {
                        rate_limiter.record_sent(now);
                        next_heartbeat_at = now + HEARTBEAT_INTERVAL;
                        if let Ok(mut d) = diagnostics.lock() {
                            d.last_success_unix = Some(now_unix_secs());
                            d.last_discord_error = None;
                        }
                        set_status(&status, "Tersambung");
                    }
                    Err(err) => {
                        if let Ok(mut d) = diagnostics.lock() {
                            d.last_discord_error = Some(err.clone());
                        }
                        tracing::warn!(target: "rustcord::discord", error = %err, "Discord SET_ACTIVITY failed");
                        if err.starts_with("IPC_DISCONNECTED:") {
                            let raw = err.trim_start_matches("IPC_DISCONNECTED:").trim();
                            let _ = c.close();
                            client = None;
                            connected = false;
                            backoff_idx = 0;
                            next_reconnect_at =
                                now + Duration::from_secs(RECONNECT_BACKOFF_SECS[0]);
                            pending = Some(item);
                            set_status(
                                &status,
                                &format!("IPC terputus ({raw}), menyambung ulang..."),
                            );
                        } else if err.starts_with("Payload ditolak") {
                            rate_limiter.record_sent(now);
                            set_status(&status, &err);
                        } else {
                            let _ = c.close();
                            client = None;
                            connected = false;
                            backoff_idx = 0;
                            next_reconnect_at =
                                now + Duration::from_secs(RECONNECT_BACKOFF_SECS[0]);
                            pending = Some(item);
                            set_status(&status, &format!("Terputus ({err}), menyambung ulang..."));
                        }
                    }
                }
            }
        }

        // 3. Periodic IPC PING heartbeat when idle to detect closed Discord Desktop
        if connected
            && now >= next_heartbeat_at
            && let Some(ref mut c) = client
        {
            next_heartbeat_at = now + HEARTBEAT_INTERVAL;
            if let Err(err) = send_ipc_ping(c) {
                tracing::warn!(target: "rustcord::discord", error = %err, "Discord IPC heartbeat failed; scheduling reconnect");
                let _ = c.close();
                client = None;
                connected = false;
                backoff_idx = 0;
                next_reconnect_at = now + Duration::from_secs(RECONNECT_BACKOFF_SECS[0]);
                set_status(&status, "Koneksi Discord terputus, menyambung ulang...");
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

fn send_ipc_ping(client: &mut DiscordIpcClient) -> Result<(), String> {
    client.send(json!({}), 3).map_err(|e| e.to_string())?;
    let (op, _body) = client.recv().map_err(|e| e.to_string())?;
    if op == 2 {
        return Err("Discord closed IPC connection".to_string());
    }
    Ok(())
}

fn send_clear_activity_raw(client: &mut DiscordIpcClient) -> Result<(), String> {
    let nonce = format!("clear-{}", now_unix_secs());
    let frame = json!({
        "cmd": "SET_ACTIVITY",
        "args": {
            "pid": std::process::id(),
            "activity": Value::Null
        },
        "nonce": nonce
    });
    tracing::info!(target: "rustcord::discord", payload = %frame, "Sending Discord CLEAR_ACTIVITY");
    client
        .send(frame, 1)
        .map_err(|e| wrap_stage_err(e.to_string()))?;
    let (op, resp) = client.recv().map_err(|e| wrap_stage_err(e.to_string()))?;
    tracing::info!(target: "rustcord::discord", op, response = %resp, "Discord CLEAR_ACTIVITY response");
    Ok(())
}

fn send_discord_activity_staged(
    client: &mut DiscordIpcClient,
    cfg: &DiscordPresenceConfig,
    act: &DiscordActivity,
    reason: &str,
    latency_ms: u64,
) -> Result<(), String> {
    if let Err(err_full) = send_discord_activity_with_opts(
        client, cfg, act, reason, latency_ms, true, true, true, true,
    ) {
        let err_full = wrap_stage_err(err_full);
        if err_full.starts_with("IPC_DISCONNECTED:") {
            return Err(err_full);
        }
        tracing::warn!(target: "rustcord::discord", stage = "full", error = %err_full, "Discord payload rejected; retrying without buttons");

        if let Err(err_no_btn) = send_discord_activity_with_opts(
            client, cfg, act, reason, latency_ms, true, true, true, false,
        ) {
            let err_no_btn = wrap_stage_err(err_no_btn);
            if err_no_btn.starts_with("IPC_DISCONNECTED:") {
                return Err(err_no_btn);
            }
            tracing::warn!(target: "rustcord::discord", stage = "no_buttons", error = %err_no_btn, "Discord payload rejected without buttons; retrying with asset key 'rustcord'");

            if let Err(err_asset_key) = send_discord_activity_with_opts(
                client, cfg, act, reason, latency_ms, true, false, true, false,
            ) {
                let err_asset_key = wrap_stage_err(err_asset_key);
                if err_asset_key.starts_with("IPC_DISCONNECTED:") {
                    return Err(err_asset_key);
                }
                tracing::warn!(
                    target: "rustcord::discord",
                    stage = "asset_key_rustcord",
                    error = %err_asset_key,
                    "Discord rejected asset 'rustcord'; retrying without assets"
                );

                if let Err(err_no_assets) = send_discord_activity_with_opts(
                    client, cfg, act, reason, latency_ms, false, false, true, false,
                ) {
                    let err_no_assets = wrap_stage_err(err_no_assets);
                    if err_no_assets.starts_with("IPC_DISCONNECTED:") {
                        return Err(err_no_assets);
                    }
                    tracing::warn!(target: "rustcord::discord", stage = "no_assets", error = %err_no_assets, "Discord rejected timestamps; retrying minimal");

                    send_discord_activity_with_opts(
                        client, cfg, act, reason, latency_ms, false, false, false, false,
                    )
                    .map_err(|err_min| {
                        let w = wrap_stage_err(err_min);
                        if w.starts_with("IPC_DISCONNECTED:") {
                            w
                        } else {
                            format!("Payload ditolak Discord: {w}")
                        }
                    })?;
                }
            }
        }
    }
    Ok(())
}

fn send_discord_activity(
    client: &mut DiscordIpcClient,
    cfg: &DiscordPresenceConfig,
    act: &DiscordActivity,
) -> Result<(), String> {
    send_discord_activity_with_opts(client, cfg, act, "sync", 0, true, true, true, true)
}

#[allow(clippy::too_many_arguments)]
fn send_discord_activity_with_opts(
    client: &mut DiscordIpcClient,
    cfg: &DiscordPresenceConfig,
    act: &DiscordActivity,
    reason: &str,
    latency_ms: u64,
    include_assets: bool,
    include_cover_url: bool,
    include_timestamps: bool,
    include_buttons: bool,
) -> Result<(), String> {
    let details = if cfg.privacy_hide_details {
        "Sedang memutar musik".to_string()
    } else {
        normalize_discord_text(&act.title, "RustCord", 128)
    };
    let state = if cfg.privacy_hide_details {
        "RustCord".to_string()
    } else if act.is_playing {
        normalize_discord_text(&act.artist, "Artis Tidak Diketahui", 128)
    } else {
        normalize_discord_text(&format!("Dijeda · {}", act.artist), "Dijeda", 128)
    };

    let large_text = if cfg.privacy_hide_details {
        "RustCord".to_string()
    } else if let Some(q) = act.quality_text.as_deref().filter(|s| !s.trim().is_empty()) {
        normalize_discord_text(q, "RustCord", 128)
    } else if !act.album.trim().is_empty() {
        normalize_discord_text(&act.album, "RustCord", 128)
    } else {
        "RustCord".to_string()
    };

    let display_type = match cfg.status_display {
        DiscordStatusDisplay::AppName => 0u8,
        DiscordStatusDisplay::ArtistName => 1u8,
        DiscordStatusDisplay::TrackName => 2u8,
    };

    let large_image_url =
        if include_assets && include_cover_url && cfg.show_cover && !cfg.privacy_hide_details {
            normalize_discord_cover_url(act.artwork_url.as_deref(), act.video_id.as_deref())
        } else {
            None
        };

    let mut activity_obj = serde_json::Map::new();
    activity_obj.insert("type".to_string(), json!(2));
    activity_obj.insert("status_display_type".to_string(), json!(display_type));
    activity_obj.insert("details".to_string(), json!(details));
    activity_obj.insert("state".to_string(), json!(state));

    if include_assets {
        let large_key = large_image_url.as_deref().unwrap_or("rustcord");
        activity_obj.insert(
            "assets".to_string(),
            json!({
                "large_image": large_key,
                "large_text": large_text
            }),
        );
    }

    if include_timestamps && act.is_playing {
        let now_epoch = now_unix_secs().max(0) as u64;
        let start = now_epoch.saturating_sub(act.position_secs) as i64;
        let ts_obj = if let Some(dur) = act.duration_secs.filter(|&d| d > 0) {
            json!({ "start": start, "end": start + dur as i64 })
        } else {
            json!({ "start": start })
        };
        activity_obj.insert("timestamps".to_string(), ts_obj);
    }

    if include_buttons
        && let Some(url) = act
            .video_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .map(|id| format!("https://music.youtube.com/watch?v={id}"))
            .filter(|u| u.starts_with("https://") && u.len() <= 512)
    {
        activity_obj.insert(
            "buttons".to_string(),
            json!([{
                "label": "Dengarkan di YouTube Music",
                "url": url
            }]),
        );
    }

    let nonce = format!("rc-{}-{}", now_unix_secs(), std::process::id());
    let frame = json!({
        "cmd": "SET_ACTIVITY",
        "args": {
            "pid": std::process::id(),
            "activity": Value::Object(activity_obj)
        },
        "nonce": nonce
    });

    tracing::info!(
        target: "rustcord::discord",
        reason = %reason,
        latency_ms,
        status_display_type = display_type,
        is_playing = act.is_playing,
        payload = %frame,
        "Sending Discord SET_ACTIVITY"
    );

    client.send(frame, 1).map_err(|e| e.to_string())?;
    let (op, resp) = client.recv().map_err(|e| e.to_string())?;
    tracing::info!(
        target: "rustcord::discord",
        op,
        response = %resp,
        "Discord SET_ACTIVITY response"
    );

    if resp.get("evt").and_then(Value::as_str) == Some("ERROR") {
        let code = resp
            .get("data")
            .and_then(|d| d.get("code"))
            .and_then(Value::as_i64)
            .unwrap_or(-1);
        let msg = resp
            .get("data")
            .and_then(|d| d.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("Unknown Discord IPC error");
        return Err(format!("Discord error {code}: {msg}"));
    }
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
                status_display: DiscordStatusDisplay::TrackName,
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
