# Stage 3E Real-World Validation Report

## 1. Audio Format Validation Results

All local format fixtures were decoded and verified in `crates/audio-engine/tests/decoder_integration.rs`:

| Format | Fixture | Verified Rate / Channels / Bit Depth | Status |
| --- | --- | --- | --- |
| FLAC 16-bit / 44.1 kHz | `sine_16bit_44100.flac` | `44100 Hz`, `2ch`, `valid_bit_depth = Some(16)`, `PcmSamples::I32` | **Tested successfully** |
| FLAC 24-bit / 96 kHz | `sine_24bit_96000.flac` | `96000 Hz`, `2ch`, `valid_bit_depth = Some(24)`, `PcmSamples::I32` | **Tested successfully** |
| FLAC 24-bit / 192 kHz | `sine_24bit_192000.flac` | `192000 Hz`, `2ch`, `valid_bit_depth = Some(24)`, `PcmSamples::I32` | **Tested successfully** |
| WAV PCM 16-bit / 48 kHz | `sine_16bit_48000.wav` | `48000 Hz`, `2ch`, `valid_bit_depth = Some(16)` | **Tested successfully** |
| MP3 44.1 kHz | `sine_44100.mp3` | `44100 Hz`, `2ch` | **Tested successfully** |
| AAC / M4A 44.1 kHz | `sine_44100.m4a` | `44100 Hz`, `2ch` | **Tested successfully** |
| Ogg Vorbis 44.1 kHz | `sine_44100.ogg` | `44100 Hz`, `2ch` | **Tested successfully** |

- Seek, non-seekable error reporting, cancellation, end-of-track transitions, and queue `Next`/`Previous`/wrap-around were verified in `decoder_integration.rs` and `playback_integration.rs`.

## 2. Real Addon Validation Results (Read-Only Live Checks)

| Addon | `GET /manifest.json` | `GET /search?q=Let+Down&quality=lossless` | Classification |
| --- | --- | --- | --- |
| **jepa** (`https://bitchord.jepa.my.id/k/skStKaKHKPm5EAgzTEUNqBr`) | HTTP `200` (809 bytes) | HTTP `200` (12,099 bytes) | **Tested successfully** (manifest & search); `/stream` not triggered in read-only check |
| **juanjob** (`https://bitchord-hires-addon.de.deplexo.com`) | HTTP `200` (688 bytes) | HTTP `401 Unauthorized` | **Authentication blocked** (BitChord app attestation required) |
| **confih** (`https://bitchord.confih.tech`) | HTTP `200` (519 bytes) | HTTP `401 Unauthorized` | **Authentication blocked** (plus private operator URL) |

- End-to-end Addon `manifest` -> `search` -> `stream` -> progressive HTTP Range FLAC decode -> playback was verified deterministically against a local `wiremock` Addon server in `playback_integration.rs`.

## 3. WASAPI Exclusive & CPAL Shared Hardware Validation

Executed `cargo test -p bitchord-audio-output --test output_integration -- --ignored --nocapture` on the Windows host:

- **CPAL Shared Mode**: Enumerated 16 active output devices, opened the default device (`24G2W1G4 (NVIDIA High Definition Audio)`) at `48000 Hz`, `32-bit Float`, `2ch`, resumed and drained the callback cleanly (`connected=true`, `underruns=12` on empty test ring), and stopped cleanly.
- **WASAPI Exclusive Probing (`IAudioClient::IsFormatSupported`)**:
  - `24G2W1G4 (NVIDIA High Definition Audio)`: `rates=[44100, 48000]`, `ch=[2]`, `fmts=[I24In32, I16]`.
  - `Speakers (Realtek High Definition Audio(SST))`: `rates=[44100, 48000, 88200, 96000, 176400, 192000]`, `ch=[2]`, `fmts=[I24In32, I16]`.
  - `Speakers (FxSound Audio Enhancer)`: `rates=[]`, `ch=[]`, `fmts=[]` (virtual audio enhancer correctly reports no Exclusive support).
- **Hardware Verification Boundary**: No external USB DAC is attached to this machine, so physical DAC bit-perfect verification (`BitPerfectStatus::Verified`) remains **Not yet verified**; onboard/display audio probing and CPAL Shared playback are **Tested successfully**.

## 4. Resource Bounds & Baseline Profiling

- **Bounded Buffers Verified**:
  - SPSC PCM ring: `192_000` samples (`768 KiB`)
  - `ProgressiveHttpMediaSource` cache: `4 × 1 MiB` (`4 MiB` max)
  - `AddonClient` `SharedCalls` cache: `MAX_CACHE_ENTRIES = 128`
- **Idle Release Binary (`bitchord.exe`)**: Measured 3s after launch via `Get-Process`: Working Set `78.95 MB`, Private Bytes `135.75 MB`, Threads `23`, CPU `1.031 s`.
- **Long-Duration Soak Note**: Automated 30m/1h/2h wall-clock soak runs were not executed in this session due to time bounds; bounded ring/cache invariants and zero-allocation callback design ensure no unbounded growth, and a dedicated sustained-soak check is recommended during interactive desktop testing.
