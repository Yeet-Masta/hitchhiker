// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright © 2023 Adrian <adrian.eddy at gmail>

use super::*;
use crate::frame::ffmpeg::{FfmpegAudioFrame, FfmpegVideoFrame};

use ffmpeg_next::{
    ChannelLayout, ffi,
    format::{Pixel, Sample, sample},
    frame,
    software::{resampling, scaling},
};

fn pixel_format(format: PixelFormat) -> Option<Pixel> {
    Some(match format {
        PixelFormat::YUV420P => Pixel::YUV420P,
        PixelFormat::NV12 => Pixel::NV12,
        PixelFormat::RgbaU8 => Pixel::RGBA,
        PixelFormat::BgraU8 => Pixel::BGRA,
        _ => return None,
    })
}

/// A decoded frame kept, by reference, for the planes that point into it.
pub struct HeldFrame(frame::Video);

// SAFETY: the frame is only read once held (its buffers are reference
// counted and nobody writes to them after decoding); FFmpeg frames may be
// read from any thread.
unsafe impl Send for HeldFrame {}
unsafe impl Sync for HeldFrame {}

impl HeldFrame {
    pub(crate) fn plane(&self, index: usize) -> &[u8] {
        self.0.data(index)
    }

    /// A new reference to `source`'s buffers, without copying pixels.
    fn reference(source: &frame::Video) -> Option<Self> {
        let mut held = frame::Video::empty();
        // SAFETY: both are valid frames; `held` is empty.
        let result = unsafe { ffi::av_frame_ref(held.as_mut_ptr(), source.as_ptr()) };
        (result >= 0).then_some(HeldFrame(held))
    }
}

type ScalerKey = (Pixel, u32, u32, Pixel, u32, u32);

#[derive(Default)]
pub(crate) struct Scaler {
    context: Option<(ScalerKey, scaling::Context)>,
    scaled: Option<frame::Video>,
}

impl Scaler {
    pub fn convert(
        &mut self,
        frame: &mut FfmpegVideoFrame,
        format: PixelFormat,
        size: Option<(u32, u32)>,
    ) -> Result<ConvertedVideoFrame, VideoProcessingError> {
        let target =
            pixel_format(format).ok_or(VideoProcessingError::UnknownPixelFormat(format))?;

        let timestamp_us = frame.timestamp_us();
        let color_space = frame.color_space();
        let source = frame.software_frame()?;

        // The deprecated "J" formats are the plain ones with full range.
        let (source_format, implied_range) = match source.format() {
            Pixel::YUVJ420P => (Pixel::YUV420P, Some(ColorRange::Full)),
            other => (other, None),
        };
        let color_range = implied_range.or(match source.color_range() {
            ffmpeg_next::color::Range::JPEG => Some(ColorRange::Full),
            ffmpeg_next::color::Range::MPEG => Some(ColorRange::Limited),
            _ => None,
        });

        let (width, height) = size.unwrap_or((source.width(), source.height()));
        if width == 0 || height == 0 {
            return Err(VideoProcessingError::FrameEmpty);
        }

        let unconverted =
            source_format == target && (width, height) == (source.width(), source.height());
        let output: &frame::Video =
            if unconverted {
                source
            } else {
                let key = (
                    source.format(),
                    source.width(),
                    source.height(),
                    target,
                    width,
                    height,
                );
                if self.context.as_ref().is_none_or(|(k, _)| *k != key) {
                    let context = scaling::Context::get(
                        key.0,
                        key.1,
                        key.2,
                        key.3,
                        key.4,
                        key.5,
                        scaling::Flags::BILINEAR,
                    )?;
                    self.context = Some((key, context));
                    self.scaled = Some(frame::Video::new(target, width, height));
                }
                let (context, scaled) = (
                    &mut self.context.as_mut().unwrap().1,
                    self.scaled.as_mut().unwrap(),
                );
                context.run(source, scaled)?;
                scaled
            };

        let bytes_per_pixel = |plane: usize| match target {
            Pixel::RGBA | Pixel::BGRA => 4,
            Pixel::NV12 if plane == 1 => 2,
            _ => 1,
        };

        // The decoder's own frame is kept as it is and drawn from with its
        // row padding; only a scaler's output (reused for the next frame)
        // is copied out.
        let held = unconverted
            .then(|| HeldFrame::reference(source))
            .flatten()
            .map(std::sync::Arc::new);
        let mut planes = Vec::with_capacity(output.planes());
        for index in 0..output.planes() {
            let (plane_width, plane_height) =
                (output.plane_width(index), output.plane_height(index));
            let row = plane_width as usize * bytes_per_pixel(index);
            let stride = output.stride(index);
            let data = output.data(index);
            if stride < row || data.len() < stride * (plane_height as usize).saturating_sub(1) + row
            {
                return Err(VideoProcessingError::FrameEmpty);
            }
            if let Some(held) = &held {
                planes.push(Plane {
                    data: PlaneData::Frame(held.clone(), index),
                    stride,
                    width: plane_width,
                    height: plane_height,
                });
                continue;
            }
            // Drop FFmpeg's row padding so `stride == row` for consumers.
            let mut packed = Vec::with_capacity(row * plane_height as usize);
            for y in 0..plane_height as usize {
                packed.extend_from_slice(&data[y * stride..y * stride + row]);
            }
            planes.push(Plane {
                data: packed.into(),
                stride: row,
                width: plane_width,
                height: plane_height,
            });
        }

        Ok(ConvertedVideoFrame {
            width,
            height,
            format,
            planes,
            timestamp_us,
            color_range,
            color_space,
        })
    }
}

