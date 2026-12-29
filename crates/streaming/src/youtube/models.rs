use serde::Serialize;

use crate::source::{SourceKind, SourceTrack};

pub const MUSIC_BASE_URL: &str = "https://music.youtube.com/youtubei/v1";
pub const WEB_REMIX_CLIENT_ID: &str = "67";
pub const WEB_REMIX_CLIENT_NAME: &str = "WEB_REMIX";
pub const WEB_REMIX_FALLBACK_VERSION: &str = "1.20251201.01.00";
pub const WEB_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36";

/// Search filter params matching `SearchFilter` in `Models.kt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchFilter {
    Songs,
    Videos,
    Albums,
    Artists,
    Playlists,
}

impl SearchFilter {
    pub fn params(self) -> &'static str {
        match self {
            Self::Songs => "EgWKAQIIAWoKEAkQBRAKEAMQBA%3D%3D",
            Self::Videos => "EgWKAQIQAWoKEAkQChAFEAMQBA%3D%3D",
            Self::Albums => "EgWKAQIYAWoKEAkQChAFEAMQBA%3D%3D",
            Self::Artists => "EgWKAQIgAWoKEAkQChAFEAMQBA%3D%3D",
            Self::Playlists => "EgWKAQIoAWoKEAkQChAFEAMQBA%3D%3D",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InnertubeContext<'a> {
    pub client: InnertubeClientContext<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<InnertubeUserContext<'a>>,
    pub request: InnertubeRequestContext,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InnertubeClientContext<'a> {
    pub client_name: &'a str,
    pub client_version: &'a str,
    pub hl: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gl: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visitor_data: Option<&'a str>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InnertubeUserContext<'a> {
    pub locked_safety_mode: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_behalf_of_user: Option<&'a str>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InnertubeRequestContext {
    pub use_ssl: bool,
}

/// Classification of a YouTube Music playable item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InnertubeTrackType {
    Song,
    Video,
    Episode,
}

/// Parsed track from YouTube Music search, browse, playlist, or artist shelves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InnertubeTrack {
    pub video_id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub duration_secs: Option<u32>,
    pub thumbnail_url: Option<String>,
    pub explicit: bool,
    pub track_type: InnertubeTrackType,
    pub set_video_id: Option<String>,
    pub artist_id: Option<String>,
}

impl InnertubeTrack {
    pub fn into_source_track(self) -> SourceTrack {
        let format_hint = match self.track_type {
            InnertubeTrackType::Song => Some("yt-song".to_string()),
            InnertubeTrackType::Video => Some("yt-video".to_string()),
            InnertubeTrackType::Episode => Some("yt-episode".to_string()),
        };
        SourceTrack {
            source_id: "youtube-music".to_string(),
            source_kind: SourceKind::YouTubeMusic,
            track_id: self.video_id.clone(),
            track_key: format!("yt:{}", self.video_id),
            title: self.title,
            artist: self.artists.join(", "),
            album: self.album.unwrap_or_default(),
            duration_secs: self.duration_secs,
            artwork_url: self.thumbnail_url,
            format_hint,
            quality_hint: None,
            provider: Some("YouTube Music".to_string()),
            is_atmos: false,
            is_hi_res: false,
            fallback_stream_url: None,
            artist_id: self.artist_id,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowseItemKind {
    Album,
    Artist,
    Playlist,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InnertubeBrowseItem {
    pub browse_id: String,
    pub kind: BrowseItemKind,
    pub title: String,
    pub subtitle: String,
    pub thumbnail_url: Option<String>,
    pub explicit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InnertubeAlbum {
    pub browse_id: String,
    pub playlist_id: Option<String>,
    pub title: String,
    pub artist: String,
    pub year: Option<String>,
    pub thumbnail_url: Option<String>,
    pub tracks: Vec<InnertubeTrack>,
    pub continuation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InnertubeArtist {
    pub browse_id: String,
    pub name: String,
    pub thumbnail_url: Option<String>,
    pub subscriber_count: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InnertubeHomeShelf {
    pub title: String,
    pub strapline: Option<String>,
    pub tracks: Vec<InnertubeTrack>,
    pub items: Vec<InnertubeBrowseItem>,
    pub more_browse_id: Option<String>,
    pub more_params: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InnertubeHomePage {
    pub shelves: Vec<InnertubeHomeShelf>,
    pub continuation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InnertubeSearchPage {
    pub tracks: Vec<InnertubeTrack>,
    pub items: Vec<InnertubeBrowseItem>,
    pub continuation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InnertubeSearchSuggestions {
    pub queries: Vec<String>,
    pub tracks: Vec<InnertubeTrack>,
    pub items: Vec<InnertubeBrowseItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InnertubePlaylistPage {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub thumbnail_url: Option<String>,
    pub playlist_id: Option<String>,
    pub tracks: Vec<InnertubeTrack>,
    pub continuation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InnertubeArtistPage {
    pub artist: Option<InnertubeArtist>,
    pub top_songs: Vec<InnertubeTrack>,
    pub all_songs: Vec<InnertubeTrack>,
    pub songs_browse_id: Option<String>,
    pub songs_params: Option<String>,
    pub shelves: Vec<InnertubeHomeShelf>,
}
