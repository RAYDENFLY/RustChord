use std::collections::BTreeMap;

use url::Url;

use crate::source::{AudioCodec, AudioStreamMeta};
use crate::youtube::player::error::PlayerError;
use crate::youtube::player::models::{AdaptiveFormat, PlayerResponse};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureCipherParts {
    pub encrypted_sig: String,
    pub sig_param: String,
    pub base_url: String,
}

/// Parses `s=...&sp=sig&url=...` from `signatureCipher` / `cipher`.
pub fn parse_signature_cipher(raw: &str) -> Result<SignatureCipherParts, PlayerError> {
    let mut sig = None;
    let mut sp = "sig".to_string();
    let mut url = None;

    for (k, v) in url::form_urlencoded::parse(raw.as_bytes()) {
        match k.as_ref() {
            "s" => sig = Some(v.into_owned()),
            "sp" => {
                let t = v.trim();
                if !t.is_empty() {
                    sp = t.to_string();
                }
            }
            "url" => url = Some(v.into_owned()),
            _ => {}
        }
    }

    let encrypted_sig = sig
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PlayerError::InvalidResponse("signatureCipher missing s".into()))?;
    let base_url = url
        .filter(|u| !u.is_empty())
        .ok_or_else(|| PlayerError::InvalidResponse("signatureCipher missing url".into()))?;

    Ok(SignatureCipherParts {
        encrypted_sig,
        sig_param: sp,
        base_url,
    })
}

/// Extracts the `n` query parameter from a stream URL if present.
pub fn extract_n_param(raw_url: &str) -> Option<String> {
    let parsed = Url::parse(raw_url).ok()?;
    parsed
        .query_pairs()
        .find(|(k, _)| k == "n")
        .map(|(_, v)| v.into_owned())
        .filter(|s| !s.is_empty())
}

/// Replaces or appends a query parameter on `raw_url`.
pub fn set_query_param(raw_url: &str, key: &str, value: &str) -> Result<String, PlayerError> {
    let mut parsed =
        Url::parse(raw_url).map_err(|e| PlayerError::InvalidResponse(e.to_string()))?;
    let existing: Vec<(String, String)> = parsed
        .query_pairs()
        .filter(|(k, _)| k != key)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    {
        let mut pairs = parsed.query_pairs_mut();
        pairs.clear();
        for (k, v) in existing {
            pairs.append_pair(&k, &v);
        }
        pairs.append_pair(key, value);
    }
    Ok(parsed.to_string())
}

/// Parses `"audio/webm; codecs=\"opus\""` into `(mime_type, AudioCodec)`.
pub fn parse_mime_codec(mime_type: Option<&str>) -> (Option<String>, AudioCodec) {
    let Some(raw) = mime_type.map(str::trim).filter(|s| !s.is_empty()) else {
        return (None, AudioCodec::Unknown);
    };
    let lower = raw.to_ascii_lowercase();
    let base_mime = lower.split(';').next().unwrap_or("").trim().to_string();

    let codec = if lower.contains("opus") {
        AudioCodec::Opus
    } else if lower.contains("vorbis") {
        AudioCodec::Vorbis
    } else if lower.contains("mp4a") || lower.contains("aac") {
        AudioCodec::Aac
    } else if lower.contains("flac") {
        AudioCodec::Flac
    } else if lower.contains("ec-3") || lower.contains("eac3") {
        AudioCodec::Eac3Joc
    } else if lower.contains("ac-4") || lower.contains("ac4") {
        AudioCodec::Ac4
    } else if base_mime == "audio/mp4" {
        AudioCodec::M4a
    } else if base_mime == "audio/webm" {
        AudioCodec::Webm
    } else {
        AudioCodec::Unknown
    };

    (Some(base_mime), codec)
}

/// Returns `true` for codecs supported by `bitchord-audio-engine` (`Symphonia 0.6.1` + `symphonia-opus 0.1.3`).
pub fn is_decoder_supported_codec(codec: AudioCodec) -> bool {
    matches!(
        codec,
        AudioCodec::Flac
            | AudioCodec::Alac
            | AudioCodec::Opus
            | AudioCodec::Aac
            | AudioCodec::M4a
            | AudioCodec::Mp3
            | AudioCodec::Vorbis
            | AudioCodec::Wav
    )
}

/// Selects the best playable adaptive audio format supported by the decoder registry
/// (preferring FLAC/ALAC > Opus `itag 251` > AAC/MP4 `itag 140` > Vorbis > MP3).
pub fn select_best_audio_format(
    formats: &[AdaptiveFormat],
    max_kbps: Option<u32>,
) -> Result<&AdaptiveFormat, PlayerError> {
    select_best_audio_format_excluding(formats, max_kbps, &[])
}

