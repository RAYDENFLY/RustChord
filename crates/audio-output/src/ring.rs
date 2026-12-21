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
        Self {
            volume_bits: AtomicU32::new(volume.clamp(0.0, 1.0).to_bits()),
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

fn convert_to_target_i32(buf: &PcmBuffer, target: OutputSampleFormat) -> Vec<i32> {
    match (&buf.samples, target) {
        (PcmSamples::I32(v), OutputSampleFormat::I16) => match buf.spec.sample_format {
            SampleFormat::S16 => v.iter().map(|&s| s.clamp(-32768, 32767)).collect(),
            SampleFormat::S24 => v.iter().map(|&s| (s >> 8).clamp(-32768, 32767)).collect(),
            SampleFormat::S32 | SampleFormat::F32 => v.iter().map(|&s| s >> 16).collect(),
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
        (PcmSamples::F32(v), OutputSampleFormat::I16) => v
            .iter()
            .map(|&s| (s.clamp(-1.0, 1.0) * 32_767.0).round() as i32)
            .collect(),
        (PcmSamples::F32(v), OutputSampleFormat::I24In32) => v
            .iter()
            .map(|&s| ((s.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32) << 8)
            .collect(),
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
    } else if !state.bypass_software_volume() {
        let vol = state.volume();
        if (vol - 1.0).abs() > f32::EPSILON {
            for sample in out.iter_mut().take(read) {
                *sample *= vol;
            }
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

    let vol = if state.is_muted() {
        0.0
    } else if state.bypass_software_volume() {
        1.0
    } else {
        state.volume()
    };

    let mut read_samples = 0usize;
    for slot in out.iter_mut() {
        match cons.try_pop() {
            Some(s) => {
                read_samples += 1;
                let scaled = if (vol - 1.0).abs() <= f32::EPSILON {
                    s
                } else {
                    (s as f32 * vol).round() as i32
                };
                *slot = scaled.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            }
            None => {
                *slot = 0;
            }
        }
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
    } else if !state.bypass_software_volume() {
        let vol = state.volume();
        if (vol - 1.0).abs() > f32::EPSILON {
            for sample in out.iter_mut().take(read) {
                *sample = (*sample as f64 * f64::from(vol)).round() as i32;
            }
        }
    }

    if channels > 0 && read > 0 {
        state
            .played_frames
            .fetch_add((read / channels) as u64, Ordering::Relaxed);
    }
}
