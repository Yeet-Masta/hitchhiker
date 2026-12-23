//! `OxiVideoBackend`: playback built on our fork of
//! <https://github.com/AdrianEddy/oxivideo> (crate name `gpu-video`).
//!
//! oxivideo is a decoding library, not a player, so this module supplies
//! everything around it:
//!
//! | Concern           | Where                                                    |
//! |-------------------|----------------------------------------------------------|
//! | Network + demux   | FFmpeg, inside `gpu_video::Decoder` ([`worker`])          |
//! | Decode + convert  | one thread per input URL ([`worker`])                     |
//! | Audio output      | cpal ([`audio`])                                          |
//! | Clock / A-V sync  | the sound card's consumption drives it ([`shared`])       |
//! | Surface           | iced `shader` widget, YUV to RGB on the GPU ([`surface`]) |
//!
//! Unlike the GStreamer backend it opens audio and video as separate inputs
//! ([`MediaSource::Split`]), plays one chosen resolution of an HLS manifest
//! ([`MediaSource::Manifest`]), and can seek in both. Those are the two ways
//! YouTube serves everything above 360p.
//!
//! No `gpu_video`, FFmpeg, cpal or wgpu type leaves this module.

mod audio;
#[cfg(windows)]
mod layer;
#[cfg(target_os = "linux")]
mod layer_wayland;
mod shared;
mod stretch;
mod surface;
mod worker;
mod zerocopy;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::widget::{shader, Space};
use iced::Length;

use self::shared::Shared;
use self::worker::{Command, Input, Status};
use crate::{
    Capabilities, MediaSource, PlaybackState, PlayerError, PlayerEvent, SurfaceEvent, VideoBackend,
};

/// Variant played from a manifest when the caller names no resolution.
const DEFAULT_MANIFEST_HEIGHT: u32 = 1080;
/// How often playback statistics go to the debug log.
const REPORT_INTERVAL: Duration = Duration::from_secs(5);
/// A stall shorter than this is not worth a spinner.
const STALL_THRESHOLD: Duration = Duration::from_millis(400);
/// How long Buffering lasts before what it waits for goes in the log.
const STALL_LOG_AFTER: Duration = Duration::from_secs(5);
/// How often to try for a sound device after the one in use stopped.
const AUDIO_RETRY: Duration = Duration::from_secs(1);

static NEXT_SURFACE_ID: AtomicU64 = AtomicU64::new(1);

/// The speeds YouTube offers range over this.
const MIN_SPEED: f64 = 0.25;
const MAX_SPEED: f64 = 2.0;

pub struct OxiVideoBackend {
    session: Option<Session>,
    state: PlaybackState,
    volume: f64,
    muted: bool,
    speed: f64,
    /// Where a session that failed had got to. The application asks for the
    /// position after the failure, to open the next stream there; with the
    /// session gone it read 0:00 and the video started over.
    failed_at: Option<Duration>,
}

/// Everything belonging to one loaded source.
struct Session {
    shared: Arc<Shared>,
    commands: Vec<Sender<Command>>,
    /// One for each worker: makes a worker waiting on the network take a
    /// command at once.
    wakes: Vec<Arc<AtomicBool>>,
    status: Receiver<Status>,
    /// Keeps the sound card stream alive.
    audio: Option<audio::Output>,
    /// When a sound device was last tried for, after the one in use stopped.
    audio_retry: Instant,
    /// Workers that have not reported `Opened` yet.
    opening: usize,
    loaded: bool,
    want_play: bool,
    duration: Option<Duration>,
    size: Option<(u32, u32)>,
    stalled_since: Option<Instant>,
    /// Whether the current stall was written to the log.
    stall_logged: bool,
    /// When the source was loaded, for the log when its first picture is
    /// slow to come.
    loaded_at: Instant,
    last_report: Instant,
}

impl Drop for Session {
    fn drop(&mut self) {
        // Workers notice the flag (FFmpeg polls it during network I/O) and
        // exit on their own; joining here could block the UI on a slow read.
        self.shared.interrupt.store(true, Ordering::Relaxed);
        self.shared.wake_workers();
    }
}

impl OxiVideoBackend {
    pub fn new() -> Self {
        Self {
            session: None,
            state: PlaybackState::Idle,
            volume: 1.0,
            muted: false,
            speed: 1.0,
            failed_at: None,
        }
    }

    fn effective_volume(&self) -> f32 {
        if self.muted {
            0.0
        } else {
            self.volume as f32
        }
    }

