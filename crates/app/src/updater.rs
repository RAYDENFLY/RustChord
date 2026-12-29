#![allow(dead_code)]

use std::path::{Path, PathBuf};

use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

pub const DEFAULT_GITHUB_API_BASE: &str = "https://api.github.com";
pub const AUTO_CHECK_INTERVAL_SECS: i64 = 12 * 3600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag_name: String,
    pub notes: String,
    pub html_url: String,
    pub prerelease: bool,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub checksums_url: Option<String>,
    pub expected_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    UpToDate {
        etag: Option<String>,
    },
    NotModified,
    Available {
        release: ReleaseInfo,
        etag: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct SemverKey {
    major: u32,
    minor: u32,
    patch: u32,
    /// `true` for stable releases (`0.2.0`), `false` for prereleases (`0.2.0-beta.1`)
    is_stable: bool,
    pre_num: u32,
}

fn parse_semver_key(raw: &str) -> SemverKey {
    let clean = raw.trim().trim_start_matches('v').trim_start_matches('V');
    let (core, pre_opt) = match clean.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (clean, None),
    };
    let mut parts = core.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    let is_stable = pre_opt.is_none();
    let pre_num = pre_opt
        .and_then(|p| {
            p.split(|c: char| !c.is_ascii_digit())
                .rfind(|s| !s.is_empty())
                .and_then(|s| s.parse::<u32>().ok())
        })
        .unwrap_or(0);
    SemverKey {
        major,
        minor,
        patch,
        is_stable,
        pre_num,
    }
}

/// Compare semver-like version strings (`0.1.0` vs `v0.2.0` or `v0.2.0-beta.1`).
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    parse_semver_key(candidate) > parse_semver_key(current)
}

/// Verify SHA-256 hex digest of downloaded bytes.
pub fn verify_sha256_hex(bytes: &[u8], expected_hex: &str) -> bool {
    let digest = Sha256::digest(bytes);
    let mut actual = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(actual, "{b:02x}");
    }
    actual.eq_ignore_ascii_case(expected_hex.trim())
}

/// Compute SHA-256 hex digest of a file on disk without loading it all into RAM.
pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(hex, "{b:02x}");
    }
    Ok(hex)
}

/// Only allow HTTPS downloads from official GitHub release hosts.
pub fn is_allowed_download_url(raw_url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw_url.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let h = host.to_ascii_lowercase();
    h == "github.com"
        || h.ends_with(".github.com")
        || h == "objects.githubusercontent.com"
        || h == "release-assets.githubusercontent.com"
}

