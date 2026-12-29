pub mod apo;
pub mod biquad;
pub mod convolver;
pub mod crossfade;
pub mod enhanced;
pub mod eq;
pub mod graphic_eq;
pub mod limiter;
pub mod loudness;

pub use apo::{
    ApoConfig, ApoCopyNode, ApoDelayNode, ApoFilterEngine, ApoFilterKind, ApoFilterNode,
    ApoGraphicEqNode, ApoPreampNode, ChannelTarget, ParseWarning, compute_apo_auto_headroom_db,
    eval_apo_response_db, export_apo_config, export_autoeq_peq as export_apo_autoeq_peq,
    export_rew_filters, parse_apo_config,
};
pub use biquad::{BiquadCoeffs, BiquadState, CascadeTopology, FilterType};
pub use convolver::{ImpulseResponseData, IrChannelMode, StereoConvolver, load_impulse_response};
pub use crossfade::{CrossfadeConfig, equal_power_gains, mix_crossfade_f32};
pub use enhanced::{CrossfeedLevel, EnhancedConfig, EnhancedProcessor, EnhancedStyle};
pub use eq::{
    BiquadEqBank, EqBandConfig, EqConfig, EqMode, EqPreset, GRAPHIC_EQ_CENTERS_HZ,
    GRAPHIC_EQ_DEFAULT_Q, NUM_EQ_BANDS, compute_auto_preamp_db, export_autoeq_peq,
    parse_autoeq_peq, sample_frequency_response_curve,
};
pub use graphic_eq::{
    GEQ_15_BANDS_HZ, GEQ_31_BANDS_HZ, GraphicEqConfig, GraphicEqLayout, GraphicEqProcessor,
};
pub use limiter::{LimiterConfig, PeakLimiter};
pub use loudness::{LoudnessConfig, LoudnessProcessor};

use crate::pcm::{PcmBuffer, PcmSamples, PcmSpec, SampleFormat};

const MAX_DSP_CHANNELS: usize = 8;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ConvolutionConfig {
    pub enabled: bool,
    pub ir: Option<ImpulseResponseData>,
    pub channel_mode: IrChannelMode,
}

/// Top-level DSP configuration. When `bit_perfect_bypass == true`, all DSP stages are bypassed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DspConfig {
    pub bit_perfect_bypass: bool,
    pub eq: EqConfig,
    pub apo: Option<ApoConfig>,
    pub graphic_eq: Option<GraphicEqConfig>,
    pub convolution: ConvolutionConfig,
    pub enhanced: EnhancedConfig,
    pub loudness: LoudnessConfig,
    pub limiter: LimiterConfig,
    pub crossfade: CrossfadeConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DspTelemetry {
    pub peak_linear: f32,
    pub clipped: bool,
    pub active_preamp_db: f32,
    pub gain_reduction_db: f32,
    pub bypassed: bool,
    pub enhanced_mono_drop_db: f32,
    pub enhanced_lu_diff: f32,
}

/// Modular floating-point DSP chain:
/// `Preamp/Headroom -> 10-Band EQ -> Enhanced Audio -> Loudness Compensation -> Lookahead Peak Limiter`.
///
/// Runs off the real-time audio callback (on `"bitchord-decoder"`) or in tests with zero allocations.
pub struct DspProcessor {
    config: DspConfig,
    sample_rate_hz: u32,
    preamp_lin: f64,
    active_preamp_db: f32,
    eq_bank: BiquadEqBank,
    apo_engine: ApoFilterEngine,
    graphic_eq: GraphicEqProcessor,
    convolver: StereoConvolver,
    enhanced: EnhancedProcessor,
    loudness: LoudnessProcessor,
    limiter: PeakLimiter,
    frame_scratch: [f64; MAX_DSP_CHANNELS],
    telemetry: DspTelemetry,
}

impl Default for DspProcessor {
    fn default() -> Self {
        Self::new(48_000)
    }
}

impl DspProcessor {
    pub fn new(sample_rate_hz: u32) -> Self {
        let sr = sample_rate_hz.max(8_000);
        Self {
            config: DspConfig::default(),
            sample_rate_hz: sr,
            preamp_lin: 1.0,
            active_preamp_db: 0.0,
            eq_bank: BiquadEqBank::new(sr),
            apo_engine: ApoFilterEngine::new(sr),
            graphic_eq: GraphicEqProcessor::new(sr),
            convolver: StereoConvolver::new(sr),
            enhanced: EnhancedProcessor::new(sr),
            loudness: LoudnessProcessor::default(),
            limiter: PeakLimiter::default(),
            frame_scratch: [0.0; MAX_DSP_CHANNELS],
            telemetry: DspTelemetry::default(),
        }
    }

