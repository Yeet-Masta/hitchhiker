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
    /// Compressed bytes to hold before the reader pauses; also how much
    /// already decoded data is kept for seeking back.
    limit: usize,
    /// Each stream's time base, to turn packet timestamps into microseconds.
    time_bases: Vec<ffmpeg_next::Rational>,
    /// Where [`ReadQueue::until_us`] is published for other threads.
    buffered: Option<Arc<std::sync::atomic::AtomicI64>>,
    /// The flags FFmpeg's interrupt callback checks: the caller's (the
    /// decoder is being closed) and a seek's.
    interrupt: Option<Arc<std::sync::atomic::AtomicBool>>,
    seek_abort: Arc<std::sync::atomic::AtomicBool>,
    /// The input is FFmpeg's HLS demuxer, which must not read on after an
    /// error (see `run`).
    hls: bool,
}

/// A packet in memory.
struct Queued {
    packet: ffmpeg_next::Packet,
    /// Timestamps already in microseconds: a decoded packet put back by a
    /// seek. Packets from the demuxer are in their stream's time base.
    us: bool,
}

impl Queued {
    fn pts_us(&self, time_bases: &[ffmpeg_next::Rational]) -> Option<i64> {
        let ts = self.packet.pts().or(self.packet.dts())?;
        if self.us { return Some(ts); }
        Some(ts.rescale(*time_bases.get(self.packet.stream())?, (1, 1000000)))
    }
}

#[derive(Default)]
struct ReadQueue {
    /// Demuxed and not yet decoded, in input order.
    packets: VecDeque<Queued>,
    bytes: usize,
    /// Packets already decoded, oldest first, directly before `packets` in
    /// the input. A seek that lands in `history` or `packets` starts from
    /// memory instead of fetching the input again.
    history: VecDeque<Queued>,
    history_bytes: usize,
    /// Latest timestamp in memory, microseconds.
    until_us: i64,
    /// Why reading stopped: end of input, or an error. Cleared by a seek.
    end: Option<ffmpeg_next::Error>,
    stop: bool,
    /// A seek waits for the context: start no new read until it is done.
    seek_pending: bool,
    /// Per stream, the timestamp of the last packet queued (microseconds).
    last_us: Vec<i64>,
    /// After the reader moved the input back to recover from an error: per
    /// stream, packets up to this timestamp are already queued and dropped.
    skip_through: Option<Vec<i64>>,
}

impl ReadQueue {
    /// Moves packets from `packets` and `history` so that `packets` starts
    /// at the last keyframe of `stream` at or before `timestamp_us`. Returns
    /// whether memory covers that position; if not, nothing moves.
    fn rewind_to(&mut self, stream: usize, timestamp_us: i64, time_bases: &[ffmpeg_next::Rational]) -> bool {
        let at_end = matches!(self.end, Some(ffmpeg_next::Error::Eof));
        let covered = at_end || self.history.iter().chain(&self.packets).any(|entry| {
            entry.packet.stream() == stream && entry.pts_us(time_bases).is_some_and(|t| t >= timestamp_us)
        });
        if !covered { return false; }
        let start = self.history.iter().chain(&self.packets).enumerate()
            .filter(|(_, entry)| {
                entry.packet.stream() == stream && entry.packet.is_key()
                    && entry.pts_us(time_bases).is_some_and(|t| t <= timestamp_us)
            })
            .map(|(index, _)| index)
            .last();
        let Some(start) = start else { return false };

        let mut all = std::mem::take(&mut self.history);
        all.extend(self.packets.drain(..));
        self.packets = all.split_off(start);
        self.history = all;
        self.bytes = self.packets.iter().map(|entry| entry.packet.size()).sum();
        self.history_bytes = self.history.iter().map(|entry| entry.packet.size()).sum();
        true
    }

    /// Drops the oldest decoded packets beyond `limit` bytes.
    fn trim_history(&mut self, limit: usize) {
        while self.history_bytes > limit {
            let Some(entry) = self.history.pop_front() else { break };
            self.history_bytes -= entry.packet.size();
        }
    }
}

