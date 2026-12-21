use std::sync::Arc;

use bitchord_playback::{PlaybackController, PlaybackEngineCommand};
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
};

/// Bridges OS media controls (Windows SMTC / Linux MPRIS) to `PlaybackController`.
pub struct MediaControlsBridge {
    controls: MediaControls,
}

impl MediaControlsBridge {
    pub fn attach(
        hwnd: Option<*mut std::ffi::c_void>,
        playback_ctrl: Arc<PlaybackController>,
    ) -> Result<Self, String> {
        #[cfg(target_os = "windows")]
        if hwnd.is_none() {
            return Err("Windows media controls require an HWND".to_string());
        }
        let config = PlatformConfig {
            dbus_name: "bitchord",
            display_name: "BitChord",
            hwnd,
        };
        let mut controls =
            MediaControls::new(config).map_err(|e| format!("MediaControls init failed: {e:?}"))?;
        controls
            .attach(move |event: MediaControlEvent| match event {
                MediaControlEvent::Play => {
                    playback_ctrl.send(PlaybackEngineCommand::Play);
                }
                MediaControlEvent::Pause => {
                    playback_ctrl.send(PlaybackEngineCommand::Pause);
                }
                MediaControlEvent::Stop => {
                    playback_ctrl.send(PlaybackEngineCommand::Stop);
                }
                MediaControlEvent::Next => {
                    playback_ctrl.send(PlaybackEngineCommand::NextTrack);
                }
                MediaControlEvent::SetPosition(pos) => {
                    playback_ctrl.send(PlaybackEngineCommand::Seek(pos.0.as_secs_f64()));
                }
                _ => {}
            })
            .map_err(|e| format!("MediaControls attach failed: {e:?}"))?;
        Ok(Self { controls })
    }

    pub fn update_metadata(
        &mut self,
        title: &str,
        artist: &str,
        album: &str,
        duration_secs: Option<f64>,
    ) {
        let _ = self.controls.set_metadata(MediaMetadata {
            title: Some(title),
            artist: Some(artist),
            album: Some(album),
            duration: duration_secs.map(std::time::Duration::from_secs_f64),
            ..Default::default()
        });
    }

    pub fn update_playback(&mut self, is_playing: bool, position_secs: f64) {
        let progress = Some(MediaPosition(std::time::Duration::from_secs_f64(
            position_secs.max(0.0),
        )));
        let pb = if is_playing {
            MediaPlayback::Playing { progress }
        } else {
            MediaPlayback::Paused { progress }
        };
        let _ = self.controls.set_playback(pb);
    }
}