    pub fn update_config(&mut self, cfg: DspConfig, sample_rate_hz: u32) {
        let sr = sample_rate_hz.max(8_000);
        self.sample_rate_hz = sr;
        self.config = cfg;

        if self.config.bit_perfect_bypass {
            self.active_preamp_db = 0.0;
            self.preamp_lin = 1.0;
            let mut off_eq = self.config.eq.clone();
            off_eq.enabled = false;
            self.eq_bank.update_config(&off_eq, sr);
            self.apo_engine.update_config(&ApoConfig::default(), sr);
            self.graphic_eq
                .update_config(&GraphicEqConfig::default(), sr);
            self.convolver.clear();
            self.enhanced.update_config(
                &EnhancedConfig {
                    enabled: false,
                    ..Default::default()
                },
                sr,
            );
            self.loudness.update_config(
                &LoudnessConfig {
                    enabled: false,
                    intensity: 0.0,
                },
                sr,
            );
            self.limiter.update_config(
                &LimiterConfig {
                    enabled: false,
                    ceiling_db: 0.0,
                    ..Default::default()
                },
                sr,
            );
            self.telemetry.bypassed = true;
            self.telemetry.active_preamp_db = 0.0;
            self.telemetry.gain_reduction_db = 0.0;
            return;
        }

        let eq_preamp_db = self.config.eq.effective_preamp_db(sr);
        let preamp_db = eq_preamp_db.clamp(-24.0, 12.0);
        self.active_preamp_db = preamp_db;
        self.preamp_lin = 10.0_f64.powf(f64::from(preamp_db) / 20.0);
        self.eq_bank.update_config(&self.config.eq, sr);
        if let Some(ref apo_cfg) = self.config.apo {
            self.apo_engine.update_config(apo_cfg, sr);
        } else {
            self.apo_engine.update_config(&ApoConfig::default(), sr);
        }
        if let Some(ref geq_cfg) = self.config.graphic_eq {
            self.graphic_eq.update_config(geq_cfg, sr);
        } else {
            self.graphic_eq
                .update_config(&GraphicEqConfig::default(), sr);
        }
        if self.config.convolution.enabled {
            self.convolver.set_ir(
                self.config.convolution.ir.as_ref(),
                self.config.convolution.channel_mode,
                sr,
                true,
            );
        } else {
            self.convolver.clear();
        }
        self.enhanced.update_config(&self.config.enhanced, sr);
        self.loudness.update_config(&self.config.loudness, sr);
        self.limiter.update_config(&self.config.limiter, sr);
        self.telemetry.bypassed = false;
        self.telemetry.active_preamp_db = preamp_db;
    }

    pub fn reset(&mut self) {
        self.eq_bank.reset();
        self.apo_engine.reset();
        self.graphic_eq.reset();
        self.convolver.reset();
        self.enhanced.reset();
        self.loudness.reset();
        self.limiter.reset();
        self.telemetry.peak_linear = 0.0;
        self.telemetry.clipped = false;
    }

    pub fn telemetry(&self) -> DspTelemetry {
        self.telemetry
    }

    pub fn is_any_dsp_active(&self) -> bool {
        !self.config.bit_perfect_bypass
            && (self.config.eq.enabled
                || self.apo_engine.is_active()
                || self.graphic_eq.is_active()
                || self.convolver.is_active()
                || self.config.enhanced.enabled
                || self.config.loudness.enabled
                || self.config.limiter.enabled)
    }

    /// Process a `PcmBuffer` in-place when DSP is active, reusing `f32_scratch` to avoid
    /// per-packet heap allocations. Does nothing when DSP is bypassed.
    pub fn process_pcm_buffer_in_place(&mut self, buf: &mut PcmBuffer, f32_scratch: &mut Vec<f32>) {
        if !self.is_any_dsp_active() {
            self.telemetry.bypassed = self.config.bit_perfect_bypass;
            return;
        }
        if buf.spec.sample_rate_hz != self.sample_rate_hz {
            let cfg = self.config.clone();
            self.update_config(cfg, buf.spec.sample_rate_hz);
        }

        let channels = usize::from(buf.spec.channels.max(1));
        let sr = buf.spec.sample_rate_hz;
        match &mut buf.samples {
            PcmSamples::F32(samples) => {
                self.process_interleaved_f32(samples, channels, sr);
            }
            PcmSamples::I32(ints) => {
                f32_scratch.clear();
                f32_scratch.reserve(ints.len());
                for &s in ints.iter() {
                    f32_scratch.push((f64::from(s) / 2_147_483_648.0) as f32);
                }
                self.process_interleaved_f32(f32_scratch, channels, sr);
                let mut swapped = std::mem::take(f32_scratch);
                // Reclaim capacity next packet by storing the f32 Vec in buf.samples
                buf.samples = PcmSamples::F32(std::mem::take(&mut swapped));
                buf.spec.sample_format = SampleFormat::F32;
                buf.spec.valid_bit_depth = None;
            }
        }
    }

