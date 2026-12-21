use std::collections::BTreeMap;

use base64::Engine;
use serde::Deserialize;
use serde_json::Value;
use url::Url;

use crate::source::QualityTier;

const HIGH_WORDS: &[&str] = &["high", "320", "normal", "standard"];
const LOW_WORDS: &[&str] = &["low", "96", "128", "min"];

/// Parses upstream's lenient boolean/number/string flag (`asFlag()`).
pub fn parse_flag(val: Option<&Value>, default: bool) -> bool {
    let Some(v) = val else {
        return default;
    };
    match v {
        Value::Null => default,
        Value::Bool(b) => *b,
        Value::Number(n) => n
            .as_i64()
            .map(|i| i != 0)
            .or_else(|| n.as_f64().map(|f| f != 0.0))
            .unwrap_or(default),
        Value::String(s) => {
            let t = s.trim().to_ascii_lowercase();
            match t.as_str() {
                "1" | "true" | "yes" | "on" => true,
                "0" | "false" | "no" | "off" => false,
                "" => default,
                _ => t.parse::<f64>().map(|f| f != 0.0).unwrap_or(default),
            }
        }
        _ => default,
    }
}

/// Converts a scalar JSON primitive to a query string value (`asQueryValue()`).
pub fn as_query_value(val: Option<&Value>) -> Option<String> {
    let v = val?;
    match v {
        Value::Null => None,
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        _ => None,
    }
}

fn opt_string(val: Option<&Value>) -> Option<String> {
    match val? {
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn opt_f64(val: Option<&Value>) -> Option<f64> {
    match val? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn string_vec(val: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(arr)) = val else {
        return Vec::new();
    };
    arr.iter().filter_map(|v| opt_string(Some(v))).collect()
}

/// Formats a track key for unified queue identity (`src:{configId}::{trackId}`).
pub fn track_key(config_id: &str, track_id: &str) -> String {
    format!("src:{config_id}::{track_id}")
}

/// Parses `src:{configId}::{trackId}` into `(config_id, track_id)`.
pub fn parse_track_key(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix("src:")?;
    let (cfg, tid) = rest.split_once("::")?;
    if cfg.is_empty() || tid.is_empty() {
        return None;
    }
    Some((cfg, tid))
}

/// Decodes `AddonUrlCodec` share blobs (`{"url":...}`, `bitchord*://...#blob`, or base64url).
pub fn decode_share_blob(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    if let Some(url) = extract_json_url(trimmed) {
        return url;
    }

    if trimmed.to_ascii_lowercase().starts_with("bitchord")
        && let Ok(parsed) = Url::parse(trimmed)
    {
        if let Some(frag) = parsed.fragment()
            && let Some(decoded) = decode_b64_payload(frag)
        {
            return decoded;
        }
        for (k, v) in parsed.query_pairs() {
            if k == "c"
                && let Some(decoded) = decode_b64_payload(&v)
            {
                return decoded;
            }
        }
    }

    if trimmed.len() >= 8
        && !trimmed.contains("://")
        && let Some(decoded) = decode_b64_payload(trimmed)
    {
        return decoded;
    }

    trimmed.to_string()
}

fn extract_json_url(s: &str) -> Option<String> {
    let v: Value = serde_json::from_str(s).ok()?;
    let obj = v.as_object()?;
    opt_string(obj.get("url").or_else(|| obj.get("baseUrl")))
}

fn decode_b64_payload(s: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s)
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(s))
        .ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let trimmed = text.trim();
    if let Some(url) = extract_json_url(trimmed) {
        return Some(url);
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(trimmed.to_string());
    }
    None
}

/// Normalizes an addon base URL matching `BitChord-PC`'s `normalizeBase`:
/// trims whitespace/trailing `/`, strips a trailing `*.json` filename while preserving query params.
pub fn normalize_base_url(raw: &str) -> Result<String, url::ParseError> {
    let resolved = decode_share_blob(raw);
    let trimmed = resolved.trim().trim_end_matches('/');
    let mut url = Url::parse(trimmed)?;
    let path = url.path().to_string();
    let last_seg = path.rsplit('/').next().unwrap_or("");
    if last_seg.to_ascii_lowercase().ends_with(".json") {
        let stripped = path
            .rsplit_once('/')
            .map(|(prefix, _)| prefix)
            .unwrap_or("");
        url.set_path(stripped);
    }
    let mut out = url.to_string();
    if url.query().is_none() {
        out = out.trim_end_matches('/').to_string();
    }
    Ok(out)
}

