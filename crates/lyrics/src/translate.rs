use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::LyricsDiskCache;

const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const DEFAULT_COOLDOWN_SECS: u64 = 20;
const MAX_CHUNK_CHARS: usize = 3400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslationLanguage {
    pub code: &'static str,
    pub label: &'static str,
}

pub const SUPPORTED_TRANSLATION_LANGUAGES: &[TranslationLanguage] = &[
    TranslationLanguage {
        code: "id",
        label: "Indonesia",
    },
    TranslationLanguage {
        code: "en",
        label: "English",
    },
    TranslationLanguage {
        code: "ja",
        label: "Jepang (日本語)",
    },
    TranslationLanguage {
        code: "ko",
        label: "Korea (한국어)",
    },
    TranslationLanguage {
        code: "zh-CN",
        label: "Mandarin (中文)",
    },
    TranslationLanguage {
        code: "es",
        label: "Spanyol (Español)",
    },
    TranslationLanguage {
        code: "fr",
        label: "Prancis (Français)",
    },
    TranslationLanguage {
        code: "de",
        label: "Jerman (Deutsch)",
    },
    TranslationLanguage {
        code: "ar",
        label: "Arab (العربية)",
    },
    TranslationLanguage {
        code: "pt",
        label: "Portugis (Português)",
    },
    TranslationLanguage {
        code: "ru",
        label: "Rusia (Русский)",
    },
    TranslationLanguage {
        code: "th",
        label: "Thailand (ไทย)",
    },
    TranslationLanguage {
        code: "vi",
        label: "Vietnam (Tiếng Việt)",
    },
];

pub fn language_label_for_code(code: &str) -> &'static str {
    let trimmed = code.trim();
    SUPPORTED_TRANSLATION_LANGUAGES
        .iter()
        .find(|l| l.code.eq_ignore_ascii_case(trimmed))
        .map(|l| l.label)
        .unwrap_or("Indonesia")
}

pub fn normalize_language_code(code: &str) -> String {
    let trimmed = code.trim();
    SUPPORTED_TRANSLATION_LANGUAGES
        .iter()
        .find(|l| l.code.eq_ignore_ascii_case(trimmed))
        .map(|l| l.code.to_string())
        .unwrap_or_else(|| {
            if trimmed.is_empty() {
                "id".to_string()
            } else {
                trimmed.to_string()
            }
        })
}

