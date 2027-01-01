//! Decode workers: one thread per input URL, each owning a `gpu_video`
//! decoder and pushing converted frames into [`Shared`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use gpu_video::{
    AudioConverter, AudioFrameInterface, ColorRange, ColorSpace, Decoder, DecoderOptions, Frame,
    PixelFormat, StreamType, VideoConverter, VideoFrameInterface, VideoProcessingError,
};

#[cfg(windows)]
use super::layer;
#[cfg(target_os = "linux")]
use super::layer_wayland as layer;
use super::shared::{AudioChunk, ColorMatrix, Push, Shared, VideoFrame};
use super::zerocopy;

/// Sent by browsers; some CDNs refuse FFmpeg's default `Lavf/…` agent.
const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:128.0) Gecko/20100101 Firefox/128.0";
/// Compressed data fetched ahead of the decoder, and kept behind it after
/// decoding: about 30 seconds each way of the heaviest stream offered
/// (2160p60 runs at about 25 Mbit/s), minutes at 1080p. A seek within that
/// needs no download.
const VIDEO_READ_AHEAD_BYTES: usize = 96 * 1024 * 1024;
const AUDIO_READ_AHEAD_BYTES: usize = 1024 * 1024;
/// Largest byte range asked for in one HTTP request (see `run`).
const HTTP_REQUEST_BYTES: u64 = 10 * 1024 * 1024;
/// Frames this much before a seek target are decoded but not shown.
const SEEK_TOLERANCE_US: i64 = 20_000;

pub(super) struct Input {
    pub url: String,
    /// Which stream kinds of this input to decode.
    pub video: bool,
    pub audio: bool,
    /// For inputs offering several resolutions: the tallest one to accept.
    pub max_height: Option<u32>,
    /// Set by the backend after sending a command, so that a worker waiting
    /// on the network for data takes it at once (see `DecoderOptions::wake`).
    pub wake: Arc<AtomicBool>,
}

pub(super) enum Command {
    Seek { position_us: i64, serial: u64 },
}

pub(super) enum Status {
    Opened {
        duration_us: Option<i64>,
        size: Option<(u32, u32)>,
    },
    Failed(String),
}

static NEXT_FRAME_ID: AtomicU64 = AtomicU64::new(1);

pub(super) fn spawn(
    input: Input,
    shared: Arc<Shared>,
    commands: Receiver<Command>,
    status: Sender<Status>,
) {
    let name = match (input.video, input.audio) {
        (true, false) => "hh-decode-video",
        (false, true) => "hh-decode-audio",
        _ => "hh-decode",
    };
    let spawned = thread::Builder::new().name(name.to_owned()).spawn({
        let status = status.clone();
        move || {
            let mut hardware = input.video && hardware_decoding_wanted();
            // The last seek taken off `commands`. A retry in software opens
            // the input afresh, at its start: without this, a video resumed
            // part-way played its picture from 0:00 while the sound was at
            // the resume point.
            let mut last_seek = None;
            loop {
                let mut delivered = false;
                let result = Worker::run(
                    &input,
                    &shared,
                    &shared,
                    &commands,
                    &status,
                    hardware,
                    &mut delivered,
                    &mut last_seek,
                );
                let Err(error) = result else { return };
                // An interrupted worker was told to stop; that is not a failure.
                if shared.interrupted() {
                    return;
                }
                // A hardware decoder that fails before showing anything
                // (unsupported codec profile, driver trouble) gets one more
                // go in software. Later failures are the stream's.
                if hardware && !delivered {
                    log::warn!("hardware decoding failed ({error}); using software");
                    hardware = false;
                    continue;
                }
                let _ = status.send(Status::Failed(error));
                return;
            }
        }
    });
    if let Err(e) = spawned {
        let _ = status.send(Status::Failed(format!(
            "could not start decode thread: {e}"
        )));
    }
}

/// Environment variable that turns hardware decoding off (`off`, `0`, `no`).
const HWDEC_ENV: &str = "HH_HWDEC";

/// PCI vendor id of NVIDIA, whose cards decode through CUDA.
#[cfg(any(target_os = "linux", windows))]
const NVIDIA: u32 = 0x10de;
/// Longest wait for the surface to report the card it draws on before
/// decoding starts without knowing it.
#[cfg(any(target_os = "linux", windows))]
const RENDER_GPU_WAIT: Duration = Duration::from_secs(3);
/// FFmpeg's decoder for a card that is not NVIDIA's, on this platform. Both
/// take the card's PCI vendor as `vendor_id`.
#[cfg(windows)]
const OTHER_VENDOR_HWACCEL: &str = "d3d11va";
#[cfg(target_os = "linux")]
const OTHER_VENDOR_HWACCEL: &str = "vaapi";

