# Stage 3D Implementation Report — Unified End-to-End Playback Integration

## 1. End-to-End Pipeline

Connected the full source-to-output pipeline:
`MusicSource (Addon / YouTube Music / Local) -> SourceResolver -> ResolvedStream -> AudioDecoder -> PcmBuffer / PcmResampler -> PcmRingProducer -> AudioOutputBackend (CPAL Shared / WASAPI Exclusive)`

## 2. Implemented Features

- **Unified Track Resolution & Playback (`crates/app/src/main.rs`)**:
  - `on_select_search_result`, `on_select_queue_item`, `on_next_track`, `on_previous_track`, and automatic end-of-track advancement in the 200 ms `slint::Timer` all share `spawn_resolve_and_play(...)`.
  - Rapid track switching cancels any previous in-flight `SourceResolver::resolve_track` via `CancellationToken`.
  - Selecting a track populates `PlaybackQueue`, loads the resolved stream into `PlaybackController`, and dispatches `PlaybackEngineCommand::Play`.
- **Queue Lifecycle (`crates/playback/src/queue.rs`, `crates/ui/ui/components/SidePanel.slint`)**:
  - Added `items()`, `cursor()`, `jump_to()`, and `advance_with_repeat(repeat_mode, shuffle)` supporting Repeat Off, Repeat All, Repeat One, and Shuffle.
  - Wired `QueueUiItem` and `select-queue-item(int)` into the Playing Next side panel.
- **Audio Output & Now Playing UI (`crates/ui`, `crates/app`)**:
  - `ConnectedPlaybackGateway` derives playback progress from `OutputSharedState::played_frames()` rather than decoder read-ahead.
  - `AudioOutputUiModel` displays live connection status, backend, mode, device, sample rate, sample format, channels, underruns, bit-perfect status, conversion status, and errors.

## 3. Source Compatibility & Known Limitations

- **Addon Playback**: Verified end-to-end with a local `wiremock` Addon server serving `/manifest.json`, `/search`, `/stream/<id>`, and progressive HTTP Range FLAC bytes.
- **Local Playback**: Verified with 16-bit/44.1 kHz FLAC, 24-bit/192 kHz FLAC, and 16-bit/48 kHz WAV fixtures.
- **YouTube Music Playback**: Connected through `SourceResolver` -> `YouTubeMusicProvider` -> `AudioDecoder`. Direct progressive streams work through `ProgressiveHttpMediaSource`; streams requiring unimplemented PoToken/BotGuard or SABR transport return explicit `SourceError` / `DecodeError::Unsupported` errors rather than faking playback.
