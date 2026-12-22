use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::youtube::auth::{
    InnertubeSession, current_unix_secs, extract_sapisid, normalize_data_sync_id,
};
use crate::youtube::client::InnertubeClient;
use crate::youtube::error::InnertubeError;

/// Upstream `YTCFG_PROBE` JavaScript executed inside the WebView after Google sign-in.
pub const YTCFG_PROBE_JS: &str = r#"
(function () {
  try {
    if (!window.ytcfg || !window.ytcfg.get) return null;
    var get = function (key) {
      var value = window.ytcfg.get(key);
      return (value === undefined || value === null || value === '') ? null : String(value);
    };
    var channelName = null;
    try {
      var avatarBtn = document.querySelector('ytmusic-nav-bar ytmusic-settings-button img, ytmusic-nav-bar button#avatar-btn img');
      if (avatarBtn && avatarBtn.alt) channelName = String(avatarBtn.alt);
    } catch (_) {}
    return {
      loggedIn: String(!!window.ytcfg.get('LOGGED_IN')),
      pageId: get('DELEGATED_SESSION_ID'),
      dataSyncId: get('DATASYNC_ID'),
      authUser: get('SESSION_INDEX'),
      visitorData: get('VISITOR_DATA'),
      clientVersion: get('INNERTUBE_CLIENT_VERSION'),
      channelName: channelName
    };
  } catch (e) {
    return null;
  }
})()
"#;

/// Official Google Sign-In URL redirecting to YouTube Music (`YtMusicLoginScreen.kt`).
pub const GOOGLE_YTM_LOGIN_URL: &str = "https://accounts.google.com/ServiceLogin?ltmpl=music&service=youtube&prompt=select_account&continue=https%3A%2F%2Fmusic.youtube.com%2F";

#[derive(Clone, Default, PartialEq, Eq)]
pub struct StoredYoutubeAccount {
    pub account_id: String,
    pub channel_name: Option<String>,
    pub account_email: Option<String>,
    pub avatar_url: Option<String>,
    pub is_brand_account: bool,
    pub session: InnertubeSession,
    pub updated_at_secs: u64,
}

impl fmt::Debug for StoredYoutubeAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredYoutubeAccount")
            .field("account_id", &self.account_id)
            .field("channel_name", &self.channel_name)
            .field("is_brand_account", &self.is_brand_account)
            .field("session", &self.session)
            .field("updated_at_secs", &self.updated_at_secs)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionValidationStatus {
    Valid,
    MissingSapisid,
    ExpiredOrRejected,
    NetworkError(String),
}

#[derive(Deserialize)]
struct RawYtcfgProbe {
    #[serde(rename = "loggedIn")]
    logged_in: Option<String>,
    #[serde(rename = "pageId")]
    page_id: Option<String>,
    #[serde(rename = "dataSyncId")]
    data_sync_id: Option<String>,
    #[serde(rename = "authUser")]
    auth_user: Option<String>,
    #[serde(rename = "visitorData")]
    visitor_data: Option<String>,
    #[serde(rename = "clientVersion")]
    client_version: Option<String>,
    #[serde(rename = "channelName")]
    channel_name: Option<String>,
}

fn default_session_data_version() -> u32 {
    1
}

#[derive(Serialize, Deserialize)]
struct PersistedSessionBlob {
    #[serde(default = "default_session_data_version")]
    data_version: u32,
    account_id: String,
    channel_name: Option<String>,
    #[serde(default)]
    account_email: Option<String>,
    #[serde(default)]
    avatar_url: Option<String>,
    is_brand_account: bool,
    cookie: String,
    data_sync_id: Option<String>,
    page_id: Option<String>,
    auth_user: String,
    client_version: Option<String>,
    visitor_data: Option<String>,
    visitor_data_is_session_bound: bool,
    updated_at_secs: u64,
}

