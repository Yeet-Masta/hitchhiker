// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright © 2023 Adrian <adrian.eddy at gmail>

use super::*;
use crate::types::VideoProcessingError;
use crate::frame::ffmpeg::{ FfmpegAudioFrame, FfmpegVideoFrame };

use ffmpeg_next::{ codec, format, frame, media, Dictionary, rescale, rescale::Rescale, ffi };
use parking_lot::{ Condvar, Mutex };
use std::collections::VecDeque;
use std::sync::Arc;

pub enum OpenedDecoder {
    Video(ffmpeg_next::decoder::Video),
    Audio(ffmpeg_next::decoder::Audio)
}

struct StreamInfo {
    decoder: Option<OpenedDecoder>,
    info: Stream,
    /// Whether the demuxer was told to drop this stream's packets.
    discarded: bool,
}

/// Packets demuxed ahead of the decoder by a thread of their own.
///
/// Demuxing is where the network waits happen. Done on the decoding thread,
/// every such wait stops the output of frames; done ahead, the decoder has
/// the next seconds of compressed data in memory while the following ones
/// are still being fetched.
struct ReadAhead {
    queue: Mutex<ReadQueue>,
    changed: Condvar,
    /// Compressed bytes to hold before the reader pauses.
    limit: usize,
}

#[derive(Default)]
struct ReadQueue {
    packets: VecDeque<ffmpeg_next::Packet>,
    bytes: usize,
    /// Why reading stopped: end of input, or an error. Cleared by a seek.
    end: Option<ffmpeg_next::Error>,
    stop: bool,
}

impl ReadAhead {
    fn run(self: Arc<Self>, context: Arc<Mutex<format::context::Input>>) {
        let mut errors = 0;
        loop {
            {
                let mut queue = self.queue.lock();
                while !queue.stop && (queue.bytes >= self.limit || queue.end.is_some()) {
                    self.changed.wait(&mut queue);
                }
                if queue.stop { return; }
            }
            // The context lock is held until the packet is queued: a seek,
            // which takes the same lock, then never sees a packet from
            // before it arrive after it emptied the queue.
            let mut context = context.lock();
            let mut packet = ffmpeg_next::Packet::empty();
            let result = packet.read(&mut context);
            let mut queue = self.queue.lock();
            match result {
                Ok(..) => {
                    errors = 0;
                    queue.bytes += packet.size();
                    queue.packets.push_back(packet);
                },
                Err(e) => {
                    errors += 1;
                    if matches!(e, ffmpeg_next::Error::Eof | ffmpeg_next::Error::Exit) || errors > MAX_READ_ERRORS {
                        queue.end = Some(e);
                    }
                },
            }
            drop(queue);
            drop(context);
            self.changed.notify_all();
        }
    }
}

pub struct FfmpegDecoder {
    context: Arc<Mutex<format::context::Input>>,
    reader: Option<Arc<ReadAhead>>,
    current_packet: ffmpeg_next::Packet,

    /// Demuxer reached the end; decoders are being drained.
    packets_ended: bool,
    /// Stream whose decoder may still hold frames from the last packet.
    pending_stream: Option<usize>,
    /// Next stream to drain once `packets_ended` is set.
    drain_index: usize,
    /// Consecutive demuxer errors; reset by every good packet.
    read_errors: u32,

    open_options: DecoderOptions,

    /// Set by `seek` while it waits for the reader thread: makes FFmpeg give
    /// up the network read in progress instead of finishing it first.
    seek_abort: Arc<std::sync::atomic::AtomicBool>,

    stream_state: Vec<StreamInfo>
}

/// Demuxer errors tolerated in a row before `next_frame` gives up.
const MAX_READ_ERRORS: u32 = 10;

impl DecoderInterface for FfmpegDecoder {
    fn streams(&mut self) -> Vec<&mut Stream> {
        self.stream_state.iter_mut().map(|x| &mut x.info).collect()
    }

