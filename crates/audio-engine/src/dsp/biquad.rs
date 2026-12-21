use std::f64::consts::PI;

/// Supported RBJ Audio EQ Cookbook biquad filter topologies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FilterType {
    #[default]
    Peaking,
    LowShelf,
    HighShelf,
    HighPass,
    LowPass,
    Notch,
}

impl FilterType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Peaking => "Peaking",
            Self::LowShelf => "Low Shelf",
            Self::HighShelf => "High Shelf",
            Self::HighPass => "High Pass",
            Self::LowPass => "Low Pass",
            Self::Notch => "Notch",
        }
    }

    pub fn from_label(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "peaking" | "bell" | "pk" => Some(Self::Peaking),
            "low shelf" | "low_shelf" | "lsc" | "ls" => Some(Self::LowShelf),
            "high shelf" | "high_shelf" | "hsc" | "hs" => Some(Self::HighShelf),
            "high pass" | "high_pass" | "hpq" | "hp" => Some(Self::HighPass),
            "low pass" | "low_pass" | "lpq" | "lp" => Some(Self::LowPass),
            "notch" | "no" => Some(Self::Notch),
            _ => None,
        }
    }
}

/// Normalized biquad IIR coefficients (`a0 == 1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiquadCoeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Default for BiquadCoeffs {
    fn default() -> Self {
        Self::bypass()
    }
}

impl BiquadCoeffs {
    pub const fn bypass() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
        }
    }

    /// Compute normalized biquad coefficients using the Robert Bristow-Johnson Audio EQ Cookbook.
    pub fn from_rbj(
        filter_type: FilterType,
        sample_rate_hz: f64,
        freq_hz: f64,
        gain_db: f64,
        q: f64,
    ) -> Self {
        let sr = sample_rate_hz.max(8_000.0);
        let nyquist_limit = sr * 0.495;
        let f0 = freq_hz.clamp(10.0, nyquist_limit);
        let q_clamped = q.clamp(0.1, 24.0);
        let gain_clamped = gain_db.clamp(-24.0, 24.0);

        let w0 = 2.0 * PI * f0 / sr;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q_clamped);
        let a_lin = 10.0_f64.powf(gain_clamped / 40.0);

        let (b0, b1, b2, a0, a1, a2) = match filter_type {
            FilterType::Peaking => {
                let b0 = 1.0 + alpha * a_lin;
                let b1 = -2.0 * cos_w0;
                let b2 = 1.0 - alpha * a_lin;
                let a0 = 1.0 + alpha / a_lin;
                let a1 = -2.0 * cos_w0;
                let a2 = 1.0 - alpha / a_lin;
                (b0, b1, b2, a0, a1, a2)
            }
            FilterType::LowShelf => {
                let two_sqrt_a_alpha = 2.0 * a_lin.sqrt() * alpha;
                let b0 = a_lin * ((a_lin + 1.0) - (a_lin - 1.0) * cos_w0 + two_sqrt_a_alpha);
                let b1 = 2.0 * a_lin * ((a_lin - 1.0) - (a_lin + 1.0) * cos_w0);
                let b2 = a_lin * ((a_lin + 1.0) - (a_lin - 1.0) * cos_w0 - two_sqrt_a_alpha);
                let a0 = (a_lin + 1.0) + (a_lin - 1.0) * cos_w0 + two_sqrt_a_alpha;
                let a1 = -2.0 * ((a_lin - 1.0) + (a_lin + 1.0) * cos_w0);
                let a2 = (a_lin + 1.0) + (a_lin - 1.0) * cos_w0 - two_sqrt_a_alpha;
                (b0, b1, b2, a0, a1, a2)
            }
            FilterType::HighShelf => {
                let two_sqrt_a_alpha = 2.0 * a_lin.sqrt() * alpha;
                let b0 = a_lin * ((a_lin + 1.0) + (a_lin - 1.0) * cos_w0 + two_sqrt_a_alpha);
                let b1 = -2.0 * a_lin * ((a_lin - 1.0) + (a_lin + 1.0) * cos_w0);
                let b2 = a_lin * ((a_lin + 1.0) + (a_lin - 1.0) * cos_w0 - two_sqrt_a_alpha);
                let a0 = (a_lin + 1.0) - (a_lin - 1.0) * cos_w0 + two_sqrt_a_alpha;
                let a1 = 2.0 * ((a_lin - 1.0) - (a_lin + 1.0) * cos_w0);
                let a2 = (a_lin + 1.0) - (a_lin - 1.0) * cos_w0 - two_sqrt_a_alpha;
                (b0, b1, b2, a0, a1, a2)
            }
            FilterType::LowPass => {
                let b0 = (1.0 - cos_w0) * 0.5;
                let b1 = 1.0 - cos_w0;
                let b2 = (1.0 - cos_w0) * 0.5;
                let a0 = 1.0 + alpha;
                let a1 = -2.0 * cos_w0;
                let a2 = 1.0 - alpha;
                (b0, b1, b2, a0, a1, a2)
            }
            FilterType::HighPass => {
                let b0 = (1.0 + cos_w0) * 0.5;
                let b1 = -(1.0 + cos_w0);
                let b2 = (1.0 + cos_w0) * 0.5;
                let a0 = 1.0 + alpha;
                let a1 = -2.0 * cos_w0;
                let a2 = 1.0 - alpha;
                (b0, b1, b2, a0, a1, a2)
            }
            FilterType::Notch => {
                let b0 = 1.0;
                let b1 = -2.0 * cos_w0;
                let b2 = 1.0;
                let a0 = 1.0 + alpha;
                let a1 = -2.0 * cos_w0;
                let a2 = 1.0 - alpha;
                (b0, b1, b2, a0, a1, a2)
            }
        };

        let inv_a0 = if a0.abs() > 1e-18 { 1.0 / a0 } else { 1.0 };
        Self {
            b0: b0 * inv_a0,
            b1: b1 * inv_a0,
            b2: b2 * inv_a0,
            a1: a1 * inv_a0,
            a2: a2 * inv_a0,
        }
    }

    /// Evaluate exact theoretical magnitude response |H(e^{j*omega})| in dB at `freq_hz`.
    pub fn magnitude_response_db(&self, freq_hz: f64, sample_rate_hz: f64) -> f64 {
        let w = 2.0 * PI * freq_hz.clamp(1.0, sample_rate_hz * 0.499) / sample_rate_hz.max(8_000.0);
        let cos_w = w.cos();
        let sin_w = w.sin();
        let cos_2w = (2.0 * w).cos();
        let sin_2w = (2.0 * w).sin();

        let num_re = self.b0 + self.b1 * cos_w + self.b2 * cos_2w;
        let num_im = -(self.b1 * sin_w + self.b2 * sin_2w);
        let den_re = 1.0 + self.a1 * cos_w + self.a2 * cos_2w;
        let den_im = -(self.a1 * sin_w + self.a2 * sin_2w);

        let num_sq = num_re * num_re + num_im * num_im;
        let den_sq = (den_re * den_re + den_im * den_im).max(1e-24);
        let mag = (num_sq / den_sq).sqrt().max(1e-12);
        20.0 * mag.log10()
    }
}

