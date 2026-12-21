# Stage 4.1 Bit-Perfect Validation

## 1. Software Pipeline Integrity

Verified in `crates/audio-engine/tests/dsp_integration.rs` (`stereo_consistency_and_bit_perfect_bypass`) and `crates/audio-output/tests/output_integration.rs` (`bit_perfect_profile_enforcement_capability_report_and_resampler`):

- When `OutputProfile::BitPerfect` (`bit_perfect_bypass == true`) is active:
  - `DspProcessor` bypasses Preamp, 10-band EQ, Loudness, and Peak Limiter even if all are configured `enabled = true`.
  - 24-bit integer samples (`PcmSamples::I32`) pass through `process_pcm_buffer` bit-for-bit identically.
  - `negotiate_output_format` enforces `OutputMode::Exclusive`, `FallbackPolicy::ExactOnly`, `bypass_software_volume = true`, and `dsp_enabled = false`, rejecting Shared mode or mismatched device sample rates with `OutputError::UnsupportedFormat`.

## 2. Hardware Verification Boundary

- `BitPerfectStatus::PossibleUnverified` is reported when Exclusive mode, exact source format, software volume bypass, and DSP bypass all hold.
- `BitPerfectStatus::Verified` is **not** emitted in Stage 4.1 because no external USB DAC / hardware loopback capture was attached to verify bit-identity at the physical DAC pins.
