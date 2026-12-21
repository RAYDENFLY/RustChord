use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LyricsFormat {
    Lrc,
    EnhancedLrc,
    Ttml,
    Plain,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LyricLine {
    pub start_secs: Option<f64>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LyricsDocument {
    pub format: LyricsFormat,
    pub synced: bool,
    pub lines: Vec<LyricLine>,
}

impl LyricsDocument {
    pub fn plain(text: &str) -> Self {
        let lines = text
            .lines()
            .map(|l| LyricLine {
                start_secs: None,
                text: l.trim().to_string(),
            })
            .filter(|l| !l.text.is_empty())
            .collect();
        Self {
            format: LyricsFormat::Plain,
            synced: false,
            lines,
        }
    }

    pub fn active_line_index(&self, position_secs: f64) -> Option<usize> {
        if !self.synced {
            return None;
        }
        let mut active = None;
        for (idx, line) in self.lines.iter().enumerate() {
            if let Some(ts) = line.start_secs
                && ts <= position_secs + 0.05
            {
                active = Some(idx);
            }
        }
        active
    }
}

/// Parse standard `[mm:ss.xx]` or enhanced `<mm:ss.xx>` LRC into `LyricsDocument`.
pub fn parse_lrc(input: &str) -> LyricsDocument {
    let mut lines = Vec::new();
    let mut enhanced = false;

    for raw in input.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(after_open) = trimmed.strip_prefix('[')
            && let Some((tag, rest)) = after_open.split_once(']')
            && let Some(ts) = parse_timestamp_secs(tag)
        {
            let clean_text = if rest.contains('<') && rest.contains('>') {
                enhanced = true;
                strip_inline_word_tags(rest)
            } else {
                rest.trim().to_string()
            };
            lines.push(LyricLine {
                start_secs: Some(ts),
                text: clean_text,
            });
        }
    }

    lines.sort_by(|a, b| {
        a.start_secs
            .unwrap_or(0.0)
            .partial_cmp(&b.start_secs.unwrap_or(0.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    if lines.is_empty() {
        return LyricsDocument::plain(input);
    }

    LyricsDocument {
        format: if enhanced {
            LyricsFormat::EnhancedLrc
        } else {
            LyricsFormat::Lrc
        },
        synced: true,
        lines,
    }
}

/// Parse basic TTML `<p begin="...">...</p>` lines into `LyricsDocument`.
pub fn parse_ttml(input: &str) -> LyricsDocument {
    let mut lines = Vec::new();
    for segment in input.split("<p ") {
        let Some((attrs, body_rest)) = segment.split_once('>') else {
            continue;
        };
        let Some((body, _)) = body_rest.split_once("</p>") else {
            continue;
        };
        let start_secs = extract_attr(attrs, "begin=").and_then(|v| parse_timestamp_secs(&v));
        let clean = strip_xml_tags(body);
        if !clean.is_empty() {
            lines.push(LyricLine {
                start_secs,
                text: clean,
            });
        }
    }
    let synced = lines.iter().any(|l| l.start_secs.is_some());
    LyricsDocument {
        format: LyricsFormat::Ttml,
        synced,
        lines,
    }
}

fn parse_timestamp_secs(s: &str) -> Option<f64> {
    let clean = s.trim().trim_end_matches('s');
    let parts: Vec<&str> = clean.split(':').collect();
    match parts.len() {
        1 => parts[0].parse::<f64>().ok(),
        2 => {
            let m = parts[0].parse::<f64>().ok()?;
            let sec = parts[1].parse::<f64>().ok()?;
            Some(m * 60.0 + sec)
        }
        3 => {
            let h = parts[0].parse::<f64>().ok()?;
            let m = parts[1].parse::<f64>().ok()?;
            let sec = parts[2].parse::<f64>().ok()?;
            Some(h * 3600.0 + m * 60.0 + sec)
        }
        _ => None,
    }
}

fn strip_inline_word_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.trim().to_string()
}

fn strip_xml_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn extract_attr(attrs: &str, key: &str) -> Option<String> {
    let idx = attrs.find(key)?;
    let rest = &attrs[idx + key.len()..];
    let quote = rest.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let after = &rest[1..];
    let end = after.find(quote)?;
    Some(after[..end].to_string())
}
