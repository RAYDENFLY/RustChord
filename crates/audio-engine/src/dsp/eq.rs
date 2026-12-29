use crate::dsp::biquad::{BiquadCoeffs, BiquadState, FilterType};

pub const NUM_EQ_BANDS: usize = 10;
pub const GRAPHIC_EQ_CENTERS_HZ: [f32; NUM_EQ_BANDS] = [
    31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];
pub const GRAPHIC_EQ_DEFAULT_Q: f32 = 1.41;
const MAX_DSP_CHANNELS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EqMode {
    #[default]
    Parametric,
    Graphic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EqPreset {
    #[default]
    Flat,
    BassGentle,
    BassStrong,
    BassReducer,
    Vocal,
    Pop,
    Rock,
    HipHop,
    Electronic,
    Acoustic,
    Jazz,
    Classical,
    TrebleGentle,
    Night,
    Podcast,
    TameVShape,
    Custom,
}

impl EqPreset {
    pub fn all() -> &'static [EqPreset] {
        &[
            Self::Flat,
            Self::BassGentle,
            Self::BassStrong,
            Self::BassReducer,
            Self::Vocal,
            Self::Pop,
            Self::Rock,
            Self::HipHop,
            Self::Electronic,
            Self::Acoustic,
            Self::Jazz,
            Self::Classical,
            Self::TrebleGentle,
            Self::Night,
            Self::Podcast,
            Self::TameVShape,
            Self::Custom,
        ]
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Flat => "Flat",
            Self::BassGentle => "Bass Halus",
            Self::BassStrong => "Bass Kuat",
            Self::BassReducer => "Pengurang Bass",
            Self::Vocal => "Vokal",
            Self::Pop => "Pop",
            Self::Rock => "Rock",
            Self::HipHop => "Hip-Hop / R&B",
            Self::Electronic => "Elektronik / EDM",
            Self::Acoustic => "Akustik",
            Self::Jazz => "Jazz",
            Self::Classical => "Klasik",
            Self::TrebleGentle => "Treble Halus",
            Self::Night => "Malam / Volume Rendah",
            Self::Podcast => "Podcast / Suara",
            Self::TameVShape => "V-Shape Jinakkan",
            Self::Custom => "Kustom",
        }
    }

    pub fn from_label(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "flat" => Some(Self::Flat),
            "bass halus" | "bass_gentle" | "warm" => Some(Self::BassGentle),
            "bass kuat" | "bass_strong" | "bass boost" | "bass_boost" => Some(Self::BassStrong),
            "pengurang bass" | "bass_reducer" => Some(Self::BassReducer),
            "vokal" | "vocal" => Some(Self::Vocal),
            "pop" | "balanced" => Some(Self::Pop),
            "rock" => Some(Self::Rock),
            "hip-hop / r&b" | "hip-hop" | "hip_hop" => Some(Self::HipHop),
            "elektronik / edm" | "elektronik" | "edm" | "electronic" => Some(Self::Electronic),
            "akustik" | "acoustic" => Some(Self::Acoustic),
            "jazz" => Some(Self::Jazz),
            "klasik" | "classical" => Some(Self::Classical),
            "treble halus" | "treble_gentle" | "bright" => Some(Self::TrebleGentle),
            "malam / volume rendah" | "malam" | "night" | "loudness" => Some(Self::Night),
            "podcast / suara" | "podcast" | "treble reduction" | "treble_reduction" => {
                Some(Self::Podcast)
            }
            "v-shape jinakkan" | "tame_vshape" => Some(Self::TameVShape),
            "kustom" | "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    pub fn from_genre_tag(genre: &str) -> Option<Self> {
        let g = genre.trim().to_ascii_lowercase();
        if g.contains("rock") || g.contains("metal") || g.contains("punk") {
            Some(Self::Rock)
        } else if g.contains("pop") {
            Some(Self::Pop)
        } else if g.contains("hip") || g.contains("rap") || g.contains("r&b") || g.contains("rnb") {
            Some(Self::HipHop)
        } else if g.contains("edm")
            || g.contains("electro")
            || g.contains("house")
            || g.contains("techno")
        {
            Some(Self::Electronic)
        } else if g.contains("acoustic") || g.contains("folk") {
            Some(Self::Acoustic)
        } else if g.contains("jazz") || g.contains("blues") {
            Some(Self::Jazz)
        } else if g.contains("classic") || g.contains("orchestra") {
            Some(Self::Classical)
        } else if g.contains("podcast") || g.contains("speech") || g.contains("talk") {
            Some(Self::Podcast)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EqBandConfig {
    pub enabled: bool,
    pub filter_type: FilterType,
    pub frequency_hz: f32,
    pub gain_db: f32,
    pub q: f32,
}

impl EqBandConfig {
    pub fn clamped(mut self) -> Self {
        self.frequency_hz = self.frequency_hz.clamp(10.0, 22_000.0);
        self.gain_db = self.gain_db.clamp(-24.0, 24.0);
        self.q = self.q.clamp(0.1, 24.0);
        self
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EqConfig {
    pub enabled: bool,
    pub mode: EqMode,
    pub preset: EqPreset,
    pub preamp_db: f32,
    pub auto_preamp: bool,
    pub bands: [EqBandConfig; NUM_EQ_BANDS],
}

impl Default for EqConfig {
    fn default() -> Self {
        Self::from_preset(EqPreset::Flat)
    }
}

impl EqConfig {
    pub fn from_preset(preset: EqPreset) -> Self {
        let gains: [f32; NUM_EQ_BANDS] = match preset {
            EqPreset::Flat | EqPreset::Custom => [0.0; NUM_EQ_BANDS],
            EqPreset::BassGentle => [4.0, 3.5, 2.5, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            EqPreset::BassStrong => [6.0, 5.5, 4.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            EqPreset::BassReducer => [-5.0, -4.0, -2.5, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            EqPreset::Vocal => [-2.0, -1.5, -1.0, 0.0, 1.0, 2.0, 3.0, 2.0, 1.0, 0.0],
            EqPreset::Pop => [-1.0, 0.0, 1.5, 2.5, 2.0, 0.0, -0.5, -1.0, 0.5, 1.0],
            EqPreset::Rock => [4.0, 3.0, 1.5, 0.0, -1.0, -0.5, 1.5, 3.0, 3.5, 3.0],
            EqPreset::HipHop => [5.0, 4.5, 3.0, 1.0, 0.0, 0.5, 0.0, 1.0, 1.5, 2.0],
            EqPreset::Electronic => [4.5, 3.5, 1.0, 0.0, -1.5, 0.0, 1.0, 3.0, 3.5, 3.0],
            EqPreset::Acoustic => [2.0, 2.0, 1.5, 1.0, 1.5, 1.0, 2.0, 2.5, 2.0, 1.0],
            EqPreset::Jazz => [2.5, 2.0, 1.0, 1.5, -1.0, -1.0, 0.0, 1.0, 2.0, 2.5],
            EqPreset::Classical => [1.0, 1.0, 0.0, 0.0, 0.0, 0.0, -0.5, 1.0, 2.0, 2.5],
            EqPreset::TrebleGentle => [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 4.0],
            EqPreset::Night => [5.0, 4.0, 2.0, 0.0, 0.0, 0.0, 0.0, 1.5, 3.0, 4.0],
            EqPreset::Podcast => [-4.0, -3.0, -1.0, 1.0, 2.5, 3.0, 3.0, 1.0, -1.0, -2.0],
            EqPreset::TameVShape => [-3.0, -3.0, -2.0, -0.5, 0.0, 0.0, 1.0, 1.5, 1.0, 1.0],
        };

        let bands = std::array::from_fn(|i| {
            let filter_type = if i == 0 {
                FilterType::LowShelf
            } else if i == NUM_EQ_BANDS - 1 {
                FilterType::HighShelf
            } else {
                FilterType::Peaking
            };
            EqBandConfig {
                enabled: true,
                filter_type,
                frequency_hz: GRAPHIC_EQ_CENTERS_HZ[i],
                gain_db: gains[i],
                q: if i == 0 || i == NUM_EQ_BANDS - 1 {
                    0.71
                } else {
                    GRAPHIC_EQ_DEFAULT_Q
                },
            }
        });

        Self {
            enabled: false,
            mode: EqMode::Parametric,
            preset,
            preamp_db: 0.0,
            auto_preamp: true,
            bands,
        }
    }

    /// Switch between Parametric and Graphic mode while preserving current band gains/frequencies
    /// (Graphic mode snaps center frequencies to `GRAPHIC_EQ_CENTERS_HZ` with Peaking Q=1.41 only when requested).
    pub fn set_mode(&mut self, mode: EqMode) {
        self.mode = mode;
    }

    pub fn effective_preamp_db(&self, sample_rate_hz: u32) -> f32 {
        if !self.enabled {
            return 0.0;
        }
        if self.auto_preamp {
            compute_auto_preamp_db(self, sample_rate_hz)
        } else {
            self.preamp_db.clamp(-24.0, 12.0)
        }
    }
}

/// Compute automatic negative preamp headroom (dB) so combined positive EQ boost does not clip.
pub fn compute_auto_preamp_db(cfg: &EqConfig, sample_rate_hz: u32) -> f32 {
    if !cfg.enabled {
        return 0.0;
    }
    let curve = sample_frequency_response_curve(cfg, sample_rate_hz, 64);
    let max_boost = curve.iter().map(|(_, db)| *db).fold(0.0_f32, f32::max);
    if max_boost > 0.05 {
        -max_boost.clamp(0.0, 24.0)
    } else {
        0.0
    }
}

/// Sample the exact combined EQ magnitude response (in dB, excluding preamp) across 20 Hz..20 kHz.
pub fn sample_frequency_response_curve(
    cfg: &EqConfig,
    sample_rate_hz: u32,
    num_points: usize,
) -> Vec<(f32, f32)> {
    let sr = f64::from(sample_rate_hz.max(8_000));
    let n = num_points.max(2);
    let coeffs: Vec<BiquadCoeffs> = cfg
        .bands
        .iter()
        .map(|b| {
            if b.enabled {
                let c = b.clone().clamped();
                BiquadCoeffs::from_rbj(
                    c.filter_type,
                    sr,
                    f64::from(c.frequency_hz),
                    f64::from(c.gain_db),
                    f64::from(c.q),
                )
            } else {
                BiquadCoeffs::bypass()
            }
        })
        .collect();

    let min_log = 20.0_f64.ln();
    let max_log = 20_000.0_f64.min(sr * 0.49).ln();
    (0..n)
        .map(|i| {
            let t = i as f64 / (n - 1) as f64;
            let freq = (min_log + t * (max_log - min_log)).exp();
            let total_db: f64 = coeffs
                .iter()
                .map(|c| c.magnitude_response_db(freq, sr))
                .sum();
            (freq as f32, total_db as f32)
        })
        .collect()
}

/// Parse standard AutoEQ Parametric EQ text format (`Preamp: -X dB`, `Filter N: ON PK Fc X Hz Gain X dB Q X`).
pub fn parse_autoeq_peq(input: &str) -> Result<EqConfig, String> {
    let mut cfg = EqConfig::from_preset(EqPreset::Custom);
    cfg.enabled = true;
    cfg.mode = EqMode::Parametric;
    for b in &mut cfg.bands {
        b.enabled = false;
        b.gain_db = 0.0;
    }

    let mut band_idx = 0usize;
    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Preamp:") {
            let val = rest
                .replace("dB", "")
                .trim()
                .parse::<f32>()
                .map_err(|e| format!("invalid AutoEQ Preamp line '{trimmed}': {e}"))?;
            cfg.preamp_db = val.clamp(-24.0, 12.0);
            cfg.auto_preamp = false;
            continue;
        }
        if trimmed.starts_with("Filter") && band_idx < NUM_EQ_BANDS {
            let tokens: Vec<&str> = trimmed.split_whitespace().collect();
            // Expected tokens: Filter N: ON/OFF TYPE Fc <f> Hz Gain <g> dB Q <q>
            let mut enabled = true;
            let mut filter_type = FilterType::Peaking;
            let mut freq = 1000.0_f32;
            let mut gain = 0.0_f32;
            let mut q = 1.41_f32;

            let mut i = 0;
            while i < tokens.len() {
                match tokens[i] {
                    "ON" => enabled = true,
                    "OFF" => enabled = false,
                    "PK" | "LSC" | "HSC" | "HPQ" | "LPQ" | "NO" => {
                        if let Some(ft) = FilterType::from_label(tokens[i]) {
                            filter_type = ft;
                        }
                    }
                    "Fc" if i + 1 < tokens.len() => {
                        if let Ok(v) = tokens[i + 1].parse::<f32>() {
                            freq = v;
                        }
                        i += 1;
                    }
                    "Gain" if i + 1 < tokens.len() => {
                        if let Ok(v) = tokens[i + 1].parse::<f32>() {
                            gain = v;
                        }
                        i += 1;
                    }
                    "Q" if i + 1 < tokens.len() => {
                        if let Ok(v) = tokens[i + 1].parse::<f32>() {
                            q = v;
                        }
                        i += 1;
                    }
                    _ => {}
                }
                i += 1;
            }
            cfg.bands[band_idx] = EqBandConfig {
                enabled,
                filter_type,
                frequency_hz: freq,
                gain_db: gain,
                q,
            }
            .clamped();
            band_idx += 1;
        }
    }

    if band_idx == 0 {
        return Err("no AutoEQ filter lines found".to_string());
    }
    Ok(cfg)
}

/// Export `EqConfig` to standard AutoEQ Parametric EQ text format.
pub fn export_autoeq_peq(cfg: &EqConfig) -> String {
    let mut out = format!("Preamp: {:.2} dB\n", cfg.preamp_db);
    for (idx, b) in cfg.bands.iter().enumerate() {
        let on_off = if b.enabled { "ON" } else { "OFF" };
        let ft = match b.filter_type {
            FilterType::Peaking => "PK",
            FilterType::LowShelf => "LSC",
            FilterType::HighShelf => "HSC",
            FilterType::HighPass => "HPQ",
            FilterType::LowPass => "LPQ",
            FilterType::BandPass => "BP",
            FilterType::Notch => "NO",
            FilterType::AllPass => "AP",
        };
        out.push_str(&format!(
            "Filter {}: {} {} Fc {:.1} Hz Gain {:.2} dB Q {:.3}\n",
            idx + 1,
            on_off,
            ft,
            b.frequency_hz,
            b.gain_db,
            b.q
        ));
    }
    out
}

/// Real-time 10-band biquad filter bank supporting up to 8 channels with zero allocations.
pub struct BiquadEqBank {
    bands: [[BiquadState; MAX_DSP_CHANNELS]; NUM_EQ_BANDS],
    sample_rate_hz: u32,
}

impl Default for BiquadEqBank {
    fn default() -> Self {
        Self::new(48_000)
    }
}

impl BiquadEqBank {
    pub fn new(sample_rate_hz: u32) -> Self {
        Self {
            bands: std::array::from_fn(|_| std::array::from_fn(|_| BiquadState::default())),
            sample_rate_hz: sample_rate_hz.max(8_000),
        }
    }

    pub fn update_config(&mut self, cfg: &EqConfig, sample_rate_hz: u32) {
        let sr = sample_rate_hz.max(8_000);
        let rate_changed = sr != self.sample_rate_hz;
        self.sample_rate_hz = sr;

        for (b_idx, band_cfg) in cfg.bands.iter().enumerate() {
            let coeffs = if cfg.enabled && band_cfg.enabled {
                let c = band_cfg.clone().clamped();
                BiquadCoeffs::from_rbj(
                    c.filter_type,
                    f64::from(sr),
                    f64::from(c.frequency_hz),
                    f64::from(c.gain_db),
                    f64::from(c.q),
                )
            } else {
                BiquadCoeffs::bypass()
            };

            for ch in &mut self.bands[b_idx] {
                if rate_changed {
                    ch.reset();
                    ch.set_immediate(coeffs);
                } else {
                    ch.set_target(coeffs);
                }
            }
        }
    }

    pub fn reset(&mut self) {
        for band in &mut self.bands {
            for ch in band {
                ch.reset();
            }
        }
    }

    #[inline]
    pub fn process_sample(&mut self, channel: usize, mut x: f64) -> f64 {
        if channel >= MAX_DSP_CHANNELS {
            return x;
        }
        for band in &mut self.bands {
            x = band[channel].process_sample(x);
        }
        x
    }
}
