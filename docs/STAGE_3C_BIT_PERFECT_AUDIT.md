# Stage 3C Bit-Perfect Audio & Device Negotiation Audit

## 1. Existing Pipeline Inspection

Inspected:
- `crates/audio-engine/src/decoder.rs` and `pcm.rs`
- `crates/audio-output/src/types.rs`, `negotiation.rs`, `ring.rs`, `cpal_backend.rs`, `wasapi_exclusive.rs`
- `crates/playback/src/controller.rs`

## 2. Precision, Conversion, and Sign-Extension Findings

1. **Symphonia 0.6.1 Integer Container Semantics**:
   - `FlacDecoder` emits `GenericAudioBufferRef::S32` with MSB-aligned signed samples while `AudioCodecParameters::bits_per_sample` preserves `Some(16)` or `Some(24)`.
   - `GenericAudioBufferRef::S24` (used by 24-bit WAV) emits `i24::inner()` (LSB-aligned sign-extended 24-bit values in `-8_388_608..=8_388_607`).
   - `convert_to_target_i32` in `crates/audio-output/src/ring.rs` handles both `SampleFormat::S24` (`s << 8` for `I24In32`) and `SampleFormat::S32` (`s & !0xFF` for `I24In32`, `s >> 16` for `I16`), preserving 24-bit integer precision without float rounding when targeting `I24In32` or `I32`.
2. **Ring Buffer Partial-Push Risk**:
   - `PlaybackController` previously checked a static `RING_BACKPRESSURE_THRESHOLD = 16_384` samples before calling `push_pcm_buffer`. If a decoded packet exceeds `16_384` samples (e.g., > 8,192 stereo frames), `push_slice` could drop tail samples. Stage 3C must loop/backpressure until the full converted buffer fits, or wait for ring space before pushing.
3. **Missing Runtime Sample-Rate Conversion**:
   - `negotiate_output_format` sets `resampling_required = true` when a device cannot match the source sample rate under `FallbackPolicy::ClosestSupported`, but `PlaybackController` did not yet resample the PCM before pushing to the ring, which would play 44.1 kHz or 192 kHz audio at the wrong speed on a 48 kHz-only device.
   - Stage 3C will integrate `rubato` on the non-real-time decoder thread, active **only** when `resampling_required == true` and **never** in Bit-Perfect Mode.
4. **WASAPI Exclusive & Device Capability Reporting**:
   - `wasapi_exclusive.rs` initializes `IAudioClient` with `AUDCLNT_SHAREMODE_EXCLUSIVE | AUDCLNT_STREAMFLAGS_EVENTCALLBACK`, probes `IsFormatSupported` across `[44100, 48000, 88200, 96000, 176400, 192000]` and `[I24In32, I32, I16, F32]`, and renders via `IAudioRenderClient::GetBuffer` / `ReleaseBuffer`.
   - It did not yet expose the actual WASAPI `buffer_frames` / `buffer_duration_ms` or a structured per-device `DeviceCapabilityReport` (supported rates, channels, formats, default format, active format).
5. **Bit-Perfect Mode Enforcement**:
   - `BitPerfectMode` must enforce `OutputMode::Exclusive`, `FallbackPolicy::ExactOnly` (no silent fallback to Shared mode while retaining a Bit-Perfect label), `bypass_software_volume = true`, `dsp_enabled = false`, and `resampling_required = false`.
   - `BitPerfectStatus` must distinguish: `Unavailable(reason)`, `PossibleUnverified` (or `ExclusiveExactMatchUnverified`), `ConversionRequired(reason)`, `NotApplicableSharedMode`, and `Verified` (only if physical loopback/hardware verification exists — never claimed in software-only mode).

## 3. Stage 3C Action Plan

1. Add `rubato = "5.1.1"` to `crates/audio-output` for non-bit-perfect, off-callback sample-rate conversion (`AudioResampler`).
2. Extend `OutputStatus` and `NegotiatedOutputFormat` with `buffer_frames`, `buffer_duration_ms`, and `DeviceCapabilityReport`.
3. Enforce strict `OutputProfile::{BitPerfect, Enhanced}` in `AudioOutputConfig` so Bit-Perfect mode never silently falls back to Shared mode or activates resampling.
4. Add deterministic PCM vector tests (16-bit, 24-bit, 24-in-32, volume bypass, channel mapping, resampling, capability report, and bit-perfect diagnostics).
