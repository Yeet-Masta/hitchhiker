//! Showing hardware-decoded frames without bringing them to system memory.
//!
//! The decoder (NVDEC, through CUDA) and the renderer (wgpu on Vulkan) each
//! own memory on the same GPU. The renderer creates the textures the video
//! is drawn from and exports their memory as file descriptors; the decode
//! thread imports those into CUDA and copies each decoded frame into one,
//! GPU to GPU. Pixels never visit the CPU. This is the arrangement mpv uses
//! for the same hardware.
//!
//! ```text
//!   render thread (wgpu device)            decode thread (CUDA context)
//!   ---------------------------            ----------------------------
//!   Pool::create: N x (Y, UV) images  --->  Importer::new: import the fds
//!   draws slot k's textures           <---  Importer::copy into slot k,
//!                                           frame queued with a `Slot`
//! ```
//!
//! With NVIDIA (CUDA) this needs a Vulkan renderer, on Linux or Windows. The
//! two differ only in how memory is named when it changes hands: a file
//! descriptor on Linux, an NT handle on Windows (see [`ShareHandle`]).
//!
//! With VA-API (Intel, AMD; Linux only) the same arrangement holds with a
//! dma-buf in between: the renderer makes linear textures, both planes of a
//! slot in one allocation, and exports that; the decode thread wraps it in a
//! VA surface and has the video processor (VPP) copy each decoded frame in.
//!
//! With Direct3D 11 (Intel, AMD on Windows; NVIDIA when told to) it runs the
//! other way round, because Direct3D cannot open memory Vulkan made: the
//! renderer makes Direct3D textures on its own card, shares them by NT
//! handle and imports them into Vulkan, each plane seen through a view of
//! its own; the decode thread opens the same textures on the decoder's
//! device and copies each frame's slice of the decoder's texture array in.
//!
//! 10-bit frames (P010) go every way too. Their 16-bit samples are viewed as
//! pairs of bytes (luma as `Rg8Unorm`, chroma as `Rgba8Unorm`), which needs
//! no wgpu feature; the shader puts each pair back together. Filtering the
//! bytes apart and joining them after is exact, because both are linear.
//!
//! Anything else, and any failure along the way, leaves playback on the
//! copying path.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Frames a pool can hold: what is queued ahead of the clock, the frame on
/// screen, and the slots resting in [`COOLING`]. Small frames get the most.
const SLOTS: usize = 24;
/// The fewest a pool gets, whatever the frame size: [`COOLING`] plus room
/// for a few frames ahead of the clock.
const MIN_SLOTS: usize = COOLING + 8;
/// Video memory a pool aims to stay within. 24 frames of 2160p 10-bit came
/// to about 600 MB, and the Windows layer keeps a second pool of the same
/// size; while one video gives way to the next, two sessions' pools can be
/// alive at once. On a card with 2 to 4 GB that ran out, and wgpu panics
/// when its own allocations then fail.
const POOL_BUDGET: u64 = 256 << 20;

/// How many slots a pool of `width` x `height` frames gets.
pub(super) fn slot_count(width: u32, height: u32, wide: bool) -> usize {
    // Luma plus half-size chroma, one or two bytes a sample.
    let frame = width as u64 * height as u64 * 3 / 2 * if wide { 2 } else { 1 };
    let fit = POOL_BUDGET / frame.max(1);
    (fit as usize).clamp(MIN_SLOTS, SLOTS)
}
/// Slots most recently released that are not handed out again yet. A frame
/// is let go as soon as the next one is drawn, but the GPU can still be
/// sampling its texture several presents later; writing the next picture
/// into it then shows as a black frame. With 3 this happened once per trip
/// around the ring at 2160p60 on Windows (NVIDIA laptop, Vulkan presenting
/// through DXGI, which keeps more frames in flight); 8 cleared it.
const COOLING: usize = 8;

static NEXT_POOL_ID: AtomicU64 = AtomicU64::new(1);

/// What names a texture's memory on its way from Vulkan to CUDA. Closes
/// itself when dropped.
#[cfg(unix)]
pub(super) type ShareHandle = std::os::fd::OwnedFd;
#[cfg(windows)]
pub(super) type ShareHandle = std::os::windows::io::OwnedHandle;
#[cfg(not(any(unix, windows)))]
pub(super) type ShareHandle = ();

/// Which decoder API writes into a pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Interop {
    Cuda,
    Vaapi,
    D3d11,
    /// Frames kept on the decoder's own device for the video layer
    /// (`layer.rs`, `layer_wayland.rs`); the renderer has no part in them.
    #[cfg(any(windows, target_os = "linux"))]
    Layer,
}

/// The memory of one plane's texture, as CUDA needs to see it.
pub(super) struct Plane {
    /// Taken by whoever imports it.
    handle: Mutex<Option<ShareHandle>>,
    /// Size of the allocation behind the image, which is what gets imported.
    allocation: u64,
    dedicated: bool,
    width: u32,
    height: u32,
    /// Bytes per pixel: 1 for luma, 2 for interleaved chroma.
    channels: u32,
}

/// One slot's memory as a dma-buf: luma, then chroma further in.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(super) struct Dmabuf {
    /// Taken by whoever imports it.
    handle: Mutex<Option<ShareHandle>>,
    size: u64,
    /// Where each plane starts in the buffer, and its bytes per row.
    offsets: [u64; 2],
    pitches: [u64; 2],
}

/// Per slot, the memory behind its textures.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
enum Memory {
    /// Luma, then chroma.
    Cuda(Vec<[Plane; 2]>),
    Dmabuf(Vec<Dmabuf>),
    /// Per slot, the NT handle of its Direct3D texture, kept open for the
    /// decode thread to open the texture by.
    #[cfg(windows)]
    D3d11(Vec<ShareHandle>),
    /// The textures belong to the video layer, which keeps them itself.
    #[cfg(any(windows, target_os = "linux"))]
    Layer,
}

/// The decode thread's view of a set of textures: which slots are free and
/// how to reach their memory. The textures themselves stay with the renderer.
pub(super) struct Pool {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub interop: Interop,
    /// 10-bit (P010) rather than 8-bit (NV12) samples.
    pub wide: bool,
    memory: Memory,
    free: Mutex<VecDeque<usize>>,
}

/// A texture slot holding one frame. Returns to its pool when dropped.
pub(super) struct Slot {
    pub pool: Arc<Pool>,
    pub index: usize,
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Ok(mut free) = self.pool.free.lock() {
            free.push_back(self.index);
        }
    }
}

impl Pool {
    /// The slots of a video layer's textures (see `layer.rs`).
    #[cfg(any(windows, target_os = "linux"))]
    pub fn for_layer(width: u32, height: u32, wide: bool) -> Arc<Self> {
        Arc::new(Pool {
            id: NEXT_POOL_ID.fetch_add(1, Ordering::Relaxed),
            width,
            height,
            interop: Interop::Layer,
            wide,
            memory: Memory::Layer,
            free: Mutex::new((0..slot_count(width, height, wide)).collect()),
        })
    }

    #[cfg(any(windows, target_os = "linux"))]
    pub fn slots(&self) -> usize {
        slot_count(self.width, self.height, self.wide)
    }

    /// A slot to decode into, or `None` while all are in use or cooling.
    pub fn acquire(self: &Arc<Self>) -> Option<Slot> {
        let mut free = self.free.lock().ok()?;
        if free.len() <= COOLING {
            return None;
        }
        let index = free.pop_front()?;
        Some(Slot {
            pool: self.clone(),
            index,
        })
    }
}

/// What the renderer and the decode thread tell each other.
#[derive(Default)]
pub(super) struct Link {
    /// Frame size the decoder would like a pool for, who fills it, and
    /// whether its samples are 10-bit.
    pub wanted: Option<(u32, u32, Interop, bool)>,
    pub pool: Option<Arc<Pool>>,
    /// Set by whichever side found zero-copy impossible; ends the attempts.
    pub failed: bool,
}

pub(super) fn enabled() -> bool {
    cfg!(any(target_os = "linux", windows))
        && !matches!(
            std::env::var("HH_ZEROCOPY")
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
                .as_str(),
            "off" | "0" | "no" | "false"
        )
}

// ------------------------------------------------------------- renderer

/// The renderer's half of a pool: the textures behind each slot.
pub(super) struct Textures {
    pub pool: Arc<Pool>,
    /// Per slot: luma, then chroma.
    pub slots: Vec<[iced::wgpu::Texture; 2]>,
}

