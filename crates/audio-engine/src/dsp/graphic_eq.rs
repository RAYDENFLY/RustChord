use crate::dsp::apo::{ApoGraphicEqNode, parse_apo_config};
use crate::dsp::biquad::{BiquadCoeffs, BiquadState, FilterType};

const MAX_GEQ_CHANNELS: usize = 8;
const MAX_GEQ_BANDS: usize = 31;

pub const GEQ_15_BANDS_HZ: [f64; 15] = [
    25.0, 40.0, 63.0, 100.0, 160.0, 250.0, 400.0, 630.0, 1000.0, 1600.0, 2500.0, 4000.0, 6300.0,
    10000.0, 16000.0,
];

pub const GEQ_31_BANDS_HZ: [f64; 31] = [
    20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0,
    500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0, 6300.0,
    8000.0, 10000.0, 12500.0, 16000.0, 20000.0,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GraphicEqLayout {
    Band15,
    #[default]
    Band31,
}

impl GraphicEqLayout {
    pub fn centers_hz(self) -> &'static [f64] {
        match self {
            Self::Band15 => &GEQ_15_BANDS_HZ,
            Self::Band31 => &GEQ_31_BANDS_HZ,
        }
    }

    /// Constant-Q peaking Q for smooth ISO octave/third-octave overlap.
    pub fn default_q(self) -> f64 {
        match self {
            Self::Band15 => 2.16,
            Self::Band31 => 4.32,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GraphicEqConfig {
    pub enabled: bool,
    pub layout: GraphicEqLayout,
    pub gains_db: Vec<f64>,
    pub auto_headroom: bool,
    pub manual_preamp_db: Option<f64>,
}

impl Default for GraphicEqConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            layout: GraphicEqLayout::Band31,
            gains_db: vec![0.0; 31],
            auto_headroom: true,
            manual_preamp_db: None,
        }
    }
}

impl GraphicEqConfig {
    /// Interpolate an AutoEQ / Equalizer APO `GraphicEQ:` curve onto 31-band (or 15-band) centers
    /// using log-frequency interpolation.
    pub fn from_points(points: &[(f64, f64)], layout: GraphicEqLayout) -> Self {
        let mut sorted: Vec<(f64, f64)> = points.to_vec();
        sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
        let centers = layout.centers_hz();
        let mut gains_db = Vec::with_capacity(centers.len());
        for &fc in centers {
            let g = interpolate_log_freq(&sorted, fc).clamp(-24.0, 24.0);
            gains_db.push(g);
        }
        Self {
            enabled: true,
            layout,
            gains_db,
            auto_headroom: true,
            manual_preamp_db: None,
        }
    }

    pub fn from_apo_node(node: &ApoGraphicEqNode, layout: GraphicEqLayout) -> Self {
        Self::from_points(&node.points, layout)
    }

    pub fn parse_autoeq_graphic_eq(text: &str, layout: GraphicEqLayout) -> Option<Self> {
        let (cfg, _) = parse_apo_config(text, None);
        cfg.graphic_eqs
            .first()
            .map(|n| Self::from_apo_node(n, layout))
    }

    pub fn has_active_bands(&self) -> bool {
        self.enabled && self.gains_db.iter().any(|&g| g.abs() > 1e-4)
    }
}

fn interpolate_log_freq(sorted: &[(f64, f64)], target_hz: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if target_hz <= sorted[0].0 {
        return sorted[0].1;
    }
    if target_hz >= sorted[sorted.len() - 1].0 {
        return sorted[sorted.len() - 1].1;
    }
    for win in sorted.windows(2) {
        let (f0, g0) = win[0];
        let (f1, g1) = win[1];
        if target_hz >= f0 && target_hz <= f1 {
            let lf0 = f0.max(1.0).ln();
            let lf1 = f1.max(1.0).ln();
            let lt = target_hz.max(1.0).ln();
            let denom = (lf1 - lf0).max(1e-9);
            let t = (lt - lf0) / denom;
            return g0 + (g1 - g0) * t;
        }
    }
    0.0
}

