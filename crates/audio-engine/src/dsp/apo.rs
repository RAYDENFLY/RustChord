use std::collections::HashSet;
use std::f64::consts::PI;

use crate::dsp::biquad::{BiquadCoeffs, BiquadState, CascadeTopology, FilterType};

const MAX_APO_CHANNELS: usize = 8;
const MAX_DELAY_FRAMES: usize = 96_000; // 500 ms @ 192 kHz

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChannelTarget {
    #[default]
    All,
    Left,
    Right,
    Mid,
    Side,
    Mono,
    Mask(u8),
}

impl ChannelTarget {
    pub fn from_tokens(tokens: &[&str]) -> Option<Self> {
        if tokens.is_empty() {
            return None;
        }
        if tokens.len() == 1 {
            match tokens[0].trim().to_ascii_uppercase().as_str() {
                "ALL" => return Some(Self::All),
                "L" | "LEFT" | "1" => return Some(Self::Left),
                "R" | "RIGHT" | "2" => return Some(Self::Right),
                "M" | "MID" => return Some(Self::Mid),
                "S" | "SIDE" => return Some(Self::Side),
                "MONO" => return Some(Self::Mono),
                _ => {}
            }
        }
        let mut mask = 0u8;
        for tok in tokens {
            if let Some(idx) = channel_name_to_index(tok) {
                if idx < 8 {
                    mask |= 1 << idx;
                }
            } else if tok.trim().eq_ignore_ascii_case("ALL") {
                return Some(Self::All);
            } else {
                return None;
            }
        }
        if mask == 0 {
            None
        } else if mask == 0b01 {
            Some(Self::Left)
        } else if mask == 0b10 {
            Some(Self::Right)
        } else {
            Some(Self::Mask(mask))
        }
    }

    pub fn to_apo_string(self) -> String {
        match self {
            Self::All => "all".to_string(),
            Self::Left => "L".to_string(),
            Self::Right => "R".to_string(),
            Self::Mid => "M".to_string(),
            Self::Side => "S".to_string(),
            Self::Mono => "Mono".to_string(),
            Self::Mask(mask) => {
                let names = ["L", "R", "C", "LFE", "RL", "RR", "SL", "SR"];
                let mut parts = Vec::new();
                for (i, name) in names.iter().enumerate() {
                    if (mask & (1 << i)) != 0 {
                        parts.push(*name);
                    }
                }
                if parts.is_empty() {
                    "all".to_string()
                } else {
                    parts.join(" ")
                }
            }
        }
    }

    pub fn matches_channel_index(self, ch_idx: usize, total_channels: usize) -> bool {
        match self {
            Self::All | Self::Mono => true,
            Self::Left => ch_idx == 0,
            Self::Right => ch_idx == 1 || (total_channels == 1 && ch_idx == 0),
            Self::Mid | Self::Side => false, // Handled in M/S domain
            Self::Mask(mask) => ch_idx < 8 && (mask & (1 << ch_idx)) != 0,
        }
    }
}

