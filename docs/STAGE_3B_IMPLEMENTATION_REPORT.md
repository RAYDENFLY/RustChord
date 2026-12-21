# Stage 3B Implementation Report — Native Audio Output & WASAPI Backend

## 1. Architecture

Stage 3B introduces `crates/audio-output` (`bitchord-audio-output`), separating OS audio device discovery, format negotiation, real-time PCM ring consumption, and stream lifecycle from `crates/playback`, `crates/audio-engine`, and `crates/ui`:

- **`AudioOutputBackend` & `AudioOutputStream`** (`crates/audio-output/src/backend.rs`): Pluggable trait abstraction supporting `CpalSharedBackend`, `WasapiExclusiveBackend` (`#[cfg(target_os = "windows")]`), and `MockOutputBackend` for deterministic tests.
- **`OutputSharedState` & `PcmRingProducer` / `PcmRingConsumer`** (`crates/audio-output/src/ring.rs`): Lock-free SPSC `ringbuf::HeapRb` (either `f32` or `i32` depending on negotiated `OutputSampleFormat`) paired with atomic volume, mute, pause, flush, underrun, played-frame, and disconnect flags.
- **`negotiate_output_format`** (`crates/audio-output/src/negotiation.rs`): Explicit negotiation between `PcmSpec` and `AudioOutputDevice` under `FallbackPolicy::{ExactOnly, ClosestSupported}`.

## 2. CPAL Shared Mode Implementation

- Implemented in `CpalSharedBackend` (`crates/audio-output/src/cpal_backend.rs`) using `cpal = "0.18.2"`.
- Enumerates host output devices (`host.output_devices()`), identifies the default device, inspects `supported_output_configs()`, and builds `F32`, `I16`, or `I32` shared-mode streams.
- Handles pause/resume (`stream.pause()` / `stream.play()`), error/disconnect callbacks (`shared.mark_disconnected(...)`), and live `OutputStatus` reporting.

## 3. WASAPI Exclusive Implementation

- Implemented in `WasapiExclusiveBackend` (`crates/audio-output/src/wasapi_exclusive.rs`, `#[cfg(target_os = "windows")]`) using `windows = "0.62"`.
- Uses RAII `ComGuard` (`CoInitializeEx(COINIT_MULTITHREADED)` / `CoUninitialize`) and `EventHandle` (`CreateEventW` / `CloseHandle`).
- Enumerates `DEVICE_STATE_ACTIVE` render endpoints via `IMMDeviceEnumerator`, reads `PKEY_Device_FriendlyName`, and probes `IAudioClient::IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &wfex, None)` across `[44100, 48000, 88200, 96000, 176400, 192000]` Hz and `[I24In32, I32, I16, F32]`.
- Initializes `IAudioClient` with `AUDCLNT_SHAREMODE_EXCLUSIVE | AUDCLNT_STREAMFLAGS_EVENTCALLBACK`, handles `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED`, maps `AUDCLNT_E_DEVICE_IN_USE` to `OutputError::DeviceBusy`, `AUDCLNT_E_UNSUPPORTED_FORMAT` to `OutputError::UnsupportedFormat`, and `AUDCLNT_E_DEVICE_INVALIDATED` to `OutputError::StreamDisconnected`.
- Runs an event-driven render loop on `"bitchord-wasapi-exclusive"` (`WaitForSingleObject` -> `IAudioRenderClient::GetBuffer` -> lock-free ring fill -> `ReleaseBuffer`).

## 4. Actual Output Format Negotiation & Bit-Perfect Preparation

- Keeps `SourceAudioFormat` (encoded), `PcmSpec` (decoded), `AudioOutputConfig` (requested), and `NegotiatedOutputFormat` (actual device format) separate.
- Under `FallbackPolicy::ExactOnly`, unsupported rates/formats fail with `OutputError::UnsupportedFormat`.
- Under `FallbackPolicy::ClosestSupported`, any sample-rate change, bit-depth reduction, or channel mapping is recorded in `resampling_required`, `bit_depth_converted`, `channel_mapping_applied`, and `conversion_reason`.
- `BitPerfectStatus` is reported truthfully:
  - `NotApplicableSharedMode` for Shared mode.
  - `Unavailable(reason)` if software volume is active, DSP is enabled, or conversion/resampling is required.
  - `PossibleUnverified` only in Exclusive mode with exact rate/bit-depth/channels, software volume bypassed, and DSP disabled (hardware bit-identity verification belongs to Stage 3C).

