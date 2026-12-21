# Stage 4 DSP Architecture

## 1. Signal Processing Order

```text
Decoded PCM (f32/i32)
  │
  ├──[if bit_perfect_bypass == true]──────────────────────────────────────► Output Ring (Untouched I32/I24In32/I16)
  │
  └──[if bit_perfect_bypass == false (Enhanced Mode)]
        │
        ▼
   1. Preamp (Manual or Auto-Preamp headroom in dB)
        │
        ▼
   2. 10-Band Parametric EQ (RBJ Biquads, 64-bit f64 Direct Form II Transposed)
        │
        ▼
   3. Optional Loudness Compensation (85 Hz Low Shelf + 10 kHz High Shelf)
        │
        ▼
   4. Optional Peak Limiter (1 ms attack / 80 ms release, configurable dBFS ceiling)
        │
        ▼
   Output Ring (F32 / Negotiated Format)
```

### Why This Order
1. **Preamp first**: Attenuates signal headroom before positive EQ boosts so intermediate filter stages do not saturate.
2. **Parametric EQ before Loudness & Limiter**: Shapes tonal balance before optional Fletcher-Munson loudness compensation, while the Peak Limiter sits last to catch any combined transient peaks before DAC output.
3. **Off-Callback Execution**: `DspProcessor` executes on the `"bitchord-decoder"` worker thread with zero heap allocations per buffer, keeping the real-time audio callback lock-free and allocation-free.

## 2. Deferred Stage 4+ Proposals

- **Spatial Audio**: Stereo widening is intentionally **not** labeled as Dolby Atmos or spatial audio; true binaural/HRTF rendering is deferred.
- **Karaoke Stem Separation & ML Automix**: Integrating neural stem separation or beat-matched ML automix would add large ONNX/PyTorch model weights and high RAM/CPU overhead, conflicting with BitChord's low-memory desktop target. Deferred to an optional post-MVP plugin/module.
