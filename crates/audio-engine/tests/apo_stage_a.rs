use std::f64::consts::TAU;

use bitchord_audio_engine::dsp::apo::{
    ApoConfig, ApoFilterEngine, ApoFilterKind, ApoFilterNode, ChannelTarget,
    compute_apo_auto_headroom_db, export_apo_config, export_autoeq_peq, export_rew_filters,
    parse_apo_config, parse_autoeq_peq,
};
use bitchord_audio_engine::dsp::{CascadeTopology, DspConfig, DspProcessor};

fn measure_steady_gain_db(engine: &mut ApoFilterEngine, freq_hz: f64, sr_hz: u32) -> f64 {
    engine.reset();
    let total_frames = sr_hz as usize; // 1.0 s
    let mut buf = Vec::with_capacity(total_frames * 2);
    for i in 0..total_frames {
        let s = 0.25 * (TAU * freq_hz * i as f64 / f64::from(sr_hz)).sin();
        buf.push(s);
        buf.push(s);
    }
    engine.process_interleaved_f64(&mut buf, 2);

    // Measure RMS on last 25% (steady state after 30 ms smoothing & transient settle)
    let start = total_frames * 3 / 4;
    let mut in_sq = 0.0_f64;
    let mut out_sq = 0.0_f64;
    let count = total_frames - start;
    for i in start..total_frames {
        let orig = 0.25 * (TAU * freq_hz * i as f64 / f64::from(sr_hz)).sin();
        let out = buf[i * 2];
        in_sq += orig * orig;
        out_sq += out * out;
    }
    let ratio = (out_sq / count as f64).sqrt() / (in_sq / count as f64).sqrt().max(1e-18);
    20.0 * ratio.max(1e-12).log10()
}