    /// Seeks to the closest keyframe at or before `timestamp_us`.
    ///
    /// Decoders are flushed, so the next frames returned start at that
    /// keyframe; callers that need an exact position skip frames until the
    /// timestamp they asked for.
    fn seek(&mut self, timestamp_us: i64) -> Result<bool, VideoProcessingError> {
        let timestamp_us = timestamp_us.max(0);

        // Seek by a stream that is actually being decoded, video first. With
        // no stream named FFmpeg picks a default one, which for inputs made
        // of several playlists (HLS with subtitle or alternate renditions)
        // can be one that cannot be seeked at all.
        let reference = self.stream_state.iter()
            .filter(|x| x.info.decode)
            .min_by_key(|x| !matches!(x.info.stream_type, StreamType::Video))
            .map(|x| x.info.index);
        {
            // A read under way (waiting for a segment, say) holds the
            // context; abort it rather than wait. The reader records the
            // abort as the end of input, which the queue reset below undoes.
            self.seek_abort.store(true, std::sync::atomic::Ordering::Relaxed);
            let mut context = self.context.lock();
            self.seek_abort.store(false, std::sync::atomic::Ordering::Relaxed);
            if let Some(reader) = &self.reader {
                let mut queue = reader.queue.lock();
                queue.packets.clear();
                queue.bytes = 0;
                queue.end = None;
            }
            let by_stream = reference.and_then(|index| context.stream(index).map(|s| (index, s.time_base()))).is_some_and(|(index, time_base)| {
                let position = timestamp_us.rescale((1, 1000000), time_base);
                unsafe { ffi::av_seek_frame(context.as_mut_ptr(), index as i32, position, ffi::AVSEEK_FLAG_BACKWARD) >= 0 }
            });
            if !by_stream {
                let position = timestamp_us.rescale((1, 1000000), rescale::TIME_BASE);
                if let Err(e) = context.seek(position, ..position) {
                    log::error!("Failed to seek {:?}", e);
                    return Err(VideoProcessingError::from(e));
                }
            }
        }
        if let Some(reader) = &self.reader { reader.changed.notify_all(); }
        for state in &mut self.stream_state {
            match &mut state.decoder {
                Some(OpenedDecoder::Video(decoder)) => decoder.flush(),
                Some(OpenedDecoder::Audio(decoder)) => decoder.flush(),
                None => { }
            }
        }
        self.current_packet = ffmpeg_next::Packet::empty();
        self.packets_ended = false;
        self.pending_stream = None;
        self.drain_index = 0;
        self.read_errors = 0;
        Ok(true)
    }

    fn duration_us(&self) -> Option<i64> {
        let duration = self.context.lock().duration();
        (duration > 0).then(|| duration.rescale(rescale::TIME_BASE, (1, 1000000)))
    }

