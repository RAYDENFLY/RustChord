pub mod motion;

use bitchord_settings::SidePanelKind;

slint::include_modules!();

/// Clean interfaces (ports) for future Phase 2–6 workspace crates.
pub mod ports {
    /// Commands emitted by the UI toward the future `playback` / `audio-engine` crates.
    #[derive(Debug, Clone, PartialEq)]
    pub enum PlaybackCommand {
        TogglePlayPause,
        NextTrack,
        PreviousTrack,
        SeekNormalized(f32),
        SetVolume(f32),
        SetMuted(bool),
        ToggleShuffle,
        CycleRepeat,
    }

    /// Snapshot of playback state rendered by the Now Playing bar.
    #[derive(Debug, Clone, PartialEq)]
    pub struct PlaybackSnapshot {
        pub title: String,
        pub subtitle: String,
        pub status_label: String,
        pub is_playing: bool,
        pub progress: f32,
        pub elapsed_seconds: u32,
        pub duration_seconds: u32,
        pub engine_connected: bool,
    }

    impl Default for PlaybackSnapshot {
        fn default() -> Self {
            Self {
                title: "Not Playing".to_string(),
                subtitle: "Audio engine connects in Phase 3".to_string(),
                status_label: "Idle (Phase 3 audio engine pending)".to_string(),
                is_playing: false,
                progress: 0.0,
                elapsed_seconds: 0,
                duration_seconds: 0,
                engine_connected: false,
            }
        }
    }

    /// Trait implemented by `playback` in Phase 3.
    pub trait PlaybackGateway: Send + Sync {
        fn dispatch(&self, command: PlaybackCommand);
        fn snapshot(&self) -> PlaybackSnapshot;
    }

    /// Trait implemented by `library` / `storage` in Phase 2.
    pub trait LibraryGateway: Send + Sync {
        fn track_count(&self) -> usize;
    }

    /// Trait implemented by `streaming` in Phase 5.
    pub trait StreamingGateway: Send + Sync {
        fn is_online_ready(&self) -> bool;
    }

    /// Trait implemented by `integrations` in Phase 6.
    pub trait IntegrationGateway: Send + Sync {
        fn active_integrations(&self) -> Vec<&'static str>;
    }
}

/// Primary sidebar navigation routes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavRoute {
    ListenNow,
    Browse,
    New,
    Search,
    Liked,
    RecentlyAdded,
    Artists,
    Albums,
    Songs,
    Local,
    Playlists,
    Equalizer,
    Settings,
    Artist,
    Collection,
}

impl NavRoute {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ListenNow => "listen-now",
            Self::Browse => "browse",
            Self::New => "new",
            Self::Search => "search",
            Self::Liked => "liked",
            Self::RecentlyAdded => "recently-added",
            Self::Artists => "artists",
            Self::Albums => "albums",
            Self::Songs => "songs",
            Self::Local => "local",
            Self::Playlists => "playlists",
            Self::Equalizer => "equalizer",
            Self::Settings => "settings",
            Self::Artist => "artist",
            Self::Collection => "collection",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::ListenNow => "Listen Now",
            Self::Browse => "Jelajah",
            Self::New => "Baru",
            Self::Search => "Pencarian",
            Self::Liked => "Lagu Disukai",
            Self::RecentlyAdded => "Riwayat",
            Self::Artists => "Artists",
            Self::Albums => "Albums",
            Self::Songs => "Unduhan",
            Self::Local => "Musik Lokal",
            Self::Playlists => "Playlist",
            Self::Equalizer => "Equalizer",
            Self::Settings => "Settings",
            Self::Artist => "Artis",
            Self::Collection => "Koleksi",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        match id {
            "listen-now" => Some(Self::ListenNow),
            "browse" => Some(Self::Browse),
            "new" => Some(Self::New),
            "search" => Some(Self::Search),
            "liked" => Some(Self::Liked),
            "recently-added" => Some(Self::RecentlyAdded),
            "artists" => Some(Self::Artists),
            "albums" => Some(Self::Albums),
            "songs" => Some(Self::Songs),
            "local" => Some(Self::Local),
            "playlists" => Some(Self::Playlists),
            "equalizer" => Some(Self::Equalizer),
            "settings" => Some(Self::Settings),
            "artist" => Some(Self::Artist),
            "collection" => Some(Self::Collection),
            _ => None,
        }
    }
}

