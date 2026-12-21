# Phase 1 — Media Engine Fix Report (`Unsupported media`)

**Date:** 2026-12-21  
**Workspace:** `D:/bitcord-rs/`

---

## 1. Root Cause Summary

1. `YouTubeStreamResolver` (`select_best_audio_format` in `crates/streaming/src/youtube/player/formats.rs`) previously ranked `AudioCodec::Opus` (`audio/webm; codecs="opus"`, `itag 251`) above `AudioCodec::Aac` (`audio/mp4; codecs="mp4a.40.2"`, `itag 140`).
2. `symphonia 0.6.1` (`features = ["all"]`) includes `symphonia-format-mkv` (WebM container) but **does not include an Opus decoder crate** (`symphonia-codec-opus` is absent from `Cargo.lock`).
3. `AudioDecoder::build_source_format()` (`crates/audio-engine/src/decoder.rs`) rejected `CODEC_ID_OPUS` with `DecodeError::Unsupported(...)`, causing `PlaybackController` to enter `PlaybackState::Error` even though `audio/mp4` AAC (`itag 140`) was available and decodable.
4. `open_media_source()` (`crates/audio-engine/src/source_adapter.rs`) also passed raw MIME subtypes such as `"mpeg"` instead of `"mp3"` or `"mp4"` instead of `"m4a"`.

---

## 2. Changes Implemented

- **`crates/streaming/src/youtube/player/formats.rs`:**
  - Added `is_decoder_supported_codec(AudioCodec)` returning `true` for `Flac | Alac | Aac | M4a | Mp3 | Vorbis | Wav` and `false` for `Opus | Webm | Eac3Joc | Ac4 | Unknown`.
  - Updated `select_best_audio_format()` to filter to decoder-supported formats and rank `Flac/Alac > Aac/M4a > Vorbis > Mp3`, returning `PlayerError::UnsupportedCodec` when only unsupported formats (e.g. Opus-only) exist.
- **`crates/audio-engine/src/decoder.rs`:**
  - Added explicit handling for `CODEC_ID_OPUS` returning a clear `DecodeError::Unsupported("Opus codec is not supported by the current Symphonia 0.6.1 decoder build")`.
- **`crates/audio-engine/src/source_adapter.rs`:**
  - Normalized MIME subtype extension hints (`mpeg` → `mp3`, `mp4`/`x-m4a`/`aac` → `m4a`, `x-flac` → `flac`, `x-wav`/`wave` → `wav`).
- **`crates/streaming/tests/player_integration.rs`:**
  - Updated format-selection assertions to verify `itag 140` (`AudioCodec::Aac`, `audio/mp4`) is selected over `itag 251` (`Opus`).

---

## 3. Verification Results

- `cargo test -p bitchord-audio-engine`: **14 passed, 0 failed, 1 ignored** (`decoder_integration`: 7/7 passed covering FLAC 16/24-bit 44.1/96/192 kHz, WAV, MP3, AAC/M4A, Vorbis, progressive HTTP Range FLAC, seek/cancellation, corrupted/unsupported files; `dsp_integration`: 7/7 passed, 1 benchmark ignored).
- `cargo test -p bitchord-playback`: **3 passed, 0 failed, 0 ignored**.
- `cargo test -p bitchord-streaming`: **27 passed, 0 failed, 0 ignored** (with 1 `#[ignore]` live probe).
- **Live YouTube Music Probe (`live_unauthenticated_innertube_and_player_probe`):**
  - Track: `4D7u5KF7SP8` (*"Get Lucky (feat. Pharrell Williams and Nile Rodgers)"*)
  - Result: `stream_resolve=OK mime=Some("audio/mp4") codec=Aac bitrate=Some(129) seekable=true`
