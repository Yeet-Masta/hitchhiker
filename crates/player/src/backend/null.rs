//! A backend that plays nothing.
//!
//! Used when the crate is built without any real backend (for example on a
//! machine without GStreamer) so the rest of the application still compiles
//! and runs, and useful as a test double.

use std::time::Duration;

use crate::{
    Capabilities, MediaSource, PlaybackState, PlayerError, PlayerEvent, SurfaceEvent, VideoBackend,
};

#[derive(Debug, Default)]
pub struct NullBackend {
    state: PlaybackState,
    pending_error: bool,
    volume: f64,
    muted: bool,
}

impl NullBackend {
    pub fn new() -> Self {
        Self {
            volume: 1.0,
            ..Self::default()
        }
    }
}

const MESSAGE: &str = "this build has no video backend (rebuild with the `gstreamer` feature)";

impl VideoBackend for NullBackend {
    fn name(&self) -> &'static str {
        "null"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn load(&mut self, _source: MediaSource) -> Result<(), PlayerError> {
        // Fail asynchronously, like a real backend would, so callers exercise
        // the same code path.
        self.state = PlaybackState::Loading;
        self.pending_error = true;
        Ok(())
    }

    fn unload(&mut self) {
        self.state = PlaybackState::Idle;
        self.pending_error = false;
    }

    fn play(&mut self) {}
    fn pause(&mut self) {}

    fn seek(&mut self, _position: Duration) -> Result<(), PlayerError> {
        Err(PlayerError::NotLoaded)
    }

    fn set_volume(&mut self, volume: f64) {
        self.volume = volume.clamp(0.0, 1.0);
    }

    fn volume(&self) -> f64 {
        self.volume
    }

    fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
    }

    fn muted(&self) -> bool {
        self.muted
    }

    fn position(&self) -> Duration {
        Duration::ZERO
    }

    fn duration(&self) -> Option<Duration> {
        None
    }

    fn state(&self) -> PlaybackState {
        self.state.clone()
    }

    fn video_size(&self) -> Option<(u32, u32)> {
        None
    }

    fn view(&self) -> iced::Element<'_, SurfaceEvent> {
        iced::widget::space().into()
    }

    fn on_surface_event(&mut self, _event: SurfaceEvent) -> Vec<PlayerEvent> {
        Vec::new()
    }

    fn tick(&mut self) -> Vec<PlayerEvent> {
        if !std::mem::take(&mut self.pending_error) {
            return Vec::new();
        }
        self.state = PlaybackState::Failed(MESSAGE.to_owned());
        vec![
            PlayerEvent::Error(MESSAGE.to_owned()),
            PlayerEvent::StateChanged(self.state.clone()),
        ]
    }
}
