//! State shared between the decode workers, the audio callback, the video
//! surface and the backend itself.
//!
//! Everything here is plain data behind short-lived locks. A *serial* number
//! identifies the current seek generation: every seek bumps it, and frames or
//! audio stamped with an older serial are thrown away wherever they surface.

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Decoded frames kept ahead of the clock, by memory rather than by count so
/// that 4K does not use sixteen times what 360p does.
const VIDEO_BUDGET_BYTES: usize = 256 * 1024 * 1024;
const VIDEO_MIN_FRAMES: usize = 4;
const VIDEO_MAX_FRAMES: usize = 32;
/// Decoded audio kept ahead of the sound card.
const AUDIO_BUFFER: Duration = Duration::from_millis(1500);

/// Rows of the YUV to RGB conversion, `rgb[i] = dot(row[i].xyz, yuv) + row[i].w`.
pub(super) type ColorMatrix = [[f32; 4]; 3];

/// One YUV 4:2:0 picture, 8 bits per sample.
///
/// Software decoders produce three planes (Y, U, V). Hardware decoders
/// produce two (Y, then U and V interleaved); `interleaved` is set for those
/// and the third plane is a one-pixel placeholder.
pub(super) struct VideoFrame {
    pub serial: u64,
    /// Unique per frame; the surface uses it to skip redundant uploads.
    pub id: u64,
    pub pts_us: i64,
    pub width: u32,
    pub height: u32,
    /// Planes as `(bytes, width, height, bytes per row)`, sizes in pixels.
    /// Rows keep the decoder's padding: the bytes are often the decoder's
    /// own frame, uploaded from where it is.
    pub planes: [(gpu_video::PlaneData, u32, u32, u32); 3],
    pub interleaved: bool,
    /// Samples are 16 bits (P010, in shared textures only), viewed as byte
    /// pairs: luma as two channels, chroma as four (see `zerocopy`).
    pub wide: bool,
    /// Set when the picture is not in `planes` but already in GPU textures
    /// (see `zerocopy`); `planes` is then empty.
    pub gpu: Option<super::zerocopy::Slot>,
    pub matrix: ColorMatrix,
}

impl VideoFrame {
    fn bytes(&self) -> usize {
        self.planes.iter().map(|(data, ..)| data.len()).sum()
    }
}

impl fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VideoFrame")
            .field("id", &self.id)
            .field("pts_us", &self.pts_us)
            .field("size", &(self.width, self.height))
            .finish_non_exhaustive()
    }
}

/// Where the video widget was last drawn (see `Shared::placement`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Placement {
    /// x, y, width, height in physical pixels, from the window's top left.
    pub rect: [f32; 4],
    /// Physical pixels per logical one.
    pub scale: f32,
    pub at: Instant,
}

/// Interleaved `f32` samples in the output device's layout.
pub(super) struct AudioChunk {
    pub serial: u64,
    /// Timestamp of the first sample in `samples`.
    pub pts_us: i64,
    pub samples: Vec<f32>,
    /// Samples already handed to the device.
    pub consumed: usize,
}

#[derive(Default)]
pub(super) struct VideoQueue {
    frames: VecDeque<Arc<VideoFrame>>,
    bytes: usize,
    /// The frame on screen. Kept across seeks so the picture does not flash
    /// black while the new position is decoded.
    current: Option<Arc<VideoFrame>>,
}

impl VideoQueue {
    fn pop(&mut self) -> Option<Arc<VideoFrame>> {
        let frame = self.frames.pop_front()?;
        self.bytes -= frame.bytes();
        Some(frame)
    }

    fn has_room_for(&self, frame: &VideoFrame) -> bool {
        self.frames.len() < VIDEO_MIN_FRAMES
            || (self.frames.len() < VIDEO_MAX_FRAMES
                && self.bytes + frame.bytes() <= VIDEO_BUDGET_BYTES)
    }
}

#[derive(Default)]
pub(super) struct AudioQueue {
    chunks: VecDeque<AudioChunk>,
    /// Unconsumed samples across all chunks.
    samples: usize,
}

/// The playback position: a base timestamp plus, while running, the time
/// since it was last anchored.
pub(super) struct Clock {
    base_us: i64,
    anchor: Option<Instant>,
    /// Media time per wall-clock time: the playback speed.
    rate: f64,
}

