pub mod cache;
pub mod lrc;
pub mod normalize;
pub mod provider;
pub mod rate_limit;
pub mod service;

pub use cache::{CachedOutcome, LyricsDiskCache};
pub use lrc::{ParsedLyricLine, ParsedLyrics, parse_lrc, parse_plain_lyrics};
pub use normalize::{duration_matches, normalize_artist, normalize_title, primary_artist};
pub use provider::{
    LocalLrcProvider, LrclibProvider, LyricsError, LyricsOvhProvider, LyricsProvider, LyricsQuery,
    LyricsResult, YoutubeMusicLyricsProvider,
};
pub use rate_limit::HostRateLimiter;
pub use service::{LyricsLookupOutcome, LyricsService};