/// Has the hardware decoder run on the graphics card the surface draws on.
///
/// The decoder tries CUDA first. On a laptop that draws on its integrated
/// card but also has an NVIDIA one, video was decoded on the NVIDIA card,
/// where zero-copy display cannot reach the textures of the other card: every
/// frame was downloaded to system memory and uploaded again, keeping both
/// cards busy. When the drawing card is not NVIDIA, decoding on it instead
/// (Direct3D 11 on Windows, VA-API on Linux) keeps the frame on one card and
/// lets the NVIDIA card sleep. On Linux that also opens the VA-API zero-copy
/// path; on Windows a copy remains, but an integrated card's memory is system
/// memory, so it is cheap.
fn decode_where_drawn(options: &mut HashMap<String, String>, shared: &Shared) {
    #[cfg(any(target_os = "linux", windows))]
    {
        use std::time::Instant;
        let deadline = Instant::now() + RENDER_GPU_WAIT;
        let vendor = loop {
            if let Some(vendor) = super::surface::RENDER_VENDOR.get() {
                break Some(*vendor);
            }
            if shared.interrupted() || Instant::now() >= deadline {
                break None;
            }
            thread::sleep(Duration::from_millis(5));
        };
        // With the video on a layer of its own (Windows), frames must be
        // Direct3D 11 ones, whatever the card: CUDA frames cannot go there.
        #[cfg(windows)]
        let layer = super::layer::wanted();
        #[cfg(not(windows))]
        let layer = false;
        match vendor {
            Some(vendor) if vendor != NVIDIA || layer => {
                log::info!(
                    "decoding with {OTHER_VENDOR_HWACCEL} on the card that draws (vendor {vendor:#06x})"
                );
                options.insert("hwaccel".to_owned(), OTHER_VENDOR_HWACCEL.to_owned());
                options.insert(
                    "hwaccel_options".to_owned(),
                    format!("vendor_id={vendor:#06x}"),
                );
            }
            Some(_) => {}
            None => {
                log::debug!("the card that draws is not known yet; decoding where FFmpeg prefers")
            }
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    let _ = (options, shared);
}

pub(super) fn hardware_decoding_wanted() -> bool {
    !matches!(
        std::env::var(HWDEC_ENV)
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "off" | "0" | "no" | "false"
    )
}

struct Worker<'a> {
    shared: &'a Shared,
    commands: &'a Receiver<Command>,
    /// A command that arrived while waiting for queue space.
    pending: Option<Command>,
    serial: u64,
    skip_until_us: i64,
    video: bool,
    audio: bool,
    last_video_pts: i64,
    next_audio_pts: i64,
}

impl Worker<'_> {
    /// Notes what this worker is doing (see `Shared::phases`).
    fn phase(&self, phase: u8) {
        self.shared.phases[usize::from(!self.video)].store(phase, Ordering::Relaxed);
    }
}

enum Flow {
    Continue,
    Stop,
}

