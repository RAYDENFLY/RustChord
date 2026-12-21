# Stage 3B Audio Output Audit

## 1. Existing Audio & Playback Pipeline

### `crates/audio-engine` (`bitchord-audio-engine`)
- `SourceAudioFormat` (`crates/audio-engine/src/pcm.rs`): captures encoded source metadata (`codec`, `sample_rate_hz`, `channels`, `channel_layout`, `bits_per_sample`, `duration_secs`, `seekable`).
- `PcmSpec` & `PcmSamples`: captures decoded PCM representation (`sample_rate_hz`, `channels`, `channel_layout`, `sample_format` in `{S16, S24, S32, F32}`, `valid_bit_depth`, `interleaved`). Integer decoders (e.g. 16-bit and 24-bit FLAC) emit `PcmSamples::I32(Vec<i32>)` without float rounding, while `PcmBuffer::to_f32_interleaved()` provides explicit float conversion for shared-mode mixers.
- `AudioDecoder`: runs Symphonia `0.6.1` synchronously per packet on a caller-owned thread.

### `crates/playback` (`bitchord-playback`)
- `PlaybackController` (`crates/playback/src/controller.rs`): spawns `"bitchord-decoder"` and currently holds **both** ends of `ringbuf::HeapRb<f32>` (`PCM_RING_CAPACITY_SAMPLES = 192_000`), draining excess samples in a non-audible Stage 3A sink.
- **Finding for Stage 3B**:
  1. The SPSC consumer (`HeapCons<f32>` or `HeapCons<i32>` for integer exclusive mode) must be moved into the real-time audio output callback / render thread, while `"bitchord-decoder"` owns only the producer (`HeapProd`).
  2. Instead of dropping oldest samples when full, the decoder thread must backpressure (sleep/poll `cmd_rx` briefly when the ring has insufficient free space).
  3. Seek/Stop/LoadTrack must reset the ring cleanly via an atomic generation/flush signal or by recreating/re-attaching the stream so the real-time callback never takes a blocking mutex.
  4. `PlaybackStatusSnapshot` currently hardcodes `output_attached: false` and has no fields for active device, backend, shared/exclusive mode, negotiated format, or underruns.

### `crates/settings`, `crates/ui`, `crates/app`
- `AudioPreferences` (`crates/settings/src/lib.rs`) already persists `volume: f32`, `muted: bool`, `preferred_device: Option<String>`, and `bit_perfect_exclusive: bool`.
- `SidePanel.slint` (`active-panel == "audio-output"`) currently shows static placeholder text (`"CPAL / WASAPI (Stage 3/4)"`, `"System Default"`, and `"Audio device enumeration and WASAPI Exclusive output will activate in Stage 3 & Stage 4."`).
- `crates/app/src/main.rs` still wires `DisconnectedPlaybackGateway` for `on_toggle_play`, `on_seek_requested`, `on_volume_changed`, `on_toggle_mute`, and `NowPlayingBar` state.

## 2. CPAL 0.18.2 vs Native Windows WASAPI Exclusive

- **CPAL `0.18.2`**:
  - Supports cross-platform device enumeration (`default_host()`, `output_devices()`, `default_output_device()`), `supported_output_configs()`, and `build_output_stream()` using WASAPI **Shared Mode** on Windows.
  - Does **not** expose `AUDCLNT_SHAREMODE_EXCLUSIVE`, `IAudioClient::IsFormatSupported` with exclusive `WAVEFORMATEXTENSIBLE` probing, or `AUDCLNT_STREAMFLAGS_EVENTCALLBACK` exclusive buffer alignment.
- **Decision**:
  - Implement **`CpalSharedBackend`** in `crates/audio-output` (using `cpal = "0.18.2"`) for cross-platform / Windows Shared Mode playback.
  - Implement **`WasapiExclusiveBackend`** (gated with `#[cfg(target_os = "windows")]`, using the `windows` crate `IMMDeviceEnumerator`, `IMMDevice`, `IAudioClient`, `IAudioRenderClient`, and Win32 event handles) for genuine Windows WASAPI Exclusive playback.
  - Keep all device discovery, format negotiation, stream lifecycle, and real-time PCM ring consumption behind a clean `AudioOutputBackend` trait so `PlaybackController` and `bitchord-ui` remain decoupled from OS APIs.

## 3. Real-Time Audio Callback & Bit-Perfect Preparation

- **Lock-free transport**: `ringbuf::HeapRb` SPSC lock-free ring buffer (`HeapProd` in `"bitchord-decoder"`, `HeapCons` in the audio callback / WASAPI render thread), plus atomic `volume_bits` (`AtomicU32`), `muted` (`AtomicBool`), `paused` (`AtomicBool`), `underrun_count` (`AtomicU64`), `played_frames` (`AtomicU64`), and `flush_requested` (`AtomicBool`).
- **Zero blocking / allocation in callback**: No mutexes, no `Vec` allocations, no logging, no network/disk I/O inside the audio callback. On underrun, zero-fill remaining frames and increment `underrun_count`.
- **Format separation**: Keep `SourceAudioFormat` (encoded), `PcmSpec` (decoded), `OutputRequest` (requested mode/rate/format/bypass flags), and `NegotiatedOutputFormat` (actual device sample rate, sample format, channel count, `shared_or_exclusive`, `resampling_required`, `conversion_reason`, `bit_perfect_status`) strictly separate.