## 5. Real-Time Callback Design

- `fill_f32_output`, `fill_i16_output`, and `fill_i32_output` (`crates/audio-output/src/ring.rs`) perform zero heap allocations, zero blocking locks, zero I/O, and zero decoding.
- Format conversion and channel mapping (`push_pcm_buffer`) execute exclusively on the `"bitchord-decoder"` worker thread before pushing into the bounded SPSC ring (`PCM_RING_CAPACITY_SAMPLES = 192_000`).
- Underruns zero-fill remaining samples and increment `underrun_count`. Seek/stop requests flush the ring lock-free via `flush_requested`.

## 6. Device Enumeration & UI Integration

- `crates/ui/ui/components/SidePanel.slint` and `crates/ui/ui/MainWindow.slint` expose `AudioOutputUiModel` and `AudioDeviceUiItem` in the Audio Output panel:
  - Live connection status, backend (`CPAL Shared` / `WASAPI Exclusive`), mode (`Shared` / `Exclusive`), device name, negotiated sample rate, sample format, channel count, underrun count, bit-perfect status, error message, Shared/Exclusive toggle, Refresh button, and selectable device list.
- `crates/app/src/main.rs` replaces `DisconnectedPlaybackGateway` with `ConnectedPlaybackGateway` backed by `PlaybackController` and syncs playback progress and `AudioOutputUiModel` via a 200 ms `slint::Timer`.

## 7. Verification & Test Results

- `cargo fmt --all -- --check`: **passed**
- `cargo clippy --workspace --all-targets -- -D warnings`: **passed** (0 warnings)
- `cargo test --workspace`: **51 passed, 0 failed, 1 ignored** (`windows_default_device_enumeration_and_short_playback`)
  - `bitchord-app` unit tests: 5 passed
  - `bitchord-audio-engine` (`decoder_integration.rs`): 6 passed
  - `bitchord-audio-output` (`output_integration.rs`): 4 passed, 1 ignored (hardware test)
  - `bitchord-playback` (`playback_integration.rs`): 2 passed
  - `bitchord-settings` unit tests: 6 passed
  - `bitchord-streaming` (5 suites): 26 passed
  - `bitchord-ui` unit tests: 2 passed
- **Hardware verification**: `cargo test -p bitchord-audio-output --test output_integration -- --ignored --nocapture` passed (`windows_default_device_enumeration_and_short_playback ... ok`), verifying live Windows device enumeration (`enumerate_all_devices()`) and CPAL Shared stream open/resume/status/stop on the host default audio device. Live WASAPI Exclusive stream playback was **not** hardware-tested on an external DAC in this environment (compiled and unit/mock-tested only).
- `cargo build --release -p bitchord-app`: verified below.

## 8. Performance & Memory

- **SPSC ring buffer**: `192_000` samples (`768 KiB` for `f32` or `i32`), fixed allocation per stream open.
- **Audio callback allocations**: 0 bytes per callback.
- **Threads added**: 0 persistent threads when idle; 1 event-driven render thread (`"bitchord-wasapi-exclusive"`) or CPAL host thread only while a stream is open.
- **Note**: Full RSS/Working Set and CPU profiling under sustained playback on Windows was not captured in this automated run and should be recorded during interactive Stage 3C testing.

## 9. Known Limitations & Remaining Stage 3C Work

- **Live WASAPI Exclusive hardware test**: Compiled and API-verified, but not exercised against a physical exclusive-capable DAC in this automated environment.
- **Runtime resampler**: If a device rejects a track's sample rate even under `ClosestSupported` fallback, `NegotiatedOutputFormat` records `resampling_required = true`, while high-quality software resampling (e.g. `rubato`) is deferred to Stage 3C.
- **Bit-perfect verification & DSP/EQ**: Stage 3C will add hardware bit-perfect verification, optional software resampling when required by a device, and gapless/crossfade/DSP pipeline stages.
