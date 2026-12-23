// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright © 2023 Adrian <adrian.eddy at gmail>

#[cfg(feature = "ffmpeg")] pub(crate) mod ffmpeg;
#[cfg(feature = "braw")] pub(crate) mod braw;
#[cfg(feature = "r3d")]  pub(crate) mod r3d;

use crate::*;
use crate::types::VideoProcessingError;

use std::collections::HashMap;

#[derive(Default, Debug)]
pub struct DecoderOptions {
    pub gpu_index: Option<usize>,
    /// Passed to the backend. For FFmpeg these are demuxer/protocol options
    /// (`user_agent`, `reconnect`, ...), plus `threads` (decoder threads,
    /// `0` = one per core), `hwaccel_device`, `hwaccel` (the hardware device
    /// type to try first, e.g. `d3d11va`; CUDA otherwise) and
    /// `hwaccel_options` (`key=value,...` for that device, e.g.
    /// `vendor_id=0x8086`).
    pub custom_options: HashMap<String, String>,
    /// Set to `true` from any thread to abort blocking I/O. The call that was
    /// blocked then fails; the decoder should be dropped afterwards.
    /// Only honoured for file/URL inputs of the FFmpeg backend.
    pub interrupt: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Demux this many bytes of compressed data ahead of the decoder, on a
    /// separate thread. For network inputs this keeps frames coming while
    /// the next part of the stream is still being fetched. `None` reads each
    /// packet when the decoder asks for it. FFmpeg backend only.
    pub read_ahead_bytes: Option<usize>,
    /// With `read_ahead_bytes`: kept up to date with the timestamp (in
    /// microseconds) up to which the input is in memory, `i64::MAX` once the
    /// whole rest of it is.
    pub buffered_until_us: Option<std::sync::Arc<std::sync::atomic::AtomicI64>>,
    /// With `read_ahead_bytes`: set to `true` from any thread to make a
    /// `next_frame` that is waiting for data return
    /// [`VideoProcessingError::Woken`], so that its caller can act on
    /// something new (a seek, which may be within what is in memory)
    /// instead of waiting for the network. The flag is cleared then; the
    /// decoder carries on normally at its next call. FFmpeg backend only.
    pub wake: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

#[enum_dispatch::enum_dispatch(DecoderBackend)]
pub trait DecoderInterface {
    fn streams(&mut self) -> Vec<&mut Stream>;
    fn seek(&mut self, timestamp_us: i64) -> Result<bool, VideoProcessingError>;

    fn next_frame(&mut self) -> Result<Option<Frame>, VideoProcessingError>;

    fn get_video_info(&self) -> Result<VideoInfo, VideoProcessingError>;

    /// Length of the whole input in microseconds, when the container knows it.
    fn duration_us(&self) -> Option<i64> { None }}

pub struct Decoder {
    inner: DecoderBackend,
}

impl Decoder {
    pub fn new<'a, I: Into<IoType<'a>>>(input: I, options: DecoderOptions) -> Result<Self, VideoProcessingError> {
        let input = input.into();
        // Filename is used to detect the format by extension
        let mut filename = options.custom_options.get("filename")
            .map(|s| s.to_string())
            .or_else(|| match &input {
                IoType::FileOrUrl(s) => Some(s.to_string()),
                IoType::Callback { filename: s, .. } => Some(s.to_string()),
                IoType::FileList(m) if !m.is_empty() => Some(m.keys().next().unwrap().to_string()),
                _ => None,
            });

        // Path is full path to the file, used to open the file by the decoder
        let mut path = match &input {
            IoType::FileOrUrl(s) => Some(s.to_string()),
            IoType::Callback { filename: s, .. } => Some(s.to_string()),
            IoType::FileList(m) if !m.is_empty() => Some(m.keys().next().unwrap().to_string()),
            _ => options.custom_options.get("filename").map(|s| s.to_string()),
        };

        // If we have only one file, unwrap it to a single IoType
        let input = match input {
            IoType::FileList(map) if map.len() == 1 => {
                if filename.is_none() {
                    filename = Some(map.keys().next().unwrap().to_string());
                }
                map.into_values().next().unwrap()
            }
            _ => input,
        };

        let filename_lower = filename.as_ref().map(|s| s.to_ascii_lowercase()).unwrap_or_default();

        #[cfg(feature = "braw")]
        if filename_lower.ends_with(".braw") {
            return Ok(Self {
                inner: DecoderBackend::BrawDecoder(braw::BrawDecoder::new(&path.or(filename).unwrap_or_default(), options)?),
            });
        }
        #[cfg(feature = "r3d")]
        if filename_lower.ends_with(".r3d") || filename_lower.ends_with(".nev") {
            return Ok(Self {
                inner: DecoderBackend::R3dDecoder(r3d::R3dDecoder::new(input, path.or(filename).as_deref(), options)?),
            });
        }
        #[cfg(feature = "ffmpeg")]
        {
            return Ok(Self {
                inner: DecoderBackend::FfmpegDecoder(ffmpeg::FfmpegDecoder::new(input, path.or(filename).as_deref(), options)?),
            });
        }

        Err(VideoProcessingError::DecoderNotFound)
    }

    pub fn streams(&mut self) -> Vec<&mut Stream> {
        self.inner.streams()
    }
    pub fn seek(&mut self, timestamp_us: i64) -> Result<bool, VideoProcessingError> {
        self.inner.seek(timestamp_us)
    }
    pub fn next_frame(&mut self) -> Result<Option<Frame>, VideoProcessingError> {
        self.inner.next_frame()
    }
    pub fn get_video_info(&self) -> Result<VideoInfo, VideoProcessingError> {
        self.inner.get_video_info()
    }
    pub fn duration_us(&self) -> Option<i64> {
        self.inner.duration_us()
    }
}

#[enum_dispatch::enum_dispatch]
pub enum DecoderBackend {
    Unknown(NullDecoder),
    #[cfg(feature = "ffmpeg")]
    FfmpegDecoder(ffmpeg::FfmpegDecoder),
    #[cfg(feature = "braw")]
    BrawDecoder(braw::BrawDecoder),
    #[cfg(feature = "r3d")]
    R3dDecoder(r3d::R3dDecoder),
}

pub struct NullDecoder;

impl DecoderInterface for NullDecoder {
    fn streams(&mut self) -> Vec<&mut Stream> { Vec::new() }
    fn seek(&mut self, _timestamp_us: i64) -> Result<bool, VideoProcessingError> { Ok(false) }
    fn next_frame(&mut self) -> Result<Option<Frame>, VideoProcessingError> { Ok(None) }
    fn get_video_info(&self) -> Result<VideoInfo, VideoProcessingError> { Err(VideoProcessingError::DecoderNotFound) }
}
