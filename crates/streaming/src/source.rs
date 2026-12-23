use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

/// Unique identifier for a configured music source instance (e.g. an addon config ID or `"youtube-music"`).
pub type SourceId = String;

/// Classification of a music source provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SourceKind {
    Addon,
    Local,
    YouTubeMusic,
}

impl SourceKind {
    /// Default priority rank matching upstream BitChord (`ADDON` = 0 ahead of `YOUTUBE` = 3).
    pub fn default_rank(self) -> u8 {
        match self {
            Self::Addon => 0,
            Self::Local => 1,
            Self::YouTubeMusic => 3,
        }
    }
}

/// Normalized audio codec identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AudioCodec {
    Flac,
    Alac,
    Wav,
    Aiff,
    Mp3,
    Aac,
    HeAac,
    M4a,
    Mp4,
    Ogg,
    Opus,
    Vorbis,
    Webm,
    Eac3Joc,
    Ac4,
    #[default]
    Unknown,
}

impl AudioCodec {
    pub fn from_token(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "flac" | "x-flac" => Some(Self::Flac),
            "alac" => Some(Self::Alac),
            "wav" | "x-wav" | "wave" => Some(Self::Wav),
            "aiff" | "x-aiff" => Some(Self::Aiff),
            "mp3" | "mpeg" => Some(Self::Mp3),
            "aac" => Some(Self::Aac),
            "he-aac" | "heaac" => Some(Self::HeAac),
            "m4a" | "x-m4a" => Some(Self::M4a),
            "mp4" => Some(Self::Mp4),
            "ogg" => Some(Self::Ogg),
            "opus" => Some(Self::Opus),
            "vorbis" => Some(Self::Vorbis),
            "webm" => Some(Self::Webm),
            "eac3-joc" | "ec3-joc" | "eac3_joc" => Some(Self::Eac3Joc),
            "ac4" => Some(Self::Ac4),
            _ => None,
        }
    }

    pub fn is_lossless(self) -> bool {
        matches!(self, Self::Flac | Self::Alac | Self::Wav | Self::Aiff)
    }

    pub fn is_atmos(self) -> bool {
        matches!(self, Self::Eac3Joc | Self::Ac4)
    }
}

/// Streaming manifest format when a stream is not a single progressive file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ManifestKind {
    Hls,
    Dash,
}

/// Target location passed to the unified playback engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamTarget {
    HttpUrl(String),
    Manifest { url: String, kind: ManifestKind },
    LocalPath(PathBuf),
}

/// Requested quality tier for stream resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QualityTier {
    #[default]
    Lossless,
    High,
    Low,
}

impl QualityTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lossless => "LOSSLESS",
            Self::High => "HIGH",
            Self::Low => "LOW",
        }
    }
}

/// Parameters controlling how a source resolves a playable stream.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StreamRequest {
    pub quality_tier: QualityTier,
    pub stereo_only: bool,
    pub allow_atmos: bool,
    pub target_title: Option<String>,
    pub target_artist: Option<String>,
}

/// Normalized audio stream metadata returned by any `MusicSource`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AudioStreamMeta {
    pub mime_type: Option<String>,
    pub codec: AudioCodec,
    pub bitrate_kbps: Option<u32>,
    pub sample_rate_hz: Option<u32>,
    pub bit_depth: Option<u8>,
    pub channels: Option<u8>,
    pub duration_secs: Option<f64>,
    pub content_length: Option<u64>,
    pub seekable: bool,
    pub loudness_db: Option<f32>,
    pub is_atmos: bool,
    pub is_hi_res: bool,
    pub quality_label: Option<String>,
}

impl AudioStreamMeta {
    pub fn is_lossless(&self) -> bool {
        self.codec.is_lossless()
    }

    /// Quality ranking score used to compare candidate streams (`is_better`).
    pub fn quality_score(&self) -> u64 {
        let tier_score: u64 = if self.is_hi_res {
            400_000
        } else if self.is_lossless() {
            300_000
        } else if self.is_atmos {
            250_000
        } else {
            100_000
        };
        let depth = u64::from(self.bit_depth.unwrap_or(16)) * 1_000;
        let rate = u64::from(self.sample_rate_hz.unwrap_or(44_100)) / 100;
        let kbps = u64::from(self.bitrate_kbps.unwrap_or(0));
        tier_score + depth + rate + kbps
    }

    /// Returns `true` if `self` is strictly higher quality than `other`.
    pub fn is_better_than(&self, other: &Self) -> bool {
        self.quality_score() > other.quality_score()
    }
}

/// A resolved, playback-ready stream from any source.
#[derive(Debug, Clone)]
pub struct ResolvedStream {
    pub source_id: SourceId,
    pub source_kind: SourceKind,
    pub track_key: String,
    pub target: StreamTarget,
    pub headers: BTreeMap<String, String>,
    pub metadata: AudioStreamMeta,
    pub resolved_at: Instant,
    pub ttl: Duration,
}

impl ResolvedStream {
    pub fn is_expired(&self) -> bool {
        self.resolved_at.elapsed() >= self.ttl
    }
}

/// Normalized track metadata returned by `MusicSource::search` and `track_details`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceTrack {
    pub source_id: SourceId,
    pub source_kind: SourceKind,
    pub track_id: String,
    pub track_key: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: Option<u32>,
    pub artwork_url: Option<String>,
    pub format_hint: Option<String>,
    pub quality_hint: Option<String>,
    pub provider: Option<String>,
    pub is_atmos: bool,
    pub is_hi_res: bool,
    pub fallback_stream_url: Option<String>,
    #[serde(default)]
    pub artist_id: Option<String>,
}

/// Health status reported by a `MusicSource` for UI indicators and fault isolation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceHealth {
    Healthy,
    RateLimited { retry_after: Option<Duration> },
    AuthRequired,
    Unavailable { reason: String },
}

/// Source-agnostic error type.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SourceError {
    #[error("track or resource not found")]
    NotFound,
    #[error("rate limited by source")]
    RateLimited { retry_after: Option<Duration> },
    #[error("authentication required")]
    AuthRequired,
    #[error("authentication rejected: {0}")]
    AuthRejected(String),
    #[error("source unavailable: {0}")]
    Unavailable(String),
    #[error("malformed response: {0}")]
    MalformedResponse(String),
    #[error("stream is encrypted and cannot be played")]
    EncryptedStream,
    #[error("unsupported codec or format: {0}")]
    UnsupportedCodec(String),
    #[error("malformed stream URL: {0}")]
    MalformedUrl(String),
    #[error("request cancelled")]
    Cancelled,
    #[error("proxy error: {0}")]
    ProxyFailure(String),
    #[error("network error: {0}")]
    Network(String),
}

/// Unified interface implemented by External Addons, YouTube Music, and Local Library sources.
#[async_trait]
pub trait MusicSource: Send + Sync {
    fn id(&self) -> &str;
    fn display_name(&self) -> &str;
    fn kind(&self) -> SourceKind;
    fn health(&self) -> SourceHealth;

    async fn search(
        &self,
        query: &str,
        request: &StreamRequest,
        cancel: CancellationToken,
    ) -> Result<Vec<SourceTrack>, SourceError>;

    async fn track_details(
        &self,
        track_id: &str,
        cancel: CancellationToken,
    ) -> Result<SourceTrack, SourceError>;

    async fn resolve_stream(
        &self,
        track: &SourceTrack,
        request: &StreamRequest,
        cancel: CancellationToken,
    ) -> Result<ResolvedStream, SourceError>;
}