    fn get_video_info(&self) -> Result<VideoInfo, VideoProcessingError> {
        let context = self.context.lock();
        let created_at = context.metadata().get("creation_time").and_then(|x| chrono::DateTime::parse_from_rfc3339(x).ok()).map(|x| x.timestamp_millis() as u64 / 1000);
        let metadata = context.metadata().iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>();
        if let Some(stream) = context.streams().best(media::Type::Video) {
            let codec = codec::context::Context::from_parameters(stream.parameters())?;
            let codec_name = codec.id().name().to_ascii_uppercase();
            if let Ok(mut video) = codec.decoder().video() {
                let mut bitrate = video.bit_rate();
                if bitrate == 0 { bitrate = context.bit_rate() as usize; }

                let mut frames = stream.frames() as usize;
                if frames == 0 { frames = (stream.duration() as f64 * f64::from(stream.time_base()) * f64::from(stream.rate())) as usize; }

                let rotation = {
                    let mut theta = 0.0;
                    if let Some(rotate_tag) = stream.metadata().get("rotate") {
                        if let Ok(num) = rotate_tag.parse::<f64>() {
                            theta = num;
                        }
                    }
                    if theta == 0.0 {
                        for side_data in stream.side_data() {
                            if side_data.kind() == codec::packet::side_data::Type::DisplayMatrix {
                                let display_matrix = side_data.data();
                                if display_matrix.len() == 9*4 {
                                    theta = -unsafe { ffi::av_display_rotation_get(display_matrix.as_ptr() as *const i32) };
                                }
                            }
                        }
                    }

                    theta -= 360.0 * (theta / 360.0 + 0.9 / 360.0).floor();
                    theta as i32
                };

                let pixel_format = {
                    let mut pix_fmt = video.format();
                    /*if pix_fmt == ffmpeg_next::format::Pixel::None {
                        let stream_index = stream.index();
                        let mut frame = ffmpeg_next::util::frame::Video::empty();
                        'outer: for (stream, packet) in context.packets() {
                            if stream.index() != stream_index {
                                continue;
                            }
                            video.send_packet(&packet).ok();
                            while video.receive_frame(&mut frame).is_ok() {
                                pix_fmt = frame.format();
                                break 'outer;
                            }
                        }
                        if pix_fmt == ffmpeg_next::format::Pixel::None {
                            video.send_eof().ok();
                            let mut frame = ffmpeg_next::util::frame::Video::empty();
                            if video.receive_frame(&mut frame).is_ok() {
                                pix_fmt = frame.format();
                            }
                        }
                    }*/

                    if pix_fmt == ffmpeg_next::format::Pixel::None {
                        None
                    } else {
                        let desc = unsafe { ffi::av_pix_fmt_desc_get(pix_fmt.into()) };
                        if !desc.is_null() {
                            let desc = unsafe { &*desc };
                            let bit_depth = desc.comp[0].depth as u8;

                            let name_c = unsafe { ffi::av_get_pix_fmt_name(pix_fmt.into()) };
                            let name = if name_c.is_null() {
                                "unknown".to_string()
                            } else {
                                unsafe { std::ffi::CStr::from_ptr(name_c) }.to_string_lossy().into_owned()
                            };

                            if (desc.flags & ffi::AV_PIX_FMT_FLAG_BAYER as u64) != 0 {
                                Some(name.to_ascii_uppercase().replace("BAYER_", "Bayer "))
                            } else if (desc.flags & ffi::AV_PIX_FMT_FLAG_RGB as u64) != 0 {
                                Some(format!("{bit_depth}-bit RGB ({name})"))
                            } else {
                                let chroma = chroma_from_log2(desc.log2_chroma_w as u8, desc.log2_chroma_h as u8);
                                Some(format!("{bit_depth}-bit {chroma} ({name})"))
                            }
                        } else {
                            Some(format!("{pix_fmt:?}").into())
                        }
                    }
                };

                // Matroska/WebM streams carry no per-stream duration; use the container's.
                let duration_ms = if stream.duration() > 0 {
                    stream.duration() as f64 * f64::from(stream.time_base()) * 1000.0
                } else {
                    if context.duration() > 0 { context.duration() as f64 * f64::from(rescale::TIME_BASE) * 1000.0 } else { 0.0 }
                };

                return Ok(VideoInfo {
                    duration_ms,
                    frame_count: frames,
                    fps: f64::from(stream.rate()), // or avg_frame_rate?
                    width: video.width(),
                    height: video.height(),
                    bitrate: bitrate as f64 / 1024.0 / 1024.0,
                    rotation,
                    codec: Some(codec_name),
                    pixel_format: pixel_format,
                    created_at,
                    metadata
                });
            }
        }
        Err(ffmpeg_next::Error::StreamNotFound.into())
    }

