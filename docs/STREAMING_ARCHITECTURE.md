# BitChord Desktop — Streaming & Low-Memory Audio Architecture

> **Primary Goal:** Unified progressive streaming pipeline for YouTube Music, External Addons, and Local Files, engineered for **minimal RAM** and **low idle CPU**—replacing Electron + Chromium's multi-hundred-megabyte footprint.

---

## 1. Unified Audio Metadata & Stream Contract

All sources (`YouTubeMusic`, `Addon`, `Local`) resolve to a single `ResolvedStream` passed to `crates/audio-engine`:

```rust
pub struct ResolvedStream {
    pub source_id: SourceId,
    pub track_key: String,           // e.g. "yt:dQw4w9WgXcQ" or "src:<cfg>::<id>" or "local:<id>"
    pub target: StreamTarget,        // LocalPath(PathBuf) | HttpUrl(Url) | Manifest(Hls | Dash)
    pub headers: HeaderMap,          // Sanitized per-source headers (e.g. User-Agent; no Origin leak)
    pub metadata: AudioStreamMeta,
    pub resolved_at: Instant,
    pub ttl: Duration,               // e.g. 5m for Addons, 20m for YouTube
}

pub struct AudioStreamMeta {
    pub mime_type: Option<String>,
    pub codec: Option<AudioCodec>,   // Flac, Alac, Aac, Mp3, Opus, Vorbis, Pcm, Eac3Joc, Unknown
    pub bitrate_kbps: Option<u32>,
    pub sample_rate_hz: Option<u32>,
    pub bit_depth: Option<u8>,
    pub channels: Option<u8>,
    pub duration_secs: Option<f64>,
    pub content_length: Option<u64>,
    pub seekable: bool,              // Verified via Accept-Ranges / local file / non-live manifest
    pub loudness_db: Option<f32>,    // ReplayGain / Innertube loudnessDb
}
```

### Important Invariants
1. **Never assume HTTP seekability:** Only set `seekable = true` when `Accept-Ranges: bytes` + `Content-Length` are confirmed (or local file / VOD manifest). Live HLS (`live=1`) sets `seekable = false`.
2. **Honest Bit-Perfect Reporting:** Bit-perfect status is reported **only** when WASAPI Exclusive is active, `DspChain` (EQ/loudness/crossfade) is bypassed, and the hardware device is opened at the track's native `sample_rate_hz` and `bit_depth` without resampling.

---

## 2. Progressive Streaming Pipeline (Bounded Memory)

Unlike naive players that buffer entire tracks into `Vec<u8>` or decode whole files into RAM (as Automix/Karaoke analyzers do), BitChord Desktop streams progressively:

```text
[HttpChunkedReader / FileReader]   (1 MiB bounded HTTP Range requests, max 4 MiB lookahead)
               │
               ▼  (Seekable MediaSourceStream adapter, bounded ring buffer)
       [Symphonia Demux/Decode]    (Decodes one packet/frame at a time)
               │
               ▼  (Optional Rubato resampler + DspChain in Shared mode)
      [SPSC RingBuffer (f32)]      (Fixed ~200 ms–500 ms lock-free ring buffer)
               │
               ▼
   [OS Audio Callback Thread]      (CPAL Shared OR WASAPI Exclusive; zero allocations)
```

### Memory & Concurrency Rules
- **Bounded Audio Buffers:**
  - HTTP chunked range reader (`1 MiB` chunks, matching upstream `STREAM_CHUNK_BYTES` to bypass YouTube's ~15.5 kB/s unbounded-read throttle) with at most **4 MiB** in-memory read-ahead ring buffer per active deck.
  - Decode-to-output SPSC `ringbuf` capped at **~0.5 s** of `f32` PCM (~176 KB at 44.1 kHz stereo, ~1.5 MB at 192 kHz/32-bit).
- **Bounded Artwork Cache:**
  - Resizable YouTube artwork URLs snapped to discrete sizes (`120`, `226`, `544` px) matching upstream `SQUARE_SIZES` to avoid redundant variants.
  - Lazy loading only for visible viewport items; in-memory decoded texture/image LRU capped at **24–32 MiB**; disk cache capped at **100 MiB**.
- **HTTP Connection Reuse & Concurrency Limits:**
  - Single shared `reqwest::Client` per proxy profile managed by `ProxyRouter` (`crates/streaming/src/proxy.rs`), with fail-closed validation and zero per-request client allocation.
  - Background tasks bounded by `tokio::sync::Semaphore` (e.g., max 6 concurrent source queries in `SourceResolver`, max 1 prefetch).
- **Cancellation & Zero Polling:**
  - Typing in search cancels any in-flight previous search via `CancellationToken` (with ~150 ms debounce).
  - Playback position updates use a lightweight event/timer only while `is_playing == true`—**zero** periodic polling when idle or paused.

---

## 3. Memory Profiling & Benchmark Methodology

Once Phases 2–3 are runnable, every release milestone will be benchmarked against `BitChord-PC` (Electron `45.5.0`) on Windows 10/11 (`x64`) using identical workloads.

### Recorded Metrics
- **Working Set (MB)** & **Private Bytes (MB)** (via Windows `Get-Process` / `PROCESS_MEMORY_COUNTERS_EX`)
- **Peak Working Set (MB)**
- **OS Thread Count**
- **CPU %** (averaged over 30s idle and 30s active playback)

### Standard Benchmark Scenarios
1. **Idle at Launch** (Main window open on `Listen Now`, 60s settle)
2. **Library / Search** (Typing 3 queries across YouTube Music + 2 Addons)
3. **Active Streaming Playback** (Playing 24-bit/96 kHz FLAC from Addon or Opus from YouTube for 2 min)
4. **Artwork-Heavy View** (Scrolling 50+ album cards)
5. **Minimized / Background Playback** (Window minimized for 60s while audio plays)
6. **Post-Playback Stopped** (Playback stopped, 30s settle to verify buffer release)
7. **Environment Documentation:** Record Windows build, CPU, RAM, GPU, display DPI, and audio device in `docs/BENCHMARKS.md`.