pub fn next_language_code(current: &str) -> &'static str {
    let idx = SUPPORTED_TRANSLATION_LANGUAGES
        .iter()
        .position(|l| l.code.eq_ignore_ascii_case(current.trim()))
        .unwrap_or(0);
    let next = (idx + 1) % SUPPORTED_TRANSLATION_LANGUAGES.len();
    SUPPORTED_TRANSLATION_LANGUAGES[next].code
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedTranslationFile {
    target_lang: String,
    detected_source_lang: Option<String>,
    lines: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct TranslationResult {
    pub target_lang: String,
    pub detected_source_lang: Option<String>,
    pub lines: Vec<String>,
    pub from_cache: bool,
}

#[derive(Debug, Clone)]
enum ProviderEndpoint {
    GoogleGtxPost {
        url: String,
        client_param: &'static str,
    },
    LingvaGet {
        base_url: String,
    },
}

#[derive(Debug, Clone)]
pub struct LyricsTranslator {
    client: reqwest::Client,
    cache_dir: PathBuf,
    endpoints: Vec<ProviderEndpoint>,
    cooldown_until: Arc<Mutex<Option<Instant>>>,
}

impl Default for LyricsTranslator {
    fn default() -> Self {
        Self::new(LyricsDiskCache::default_dir())
    }
}

impl LyricsTranslator {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self::with_providers(
            cache_dir,
            vec![
                ProviderEndpoint::GoogleGtxPost {
                    url: "https://translate.googleapis.com/translate_a/single".to_string(),
                    client_param: "gtx",
                },
                ProviderEndpoint::GoogleGtxPost {
                    url: "https://clients5.google.com/translate_a/single".to_string(),
                    client_param: "dict-chrome-ex",
                },
                ProviderEndpoint::LingvaGet {
                    base_url: "https://lingva.ml".to_string(),
                },
                ProviderEndpoint::LingvaGet {
                    base_url: "https://translate.fedilab.app".to_string(),
                },
            ],
        )
    }

    /// Creates a translator pointed at a single custom endpoint (used in tests).
    pub fn with_endpoint(cache_dir: PathBuf, endpoint_base: String) -> Self {
        Self::with_providers(
            cache_dir,
            vec![ProviderEndpoint::GoogleGtxPost {
                url: endpoint_base,
                client_param: "gtx",
            }],
        )
    }

    /// Creates a translator with a custom fallback chain (e.g. primary + fallback endpoints for tests).
    pub fn with_endpoint_chain(cache_dir: PathBuf, endpoint_urls: Vec<String>) -> Self {
        let eps = endpoint_urls
            .into_iter()
            .map(|url| ProviderEndpoint::GoogleGtxPost {
                url,
                client_param: "gtx",
            })
            .collect();
        Self::with_providers(cache_dir, eps)
    }

    fn with_providers(cache_dir: PathBuf, endpoints: Vec<ProviderEndpoint>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(12))
            .user_agent(BROWSER_USER_AGENT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            cache_dir,
            endpoints,
            cooldown_until: Arc::new(Mutex::new(None)),
        }
    }

    fn cache_path(&self, lines: &[String], target_lang: &str) -> PathBuf {
        let mut hasher = Sha256::new();
        hasher.update(target_lang.to_ascii_lowercase().as_bytes());
        hasher.update(b"|");
        for line in lines {
            hasher.update(line.as_bytes());
            hasher.update(b"\n");
        }
        let hex: String = hasher
            .finalize()
            .iter()
            .take(16)
            .map(|b| format!("{b:02x}"))
            .collect();
        let clean_lang: String = target_lang
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        self.cache_dir.join(format!("tr_{clean_lang}_{hex}.json"))
    }

    /// Parse the Google `translate_a/single` JSON response (`dt=t` array or `dict-chrome-ex` object).
    pub fn parse_gtx_response(val: &serde_json::Value) -> (Option<String>, String) {
        if let Some(sentences) = val.get("sentences").and_then(|v| v.as_array()) {
            let detected = val.get("src").and_then(|v| v.as_str()).map(str::to_string);
            let mut combined = String::new();
            for seg in sentences {
                if let Some(piece) = seg.get("trans").and_then(|v| v.as_str()) {
                    combined.push_str(piece);
                }
            }
            return (detected, combined);
        }
        let detected = val.get(2).and_then(|v| v.as_str()).map(str::to_string);
        let mut combined = String::new();
        if let Some(arr) = val.get(0).and_then(|v| v.as_array()) {
            for seg in arr {
                if let Some(piece) = seg.get(0).and_then(|v| v.as_str()) {
                    combined.push_str(piece);
                }
            }
        }
        (detected, combined)
    }

    fn is_non_translatable(line: &str) -> bool {
        let t = line.trim();
        t.is_empty() || t == "..." || t == "• • •" || t == "♪"
    }

    fn map_translated_block_to_chunk(chunk_len: usize, translated_block: &str) -> Vec<String> {
        let split_lines: Vec<String> = translated_block
            .lines()
            .map(|l| l.trim().to_string())
            .collect();
        if split_lines.len() == chunk_len {
            return split_lines;
        }
        let non_empty: Vec<String> = split_lines.into_iter().filter(|l| !l.is_empty()).collect();
        if non_empty.len() == chunk_len {
            return non_empty;
        }
        if non_empty.is_empty() || chunk_len == 0 {
            return vec![String::new(); chunk_len];
        }
        let mut out = vec![String::new(); chunk_len];
        if non_empty.len() > chunk_len {
            // Merge extra split lines cleanly without issuing any extra HTTP calls.
            let n = non_empty.len();
            for (k, seg) in non_empty.into_iter().enumerate() {
                let target_idx = (k * chunk_len) / n;
                if !out[target_idx].is_empty() {
                    out[target_idx].push(' ');
                }
                out[target_idx].push_str(&seg);
            }
        } else {
            // Fewer lines returned than expected: assign available lines proportionally without hammering API.
            for (k, seg) in non_empty.into_iter().enumerate() {
                out[k.min(chunk_len - 1)] = seg;
            }
        }
        out
    }

    fn check_cooldown(&self) -> Result<(), String> {
        if let Ok(mut guard) = self.cooldown_until.lock()
            && let Some(until) = *guard
        {
            if Instant::now() < until {
                let rem = until
                    .saturating_duration_since(Instant::now())
                    .as_secs()
                    .max(1);
                return Err(format!(
                    "Layanan terjemahan HTTP 429 Too Many Requests (cooldown aktif {rem}d)"
                ));
            }
            *guard = None;
        }
        Ok(())
    }

    fn activate_cooldown(&self, secs: u64) {
        if let Ok(mut guard) = self.cooldown_until.lock() {
            *guard = Some(Instant::now() + Duration::from_secs(secs.clamp(5, 60)));
        }
    }

    /// Translate lyric lines cleanly while preserving 1-to-1 line alignment and caching to disk.
    pub async fn translate_lines(
        &self,
        lines: &[String],
        target_lang: &str,
    ) -> Result<TranslationResult, String> {
        let lang = normalize_language_code(target_lang);
        if lines.is_empty() {
            return Ok(TranslationResult {
                target_lang: lang,
                detected_source_lang: None,
                lines: Vec::new(),
                from_cache: true,
            });
        }

        let cache_file = self.cache_path(lines, &lang);
        if let Ok(bytes) = std::fs::read(&cache_file)
            && let Ok(cached) = serde_json::from_slice::<CachedTranslationFile>(&bytes)
            && cached.lines.len() == lines.len()
        {
            return Ok(TranslationResult {
                target_lang: cached.target_lang,
                detected_source_lang: cached.detected_source_lang,
                lines: cached.lines,
                from_cache: true,
            });
        }

        self.check_cooldown()?;

        let mut out = vec![String::new(); lines.len()];
        let translatable: Vec<(usize, &str)> = lines
            .iter()
            .enumerate()
            .filter(|(_, s)| !Self::is_non_translatable(s))
            .map(|(i, s)| (i, s.trim()))
            .collect();

        if translatable.is_empty() {
            return Ok(TranslationResult {
                target_lang: lang,
                detected_source_lang: None,
                lines: out,
                from_cache: false,
            });
        }

        // Send large chunks (up to 3400 chars) via POST form to minimize HTTP request count.
        let mut detected_source: Option<String> = None;
        let mut start = 0usize;
        while start < translatable.len() {
            let mut char_sum = 0usize;
            let mut end = start;
            while end < translatable.len() {
                let len = translatable[end].1.len() + 1;
                if end > start && char_sum + len > MAX_CHUNK_CHARS {
                    break;
                }
                char_sum += len;
                end += 1;
            }
            let chunk = &translatable[start..end];
            let joined = chunk.iter().map(|(_, s)| *s).collect::<Vec<_>>().join("\n");

            let (det, translated_block) = self.request_with_fallback(&joined, &lang).await?;
            if detected_source.is_none() {
                detected_source = det;
            }

            let mapped = Self::map_translated_block_to_chunk(chunk.len(), &translated_block);
            for ((orig_idx, _), tr) in chunk.iter().zip(mapped) {
                out[*orig_idx] = tr;
            }
            start = end;
        }

        if let Some(parent) = cache_file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let cached = CachedTranslationFile {
            target_lang: lang.clone(),
            detected_source_lang: detected_source.clone(),
            lines: out.clone(),
        };
        if let Ok(json) = serde_json::to_vec(&cached) {
            let _ = std::fs::write(&cache_file, json);
        }

        Ok(TranslationResult {
            target_lang: lang,
            detected_source_lang: detected_source,
            lines: out,
            from_cache: false,
        })
    }

    async fn request_with_fallback(
        &self,
        text: &str,
        target_lang: &str,
    ) -> Result<(Option<String>, String), String> {
        let mut last_err = String::from("Tidak ada endpoint terjemahan yang tersedia");
        let mut saw_429 = false;
        let backoffs_ms = [400_u64, 1100_u64];

        for ep in &self.endpoints {
            let max_attempts = backoffs_ms.len();
            for (attempt, &backoff_ms) in backoffs_ms.iter().enumerate() {
                match self.send_single_endpoint(ep, text, target_lang).await {
                    Ok(res) => return Ok(res),
                    Err((is_429, transient, retry_after_secs, msg)) => {
                        if is_429 {
                            saw_429 = true;
                        }
                        last_err = msg;
                        // If a long Retry-After is requested on this endpoint, skip straight to fallback.
                        if retry_after_secs.is_some_and(|s| s > 3) {
                            break;
                        }
                        if transient && attempt + 1 < max_attempts {
                            let delay = retry_after_secs
                                .map(|s| Duration::from_secs(s.min(3)))
                                .unwrap_or_else(|| Duration::from_millis(backoff_ms));
                            tokio::time::sleep(delay).await;
                            continue;
                        }
                        break;
                    }
                }
            }
        }

        if saw_429 {
            self.activate_cooldown(DEFAULT_COOLDOWN_SECS);
        }
        Err(last_err)
    }

    async fn send_single_endpoint(
        &self,
        ep: &ProviderEndpoint,
        text: &str,
        target_lang: &str,
    ) -> Result<(Option<String>, String), (bool, bool, Option<u64>, String)> {
        let resp = match ep {
            ProviderEndpoint::GoogleGtxPost { url, client_param } => {
                self.client
                    .post(url)
                    .query(&[
                        ("client", *client_param),
                        ("sl", "auto"),
                        ("tl", target_lang),
                        ("dt", "t"),
                    ])
                    .form(&[("q", text)])
                    .send()
                    .await
            }
            ProviderEndpoint::LingvaGet { base_url } => {
                let encoded_q: String =
                    url::form_urlencoded::byte_serialize(text.as_bytes()).collect();
                let clean_base = base_url.trim_end_matches('/');
                let req_url = format!("{clean_base}/api/v1/auto/{target_lang}/{encoded_q}");
                self.client.get(req_url).send().await
            }
        }
        .map_err(|e| {
            let transient = e.is_timeout() || e.is_connect();
            (
                false,
                transient,
                None,
                format!("Gagal menghubungi layanan terjemahan: {e}"),
            )
        })?;

        let status = resp.status();
        let retry_after_secs = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok());

        if !status.is_success() {
            let is_429 = status == reqwest::StatusCode::TOO_MANY_REQUESTS;
            let transient = is_429 || status.is_server_error();
            return Err((
                is_429,
                transient,
                retry_after_secs,
                format!("Layanan terjemahan HTTP {status}"),
            ));
        }

        let val: serde_json::Value = resp.json().await.map_err(|e| {
            (
                false,
                false,
                None,
                format!("Respons terjemahan tidak valid: {e}"),
            )
        })?;

        match ep {
            ProviderEndpoint::GoogleGtxPost { .. } => Ok(Self::parse_gtx_response(&val)),
            ProviderEndpoint::LingvaGet { .. } => {
                let tr = val
                    .get("translation")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .ok_or_else(|| {
                        (
                            false,
                            false,
                            None,
                            "Respons Lingva tidak memuat field translation".to_string(),
                        )
                    })?;
                let det = val
                    .get("info")
                    .and_then(|i| i.get("detectedSource"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                Ok((det, tr))
            }
        }
    }
}