/// Parse `<sha256>  <filename>` or `<sha256> *<filename>` from `checksums.txt`.
pub fn parse_checksum_for_asset(checksums_txt: &str, asset_name: &str) -> Option<String> {
    for line in checksums_txt.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(file_part) = parts.next() else {
            continue;
        };
        let clean_name = file_part.trim_start_matches('*').trim_start_matches("./");
        if hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && clean_name.eq_ignore_ascii_case(asset_name.trim())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

pub fn is_installed_mode() -> bool {
    #[cfg(target_os = "windows")]
    {
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            if dir.join("unins000.exe").exists() {
                return true;
            }
            let lower = dir.to_string_lossy().to_ascii_lowercase();
            if lower.contains("\\program files") || lower.contains("\\appdata\\local\\programs\\") {
                return true;
            }
        }
        false
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

pub fn cleanup_old_temp_installers() {
    let dir = std::env::temp_dir();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("rustcord-update-")
                && (name.ends_with(".exe") || name.ends_with(".exe.part"))
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

pub fn should_auto_check(last_checked_unix: i64, now_unix: i64) -> bool {
    now_unix.saturating_sub(last_checked_unix) >= AUTO_CHECK_INTERVAL_SECS
}

/// Query GitHub Releases over HTTPS with ETag caching and draft/prerelease filtering.
pub async fn check_github_releases_with_options(
    api_base: &str,
    repo_slug: &str,
    current_version: &str,
    accept_beta: bool,
    cached_etag: Option<&str>,
    skipped_version: Option<&str>,
) -> Result<UpdateCheckOutcome, String> {
    let base = api_base.trim_end_matches('/');
    let url = if accept_beta {
        format!("{base}/repos/{repo_slug}/releases?per_page=10")
    } else {
        format!("{base}/repos/{repo_slug}/releases/latest")
    };

    let client = reqwest::Client::builder()
        .user_agent(format!("RustCord/{current_version}"))
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;

    let mut req = client
        .get(&url)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json");
    if let Some(etag) = cached_etag.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header(reqwest::header::IF_NONE_MATCH, etag);
    }

    let mut resp = req.send().await.map_err(|e| e.to_string())?;
    if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(UpdateCheckOutcome::NotModified);
    }

    let mut used_list_endpoint = accept_beta;
    if !accept_beta && resp.status() == reqwest::StatusCode::NOT_FOUND {
        // GitHub returns 404 on /releases/latest when a repo has no stable release yet
        // (e.g. only prereleases/drafts or no releases). Fall back to /releases?per_page=10.
        let list_url = format!("{base}/repos/{repo_slug}/releases?per_page=10");
        let mut fallback_req = client
            .get(&list_url)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json");
        if let Some(etag) = cached_etag.map(str::trim).filter(|s| !s.is_empty()) {
            fallback_req = fallback_req.header(reqwest::header::IF_NONE_MATCH, etag);
        }
        resp = fallback_req.send().await.map_err(|e| e.to_string())?;
        if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(UpdateCheckOutcome::NotModified);
        }
        used_list_endpoint = true;
    }

    if !resp.status().is_success() {
        return Err(if resp.status() == reqwest::StatusCode::NOT_FOUND {
            "Repositori rilis tidak ditemukan (HTTP 404)".to_string()
        } else {
            format!("GitHub Releases HTTP {}", resp.status().as_u16())
        });
    }

    let next_etag = resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    let candidates: Vec<GithubRelease> = if used_list_endpoint {
        resp.json().await.map_err(|e| e.to_string())?
    } else {
        vec![resp.json().await.map_err(|e| e.to_string())?]
    };

    let picked = candidates.into_iter().find(|r| {
        if r.draft {
            return false;
        }
        if !accept_beta && r.prerelease {
            return false;
        }
        is_newer_version(current_version, &r.tag_name)
    });

    let Some(rel) = picked else {
        return Ok(UpdateCheckOutcome::UpToDate { etag: next_etag });
    };

    let version = rel
        .tag_name
        .trim()
        .trim_start_matches('v')
        .trim_start_matches('V')
        .to_string();

    if let Some(skip) = skipped_version.map(str::trim).filter(|s| !s.is_empty()) {
        let clean_skip = skip.trim_start_matches('v').trim_start_matches('V');
        if clean_skip.eq_ignore_ascii_case(&version) {
            return Ok(UpdateCheckOutcome::UpToDate { etag: next_etag });
        }
    }

    let installer_asset = rel
        .assets
        .iter()
        .find(|a| {
            let lower = a.name.to_ascii_lowercase();
            lower.ends_with(".exe") && lower.contains("setup")
        })
        .or_else(|| {
            rel.assets
                .iter()
                .find(|a| a.name.to_ascii_lowercase().ends_with(".exe"))
        });

    let checksums_asset = rel
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("checksums.txt"));

    let html_url = if rel.html_url.trim().is_empty() {
        format!(
            "https://github.com/{repo_slug}/releases/tag/{}",
            rel.tag_name
        )
    } else {
        rel.html_url
    };

    Ok(UpdateCheckOutcome::Available {
        release: ReleaseInfo {
            version,
            tag_name: rel.tag_name,
            notes: rel.body.unwrap_or_default(),
            html_url,
            prerelease: rel.prerelease,
            asset_name: installer_asset.map(|a| a.name.clone()),
            asset_url: installer_asset.map(|a| a.browser_download_url.clone()),
            checksums_url: checksums_asset.map(|a| a.browser_download_url.clone()),
            expected_sha256: None,
        },
        etag: next_etag,
    })
}

/// Backward-compatible helper for simple checks.
pub async fn check_github_releases(
    repo_slug: &str,
    current_version: &str,
) -> Result<Option<ReleaseInfo>, String> {
    match check_github_releases_with_options(
        DEFAULT_GITHUB_API_BASE,
        repo_slug,
        current_version,
        false,
        None,
        None,
    )
    .await?
    {
        UpdateCheckOutcome::Available { release, .. } => Ok(Some(release)),
        UpdateCheckOutcome::UpToDate { .. } | UpdateCheckOutcome::NotModified => Ok(None),
    }
}

