use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use p256::elliptic_curve::rand_core::OsRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::Mutex;
use url::Url;

const PROOF_REUSE_MS: u64 = 30_000;
const REFRESH_BEFORE_MS: u64 = 5 * 60_000;
const REFUSED_BACKOFF_MS: u64 = 15 * 60_000;
const OUTDATED_BACKOFF_MS: u64 = 30_000;
const TRANSIENT_BACKOFF_MS: u64 = 30_000;
const AUTH_TIMEOUT_SECS: u64 = 20;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum AuthError {
    #[error("refusing to send AddonAuth headers over non-loopback HTTP")]
    InsecureTransport,
    #[error("auth service refused attestation: {0}")]
    Refused(String),
    #[error("auth service temporarily unavailable: {0}")]
    Unavailable(String),
    #[error("malformed auth response: {0}")]
    Malformed(String),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChallengeResponse {
    challenge: String,
    server_time: Option<i64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DesktopAttestRequest<'a> {
    challenge: &'a str,
    public_key: EcJwk,
    signature: String,
    platform: &'a str,
    version: &'a str,
}

#[derive(Debug, Serialize)]
struct EcJwk {
    kty: &'static str,
    crv: &'static str,
    x: String,
    y: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AttestResponse {
    token: String,
    expires_at: i64,
    server_time: Option<i64>,
}

#[derive(Debug, Clone)]
struct TokenState {
    token: String,
    expires_at_ms: i64,
    clock_offset_ms: i64,
}

#[derive(Debug, Clone)]
struct CachedProof {
    header_value: String,
    created_at: Instant,
}

struct InnerState {
    token: Option<TokenState>,
    proofs: HashMap<String, CachedProof>,
    backoff_until: Option<(Instant, AuthError)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedAuthBlob {
    token: String,
    expires_at_ms: i64,
    clock_offset_ms: i64,
    signing_key_bytes: Vec<u8>,
}

/// Manages `X-BitChord-Token` and `X-BitChord-Proof` headers for authenticated BitChord Addons.
pub struct AddonAuth {
    auth_service_url: String,
    app_version: String,
    signing_key: SigningKey,
    http: reqwest::Client,
    store_path: Option<PathBuf>,
    state: Mutex<InnerState>,
}

impl AddonAuth {
    pub fn new(auth_service_url: impl Into<String>, app_version: impl Into<String>) -> Self {
        Self::with_store(auth_service_url, app_version, None)
    }

    pub fn with_store(
        auth_service_url: impl Into<String>,
        app_version: impl Into<String>,
        store_path: Option<PathBuf>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(AUTH_TIMEOUT_SECS))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        let mut signing_key = SigningKey::random(&mut OsRng);
        let mut restored_token = None;
        if let Some(ref path) = store_path
            && let Some(blob) = load_dpapi_blob(path)
            && let Ok(sk) = SigningKey::from_slice(&blob.signing_key_bytes)
        {
            let now_ms = unix_now_ms() + blob.clock_offset_ms;
            if blob.expires_at_ms > now_ms {
                signing_key = sk;
                restored_token = Some(TokenState {
                    token: blob.token,
                    expires_at_ms: blob.expires_at_ms,
                    clock_offset_ms: blob.clock_offset_ms,
                });
            }
        }

        Self {
            auth_service_url: auth_service_url.into().trim_end_matches('/').to_string(),
            app_version: app_version.into(),
            signing_key,
            http,
            store_path,
            state: Mutex::new(InnerState {
                token: restored_token,
                proofs: HashMap::new(),
                backoff_until: None,
            }),
        }
    }

    pub fn is_loopback_or_https(url: &Url) -> bool {
        if url.scheme().eq_ignore_ascii_case("https") {
            return true;
        }
        if !url.scheme().eq_ignore_ascii_case("http") {
            return false;
        }
        matches!(
            url.host_str().map(normalize_host).as_deref(),
            Some("localhost") | Some("127.0.0.1") | Some("::1")
        )
    }

    /// Computes `("X-BitChord-Token", ...)` and `("X-BitChord-Proof", ...)` for `target_url`.
    pub async fn headers_for(
        &self,
        target_url: &Url,
        rejected_token: Option<&str>,
    ) -> Result<[(String, String); 2], AuthError> {
        if !Self::is_loopback_or_https(target_url) {
            return Err(AuthError::InsecureTransport);
        }

        let host = target_url
            .host_str()
            .map(normalize_host)
            .ok_or_else(|| AuthError::Malformed("missing host".to_string()))?;

        let token_state = self.ensure_token(rejected_token).await?;
        let token_hash = sha256_b64url(token_state.token.as_bytes());
        let cache_key = format!("{host}|{token_hash}");

        {
            let guard = self.state.lock().await;
            if let Some(cached) = guard.proofs.get(&cache_key)
                && cached.created_at.elapsed() < Duration::from_millis(PROOF_REUSE_MS)
            {
                return Ok([
                    ("X-BitChord-Token".to_string(), token_state.token),
                    ("X-BitChord-Proof".to_string(), cached.header_value.clone()),
                ]);
            }
        }

        let now_ms = unix_now_ms() + token_state.clock_offset_ms;
        let payload = format!("bitchord-addon-proof/v1\n{host}\n{now_ms}\n{token_hash}");
        let sig: Signature = self.signing_key.sign(payload.as_bytes());
        let sig_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sig.to_bytes());
        let proof = format!("v1.{now_ms}.{sig_b64}");

        {
            let mut guard = self.state.lock().await;
            if guard.proofs.len() > 64 {
                guard.proofs.clear();
            }
            guard.proofs.insert(
                cache_key,
                CachedProof {
                    header_value: proof.clone(),
                    created_at: Instant::now(),
                },
            );
        }

        Ok([
            ("X-BitChord-Token".to_string(), token_state.token),
            ("X-BitChord-Proof".to_string(), proof),
        ])
    }

    async fn ensure_token(&self, rejected_token: Option<&str>) -> Result<TokenState, AuthError> {
        let mut guard = self.state.lock().await;

        if let Some((until, err)) = &guard.backoff_until {
            if Instant::now() < *until {
                return Err(err.clone());
            }
            guard.backoff_until = None;
        }

        if let Some(existing) = &guard.token {
            let rejected = rejected_token.is_some_and(|rej| rej == existing.token);
            let now_ms = unix_now_ms() + existing.clock_offset_ms;
            let expiring = now_ms + (REFRESH_BEFORE_MS as i64) >= existing.expires_at_ms;
            if !rejected && !expiring {
                return Ok(existing.clone());
            }
        }

        // Perform challenge + desktop attestation under mutex so concurrent callers coalesce.
        match self.attest_desktop().await {
            Ok(fresh) => {
                if let Some(ref path) = self.store_path {
                    let blob = PersistedAuthBlob {
                        token: fresh.token.clone(),
                        expires_at_ms: fresh.expires_at_ms,
                        clock_offset_ms: fresh.clock_offset_ms,
                        signing_key_bytes: self.signing_key.to_bytes().to_vec(),
                    };
                    let _ = save_dpapi_blob(path, &blob);
                }
                guard.token = Some(fresh.clone());
                guard.proofs.clear();
                Ok(fresh)
            }
            Err(err) => {
                let backoff_ms = match &err {
                    AuthError::Refused(msg) if msg.contains("outdated_app") => OUTDATED_BACKOFF_MS,
                    AuthError::Refused(_) => REFUSED_BACKOFF_MS,
                    _ => TRANSIENT_BACKOFF_MS,
                };
                guard.backoff_until = Some((
                    Instant::now() + Duration::from_millis(backoff_ms),
                    err.clone(),
                ));
                Err(err)
            }
        }
    }

    async fn attest_desktop(&self) -> Result<TokenState, AuthError> {
        if self.auth_service_url.trim().is_empty() {
            return Err(AuthError::Refused(
                "No BitChord addon verification service URL configured (BITCHORD_ADDON_AUTH_URL)"
                    .to_string(),
            ));
        }
        let t0 = unix_now_ms();
        let challenge_url = format!("{}/v1/challenge", self.auth_service_url);
        let resp = self
            .http
            .get(&challenge_url)
            .send()
            .await
            .map_err(|e| AuthError::Unavailable(e.to_string()))?;

        if !resp.status().is_success() {
            return Err(map_auth_status(resp.status().as_u16(), "challenge"));
        }
        let challenge: ChallengeResponse = resp
            .json()
            .await
            .map_err(|e| AuthError::Malformed(e.to_string()))?;
        let t1 = unix_now_ms();

        let mut clock_offset_ms = challenge
            .server_time
            .map(|st| st - (t0 + (t1 - t0) / 2))
            .unwrap_or(0);

        let verifying = self.signing_key.verifying_key();
        let encoded_point = verifying.to_encoded_point(false);
        let x = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
            encoded_point
                .x()
                .ok_or_else(|| AuthError::Malformed("x".into()))?,
        );
        let y = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
            encoded_point
                .y()
                .ok_or_else(|| AuthError::Malformed("y".into()))?,
        );

        let attest_msg = format!("bitchord-desktop-attest/v1\n{}", challenge.challenge);
        let sig: Signature = self.signing_key.sign(attest_msg.as_bytes());
        let sig_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sig.to_bytes());

        let body = DesktopAttestRequest {
            challenge: &challenge.challenge,
            public_key: EcJwk {
                kty: "EC",
                crv: "P-256",
                x,
                y,
            },
            signature: sig_b64,
            platform: std::env::consts::OS,
            version: &self.app_version,
        };

        let attest_url = format!("{}/v1/attest-desktop", self.auth_service_url);
        let t2 = unix_now_ms();
        let attest_resp = self
            .http
            .post(&attest_url)
            .json(&body)
            .send()
            .await
            .map_err(|e| AuthError::Unavailable(e.to_string()))?;

        let status = attest_resp.status();
        if !status.is_success() {
            let err_body = attest_resp.text().await.unwrap_or_default();
            return Err(map_auth_status(status.as_u16(), &err_body));
        }

        let parsed: AttestResponse = attest_resp
            .json()
            .await
            .map_err(|e| AuthError::Malformed(e.to_string()))?;
        let t3 = unix_now_ms();
        if let Some(st) = parsed.server_time {
            clock_offset_ms = st - (t2 + (t3 - t2) / 2);
        }

        Ok(TokenState {
            token: parsed.token,
            expires_at_ms: parsed.expires_at,
            clock_offset_ms,
        })
    }
}

