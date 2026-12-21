# Stage 3A Implementation Report — Native Audio Decoding & PCM Pipeline

## 1. Architecture Implemented

Stage 3A introduces two new workspace crates that separate audio decoding from playback lifecycle and keep all UI concerns out of the audio pipeline:

- **`crates/audio-engine` (`bitchord-audio-engine`)**:
  - `AudioDecoder`: Wraps Symphonia `0.6.1` (`symphonia::default::get_probe()` and `symphonia::default::get_codecs()`), inspects container and codec parameters, extracts `SourceAudioFormat` and `PcmSpec`, decodes packets into `PcmBuffer`, and supports byte/time seeking and cooperative cancellation via `tokio_util::sync::CancellationToken`.
  - `pcm`: Defines `SampleFormat` (`S16`, `S24`, `S32`, `F32`), `ChannelLayout`, `SourceAudioFormat` (encoded source metadata), `PcmSpec` (decoded PCM representation), `PcmSamples` (`I32(Vec<i32>)` / `F32(Vec<f32>)`), and `PcmBuffer` (with explicit `to_f32_interleaved()` conversion).
  - `source_adapter`: Provides `open_media_source()` for local files (`std::fs::File`) and `ProgressiveHttpMediaSource` (implementing Symphonia's `MediaSource` trait with `Read + Seek`) backed by `bitchord-streaming::ProgressiveRangeTransport::fetch_chunk`.
  - `error`: Defines `DecodeError` for I/O, probe/format, codec, seek, cancellation, and unsupported stream targets.

- **`crates/playback` (`bitchord-playback`)**:
  - `PlaybackState`: `Idle`, `Loading`, `Ready`, `Playing`, `Paused`, `Buffering`, `Seeking`, `Ended`, `Error`.
  - `PlaybackEngineCommand`: Thread-safe command enum (`LoadTrack { track: Box<SourceTrack>, stream: Box<ResolvedStream> }`, `Play`, `Pause`, `Stop`, `Seek`, `Cancel`).
  - `PlaybackStatusSnapshot`: Exposes current state, track/stream metadata, position, duration, and `output_attached: false` (honestly indicating no audio output backend is attached until Stage 3B).
  - `PlaybackQueue`: Ordered queue with current index tracking and next/previous/clear operations.
  - `PlaybackController`: Manages the `"bitchord-decoder"` worker thread, decodes frames into a bounded SPSC `ringbuf::HeapRb<f32>` (`PCM_RING_CAPACITY_SAMPLES = 192_000`), and consumes samples in a non-audible Stage 3A sink when `Playing` until Stage 3B connects CPAL/WASAPI.

- **`crates/app` (`bitchord-app`)**:
  - Wired `PlaybackController` into `AppController` so `resolve_track` dispatches `PlaybackEngineCommand::LoadTrack` when a stream resolves, while keeping `DisconnectedPlaybackGateway` honest about Stage 3B audio output.

## 2. Files Created and Modified

### Created
- `docs/STAGE_3A_AUDIO_ENGINE_AUDIT.md`
- `docs/STAGE_3A_IMPLEMENTATION_REPORT.md`
- `crates/audio-engine/Cargo.toml`
- `crates/audio-engine/src/lib.rs`
- `crates/audio-engine/src/error.rs`
- `crates/audio-engine/src/pcm.rs`
- `crates/audio-engine/src/source_adapter.rs`
- `crates/audio-engine/src/decoder.rs`
- `crates/audio-engine/tests/decoder_integration.rs`
- `crates/audio-engine/tests/fixtures/sine_16bit_44100.flac`
- `crates/audio-engine/tests/fixtures/sine_24bit_192000.flac`
- `crates/audio-engine/tests/fixtures/sine_16bit_48000.wav`
- `crates/audio-engine/tests/fixtures/sine_44100.mp3`
- `crates/audio-engine/tests/fixtures/sine_44100.m4a`
- `crates/audio-engine/tests/fixtures/sine_44100.ogg`
- `crates/playback/Cargo.toml`
- `crates/playback/src/lib.rs`
- `crates/playback/src/state.rs`
- `crates/playback/src/queue.rs`
- `crates/playback/src/controller.rs`
- `crates/playback/tests/playback_integration.rs`

### Modified
- `Cargo.toml` (added `crates/audio-engine` and `crates/playback` to workspace members; added `symphonia = { version = "0.6.1", features = ["all"] }` and `ringbuf = "0.6"` to `[workspace.dependencies]`)
- `crates/app/Cargo.toml` (added `bitchord-audio-engine` and `bitchord-playback` dependencies)
- `crates/app/src/main.rs` (integrated `PlaybackController` into `AppController`)

## 3. Supported Formats Verified by Tests

All of the following formats were verified with deterministic local fixture decoding tests in `crates/audio-engine/tests/decoder_integration.rs`:

- **FLAC (16-bit / 44.1 kHz)**: Verified (`sine_16bit_44100.flac`).
- **FLAC (24-bit / 192 kHz)**: Verified (`sine_24bit_192000.flac`).
- **WAV (16-bit / 48 kHz PCM)**: Verified (`sine_16bit_48000.wav`).
- **MP3 (44.1 kHz)**: Verified (`sine_44100.mp3`).
- **AAC / M4A (44.1 kHz)**: Verified (`sine_44100.m4a`).
- **Ogg Vorbis (44.1 kHz)**: Verified (`sine_44100.ogg`).

**Not supported in Stage 3A:**
- **Opus**: `symphonia 0.6.1` does not bundle an Opus decoder natively (`symphonia-opus` is an external crate). Opus is not claimed as supported.
- **HLS / DASH manifests**: `StreamTarget::Manifest` returns `DecodeError::Unsupported`.

## 4. FLAC Bit-Depth and Sample-Rate Handling

- Symphonia `0.6.1`'s `FlacDecoder` outputs decoded integer samples as `GenericAudioBufferRef::S32` (32-bit signed integers) while preserving `AudioCodecParameters::bits_per_sample` (`Some(16)` for 16-bit FLAC, `Some(24)` for 24-bit FLAC).
- `AudioDecoder` keeps `SourceAudioFormat` separate from `PcmSpec`:
  - `SourceAudioFormat` records the encoded stream's codec, container/MIME, sample rate, channel count, and `bits_per_sample`.
  - `PcmSpec` records `sample_format: SampleFormat::S32`, `valid_bit_depth: Some(16)` or `Some(24)`, `sample_rate_hz`, `channels`, and `channel_layout`.
- No downsampling (e.g., 192 kHz stays 192,000 Hz) and no bit-depth truncation (24-bit stays in 32-bit integer containers with `valid_bit_depth = Some(24)`) occur during decoding.

## 5. PCM Representation and Conversion Behavior

- `PcmSamples` stores decoded audio in either `PcmSamples::I32(Vec<i32>)` or `PcmSamples::F32(Vec<f32>)` in interleaved channel order.
- Integer formats (`S16`, `S24`, `S32` from FLAC/WAV) remain in `PcmSamples::I32` without eager float conversion, preserving exact integer samples for future WASAPI Exclusive / bit-perfect output paths.
- `PcmBuffer::to_f32_interleaved()` provides an explicit, on-demand conversion to `f32` normalized to `[-1.0, 1.0]` when feeding float-only sinks such as the Stage 3A `HeapRb<f32>` ring buffer or future shared-mode CPAL output.

## 6. Progressive Streaming Behavior

- `ProgressiveHttpMediaSource` adapts `bitchord-streaming::ProgressiveRangeTransport::fetch_chunk` to Symphonia's `MediaSource` (`Read + Seek`).
- Streams are fetched on-demand in 1 MiB HTTP Range chunks rather than downloading the entire file into memory.
- A bounded LRU-style chunk cache (`MAX_CACHED_CHUNKS = 4`, 4 × 1 MiB = **4 MiB maximum**) avoids re-fetching nearby container headers/seek tables during probing and seeking.
- Non-seekable streams (missing content length or HTTP 200 fallback without range support) report `is_seekable() == false` honestly.
- `StreamTarget::Manifest` (HLS/DASH) is rejected with `DecodeError::Unsupported` rather than faking support.

## 7. Seek and Cancellation Behavior

- **Seeking**: `AudioDecoder::seek(position_secs)` uses Symphonia's `FormatReader::seek(SeekMode::Accurate, SeekTo::Time { .. })`, resets the decoder state, and returns the actual seeked timestamp. Non-seekable streams fail cleanly with `DecodeError::NotSeekable`.
- **Cancellation**: `AudioDecoder` and `ProgressiveHttpMediaSource` observe a `tokio_util::sync::CancellationToken`. Cancelling aborts in-flight HTTP chunk fetches and decode loops cleanly with `DecodeError::Cancelled`.

## 8. Memory Estimates and Buffer Limits

| Component / Workload | Buffer / Cache Limit | Estimated Memory |
| --- | --- | --- |
| Decoder packet / frame buffer | Single decoded packet (`PcmBuffer`) | ~16–64 KiB |
| SPSC PCM ring buffer (`PlaybackController`) | `PCM_RING_CAPACITY_SAMPLES = 192_000` (`f32`) | **768 KiB** (~0.5 s at 192 kHz stereo) |
| Progressive HTTP chunk cache (`ProgressiveHttpMediaSource`) | `MAX_CACHED_CHUNKS = 4` × 1 MiB | **4 MiB** max |
| Local FLAC decoding total (audio pipeline) | Decoder + SPSC ring | ~0.8 MiB |
| Progressive remote FLAC decoding total | Decoder + SPSC ring + HTTP cache | ~4.8 MiB |
| 24-bit / 192 kHz stereo PCM payload rate | Reference bandwidth | 1.152 MB/s (packed 24-bit) / 1.536 MB/s (32-bit) |

## 9. Test Results

All workspace checks and tests were executed after the final edit:

- `cargo fmt --all -- --check`: **passed**
- `cargo clippy --workspace --all-targets -- -D warnings`: **passed** (0 warnings)
- `cargo test --workspace`: **47 passed, 0 failed**
  - `bitchord-app` unit tests: 5 passed
  - `bitchord-audio-engine` (`tests/decoder_integration.rs`): 6 passed
  - `bitchord-playback` (`tests/playback_integration.rs`): 2 passed
  - `bitchord-settings` unit tests: 6 passed
  - `bitchord-streaming` (`tests/addon_integration.rs`): 8 passed
  - `bitchord-streaming` (`tests/player_integration.rs`): 6 passed
  - `bitchord-streaming` (`tests/proxy_integration.rs`): 5 passed
  - `bitchord-streaming` (`tests/real_world_addon_fixtures.rs`): 3 passed
  - `bitchord-streaming` (`tests/youtube_integration.rs`): 4 passed
  - `bitchord-ui` unit tests: 2 passed
- `cargo build --release -p bitchord-app`: **passed**

## 10. Known Limitations

- **No audible output yet**: `output_attached` is `false`; decoded PCM samples are drained in a non-audible Stage 3A sink until Stage 3B attaches CPAL / WASAPI.
- **Opus not yet supported**: Requires adding `symphonia-opus` or `audiopus` in a future update.
- **HLS / DASH manifests not yet supported**: `StreamTarget::Manifest` returns `DecodeError::Unsupported`.
- **SPSC ring buffer uses `f32`**: While `AudioDecoder` preserves integer `PcmSamples::I32` for lossless FLAC, Stage 3B will add an integer/native-format ring path for WASAPI Exclusive bit-perfect output.

## 11. Exact Remaining Work for Stage 3B

1. Implement CPAL shared-mode audio output backend consuming from the playback ring buffer.
2. Implement Windows WASAPI Exclusive output backend with native sample-rate and integer bit-depth negotiation (`PcmSamples::I32` + `valid_bit_depth`).
3. Enumerate audio output devices and wire the Audio Output Settings panel in `bitchord-ui` / `bitchord-settings`.
4. Connect real-time playback position, volume scaling, mute, and end-of-track transitions from the audio callback to `AppController`.