/// Downloads `checksums.txt` + installer to `dest_dir`, verifies SHA256, and rejects/deletes on failure.
pub async fn download_and_verify_update<F>(
    release: &ReleaseInfo,
    dest_dir: &Path,
    enforce_github_host: bool,
    cancel: CancellationToken,
    on_progress: F,
) -> Result<PathBuf, String>
where
    F: Fn(f32) + Send + Sync + 'static,
{
    let asset_url = release
        .asset_url
        .as_deref()
        .filter(|u| !u.trim().is_empty())
        .ok_or_else(|| "Rilis ini tidak memiliki file installer (.exe).".to_string())?;
    let asset_name = release
        .asset_name
        .as_deref()
        .filter(|n| !n.trim().is_empty())
        .ok_or_else(|| "Nama file installer tidak ditemukan pada rilis.".to_string())?;
    let checksums_url = release
        .checksums_url
        .as_deref()
        .filter(|u| !u.trim().is_empty())
        .ok_or_else(|| {
            "File checksums.txt tidak ditemukan pada rilis; instalasi dibatalkan demi keamanan."
                .to_string()
        })?;

    if enforce_github_host
        && (!is_allowed_download_url(asset_url) || !is_allowed_download_url(checksums_url))
    {
        return Err(
            "URL unduhan ditolak: hanya HTTPS dari github.com / objects.githubusercontent.com yang diizinkan."
                .to_string(),
        );
    }

    let client = reqwest::Client::builder()
        .user_agent(concat!("RustCord-Updater/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;

    // 1. Fetch and parse checksums.txt first
    let cs_resp = tokio::select! {
        _ = cancel.cancelled() => return Err("Pembaruan dibatalkan.".to_string()),
        res = client.get(checksums_url).send() => res.map_err(|e| format!("Gagal mengunduh checksums.txt: {e}"))?,
    };
    if enforce_github_host && !is_allowed_download_url(cs_resp.url().as_str()) {
        return Err("Redirect checksums.txt mengarah ke host yang tidak tepercaya.".to_string());
    }
    if !cs_resp.status().is_success() {
        return Err(format!(
            "Gagal mengunduh checksums.txt (HTTP {})",
            cs_resp.status().as_u16()
        ));
    }
    let cs_text = cs_resp
        .text()
        .await
        .map_err(|e| format!("Gagal membaca checksums.txt: {e}"))?;
    let expected_sha = parse_checksum_for_asset(&cs_text, asset_name).ok_or_else(|| {
        format!("Checksum SHA256 untuk {asset_name} tidak ditemukan di checksums.txt.")
    })?;

    // 2. Download installer to .part temp file
    std::fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;
    let safe_ver: String = release
        .version
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-' || *c == '_')
        .collect();
    let final_path = dest_dir.join(format!("rustcord-update-{safe_ver}.exe"));
    let part_path = dest_dir.join(format!("rustcord-update-{safe_ver}.exe.part"));
    let _ = std::fs::remove_file(&part_path);
    let _ = std::fs::remove_file(&final_path);

    let mut resp = tokio::select! {
        _ = cancel.cancelled() => return Err("Pembaruan dibatalkan.".to_string()),
        res = client.get(asset_url).send() => res.map_err(|e| format!("Gagal mengunduh installer: {e}"))?,
    };
    if enforce_github_host && !is_allowed_download_url(resp.url().as_str()) {
        return Err("Redirect installer mengarah ke host yang tidak tepercaya.".to_string());
    }
    if !resp.status().is_success() {
        return Err(format!(
            "Server menolak unduhan installer (HTTP {})",
            resp.status().as_u16()
        ));
    }

    let total_bytes = resp.content_length();
    let mut file = tokio::fs::File::create(&part_path)
        .await
        .map_err(|e| format!("Gagal membuat file sementara: {e}"))?;
    let mut downloaded: u64 = 0;

    let download_result: Result<(), String> = async {
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Err("Pembaruan dibatalkan.".to_string()),
                c = resp.chunk() => c.map_err(|e| format!("Koneksi terputus saat mengunduh: {e}"))?,
            };
            match chunk {
                Some(bytes) => {
                    file.write_all(&bytes)
                        .await
                        .map_err(|e| format!("Gagal menulis file: {e}"))?;
                    downloaded += bytes.len() as u64;
                    if let Some(total) = total_bytes.filter(|&t| t > 0) {
                        on_progress((downloaded as f32 / total as f32).clamp(0.0, 0.99));
                    }
                }
                None => break,
            }
        }
        if let Some(expected_len) = total_bytes
            && downloaded != expected_len
        {
            return Err(format!(
                "Unduhan tidak lengkap ({downloaded}/{expected_len} byte)."
            ));
        }
        file.flush()
            .await
            .map_err(|e| format!("Gagal menyelesaikan file: {e}"))?;
        Ok(())
    }
    .await;

    drop(file);
    if let Err(err) = download_result {
        let _ = std::fs::remove_file(&part_path);
        return Err(err);
    }

    // 3. Verify SHA256 strictly before allowing execution
    let actual_sha = sha256_file_hex(&part_path).map_err(|e| {
        let _ = std::fs::remove_file(&part_path);
        format!("Gagal menghitung SHA256: {e}")
    })?;
    if !actual_sha.eq_ignore_ascii_case(&expected_sha) {
        let _ = std::fs::remove_file(&part_path);
        return Err(format!(
            "Verifikasi SHA256 gagal! File dihapus demi keamanan (diharapkan {expected_sha}, didapat {actual_sha})."
        ));
    }

    std::fs::rename(&part_path, &final_path).map_err(|e| {
        let _ = std::fs::remove_file(&part_path);
        format!("Gagal menyiapkan installer terverifikasi: {e}")
    })?;
    on_progress(1.0);
    Ok(final_path)
}