fn map_auth_status(code: u16, detail: &str) -> AuthError {
    if code == 429 || code >= 500 {
        AuthError::Unavailable(format!("HTTP {code}: {detail}"))
    } else {
        AuthError::Refused(format!("HTTP {code}: {detail}"))
    }
}

/// Parses `error="..."` from `WWW-Authenticate: BitChord ...` header.
pub fn parse_bitchord_www_authenticate(header_value: &str) -> Option<Option<String>> {
    let trimmed = header_value.trim();
    if !trimmed.to_ascii_lowercase().starts_with("bitchord") {
        return None;
    }
    if let Some(idx) = trimmed.find("error=\"") {
        let rest = &trimmed[idx + 7..];
        if let Some(end) = rest.find('"') {
            return Some(Some(rest[..end].to_string()));
        }
    }
    Some(None)
}

pub fn normalize_host(host: &str) -> String {
    host.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn sha256_b64url(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(target_os = "windows")]
fn save_dpapi_blob(path: &std::path::Path, blob: &PersistedAuthBlob) -> Result<(), ()> {
    use std::ffi::c_void;
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    let json_bytes = serde_json::to_vec(blob).map_err(|_| ())?;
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
        return Err(());
    }
    let encrypted =
        unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec() };
    unsafe {
        let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(
            out_blob.pbData as *mut c_void,
        )));
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(path, encrypted).map_err(|_| ())
}

#[cfg(target_os = "windows")]
fn load_dpapi_blob(path: &std::path::Path) -> Option<PersistedAuthBlob> {
    use std::ffi::c_void;
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };

    let encrypted = std::fs::read(path).ok()?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: encrypted.len() as u32,
        pbData: encrypted.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        CryptUnprotectData(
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

#[cfg(not(target_os = "windows"))]
fn save_dpapi_blob(_path: &std::path::Path, _blob: &PersistedAuthBlob) -> Result<(), ()> {
    Err(())
}

#[cfg(not(target_os = "windows"))]
fn load_dpapi_blob(_path: &std::path::Path) -> Option<PersistedAuthBlob> {
    None
}