fn measure_thdn_f64_db(samples: &[f64], fund_hz: f64, sr_hz: f64) -> f64 {
    let trim = samples.len() / 4;
    let sig = &samples[trim..samples.len() - samples.len() / 10];
    let n = sig.len();
    let omega = TAU * fund_hz / sr_hz;
    let (mut sum_cc, mut sum_ss, mut sum_cs, mut sum_xc, mut sum_xs, mut sum_x) =
        (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    for (i, &x) in sig.iter().enumerate() {
        let p = omega * i as f64;
        let (c, s) = (p.cos(), p.sin());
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
        let r = x - (dc + a * p.cos() + b * p.sin());
        err_sq += r * r;
    }
    let noise_rms = (err_sq / n as f64).sqrt();
    20.0 * (noise_rms.max(1e-16) / fund_rms.max(1e-16)).log10()
}

#[test]
fn stage_a_all_filter_types_match_analytical_within_0_01_db() {
    let sr = 48_000_u32;
    let test_cases: Vec<(&str, ApoFilterNode, f64)> = vec![
        (
            "PK 1kHz +6dB Q=1.41",
            ApoFilterNode {
                enabled: true,
                channel: ChannelTarget::All,
                kind: ApoFilterKind::Peaking,
                freq_hz: 1000.0,
                gain_db: 6.0,
                q: 1.41,
                bw_oct: None,
                slope_db: None,
            },
            1000.0,
        ),
        (
            "LSC 100Hz +5dB Q=0.707",
            ApoFilterNode {
                enabled: true,
                channel: ChannelTarget::All,
                kind: ApoFilterKind::LowShelf,
                freq_hz: 100.0,
                gain_db: 5.0,
                q: 0.707,
                bw_oct: None,
                slope_db: None,
            },
            30.0,
        ),
        (
            "LS Slope 6dB 120Hz +4dB",
            ApoFilterNode {
                enabled: true,
                channel: ChannelTarget::All,
                kind: ApoFilterKind::LowShelfSlope,
                freq_hz: 120.0,
                gain_db: 4.0,
                q: 0.707,
                bw_oct: None,
                slope_db: Some(6.0),
            },
            30.0,
        ),
        (
            "HSC 8kHz -4dB Q=0.707",
            ApoFilterNode {
                enabled: true,
                channel: ChannelTarget::All,
                kind: ApoFilterKind::HighShelf,
                freq_hz: 8000.0,
                gain_db: -4.0,
                q: 0.707,
                bw_oct: None,
                slope_db: None,
            },
            16_000.0,
        ),
        (
            "LP 2nd 2kHz",
            ApoFilterNode {
                enabled: true,
                channel: ChannelTarget::All,
                kind: ApoFilterKind::LowPass,
                freq_hz: 2000.0,
                gain_db: 0.0,
                q: std::f64::consts::FRAC_1_SQRT_2,
                bw_oct: None,
                slope_db: None,
            },
            4000.0,
        ),
        (
            "HP 2nd 200Hz",
            ApoFilterNode {
                enabled: true,
                channel: ChannelTarget::All,
                kind: ApoFilterKind::HighPass,
                freq_hz: 200.0,
                gain_db: 0.0,
                q: std::f64::consts::FRAC_1_SQRT_2,
                bw_oct: None,
                slope_db: None,
            },
            100.0,
        ),
        (
            "BW4LP 1kHz",
            ApoFilterNode {
                enabled: true,
                channel: ChannelTarget::All,
                kind: ApoFilterKind::LowPassOrder {
                    topology: CascadeTopology::Butterworth,
                    order: 4,
                },
                freq_hz: 1000.0,
                gain_db: 0.0,
                q: 0.707,
                bw_oct: None,
                slope_db: None,
            },
            1000.0,
        ),
        (
            "LR4HP 500Hz",
            ApoFilterNode {
                enabled: true,
                channel: ChannelTarget::All,
                kind: ApoFilterKind::HighPassOrder {
                    topology: CascadeTopology::LinkwitzRiley,
                    order: 4,
                },
                freq_hz: 500.0,
                gain_db: 0.0,
                q: 0.707,
                bw_oct: None,
                slope_db: None,
            },
            500.0,
        ),
        (
            "BESSEL4LP 2kHz",
            ApoFilterNode {
                enabled: true,
                channel: ChannelTarget::All,
                kind: ApoFilterKind::LowPassOrder {
                    topology: CascadeTopology::Bessel,
                    order: 4,
                },
                freq_hz: 2000.0,
                gain_db: 0.0,
                q: 0.707,
                bw_oct: None,
                slope_db: None,
            },
            2000.0,
        ),
        (
            "BP 1kHz Q=2.0",
            ApoFilterNode {
                enabled: true,
                channel: ChannelTarget::All,
                kind: ApoFilterKind::BandPass,
                freq_hz: 1000.0,
                gain_db: 0.0,
                q: 2.0,
                bw_oct: None,
                slope_db: None,
            },
            1000.0,
        ),
        (
            "NO 1kHz Q=4.0",
            ApoFilterNode {
                enabled: true,
                channel: ChannelTarget::All,
                kind: ApoFilterKind::Notch,
                freq_hz: 1000.0,
                gain_db: 0.0,
                q: 4.0,
                bw_oct: None,
                slope_db: None,
            },
            1000.0,
        ),
        (
            "AP 1kHz Q=1.0",
            ApoFilterNode {
                enabled: true,
                channel: ChannelTarget::All,
                kind: ApoFilterKind::AllPass,
                freq_hz: 1000.0,
                gain_db: 0.0,
                q: 1.0,
                bw_oct: None,
                slope_db: None,
            },
            1000.0,
        ),
    ];

    println!("\n=== TAHAP A: FILTER FREQUENCY RESPONSE VS ANALYTICAL ===");
    for (label, node, probe_hz) in test_cases {
        let sections = node.to_biquad_sections(f64::from(sr));
        let expected_db: f64 = sections
            .iter()
            .map(|s| s.magnitude_response_db(probe_hz, f64::from(sr)))
            .sum();
        let cfg = ApoConfig {
            filters: vec![node],
            ..Default::default()
        };
        let mut engine = ApoFilterEngine::new(sr);
        engine.update_config(&cfg, sr);
        let measured_db = measure_steady_gain_db(&mut engine, probe_hz, sr);
        let err_db = (measured_db - expected_db).abs();
        println!(
            "  {label:<24} @ {probe_hz:>7.1} Hz | analytical={expected_db:>+8.4} dB | measured={measured_db:>+8.4} dB | err={err_db:.5} dB"
        );
        assert!(
            err_db < 0.01,
            "{label}: error {err_db:.5} dB exceeded 0.01 dB"
        );
    }
}

#[test]
fn stage_a_parser_10_real_configs_including_errors_and_roundtrip() {
    let configs: [(&str, &str, usize, usize); 10] = [
        (
            "1. AutoEQ Harman Over-Ear",
            "Preamp: -6.2 dB\nFilter 1: ON PK Fc 105 Hz Gain 5.5 dB Q 0.71\nFilter 2: ON PK Fc 2000 Hz Gain -2.3 dB Q 1.80\nFilter 3: ON HSC Fc 10000 Hz Gain 2.0 dB Q 0.70",
            3,
            0,
        ),
        (
            "2. Peace LSC/HSC slope dB",
            "Preamp: -3.0 dB\nFilter: ON LSC 6 dB Fc 85 Hz Gain 4.0 dB\nFilter: ON HSC 12 dB Fc 9000 Hz Gain -2.5 dB",
            2,
            0,
        ),
        (
            "3. Per-channel L/R + Mid/Side",
            "Channel: L\nPreamp: -1.5 dB\nFilter: ON PK Fc 500 Hz Gain 2.0 dB Q 1.0\nChannel: R\nFilter: ON PK Fc 500 Hz Gain -2.0 dB Q 1.0\nChannel: M\nFilter: ON HPQ Fc 30 Hz Q 0.707\nChannel: S\nFilter: ON PK Fc 3000 Hz Gain 1.5 dB Q 0.8",
            4,
            0,
        ),
        (
            "4. Delay + Copy",
            "Channel: L\nDelay: 2.5 ms\nChannel: R\nDelay: 120 samples\nCopy: L=0.5*L+0.5*R",
            0,
            0,
        ),
        (
            "5. Higher-order Butterworth/LR/Bessel",
            "Filter: ON BW4LP Fc 80 Hz\nFilter: ON LR4HP Fc 80 Hz\nFilter: ON BESSEL6LP Fc 12000 Hz",
            3,
            0,
        ),
        (
            "6. BW Oct + Notch + AllPass + BandPass",
            "Filter: ON PK Fc 1000 Hz Gain -3.0 dB BW Oct 0.5\nFilter: ON NO Fc 60 Hz Q 8.0\nFilter: ON AP Fc 400 Hz Q 0.707\nFilter: ON BP Fc 2500 Hz Q 1.5",
            4,
            0,
        ),
        (
            "7. GraphicEQ line",
            "GraphicEQ: 25 0; 40 -1.5; 63 -2.0; 100 0; 1000 1.2; 16000 -1.0",
            0,
            0,
        ),
        (
            "8. Malformed lines & unknown commands (must warn with line numbers, never crash)",
            "# comment\nPreamp: not_a_number\nUnknownCmd: foo bar\nFilter: ON BADTYPE Fc 100 Hz\nFilter: ON PK Gain 3 dB\nGarbageWithoutColon\nFilter: ON PK Fc 1000 Hz Gain 2.0 dB Q 1.0",
            1,
            5,
        ),
        (
            "9. Include with cycle guard",
            "Include: sub.txt\nFilter: ON PK Fc 500 Hz Gain 1.0 dB Q 1.0",
            2,
            1, // cycle back to sub.txt triggers 1 warning
        ),
        (
            "10. Empty/OFF filters",
            "Filter 1: OFF PK Fc 1000 Hz Gain 6.0 dB Q 1.0\nFilter 2: OFF LSC Fc 100 Hz Gain 4.0 dB Q 0.7",
            2,
            0,
        ),
    ];

    let resolver = |path: &str| -> Result<String, String> {
        if path == "sub.txt" {
            Ok("Include: sub.txt\nFilter: ON PK Fc 200 Hz Gain -2.0 dB Q 1.2".to_string())
        } else {
            Err("not found".to_string())
        }
    };

    for (name, text, expected_filters, expected_warnings) in configs {
        let (cfg, warnings) = parse_apo_config(text, Some(&resolver));
        assert_eq!(
            cfg.filters.len(),
            expected_filters,
            "{name}: filter count mismatch (warnings={warnings:?})"
        );
        assert_eq!(
            warnings.len(),
            expected_warnings,
            "{name}: warning count mismatch (warnings={warnings:?})"
        );
        // Round-trip export must re-parse cleanly with 0 warnings
        let exported = export_apo_config(&cfg);
        let (reparsed, re_warn) = parse_apo_config(&exported, None);
        assert!(
            re_warn.is_empty(),
            "{name}: re-parse had warnings: {re_warn:?}"
        );
        assert_eq!(reparsed.filters.len(), cfg.filters.len());
    }

    // AutoEQ & REW export check
    let (autoeq_cfg, w) =
        parse_autoeq_peq("Preamp: -4.5 dB\nFilter 1: ON PK Fc 100 Hz Gain 4.5 dB Q 1.00");
    assert!(w.is_empty());
    assert!(export_autoeq_peq(&autoeq_cfg, 48_000).contains("Filter 1: ON PK Fc 100 Hz"));
    assert!(export_rew_filters(&autoeq_cfg).contains("Equaliser: Generic"));
}

#[test]
fn stage_a_bit_identical_when_disabled_and_zero_clipping_at_0dbfs_with_auto_headroom() {
    let sr = 48_000_u32;
    // 1. All filters OFF -> bit-identical output via DspProcessor
    let (off_cfg, _) = parse_apo_config(
        "Filter 1: OFF PK Fc 1000 Hz Gain 8.0 dB Q 1.0\nFilter 2: OFF LSC Fc 120 Hz Gain 6.0 dB Q 0.7",
        None,
    );
    let mut dsp_off = DspProcessor::new(sr);
    dsp_off.update_config(
        DspConfig {
            apo: Some(off_cfg),
            ..Default::default()
        },
        sr,
    );
    assert!(!dsp_off.is_any_dsp_active());
    let orig: Vec<f32> = (0..4096)
        .map(|i| (0.8 * (TAU * 440.0 * i as f64 / f64::from(sr)).sin()) as f32)
        .collect();
    let mut processed = orig.clone();
    dsp_off.process_interleaved_f32(&mut processed, 2, sr);
    assert_eq!(
        orig, processed,
        "Disabled APO filters must be bit-identical"
    );

    // 2. Heavy overlapping boosts (+6 dB @ 100 Hz, +5 dB @ 120 Hz, +4 dB @ 8 kHz) with 0 dBFS input
    let (mut boost_cfg, _) = parse_apo_config(
        "Filter 1: ON PK Fc 100 Hz Gain 6.0 dB Q 1.0\nFilter 2: ON PK Fc 120 Hz Gain 5.0 dB Q 1.2\nFilter 3: ON PK Fc 8000 Hz Gain 4.0 dB Q 1.0",
        None,
    );
    boost_cfg.auto_headroom = true;
    let headroom = compute_apo_auto_headroom_db(&boost_cfg, sr);
    // Combined peak around 110 Hz is < 11 dB (not naive 6+5+4 = 15 dB)
    assert!(
        headroom < -8.0 && headroom > -12.0,
        "headroom={headroom:.2} dB"
    );

    let mut engine = ApoFilterEngine::new(sr);
    engine.update_config(&boost_cfg, sr);

    let mut full_scale: Vec<f64> = (0..sr as usize * 2)
        .map(|i| (TAU * 110.0 * (i / 2) as f64 / f64::from(sr)).sin()) // 0 dBFS!
        .collect();
    engine.process_interleaved_f64(&mut full_scale, 2);

    let steady_peak = full_scale[sr as usize..]
        .iter()
        .fold(0.0_f64, |m, &x| m.max(x.abs()));
    println!(
        "\n=== TAHAP A: AUTO HEADROOM & 0 dBFS CLIPPING CHECK ===\n  auto_headroom={headroom:.2} dB, steady_peak_linear={steady_peak:.5}"
    );
    assert!(
        steady_peak <= 1.001,
        "0 dBFS signal clipped: peak={steady_peak}"
    );

    // 3. THD+N in f64 with active EQ
    let mut thd_sig: Vec<f64> = (0..sr as usize * 2)
        .map(|i| 0.5 * (TAU * 1000.0 * (i / 2) as f64 / f64::from(sr)).sin())
        .collect();
    engine.reset();
    engine.process_interleaved_f64(&mut thd_sig, 2);
    let mono_l: Vec<f64> = thd_sig.iter().step_by(2).copied().collect();
    let thdn = measure_thdn_f64_db(&mono_l, 1000.0, f64::from(sr));
    println!("  THD+N (EQ active, f64 path): {thdn:.2} dB");
    assert!(
        thdn < -120.0,
        "Expected ultra-clean f64 THD+N, got {thdn:.2} dB"
    );

    // 4. Exact sample delay check
    let (delay_cfg, _) = parse_apo_config("Channel: L\nDelay: 5 samples", None);
    let mut delay_eng = ApoFilterEngine::new(sr);
    delay_eng.update_config(&delay_cfg, sr);
    let mut imp = vec![0.0_f64; 32];
    imp[0] = 1.0; // L impulse at frame 0
    imp[1] = 1.0; // R impulse at frame 0
    delay_eng.process_interleaved_f64(&mut imp, 2);
    assert_eq!(
        imp[10], 1.0,
        "L channel must be delayed by exactly 5 frames"
    );
    assert_eq!(imp[1], 1.0, "R channel must remain at frame 0");
}
