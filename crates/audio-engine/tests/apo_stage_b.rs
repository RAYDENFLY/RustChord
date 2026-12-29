use std::f64::consts::TAU;

use bitchord_audio_engine::dsp::{
    ConvolutionConfig, DspConfig, DspProcessor, GraphicEqConfig, GraphicEqLayout,
    GraphicEqProcessor, ImpulseResponseData, IrChannelMode, StereoConvolver, load_impulse_response,
};

#[test]
fn stage_b_dirac_ir_is_bit_identical_in_f64() {
    let mut conv = StereoConvolver::new(48_000);
    let dirac = ImpulseResponseData::from_channels(vec![vec![1.0], vec![1.0]], 48_000, false);
    conv.set_ir(Some(&dirac), IrChannelMode::StereoToStereo, 48_000, false);

    let orig: Vec<f64> = (0..4096)
        .map(|i| (TAU * 997.0 * (i / 2) as f64 / 48_000.0).sin() * 0.75)
        .collect();
    let mut out = orig.clone();
    conv.process_interleaved_f64(&mut out, 2);
    assert_eq!(orig, out, "Dirac IR must be bit-identical in f64");
}

#[test]
fn stage_b_delay_ir_produces_exact_sample_shift() {
    let mut conv = StereoConvolver::new(48_000);
    let delay_samples = 300; // Crosses head (128) into tail FFT partitions!
    let mut ir_l = vec![0.0; delay_samples + 1];
    ir_l[delay_samples] = 1.0;
    let ir = ImpulseResponseData::from_channels(vec![ir_l], 48_000, false);
    conv.set_ir(Some(&ir), IrChannelMode::MonoToBoth, 48_000, false);

    let frames = 1024;
    let mut sig = vec![0.0; frames * 2];
    sig[0] = 1.0;
    sig[1] = -0.5;
    conv.process_interleaved_f64(&mut sig, 2);

    for f in 0..frames {
        let expected_l = if f == delay_samples { 1.0 } else { 0.0 };
        let expected_r = if f == delay_samples { -0.5 } else { 0.0 };
        assert!(
            (sig[f * 2] - expected_l).abs() < 1e-12,
            "L mismatch at frame {f}: {}",
            sig[f * 2]
        );
        assert!(
            (sig[f * 2 + 1] - expected_r).abs() < 1e-12,
            "R mismatch at frame {f}: {}",
            sig[f * 2 + 1]
        );
    }
}

#[test]
fn stage_b_long_ir_matches_offline_convolution_and_crossfades_cleanly() {
    // 2.0 s @ 48 kHz = 96,000 samples (750 FFT partitions!)
    let sr = 48_000_u32;
    let ir_len = 96_000;
    let mut ir_vec = Vec::with_capacity(ir_len);
    for n in 0..ir_len {
        let t = n as f64 / f64::from(sr);
        let h = (-t * 4.0).exp() * (0.6 * (TAU * 350.0 * t).cos() + 0.4 * (TAU * 1200.0 * t).sin());
        ir_vec.push(h * 0.02);
    }
    let ir = ImpulseResponseData::from_channels(vec![ir_vec.clone()], sr, false);

    let test_frames = 4096;
    let input: Vec<f64> = (0..test_frames)
        .map(|n| {
            0.5 * (TAU * 440.0 * n as f64 / f64::from(sr)).sin() + 0.25 * (n == 17) as i32 as f64
        })
        .collect();

    // Direct offline linear convolution
    let mut offline = vec![0.0_f64; test_frames];
    for n in 0..test_frames {
        let mut acc = 0.0;
        for k in 0..=n {
            acc += ir_vec[k] * input[n - k];
        }
        offline[n] = acc;
    }

    let mut conv = StereoConvolver::new(sr);
    conv.set_ir(Some(&ir), IrChannelMode::MonoToBoth, sr, false);
    let mut interleaved = Vec::with_capacity(test_frames * 2);
    for &s in &input {
        interleaved.push(s);
        interleaved.push(s);
    }
    conv.process_interleaved_f64(&mut interleaved, 2);

    let mut max_err = 0.0_f64;
    for n in 0..test_frames {
        max_err = max_err.max((interleaved[n * 2] - offline[n]).abs());
    }
    println!("\n=== TAHAP B: LONG IR (96,000 SAMPLES) VS OFFLINE ===\n  max_abs_err={max_err:.3e}");
    assert!(max_err < 1e-12, "Long IR error too high: {max_err}");

    // IR switch crossfade click check
    let ir2 = ImpulseResponseData::from_channels(vec![vec![-0.8]], sr, false);
    conv.set_ir(Some(&ir2), IrChannelMode::MonoToBoth, sr, true);
    let mut switch_buf = vec![0.5_f64; 2048 * 2];
    conv.process_interleaved_f64(&mut switch_buf, 2);
    let mut max_step = 0.0_f64;
    for w in switch_buf.iter().step_by(2).collect::<Vec<_>>().windows(2) {
        max_step = max_step.max((*w[1] - *w[0]).abs());
    }
    println!("  IR switch crossfade max_sample_step={max_step:.5}");
    assert!(
        max_step < 0.05,
        "IR switch produced a click: step={max_step}"
    );
}

