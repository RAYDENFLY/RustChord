use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedLyricLine {
    pub time_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ParsedLyrics {
    pub lines: Vec<ParsedLyricLine>,
    pub synced: bool,
}

/// Parses standard LRC (`[mm:ss.xx]`, `[mm:ss.xxx]`, `[mm:ss]`), multi-timestamp lines,
/// `[offset:+/-ms]` tags, ignores metadata tags (`[ar:]`, `[ti:]`, `[al:]`, ...),
/// preserves empty timed lines as instrumental pauses, and sorts by `time_ms`.
pub fn parse_lrc(input: &str) -> ParsedLyrics {
    let mut offset_ms: i64 = 0;
    let mut entries: Vec<(i64, String)> = Vec::new();
    let mut plain_lines: Vec<String> = Vec::new();

    for raw_line in input.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        let mut rest = line;
        let mut line_timestamps: Vec<i64> = Vec::new();
        let mut is_metadata_only = false;

        while rest.starts_with('[') {
            let Some(close_idx) = rest.find(']') else {
                break;
            };
            let tag = rest[1..close_idx].trim();
            let after = &rest[close_idx + 1..];

            if let Some(off_val) = parse_offset_tag(tag) {
                offset_ms = off_val;
                rest = after.trim_start();
                is_metadata_only = true;
                continue;
            }
            if let Some(ts_ms) = parse_timestamp_ms(tag) {
                line_timestamps.push(ts_ms);
                rest = after.trim_start();
                is_metadata_only = false;
                continue;
            }
            if is_metadata_tag(tag) {
                rest = after.trim_start();
                is_metadata_only = true;
                continue;
            }
            break;
        }

        if !line_timestamps.is_empty() {
            let clean_text = strip_inline_word_tags(rest).trim().to_string();
            for ts in line_timestamps {
                entries.push((ts, clean_text.clone()));
            }
        } else if !is_metadata_only {
            let clean_text = rest.trim().to_string();
            if !clean_text.is_empty() {
                plain_lines.push(clean_text);
            }
        }
    }

    if entries.is_empty() {
        return ParsedLyrics {
            lines: plain_lines
                .into_iter()
                .map(|text| ParsedLyricLine { time_ms: 0, text })
                .collect(),
            synced: false,
        };
    }

    let mut lines: Vec<ParsedLyricLine> = entries
        .into_iter()
        .map(|(ts, text)| ParsedLyricLine {
            time_ms: (ts + offset_ms).max(0) as u64,
            text,
        })
        .collect();
    lines.sort_by_key(|l| l.time_ms);

    ParsedLyrics {
        lines,
        synced: true,
    }
}

pub fn parse_plain_lyrics(input: &str) -> ParsedLyrics {
    let lines = input
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .map(|text| ParsedLyricLine { time_ms: 0, text })
        .collect();
    ParsedLyrics {
        lines,
        synced: false,
    }
}

fn parse_offset_tag(tag: &str) -> Option<i64> {
    let lower = tag.to_ascii_lowercase();
    let val = lower.strip_prefix("offset:")?.trim();
    val.parse::<i64>().ok()
}

fn is_metadata_tag(tag: &str) -> bool {
    let Some((key, _)) = tag.split_once(':') else {
        return false;
    };
    !key.is_empty() && key.chars().all(|c| c.is_ascii_alphabetic())
}

fn parse_timestamp_ms(tag: &str) -> Option<i64> {
    let (min_str, sec_part) = tag.split_once(':')?;
    if min_str.is_empty() || !min_str.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let mins: i64 = min_str.parse().ok()?;
    let (secs, frac_ms) = if let Some((sec_str, frac_str)) = sec_part.split_once('.') {
        if sec_str.is_empty()
            || !sec_str.chars().all(|c| c.is_ascii_digit())
            || frac_str.is_empty()
            || !frac_str.chars().all(|c| c.is_ascii_digit())
        {
            return None;
        }
        let s: i64 = sec_str.parse().ok()?;
        let frac: i64 = match frac_str.len() {
            1 => frac_str.parse::<i64>().ok()? * 100,
            2 => frac_str.parse::<i64>().ok()? * 10,
            3 => frac_str.parse::<i64>().ok()?,
            _ => frac_str[..3].parse::<i64>().ok()?,
        };
        (s, frac)
    } else {
        if sec_part.is_empty() || !sec_part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        (sec_part.parse().ok()?, 0)
    };
    Some(mins * 60_000 + secs * 1_000 + frac_ms)
}

fn strip_inline_word_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        if let Some(close) = rest[open..].find('>') {
            let inner = &rest[open + 1..open + close];
            if parse_timestamp_ms(inner).is_some() {
                rest = &rest[open + close + 1..];
                continue;
            }
        }
        out.push('<');
        rest = &rest[open + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_centisecond_millisecond_multi_timestamp_and_offset() {
        let lrc = "\
[ar:Test Artist]
[ti:Test Song]
[al:Test Album]
[offset:500]
[00:10.50][00:25.125]Chorus line
[00:15.00]
[00:05.00]Verse one
";
        let parsed = parse_lrc(lrc);
        assert!(parsed.synced);
        assert_eq!(parsed.lines.len(), 4);
        assert_eq!(parsed.lines[0].time_ms, 5500);
        assert_eq!(parsed.lines[0].text, "Verse one");
        assert_eq!(parsed.lines[1].time_ms, 11000);
        assert_eq!(parsed.lines[1].text, "Chorus line");
        // Empty timed line kept as instrumental break
        assert_eq!(parsed.lines[2].time_ms, 15500);
        assert_eq!(parsed.lines[2].text, "");
        assert_eq!(parsed.lines[3].time_ms, 25625);
        assert_eq!(parsed.lines[3].text, "Chorus line");
    }

    #[test]
    fn negative_offset_clamps_to_zero() {
        let lrc = "[offset:-5000]\n[00:02.00]Intro\n[00:10.00]Body";
        let parsed = parse_lrc(lrc);
        assert!(parsed.synced);
        assert_eq!(parsed.lines[0].time_ms, 0);
        assert_eq!(parsed.lines[1].time_ms, 5000);
    }

    #[test]
    fn plain_text_without_timestamps_sets_synced_false() {
        let parsed = parse_lrc("Line one\nLine two");
        assert!(!parsed.synced);
        assert_eq!(parsed.lines.len(), 2);
    }
}
