# RustCord Multi-Decoder Architecture
## Replicating BitChord Android's Media3 + FFmpeg Fallback Pipeline in Native Rust

**Date:** 2026-12-21  
**Upstream Reference:** `upstream/BitChord` (`PlaybackService.kt`, `FfmpegAudioRenderer.java`, `FfmpegAudioDecoder.java`, `PlaybackFallback.kt`)

---

## 1. Upstream BitChord Android Audit Summary

1. **Two-Tier Renderer Chain (`FfmpegFallbackRenderersFactory` in `PlaybackService.kt:12280-12302`):**
   - **Tier 1 — Platform / Media3 Decoders (`DefaultRenderersFactory`):** Handles FLAC, Opus, Vorbis, AAC/MP4, MP3, WAV/PCM, and Dolby AC-4/E-AC-3 (where device vendor Dolby decoders exist).
   - **Tier 2 — FFmpeg Audio Renderer (`FfmpegAudioRenderer` backed by `librempeg`):** Added **last** in the renderer list so it only handles tracks no platform decoder claims (plus ALAC via `withoutUnreliablePlatformDecoders`). Both tiers feed into the exact same `AudioSink` (`PrecisionAudioSink` / `BitPerfectRoutingSink`).
2. **Stream Format Fallback (`PlaybackFallback.kt`):**
   - Bounded, one-way fallback from a failing high-quality/alternative stream to a compatible YouTube stream without infinite retry loops.

---

## 2. RustCord Desktop Multi-Decoder Architecture

```text
Source Resolver (YouTube / Addons / Local)
  │  (queries DecoderRegistry::preferred_codecs())
  ▼
Format Negotiator (YouTube: Opus itag 251 / AAC itag 140; Addon: FLAC/MP3/etc.)
  │
  ▼
DecoderRegistry::open_with_fallback()
  ├──► Primary: Symphonia 0.6.1 + symphonia-opus 0.1.3 (pure Rust, MPL-2.0)
  │      Containers: FLAC, MP4/M4A, WebM/MKV, Ogg, WAV/RIFF, MP3, CAF
  │      Codecs:     FLAC, ALAC, Opus, AAC, Vorbis, MP3, PCM (S16/S24/S32/F32/ALAW/MULAW)
  │      Bit-depth:  Preserved natively (16/24/32-bit integer)
  │
  └──► Secondary Fallback: SecondaryDecoderBackend (Media Foundation / Extensible)
         Used ONLY when Primary cannot initialize a format (e.g. AC-3 / E-AC-3
         on Windows 10/11 when platform codecs exist, or unsupported container).
         Explicitly marks conversion & disables Bit-Perfect eligibility when
         float/PCM conversion is required.
  │
  ▼
Unified PCM Pipeline (PcmSpec + PcmSamples) → DSP → CPAL Shared / WASAPI Exclusive
```

### Licensing & Windows x64 Distribution Evaluation
- **Primary (`symphonia 0.6.1` + `symphonia-opus 0.1.3`):** 100% pure Rust, `MPL-2.0`, zero C/C++ build dependencies, compiles reproducibly on `x86_64-pc-windows-gnu` and MSVC, and is compatible with BitChord's `GPL-3.0` license.
- **Secondary (`FFmpeg/librempeg` vs Windows Media Foundation):**
  - Compile-time `ffmpeg-next` requires external FFmpeg C SDK headers + `clang`/`bindgen` + `.lib`/`.dll` binaries, which is not reproducible without an external FFmpeg SDK on `x86_64-pc-windows-gnu`.
  - Bundling `libavcodec` C builds is therefore deferred in favor of an extensible `DecoderBackend` trait (`SecondaryDecoderBackend`) that can host Windows-native Media Foundation (`MFStartup`/`IMFSourceReader` for platform AC-3/E-AC-3/AAC) without external installs or child processes, while keeping an optional FFmpeg/librempeg dynamic backend slot cleanly isolated.