impl Textures {
    /// Creates textures for `width` x `height` NV12 frames whose memory can
    /// be shared with the decoder's API. Fails when the renderer is not
    /// Vulkan or the driver cannot export image memory.
    pub fn create(
        device: &iced::wgpu::Device,
        width: u32,
        height: u32,
        interop: Interop,
        wide: bool,
    ) -> Result<Self, String> {
        match interop {
            #[cfg(any(target_os = "linux", windows))]
            Interop::Cuda => Self::create_for_cuda(device, width, height, wide),
            #[cfg(target_os = "linux")]
            Interop::Vaapi => dmabuf::create(device, width, height, wide),
            #[cfg(windows)]
            Interop::D3d11 => d3d11::create(device, width, height, wide),
            #[allow(unreachable_patterns)]
            _ => {
                let _ = (device, width, height, wide);
                Err(format!(
                    "zero-copy display with {interop:?} is not implemented here"
                ))
            }
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
impl Textures {
    fn create_for_cuda(
        device: &iced::wgpu::Device,
        width: u32,
        height: u32,
        wide: bool,
    ) -> Result<Self, String> {
        use ash::vk;
        use iced::wgpu;

        // How this platform hands memory to another API.
        #[cfg(unix)]
        let (extension, handle_type) = (
            ash::khr::external_memory_fd::NAME,
            vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD,
        );
        #[cfg(windows)]
        let (extension, handle_type) = (
            ash::khr::external_memory_win32::NAME,
            vk::ExternalMemoryHandleTypeFlags::OPAQUE_WIN32,
        );

        // Chroma is half size in both directions, rounded up. 10-bit
        // samples take two bytes each (see the module notes).
        let [luma, chroma] = plane_formats(wide);
        let sizes = [
            (width, height, luma.0, luma.1, luma.2),
            (
                width.div_ceil(2),
                height.div_ceil(2),
                chroma.0,
                chroma.1,
                chroma.2,
            ),
        ];

        // SAFETY: the handles taken from wgpu's device are used only while
        // `hal` (and with it the device) is alive, for calls Vulkan allows
        // from any thread, and each object created here is handed to wgpu
        // with a callback that destroys it when wgpu is done with it.
        unsafe {
            let hal = device
                .as_hal::<wgpu::hal::api::Vulkan>()
                .ok_or("the renderer is not running on Vulkan")?;
            if !hal.enabled_device_extensions().contains(&extension) {
                return Err("the Vulkan driver cannot export image memory".to_owned());
            }
            let raw = hal.raw_device().clone();
            let instance = hal.shared_instance().raw_instance();
            let physical = hal.raw_physical_device();
            #[cfg(unix)]
            let export = ash::khr::external_memory_fd::Device::new(instance, &raw);
            #[cfg(windows)]
            let export = ash::khr::external_memory_win32::Device::new(instance, &raw);
            let memory_types = instance.get_physical_device_memory_properties(physical);

            let mut slots = Vec::with_capacity(slot_count(width, height, wide));
            let mut planes = Vec::with_capacity(slot_count(width, height, wide));
            for _ in 0..slot_count(width, height, wide) {
                let mut textures = Vec::with_capacity(2);
                let mut exported = Vec::with_capacity(2);
                for (plane_width, plane_height, channels, vk_format, format) in sizes {
                    let usage = vk::ImageUsageFlags::SAMPLED
                        | vk::ImageUsageFlags::TRANSFER_DST
                        | vk::ImageUsageFlags::TRANSFER_SRC;

                    // Does the driver insist on a dedicated allocation for
                    // an exportable image of this kind? CUDA has to be told.
                    let mut external_info = vk::PhysicalDeviceExternalImageFormatInfo::default()
                        .handle_type(handle_type);
                    let format_info = vk::PhysicalDeviceImageFormatInfo2::default()
                        .format(vk_format)
                        .ty(vk::ImageType::TYPE_2D)
                        .tiling(vk::ImageTiling::OPTIMAL)
                        .usage(usage)
                        .push_next(&mut external_info);
                    let mut external_properties = vk::ExternalImageFormatProperties::default();
                    let mut properties =
                        vk::ImageFormatProperties2::default().push_next(&mut external_properties);
                    instance
                        .get_physical_device_image_format_properties2(
                            physical,
                            &format_info,
                            &mut properties,
                        )
                        .map_err(|e| format!("exportable images are not supported: {e}"))?;
                    let features = external_properties
                        .external_memory_properties
                        .external_memory_features;
                    if !features.contains(vk::ExternalMemoryFeatureFlags::EXPORTABLE) {
                        return Err("the Vulkan driver cannot export this image format".to_owned());
                    }
                    let dedicated =
                        features.contains(vk::ExternalMemoryFeatureFlags::DEDICATED_ONLY);

                    let mut external =
                        vk::ExternalMemoryImageCreateInfo::default().handle_types(handle_type);
                    let image_info = vk::ImageCreateInfo::default()
                        .image_type(vk::ImageType::TYPE_2D)
                        .format(vk_format)
                        .extent(vk::Extent3D {
                            width: plane_width,
                            height: plane_height,
                            depth: 1,
                        })
                        .mip_levels(1)
                        .array_layers(1)
                        .samples(vk::SampleCountFlags::TYPE_1)
                        .tiling(vk::ImageTiling::OPTIMAL)
                        .usage(usage)
                        .sharing_mode(vk::SharingMode::EXCLUSIVE)
                        .initial_layout(vk::ImageLayout::UNDEFINED)
                        .push_next(&mut external);
                    let image = raw
                        .create_image(&image_info, None)
                        .map_err(|e| format!("could not create a shared image: {e}"))?;

                    // From here on the image (and then its memory) must be
                    // released on every early return.
                    let requirements = raw.get_image_memory_requirements(image);
                    let memory_type = (0..memory_types.memory_type_count).find(|index| {
                        requirements.memory_type_bits & (1 << index) != 0
                            && memory_types.memory_types[*index as usize]
                                .property_flags
                                .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
                    });
                    let Some(memory_type) = memory_type else {
                        raw.destroy_image(image, None);
                        return Err("no GPU memory type fits a shared image".to_owned());
                    };
                    let mut export_info =
                        vk::ExportMemoryAllocateInfo::default().handle_types(handle_type);
                    let mut dedicated_info =
                        vk::MemoryDedicatedAllocateInfo::default().image(image);
                    let mut allocate = vk::MemoryAllocateInfo::default()
                        .allocation_size(requirements.size)
                        .memory_type_index(memory_type)
                        .push_next(&mut export_info);
                    if dedicated {
                        allocate = allocate.push_next(&mut dedicated_info);
                    }
                    let memory = match raw.allocate_memory(&allocate, None) {
                        Ok(memory) => memory,
                        Err(e) => {
                            raw.destroy_image(image, None);
                            return Err(format!("could not allocate shared image memory: {e}"));
                        }
                    };
                    log::debug!(
                        "ZCLIFE vulkan creates image {:?} mem {:?} {}x{}",
                        image,
                        memory,
                        plane_width,
                        plane_height
                    );
                    let release = {
                        let raw = raw.clone();
                        move || {
                            log::debug!("ZCLIFE vulkan frees image {:?}", image);
                            raw.destroy_image(image, None);
                            raw.free_memory(memory, None);
                        }
                    };
                    if let Err(e) = raw.bind_image_memory(image, memory, 0) {
                        release();
                        return Err(format!("could not bind shared image memory: {e}"));
                    }
                    #[cfg(unix)]
                    let exported_handle = export
                        .get_memory_fd(
                            &vk::MemoryGetFdInfoKHR::default()
                                .memory(memory)
                                .handle_type(handle_type),
                        )
                        .map(|fd| <ShareHandle as std::os::fd::FromRawFd>::from_raw_fd(fd));
                    #[cfg(windows)]
                    let exported_handle = export
                        .get_memory_win32_handle(
                            &vk::MemoryGetWin32HandleInfoKHR::default()
                                .memory(memory)
                                .handle_type(handle_type),
                        )
                        .map(|handle| {
                            <ShareHandle as std::os::windows::io::FromRawHandle>::from_raw_handle(
                                handle as _,
                            )
                        });
                    let handle = match exported_handle {
                        Ok(handle) => handle,
                        Err(e) => {
                            release();
                            return Err(format!("could not export shared image memory: {e}"));
                        }
                    };

                    let size = wgpu::Extent3d {
                        width: plane_width,
                        height: plane_height,
                        depth_or_array_layers: 1,
                    };
                    let hal_texture = hal.texture_from_raw(
                        image,
                        &wgpu::hal::TextureDescriptor {
                            label: Some("hh-player shared plane"),
                            size,
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format,
                            usage: wgpu::TextureUses::RESOURCE
                                | wgpu::TextureUses::COPY_DST
                                | wgpu::TextureUses::COPY_SRC,
                            memory_flags: wgpu::hal::MemoryFlags::empty(),
                            view_formats: Vec::new(),
                        },
                        // wgpu calls this when the texture is dropped.
                        Some(Box::new(release)),
                    );
                    let texture = device.create_texture_from_hal::<wgpu::hal::api::Vulkan>(
                        hal_texture,
                        &wgpu::TextureDescriptor {
                            label: Some("hh-player shared plane"),
                            size,
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING
                                | wgpu::TextureUsages::COPY_DST
                                | wgpu::TextureUsages::COPY_SRC,
                            view_formats: &[],
                        },
                    );
                    textures.push(texture);
                    exported.push(Plane {
                        handle: Mutex::new(Some(handle)),
                        allocation: requirements.size,
                        dedicated,
                        width: plane_width,
                        height: plane_height,
                        channels,
                    });
                }
                let (Ok(textures), Ok(exported)) = (
                    <[wgpu::Texture; 2]>::try_from(textures),
                    <[Plane; 2]>::try_from(exported),
                ) else {
                    return Err("internal error building a texture slot".to_owned());
                };
                slots.push(textures);
                planes.push(exported);
            }

            Ok(Self {
                pool: Arc::new(Pool {
                    id: NEXT_POOL_ID.fetch_add(1, Ordering::Relaxed),
                    width,
                    height,
                    interop: Interop::Cuda,
                    wide,
                    memory: Memory::Cuda(planes),
                    free: Mutex::new((0..slot_count(width, height, wide)).collect()),
                }),
                slots,
            })
        }
    }
}

// --------------------------------------------------------------- decoder

/// One plane of a decoded frame in CUDA memory.
pub(super) struct CudaPlane {
    /// `CUdeviceptr` of the first byte.
    pub address: u64,
    pub row_bytes: usize,
}

/// A decoded frame still in GPU memory.
#[allow(dead_code)] // Each platform reads only its own variants.
pub(super) enum Source {
    /// Luma, then chroma.
    Cuda([CudaPlane; 2]),
    /// A `VASurfaceID`, both planes in one.
    Vaapi(u32),
    /// An `ID3D11Texture2D` array and the frame's slice of it.
    D3d11 {
        texture: *mut std::ffi::c_void,
        slice: u32,
    },
}

impl Source {
    pub fn interop(&self) -> Interop {
        match self {
            Source::Cuda(_) => Interop::Cuda,
            Source::Vaapi(_) => Interop::Vaapi,
            Source::D3d11 { .. } => Interop::D3d11,
        }
    }
}

/// Per plane (luma, chroma): bytes per texel, and the Vulkan and wgpu
/// formats of the plane's texture.
#[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
fn plane_formats(wide: bool) -> [(u32, ash::vk::Format, iced::wgpu::TextureFormat); 2] {
    use ash::vk::Format;
    use iced::wgpu::TextureFormat;
    if wide {
        [
            (2, Format::R8G8_UNORM, TextureFormat::Rg8Unorm),
            (4, Format::R8G8B8A8_UNORM, TextureFormat::Rgba8Unorm),
        ]
    } else {
        [
            (1, Format::R8_UNORM, TextureFormat::R8Unorm),
            (2, Format::R8G8_UNORM, TextureFormat::Rg8Unorm),
        ]
    }
}

/// A pool's textures as the decoder's API sees them. Stays on the thread
/// that created it (the decode thread).
pub(super) enum Importer {
    #[cfg(any(target_os = "linux", windows))]
    Cuda(cuda::Importer),
    #[cfg(target_os = "linux")]
    Vaapi(vaapi::Importer),
    #[cfg(windows)]
    D3d11(d3d11::Importer),
}

impl Importer {
    /// Imports every texture of `pool` into `context`: the decoder's
    /// `CUcontext`, its `VADisplay`, or its `AVD3D11VADeviceContext`.
    pub fn new(pool: &Arc<Pool>, context: *mut std::ffi::c_void) -> Result<Self, String> {
        match pool.interop {
            #[cfg(any(target_os = "linux", windows))]
            Interop::Cuda => cuda::Importer::new(pool, context).map(Importer::Cuda),
            #[cfg(target_os = "linux")]
            Interop::Vaapi => vaapi::Importer::new(pool, context).map(Importer::Vaapi),
            #[cfg(windows)]
            Interop::D3d11 => d3d11::Importer::new(pool, context).map(Importer::D3d11),
            #[allow(unreachable_patterns)]
            interop => {
                let _ = context;
                Err(format!(
                    "zero-copy display with {interop:?} is not implemented here"
                ))
            }
        }
    }

    pub fn pool_id(&self) -> u64 {
        match *self {
            #[cfg(any(target_os = "linux", windows))]
            Importer::Cuda(ref importer) => importer.pool_id(),
            #[cfg(target_os = "linux")]
            Importer::Vaapi(ref importer) => importer.pool_id(),
            #[cfg(windows)]
            Importer::D3d11(ref importer) => importer.pool_id(),
        }
    }

    /// Copies a decoded frame into slot `index`. Returns when the copy is
    /// complete, so the textures can be drawn from.
    pub fn copy(&mut self, index: usize, source: Source) -> Result<(), String> {
        match (self, source) {
            #[cfg(any(target_os = "linux", windows))]
            (Importer::Cuda(importer), Source::Cuda(planes)) => importer.copy(index, planes),
            #[cfg(target_os = "linux")]
            (Importer::Vaapi(importer), Source::Vaapi(surface)) => importer.copy(index, surface),
            #[cfg(windows)]
            (Importer::D3d11(importer), Source::D3d11 { texture, slice }) => {
                importer.copy(index, texture, slice)
            }
            #[allow(unreachable_patterns)]
            _ => Err("the frame is not from the pool's decoder API".to_owned()),
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
mod cuda {
    //! The handful of CUDA driver calls this needs, loaded from the driver's
    //! own library at run time. Declarations follow NVIDIA's `cuda.h` as
    //! mirrored in nv-codec-headers (`ffnvcodec/dynlink_cuda.h`).

    use std::ffi::{c_int, c_uint, c_ulonglong, c_void};
    use std::sync::Arc;

    /// The driver library, as nv-codec-headers' loader names it.
    #[cfg(unix)]
    const LIBRARY: &str = "libcuda.so.1";
    #[cfg(windows)]
    const LIBRARY: &str = "nvcuda.dll";

    use super::{CudaPlane, Memory, Pool};

    type CuResult = c_int;
    type CuContext = *mut c_void;
    type CuArray = *mut c_void;
    type CuMipmappedArray = *mut c_void;
    type CuExternalMemory = *mut c_void;

    const CU_MEMORYTYPE_DEVICE: c_uint = 2;
    const CU_MEMORYTYPE_ARRAY: c_uint = 3;
    const CU_AD_FORMAT_UNSIGNED_INT8: c_uint = 0x01;
    #[cfg(unix)]
    const CU_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD: c_uint = 1;
    #[cfg(windows)]
    const CU_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_WIN32: c_uint = 2;
    /// `CUDA_EXTERNAL_MEMORY_DEDICATED` in `cuda.h`.
    const CUDA_EXTERNAL_MEMORY_DEDICATED: c_uint = 0x1;

    #[repr(C)]
    struct Win32Handle {
        handle: *mut c_void,
        name: *const c_void,
    }

    #[repr(C)]
    union Handle {
        fd: c_int,
        win32: std::mem::ManuallyDrop<Win32Handle>,
    }

    #[repr(C)]
    struct ExternalMemoryHandleDesc {
        kind: c_uint,
        handle: Handle,
        size: c_ulonglong,
        flags: c_uint,
        reserved: [c_uint; 16],
    }

    #[repr(C)]
    struct Array3dDescriptor {
        width: usize,
        height: usize,
        depth: usize,
        format: c_uint,
        num_channels: c_uint,
        flags: c_uint,
    }

    #[repr(C)]
    struct ExternalMemoryMipmappedArrayDesc {
        offset: c_ulonglong,
        array_desc: Array3dDescriptor,
        num_levels: c_uint,
        reserved: [c_uint; 16],
    }

    #[repr(C)]
    struct Memcpy2d {
        src_x_in_bytes: usize,
        src_y: usize,
        src_memory_type: c_uint,
        src_host: *const c_void,
        src_device: c_ulonglong,
        src_array: CuArray,
        src_pitch: usize,

        dst_x_in_bytes: usize,
        dst_y: usize,
        dst_memory_type: c_uint,
        dst_host: *mut c_void,
        dst_device: c_ulonglong,
        dst_array: CuArray,
        dst_pitch: usize,

        width_in_bytes: usize,
        height: usize,
    }

    // `CUDAAPI` is `__stdcall` on Windows and the C convention elsewhere,
    // which is what "system" means.
    type PushCurrent = unsafe extern "system" fn(CuContext) -> CuResult;
    type PopCurrent = unsafe extern "system" fn(*mut CuContext) -> CuResult;
    type ImportExternalMemory = unsafe extern "system" fn(
        *mut CuExternalMemory,
        *const ExternalMemoryHandleDesc,
    ) -> CuResult;
    type DestroyExternalMemory = unsafe extern "system" fn(CuExternalMemory) -> CuResult;
    type GetMappedMipmappedArray = unsafe extern "system" fn(
        *mut CuMipmappedArray,
        CuExternalMemory,
        *const ExternalMemoryMipmappedArrayDesc,
    ) -> CuResult;
    type MipmappedArrayGetLevel =
        unsafe extern "system" fn(*mut CuArray, CuMipmappedArray, c_uint) -> CuResult;
    type MipmappedArrayDestroy = unsafe extern "system" fn(CuMipmappedArray) -> CuResult;
    type Memcpy2dFn = unsafe extern "system" fn(*const Memcpy2d) -> CuResult;
    type CtxSynchronize = unsafe extern "system" fn() -> CuResult;

    struct Api {
        push: PushCurrent,
        pop: PopCurrent,
        import: ImportExternalMemory,
        destroy_memory: DestroyExternalMemory,
        map_array: GetMappedMipmappedArray,
        get_level: MipmappedArrayGetLevel,
        destroy_array: MipmappedArrayDestroy,
        memcpy_2d: Memcpy2dFn,
        synchronize: CtxSynchronize,
        // Keeps the function pointers above valid.
        _library: libloading::Library,
    }

    impl Api {
        fn load() -> Result<Self, String> {
            // SAFETY: libcuda's initialisers have no preconditions, and each
            // symbol is given the signature `cuda.h` declares for it.
            unsafe {
                let library = libloading::Library::new(LIBRARY)
                    .map_err(|e| format!("could not load the CUDA driver library: {e}"))?;
                macro_rules! symbol {
                    ($name:literal) => {
                        *library
                            .get(concat!($name, "\0").as_bytes())
                            .map_err(|e| format!("CUDA driver lacks {}: {e}", $name))?
                    };
                }
                Ok(Self {
                    push: symbol!("cuCtxPushCurrent_v2"),
                    pop: symbol!("cuCtxPopCurrent_v2"),
                    import: symbol!("cuImportExternalMemory"),
                    destroy_memory: symbol!("cuDestroyExternalMemory"),
                    map_array: symbol!("cuExternalMemoryGetMappedMipmappedArray"),
                    get_level: symbol!("cuMipmappedArrayGetLevel"),
                    destroy_array: symbol!("cuMipmappedArrayDestroy"),
                    memcpy_2d: symbol!("cuMemcpy2D_v2"),
                    synchronize: symbol!("cuCtxSynchronize"),
                    _library: library,
                })
            }
        }
    }

    fn check(result: CuResult, what: &str) -> Result<(), String> {
        if result == 0 {
            Ok(())
        } else {
            Err(format!("CUDA: {what} failed with error {result}"))
        }
    }

    /// One imported texture plane.
    struct Mapped {
        memory: CuExternalMemory,
        /// The NT handle the memory was imported by, closed only after the
        /// import is destroyed (the field is dropped after `release`).
        /// Closed right after importing, its number could be handed out
        /// again for a texture of the next pool while this import was still
        /// alive (a quick change of resolution), and the NVIDIA driver then
        /// resolved the new import to this old memory: CUDA wrote frames
        /// where nothing was drawn from, and that texture (always the
        /// first of the pool) stayed black, a flash every 24 frames.
        #[cfg(windows)]
        _handle: super::ShareHandle,
        mipmapped: CuMipmappedArray,
        array: CuArray,
        row_bytes: usize,
        height: usize,
    }

    /// A pool's textures as CUDA arrays, ready to be copied into.
    /// Stays on the thread that created it (the decode thread).
    pub(in super::super) struct Importer {
        api: Api,
        context: CuContext,
        pool_id: u64,
        slots: Vec<[Mapped; 2]>,
    }

    impl Importer {
        /// Imports every texture of `pool` into the decoder's CUDA `context`.
        pub fn new(pool: &Arc<Pool>, context: *mut c_void) -> Result<Self, String> {
            let Memory::Cuda(pool_planes) = &pool.memory else {
                return Err("the pool is not for CUDA".to_owned());
            };
            let api = Api::load()?;
            let mut importer = Self {
                api,
                context,
                pool_id: pool.id,
                slots: Vec::with_capacity(pool_planes.len()),
            };
            // On failure `importer` is dropped, which releases what it holds.
            importer.with_context(|importer| {
                for planes in pool_planes {
                    let luma = importer.import(&planes[0])?;
                    let chroma = match importer.import(&planes[1]) {
                        Ok(chroma) => chroma,
                        Err(e) => {
                            importer.release(&luma);
                            return Err(e);
                        }
                    };
                    importer.slots.push([luma, chroma]);
                }
                Ok(())
            })?;
            log::debug!(
                "ZCLIFE cuda imported pool {} slot0 luma mem {:?}",
                importer.pool_id,
                importer.slots.first().map(|s| s[0].memory)
            );
            Ok(importer)
        }

        pub fn pool_id(&self) -> u64 {
            self.pool_id
        }

        /// Runs `work` with the decoder's context current on this thread.
        fn with_context<T>(
            &mut self,
            work: impl FnOnce(&mut Self) -> Result<T, String>,
        ) -> Result<T, String> {
            // SAFETY: `context` is the decoder's live CUDA context; it is
            // popped again before returning, whatever `work` did.
            unsafe {
                check((self.api.push)(self.context), "making the context current")?;
                let result = work(self);
                let mut popped = std::ptr::null_mut();
                (self.api.pop)(&mut popped);
                result
            }
        }

        /// Call with the context current.
        fn import(&self, plane: &super::Plane) -> Result<Mapped, String> {
            let shared = plane
                .handle
                .lock()
                .ok()
                .and_then(|mut handle| handle.take())
                .ok_or("texture memory was already imported")?;
            // SAFETY: the descriptors describe exactly the image the
            // renderer created (size, 8-bit channels, one level), and the
            // out-pointers are valid for the duration of each call.
            unsafe {
                // A file descriptor becomes CUDA's on a successful import
                // and stays ours to close otherwise. An NT handle stays ours
                // either way and is kept open as long as the import (see `Mapped`).
                #[cfg(unix)]
                let (kind, handle, raw_fd) = {
                    let raw_fd = std::os::fd::IntoRawFd::into_raw_fd(shared);
                    (
                        CU_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD,
                        Handle { fd: raw_fd },
                        raw_fd,
                    )
                };
                #[cfg(windows)]
                let (kind, handle) = (
                    CU_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_WIN32,
                    Handle {
                        win32: std::mem::ManuallyDrop::new(Win32Handle {
                            handle: std::os::windows::io::AsRawHandle::as_raw_handle(&shared),
                            name: std::ptr::null(),
                        }),
                    },
                );
                let description = ExternalMemoryHandleDesc {
                    kind,
                    handle,
                    size: plane.allocation,
                    flags: if plane.dedicated {
                        CUDA_EXTERNAL_MEMORY_DEDICATED
                    } else {
                        0
                    },
                    reserved: [0; 16],
                };
                let mut memory = std::ptr::null_mut();
                let imported = check(
                    (self.api.import)(&mut memory, &description),
                    "importing texture memory",
                );
                #[cfg(unix)]
                if imported.is_err() {
                    drop(<super::ShareHandle as std::os::fd::FromRawFd>::from_raw_fd(
                        raw_fd,
                    ));
                }
                imported?;
                let description = ExternalMemoryMipmappedArrayDesc {
                    offset: 0,
                    array_desc: Array3dDescriptor {
                        width: plane.width as usize,
                        height: plane.height as usize,
                        depth: 0,
                        format: CU_AD_FORMAT_UNSIGNED_INT8,
                        num_channels: plane.channels,
                        flags: 0,
                    },
                    num_levels: 1,
                    reserved: [0; 16],
                };
                let mut mipmapped = std::ptr::null_mut();
                if let Err(e) = check(
                    (self.api.map_array)(&mut mipmapped, memory, &description),
                    "mapping texture memory",
                ) {
                    (self.api.destroy_memory)(memory);
                    return Err(e);
                }
                let mut array = std::ptr::null_mut();
                if let Err(e) = check(
                    (self.api.get_level)(&mut array, mipmapped, 0),
                    "getting the texture's array",
                ) {
                    (self.api.destroy_array)(mipmapped);
                    (self.api.destroy_memory)(memory);
                    return Err(e);
                }
                Ok(Mapped {
                    memory,
                    #[cfg(windows)]
                    _handle: shared,
                    mipmapped,
                    array,
                    row_bytes: (plane.width * plane.channels) as usize,
                    height: plane.height as usize,
                })
            }
        }

        /// Call with the context current.
        fn release(&self, mapped: &Mapped) {
            // SAFETY: both handles came from this API and are released once.
            unsafe {
                (self.api.destroy_array)(mapped.mipmapped);
                (self.api.destroy_memory)(mapped.memory);
            }
        }

        /// Copies a decoded frame's two planes into slot `index`. Returns
        /// when the copy is complete, so the textures can be drawn from.
        pub fn copy(&mut self, index: usize, planes: [CudaPlane; 2]) -> Result<(), String> {
            self.with_context(|importer| {
                let slot = importer.slots.get(index).ok_or("no such texture slot")?;
                for (source, target) in planes.iter().zip(slot) {
                    if source.row_bytes < target.row_bytes {
                        return Err("decoded frame is narrower than its texture".to_owned());
                    }
                    let copy = Memcpy2d {
                        src_x_in_bytes: 0,
                        src_y: 0,
                        src_memory_type: CU_MEMORYTYPE_DEVICE,
                        src_host: std::ptr::null(),
                        src_device: source.address,
                        src_array: std::ptr::null_mut(),
                        src_pitch: source.row_bytes,
                        dst_x_in_bytes: 0,
                        dst_y: 0,
                        dst_memory_type: CU_MEMORYTYPE_ARRAY,
                        dst_host: std::ptr::null_mut(),
                        dst_device: 0,
                        dst_array: target.array,
                        dst_pitch: 0,
                        width_in_bytes: target.row_bytes,
                        height: target.height,
                    };
                    // SAFETY: the source is a live decoded frame at least
                    // `row_bytes` x `height` large (checked above and by the
                    // caller's size match); the target is our own array.
                    check(
                        unsafe { (importer.api.memcpy_2d)(&copy) },
                        "copying a frame",
                    )?;
                }
                // A device-to-array copy returns before it is done. The
                // renderer must not sample the planes until it is: at 4K
                // it often did, and drew a frame with an empty luma plane
                // (near black, tinted by the chroma).
                // SAFETY: the context is current (`with_context`).
                check(
                    unsafe { (importer.api.synchronize)() },
                    "waiting for a frame copy",
                )?;
                Ok(())
            })
        }
    }

    impl Drop for Importer {
        fn drop(&mut self) {
            log::debug!("ZCLIFE cuda releases pool {}", self.pool_id);
            let slots = std::mem::take(&mut self.slots);
            let _ = self.with_context(|importer| {
                for slot in &slots {
                    for mapped in slot {
                        importer.release(mapped);
                    }
                }
                Ok(())
            });
        }
    }
}

#[cfg(target_os = "linux")]
mod dmabuf {
    //! The renderer's half for VA-API: linear textures whose memory leaves
    //! as one dma-buf per slot.

    use std::sync::{Arc, Mutex};

    use ash::vk;
    use iced::wgpu;

    use super::{plane_formats, Dmabuf, Interop, Memory, Pool, Textures, NEXT_POOL_ID, slot_count};

    /// A slot's allocation, freed once both of its images are gone.
    struct Allocation {
        device: ash::Device,
        memory: vk::DeviceMemory,
    }

    impl Drop for Allocation {
        fn drop(&mut self) {
            // SAFETY: the images bound to it hold the last references, and
            // are destroyed before they let go.
            unsafe { self.device.free_memory(self.memory, None) }
        }
    }

    pub(super) fn create(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        wide: bool,
    ) -> Result<Textures, String> {
        let handle_type = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
        let usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
        // Chroma is half size in both directions, rounded up.
        let [luma, chroma] = plane_formats(wide);
        let planes = [
            (width, height, luma.1, luma.2),
            (width.div_ceil(2), height.div_ceil(2), chroma.1, chroma.2),
        ];

        // SAFETY: as in `Textures::create_for_cuda`: wgpu's handles are used
        // while `hal` is alive, and every object made here goes to wgpu with
        // a callback that destroys it.
        unsafe {
            let hal = device
                .as_hal::<wgpu::hal::api::Vulkan>()
                .ok_or("the renderer is not running on Vulkan")?;
            let extensions = hal.enabled_device_extensions();
            if !extensions.contains(&ash::khr::external_memory_fd::NAME)
                || !extensions.contains(&ash::ext::external_memory_dma_buf::NAME)
            {
                return Err("the Vulkan driver cannot export dma-bufs".to_owned());
            }
            let raw = hal.raw_device().clone();
            let instance = hal.shared_instance().raw_instance();
            let physical = hal.raw_physical_device();
            let export = ash::khr::external_memory_fd::Device::new(instance, &raw);
            let memory_types = instance.get_physical_device_memory_properties(physical);

            for (_, _, format, _) in planes {
                let mut external_info =
                    vk::PhysicalDeviceExternalImageFormatInfo::default().handle_type(handle_type);
                let format_info = vk::PhysicalDeviceImageFormatInfo2::default()
                    .format(format)
                    .ty(vk::ImageType::TYPE_2D)
                    .tiling(vk::ImageTiling::LINEAR)
                    .usage(usage)
                    .push_next(&mut external_info);
                let mut external_properties = vk::ExternalImageFormatProperties::default();
                let mut properties =
                    vk::ImageFormatProperties2::default().push_next(&mut external_properties);
                instance
                    .get_physical_device_image_format_properties2(
                        physical,
                        &format_info,
                        &mut properties,
                    )
                    .map_err(|e| format!("linear dma-buf images are not supported: {e}"))?;
                let features = external_properties
                    .external_memory_properties
                    .external_memory_features;
                if !features.contains(vk::ExternalMemoryFeatureFlags::EXPORTABLE) {
                    return Err("the Vulkan driver cannot export linear images".to_owned());
                }
                // Both planes share one allocation, which rules this out.
                if features.contains(vk::ExternalMemoryFeatureFlags::DEDICATED_ONLY) {
                    return Err("the Vulkan driver exports images only alone".to_owned());
                }
            }

            let mut slots = Vec::with_capacity(slot_count(width, height, wide));
            let mut buffers = Vec::with_capacity(slot_count(width, height, wide));
            for _ in 0..slot_count(width, height, wide) {
                let mut images = Vec::with_capacity(2);
                let destroy = |images: &[vk::Image]| {
                    for image in images {
                        raw.destroy_image(*image, None);
                    }
                };
                for (plane_width, plane_height, format, _) in planes {
                    let mut external =
                        vk::ExternalMemoryImageCreateInfo::default().handle_types(handle_type);
                    let info = vk::ImageCreateInfo::default()
                        .image_type(vk::ImageType::TYPE_2D)
                        .format(format)
                        .extent(vk::Extent3D {
                            width: plane_width,
                            height: plane_height,
                            depth: 1,
                        })
                        .mip_levels(1)
                        .array_layers(1)
                        .samples(vk::SampleCountFlags::TYPE_1)
                        .tiling(vk::ImageTiling::LINEAR)
                        .usage(usage)
                        .sharing_mode(vk::SharingMode::EXCLUSIVE)
                        .initial_layout(vk::ImageLayout::UNDEFINED)
                        .push_next(&mut external);
                    match raw.create_image(&info, None) {
                        Ok(image) => images.push(image),
                        Err(e) => {
                            destroy(&images);
                            return Err(format!("could not create a linear image: {e}"));
                        }
                    }
                }
                let needs = [
                    raw.get_image_memory_requirements(images[0]),
                    raw.get_image_memory_requirements(images[1]),
                ];
                // Chroma after luma, page aligned, as VA drivers like it.
                let align = needs[1].alignment.max(4096);
                let chroma_at = needs[0].size.div_ceil(align) * align;
                let size = chroma_at + needs[1].size;
                let fits = needs[0].memory_type_bits & needs[1].memory_type_bits;
                let fitting = |index: &u32| fits & (1 << index) != 0;
                let memory_type = (0..memory_types.memory_type_count)
                    .filter(fitting)
                    .find(|index| {
                        memory_types.memory_types[*index as usize]
                            .property_flags
                            .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
                    })
                    .or_else(|| (0..memory_types.memory_type_count).find(fitting));
                let Some(memory_type) = memory_type else {
                    destroy(&images);
                    return Err("no memory type fits both planes".to_owned());
                };
                let mut export_info =
                    vk::ExportMemoryAllocateInfo::default().handle_types(handle_type);
                let allocate = vk::MemoryAllocateInfo::default()
                    .allocation_size(size)
                    .memory_type_index(memory_type)
                    .push_next(&mut export_info);
                let memory = match raw.allocate_memory(&allocate, None) {
                    Ok(memory) => memory,
                    Err(e) => {
                        destroy(&images);
                        return Err(format!("could not allocate dma-buf memory: {e}"));
                    }
                };
                let allocation = Arc::new(Allocation {
                    device: raw.clone(),
                    memory,
                });
                let bound = raw
                    .bind_image_memory(images[0], memory, 0)
                    .and_then(|()| raw.bind_image_memory(images[1], memory, chroma_at));
                if let Err(e) = bound {
                    destroy(&images);
                    return Err(format!("could not bind dma-buf memory: {e}"));
                }
                let subresource = vk::ImageSubresource {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    mip_level: 0,
                    array_layer: 0,
                };
                let layouts = [
                    raw.get_image_subresource_layout(images[0], subresource),
                    raw.get_image_subresource_layout(images[1], subresource),
                ];
                let fd = match export.get_memory_fd(
                    &vk::MemoryGetFdInfoKHR::default()
                        .memory(memory)
                        .handle_type(handle_type),
                ) {
                    Ok(fd) => <super::ShareHandle as std::os::fd::FromRawFd>::from_raw_fd(fd),
                    Err(e) => {
                        destroy(&images);
                        return Err(format!("could not export dma-buf memory: {e}"));
                    }
                };

                let mut textures = Vec::with_capacity(2);
                for (image, (plane_width, plane_height, _, format)) in images.iter().zip(planes) {
                    let size = wgpu::Extent3d {
                        width: plane_width,
                        height: plane_height,
                        depth_or_array_layers: 1,
                    };
                    let release = {
                        let (raw, image, allocation) = (raw.clone(), *image, allocation.clone());
                        move || {
                            raw.destroy_image(image, None);
                            drop(allocation);
                        }
                    };
                    let hal_texture = hal.texture_from_raw(
                        *image,
                        &wgpu::hal::TextureDescriptor {
                            label: Some("hh-player dma-buf plane"),
                            size,
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format,
                            usage: wgpu::TextureUses::RESOURCE | wgpu::TextureUses::COPY_DST,
                            memory_flags: wgpu::hal::MemoryFlags::empty(),
                            view_formats: Vec::new(),
                        },
                        Some(Box::new(release)),
                    );
                    textures.push(device.create_texture_from_hal::<wgpu::hal::api::Vulkan>(
                        hal_texture,
                        &wgpu::TextureDescriptor {
                            label: Some("hh-player dma-buf plane"),
                            size,
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING
                                | wgpu::TextureUsages::COPY_DST,
                            view_formats: &[],
                        },
                    ));
                }
                // The textures own the images and the allocation now.
                drop(allocation);
                let Ok(textures) = <[wgpu::Texture; 2]>::try_from(textures) else {
                    return Err("internal error building a texture slot".to_owned());
                };
                slots.push(textures);
                buffers.push(Dmabuf {
                    handle: Mutex::new(Some(fd)),
                    size,
                    offsets: [layouts[0].offset, chroma_at + layouts[1].offset],
                    pitches: [layouts[0].row_pitch, layouts[1].row_pitch],
                });
            }

            Ok(Textures {
                pool: Arc::new(Pool {
                    id: NEXT_POOL_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                    width,
                    height,
                    interop: Interop::Vaapi,
                    wide,
                    memory: Memory::Dmabuf(buffers),
                    free: Mutex::new((0..slot_count(width, height, wide)).collect()),
                }),
                slots,
            })
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) use vaapi::{Exported, Importer as VaapiImporter};

#[cfg(target_os = "linux")]
mod vaapi {
    //! The decode thread's half for VA-API: each slot's dma-buf as a VA
    //! surface, filled by the video processor. libva is loaded at run time,
    //! with declarations following `va.h`, `va_vpp.h` and `va_drmcommon.h`.

    use std::ffi::{c_int, c_uint, c_void};
    use std::sync::Arc;

    use super::{Memory, Pool};

    const LIBRARY: &str = "libva.so.2";

    type Display = *mut c_void;
    type Status = c_int;
    type Id = c_uint;

    const VA_RT_FORMAT_YUV420: c_uint = 0x1;
    const VA_RT_FORMAT_YUV420_10: c_uint = 0x100;
    const VA_PROFILE_NONE: c_int = -1;
    const VA_ENTRYPOINT_VIDEO_PROC: c_int = 10;
    const VA_PROGRESSIVE: c_int = 0x1;
    const VA_PROC_PIPELINE_PARAMETER_BUFFER: c_int = 41;
    const VA_SURFACE_ATTRIB_MEMORY_TYPE: c_int = 6;
    const VA_SURFACE_ATTRIB_EXTERNAL_BUFFER_DESCRIPTOR: c_int = 7;
    const VA_SURFACE_ATTRIB_SETTABLE: c_uint = 0x2;
    const VA_GENERIC_VALUE_INTEGER: c_int = 1;
    const VA_GENERIC_VALUE_POINTER: c_int = 3;
    const VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2: c_int = 0x4000_0000;
    /// `VA_FOURCC_NV12`, which is also `DRM_FORMAT_NV12`.
    const NV12: u32 = u32::from_le_bytes(*b"NV12");
    /// `VA_FOURCC_P010`, also `DRM_FORMAT_P010`.
    const P010: u32 = u32::from_le_bytes(*b"P010");
    const DRM_FORMAT_MOD_LINEAR: u64 = 0;

    #[repr(C)]
    #[derive(Clone, Copy)]
    union GenericUnion {
        i: c_int,
        p: *mut c_void,
    }

    #[repr(C)]
    struct GenericValue {
        kind: c_int,
        value: GenericUnion,
    }

    #[repr(C)]
    struct SurfaceAttrib {
        kind: c_int,
        flags: c_uint,
        value: GenericValue,
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct PrimeObject {
        fd: c_int,
        size: u32,
        modifier: u64,
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct PrimeLayer {
        drm_format: u32,
        num_planes: u32,
        object_index: [u32; 4],
        offset: [u32; 4],
        pitch: [u32; 4],
    }

    /// `VADRMPRIMESurfaceDescriptor`.
    #[repr(C)]
    #[derive(Default)]
    struct PrimeDescriptor {
        fourcc: u32,
        width: u32,
        height: u32,
        num_objects: u32,
        objects: [PrimeObject; 4],
        num_layers: u32,
        layers: [PrimeLayer; 4],
    }

    #[repr(C)]
    struct Rectangle {
        x: i16,
        y: i16,
        width: u16,
        height: u16,
    }

    /// The start of `VAProcPipelineParameterBuffer`; the rest stays zero
    /// (no filters, no colour standard conversion, no references), and is
    /// longer than any libva version's struct so the driver never reads past.
    #[repr(C)]
    struct PipelineParameters {
        surface: Id,
        surface_region: *const Rectangle,
        surface_color_standard: c_int,
        output_region: *const Rectangle,
        rest: [u64; 64],
    }

    type CreateSurfaces = unsafe extern "C" fn(
        Display,
        c_uint,
        c_uint,
        c_uint,
        *mut Id,
        c_uint,
        *mut SurfaceAttrib,
        c_uint,
    ) -> Status;
    type DestroySurfaces = unsafe extern "C" fn(Display, *mut Id, c_int) -> Status;
    type CreateConfig =
        unsafe extern "C" fn(Display, c_int, c_int, *mut c_void, c_int, *mut Id) -> Status;
    type DestroyConfig = unsafe extern "C" fn(Display, Id) -> Status;
    type CreateContext =
        unsafe extern "C" fn(Display, Id, c_int, c_int, c_int, *mut Id, c_int, *mut Id) -> Status;
    type DestroyContext = unsafe extern "C" fn(Display, Id) -> Status;
    type CreateBuffer =
        unsafe extern "C" fn(Display, Id, c_int, c_uint, c_uint, *mut c_void, *mut Id) -> Status;
    type DestroyBuffer = unsafe extern "C" fn(Display, Id) -> Status;
    type BeginPicture = unsafe extern "C" fn(Display, Id, Id) -> Status;
    type RenderPicture = unsafe extern "C" fn(Display, Id, *mut Id, c_int) -> Status;
    type EndPicture = unsafe extern "C" fn(Display, Id) -> Status;
    type SyncSurface = unsafe extern "C" fn(Display, Id) -> Status;
    type ExportSurfaceHandle = unsafe extern "C" fn(Display, Id, u32, u32, *mut c_void) -> Status;

    struct Api {
        create_surfaces: CreateSurfaces,
        destroy_surfaces: DestroySurfaces,
        create_config: CreateConfig,
        destroy_config: DestroyConfig,
        create_context: CreateContext,
        destroy_context: DestroyContext,
        create_buffer: CreateBuffer,
        destroy_buffer: DestroyBuffer,
        begin_picture: BeginPicture,
        render_picture: RenderPicture,
        end_picture: EndPicture,
        sync_surface: SyncSurface,
        /// Absent from libva before 2.1; only the video layer needs it.
        export_surface_handle: Option<ExportSurfaceHandle>,
        // Keeps the function pointers above valid.
        _library: libloading::Library,
    }

    impl Api {
        fn load() -> Result<Self, String> {
            // SAFETY: loading libva runs no code with preconditions, and
            // each symbol is given the signature `va.h` declares for it.
            unsafe {
                let library = libloading::Library::new(LIBRARY)
                    .map_err(|e| format!("could not load libva: {e}"))?;
                macro_rules! symbol {
                    ($name:literal) => {
                        *library
                            .get(concat!($name, "\0").as_bytes())
                            .map_err(|e| format!("libva lacks {}: {e}", $name))?
                    };
                }
                Ok(Self {
                    create_surfaces: symbol!("vaCreateSurfaces"),
                    destroy_surfaces: symbol!("vaDestroySurfaces"),
                    create_config: symbol!("vaCreateConfig"),
                    destroy_config: symbol!("vaDestroyConfig"),
                    create_context: symbol!("vaCreateContext"),
                    destroy_context: symbol!("vaDestroyContext"),
                    create_buffer: symbol!("vaCreateBuffer"),
                    destroy_buffer: symbol!("vaDestroyBuffer"),
                    begin_picture: symbol!("vaBeginPicture"),
                    render_picture: symbol!("vaRenderPicture"),
                    end_picture: symbol!("vaEndPicture"),
                    sync_surface: symbol!("vaSyncSurface"),
                    export_surface_handle: library
                        .get::<ExportSurfaceHandle>(b"vaExportSurfaceHandle\0")
                        .ok()
                        .map(|symbol| *symbol),
                    _library: library,
                })
            }
        }
    }

    fn check(status: Status, what: &str) -> Result<(), String> {
        if status == 0 {
            Ok(())
        } else {
            Err(format!("VA-API: {what} failed with status {status}"))
        }
    }

    /// A surface shared as dma-bufs (`Importer::export`).
    pub(in super::super) struct Exported {
        /// DRM fourcc of the whole picture (NV12, P010).
        pub fourcc: u32,
        pub width: u32,
        pub height: u32,
        /// The buffers, each with its format modifier.
        pub objects: Vec<(std::os::fd::OwnedFd, u64)>,
        /// Per plane: which buffer, where in it, bytes per row.
        pub planes: Vec<(usize, u32, u32)>,
    }

    pub(in super::super) struct Importer {
        api: Api,
        display: Display,
        pool_id: u64,
        width: u32,
        height: u32,
        wide: bool,
        /// One per slot.
        surfaces: Vec<Id>,
        config: Option<Id>,
        context: Option<Id>,
    }

    impl Importer {
        /// Wraps every slot of `pool` in a VA surface on `display`, the
        /// decoder's, and sets up the video processor to copy into them.
        pub fn new(pool: &Arc<Pool>, display: *mut c_void) -> Result<Self, String> {
            let Memory::Dmabuf(buffers) = &pool.memory else {
                return Err("the pool is not for VA-API".to_owned());
            };
            let mut importer = Self {
                api: Api::load()?,
                display,
                pool_id: pool.id,
                width: pool.width,
                height: pool.height,
                wide: pool.wide,
                surfaces: Vec::with_capacity(buffers.len()),
                config: None,
                context: None,
            };
            // On failure `importer` is dropped, which releases what it holds.
            for buffer in buffers {
                let surface = importer.import(buffer)?;
                importer.surfaces.push(surface);
            }
            importer.start_processor()?;
            Ok(importer)
        }

        /// Like `new`, for a pool whose memory nobody else made (the video
        /// layer's, `Memory::Layer`): the surfaces are made here, to be
        /// shared with the compositor through `export`.
        pub fn new_owned(pool: &Arc<Pool>, display: *mut c_void) -> Result<Self, String> {
            let Memory::Layer = &pool.memory else {
                return Err("the pool is not the video layer's".to_owned());
            };
            let mut importer = Self {
                api: Api::load()?,
                display,
                pool_id: pool.id,
                width: pool.width,
                height: pool.height,
                wide: pool.wide,
                surfaces: vec![0; pool.slots()],
                config: None,
                context: None,
            };
            if importer.api.export_surface_handle.is_none() {
                importer.surfaces.clear();
                return Err("libva is too old to share surfaces (before 2.1)".to_owned());
            }
            // SAFETY: the out array holds as many ids as asked for.
            let status = unsafe {
                (importer.api.create_surfaces)(
                    display,
                    if importer.wide {
                        VA_RT_FORMAT_YUV420_10
                    } else {
                        VA_RT_FORMAT_YUV420
                    },
                    importer.width,
                    importer.height,
                    importer.surfaces.as_mut_ptr(),
                    importer.surfaces.len() as c_uint,
                    std::ptr::null_mut(),
                    0,
                )
            };
            if status != 0 {
                importer.surfaces.clear();
                return Err(format!(
                    "VA-API: creating surfaces failed with status {status}"
                ));
            }
            importer.start_processor()?;
            Ok(importer)
        }

        /// Surface `index` as dma-bufs, for the compositor. The descriptors
        /// are new and ours to close.
        pub fn export(&self, index: usize) -> Result<Exported, String> {
            const READ_ONLY: u32 = 0x1;
            const COMPOSED_LAYERS: u32 = 0x8;
            let surface = *self.surfaces.get(index).ok_or("no such surface")?;
            let export = self
                .api
                .export_surface_handle
                .ok_or("libva cannot share surfaces")?;
            let mut descriptor = PrimeDescriptor::default();
            // SAFETY: the descriptor is the struct the call fills in.
            check(
                unsafe {
                    export(
                        self.display,
                        surface,
                        VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2 as u32,
                        READ_ONLY | COMPOSED_LAYERS,
                        (&mut descriptor as *mut PrimeDescriptor).cast(),
                    )
                },
                "sharing a surface",
            )?;
            let count = (descriptor.num_objects as usize).min(4);
            let objects: Vec<(std::os::fd::OwnedFd, u64)> = descriptor.objects[..count]
                .iter()
                .map(|object| {
                    // SAFETY: the call made this descriptor for us.
                    let fd = unsafe { std::os::fd::FromRawFd::from_raw_fd(object.fd) };
                    (fd, object.modifier)
                })
                .collect();
            if descriptor.num_layers != 1 {
                return Err("the shared surface is not one layer".to_owned());
            }
            let layer = descriptor.layers[0];
            let planes = (0..(layer.num_planes as usize).min(4))
                .map(|plane| {
                    (
                        layer.object_index[plane] as usize,
                        layer.offset[plane],
                        layer.pitch[plane],
                    )
                })
                .collect();
            Ok(Exported {
                fourcc: layer.drm_format,
                width: descriptor.width,
                height: descriptor.height,
                objects,
                planes,
            })
        }

        /// Sets up the video processor that copies frames into the surfaces.
        fn start_processor(&mut self) -> Result<(), String> {
            let display = self.display;
            let importer = self;
            // SAFETY: `display` is the decoder's live display; the out
            // pointers are valid for each call.
            unsafe {
                let mut config = 0;
                check(
                    (importer.api.create_config)(
                        display,
                        VA_PROFILE_NONE,
                        VA_ENTRYPOINT_VIDEO_PROC,
                        std::ptr::null_mut(),
                        0,
                        &mut config,
                    ),
                    "creating a video processor",
                )?;
                importer.config = Some(config);
                let mut context = 0;
                check(
                    (importer.api.create_context)(
                        display,
                        config,
                        importer.width as c_int,
                        importer.height as c_int,
                        VA_PROGRESSIVE,
                        importer.surfaces.as_mut_ptr(),
                        importer.surfaces.len() as c_int,
                        &mut context,
                    ),
                    "creating a video processing context",
                )?;
                importer.context = Some(context);
            }
            Ok(())
        }

        pub fn pool_id(&self) -> u64 {
            self.pool_id
        }

        fn import(&self, buffer: &super::Dmabuf) -> Result<Id, String> {
            let fd = buffer
                .handle
                .lock()
                .ok()
                .and_then(|mut handle| handle.take())
                .ok_or("dma-buf was already imported")?;
            let narrow = |value: u64| {
                u32::try_from(value).map_err(|_| "dma-buf layout out of range".to_owned())
            };
            let fourcc = if self.wide { P010 } else { NV12 };
            let mut descriptor = PrimeDescriptor {
                fourcc,
                width: self.width,
                height: self.height,
                num_objects: 1,
                num_layers: 1,
                ..PrimeDescriptor::default()
            };
            descriptor.objects[0] = PrimeObject {
                fd: std::os::fd::AsRawFd::as_raw_fd(&fd),
                size: narrow(buffer.size)?,
                modifier: DRM_FORMAT_MOD_LINEAR,
            };
            descriptor.layers[0] = PrimeLayer {
                drm_format: fourcc,
                num_planes: 2,
                object_index: [0; 4],
                offset: [narrow(buffer.offsets[0])?, narrow(buffer.offsets[1])?, 0, 0],
                pitch: [narrow(buffer.pitches[0])?, narrow(buffer.pitches[1])?, 0, 0],
            };
            let mut attributes = [
                SurfaceAttrib {
                    kind: VA_SURFACE_ATTRIB_MEMORY_TYPE,
                    flags: VA_SURFACE_ATTRIB_SETTABLE,
                    value: GenericValue {
                        kind: VA_GENERIC_VALUE_INTEGER,
                        value: GenericUnion {
                            i: VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2,
                        },
                    },
                },
                SurfaceAttrib {
                    kind: VA_SURFACE_ATTRIB_EXTERNAL_BUFFER_DESCRIPTOR,
                    flags: VA_SURFACE_ATTRIB_SETTABLE,
                    value: GenericValue {
                        kind: VA_GENERIC_VALUE_POINTER,
                        value: GenericUnion {
                            p: (&mut descriptor as *mut PrimeDescriptor).cast(),
                        },
                    },
                },
            ];
            let mut surface = 0;
            // SAFETY: the descriptor describes the buffer the renderer
            // made; the driver takes its own reference to the dma-buf, so
            // ours is closed when `fd` drops after the call.
            check(
                unsafe {
                    (self.api.create_surfaces)(
                        self.display,
                        if self.wide {
                            VA_RT_FORMAT_YUV420_10
                        } else {
                            VA_RT_FORMAT_YUV420
                        },
                        self.width,
                        self.height,
                        &mut surface,
                        1,
                        attributes.as_mut_ptr(),
                        attributes.len() as c_uint,
                    )
                },
                "importing a dma-buf",
            )?;
            drop(fd);
            Ok(surface)
        }

        /// Copies decoded `surface` into slot `index` and waits until done.
        pub fn copy(&mut self, index: usize, surface: u32) -> Result<(), String> {
            let target = *self.surfaces.get(index).ok_or("no such texture slot")?;
            let context = self.context.ok_or("no video processing context")?;
            // Decoded surfaces are often taller than the picture (1088 for
            // 1080); naming both regions keeps the copy from scaling.
            let region = Rectangle {
                x: 0,
                y: 0,
                width: self.width as u16,
                height: self.height as u16,
            };
            let mut parameters = PipelineParameters {
                surface,
                surface_region: &region,
                surface_color_standard: 0,
                output_region: &region,
                rest: [0; 64],
            };
            // SAFETY: the parameters and the region they point at outlive
            // `end_picture`, after which the driver no longer reads them.
            unsafe {
                let mut buffer = 0;
                check(
                    (self.api.create_buffer)(
                        self.display,
                        context,
                        VA_PROC_PIPELINE_PARAMETER_BUFFER,
                        std::mem::size_of::<PipelineParameters>() as c_uint,
                        1,
                        (&mut parameters as *mut PipelineParameters).cast(),
                        &mut buffer,
                    ),
                    "creating processing parameters",
                )?;
                let result = check(
                    (self.api.begin_picture)(self.display, context, target),
                    "starting a frame copy",
                )
                .and_then(|()| {
                    check(
                        (self.api.render_picture)(self.display, context, &mut buffer, 1),
                        "copying a frame",
                    )
                })
                .and_then(|()| {
                    check(
                        (self.api.end_picture)(self.display, context),
                        "finishing a frame copy",
                    )
                });
                (self.api.destroy_buffer)(self.display, buffer);
                result?;
                // As with CUDA: the renderer must not sample the slot before
                // the copy has landed.
                check(
                    (self.api.sync_surface)(self.display, target),
                    "waiting for a frame copy",
                )
            }
        }
    }

    impl Drop for Importer {
        fn drop(&mut self) {
            // SAFETY: each id came from this display and is released once.
            unsafe {
                if let Some(context) = self.context.take() {
                    (self.api.destroy_context)(self.display, context);
                }
                if let Some(config) = self.config.take() {
                    (self.api.destroy_config)(self.display, config);
                }
                if !self.surfaces.is_empty() {
                    (self.api.destroy_surfaces)(
                        self.display,
                        self.surfaces.as_mut_ptr(),
                        self.surfaces.len() as c_int,
                    );
                }
            }
        }
    }
}

#[cfg(windows)]
mod d3d11 {
    //! Direct3D 11 frames into the Vulkan renderer. Direct3D cannot open
    //! memory Vulkan allocated, so the renderer makes the shared textures in
    //! Direct3D, on a device of its own on the same card, and imports them;
    //! the decode thread opens them on the decoder's device by NT handle.

    use std::ffi::c_void;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::sync::{Arc, Mutex};

    use ash::vk;
    use iced::wgpu;
    use windows::core::{Interface, PCWSTR};
    use windows::Win32::Foundation::{HANDLE, HMODULE, LUID};
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_FORMAT_P010, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4, IDXGIResource1, DXGI_SHARED_RESOURCE_READ,
        DXGI_SHARED_RESOURCE_WRITE,
    };

    use super::{plane_formats, Interop, Memory, Pool, ShareHandle, Textures, NEXT_POOL_ID, slot_count};

    /// The start of FFmpeg's `AVD3D11VADeviceContext` (hwcontext_d3d11va.h).
    #[repr(C)]
    struct DeviceContext {
        device: *mut c_void,
        device_context: *mut c_void,
        video_device: *mut c_void,
        video_context: *mut c_void,
        lock: Option<unsafe extern "C" fn(*mut c_void)>,
        unlock: Option<unsafe extern "C" fn(*mut c_void)>,
        lock_ctx: *mut c_void,
    }

    /// A Direct3D object handed between threads. Direct3D 11 devices and
    /// resources are free-threaded; only the immediate context is not, and
    /// it is used under the decoder's lock.
    struct Com<T>(T);
    // SAFETY: see above.
    unsafe impl<T> Send for Com<T> {}
    unsafe impl<T> Sync for Com<T> {}

    /// NV12 and P010 need even sizes.
    fn even(value: u32) -> u32 {
        value.div_ceil(2) * 2
    }

    fn formats(wide: bool) -> (DXGI_FORMAT, vk::Format) {
        if wide {
            (
                DXGI_FORMAT_P010,
                vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16,
            )
        } else {
            (DXGI_FORMAT_NV12, vk::Format::G8_B8R8_2PLANE_420_UNORM)
        }
    }

    /// An imported image, its memory and the Direct3D texture behind them,
    /// released once the textures of both planes are gone.
    struct Image {
        device: ash::Device,
        image: vk::Image,
        memory: vk::DeviceMemory,
        _texture: Com<ID3D11Texture2D>,
    }

    impl Drop for Image {
        fn drop(&mut self) {
            // SAFETY: the plane textures held the last references and wgpu
            // is done with them.
            unsafe {
                self.device.destroy_image(self.image, None);
                self.device.free_memory(self.memory, None);
            }
        }
    }

    pub(super) fn create(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        wide: bool,
    ) -> Result<Textures, String> {
        let handle_type = vk::ExternalMemoryHandleTypeFlags::D3D11_TEXTURE;
        let (dxgi_format, vk_format) = formats(wide);
        let (texture_width, texture_height) = (even(width), even(height));
        let usage = vk::ImageUsageFlags::SAMPLED;
        let flags = vk::ImageCreateFlags::MUTABLE_FORMAT;

        // SAFETY: as in `Textures::create_for_cuda`: wgpu's handles are used
        // while `hal` is alive, and every object made here goes to wgpu with
        // a callback that destroys it.
        unsafe {
            let hal = device
                .as_hal::<wgpu::hal::api::Vulkan>()
                .ok_or("the renderer is not running on Vulkan")?;
            if !hal
                .enabled_device_extensions()
                .contains(&ash::khr::external_memory_win32::NAME)
            {
                return Err("the Vulkan driver cannot import Direct3D textures".to_owned());
            }
            let raw = hal.raw_device().clone();
            let instance = hal.shared_instance().raw_instance();
            let physical = hal.raw_physical_device();
            let import = ash::khr::external_memory_win32::Device::new(instance, &raw);
            let memory_types = instance.get_physical_device_memory_properties(physical);

            // Can the driver import such a texture at all?
            let mut external_info =
                vk::PhysicalDeviceExternalImageFormatInfo::default().handle_type(handle_type);
            let format_info = vk::PhysicalDeviceImageFormatInfo2::default()
                .format(vk_format)
                .ty(vk::ImageType::TYPE_2D)
                .tiling(vk::ImageTiling::OPTIMAL)
                .usage(usage)
                .flags(flags)
                .push_next(&mut external_info);
            let mut external_properties = vk::ExternalImageFormatProperties::default();
            let mut properties =
                vk::ImageFormatProperties2::default().push_next(&mut external_properties);
            instance
                .get_physical_device_image_format_properties2(
                    physical,
                    &format_info,
                    &mut properties,
                )
                .map_err(|e| {
                    format!("Direct3D {dxgi_format:?} textures cannot be imported: {e}")
                })?;
            if !external_properties
                .external_memory_properties
                .external_memory_features
                .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE)
            {
                return Err("the Vulkan driver cannot import Direct3D video textures".to_owned());
            }

            // A Direct3D device on the renderer's own card, found by LUID.
            let mut id = vk::PhysicalDeviceIDProperties::default();
            let mut properties2 = vk::PhysicalDeviceProperties2::default().push_next(&mut id);
            instance.get_physical_device_properties2(physical, &mut properties2);
            if id.device_luid_valid == 0 {
                return Err("the Vulkan driver does not name its graphics card".to_owned());
            }
            let luid = LUID {
                LowPart: u32::from_le_bytes(id.device_luid[..4].try_into().unwrap_or_default()),
                HighPart: i32::from_le_bytes(id.device_luid[4..].try_into().unwrap_or_default()),
            };
            let factory: IDXGIFactory4 =
                CreateDXGIFactory1().map_err(|e| format!("no DXGI factory: {e}"))?;
            let adapter: IDXGIAdapter = factory
                .EnumAdapterByLuid(luid)
                .map_err(|e| format!("the renderer's card is not a DXGI adapter: {e}"))?;
            let mut d3d = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                None,
            )
            .map_err(|e| format!("could not open Direct3D 11 on the renderer's card: {e}"))?;
            let d3d = d3d.ok_or("Direct3D 11 gave no device")?;

            let [luma, chroma] = plane_formats(wide);
            let planes = [
                (
                    texture_width,
                    texture_height,
                    luma.2,
                    vk::ImageAspectFlags::PLANE_0,
                ),
                (
                    texture_width / 2,
                    texture_height / 2,
                    chroma.2,
                    vk::ImageAspectFlags::PLANE_1,
                ),
            ];
            let mut slots = Vec::with_capacity(slot_count(width, height, wide));
            let mut handles = Vec::with_capacity(slot_count(width, height, wide));
            for _ in 0..slot_count(width, height, wide) {
                let description = D3D11_TEXTURE2D_DESC {
                    Width: texture_width,
                    Height: texture_height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: dxgi_format,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0
                        | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0)
                        as u32,
                };
                let mut texture = None;
                d3d.CreateTexture2D(&description, None, Some(&mut texture))
                    .map_err(|e| format!("could not create a shared Direct3D texture: {e}"))?;
                let texture = texture.ok_or("Direct3D gave no texture")?;
                let handle = texture
                    .cast::<IDXGIResource1>()
                    .and_then(|resource| {
                        resource.CreateSharedHandle(
                            None,
                            (DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE).0,
                            PCWSTR::null(),
                        )
                    })
                    .map_err(|e| format!("could not share a Direct3D texture: {e}"))?;
                // Ours to close; importing into Vulkan does not take it.
                let handle = ShareHandle::from_raw_handle(handle.0 as _);

                let mut external =
                    vk::ExternalMemoryImageCreateInfo::default().handle_types(handle_type);
                let info = vk::ImageCreateInfo::default()
                    .flags(flags)
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(vk_format)
                    .extent(vk::Extent3D {
                        width: texture_width,
                        height: texture_height,
                        depth: 1,
                    })
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(usage)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE)
                    .initial_layout(vk::ImageLayout::UNDEFINED)
                    .push_next(&mut external);
                let image = raw.create_image(&info, None).map_err(|e| {
                    format!("could not create an image for a Direct3D texture: {e}")
                })?;
                let requirements = raw.get_image_memory_requirements(image);
                let mut handle_properties = vk::MemoryWin32HandlePropertiesKHR::default();
                let importable = import
                    .get_memory_win32_handle_properties(
                        handle_type,
                        handle.as_raw_handle() as vk::HANDLE,
                        &mut handle_properties,
                    )
                    .map(|()| handle_properties.memory_type_bits)
                    .unwrap_or(u32::MAX);
                let fits = requirements.memory_type_bits & importable;
                let fitting = |index: &u32| fits & (1 << index) != 0;
                let memory_type = (0..memory_types.memory_type_count)
                    .filter(fitting)
                    .find(|index| {
                        memory_types.memory_types[*index as usize]
                            .property_flags
                            .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
                    })
                    .or_else(|| (0..memory_types.memory_type_count).find(fitting));
                let Some(memory_type) = memory_type else {
                    raw.destroy_image(image, None);
                    return Err("no memory type fits an imported Direct3D texture".to_owned());
                };
                let mut import_info = vk::ImportMemoryWin32HandleInfoKHR::default()
                    .handle_type(handle_type)
                    .handle(handle.as_raw_handle() as vk::HANDLE);
                let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
                let allocate = vk::MemoryAllocateInfo::default()
                    .allocation_size(requirements.size)
                    .memory_type_index(memory_type)
                    .push_next(&mut import_info)
                    .push_next(&mut dedicated);
                let memory = match raw.allocate_memory(&allocate, None) {
                    Ok(memory) => memory,
                    Err(e) => {
                        raw.destroy_image(image, None);
                        return Err(format!("could not import a Direct3D texture: {e}"));
                    }
                };
                let owner = Arc::new(Image {
                    device: raw.clone(),
                    image,
                    memory,
                    _texture: Com(texture),
                });
                raw.bind_image_memory(image, memory, 0)
                    .map_err(|e| format!("could not bind an imported Direct3D texture: {e}"))?;

                let mut textures = Vec::with_capacity(2);
                for (plane_width, plane_height, format, aspect) in planes {
                    let size = wgpu::Extent3d {
                        width: plane_width,
                        height: plane_height,
                        depth_or_array_layers: 1,
                    };
                    let release = {
                        let owner = owner.clone();
                        move || drop(owner)
                    };
                    let hal_texture = hal.texture_plane_from_raw(
                        image,
                        &wgpu::hal::TextureDescriptor {
                            label: Some("hh-player Direct3D plane"),
                            size,
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format,
                            usage: wgpu::TextureUses::RESOURCE,
                            memory_flags: wgpu::hal::MemoryFlags::empty(),
                            view_formats: Vec::new(),
                        },
                        aspect,
                        Some(Box::new(release)),
                    );
                    textures.push(device.create_texture_from_hal::<wgpu::hal::api::Vulkan>(
                        hal_texture,
                        &wgpu::TextureDescriptor {
                            label: Some("hh-player Direct3D plane"),
                            size,
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                        },
                    ));
                }
                drop(owner);
                let Ok(textures) = <[wgpu::Texture; 2]>::try_from(textures) else {
                    return Err("internal error building a texture slot".to_owned());
                };
                slots.push(textures);
                handles.push(handle);
            }

            Ok(Textures {
                pool: Arc::new(Pool {
                    id: NEXT_POOL_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                    width,
                    height,
                    interop: Interop::D3d11,
                    wide,
                    memory: Memory::D3d11(handles),
                    free: Mutex::new((0..slot_count(width, height, wide)).collect()),
                }),
                slots,
            })
        }
    }

    /// The pool's textures opened on the decoder's device. Stays on the
    /// decode thread.
    pub(in super::super) struct Importer {
        context: *const DeviceContext,
        immediate: ID3D11DeviceContext,
        pool_id: u64,
        /// Size of the copy: the textures' size.
        width: u32,
        height: u32,
        textures: Vec<ID3D11Texture2D>,
        /// Signalled once the GPU has done the copies issued before it.
        done: ID3D11Query,
    }

    impl Importer {
        pub fn new(pool: &Arc<Pool>, context: *mut c_void) -> Result<Self, String> {
            let Memory::D3d11(handles) = &pool.memory else {
                return Err("the pool is not for Direct3D 11".to_owned());
            };
            let context = context as *const DeviceContext;
            // SAFETY: `context` is the decoder's live device context, whose
            // device and immediate context outlive the decoder's frames.
            unsafe {
                let device = ID3D11Device::from_raw_borrowed(&(*context).device)
                    .ok_or("the decoder has no Direct3D device")?;
                let immediate = ID3D11DeviceContext::from_raw_borrowed(&(*context).device_context)
                    .ok_or("the decoder has no Direct3D context")?
                    .clone();
                let device1: ID3D11Device1 = device
                    .cast()
                    .map_err(|e| format!("the decoder's Direct3D device is too old: {e}"))?;
                let textures = handles
                    .iter()
                    .map(|handle| {
                        device1
                            .OpenSharedResource1::<ID3D11Texture2D>(HANDLE(
                                handle.as_raw_handle() as _
                            ))
                            .map_err(|e| {
                                format!(
                                    "could not open a shared texture on the decoder's card: {e}"
                                )
                            })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let mut done = None;
                device
                    .CreateQuery(
                        &D3D11_QUERY_DESC {
                            Query: D3D11_QUERY_EVENT,
                            MiscFlags: 0,
                        },
                        Some(&mut done),
                    )
                    .map_err(|e| format!("could not create a Direct3D query: {e}"))?;
                Ok(Self {
                    context,
                    immediate,
                    pool_id: pool.id,
                    width: even(pool.width),
                    height: even(pool.height),
                    textures,
                    done: done.ok_or("Direct3D gave no query")?,
                })
            }
        }

        pub fn pool_id(&self) -> u64 {
            self.pool_id
        }

        /// Runs `work` on the immediate context under the decoder's lock.
        fn locked<T>(&self, work: impl FnOnce(&ID3D11DeviceContext) -> T) -> T {
            // SAFETY: the lock functions and their argument come from the
            // decoder's live device context.
            unsafe {
                let context = &*self.context;
                if let Some(lock) = context.lock {
                    lock(context.lock_ctx);
                }
                let result = work(&self.immediate);
                if let Some(unlock) = context.unlock {
                    unlock(context.lock_ctx);
                }
                result
            }
        }

        /// Copies slice `slice` of the decoder's texture array `source` into
        /// slot `index`, and waits until the GPU has done it.
        pub fn copy(
            &mut self,
            index: usize,
            source: *mut c_void,
            slice: u32,
        ) -> Result<(), String> {
            let target = self.textures.get(index).ok_or("no such texture slot")?;
            // SAFETY: `source` is the live texture of the frame being shown.
            let source = unsafe { ID3D11Texture2D::from_raw_borrowed(&source) }
                .ok_or("the frame has no texture")?;
            let region = D3D11_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: self.width,
                bottom: self.height,
                back: 1,
            };
            self.locked(|context| unsafe {
                // Decoder textures have one mip level: slice = subresource.
                context.CopySubresourceRegion(target, 0, 0, 0, 0, source, slice, Some(&region));
                context.End(&self.done);
                context.Flush();
            });
            // As with CUDA: the renderer must not sample the slot before the
            // copy has landed.
            let started = std::time::Instant::now();
            loop {
                // An event query writes TRUE once done (S_OK); until then it
                // returns S_FALSE and leaves the value alone.
                // A Win32 `BOOL`.
                let mut finished: i32 = 0;
                self.locked(|context| unsafe {
                    context.GetData(
                        &self.done,
                        Some((&mut finished as *mut i32).cast()),
                        std::mem::size_of::<i32>() as u32,
                        D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32,
                    )
                })
                .map_err(|e| format!("waiting for a frame copy failed: {e}"))?;
                if finished != 0 {
                    return Ok(());
                }
                if started.elapsed() > std::time::Duration::from_secs(1) {
                    return Err("a frame copy did not finish".to_owned());
                }
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{slot_count, MIN_SLOTS, SLOTS};

    #[test]
    fn pools_shrink_for_large_frames_but_keep_enough_slots() {
        assert_eq!(slot_count(1920, 1080, false), SLOTS);
        assert_eq!(slot_count(2560, 1440, true), SLOTS);
        assert_eq!(slot_count(3840, 2160, false), 21);
        assert_eq!(slot_count(3840, 2160, true), MIN_SLOTS);
        assert_eq!(slot_count(7680, 4320, true), MIN_SLOTS);
        assert_eq!(slot_count(0, 0, false), SLOTS);
    }
}
