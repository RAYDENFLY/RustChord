use crate::dsp::biquad::{BiquadCoeffs, BiquadState, FilterType};

const MAX_DSP_CHANNELS: usize = 8;

#[derive(Debug, Clone, PartialEq)]
pub struct LoudnessConfig {
    pub enabled: bool,
    /// Compensation intensity in `0.0..=1.0`.
    pub intensity: f32,
}

impl Default for LoudnessConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            intensity: 0.4,
        }
    }
}

/// Optional Fletcher-Munson-inspired low/high shelf loudness compensation (off by default).
pub struct LoudnessProcessor {
    low: [BiquadState; MAX_DSP_CHANNELS],
    high: [BiquadState; MAX_DSP_CHANNELS],
    sample_rate_hz: u32,
}

impl Default for LoudnessProcessor {
    fn default() -> Self {
        Self {
            low: std::array::from_fn(|_| BiquadState::default()),
            high: std::array::from_fn(|_| BiquadState::default()),
            sample_rate_hz: 48_000,
        }
    }
}

impl LoudnessProcessor {
    pub fn update_config(&mut self, cfg: &LoudnessConfig, sample_rate_hz: u32) {
        let sr = sample_rate_hz.max(8_000);
        let rate_changed = sr != self.sample_rate_hz;
        self.sample_rate_hz = sr;

        let (low_c, high_c) = if cfg.enabled {
            let intensity = f64::from(cfg.intensity.clamp(0.0, 1.0));
            let low_gain = 6.0 * intensity;
            let high_gain = 3.5 * intensity;
            (
                BiquadCoeffs::from_rbj(FilterType::LowShelf, f64::from(sr), 85.0, low_gain, 0.71),
                BiquadCoeffs::from_rbj(
                    FilterType::HighShelf,
                    f64::from(sr),
                    10_000.0,
                    high_gain,
                    0.71,
                ),
            )
        } else {
            (BiquadCoeffs::bypass(), BiquadCoeffs::bypass())
        };

        for ch in 0..MAX_DSP_CHANNELS {
            if rate_changed {
                self.low[ch].reset();
                self.high[ch].reset();
                self.low[ch].set_immediate(low_c);
                self.high[ch].set_immediate(high_c);
            } else {
                self.low[ch].set_target(low_c);
                self.high[ch].set_target(high_c);
            }
        }
    }

    pub fn reset(&mut self) {
        for ch in 0..MAX_DSP_CHANNELS {
            self.low[ch].reset();
            self.high[ch].reset();
        }
    }

    #[inline]
    pub fn process_sample(&mut self, channel: usize, x: f64) -> f64 {
        if channel >= MAX_DSP_CHANNELS {
            return x;
        }
        let y = self.low[channel].process_sample(x);
        self.high[channel].process_sample(y)
    }
}
