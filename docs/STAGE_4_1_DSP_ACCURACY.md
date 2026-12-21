# Stage 4.1 DSP Accuracy & Filter Verification

## 1. Signal Chain Audited

1. Preamp (`Manual` or `Auto-Preamp` computed across 64 log-spaced points `20 Hz..20 kHz`)
2. 10-Band Parametric / Graphic EQ (`BiquadEqBank`, 64-bit `f64` Direct Form II Transposed, RBJ Audio EQ Cookbook)
3. Optional Loudness Compensation (`85 Hz` Low Shelf + `10 kHz` High Shelf)
4. Optional Peak Limiter (`PeakLimiter` with configurable ceiling `-12.0..=0.0 dBFS`, `attack_ms`, `release_ms`, and `gain_reduction_db` reporting)

## 2. Accuracy & Stability Verification (`crates/audio-engine/tests/dsp_integration.rs`)

- **RBJ Transfer Function Match (`biquad_coefficients_and_sine_sweep_match_theoretical_response`)**:
  - Measured steady-state sine-wave RMS gain in dB against `BiquadCoeffs::magnitude_response_db` within `< 0.2 dB` for `Peaking` (+6 dB @ 1 kHz), `LowShelf` (+6 dB @ 120 Hz, probed @ 30 Hz), `HighShelf` (-6 dB @ 6 kHz, probed @ 16 kHz), `LowPass` (1 kHz, probed @ 4 kHz), `HighPass` (1 kHz, probed @ 250 Hz), and `Notch` (1 kHz, probed @ 500 Hz + >90 dB rejection at 1 kHz).
- **Q Factor & Sample Rate Changes (`q_factor_bandwidth_and_sample_rate_change_stability`)**:
  - Verified `Q=8.0` vs `Q=0.7` off-center attenuation and `44.1 kHz -> 192 kHz` stability.
- **Click-Free Transitions (`parameter_transition_avoids_hard_step_clicks`)**:
  - 128-sample linear coefficient interpolation prevents hard step discontinuities on `+9 dB` mid-stream gain changes.
- **Extreme Inputs & Noise (`extreme_frequencies_nyquist_noise_multitone_and_transient_stability`)**:
  - Verified Nyquist-adjacent (`23.9 kHz` at `48 kHz`), out-of-range (`5 Hz`, `50 kHz`), extreme gain (`±30 dB` clamped to `±24 dB`), extreme Q (`0.05`/`30.0` clamped to `0.1..24.0`), white noise, multi-tone, and `0.95` transient peaks stay finite and unclipped under Auto-Preamp + Limiter.
- **Clipping & Limiter Gain Reduction (`preamp_auto_preamp_clipping_and_limiter_behavior`)**:
  - Verified clipping indicator trips on uncompensated `+4.5 dB` boost of `0.9` sine (`clipped == true`), and `PeakLimiter` prevents clipping (`clipped == false`, `gain_reduction_db < 0.0`).