/// Selects the best playable adaptive audio format while excluding failed codecs
/// for one-way stream format fallback (e.g., falling back from `Opus` to `Aac`).
pub fn select_best_audio_format_excluding<'a>(
    formats: &'a [AdaptiveFormat],
    max_kbps: Option<u32>,
    excluded_codecs: &[AudioCodec],
) -> Result<&'a AdaptiveFormat, PlayerError> {
    let audio_only: Vec<&AdaptiveFormat> = formats.iter().filter(|f| f.is_audio_only()).collect();
    if audio_only.is_empty() {
        return Err(PlayerError::NoAudioFormats);
    }

    let supported: Vec<&AdaptiveFormat> = audio_only
        .iter()
        .copied()
        .filter(|f| {
            let (_, codec) = parse_mime_codec(f.mime_type.as_deref());
            is_decoder_supported_codec(codec) && !excluded_codecs.contains(&codec)
        })
        .collect();

    if supported.is_empty() {
        let first_mime = audio_only[0]
            .mime_type
            .clone()
            .unwrap_or_else(|| "unknown".into());
        return Err(PlayerError::UnsupportedCodec(first_mime));
    }

    let mut ranked = supported;
    ranked.sort_by_key(|f| {
        let bitrate = f.average_bitrate.or(f.bitrate).unwrap_or(0);
        let kbps = (bitrate / 1000) as u32;
        let under_cap = max_kbps.is_none_or(|cap| kbps <= cap);
        let (_, codec) = parse_mime_codec(f.mime_type.as_deref());
        let codec_bonus = match codec {
            AudioCodec::Flac | AudioCodec::Alac => 4,
            AudioCodec::Opus => 3,
            AudioCodec::Aac | AudioCodec::M4a => 2,
            AudioCodec::Vorbis => 1,
            _ => 0,
        };
        (under_cap, codec_bonus, bitrate)
    });

    Ok(ranked.into_iter().last().unwrap())
}

/// Converts an `AdaptiveFormat` + `PlayerResponse` into accurate `AudioStreamMeta` without fabricating fields.
pub fn format_to_audio_meta(format: &AdaptiveFormat, response: &PlayerResponse) -> AudioStreamMeta {
    let (mime_type, codec) = parse_mime_codec(format.mime_type.as_deref());
    let bitrate_kbps = format
        .average_bitrate
        .or(format.bitrate)
        .map(|b| (b / 1000) as u32);
    let sample_rate_hz = format
        .audio_sample_rate
        .as_deref()
        .and_then(|s| s.trim().parse::<u32>().ok());
    let content_length = format
        .content_length
        .as_deref()
        .and_then(|s| s.trim().parse::<u64>().ok());
    let duration_secs = format
        .approx_duration_ms
        .as_deref()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .map(|ms| ms / 1000.0)
        .or_else(|| {
            response
                .video_details
                .as_ref()
                .and_then(|v| v.length_seconds.as_deref())
                .and_then(|s| s.trim().parse::<f64>().ok())
        });
    let loudness_db = format.loudness_db.or_else(|| {
        response
            .player_config
            .as_ref()
            .and_then(|p| p.audio_config.as_ref())
            .and_then(|a| a.loudness_db)
    });
    let is_live = response
        .video_details
        .as_ref()
        .and_then(|v| v.is_live_content)
        .unwrap_or(false);

    AudioStreamMeta {
        mime_type,
        codec,
        bitrate_kbps,
        sample_rate_hz,
        bit_depth: None, // Lossy adaptive formats do not have fixed PCM bit depth
        channels: format.audio_channels,
        duration_secs,
        content_length,
        seekable: !is_live,
        loudness_db,
        is_atmos: codec.is_atmos(),
        is_hi_res: false,
        quality_label: format.audio_quality.clone(),
    }
}

/// Checks `playabilityStatus` from `/player` response.
pub fn validate_playability(response: &PlayerResponse) -> Result<(), PlayerError> {
    let Some(ps) = &response.playability_status else {
        return Ok(());
    };
    let status = ps.status.as_deref().unwrap_or("OK");
    if status.eq_ignore_ascii_case("OK") {
        return Ok(());
    }
    Err(PlayerError::PlayabilityRefused {
        status: status.to_string(),
        reason: ps.reason.clone().unwrap_or_else(|| "Unplayable".into()),
    })
}

pub fn build_player_media_headers(
    client: super::models::PlayerClientKind,
) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    headers.insert(
        "User-Agent".to_string(),
        client.media_user_agent().to_string(),
    );
    if client.is_browser_shaped() {
        headers.insert(
            "Origin".to_string(),
            "https://music.youtube.com".to_string(),
        );
        headers.insert(
            "Referer".to_string(),
            "https://music.youtube.com/".to_string(),
        );
    }
    headers
}
