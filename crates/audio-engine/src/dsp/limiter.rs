const MAX_LIMITER_CHANNELS: usize = 8;
/// 5 ms at 192 kHz is 960 samples; 1024 gives zero-allocation lookahead headroom.
const MAX_LOOKAHEAD_SAMPLES: usize = 1024;
const TP_TAPS: usize = 8;

const TP_4X_WEIGHTS: [[f64; TP_TAPS]; 3] = [
    // phase = 0.25 (Hann-windowed sinc over [-4, 4])
    [
        -0.004490, 0.025216, -0.097207, 0.900185, 0.241483, -0.074432, 0.015984, -0.001739,
    ],
    // phase = 0.50
    [
        -0.004442, 0.032089, -0.135527, 0.607880, 0.607880, -0.135527, 0.032089, -0.004442,
    ],
    // phase = 0.75
    [
        -0.001739, 0.015984, -0.074432, 0.241483, 0.900185, -0.097207, 0.025216, -0.004490,
    ],
];

#[derive(Debug, Clone, PartialEq)]
pub struct LimiterConfig {
    pub enabled: bool,
    /// Ceiling / threshold in dBFS (`-12.0..=0.0`, default `-1.0`).
    pub ceiling_db: f32,
    /// Attack time in milliseconds (`0.1..=20.0`, default `1.5`).
    pub attack_ms: f32,
    /// Release time in milliseconds (`10.0..=500.0`, default `110.0`).
    pub release_ms: f32,
}

impl Default for LimiterConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            ceiling_db: -1.0,
            attack_ms: 1.5,
            release_ms: 110.0,
        }
    }
}

/// 5 ms lookahead 4x true-peak limiter with program-dependent release preventing digital and
/// inter-sample clipping (`dBTP`) without pumping.
pub struct PeakLimiter {
    envelope: f64,
    ceiling_lin: f64,
    attack_coeff: f64,
    release_fast_coeff: f64,
    release_slow_coeff: f64,
    last_gain_reduction_db: f32,
    delay_buf: [[f64; MAX_LIMITER_CHANNELS]; MAX_LOOKAHEAD_SAMPLES],
    delay_write_idx: usize,
    lookahead_samples: usize,
    tp_hist: [[f64; TP_TAPS]; MAX_LIMITER_CHANNELS],
    tp_hist_idx: usize,
    enabled: bool,
}

impl Default for PeakLimiter {
    fn default() -> Self {
        let mut s = Self {
            envelope: 0.0,
            ceiling_lin: 10.0_f64.powf(-1.0 / 20.0),
            attack_coeff: 0.0,
            release_fast_coeff: 0.0,
            release_slow_coeff: 0.0,
            last_gain_reduction_db: 0.0,
            delay_buf: [[0.0; MAX_LIMITER_CHANNELS]; MAX_LOOKAHEAD_SAMPLES],
            delay_write_idx: 0,
            lookahead_samples: 240,
            tp_hist: [[0.0; TP_TAPS]; MAX_LIMITER_CHANNELS],
            tp_hist_idx: 0,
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
        let release_base_ms = f64::from(cfg.release_ms.clamp(10.0, 500.0));
        let release_fast_s = (release_base_ms * 0.72).max(80.0) * 0.001;
        let release_slow_s = (release_base_ms * 1.35).min(150.0) * 0.001;
        self.attack_coeff = (-1.0 / (attack_s * sr)).exp();
        self.release_fast_coeff = (-1.0 / (release_fast_s * sr)).exp();
        self.release_slow_coeff = (-1.0 / (release_slow_s * sr)).exp();
        self.lookahead_samples =
            ((0.005 * sr).round() as usize).clamp(1, MAX_LOOKAHEAD_SAMPLES - 1);
    }

    pub fn reset(&mut self) {
        self.envelope = 0.0;
        self.last_gain_reduction_db = 0.0;
        self.delay_buf = [[0.0; MAX_LIMITER_CHANNELS]; MAX_LOOKAHEAD_SAMPLES];
        self.delay_write_idx = 0;
        self.tp_hist = [[0.0; TP_TAPS]; MAX_LIMITER_CHANNELS];
        self.tp_hist_idx = 0;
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

        let ch = frame.len().min(MAX_LIMITER_CHANNELS);
        let mut true_peak = frame_peak;
        for c in 0..ch {
            self.tp_hist[c][self.tp_hist_idx] = frame[c];
            for weights in &TP_4X_WEIGHTS {
                let mut acc = 0.0_f64;
                for (k, &w) in weights.iter().enumerate() {
                    let idx = (self.tp_hist_idx + 1 + k) % TP_TAPS;
                    acc += self.tp_hist[c][idx] * w;
                }
                true_peak = true_peak.max(acc.abs());
            }
        }
        self.tp_hist_idx = (self.tp_hist_idx + 1) % TP_TAPS;
        let detector_peak = true_peak;

        let read_idx = (self.delay_write_idx + MAX_LOOKAHEAD_SAMPLES - self.lookahead_samples)
            % MAX_LOOKAHEAD_SAMPLES;
        let mut delayed = [0.0_f64; MAX_LIMITER_CHANNELS];
        delayed[..ch].copy_from_slice(&self.delay_buf[read_idx][..ch]);
        self.delay_buf[self.delay_write_idx][..ch].copy_from_slice(&frame[..ch]);
        self.delay_write_idx = (self.delay_write_idx + 1) % MAX_LOOKAHEAD_SAMPLES;

        // Lookahead 4x true-peak detector sees incoming inter-sample peak 5ms early;
        // program-dependent release avoids pumping.
        if detector_peak > self.envelope {
            self.envelope =
                self.attack_coeff * self.envelope + (1.0 - self.attack_coeff) * detector_peak;
        } else {
            let sustained = self.envelope > self.ceiling_lin * 1.05;
            let rel_coeff = if sustained {
                self.release_slow_coeff
            } else {
                self.release_fast_coeff
            };
            self.envelope = rel_coeff * self.envelope + (1.0 - rel_coeff) * detector_peak;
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
        for (i, s) in frame.iter_mut().take(ch).enumerate() {
            *s = (delayed[i] * gain).clamp(-self.ceiling_lin, self.ceiling_lin);
            out_peak = out_peak.max(s.abs());
        }
        (out_peak, out_peak > 1.0)
    }
}
