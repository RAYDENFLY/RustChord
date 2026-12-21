use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use sha1::{Digest, Sha1};

const SAPISID_NAMES: &[&str] = &["SAPISID", "__Secure-3PAPISID", "__Secure-1PAPISID"];
pub const MUSIC_ORIGIN: &str = "https://music.youtube.com";

/// Authenticated cookie & session scope for YouTube Music `WEB_REMIX` requests.
/// All sensitive fields are redacted in `Debug`.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct InnertubeSession {
    pub cookie: Option<String>,
    pub data_sync_id: Option<String>,
    pub page_id: Option<String>,
    pub auth_user: String,
    pub client_version: Option<String>,
    pub visitor_data: Option<String>,
    pub visitor_data_is_session_bound: bool,
}

impl fmt::Debug for InnertubeSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InnertubeSession")
            .field("has_cookie", &self.cookie.is_some())
            .field("has_data_sync_id", &self.data_sync_id.is_some())
            .field("has_page_id", &self.page_id.is_some())
            .field("auth_user", &self.auth_user)
            .field("client_version", &self.client_version)
            .field("has_visitor_data", &self.visitor_data.is_some())
            .field(
                "visitor_data_is_session_bound",
                &self.visitor_data_is_session_bound,
            )
            .finish()
    }
}

type CookieRotatedCallback = Arc<dyn Fn(InnertubeSession) + Send + Sync>;

/// Thread-safe runtime auth/visitor state for `InnertubeClient`.
pub struct InnertubeAuthState {
    inner: RwLock<InnertubeSession>,
    on_cookie_rotated: RwLock<Option<CookieRotatedCallback>>,
}

impl Default for InnertubeAuthState {
    fn default() -> Self {
        Self::new(InnertubeSession {
            auth_user: "0".to_string(),
            ..Default::default()
        })
    }
}

impl InnertubeAuthState {
    pub fn new(session: InnertubeSession) -> Self {
        Self {
            inner: RwLock::new(session),
            on_cookie_rotated: RwLock::new(None),
        }
    }

