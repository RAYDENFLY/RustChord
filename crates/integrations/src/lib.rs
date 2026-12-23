pub mod discord;
pub mod lastfm;
pub mod listen_together;
pub mod listenbrainz;
pub mod media_controls;

pub use discord::{
    ActivityDiffKind, DEFAULT_DISCORD_APP_ID, DiscordActivity, DiscordDiagnosticsSnapshot,
    DiscordPresenceConfig, DiscordPresenceManager, DiscordRateLimiter, DiscordRpcClient,
    DiscordStatus, DiscordStatusDisplay, classify_activity_diff, normalize_discord_cover_url,
};
pub use lastfm::{LastFmClient, LastFmConfig, compute_api_sig};
pub use listen_together::{
    ListenTogetherSession, ListenTogetherState, validate_listen_together_url,
};
pub use listenbrainz::{ListenBrainzClient, ListenBrainzConfig};
pub use media_controls::MediaControlsBridge;