impl<'a> Worker<'a> {
    /// Decodes `input` until told to stop. `delivered` is set once a video
    /// frame has been queued. `last_seek` is the latest seek taken off
    /// `commands` (position and serial): a run that starts with one set
    /// begins there.
    #[allow(clippy::too_many_arguments)]
    fn run(
        input: &Input,
        owner: &'a Arc<Shared>,
        shared: &'a Shared,
        commands: &'a Receiver<Command>,
        status: &Sender<Status>,
        hardware: bool,
        delivered: &mut bool,
        last_seek: &mut Option<(i64, u64)>,
    ) -> Result<(), String> {
        let mut options = HashMap::from([("threads".to_owned(), "0".to_owned())]);
        if input.url.starts_with("http://") || input.url.starts_with("https://") {
            for (key, value) in [
                ("user_agent", USER_AGENT),
                ("reconnect", "1"),
                ("reconnect_streamed", "1"),
                ("reconnect_on_network_error", "1"),
                ("reconnect_delay_max", "4"),
                // Microseconds without any data before a read fails.
                ("rw_timeout", "20000000"),
            ] {
                options.insert(key.to_owned(), value.to_owned());
            }
            if !input.url.contains(".m3u8") {
                // YouTube's servers send the first few megabytes of a request
                // at full speed, then slow it to about the stream's own
                // bitrate. One open-ended request for a whole file therefore
                // starts fast and falls behind further in, and for 1440p and
                // 2160p (more than the throttled rate) the buffer runs dry.
                // Asking for the file in 10 MiB ranges keeps every request
                // inside the fast part; `multiple_requests` reuses the
                // connection so each range costs no new TLS handshake.
                options.insert("request_size".to_owned(), HTTP_REQUEST_BYTES.to_string());
                options.insert("multiple_requests".to_owned(), "1".to_owned());
            }
            // Not `http_multiple=0` for HLS, though one connection made far
            // seeks a little quicker: with it FFmpeg 9.1's HLS demuxer can
            // fail `av_assert0(v->input)` and abort the process.
        }

        if hardware {
            decode_where_drawn(&mut options, shared);
        }

        if input.max_height.is_some() || input.url.contains(".m3u8") {
            // FFmpeg's HLS demuxer refuses playlists whose segment URLs do
            // not end in a known media extension. YouTube's subtitle
            // renditions are such URLs, and one refused rendition leaves the
            // whole stream without a duration and unable to seek. The check
            // guards against hostile playlists; this one comes from the
            // manifest URL the caller chose to play.
            options.insert("extension_picky".to_owned(), "0".to_owned());
        }

        // FFmpeg writes to stderr on its own: a warning per packet of every
        // manifest variant we skip, and "errors" for renditions it will not
        // open, quoting signed URLs. What matters comes back through return
        // values, so keep it quiet unless tracing was asked for.
        gpu_video::util::set_backend_log_level(if log::log_enabled!(log::Level::Trace) {
            log::LevelFilter::Info
        } else {
            log::LevelFilter::Off
        });

        let opening = std::time::Instant::now();
        let mut decoder = Decoder::new(
            input.url.as_str(),
            DecoderOptions {
                // The first hardware decoder FFmpeg has for the codec; the
                // fork falls back to software when there is none.
                gpu_index: hardware.then_some(0),
                custom_options: options,
                interrupt: Some(shared.interrupt.clone()),
                wake: Some(input.wake.clone()),
                // Network waits happen in a reader thread, with this much
                // compressed data between it and the decoder.
                read_ahead_bytes: Some(if input.video {
                    VIDEO_READ_AHEAD_BYTES
                } else {
                    AUDIO_READ_AHEAD_BYTES
                }),
                buffered_until_us: Some(if input.video {
                    shared.video_buffered_us.clone()
                } else {
                    shared.audio_buffered_us.clone()
                }),
            },
        )
        .map_err(|e| format!("could not open stream: {e}"))?;
        log::info!(
            "opened the {} input in {:.1?}",
            if input.video { "video" } else { "audio" },
            opening.elapsed()
        );

        // Decode one stream of each wanted kind, nothing else. Streams left
        // out are not even downloaded (see the fork's demuxer discard).
        let candidates: Vec<Candidate> = decoder
            .streams()
            .iter()
            .map(|stream| Candidate {
                index: stream.index,
                kind: match stream.stream_type {
                    StreamType::Video => Kind::Video,
                    StreamType::Audio => Kind::Audio,
                    _ => Kind::Other,
                },
                codec: stream.details.codec.clone().unwrap_or_default(),
                height: stream.details.height,
                bitrate: stream.details.bitrate,
                programs: stream.details.programs.clone(),
            })
            .collect();
        let chosen_video = input
            .video
            .then(|| choose_video(&candidates, input.max_height))
            .flatten();
        let chosen_audio = input
            .audio
            .then(|| choose_audio(&candidates, chosen_video))
            .flatten();
        for stream in decoder.streams() {
            stream.decode =
                Some(stream.index) == chosen_video || Some(stream.index) == chosen_audio;
        }
        let (video, audio) = (chosen_video.is_some(), chosen_audio.is_some());
        if let Some(index) = chosen_video {
            let c = &candidates[index];
            log::info!("video stream {index}: {} {}p", c.codec, c.height);
        }
        if !video && !audio {
            return Err("the stream has nothing this player can decode".to_owned());
        }
        // The backend assumed every requested kind exists; correct that now.
        if input.video {
            shared.has_video.store(video, Ordering::Relaxed);
        }
        if input.audio {
            shared.has_audio.store(audio, Ordering::Relaxed);
        }

        let size = video
            .then(|| decoder.get_video_info().ok())
            .flatten()
            .map(|info| (info.width, info.height))
            .filter(|(w, h)| *w > 0 && *h > 0);
        let _ = status.send(Status::Opened {
            duration_us: decoder.duration_us(),
            size,
        });

        let mut worker = Worker {
            shared,
            commands,
            pending: last_seek.map(|(position_us, serial)| Command::Seek {
                position_us,
                serial,
            }),
            serial: shared.serial(),
            skip_until_us: i64::MIN,
            video,
            audio,
            last_video_pts: 0,
            next_audio_pts: 0,
        };
        // A seek may have been requested while the input was still opening.
        worker.publish_serial();

        let mut video_converter =
            VideoConverter::new(PixelFormat::YUV420P).map_err(|e| e.to_string())?;
        // Hardware decoders hand out NV12; the surface takes it as it is.
        let mut nv12_converter =
            VideoConverter::new(PixelFormat::NV12).map_err(|e| e.to_string())?;
        let mut announced = false;
        // The decoder's side of zero-copy display, once a pool exists.
        let zero_copy = hardware && zerocopy::enabled();
        let mut importer: Option<zerocopy::Importer> = None;
        // The video layer's side, when that is in use (see `layer`).
        #[cfg(any(windows, target_os = "linux"))]
        let mut layer_feed: Option<layer::Feeder> = None;
        #[cfg(any(windows, target_os = "linux"))]
        let mut layer_failed = false;
        let mut audio_converter = AudioConverter::new(shared.sample_rate, shared.channels);
        let mut at_end = false;
        // When the last seek was asked for, until its frame is decoded.

        loop {
            if shared.interrupted() {
                return Ok(());
            }
            let mut command = match worker.pending.take() {
                Some(command) => Some(command),
                // Nothing to decode: sleep until there is something to do.
                None if at_end => match worker.commands.recv_timeout(Duration::from_millis(50)) {
                    Ok(command) => Some(command),
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                },
                None => match worker.commands.try_recv() {
                    Ok(command) => Some(command),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => return Ok(()),
                },
            };
            // Seeks queued behind this one (a held arrow key, a dragged
            // seek bar) replace it: only the last position matters.
            if command.is_some() {
                while let Ok(newer) = worker.commands.try_recv() {
                    command = Some(newer);
                }
            }
            if let Some(Command::Seek {
                position_us,
                serial,
            }) = command
            {
                // The new serial is adopted either way: the backend already
                // dropped everything queued under the old one.
                worker.serial = serial;
                *last_seek = Some((position_us, serial));
                log::debug!(
                    "seek to {:.1} s ({} in memory up to {:.1} s)",
                    position_us as f64 / 1e6,
                    if input.video { "video" } else { "audio" },
                    (if input.video {
                        &shared.video_buffered_us
                    } else {
                        &shared.audio_buffered_us
                    })
                    .load(Ordering::Relaxed) as f64
                        / 1e6
                );
                worker.phase(super::shared::PHASE_SEEKING);
                match decoder.seek(position_us) {
                    Ok(_) => {
                        audio_converter.reset();
                        worker.skip_until_us = position_us - SEEK_TOLERANCE_US;
                        worker.last_video_pts = position_us;
                        worker.next_audio_pts = position_us;
                        at_end = false;
                    }
                    // An input that cannot seek keeps playing from where it
                    // is; the clock follows the frames that arrive.
                    Err(e) => {
                        log::warn!("seek to {position_us} us failed: {e}");
                        worker.skip_until_us = i64::MIN;
                    }
                }
                worker.publish_serial();
                continue;
            }

            worker.phase(super::shared::PHASE_READING);
            let frame = match decoder.next_frame() {
                Ok(frame) => frame,
                Err(_) if shared.interrupted() => return Ok(()),
                // A command came while the input waited on the network: a
                // seek within what is in memory is then shown at once.
                Err(VideoProcessingError::Woken) => continue,
                Err(e) => return Err(format!("decoding failed: {e}")),
            };
            let flow = match frame {
                Some(Frame::Video(mut frame)) => {
                    let pts = frame.timestamp_us().unwrap_or(worker.last_video_pts);
                    worker.last_video_pts = pts;
                    // Frames between the keyframe a seek lands on and its
                    // target are decoded but not shown: the picture from
                    // before the seek stays up, held, until the target's.
                    if pts < worker.skip_until_us {
                        Flow::Continue
                    } else {
                        let source = frame.format();
                        let wide = source == PixelFormat::P010LE;
                        let direct = if zero_copy && (source == PixelFormat::NV12 || wide) {
                            #[cfg(any(windows, target_os = "linux"))]
                            let layered = if layer_failed
                                || shared.layer_failed.load(Ordering::Acquire)
                                || !layer::wanted()
                            {
                                layer_feed = None;
                                None
                            } else {
                                worker.queue_on_layer(
                                    owner,
                                    pts,
                                    &mut frame,
                                    &mut layer_feed,
                                    &mut layer_failed,
                                    wide,
                                )
                            };
                            #[cfg(not(any(windows, target_os = "linux")))]
                            let layered = None;
                            layered.or_else(|| {
                                worker.queue_on_gpu(pts, &mut frame, &mut importer, wide)
                            })
                        } else {
                            // A frame the layer cannot take (decoding moved
                            // to the CPU after a hardware failure): close the
                            // layer, so that the window draws the picture
                            // again instead of leaving a hole over it.
                            #[cfg(any(windows, target_os = "linux"))]
                            {
                                layer_feed = None;
                            }
                            None
                        };
                        if let Some(flow) = direct {
                            if !std::mem::replace(&mut announced, true) {
                                log::info!(
                                    "decoding {}x{} {source:?} (GPU, shown without copying)",
                                    frame.width(),
                                    frame.height()
                                );
                            }
                            *delivered = true;
                            if let Flow::Stop = flow {
                                return Ok(());
                            }
                            continue;
                        }
                        let converter = if source == PixelFormat::NV12 {
                            &mut nv12_converter
                        } else {
                            &mut video_converter
                        };
                        let converted = converter
                            .convert(&mut frame)
                            .map_err(|e| format!("could not convert video frame: {e}"))?;
                        if !std::mem::replace(&mut announced, true) {
                            log::info!(
                                "decoding {}x{} {source:?} ({})",
                                converted.width,
                                converted.height,
                                if frame.is_hardware() { "GPU" } else { "CPU" }
                            );
                        }
                        let flow = worker.queue_video(pts, converted);
                        *delivered = true;
                        flow
                    }
                }
                Some(Frame::Audio(frame)) => {
                    let pts = frame.timestamp_us().unwrap_or(worker.next_audio_pts);
                    let samples = audio_converter
                        .convert(&frame)
                        .map_err(|e| format!("could not convert audio: {e}"))?;
                    let frames = samples.len() / shared.channels.max(1) as usize;
                    let end = pts + frames as i64 * 1_000_000 / shared.sample_rate.max(1) as i64;
                    worker.next_audio_pts = end;
                    if end <= worker.skip_until_us || samples.is_empty() {
                        Flow::Continue
                    } else {
                        let samples = samples.to_vec();
                        worker.queue_audio(pts, samples)
                    }
                }
                Some(Frame::Other) => Flow::Continue,
                None => {
                    at_end = true;
                    worker.phase(super::shared::PHASE_AT_END);
                    worker.publish_end();
                    Flow::Continue
                }
            };
            if let Flow::Stop = flow {
                return Ok(());
            }
        }
    }

