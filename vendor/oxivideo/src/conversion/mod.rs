// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright © 2023 Adrian <adrian.eddy at gmail>

//! Turning decoded frames into something an application can present:
//! interleaved `f32` audio and tightly described CPU pixel planes.

#[cfg(feature = "ffmpeg")]
pub(crate) mod ffmpeg;

use crate::types::VideoProcessingError;
use crate::*;

/// One plane of a [`ConvertedVideoFrame`]. Rows are `stride` bytes apart and
/// `data.len() == stride * height`.
#[derive(Debug, Clone, Default)]
pub struct Plane {
    pub data: Vec<u8>,
    pub stride: usize,
    pub width: u32,
    pub height: u32,
}

/// A video frame copied out of the decoder into plain memory, safe to send to
/// another thread and to keep after the decoder moved on.
#[derive(Debug, Clone)]
pub struct ConvertedVideoFrame {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub planes: Vec<Plane>,
    pub timestamp_us: Option<i64>,
    pub color_range: Option<ColorRange>,
    pub color_space: Option<ColorSpace>,
}

/// Converts decoded video frames to one fixed CPU pixel format.
///
/// Supported targets: `YUV420P`, `NV12`, `RgbaU8`, `BgraU8`. Frames that
/// already have the target format and size are copied without conversion.
pub struct VideoConverter {
    format: PixelFormat,
    size: Option<(u32, u32)>,
    #[cfg(feature = "ffmpeg")]
    ffmpeg: ffmpeg::Scaler,
}

impl VideoConverter {
    pub fn new(format: PixelFormat) -> Result<Self, VideoProcessingError> {
        match format {
            PixelFormat::YUV420P
            | PixelFormat::NV12
            | PixelFormat::RgbaU8
            | PixelFormat::BgraU8 => Ok(Self {
                format,
                size: None,
                #[cfg(feature = "ffmpeg")]
                ffmpeg: ffmpeg::Scaler::default(),
            }),
            other => Err(VideoProcessingError::PixelFormatNotSupported {
                format: other,
                supported: vec![
                    PixelFormat::YUV420P,
                    PixelFormat::NV12,
                    PixelFormat::RgbaU8,
                    PixelFormat::BgraU8,
                ],
            }),
        }
    }

    /// Scale every frame to this size. Without it frames keep their own size.
    pub fn with_size(mut self, width: u32, height: u32) -> Self {
        self.size = Some((width, height));
        self
    }

    pub fn format(&self) -> PixelFormat {
        self.format
    }

    pub fn convert(
        &mut self,
        frame: &mut VideoFrame,
    ) -> Result<ConvertedVideoFrame, VideoProcessingError> {
        match frame {
            #[cfg(feature = "ffmpeg")]
            VideoFrame::FfmpegVideoFrame(f) => self.ffmpeg.convert(f, self.format, self.size),
            _ => Err(VideoProcessingError::ConverterEmpty),
        }
    }
}

/// Converts decoded audio frames to interleaved `f32` at one fixed sample
/// rate and channel count, which is what audio output APIs want.
pub struct AudioConverter {
    sample_rate: u32,
    channels: u16,
    buffer: Vec<f32>,
    #[cfg(feature = "ffmpeg")]
    ffmpeg: ffmpeg::Resampler,
}

impl AudioConverter {
    pub fn new(sample_rate: u32, channels: u16) -> Self {
        Self {
            sample_rate,
            channels,
            buffer: Vec::new(),
            #[cfg(feature = "ffmpeg")]
            ffmpeg: ffmpeg::Resampler::default(),
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Returns the converted samples, `channels()` values per sample frame.
    /// The slice is valid until the next call.
    pub fn convert(&mut self, frame: &AudioFrame) -> Result<&[f32], VideoProcessingError> {
        self.buffer.clear();
        match frame {
            #[cfg(feature = "ffmpeg")]
            AudioFrame::FfmpegAudioFrame(f) => {
                self.ffmpeg
                    .convert(f, self.sample_rate, self.channels, &mut self.buffer)?
            }
            _ => return Err(VideoProcessingError::ConverterEmpty),
        }
        Ok(&self.buffer)
    }

    /// Drops samples buffered inside the resampler. Call after a seek.
    pub fn reset(&mut self) {
        self.buffer.clear();
        #[cfg(feature = "ffmpeg")]
        {
            self.ffmpeg = ffmpeg::Resampler::default();
        }
    }
}
