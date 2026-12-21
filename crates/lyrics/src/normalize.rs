/// Normalizes a track title by removing common YouTube/streaming decorations
/// (`(Official Video)`, `(Lyrics)`, `[HD]`, `feat./ft.`, remix/live tags, etc.).
pub fn normalize_title(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    // Strip bracketed/parenthesized suffixes containing common video/audio/remix qualifiers
    loop {
        let trimmed = strip_trailing_qualifier(&s);
        if trimmed == s {
            break;
        }
        s = trimmed;
    }
    // Also strip inline `feat. ...` / `ft. ...` at the end of title
    for marker in [" feat. ", " ft. ", " feat ", " ft "] {
        if let Some(idx) = s.to_ascii_lowercase().find(marker) {
            s = s[..idx].trim().to_string();
        }
    }
    collapse_spaces(&s)
}

pub fn normalize_artist(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if let Some(idx) = s.to_ascii_lowercase().find(" - topic") {
        s = s[..idx].trim().to_string();
    }
    collapse_spaces(&s)
}

/// Extracts only the primary artist (before `,`, `&`, `feat.`, `ft.`, `x`, `×`, `·`).
pub fn primary_artist(raw: &str) -> String {
    let norm = normalize_artist(raw);
    let lower = norm.to_ascii_lowercase();
    let mut cut = norm.len();
    for sep in [",", " & ", " feat.", " ft.", " x ", " × ", " · "] {
        if let Some(idx) = lower.find(sep) {
            cut = cut.min(idx);
        }
    }
    norm[..cut].trim().to_string()
}

/// Checks whether candidate duration matches target duration within ±3 seconds.
pub fn duration_matches(target_secs: Option<u64>, candidate_secs: Option<f64>) -> bool {
    match (target_secs, candidate_secs) {
        (Some(t), Some(c)) if t > 0 && c > 0.0 => (t as f64 - c).abs() <= 3.0,
        _ => true,
    }
}

fn strip_trailing_qualifier(s: &str) -> String {
    let trimmed = s.trim();
    for (open, close) in [('(', ')'), ('[', ']')] {
        if trimmed.ends_with(close)
            && let Some(start) = trimmed.rfind(open)
        {
            let inner = trimmed[start + 1..trimmed.len() - 1].to_ascii_lowercase();
            let is_noise = [
                "official",
                "video",
                "lyric",
                "audio",
                "visualizer",
                "hd",
                "4k",
                "hq",
                "mv",
                "m/v",
                "feat",
                "ft.",
                "remix",
                "live",
                "remaster",
                "explicit",
                "clean",
                "version",
                "ver.",
            ]
            .iter()
            .any(|kw| inner.contains(kw));
            if is_noise {
                return trimmed[..start].trim().to_string();
            }
        }
    }
    trimmed.to_string()
}

fn collapse_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_titles_and_artists() {
        assert_eq!(
            normalize_title("Blinding Lights (Official Video) [HD]"),
            "Blinding Lights"
        );
        assert_eq!(
            normalize_title("Stay (feat. Justin Bieber) (Lyrics)"),
            "Stay"
        );
        assert_eq!(
            primary_artist("Lady Gaga, Bruno Mars & Someone"),
            "Lady Gaga"
        );
        assert!(duration_matches(Some(200), Some(202.5)));
        assert!(!duration_matches(Some(200), Some(205.0)));
    }
}