    fn publish_serial(&self) {
        if self.video {
            self.shared.video_eof.store(false, Ordering::Release);
            self.shared
                .video_serial
                .store(self.serial, Ordering::Release);
        }
        if self.audio {
            self.shared.audio_eof.store(false, Ordering::Release);
            self.shared
                .audio_serial
                .store(self.serial, Ordering::Release);
        }
    }

    fn publish_end(&self) {
        if self.video {
            self.shared.video_eof.store(true, Ordering::Release);
        }
        if self.audio {
            self.shared.audio_eof.store(true, Ordering::Release);
        }
    }

    /// Checked while a push waits for queue space: a seek makes the item
    /// being pushed obsolete, so stop waiting and go handle it.
    fn should_abort(
        shared: &Shared,
        commands: &Receiver<Command>,
        pending: &mut Option<Command>,
    ) -> bool {
        if shared.interrupted() {
            return true;
        }
        match commands.try_recv() {
            Ok(command) => {
                *pending = Some(command);
                true
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => true,
        }
    }

    fn after_push(&self, push: Push) -> Flow {
        match push {
            Push::Queued => Flow::Continue,
            Push::Aborted if self.pending.is_some() => Flow::Continue,
            Push::Aborted => Flow::Stop,
        }
    }

    fn queue_video(&mut self, pts_us: i64, frame: gpu_video::ConvertedVideoFrame) -> Flow {
        let matrix = color_matrix(frame.color_space, frame.color_range, frame.height);
        let interleaved = frame.format == PixelFormat::NV12;
        let mut planes = frame
            .planes
            .into_iter()
            .map(|p| (p.data, p.width, p.height, p.stride as u32));
        let (Some(y), Some(u)) = (planes.next(), planes.next()) else {
            return Flow::Continue;
        };
        let v = match planes.next() {
            Some(v) if !interleaved => v,
            // The shader reads V from the second plane; this is never sampled.
            _ => (vec![128].into(), 1, 1, 1),
        };
        let frame = VideoFrame {
            serial: self.serial,
            id: NEXT_FRAME_ID.fetch_add(1, Ordering::Relaxed),
            pts_us,
            width: frame.width,
            height: frame.height,
            planes: [y, u, v],
            interleaved,
            wide: false,
            gpu: None,
            matrix,
        };
        self.phase(super::shared::PHASE_QUEUE_FULL);
        let (shared, commands, pending) = (self.shared, self.commands, &mut self.pending);
        let push = shared.push_video(frame, || Self::should_abort(shared, commands, pending));
        self.after_push(push)
    }

    /// Copies a Direct3D 11 (Windows) or VA-API (Linux) frame into a
    /// texture of the video layer and queues that. `None` when the layer
    /// cannot be used for this frame.
    #[cfg(any(windows, target_os = "linux"))]
    fn queue_on_layer(
        &mut self,
        owner: &Arc<Shared>,
        pts_us: i64,
        frame: &mut gpu_video::VideoFrame,
        feeder: &mut Option<layer::Feeder>,
        failed: &mut bool,
        wide: bool,
    ) -> Option<Flow> {
        let luma = frame.get_gpu_plane(0)?;
        #[cfg(windows)]
        let gpu_video::HWTexture::D3D11 { resource } = luma.texture
        else {
            return None;
        };
        #[cfg(windows)]
        let slice = luma.row_bytes as u32;
        #[cfg(target_os = "linux")]
        let gpu_video::HWTexture::VAAPI { resource } = luma.texture
        else {
            return None;
        };
        let (width, height) = (frame.width(), frame.height());
        if feeder.as_ref().is_none_or(|f| !f.fits(width, height, wide)) {
            *feeder = None;
            let bt709 = !matches!(
                frame.color_space().unwrap_or(if height >= 720 {
                    ColorSpace::Bt709
                } else {
                    ColorSpace::Bt601
                }),
                ColorSpace::Bt601
            );
            let full = matches!(frame.color_range(), Some(ColorRange::Full));
            #[cfg(windows)]
            let made =
                layer::Feeder::new(owner, luma.device_context, width, height, wide, bt709, full);
            // The compositor converts to RGB itself, from the buffer's
            // format alone.
            #[cfg(target_os = "linux")]
            let made = {
                let _ = (bt709, full);
                layer::Feeder::new(owner, luma.device_context, width, height, wide)
            };
            match made {
                Ok(new) => {
                    log::info!("showing {width}x{height} frames on a layer of their own");
                    *feeder = Some(new);
                }
                Err(error) => {
                    log::info!("the video layer is not possible: {error}");
                    *failed = true;
                    return None;
                }
            }
        }
        let layer = feeder.as_mut()?;
        let pool = layer.pool.clone();
        let slot = loop {
            self.phase(super::shared::PHASE_WAITING_FOR_SLOT);
            if let Some(slot) = pool.acquire() {
                break slot;
            }
            if Self::should_abort(self.shared, self.commands, &mut self.pending) {
                return Some(self.after_push(Push::Aborted));
            }
            thread::sleep(Duration::from_millis(2));
        };
        #[cfg(windows)]
        let copied = layer.copy(slot.index, resource, slice);
        #[cfg(target_os = "linux")]
        let copied = layer.copy(slot.index, resource);
        if let Err(error) = copied {
            log::info!("the video layer failed: {error}");
            *failed = true;
            *feeder = None;
            return None;
        }
        let frame = VideoFrame {
            serial: self.serial,
            id: NEXT_FRAME_ID.fetch_add(1, Ordering::Relaxed),
            pts_us,
            width,
            height,
            planes: Default::default(),
            interleaved: true,
            wide,
            gpu: Some(slot),
            matrix: color_matrix(frame.color_space(), frame.color_range(), height),
        };
        self.phase(super::shared::PHASE_QUEUE_FULL);
        let (shared, commands, pending) = (self.shared, self.commands, &mut self.pending);
        let push = shared.push_video(frame, || Self::should_abort(shared, commands, pending));
        Some(self.after_push(push))
    }

    /// Copies a hardware frame straight into one of the renderer's textures
    /// and queues that. `None` when this cannot be done (yet): there is no
    /// texture pool for the frame's size so far, or the attempt failed, and
    /// the caller should take the copying path for this frame.
    fn queue_on_gpu(
        &mut self,
        pts_us: i64,
        frame: &mut gpu_video::VideoFrame,
        importer: &mut Option<zerocopy::Importer>,
        wide: bool,
    ) -> Option<Flow> {
        let (luma, chroma) = (frame.get_gpu_plane(0)?, frame.get_gpu_plane(1)?);
        let source = match (luma.texture, chroma.texture) {
            (
                gpu_video::HWTexture::CUDA {
                    resource: luma_address,
                },
                gpu_video::HWTexture::CUDA {
                    resource: chroma_address,
                },
            ) => zerocopy::Source::Cuda([
                zerocopy::CudaPlane {
                    address: luma_address as u64,
                    row_bytes: luma.row_bytes,
                },
                zerocopy::CudaPlane {
                    address: chroma_address as u64,
                    row_bytes: chroma.row_bytes,
                },
            ]),
            (gpu_video::HWTexture::VAAPI { resource }, _) => zerocopy::Source::Vaapi(resource),
            // Both planes are one slice of the decoder's texture array,
            // whose number comes in `row_bytes`.
            (gpu_video::HWTexture::D3D11 { resource }, _) => zerocopy::Source::D3d11 {
                texture: resource,
                slice: luma.row_bytes as u32,
            },
            _ => return None,
        };
        let interop = source.interop();
        let (width, height) = (frame.width(), frame.height());

        let pool = {
            let mut link = self.shared.gpu();
            if link.failed {
                return None;
            }
            match &link.pool {
                Some(pool)
                    if (pool.width, pool.height, pool.interop, pool.wide)
                        == (width, height, interop, wide) =>
                {
                    pool.clone()
                }
                // The renderer makes one the next time it draws.
                _ => {
                    link.wanted = Some((width, height, interop, wide));
                    return None;
                }
            }
        };
        let give_up = |shared: &Shared, error: String| {
            log::info!("showing frames without copying is not possible: {error}");
            shared.gpu().failed = true;
        };
        if importer.as_ref().is_none_or(|i| i.pool_id() != pool.id) {
            // Release the old pool's imports before taking on the new one's.
            *importer = None;
            match zerocopy::Importer::new(&pool, luma.device_context) {
                Ok(new) => {
                    log::info!(
                        "showing {width}x{height} frames without copying them through system memory"
                    );
                    *importer = Some(new);
                }
                Err(error) => {
                    give_up(self.shared, error);
                    return None;
                }
            }
        }

        // Every slot in use means the renderer is behind: wait, as a push
        // into a full queue would.
        let slot = loop {
            self.phase(super::shared::PHASE_WAITING_FOR_SLOT);
            if let Some(slot) = pool.acquire() {
                break slot;
            }
            if Self::should_abort(self.shared, self.commands, &mut self.pending) {
                return Some(self.after_push(Push::Aborted));
            }
            thread::sleep(Duration::from_millis(2));
        };
        if let Err(error) = importer.as_mut()?.copy(slot.index, source) {
            give_up(self.shared, error);
            return None;
        }

        let frame = VideoFrame {
            serial: self.serial,
            id: NEXT_FRAME_ID.fetch_add(1, Ordering::Relaxed),
            pts_us,
            width,
            height,
            planes: Default::default(),
            interleaved: true,
            wide,
            gpu: Some(slot),
            matrix: color_matrix(frame.color_space(), frame.color_range(), height),
        };
        self.phase(super::shared::PHASE_QUEUE_FULL);
        let (shared, commands, pending) = (self.shared, self.commands, &mut self.pending);
        let push = shared.push_video(frame, || Self::should_abort(shared, commands, pending));
        Some(self.after_push(push))
    }

    fn queue_audio(&mut self, pts_us: i64, samples: Vec<f32>) -> Flow {
        let chunk = AudioChunk {
            serial: self.serial,
            pts_us,
            samples,
            consumed: 0,
        };
        self.phase(super::shared::PHASE_QUEUE_FULL);
        let (shared, commands, pending) = (self.shared, self.commands, &mut self.pending);
        let push = shared.push_audio(chunk, || Self::should_abort(shared, commands, pending));
        self.after_push(push)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Video,
    Audio,
    Other,
}

/// What stream selection needs to know about one stream of an input.
struct Candidate {
    index: usize,
    kind: Kind,
    codec: String,
    height: u32,
    bitrate: u64,
    programs: Vec<i32>,
}

/// The tallest video not above `max_height`, or the smallest one if all are
/// taller. Between equals, the codec that is cheapest to decode wins.
fn choose_video(candidates: &[Candidate], max_height: Option<u32>) -> Option<usize> {
    let codec_rank = |codec: &str| match codec {
        "h264" => 3,
        "vp9" => 2,
        "av1" => 1,
        _ => 0,
    };
    let videos = || candidates.iter().filter(|c| c.kind == Kind::Video);
    let limit = max_height.unwrap_or(u32::MAX);
    videos()
        .filter(|c| c.height <= limit)
        .max_by_key(|c| (c.height, codec_rank(&c.codec), c.bitrate))
        .or_else(|| videos().min_by_key(|c| c.height))
        .map(|c| c.index)
}

/// The best audio meant to go with `video` (it shares a program with it),
/// or the best audio of the input when programs say nothing.
fn choose_audio(candidates: &[Candidate], video: Option<usize>) -> Option<usize> {
    let programs = video
        .and_then(|index| candidates.iter().find(|c| c.index == index))
        .map(|c| c.programs.as_slice())
        .unwrap_or_default();
    let audios = || candidates.iter().filter(|c| c.kind == Kind::Audio);
    audios()
        .filter(|c| c.programs.iter().any(|p| programs.contains(p)))
        .max_by_key(|c| c.bitrate)
        .or_else(|| audios().max_by_key(|c| c.bitrate))
        .map(|c| c.index)
}

/// Builds the YUV to RGB rows for a frame's colour description. Streams that
/// do not say get the usual guess: BT.709 for HD, BT.601 below.
fn color_matrix(space: Option<ColorSpace>, range: Option<ColorRange>, height: u32) -> ColorMatrix {
    let space = space.unwrap_or(if height >= 720 {
        ColorSpace::Bt709
    } else {
        ColorSpace::Bt601
    });
    let (kr, kb) = match space {
        ColorSpace::Bt601 => (0.299, 0.114),
        ColorSpace::Bt709 => (0.2126, 0.0722),
        ColorSpace::Bt2020 => (0.2627, 0.0593),
    };
    let kg = 1.0 - kr - kb;
    // Scale and offset that bring stored values to Y in 0..1, C in -0.5..0.5.
    let (y_scale, y_offset, c_scale) = match range.unwrap_or(ColorRange::Limited) {
        ColorRange::Limited => (255.0 / 219.0, 16.0 / 255.0, 255.0 / 224.0),
        ColorRange::Full => (1.0, 0.0, 1.0),
    };
    let c_offset = 128.0 / 255.0;

    let row = |cb: f64, cr: f64| -> [f32; 4] {
        let (cb, cr) = (cb * c_scale, cr * c_scale);
        [
            y_scale as f32,
            cb as f32,
            cr as f32,
            (-y_scale * y_offset - (cb + cr) * c_offset) as f32,
        ]
    };
    [
        row(0.0, 2.0 * (1.0 - kr)),
        row(-2.0 * kb * (1.0 - kb) / kg, -2.0 * kr * (1.0 - kr) / kg),
        row(2.0 * (1.0 - kb), 0.0),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(
        index: usize,
        kind: Kind,
        codec: &str,
        height: u32,
        bitrate: u64,
        programs: &[i32],
    ) -> Candidate {
        Candidate {
            index,
            kind,
            codec: codec.to_owned(),
            height,
            bitrate,
            programs: programs.to_vec(),
        }
    }

    /// Shaped like a YouTube HLS master playlist: two audio renditions and
    /// each resolution once per codec.
    fn hls() -> Vec<Candidate> {
        vec![
            candidate(0, Kind::Audio, "aac", 0, 50_000, &[0, 4]),
            candidate(1, Kind::Audio, "aac", 0, 130_000, &[1, 2, 3, 5]),
            candidate(2, Kind::Video, "h264", 360, 800_000, &[1]),
            candidate(3, Kind::Video, "h264", 720, 4_500_000, &[2]),
            candidate(4, Kind::Video, "h264", 1080, 7_400_000, &[3]),
            candidate(5, Kind::Video, "vp9", 144, 90_000, &[4]),
            candidate(6, Kind::Video, "vp9", 720, 2_500_000, &[5]),
            candidate(7, Kind::Video, "vp9", 2160, 20_000_000, &[5]),
        ]
    }

    #[test]
    fn picks_the_tallest_variant_within_the_limit() {
        assert_eq!(
            choose_video(&hls(), Some(720)),
            Some(3),
            "h264 preferred over vp9"
        );
        assert_eq!(choose_video(&hls(), Some(1000)), Some(3));
        assert_eq!(choose_video(&hls(), Some(1080)), Some(4));
        assert_eq!(choose_video(&hls(), None), Some(7));
        assert_eq!(
            choose_video(&hls(), Some(100)),
            Some(5),
            "falls back to the smallest"
        );
    }

    #[test]
    fn audio_follows_the_video_program() {
        assert_eq!(choose_audio(&hls(), Some(5)), Some(0));
        assert_eq!(choose_audio(&hls(), Some(4)), Some(1));
        // A plain file has no programs: take the best audio there is.
        let file = vec![
            candidate(0, Kind::Video, "h264", 360, 0, &[]),
            candidate(1, Kind::Audio, "aac", 0, 96_000, &[]),
        ];
        assert_eq!(choose_audio(&file, Some(0)), Some(1));
        assert_eq!(choose_audio(&file, None), Some(1));
    }

    fn apply(m: &ColorMatrix, yuv: [f32; 3]) -> [f32; 3] {
        [0, 1, 2].map(|i| m[i][0] * yuv[0] + m[i][1] * yuv[1] + m[i][2] * yuv[2] + m[i][3])
    }

    #[test]
    fn limited_range_black_and_white() {
        let m = color_matrix(Some(ColorSpace::Bt709), Some(ColorRange::Limited), 1080);
        let grey = 128.0 / 255.0;
        for c in apply(&m, [16.0 / 255.0, grey, grey]) {
            assert!(c.abs() < 1e-3, "black came out as {c}");
        }
        for c in apply(&m, [235.0 / 255.0, grey, grey]) {
            assert!((c - 1.0).abs() < 1e-3, "white came out as {c}");
        }
    }

    #[test]
    fn full_range_red() {
        // Pure red in full-range BT.601: Y=Kr, Cb=-Kr/(2(1-Kb)), Cr=0.5.
        let m = color_matrix(Some(ColorSpace::Bt601), Some(ColorRange::Full), 360);
        let offset = 128.0 / 255.0;
        let rgb = apply(&m, [0.299, offset - 0.299 / (2.0 * 0.886), offset + 0.5]);
        assert!(
            (rgb[0] - 1.0).abs() < 1e-2 && rgb[1].abs() < 1e-2 && rgb[2].abs() < 1e-2,
            "{rgb:?}"
        );
    }
}
