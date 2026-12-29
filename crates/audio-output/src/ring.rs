use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use bitchord_audio_engine::{PcmBuffer, PcmSamples, SampleFormat};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};

use crate::types::OutputSampleFormat;

/// Lock-free shared state between `PlaybackController` and the real-time audio callback.
///
/// None of the atomic fields block. `last_error` is only written on rare stream-error events
/// outside the hot PCM fill path.
pub struct OutputSharedState {
    volume_bits: AtomicU32,
    smoothed_volume_bits: AtomicU32,
    muted: AtomicBool,
    paused: AtomicBool,
    bypass_software_volume: AtomicBool,
    underrun_count: AtomicU64,
    played_frames: AtomicU64,
    flush_requested: AtomicBool,
    disconnected: AtomicBool,
    last_error: Mutex<Option<String>>,
}

impl OutputSharedState {
    pub fn new(volume: f32, muted: bool, bypass_software_volume: bool) -> Self {
        let clamped = volume.clamp(0.0, 1.0).to_bits();
        Self {
            volume_bits: AtomicU32::new(clamped),
            smoothed_volume_bits: AtomicU32::new(clamped),
            muted: AtomicBool::new(muted),
            paused: AtomicBool::new(true),
            bypass_software_volume: AtomicBool::new(bypass_software_volume),
            underrun_count: AtomicU64::new(0),
            played_frames: AtomicU64::new(0),
            flush_requested: AtomicBool::new(false),
            disconnected: AtomicBool::new(false),
            last_error: Mutex::new(None),
        }
    }

    pub fn set_volume(&self, volume: f32) {
        self.volume_bits
            .store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Release);
    }

    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Acquire))
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Release);
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Acquire)
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub fn bypass_software_volume(&self) -> bool {
        self.bypass_software_volume.load(Ordering::Acquire)
    }

    /// Advance smoothed volume towards target over ~30 ms (`max_step = 1/1440` per frame at 48 kHz)
    /// to eliminate zipper noise / clicks on volume changes. Lock-free and zero-allocation.
    #[inline]
    fn begin_volume_ramp(&self) -> (f32, f32) {
        let target = if self.is_muted() {
            0.0
        } else if self.bypass_software_volume() {
            1.0
        } else {
            self.volume()
        };
        let prev = f32::from_bits(self.smoothed_volume_bits.load(Ordering::Relaxed));
        (prev, target)
    }

    #[inline]
    fn commit_volume_ramp(&self, current: f32) {
        self.smoothed_volume_bits
            .store(current.to_bits(), Ordering::Relaxed);
    }

    pub fn request_flush(&self) {
        self.flush_requested.store(true, Ordering::Release);
    }

    pub fn reset_played_frames(&self, frames: u64) {
        self.played_frames.store(frames, Ordering::Release);
    }

    pub fn played_frames(&self) -> u64 {
        self.played_frames.load(Ordering::Acquire)
    }

    pub fn underrun_count(&self) -> u64 {
        self.underrun_count.load(Ordering::Acquire)
    }

    pub fn mark_disconnected(&self, reason: String) {
        self.disconnected.store(true, Ordering::Release);
        if let Ok(mut g) = self.last_error.lock() {
            *g = Some(reason);
        }
    }

    pub fn is_disconnected(&self) -> bool {
        self.disconnected.load(Ordering::Acquire)
    }

    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|g| g.clone())
    }
}

/// Producer half of the bounded SPSC PCM ring buffer (owned by decoder thread).
pub enum PcmRingProducer {
    F32(HeapProd<f32>),
    I32(HeapProd<i32>),
}

impl PcmRingProducer {
    pub fn vacant_len(&self) -> usize {
        match self {
            Self::F32(p) => p.vacant_len(),
            Self::I32(p) => p.vacant_len(),
        }
    }
}

/// Consumer half of the bounded SPSC PCM ring buffer (owned by real-time audio callback).
pub enum PcmRingConsumer {
    F32(HeapCons<f32>),
    I32(HeapCons<i32>),
}

/// Create a bounded SPSC ring buffer matching the negotiated `OutputSampleFormat`.
pub fn create_pcm_ring(
    format: OutputSampleFormat,
    capacity_samples: usize,
) -> (PcmRingProducer, PcmRingConsumer) {
    match format {
        OutputSampleFormat::F32 => {
            let (p, c) = HeapRb::<f32>::new(capacity_samples).split();
            (PcmRingProducer::F32(p), PcmRingConsumer::F32(c))
        }
        OutputSampleFormat::I16 | OutputSampleFormat::I24In32 | OutputSampleFormat::I32 => {
            let (p, c) = HeapRb::<i32>::new(capacity_samples).split();
            (PcmRingProducer::I32(p), PcmRingConsumer::I32(c))
        }
    }
}

