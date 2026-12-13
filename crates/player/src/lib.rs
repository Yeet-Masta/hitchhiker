//! Backend-agnostic video playback for iced.
//!
//! The rest of the application talks to [`VideoBackend`] only. Which decoder
//! sits behind it is a build-time decision made in [`default_backend`]:
//!
//! | Backend                      | Module            | Status                         |
//! |------------------------------|-------------------|--------------------------------|
//! | [`IcedVideoPlayerBackend`]   | `backend::ivp`    | implemented (GStreamer)        |
//! | [`OxiVideoBackend`]          | `backend::oxi`    | implemented (oxivideo fork)    |
//! | [`NullBackend`]              | `backend::null`   | fallback when nothing is built |
//!
//! See `README.md` in this crate for the reasoning behind the trait's shape.
//!
//! # Driving a backend from an iced application
//!
//! ```ignore
//! // state
//! player: Box<dyn VideoBackend>,
//!
//! // view
//! self.player.view().map(Message::Surface)
//!
//! // update
//! Message::Surface(ev) => for e in self.player.on_surface_event(ev) { /* react */ }
//! Message::Tick        => for e in self.player.tick()               { /* react */ }
//!
//! // subscription
//! iced::time::every(hh_player::TICK_INTERVAL).map(|_| Message::Tick)
//! ```

// Proving the video surface's GPU pipeline `Send + Sync` for iced takes the
// trait solver past its default depth of 128 on current compilers, which
// warns that this will become an error.
#![recursion_limit = "256"]

use std::time::Duration;

pub mod backend;

#[cfg(feature = "gstreamer")]
pub use backend::ivp::IcedVideoPlayerBackend;
pub use backend::null::NullBackend;
#[cfg(feature = "oxivideo")]
pub use backend::oxi::OxiVideoBackend;

/// How often an application should call [`VideoBackend::tick`].
///
/// Backends must tolerate being ticked faster or slower than this; it is only
/// the cadence at which loading, buffering and position changes become visible.
pub const TICK_INTERVAL: Duration = Duration::from_millis(100);

/// How often to tick while nothing plays (paused, ended, failed). Each tick
/// redraws the window, so ticking at [`TICK_INTERVAL`] then keeps the
/// graphics card busy for a still picture.
pub const IDLE_TICK_INTERVAL: Duration = Duration::from_secs(1);

/// How often to tick while playing. The video redraws itself; a tick also
/// redraws the whole window, and at [`TICK_INTERVAL`] that added a sixth on
/// top of 60 fps video. This is how often browsers update a video's time.
pub const PLAYING_TICK_INTERVAL: Duration = Duration::from_millis(250);

/// What to play.
///
/// YouTube serves either a single muxed file (audio and video together, low
/// resolution), an adaptive manifest, or separate audio and video streams.
/// A backend advertises which of these it can handle through
/// [`VideoBackend::capabilities`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaSource {
    /// One progressive file carrying both audio and video.
    Muxed { url: String },
    /// An HLS or DASH manifest listing the same content at several
    /// resolutions.
    ///
    /// `max_height` asks for the tallest variant not above that many pixels.
    /// Backends without [`Capabilities::manifest_variants`] ignore it and
    /// adapt on their own, so the picture may change resolution mid-stream.
    Manifest {
        url: String,
        max_height: Option<u32>,
    },
    /// Separate elementary streams that the backend has to keep in sync.
    Split {
        video_url: String,
        audio_url: String,
    },
}

impl MediaSource {
    pub fn muxed(url: impl Into<String>) -> Self {
        Self::Muxed { url: url.into() }
    }

    pub fn manifest(url: impl Into<String>) -> Self {
        Self::Manifest {
            url: url.into(),
            max_height: None,
        }
    }
}

/// Static description of what a backend can do, so callers can pick a source
/// it will accept instead of finding out through a failed `load`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Capabilities {
    /// Accepts [`MediaSource::Split`].
    pub split_streams: bool,
    /// Accepts [`MediaSource::Manifest`].
    pub adaptive_manifests: bool,
    /// Honours `max_height` of a manifest, i.e. can be pinned to one of its
    /// resolutions. Implies `adaptive_manifests`.
    pub manifest_variants: bool,
    /// [`load_at`](VideoBackend::load_at) starts at the position it is
    /// given, without first showing the start of the media.
    pub start_position: bool,
    /// Decodes video on the graphics card, where codecs cost differently
    /// than in software (VP9 is cheaper than H.264 there).
    pub hardware_decoding: bool,
}

/// The single source of truth for "what is the player doing right now".
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PlaybackState {
    /// Nothing loaded.
    #[default]
    Idle,
    /// `load` was called; the first frame is not available yet.
    Loading,
    /// Playback was requested but the backend is waiting for data.
    Buffering,
    Playing,
    Paused,
    /// The stream finished. `play` restarts from the beginning.
    Ended,
    /// Loading or playback failed. A new `load` is required.
    Failed(String),
}