/// Parses `YTCFG_PROBE_JS` JSON output + `https://music.youtube.com` cookies into a `StoredYoutubeAccount`.
/// Never accepts an unauthenticated page or a cookie jar lacking `SAPISID` / `__Secure-*PAPISID`.
pub fn parse_ytcfg_probe_json(
    raw_json: &str,
    cookie_header: &str,
) -> Result<StoredYoutubeAccount, String> {
    if extract_sapisid(cookie_header).is_none() {
        return Err("Missing SAPISID / __Secure-3PAPISID in YouTube Music cookie jar".into());
    }
    let trimmed = raw_json.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Err("Page ytcfg is not available yet (not on YouTube Music)".into());
    }
    let probe: RawYtcfgProbe =
        serde_json::from_str(trimmed).map_err(|e| format!("Invalid ytcfg probe JSON: {e}"))?;

    if probe.logged_in.as_deref() != Some("true") {
        return Err("YouTube Music page reports LOGGED_IN=false".into());
    }

    let page_id = probe
        .page_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let data_sync_id = page_id.clone().or_else(|| {
        probe
            .data_sync_id
            .as_deref()
            .and_then(normalize_data_sync_id)
    });
    let auth_user = probe
        .auth_user
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "0".to_string());
    let visitor_data = probe
        .visitor_data
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let client_version = probe
        .client_version
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let channel_name = probe
        .channel_name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let is_brand_account = page_id.is_some();
    let id_basis = data_sync_id
        .as_deref()
        .or(page_id.as_deref())
        .unwrap_or(&auth_user);
    let mut hasher = Sha256::new();
    hasher.update(id_basis.as_bytes());
    hasher.update(b":");
    hasher.update(auth_user.as_bytes());
    let digest = hasher.finalize();
    let account_id: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();

    Ok(StoredYoutubeAccount {
        account_id,
        channel_name,
        account_email: None,
        avatar_url: None,
        is_brand_account,
        session: InnertubeSession {
            cookie: Some(cookie_header.trim().to_string()),
            data_sync_id,
            page_id,
            auth_user,
            client_version,
            visitor_data_is_session_bound: visitor_data.is_some(),
            visitor_data,
        },
        updated_at_secs: current_unix_secs(),
    })
}

/// DPAPI-backed storage for YouTube Music authenticated sessions.
/// Never stores cookies or tokens in `settings.toml`.
pub struct YoutubeSessionStore {
    path: PathBuf,
}