    /// Returns the next decoded frame of any stream that has `decode` set,
    /// or `None` once every decoder has been drained.
    ///
    /// Packets of streams that are not decoded are skipped silently.
    fn next_frame(&mut self) -> Result<Option<Frame>, VideoProcessingError> {
        loop {
            // A decoder can hold several frames per packet: empty it first.
            if let Some(index) = self.pending_stream {
                match self.receive_frame(index) {
                    Some(frame) => return Ok(Some(frame)),
                    None => self.pending_stream = None,
                }
            }

            if self.packets_ended {
                while self.drain_index < self.stream_state.len() {
                    match self.receive_frame(self.drain_index) {
                        Some(frame) => return Ok(Some(frame)),
                        None => self.drain_index += 1,
                    }
                }
                return Ok(None);
            }

            self.sync_discard();
            match self.read_packet() {
                Ok(..) => self.read_errors = 0,
                Err(ffmpeg_next::Error::Eof) => {
                    self.packets_ended = true;
                    self.drain_index = 0;
                    for state in &mut self.stream_state {
                        // A decoder that already saw EOF reports an error here; that is fine.
                        let _ = match &mut state.decoder {
                            Some(OpenedDecoder::Video(decoder)) => decoder.send_eof(),
                            Some(OpenedDecoder::Audio(decoder)) => decoder.send_eof(),
                            None => Ok(()),
                        };
                    }
                    continue;
                },
                Err(ffmpeg_next::Error::Exit) => return Err(ffmpeg_next::Error::Exit.into()),
                Err(e) => {
                    log::error!("FFmpeg error {e:?}");
                    self.read_errors += 1;
                    if self.read_errors > MAX_READ_ERRORS {
                        return Err(e.into());
                    }
                    continue;
                },
            }

            let index = self.current_packet.stream();
            if index >= self.stream_state.len() || !self.stream_state[index].info.decode {
                continue;
            }
            if self.stream_state[index].decoder.is_none() {
                self.stream_state[index].decoder = self.open_decoder(index)?;
            }

            let time_base = self.stream_state[index].info.time_base;
            let time_base = ffmpeg_next::Rational::new(time_base.0, time_base.1);
            self.current_packet.rescale_ts(time_base, (1, 1000000)); // rescale to microseconds

            let sent = match self.stream_state[index].decoder.as_mut() {
                Some(OpenedDecoder::Video(decoder)) => decoder.send_packet(&self.current_packet),
                Some(OpenedDecoder::Audio(decoder)) => decoder.send_packet(&self.current_packet),
                None => continue, // not an audio or video stream
            };
            match sent {
                Ok(()) => { },
                // One damaged packet (common right after a seek or on a lossy
                // network stream) must not end playback.
                Err(ffmpeg_next::Error::InvalidData) => log::warn!("Skipping undecodable packet in stream {index}"),
                Err(e) => {
                    log::error!("Decode error: {:?}", e);
                    return Err(e.into());
                }
            }
            self.pending_stream = Some(index);
        }
    }
}

impl FfmpegDecoder {
    fn open_decoder(&mut self, index: usize) -> Result<Option<OpenedDecoder>, VideoProcessingError> {
        let context = self.context.lock();
        let Some(stream) = context.stream(index) else { return Ok(None) };
        let mut ctx = codec::context::Context::from_parameters(stream.parameters())?;
        Ok(match stream.parameters().medium() {
            media::Type::Video => {
                let codec = ffmpeg_next::decoder::find(ctx.id()).ok_or(VideoProcessingError::DecoderNotFound)?;

                let mut hardware = false;
                if let Some(gpu_index) = self.open_options.gpu_index {
                    let hwaccel_device = self.open_options.custom_options.get("hwaccel_device").cloned();

                    let hw = crate::support::ffmpeg_hw::init_device_for_decoding(gpu_index, unsafe { codec.as_ptr() }, &mut ctx, hwaccel_device.as_deref())?;
                    hardware = hw.1 != ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_NONE;
                }

                // A hardware decoder does the work itself; frame threads on
                // top of it only add delay and surfaces held in GPU memory.
                // In software, "threads" = 0 lets FFmpeg pick one per core.
                let count = if hardware { 1 } else { self.open_options.custom_options.get("threads").and_then(|x| x.parse::<usize>().ok()).unwrap_or(3) };
                ctx.set_threading(ffmpeg_next::threading::Config { kind: ffmpeg_next::threading::Type::Frame, count });

                Some(OpenedDecoder::Video(ctx.decoder().open_as(codec).and_then(|o| o.video())?))
            },
            media::Type::Audio => Some(OpenedDecoder::Audio(ctx.decoder().audio()?)),
            _ => None
        })
    }

