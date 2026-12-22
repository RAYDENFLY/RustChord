use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
const MAX_ROTATED_FILES: usize = 3;

pub fn rustcord_log_dir() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local).join("RustCord").join("logs");
    }
    if let Ok(settings) = bitchord_settings::default_settings_path()
        && let Some(parent) = settings.parent()
    {
        return parent.join("logs");
    }
    std::env::temp_dir().join("RustCord").join("logs")
}

pub fn default_log_path() -> Option<PathBuf> {
    Some(rustcord_log_dir().join("rustcord.log"))
}

fn rotate_if_needed(path: &Path) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if meta.len() < MAX_LOG_BYTES {
        return;
    }
    for i in (1..=MAX_ROTATED_FILES).rev() {
        let src = if i == 1 {
            path.to_path_buf()
        } else {
            PathBuf::from(format!("{}.{}", path.display(), i - 1))
        };
        let dst = PathBuf::from(format!("{}.{}", path.display(), i));
        if src.exists() {
            let _ = fs::remove_file(&dst);
            let _ = fs::rename(&src, &dst);
        }
    }
}

#[derive(Clone)]
pub struct RotatingLogMakeWriter {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl RotatingLogMakeWriter {
    pub fn new(path: PathBuf) -> Self {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        Self {
            path,
            lock: Arc::new(Mutex::new(())),
        }
    }
}

pub struct RotatingLogGuard {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
    buf: Vec<u8>,
}

impl Write for RotatingLogGuard {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&self.buf);
        let safe = redact_secrets(&text);
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        rotate_if_needed(&self.path);
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(safe.as_bytes())?;
        #[cfg(debug_assertions)]
        {
            let _ = io::stderr().write_all(safe.as_bytes());
        }
        self.buf.clear();
        Ok(())
    }
}

impl Drop for RotatingLogGuard {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for RotatingLogMakeWriter {
    type Writer = RotatingLogGuard;

    fn make_writer(&'a self) -> Self::Writer {
        RotatingLogGuard {
            path: self.path.clone(),
            lock: Arc::clone(&self.lock),
            buf: Vec::with_capacity(256),
        }
    }
}

/// Append a redacted line to `%LOCALAPPDATA%\RustCord\logs\rustcord.log` with 5 MiB rotation.
#[allow(dead_code)]
pub fn append_rotated_log(path: &Path, line: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    rotate_if_needed(path);
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let safe = redact_secrets(line);
        let _ = writeln!(file, "{safe}");
    }
}

#[allow(dead_code)]
fn _touch_file_type(_: File) {}

/// Scrub tokens, cookies, passwords, and sensitive query parameters before logging/exporting.
pub fn redact_secrets(input: &str) -> String {
    let mut out = input.to_string();
    for marker in [
        "X-BitChord-Token:",
        "X-BitChord-Proof:",
        "Authorization:",
        "Cookie:",
        "SAPISID",
        "token=",
        "sk=",
        "api_sig=",
        "password=",
    ] {
        if let Some(idx) = out.find(marker) {
            let prefix = &out[..idx + marker.len()];
            out = format!("{prefix}<REDACTED>");
        }
    }
    out
}

#[allow(dead_code)]
pub fn export_diagnostics_summary(
    dest_path: &Path,
    version: &str,
    audio_status: &str,
    track_count: usize,
) -> std::io::Result<()> {
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let body = format!(
        "RustCord Desktop Diagnostics\n\
         Version: {version}\n\
         OS: {} {}\n\
         Library Tracks: {track_count}\n\
         Audio Output: {}\n",
        std::env::consts::OS,
        std::env::consts::ARCH,
        redact_secrets(audio_status),
    );
    fs::write(dest_path, body)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessMemoryInfo {
    pub working_set_bytes: usize,
    pub private_bytes: usize,
}

#[cfg(target_os = "windows")]
pub fn read_process_memory() -> ProcessMemoryInfo {
    use std::mem::{size_of, zeroed};
    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;

    unsafe {
        let mut pmc: PROCESS_MEMORY_COUNTERS_EX = zeroed();
        pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            pmc.cb,
        );
        if ok.is_ok() {
            return ProcessMemoryInfo {
                working_set_bytes: pmc.WorkingSetSize,
                private_bytes: pmc.PrivateUsage,
            };
        }
    }
    ProcessMemoryInfo::default()
}

#[cfg(not(target_os = "windows"))]
pub fn read_process_memory() -> ProcessMemoryInfo {
    ProcessMemoryInfo::default()
}

/// Safely trims unused pages from the process working set at most once every 15 seconds.
#[cfg(target_os = "windows")]
pub fn trim_process_working_set(force: bool) -> bool {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows::Win32::System::Memory::{
        SETPROCESSWORKINGSETSIZEEX_FLAGS, SetProcessWorkingSetSizeEx,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;

    static LAST_TRIM_SECS: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let prev = LAST_TRIM_SECS.load(Ordering::Relaxed);
    if !force && now.saturating_sub(prev) < 15 {
        return false;
    }
    LAST_TRIM_SECS.store(now, Ordering::Relaxed);
    unsafe {
        SetProcessWorkingSetSizeEx(
            GetCurrentProcess(),
            usize::MAX,
            usize::MAX,
            SETPROCESSWORKINGSETSIZEEX_FLAGS(0),
        )
        .is_ok()
    }
}

#[cfg(not(target_os = "windows"))]
pub fn trim_process_working_set(_force: bool) -> bool {
    false
}

#[derive(Debug, Clone, Default)]
pub struct MemoryDiagnosticsSnapshot {
    pub working_set_bytes: usize,
    pub private_bytes: usize,
    pub stream_buffer_bytes: usize,
    pub ring_buffer_bytes: usize,
    pub pcm_held_bytes: usize,
    pub image_encoded_count: usize,
    pub image_encoded_bytes: usize,
    pub image_decoded_count: usize,
    pub image_decoded_bytes: usize,
    pub lyrics_cache_count: usize,
    pub lyrics_cache_bytes: usize,
    pub queue_len: usize,
    pub autoplay_len: usize,
}

impl MemoryDiagnosticsSnapshot {
    pub fn format_ui_summary(&self) -> String {
        let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
        let kb = |b: usize| b as f64 / 1024.0;
        format!(
            "Working Set: {:.1} MB | Private: {:.1} MB\n\
             Stream HTTP: {:.2} MB | Ring Audio: {:.0} KB | PCM Pool: {:.0} KB\n\
             Cache Gambar: {} encoded ({:.1} MB) + {} decoded ({:.1} MB)\n\
             Cache Lirik: {} lagu ({:.1} KB) | Antrean: {} manual + {} autoplay",
            mb(self.working_set_bytes),
            mb(self.private_bytes),
            mb(self.stream_buffer_bytes),
            kb(self.ring_buffer_bytes),
            kb(self.pcm_held_bytes),
            self.image_encoded_count,
            mb(self.image_encoded_bytes),
            self.image_decoded_count,
            mb(self.image_decoded_bytes),
            self.lyrics_cache_count,
            kb(self.lyrics_cache_bytes),
            self.queue_len,
            self.autoplay_len,
        )
    }
}
