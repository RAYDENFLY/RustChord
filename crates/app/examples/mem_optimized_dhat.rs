#[cfg(feature = "dhat-heap")]
#[global_allocator]
static ALLOC: dhat::Alloc = dhat::Alloc;

use std::io::Cursor;

use bitchord_audio_engine::dsp::DspProcessor;
use bitchord_audio_engine::{ChannelLayout, PcmBuffer, PcmSamples, PcmSpec, SampleFormat};
use bitchord_audio_output::{OutputSampleFormat, create_pcm_ring};
use bitchord_library::ArtworkCache;
use image::{GenericImageView, ImageFormat, RgbaImage};

fn make_synthetic_png(dim: u32, seed: u8) -> Vec<u8> {
    let mut img = RgbaImage::new(dim, dim);
    for (x, y, px) in img.enumerate_pixels_mut() {
        px.0 = [
            ((x as u8).wrapping_add(seed)),
            ((y as u8).wrapping_mul(2)),
            seed.wrapping_add((x ^ y) as u8),
            255,
        ];
    }
    let mut out = Cursor::new(Vec::new());
    let _ = img.write_to(&mut out, ImageFormat::Png);
    out.into_inner()
}

fn main() {
    #[cfg(feature = "dhat-heap")]
    let _profiler = dhat::Profiler::new_heap();

    // 1. Bounded ArtworkCache (16 MiB cap) + size-aware decode (226px display size)
    let tmp_dir = std::env::temp_dir().join("rustcord_dhat_optimized");
    let cache = ArtworkCache::new(tmp_dir.clone());
    let mut decoded_holders = Vec::new();
    let sample_1200 = make_synthetic_png(1200, 17);
    for i in 0..24 {
        let key = format!("https://example.com/cover_{i}.jpg");
        let _ = cache.store_bytes(&key, &sample_1200);
        if let Some(bytes) = cache.get_cached(&key)
            && let Ok(img) = image::load_from_memory(&bytes)
        {
            let (w, h) = img.dimensions();
            let bounded = if w > 226 || h > 226 {
                img.thumbnail(226, 226)
            } else {
                img
            };
            let rgba = bounded.to_rgba8();
            decoded_holders.push(rgba.into_raw());
        }
    }

    // 2. Dynamic 350ms ring buffer (33,600 samples at 48kHz stereo) + in-place DSP
    let (_prod, _cons) = create_pcm_ring(OutputSampleFormat::F32, 33_600);
    let mut dsp = DspProcessor::new(48_000);
    let mut dsp_scratch = Vec::new();
    let mut reusable_raw = PcmBuffer {
        spec: PcmSpec {
            sample_rate_hz: 48_000,
            channels: 2,
            channel_layout: ChannelLayout::Stereo,
            sample_format: SampleFormat::F32,
            valid_bit_depth: Some(32),
            interleaved: true,
        },
        frames: 1024,
        samples: PcmSamples::F32(vec![0.0; 2048]),
        pts_secs: 0.0,
    };
    for p in 0..400 {
        if let PcmSamples::F32(ref mut v) = reusable_raw.samples {
            v.fill(((p % 100) as f32) * 0.001);
        }
        reusable_raw.pts_secs = p as f64 * (1024.0 / 48_000.0);
        dsp.process_pcm_buffer_in_place(&mut reusable_raw, &mut dsp_scratch);
    }

    // 3. History paginated (50 items)
    let mut history_rows = Vec::with_capacity(50);
    for i in 0..50 {
        history_rows.push(format!("track_{i}:Artist Name - Song Title {i}"));
    }

    let (enc_cnt, enc_bytes) = cache.mem_stats();
    println!(
        "Optimized simulation complete: decoded_covers={}, enc_cache=({}, {} bytes), history_rows={}",
        decoded_holders.len(),
        enc_cnt,
        enc_bytes,
        history_rows.len()
    );
    let _ = std::fs::remove_dir_all(&tmp_dir);
}