/// Canonical deduplication key (`duplicateOf`): lowercases scheme + host, preserves case-sensitive
/// path + query, strips trailing `/` and `.json`.
pub fn canonical_duplicate_key(raw: &str) -> Option<String> {
    let base = normalize_base_url(raw).ok()?;
    let url = Url::parse(&base).ok()?;
    let scheme = url.scheme().to_ascii_lowercase();
    let host = url.host_str()?.to_ascii_lowercase();
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    let path = url.path().trim_end_matches('/');
    let query = url.query().map(|q| format!("?{q}")).unwrap_or_default();
    Some(format!("{scheme}://{host}{port}{path}{query}"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddonSettingOption {
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddonSetting {
    pub key: String,
    pub setting_type: Option<String>,
    pub label: Option<String>,
    pub help: Option<String>,
    pub default_value: Option<String>,
    pub options: Vec<AddonSettingOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AddonManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub icon: Option<String>,
    pub resources: Vec<String>,
    pub types: Vec<String>,
    pub content_type: Option<String>,
    pub settings: Vec<AddonSetting>,
    pub allow_downloads: bool,
    pub check_valid_lossless: bool,
    pub bitchord_auth: bool,
    pub extra: serde_json::Map<String, Value>,
}

impl AddonManifest {
    pub fn from_json_lenient(val: &Value) -> Option<Self> {
        let obj = val.as_object()?;
        let id = opt_string(obj.get("id")).unwrap_or_default();
        let name = opt_string(obj.get("name")).unwrap_or_default();
        let version = opt_string(obj.get("version")).unwrap_or_default();
        let description = opt_string(obj.get("description")).unwrap_or_default();
        let icon = opt_string(obj.get("icon"));
        let resources = string_vec(obj.get("resources"));
        let types = string_vec(obj.get("types"));
        let content_type = opt_string(obj.get("contentType"));

        let mut settings = Vec::new();
        if let Some(Value::Array(arr)) = obj.get("settings") {
            for item in arr {
                let Some(sobj) = item.as_object() else {
                    continue;
                };
                let key = opt_string(sobj.get("key")).unwrap_or_default();
                let setting_type = opt_string(sobj.get("type"));
                let label = opt_string(sobj.get("label"));
                let help = opt_string(sobj.get("help"));
                let default_value = as_query_value(sobj.get("default"));
                let mut options = Vec::new();
                if let Some(Value::Array(opts)) = sobj.get("options") {
                    for opt in opts {
                        let Some(oobj) = opt.as_object() else {
                            continue;
                        };
                        let Some(value) = as_query_value(oobj.get("value")) else {
                            continue;
                        };
                        let opt_label =
                            as_query_value(oobj.get("label")).unwrap_or_else(|| value.clone());
                        options.push(AddonSettingOption {
                            value,
                            label: opt_label,
                        });
                    }
                }
                settings.push(AddonSetting {
                    key,
                    setting_type,
                    label,
                    help,
                    default_value,
                    options,
                });
            }
        }

        const KNOWN_MANIFEST_KEYS: &[&str] = &[
            "id",
            "name",
            "version",
            "description",
            "icon",
            "resources",
            "types",
            "contentType",
            "settings",
            "allowDownloads",
            "checkValidLossless",
            "bitchordAuth",
        ];
        let mut extra = serde_json::Map::new();
        for (k, v) in obj {
            if !KNOWN_MANIFEST_KEYS.contains(&k.as_str()) {
                extra.insert(k.clone(), v.clone());
            }
        }

        Some(Self {
            id,
            name,
            version,
            description,
            icon,
            resources,
            types,
            content_type,
            settings,
            allow_downloads: parse_flag(obj.get("allowDownloads"), true),
            check_valid_lossless: parse_flag(obj.get("checkValidLossless"), false),
            bitchord_auth: parse_flag(obj.get("bitchordAuth"), false),
            extra,
        })
    }

    pub fn is_playable(&self) -> bool {
        self.resources.is_empty()
            || self
                .resources
                .iter()
                .any(|r| r.eq_ignore_ascii_case("search"))
    }

    pub fn quality_options(&self) -> Vec<&AddonSettingOption> {
        let Some(setting) = self.settings.iter().find(|s| s.key == "quality") else {
            return Vec::new();
        };
        let mut seen = Vec::new();
        for opt in &setting.options {
            if !seen
                .iter()
                .any(|existing: &&AddonSettingOption| existing.value == opt.value)
            {
                seen.push(opt);
            }
        }
        if seen.len() >= 2 { seen } else { Vec::new() }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AddonTrack {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: Option<u32>,
    pub artwork_url: Option<String>,
    pub format: String,
    pub audio_quality: String,
    pub audio_mode: Option<String>,
    pub audio_modes: Vec<String>,
    pub atmos: Option<bool>,
    pub stream_url: Option<String>,
    pub provider: Option<String>,
    pub isrc: Option<String>,
    pub extra: serde_json::Map<String, Value>,
}

impl AddonTrack {
    pub fn from_json_lenient(val: &Value) -> Option<Self> {
        let obj = val.as_object()?;
        let id = opt_string(obj.get("id"))?;
        let title = opt_string(obj.get("title"))?;
        let artist = opt_string(obj.get("artist")).unwrap_or_default();
        let album = opt_string(obj.get("album")).unwrap_or_default();
        let duration_secs = opt_f64(obj.get("duration"))
            .filter(|d| *d > 0.0 && d.is_finite())
            .map(|d| d.trunc() as u32);
        let artwork_url =
            opt_string(obj.get("artworkURL")).or_else(|| opt_string(obj.get("albumArtworkURL")));
        let format = opt_string(obj.get("format")).unwrap_or_default();
        let audio_quality = opt_string(obj.get("audioQuality")).unwrap_or_default();
        let audio_mode = opt_string(obj.get("audioMode"));
        let audio_modes = string_vec(obj.get("audioModes"));
        let atmos = obj.get("atmos").and_then(|v| {
            if v.is_null() {
                None
            } else {
                Some(parse_flag(Some(v), false))
            }
        });
        let stream_url = opt_string(obj.get("streamURL"));
        let provider = opt_string(obj.get("provider")).or_else(|| opt_string(obj.get("source")));
        let isrc = opt_string(obj.get("isrc"));

        const KNOWN_TRACK_KEYS: &[&str] = &[
            "id",
            "title",
            "artist",
            "album",
            "duration",
            "artworkURL",
            "albumArtworkURL",
            "format",
            "audioQuality",
            "audioMode",
            "audioModes",
            "atmos",
            "streamURL",
            "provider",
            "source",
            "isrc",
        ];
        let mut extra = serde_json::Map::new();
        for (k, v) in obj {
            if !KNOWN_TRACK_KEYS.contains(&k.as_str()) {
                extra.insert(k.clone(), v.clone());
            }
        }

        Some(Self {
            id,
            title,
            artist,
            album,
            duration_secs,
            artwork_url,
            format,
            audio_quality,
            audio_mode,
            audio_modes,
            atmos,
            stream_url,
            provider,
            isrc,
            extra,
        })
    }

    pub fn is_dolby_atmos(&self) -> bool {
        if self.atmos == Some(true) {
            return true;
        }
        let combined = format!(
            "{} {} {} {}",
            self.audio_quality,
            self.audio_mode.as_deref().unwrap_or(""),
            self.audio_modes.join(" "),
            self.format
        )
        .to_ascii_lowercase();
        combined.contains("atmos")
            || combined.contains("dolby")
            || combined.contains("eac3_joc")
            || combined.contains("eac3-joc")
            || combined.contains("ec3-joc")
            || combined.contains("ec-3")
    }

    pub fn is_hi_res(&self) -> bool {
        let combined = format!("{} {}", self.audio_quality, self.format).to_ascii_lowercase();
        combined.contains("hi_res")
            || combined.contains("hi-res")
            || combined.contains("hi res")
            || combined.contains("24-bit")
            || combined.contains("24bit")
    }
}

pub fn parse_search_response(val: &Value) -> Vec<AddonTrack> {
    let Some(tracks) = val.get("tracks").and_then(Value::as_array) else {
        return Vec::new();
    };
    tracks
        .iter()
        .filter_map(AddonTrack::from_json_lenient)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct AddonStream {
    pub url: String,
    pub format: String,
    pub quality: String,
    pub stream_quality: String,
    pub audio_quality: String,
    pub codec: Option<String>,
    pub file_codec: Option<String>,
    pub container: Option<String>,
    pub container_format: Option<String>,
    pub manifest: Option<String>,
    pub media_type: Option<String>,
    pub mime_type: Option<String>,
    pub is_encrypted: bool,
    pub sample_rate: Option<f64>,
    pub bit_depth: Option<u8>,
    pub bitrate: Option<f64>,
    pub audio_mode: Option<String>,
    pub audio_modes: Vec<String>,
    pub provider: Option<String>,
    pub expires_at: Option<u64>,
    pub error: Option<String>,
    pub extra: serde_json::Map<String, Value>,
}

impl AddonStream {
    pub fn from_json_lenient(val: &Value) -> Option<Self> {
        let obj = val.as_object()?;
        let url = opt_string(obj.get("url")).unwrap_or_default();
        let encrypted_val = obj.get("encrypted");
        let is_encrypted = match encrypted_val {
            None | Some(Value::Null) | Some(Value::Bool(false)) => false,
            Some(Value::Bool(true)) => true,
            Some(Value::String(s)) => {
                let t = s.trim().to_ascii_lowercase();
                !(t.is_empty() || t == "false" || t == "none")
            }
            Some(_) => true,
        };

        const KNOWN_STREAM_KEYS: &[&str] = &[
            "url",
            "format",
            "quality",
            "streamQuality",
            "audioQuality",
            "codec",
            "fileCodec",
            "container",
            "containerFormat",
            "manifest",
            "mediaType",
            "mimeType",
            "encrypted",
            "sampleRate",
            "bitDepth",
            "bitrate",
            "audioMode",
            "audioModes",
            "provider",
            "expiresAt",
            "error",
        ];
        let mut extra = serde_json::Map::new();
        for (k, v) in obj {
            if !KNOWN_STREAM_KEYS.contains(&k.as_str()) {
                extra.insert(k.clone(), v.clone());
            }
        }

        Some(Self {
            url,
            format: opt_string(obj.get("format")).unwrap_or_default(),
            quality: opt_string(obj.get("quality")).unwrap_or_default(),
            stream_quality: opt_string(obj.get("streamQuality")).unwrap_or_default(),
            audio_quality: opt_string(obj.get("audioQuality")).unwrap_or_default(),
            codec: opt_string(obj.get("codec")),
            file_codec: opt_string(obj.get("fileCodec")),
            container: opt_string(obj.get("container")),
            container_format: opt_string(obj.get("containerFormat")),
            manifest: opt_string(obj.get("manifest")),
            media_type: opt_string(obj.get("mediaType")),
            mime_type: opt_string(obj.get("mimeType")),
            is_encrypted,
            sample_rate: opt_f64(obj.get("sampleRate")),
            bit_depth: opt_f64(obj.get("bitDepth")).map(|b| b.round().clamp(0.0, 255.0) as u8),
            bitrate: opt_f64(obj.get("bitrate")),
            audio_mode: opt_string(obj.get("audioMode")),
            audio_modes: string_vec(obj.get("audioModes")),
            provider: opt_string(obj.get("provider")),
            expires_at: opt_f64(obj.get("expiresAt"))
                .filter(|v| *v > 0.0)
                .map(|v| v as u64),
            error: opt_string(obj.get("error")),
            extra,
        })
    }
}

/// Builds query parameters matching `AddonClient.settingsFor(tier, stereoOnly)`.
pub fn build_settings_params(
    manifest: Option<&AddonManifest>,
    picked_quality: Option<&str>,
    tier: QualityTier,
    stereo_only: bool,
) -> BTreeMap<String, String> {
    let mut params = BTreeMap::new();

    if let Some(m) = manifest {
        for setting in &m.settings {
            if !setting.key.is_empty()
                && let Some(def) = &setting.default_value
            {
                params.insert(setting.key.clone(), def.clone());
            }
        }
    }

    let quality_opts: Vec<&str> = manifest
        .and_then(|m| m.settings.iter().find(|s| s.key == "quality"))
        .map(|s| s.options.iter().map(|o| o.value.as_str()).collect())
        .unwrap_or_default();

    let chosen_quality = match tier {
        QualityTier::Lossless => {
            if manifest.is_none() {
                picked_quality.unwrap_or("LOSSLESS").to_string()
            } else if let Some(pq) = picked_quality
                && quality_opts.contains(&pq)
            {
                pq.to_string()
            } else {
                quality_opts
                    .first()
                    .copied()
                    .unwrap_or("LOSSLESS")
                    .to_string()
            }
        }
        QualityTier::High | QualityTier::Low => {
            let words = if tier == QualityTier::High {
                HIGH_WORDS
            } else {
                LOW_WORDS
            };
            let tier_str = tier.as_str();
            quality_opts
                .iter()
                .find(|opt| opt.eq_ignore_ascii_case(tier_str))
                .or_else(|| {
                    quality_opts.iter().find(|opt| {
                        let lower = opt.to_ascii_lowercase();
                        words.iter().any(|w| lower.contains(w))
                    })
                })
                .or_else(|| quality_opts.first())
                .copied()
                .unwrap_or(tier_str)
                .to_string()
        }
    };
    params.insert("quality".to_string(), chosen_quality);

    if stereo_only {
        if let Some(atmos_setting) =
            manifest.and_then(|m| m.settings.iter().find(|s| s.key == "atmos"))
        {
            let stereo_opt = atmos_setting
                .options
                .iter()
                .find(|o| {
                    matches!(
                        o.value.to_ascii_lowercase().as_str(),
                        "0" | "false" | "off" | "no" | "none" | "never" | "stereo"
                    )
                })
                .map(|o| o.value.clone())
                .unwrap_or_else(|| "0".to_string());
            params.insert("atmos".to_string(), stereo_opt);
        } else {
            params.remove("atmos");
        }
    }

    params
}