    pub fn snapshot(&self) -> InnertubeSession {
        self.inner.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn set_visitor_data(&self, visitor_data: String, session_bound: bool) {
        if let Ok(mut w) = self.inner.write()
            && (session_bound || !w.visitor_data_is_session_bound)
        {
            w.visitor_data = Some(visitor_data);
            w.visitor_data_is_session_bound = session_bound;
        }
    }

    pub fn set_session(&self, session: InnertubeSession) {
        if let Ok(mut w) = self.inner.write() {
            *w = session;
        }
    }

    /// Registers a callback invoked whenever `Set-Cookie` headers rotate an authenticated cookie jar.
    pub fn set_on_cookie_rotated<F>(&self, cb: F)
    where
        F: Fn(InnertubeSession) + Send + Sync + 'static,
    {
        if let Ok(mut guard) = self.on_cookie_rotated.write() {
            *guard = Some(Arc::new(cb));
        }
    }

    /// Merges HTTP `Set-Cookie` header values into the current cookie jar.
    /// Returns `true` if any cookie changed and triggers the rotation callback.
    pub fn apply_set_cookies(&self, set_cookies: &[String]) -> bool {
        if set_cookies.is_empty() {
            return false;
        }
        let updated_session = {
            let Ok(mut w) = self.inner.write() else {
                return false;
            };
            // Only track cookie rotation for authenticated sessions (or when cookies already exist).
            if w.cookie.is_none() {
                return false;
            }
            let Some((merged, changed)) = merge_set_cookies(w.cookie.as_deref(), set_cookies)
            else {
                return false;
            };
            if !changed {
                return false;
            }
            w.cookie = Some(merged);
            w.clone()
        };

        if let Ok(guard) = self.on_cookie_rotated.read()
            && let Some(cb) = guard.as_ref()
        {
            cb(updated_session);
        }
        true
    }
}

/// Merges `Set-Cookie` header strings into an existing `Cookie` header string.
/// Returns `Some((merged_header, changed))` when at least one `name=value` pair was parsed.
pub fn merge_set_cookies(existing: Option<&str>, set_cookies: &[String]) -> Option<(String, bool)> {
    let mut jar = BTreeMap::<String, String>::new();
    if let Some(raw) = existing {
        for part in raw.split(';') {
            let trimmed = part.trim();
            if let Some((name, val)) = trimmed.split_once('=') {
                let k = name.trim();
                let v = val.trim();
                if !k.is_empty() && !v.is_empty() {
                    jar.insert(k.to_string(), v.to_string());
                }
            }
        }
    }

    let before = jar.clone();
    for header in set_cookies {
        let mut parts = header.split(';');
        let Some(first) = parts.next() else {
            continue;
        };
        let Some((name, val)) = first.trim().split_once('=') else {
            continue;
        };
        let k = name.trim();
        let v = val.trim();
        if k.is_empty() {
            continue;
        }
        let max_age_zero = parts.any(|attr| {
            attr.trim()
                .strip_prefix("Max-Age=")
                .or_else(|| attr.trim().strip_prefix("max-age="))
                .is_some_and(|n| n.trim() == "0")
        });
        if v.is_empty() || max_age_zero {
            jar.remove(k);
        } else {
            jar.insert(k.to_string(), v.to_string());
        }
    }

    if jar == before {
        return None;
    }

    let merged = jar
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ");
    Some((merged, true))
}

/// Extracts `SAPISID`, `__Secure-3PAPISID`, or `__Secure-1PAPISID` from a Cookie header string.
pub fn extract_sapisid(cookie_header: &str) -> Option<&str> {
    for target in SAPISID_NAMES {
        for part in cookie_header.split(';') {
            let trimmed = part.trim();
            if let Some((name, val)) = trimmed.split_once('=')
                && name.trim() == *target
            {
                let v = val.trim();
                if !v.is_empty() {
                    return Some(v);
                }
            }
        }
    }
    None
}

/// Computes `Authorization: SAPISIDHASH {timestamp}_{sha1_hex}` matching `Innertube.kt`.
pub fn compute_sapisid_hash(sapisid: &str, origin: &str, timestamp_secs: u64) -> String {
    let mut hasher = Sha1::new();
    hasher.update(format!("{timestamp_secs} {sapisid} {origin}").as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("SAPISIDHASH {timestamp_secs}_{hex}")
}

pub fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Normalizes `DATASYNC_ID` across `"||"` matching `DataSyncId.kt`.
pub fn normalize_data_sync_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((before, after)) = trimmed.split_once("||") {
        let a = after.trim();
        if !a.is_empty() {
            return Some(a.to_string());
        }
        let b = before.trim();
        if !b.is_empty() {
            return Some(b.to_string());
        }
        return None;
    }
    Some(trimmed.to_string())
}

/// Parses `https://www.youtube.com/sw.js_data` response for a `Cg...` visitor ID.
pub fn extract_visitor_id_from_sw_js(body: &str) -> Option<String> {
    let json_text = body
        .split_once('\n')
        .map(|(_, rest)| rest)
        .unwrap_or_else(|| body.get(5..).unwrap_or(body));
    let val: Value = serde_json::from_str(json_text).ok()?;
    find_visitor_id_in_json(&val)
}

fn find_visitor_id_in_json(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => {
            if is_valid_visitor_id(s) {
                Some(s.clone())
            } else {
                None
            }
        }
        Value::Array(arr) => arr.iter().find_map(find_visitor_id_in_json),
        Value::Object(obj) => obj.values().find_map(find_visitor_id_in_json),
        _ => None,
    }
}

pub fn is_valid_visitor_id(s: &str) -> bool {
    s.starts_with("Cg")
        && s.len() >= 42
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'%' | b'-'))
}

