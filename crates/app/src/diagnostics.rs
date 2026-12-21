use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

pub fn default_log_path() -> Option<PathBuf> {
    bitchord_settings::default_settings_path()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("logs").join("bitchord.log")))
}

/// Append a redacted line to `%APPDATA%\BitChord\logs\bitchord.log` with 2 MiB rotation.
pub fn append_rotated_log(path: &Path, line: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(meta) = fs::metadata(path)
        && meta.len() >= MAX_LOG_BYTES
    {
        let rotated = path.with_extension("log.1");
        let _ = fs::rename(path, rotated);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let safe = redact_secrets(line);
        let _ = writeln!(file, "{safe}");
    }
}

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
