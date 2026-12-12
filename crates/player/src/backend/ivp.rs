//! [`VideoBackend`] on top of `iced_video_player` (GStreamer `playbin`).
//!
//! Every `iced_video_player` type stays inside this file.

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use iced::{ContentFit, Element, Length};
use iced_video_player::{Video, VideoPlayer};

use crate::{
    Capabilities, MediaSource, PlaybackState, PlayerError, PlayerEvent, SurfaceEvent,
    SurfaceEventKind, VideoBackend,
};

/// How long the position may stand still during playback before we call it
/// buffering. `iced_video_player` does not expose GStreamer's buffering
/// messages (its widget drains the bus), so a stall is inferred instead.
const STALL_THRESHOLD: Duration = Duration::from_millis(800);

/// A stalled stream this close to its duration counts as finished.
const END_TOLERANCE: Duration = Duration::from_millis(500);

type LoadResult = Result<Video, String>;

pub struct IcedVideoPlayerBackend {
    video: Option<Video>,
    /// What is loaded, kept so an adaptive stream can be reopened.
    source: Option<MediaSource>,
    /// Result of the `Video::new` call running on a worker thread.
    pending: Option<Receiver<LoadResult>>,
    state: PlaybackState,
    /// Whether playback should be running once/while a video is loaded.
    autoplay: bool,
    volume: f64,
    muted: bool,
    last_position: Duration,
    last_progress: Instant,
}

impl IcedVideoPlayerBackend {
    pub fn new() -> Self {
        Self {
            video: None,
            source: None,
            pending: None,
            state: PlaybackState::Idle,
            autoplay: true,
            volume: 1.0,
            muted: false,
            last_position: Duration::ZERO,
            last_progress: Instant::now(),
        }
    }

    fn is_adaptive(&self) -> bool {
        matches!(self.source, Some(MediaSource::Manifest { .. }))
    }

    fn set_state(&mut self, state: PlaybackState, events: &mut Vec<PlayerEvent>) {
        if self.state != state {
            self.state = state.clone();
            events.push(PlayerEvent::StateChanged(state));
        }
    }

    fn fail(&mut self, message: String, events: &mut Vec<PlayerEvent>) {
        log::error!("playback failed: {message}");
        // Dropping the video stops the pipeline, so no audio keeps playing.
        self.video = None;
        self.pending = None;
        events.push(PlayerEvent::Error(message.clone()));
        self.set_state(PlaybackState::Failed(message), events);
    }

    fn mark_progress(&mut self) {
        self.last_progress = Instant::now();
    }

    fn finish_loading(&mut self, result: LoadResult, events: &mut Vec<PlayerEvent>) {
        let mut video = match result {
            Ok(video) => video,
            Err(message) => return self.fail(message, events),
        };

        video.set_volume(self.volume);
        video.set_muted(self.muted);
        // `Video::new` leaves the pipeline playing.
        if !self.autoplay {
            video.set_paused(true);
        }

        let duration = non_zero(video.duration());
        self.video = Some(video);
        self.last_position = Duration::ZERO;
        self.mark_progress();

        events.push(PlayerEvent::Loaded { duration });
        let state = if self.autoplay {
            PlaybackState::Playing
        } else {
            PlaybackState::Paused
        };
        self.set_state(state, events);
    }
}