impl ReadAhead {
    /// The decoder's owner is closing it: its interrupt flag is set.
    fn closing(&self) -> bool {
        self.interrupt.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed))
    }

    fn publish(&self, queue: &ReadQueue) {
        if let Some(buffered) = &self.buffered {
            let until = if matches!(queue.end, Some(ffmpeg_next::Error::Eof)) { i64::MAX } else { queue.until_us };
            buffered.store(until, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn run(self: Arc<Self>, context: Arc<Mutex<format::context::Input>>) {
        let mut errors = 0;
        loop {
            {
                let mut queue = self.queue.lock();
                while !queue.stop && (queue.bytes >= self.limit || queue.end.is_some() || queue.seek_pending) {
                    self.changed.wait(&mut queue);
                }
                if queue.stop || self.closing() { return; }
            }
            // The context lock is held until the packet is queued: a seek,
            // which takes the same lock, then never sees a packet from
            // before it arrive after it emptied the queue.
            let mut context = context.lock();
            let mut packet = ffmpeg_next::Packet::empty();
            let result = packet.read(&mut context);
            // A read broken off by the interrupt callback can leave the
            // demuxer unable to read on: FFmpeg 9.1's HLS demuxer then fails
            // `av_assert0(v->input)` on the next read and aborts the whole
            // process. And the error such a read returns is not always
            // AVERROR_EXIT. So after an interrupted read, read nothing more:
            // the decoder is closing, or a seek (which resets the demuxer)
            // is about to start the reader again.
            // The read may even have returned a packet: the HLS demuxer hands
            // on what its sub-demuxer still had buffered. Closing means no
            // read ever again; a seek's abort, none before the seek.
            if self.closing() {
                self.queue.lock().end = Some(ffmpeg_next::Error::Exit);
                self.changed.notify_all();
                return;
            }
            let interrupted = result.is_err() && self.seek_abort.load(std::sync::atomic::Ordering::Relaxed);
            let mut queue = self.queue.lock();
            if interrupted {
                queue.end = Some(ffmpeg_next::Error::Exit);
                drop(queue);
                drop(context);
                self.changed.notify_all();
                continue;
            }
            match result {
                Ok(..) => {
                    errors = 0;
                    let entry = Queued { packet, us: false };
                    let stream = entry.packet.stream();
                    let pts = entry.pts_us(&self.time_bases);
                    // Re-read after recovering from an error: already queued.
                    if let Some(skip) = &mut queue.skip_through {
                        let through = skip.get(stream).copied().unwrap_or(i64::MIN);
                        if pts.is_some_and(|t| t <= through) {
                            drop(queue);
                            drop(context);
                            continue;
                        }
                        if let Some(through) = skip.get_mut(stream) { *through = i64::MIN; }
                        if skip.iter().all(|t| *t == i64::MIN) { queue.skip_through = None; }
                    }
                    if let Some(t) = pts {
                        queue.until_us = queue.until_us.max(t);
                        if queue.last_us.len() <= stream { queue.last_us.resize(stream + 1, i64::MIN); }
                        queue.last_us[stream] = queue.last_us[stream].max(t);
                    }
                    queue.bytes += entry.packet.size();
                    queue.packets.push_back(entry);
                },
                Err(e) => {
                    errors += 1;
                    if matches!(e, ffmpeg_next::Error::Eof | ffmpeg_next::Error::Exit) || errors > MAX_READ_ERRORS {
                        queue.end = Some(e);
                    } else if self.hls {
                        // A failed read (a dropped connection, say) can leave
                        // FFmpeg 9.1's HLS demuxer in a state where the next
                        // read fails `av_assert0(v->input)` and aborts the
                        // process. A seek resets it: go back to the earliest
                        // stream's last queued packet and drop what was
                        // already queued as it comes again.
                        let resume = queue.last_us.iter().copied().filter(|t| *t > i64::MIN).min();
                        let target = resume.unwrap_or(0);
                        log::warn!("reading the input failed ({e}); reopening it at {:.1} s", target as f64 / 1e6);
                        let position = target.rescale((1, 1000000), rescale::TIME_BASE);
                        match context.seek(position, ..position + 1) {
                            Ok(()) => queue.skip_through = resume.map(|_| queue.last_us.clone()),
                            Err(seek_error) => queue.end = Some(seek_error),
                        }
                    }
                },
            }
            self.publish(&queue);
            drop(queue);
            drop(context);
            self.changed.notify_all();
        }
    }
}

pub struct FfmpegDecoder {
    context: Arc<Mutex<format::context::Input>>,
    reader: Option<Arc<ReadAhead>>,
    /// Whether `reader`'s thread runs. It starts with the first read, not
    /// at open: a seek before then (a start position) moves the input
    /// before anything is fetched, instead of breaking off a download from
    /// the start, which can leave an HLS connection stuck.
    reader_started: bool,
    current_packet: ffmpeg_next::Packet,
    /// `current_packet`'s timestamps are already in microseconds.
    current_us: bool,

    /// Demuxer reached the end; decoders are being drained.
    packets_ended: bool,
    /// Stream whose decoder may still hold frames from the last packet.
    pending_stream: Option<usize>,
    /// Next stream to drain once `packets_ended` is set.
    drain_index: usize,
    /// Consecutive demuxer errors; reset by every good packet.
    read_errors: u32,
    /// Consecutive packets the decoder refused as damaged; reset by every
    /// packet it takes.
    skipped_packets: u32,
    /// `current_packet` is to be sent again, not replaced by the next one:
    /// the decoder was full (EAGAIN), or it was reopened in software.
    resend: bool,
    /// A stream whose decoder was reopened in software after the hardware
    /// one failed: its packets are dropped until the next keyframe.
    await_keyframe: Option<usize>,

    open_options: DecoderOptions,

    /// Set by `seek` while it waits for the reader thread: makes FFmpeg give
    /// up the network read in progress instead of finishing it first.
    seek_abort: Arc<std::sync::atomic::AtomicBool>,

    stream_state: Vec<StreamInfo>,

    /// For an HLS media playlist: where each segment starts, microseconds,
    /// as FFmpeg's HLS demuxer counts them. See `seek`.
    hls_segments: Vec<i64>,
    /// The segment times, while they are still being fetched.
    hls_segments_pending: Option<std::sync::mpsc::Receiver<Vec<i64>>>,
}

/// Longest the open waits for an HLS playlist's segment times, fetched
/// alongside it. The first seek (a start position) needs them: without
/// them it lands a segment late, and starts on YouTube stalled. The wait
/// ends early when the decoder is interrupted.
const SEGMENTS_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// Demuxer errors tolerated in a row before `next_frame` gives up.
const MAX_READ_ERRORS: u32 = 10;
/// Damaged packets skipped in a row before `next_frame` gives up: a decoder
/// that refuses everything would otherwise leave a still picture for good.
const MAX_SKIPPED_PACKETS: u32 = 240;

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

        // Within what is already in memory (just ahead, or just behind):
        // restart the decoders there and leave the input where it is.
        if let (Some(reader), Some(reference)) = (&self.reader, reference) {
            let mut queue = reader.queue.lock();
            if queue.rewind_to(reference, timestamp_us, &reader.time_bases) {
                queue.trim_history(reader.limit);
                reader.publish(&queue);
                drop(queue);
                reader.changed.notify_all();
                self.reset_decoding();
                return Ok(true);
            }
        }
        {
            // A read under way holds the context. While data flows it ends
            // within milliseconds: let it, and keep the reader from starting
            // another. Breaking off a read mid-transfer leaves the TLS
            // connection broken, and FFmpeg 9.1's HLS demuxer can then fail
            // `av_assert0(v->input)` and abort the whole process. Only a read
            // stuck waiting on the network for seconds is aborted. The reader
            // records the abort as the end of input, which the queue reset
            // below undoes.
            if let Some(reader) = &self.reader { reader.queue.lock().seek_pending = true; }
            let mut context = match self.context.try_lock_for(std::time::Duration::from_secs(3)) {
                Some(context) => context,
                None => {
                    self.seek_abort.store(true, std::sync::atomic::Ordering::Relaxed);
                    self.context.lock()
                },
            };
            self.seek_abort.store(false, std::sync::atomic::Ordering::Relaxed);
            // FFmpeg's HLS demuxer seeks to the segment holding the target,
            // then drops every packet before the first keyframe at or after
            // it. YouTube's segments hold one keyframe, at their start, so a
            // seek to the target itself fetches and throws away the rest of
            // its segment (seconds at 4K) and lands on the next one. Asked
            // for the segment's start, the first packet is its keyframe;
            // callers decode on from there to the exact frame.
            if self.hls_segments.is_empty() {
                if let Some(segments) = self.hls_segments_pending.as_ref().and_then(|rx| rx.try_recv().ok()) {
                    self.hls_segments = segments;
                }
            }
            let video = reference.is_some_and(|index| matches!(self.stream_state[index].info.stream_type, StreamType::Video));
            let segment_start = video.then(|| segment_start(&self.hls_segments, timestamp_us)).flatten();
            let by_stream = reference.and_then(|index| context.stream(index).map(|s| (index, s.time_base()))).is_some_and(|(index, time_base)| {
                let position = match segment_start {
                    // Rounded up, so that FFmpeg's rounding down back to
                    // microseconds still lands in this segment.
                    Some(start) => unsafe { ffi::av_rescale_rnd(start, time_base.denominator() as i64, 1000000 * time_base.numerator() as i64, ffi::AVRounding::AV_ROUND_UP) },
                    None => timestamp_us.rescale((1, 1000000), time_base),
                };
                unsafe { ffi::av_seek_frame(context.as_mut_ptr(), index as i32, position, ffi::AVSEEK_FLAG_BACKWARD) >= 0 }
            });
            let seeked = if by_stream {
                Ok(())
            } else {
                let position = timestamp_us.rescale((1, 1000000), rescale::TIME_BASE);
                context.seek(position, ..position)
            };
            // The queue is emptied only once the input has moved. A seek
            // that fails (a dropped connection, an expired URL, a live
            // stream) leaves the input where it was, so what is buffered
            // still follows on from the packet being decoded: keep it, and
            // keep the decoders as they are.
            if let Some(reader) = &self.reader {
                let mut queue = reader.queue.lock();
                queue.seek_pending = false;
                if seeked.is_ok() {
                    queue.packets.clear();
                    queue.bytes = 0;
                    queue.history.clear();
                    queue.history_bytes = 0;
                    queue.end = None;
                    queue.last_us.clear();
                    queue.skip_through = None;
                    queue.until_us = timestamp_us;
                }
                reader.publish(&queue);
            }
            if let Err(e) = seeked {
                log::error!("Failed to seek {:?}", e);
                // The reader sleeps until told the seek is over, whatever
                // its outcome. Left asleep, it never reads again and
                // playback waits on Buffering for good.
                if let Some(reader) = &self.reader { reader.changed.notify_all(); }
                return Err(VideoProcessingError::from(e));
            }
        }
        if let Some(reader) = &self.reader { reader.changed.notify_all(); }
        self.reset_decoding();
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

            let resending = std::mem::take(&mut self.resend);
            if !resending {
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
                    // `read_packet` was woken (see `DecoderOptions::wake`).
                    Err(ffmpeg_next::Error::Other { errno: ffmpeg_next::util::error::EAGAIN }) => return Err(VideoProcessingError::Woken),
                    Err(e) => {
                        log::error!("FFmpeg error {e:?}");
                        self.read_errors += 1;
                        if self.read_errors > MAX_READ_ERRORS {
                            return Err(e.into());
                        }
                        continue;
                    },
                }
            }

            let index = self.current_packet.stream();
            if index >= self.stream_state.len() || !self.stream_state[index].info.decode {
                continue;
            }
            if self.stream_state[index].decoder.is_none() {
                self.stream_state[index].decoder = self.open_decoder(index)?;
            }
            if self.await_keyframe == Some(index) {
                if !self.current_packet.is_key() {
                    self.retire_packet();
                    continue;
                }
                self.await_keyframe = None;
            }

            let time_base = self.stream_state[index].info.time_base;
            let time_base = ffmpeg_next::Rational::new(time_base.0, time_base.1);
            if !self.current_us {
                self.current_packet.rescale_ts(time_base, (1, 1000000)); // rescale to microseconds
                self.current_us = true;
            }

            let sent = match self.stream_state[index].decoder.as_mut() {
                Some(OpenedDecoder::Video(decoder)) => decoder.send_packet(&self.current_packet),
                Some(OpenedDecoder::Audio(decoder)) => decoder.send_packet(&self.current_packet),
                None => continue, // not an audio or video stream
            };
            let video = matches!(self.stream_state[index].info.stream_type, StreamType::Video);
            match sent {
                Ok(()) => self.skipped_packets = 0,
                // The decoder holds frames it must hand out before it takes
                // more: take them, then send this packet again. Once only,
                // so a decoder stuck in that state cannot loop for good.
                Err(ffmpeg_next::Error::Other { errno: ffmpeg_next::util::error::EAGAIN }) if !resending => {
                    self.resend = true;
                    self.pending_stream = Some(index);
                    continue;
                },
                // One damaged packet (common right after a seek or on a lossy
                // network stream) must not end playback. Endless ones must.
                Err(ffmpeg_next::Error::InvalidData) => {
                    log::warn!("Skipping undecodable packet in stream {index}");
                    self.skipped_packets += 1;
                    if self.skipped_packets > MAX_SKIPPED_PACKETS {
                        log::error!("{} undecodable packets in a row in stream {index}", self.skipped_packets);
                        return Err(ffmpeg_next::Error::InvalidData.into());
                    }
                },
                // A hardware decoder that fails (a driver error, a lost or
                // reset device, a profile the card cannot do, such as AV1 on
                // cards without it) is replaced by a software one, which
                // carries on from here: the read-ahead, the position and the
                // sound stay as they are, instead of playback ending.
                Err(e) if video && self.open_options.gpu_index.is_some() => {
                    log::warn!("the hardware decoder failed ({e:?}); decoding in software from here");
                    self.open_options.gpu_index = None;
                    self.stream_state[index].decoder = None;
                    if self.current_packet.is_key() {
                        self.resend = true;
                    } else {
                        // Frames that refer to earlier ones cannot be decoded
                        // by a fresh decoder: wait for the next keyframe.
                        self.await_keyframe = Some(index);
                        self.retire_packet();
                    }
                    continue;
                },
                Err(e) => {
                    log::error!("Decode error: {:?}", e);
                    return Err(e.into());
                }
            }
            self.retire_packet();
            self.pending_stream = Some(index);
        }
    }
}

