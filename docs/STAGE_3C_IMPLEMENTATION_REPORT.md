# Stage 3C Implementation Report — Hi-Res Audio, Device Negotiation & Bit-Perfect Pipeline

## 1. Implemented Capabilities

- **Native Sample Format Preservation (`crates/audio-engine`, `crates/audio-output`)**:
  - `PcmSamples::I32` preserves 16-bit, 24-bit, and 32-bit integer PCM without eager float conversion when targeting `OutputSampleFormat::{I16, I24In32, I32}`.
  - `convert_to_target_i32` handles Symphonia `S24` (LSB-aligned `i24::inner()`) and `FlacDecoder` `S32` (MSB-aligned) into `I24In32` (`wBitsPerSample=32, wValidBitsPerSample=24`) and `I16` / `I32`.
- **Strict Bit-Perfect vs Enhanced Output Profiles (`crates/audio-output/src/types.rs`, `negotiation.rs`)**:
  - `OutputProfile::BitPerfect` enforces `OutputMode::Exclusive`, `FallbackPolicy::ExactOnly`, `bypass_software_volume = true`, `dsp_enabled = false`, and `resampling_required = false`.
  - `BitPerfectStatus` reports truthfully: `NotApplicableSharedMode`, `Unavailable(reason)`, `ConversionRequired(reason)`, `PossibleUnverified`, and `Verified` (never emitted without physical hardware capture evidence).
- **Per-Device Capability Inspection & Diagnostics (`negotiation.rs`)**:
  - `build_device_capability_report` extracts supported modes, sample rates, channel counts, and sample formats strictly from probed device ranges (never inferred from device names).
  - `build_bit_perfect_diagnostics` separates source format, decoded PCM format, negotiated format, conversion flags, software volume bypass, DSP status, and `hardware_verified: false`.
  - `WasapiExclusiveStream::status()` reports negotiated `buffer_frames` and `buffer_duration_ms`.
- **Off-Callback High-Quality Resampler (`crates/audio-output/src/resampler.rs`)**:
  - `PcmResampler` powered by `rubato = "5.1.1"` (`Fft::<f64>`, `FixedSync::Input`), running on `"bitchord-decoder"` only when `negotiated.resampling_required == true` in non-bit-perfect mode, with `flush()` at end-of-stream and `reset()` on seek.
- **Full-Packet Ring Backpressure (`crates/playback/src/controller.rs`)**:
  - `PlaybackController` waits for `out.prod.vacant_len() >= needed` before pushing each buffer so large packets never truncate tail samples.

## 2. Test Coverage (`crates/audio-output/tests/output_integration.rs`)

- `format_negotiation_exact_fallback_and_bit_perfect_rules` (passed)
- `sample_format_conversion_and_channel_mapping` (passed)
- `realtime_callback_pause_volume_mute_flush_and_underruns` (passed)
- `backend_init_failure_and_disconnection_propagation` (passed)
- `bit_perfect_profile_enforcement_capability_report_and_resampler` (passed)
- `windows_default_device_enumeration_and_short_playback` (ignored in default workspace run; passed when executed explicitly on live Windows host for CPAL Shared enumeration & short stream open/play/stop)

## 3. Hardware Verification Status

- **CPAL Shared Mode**: Live Windows device enumeration and short stream playback verified (`windows_default_device_enumeration_and_short_playback ... ok`).
- **WASAPI Exclusive Mode**: Compiled, COM/event/render-loop implemented, and unit/mock-tested; **not yet verified against a physical external Exclusive DAC** in this environment.
