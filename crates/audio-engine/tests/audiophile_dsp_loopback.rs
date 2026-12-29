use std::f64::consts::{PI, TAU};
use std::process::Command;

use bitchord_audio_engine::dsp::{
    DspConfig, DspProcessor, EnhancedConfig, EnhancedStyle, EqBandConfig, EqConfig, EqMode,
    FilterType, LimiterConfig,
};
use bitchord_audio_engine::{AudioDecoder, PcmSamples};
use tokio_util::sync::CancellationToken;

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

fn measure_4x_true_peak_db(samples: &[f64]) -> f64 {
    let mut max_abs = 0.0_f64;
    for &s in samples {
        max_abs = max_abs.max(s.abs());
    }
    let n = samples.len();
    for i in 4..n.saturating_sub(4) {
        for phase in 1..=3 {
            let frac = phase as f64 * 0.25;
            let mut acc = 0.0_f64;
            for tap in -3_isize..=4_isize {
                let d = frac - tap as f64;
                let sinc = if d.abs() < 1e-9 {
                    1.0
                } else {
                    (PI * d).sin() / (PI * d)
                };
                let win = 0.5 * (1.0 + (PI * d / 4.0).cos());
                let idx = (i as isize + tap) as usize;
                acc += samples[idx] * sinc * win;
            }
            max_abs = max_abs.max(acc.abs());
        }
    }
    20.0 * max_abs.max(1e-12).log10()
}

fn decode_fixture_i32(path: &std::path::Path) -> (u32, u8, Option<u8>, Vec<i32>) {
    let file = std::fs::File::open(path).expect("open fixture");
    let ext = path.extension().and_then(|e| e.to_str());
    let mut dec = AudioDecoder::open(Box::new(file), ext, CancellationToken::new()).expect("open");
    let fmt = dec.source_format().clone();
    let mut out = Vec::new();
    while let Some(buf) = dec.decode_next_packet().expect("decode") {
        match buf.samples {
            PcmSamples::I32(v) => out.extend_from_slice(&v),
            PcmSamples::F32(v) => {
                for s in v {
                    out.push((s * 2_147_483_648.0) as i32);
                }
            }
        }
    }
    (fmt.sample_rate_hz, fmt.channels, fmt.bits_per_sample, out)
}

fn ffmpeg_decode_s32le(path: &std::path::Path) -> Option<Vec<i32>> {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-f", "s32le", "-acodec", "pcm_s32le", "-"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let mut samples = Vec::with_capacity(out.stdout.len() / 4);
    for &chunk in out.stdout.as_chunks::<4>().0 {
        samples.push(i32::from_le_bytes(chunk));
    }
    Some(samples)
}

