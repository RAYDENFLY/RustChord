# Stage 3A Pre-Implementation Audio Engine Audit

> **Audit Date:** `2026-12-20` | Audited `Cargo.toml`, `crates/streaming`, `crates/settings`, `crates/ui`, and `crates/app`.

---

## 1. Existing Reusable Code
- **`crates/streaming`:**
  - `ResolvedStream`, `AudioStreamMeta`, `AudioCodec`, `StreamTarget` (`HttpUrl`, `Manifest`, `LocalPath`) in `crates/streaming/src/source.rs`.
  - `ProxyRouter` in `crates/streaming/src/proxy.rs` (reusable `reqwest::Client` pool with fail-closed HTTP/HTTPS/SOCKS5 support).
  - `ProgressiveRangeTransport::fetch_chunk` in `crates/streaming/src/youtube/player/transport.rs` (bounded `1 MiB` HTTP `Range` fetches, `206` `Content-Range` validation, `200` fallback, `403`/`416` handling).
- **`crates/settings`:**
  - `AudioPreferences` (`volume`, `muted`, `preferred_device`, `bit_perfect_exclusive`) in `crates/settings/src/lib.rs`.
- **`crates/ui`:**
  - `ports::PlaybackCommand`, `ports::PlaybackGateway`, `ports::PlaybackSnapshot` in `crates/ui/src/lib.rs`.

---

## 2. Missing Audio-Engine & Playback Components
- `crates/audio-engine/` does not yet exist.
- `crates/playback/` does not yet exist.
- Needed in Stage 3A:
  - **PCM Data Model (`audio-engine`):** `PcmFormat`, `SampleFormat` (`S16`, `S24`, `S32`, `F32`), `ChannelLayout`, `SourceAudioFormat` (separate from decoded PCM format), `PcmBuffer` (bounded interleaved frames).
  - **Symphonia Input Adapter (`audio-engine`):** `MediaSource` implementation bridging both local `std::fs::File` and progressive HTTP `Range` streams (`ProgressiveHttpMediaSource`) using bounded chunk caching (1 MiB chunks, max 4 MiB sliding window) without downloading full files into RAM.
  - **Decoder (`audio-engine`):** `AudioDecoder` wrapping `symphonia 0.6.1` (`all` features: FLAC, WAV, MP3, AAC/M4A, ALAC, Ogg Vorbis), preserving native sample rate (up to 192+ kHz) and source bit depth (`bits_per_sample`) without silent downsampling or 24→16 truncation.
  - **Playback Controller (`playback`):** Thread-safe `PlaybackState` (`Idle`, `Loading`, `Ready`, `Playing`, `Paused`, `Buffering`, `Seeking`, `Ended`, `Error`), `PlaybackQueue`, `PlaybackCommand`, and bounded PCM ring buffer (`ringbuf`) ready for Stage 3B CPAL/WASAPI output.

---

## 3. Dependency Compatibility
- `symphonia = "0.6.1"` (`features = ["all"]`, pure Rust, MSRV 1.85, MPL-2.0 — compatible with `rustc 1.100.1` on `x86_64-pc-windows-gnu` and GPL-3.0).
- `ringbuf = "0.6.0"` (pure Rust lock-free SPSC ring buffer for zero-allocation real-time audio handoff in Stage 3B).
- Note: `symphonia 0.6.1` does not include an Opus decoder natively; Opus will be reported as unsupported in Stage 3A unless `symphonia-opus` is added and tested.

---

## 4. Progressive Streaming Compatibility & Cancellation
- Symphonia's `MediaSourceStream` requires a synchronous `std::io::Read + std::io::Seek` (`MediaSource` trait).
- `ProgressiveRangeTransport::fetch_chunk` is `async` (`reqwest` on Tokio).
- **Adapter Design:** `ProgressiveHttpMediaSource` runs on a dedicated decoder thread (never on the Slint UI thread or future audio callback), invoking `tokio::runtime::Handle::block_on` with a `CancellationToken` to fetch `1 MiB` (`DEFAULT_RANGE_CHUNK_BYTES`) chunks on demand into a bounded 4-slot (`4 MiB` max) LRU chunk cache.
- Seeking (`SeekFrom::Start`/`Current`/`End`) checks `seekable` (`content_length.is_some()` & `206` support); if `is_seekable() == false`, `seek()` returns `Unsupported` cleanly without fabricating seekability.
- `CancellationToken` aborts in-flight HTTP chunk fetches immediately on `Cancel` or `Stop`.
