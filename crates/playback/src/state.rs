use bitchord_audio_engine::SourceAudioFormat;
use bitchord_audio_engine::dsp::{DspConfig, DspTelemetry};
use bitchord_audio_output::{AudioOutputConfig, BitPerfectDiagnostics, OutputStatus};
use bitchord_streaming::{ResolvedStream, SourceTrack};

/// Explicit playback lifecycle state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PlaybackState {
    #[default]
    Idle,
    Loading,
    Ready,
    Playing,
    Paused,
    Buffering,
    Seeking,
    Ended,
    Error(String),
}

/// Thread-safe commands sent to `PlaybackController` without blocking the UI thread.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum PlaybackEngineCommand {
    LoadTrack {
        track: Box<SourceTrack>,
        stream: Box<ResolvedStream>,
    },
    Play,
    Pause,
    Stop,
    Seek(f64),
    Cancel,
    NextTrack,
    SetVolume(f32),
    SetMuted(bool),
    SetOutputConfig(AudioOutputConfig),
    SetDspConfig(DspConfig),
}

/// Immutable status snapshot exposed to UI / diagnostics.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaybackStatusSnapshot {
    pub state: PlaybackState,
    pub current_track: Option<SourceTrack>,
    pub source_format: Option<SourceAudioFormat>,
    pub position_secs: f64,
    pub duration_secs: Option<f64>,
    /// `true` when an `AudioOutputStream` is actively connected to an audio device.
    pub output_attached: bool,
    pub output_status: Option<OutputStatus>,
    pub diagnostics: Option<BitPerfectDiagnostics>,
    pub dsp_telemetry: DspTelemetry,
    pub decoded_frames_total: u64,
    pub ring_buffer_bytes: usize,
    pub pcm_scratch_bytes: usize,
}

impl Default for PlaybackStatusSnapshot {
    fn default() -> Self {
        Self {
            state: PlaybackState::Idle,
            current_track: None,
            source_format: None,
            position_secs: 0.0,
            duration_secs: None,
            output_attached: false,
            output_status: None,
            diagnostics: None,
            dsp_telemetry: DspTelemetry::default(),
            decoded_frames_total: 0,
            ring_buffer_bytes: 0,
            pcm_scratch_bytes: 0,
        }
    }
}
