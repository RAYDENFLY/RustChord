use bitchord_storage::StoredTrack;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3uEntry {
    pub title: String,
    pub duration_secs: Option<i64>,
    pub location: String,
}

pub fn export_m3u8(tracks: &[StoredTrack]) -> String {
    let mut out = String::from("#EXTM3U\n");
    for t in tracks {
        let dur = t.duration_secs.map(i64::from).unwrap_or(-1);
        out.push_str(&format!("#EXTINF:{dur},{} - {}\n", t.artist, t.title));
        let loc = t.file_path.as_deref().unwrap_or(t.track_key.as_str());
        out.push_str(loc);
        out.push('\n');
    }
    out
}

pub fn parse_m3u(input: &str) -> Vec<M3uEntry> {
    let mut entries = Vec::new();
    let mut pending_meta: Option<(Option<i64>, String)> = None;

    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed == "#EXTM3U" {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("#EXTINF:") {
            let (dur_str, title) = rest.split_once(',').unwrap_or((rest, "Unknown"));
            let dur = dur_str.trim().parse::<i64>().ok().filter(|&d| d >= 0);
            pending_meta = Some((dur, title.trim().to_string()));
            continue;
        }
        if trimmed.starts_with('#') {
            continue;
        }
        let (duration_secs, title) = pending_meta.take().unwrap_or((None, trimmed.to_string()));
        entries.push(M3uEntry {
            title,
            duration_secs,
            location: trimmed.to_string(),
        });
    }
    entries
}