/// Parses `ytcfg` values from `https://music.youtube.com/` HTML.
pub fn parse_ytcfg_session(html: &str) -> InnertubeSession {
    let logged_in = extract_json_bool(html, "LOGGED_IN").unwrap_or(false);
    let client_version = extract_json_string(html, "INNERTUBE_CLIENT_VERSION");
    let visitor_data = extract_json_string(html, "VISITOR_DATA");

    if !logged_in {
        return InnertubeSession {
            auth_user: "0".to_string(),
            client_version,
            visitor_data,
            visitor_data_is_session_bound: false,
            ..Default::default()
        };
    }

    let data_sync_id = extract_json_string(html, "DATASYNC_ID")
        .as_deref()
        .and_then(normalize_data_sync_id);
    let page_id = extract_json_string(html, "DELEGATED_SESSION_ID");
    let auth_user = extract_session_index(html).unwrap_or_else(|| "0".to_string());

    InnertubeSession {
        cookie: None,
        data_sync_id,
        page_id,
        auth_user,
        client_version,
        visitor_data_is_session_bound: visitor_data.is_some(),
        visitor_data,
    }
}

fn extract_json_string(haystack: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = haystack.find(&needle)? + needle.len();
    let after_colon = haystack[start..]
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    let rest = after_colon.strip_prefix('"')?;
    let end = rest.find('"')?;
    let val = rest[..end].trim();
    if val.is_empty() {
        None
    } else {
        Some(val.to_string())
    }
}

fn extract_json_bool(haystack: &str, key: &str) -> Option<bool> {
    let needle = format!("\"{key}\"");
    let start = haystack.find(&needle)? + needle.len();
    let after_colon = haystack[start..]
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    if after_colon.starts_with("true") {
        Some(true)
    } else if after_colon.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

fn extract_session_index(haystack: &str) -> Option<String> {
    let needle = "\"SESSION_INDEX\"";
    let start = haystack.find(needle)? + needle.len();
    let after_colon = haystack[start..]
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    let trimmed = after_colon.trim_start_matches('"');
    let digits: String = trimmed.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        Some(digits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn merge_set_cookies_updates_rotated_values_and_preserves_existing() {
        let existing = "SAPISID=abc/123; __Secure-1PSIDTS=old_ts; SIDCC=old_sidcc";
        let set_cookies = vec![
            "__Secure-1PSIDTS=new_ts; Path=/; Domain=.youtube.com; Secure; HttpOnly".to_string(),
            "__Secure-3PSIDTS=new_3ts; Path=/; Secure".to_string(),
        ];
        let (merged, changed) =
            merge_set_cookies(Some(existing), &set_cookies).expect("cookies should change");
        assert!(changed);
        assert!(merged.contains("SAPISID=abc/123"));
        assert!(merged.contains("__Secure-1PSIDTS=new_ts"));
        assert!(merged.contains("__Secure-3PSIDTS=new_3ts"));
        assert!(merged.contains("SIDCC=old_sidcc"));
        assert!(!merged.contains("old_ts"));
    }

    #[test]
    fn apply_set_cookies_invokes_rotation_callback_and_redacts_debug() {
        let auth = InnertubeAuthState::new(InnertubeSession {
            cookie: Some("SAPISID=secret_sapisid; __Secure-1PSIDTS=v1".to_string()),
            auth_user: "0".to_string(),
            ..Default::default()
        });
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        auth.set_on_cookie_rotated(move |sess| {
            hits_clone.fetch_add(1, Ordering::SeqCst);
            let dbg = format!("{sess:?}");
            assert!(!dbg.contains("secret_sapisid"));
            assert!(!dbg.contains("v2_rotated"));
        });

        let changed =
            auth.apply_set_cookies(&["__Secure-1PSIDTS=v2_rotated; Path=/; HttpOnly".to_string()]);
        assert!(changed);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(
            auth.snapshot()
                .cookie
                .as_deref()
                .unwrap_or("")
                .contains("__Secure-1PSIDTS=v2_rotated")
        );
    }
}
