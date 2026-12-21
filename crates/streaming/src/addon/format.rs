use url::Url;

use crate::addon::models::AddonStream;
use crate::source::{AudioCodec, AudioStreamMeta, ManifestKind};

const SELF_DESCRIBING_CONTAINERS: &[&str] = &["flac", "wav", "mp3", "aiff"];

/// Determines streaming transport (`hls`, `dash`, or progressive `None`).
pub fn extract_transport(stream: &AddonStream) -> Option<ManifestKind> {
    let candidates = [
        stream.manifest.as_deref(),
        stream.media_type.as_deref(),
        if stream.format.is_empty() {
            None
        } else {
            Some(stream.format.as_str())
        },
    ];

    for raw in candidates.into_iter().flatten() {
        let lower = raw.trim().to_ascii_lowercase();
        if lower == "hls"
            || lower == "m3u8"
            || lower == "application/x-mpegurl"
            || lower == "application/vnd.apple.mpegurl"
        {
            return Some(ManifestKind::Hls);
        }
        if lower == "dash" || lower == "mpd" || lower == "application/dash+xml" {
            return Some(ManifestKind::Dash);
        }
        if lower == "none" {
            return None;
        }
    }
    None
}

/// Validates that a stream URL is `http://` or `https://` and has no doubled origin.
pub fn is_valid_stream_url(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw.trim()) else {
        return false;
    };
    let scheme = url.scheme();
    if scheme != "http" && scheme != "https" {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let origin = if let Some(port) = url.port() {
        format!("{scheme}://{host}:{port}")
    } else {
        format!("{scheme}://{host}")
    };
    if let Some(rest) = raw.get(origin.len()..)
        && rest.contains(&origin)
    {
        return false;
    }
    true
}

/// Implements the exact 6-step `formatOf` priority order from `SourceFormats` / `format.ts`.
pub fn extract_audio_meta(stream: &AddonStream) -> AudioStreamMeta {
    let quality_text = format!(
        "{} {} {} {}",
        stream.quality, stream.stream_quality, stream.audio_quality, stream.format
    );
    let quality_lower = quality_text.to_ascii_lowercase();
    let atmos_text = format!(
        "{} {} {} {}",
        quality_lower,
        stream
            .audio_mode
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase(),
        stream.audio_modes.join(" ").to_ascii_lowercase(),
        stream
            .codec
            .as_deref()
            .or(stream.file_codec.as_deref())
            .unwrap_or("")
            .to_ascii_lowercase()
    );

    let is_atmos = atmos_text.contains("atmos")
        || atmos_text.contains("dolby")
        || atmos_text.contains("eac3_joc")
        || atmos_text.contains("eac3-joc")
        || atmos_text.contains("ec3-joc")
        || atmos_text.contains("ec-3");

    let is_hi_res = quality_lower.contains("hi_res")
        || quality_lower.contains("hi-res")
        || quality_lower.contains("hi res")
        || quality_lower.contains("24-bit")
        || quality_lower.contains("24bit");

    // 1. statedCodec
    let stated_codec = stream
        .codec
        .as_deref()
        .or(stream.file_codec.as_deref())
        .and_then(AudioCodec::from_token);

    // 2. statedContainer (only if self-describing)
    let stated_container = stream
        .container
        .as_deref()
        .or(stream.container_format.as_deref())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|c| SELF_DESCRIBING_CONTAINERS.contains(&c.as_str()))
        .and_then(|c| AudioCodec::from_token(&c));

    // 3. mimeType subtype
    let mime_codec = stream
        .mime_type
        .as_deref()
        .and_then(|m| m.split_once('/'))
        .map(|(_, sub)| sub.split(';').next().unwrap_or("").trim())
        .and_then(AudioCodec::from_token);

    // 4. Dolby Atmos hint
    let atmos_codec = if is_atmos {
        Some(AudioCodec::Eac3Joc)
    } else {
        None
    };

    // 5. LOSSLESS quality tier hint
    let lossless_hint = if quality_lower.contains("lossless") {
        Some(AudioCodec::Flac)
    } else {
        None
    };

    // 6. URL extension
    let url_codec = Url::parse(&stream.url)
        .ok()
        .and_then(|u| {
            u.path()
                .rsplit('/')
                .next()
                .and_then(|seg| seg.rsplit_once('.'))
                .map(|(_, ext)| ext.to_string())
        })
        .and_then(|ext| AudioCodec::from_token(&ext));

    let codec = stated_codec
        .or(stated_container)
        .or(mime_codec)
        .or(atmos_codec)
        .or(lossless_hint)
        .or(url_codec)
        .unwrap_or(AudioCodec::Unknown);

    let sample_rate_hz = stream
        .sample_rate
        .map(|sr| {
            if sr < 1000.0 {
                (sr * 1000.0).round() as u32
            } else {
                sr.round() as u32
            }
        })
        .or_else(|| parse_khz_from_text(&quality_text));

    let bit_depth = stream
        .bit_depth
        .map(|b| b.clamp(8, 32))
        .or_else(|| parse_bits_from_text(&quality_text));

    let bitrate_kbps = stream
        .bitrate
        .map(|b| {
            if b > 3000.0 {
                (b / 1000.0).round() as u32
            } else {
                b.round() as u32
            }
        })
        .or_else(|| parse_kbps_from_text(&quality_text));

    let quality_label = if !stream.quality.is_empty() {
        Some(stream.quality.clone())
    } else if !stream.stream_quality.is_empty() {
        Some(stream.stream_quality.clone())
    } else if !stream.audio_quality.is_empty() {
        Some(stream.audio_quality.clone())
    } else {
        None
    };

    AudioStreamMeta {
        mime_type: stream.mime_type.clone(),
        codec,
        bitrate_kbps,
        sample_rate_hz,
        bit_depth,
        channels: Some(2),
        duration_secs: None,
        content_length: None,
        seekable: extract_transport(stream).is_none(),
        loudness_db: None,
        is_atmos,
        is_hi_res,
        quality_label,
    }
}

fn parse_khz_from_text(text: &str) -> Option<u32> {
    let lower = text.to_ascii_lowercase();
    let idx = lower.find("khz")?;
    let prefix = lower[..idx].trim_end();
    let num_str: String = prefix
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let val: f64 = num_str.parse().ok()?;
    Some((val * 1000.0).round() as u32)
}

fn parse_bits_from_text(text: &str) -> Option<u8> {
    let lower = text.to_ascii_lowercase();
    let idx = lower.find("bit")?;
    let prefix = lower[..idx].trim_end_matches(['-', ' ']);
    let num_str: String = prefix
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let val: u8 = num_str.parse().ok()?;
    Some(val.clamp(8, 32))
}

fn parse_kbps_from_text(text: &str) -> Option<u32> {
    let lower = text.to_ascii_lowercase();
    let idx = lower.find("kbps")?;
    let prefix = lower[..idx].trim_end();
    let num_str: String = prefix
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    num_str.parse().ok()
}