impl YoutubeSessionStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn default_path() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let target = base.join("RustCord").join("youtube_session.dpapi");
        if !target.exists() {
            let legacy = base.join("BitChord").join("youtube_session.dpapi");
            if legacy.is_file() {
                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::copy(&legacy, &target);
            }
        }
        target
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn save(&self, account: &StoredYoutubeAccount) -> Result<(), String> {
        let cookie = account
            .session
            .cookie
            .as_deref()
            .filter(|c| extract_sapisid(c).is_some())
            .ok_or_else(|| "Cannot save YouTube session without SAPISID cookie".to_string())?;

        let blob = PersistedSessionBlob {
            data_version: 1,
            account_id: account.account_id.clone(),
            channel_name: account.channel_name.clone(),
            account_email: account.account_email.clone(),
            avatar_url: account.avatar_url.clone(),
            is_brand_account: account.is_brand_account,
            cookie: cookie.to_string(),
            data_sync_id: account.session.data_sync_id.clone(),
            page_id: account.session.page_id.clone(),
            auth_user: account.session.auth_user.clone(),
            client_version: account.session.client_version.clone(),
            visitor_data: account.session.visitor_data.clone(),
            visitor_data_is_session_bound: account.session.visitor_data_is_session_bound,
            updated_at_secs: account.updated_at_secs,
        };

        save_dpapi_blob(&self.path, &blob)
    }

    pub fn load(&self) -> Option<StoredYoutubeAccount> {
        let blob = load_dpapi_blob(&self.path)?;
        extract_sapisid(&blob.cookie)?;
        Some(StoredYoutubeAccount {
            account_id: blob.account_id,
            channel_name: blob.channel_name,
            account_email: blob.account_email,
            avatar_url: blob.avatar_url,
            is_brand_account: blob.is_brand_account,
            session: InnertubeSession {
                cookie: Some(blob.cookie),
                data_sync_id: blob.data_sync_id,
                page_id: blob.page_id,
                auth_user: blob.auth_user,
                client_version: blob.client_version,
                visitor_data: blob.visitor_data,
                visitor_data_is_session_bound: blob.visitor_data_is_session_bound,
            },
            updated_at_secs: blob.updated_at_secs,
        })
    }

    pub fn clear(&self) -> Result<(), String> {
        if self.path.exists() {
            std::fs::remove_file(&self.path).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Validates an active session against YouTube Music Innertube (`FEmusic_home`).
    pub async fn validate_live(
        client: &InnertubeClient,
        session: &InnertubeSession,
        cancel: CancellationToken,
    ) -> SessionValidationStatus {
        let has_sapisid = session
            .cookie
            .as_deref()
            .and_then(extract_sapisid)
            .is_some();
        if !has_sapisid {
            return SessionValidationStatus::MissingSapisid;
        }
        match client.browse_home(cancel).await {
            Ok(_) => SessionValidationStatus::Valid,
            Err(InnertubeError::Authentication(_)) => SessionValidationStatus::ExpiredOrRejected,
            Err(e) => SessionValidationStatus::NetworkError(e.to_string()),
        }
    }
}

#[cfg(target_os = "windows")]
fn save_dpapi_blob(path: &Path, blob: &PersistedSessionBlob) -> Result<(), String> {
    use std::ffi::c_void;
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    let json_bytes = serde_json::to_vec(blob).map_err(|e| e.to_string())?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: json_bytes.len() as u32,
        pbData: json_bytes.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok.is_err() || out_blob.pbData.is_null() {
        return Err("Windows DPAPI CryptProtectData failed".into());
    }
    let encrypted =
        unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec() };
    unsafe {
        let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(
            out_blob.pbData as *mut c_void,
        )));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, encrypted).map_err(|e| e.to_string())
}

#[cfg(target_os = "windows")]
fn try_unprotect_dpapi(encrypted: &[u8], entropy: Option<&[u8]>) -> Option<PersistedSessionBlob> {
    use std::ffi::c_void;
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: encrypted.len() as u32,
        pbData: encrypted.as_ptr() as *mut u8,
    };
    let mut entropy_blob = entropy.map(|e| CRYPT_INTEGER_BLOB {
        cbData: e.len() as u32,
        pbData: e.as_ptr() as *mut u8,
    });
    let entropy_ptr = entropy_blob
        .as_mut()
        .map_or(std::ptr::null_mut(), |b| b as *mut CRYPT_INTEGER_BLOB);
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            Some(entropy_ptr),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok.is_err() || out_blob.pbData.is_null() {
        return None;
    }
    let decrypted =
        unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec() };
    unsafe {
        let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(
            out_blob.pbData as *mut c_void,
        )));
    }
    serde_json::from_slice(&decrypted).ok()
}

#[cfg(target_os = "windows")]
fn load_dpapi_blob(path: &Path) -> Option<PersistedSessionBlob> {
    let encrypted = std::fs::read(path).ok()?;
    // Try primary (constant no-entropy) first, then legacy entropy fallbacks; never delete file on failure.
    if let Some(blob) = try_unprotect_dpapi(&encrypted, None) {
        return Some(blob);
    }
    for legacy_entropy in [b"RustCord".as_slice(), b"BitChord".as_slice()] {
        if let Some(blob) = try_unprotect_dpapi(&encrypted, Some(legacy_entropy)) {
            return Some(blob);
        }
    }
    tracing::warn!(
        target: "bitchord::youtube",
        ?path,
        "DPAPI decryption failed for persisted session; keeping file intact"
    );
    None
}

#[cfg(not(target_os = "windows"))]
fn save_dpapi_blob(_path: &Path, _blob: &PersistedSessionBlob) -> Result<(), String> {
    Err("Secure DPAPI session storage is only implemented for Windows".into())
}

#[cfg(not(target_os = "windows"))]
fn load_dpapi_blob(_path: &Path) -> Option<PersistedSessionBlob> {
    None
}
