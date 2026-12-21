use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use url::Url;

/// YouTube `/player` client profiles matching upstream `resolver.ts` and `InnerTubeXResolver.kt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlayerClientKind {
    VisionOs,
    WebRemix,
    Web,
    MWeb,
}

impl PlayerClientKind {
    pub fn client_name(self) -> &'static str {
        match self {
            Self::VisionOs => "VISIONOS",
            Self::WebRemix => "WEB_REMIX",
            Self::Web => "WEB",
            Self::MWeb => "MWEB",
        }
    }

    pub fn client_id(self) -> &'static str {
        match self {
            Self::VisionOs => "101",
            Self::WebRemix => "67",
            Self::Web => "1",
            Self::MWeb => "2",
        }
    }

    pub fn client_version(self) -> &'static str {
        match self {
            Self::VisionOs => "0.1",
            Self::WebRemix => "1.20260707.12.00",
            Self::Web => "2.20260708.00.00",
            Self::MWeb => "2.20260708.00.00",
        }
    }

    pub fn uses_web_po(self) -> bool {
        matches!(self, Self::WebRemix | Self::Web | Self::MWeb)
    }

    pub fn is_browser_shaped(self) -> bool {
        matches!(self, Self::WebRemix | Self::Web | Self::MWeb)
    }

    pub fn media_user_agent(self) -> &'static str {
        match self {
            Self::VisionOs => {
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15"
            }
            Self::WebRemix | Self::Web | Self::MWeb => {
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36"
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlayabilityStatus {
    pub status: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdaptiveFormat {
    pub itag: u32,
    pub url: Option<String>,
    pub signature_cipher: Option<String>,
    pub cipher: Option<String>,
    pub mime_type: Option<String>,
    pub bitrate: Option<u64>,
    pub average_bitrate: Option<u64>,
    pub audio_sample_rate: Option<String>,
    pub audio_channels: Option<u8>,
    pub content_length: Option<String>,
    pub approx_duration_ms: Option<String>,
    pub audio_quality: Option<String>,
    pub loudness_db: Option<f32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

impl AdaptiveFormat {
    pub fn is_audio_only(&self) -> bool {
        let is_audio_mime = self
            .mime_type
            .as_deref()
            .is_some_and(|m| m.trim().to_ascii_lowercase().starts_with("audio/"));
        is_audio_mime && self.width.is_none() && self.height.is_none()
    }

    pub fn raw_cipher(&self) -> Option<&str> {
        self.signature_cipher
            .as_deref()
            .or(self.cipher.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StreamingData {
    pub expires_in_seconds: Option<String>,
    #[serde(default)]
    pub adaptive_formats: Vec<AdaptiveFormat>,
    pub server_abr_streaming_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AudioConfig {
    pub loudness_db: Option<f32>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlayerConfig {
    pub audio_config: Option<AudioConfig>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct VideoDetails {
    pub video_id: Option<String>,
    pub length_seconds: Option<String>,
    pub is_live_content: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlayerResponse {
    pub playability_status: Option<PlayabilityStatus>,
    pub streaming_data: Option<StreamingData>,
    pub player_config: Option<PlayerConfig>,
    pub video_details: Option<VideoDetails>,
}

/// Extracts stream expiration TTL from URL `expire=<unix_secs>` or `expiresInSeconds`.
pub fn compute_expiry_ttl(url: Option<&str>, expires_in_seconds: Option<&str>) -> Option<Duration> {
    if let Some(raw_url) = url
        && let Ok(parsed) = Url::parse(raw_url)
        && let Some((_, exp_val)) = parsed.query_pairs().find(|(k, _)| k == "expire")
        && let Ok(exp_secs) = exp_val.parse::<u64>()
    {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        return Some(Duration::from_secs(exp_secs.saturating_sub(now_secs)));
    }
    expires_in_seconds
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}