pub fn launch_silent_installer(installer_path: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new(installer_path)
            .args(["/SILENT", "/CLOSEAPPLICATIONS", "/RESTARTAPPLICATIONS"])
            .spawn()
            .map_err(|e| format!("Gagal menjalankan installer: {e}"))?;
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = installer_path;
        Err("Installer otomatis hanya didukung di Windows.".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn semver_and_url_security_checks() {
        assert!(is_newer_version("0.0.1", "v0.0.2"));
        assert!(is_newer_version("0.1.7", "v0.2.0-beta.1"));
        assert!(is_newer_version("0.2.0-beta.1", "v0.2.0"));
        assert!(!is_newer_version("0.2.0", "v0.2.0-beta.1"));
        assert!(!is_newer_version("0.1.7", "v0.1.7"));

        assert!(is_allowed_download_url(
            "https://github.com/RayExtended/RustCord/releases/download/v0.1.8/RustCord-Setup-0.1.8.exe"
        ));
        assert!(is_allowed_download_url(
            "https://objects.githubusercontent.com/github-production-release-asset/123"
        ));
        assert!(!is_allowed_download_url(
            "http://github.com/RayExtended/RustCord/releases/download/v0.1.8/RustCord-Setup-0.1.8.exe"
        ));
        assert!(!is_allowed_download_url(
            "https://evil.example.com/setup.exe"
        ));
    }

    #[tokio::test]
    async fn github_releases_check_001_to_002_etag_and_beta_filter() {
        let server = MockServer::start().await;

        Mock::given(method("GET"))
            .and(path("/repos/test/repo/releases/latest"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("ETag", "\"etag-v002\"")
                    .set_body_json(serde_json::json!({
                        "tag_name": "v0.0.2",
                        "body": "Perbaikan uji 0.0.2",
                        "html_url": "https://github.com/test/repo/releases/tag/v0.0.2",
                        "draft": false,
                        "prerelease": false,
                        "assets": [
                            { "name": "RustCord-Setup-0.0.2.exe", "browser_download_url": format!("{}/dl/setup.exe", server.uri()) },
                            { "name": "checksums.txt", "browser_download_url": format!("{}/dl/checksums.txt", server.uri()) }
                        ]
                    })),
            )
            .mount(&server)
            .await;

        let out = check_github_releases_with_options(
            &server.uri(),
            "test/repo",
            "0.0.1",
            false,
            None,
            None,
        )
        .await
        .unwrap();
        match out {
            UpdateCheckOutcome::Available { release, etag } => {
                assert_eq!(release.version, "0.0.2");
                assert_eq!(etag.as_deref(), Some("\"etag-v002\""));
            }
            other => panic!("expected Available, got {other:?}"),
        }

        // ETag 304 Not Modified
        let server304 = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/test/repo/releases/latest"))
            .and(header("If-None-Match", "\"etag-v002\""))
            .respond_with(ResponseTemplate::new(304))
            .mount(&server304)
            .await;

        let out304 = check_github_releases_with_options(
            &server304.uri(),
            "test/repo",
            "0.0.1",
            false,
            Some("\"etag-v002\""),
            None,
        )
        .await
        .unwrap();
        assert_eq!(out304, UpdateCheckOutcome::NotModified);
    }

    #[tokio::test]
    async fn download_rejects_wrong_checksum_and_cleans_temp_file() {
        let server = MockServer::start().await;
        let payload = b"fake-installer-binary-content";
        Mock::given(method("GET"))
            .and(path("/dl/setup.exe"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(payload.as_slice()))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/dl/checksums.txt"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                "0000000000000000000000000000000000000000000000000000000000000000  RustCord-Setup-0.0.2.exe\n",
            ))
            .mount(&server)
            .await;

        let rel = ReleaseInfo {
            version: "0.0.2".into(),
            tag_name: "v0.0.2".into(),
            notes: String::new(),
            html_url: String::new(),
            prerelease: false,
            asset_name: Some("RustCord-Setup-0.0.2.exe".into()),
            asset_url: Some(format!("{}/dl/setup.exe", server.uri())),
            checksums_url: Some(format!("{}/dl/checksums.txt", server.uri())),
            expected_sha256: None,
        };
        let tmp = std::env::temp_dir().join(format!("rc_upd_bad_{}", std::process::id()));
        let res =
            download_and_verify_update(&rel, &tmp, false, CancellationToken::new(), |_| {}).await;
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("SHA256"));
        assert!(!tmp.join("rustcord-update-0.0.2.exe").exists());
        assert!(!tmp.join("rustcord-update-0.0.2.exe.part").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn download_handles_cancellation_and_cleans_part_file() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/dl/checksums.txt"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  RustCord-Setup-0.0.2.exe\n",
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/dl/setup.exe"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_delay(std::time::Duration::from_secs(5))
                    .set_body_bytes(b"abc".as_slice()),
            )
            .mount(&server)
            .await;

        let rel = ReleaseInfo {
            version: "0.0.2".into(),
            tag_name: "v0.0.2".into(),
            notes: String::new(),
            html_url: String::new(),
            prerelease: false,
            asset_name: Some("RustCord-Setup-0.0.2.exe".into()),
            asset_url: Some(format!("{}/dl/setup.exe", server.uri())),
            checksums_url: Some(format!("{}/dl/checksums.txt", server.uri())),
            expected_sha256: None,
        };
        let cancel = CancellationToken::new();
        let cancel_clone = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
            cancel_clone.cancel();
        });
        let tmp = std::env::temp_dir().join(format!("rc_upd_cancel_{}", std::process::id()));
        let res = download_and_verify_update(&rel, &tmp, false, cancel, |_| {}).await;
        assert!(res.is_err());
        assert!(!tmp.join("rustcord-update-0.0.2.exe.part").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn download_handles_connection_drop_and_cleans_part_file() {
        use tokio::io::AsyncWriteExt;
        // Raw TCP listener that sends Content-Length: 10000 then drops after 10 bytes
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 10000\r\nConnection: close\r\n\r\n0123456789",
                    )
                    .await;
                drop(sock);
            }
        });

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/dl/checksums.txt"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  RustCord-Setup-0.0.2.exe\n",
            ))
            .mount(&server)
            .await;

        let rel = ReleaseInfo {
            version: "0.0.2".into(),
            tag_name: "v0.0.2".into(),
            notes: String::new(),
            html_url: String::new(),
            prerelease: false,
            asset_name: Some("RustCord-Setup-0.0.2.exe".into()),
            asset_url: Some(format!("http://{addr}/setup.exe")),
            checksums_url: Some(format!("{}/dl/checksums.txt", server.uri())),
            expected_sha256: None,
        };
        let tmp = std::env::temp_dir().join(format!("rc_upd_drop_{}", std::process::id()));
        let res =
            download_and_verify_update(&rel, &tmp, false, CancellationToken::new(), |_| {}).await;
        assert!(res.is_err());
        assert!(!tmp.join("rustcord-update-0.0.2.exe.part").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn latest_404_falls_back_to_releases_list_without_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/RAYDENFLY/RustChord/releases/latest"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/RAYDENFLY/RustChord/releases"))
            .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
            .mount(&server)
            .await;

        let out = check_github_releases_with_options(
            &server.uri(),
            "RAYDENFLY/RustChord",
            "1.0.0",
            false,
            None,
            None,
        )
        .await
        .expect("fallback should succeed when /releases returns []");
        assert!(matches!(out, UpdateCheckOutcome::UpToDate { .. }));
    }
}