/// Convert and channel-map a decoded `PcmBuffer` into `target_format` and `target_channels`
/// on the decoder thread, returning the number of samples written to `prod`.
///
/// Only runs on the non-real-time decoder thread; the audio callback remains conversion-free.
pub fn push_pcm_buffer(
    prod: &mut PcmRingProducer,
    buf: &PcmBuffer,
    target_channels: u16,
    target_format: OutputSampleFormat,
) -> usize {
    let src_ch = usize::from(buf.spec.channels.max(1));
    let dst_ch = usize::from(target_channels.max(1));
    let frames = buf.frames;
    if frames == 0 {
        return 0;
    }

    match prod {
        PcmRingProducer::F32(p) => {
            let src_f32 = buf.to_f32_interleaved();
            if src_ch == dst_ch {
                return p.push_slice(&src_f32);
            }
            let mapped = map_channels_f32(&src_f32, src_ch, dst_ch, frames);
            p.push_slice(&mapped)
        }
        PcmRingProducer::I32(p) => {
            let src_i32 = convert_to_target_i32(buf, target_format);
            if src_ch == dst_ch {
                return p.push_slice(&src_i32);
            }
            let mapped = map_channels_i32(&src_i32, src_ch, dst_ch, frames);
            p.push_slice(&mapped)
        }
    }
}

fn next_tpdf_lsb(rng_state: &mut u64) -> f64 {
    // Two independent uniform [0, 1) draws -> triangular PDF in [-1.0, +1.0] LSB
    let mut x = *rng_state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    let u1 = (x >> 11) as f64 * (1.0 / ((1u64 << 53) as f64));
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    let u2 = (x >> 11) as f64 * (1.0 / ((1u64 << 53) as f64));
    *rng_state = x;
    u1 - u2
}

fn dither_f32_to_i16_slice(src: &[f32], channels: usize) -> Vec<i32> {
    let mut rng =
        0x9E37_79B9_7F4A_7C15_u64 ^ (src.len() as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let ch = channels.clamp(1, 8);
    let mut err_prev = [0.0_f64; 8];
    let mut out = Vec::with_capacity(src.len());
    for (idx, &s) in src.iter().enumerate() {
        let c = idx % ch;
        let scaled = f64::from(s.clamp(-1.0, 1.0)) * 32_767.0;
        // Light 1st-order noise shaping (0.5 * prev_err) + TPDF dither in [-1, +1] LSB
        let shaped = scaled - 0.5 * err_prev[c];
        let dithered = (shaped + next_tpdf_lsb(&mut rng)).round();
        let clamped = dithered.clamp(-32_768.0, 32_767.0);
        err_prev[c] = clamped - shaped;
        out.push(clamped as i32);
    }
    out
}

fn dither_i32_to_i16_slice(src: &[i32], shift_bits: u32, channels: usize) -> Vec<i32> {
    let denom = (1u64 << shift_bits) as f64;
    let mut rng =
        0x517C_C1B7_2722_0A95_u64 ^ (src.len() as u64).wrapping_mul(0x94D0_49BB_1331_11EB);
    let ch = channels.clamp(1, 8);
    let mut err_prev = [0.0_f64; 8];
    let mut out = Vec::with_capacity(src.len());
    for (idx, &s) in src.iter().enumerate() {
        let c = idx % ch;
        let scaled = f64::from(s) / denom;
        let shaped = scaled - 0.5 * err_prev[c];
        let dithered = (shaped + next_tpdf_lsb(&mut rng)).round();
        let clamped = dithered.clamp(-32_768.0, 32_767.0);
        err_prev[c] = clamped - shaped;
        out.push(clamped as i32);
    }
    out
}

fn dither_f32_to_i24_in_32_slice(src: &[f32]) -> Vec<i32> {
    let mut rng = 0xD6E8_FEB8_6659_FD93_u64 ^ (src.len() as u64);
    let mut out = Vec::with_capacity(src.len());
    for &s in src {
        let scaled = f64::from(s.clamp(-1.0, 1.0)) * 8_388_607.0;
        let q = (scaled + next_tpdf_lsb(&mut rng))
            .round()
            .clamp(-8_388_608.0, 8_388_607.0) as i32;
        out.push(q << 8);
    }
    out
}

fn convert_to_target_i32(buf: &PcmBuffer, target: OutputSampleFormat) -> Vec<i32> {
    let ch = usize::from(buf.spec.channels.max(1));
    match (&buf.samples, target) {
        (PcmSamples::I32(v), OutputSampleFormat::I16) => match buf.spec.sample_format {
            SampleFormat::S16 => v.iter().map(|&s| s.clamp(-32768, 32767)).collect(),
            SampleFormat::S24 => dither_i32_to_i16_slice(v, 8, ch),
            SampleFormat::S32 | SampleFormat::F32 => {
                if buf.spec.valid_bit_depth == Some(16) {
                    // MSB-aligned 16-bit in 32-bit container: exact lossless shift
                    v.iter().map(|&s| (s >> 16).clamp(-32768, 32767)).collect()
                } else {
                    dither_i32_to_i16_slice(v, 16, ch)
                }
            }
        },
        (PcmSamples::I32(v), OutputSampleFormat::I24In32) => match buf.spec.sample_format {
            // Symphonia S24/S32: scale MSB-aligned into 32-bit container for WASAPI I24In32
            SampleFormat::S16 => v.iter().map(|&s| s << 16).collect(),
            SampleFormat::S24 => v.iter().map(|&s| s << 8).collect(),
            SampleFormat::S32 | SampleFormat::F32 => v.iter().map(|&s| s & !0xFF).collect(),
        },
        (PcmSamples::I32(v), OutputSampleFormat::I32) => match buf.spec.sample_format {
            SampleFormat::S16 => v.iter().map(|&s| s << 16).collect(),
            SampleFormat::S24 => v.iter().map(|&s| s << 8).collect(),
            SampleFormat::S32 | SampleFormat::F32 => v.clone(),
        },
        (PcmSamples::F32(v), OutputSampleFormat::I16) => dither_f32_to_i16_slice(v, ch),
        (PcmSamples::F32(v), OutputSampleFormat::I24In32) => dither_f32_to_i24_in_32_slice(v),
        (PcmSamples::F32(v), OutputSampleFormat::I32) => v
            .iter()
            .map(|&s| (s.clamp(-1.0, 1.0) * 2_147_483_647.0).round() as i32)
            .collect(),
        (_, OutputSampleFormat::F32) => Vec::new(),
    }
}

fn map_channels_f32(src: &[f32], src_ch: usize, dst_ch: usize, frames: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames * dst_ch);
    for f in 0..frames {
        let base = f * src_ch;
        if src_ch == 1 && dst_ch >= 2 {
            let mono = src.get(base).copied().unwrap_or(0.0);
            out.push(mono);
            out.push(mono);
            out.resize(out.len() + (dst_ch - 2), 0.0);
        } else if src_ch >= 2 && dst_ch == 1 {
            let l = src.get(base).copied().unwrap_or(0.0);
            let r = src.get(base + 1).copied().unwrap_or(0.0);
            out.push((l + r) * 0.5);
        } else {
            for c in 0..dst_ch {
                out.push(src.get(base + c).copied().unwrap_or(0.0));
            }
        }
    }
    out
}