fn channel_name_to_index(tok: &str) -> Option<usize> {
    match tok.trim().to_ascii_uppercase().as_str() {
        "L" | "LEFT" | "1" => Some(0),
        "R" | "RIGHT" | "2" => Some(1),
        "C" | "CENTER" | "3" => Some(2),
        "LFE" | "SUB" | "4" => Some(3),
        "RL" | "BL" | "5" => Some(4),
        "RR" | "BR" | "6" => Some(5),
        "SL" | "7" => Some(6),
        "SR" | "8" => Some(7),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApoFilterKind {
    Peaking,
    LowShelf,
    HighShelf,
    LowShelfSlope,
    HighShelfSlope,
    LowPass,
    HighPass,
    LowPassOrder {
        topology: CascadeTopology,
        order: u8,
    },
    HighPassOrder {
        topology: CascadeTopology,
        order: u8,
    },
    BandPass,
    Notch,
    AllPass,
}

impl ApoFilterKind {
    pub fn to_apo_code(self) -> String {
        match self {
            Self::Peaking => "PK".to_string(),
            Self::LowShelf => "LSC".to_string(),
            Self::HighShelf => "HSC".to_string(),
            Self::LowShelfSlope => "LS".to_string(),
            Self::HighShelfSlope => "HS".to_string(),
            Self::LowPass => "LPQ".to_string(),
            Self::HighPass => "HPQ".to_string(),
            Self::LowPassOrder { topology, order } => match topology {
                CascadeTopology::Butterworth => format!("BW{order}LP"),
                CascadeTopology::LinkwitzRiley => format!("LR{order}LP"),
                CascadeTopology::Bessel => format!("BESSEL{order}LP"),
            },
            Self::HighPassOrder { topology, order } => match topology {
                CascadeTopology::Butterworth => format!("BW{order}HP"),
                CascadeTopology::LinkwitzRiley => format!("LR{order}HP"),
                CascadeTopology::Bessel => format!("BESSEL{order}HP"),
            },
            Self::BandPass => "BP".to_string(),
            Self::Notch => "NO".to_string(),
            Self::AllPass => "AP".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ApoFilterNode {
    pub enabled: bool,
    pub channel: ChannelTarget,
    pub kind: ApoFilterKind,
    pub freq_hz: f64,
    pub gain_db: f64,
    pub q: f64,
    pub bw_oct: Option<f64>,
    /// Slope in dB/oct (e.g. 6.0 or 12.0) or RBJ S when using `LS`/`HS`/`LSC dB`.
    pub slope_db: Option<f64>,
}

impl ApoFilterNode {
    pub fn to_biquad_sections(&self, sample_rate_hz: f64) -> Vec<BiquadCoeffs> {
        if !self.enabled {
            return Vec::new();
        }
        let q_eff = if let Some(bw) = self.bw_oct {
            BiquadCoeffs::q_from_bandwidth_oct(bw, self.freq_hz, sample_rate_hz)
        } else {
            self.q
        };
        match self.kind {
            ApoFilterKind::Peaking => vec![BiquadCoeffs::from_rbj(
                FilterType::Peaking,
                sample_rate_hz,
                self.freq_hz,
                self.gain_db,
                q_eff,
            )],
            ApoFilterKind::LowShelf => vec![BiquadCoeffs::from_rbj(
                FilterType::LowShelf,
                sample_rate_hz,
                self.freq_hz,
                self.gain_db,
                q_eff,
            )],
            ApoFilterKind::HighShelf => vec![BiquadCoeffs::from_rbj(
                FilterType::HighShelf,
                sample_rate_hz,
                self.freq_hz,
                self.gain_db,
                q_eff,
            )],
            ApoFilterKind::LowShelfSlope => {
                let s = self
                    .slope_db
                    .map(|db| (db / 12.0).clamp(0.05, 2.0))
                    .unwrap_or(1.0);
                vec![BiquadCoeffs::from_shelf_slope(
                    false,
                    sample_rate_hz,
                    self.freq_hz,
                    self.gain_db,
                    s,
                )]
            }
            ApoFilterKind::HighShelfSlope => {
                let s = self
                    .slope_db
                    .map(|db| (db / 12.0).clamp(0.05, 2.0))
                    .unwrap_or(1.0);
                vec![BiquadCoeffs::from_shelf_slope(
                    true,
                    sample_rate_hz,
                    self.freq_hz,
                    self.gain_db,
                    s,
                )]
            }
            ApoFilterKind::LowPass => vec![BiquadCoeffs::from_rbj(
                FilterType::LowPass,
                sample_rate_hz,
                self.freq_hz,
                0.0,
                q_eff,
            )],
            ApoFilterKind::HighPass => vec![BiquadCoeffs::from_rbj(
                FilterType::HighPass,
                sample_rate_hz,
                self.freq_hz,
                0.0,
                q_eff,
            )],
            ApoFilterKind::LowPassOrder { topology, order } => {
                BiquadCoeffs::cascade_sections(topology, false, order, sample_rate_hz, self.freq_hz)
            }
            ApoFilterKind::HighPassOrder { topology, order } => {
                BiquadCoeffs::cascade_sections(topology, true, order, sample_rate_hz, self.freq_hz)
            }
            ApoFilterKind::BandPass => vec![BiquadCoeffs::from_rbj(
                FilterType::BandPass,
                sample_rate_hz,
                self.freq_hz,
                0.0,
                q_eff,
            )],
            ApoFilterKind::Notch => vec![BiquadCoeffs::from_rbj(
                FilterType::Notch,
                sample_rate_hz,
                self.freq_hz,
                0.0,
                q_eff,
            )],
            ApoFilterKind::AllPass => vec![BiquadCoeffs::from_rbj(
                FilterType::AllPass,
                sample_rate_hz,
                self.freq_hz,
                0.0,
                q_eff,
            )],
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ApoPreampNode {
    pub channel: ChannelTarget,
    pub gain_db: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ApoDelayNode {
    pub channel: ChannelTarget,
    pub value: f64,
    pub is_samples: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ApoCopyNode {
    pub dst_channel: usize,
    /// Linear combination of `(gain, src_channel_index)`.
    pub terms: Vec<(f64, usize)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ApoGraphicEqNode {
    pub channel: ChannelTarget,
    pub points: Vec<(f64, f64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseWarning {
    pub line: usize,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ApoConfig {
    pub preamps: Vec<ApoPreampNode>,
    pub auto_headroom: bool,
    pub manual_preamp_db: Option<f64>,
    pub filters: Vec<ApoFilterNode>,
    pub delays: Vec<ApoDelayNode>,
    pub copies: Vec<ApoCopyNode>,
    pub graphic_eqs: Vec<ApoGraphicEqNode>,
    pub includes: Vec<String>,
}

impl ApoConfig {
    pub fn has_active_processing(&self) -> bool {
        let has_preamp = self.preamps.iter().any(|p| p.gain_db.abs() > 1e-6)
            || self.manual_preamp_db.is_some_and(|g| g.abs() > 1e-6);
        let has_filter = self.filters.iter().any(|f| f.enabled);
        let has_delay = self.delays.iter().any(|d| d.value > 0.0);
        let has_copy = !self.copies.is_empty();
        has_preamp || has_filter || has_delay || has_copy
    }
}

/// Evaluate exact combined magnitude response in dB at `freq_hz` for `channel_idx` (or `All`).
pub fn eval_apo_response_db(
    cfg: &ApoConfig,
    sample_rate_hz: u32,
    freq_hz: f64,
    target_match: impl Fn(ChannelTarget) -> bool,
) -> f64 {
    let sr = f64::from(sample_rate_hz.max(8_000));
    let mut db = 0.0_f64;
    for f in &cfg.filters {
        if f.enabled && target_match(f.channel) {
            for sec in f.to_biquad_sections(sr) {
                db += sec.magnitude_response_db(freq_hz, sr);
            }
        }
    }
    db
}

/// Compute automatic negative headroom preamp from the combined frequency response peak
/// across 20 Hz..=20 kHz (plus every filter center frequency), NOT naive sum of gains.
pub fn compute_apo_auto_headroom_db(cfg: &ApoConfig, sample_rate_hz: u32) -> f64 {
    let mut freqs = Vec::with_capacity(280);
    for i in 0..256 {
        let t = i as f64 / 255.0;
        freqs.push(20.0 * (1000.0_f64).powf(t));
    }
    for f in &cfg.filters {
        if f.enabled {
            freqs.push(f.freq_hz.clamp(20.0, 20_000.0));
        }
    }
    let mut max_peak = 0.0_f64;
    for &freq in &freqs {
        let l_db = eval_apo_response_db(cfg, sample_rate_hz, freq, |c| {
            matches!(
                c,
                ChannelTarget::All | ChannelTarget::Left | ChannelTarget::Mono
            ) || matches!(c, ChannelTarget::Mask(m) if (m & 1) != 0)
        });
        let r_db = eval_apo_response_db(cfg, sample_rate_hz, freq, |c| {
            matches!(
                c,
                ChannelTarget::All | ChannelTarget::Right | ChannelTarget::Mono
            ) || matches!(c, ChannelTarget::Mask(m) if (m & 2) != 0)
        });
        let m_db = eval_apo_response_db(cfg, sample_rate_hz, freq, |c| {
            matches!(c, ChannelTarget::Mid)
        });
        let s_db = eval_apo_response_db(cfg, sample_rate_hz, freq, |c| {
            matches!(c, ChannelTarget::Side)
        });
        max_peak = max_peak.max(l_db).max(r_db).max(m_db).max(s_db);
    }
    if max_peak > 0.0 { -max_peak } else { 0.0 }
}

/// Parse an Equalizer APO configuration string (with optional `Include:` resolver).
pub type ApoIncludeResolver<'a> = &'a dyn Fn(&str) -> Result<String, String>;

/// Unrecognized or malformed lines produce readable `ParseWarning` entries with line numbers.
pub fn parse_apo_config(
    text: &str,
    include_resolver: Option<ApoIncludeResolver<'_>>,
) -> (ApoConfig, Vec<ParseWarning>) {
    let mut cfg = ApoConfig::default();
    let mut warnings = Vec::new();
    let mut visited = HashSet::new();
    parse_apo_recursive(
        text,
        include_resolver,
        &mut cfg,
        &mut warnings,
        &mut visited,
        0,
    );
    (cfg, warnings)
}

fn parse_apo_recursive(
    text: &str,
    include_resolver: Option<ApoIncludeResolver<'_>>,
    cfg: &mut ApoConfig,
    warnings: &mut Vec<ParseWarning>,
    visited: &mut HashSet<String>,
    depth: usize,
) {
    let mut current_channel = ChannelTarget::All;
    for (idx, raw_line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((cmd_raw, rest_raw)) = line.split_once(':') else {
            warnings.push(ParseWarning {
                line: line_no,
                message: format!("Baris tidak dikenali (tanpa ':'): {line}"),
            });
            continue;
        };
        let cmd = cmd_raw.trim();
        let rest = rest_raw.trim();

        if cmd.eq_ignore_ascii_case("Preamp") {
            let val_str = rest.split_whitespace().next().unwrap_or("");
            match val_str.parse::<f64>() {
                Ok(db) if db.is_finite() => {
                    cfg.preamps.push(ApoPreampNode {
                        channel: current_channel,
                        gain_db: db.clamp(-48.0, 24.0),
                    });
                }
                _ => warnings.push(ParseWarning {
                    line: line_no,
                    message: format!("Nilai Preamp tidak valid: '{rest}'"),
                }),
            }
        } else if cmd.eq_ignore_ascii_case("Channel") {
            let tokens: Vec<&str> = rest.split_whitespace().collect();
            match ChannelTarget::from_tokens(&tokens) {
                Some(ch) => current_channel = ch,
                None => warnings.push(ParseWarning {
                    line: line_no,
                    message: format!("Target Channel tidak valid: '{rest}'"),
                }),
            }
        } else if cmd.eq_ignore_ascii_case("Delay") {
            let parts: Vec<&str> = rest.split_whitespace().collect();
            if let Some(Ok(val)) = parts.first().map(|s| s.parse::<f64>()) {
                let is_samples = parts
                    .get(1)
                    .is_some_and(|u| u.to_ascii_lowercase().starts_with("sample"));
                if val.is_finite() && val >= 0.0 {
                    cfg.delays.push(ApoDelayNode {
                        channel: current_channel,
                        value: val,
                        is_samples,
                    });
                } else {
                    warnings.push(ParseWarning {
                        line: line_no,
                        message: format!("Nilai Delay harus >= 0: '{rest}'"),
                    });
                }
            } else {
                warnings.push(ParseWarning {
                    line: line_no,
                    message: format!("Sintaks Delay tidak valid: '{rest}'"),
                });
            }
        } else if cmd.eq_ignore_ascii_case("Copy") {
            if let Some(node) = parse_copy_expr(rest) {
                cfg.copies.push(node);
            } else {
                warnings.push(ParseWarning {
                    line: line_no,
                    message: format!("Sintaks Copy tidak valid: '{rest}'"),
                });
            }
        } else if cmd.eq_ignore_ascii_case("GraphicEQ") {
            let mut pts = Vec::new();
            for pair in rest.split(';') {
                let p = pair.trim();
                if p.is_empty() {
                    continue;
                }
                let nums: Vec<&str> = p.split_whitespace().collect();
                if nums.len() >= 2
                    && let (Ok(freq), Ok(gain)) = (nums[0].parse::<f64>(), nums[1].parse::<f64>())
                    && freq.is_finite()
                    && gain.is_finite()
                {
                    pts.push((freq.clamp(10.0, 24_000.0), gain.clamp(-24.0, 24.0)));
                }
            }
            if pts.is_empty() {
                warnings.push(ParseWarning {
                    line: line_no,
                    message: format!(
                        "GraphicEQ tidak memiliki pasangan frekuensi/gain valid: '{rest}'"
                    ),
                });
            } else {
                cfg.graphic_eqs.push(ApoGraphicEqNode {
                    channel: current_channel,
                    points: pts,
                });
            }
        } else if cmd.eq_ignore_ascii_case("Include") {
            let path = rest.trim_matches('"').trim();
            if path.is_empty() {
                warnings.push(ParseWarning {
                    line: line_no,
                    message: "Include kosong".to_string(),
                });
                continue;
            }
            cfg.includes.push(path.to_string());
            if depth >= 8 {
                warnings.push(ParseWarning {
                    line: line_no,
                    message: format!("Kedalaman Include melebihi batas (8): '{path}'"),
                });
            } else if !visited.insert(path.to_string()) {
                warnings.push(ParseWarning {
                    line: line_no,
                    message: format!("Siklus Include terdeteksi: '{path}'"),
                });
            } else if let Some(resolver) = include_resolver {
                match resolver(path) {
                    Ok(inc_text) => parse_apo_recursive(
                        &inc_text,
                        include_resolver,
                        cfg,
                        warnings,
                        visited,
                        depth + 1,
                    ),
                    Err(e) => warnings.push(ParseWarning {
                        line: line_no,
                        message: format!("Gagal memuat Include '{path}': {e}"),
                    }),
                }
            }
        } else if cmd
            .split_whitespace()
            .next()
            .is_some_and(|w| w.eq_ignore_ascii_case("Filter"))
        {
            match parse_apo_filter_line(rest, current_channel) {
                Ok(node) => cfg.filters.push(node),
                Err(msg) => warnings.push(ParseWarning {
                    line: line_no,
                    message: msg,
                }),
            }
        } else {
            warnings.push(ParseWarning {
                line: line_no,
                message: format!("Perintah tidak didukung '{cmd}' diabaikan"),
            });
        }
    }
}

fn parse_copy_expr(rest: &str) -> Option<ApoCopyNode> {
    let (lhs, rhs) = rest.split_once('=')?;
    let dst_channel = channel_name_to_index(lhs.trim())?;
    let mut terms = Vec::new();
    for raw_term in rhs.split('+') {
        let t = raw_term.trim();
        if t.is_empty() {
            continue;
        }
        if let Some((g_str, ch_str)) = t.split_once('*') {
            let g = g_str.trim().parse::<f64>().ok()?;
            let ch = channel_name_to_index(ch_str.trim())?;
            terms.push((g, ch));
        } else {
            let ch = channel_name_to_index(t)?;
            terms.push((1.0, ch));
        }
    }
    if terms.is_empty() {
        None
    } else {
        Some(ApoCopyNode { dst_channel, terms })
    }
}

fn parse_apo_filter_line(rest: &str, channel: ChannelTarget) -> Result<ApoFilterNode, String> {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.is_empty() {
        return Err("Baris Filter kosong".to_string());
    }
    let mut i = 0usize;
    let enabled = if tokens[i].eq_ignore_ascii_case("ON") {
        i += 1;
        true
    } else if tokens[i].eq_ignore_ascii_case("OFF") {
        i += 1;
        false
    } else {
        true
    };
    if i >= tokens.len() {
        return Err("Tipe Filter tidak ditemukan".to_string());
    }
    let kind_tok = tokens[i].to_ascii_uppercase();
    i += 1;

    let mut slope_db: Option<f64> = None;
    // Handle optional "6 dB" / "12 dB" modifier right after LSC/HSC/LP/HP
    if i + 1 < tokens.len()
        && tokens[i + 1].eq_ignore_ascii_case("dB")
        && let Ok(s_val) = tokens[i].parse::<f64>()
    {
        slope_db = Some(s_val);
        i += 2;
    }

    let kind = match kind_tok.as_str() {
        "PK" | "PEQ" => ApoFilterKind::Peaking,
        "LSC" => {
            if slope_db.is_some() {
                ApoFilterKind::LowShelfSlope
            } else {
                ApoFilterKind::LowShelf
            }
        }
        "LS" => ApoFilterKind::LowShelfSlope,
        "HSC" => {
            if slope_db.is_some() {
                ApoFilterKind::HighShelfSlope
            } else {
                ApoFilterKind::HighShelf
            }
        }
        "HS" => ApoFilterKind::HighShelfSlope,
        "LP" | "LPQ" => {
            if slope_db.is_some_and(|s| (s - 6.0).abs() < 0.5) {
                ApoFilterKind::LowPassOrder {
                    topology: CascadeTopology::Butterworth,
                    order: 1,
                }
            } else {
                ApoFilterKind::LowPass
            }
        }
        "HP" | "HPQ" => {
            if slope_db.is_some_and(|s| (s - 6.0).abs() < 0.5) {
                ApoFilterKind::HighPassOrder {
                    topology: CascadeTopology::Butterworth,
                    order: 1,
                }
            } else {
                ApoFilterKind::HighPass
            }
        }
        "BP" => ApoFilterKind::BandPass,
        "NO" => ApoFilterKind::Notch,
        "AP" => ApoFilterKind::AllPass,
        other => {
            if let Some(k) = parse_order_filter_code(other) {
                k
            } else {
                return Err(format!("Tipe filter tidak dikenal: '{kind_tok}'"));
            }
        }
    };

    let mut freq_hz: Option<f64> = None;
    let mut gain_db = 0.0_f64;
    let mut q = std::f64::consts::FRAC_1_SQRT_2;
    let mut bw_oct: Option<f64> = None;

    while i < tokens.len() {
        let key = tokens[i].to_ascii_uppercase();
        if key == "FC" && i + 1 < tokens.len() {
            freq_hz = tokens[i + 1].parse::<f64>().ok();
            i += 2;
            if i < tokens.len() && tokens[i].eq_ignore_ascii_case("Hz") {
                i += 1;
            }
        } else if key == "GAIN" && i + 1 < tokens.len() {
            if let Ok(g) = tokens[i + 1].parse::<f64>() {
                gain_db = g;
            }
            i += 2;
            if i < tokens.len() && tokens[i].eq_ignore_ascii_case("dB") {
                i += 1;
            }
        } else if key == "Q" && i + 1 < tokens.len() {
            if let Ok(qv) = tokens[i + 1].parse::<f64>() {
                q = qv.clamp(0.1, 24.0);
            }
            i += 2;
        } else if key == "BW" && i + 2 < tokens.len() && tokens[i + 1].eq_ignore_ascii_case("Oct") {
            if let Ok(bw) = tokens[i + 2].parse::<f64>() {
                bw_oct = Some(bw.clamp(0.05, 8.0));
            }
            i += 3;
        } else if key == "S" && i + 1 < tokens.len() {
            if let Ok(sv) = tokens[i + 1].parse::<f64>() {
                slope_db = Some(sv * 12.0);
            }
            i += 2;
        } else {
            i += 1;
        }
    }

    let fc = freq_hz.ok_or_else(|| format!("Frekuensi (Fc) hilang pada Filter: '{rest}'"))?;
    if !fc.is_finite() || fc <= 0.0 {
        return Err(format!("Frekuensi Fc tidak valid: {fc}"));
    }

    Ok(ApoFilterNode {
        enabled,
        channel,
        kind,
        freq_hz: fc.clamp(10.0, 24_000.0),
        gain_db: gain_db.clamp(-24.0, 24.0),
        q,
        bw_oct,
        slope_db,
    })
}

fn parse_order_filter_code(code: &str) -> Option<ApoFilterKind> {
    let (topology, rest) = if let Some(r) = code.strip_prefix("BW") {
        (CascadeTopology::Butterworth, r)
    } else if let Some(r) = code.strip_prefix("LR") {
        (CascadeTopology::LinkwitzRiley, r)
    } else {
        let r = code.strip_prefix("BESSEL")?;
        (CascadeTopology::Bessel, r)
    };
    let (order_str, is_hp) = if let Some(o) = rest.strip_suffix("LP") {
        (o, false)
    } else {
        let o = rest.strip_suffix("HP")?;
        (o, true)
    };
    let order = order_str.parse::<u8>().ok()?.clamp(1, 8);
    Some(if is_hp {
        ApoFilterKind::HighPassOrder { topology, order }
    } else {
        ApoFilterKind::LowPassOrder { topology, order }
    })
}

/// Export an `ApoConfig` back into standard Equalizer APO configuration text.
pub fn export_apo_config(cfg: &ApoConfig) -> String {
    let mut lines = Vec::new();
    let mut last_channel = ChannelTarget::All;

    for p in &cfg.preamps {
        if p.channel != last_channel {
            lines.push(format!("Channel: {}", p.channel.to_apo_string()));
            last_channel = p.channel;
        }
        lines.push(format!("Preamp: {:.2} dB", p.gain_db));
    }

    for (idx, f) in cfg.filters.iter().enumerate() {
        if f.channel != last_channel {
            lines.push(format!("Channel: {}", f.channel.to_apo_string()));
            last_channel = f.channel;
        }
        let state = if f.enabled { "ON" } else { "OFF" };
        let code = f.kind.to_apo_code();
        let mut s = format!(
            "Filter {}: {} {} Fc {:.1} Hz",
            idx + 1,
            state,
            code,
            f.freq_hz
        );
        match f.kind {
            ApoFilterKind::Peaking
            | ApoFilterKind::LowShelf
            | ApoFilterKind::HighShelf
            | ApoFilterKind::LowShelfSlope
            | ApoFilterKind::HighShelfSlope => {
                s.push_str(&format!(" Gain {:.2} dB", f.gain_db));
            }
            _ => {}
        }
        if let Some(bw) = f.bw_oct {
            s.push_str(&format!(" BW Oct {bw:.3}"));
        } else if let Some(sl) = f.slope_db {
            s.push_str(&format!(" S {:.3}", sl / 12.0));
        } else {
            s.push_str(&format!(" Q {:.3}", f.q));
        }
        lines.push(s);
    }

    for d in &cfg.delays {
        if d.channel != last_channel {
            lines.push(format!("Channel: {}", d.channel.to_apo_string()));
            last_channel = d.channel;
        }
        if d.is_samples {
            lines.push(format!("Delay: {:.0} samples", d.value));
        } else {
            lines.push(format!("Delay: {:.3} ms", d.value));
        }
    }

    for c in &cfg.copies {
        let names = ["L", "R", "C", "LFE", "RL", "RR", "SL", "SR"];
        let dst = names.get(c.dst_channel).copied().unwrap_or("L");
        let rhs: Vec<String> = c
            .terms
            .iter()
            .map(|(g, idx)| {
                let src = names.get(*idx).copied().unwrap_or("L");
                if (*g - 1.0).abs() < 1e-6 {
                    src.to_string()
                } else {
                    format!("{g:.4}*{src}")
                }
            })
            .collect();
        lines.push(format!("Copy: {dst}={}", rhs.join("+")));
    }

    for geq in &cfg.graphic_eqs {
        if geq.channel != last_channel {
            lines.push(format!("Channel: {}", geq.channel.to_apo_string()));
            last_channel = geq.channel;
        }
        let pts: Vec<String> = geq
            .points
            .iter()
            .map(|(f, g)| format!("{f:.1} {g:.2}"))
            .collect();
        lines.push(format!("GraphicEQ: {}", pts.join("; ")));
    }

    lines.join("\n")
}

/// Parse AutoEQ `ParametricEQ.txt` (identical syntax to Equalizer APO Preamp + Filter lines).
pub fn parse_autoeq_peq(text: &str) -> (ApoConfig, Vec<ParseWarning>) {
    parse_apo_config(text, None)
}

/// Export an `ApoConfig` in AutoEQ `ParametricEQ.txt` format.
pub fn export_autoeq_peq(cfg: &ApoConfig, sample_rate_hz: u32) -> String {
    let preamp = if cfg.auto_headroom {
        compute_apo_auto_headroom_db(cfg, sample_rate_hz)
    } else {
        cfg.manual_preamp_db
            .unwrap_or_else(|| cfg.preamps.first().map(|p| p.gain_db).unwrap_or(0.0))
    };
    let mut lines = vec![format!("Preamp: {:.1} dB", preamp)];
    for (idx, f) in cfg.filters.iter().enumerate() {
        let state = if f.enabled { "ON" } else { "OFF" };
        let code = match f.kind {
            ApoFilterKind::Peaking => "PK",
            ApoFilterKind::LowShelf | ApoFilterKind::LowShelfSlope => "LSC",
            ApoFilterKind::HighShelf | ApoFilterKind::HighShelfSlope => "HSC",
            _ => "PK",
        };
        lines.push(format!(
            "Filter {}: {} {} Fc {:.0} Hz Gain {:.1} dB Q {:.2}",
            idx + 1,
            state,
            code,
            f.freq_hz,
            f.gain_db,
            f.q
        ));
    }
    lines.join("\n")
}

/// Export an `ApoConfig` in Room EQ Wizard (REW) filter text format.
pub fn export_rew_filters(cfg: &ApoConfig) -> String {
    let mut lines = vec!["Equaliser: Generic".to_string()];
    for (idx, f) in cfg.filters.iter().enumerate() {
        let state = if f.enabled { "ON " } else { "OFF" };
        let code = f.kind.to_apo_code();
        lines.push(format!(
            "Filter {:>2}: {} {:<4} Fc {:>7.1} Hz  Gain {:>6.2} dB  Q {:>6.3}",
            idx + 1,
            state,
            code,
            f.freq_hz,
            f.gain_db,
            f.q
        ));
    }
    lines.join("\n")
}

struct DelayLineF64 {
    buf: Vec<f64>,
    write_idx: usize,
    delay_samples: usize,
}

impl DelayLineF64 {
    fn new(delay_samples: usize) -> Self {
        let cap = (delay_samples + 1).min(MAX_DELAY_FRAMES + 1);
        Self {
            buf: vec![0.0; cap],
            write_idx: 0,
            delay_samples: delay_samples.min(MAX_DELAY_FRAMES),
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        if self.delay_samples == 0 || self.buf.is_empty() {
            return x;
        }
        let cap = self.buf.len();
        let read_idx = (self.write_idx + cap - self.delay_samples) % cap;
        let y = self.buf[read_idx];
        self.buf[self.write_idx] = x;
        self.write_idx = (self.write_idx + 1) % cap;
        y
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.write_idx = 0;
    }
}

struct CompiledStage {
    channel: ChannelTarget,
    per_ch_states: [BiquadState; MAX_APO_CHANNELS],
}

/// Real-time `f64` Transposed Direct Form II Equalizer APO filter/preamp/delay/copy engine.
pub struct ApoFilterEngine {
    config: ApoConfig,
    sample_rate_hz: u32,
    global_preamp_lin: f64,
    ch_preamp_lin: [f64; MAX_APO_CHANNELS],
    mid_preamp_lin: f64,
    side_preamp_lin: f64,
    stages: Vec<CompiledStage>,
    has_mid_side: bool,
    delays: [Option<DelayLineF64>; MAX_APO_CHANNELS],
}

impl ApoFilterEngine {
    pub fn new(sample_rate_hz: u32) -> Self {
        Self {
            config: ApoConfig::default(),
            sample_rate_hz: sample_rate_hz.max(8_000),
            global_preamp_lin: 1.0,
            ch_preamp_lin: [1.0; MAX_APO_CHANNELS],
            mid_preamp_lin: 1.0,
            side_preamp_lin: 1.0,
            stages: Vec::new(),
            has_mid_side: false,
            delays: std::array::from_fn(|_| None),
        }
    }

    pub fn is_active(&self) -> bool {
        self.config.has_active_processing()
    }

    pub fn update_config(&mut self, cfg: &ApoConfig, sample_rate_hz: u32) {
        let sr = sample_rate_hz.max(8_000);
        self.sample_rate_hz = sr;
        self.config = cfg.clone();

        let smooth_samples = ((0.030 * f64::from(sr)).round() as u16).clamp(128, 8192);

        // Preamp: auto headroom or manual/parsed
        let mut base_db = if cfg.auto_headroom {
            compute_apo_auto_headroom_db(cfg, sr)
        } else {
            cfg.manual_preamp_db.unwrap_or(0.0)
        };
        let mut ch_db = [0.0_f64; MAX_APO_CHANNELS];
        let mut mid_db = 0.0_f64;
        let mut side_db = 0.0_f64;
        for p in &cfg.preamps {
            match p.channel {
                ChannelTarget::All | ChannelTarget::Mono => base_db += p.gain_db,
                ChannelTarget::Left => ch_db[0] += p.gain_db,
                ChannelTarget::Right => ch_db[1] += p.gain_db,
                ChannelTarget::Mid => mid_db += p.gain_db,
                ChannelTarget::Side => side_db += p.gain_db,
                ChannelTarget::Mask(m) => {
                    for (idx, slot) in ch_db.iter_mut().enumerate() {
                        if (m & (1 << idx)) != 0 {
                            *slot += p.gain_db;
                        }
                    }
                }
            }
        }
        self.global_preamp_lin = 10.0_f64.powf(base_db / 20.0);
        for (i, &db) in ch_db.iter().enumerate() {
            self.ch_preamp_lin[i] = 10.0_f64.powf(db / 20.0);
        }
        self.mid_preamp_lin = 10.0_f64.powf(mid_db / 20.0);
        self.side_preamp_lin = 10.0_f64.powf(side_db / 20.0);

        // Compile biquad sections
        let mut target_sections: Vec<(ChannelTarget, BiquadCoeffs)> = Vec::new();
        let mut has_ms = mid_db.abs() > 1e-6 || side_db.abs() > 1e-6;
        for f in &cfg.filters {
            if !f.enabled {
                continue;
            }
            if matches!(f.channel, ChannelTarget::Mid | ChannelTarget::Side) {
                has_ms = true;
            }
            for coeffs in f.to_biquad_sections(f64::from(sr)) {
                target_sections.push((f.channel, coeffs));
            }
        }
        self.has_mid_side = has_ms;

        if self.stages.len() != target_sections.len() {
            self.stages
                .resize_with(target_sections.len(), || CompiledStage {
                    channel: ChannelTarget::All,
                    per_ch_states: std::array::from_fn(|_| BiquadState::default()),
                });
        }
        for (stage, (ch_target, coeffs)) in self.stages.iter_mut().zip(target_sections) {
            stage.channel = ch_target;
            for st in &mut stage.per_ch_states {
                st.set_target_with_samples(coeffs, smooth_samples);
            }
        }

        // Delays
        let mut ch_delay_samples = [0usize; MAX_APO_CHANNELS];
        for d in &cfg.delays {
            let samp = if d.is_samples {
                d.value.round() as usize
            } else {
                (d.value * 0.001 * f64::from(sr)).round() as usize
            };
            for (c, slot) in ch_delay_samples.iter_mut().enumerate() {
                if d.channel.matches_channel_index(c, MAX_APO_CHANNELS) {
                    *slot = (*slot).saturating_add(samp);
                }
            }
        }
        for (c, &samp) in ch_delay_samples.iter().enumerate() {
            if samp == 0 {
                self.delays[c] = None;
            } else if self.delays[c]
                .as_ref()
                .is_none_or(|dl| dl.delay_samples != samp)
            {
                self.delays[c] = Some(DelayLineF64::new(samp));
            }
        }
    }

    pub fn reset(&mut self) {
        for stage in &mut self.stages {
            for st in &mut stage.per_ch_states {
                st.reset();
            }
        }
        for dl in self.delays.iter_mut().flatten() {
            dl.reset();
        }
    }

    /// Process interleaved `f64` samples in-place with zero allocations.
    pub fn process_interleaved_f64(&mut self, samples: &mut [f64], channels: usize) {
        if !self.is_active() || channels == 0 {
            return;
        }
        let ch = channels.min(MAX_APO_CHANNELS);
        let frames = samples.len() / ch;
        let has_copy = !self.config.copies.is_empty();

        for f in 0..frames {
            let base = f * ch;
            // 1. Copy matrix (if any)
            if has_copy {
                let mut tmp = [0.0_f64; MAX_APO_CHANNELS];
                tmp[..ch].copy_from_slice(&samples[base..base + ch]);
                for c in &self.config.copies {
                    if c.dst_channel < ch {
                        let mut acc = 0.0;
                        for &(g, src) in &c.terms {
                            if src < ch {
                                acc += g * tmp[src];
                            }
                        }
                        samples[base + c.dst_channel] = acc;
                    }
                }
            }

            // 2. Global + per-channel preamp + standard channel filters
            for c in 0..ch {
                let mut x = samples[base + c] * self.global_preamp_lin * self.ch_preamp_lin[c];
                for stage in &mut self.stages {
                    if stage.channel.matches_channel_index(c, ch) {
                        x = stage.per_ch_states[c].process_sample(x);
                    }
                }
                samples[base + c] = x;
            }

            // 3. Mid / Side processing (for stereo or multi-channel L/R pair)
            if self.has_mid_side && ch >= 2 {
                let l = samples[base];
                let r = samples[base + 1];
                let mut mid = 0.5 * (l + r) * self.mid_preamp_lin;
                let mut side = 0.5 * (l - r) * self.side_preamp_lin;
                for stage in &mut self.stages {
                    match stage.channel {
                        ChannelTarget::Mid => mid = stage.per_ch_states[0].process_sample(mid),
                        ChannelTarget::Side => side = stage.per_ch_states[1].process_sample(side),
                        _ => {}
                    }
                }
                samples[base] = mid + side;
                samples[base + 1] = mid - side;
            }

            // 4. Per-channel Delay
            for c in 0..ch {
                if let Some(dl) = self.delays[c].as_mut() {
                    samples[base + c] = dl.process(samples[base + c]);
                }
            }
        }
    }

    /// Process interleaved `f32` samples in `f64` internal precision.
    pub fn process_interleaved_f32(&mut self, samples: &mut [f32], channels: usize) {
        if !self.is_active() || channels == 0 {
            return;
        }
        let ch = channels.min(MAX_APO_CHANNELS);
        let frames = samples.len() / ch;
        let mut frame_f64 = [0.0_f64; MAX_APO_CHANNELS];
        for f in 0..frames {
            let base = f * ch;
            for c in 0..ch {
                frame_f64[c] = f64::from(samples[base + c]);
            }
            self.process_interleaved_f64(&mut frame_f64[..ch], ch);
            for c in 0..ch {
                samples[base + c] = frame_f64[c] as f32;
            }
        }
    }
}

/// Analytical magnitude response of a single biquad section at `freq_hz` (`|H(e^{j*w})|` in dB).
pub fn analytical_biquad_db(coeffs: BiquadCoeffs, freq_hz: f64, sr_hz: f64) -> f64 {
    let w = 2.0 * PI * freq_hz / sr_hz;
    let cw = w.cos();
    let sw = w.sin();
    let c2w = (2.0 * w).cos();
    let s2w = (2.0 * w).sin();
    let nr = coeffs.b0 + coeffs.b1 * cw + coeffs.b2 * c2w;
    let ni = -(coeffs.b1 * sw + coeffs.b2 * s2w);
    let dr = 1.0 + coeffs.a1 * cw + coeffs.a2 * c2w;
    let di = -(coeffs.a1 * sw + coeffs.a2 * s2w);
    10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di).max(1e-30))
        .max(1e-24)
        .log10()
}
