use serde_json::Value;

use crate::youtube::models::{
    BrowseItemKind, InnertubeArtist, InnertubeArtistPage, InnertubeBrowseItem, InnertubeHomePage,
    InnertubeHomeShelf, InnertubePlaylistPage, InnertubeSearchPage, InnertubeSearchSuggestions,
    InnertubeTrack, InnertubeTrackType,
};

fn runs_text(val: Option<&Value>) -> String {
    let Some(runs) = val.and_then(|v| v.get("runs")).and_then(Value::as_array) else {
        return val
            .and_then(|v| v.get("simpleText"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
    };
    runs.iter()
        .filter_map(|r| r.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("")
        .trim()
        .to_string()
}

/// Upgrades Google/YouTube thumbnail URLs (`lh3.googleusercontent.com`, `yt3.ggpht.com`,
/// `i.ytimg.com`) to crisp square/HD sizes without distorting non-YouTube URLs.
pub fn upgrade_thumbnail_url(url: &str, size_px: u32) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.contains("lh3.googleusercontent.com") || trimmed.contains("yt3.ggpht.com") {
        if let Some(idx) = trimmed.rfind("=w") {
            return format!("{}=w{size_px}-h{size_px}-l90-rj", &trimmed[..idx]);
        }
        if let Some(idx) = trimmed.rfind("=s") {
            return format!("{}=w{size_px}-h{size_px}-l90-rj", &trimmed[..idx]);
        }
        return trimmed.to_string();
    }
    if trimmed.contains("i.ytimg.com") && size_px >= 640 {
        for pat in [
            "/hqdefault.jpg",
            "/mqdefault.jpg",
            "/sddefault.jpg",
            "/default.jpg",
        ] {
            if trimmed.contains(pat) {
                return trimmed.replacen(pat, "/maxresdefault.jpg", 1);
            }
        }
    }
    trimmed.to_string()
}

/// Upgrades a YouTube Music image URL for wide 16:9 hero banners (`=w1600-h900-p-l90-rj`).
pub fn upgrade_hero_banner_url(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.contains("lh3.googleusercontent.com") || trimmed.contains("yt3.ggpht.com") {
        if let Some(idx) = trimmed.rfind("=w") {
            return format!("{}=w1600-h900-p-l90-rj", &trimmed[..idx]);
        }
        if let Some(idx) = trimmed.rfind("=s") {
            return format!("{}=w1600-h900-p-l90-rj", &trimmed[..idx]);
        }
        return trimmed.to_string();
    }
    upgrade_thumbnail_url(trimmed, 1200)
}

/// Ordered fallback URLs for `i.ytimg.com` (`maxresdefault` -> `sddefault` -> `hqdefault`).
pub fn ytimg_fallback_urls(url: &str) -> Vec<String> {
    if !url.contains("i.ytimg.com") {
        return vec![url.to_string()];
    }
    if url.contains("/maxresdefault.jpg") {
        vec![
            url.to_string(),
            url.replacen("/maxresdefault.jpg", "/sddefault.jpg", 1),
            url.replacen("/maxresdefault.jpg", "/hqdefault.jpg", 1),
        ]
    } else {
        vec![url.to_string()]
    }
}

fn best_thumbnail(val: Option<&Value>) -> Option<String> {
    let arr = val?
        .get("musicThumbnailRenderer")
        .or(val)
        .and_then(|v| v.get("thumbnail"))
        .and_then(|v| v.get("thumbnails"))
        .and_then(Value::as_array)?;
    let best = arr
        .iter()
        .max_by_key(|t| {
            let w = t.get("width").and_then(Value::as_u64).unwrap_or(0);
            let h = t.get("height").and_then(Value::as_u64).unwrap_or(0);
            w * h
        })
        .or_else(|| arr.last())?;
    best.get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|u| upgrade_thumbnail_url(u, 544))
}

/// Recursively checks whether `"MUSIC_EXPLICIT_BADGE"` appears anywhere in `val`.
pub fn has_explicit_badge(val: &Value) -> bool {
    match val {
        Value::String(s) => s == "MUSIC_EXPLICIT_BADGE",
        Value::Array(arr) => arr.iter().any(has_explicit_badge),
        Value::Object(obj) => obj.values().any(has_explicit_badge),
        _ => false,
    }
}

/// Parses `"M:SS"` or `"H:MM:SS"` into integer seconds.
pub fn parse_duration_secs(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    let parts: Vec<&str> = trimmed.split(':').collect();
    match parts.as_slice() {
        [m, s] => {
            let mins: u32 = m.parse().ok()?;
            let secs: u32 = s.parse().ok()?;
            Some(mins.saturating_mul(60).saturating_add(secs))
        }
        [h, m, s] => {
            let hrs: u32 = h.parse().ok()?;
            let mins: u32 = m.parse().ok()?;
            let secs: u32 = s.parse().ok()?;
            Some(
                hrs.saturating_mul(3600)
                    .saturating_add(mins.saturating_mul(60))
                    .saturating_add(secs),
            )
        }
        _ => None,
    }
}

fn is_duration_token(s: &str) -> bool {
    let t = s.trim();
    t.contains(':') && parse_duration_secs(t).is_some()
}

fn browse_kind_from_page_type(page_type: Option<&str>) -> BrowseItemKind {
    match page_type.unwrap_or("") {
        t if t.contains("ALBUM") => BrowseItemKind::Album,
        t if t.contains("ARTIST") => BrowseItemKind::Artist,
        t if t.contains("PLAYLIST") => BrowseItemKind::Playlist,
        _ => BrowseItemKind::Other,
    }
}

/// Extracts continuation token matching `InnertubeParser.continuationToken()`.
pub fn extract_continuation_token(root: &Value) -> Option<String> {
    if let Some(tok) = find_continuation_item_token(root) {
        return Some(tok);
    }
    find_next_continuation_data(root)
}

fn find_continuation_item_token(val: &Value) -> Option<String> {
    match val {
        Value::Object(obj) => {
            if let Some(item) = obj.get("continuationItemRenderer")
                && let Some(ep) = item.get("continuationEndpoint")
            {
                if let Some(tok) = ep
                    .get("continuationCommand")
                    .and_then(|c| c.get("token"))
                    .and_then(Value::as_str)
                {
                    return Some(tok.to_string());
                }
                if let Some(cmds) = ep
                    .get("commandExecutorCommand")
                    .and_then(|c| c.get("commands"))
                    .and_then(Value::as_array)
                {
                    for cmd in cmds {
                        if let Some(tok) = cmd
                            .get("continuationCommand")
                            .and_then(|c| c.get("token"))
                            .and_then(Value::as_str)
                        {
                            return Some(tok.to_string());
                        }
                    }
                }
            }
            obj.values().find_map(find_continuation_item_token)
        }
        Value::Array(arr) => arr.iter().find_map(find_continuation_item_token),
        _ => None,
    }
}

fn find_next_continuation_data(val: &Value) -> Option<String> {
    match val {
        Value::Object(obj) => {
            if let Some(tok) = obj
                .get("nextContinuationData")
                .and_then(|d| d.get("continuation"))
                .and_then(Value::as_str)
            {
                return Some(tok.to_string());
            }
            obj.values().find_map(find_next_continuation_data)
        }
        Value::Array(arr) => arr.iter().find_map(find_next_continuation_data),
        _ => None,
    }
}

fn parse_responsive_list_item(
    renderer: &Value,
    fallback_artist: Option<&str>,
) -> Option<InnertubeTrack> {
    let video_id = renderer
        .get("playlistItemData")
        .and_then(|p| p.get("videoId"))
        .and_then(Value::as_str)
        .or_else(|| {
            renderer
                .get("overlay")
                .and_then(|o| o.get("musicItemThumbnailOverlayRenderer"))
                .and_then(|o| o.get("content"))
                .and_then(|c| c.get("musicPlayButtonRenderer"))
                .and_then(|b| b.get("playNavigationEndpoint"))
                .and_then(|e| e.get("watchEndpoint"))
                .and_then(|w| w.get("videoId"))
                .and_then(Value::as_str)
        })?
        .trim()
        .to_string();

    if video_id.is_empty() {
        return None;
    }

    let flex_cols = renderer.get("flexColumns").and_then(Value::as_array)?;
    let title = runs_text(
        flex_cols
            .first()
            .and_then(|c| c.get("musicResponsiveListItemFlexColumnRenderer"))
            .and_then(|r| r.get("text")),
    );
    if title.is_empty() {
        return None;
    }

    let subtitle_text = flex_cols
        .get(1)
        .and_then(|c| c.get("musicResponsiveListItemFlexColumnRenderer"))
        .and_then(|r| r.get("text"));
    let artist_id = extract_first_artist_id_from_runs(subtitle_text);
    let subtitle_raw = runs_text(subtitle_text);
    let parts: Vec<&str> = subtitle_raw
        .split(" • ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();

    let mut duration_secs = parts
        .last()
        .filter(|p| is_duration_token(p))
        .and_then(|p| parse_duration_secs(p));

    if duration_secs.is_none()
        && let Some(fixed) = renderer.get("fixedColumns").and_then(Value::as_array)
    {
        for col in fixed {
            let txt = runs_text(
                col.get("musicResponsiveListItemFixedColumnRenderer")
                    .and_then(|r| r.get("text")),
            );
            if let Some(d) = parse_duration_secs(&txt) {
                duration_secs = Some(d);
                break;
            }
        }
    }

    // Filter out type prefix ("Song", "Video") and trailing duration/plays
    let mut artist_parts = Vec::new();
    for part in &parts {
        if is_duration_token(part)
            || part.eq_ignore_ascii_case("song")
            || part.eq_ignore_ascii_case("video")
            || part.ends_with("plays")
            || part.ends_with("views")
        {
            continue;
        }
        artist_parts.push((*part).to_string());
    }

    let album = if artist_parts.len() >= 2 {
        Some(artist_parts.pop().unwrap())
    } else {
        flex_cols
            .get(2)
            .map(|c| {
                runs_text(
                    c.get("musicResponsiveListItemFlexColumnRenderer")
                        .and_then(|r| r.get("text")),
                )
            })
            .filter(|s| !s.is_empty())
    };

    let artists = if artist_parts.is_empty() {
        fallback_artist
            .map(|a| vec![a.to_string()])
            .unwrap_or_default()
    } else {
        artist_parts
    };

    let video_type = renderer
        .get("overlay")
        .and_then(|o| o.get("musicItemThumbnailOverlayRenderer"))
        .and_then(|o| o.get("content"))
        .and_then(|c| c.get("musicPlayButtonRenderer"))
        .and_then(|b| b.get("playNavigationEndpoint"))
        .and_then(|e| e.get("watchEndpoint"))
        .and_then(|w| w.get("watchEndpointMusicSupportedConfigs"))
        .and_then(|c| c.get("watchEndpointMusicConfig"))
        .and_then(|m| m.get("musicVideoType"))
        .and_then(Value::as_str);

    let track_type = match video_type {
        Some("MUSIC_VIDEO_TYPE_PODCAST_EPISODE") => InnertubeTrackType::Episode,
        Some("MUSIC_VIDEO_TYPE_OMV") | Some("MUSIC_VIDEO_TYPE_UGC") => InnertubeTrackType::Video,
        _ => InnertubeTrackType::Song,
    };

    let set_video_id = renderer
        .get("playlistItemData")
        .and_then(|p| p.get("playlistSetVideoId"))
        .and_then(Value::as_str)
        .map(str::to_string);

    Some(InnertubeTrack {
        video_id,
        title,
        artists,
        album,
        duration_secs,
        thumbnail_url: best_thumbnail(renderer.get("thumbnail")),
        explicit: has_explicit_badge(renderer),
        track_type,
        set_video_id,
        artist_id,
    })
}

fn parse_browse_item(renderer: &Value) -> Option<InnertubeBrowseItem> {
    let ep = renderer
        .get("navigationEndpoint")
        .and_then(|n| n.get("browseEndpoint"))?;
    let browse_id = ep
        .get("browseId")
        .and_then(Value::as_str)?
        .trim()
        .to_string();
    if browse_id.is_empty() {
        return None;
    }

    let page_type = ep
        .get("browseEndpointContextSupportedConfigs")
        .and_then(|c| c.get("browseEndpointContextMusicConfig"))
        .and_then(|m| m.get("pageType"))
        .and_then(Value::as_str);

    let flex_cols = renderer.get("flexColumns").and_then(Value::as_array)?;
    let title = runs_text(
        flex_cols
            .first()
            .and_then(|c| c.get("musicResponsiveListItemFlexColumnRenderer"))
            .and_then(|r| r.get("text")),
    );
    if title.is_empty() {
        return None;
    }
    let subtitle = runs_text(
        flex_cols
            .get(1)
            .and_then(|c| c.get("musicResponsiveListItemFlexColumnRenderer"))
            .and_then(|r| r.get("text")),
    );

    Some(InnertubeBrowseItem {
        browse_id,
        kind: browse_kind_from_page_type(page_type),
        title,
        subtitle,
        thumbnail_url: best_thumbnail(renderer.get("thumbnail")),
        explicit: has_explicit_badge(renderer),
    })
}

fn parse_two_row_item(
    renderer: &Value,
) -> Option<(Option<InnertubeTrack>, Option<InnertubeBrowseItem>)> {
    let title = runs_text(renderer.get("title"));
    if title.is_empty() {
        return None;
    }
    let subtitle = runs_text(renderer.get("subtitle"));
    let thumb = best_thumbnail(renderer.get("thumbnailRenderer"));
    let explicit = has_explicit_badge(renderer);

    if let Some(watch) = renderer
        .get("navigationEndpoint")
        .and_then(|n| n.get("watchEndpoint"))
        && let Some(video_id) = watch.get("videoId").and_then(Value::as_str)
    {
        let track = InnertubeTrack {
            video_id: video_id.to_string(),
            title,
            artists: if subtitle.is_empty() {
                Vec::new()
            } else {
                vec![subtitle]
            },
            album: None,
            duration_secs: None,
            thumbnail_url: thumb,
            explicit,
            track_type: InnertubeTrackType::Song,
            set_video_id: None,
            artist_id: None,
        };
        return Some((Some(track), None));
    }

    if let Some(ep) = renderer
        .get("navigationEndpoint")
        .and_then(|n| n.get("browseEndpoint"))
        && let Some(browse_id) = ep.get("browseId").and_then(Value::as_str)
    {
        let page_type = ep
            .get("browseEndpointContextSupportedConfigs")
            .and_then(|c| c.get("browseEndpointContextMusicConfig"))
            .and_then(|m| m.get("pageType"))
            .and_then(Value::as_str);
        let item = InnertubeBrowseItem {
            browse_id: browse_id.to_string(),
            kind: browse_kind_from_page_type(page_type),
            title,
            subtitle,
            thumbnail_url: thumb,
            explicit,
        };
        return Some((None, Some(item)));
    }

    None
}

fn parse_card_shelf(card: &Value, page: &mut InnertubeSearchPage) {
    let mut card_artist: Option<String> = None;

    if let Some(on_tap) = card.get("onTap") {
        if let Some(watch) = on_tap.get("watchEndpoint")
            && let Some(video_id) = watch.get("videoId").and_then(Value::as_str)
        {
            let title = runs_text(card.get("title"));
            let sub = runs_text(card.get("subtitle"));
            let parts: Vec<&str> = sub.split(" • ").map(str::trim).collect();
            let duration_secs = parts.last().and_then(|p| parse_duration_secs(p));
            let artists = parts
                .iter()
                .filter(|p| !is_duration_token(p) && !p.eq_ignore_ascii_case("song"))
                .map(|s| (*s).to_string())
                .collect();
            if !title.is_empty() {
                page.tracks.push(InnertubeTrack {
                    video_id: video_id.to_string(),
                    title,
                    artists,
                    album: None,
                    duration_secs,
                    thumbnail_url: best_thumbnail(card.get("thumbnail")),
                    explicit: card.get("subtitleBadges").is_some_and(has_explicit_badge),
                    track_type: InnertubeTrackType::Song,
                    set_video_id: None,
                    artist_id: None,
                });
            }
        } else if let Some(ep) = on_tap.get("browseEndpoint")
            && let Some(browse_id) = ep.get("browseId").and_then(Value::as_str)
        {
            let title = runs_text(card.get("title"));
            let subtitle = runs_text(card.get("subtitle"));
            let page_type = ep
                .get("browseEndpointContextSupportedConfigs")
                .and_then(|c| c.get("browseEndpointContextMusicConfig"))
                .and_then(|m| m.get("pageType"))
                .and_then(Value::as_str);
            let kind = browse_kind_from_page_type(page_type);
            if kind == BrowseItemKind::Artist && !title.is_empty() {
                card_artist = Some(title.clone());
            }
            if !title.is_empty() {
                page.items.push(InnertubeBrowseItem {
                    browse_id: browse_id.to_string(),
                    kind,
                    title,
                    subtitle,
                    thumbnail_url: best_thumbnail(card.get("thumbnail")),
                    explicit: card.get("subtitleBadges").is_some_and(has_explicit_badge),
                });
            }
        }
    }

    if let Some(contents) = card.get("contents").and_then(Value::as_array) {
        for item in contents {
            if let Some(r) = item.get("musicResponsiveListItemRenderer") {
                if let Some(b) = parse_browse_item(r) {
                    page.items.push(b);
                } else if let Some(t) = parse_responsive_list_item(r, card_artist.as_deref()) {
                    page.tracks.push(t);
                }
            }
        }
    }
}

/// Parses `POST /search` and `searchContinuation` responses.
pub fn parse_search_page(root: &Value) -> InnertubeSearchPage {
    let mut page = InnertubeSearchPage {
        continuation: extract_continuation_token(root),
        ..Default::default()
    };
    collect_search_items(root, &mut page);
    page
}

fn collect_search_items(val: &Value, page: &mut InnertubeSearchPage) {
    match val {
        Value::Object(obj) => {
            if let Some(card) = obj.get("musicCardShelfRenderer") {
                parse_card_shelf(card, page);
                return;
            }
            if let Some(r) = obj.get("musicResponsiveListItemRenderer") {
                if let Some(b) = parse_browse_item(r) {
                    page.items.push(b);
                } else if let Some(t) = parse_responsive_list_item(r, None) {
                    page.tracks.push(t);
                }
                return;
            }
            for v in obj.values() {
                collect_search_items(v, page);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                collect_search_items(v, page);
            }
        }
        _ => {}
    }
}

/// Parses `POST /music/get_search_suggestions` responses.
pub fn parse_search_suggestions(root: &Value) -> InnertubeSearchSuggestions {
    let mut out = InnertubeSearchSuggestions::default();
    collect_suggestions(root, &mut out);
    let search_entities = parse_search_page(root);
    out.tracks = search_entities.tracks;
    out.items = search_entities.items;
    out
}

fn collect_suggestions(val: &Value, out: &mut InnertubeSearchSuggestions) {
    match val {
        Value::Object(obj) => {
            if let Some(s) = obj.get("searchSuggestionRenderer") {
                let query = s
                    .get("navigationEndpoint")
                    .and_then(|n| n.get("searchEndpoint"))
                    .and_then(|e| e.get("query"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|q| !q.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| runs_text(s.get("suggestion")));
                if !query.is_empty() && !out.queries.contains(&query) {
                    out.queries.push(query);
                }
                return;
            }
            for v in obj.values() {
                collect_suggestions(v, out);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                collect_suggestions(v, out);
            }
        }
        _ => {}
    }
}

fn parse_shelf(shelf: &Value, is_carousel: bool) -> Option<InnertubeHomeShelf> {
    let title = if is_carousel {
        runs_text(
            shelf
                .get("header")
                .and_then(|h| h.get("musicCarouselShelfBasicHeaderRenderer"))
                .and_then(|r| r.get("title")),
        )
    } else {
        runs_text(shelf.get("title"))
    };

    let strapline = if is_carousel {
        let s = runs_text(
            shelf
                .get("header")
                .and_then(|h| h.get("musicCarouselShelfBasicHeaderRenderer"))
                .and_then(|r| r.get("strapline")),
        );
        if s.is_empty() { None } else { Some(s) }
    } else {
        None
    };

    let mut tracks = Vec::new();
    let mut items = Vec::new();

    let items_arr = shelf
        .get("contents")
        .or_else(|| shelf.get("items"))
        .and_then(Value::as_array);
    if let Some(contents) = items_arr {
        for entry in contents {
            if let Some(two) = entry.get("musicTwoRowItemRenderer")
                && let Some((t, b)) = parse_two_row_item(two)
            {
                if let Some(tr) = t {
                    tracks.push(tr);
                }
                if let Some(br) = b {
                    items.push(br);
                }
            } else if let Some(r) = entry.get("musicResponsiveListItemRenderer") {
                if let Some(b) = parse_browse_item(r) {
                    items.push(b);
                } else if let Some(t) = parse_responsive_list_item(r, None) {
                    tracks.push(t);
                }
            }
        }
    }

    let more_endpoint = if is_carousel {
        shelf
            .get("header")
            .and_then(|h| h.get("musicCarouselShelfBasicHeaderRenderer"))
            .and_then(|r| r.get("moreContentButton"))
            .and_then(|b| b.get("buttonRenderer"))
            .and_then(|b| b.get("navigationEndpoint"))
            .and_then(|n| n.get("browseEndpoint"))
    } else {
        shelf
            .get("bottomEndpoint")
            .and_then(|n| n.get("browseEndpoint"))
    };
    let more_browse_id = more_endpoint
        .and_then(|ep| ep.get("browseId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let more_params = more_endpoint
        .and_then(|ep| ep.get("params"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    if tracks.is_empty() && items.is_empty() {
        return None;
    }

    Some(InnertubeHomeShelf {
        title,
        strapline,
        tracks,
        items,
        more_browse_id,
        more_params,
    })
}

/// Parses `browse("FEmusic_home")` and `browseContinuation` responses.
pub fn parse_home(root: &Value) -> InnertubeHomePage {
    let mut page = InnertubeHomePage {
        continuation: extract_continuation_token(root),
        ..Default::default()
    };
    collect_shelves(root, &mut page.shelves);
    page
}

fn collect_shelves(val: &Value, shelves: &mut Vec<InnertubeHomeShelf>) {
    match val {
        Value::Object(obj) => {
            if let Some(c) = obj.get("musicCarouselShelfRenderer") {
                if let Some(shelf) = parse_shelf(c, true) {
                    shelves.push(shelf);
                }
                return;
            }
            if let Some(s) = obj.get("musicShelfRenderer") {
                if let Some(shelf) = parse_shelf(s, false) {
                    shelves.push(shelf);
                }
                return;
            }
            if let Some(g) = obj.get("gridRenderer") {
                if let Some(shelf) = parse_shelf(g, false) {
                    shelves.push(shelf);
                }
                return;
            }
            for v in obj.values() {
                collect_shelves(v, shelves);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                collect_shelves(v, shelves);
            }
        }
        _ => {}
    }
}

#[derive(Debug, Clone, Default)]
pub struct InnertubeWatchPage {
    pub tracks: Vec<InnertubeTrack>,
    pub continuation: Option<String>,
}

/// Parses `next` (watch/radio) responses for `playlistPanelVideoRenderer` tracks.
pub fn parse_watch_next(root: &Value) -> Vec<InnertubeTrack> {
    parse_watch_next_page(root).tracks
}

/// Parses `next` (watch/radio) responses for `playlistPanelVideoRenderer` tracks and continuation token.
pub fn parse_watch_next_page(root: &Value) -> InnertubeWatchPage {
    let mut out = Vec::new();
    collect_watch_panel_tracks(root, &mut out);
    let continuation = find_watch_continuation(root);
    InnertubeWatchPage {
        tracks: out,
        continuation,
    }
}

fn find_watch_continuation(val: &Value) -> Option<String> {
    match val {
        Value::Object(obj) => {
            if let Some(panel) = obj.get("playlistPanelRenderer")
                && let Some(conts) = panel.get("continuations").and_then(Value::as_array)
            {
                for c in conts {
                    if let Some(tok) = c
                        .pointer("/nextRadioContinuationData/continuation")
                        .or_else(|| c.pointer("/nextContinuationData/continuation"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        return Some(tok.to_string());
                    }
                }
            }
            for v in obj.values() {
                if let Some(tok) = find_watch_continuation(v) {
                    return Some(tok);
                }
            }
            None
        }
        Value::Array(arr) => arr.iter().find_map(find_watch_continuation),
        _ => None,
    }
}

fn collect_watch_panel_tracks(val: &Value, out: &mut Vec<InnertubeTrack>) {
    match val {
        Value::Object(obj) => {
            if let Some(r) = obj.get("playlistPanelVideoRenderer") {
                let title = runs_text(r.get("title"));
                let video_id = r
                    .get("videoId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if !title.is_empty()
                    && let Some(vid) = video_id
                {
                    let byline = runs_text(r.get("shortBylineText"))
                        .chars()
                        .collect::<String>();
                    let artists: Vec<String> = byline
                        .split('•')
                        .next()
                        .map(|s| {
                            s.split([',', '&'])
                                .map(str::trim)
                                .filter(|a| !a.is_empty())
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    let artist_id = extract_first_artist_id_from_runs(r.get("shortBylineText"));
                    let duration_secs = parse_duration_secs(&runs_text(r.get("lengthText")));
                    let thumb = r
                        .get("thumbnail")
                        .and_then(|t| t.get("thumbnails"))
                        .and_then(Value::as_array)
                        .and_then(|arr| arr.last())
                        .and_then(|t| t.get("url"))
                        .and_then(Value::as_str)
                        .map(|u| upgrade_thumbnail_url(u, 544));
                    out.push(InnertubeTrack {
                        video_id: vid.to_string(),
                        title,
                        artists,
                        album: None,
                        duration_secs,
                        thumbnail_url: thumb,
                        explicit: has_explicit_badge(r),
                        track_type: InnertubeTrackType::Song,
                        set_video_id: None,
                        artist_id,
                    });
                }
                return;
            }
            for v in obj.values() {
                collect_watch_panel_tracks(v, out);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                collect_watch_panel_tracks(v, out);
            }
        }
        _ => {}
    }
}

/// Parses album (`MPREb_...`) and playlist (`VL...`) browse pages and continuations.
pub fn parse_playlist_or_album(root: &Value) -> InnertubePlaylistPage {
    let mut page = InnertubePlaylistPage {
        continuation: extract_continuation_token(root),
        ..Default::default()
    };

    if let Some(header) = find_first_key(root, "musicResponsiveHeaderRenderer")
        .or_else(|| find_first_key(root, "musicDetailHeaderRenderer"))
    {
        let title = runs_text(header.get("title"));
        if !title.is_empty() {
            page.title = Some(title);
        }
        let sub = runs_text(
            header
                .get("straplineTextOne")
                .or_else(|| header.get("subtitle")),
        );
        if !sub.is_empty() {
            page.subtitle = Some(sub);
        }
        page.thumbnail_url = best_thumbnail(header.get("thumbnail"));
    }

    // Extract tracks from playlist/album shelf
    let scope = root
        .get("continuationContents")
        .and_then(|c| c.get("musicPlaylistShelfContinuation"))
        .or_else(|| {
            root.get("contents")
                .and_then(|c| c.get("twoColumnBrowseResultsRenderer"))
                .and_then(|t| t.get("secondaryContents"))
        })
        .unwrap_or(root);

    collect_tracks_deep(scope, &mut page.tracks);
    page
}

/// Parses artist (`UC...`) browse pages.
pub fn parse_artist_page(root: &Value, browse_id: &str) -> InnertubeArtistPage {
    let mut page = InnertubeArtistPage::default();

    if let Some(header) = find_first_key(root, "musicImmersiveHeaderRenderer")
        .or_else(|| find_first_key(root, "musicVisualHeaderRenderer"))
    {
        let name = runs_text(header.get("title"));
        let subscriber_count = runs_text(
            header
                .get("subscriptionButton")
                .and_then(|b| b.get("subscribeButtonRenderer"))
                .and_then(|s| s.get("subscriberCountText")),
        );
        page.artist = Some(InnertubeArtist {
            browse_id: browse_id.to_string(),
            name,
            thumbnail_url: best_thumbnail(header.get("thumbnail")),
            subscriber_count: if subscriber_count.is_empty() {
                None
            } else {
                Some(subscriber_count)
            },
        });
    }

    let artist_name = page.artist.as_ref().map(|a| a.name.as_str());
    let mut shelves = Vec::new();
    collect_shelves(root, &mut shelves);

    if let Some(song_shelf) = shelves.iter().find(|s| !s.tracks.is_empty()) {
        page.songs_browse_id = song_shelf.more_browse_id.clone();
        page.songs_params = song_shelf.more_params.clone();
        page.top_songs = song_shelf
            .tracks
            .iter()
            .cloned()
            .map(|mut t| {
                if t.artists.is_empty()
                    && let Some(name) = artist_name
                {
                    t.artists.push(name.to_string());
                }
                t
            })
            .collect();
    }

    page.shelves = shelves;
    page
}

fn extract_first_artist_id_from_runs(text_obj: Option<&Value>) -> Option<String> {
    let runs = text_obj
        .and_then(|t| t.get("runs"))
        .and_then(Value::as_array)?;
    for run in runs {
        let Some(ep) = run
            .get("navigationEndpoint")
            .and_then(|n| n.get("browseEndpoint"))
        else {
            continue;
        };
        let Some(browse_id) = ep.get("browseId").and_then(Value::as_str) else {
            continue;
        };
        let page_type = ep
            .get("browseEndpointContextSupportedConfigs")
            .and_then(|c| c.get("browseEndpointContextMusicConfig"))
            .and_then(|m| m.get("pageType"))
            .and_then(Value::as_str);
        if page_type == Some("MUSIC_PAGE_TYPE_ARTIST") || browse_id.starts_with("UC") {
            return Some(browse_id.to_string());
        }
    }
    None
}

fn find_first_key<'a>(val: &'a Value, key: &str) -> Option<&'a Value> {
    match val {
        Value::Object(obj) => {
            if let Some(found) = obj.get(key) {
                return Some(found);
            }
            obj.values().find_map(|v| find_first_key(v, key))
        }
        Value::Array(arr) => arr.iter().find_map(|v| find_first_key(v, key)),
        _ => None,
    }
}

fn collect_tracks_deep(val: &Value, out: &mut Vec<InnertubeTrack>) {
    match val {
        Value::Object(obj) => {
            if let Some(r) = obj.get("musicResponsiveListItemRenderer") {
                if let Some(track) = parse_responsive_list_item(r, None) {
                    out.push(track);
                }
                return;
            }
            for v in obj.values() {
                collect_tracks_deep(v, out);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                collect_tracks_deep(v, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn upgrade_thumbnail_url_scales_googleusercontent_and_ytimg() {
        let small = "https://lh3.googleusercontent.com/abc=w60-h60-l90-rj";
        assert_eq!(
            upgrade_thumbnail_url(small, 1200),
            "https://lh3.googleusercontent.com/abc=w1200-h1200-l90-rj"
        );
        assert_eq!(
            upgrade_thumbnail_url(small, 544),
            "https://lh3.googleusercontent.com/abc=w544-h544-l90-rj"
        );
        assert_eq!(
            upgrade_thumbnail_url(small, 226),
            "https://lh3.googleusercontent.com/abc=w226-h226-l90-rj"
        );

        let yt = "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg";
        let hi = upgrade_thumbnail_url(yt, 1200);
        assert_eq!(hi, "https://i.ytimg.com/vi/dQw4w9WgXcQ/maxresdefault.jpg");
        let fallbacks = ytimg_fallback_urls(&hi);
        assert_eq!(fallbacks.len(), 3);
        assert!(fallbacks[1].ends_with("/sddefault.jpg"));
        assert!(fallbacks[2].ends_with("/hqdefault.jpg"));
    }

    #[test]
    fn parse_watch_next_extracts_radio_tracks() {
        let payload = json!({
            "contents": {
                "singleColumnMusicWatchNextResultsRenderer": {
                    "tabbedRenderer": {
                        "watchNextTabbedResultsRenderer": {
                            "tabs": [{
                                "tabRenderer": {
                                    "content": {
                                        "musicQueueRenderer": {
                                            "content": {
                                                "playlistPanelRenderer": {
                                                    "contents": [{
                                                        "playlistPanelVideoRenderer": {
                                                            "videoId": "vid123",
                                                            "title": { "runs": [{ "text": "Radio Song" }] },
                                                            "shortBylineText": { "runs": [{ "text": "Artist A • Album B" }] },
                                                            "lengthText": { "runs": [{ "text": "3:25" }] }
                                                        }
                                                    }]
                                                }
                                            }
                                        }
                                    }
                                }
                            }]
                        }
                    }
                }
            }
        });
        let tracks = parse_watch_next(&payload);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].video_id, "vid123");
        assert_eq!(tracks[0].title, "Radio Song");
        assert_eq!(tracks[0].duration_secs, Some(205));
    }

    #[test]
    fn parse_watch_next_page_extracts_continuation_token() {
        let payload = serde_json::json!({
            "contents": {
                "singleColumnMusicWatchNextResultsRenderer": {
                    "tabbedRenderer": {
                        "watchNextTabbedResultsRenderer": {
                            "tabs": [{
                                "tabRenderer": {
                                    "content": {
                                        "musicQueueRenderer": {
                                            "content": {
                                                "playlistPanelRenderer": {
                                                    "contents": [{
                                                        "playlistPanelVideoRenderer": {
                                                            "videoId": "r1",
                                                            "title": { "runs": [{ "text": "Song 1" }] },
                                                            "shortBylineText": { "runs": [{ "text": "Artist 1" }] },
                                                            "lengthText": { "runs": [{ "text": "3:00" }] }
                                                        }
                                                    }],
                                                    "continuations": [{
                                                        "nextRadioContinuationData": {
                                                            "continuation": "RADIO_CONT_TOKEN_123"
                                                        }
                                                    }]
                                                }
                                            }
                                        }
                                    }
                                }
                            }]
                        }
                    }
                }
            }
        });
        let page = parse_watch_next_page(&payload);
        assert_eq!(page.tracks.len(), 1);
        assert_eq!(page.continuation.as_deref(), Some("RADIO_CONT_TOKEN_123"));
    }

    #[test]
    fn parse_artist_page_extracts_songs_browse_and_carousel_more_endpoints() {
        let payload = serde_json::json!({
            "header": {
                "musicImmersiveHeaderRenderer": {
                    "title": { "runs": [{ "text": "Rantau" }] }
                }
            },
            "contents": {
                "singleColumnBrowseResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "sectionListRenderer": {
                                    "contents": [
                                        {
                                            "musicCarouselShelfRenderer": {
                                                "header": {
                                                    "musicCarouselShelfBasicHeaderRenderer": {
                                                        "title": { "runs": [{ "text": "Albums" }] },
                                                        "moreContentButton": {
                                                            "buttonRenderer": {
                                                                "navigationEndpoint": {
                                                                    "browseEndpoint": {
                                                                        "browseId": "MPAD_ALBUMS_1",
                                                                        "params": "ALB_PARAMS"
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                },
                                                "contents": [{
                                                    "musicTwoRowItemRenderer": {
                                                        "title": { "runs": [{ "text": "Sore di Selatan" }] },
                                                        "subtitle": { "runs": [{ "text": "2025" }] },
                                                        "navigationEndpoint": {
                                                            "browseEndpoint": { "browseId": "MPREb_1" }
                                                        }
                                                    }
                                                }]
                                            }
                                        },
                                        {
                                            "musicShelfRenderer": {
                                                "title": { "runs": [{ "text": "Songs" }] },
                                                "bottomEndpoint": {
                                                    "browseEndpoint": {
                                                        "browseId": "VL_ALL_SONGS",
                                                        "params": "SONG_PARAMS"
                                                    }
                                                },
                                                "contents": [{
                                                    "musicResponsiveListItemRenderer": {
                                                        "playlistItemData": { "videoId": "vid_a" },
                                                        "flexColumns": [{
                                                            "musicResponsiveListItemFlexColumnRenderer": {
                                                                "text": { "runs": [{ "text": "Lagu Satu" }] }
                                                            }
                                                        }]
                                                    }
                                                }]
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }]
                }
            }
        });
        let page = parse_artist_page(&payload, "UC_TEST");
        assert_eq!(page.top_songs.len(), 1);
        assert_eq!(page.top_songs[0].video_id, "vid_a");
        assert_eq!(page.songs_browse_id.as_deref(), Some("VL_ALL_SONGS"));
        assert_eq!(page.songs_params.as_deref(), Some("SONG_PARAMS"));
        assert_eq!(
            page.shelves[0].more_browse_id.as_deref(),
            Some("MPAD_ALBUMS_1")
        );
        assert_eq!(page.shelves[0].more_params.as_deref(), Some("ALB_PARAMS"));
    }
}
