# Audio Quality & Bit-Perfect Guarantee

## Terminology Separation

BitChord strictly distinguishes five independent properties in both `OutputStatus` / `BitPerfectDiagnostics` and the UI:

1. **Lossless Source**: Encoded stream uses a lossless codec (e.g. FLAC, WAV, ALAC). Verified from container/codec metadata, never from requested quality labels.
2. **Native Format Playback**: Sample rate, channel count, and valid bit depth match the decoded source (`resampling_required == false`, `bit_depth_converted == false`, `channel_mapping_applied == false`).
3. **Exclusive Output**: Windows WASAPI `AUDCLNT_SHAREMODE_EXCLUSIVE` is active, bypassing the Windows OS mixer.
4. **Bit-Perfect Possible (Unverified)**: Exclusive output + native format + software volume bypassed + EQ/Loudness/Limiter/Crossfade/DSP all bypassed (`BitPerfectStatus::PossibleUnverified`).
5. **Bit-Perfect Verified**: Reserved strictly for setups where physical loopback or external DAC capture confirms bit-for-bit identity (`BitPerfectStatus::Verified`). Software-only checks never emit `Verified`.