    fn set_state(&mut self, state: PlaybackState, events: &mut Vec<PlayerEvent>) {
        if self.state != state {
            self.state = state.clone();
            events.push(PlayerEvent::StateChanged(state));
        }
    }

    fn fail(&mut self, message: String, events: &mut Vec<PlayerEvent>) {
        log::warn!("oxivideo backend: {message}");
        self.failed_at = self.session.as_ref().map(|_| self.position());
        self.session = None;
        events.push(PlayerEvent::Error(message.clone()));
        self.set_state(PlaybackState::Failed(message), events);
    }
}

impl Default for OxiVideoBackend {
    fn default() -> Self {
        Self::new()
    }
}

fn check_url(url: &str) -> Result<(), PlayerError> {
    if url.trim().is_empty() {
        return Err(PlayerError::InvalidSource("empty URL".to_owned()));
    }
    Ok(())
}

impl VideoBackend for OxiVideoBackend {
    fn name(&self) -> &'static str {
        "oxivideo (FFmpeg)"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            split_streams: true,
            // One variant is chosen when the manifest is opened and kept;
            // there is no switching with the available bandwidth.
            adaptive_manifests: true,
            manifest_variants: true,
            start_position: true,
            hardware_decoding: worker::hardware_decoding_wanted(),
        }
    }

    fn load(&mut self, source: MediaSource) -> Result<(), PlayerError> {
        self.load_at(source, Duration::ZERO)
    }

    fn load_at(&mut self, source: MediaSource, start: Duration) -> Result<(), PlayerError> {
        let (video_url, audio_url, max_height) = match &source {
            MediaSource::Muxed { url } => (url.clone(), None, None),
            MediaSource::Split {
                video_url,
                audio_url,
            } => (video_url.clone(), Some(audio_url.clone()), None),
            MediaSource::Manifest { url, max_height } => (
                url.clone(),
                None,
                Some(max_height.unwrap_or(DEFAULT_MANIFEST_HEIGHT)),
            ),
        };
        check_url(&video_url)?;
        if let Some(url) = &audio_url {
            check_url(url)?;
        }

        self.session = None;
        self.failed_at = None;

        // Without a sound card the video still plays, on a wall clock.
        let device = audio::Device::open_default()
            .inspect_err(|e| log::warn!("playing without sound: {e}"))
            .ok();
        let (sample_rate, channels) = device
            .as_ref()
            .map_or((48_000, 2), |d| (d.sample_rate(), d.channels()));
        let shared = Arc::new(Shared::new(
            NEXT_SURFACE_ID.fetch_add(1, Ordering::Relaxed),
            sample_rate,
            channels,
            self.effective_volume(),
        ));
        shared.clock().set_rate(self.speed);
        let audio = device.and_then(|device| {
            device
                .start(shared.clone())
                .inspect_err(|e| log::warn!("playing without sound: {e}"))
                .ok()
        });
        let with_audio = audio.is_some();
        // Assume every requested kind exists until a worker says otherwise,
        // so that sound does not start before the picture's input is open.
        shared.has_video.store(true, Ordering::Relaxed);
        shared.has_audio.store(with_audio, Ordering::Relaxed);

        let mut inputs = vec![Input {
            url: video_url,
            video: true,
            audio: with_audio && audio_url.is_none(),
            max_height,
            wake: Arc::default(),
        }];
        if let Some(url) = audio_url.filter(|_| with_audio) {
            inputs.push(Input {
                url,
                video: false,
                audio: true,
                max_height: None,
                wake: Arc::default(),
            });
        }

        let (status_tx, status) = mpsc::channel();
        let opening = inputs.len();
        let wakes = inputs.iter().map(|input| input.wake.clone()).collect();
        // A start position is the workers' first command, taken before they
        // decode anything: the first picture is from there, not the start.
        let start_us = start.as_micros() as i64;
        let first_seek = (start_us > 0).then(|| (start_us, shared.begin_seek(start_us)));
        let commands = inputs
            .into_iter()
            .map(|input| {
                let (tx, rx) = mpsc::channel();
                if let Some((position_us, serial)) = first_seek {
                    let _ = tx.send(Command::Seek {
                        position_us,
                        serial,
                    });
                }
                worker::spawn(input, shared.clone(), rx, status_tx.clone());
                tx
            })
            .collect();

        self.session = Some(Session {
            shared,
            commands,
            wakes,
            status,
            audio,
            audio_retry: Instant::now(),
            opening,
            loaded: false,
            want_play: true,
            duration: None,
            size: None,
            stalled_since: None,
            stall_logged: false,
            loaded_at: Instant::now(),
            last_report: Instant::now(),
        });
        self.state = PlaybackState::Loading;
        Ok(())
    }

    fn unload(&mut self) {
        self.session = None;
        self.failed_at = None;
        self.state = PlaybackState::Idle;
    }

    fn play(&mut self) {
        if self.state == PlaybackState::Ended {
            // Restart from the beginning; `seek` leaves the state at Paused.
            if self.seek(Duration::ZERO).is_err() {
                return;
            }
        }
        let Some(session) = &mut self.session else {
            return;
        };
        session.want_play = true;
        session.stalled_since = None;
        session.shared.paused.store(false, Ordering::Relaxed);
        if session.loaded {
            session.shared.free_run();
            self.state = PlaybackState::Playing;
        }
    }

    fn pause(&mut self) {
        let Some(session) = &mut self.session else {
            return;
        };
        session.want_play = false;
        session.shared.paused.store(true, Ordering::Relaxed);
        session.shared.clock().freeze();
        if session.loaded && self.state != PlaybackState::Ended {
            self.state = PlaybackState::Paused;
        }
    }

    fn seek(&mut self, position: Duration) -> Result<(), PlayerError> {
        // Also while the first picture is still coming: the workers take
        // seeks at any time, and a start that stalled could not be left any
        // other way than by opening the video again.
        let Some(session) = self.session.as_mut() else {
            return Err(PlayerError::NotLoaded);
        };
        let position = session.duration.map_or(position, |d| position.min(d));
        let position_us = position.as_micros() as i64;

        log::info!("seek to {:.1} s", position_us as f64 / 1e6);
        let serial = session.shared.begin_seek(position_us);
        for commands in &session.commands {
            // A worker that is gone has already reported why.
            let _ = commands.send(Command::Seek {
                position_us,
                serial,
            });
        }
        for wake in &session.wakes {
            wake.store(true, Ordering::Release);
        }
        session.shared.wake_workers();
        session.stalled_since = None;

        if self.state == PlaybackState::Ended {
            // Scrubbing back from the end shows the new position and waits.
            session.want_play = false;
            self.state = PlaybackState::Paused;
        }
        Ok(())
    }

    fn set_volume(&mut self, volume: f64) {
        self.volume = volume.clamp(0.0, 1.0);
        if let Some(session) = &self.session {
            session.shared.set_volume(self.effective_volume());
        }
    }

    fn volume(&self) -> f64 {
        self.volume
    }

    fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        if let Some(session) = &self.session {
            session.shared.set_volume(self.effective_volume());
        }
    }

    fn muted(&self) -> bool {
        self.muted
    }

    fn set_speed(&mut self, speed: f64) {
        self.speed = speed.clamp(MIN_SPEED, MAX_SPEED);
        if let Some(session) = &self.session {
            session.shared.clock().set_rate(self.speed);
        }
    }

    fn speed(&self) -> f64 {
        self.speed
    }

    fn position(&self) -> Duration {
        let Some(session) = &self.session else {
            return self.failed_at.unwrap_or(Duration::ZERO);
        };
        if self.state == PlaybackState::Ended {
            if let Some(duration) = session.duration {
                return duration;
            }
        }
        let position = Duration::from_micros(session.shared.clock().position_us().max(0) as u64);
        session.duration.map_or(position, |d| position.min(d))
    }

    fn duration(&self) -> Option<Duration> {
        self.session.as_ref().and_then(|s| s.duration)
    }

    fn buffered(&self) -> Option<Duration> {
        let session = self.session.as_ref().filter(|s| s.loaded)?;
        let until = session.shared.buffered_us();
        let until = if until == i64::MAX {
            session.duration?
        } else {
            Duration::from_micros(until.max(0) as u64)
        };
        Some(session.duration.map_or(until, |d| until.min(d)))
    }

    fn state(&self) -> PlaybackState {
        self.state.clone()
    }

    fn video_size(&self) -> Option<(u32, u32)> {
        self.session.as_ref().and_then(|s| s.size)
    }

    fn view(&self) -> iced::Element<'_, SurfaceEvent> {
        match &self.session {
            Some(session) => shader(surface::Surface {
                shared: session.shared.clone(),
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
            None => Space::new().width(Length::Fill).height(Length::Fill).into(),
        }
    }

    fn on_surface_event(&mut self, _event: SurfaceEvent) -> Vec<PlayerEvent> {
        // The surface redraws itself; everything observable happens in `tick`.
        Vec::new()
    }

    fn tick(&mut self) -> Vec<PlayerEvent> {
        let mut events = Vec::new();
        let Some(session) = &mut self.session else {
            return events;
        };

        let mut failure = None;
        while let Ok(status) = session.status.try_recv() {
            match status {
                Status::Opened { duration_us, size } => {
                    session.opening = session.opening.saturating_sub(1);
                    let duration = duration_us
                        .filter(|us| *us > 0)
                        .map(|us| Duration::from_micros(us as u64));
                    // Audio and video tracks differ slightly; show the longer.
                    session.duration = session.duration.max(duration);
                    session.size = session.size.or(size);
                }
                Status::Failed(message) => failure = Some(message),
            }
        }
        if let Some(message) = failure {
            self.fail(message, &mut events);
            return events;
        }

        if !session.loaded {
            if session.loaded_at.elapsed() >= STALL_LOG_AFTER
                && !std::mem::replace(&mut session.stall_logged, true)
            {
                log::warn!(
                    "no picture {:.1?} after loading ({} inputs still opening): {}",
                    session.loaded_at.elapsed(),
                    session.opening,
                    session.shared.describe_wait()
                );
            }
            if session.opening == 0 && session.shared.video_ready() {
                session.loaded = true;
                session.stall_logged = false;
                events.push(PlayerEvent::Loaded {
                    duration: session.duration,
                });
                let state = if session.want_play {
                    PlaybackState::Playing
                } else {
                    PlaybackState::Paused
                };
                self.set_state(state, &mut events);
            }
            return events;
        }

        if matches!(
            self.state,
            PlaybackState::Playing | PlaybackState::Buffering
        ) {
            if session.shared.audio_lost.load(Ordering::Acquire)
                && session.shared.has_audio.load(Ordering::Relaxed)
                && session.audio_retry.elapsed() >= AUDIO_RETRY
            {
                session.audio_retry = Instant::now();
                reopen_audio(session);
            }
            // The surface advances the frame queue when it is drawn. Scrolled
            // out of view it is not drawn, and a full queue would stall the
            // decoder and, with it, the sound: advance it from here as well.
            let _ = session.shared.present();
            if session.last_report.elapsed() >= REPORT_INTERVAL {
                session.last_report = Instant::now();
                log::debug!(
                    "at {:.1?}: {} frames shown, {} dropped as late",
                    Duration::from_micros(session.shared.clock().position_us().max(0) as u64),
                    session.shared.frames_shown.load(Ordering::Relaxed),
                    session.shared.frames_skipped.load(Ordering::Relaxed),
                );
            }
            if session.shared.finished() {
                session.shared.paused.store(true, Ordering::Relaxed);
                session.shared.clock().freeze();
                session.want_play = false;
                events.push(PlayerEvent::EndOfStream);
                self.set_state(PlaybackState::Ended, &mut events);
                return events;
            }

            let state = if session.shared.clock().is_running() {
                session.stalled_since = None;
                session.stall_logged = false;
                PlaybackState::Playing
            } else {
                let since = *session.stalled_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= STALL_LOG_AFTER && !std::mem::replace(&mut session.stall_logged, true) {
                    log::warn!("buffering for {:.1?}: {}", since.elapsed(), session.shared.describe_wait());
                }
                if since.elapsed() >= STALL_THRESHOLD {
                    PlaybackState::Buffering
                } else {
                    self.state.clone()
                }
            };
            self.set_state(state, &mut events);
        }
        events
    }
}

/// Opens the default sound device again after the one in use stopped. The
/// workers convert sound to the format the session started with, so a
/// device that wants another one waits for the next video.
fn reopen_audio(session: &mut Session) {
    // The stopped stream is dropped first: some hosts hold the device until
    // its stream is closed.
    session.audio = None;
    let shared = &session.shared;
    let device = match audio::Device::open_default() {
        Ok(device) => device,
        Err(e) => {
            log::debug!("no sound device yet: {e}");
            return;
        }
    };
    if device.sample_rate() != shared.sample_rate || device.channels() != shared.channels {
        log::debug!(
            "the sound device wants {} Hz, {} channels; this video plays on without sound",
            device.sample_rate(),
            device.channels()
        );
        return;
    }
    shared.audio_found();
    match device.start(shared.clone()) {
        Ok(output) => {
            log::info!("sound is back on the default output device");
            session.audio = Some(output);
        }
        Err(e) => {
            log::debug!("the sound device did not start: {e}");
            shared.lose_audio();
        }
    }
}