type ResamplerKey = (Sample, u32, u16, u32, u16);

#[derive(Default)]
pub(crate) struct Resampler {
    context: Option<(ResamplerKey, resampling::Context)>,
}

impl Resampler {
    pub fn convert(
        &mut self,
        frame: &FfmpegAudioFrame,
        sample_rate: u32,
        channels: u16,
        out: &mut Vec<f32>,
    ) -> Result<(), VideoProcessingError> {
        let input = frame.raw_frame();
        if input.samples() == 0 || input.channels() == 0 || input.rate() == 0 {
            return Ok(());
        }

        let key = (
            input.format(),
            input.rate(),
            input.channels(),
            sample_rate,
            channels,
        );
        if self.context.as_ref().is_none_or(|(k, _)| *k != key) {
            // Some decoders leave the layout unspecified; fall back to the
            // default layout for that many channels.
            let mut layout = input.channel_layout();
            if layout.is_empty() || layout.channels() != input.channels() as i32 {
                layout = ChannelLayout::default(input.channels() as i32);
            }
            let context = resampling::Context::get(
                input.format(),
                layout,
                input.rate(),
                Sample::F32(sample::Type::Packed),
                ChannelLayout::default(channels as i32),
                sample_rate,
            )?;
            self.context = Some((key, context));
        }
        let context = &mut self.context.as_mut().unwrap().1;

        unsafe {
            let capacity = ffi::swr_get_out_samples(context.as_mut_ptr(), input.samples() as i32);
            if capacity < 0 {
                return Err(ffmpeg_next::Error::from(capacity).into());
            }
            out.resize(capacity as usize * channels as usize, 0.0);
            let mut out_ptr = out.as_mut_ptr() as *mut u8;
            let written = ffi::swr_convert(
                context.as_mut_ptr(),
                &mut out_ptr,
                capacity,
                (*input.as_ptr()).extended_data as *mut *const u8,
                input.samples() as i32,
            );
            if written < 0 {
                out.clear();
                return Err(ffmpeg_next::Error::from(written).into());
            }
            out.truncate(written as usize * channels as usize);
        }
        Ok(())
    }
}
