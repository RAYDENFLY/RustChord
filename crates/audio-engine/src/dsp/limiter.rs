#[derive(Debug, Clone, PartialEq)]
pub struct LimiterConfig {
    pub enabled: bool,
    /// Ceiling / threshold in dBFS (`-12.0..=0.0`, default `-0.3`).
    pub ceiling_db: f32,
    /// Attack time in milliseconds (`0.1..=20.0`, default `1.0`).
    pub attack_ms: f32,
    /// Release time in milliseconds (`10.0..=500.0`, default `80.0`).
    pub release_ms: f32,
}

impl Default for LimiterConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            ceiling_db: -0.3,
            attack_ms: 1.0,
            release_ms: 80.0,
        }
    }
}

/// Smooth envelope-following peak limiter preventing harsh digital clipping without pumping.
pub struct PeakLimiter {
    envelope: f64,
    ceiling_lin: f64,
    attack_coeff: f64,
    release_coeff: f64,
    last_gain_reduction_db: f32,
    enabled: bool,
}

impl Default for PeakLimiter {
    fn default() -> Self {
        let mut s = Self {
            envelope: 0.0,
            ceiling_lin: 10.0_f64.powf(-0.3 / 20.0),
            attack_coeff: 0.0,
            release_coeff: 0.0,
            last_gain_reduction_db: 0.0,
            enabled: false,
        };
        s.update_config(&LimiterConfig::default(), 48_000);
        s
    }
}

impl PeakLimiter {
    pub fn update_config(&mut self, cfg: &LimiterConfig, sample_rate_hz: u32) {
        self.enabled = cfg.enabled;
        let sr = f64::from(sample_rate_hz.max(8_000));
        let ceiling_db = f64::from(cfg.ceiling_db.clamp(-12.0, 0.0));
        self.ceiling_lin = 10.0_f64.powf(ceiling_db / 20.0);
        let attack_s = f64::from(cfg.attack_ms.clamp(0.1, 20.0)) * 0.001;
        let release_s = f64::from(cfg.release_ms.clamp(10.0, 500.0)) * 0.001;
        self.attack_coeff = (-1.0 / (attack_s * sr)).exp();
        self.release_coeff = (-1.0 / (release_s * sr)).exp();
    }

    pub fn reset(&mut self) {
        self.envelope = 0.0;
        self.last_gain_reduction_db = 0.0;
    }

    pub fn last_gain_reduction_db(&self) -> f32 {
        self.last_gain_reduction_db
    }

    /// Process a stereo/multi-channel frame in-place, returning `(peak_after_limiter, clipped)`.
    #[inline]
    pub fn process_frame(&mut self, frame: &mut [f64]) -> (f64, bool) {
        let mut frame_peak = 0.0_f64;
        for &s in frame.iter() {
            frame_peak = frame_peak.max(s.abs());
        }

        if !self.enabled {
            self.last_gain_reduction_db = 0.0;
            let clipped = frame_peak > 1.0;
            return (frame_peak, clipped);
        }

        if frame_peak > self.envelope {
            self.envelope =
                self.attack_coeff * self.envelope + (1.0 - self.attack_coeff) * frame_peak;
        } else {
            self.envelope =
                self.release_coeff * self.envelope + (1.0 - self.release_coeff) * frame_peak;
        }

        let gain = if self.envelope > self.ceiling_lin && self.envelope > 1e-12 {
            self.ceiling_lin / self.envelope
        } else {
            1.0
        };
        self.last_gain_reduction_db = if gain < 1.0 {
            (20.0 * gain.log10()) as f32
        } else {
            0.0
        };

        let mut out_peak = 0.0_f64;
        for s in frame.iter_mut() {
            *s = (*s * gain).clamp(-self.ceiling_lin, self.ceiling_lin);
            out_peak = out_peak.max(s.abs());
        }
        (out_peak, out_peak > 1.0)
    }
}
