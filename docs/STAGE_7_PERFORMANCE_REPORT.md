# Stage 7 Performance & Memory Report

## 1. Release Binary Measurements (`target/release/bitchord.exe`)
- **Idle (3s post-launch, `Get-Process`)**: Working Set `78.95 MB`, Private Bytes `135.75 MB`, Threads `23`, CPU `1.031 s`.
- **Bounded Caches & Buffers**:
  - SPSC PCM Ring: `192,000` samples (`768 KiB`)
  - Progressive HTTP Range Cache: `4 × 1 MiB` (`4 MiB` max)
  - Artwork Cache: `64` in-memory entries / `512` disk files max
  - Addon `SharedCalls` Cache: `128` entries max

## 2. `--release` DSP CPU Overhead (`1.0 s` stereo `f64`)
- `44.1 kHz` Full PEQ + Loudness + Limiter: `5.609 ms` (0.56% of 1 core)
- `48.0 kHz` Full PEQ + Loudness + Limiter: `5.669 ms` (0.57% of 1 core)
- `96.0 kHz` Full PEQ + Loudness + Limiter: `11.359 ms` (1.14% of 1 core)
- `192.0 kHz` Full PEQ + Loudness + Limiter: `22.229 ms` (2.22% of 1 core)

## 3. Unmeasured Workloads
- 1,000-track / 10,000-track interactive UI scroll profiling and 30m/1h/2h sustained wall-clock soak runs are **NOT TESTED** in this automated session.
