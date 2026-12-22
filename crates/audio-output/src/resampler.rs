use bitchord_audio_engine::{ChannelLayout, PcmBuffer, PcmSamples, PcmSpec, SampleFormat};
use rubato::audioadapter_buffers::owned::InterleavedOwned;
use rubato::{Fft, FixedSync, Indexing, Resampler};

use crate::error::OutputError;
use crate::types::ResamplerPreset;

const RESAMPLER_CHUNK_FRAMES: usize = 1024;

/// High-quality off-callback FFT sample-rate converter powered by `rubato`.
///
/// Only instantiated when `negotiated.resampling_required == true` in non-bit-perfect mode.
/// Runs exclusively on the decoder thread; never invoked inside real-time audio callbacks.
pub struct PcmResampler {
    inner: Fft<f64>,
    channels: usize,
    dst_rate_hz: u32,
    pending_interleaved: Vec<f64>,
}

impl PcmResampler {
    pub fn new(src_rate_hz: u32, dst_rate_hz: u32, channels: u8) -> Result<Self, OutputError> {
        Self::with_preset(
            src_rate_hz,
            dst_rate_hz,
            channels,
            ResamplerPreset::Balanced,
        )
    }

    pub fn with_preset(
        src_rate_hz: u32,
        dst_rate_hz: u32,
        channels: u8,
        preset: ResamplerPreset,
    ) -> Result<Self, OutputError> {
        let ch = usize::from(channels.max(1));
        let chunk_frames = match preset {
            ResamplerPreset::Fast => 512,
            ResamplerPreset::Balanced => RESAMPLER_CHUNK_FRAMES,
            ResamplerPreset::High => 2048,
        };
        let inner = Fft::<f64>::new(
            src_rate_hz as usize,
            dst_rate_hz as usize,
            chunk_frames,
            ch,
            FixedSync::Input,
        )
        .map_err(|e| OutputError::StreamBuildFailed(format!("resampler init failed: {e}")))?;

        Ok(Self {
            inner,
            channels: ch,
            dst_rate_hz,
            pending_interleaved: Vec::with_capacity(chunk_frames * ch * 2),
        })
    }

    pub fn reset(&mut self) {
        self.inner.reset();
        self.pending_interleaved.clear();
    }

    /// Push a decoded `PcmBuffer` and return resampled `PcmBuffer`s at `dst_rate_hz`.
    pub fn process(&mut self, buf: &PcmBuffer) -> Result<Vec<PcmBuffer>, OutputError> {
        push_pcm_as_f64(&mut self.pending_interleaved, buf);
        let mut out_buffers = Vec::new();
        let req_frames = self.inner.input_frames_next();
        let req_samples = req_frames * self.channels;

        while self.pending_interleaved.len() >= req_samples {
            let chunk: Vec<f64> = self.pending_interleaved.drain(..req_samples).collect();
            let resampled = self.resample_chunk(&chunk, req_frames, None, buf.pts_secs)?;
            if resampled.frames > 0 {
                out_buffers.push(resampled);
            }
        }
        Ok(out_buffers)
    }

    /// Flush remaining partial frames at end-of-stream.
    pub fn flush(&mut self, pts_secs: f64) -> Result<Option<PcmBuffer>, OutputError> {
        let remaining_frames = self.pending_interleaved.len() / self.channels;
        if remaining_frames == 0 {
            return Ok(None);
        }
        let req_frames = self.inner.input_frames_next();
        let mut chunk = std::mem::take(&mut self.pending_interleaved);
        chunk.resize(req_frames * self.channels, 0.0);
        let indexing = Indexing::new().partial_len(remaining_frames);
        let resampled = self.resample_chunk(&chunk, req_frames, Some(&indexing), pts_secs)?;
        Ok((resampled.frames > 0).then_some(resampled))
    }

    fn resample_chunk(
        &mut self,
        input_data: &[f64],
        in_frames: usize,
        indexing: Option<&Indexing>,
        pts_secs: f64,
    ) -> Result<PcmBuffer, OutputError> {
        let in_adapter = InterleavedOwned::new_from(input_data.to_vec(), self.channels, in_frames)
            .map_err(|e| OutputError::StreamBuildFailed(format!("resampler input error: {e}")))?;
        let out_max = self.inner.output_frames_next();
        let mut out_adapter = InterleavedOwned::<f64>::new(0.0, self.channels, out_max);

        let (_used_in, produced_out) = self
            .inner
            .process_into_buffer(&in_adapter, &mut out_adapter, indexing)
            .map_err(|e| OutputError::StreamBuildFailed(format!("resampler process error: {e}")))?;

        let raw = out_adapter.take_data();
        let f32_samples: Vec<f32> = raw
            .into_iter()
            .take(produced_out * self.channels)
            .map(|s| (s as f32).clamp(-1.0, 1.0))
            .collect();

        Ok(PcmBuffer {
            spec: PcmSpec {
                sample_rate_hz: self.dst_rate_hz,
                channels: self.channels as u8,
                channel_layout: ChannelLayout::from_count(self.channels as u8),
                sample_format: SampleFormat::F32,
                valid_bit_depth: None,
                interleaved: true,
            },
            frames: produced_out,
            samples: PcmSamples::F32(f32_samples),
            pts_secs,
        })
    }
}

fn push_pcm_as_f64(dst: &mut Vec<f64>, buf: &PcmBuffer) {
    match &buf.samples {
        PcmSamples::F32(v) => {
            dst.extend(v.iter().map(|&s| f64::from(s)));
        }
        PcmSamples::I32(v) => {
            let scale = match buf.spec.sample_format {
                SampleFormat::S16 => 32_768.0_f64,
                SampleFormat::S24 => 8_388_608.0_f64,
                SampleFormat::S32 | SampleFormat::F32 => 2_147_483_648.0_f64,
            };
            dst.extend(v.iter().map(|&s| (f64::from(s) / scale).clamp(-1.0, 1.0)));
        }
    }
}