impl PlaybackState {
    /// True when the user's intent is "keep playing" (even if stalled).
    pub fn wants_playback(&self) -> bool {
        matches!(self, Self::Playing | Self::Buffering)
    }

    /// True while a spinner should be shown over the surface.
    pub fn is_waiting(&self) -> bool {
        matches!(self, Self::Loading | Self::Buffering)
    }
}

/// Discrete things that happened since the last call into the backend.
///
/// Continuous values (position, volume) are not events; read them from the
/// backend when rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayerEvent {
    /// The source is open and its duration (if any) is known.
    Loaded { duration: Option<Duration> },
    /// [`VideoBackend::state`] changed to this value.
    StateChanged(PlaybackState),
    /// Fired once when the stream reaches its end.
    EndOfStream,
    /// Fired once per failure; the state is `Failed` afterwards.
    Error(String),
}

/// Errors returned synchronously from control calls.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlayerError {
    #[error("nothing is loaded")]
    NotLoaded,
    #[error("invalid media URL: {0}")]
    InvalidSource(String),
    #[error("not supported by this backend: {0}")]
    Unsupported(&'static str),
    #[error("{0}")]
    Backend(String),
}

/// A message emitted by the widget returned from [`VideoBackend::view`].
///
/// It is deliberately opaque: the application's only job is to route it back
/// into [`VideoBackend::on_surface_event`] of the same backend. This is how a
/// backend's widget talks to its own state without the application (or this
/// trait) knowing any backend-specific type.
#[derive(Debug, Clone)]
pub struct SurfaceEvent(
    // Only backends whose widget reports back read this.
    #[allow(dead_code)] pub(crate) SurfaceEventKind,
);

// Not every backend emits every kind (the null backend emits none).
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub(crate) enum SurfaceEventKind {
    NewFrame,
    EndOfStream,
    Error(String),
}

/// A video player implementation.
///
/// Object safe: hold it as `Box<dyn VideoBackend>`. All methods are cheap and
/// non-blocking so they can be called from iced's `update`/`view`.
pub trait VideoBackend {
    /// Short identifier for logs and "about" screens.
    fn name(&self) -> &'static str;

    fn capabilities(&self) -> Capabilities;

    /// Starts opening `source`, replacing whatever was loaded.
    ///
    /// Returns immediately. The state becomes [`PlaybackState::Loading`]; a
    /// later [`tick`](Self::tick) reports [`PlayerEvent::Loaded`] or
    /// [`PlayerEvent::Error`]. Playback starts automatically unless
    /// [`pause`](Self::pause) is called in the meantime.
    ///
    /// An `Err` means the source was rejected up front and nothing changed.
    fn load(&mut self, source: MediaSource) -> Result<(), PlayerError>;

    /// Like [`load`](Self::load), starting at `start`. Backends without
    /// [`Capabilities::start_position`] ignore `start`: the caller seeks
    /// once playback runs.
    fn load_at(&mut self, source: MediaSource, start: Duration) -> Result<(), PlayerError> {
        let _ = start;
        self.load(source)
    }

    /// Stops playback and releases the source. State returns to `Idle`.
    fn unload(&mut self);

    /// Resumes playback, or restarts it if the stream has ended.
    fn play(&mut self);

    fn pause(&mut self);

    /// Jumps to `position`, clamped to the stream by the backend.
    fn seek(&mut self, position: Duration) -> Result<(), PlayerError>;

    /// Linear volume, `0.0..=1.0`. Remembered across `load` calls.
    fn set_volume(&mut self, volume: f64);
    fn volume(&self) -> f64;

    fn set_muted(&mut self, muted: bool);
    fn muted(&self) -> bool;

    /// Plays at `speed` times normal, at the same pitch. Backends that
    /// cannot change speed ignore this.
    fn set_speed(&mut self, _speed: f64) {}
    fn speed(&self) -> f64 {
        1.0
    }

    /// Current playback position. `Duration::ZERO` when nothing is loaded.
    fn position(&self) -> Duration;

    /// Total length, or `None` when unknown (not loaded, live stream).
    fn duration(&self) -> Option<Duration>;

    /// How far from the start the media is downloaded and in memory: the
    /// seek bar shows it, and seeks up to it need no new download. `None`
    /// when the backend cannot tell.
    fn buffered(&self) -> Option<Duration> {
        None
    }

    fn state(&self) -> PlaybackState;

    /// Native frame size in pixels once known; used for aspect-ratio layout.
    fn video_size(&self) -> Option<(u32, u32)>;

    /// The video surface, filling whatever space the caller gives it.
    ///
    /// Renders nothing (transparent) when no frame is available; the caller
    /// provides the black backdrop, controls and overlays.
    fn view(&self) -> iced::Element<'_, SurfaceEvent>;

