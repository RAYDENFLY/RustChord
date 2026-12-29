use std::f64::consts::TAU;
use std::sync::Arc;

use bitchord_audio_engine::{ChannelLayout, PcmBuffer, PcmSamples, PcmSpec, SampleFormat};
use bitchord_audio_output::{
    OutputSampleFormat, OutputSharedState, PcmResampler, ResamplerPreset, create_pcm_ring,
    fill_f32_output, fill_i16_output, fill_i32_output, push_pcm_buffer,
};

fn goertzel_mag(samples: &[f64], freq_hz: f64, sr_hz: f64) -> f64 {
    let n = samples.len();
    if n == 0 {
        return 0.0;
    }
    let k = (n as f64 * freq_hz) / sr_hz;
    let omega = TAU * k / (n as f64);
    let coeff = 2.0 * omega.cos();
    let mut s_prev = 0.0_f64;
    let mut s_prev2 = 0.0_f64;
    let mut win_sum = 0.0_f64;
    for (i, &x) in samples.iter().enumerate() {
        let w = 0.5 * (1.0 - (TAU * i as f64 / (n as f64)).cos());
        win_sum += w;
        let s = x * w + coeff * s_prev - s_prev2;
        s_prev2 = s_prev;
        s_prev = s;
    }
    let real = s_prev - s_prev2 * omega.cos();
    let imag = s_prev2 * omega.sin();
    (2.0 * (real * real + imag * imag).sqrt()) / win_sum.max(1.0)
}

fn measure_thdn_db(samples: &[f64], fund_hz: f64, sr_hz: f64) -> (f64, f64) {
    let trim = samples.len() / 20;
    let sig = &samples[trim..samples.len() - trim];
    let n = sig.len();
    let omega = TAU * fund_hz / sr_hz;
    let mut sum_cc = 0.0;
    let mut sum_ss = 0.0;
    let mut sum_cs = 0.0;
    let mut sum_xc = 0.0;
    let mut sum_xs = 0.0;
    let mut sum_x = 0.0;
    for (i, &x) in sig.iter().enumerate() {
        let p = omega * i as f64;
        let c = p.cos();
        let s = p.sin();
        sum_x += x;
        sum_cc += c * c;
        sum_ss += s * s;
        sum_cs += c * s;
        sum_xc += x * c;
        sum_xs += x * s;
    }
    let dc = sum_x / n as f64;
    let det = sum_cc * sum_ss - sum_cs * sum_cs;
    let a = (sum_xc * sum_ss - sum_xs * sum_cs) / det.max(1e-30);
    let b = (sum_xs * sum_cc - sum_xc * sum_cs) / det.max(1e-30);
    let fund_rms = ((a * a + b * b) * 0.5).sqrt();

    let mut err_sq = 0.0;
    for (i, &x) in sig.iter().enumerate() {
        let p = omega * i as f64;
        let est = dc + a * p.cos() + b * p.sin();
        let r = x - est;
        err_sq += r * r;
    }
    let noise_rms = (err_sq / n as f64).sqrt();
    let thdn_db = if fund_rms > 1e-12 {
        20.0 * (noise_rms.max(1e-15) / fund_rms).log10()
    } else {
        0.0
    };
    let fund_dbfs = 20.0 * ((fund_rms * std::f64::consts::SQRT_2).max(1e-15)).log10();
    (fund_dbfs, thdn_db)
}