impl Default for IcedVideoPlayerBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl VideoBackend for IcedVideoPlayerBackend {
    fn name(&self) -> &'static str {
        "iced_video_player (GStreamer)"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            // playbin plays exactly one URI.
            split_streams: false,
            // hlsdemux/dashdemux from gst-plugins-bad; see `open_adaptive`.
            adaptive_manifests: true,
            // The pipeline adapts on its own and is pinned to one output size.
            manifest_variants: false,
            // Seeking a pipeline that is still prerolling can stall it.
            start_position: false,
            // Whatever playbin picks; usually software.
            hardware_decoding: false,
        }
    }

    fn load(&mut self, source: MediaSource) -> Result<(), PlayerError> {
        let (url, adaptive) = match &source {
            MediaSource::Muxed { url } => (url, false),
            MediaSource::Manifest { url, .. } => (url, true),
            MediaSource::Split { .. } => {
                return Err(PlayerError::Unsupported(
                    "separate audio and video streams (playbin takes a single URI)",
                ))
            }
        };
        let url = url::Url::parse(url).map_err(|e| PlayerError::InvalidSource(e.to_string()))?;

        // Stop the current stream before the new one makes any sound.
        self.video = None;
        self.source = Some(source);
        self.autoplay = true;
        self.state = PlaybackState::Loading;

        // `Video::new` blocks until the pipeline has prerolled (up to several
        // seconds on a network stream), so it must not run on the UI thread.
        // If another `load` supersedes this one the receiver is dropped and
        // the finished `Video` is torn down on the worker thread.
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        std::thread::Builder::new()
            .name("hh-player-load".into())
            .spawn(move || {
                let result = if adaptive {
                    open_adaptive(&url)
                } else {
                    Video::new(&url).map_err(|e| e.to_string())
                };
                let _ = tx.send(result);
            })
            .map_err(|e| PlayerError::Backend(e.to_string()))?;

        Ok(())
    }

    fn unload(&mut self) {
        self.video = None;
        self.source = None;
        self.pending = None;
        self.state = PlaybackState::Idle;
    }

    fn play(&mut self) {
        self.autoplay = true;

        if self.state == PlaybackState::Ended && self.is_adaptive() {
            // Restarting means seeking to zero, which adaptive streams
            // cannot do here (see `seek`); open the stream again instead.
            if let Some(source) = self.source.clone() {
                if let Err(e) = self.load(source) {
                    log::warn!("could not reopen stream: {e}");
                }
            }
            return;
        }

        let Some(video) = &mut self.video else { return };

        if self.state == PlaybackState::Ended {
            if let Err(e) = video.restart_stream() {
                log::warn!("could not restart stream: {e}");
                return;
            }
        } else {
            video.set_paused(false);
        }
        self.state = PlaybackState::Playing;
        self.mark_progress();
    }

    fn pause(&mut self) {
        self.autoplay = false;
        if let Some(video) = &mut self.video {
            if self.state != PlaybackState::Ended {
                video.set_paused(true);
                self.state = PlaybackState::Paused;
            }
        }
    }

    fn seek(&mut self, position: Duration) -> Result<(), PlayerError> {
        if self.is_adaptive() {
            // A flushing seek on the HLS pipeline crashes inside GStreamer
            // (reproducible segfault with adaptivedemux2 1.28 behind this
            // appsink). Refusing is the only safe answer for this backend.
            return Err(PlayerError::Unsupported(
                "seeking in adaptive (HLS/DASH) streams",
            ));
        }
        let video = self.video.as_mut().ok_or(PlayerError::NotLoaded)?;
        let backend = |e: iced_video_player::Error| PlayerError::Backend(e.to_string());

        if self.state == PlaybackState::Ended {
            // Clears the end-of-stream latch inside the widget and resumes.
            video.restart_stream().map_err(backend)?;
            self.state = PlaybackState::Playing;
            self.autoplay = true;
        }
        // Key-frame seeks: accurate ones are slow over HTTP.
        video.seek(position, false).map_err(backend)?;
        self.last_position = position;
        self.mark_progress();
        Ok(())
    }

    fn set_volume(&mut self, volume: f64) {
        self.volume = volume.clamp(0.0, 1.0);
        if let Some(video) = &mut self.video {
            video.set_volume(self.volume);
        }
    }

    fn volume(&self) -> f64 {
        self.volume
    }

    fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        if let Some(video) = &mut self.video {
            video.set_muted(muted);
        }
    }

    fn muted(&self) -> bool {
        self.muted
    }

    fn position(&self) -> Duration {
        match (&self.video, &self.state) {
            (Some(video), PlaybackState::Ended) => video.duration(),
            (Some(video), _) => video.position(),
            (None, _) => Duration::ZERO,
        }
    }

    fn duration(&self) -> Option<Duration> {
        self.video.as_ref().and_then(|v| non_zero(v.duration()))
    }

    fn state(&self) -> PlaybackState {
        self.state.clone()
    }

    fn video_size(&self) -> Option<(u32, u32)> {
        let (w, h) = self.video.as_ref()?.size();
        (w > 0 && h > 0).then_some((w as u32, h as u32))
    }

    fn view(&self) -> Element<'_, SurfaceEvent> {
        match &self.video {
            Some(video) => VideoPlayer::new(video)
                .width(Length::Fill)
                .height(Length::Fill)
                .content_fit(ContentFit::Contain)
                // `on_new_frame` is deliberately not wired up: it would push a
                // message through the application (and rebuild its whole
                // view) for every decoded frame. The widget redraws itself;
                // `tick` observes progress through the position instead.
                .on_end_of_stream(SurfaceEvent(SurfaceEventKind::EndOfStream))
                .on_error(|e| SurfaceEvent(SurfaceEventKind::Error(e.to_string())))
                .into(),
            None => iced::widget::space().into(),
        }
    }

    fn on_surface_event(&mut self, event: SurfaceEvent) -> Vec<PlayerEvent> {
        let mut events = Vec::new();
        match event.0 {
            SurfaceEventKind::NewFrame => {
                self.mark_progress();
                if self.state == PlaybackState::Buffering {
                    self.set_state(PlaybackState::Playing, &mut events);
                }
            }
            SurfaceEventKind::EndOfStream => {
                if self.video.is_some() && self.state != PlaybackState::Ended {
                    events.push(PlayerEvent::EndOfStream);
                    self.set_state(PlaybackState::Ended, &mut events);
                }
            }
            SurfaceEventKind::Error(message) => {
                if self.video.is_some() {
                    self.fail(message, &mut events);
                }
            }
        }
        events
    }

    fn tick(&mut self) -> Vec<PlayerEvent> {
        let mut events = Vec::new();

        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(result) => {
                    self.pending = None;
                    self.finish_loading(result, &mut events);
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.fail("the loader thread exited unexpectedly".into(), &mut events);
                }
            }
            return events;
        }

        if self.state.wants_playback() {
            if let Some(video) = &self.video {
                let position = video.position();
                if position != self.last_position {
                    self.last_position = position;
                    self.mark_progress();
                    self.set_state(PlaybackState::Playing, &mut events);
                } else if self.last_progress.elapsed() > STALL_THRESHOLD {
                    // The widget only reports end-of-stream while it is being
                    // redrawn, which a hidden or minimised window is not. A
                    // stall at the very end is therefore treated as the end.
                    let at_end =
                        non_zero(video.duration()).is_some_and(|d| position + END_TOLERANCE >= d);
                    if at_end {
                        events.push(PlayerEvent::EndOfStream);
                        self.set_state(PlaybackState::Ended, &mut events);
                    } else {
                        self.set_state(PlaybackState::Buffering, &mut events);
                    }
                }
            }
        }

        events
    }
}

