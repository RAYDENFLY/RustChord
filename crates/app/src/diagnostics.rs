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
