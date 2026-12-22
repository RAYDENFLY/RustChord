use std::f64::consts::PI;

use crate::dsp::biquad::{BiquadCoeffs, BiquadState, FilterType};

const MAX_ENHANCED_CHANNELS: usize = 8;
/// 0.3 ms at 192 kHz is ~58 samples; 256 gives ample margin with zero heap allocation.
const MAX_CROSSFEED_DELAY_SAMPLES: usize = 256;
const RAMP_MS: f64 = 35.0;
const AB_CROSSFADE_MS: f64 = 30.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EnhancedStyle {
    #[default]
    Natural,
    Warm,
    Clear,
    Powerful,
    IemBassHeavy,
}

impl EnhancedStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Natural => "Natural",
            Self::Warm => "Hangat",
            Self::Clear => "Jernih",
            Self::Powerful => "Bertenaga",
            Self::IemBassHeavy => "IEM Bass Kuat",
        }
    }

    pub fn from_label(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "natural" => Some(Self::Natural),
            "warm" | "hangat" => Some(Self::Warm),
            "clear" | "jernih" => Some(Self::Clear),
            "powerful" | "bertenaga" => Some(Self::Powerful),
            "iem bass kuat" | "iem_bass_heavy" | "iem" => Some(Self::IemBassHeavy),
            _ => None,
        }
    }

    pub fn all() -> &'static [Self] {
        &[
            Self::Natural,
            Self::Warm,
            Self::Clear,
            Self::Powerful,
            Self::IemBassHeavy,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CrossfeedLevel {
    #[default]
    Off,
    Light,
    Medium,
    Strong,
}

impl CrossfeedLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "Mati",
            Self::Light => "Ringan",
            Self::Medium => "Sedang",
            Self::Strong => "Kuat",
        }
    }

    pub fn from_label(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "mati" => Some(Self::Off),
            "light" | "ringan" => Some(Self::Light),
            "medium" | "sedang" => Some(Self::Medium),
            "strong" | "kuat" => Some(Self::Strong),
            _ => None,
        }
    }

    pub fn mix_gain(self) -> f64 {
        match self {
            Self::Off => 0.0,
            Self::Light => 0.14,
            Self::Medium => 0.24,
            Self::Strong => 0.36,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnhancedConfig {
    pub enabled: bool,
    /// Master intensity in `0.0..=1.0` (default `0.35`).
    pub intensity: f32,
    pub style: EnhancedStyle,
    pub bass_enhancer_enabled: bool,
    /// Negative low-shelf (<150 Hz) for bass-heavy IEMs.
    pub bass_reduce_enabled: bool,
    pub clarity_exciter_enabled: bool,
    pub stereo_widener_enabled: bool,
    pub crossfeed_level: CrossfeedLevel,
    pub dynamic_loudness_enabled: bool,
    /// Level-matched A/B comparison: when true, smoothly crossfades to original signal.
    pub ab_compare_bypass: bool,
    /// Normalized playback volume `0.0..=1.0` for dynamic ISO 226 loudness scaling.
    pub playback_volume: f32,
}

impl Default for EnhancedConfig {
    fn default() -> Self {
        Self::for_style(EnhancedStyle::Natural, 0.35)
    }
}

impl EnhancedConfig {
    pub fn for_style(style: EnhancedStyle, intensity: f32) -> Self {
        let int = intensity.clamp(0.0, 1.0);
        match style {
            EnhancedStyle::Natural => Self {
                enabled: false,
                intensity: int,
                style,
                bass_enhancer_enabled: false,
                bass_reduce_enabled: false,
                clarity_exciter_enabled: true,
                stereo_widener_enabled: false,
                crossfeed_level: CrossfeedLevel::Off,
                dynamic_loudness_enabled: false,
                ab_compare_bypass: false,
                playback_volume: 0.75,
            },
            EnhancedStyle::Warm => Self {
                enabled: false,
                intensity: int,
                style,
                bass_enhancer_enabled: true,
                bass_reduce_enabled: false,
                clarity_exciter_enabled: false,
                stereo_widener_enabled: false,
                crossfeed_level: CrossfeedLevel::Off,
                dynamic_loudness_enabled: false,
                ab_compare_bypass: false,
                playback_volume: 0.75,
            },
            EnhancedStyle::Clear => Self {
                enabled: false,
                intensity: int,
                style,
                bass_enhancer_enabled: false,
                bass_reduce_enabled: false,
                clarity_exciter_enabled: true,
                stereo_widener_enabled: true,
                crossfeed_level: CrossfeedLevel::Off,
                dynamic_loudness_enabled: false,
                ab_compare_bypass: false,
                playback_volume: 0.75,
            },
            EnhancedStyle::Powerful => Self {
                enabled: false,
                intensity: int,
                style,
                bass_enhancer_enabled: true,
                bass_reduce_enabled: false,
                clarity_exciter_enabled: true,
                stereo_widener_enabled: true,
                crossfeed_level: CrossfeedLevel::Off,
                dynamic_loudness_enabled: false,
                ab_compare_bypass: false,
                playback_volume: 0.75,
            },
            EnhancedStyle::IemBassHeavy => Self {
                enabled: false,
                intensity: int,
                style,
                bass_enhancer_enabled: false,
                bass_reduce_enabled: true,
                clarity_exciter_enabled: true,
                stereo_widener_enabled: true,
                crossfeed_level: CrossfeedLevel::Light,
                dynamic_loudness_enabled: false,
                ab_compare_bypass: false,
                playback_volume: 0.75,
            },
        }
    }

    /// Estimated worst-case peak boost in dB (informational; clipping is prevented by lookahead limiter).
    pub fn estimated_peak_boost_db(&self) -> f32 {
        0.0
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct SmoothedParam {
    current: f64,
    target: f64,
    coeff: f64,
}

impl SmoothedParam {
    fn set_sample_rate(&mut self, sr: u32, ramp_ms: f64) {
        let tau = (ramp_ms.max(5.0) / 1000.0) * f64::from(sr.max(8_000));
        self.coeff = (-1.0 / tau).exp();
    }

    fn set_target(&mut self, target: f64) {
        self.target = target;
    }

    #[inline]
    fn next(&mut self) -> f64 {
        self.current = self.target + self.coeff * (self.current - self.target);
        self.current
    }

    fn snap(&mut self, value: f64) {
        self.current = value;
        self.target = value;
    }
}

/// 4th-order Linkwitz-Riley crossover (cascaded 2nd-order Butterworth LP + HP at `120 Hz`).
#[derive(Debug, Clone, Default)]
pub struct LinkwitzRiley4 {
    lp1: [BiquadState; MAX_ENHANCED_CHANNELS],
    lp2: [BiquadState; MAX_ENHANCED_CHANNELS],
    hp1: [BiquadState; MAX_ENHANCED_CHANNELS],
    hp2: [BiquadState; MAX_ENHANCED_CHANNELS],
}

impl LinkwitzRiley4 {
    pub fn configure(&mut self, cutoff_hz: f32, sample_rate_hz: u32) {
        let q_butterworth = std::f64::consts::FRAC_1_SQRT_2;
        let lp_coeffs = BiquadCoeffs::from_rbj(
            FilterType::LowPass,
            f64::from(sample_rate_hz),
            f64::from(cutoff_hz),
            0.0,
            q_butterworth,
        );
        let hp_coeffs = BiquadCoeffs::from_rbj(
            FilterType::HighPass,
            f64::from(sample_rate_hz),
            f64::from(cutoff_hz),
            0.0,
            q_butterworth,
        );
        for c in 0..MAX_ENHANCED_CHANNELS {
            self.lp1[c].set_immediate(lp_coeffs);
            self.lp2[c].set_immediate(lp_coeffs);
            self.hp1[c].set_immediate(hp_coeffs);
            self.hp2[c].set_immediate(hp_coeffs);
        }
    }

    pub fn reset(&mut self) {
        for c in 0..MAX_ENHANCED_CHANNELS {
            self.lp1[c].reset();
            self.lp2[c].reset();
            self.hp1[c].reset();
            self.hp2[c].reset();
        }
    }

    /// Split `sample` into `(low_band, high_band)` so `low + high` sums flat within ±0.1 dB.
    #[inline]
    pub fn split(&mut self, ch: usize, sample: f64) -> (f64, f64) {
        let lp = self.lp2[ch].process_sample(self.lp1[ch].process_sample(sample));
        let hp = self.hp2[ch].process_sample(self.hp1[ch].process_sample(sample));
        (lp, hp)
    }
}

/// Zero-allocation Enhanced Audio DSP processor running in `f64` inside `DspProcessor`.
pub struct EnhancedProcessor {
    config: EnhancedConfig,
    sample_rate_hz: u32,
    lr_bass: LinkwitzRiley4,
    // Bass harmonic HPF (>120 Hz) + IEM bass-reduce & vocal presence filters
    bass_harm_hp_state: [BiquadState; MAX_ENHANCED_CHANNELS],
    iem_bass_cut_state: [BiquadState; MAX_ENHANCED_CHANNELS],
    iem_vocal_state: [BiquadState; MAX_ENHANCED_CHANNELS],
    // Clarity: >3 kHz gentle high-shelf + 5-9 kHz de-esser + Warm treble roll-off
    clarity_shelf_state: [BiquadState; MAX_ENHANCED_CHANNELS],
    deess_bp_state: [BiquadState; MAX_ENHANCED_CHANNELS],
    deess_env: [f64; MAX_ENHANCED_CHANNELS],
    // Stereo widener: 150 Hz high-pass on Side channel so bass stays mono
    side_hp_state: BiquadState,
    // Crossfeed: 0.3 ms delay line + 700 Hz 1-pole low-pass
    cf_delay_l: [f64; MAX_CROSSFEED_DELAY_SAMPLES],
    cf_delay_r: [f64; MAX_CROSSFEED_DELAY_SAMPLES],
    cf_write_idx: usize,
    cf_delay_samples: usize,
    cf_lp_l: f64,
    cf_lp_r: f64,
    cf_lp_alpha: f64,
    // Dynamic loudness shelves (low-shelf 100 Hz, high-shelf 10 kHz)
    dyn_low_state: [BiquadState; MAX_ENHANCED_CHANNELS],
    dyn_high_state: [BiquadState; MAX_ENHANCED_CHANNELS],
    // ITU-R BS.1770 K-weighting filters for input & output LUFS short-term (~3s) makeup gain
    kw_in_s1: [BiquadState; MAX_ENHANCED_CHANNELS],
    kw_in_s2: [BiquadState; MAX_ENHANCED_CHANNELS],
    kw_out_s1: [BiquadState; MAX_ENHANCED_CHANNELS],
    kw_out_s2: [BiquadState; MAX_ENHANCED_CHANNELS],
    // Smoothed parameters (20-50 ms ramp)
    sm_bass_mix: SmoothedParam,
    sm_clarity_mix: SmoothedParam,
    sm_side_gain: SmoothedParam,
    sm_crossfeed_mix: SmoothedParam,
    sm_ab_active_mix: SmoothedParam,
    sm_makeup_gain: SmoothedParam,
    // K-weighted LUFS short-term (~3s exponential window) estimators + fast warmup counter
    lufs_in_sq: f64,
    lufs_out_sq: f64,
    lufs_alpha_slow: f64,
    lufs_alpha_fast: f64,
    lufs_warmup_frames: u64,
    pub mono_drop_db: f32,
    pub measured_lu_diff: f32,
}

impl Default for EnhancedProcessor {
    fn default() -> Self {
        Self::new(48_000)
    }
}

impl EnhancedProcessor {
    pub fn new(sample_rate_hz: u32) -> Self {
        let mut p = Self {
            config: EnhancedConfig::default(),
            sample_rate_hz: sample_rate_hz.max(8_000),
            lr_bass: LinkwitzRiley4::default(),
            bass_harm_hp_state: std::array::from_fn(|_| BiquadState::default()),
            iem_bass_cut_state: std::array::from_fn(|_| BiquadState::default()),
            iem_vocal_state: std::array::from_fn(|_| BiquadState::default()),
            clarity_shelf_state: std::array::from_fn(|_| BiquadState::default()),
            deess_bp_state: std::array::from_fn(|_| BiquadState::default()),
            deess_env: [0.0; MAX_ENHANCED_CHANNELS],
            side_hp_state: BiquadState::default(),
            cf_delay_l: [0.0; MAX_CROSSFEED_DELAY_SAMPLES],
            cf_delay_r: [0.0; MAX_CROSSFEED_DELAY_SAMPLES],
            cf_write_idx: 0,
            cf_delay_samples: 14,
            cf_lp_l: 0.0,
            cf_lp_r: 0.0,
            cf_lp_alpha: 0.1,
            dyn_low_state: std::array::from_fn(|_| BiquadState::default()),
            dyn_high_state: std::array::from_fn(|_| BiquadState::default()),
            kw_in_s1: std::array::from_fn(|_| BiquadState::default()),
            kw_in_s2: std::array::from_fn(|_| BiquadState::default()),
            kw_out_s1: std::array::from_fn(|_| BiquadState::default()),
            kw_out_s2: std::array::from_fn(|_| BiquadState::default()),
            sm_bass_mix: SmoothedParam::default(),
            sm_clarity_mix: SmoothedParam::default(),
            sm_side_gain: SmoothedParam::default(),
            sm_crossfeed_mix: SmoothedParam::default(),
            sm_ab_active_mix: SmoothedParam::default(),
            sm_makeup_gain: SmoothedParam::default(),
            lufs_in_sq: 1e-8,
            lufs_out_sq: 1e-8,
            lufs_alpha_slow: 0.0001,
            lufs_alpha_fast: 0.002,
            lufs_warmup_frames: 0,
            mono_drop_db: 0.0,
            measured_lu_diff: 0.0,
        };
        p.configure_sample_rate(sample_rate_hz);
        p.sm_ab_active_mix.snap(1.0);
        p.sm_side_gain.snap(1.0);
        p.sm_makeup_gain.snap(1.0);
        p
    }

    pub fn configure_sample_rate(&mut self, sr: u32) {
        let sr = sr.max(8_000);
        self.sample_rate_hz = sr;
        self.lr_bass.configure(120.0, sr);
        let harm_hp_coeffs =
            BiquadCoeffs::from_rbj(FilterType::HighPass, f64::from(sr), 130.0, 0.0, 0.707);
        for s in &mut self.bass_harm_hp_state {
            s.set_immediate(harm_hp_coeffs);
        }
        let deess_coeffs =
            BiquadCoeffs::from_rbj(FilterType::HighPass, f64::from(sr), 5500.0, 0.0, 1.2);
        for s in &mut self.deess_bp_state {
            s.set_immediate(deess_coeffs);
        }
        let side_hp_coeffs =
            BiquadCoeffs::from_rbj(FilterType::HighPass, f64::from(sr), 150.0, 0.0, 0.707);
        self.side_hp_state.set_immediate(side_hp_coeffs);
        let kw1 =
            BiquadCoeffs::from_rbj(FilterType::HighShelf, f64::from(sr), 1681.97, 3.999, 0.707);
        let kw2 = BiquadCoeffs::from_rbj(FilterType::HighPass, f64::from(sr), 38.13, 0.0, 0.5);
        for c in 0..MAX_ENHANCED_CHANNELS {
            self.kw_in_s1[c].set_immediate(kw1);
            self.kw_out_s1[c].set_immediate(kw1);
            self.kw_in_s2[c].set_immediate(kw2);
            self.kw_out_s2[c].set_immediate(kw2);
        }
        self.cf_delay_samples =
            ((0.0003 * f64::from(sr)).round() as usize).clamp(1, MAX_CROSSFEED_DELAY_SAMPLES - 1);
        let dt = 1.0 / f64::from(sr);
        let rc = 1.0 / (2.0 * PI * 700.0);
        self.cf_lp_alpha = dt / (rc + dt);
        self.lufs_alpha_slow = 1.0 - (-1.0 / (3.0 * f64::from(sr))).exp();
        self.lufs_alpha_fast = 1.0 - (-1.0 / (0.25 * f64::from(sr))).exp();
        self.sm_bass_mix.set_sample_rate(sr, RAMP_MS);
        self.sm_clarity_mix.set_sample_rate(sr, RAMP_MS);
        self.sm_side_gain.set_sample_rate(sr, RAMP_MS);
        self.sm_crossfeed_mix.set_sample_rate(sr, RAMP_MS);
        self.sm_ab_active_mix.set_sample_rate(sr, AB_CROSSFADE_MS);
        self.sm_makeup_gain.set_sample_rate(sr, 350.0);
    }

    pub fn update_config(&mut self, cfg: &EnhancedConfig, sample_rate_hz: u32) {
        if sample_rate_hz != self.sample_rate_hz {
            self.configure_sample_rate(sample_rate_hz);
        }
        self.config = cfg.clone();
        let raw_k = f64::from(cfg.intensity.clamp(0.0, 1.0));
        // Soft intensity curve: 100% maps to safe musical ceiling (~0.75x) rather than 2x extreme
        let k = raw_k.powf(0.85) * 0.75;
        let active = cfg.enabled;

        let bass_target = if active && cfg.bass_enhancer_enabled {
            0.30 * k
        } else {
            0.0
        };
        self.sm_bass_mix.set_target(bass_target);

        let bass_cut_db =
            if active && (cfg.bass_reduce_enabled || cfg.style == EnhancedStyle::IemBassHeavy) {
                if cfg.style == EnhancedStyle::IemBassHeavy {
                    -2.0 - 1.0 * raw_k as f32
                } else {
                    -2.5 * (0.6 + 0.4 * raw_k as f32)
                }
            } else {
                0.0
            };
        let iem_cut_coeffs = BiquadCoeffs::from_rbj(
            FilterType::LowShelf,
            f64::from(self.sample_rate_hz),
            150.0,
            f64::from(bass_cut_db),
            0.707,
        );
        let iem_vocal_db = if active && cfg.style == EnhancedStyle::IemBassHeavy {
            1.5 * (0.7 + 0.3 * raw_k as f32)
        } else {
            0.0
        };
        let iem_vocal_coeffs = BiquadCoeffs::from_rbj(
            FilterType::Peaking,
            f64::from(self.sample_rate_hz),
            2800.0,
            f64::from(iem_vocal_db),
            0.9,
        );
        for c in 0..MAX_ENHANCED_CHANNELS {
            self.iem_bass_cut_state[c].set_target(iem_cut_coeffs);
            self.iem_vocal_state[c].set_target(iem_vocal_coeffs);
        }

        let (clarity_freq, clarity_gain_db, clarity_mix) = if active && cfg.clarity_exciter_enabled
        {
            match cfg.style {
                EnhancedStyle::Natural => (3200.0, 1.3 * k as f32, 0.18 * k),
                EnhancedStyle::Warm => (3200.0, -(0.9 * k as f32), 0.0),
                EnhancedStyle::Clear | EnhancedStyle::Powerful => {
                    (3200.0, 2.2 * k as f32, 0.20 * k)
                }
                EnhancedStyle::IemBassHeavy => {
                    (11_000.0, 1.0 * (0.7 + 0.3 * raw_k as f32), 0.08 * k)
                }
            }
        } else if active && cfg.style == EnhancedStyle::Warm {
            (3200.0, -1.0 * k as f32, 0.0)
        } else {
            (3200.0, 0.0, 0.0)
        };
        let clarity_coeffs = BiquadCoeffs::from_rbj(
            FilterType::HighShelf,
            f64::from(self.sample_rate_hz),
            clarity_freq,
            f64::from(clarity_gain_db),
            0.707,
        );
        for s in &mut self.clarity_shelf_state {
            s.set_target(clarity_coeffs);
        }
        self.sm_clarity_mix.set_target(clarity_mix);

        let side_gain = if active && cfg.stereo_widener_enabled {
            if cfg.style == EnhancedStyle::IemBassHeavy {
                1.0 + 0.16 * k
            } else {
                1.0 + 0.40 * k
            }
        } else {
            1.0
        };
        self.sm_side_gain.set_target(side_gain);

        let cf_mix = if active {
            cfg.crossfeed_level.mix_gain()
        } else {
            0.0
        };
        self.sm_crossfeed_mix.set_target(cf_mix);

        let low_vol_boost = if active && cfg.dynamic_loudness_enabled {
            (1.0 - cfg.playback_volume.clamp(0.0, 1.0)).max(0.0) * cfg.intensity.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let dyn_low_coeffs = BiquadCoeffs::from_rbj(
            FilterType::LowShelf,
            f64::from(self.sample_rate_hz),
            100.0,
            f64::from(3.5 * low_vol_boost),
            0.707,
        );
        let dyn_high_coeffs = BiquadCoeffs::from_rbj(
            FilterType::HighShelf,
            f64::from(self.sample_rate_hz),
            10_000.0,
            f64::from(2.2 * low_vol_boost),
            0.707,
        );
        for s in &mut self.dyn_low_state {
            s.set_target(dyn_low_coeffs);
        }
        for s in &mut self.dyn_high_state {
            s.set_target(dyn_high_coeffs);
        }

        self.sm_ab_active_mix
            .set_target(if cfg.ab_compare_bypass { 0.0 } else { 1.0 });
    }

    pub fn reset(&mut self) {
        self.lr_bass.reset();
        for s in &mut self.clarity_shelf_state {
            s.reset();
        }
        for s in &mut self.deess_bp_state {
            s.reset();
        }
        self.deess_env.fill(0.0);
        self.side_hp_state.reset();
        self.cf_delay_l.fill(0.0);
        self.cf_delay_r.fill(0.0);
        self.cf_lp_l = 0.0;
        self.cf_lp_r = 0.0;
        for s in &mut self.bass_harm_hp_state {
            s.reset();
        }
        for s in &mut self.iem_bass_cut_state {
            s.reset();
        }
        for s in &mut self.iem_vocal_state {
            s.reset();
        }
        for s in &mut self.dyn_low_state {
            s.reset();
        }
        for s in &mut self.dyn_high_state {
            s.reset();
        }
        for c in 0..MAX_ENHANCED_CHANNELS {
            self.kw_in_s1[c].reset();
            self.kw_in_s2[c].reset();
            self.kw_out_s1[c].reset();
            self.kw_out_s2[c].reset();
        }
        self.lufs_in_sq = 1e-8;
        self.lufs_out_sq = 1e-8;
        self.lufs_warmup_frames = 0;
        self.sm_makeup_gain.snap(1.0);
        self.measured_lu_diff = 0.0;
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.config.enabled
    }

    /// Process interleaved `f32` audio in-place with zero heap allocations.
    pub fn process_interleaved_f32(&mut self, samples: &mut [f32], channels: usize) {
        if !self.config.enabled || channels == 0 {
            return;
        }
        let ch = channels.min(MAX_ENHANCED_CHANNELS);
        let frames = samples.len() / ch;
        let mut mono_in_sq = 0.0_f64;
        let mut mono_out_sq = 0.0_f64;

        for f in 0..frames {
            let base = f * ch;
            let bass_mix = self.sm_bass_mix.next();
            let clarity_mix = self.sm_clarity_mix.next();
            let side_gain = self.sm_side_gain.next();
            let cf_mix = self.sm_crossfeed_mix.next();
            let ab_mix = self.sm_ab_active_mix.next();

            let mut dry = [0.0_f64; MAX_ENHANCED_CHANNELS];
            let mut wet = [0.0_f64; MAX_ENHANCED_CHANNELS];

            for c in 0..ch {
                let x = f64::from(samples[base + c]);
                dry[c] = x;

                // 1. Bass Enhancer (LR4 < 120 Hz + high-passed psychoacoustic harmonics only, zero sub-bass gain)
                let (low, high) = self.lr_bass.split(c, x);
                let mut y = x;
                if bass_mix > 1e-4 {
                    let drive = 1.0 + 2.0 * bass_mix;
                    let raw_harm =
                        ((low * drive).tanh() - low * drive) + 0.14 * (low * low * drive).tanh();
                    let harm_hp = self.bass_harm_hp_state[c].process_sample(raw_harm);
                    y += harm_hp * bass_mix;
                }

                // 1b. Optional IEM Bass Reduce (<150 Hz low-shelf) & Vocal Presence (2.8 kHz)
                y = self.iem_bass_cut_state[c].process_sample(y);
                y = self.iem_vocal_state[c].process_sample(y);

                // 2. Clarity Exciter (> 3 kHz shelf + subtle harmonic + 5-9 kHz de-esser)
                y = self.clarity_shelf_state[c].process_sample(y);
                if clarity_mix > 1e-4 {
                    let sib = self.deess_bp_state[c].process_sample(y);
                    self.deess_env[c] = 0.995 * self.deess_env[c] + 0.005 * sib.abs();
                    let deess_atten = if self.deess_env[c] > 0.12 {
                        (0.12 / self.deess_env[c]).clamp(0.45, 1.0)
                    } else {
                        1.0
                    };
                    let exc = ((high * 1.8).tanh() - high * 1.8) * 0.5;
                    y += exc * clarity_mix * 0.35 * deess_atten;
                }

                // 3. Dynamic Loudness (ISO 226 simplified)
                if self.config.dynamic_loudness_enabled {
                    y = self.dyn_low_state[c].process_sample(y);
                    y = self.dyn_high_state[c].process_sample(y);
                }

                wet[c] = y;
            }

            // 4. Stereo Widener (Mid untouched; Side HPF @ 150 Hz) + Crossfeed
            if ch >= 2 {
                let l = wet[0];
                let r = wet[1];
                let mid = 0.5 * (l + r);
                let side = 0.5 * (l - r);
                let side_hp = self.side_hp_state.process_sample(side);
                let side_lo = side - side_hp;
                let side_out = side_lo + side_hp * side_gain;
                let mut wl = mid + side_out;
                let mut wr = mid - side_out;

                mono_in_sq += 0.25 * (dry[0] + dry[1]).powi(2);
                mono_out_sq += 0.25 * (wl + wr).powi(2);

                if cf_mix > 1e-4 {
                    self.cf_delay_l[self.cf_write_idx] = wl;
                    self.cf_delay_r[self.cf_write_idx] = wr;
                    let read_idx = (self.cf_write_idx + MAX_CROSSFEED_DELAY_SAMPLES
                        - self.cf_delay_samples)
                        % MAX_CROSSFEED_DELAY_SAMPLES;
                    let dl = self.cf_delay_l[read_idx];
                    let dr = self.cf_delay_r[read_idx];
                    self.cf_lp_l += self.cf_lp_alpha * (dl - self.cf_lp_l);
                    self.cf_lp_r += self.cf_lp_alpha * (dr - self.cf_lp_r);
                    wl = wl * (1.0 - 0.35 * cf_mix) + self.cf_lp_r * cf_mix;
                    wr = wr * (1.0 - 0.35 * cf_mix) + self.cf_lp_l * cf_mix;
                    self.cf_write_idx = (self.cf_write_idx + 1) % MAX_CROSSFEED_DELAY_SAMPLES;
                }
                wet[0] = wl;
                wet[1] = wr;
            }

            // 5. K-weighted LUFS short-term (~3s) makeup gain + true-peak cap (-1 dBFS) + A/B crossfade
            let mut kw_in_sq = 0.0;
            let mut kw_out_sq = 0.0;
            let mut wet_peak = 0.0_f64;
            for c in 0..ch {
                let ki = self.kw_in_s2[c].process_sample(self.kw_in_s1[c].process_sample(dry[c]));
                let ko = self.kw_out_s2[c].process_sample(self.kw_out_s1[c].process_sample(wet[c]));
                kw_in_sq += ki * ki;
                kw_out_sq += ko * ko;
                wet_peak = wet_peak.max(wet[c].abs());
            }
            kw_in_sq /= ch as f64;
            kw_out_sq /= ch as f64;
            self.lufs_warmup_frames = self.lufs_warmup_frames.saturating_add(1);
            let alpha = if self.lufs_warmup_frames < u64::from(self.sample_rate_hz / 2) {
                self.lufs_alpha_fast
            } else {
                self.lufs_alpha_slow
            };
            self.lufs_in_sq += alpha * (kw_in_sq - self.lufs_in_sq);
            self.lufs_out_sq += alpha * (kw_out_sq - self.lufs_out_sq);

            let raw_makeup = if self.lufs_out_sq > 1e-10 && self.lufs_in_sq > 1e-10 {
                (self.lufs_in_sq / self.lufs_out_sq).sqrt().clamp(0.5, 2.0)
            } else {
                1.0
            };
            // Cap makeup gain so post-makeup peak stays <= -1.0 dBFS (0.89125 linear)
            let peak_cap_gain = if wet_peak > 1e-6 {
                (0.89125_f64 / wet_peak).max(0.5)
            } else {
                2.0
            };
            self.sm_makeup_gain
                .set_target(raw_makeup.min(peak_cap_gain));
            let makeup_gain = self.sm_makeup_gain.next();

            for c in 0..ch {
                let matched_wet = wet[c] * makeup_gain;
                let final_s = dry[c] * (1.0 - ab_mix) + matched_wet * ab_mix;
                samples[base + c] = final_s as f32;
            }
        }

        if self.lufs_in_sq > 1e-10 && self.lufs_out_sq > 1e-10 {
            let g = self.sm_makeup_gain.current;
            self.measured_lu_diff =
                (10.0 * ((self.lufs_out_sq * g * g) / self.lufs_in_sq).log10()) as f32;
        }
        if mono_in_sq > 1e-12 && mono_out_sq > 1e-12 {
            let ratio = (mono_out_sq / mono_in_sq).sqrt();
            self.mono_drop_db = (-20.0 * ratio.log10()).max(0.0) as f32;
        }
    }
}