impl Clock {
    pub fn position_us(&self) -> i64 {
        self.base_us
            + self.anchor.map_or(0, |anchor| {
                (anchor.elapsed().as_micros() as f64 * self.rate) as i64
            })
    }

    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// Changes speed from here on, without a jump.
    pub fn set_rate(&mut self, rate: f64) {
        self.base_us = self.position_us();
        if self.anchor.is_some() {
            self.anchor = Some(Instant::now());
        }
        self.rate = rate;
    }

    pub fn is_running(&self) -> bool {
        self.anchor.is_some()
    }

    pub fn freeze(&mut self) {
        self.base_us = self.position_us();
        self.anchor = None;
    }

    pub fn run(&mut self) {
        if self.anchor.is_none() {
            self.anchor = Some(Instant::now());
        }
    }

    /// Jumps to `position_us` and stops there.
    pub fn set(&mut self, position_us: i64) {
        self.base_us = position_us;
        self.anchor = None;
    }

    fn anchor_at(&mut self, position_us: i64) {
        self.base_us = position_us;
        self.anchor = Some(Instant::now());
    }
}

/// What a push into a full queue ended with.
pub(super) enum Push {
    Queued,
    /// The wait was abandoned (`should_abort` returned true); the item was
    /// dropped.
    Aborted,
}

pub(super) struct Shared {
    /// Identifies the surface's GPU resources.
    pub id: u64,
    /// Aborts blocking network I/O in the decoders and ends the workers.
    pub interrupt: Arc<AtomicBool>,
    pub serial: AtomicU64,
    pub paused: AtomicBool,
    volume: AtomicU32,

    /// Output device format; audio is converted to this by the workers.
    pub sample_rate: u32,
    pub channels: u16,

    pub has_video: AtomicBool,
    pub has_audio: AtomicBool,
    /// Serial each worker kind has caught up to, and whether it hit the end.
    pub video_serial: AtomicU64,
    pub audio_serial: AtomicU64,
    pub video_eof: AtomicBool,
    pub audio_eof: AtomicBool,
    /// Set when the sound device stopped (unplugged, switched off, the
    /// stream invalidated). Nothing then moves the clock from the device's
    /// side, so it runs on wall time and sound already played is dropped,
    /// until the backend has opened a device again.
    pub audio_lost: AtomicBool,
    /// What the video worker (0) and the audio worker (1) are doing, one of
    /// the `PHASE_` values: for the log when playback waits too long.
    pub phases: [AtomicU8; 2],
    /// How far each kind's input is in memory, in microseconds (`i64::MAX`:
    /// to the end). Written by the decoders' read-ahead threads; a kind
    /// with no input of its own stays at `i64::MAX`.
    pub video_buffered_us: Arc<AtomicI64>,
    pub audio_buffered_us: Arc<AtomicI64>,

    /// Where the renderer and the decode thread arrange zero-copy display.
    gpu: Mutex<super::zerocopy::Link>,
    /// Set while the video is on a layer of its own (`layer.rs`): the
    /// window then neither draws the picture nor redraws for each frame.
    pub layer_active: AtomicBool,
    /// Set by the layer when it gave up; frames then go back to the window.
    pub layer_failed: AtomicBool,
    /// Size of the frames on the layer, for the hole the window leaves.
    pub layer_size: Mutex<(u32, u32)>,
    /// Where the video widget is in the window, in physical pixels (x, y,
    /// width, height), and when it was last drawn there; the layer follows
    /// it, and leaves the screen when the widget is no longer drawn.
    pub placement: Mutex<Option<Placement>>,
    /// Frames that reached the screen, and frames dropped for being late.
    pub frames_shown: AtomicU64,
    pub frames_skipped: AtomicU64,

    video: Mutex<VideoQueue>,
    video_space: Condvar,
    audio: Mutex<AudioQueue>,
    audio_space: Condvar,
    clock: Mutex<Clock>,
    /// The time-stretcher for speeds other than 1, and the seek generation
    /// its buffered sound belongs to.
    stretch: Mutex<Option<(u64, super::stretch::Stretch)>>,
    /// When the current seek began, until its frame reached the screen:
    /// logged for timing seeks.
    seek_timing: Mutex<Option<SeekTiming>>,
}

