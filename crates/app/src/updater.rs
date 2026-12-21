#![allow(dead_code)]

use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag_name: String,
    pub notes: String,
    pub asset_url: Option<String>,
    pub expected_sha256: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    body: Option<String>,
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

/// Compare semver-like version strings (`0.1.0` vs `v0.2.0`).
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let parse = |s: &str| -> (u32, u32, u32) {
        let clean = s.trim().trim_start_matches('v');
        let mut parts = clean.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
        (
            parts.next().unwrap_or(0),
            parts.next().unwrap_or(0),
            parts.next().unwrap_or(0),
        )
    };
    parse(candidate) > parse(current)
}

/// Verify SHA-256 hex digest of a downloaded installer/archive before user-confirmed install.
pub fn verify_sha256_hex(bytes: &[u8], expected_hex: &str) -> bool {
    let digest = Sha256::digest(bytes);
    let mut actual = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(actual, "{b:02x}");
    }
    actual.eq_ignore_ascii_case(expected_hex.trim())
}

/// Query GitHub Releases over HTTPS for an update without installing automatically.
pub async fn check_github_releases(
    repo_slug: &str,
    current_version: &str,
) -> Result<Option<ReleaseInfo>, String> {
    let url = format!("https://api.github.com/repos/{repo_slug}/releases/latest");
    let client = reqwest::Client::builder()
        .user_agent(format!("BitChord-Desktop/{current_version}"))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client.get(&url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("GitHub Releases HTTP {}", resp.status().as_u16()));
    }
    let rel: GithubRelease = resp.json().await.map_err(|e| e.to_string())?;
    if !is_newer_version(current_version, &rel.tag_name) {
        return Ok(None);
    }
    let asset_url = rel
        .assets
        .iter()
        .find(|a| a.name.ends_with(".exe") || a.name.ends_with(".msi"))
        .map(|a| a.browser_download_url.clone());
    Ok(Some(ReleaseInfo {
        version: rel.tag_name.trim_start_matches('v').to_string(),
        tag_name: rel.tag_name,
        notes: rel.body.unwrap_or_default(),
        asset_url,
        expected_sha256: None,
    }))
}
