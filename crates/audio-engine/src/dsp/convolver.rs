use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use rubato::audioadapter_buffers::owned::InterleavedOwned;
use rubato::{Fft as RubatoFft, FixedSync, Indexing, Resampler};
use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use tokio_util::sync::CancellationToken;

use crate::decoder::AudioDecoder;
use crate::error::DecodeError;
use crate::pcm::PcmSamples;

const BLOCK_SIZE: usize = 128;
const FFT_SIZE: usize = BLOCK_SIZE * 2;
const MAX_CONV_CHANNELS: usize = 2;
const IR_CROSSFADE_MS: f64 = 25.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IrChannelMode {
    #[default]
    StereoToStereo,
    MonoToBoth,
    PerChannel,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImpulseResponseData {
    pub sample_rate_hz: u32,
    pub channels: Vec<Vec<f64>>,
    pub normalization_gain_db: f64,
    pub peak_linear: f64,
}

impl ImpulseResponseData {
    pub fn from_channels(
        mut channels: Vec<Vec<f64>>,
        sample_rate_hz: u32,
        normalize_gain: bool,
    ) -> Self {
        let mut peak = 0.0_f64;
        let mut energy = 0.0_f64;
        for ch in &channels {
            for &s in ch {
                peak = peak.max(s.abs());
                energy += s * s;
            }
        }
        let mut norm_db = 0.0_f64;
        if normalize_gain && energy > 1e-18 {
            // Normalize so unit-gain white-noise / RMS energy is 0 dB across the IR
            let avg_energy = energy / (channels.len().max(1) as f64);
            let scale = 1.0 / avg_energy.sqrt();
            norm_db = 20.0 * scale.log10();
            peak *= scale;
            for ch in &mut channels {
                for s in ch.iter_mut() {
                    *s *= scale;
                }
            }
        }
        Self {
            sample_rate_hz: sample_rate_hz.max(8_000),
            channels,
            normalization_gain_db: norm_db,
            peak_linear: peak,
        }
    }
}

/// Load a WAV or FLAC impulse response, optionally resample to `target_sr_hz` using `rubato`
/// (`High` 2048-frame FFT), and optionally normalize gain.
pub fn load_impulse_response(
    path: &Path,
    target_sr_hz: u32,
    normalize_gain: bool,
) -> Result<ImpulseResponseData, DecodeError> {
    let file = File::open(path)?;
    let ext = path.extension().and_then(|e| e.to_str());
    let mut dec = AudioDecoder::open(Box::new(file), ext, CancellationToken::new())?;
    let fmt = dec.source_format().clone();
    let src_sr = fmt.sample_rate_hz.max(8_000);
    let ch_count = usize::from(fmt.channels.max(1)).min(MAX_CONV_CHANNELS);

    let mut interleaved_f64 = Vec::new();
    while let Some(buf) = dec.decode_next_packet()? {
        let src_ch = usize::from(buf.spec.channels.max(1));
        match buf.samples {
            PcmSamples::F32(v) => {
                for frame in v.chunks_exact(src_ch) {
                    for c in 0..ch_count {
                        interleaved_f64.push(f64::from(frame[c.min(src_ch - 1)]));
                    }
                }
            }
            PcmSamples::I32(v) => {
                let scale = match buf.spec.sample_format {
                    crate::pcm::SampleFormat::S16 => 32_768.0,
                    crate::pcm::SampleFormat::S24 => 8_388_608.0,
                    _ => 2_147_483_648.0,
                };
                for frame in v.chunks_exact(src_ch) {
                    for c in 0..ch_count {
                        interleaved_f64.push(f64::from(frame[c.min(src_ch - 1)]) / scale);
                    }
                }
            }
        }
    }

    let dst_sr = target_sr_hz.max(8_000);
    let final_interleaved = if src_sr != dst_sr && !interleaved_f64.is_empty() {
        resample_ir_f64(&interleaved_f64, src_sr, dst_sr, ch_count)?
    } else {
        interleaved_f64
    };

    let total_frames = final_interleaved.len() / ch_count;
    let mut channels = vec![Vec::with_capacity(total_frames); ch_count];
    for frame in final_interleaved.chunks_exact(ch_count) {
        for (c, &s) in frame.iter().enumerate() {
            channels[c].push(s);
        }
    }

    Ok(ImpulseResponseData::from_channels(
        channels,
        dst_sr,
        normalize_gain,
    ))
}

fn resample_ir_f64(
    input: &[f64],
    src_sr: u32,
    dst_sr: u32,
    channels: usize,
) -> Result<Vec<f64>, DecodeError> {
    let chunk_frames = 2048;
    let mut resampler = RubatoFft::<f64>::new(
        src_sr as usize,
        dst_sr as usize,
        chunk_frames,
        channels,
        FixedSync::Input,
    )
    .map_err(|e| DecodeError::Unsupported(format!("IR resample init failed: {e}")))?;

    let mut out = Vec::new();
    let total_frames = input.len() / channels;
    let mut pos = 0usize;
    while pos < total_frames {
        let req = resampler.input_frames_next();
        let avail = total_frames - pos;
        let take = avail.min(req);
        let mut chunk = vec![0.0_f64; req * channels];
        chunk[..take * channels].copy_from_slice(&input[pos * channels..(pos + take) * channels]);
        let adapter = InterleavedOwned::new_from(chunk, channels, req)
            .map_err(|e| DecodeError::Unsupported(format!("IR adapter failed: {e}")))?;
        let indexing = (take < req).then(|| Indexing::new().partial_len(take));
        let res = resampler
            .process(&adapter, indexing.as_ref())
            .map_err(|e| DecodeError::Unsupported(format!("IR resample failed: {e}")))?;
        out.extend_from_slice(res.take_data().as_slice());
        pos += take;
    }
    Ok(out)
}

/// Single-channel zero-latency uniform partitioned overlap-save FFT convolver in `f64`.
///
/// - Head (`0..128` samples) runs in direct time-domain (`0`-sample algorithmic latency).
/// - Tail (`128..`) runs in `128`-sample FFT partitions (`256`-point FFT) via `rustfft`.
#[derive(Clone)]
struct ChannelConvolver {
    head_ir: [f64; BLOCK_SIZE],
    head_len: usize,
    head_hist: [f64; BLOCK_SIZE],
    head_hist_idx: usize,

    tail_partitions: Vec<Vec<Complex<f64>>>,
    fdl: Vec<Vec<Complex<f64>>>,
    fdl_head: usize,

    prev_block: [f64; BLOCK_SIZE],
    cur_block: [f64; BLOCK_SIZE],
    block_pos: usize,
    tail_out: [f64; BLOCK_SIZE],

    fft_fwd: Arc<dyn Fft<f64>>,
    fft_inv: Arc<dyn Fft<f64>>,
    fft_scratch: Vec<Complex<f64>>,
    accum_buf: Vec<Complex<f64>>,
    time_buf: Vec<Complex<f64>>,
}

impl ChannelConvolver {
    fn new(ir: &[f64], fft_fwd: Arc<dyn Fft<f64>>, fft_inv: Arc<dyn Fft<f64>>) -> Self {
        let mut head_ir = [0.0_f64; BLOCK_SIZE];
        let head_len = ir.len().min(BLOCK_SIZE);
        head_ir[..head_len].copy_from_slice(&ir[..head_len]);

        let mut tail_partitions = Vec::new();
        if ir.len() > BLOCK_SIZE {
            let mut tmp = vec![Complex::new(0.0, 0.0); FFT_SIZE];
            let mut scratch = vec![Complex::new(0.0, 0.0); fft_fwd.get_inplace_scratch_len()];
            for chunk in ir[BLOCK_SIZE..].chunks(BLOCK_SIZE) {
                tmp.fill(Complex::new(0.0, 0.0));
                for (i, &s) in chunk.iter().enumerate() {
                    tmp[i] = Complex::new(s, 0.0);
                }
                fft_fwd.process_with_scratch(&mut tmp, &mut scratch);
                tail_partitions.push(tmp.clone());
            }
        }

        let num_parts = tail_partitions.len();
        let fdl = vec![vec![Complex::new(0.0, 0.0); FFT_SIZE]; num_parts.max(1)];
        let scratch_len = fft_fwd
            .get_inplace_scratch_len()
            .max(fft_inv.get_inplace_scratch_len());

        Self {
            head_ir,
            head_len,
            head_hist: [0.0; BLOCK_SIZE],
            head_hist_idx: 0,
            tail_partitions,
            fdl,
            fdl_head: 0,
            prev_block: [0.0; BLOCK_SIZE],
            cur_block: [0.0; BLOCK_SIZE],
            block_pos: 0,
            tail_out: [0.0; BLOCK_SIZE],
            fft_fwd,
            fft_inv,
            fft_scratch: vec![Complex::new(0.0, 0.0); scratch_len],
            accum_buf: vec![Complex::new(0.0, 0.0); FFT_SIZE],
            time_buf: vec![Complex::new(0.0, 0.0); FFT_SIZE],
        }
    }

    fn reset(&mut self) {
        self.head_hist.fill(0.0);
        self.head_hist_idx = 0;
        for slot in &mut self.fdl {
            slot.fill(Complex::new(0.0, 0.0));
        }
        self.fdl_head = 0;
        self.prev_block.fill(0.0);
        self.cur_block.fill(0.0);
        self.block_pos = 0;
        self.tail_out.fill(0.0);
    }

    #[inline]
    fn process_sample(&mut self, x: f64) -> f64 {
        // Fast path: Dirac or <=128-tap IR needs zero FFT overhead
        self.head_hist[self.head_hist_idx] = x;
        let mut y = 0.0_f64;
        for k in 0..self.head_len {
            let idx = (self.head_hist_idx + BLOCK_SIZE - k) % BLOCK_SIZE;
            y += self.head_ir[k] * self.head_hist[idx];
        }
        self.head_hist_idx = (self.head_hist_idx + 1) % BLOCK_SIZE;

        if !self.tail_partitions.is_empty() {
            y += self.tail_out[self.block_pos];
            self.cur_block[self.block_pos] = x;
            self.block_pos += 1;
            if self.block_pos == BLOCK_SIZE {
                self.advance_tail_block();
            }
        }
        y
    }

    fn advance_tail_block(&mut self) {
        // 1. FFT of [prev_block, cur_block] -> push into FDL
        for i in 0..BLOCK_SIZE {
            self.time_buf[i] = Complex::new(self.prev_block[i], 0.0);
            self.time_buf[BLOCK_SIZE + i] = Complex::new(self.cur_block[i], 0.0);
        }
        self.fft_fwd
            .process_with_scratch(&mut self.time_buf, &mut self.fft_scratch);
        let num_slots = self.fdl.len();
        self.fdl_head = (self.fdl_head + num_slots - 1) % num_slots;
        self.fdl[self.fdl_head].copy_from_slice(&self.time_buf);

        // 2. Multiply-accumulate FDL[p] * H[p] for p = 0..num_parts (corresponding to 128*(p+1) delay)
        self.accum_buf.fill(Complex::new(0.0, 0.0));
        for (p, h_spec) in self.tail_partitions.iter().enumerate() {
            let slot = (self.fdl_head + p) % num_slots;
            let x_spec = &self.fdl[slot];
            for k in 0..FFT_SIZE {
                self.accum_buf[k] += x_spec[k] * h_spec[k];
            }
        }

        // 3. IFFT and extract second half (overlap-save valid linear convolution)
        self.fft_inv
            .process_with_scratch(&mut self.accum_buf, &mut self.fft_scratch);
        let inv_scale = 1.0 / (FFT_SIZE as f64);
        for i in 0..BLOCK_SIZE {
            self.tail_out[i] = self.accum_buf[BLOCK_SIZE + i].re * inv_scale;
        }

        self.prev_block = self.cur_block;
        self.block_pos = 0;
    }
}

/// Stereo zero-latency partitioned FFT convolver with click-free IR switching crossfade.
pub struct StereoConvolver {
    enabled: bool,
    sample_rate_hz: u32,
    mode: IrChannelMode,
    active: [Option<ChannelConvolver>; MAX_CONV_CHANNELS],
    previous: [Option<ChannelConvolver>; MAX_CONV_CHANNELS],
    fade_pos: usize,
    fade_total: usize,
    fft_fwd: Arc<dyn Fft<f64>>,
    fft_inv: Arc<dyn Fft<f64>>,
}

impl StereoConvolver {
    pub fn new(sample_rate_hz: u32) -> Self {
        let mut planner = FftPlanner::<f64>::new();
        let fft_fwd = planner.plan_fft_forward(FFT_SIZE);
        let fft_inv = planner.plan_fft_inverse(FFT_SIZE);
        Self {
            enabled: false,
            sample_rate_hz: sample_rate_hz.max(8_000),
            mode: IrChannelMode::StereoToStereo,
            active: [None, None],
            previous: [None, None],
            fade_pos: 0,
            fade_total: 0,
            fft_fwd,
            fft_inv,
        }
    }

    pub fn is_active(&self) -> bool {
        self.enabled && (self.active[0].is_some() || self.active[1].is_some())
    }

    pub fn clear(&mut self) {
        self.enabled = false;
        self.active = [None, None];
        self.previous = [None, None];
        self.fade_pos = 0;
        self.fade_total = 0;
    }

    pub fn set_ir(
        &mut self,
        ir: Option<&ImpulseResponseData>,
        mode: IrChannelMode,
        sample_rate_hz: u32,
        crossfade_switch: bool,
    ) {
        self.sample_rate_hz = sample_rate_hz.max(8_000);
        self.mode = mode;

        if crossfade_switch && self.is_active() {
            self.previous = [self.active[0].take(), self.active[1].take()];
            self.fade_total = ((IR_CROSSFADE_MS * 0.001 * f64::from(self.sample_rate_hz)).round()
                as usize)
                .max(1);
            self.fade_pos = 0;
        } else {
            self.previous = [None, None];
            self.fade_pos = 0;
            self.fade_total = 0;
        }

        let Some(data) = ir else {
            self.enabled = false;
            self.active = [None, None];
            return;
        };
        if data.channels.is_empty() || data.channels.iter().all(|c| c.is_empty()) {
            self.enabled = false;
            self.active = [None, None];
            return;
        }

        let ir_l = &data.channels[0];
        let ir_r = match mode {
            IrChannelMode::MonoToBoth => &data.channels[0],
            IrChannelMode::StereoToStereo | IrChannelMode::PerChannel => {
                data.channels.get(1).unwrap_or(&data.channels[0])
            }
        };

        self.active = [
            Some(ChannelConvolver::new(
                ir_l,
                Arc::clone(&self.fft_fwd),
                Arc::clone(&self.fft_inv),
            )),
            Some(ChannelConvolver::new(
                ir_r,
                Arc::clone(&self.fft_fwd),
                Arc::clone(&self.fft_inv),
            )),
        ];
        self.enabled = true;
    }

    pub fn reset(&mut self) {
        for c in self.active.iter_mut().flatten() {
            c.reset();
        }
        self.previous = [None, None];
        self.fade_pos = 0;
        self.fade_total = 0;
    }

    /// Process interleaved `f64` samples in-place. Zero heap allocations.
    pub fn process_interleaved_f64(&mut self, samples: &mut [f64], channels: usize) {
        if !self.is_active() || channels == 0 {
            return;
        }
        let frames = samples.len() / channels;
        for f in 0..frames {
            let base = f * channels;
            let fading = self.fade_total > 0 && self.fade_pos < self.fade_total;
            let t = if fading {
                self.fade_pos as f64 / self.fade_total as f64
            } else {
                1.0
            };
            for c in 0..channels.min(MAX_CONV_CHANNELS) {
                let x = samples[base + c];
                let new_y = match self.active[c].as_mut() {
                    Some(conv) => conv.process_sample(x),
                    None => x,
                };
                if fading {
                    let old_y = match self.previous[c].as_mut() {
                        Some(conv) => conv.process_sample(x),
                        None => x,
                    };
                    samples[base + c] = old_y * (1.0 - t) + new_y * t;
                } else {
                    samples[base + c] = new_y;
                }
            }
            if fading {
                self.fade_pos += 1;
                if self.fade_pos >= self.fade_total {
                    self.previous = [None, None];
                }
            }
        }
    }

    /// Process interleaved `f32` samples using `f64` internal convolution precision.
    pub fn process_interleaved_f32(&mut self, samples: &mut [f32], channels: usize) {
        if !self.is_active() || channels == 0 {
            return;
        }
        let frames = samples.len() / channels;
        for f in 0..frames {
            let base = f * channels;
            let mut frame = [0.0_f64; MAX_CONV_CHANNELS];
            let ch = channels.min(MAX_CONV_CHANNELS);
            for c in 0..ch {
                frame[c] = f64::from(samples[base + c]);
            }
            self.process_interleaved_f64(&mut frame[..ch], ch);
            for c in 0..ch {
                samples[base + c] = frame[c] as f32;
            }
        }
    }
}