struct SeekTiming {
    serial: u64,
    target_us: i64,
    started: Instant,
}

pub(super) const PHASE_OPENING: u8 = 0;
pub(super) const PHASE_READING: u8 = 1;
pub(super) const PHASE_SEEKING: u8 = 2;
pub(super) const PHASE_QUEUE_FULL: u8 = 3;
pub(super) const PHASE_WAITING_FOR_SLOT: u8 = 4;
pub(super) const PHASE_AT_END: u8 = 5;

fn phase_name(phase: u8) -> &'static str {
    match phase {
        PHASE_OPENING => "opening",
        PHASE_READING => "reading or decoding",
        PHASE_SEEKING => "seeking",
        PHASE_QUEUE_FULL => "waiting for queue space",
        PHASE_WAITING_FOR_SLOT => "waiting for a GPU frame slot",
        PHASE_AT_END => "at the end",
        _ => "?",
    }
}

/// A poisoned lock only means another thread panicked mid-update; the data
/// is still the best we have, and playback state must stay reachable.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    pub fn new(id: u64, sample_rate: u32, channels: u16, volume: f32) -> Self {
        Self {
            id,
            interrupt: Arc::new(AtomicBool::new(false)),
            serial: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            volume: AtomicU32::new(volume.to_bits()),
            sample_rate,
            channels,
            has_video: AtomicBool::new(false),
            has_audio: AtomicBool::new(false),
            video_serial: AtomicU64::new(0),
            audio_serial: AtomicU64::new(0),
            video_eof: AtomicBool::new(false),
            audio_eof: AtomicBool::new(false),
            audio_lost: AtomicBool::new(false),
            phases: [AtomicU8::new(PHASE_OPENING), AtomicU8::new(PHASE_OPENING)],
            video_buffered_us: Arc::new(AtomicI64::new(i64::MAX)),
            audio_buffered_us: Arc::new(AtomicI64::new(i64::MAX)),
            gpu: Mutex::default(),
            layer_active: AtomicBool::new(false),
            layer_failed: AtomicBool::new(false),
            layer_size: Mutex::new((0, 0)),
            placement: Mutex::new(None),
            frames_shown: AtomicU64::new(0),
            frames_skipped: AtomicU64::new(0),
            video: Mutex::default(),
            video_space: Condvar::new(),
            audio: Mutex::default(),
            audio_space: Condvar::new(),
            clock: Mutex::new(Clock {
                base_us: 0,
                anchor: None,
                rate: 1.0,
            }),
            stretch: Mutex::new(None),
            seek_timing: Mutex::new(None),
        }
    }

    pub fn serial(&self) -> u64 {
        self.serial.load(Ordering::Acquire)
    }

    /// Up to where both video and audio are in memory, in microseconds.
    pub fn buffered_us(&self) -> i64 {
        self.video_buffered_us
            .load(Ordering::Relaxed)
            .min(self.audio_buffered_us.load(Ordering::Relaxed))
    }

    pub fn interrupted(&self) -> bool {
        self.interrupt.load(Ordering::Relaxed)
    }

    pub fn set_volume(&self, volume: f32) {
        self.volume.store(volume.to_bits(), Ordering::Relaxed);
    }

    pub fn gpu(&self) -> MutexGuard<'_, super::zerocopy::Link> {
        lock(&self.gpu)
    }

    pub fn clock(&self) -> MutexGuard<'_, Clock> {
        lock(&self.clock)
    }

    /// Ends every wait in the workers; call after setting `interrupt` or
    /// sending a command.
    pub fn wake_workers(&self) {
        self.video_space.notify_all();
        self.audio_space.notify_all();
    }

    /// True once the video worker has a picture for the current position, or
    /// has nothing more to give. Audio waits for this so that sound and the
    /// first picture start together.
    pub fn video_ready(&self) -> bool {
        if !self.has_video.load(Ordering::Relaxed) {
            return true;
        }
        let serial = self.serial();
        if self.video_serial.load(Ordering::Acquire) != serial {
            return false;
        }
        if self.video_eof.load(Ordering::Acquire) {
            return true;
        }
        let queue = lock(&self.video);
        let counts = |f: &Arc<VideoFrame>| f.serial == serial;
        queue.frames.iter().any(counts) || queue.current.as_ref().is_some_and(counts)
    }

    /// What playback is waiting for, for the log when it has been on
    /// Buffering for a while.
    pub fn describe_wait(&self) -> String {
        let serial = self.serial();
        let (frames, current, newest) = {
            let queue = lock(&self.video);
            let ours = queue.frames.iter().filter(|f| f.serial == serial).count();
            let newest = queue.frames.back().map(|f| (f.serial, f.pts_us));
            (format!("{ours} of {}", queue.frames.len()), queue.current.as_ref().map(|f| (f.serial, f.pts_us)), newest)
        };
        let (chunks, first_audio) = {
            let queue = lock(&self.audio);
            let first = queue.chunks.front().map(|c| (c.serial, c.pts_us));
            (queue.chunks.len(), first)
        };
        let clock = self.clock();
        format!(
            "seek serial {serial}; workers {} / {}; video worker at serial {} (eof {}), {frames} frames queued for this serial, \
             newest {newest:?}, on screen {current:?}; audio worker at serial {} (eof {}), {chunks} chunks, first {first_audio:?}; \
             clock at {:.2} s, running {}; video ready {}; has audio {}, sound device lost {}; paused {}; \
             in memory to video {:.2} s, audio {:.2} s",
            phase_name(self.phases[0].load(Ordering::Relaxed)),
            phase_name(self.phases[1].load(Ordering::Relaxed)),
            self.video_serial.load(Ordering::Acquire),
            self.video_eof.load(Ordering::Acquire),
            self.audio_serial.load(Ordering::Acquire),
            self.audio_eof.load(Ordering::Acquire),
            clock.position_us() as f64 / 1e6,
            clock.is_running(),
            { drop(clock); self.video_ready() },
            self.has_audio.load(Ordering::Relaxed),
            self.audio_lost.load(Ordering::Relaxed),
            self.paused.load(Ordering::Relaxed),
            self.video_buffered_us.load(Ordering::Relaxed) as f64 / 1e6,
            self.audio_buffered_us.load(Ordering::Relaxed) as f64 / 1e6,
        )
    }

    /// True when every stream was decoded to its end and played out.
    pub fn finished(&self) -> bool {
        if self.audio_lost.load(Ordering::Acquire) {
            self.discard_played_audio();
        }
        let serial = self.serial();
        let done = |has: &AtomicBool, at: &AtomicU64, eof: &AtomicBool| {
            !has.load(Ordering::Relaxed)
                || (at.load(Ordering::Acquire) == serial && eof.load(Ordering::Acquire))
        };
        done(&self.has_video, &self.video_serial, &self.video_eof)
            && done(&self.has_audio, &self.audio_serial, &self.audio_eof)
            && lock(&self.video).frames.is_empty()
            && lock(&self.audio).samples == 0
    }

    /// Starts a new seek generation at `position_us`: queued data is dropped
    /// and the clock waits there until fresh data arrives.
    pub fn begin_seek(&self, position_us: i64) -> u64 {
        let mut clock = self.clock();
        let serial = self.serial.fetch_add(1, Ordering::AcqRel) + 1;
        {
            let mut video = lock(&self.video);
            video.frames.clear();
            video.bytes = 0;
        }
        {
            let mut audio = lock(&self.audio);
            audio.chunks.clear();
            audio.samples = 0;
        }
        clock.set(position_us);
        drop(clock);
        *lock(&self.seek_timing) = Some(SeekTiming {
            serial,
            target_us: position_us,
            started: Instant::now(),
        });
        self.wake_workers();
        serial
    }

    /// Without an audio stream nothing else moves the clock, so let it run on
    /// wall time whenever playback is wanted and a picture is available.
    pub fn free_run(&self) {
        if self.paused.load(Ordering::Relaxed) {
            return;
        }
        // A sound device that stopped calls back no more: the clock would
        // stay frozen at the next pause or seek, on Buffering for good.
        if self.audio_lost.load(Ordering::Acquire) {
            self.discard_played_audio();
        } else if self.has_audio.load(Ordering::Relaxed) {
            return;
        }
        if self.video_ready() {
            self.clock().run();
        }
    }

    // ---- video ---------------------------------------------------------

    /// Queues a frame, waiting while the queue is full.
    pub fn push_video(&self, frame: VideoFrame, mut should_abort: impl FnMut() -> bool) -> Push {
        let mut queue = lock(&self.video);
        while !queue.has_room_for(&frame) {
            if should_abort() {
                return Push::Aborted;
            }
            queue = self
                .video_space
                .wait_timeout(queue, Duration::from_millis(20))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        queue.bytes += frame.bytes();
        queue.frames.push_back(Arc::new(frame));
        Push::Queued
    }

    /// The frame that should be on screen now. Called by the surface on
    /// every redraw; this is where late frames get dropped.
    pub fn present(&self) -> Option<Arc<VideoFrame>> {
        self.free_run();
        let serial = self.serial();
        let position = self.clock().position_us();

        let mut queue = lock(&self.video);
        while queue.frames.front().is_some_and(|f| f.serial != serial) {
            queue.pop();
        }
        // Right after a load or seek show the first new frame immediately,
        // even while the clock is still held.
        if queue.current.as_ref().is_none_or(|f| f.serial != serial) {
            if let Some(frame) = queue.pop() {
                queue.current = Some(frame);
            }
        }
        let mut due = 0;
        while queue.frames.front().is_some_and(|f| f.pts_us <= position) {
            queue.current = queue.pop();
            due += 1;
        }
        // Several frames due at once means all but the last were late.
        if due > 0 {
            self.frames_shown.fetch_add(1, Ordering::Relaxed);
            self.frames_skipped.fetch_add(due - 1, Ordering::Relaxed);
        }
        let current = queue.current.clone();
        drop(queue);
        self.video_space.notify_all();
        if let Some(frame) = current.as_ref().filter(|f| f.serial == serial) {
            self.note_seek_picture(frame);
        }
        current
    }

    fn note_seek_picture(&self, frame: &VideoFrame) {
        let mut timing = lock(&self.seek_timing);
        let Some(seek) = timing.as_mut().filter(|t| t.serial == frame.serial) else {
            return;
        };
        log::debug!(
            "seek to {:.1} s: frame at {:.2} s shown after {:.0?}",
            seek.target_us as f64 / 1e6,
            frame.pts_us as f64 / 1e6,
            seek.started.elapsed()
        );
        *timing = None;
    }

    /// How long until the next queued frame is due, so the surface can
    /// redraw then rather than at every refresh of the display. `None` when
    /// that is not known: nothing queued, or the clock is held (loading,
    /// seeking, buffering), and the caller should look again soon.
    ///
    /// Frames already due do not count: the surface asks while handling a
    /// redraw, and that redraw's `present` is about to show them. Counting
    /// one asked for another redraw at once, so the window was drawn at
    /// every refresh of the display (165 times a second for 60 fps video).
    pub fn next_due(&self) -> Option<Duration> {
        let clock = self.clock();
        if !clock.is_running() {
            return None;
        }
        let position = clock.position_us();
        let rate = clock.rate();
        drop(clock);
        let serial = self.serial();
        let queue = lock(&self.video);
        let next = queue
            .frames
            .iter()
            .find(|f| f.serial == serial && f.pts_us > position)?;
        // Media time to wall time, at the playback speed.
        let wait_us = (next.pts_us - position) as f64 / rate.max(0.01);
        Some(Duration::from_micros(wait_us as u64))
    }

    // ---- audio ---------------------------------------------------------

    pub fn push_audio(&self, chunk: AudioChunk, mut should_abort: impl FnMut() -> bool) -> Push {
        let limit = (AUDIO_BUFFER.as_secs_f64() * self.sample_rate as f64) as usize
            * self.channels as usize;
        let mut queue = lock(&self.audio);
        while queue.samples > limit {
            if should_abort() {
                return Push::Aborted;
            }
            if self.audio_lost.load(Ordering::Acquire) {
                // Nothing plays the queue: drop what the clock has passed,
                // so the worker keeps pace with the picture. The clock is
                // read without the queue held (`begin_seek` takes the clock
                // first, then the queue).
                drop(queue);
                self.discard_played_audio();
                queue = lock(&self.audio);
                if queue.samples <= limit {
                    break;
                }
            }
            queue = self
                .audio_space
                .wait_timeout(queue, Duration::from_millis(20))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        queue.samples += chunk.samples.len() - chunk.consumed;
        queue.chunks.push_back(chunk);
        Push::Queued
    }

    /// Fills the sound card's buffer and re-anchors the clock to what it is
    /// about to play. `delay` is how long until `out[0]` is audible.
    /// The sound device stopped: play on without it (see `audio_lost`).
    pub fn lose_audio(&self) {
        if !self.audio_lost.swap(true, Ordering::AcqRel) {
            self.audio_space.notify_all();
        }
    }

    /// A sound device is open again; it takes over the clock from its
    /// first callback.
    pub fn audio_found(&self) {
        lock(&self.stretch).take();
        self.audio_lost.store(false, Ordering::Release);
    }

    /// Drops queued sound that ends before the clock's position, or belongs
    /// to an earlier seek. Only used while no device plays the queue.
    fn discard_played_audio(&self) {
        let position = self.clock().position_us();
        let serial = self.serial();
        let channels = self.channels.max(1) as usize;
        let rate = self.sample_rate.max(1) as i64;
        let mut queue = lock(&self.audio);
        while let Some(chunk) = queue.chunks.front() {
            let frames = (chunk.samples.len() / channels) as i64;
            let end_us = chunk.pts_us + frames * 1_000_000 / rate;
            if chunk.serial == serial && end_us > position {
                break;
            }
            let left = chunk.samples.len() - chunk.consumed;
            queue.samples -= left;
            queue.chunks.pop_front();
        }
        drop(queue);
        self.audio_space.notify_all();
    }

    pub fn fill_audio(&self, out: &mut [f32], delay: Duration) {
        out.fill(0.0);
        // A stream reported as failed that still calls back must not pull
        // the clock around while the backend replaces it.
        if self.audio_lost.load(Ordering::Acquire) {
            return;
        }
        if self.paused.load(Ordering::Relaxed) {
            // `pause` froze the clock already.
            return;
        }
        // No sound to follow: `free_run` keeps the clock on wall time. This
        // callback still runs (the device is open before the streams are
        // known), and treating the empty queue as an underrun froze the
        // clock every few milliseconds, so silent video played at about
        // half speed.
        if !self.has_audio.load(Ordering::Relaxed) {
            return;
        }
        if !self.video_ready() {
            self.clock().freeze();
            return;
        }

        let serial = self.serial();
        let volume = f32::from_bits(self.volume.load(Ordering::Relaxed));
        let rate = self.clock().rate();
        if (rate - 1.0).abs() > 1e-3 {
            self.fill_stretched(out, delay, serial, volume, rate);
            return;
        }
        // Back at normal speed: what the stretcher held is dropped (a few
        // milliseconds of sound).
        lock(&self.stretch).take();
        let channels = self.channels.max(1) as usize;
        let mut written = 0;
        let mut first_pts = None;

        let mut queue = lock(&self.audio);
        while written < out.len() {
            let Some(chunk) = queue.chunks.front_mut() else {
                break;
            };
            let left = chunk.samples.len() - chunk.consumed;
            if chunk.serial != serial || left == 0 {
                queue.samples -= left;
                queue.chunks.pop_front();
                continue;
            }
            if first_pts.is_none() {
                let frames = (chunk.consumed / channels) as i64;
                first_pts = Some(chunk.pts_us + frames * 1_000_000 / self.sample_rate as i64);
            }
            let n = left.min(out.len() - written);
            let source = &chunk.samples[chunk.consumed..chunk.consumed + n];
            for (o, s) in out[written..written + n].iter_mut().zip(source) {
                *o = s * volume;
            }
            chunk.consumed += n;
            written += n;
            queue.samples -= n;
        }
        drop(queue);
        self.audio_space.notify_all();

        let mut clock = self.clock();
        match first_pts {
            Some(pts) => clock.anchor_at(pts - delay.as_micros() as i64),
            // Audio shorter than video: keep going on wall time.
            None if self.audio_eof.load(Ordering::Acquire)
                && self.audio_serial.load(Ordering::Acquire) == serial =>
            {
                clock.run()
            }
            // Underrun: hold the picture until sound is back.
            None => clock.freeze(),
        }
    }

    /// `fill_audio` at a speed other than 1: the queued sound goes through
    /// the time-stretcher, so it plays faster or slower at the same pitch.
    fn fill_stretched(
        &self,
        out: &mut [f32],
        delay: Duration,
        serial: u64,
        volume: f32,
        rate: f64,
    ) {
        let channels = self.channels.max(1) as usize;
        let mut slot = lock(&self.stretch);
        let (at, stretch) =
            slot.get_or_insert_with(|| (serial, super::stretch::Stretch::new(self.channels)));
        if *at != serial {
            stretch.reset();
            *at = serial;
        }

        let mut queue = lock(&self.audio);
        while stretch.wants() > 0 {
            let Some(chunk) = queue.chunks.front_mut() else {
                break;
            };
            let left = chunk.samples.len() - chunk.consumed;
            if chunk.serial != serial || left == 0 {
                queue.samples -= left;
                queue.chunks.pop_front();
                continue;
            }
            let n = left.min(stretch.wants() * channels);
            let frames = (chunk.consumed / channels) as i64;
            let pts = chunk.pts_us + frames * 1_000_000 / i64::from(self.sample_rate);
            stretch.push(&chunk.samples[chunk.consumed..chunk.consumed + n], pts);
            chunk.consumed += n;
            queue.samples -= n;
        }
        drop(queue);
        self.audio_space.notify_all();

        let (_, first) = stretch.pull(out, volume, rate, self.sample_rate);
        drop(slot);
        let mut clock = self.clock();
        match first {
            Some(pts) => clock.anchor_at(pts - (delay.as_micros() as f64 * rate) as i64),
            None if self.audio_eof.load(Ordering::Acquire)
                && self.audio_serial.load(Ordering::Acquire) == serial =>
            {
                clock.run()
            }
            None => clock.freeze(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ms` milliseconds of 48 kHz stereo silence starting at `pts_us`.
    fn chunk(serial: u64, pts_us: i64, ms: usize) -> AudioChunk {
        AudioChunk {
            serial,
            pts_us,
            samples: vec![0.0; 48 * ms * 2],
            consumed: 0,
        }
    }

    #[test]
    fn a_lost_sound_device_lets_the_clock_run_and_drops_played_sound() {
        let shared = Shared::new(1, 48_000, 2, 1.0);
        // No video stream: the picture never holds the clock back here.
        shared.has_audio.store(true, Ordering::Relaxed);
        let serial = shared.begin_seek(1_000_000);
        for start in [1_000_000, 1_100_000, 1_200_000] {
            assert!(matches!(
                shared.push_audio(chunk(serial, start, 100), || false),
                Push::Queued
            ));
        }

        // With a device, only its callbacks move the clock.
        shared.free_run();
        assert!(!shared.clock().is_running());

        // Without one, a seek or a pause would leave it frozen for good.
        shared.lose_audio();
        shared.clock().set(1_150_000);
        shared.free_run();
        assert!(shared.clock().is_running());
        // The chunk the clock has passed is dropped; the rest waits.
        assert_eq!(lock(&shared.audio).chunks.len(), 2);
        assert_eq!(lock(&shared.audio).chunks[0].pts_us, 1_100_000);

        // A paused video stays paused.
        shared.clock().freeze();
        shared.paused.store(true, Ordering::Relaxed);
        shared.free_run();
        assert!(!shared.clock().is_running());

        // A device found again takes the clock back.
        shared.audio_found();
        shared.paused.store(false, Ordering::Relaxed);
        shared.free_run();
        assert!(!shared.clock().is_running());
    }

    #[test]
    fn pushing_sound_without_a_device_does_not_wait_for_it() {
        let shared = Shared::new(1, 48_000, 2, 1.0);
        shared.has_audio.store(true, Ordering::Relaxed);
        let serial = shared.begin_seek(0);
        shared.lose_audio();
        // Far more than the queue holds: with nobody playing it, a push
        // used to wait until a seek. Here the clock has passed all of it.
        shared.clock().set(i64::MAX / 2);
        for i in 0..200 {
            let pushed = shared.push_audio(chunk(serial, i * 100_000, 100), || false);
            assert!(matches!(pushed, Push::Queued));
        }
    }
}
