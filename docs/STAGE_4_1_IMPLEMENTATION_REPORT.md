# Stage 4.1 Implementation Report

## 1. Summary of Work Completed

1. **Upstream Addon Auth Audit & Alignment (`docs/ADDON_AUTH_UPSTREAM_AUDIT.md`, `crates/streaming/src/addon/auth.rs`, `crates/app/src/source_manager.rs`)**:
   - Audited `AddonAuth.kt` (Android) and `addons.ts` (BitChord-PC).
   - Added 64-entry proof cache cap, Windows DPAPI session/key persistence (`%APPDATA%\BitChord\addon_auth.dpapi`), blank `AUTH_URL` guard, and `BITCHORD_ADDON_AUTH_URL` wiring in `SourceManager`.
   - Validated live endpoints: `jepa` (`/manifest.json`, `/search`, `/stream`) returned HTTP `200`; `juanjob` and `confih` returned `401 WWW-Authenticate: BitChord` because the official `ADDON_AUTH_URL` service URL is a private release-build secret not present in the open-source repositories.
2. **DSP QA & Benchmark (`crates/audio-engine/src/dsp/limiter.rs`, `mod.rs`, `tests/dsp_integration.rs`)**:
   - Added configurable `attack_ms`, `release_ms`, and `gain_reduction_db` telemetry to `PeakLimiter` & `DspTelemetry`.
   - Verified all 6 biquad topologies against theoretical RBJ transfer functions, click-free transitions, extreme Nyquist/Q/gain stability, noise/multi-tone/transient clipping, and `--release` DSP benchmarks (0.40%–2.22% of 1 core across 44.1–192 kHz).
3. **Per-Device Audio & EQ Profiles (`crates/settings/src/lib.rs`, `crates/app/src/main.rs`)**:
   - Added `DeviceAudioProfile`, `PersistedEqProfile`, and `PersistedEqBand` under `AudioPreferences::device_profiles` with automatic save/restore on device switch.