/// Real-time Direct Form II Transposed biquad state with click-free coefficient smoothing.
#[derive(Debug, Clone)]
pub struct BiquadState {
    z1: f64,
    z2: f64,
    current: BiquadCoeffs,
    target: BiquadCoeffs,
    ramp_remaining: u16,
    step: BiquadCoeffs,
}

impl Default for BiquadState {
    fn default() -> Self {
        Self {
            z1: 0.0,
            z2: 0.0,
            current: BiquadCoeffs::bypass(),
            target: BiquadCoeffs::bypass(),
            ramp_remaining: 0,
            step: BiquadCoeffs {
                b0: 0.0,
                b1: 0.0,
                b2: 0.0,
                a1: 0.0,
                a2: 0.0,
            },
        }
    }
}

impl BiquadState {
    const SMOOTH_SAMPLES: u16 = 128;

    pub fn set_target(&mut self, next: BiquadCoeffs) {
        if next == self.target {
            return;
        }
        self.target = next;
        let n = f64::from(Self::SMOOTH_SAMPLES);
        self.step = BiquadCoeffs {
            b0: (next.b0 - self.current.b0) / n,
            b1: (next.b1 - self.current.b1) / n,
            b2: (next.b2 - self.current.b2) / n,
            a1: (next.a1 - self.current.a1) / n,
            a2: (next.a2 - self.current.a2) / n,
        };
        self.ramp_remaining = Self::SMOOTH_SAMPLES;
    }

    pub fn set_immediate(&mut self, coeffs: BiquadCoeffs) {
        self.current = coeffs;
        self.target = coeffs;
        self.ramp_remaining = 0;
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline]
    pub fn process_sample(&mut self, x: f64) -> f64 {
        if self.ramp_remaining > 0 {
            self.current.b0 += self.step.b0;
            self.current.b1 += self.step.b1;
            self.current.b2 += self.step.b2;
            self.current.a1 += self.step.a1;
            self.current.a2 += self.step.a2;
            self.ramp_remaining -= 1;
            if self.ramp_remaining == 0 {
                self.current = self.target;
            }
        }

        let y = self.current.b0 * x + self.z1;
        self.z1 = self.current.b1 * x - self.current.a1 * y + self.z2;
        self.z2 = self.current.b2 * x - self.current.a2 * y;

        // Flush denormals to zero to avoid CPU spikes on silent passages
        if self.z1.abs() < 1e-18 {
            self.z1 = 0.0;
        }
        if self.z2.abs() < 1e-18 {
            self.z2 = 0.0;
        }
        y
    }
}