/// Frame size every adaptive stream is scaled to before it reaches the widget.
const ADAPTIVE_OUTPUT: (u32, u32) = (1280, 720);

/// Opens an HLS/DASH manifest.
///
/// `Video::new` cannot be used here: the widget sizes its texture from the
/// first frame, and an adaptive stream changes resolution as soon as the
/// demuxer has measured the connection, which then renders as garbage. So
/// this builds the same `playbin` pipeline with one difference: the sink caps
/// pin width and height, making `videoscale` normalise every variant
/// (letterboxing when the aspect ratio differs).
fn open_adaptive(url: &url::Url) -> LoadResult {
    use gst::prelude::*;

    gst::init().map_err(|e| e.to_string())?;

    let (width, height) = ADAPTIVE_OUTPUT;
    let description = format!(
        "playbin uri=\"{url}\" video-sink=\"videoscale ! videoconvert ! appsink name=iced_video \
         drop=true caps=video/x-raw,format=NV12,width={width},height={height},pixel-aspect-ratio=1/1\""
    );
    let pipeline = gst::parse::launch(&description)
        .map_err(|e| e.to_string())?
        .downcast::<gst::Pipeline>()
        .map_err(|_| "playbin is not a pipeline".to_owned())?;

    // playbin wraps the sink description in a bin behind a ghost pad.
    let sink_bin = pipeline
        .property::<gst::Element>("video-sink")
        .pads()
        .first()
        .cloned()
        .and_then(|pad| pad.dynamic_cast::<gst::GhostPad>().ok())
        .and_then(|pad| pad.parent_element())
        .and_then(|element| element.downcast::<gst::Bin>().ok())
        .ok_or("could not locate the video sink bin")?;
    let app_sink = sink_bin
        .by_name("iced_video")
        .and_then(|element| element.downcast::<gst_app::AppSink>().ok())
        .ok_or("could not locate the video appsink")?;

    Video::from_gst_pipeline(pipeline, app_sink, None).map_err(|e| e.to_string())
}

fn non_zero(duration: Duration) -> Option<Duration> {
    (!duration.is_zero()).then_some(duration)
}