    /// Feeds a message produced by [`view`](Self::view) back into the backend.
    fn on_surface_event(&mut self, event: SurfaceEvent) -> Vec<PlayerEvent>;

    /// Advances backend bookkeeping; call every [`TICK_INTERVAL`] while a
    /// player is on screen.
    fn tick(&mut self) -> Vec<PlayerEvent>;
}

/// Convenience controls derived from the primitive ones.
impl dyn VideoBackend {
    pub fn toggle_playback(&mut self) {
        match self.state() {
            PlaybackState::Playing | PlaybackState::Buffering | PlaybackState::Loading => {
                self.pause()
            }
            _ => self.play(),
        }
    }

    /// Position as a fraction of the duration, for progress bars.
    pub fn progress(&self) -> f32 {
        match self.duration() {
            Some(d) if !d.is_zero() => {
                (self.position().as_secs_f64() / d.as_secs_f64()).clamp(0.0, 1.0) as f32
            }
            _ => 0.0,
        }
    }
}

/// Environment variable that keeps the video in the window (`off`, `0`,
/// `no`) rather than on a layer of its own (see [`prefer_video_layer`]); on
/// Linux, where the layer is not on by default yet, `on` (`1`, `yes`) asks
/// for it.
pub const LAYER_ENV: &str = "HH_LAYER";

/// [`LAYER_ENV`]'s value, trimmed and lowercased.
fn layer_env() -> String {
    std::env::var(LAYER_ENV)
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

/// Whether [`LAYER_ENV`] turned the video layer off.
pub fn layer_disabled() -> bool {
    matches!(layer_env().as_str(), "off" | "0" | "no" | "false")
}

/// Whether [`LAYER_ENV`] asked for the video layer outright.
fn layer_requested() -> bool {
    matches!(layer_env().as_str(), "on" | "1" | "yes" | "true")
}

/// Asks for the video to be shown on a layer of its own, beneath the
/// window's UI, where the platform allows: Windows, and Wayland when
/// [`LAYER_ENV`] is `on` (not yet run on a real Wayland session), with the
/// `oxivideo` backend. Drawn in the window instead, every video frame redraws and
/// presents the whole window; on the layer it costs a copy, and the window
/// is drawn only when it changes.
///
/// Call it before the window opens and before any other thread runs: it
/// sets the environment variable our iced_wgpu reads to draw the window into
/// a DirectComposition visual (on Wayland: with premultiplied alpha). Anything that fails later falls back to
/// drawing the video in the window.
pub fn prefer_video_layer() {
    let wanted = if cfg!(windows) {
        !layer_disabled()
    } else {
        layer_requested()
    };
    if cfg!(all(any(windows, target_os = "linux"), feature = "oxivideo")) && wanted {
        // SAFETY: the caller runs this before other threads exist.
        unsafe { std::env::set_var("HH_COMPOSITION", "1") };
    }
}

/// Whether the window should be opened transparent (`window::Settings::
/// transparent`) for the video layer. On Wayland an opaque window marks its
/// whole surface opaque, and the compositor may then skip drawing the layer
/// beneath it. The window's own content stays opaque around the video.
pub fn transparent_window() -> bool {
    cfg!(all(target_os = "linux", feature = "oxivideo")) && layer_requested()
}

/// Environment variable naming the backend to use when several are built
/// in: `oxivideo` or `gstreamer`.
pub const BACKEND_ENV: &str = "HH_PLAYER";

/// The backend this build of the application plays video with.
///
/// This is the one place that knows which backends exist. With several built
/// in, `OxiVideoBackend` is preferred (it plays YouTube's separate HD audio
/// and video streams); [`BACKEND_ENV`] overrides that.
pub fn default_backend() -> Box<dyn VideoBackend> {
    let requested = std::env::var(BACKEND_ENV).unwrap_or_default();
    match requested.trim().to_ascii_lowercase().as_str() {
        #[cfg(feature = "gstreamer")]
        "gstreamer" | "gst" | "ivp" => return Box::new(IcedVideoPlayerBackend::new()),
        #[cfg(feature = "oxivideo")]
        "oxivideo" | "oxi" | "ffmpeg" => return Box::new(OxiVideoBackend::new()),
        "" => {}
        other => log::warn!("{BACKEND_ENV}={other} is not a backend in this build"),
    }

    #[cfg(feature = "oxivideo")]
    {
        Box::new(OxiVideoBackend::new())
    }
    #[cfg(all(feature = "gstreamer", not(feature = "oxivideo")))]
    {
        Box::new(IcedVideoPlayerBackend::new())
    }
    #[cfg(not(any(feature = "gstreamer", feature = "oxivideo")))]
    {
        Box::new(NullBackend::new())
    }
}