#[test]
fn stage_b_30_minute_zero_drift_and_graphic_eq_bit_perfect_bypass() {
    let sr = 48_000_u32;
    // 1. 30 minutes @ 48 kHz = 86,400,000 frames with a 512-tap delayed Dirac IR (exact 250-sample delay)
    let delay = 250;
    let mut ir_d = vec![0.0; 512];
    ir_d[delay] = 1.0;
    let ir = ImpulseResponseData::from_channels(vec![ir_d], sr, false);
    let mut conv = StereoConvolver::new(sr);
    conv.set_ir(Some(&ir), IrChannelMode::MonoToBoth, sr, false);

    let total_frames: usize = 30 * 60 * 48_000;
    let chunk_frames = 4096;
    let mut buf = vec![0.0_f64; chunk_frames * 2];
    let mut processed = 0usize;
    // Process 30 minutes of audio chunks, injecting a probe impulse at the final chunk
    while processed < total_frames {
        let take = chunk_frames.min(total_frames - processed);
        buf[..take * 2].fill(0.0);
        if processed + take == total_frames {
            // Inject impulse at frame (take - 1 - delay) so output lands on exact final frame!
            let imp_f = take - 1 - delay;
            buf[imp_f * 2] = 1.0;
            buf[imp_f * 2 + 1] = 1.0;
        }
        conv.process_interleaved_f64(&mut buf[..take * 2], 2);
        if processed + take == total_frames {
            let final_l = buf[(take - 1) * 2];
            assert!(
                (final_l - 1.0).abs() < 1e-12,
                "30-min drift detected! final_l={final_l}"
            );
        }
        processed += take;
    }
    println!("  30-min (86,400,000 frames) convolution drift: 0 samples");

    // 2. Load real FLAC fixture & resample 44.1 -> 48 kHz with normalization
    let flac_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sine_16bit_44100.flac");
    let loaded = load_impulse_response(&flac_path, 48_000, true).expect("load flac IR");
    assert_eq!(loaded.sample_rate_hz, 48_000);
    assert!(!loaded.channels.is_empty());

    // 3. Graphic EQ 31-band AutoEQ import + Bit-perfect bypass
    let autoeq_geq = "GraphicEQ: 25 4.0; 100 3.0; 1000 -2.0; 8000 3.5; 20000 0.0";
    let geq_cfg =
        GraphicEqConfig::parse_autoeq_graphic_eq(autoeq_geq, GraphicEqLayout::Band31).unwrap();
    assert_eq!(geq_cfg.gains_db.len(), 31);

    let mut geq = GraphicEqProcessor::new(sr);
    geq.update_config(&geq_cfg, sr);
    assert!(geq.is_active());

    let mut dsp_bp = DspProcessor::new(sr);
    dsp_bp.update_config(
        DspConfig {
            bit_perfect_bypass: true,
            graphic_eq: Some(geq_cfg),
            convolution: ConvolutionConfig {
                enabled: true,
                ir: Some(loaded),
                channel_mode: IrChannelMode::StereoToStereo,
            },
            ..Default::default()
        },
        sr,
    );
    assert!(!dsp_bp.is_any_dsp_active());
    let orig = vec![0.3_f32; 512];
    let mut bp_out = orig.clone();
    dsp_bp.process_interleaved_f32(&mut bp_out, 2, sr);
    assert_eq!(
        orig, bp_out,
        "Bit-perfect must bypass GraphicEQ & Convolution"
    );
}