    /// Process a `PcmBuffer` when DSP is active; returns an untouched clone when bypassed.
    pub fn process_pcm_buffer(&mut self, buf: &PcmBuffer) -> PcmBuffer {
        if !self.is_any_dsp_active() {
            self.telemetry.bypassed = self.config.bit_perfect_bypass;
            return buf.clone();
        }
        if buf.spec.sample_rate_hz != self.sample_rate_hz {
            let cfg = self.config.clone();
            self.update_config(cfg, buf.spec.sample_rate_hz);
        }

        let mut samples = buf.to_f32_interleaved();
        self.process_interleaved_f32(
            &mut samples,
            usize::from(buf.spec.channels.max(1)),
            buf.spec.sample_rate_hz,
        );
        PcmBuffer {
            spec: PcmSpec {
                sample_rate_hz: buf.spec.sample_rate_hz,
                channels: buf.spec.channels,
                channel_layout: buf.spec.channel_layout,
                sample_format: SampleFormat::F32,
                valid_bit_depth: None,
                interleaved: true,
            },
            frames: buf.frames,
            samples: PcmSamples::F32(samples),
            pts_secs: buf.pts_secs,
        }
    }

    /// In-place floating-point DSP processing with internal `f64` precision.
    pub fn process_interleaved_f32(
        &mut self,
        samples: &mut [f32],
        channels: usize,
        sample_rate_hz: u32,
    ) {
        if !self.is_any_dsp_active() {
            return;
        }
        if sample_rate_hz != self.sample_rate_hz {
            let cfg = self.config.clone();
            self.update_config(cfg, sample_rate_hz);
        }

        let ch = channels.clamp(1, MAX_DSP_CHANNELS);
        let frames = samples.len() / ch;
        let eq_on = self.config.eq.enabled;
        let enh_on = self.enhanced.is_active();
        let loud_on = self.config.loudness.enabled;

        // Stage 1: Preamp / Auto-headroom + EQ
        if self.preamp_lin != 1.0 || eq_on {
            for f in 0..frames {
                let base = f * ch;
                for c in 0..ch {
                    let mut x = f64::from(samples[base + c]) * self.preamp_lin;
                    if eq_on {
                        x = self.eq_bank.process_sample(c, x);
                    }
                    samples[base + c] = x as f32;
                }
            }
        }

        // Stage 1b: Equalizer APO parametric/channel/delay/copy engine (in f64)
        if self.apo_engine.is_active() {
            self.apo_engine.process_interleaved_f32(samples, ch);
        }

        // Stage 1c: 31/15-Band Graphic EQ (in f64)
        if self.graphic_eq.is_active() {
            self.graphic_eq.process_interleaved_f32(samples, ch);
        }

        // Stage 1d: Zero-latency Partitioned FFT Convolution (in f64)
        if self.convolver.is_active() {
            self.convolver.process_interleaved_f32(samples, ch);
        }

        // Stage 2: Enhanced Audio (Bass Enhancer -> Clarity Exciter -> Stereo Widener -> Crossfeed -> Dynamic Loudness -> Level-Matched A/B)
        if enh_on {
            self.enhanced.process_interleaved_f32(samples, ch);
        }
        self.telemetry.enhanced_mono_drop_db = self.enhanced.mono_drop_db;
        self.telemetry.enhanced_lu_diff = if enh_on {
            self.enhanced.measured_lu_diff
        } else {
            0.0
        };

        // Stage 3: Loudness Compensation + Lookahead Peak Limiter
        let mut max_peak = 0.0_f64;
        let mut min_gr_db = 0.0_f32;
        let mut any_clipped = false;

        for f in 0..frames {
            let base = f * ch;
            for c in 0..ch {
                let mut x = f64::from(samples[base + c]);
                if loud_on {
                    x = self.loudness.process_sample(c, x);
                }
                self.frame_scratch[c] = x;
            }

            let (peak, clipped) = self.limiter.process_frame(&mut self.frame_scratch[..ch]);
            max_peak = max_peak.max(peak);
            min_gr_db = min_gr_db.min(self.limiter.last_gain_reduction_db());
            any_clipped |= clipped;

            for c in 0..ch {
                samples[base + c] = self.frame_scratch[c].clamp(-1.0, 1.0) as f32;
            }
        }

        self.telemetry.peak_linear = max_peak as f32;
        self.telemetry.gain_reduction_db = min_gr_db;
        self.telemetry.clipped = any_clipped;
    }
}
