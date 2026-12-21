# Stage 4.1 Audio & DSP Performance Benchmark

## 1. Release-Mode DSP Benchmark (`benchmark_dsp_matrix_across_sample_rates`)

Executed via `cargo test --release -p bitchord-audio-engine --test dsp_integration benchmark_dsp_matrix_across_sample_rates -- --ignored --nocapture` (1.0 second of stereo `f32` audio processed in `f64` internal precision):

| Sample Rate | DSP Disabled | Graphic EQ | Full PEQ | EQ + Loudness | EQ + Limiter | EQ + Loudness + Limiter |
| --- | --- | --- | --- | --- | --- | --- |
| **44.1 kHz** | `0.000 ms` | `4.080 ms` (0.41% core) | `3.955 ms` (0.40% core) | `4.536 ms` (0.45% core) | `4.666 ms` (0.47% core) | `5.609 ms` (0.56% core) |
| **48.0 kHz** | `0.000 ms` | `4.364 ms` (0.44% core) | `4.239 ms` (0.42% core) | `6.469 ms` (0.65% core) | `5.382 ms` (0.54% core) | `5.669 ms` (0.57% core) |
| **96.0 kHz** | `0.000 ms` | `8.537 ms` (0.85% core) | `8.516 ms` (0.85% core) | `9.731 ms` (0.97% core) | `9.931 ms` (0.99% core) | `11.359 ms` (1.14% core) |
| **192.0 kHz** | `0.000 ms` | `17.363 ms` (1.74% core) | `17.061 ms` (1.71% core) | `19.515 ms` (1.95% core) | `20.182 ms` (2.02% core) | `22.229 ms` (2.22% core) |

## 2. Idle Release Binary Baseline (`target/release/bitchord.exe`)

Measured 3s after launch via `Get-Process`:
- **Working Set**: `78.95 MB`
- **Private Bytes**: `135.75 MB`
- **Threads**: `23`
- **CPU Time**: `1.031 s`