#[test]
#[ignore = "audiophile objective loopback measurement"]
fn audiophile_output_loopback_report() {
    println!("\n=== 2. RESAMPLER (RUBATO) BENCHMARK ===");
    for (src_sr, dst_sr) in [(44_100_u32, 48_000_u32), (96_000_u32, 48_000_u32)] {
        for preset in [
            ResamplerPreset::Fast,
            ResamplerPreset::Balanced,
            ResamplerPreset::High,
        ] {
            let mut res = PcmResampler::with_preset(src_sr, dst_sr, 1, preset).unwrap();
            let frames = src_sr as usize;
            let amp = 10_f64.powf(-3.0 / 20.0);
            let input: Vec<f32> = (0..frames)
                .map(|i| (amp * (TAU * 1000.0 * i as f64 / src_sr as f64).sin()) as f32)
                .collect();
            let buf = PcmBuffer {
                spec: PcmSpec {
                    sample_rate_hz: src_sr,
                    channels: 1,
                    channel_layout: ChannelLayout::Mono,
                    sample_format: SampleFormat::F32,
                    valid_bit_depth: None,
                    interleaved: true,
                },
                frames,
                samples: PcmSamples::F32(input),
                pts_secs: 0.0,
            };
            let mut out_f64 = Vec::new();
            for b in res.process(&buf).unwrap() {
                out_f64.extend(b.to_f32_interleaved().into_iter().map(f64::from));
            }
            if let Some(b) = res.flush(0.0).unwrap() {
                out_f64.extend(b.to_f32_interleaved().into_iter().map(f64::from));
            }
            let (fund_db, thdn_db) = measure_thdn_db(&out_f64, 1000.0, f64::from(dst_sr));

            let pb_freq = if src_sr == 44_100 { 18_000.0 } else { 20_000.0 };
            let mut res_pb = PcmResampler::with_preset(src_sr, dst_sr, 1, preset).unwrap();
            let pb_in: Vec<f32> = (0..frames)
                .map(|i| (amp * (TAU * pb_freq * i as f64 / src_sr as f64).sin()) as f32)
                .collect();
            let pb_buf = PcmBuffer {
                samples: PcmSamples::F32(pb_in),
                ..buf.clone()
            };
            let mut pb_out = Vec::new();
            for b in res_pb.process(&pb_buf).unwrap() {
                pb_out.extend(b.to_f32_interleaved().into_iter().map(f64::from));
            }
            let pb_mag = goertzel_mag(
                &pb_out[2048..pb_out.len() - 2048],
                pb_freq,
                f64::from(dst_sr),
            );
            let pb_err_db = 20.0 * (pb_mag / amp).max(1e-12).log10();

            let sb_db = if src_sr == 96_000 {
                let mut res_sb = PcmResampler::with_preset(src_sr, dst_sr, 1, preset).unwrap();
                let sb_in: Vec<f32> = (0..frames)
                    .map(|i| (amp * (TAU * 30_000.0 * i as f64 / src_sr as f64).sin()) as f32)
                    .collect();
                let sb_buf = PcmBuffer {
                    samples: PcmSamples::F32(sb_in),
                    ..buf.clone()
                };
                let mut sb_out = Vec::new();
                for b in res_sb.process(&sb_buf).unwrap() {
                    sb_out.extend(b.to_f32_interleaved().into_iter().map(f64::from));
                }
                let alias_mag = goertzel_mag(
                    &sb_out[2048..sb_out.len() - 2048],
                    18_000.0,
                    f64::from(dst_sr),
                );
                20.0 * (alias_mag / amp).max(1e-12).log10()
            } else {
                0.0
            };

            println!(
                "  {src_sr}->{dst_sr} {preset:?}: 1kHz_level={fund_db:.3}dBFS THD+N={thdn_db:.2}dB passband({pb_freq}Hz)={pb_err_db:+.4}dB stopband_30kHz={sb_db:.2}dB"
            );
        }
    }

    println!("\n=== 3. BIT DEPTH & DITHER (24-bit -90 dBFS -> 16-bit) ===");
    let sr = 48_000_u32;
    let frames = 48_000_usize;
    let amp_90 = 10_f64.powf(-90.0 / 20.0);
    let sine_90: Vec<f32> = (0..frames)
        .map(|i| (amp_90 * (TAU * 997.0 * i as f64 / f64::from(sr)).sin()) as f32)
        .collect();
    let buf_90 = PcmBuffer {
        spec: PcmSpec {
            sample_rate_hz: sr,
            channels: 1,
            channel_layout: ChannelLayout::Mono,
            sample_format: SampleFormat::F32,
            valid_bit_depth: Some(24),
            interleaved: true,
        },
        frames,
        samples: PcmSamples::F32(sine_90),
        pts_secs: 0.0,
    };
    let (mut prod, cons) = create_pcm_ring(OutputSampleFormat::I16, frames * 2);
    push_pcm_buffer(&mut prod, &buf_90, 1, OutputSampleFormat::I16);
    let st = Arc::new(OutputSharedState::new(1.0, false, false));
    st.set_paused(false);
    let mut i16_out = vec![0_i16; frames];
    if let bitchord_audio_output::PcmRingConsumer::I32(mut c) = cons {
        fill_i16_output(&mut c, &mut i16_out, 1, &st);
    }
    let out_f64: Vec<f64> = i16_out.iter().map(|&s| f64::from(s) / 32_768.0).collect();
    let (l90, thdn90) = measure_thdn_db(&out_f64, 997.0, f64::from(sr));
    let h3_mag = goertzel_mag(&out_f64, 997.0 * 3.0, f64::from(sr));
    let h3_db = 20.0 * h3_mag.max(1e-12).log10();
    println!(
        "  24->16 (-90dBFS 997Hz): level={l90:.2}dBFS THD+N={thdn90:.2}dB H3_spur={h3_db:.2}dBFS"
    );

    println!("\n=== 4. VOLUME (FLOAT PATH) ===");
    for vol in [1.0_f32, 0.5_f32, 0.1_f32] {
        let sine: Vec<f32> = (0..frames)
            .map(|i| (0.5 * (TAU * 1000.0 * i as f64 / f64::from(sr)).sin()) as f32)
            .collect();
        let buf = PcmBuffer {
            spec: PcmSpec {
                sample_rate_hz: sr,
                channels: 1,
                channel_layout: ChannelLayout::Mono,
                sample_format: SampleFormat::F32,
                valid_bit_depth: None,
                interleaved: true,
            },
            frames,
            samples: PcmSamples::F32(sine),
            pts_secs: 0.0,
        };
        let (mut prod, cons) = create_pcm_ring(OutputSampleFormat::F32, frames * 2);
        push_pcm_buffer(&mut prod, &buf, 1, OutputSampleFormat::F32);
        let st = Arc::new(OutputSharedState::new(vol, false, false));
        st.set_paused(false);
        let mut f32_out = vec![0.0_f32; frames];
        if let bitchord_audio_output::PcmRingConsumer::F32(mut c) = cons {
            fill_f32_output(&mut c, &mut f32_out, 1, &st);
        }
        let out_f64: Vec<f64> = f32_out.iter().map(|&s| f64::from(s)).collect();
        let (lvl, thdn) = measure_thdn_db(&out_f64, 1000.0, f64::from(sr));
        println!(
            "  vol={:.0}%: level={lvl:.2}dBFS THD+N={thdn:.2}dB",
            vol * 100.0
        );
    }

    println!("\n=== 6. BIT-PERFECT END-TO-END CHECKSUM ===");
    let mut bp_in = Vec::with_capacity(4096 * 2);
    for i in 0..4096 {
        let s = ((TAU * 16.0 * i as f64 / 4096.0).sin() * 8_388_607.0).round() as i32;
        bp_in.push(s);
        bp_in.push(s);
    }
    let expected_i24_in_32: Vec<i32> = bp_in.iter().map(|&s| s << 8).collect();
    let bp_buf = PcmBuffer {
        spec: PcmSpec {
            sample_rate_hz: 96_000,
            channels: 2,
            channel_layout: ChannelLayout::Stereo,
            sample_format: SampleFormat::S24,
            valid_bit_depth: Some(24),
            interleaved: true,
        },
        frames: 4096,
        samples: PcmSamples::I32(bp_in),
        pts_secs: 0.0,
    };
    let (mut prod, cons) = create_pcm_ring(OutputSampleFormat::I24In32, 4096 * 4);
    push_pcm_buffer(&mut prod, &bp_buf, 2, OutputSampleFormat::I24In32);
    let st_bp = Arc::new(OutputSharedState::new(0.25, false, true));
    st_bp.set_paused(false);
    let mut bp_out = vec![0_i32; 4096 * 2];
    if let bitchord_audio_output::PcmRingConsumer::I32(mut c) = cons {
        fill_i32_output(&mut c, &mut bp_out, 2, &st_bp);
    }
    println!(
        "  24-bit I24In32 ring->callback exact match: {}",
        bp_out == expected_i24_in_32
    );
    assert_eq!(bp_out, expected_i24_in_32);
}