/// Real-time 31-band / 15-band `f64` TDF-II Graphic EQ processor with 30 ms coefficient smoothing.
pub struct GraphicEqProcessor {
    config: GraphicEqConfig,
    sample_rate_hz: u32,
    band_count: usize,
    preamp_lin: f64,
    bands: [[BiquadState; MAX_GEQ_BANDS]; MAX_GEQ_CHANNELS],
}

impl GraphicEqProcessor {
    pub fn new(sample_rate_hz: u32) -> Self {
        Self {
            config: GraphicEqConfig::default(),
            sample_rate_hz: sample_rate_hz.max(8_000),
            band_count: 31,
            preamp_lin: 1.0,
            bands: std::array::from_fn(|_| std::array::from_fn(|_| BiquadState::default())),
        }
    }

    pub fn is_active(&self) -> bool {
        self.config.has_active_bands()
    }

    pub fn update_config(&mut self, cfg: &GraphicEqConfig, sample_rate_hz: u32) {
        let sr = sample_rate_hz.max(8_000);
        self.sample_rate_hz = sr;
        self.config = cfg.clone();

        let centers = cfg.layout.centers_hz();
        let q = cfg.layout.default_q();
        self.band_count = centers.len().min(MAX_GEQ_BANDS);
        let smooth_samples = ((0.030 * f64::from(sr)).round() as u16).clamp(128, 8192);

        let mut band_coeffs = [BiquadCoeffs::bypass(); MAX_GEQ_BANDS];
        for (i, &fc) in centers.iter().take(self.band_count).enumerate() {
            let g = cfg
                .gains_db
                .get(i)
                .copied()
                .unwrap_or(0.0)
                .clamp(-24.0, 24.0);
            band_coeffs[i] = if cfg.enabled && g.abs() > 1e-4 {
                BiquadCoeffs::from_rbj(FilterType::Peaking, f64::from(sr), fc, g, q)
            } else {
                BiquadCoeffs::bypass()
            };
        }

        for ch_bands in &mut self.bands {
            for (i, &c) in band_coeffs.iter().take(self.band_count).enumerate() {
                ch_bands[i].set_target_with_samples(c, smooth_samples);
            }
        }

        let preamp_db = if !cfg.enabled {
            0.0
        } else if cfg.auto_headroom {
            // Measure combined response peak across 20..20000 Hz
            let mut max_db = 0.0_f64;
            for step in 0..256 {
                let freq = 20.0 * (1000.0_f64).powf(step as f64 / 255.0);
                let mut sum_db = 0.0_f64;
                for c in band_coeffs.iter().take(self.band_count) {
                    sum_db += c.magnitude_response_db(freq, f64::from(sr));
                }
                max_db = max_db.max(sum_db);
            }
            if max_db > 0.0 { -max_db } else { 0.0 }
        } else {
            cfg.manual_preamp_db.unwrap_or(0.0)
        };
        self.preamp_lin = 10.0_f64.powf(preamp_db / 20.0);
    }

    pub fn reset(&mut self) {
        for ch in &mut self.bands {
            for b in ch.iter_mut() {
                b.reset();
            }
        }
    }

    pub fn process_interleaved_f64(&mut self, samples: &mut [f64], channels: usize) {
        if !self.is_active() || channels == 0 {
            return;
        }
        let ch = channels.min(MAX_GEQ_CHANNELS);
        let frames = samples.len() / ch;
        for f in 0..frames {
            let base = f * ch;
            for c in 0..ch {
                let mut x = samples[base + c] * self.preamp_lin;
                for b in 0..self.band_count {
                    x = self.bands[c][b].process_sample(x);
                }
                samples[base + c] = x;
            }
        }
    }

    pub fn process_interleaved_f32(&mut self, samples: &mut [f32], channels: usize) {
        if !self.is_active() || channels == 0 {
            return;
        }
        let ch = channels.min(MAX_GEQ_CHANNELS);
        let frames = samples.len() / ch;
        for f in 0..frames {
            let base = f * ch;
            for c in 0..ch {
                let mut x = f64::from(samples[base + c]) * self.preamp_lin;
                for b in 0..self.band_count {
                    x = self.bands[c][b].process_sample(x);
                }
                samples[base + c] = x as f32;
            }
        }
    }
}
