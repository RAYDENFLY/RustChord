use std::f64::consts::PI;

/// Supported RBJ Audio EQ Cookbook & higher-order biquad filter topologies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FilterType {
    #[default]
    Peaking,
    LowShelf,
    HighShelf,
    HighPass,
    LowPass,
    BandPass,
    Notch,
    AllPass,
}

/// Higher-order crossover / filter cascade alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CascadeTopology {
    #[default]
    Butterworth,
    LinkwitzRiley,
    Bessel,
}

impl FilterType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Peaking => "Peaking",
            Self::LowShelf => "Low Shelf",
            Self::HighShelf => "High Shelf",
            Self::HighPass => "High Pass",
            Self::LowPass => "Low Pass",
            Self::BandPass => "Band Pass",
            Self::Notch => "Notch",
            Self::AllPass => "All Pass",
        }
    }

    pub fn from_label(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "peaking" | "bell" | "pk" => Some(Self::Peaking),
            "low shelf" | "low_shelf" | "lsc" | "ls" => Some(Self::LowShelf),
            "high shelf" | "high_shelf" | "hsc" | "hs" => Some(Self::HighShelf),
            "high pass" | "high_pass" | "hpq" | "hp" => Some(Self::HighPass),
            "low pass" | "low_pass" | "lpq" | "lp" => Some(Self::LowPass),
            "band pass" | "band_pass" | "bp" => Some(Self::BandPass),
            "notch" | "no" => Some(Self::Notch),
            "all pass" | "all_pass" | "ap" => Some(Self::AllPass),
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
            FilterType::BandPass => {
                // Constant 0 dB peak gain RBJ bandpass
                let b0 = alpha;
                let b1 = 0.0;
                let b2 = -alpha;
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
            FilterType::AllPass => {
                let b0 = 1.0 - alpha;
                let b1 = -2.0 * cos_w0;
                let b2 = 1.0 + alpha;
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

    /// RBJ shelf using slope parameter `S` (1.0 = steepest monotonic, 0.5 = gentle, `dB_per_oct / 12.0`).
    pub fn from_shelf_slope(
        is_high: bool,
        sample_rate_hz: f64,
        freq_hz: f64,
        gain_db: f64,
        slope_s: f64,
    ) -> Self {
        let sr = sample_rate_hz.max(8_000.0);
        let f0 = freq_hz.clamp(10.0, sr * 0.495);
        let gain_clamped = gain_db.clamp(-24.0, 24.0);
        let a_lin = 10.0_f64.powf(gain_clamped / 40.0);
        let s = slope_s.clamp(0.05, 2.0);
        let w0 = 2.0 * PI * f0 / sr;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let radicand = ((a_lin + 1.0 / a_lin) * (1.0 / s - 1.0) + 2.0).max(0.0);
        let alpha = (sin_w0 * 0.5) * radicand.sqrt();
        let two_sqrt_a_alpha = 2.0 * a_lin.sqrt() * alpha;
        let (b0, b1, b2, a0, a1, a2) = if is_high {
            (
                a_lin * ((a_lin + 1.0) + (a_lin - 1.0) * cos_w0 + two_sqrt_a_alpha),
                -2.0 * a_lin * ((a_lin - 1.0) + (a_lin + 1.0) * cos_w0),
                a_lin * ((a_lin + 1.0) + (a_lin - 1.0) * cos_w0 - two_sqrt_a_alpha),
                (a_lin + 1.0) - (a_lin - 1.0) * cos_w0 + two_sqrt_a_alpha,
                2.0 * ((a_lin - 1.0) - (a_lin + 1.0) * cos_w0),
                (a_lin + 1.0) - (a_lin - 1.0) * cos_w0 - two_sqrt_a_alpha,
            )
        } else {
            (
                a_lin * ((a_lin + 1.0) - (a_lin - 1.0) * cos_w0 + two_sqrt_a_alpha),
                2.0 * a_lin * ((a_lin - 1.0) - (a_lin + 1.0) * cos_w0),
                a_lin * ((a_lin + 1.0) - (a_lin - 1.0) * cos_w0 - two_sqrt_a_alpha),
                (a_lin + 1.0) + (a_lin - 1.0) * cos_w0 + two_sqrt_a_alpha,
                -2.0 * ((a_lin - 1.0) + (a_lin + 1.0) * cos_w0),
                (a_lin + 1.0) + (a_lin - 1.0) * cos_w0 - two_sqrt_a_alpha,
            )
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

    /// Convert RBJ octave bandwidth `BW` to `Q` at `(freq_hz, sample_rate_hz)`.
    pub fn q_from_bandwidth_oct(bw_oct: f64, freq_hz: f64, sample_rate_hz: f64) -> f64 {
        let sr = sample_rate_hz.max(8_000.0);
        let f0 = freq_hz.clamp(10.0, sr * 0.495);
        let w0 = 2.0 * PI * f0 / sr;
        let sin_w0 = w0.sin().max(1e-9);
        let inv_q = 2.0 * ((0.5 * std::f64::consts::LN_2 * bw_oct.max(0.05) * w0) / sin_w0).sinh();
        (1.0 / inv_q.max(1e-6)).clamp(0.1, 24.0)
    }

    /// 1st-order bilinear-transform Low-Pass or High-Pass (`-3 dB` at `freq_hz`, `-6 dB/oct`).
    pub fn first_order(is_high_pass: bool, sample_rate_hz: f64, freq_hz: f64) -> Self {
        let sr = sample_rate_hz.max(8_000.0);
        let f0 = freq_hz.clamp(10.0, sr * 0.495);
        let k = (PI * f0 / sr).tan();
        let inv = 1.0 / (1.0 + k);
        if is_high_pass {
            Self {
                b0: inv,
                b1: -inv,
                b2: 0.0,
                a1: (k - 1.0) * inv,
                a2: 0.0,
            }
        } else {
            Self {
                b0: k * inv,
                b1: k * inv,
                b2: 0.0,
                a1: (k - 1.0) * inv,
                a2: 0.0,
            }
        }
    }

    /// Cascaded biquad sections for Butterworth, Linkwitz-Riley (even orders), or Bessel (orders 1..=8).
    pub fn cascade_sections(
        topology: CascadeTopology,
        is_high_pass: bool,
        order: u8,
        sample_rate_hz: f64,
        freq_hz: f64,
    ) -> Vec<Self> {
        let ord = order.clamp(1, 8);
        let ft = if is_high_pass {
            FilterType::HighPass
        } else {
            FilterType::LowPass
        };
        match topology {
            CascadeTopology::Butterworth => {
                let mut sections = Vec::new();
                let pairs = ord / 2;
                for k in 0..pairs {
                    let angle = PI * (2.0 * f64::from(k) + 1.0) / (2.0 * f64::from(ord));
                    let q = 1.0 / (2.0 * angle.sin());
                    sections.push(Self::from_rbj(ft, sample_rate_hz, freq_hz, 0.0, q));
                }
                if ord % 2 == 1 {
                    sections.push(Self::first_order(is_high_pass, sample_rate_hz, freq_hz));
                }
                sections
            }
            CascadeTopology::LinkwitzRiley => {
                // Linkwitz-Riley of order 2N = two cascaded Butterworth filters of order N.
                let half_ord = (ord / 2).max(1);
                let half = Self::cascade_sections(
                    CascadeTopology::Butterworth,
                    is_high_pass,
                    half_ord,
                    sample_rate_hz,
                    freq_hz,
                );
                let mut out = half.clone();
                out.extend(half);
                out
            }
            CascadeTopology::Bessel => {
                // Standard normalized Bessel biquad Qs & -3 dB frequency scale factors for orders 1..=8.
                let (qs, f_scales): (&[f64], &[f64]) = match ord {
                    1 => (&[], &[1.0]),
                    2 => (&[0.57735027], &[1.27201965]),
                    3 => (&[0.69104663], &[1.452386, 1.322676]),
                    4 => (&[0.52193458, 0.80553828], &[1.430172, 1.603358]),
                    5 => (&[0.56353562, 0.91647737], &[1.7627, 1.6115, 1.5023]),
                    6 => (
                        &[0.51031782, 0.61119455, 1.02331396],
                        &[1.6054, 1.6908, 1.9065],
                    ),
                    7 => (
                        &[0.53235570, 0.66082139, 1.12625754],
                        &[2.049, 1.815, 1.720, 1.685],
                    ),
                    _ => (
                        &[0.50599107, 0.55960916, 0.71085207, 1.22566943],
                        &[1.763, 1.817, 1.930, 2.189],
                    ),
                };
                let mut sections = Vec::new();
                for (idx, &q) in qs.iter().enumerate() {
                    let scale = f_scales[idx];
                    let fc = if is_high_pass {
                        freq_hz / scale
                    } else {
                        freq_hz * scale
                    };
                    sections.push(Self::from_rbj(ft, sample_rate_hz, fc, 0.0, q));
                }
                if ord % 2 == 1 {
                    let scale = *f_scales.last().unwrap_or(&1.0);
                    let fc = if is_high_pass {
                        freq_hz / scale
                    } else {
                        freq_hz * scale
                    };
                    sections.push(Self::first_order(is_high_pass, sample_rate_hz, fc));
                }
                sections
            }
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
        self.set_target_with_samples(next, Self::SMOOTH_SAMPLES);
    }

    /// Smoothly interpolate biquad coefficients over `smooth_samples` (e.g., 20-50 ms)
    /// to eliminate zipper noise when filter parameters change.
    pub fn set_target_with_samples(&mut self, next: BiquadCoeffs, smooth_samples: u16) {
        if next == self.target {
            return;
        }
        let samples = smooth_samples.max(1);
        self.target = next;
        let n = f64::from(samples);
        self.step = BiquadCoeffs {
            b0: (next.b0 - self.current.b0) / n,
            b1: (next.b1 - self.current.b1) / n,
            b2: (next.b2 - self.current.b2) / n,
            a1: (next.a1 - self.current.a1) / n,
            a2: (next.a2 - self.current.a2) / n,
        };
        self.ramp_remaining = samples;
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