fn map_channels_i32(src: &[i32], src_ch: usize, dst_ch: usize, frames: usize) -> Vec<i32> {
    let mut out = Vec::with_capacity(frames * dst_ch);
    for f in 0..frames {
        let base = f * src_ch;
        if src_ch == 1 && dst_ch >= 2 {
            let mono = src.get(base).copied().unwrap_or(0);
            out.push(mono);
            out.push(mono);
            out.resize(out.len() + (dst_ch - 2), 0);
        } else if src_ch >= 2 && dst_ch == 1 {
            let l = i64::from(src.get(base).copied().unwrap_or(0));
            let r = i64::from(src.get(base + 1).copied().unwrap_or(0));
            out.push(((l + r) / 2) as i32);
        } else {
            for c in 0..dst_ch {
                out.push(src.get(base + c).copied().unwrap_or(0));
            }
        }
    }
    out
}

/// Real-time callback helper for `f32` output buffers. Lock-free and zero-allocation.
pub fn fill_f32_output(
    cons: &mut HeapCons<f32>,
    out: &mut [f32],
    channels: usize,
    state: &OutputSharedState,
) {
    if state.flush_requested.swap(false, Ordering::AcqRel) {
        cons.clear();
    }
    if state.is_paused() {
        out.fill(0.0);
        return;
    }

    let read = cons.pop_slice(out);
    if read < out.len() {
        out[read..].fill(0.0);
        state.underrun_count.fetch_add(1, Ordering::Relaxed);
    }

    if state.is_muted() {
        out.fill(0.0);
        state.commit_volume_ramp(0.0);
    } else if !state.bypass_software_volume() {
        let (mut cur_vol, target_vol) = state.begin_volume_ramp();
        let ch = channels.max(1);
        let frames = read / ch;
        if (cur_vol - target_vol).abs() > 1e-6 && frames > 0 {
            let max_step = 1.0 / 1440.0_f32; // ~30 ms full-scale ramp @ 48 kHz
            let step = (target_vol - cur_vol)
                .clamp(-max_step * frames as f32, max_step * frames as f32)
                / frames as f32;
            for f in 0..frames {
                cur_vol += step;
                let base = f * ch;
                for c in 0..ch {
                    out[base + c] *= cur_vol;
                }
            }
            if (target_vol - cur_vol).abs() <= max_step {
                cur_vol = target_vol;
            }
            state.commit_volume_ramp(cur_vol);
        } else if (target_vol - 1.0).abs() > f32::EPSILON {
            for sample in out.iter_mut().take(read) {
                *sample *= target_vol;
            }
            state.commit_volume_ramp(target_vol);
        } else {
            state.commit_volume_ramp(1.0);
        }
    }

    if channels > 0 && read > 0 {
        state
            .played_frames
            .fetch_add((read / channels) as u64, Ordering::Relaxed);
    }
}