#[test]
#[ignore = "audiophile objective loopback measurement"]
fn audiophile_dsp_loopback_report() {
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");

    println!("\n=== 1. DECODER BIT-ACCURACY VS FFMPEG ===");
    for (name, shift_from_s32) in [
        ("sine_16bit_44100.flac", 0),
        ("sine_16bit_48000.wav", 16),
        ("sine_24bit_96000.flac", 0),
        ("sine_24bit_192000.flac", 0),
    ] {
        let p = fixtures.join(name);
        let (sr, ch, bits, sym) = decode_fixture_i32(&p);
        if let Some(ff) = ffmpeg_decode_s32le(&p) {
            let ff_shifted: Vec<i32> = ff.iter().map(|&s| s >> shift_from_s32).collect();
            let min_len = sym.len().min(ff_shifted.len());
            let mut max_diff = 0_i64;
            let mut diff_count = 0_usize;
            for i in 0..min_len {
                let d = (i64::from(sym[i]) - i64::from(ff_shifted[i])).abs();
                if d != 0 {
                    diff_count += 1;
                    max_diff = max_diff.max(d);
                }
            }
            println!(
                "  {name}: sr={sr} ch={ch} bits={bits:?} sym_len={} ff_len={} diff_count={diff_count} max_lsb_diff={max_diff}",
                sym.len(),
                ff_shifted.len()
            );
        }
    }

    for name in ["sine_44100.mp3", "sine_44100.m4a", "sine_44100.ogg"] {
        let p = fixtures.join(name);
        let (sr, ch, _bits, sym) = decode_fixture_i32(&p);
        if let Some(ff) = ffmpeg_decode_s32le(&p) {
            let len_diff = sym.len() as isize - ff.len() as isize;
            let min_len = sym.len().min(ff.len());
            let mut sum_sq = 0.0_f64;
            for i in 0..min_len {
                let a = f64::from(sym[i]) / 2_147_483_648.0;
                let b = f64::from(ff[i]) / 2_147_483_648.0;
                let d = a - b;
                sum_sq += d * d;
            }
            let rms_db = 20.0 * (sum_sq / min_len.max(1) as f64).sqrt().max(1e-12).log10();
            println!(
                "  {name}: sr={sr} ch={ch} sym_len={} ff_len={} len_diff_samples={len_diff} rms_diff_db={rms_db:.2} dB",
                sym.len(),
                ff.len()
            );
        }
    }

    println!("\n=== 5. TRUE-PEAK LIMITER & ENHANCED DSP ===");
    let mut is_sig = Vec::with_capacity(4800 * 2);
    for i in 0..4800 {
        let s = (1.25 * (TAU * 12_000.0 * i as f64 / 48_000.0 + PI / 4.0).sin()) as f32;
        is_sig.push(s);
        is_sig.push(s);
    }
    let mut dsp = DspProcessor::new(48_000);
    dsp.update_config(
        DspConfig {
            limiter: LimiterConfig {
                enabled: true,
                ceiling_db: -1.0,
                ..LimiterConfig::default()
            },
            ..DspConfig::default()
        },
        48_000,
    );
    dsp.process_interleaved_f32(&mut is_sig, 2, 48_000);
    let left: Vec<f64> = is_sig.iter().step_by(2).map(|&s| f64::from(s)).collect();
    let sample_peak_db = 20.0
        * left
            .iter()
            .fold(0.0_f64, |m, &x| m.max(x.abs()))
            .max(1e-12)
            .log10();
    let tp_db = measure_4x_true_peak_db(&left[480..]);
    println!(
        "  Inter-sample fs/4 test (ceiling -1.0 dBTP): sample_peak={sample_peak_db:.2}dBFS 4x_true_peak={tp_db:.2}dBTP"
    );

    let frames = 48_000;
    let mut enh_sig = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let s = (0.5 * (TAU * 1000.0 * i as f64 / 48_000.0).sin()) as f32;
        enh_sig.push(s);
        enh_sig.push(s);
    }
    let mut eq_cfg = EqConfig {
        enabled: true,
        mode: EqMode::Parametric,
        ..EqConfig::default()
    };
    eq_cfg.bands[0] = EqBandConfig {
        enabled: true,
        frequency_hz: 1000.0,
        gain_db: 3.0,
        q: 1.0,
        filter_type: FilterType::Peaking,
    };
    let mut dsp_enh = DspProcessor::new(48_000);
    dsp_enh.update_config(
        DspConfig {
            enhanced: EnhancedConfig {
                enabled: true,
                intensity: 0.5,
                style: EnhancedStyle::Natural,
                ..EnhancedConfig::default()
            },
            eq: eq_cfg,
            limiter: LimiterConfig {
                enabled: true,
                ceiling_db: -1.0,
                ..LimiterConfig::default()
            },
            ..DspConfig::default()
        },
        48_000,
    );
    dsp_enh.process_interleaved_f32(&mut enh_sig, 2, 48_000);
    let enh_l: Vec<f64> = enh_sig.iter().step_by(2).map(|&s| f64::from(s)).collect();
    let (_, enh_thdn) = measure_thdn_db(&enh_l[4800..], 1000.0, 48_000.0);
    let enh_tp = measure_4x_true_peak_db(&enh_l[4800..]);
    let tel = dsp_enh.telemetry();
    println!(
        "  Enhanced+EQ+Limiter (1kHz -6dBFS): THD+N={enh_thdn:.2}dB 4x_true_peak={enh_tp:.2}dBTP limiter_gr={:.2}dB",
        tel.gain_reduction_db
    );
}