impl FfmpegDecoder {
    /// Flushes the decoders after a seek; the next frames start afresh.
    fn reset_decoding(&mut self) {
        for state in &mut self.stream_state {
            match &mut state.decoder {
                Some(OpenedDecoder::Video(decoder)) => decoder.flush(),
                Some(OpenedDecoder::Audio(decoder)) => decoder.flush(),
                None => { }
            }
        }
        self.current_packet = ffmpeg_next::Packet::empty();
        self.current_us = false;
        self.packets_ended = false;
        self.pending_stream = None;
        self.drain_index = 0;
        self.read_errors = 0;
        self.skipped_packets = 0;
        self.resend = false;
        self.await_keyframe = None;
    }

    fn start_reader(&mut self) {
        if std::mem::replace(&mut self.reader_started, true) { return; }
        let Some(reader) = &self.reader else { return };
        let (worker, context) = (reader.clone(), self.context.clone());
        // Detached: it ends when the decoder is dropped (see `Drop`).
        if let Err(e) = std::thread::Builder::new().name("gpu-video-read".into()).spawn(move || worker.run(context)) {
            // Waiting on a queue nobody fills would hang for good: read
            // each packet when it is wanted instead.
            log::error!("Failed to start the read-ahead thread: {e}; reading without it");
            self.reader = None;
        }
    }

