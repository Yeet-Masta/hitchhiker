// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright © 2023 Adrian <adrian.eddy at gmail>

#[cfg(feature = "ffmpeg")] pub(crate) mod ffmpeg; #[cfg(feature = "ffmpeg")] use ffmpeg::*;
#[cfg(feature = "braw")]   pub(crate) mod braw;   #[cfg(feature = "braw")]   use braw::*;
#[cfg(feature = "r3d")]    pub(crate) mod r3d;    #[cfg(feature = "r3d")]    use r3d::*;
use crate::types::*;

pub struct TextureDescription {
    pub texture: HWTexture,
}

/// One plane of a frame that lives in GPU memory, with what is needed to
/// copy it somewhere else on the GPU without bringing it to system memory.
pub struct GpuPlane {
    /// The plane's memory. For `HWTexture::CUDA`, `resource` is the
    /// `CUdeviceptr` of the plane's first byte; for `HWTexture::VAAPI` it is
    /// the frame's `VASurfaceID`, the same for both planes.
    pub texture: HWTexture,
    /// Bytes from the start of one row to the start of the next. For
    /// `HWTexture::D3D11`, the frame's slice of the texture array instead.
    pub row_bytes: usize,
    /// Size of the plane in pixels.
    pub width: u32,
    pub height: u32,
    /// The API context the memory belongs to (for CUDA, the `CUcontext`,
    /// which must be current to touch it; for VA-API, the `VADisplay`; for
    /// Direct3D 11, the `AVD3D11VADeviceContext`).
    pub device_context: *mut std::ffi::c_void,
}

#[enum_dispatch::enum_dispatch(VideoFrame)]
pub trait VideoFrameInterface {
    fn width(&self) -> u32;
    fn height(&self) -> u32;
    fn timestamp_us(&self) -> Option<i64>;
    fn format(&self) -> PixelFormat;
    fn get_cpu_buffers(&mut self) -> Result<Vec<&mut [u8]>, crate::VideoProcessingError>;
    fn get_gpu_texture(&mut self, plane: usize) -> Option<TextureDescription>;
    fn color_range(&self) -> Option<ColorRange>;
    fn color_space(&self) -> Option<ColorSpace>;
    /// Whether the frame was decoded by a hardware decoder and still lives in GPU memory.
    fn is_hardware(&self) -> bool { false }
    /// A plane of a hardware frame as GPU memory, for zero-copy display.
    /// `None` for software frames and for hardware APIs not covered yet.
    fn get_gpu_plane(&mut self, _plane: usize) -> Option<GpuPlane> { None }
}

#[enum_dispatch::enum_dispatch]
pub enum VideoFrame {
    Unknown(NullVideoFrame),
    #[cfg(feature = "ffmpeg")]
    FfmpegVideoFrame(FfmpegVideoFrame),
    #[cfg(feature = "braw")]
    BrawVideoFrame(BrawVideoFrame),
    #[cfg(feature = "r3d")]
    R3dVideoFrame(R3dVideoFrame)
}


#[enum_dispatch::enum_dispatch(AudioFrame)]
pub trait AudioFrameInterface {
    fn timestamp_us(&self) -> Option<i64>;
    /// Size in bytes of the decoded samples, in the decoder's native format.
    fn buffer_size(&self) -> u32;
    fn sample_rate(&self) -> u32;
    fn channels(&self) -> u16;
    /// Number of samples per channel.
    fn samples(&self) -> usize;
}

#[enum_dispatch::enum_dispatch]
pub enum AudioFrame {
    Unknown(NullAudioFrame),
    #[cfg(feature = "ffmpeg")]
    FfmpegAudioFrame(FfmpegAudioFrame)
}

pub enum Frame {
    Video(VideoFrame),
    Audio(AudioFrame),
    Other
}



pub struct NullAudioFrame;
impl AudioFrameInterface for NullAudioFrame {
    fn timestamp_us(&self) -> Option<i64> { None }
    fn buffer_size(&self) -> u32 { 0 }
    fn sample_rate(&self) -> u32 { 0 }
    fn channels(&self) -> u16 { 0 }
    fn samples(&self) -> usize { 0 }
}
pub struct NullVideoFrame;
impl VideoFrameInterface for NullVideoFrame {
    fn width(&self) -> u32 { 0 }
    fn height(&self) -> u32 { 0 }
    fn timestamp_us(&self) -> Option<i64> { None }
    fn format(&self) -> PixelFormat { PixelFormat::Unknown }
    fn get_cpu_buffers(&mut self) -> Result<Vec<&mut [u8]>, crate::VideoProcessingError> {
        Err(crate::VideoProcessingError::FrameEmpty)
    }
    fn get_gpu_texture(&mut self, _plane: usize) -> Option<TextureDescription> {
        None
    }
    fn color_range(&self) -> Option<ColorRange> { None }
    fn color_space(&self) -> Option<ColorSpace> { None }
}