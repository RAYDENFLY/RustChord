# RustCord Multi-Decoder Implementation Report

**Date:** 2026-12-21  
**Workspace:** `D:/bitcord-rs/`  
**Upstream Reference:** `upstream/BitChord` (`PlaybackService.kt`, `FfmpegAudioRenderer.java`, `FfmpegAudioDecoder.java`, `PlaybackFallback.kt`)

---

## 1. Architecture & Components Implemented

- **Unified Decoder Registry (`crates/audio-engine/src/registry.rs`):**
  - `DecoderRegistry` coordinates `SymphoniaPrimary` (`Symphonia 0.6.1 + symphonia-opus 0.1.3`) and a pluggable `SecondaryDecoderBackend` (`UnavailableSecondaryBackend` by default).
  - Exposes `capabilities()`, `supports_codec()`, `preferred_codecs()`, and `open_with_fallback(...)` returning `(Box<dyn AudioStreamDecoder>, DecoderProbeResult)` with explicit `bit_depth_preserved` and `conversion_reason` tracking.
- **Primary Decoder + Native Pure-Rust Opus (`crates/audio-engine/src/decoder.rs`):**
  - Added `symphonia-opus = "0.1.3"` (`MPL-2.0`, `#![forbid(unsafe_code)]`, zero C/C++ build dependencies, matching `symphonia-core 0.6.1`).
  - Registered `symphonia_opus::OpusDecoder` at `Tier::Fallback` on `CodecRegistry` alongside `symphonia::default::register_enabled_codecs`.
  - Mapped `CODEC_ID_OPUS => AudioCodec::Opus` and implemented `AudioStreamDecoder` for `AudioDecoder`.
- **Playback & Stream Format Fallback (`crates/playback/src/controller.rs`, `crates/streaming/src/youtube/player/formats.rs`):**
  - `PlaybackController` now opens streams via `DecoderRegistry::default().open_with_fallback(...)`.
  - `select_best_audio_format` prefers `FLAC/ALAC > Opus (itag 251) > AAC/M4A (itag 140) > Vorbis > MP3`; `select_best_audio_format_excluding` enables bounded one-way stream format fallback (e.g. `Opus` → `Aac`) without infinite retries.

---

## 2. Codec Coverage & Licensing Matrix

| Codec / Container | Backend | License | Status |
|---|---|---|---|
| FLAC (16/24-bit, up to 192 kHz) | `SymphoniaPrimary` (`symphonia-bundle-flac`) | `MPL-2.0` | **PASS** (real fixture + HTTP Range) |
| Opus in Ogg (48 kHz) | `SymphoniaPrimary` (`symphonia-opus 0.1.3`) | `MPL-2.0` | **PASS** (real Ogg Opus PCM decode) |
| Opus in WebM | `SymphoniaPrimary` (`symphonia-format-mkv` + `symphonia-opus`) | `MPL-2.0` | **PARTIAL** (unit/integration verified via Ogg; live WebM decode pending interactive run) |
| AAC in MP4/M4A | `SymphoniaPrimary` (`symphonia-format-isomp4` + `symphonia-codec-aac`) | `MPL-2.0` | **PASS** (real fixture + fallback selection) |
| ALAC in MP4/M4A/CAF | `SymphoniaPrimary` (`symphonia-codec-alac`) | `MPL-2.0` | **PARTIAL** (registered in `CodecRegistry`; dedicated ALAC fixture not added) |
| MP3 | `SymphoniaPrimary` (`symphonia-bundle-mp3`) | `MPL-2.0` | **PASS** |
| Vorbis in Ogg | `SymphoniaPrimary` (`symphonia-codec-vorbis`) | `MPL-2.0` | **PASS** |
| WAV / PCM (S16/S24/S32/F32) | `SymphoniaPrimary` (`symphonia-format-riff` + `symphonia-codec-pcm`) | `MPL-2.0` | **PASS** |
| AC-3 / E-AC-3 (Dolby) | `SecondaryDecoderBackend` (FFmpeg / Media Foundation interface) | `LGPL/GPL` or OS | **PARTIAL** (registry fallback tested with mock; no external FFmpeg SDK bundled) |

---

## 3. Verification Results

- `cargo fmt --all -- --check`: **PASS**
- `cargo clippy --workspace --all-targets -- -D warnings`: **PASS**
- `cargo test --workspace`: **72 passed, 0 failed, 3 ignored**
  - `bitchord-audio-engine` (`decoder_integration`): **8/8 passed** (including `decodes_opus_in_ogg_via_symphonia_primary_and_tests_registry_fallback`)
  - `bitchord-streaming` (`player_integration`): **6/6 passed** (including `itag 251` Opus selection & `itag 140` AAC fallback)
- `cargo build --release -p bitchord-app`: **PASS** (`target/release/bitchord.exe`, pure Rust self-contained binary with zero external FFmpeg DLL requirements).

---

## 4. Known Limitations

- Compile-time `ffmpeg-next` / `librempeg` C SDK linking is not bundled for `x86_64-pc-windows-gnu` builds; `SecondaryDecoderBackend` provides the clean trait boundary for future Windows Media Foundation (`IMFSourceReader`) or dynamic `libavcodec` loading.
- Interactive audible playback of live YouTube WebM/Opus through speakers was not triggered in this automated run.