pub fn side_panel_to_str(panel: SidePanelKind) -> &'static str {
    match panel {
        SidePanelKind::None => "none",
        SidePanelKind::Queue => "queue",
        SidePanelKind::Lyrics => "lyrics",
        SidePanelKind::TrackInfo => "track-info",
        SidePanelKind::AudioOutput => "audio-output",
    }
}

pub fn parse_side_panel(id: &str) -> SidePanelKind {
    match id {
        "queue" => SidePanelKind::Queue,
        "lyrics" => SidePanelKind::Lyrics,
        "track-info" | "info" => SidePanelKind::TrackInfo,
        "audio-output" | "audio" => SidePanelKind::AudioOutput,
        _ => SidePanelKind::None,
    }
}

/// Browser-like back/forward navigation stack for desktop views.
#[derive(Debug, Clone)]
pub struct NavigationHistory {
    entries: Vec<NavRoute>,
    cursor: usize,
}

impl Default for NavigationHistory {
    fn default() -> Self {
        Self::new(NavRoute::ListenNow)
    }
}

impl NavigationHistory {
    pub fn new(initial: NavRoute) -> Self {
        Self {
            entries: vec![initial],
            cursor: 0,
        }
    }

    pub fn current(&self) -> NavRoute {
        self.entries[self.cursor]
    }

    pub fn can_go_back(&self) -> bool {
        self.cursor > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.cursor + 1 < self.entries.len()
    }

    /// Pushes a new route, truncating any forward history. Ignores duplicate current route.
    pub fn push(&mut self, route: NavRoute) -> bool {
        if self.current() == route {
            return false;
        }
        self.entries.truncate(self.cursor + 1);
        self.entries.push(route);
        self.cursor = self.entries.len() - 1;
        true
    }

    pub fn go_back(&mut self) -> Option<NavRoute> {
        if !self.can_go_back() {
            return None;
        }
        self.cursor -= 1;
        Some(self.current())
    }

    pub fn go_forward(&mut self) -> Option<NavRoute> {
        if !self.can_go_forward() {
            return None;
        }
        self.cursor += 1;
        Some(self.current())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_history_back_forward_and_truncate() {
        let mut history = NavigationHistory::new(NavRoute::ListenNow);
        assert!(!history.can_go_back());
        assert!(!history.can_go_forward());

        assert!(history.push(NavRoute::Albums));
        assert!(history.push(NavRoute::Songs));
        assert!(!history.push(NavRoute::Songs)); // duplicate ignored
        assert_eq!(history.current(), NavRoute::Songs);
        assert!(history.can_go_back());
        assert!(!history.can_go_forward());

        assert_eq!(history.go_back(), Some(NavRoute::Albums));
        assert!(history.can_go_forward());
        assert_eq!(history.go_back(), Some(NavRoute::ListenNow));
        assert!(!history.can_go_back());
        assert_eq!(history.go_back(), None);

        assert_eq!(history.go_forward(), Some(NavRoute::Albums));
        // Pushing from middle truncates forward stack
        assert!(history.push(NavRoute::Playlists));
        assert!(!history.can_go_forward());
        assert_eq!(history.current(), NavRoute::Playlists);
    }

    #[test]
    fn route_round_trip() {
        for route in [
            NavRoute::ListenNow,
            NavRoute::Browse,
            NavRoute::RecentlyAdded,
            NavRoute::Artists,
            NavRoute::Albums,
            NavRoute::Songs,
            NavRoute::Playlists,
            NavRoute::Settings,
        ] {
            assert_eq!(NavRoute::parse(route.as_str()), Some(route));
        }
        assert_eq!(NavRoute::parse("unknown"), None);
    }
}