    /// Tells the demuxer which streams nobody wants. For HLS and DASH this
    /// is what keeps FFmpeg from downloading every variant at once.
    fn sync_discard(&mut self) {
        // Checked before every packet, so stay off the context lock (which
        // the read-ahead thread holds while it waits for the network)
        // unless something actually changed.
        if self.stream_state.iter().all(|state| state.discarded != state.info.decode) { return; }
        let mut context = self.context.lock();
        for (index, state) in self.stream_state.iter_mut().enumerate() {
            let discard = !state.info.decode;
            if state.discarded == discard { continue; }
            state.discarded = discard;
            if let Some(mut stream) = context.stream_mut(index) {
                unsafe {
                    (*stream.as_mut_ptr()).discard = if discard { ffi::AVDiscard::AVDISCARD_ALL } else { ffi::AVDiscard::AVDISCARD_DEFAULT };
                }
            }
        }
    }

    /// Puts the next packet of the input into `current_packet`.
    fn read_packet(&mut self) -> Result<(), ffmpeg_next::Error> {
        let Some(reader) = &self.reader else {
            return self.current_packet.read(&mut self.context.lock());
        };
        let mut queue = reader.queue.lock();
        loop {
            if let Some(packet) = queue.packets.pop_front() {
                queue.bytes -= packet.size();
                drop(queue);
                reader.changed.notify_all();
                self.current_packet = packet;
                return Ok(());
            }
            if let Some(end) = queue.end { return Err(end); }
            if self.open_options.interrupt.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)) {
                return Err(ffmpeg_next::Error::Exit);
            }
            reader.changed.wait_for(&mut queue, std::time::Duration::from_millis(50));
        }
    }

    fn receive_frame(&mut self, index: usize) -> Option<Frame> {
        let mut frame = unsafe { ffmpeg_next::Frame::empty() };
        match self.stream_state.get_mut(index)?.decoder.as_mut()? {
            OpenedDecoder::Video(decoder) => {
                decoder.receive_frame(&mut frame).ok()?;
                Some(Frame::Video(FfmpegVideoFrame { avframe: frame::Video::from(frame), swframe: None }.into()))
            },
            OpenedDecoder::Audio(decoder) => {
                decoder.receive_frame(&mut frame).ok()?;
                Some(Frame::Audio(FfmpegAudioFrame { avframe: frame::Audio::from(frame) }.into()))
            },
        }
    }

    pub fn new<'a>(input: IoType<'a>, filename: Option<&str>, options: DecoderOptions) -> Result<Self, VideoProcessingError> {
        use format::{ context::StreamIo, input_from_stream };
        use std::io::Cursor;

        ffmpeg_next::init()?;

        // Options meant for this crate rather than for FFmpeg's demuxer.
        const OWN_OPTIONS: &[&str] = &["filename", "threads", "hwaccel_device"];

        let seek_abort = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut options_avdict = Dictionary::new();
        for (k, v) in &options.custom_options {
            if !OWN_OPTIONS.contains(&k.as_str()) { options_avdict.set(k, v); }
        }

        let input_context = match input {
            IoType::FileOrUrl(mut s) => {
                if s.starts_with("fd:") {
                    options_avdict.set("fd", &s[3..]);
                    s = std::borrow::Cow::Borrowed("fd:");
                }
                // Lets the caller abort blocking network I/O (open, read,
                // seek), and a seek abort a read in progress.
                let flag = options.interrupt.clone();
                let seek_abort = seek_abort.clone();
                format::input_with_interrupt_and_dictionary(
                    std::path::Path::new(s.as_ref()),
                    move || {
                        seek_abort.load(std::sync::atomic::Ordering::Relaxed)
                            || flag.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed))
                    },
                    options_avdict
                )?
            },
            IoType::Bytes(m)                           => { input_from_stream(StreamIo::from_read_seek(Cursor::new(m))?, filename, Some(options_avdict))? },
            IoType::ReadStream          { stream, .. } => { input_from_stream(StreamIo::from_read(stream)?,              filename, Some(options_avdict))? },
            IoType::ReadSeekStream      { stream, .. } => { input_from_stream(StreamIo::from_read_seek(stream)?,         filename, Some(options_avdict))? },
            IoType::WriteStream         { stream, .. } => { input_from_stream(StreamIo::from_write(stream)?,             filename, Some(options_avdict))? },
            IoType::WriteSeekStream     { stream, .. } => { input_from_stream(StreamIo::from_write_seek(stream)?,        filename, Some(options_avdict))? },
            _ => {
                log::error!("Unknown input");
                return Err(VideoProcessingError::DecoderNotFound);
            }
        };

        // format::context::input::dump(&input_context, 0, Some(path));

        let mut stream_state = Vec::new();

        for (i, stream) in input_context.streams().enumerate() {
            let medium = stream.parameters().medium();
            let stream_type = match medium {
                media::Type::Video => StreamType::Video,
                media::Type::Audio => StreamType::Audio,
                media::Type::Subtitle => StreamType::Subtitle,
                _ => StreamType::Other,
            };

            let avg_fps = stream.avg_frame_rate();
            let rate = stream.rate();
            let time_base = stream.time_base();

            let parameters = stream.parameters();
            let mut details = StreamDetails {
                codec: (parameters.id() != codec::Id::None).then(|| parameters.id().name().to_string()),
                ..Default::default()
            };
            unsafe {
                let raw = &*parameters.as_ptr();
                details.width = raw.width.max(0) as u32;
                details.height = raw.height.max(0) as u32;
                details.bitrate = raw.bit_rate.max(0) as u64;
                details.sample_rate = raw.sample_rate.max(0) as u32;
                details.channels = raw.ch_layout.nb_channels.max(0) as u16;
            }
            // HLS reports a variant's bitrate as stream metadata only.
            if details.bitrate == 0 {
                details.bitrate = stream.metadata().get("variant_bitrate").and_then(|x| x.parse().ok()).unwrap_or(0);
            }

            stream_state.push(StreamInfo {
                decoder: None,
                discarded: false,
                info: Stream {
                    stream_type,
                    index: i,
                    avg_frame_rate: Rational(avg_fps.0, avg_fps.1),
                    rate:           Rational(rate.0, rate.1),
                    time_base:      Rational(time_base.0, time_base.1),
                    details,

                    decode: true,
                }
            });
        }

        unsafe {
            let raw = &*input_context.as_ptr();
            for p in 0..raw.nb_programs as usize {
                let program = &**raw.programs.add(p);
                for s in 0..program.nb_stream_indexes as usize {
                    let index = *program.stream_index.add(s) as usize;
                    if let Some(state) = stream_state.get_mut(index) {
                        state.info.details.programs.push(program.id);
                    }
                }
            }
        }

        let context = Arc::new(Mutex::new(input_context));
        let reader = options.read_ahead_bytes.filter(|bytes| *bytes > 0).map(|limit| {
            let reader = Arc::new(ReadAhead { queue: Mutex::default(), changed: Condvar::new(), limit });
            let (worker, context) = (reader.clone(), context.clone());
            // Detached: it ends when the decoder is dropped (see `Drop`).
            if let Err(e) = std::thread::Builder::new().name("gpu-video-read".into()).spawn(move || worker.run(context)) {
                log::error!("Failed to start the read-ahead thread: {e}");
            }
            reader
        });

        Ok(Self {
            context,
            reader,
            current_packet: ffmpeg_next::Packet::empty(),

            packets_ended: false,
            pending_stream: None,
            drain_index: 0,
            read_errors: 0,
            open_options: options,
            seek_abort,

            stream_state
        })
    }
}

impl Drop for FfmpegDecoder {
    fn drop(&mut self) {
        if let Some(reader) = &self.reader {
            reader.queue.lock().stop = true;
            reader.changed.notify_all();
        }
    }
}

fn chroma_from_log2(cw: u8, ch: u8) -> String {
    match (cw, ch) {
        (0, 0) => "4:4:4".to_string(),
        (1, 0) => "4:2:2".to_string(),
        (1, 1) => "4:2:0".to_string(),
        (2, 0) => "4:1:1".to_string(),
        (2, 1) => "4:1:0".to_string(),
        _ => format!("unknown (log2_chroma_w={cw}, log2_chroma_h={ch})"),
    }
}