/// Real-time callback helper for `i16` output buffers. Lock-free and zero-allocation.
pub fn fill_i16_output(
    cons: &mut HeapCons<i32>,
    out: &mut [i16],
    channels: usize,
    state: &OutputSharedState,
) {
    if state.flush_requested.swap(false, Ordering::AcqRel) {
        cons.clear();
    }
    if state.is_paused() {
        out.fill(0);
        return;
    }

    let muted = state.is_muted();
    let (mut cur_vol, target_vol) = state.begin_volume_ramp();
    let ch = channels.max(1);
    let total_frames = out.len() / ch;
    let max_step = 1.0 / 1440.0_f32;
    let step = if !muted && total_frames > 0 {
        (target_vol - cur_vol).clamp(
            -max_step * total_frames as f32,
            max_step * total_frames as f32,
        ) / total_frames as f32
    } else {
        0.0
    };

    let mut read_samples = 0usize;
    for (idx, slot) in out.iter_mut().enumerate() {
        if !muted && idx % ch == 0 && (cur_vol - target_vol).abs() > 1e-6 {
            cur_vol += step;
        }
        match cons.try_pop() {
            Some(s) => {
                read_samples += 1;
                if muted {
                    *slot = 0;
                } else {
                    let scaled = if (cur_vol - 1.0).abs() <= f32::EPSILON {
                        s
                    } else {
                        (s as f32 * cur_vol).round() as i32
                    };
                    *slot = scaled.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                }
            }
            None => {
                *slot = 0;
            }
        }
    }
    if muted {
        state.commit_volume_ramp(0.0);
    } else {
        if (target_vol - cur_vol).abs() <= max_step {
            cur_vol = target_vol;
        }
        state.commit_volume_ramp(cur_vol);
    }

    if read_samples < out.len() {
        state.underrun_count.fetch_add(1, Ordering::Relaxed);
    }
    if channels > 0 && read_samples > 0 {
        state
            .played_frames
            .fetch_add((read_samples / channels) as u64, Ordering::Relaxed);
    }
}

/// Real-time callback helper for `i32` / `I24In32` output buffers. Lock-free and zero-allocation.
pub fn fill_i32_output(
    cons: &mut HeapCons<i32>,
    out: &mut [i32],
    channels: usize,
    state: &OutputSharedState,
) {
    if state.flush_requested.swap(false, Ordering::AcqRel) {
        cons.clear();
    }
    if state.is_paused() {
        out.fill(0);
        return;
    }

    let read = cons.pop_slice(out);
    if read < out.len() {
        out[read..].fill(0);
        state.underrun_count.fetch_add(1, Ordering::Relaxed);
    }

    if state.is_muted() {
        out.fill(0);
        state.commit_volume_ramp(0.0);
    } else if !state.bypass_software_volume() {
        let (mut cur_vol, target_vol) = state.begin_volume_ramp();
        let ch = channels.max(1);
        let frames = read / ch;
        if (cur_vol - target_vol).abs() > 1e-6 && frames > 0 {
            let max_step = 1.0 / 1440.0_f32;
            let step = (target_vol - cur_vol)
                .clamp(-max_step * frames as f32, max_step * frames as f32)
                / frames as f32;
            for f in 0..frames {
                cur_vol += step;
                let base = f * ch;
                for c in 0..ch {
                    out[base + c] = (out[base + c] as f64 * f64::from(cur_vol)).round() as i32;
                }
            }
            if (target_vol - cur_vol).abs() <= max_step {
                cur_vol = target_vol;
            }
            state.commit_volume_ramp(cur_vol);
        } else if (target_vol - 1.0).abs() > f32::EPSILON {
            for sample in out.iter_mut().take(read) {
                *sample = (*sample as f64 * f64::from(target_vol)).round() as i32;
            }
            state.commit_volume_ramp(target_vol);
        } else {
            state.commit_volume_ramp(1.0);
        }
    }

    if channels > 0 && read > 0 {
        state
            .played_frames
            .fetch_add((read / channels) as u64, Ordering::Relaxed);
    }
}