    /// Keeps the packet just sent to a decoder, for seeking back.
    fn retire_packet(&mut self) {
        let Some(reader) = &self.reader else { return };
        let packet = std::mem::replace(&mut self.current_packet, ffmpeg_next::Packet::empty());
        let mut queue = reader.queue.lock();
        queue.history_bytes += packet.size();
        queue.history.push_back(Queued { packet, us: self.current_us });
        queue.trim_history(reader.limit);
    }

    fn open_decoder(&mut self, index: usize) -> Result<Option<OpenedDecoder>, VideoProcessingError> {
        let context = self.context.lock();
        let Some(stream) = context.stream(index) else { return Ok(None) };
        let mut ctx = codec::context::Context::from_parameters(stream.parameters())?;
        Ok(match stream.parameters().medium() {
            media::Type::Video => {
                let default_codec = ffmpeg_next::decoder::find(ctx.id()).ok_or(VideoProcessingError::DecoderNotFound)?;
                let mut codec = default_codec;

                let mut hardware = false;
                if let Some(gpu_index) = self.open_options.gpu_index {
                    let own = |key: &str| self.open_options.custom_options.get(key).map(String::as_str);

                    // FFmpeg's first decoder for a codec may have no hardware
                    // path at all: for AV1 it is libdav1d, so AV1 always
                    // decoded on the CPU. Take the codec's decoder that can
                    // use a hardware device instead (FFmpeg's own `av1`).
                    if !has_hw_device_config(unsafe { codec.as_ptr() }) {
                        if let Some(capable) = hardware_capable_decoder(ctx.id()) {
                            log::debug!("using the {} decoder instead of {}, for hardware decoding", capable.name(), codec.name());
                            codec = capable;
                        }
                    }

                    let hw = crate::support::ffmpeg_hw::init_device_for_decoding(gpu_index, unsafe { codec.as_ptr() }, &mut ctx, own("hwaccel_device"), own("hwaccel"), own("hwaccel_options"))?;
                    hardware = hw.1 != ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_NONE;
                    // Such a decoder may decode nothing without hardware
                    // (FFmpeg's `av1` cannot): back to the default one.
                    if !hardware {
                        codec = default_codec;
                    }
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
        self.start_reader();
        let Some(reader) = &self.reader else {
            self.current_us = false;
            return self.current_packet.read(&mut self.context.lock());
        };
        let mut queue = reader.queue.lock();
        loop {
            if let Some(entry) = queue.packets.pop_front() {
                queue.bytes -= entry.packet.size();
                drop(queue);
                reader.changed.notify_all();
                self.current_packet = entry.packet;
                self.current_us = entry.us;
                return Ok(());
            }
            if let Some(end) = queue.end { return Err(end); }
            if self.open_options.interrupt.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)) {
                return Err(ffmpeg_next::Error::Exit);
            }
            if self.open_options.wake.as_ref().is_some_and(|flag| flag.swap(false, std::sync::atomic::Ordering::AcqRel)) {
                return Err(ffmpeg_next::Error::Other { errno: ffmpeg_next::util::error::EAGAIN });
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
        const OWN_OPTIONS: &[&str] = &["filename", "threads", "hwaccel_device", "hwaccel", "hwaccel_options"];

        let seek_abort = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut options_avdict = Dictionary::new();
        for (k, v) in &options.custom_options {
            if !OWN_OPTIONS.contains(&k.as_str()) { options_avdict.set(k, v); }
        }

        // An HLS media playlist is read a second time, alongside FFmpeg's
        // own open, for its segment times (see `seek`).
        let segments_fetch = match &input {
            IoType::FileOrUrl(url) if (url.starts_with("http://") || url.starts_with("https://")) && url.contains(".m3u8") => {
                let url = url.to_string();
                let http_options: Vec<(String, String)> = options.custom_options.iter()
                    .filter(|(k, _)| !OWN_OPTIONS.contains(&k.as_str()))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                let interrupt = options.interrupt.clone();
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::Builder::new().name("gpu-video-playlist".into())
                    .spawn(move || {
                        if let Some(segments) = read_url(&url, &http_options, interrupt).and_then(|text| hls_segment_starts(&String::from_utf8_lossy(&text))) {
                            let _ = tx.send(segments);
                        }
                    })
                    .ok()
                    .map(|_| rx)
            },
            _ => None,
        };

        let mut input_context = match input {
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

        let hls = input_context.format().name() == "hls";
        if hls {
            // Every segment and playlist reload goes through `io_open`.
            // FFmpeg 9.1's own gives up on a segment at once while the
            // network is down, skips it, and after a few such segments fails
            // `av_assert0(v->input)` and aborts the whole process; a live
            // playlist ends after two failed reloads. Retried here instead.
            unsafe {
                let raw = input_context.as_mut_ptr();
                if let Some(default) = (*raw).io_open {
                    let _ = DEFAULT_IO_OPEN.set(default);
                    if DEFAULT_IO_OPEN.get() == Some(&default) {
                        (*raw).io_open = Some(retrying_io_open);
                    }
                }
            }
        }
        let context = Arc::new(Mutex::new(input_context));
        let reader = options.read_ahead_bytes.filter(|bytes| *bytes > 0).map(|limit| {
            let time_bases = stream_state.iter().map(|state| ffmpeg_next::Rational::new(state.info.time_base.0, state.info.time_base.1)).collect();
            let buffered = options.buffered_until_us.clone();
            if let Some(buffered) = &buffered { buffered.store(0, std::sync::atomic::Ordering::Relaxed); }
            // The thread starts with the first read (see `start_reader`).
            Arc::new(ReadAhead {
                queue: Mutex::default(),
                changed: Condvar::new(),
                limit,
                time_bases,
                buffered,
                interrupt: options.interrupt.clone(),
                seek_abort: seek_abort.clone(),
                hls,
            })
        });

        let hls_segments = segments_fetch.as_ref().and_then(|rx| wait_for_segments(rx, options.interrupt.as_deref())).unwrap_or_default();
        Ok(Self {
            context,
            reader,
            reader_started: false,
            current_packet: ffmpeg_next::Packet::empty(),
            current_us: false,

            packets_ended: false,
            pending_stream: None,
            drain_index: 0,
            read_errors: 0,
            skipped_packets: 0,
            resend: false,
            await_keyframe: None,
            open_options: options,
            seek_abort,

            stream_state,
            // Usually here by now (it started with the open). If not, the
            // first picture does not wait for it: seeks pick it up later.
            hls_segments,
            hls_segments_pending: segments_fetch,
        })
    }
}

/// Reads a whole (small) resource through FFmpeg's own I/O, with the same
/// protocol options as the input.
/// Whether `codec` can decode through a hardware device context.
fn has_hw_device_config(codec: *const ffi::AVCodec) -> bool {
    (0..).map_while(|i| {
        let config = unsafe { ffi::avcodec_get_hw_config(codec, i) };
        (!config.is_null()).then(|| unsafe { &*config })
    }).any(|config| config.methods & ffi::AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX as i32 != 0
        && config.device_type != ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_NONE)
}

/// FFmpeg's own decoder for `id` that can use a hardware device, if any.
/// Wrappers around a vendor's API (`av1_cuvid`, `av1_qsv`) are left out:
/// they hand out frames the rest of this crate does not expect.
fn hardware_capable_decoder(id: codec::Id) -> Option<ffmpeg_next::Codec> {
    let raw_id: ffi::AVCodecID = id.into();
    let mut opaque = std::ptr::null_mut();
    loop {
        let codec = unsafe { ffi::av_codec_iterate(&mut opaque) };
        if codec.is_null() { return None; }
        let c = unsafe { &*codec };
        if unsafe { ffi::av_codec_is_decoder(codec) } == 0 || c.id != raw_id { continue; }
        if c.capabilities & (ffi::AV_CODEC_CAP_HARDWARE | ffi::AV_CODEC_CAP_EXPERIMENTAL) as i32 != 0 { continue; }
        if !has_hw_device_config(codec) { continue; }
        let name = unsafe { std::ffi::CStr::from_ptr(c.name) }.to_str().ok()?;
        return ffmpeg_next::decoder::find_by_name(name);
    }
}

type IoOpen = unsafe extern "C" fn(*mut ffi::AVFormatContext, *mut *mut ffi::AVIOContext, *const std::os::raw::c_char, std::os::raw::c_int, *mut *mut ffi::AVDictionary) -> std::os::raw::c_int;

/// FFmpeg's own `io_open`, which `retrying_io_open` calls.
static DEFAULT_IO_OPEN: std::sync::OnceLock<IoOpen> = std::sync::OnceLock::new();

/// How long a segment or playlist is retried before its error is let
/// through.
const IO_RETRY_FOR: std::time::Duration = std::time::Duration::from_secs(60);

/// Whether an error opening a segment or a playlist may pass with time: a
/// network that is down, a server error. A refused request (an expired or
/// wrong URL) will not, apart from "too many requests".
fn retryable_open_error(code: std::os::raw::c_int) -> bool {
    !matches!(
        code,
        ffi::AVERROR_EXIT
            | ffi::AVERROR_EOF
            | ffi::AVERROR_HTTP_BAD_REQUEST
            | ffi::AVERROR_HTTP_UNAUTHORIZED
            | ffi::AVERROR_HTTP_FORBIDDEN
            | ffi::AVERROR_HTTP_NOT_FOUND
            | ffi::AVERROR_HTTP_OTHER_4XX
    )
}

/// `io_open` for HLS inputs: FFmpeg's own, retried with a growing pause
/// while the error may pass, until it works, the input's interrupt callback
/// fires (the decoder closing, a seek) or [`IO_RETRY_FOR`] runs out. The
/// options FFmpeg passes are used as they are: a first attempt that works
/// behaves exactly as before.
unsafe extern "C" fn retrying_io_open(
    s: *mut ffi::AVFormatContext,
    pb: *mut *mut ffi::AVIOContext,
    url: *const std::os::raw::c_char,
    flags: std::os::raw::c_int,
    options: *mut *mut ffi::AVDictionary,
) -> std::os::raw::c_int {
    // SAFETY: called by FFmpeg with its own valid arguments; `options` may
    // be null, `*options` may be null. Each attempt gets a copy, so that
    // what one attempt consumed is there for the next.
    unsafe {
        let Some(open) = DEFAULT_IO_OPEN.get().copied() else { return ffi::AVERROR_EXIT };
        let interrupted = || {
            let callback = (*s).interrupt_callback;
            callback.callback.is_some_and(|f| f(callback.opaque) != 0)
        };
        let deadline = std::time::Instant::now() + IO_RETRY_FOR;
        let mut pause = std::time::Duration::from_millis(250);
        loop {
            let mut attempt: *mut ffi::AVDictionary = std::ptr::null_mut();
            if !options.is_null() {
                ffi::av_dict_copy(&mut attempt, *options, 0);
            }
            let result = open(s, pb, url, flags, &mut attempt);
            if result >= 0 || !retryable_open_error(result) || interrupted() || std::time::Instant::now() + pause >= deadline {
                // Hand back what this attempt left unused, as FFmpeg's own does.
                if options.is_null() {
                    ffi::av_dict_free(&mut attempt);
                } else {
                    ffi::av_dict_free(options);
                    *options = attempt;
                }
                return result;
            }
            ffi::av_dict_free(&mut attempt);
            log::warn!("opening {} failed ({}); trying again in {:.2?}", std::ffi::CStr::from_ptr(url).to_string_lossy(), ffmpeg_next::Error::from(result), pause);
            let until = std::time::Instant::now() + pause;
            while std::time::Instant::now() < until {
                if interrupted() {
                    return ffi::AVERROR_EXIT;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            pause = (pause * 2).min(std::time::Duration::from_secs(2));
        }
    }
}

/// The segment times from the side fetch, waiting for them up to
/// [`SEGMENTS_WAIT`] unless `interrupt` is set first.
fn wait_for_segments(rx: &std::sync::mpsc::Receiver<Vec<i64>>, interrupt: Option<&std::sync::atomic::AtomicBool>) -> Option<Vec<i64>> {
    let deadline = std::time::Instant::now() + SEGMENTS_WAIT;
    loop {
        match rx.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(segments) => return Some(segments),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
        if std::time::Instant::now() >= deadline || interrupt.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)) {
            return None;
        }
    }
}

/// Interrupt callback for `read_url`: `opaque` is the `AtomicBool` the
/// decoder's caller sets to abort blocking I/O.
unsafe extern "C" fn flag_interrupt(opaque: *mut std::os::raw::c_void) -> std::os::raw::c_int {
    // SAFETY: `read_url` keeps the flag alive while FFmpeg may call this.
    unsafe { (*(opaque as *const std::sync::atomic::AtomicBool)).load(std::sync::atomic::Ordering::Relaxed) as std::os::raw::c_int }
}

/// Reads all of `url`. `interrupt`, when set, abandons the transfer: without
/// it a slow or stalled server held opening the input (which waits for
/// this) for up to the read timeout, and a closed player's thread with it.
fn read_url(url: &str, options: &[(String, String)], interrupt: Option<Arc<std::sync::atomic::AtomicBool>>) -> Option<Vec<u8>> {
    let mut dictionary = Dictionary::new();
    for (k, v) in options { dictionary.set(k, v); }
    let url = std::ffi::CString::new(url).ok()?;
    unsafe {
        let mut io: *mut ffi::AVIOContext = std::ptr::null_mut();
        let mut dictionary = dictionary.disown();
        let callback = interrupt.as_ref().map(|flag| ffi::AVIOInterruptCB {
            callback: Some(flag_interrupt),
            opaque: Arc::as_ptr(flag) as *mut std::os::raw::c_void,
        });
        let callback_ptr = callback.as_ref().map_or(std::ptr::null(), |cb| cb as *const ffi::AVIOInterruptCB);
        let opened = ffi::avio_open2(&mut io, url.as_ptr(), ffi::AVIO_FLAG_READ, callback_ptr, &mut dictionary);
        ffi::av_dict_free(&mut dictionary);
        if opened < 0 { return None; }
        let mut out = Vec::new();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let read = ffi::avio_read(io, buffer.as_mut_ptr(), buffer.len() as i32);
            if read <= 0 { break; }
            out.extend_from_slice(&buffer[..read as usize]);
            if out.len() > 16 * 1024 * 1024 { break; }
        }
        ffi::avio_closep(&mut io);
        Some(out)
    }
}

/// Start of each segment of an HLS media playlist, in microseconds, the way
/// FFmpeg's HLS demuxer adds them up (each `#EXTINF` truncated to whole
/// microseconds). `None` for a master playlist or one without segments.
fn hls_segment_starts(playlist: &str) -> Option<Vec<i64>> {
    if playlist.contains("#EXT-X-STREAM-INF") { return None; }
    let mut starts = Vec::new();
    let mut position = 0i64;
    let mut duration = None;
    for line in playlist.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let seconds = rest.split(',').next().and_then(|x| x.trim().parse::<f64>().ok())?;
            duration = Some((seconds * 1000000.0) as i64);
        } else if !line.is_empty() && !line.starts_with('#') {
            if let Some(duration) = duration.take() {
                starts.push(position);
                position += duration;
            }
        }
    }
    (!starts.is_empty()).then_some(starts)
}

/// Start of the segment holding `timestamp_us`.
fn segment_start(starts: &[i64], timestamp_us: i64) -> Option<i64> {
    let after = starts.partition_point(|start| *start <= timestamp_us);
    after.checked_sub(1).map(|index| starts[index])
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Time base of one millisecond, as in WebM.
    fn time_bases() -> Vec<ffmpeg_next::Rational> { vec![ffmpeg_next::Rational::new(1, 1000)] }

    fn packet(ms: i64, key: bool) -> Queued {
        let mut packet = ffmpeg_next::Packet::copy(&[0u8; 100]);
        packet.set_pts(Some(ms));
        packet.set_stream(0);
        if key { packet.set_flags(ffmpeg_next::packet::Flags::KEY); }
        Queued { packet, us: false }
    }

    /// Keyframes every second, 0 to 9 s, frames every 250 ms. The first
    /// `played` packets are decoded already.
    fn queue(played: usize) -> ReadQueue {
        let mut queue = ReadQueue::default();
        for i in 0..40 {
            let entry = packet(i * 250, i % 4 == 0);
            if (i as usize) < played { queue.history.push_back(entry) } else { queue.packets.push_back(entry) }
        }
        queue
    }

    fn first_ms(queue: &ReadQueue) -> Option<i64> { queue.packets.front().and_then(|e| e.pts_us(&time_bases())).map(|us| us / 1000) }

    #[test]
    fn seeks_ahead_within_memory_from_the_keyframe_before() {
        let mut queue = queue(8);
        assert!(queue.rewind_to(0, 6_600_000, &time_bases()));
        assert_eq!(first_ms(&queue), Some(6000));
        assert_eq!(queue.history.len(), 24);
        assert_eq!(queue.bytes, 16 * 100);
    }

    #[test]
    fn seeks_back_into_decoded_packets() {
        let mut queue = queue(30);
        assert!(queue.rewind_to(0, 1_300_000, &time_bases()));
        assert_eq!(first_ms(&queue), Some(1000));
        assert_eq!(queue.packets.len(), 36);
    }

    #[test]
    fn leaves_memory_alone_past_what_is_downloaded() {
        let mut queue = queue(8);
        assert!(!queue.rewind_to(0, 20_000_000, &time_bases()));
        assert_eq!(first_ms(&queue), Some(2000));
        assert_eq!(queue.history.len(), 8);
    }

    #[test]
    fn needs_a_keyframe_at_or_before_the_target() {
        let mut queue = ReadQueue::default();
        for i in 1..8 { queue.packets.push_back(packet(i * 250, i == 4)); }
        assert!(!queue.rewind_to(0, 500_000, &time_bases()));
        assert!(queue.rewind_to(0, 1_200_000, &time_bases()));
    }

    #[test]
    fn hls_segments_add_up_like_ffmpeg() {
        let playlist = "#EXTM3U\n#EXT-X-TARGETDURATION:7\n#EXT-X-MAP:URI=\"init\"\n#EXTINF:4.033,\nseg0.ts\n#EXTINF:7.0,\nseg1.ts\n#EXTINF:4.167,\nseg2.ts\n#EXT-X-ENDLIST\n";
        let starts = hls_segment_starts(playlist).unwrap();
        assert_eq!(starts, vec![0, (4.033f64 * 1e6) as i64, (4.033f64 * 1e6) as i64 + 7_000_000]);
        assert_eq!(segment_start(&starts, 5_000_000), Some(starts[1]));
        assert_eq!(segment_start(&starts, starts[2]), Some(starts[2]));
        assert_eq!(segment_start(&starts, 0), Some(0));
        assert!(hls_segment_starts("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nv.m3u8\n").is_none());
    }

    #[test]
    fn history_keeps_the_newest_bytes() {
        let mut queue = queue(30);
        queue.history_bytes = 3000;
        queue.trim_history(1000);
        assert_eq!(queue.history.len(), 10);
        assert_eq!(queue.history.front().and_then(|e| e.pts_us(&time_bases())), Some(5_000_000));
    }
}
