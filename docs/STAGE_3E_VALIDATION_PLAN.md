# Stage 3E Real-World Validation Plan

## 1. Scope & Objectives

Validate the Stage 3A–3D audio pipeline (`bitchord-audio-engine`, `bitchord-audio-output`, `bitchord-playback`, `bitchord-streaming`, `bitchord-app`) against real-world formats, live Windows audio backends, real Addon endpoints (read-only), and bounded resource/memory targets before implementing Stage 4 DSP and Parametric EQ.

## 2. Audio Format Validation Plan

1. **Formats to test with real fixtures**:
   - FLAC 16-bit / 44.1 kHz
   - FLAC 24-bit / 96 kHz (generate deterministic fixture if not yet present)
   - FLAC 24-bit / 192 kHz
   - WAV PCM (16-bit / 48 kHz)
   - MP3 (44.1 kHz)
   - AAC / M4A (44.1 kHz)
   - Ogg Vorbis (44.1 kHz)
2. **Invariants to verify**:
   - `SourceAudioFormat` and `PcmSpec` preserve exact sample rate, channel count, and `valid_bit_depth` without unintentional truncation or downsampling.
   - `Seek` resets decoder & ring state cleanly without corrupting subsequent packets.
   - `Next` / `Previous` / `LoadTrack` replacement cancels previous work cleanly without audio overlap or deadlock.
   - End-of-track `PlaybackState::Ended` triggers clean queue advancement.

## 3. Real Addon Validation Plan (Read-Only)

Validate against the three audited Addon endpoints without altering the Addon protocol or forging tokens:
- **Jepa**: `https://bitchord.jepa.my.id/k/skStKaKHKPm5EAgzTEUNqBr`
- **Juanjob**: `https://bitchord-hires-addon.de.deplexo.com/`
- **Confih**: `https://bitchord.confih.tech/`

Checks:
- `GET /manifest.json` discovery and settings/metadata preservation.
- `GET /search` read-only query and `401 WWW-Authenticate: BitChord` handling.
- Classify every result honestly into: `Tested successfully`, `Authentication blocked`, `Endpoint inaccessible`, or `Not yet verified`.

## 4. WASAPI Exclusive & CPAL Shared Validation Plan

- **CPAL Shared**: Device enumeration, default device selection, stream open/play/pause/resume/stop, underrun counter, and disconnect error handling on the live Windows host.
- **WASAPI Exclusive**: Device enumeration (`IMMDeviceEnumerator`), `IsFormatSupported` probing across `44.1 / 48 / 96 / 192 kHz` and `16 / 24 / 32-bit` PCM on the host audio device, `BitPerfectStatus` truthfulness (`NotApplicableSharedMode`, `Unavailable`, `ConversionRequired`, `PossibleUnverified`, never claiming `Verified` without physical loopback/capture evidence).

## 5. Memory, Thread, & Soak Profiling Plan

- Verify bounded capacities:
  - SPSC PCM ring: `192_000` samples (`768 KiB`)
  - `ProgressiveHttpMediaSource` cache: `4 × 1 MiB = 4 MiB`
  - `AddonClient` `SharedCalls` cache: `MAX_CACHE_ENTRIES = 128`
- Measure release binary (`bitchord.exe`) Working Set, Private Bytes, CPU %, and thread count on Windows across Idle, Search/Load, and sustained playback/EQ states, and run a sustained multi-track decode/playback soak test checking for memory growth or underrun leaks.
