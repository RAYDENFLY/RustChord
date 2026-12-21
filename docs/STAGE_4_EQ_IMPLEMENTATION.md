# Stage 4 Equalizer Implementation & AutoEQ Format

## 1. 10-Band Parametric EQ (`crates/audio-engine/src/dsp/eq.rs`, `biquad.rs`)

- **Biquad Topology**: Direct Form II Transposed in 64-bit `f64` using Robert Bristow-Johnson's Audio EQ Cookbook formulas.
- **Supported Filter Types**: `Peaking`, `LowShelf`, `HighShelf`, `HighPass`, `LowPass`, `Notch`.
- **Parameter Limits**:
  - Frequency: `10.0 Hz` to `min(22000 Hz, 0.495 * sample_rate)`
  - Gain: `-24.0 dB` to `+24.0 dB`
  - Q Factor: `0.1` to `24.0`
- **Click-Free Transitions**: Parameter changes linearly interpolate normalized coefficients over 128 samples (`BiquadState::SMOOTH_SAMPLES`).
- **Denormal Protection**: State registers `z1`, `z2` flush values with `|x| < 1e-18` to `0.0`.
- **Graphic EQ Mode**: Shares the exact same `BiquadEqBank` at standard ISO centers `[31.25, 62.5, 125, 250, 500, 1000, 2000, 4000, 8000, 16000] Hz`.

## 2. Auto-Preamp & Presets

- **Auto-Preamp (`compute_auto_preamp_db`)**: Evaluates the combined theoretical magnitude response across 64 log-spaced frequencies (`20 Hz..20 kHz`) and applies `-max_positive_peak_db` automatically when enabled.
- **Built-in Editable Presets**: `Flat`, `Bass Boost`, `Warm`, `Balanced`, `Vocal`, `Treble Reduction`, `Bright`, `Custom`.

## 3. AutoEQ Compatibility (`parse_autoeq_peq`, `export_autoeq_peq`)

Standard AutoEQ Parametric EQ text format is supported:
```text
Preamp: -4.2 dB
Filter 1: ON LSC Fc 105 Hz Gain 3.8 dB Q 0.71
Filter 2: ON PK Fc 1000 Hz Gain -2.1 dB Q 1.40
Filter 3: ON HSC Fc 8000 Hz Gain 2.5 dB Q 0.71
```
Supported filter codes: `PK` (Peaking), `LSC` (Low Shelf), `HSC` (High Shelf), `HPQ` (High Pass), `LPQ` (Low Pass), `NO` (Notch).
