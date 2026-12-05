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
//! Needs an NVIDIA GPU and a Vulkan renderer, on Linux or Windows. The two
//! differ only in how memory is named when it changes hands: a file
//! descriptor on Linux, an NT handle on Windows (see [`ShareHandle`]).
//! Anything else, and any failure along the way, leaves playback on the
//! copying path.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Frames a pool can hold: what is queued ahead of the clock, the frame on
/// screen, and the slots resting in [`COOLING`].
const SLOTS: usize = 24;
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

/// The memory of one plane's texture, as the other side needs to see it.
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

/// The decode thread's view of a set of textures: which slots are free and
/// how to reach their memory. The textures themselves stay with the renderer.
pub(super) struct Pool {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    /// Per slot: luma, then chroma.
    planes: Vec<[Plane; 2]>,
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
    /// Frame size the decoder would like a pool for.
    pub wanted: Option<(u32, u32)>,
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

#[cfg(any(target_os = "linux", windows))]
impl Textures {
    /// Creates textures for `width` x `height` NV12 frames whose memory can
    /// be shared with CUDA. Fails when the renderer is not Vulkan or the
    /// driver cannot export image memory.
    pub fn create(device: &iced::wgpu::Device, width: u32, height: u32) -> Result<Self, String> {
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

        // Chroma is half size in both directions, rounded up.
        let sizes = [
            (
                width,
                height,
                1u32,
                vk::Format::R8_UNORM,
                wgpu::TextureFormat::R8Unorm,
            ),
            (
                width.div_ceil(2),
                height.div_ceil(2),
                2,
                vk::Format::R8G8_UNORM,
                wgpu::TextureFormat::Rg8Unorm,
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

            let mut slots = Vec::with_capacity(SLOTS);
            let mut planes = Vec::with_capacity(SLOTS);
            for _ in 0..SLOTS {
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
                    let release = {
                        let raw = raw.clone();
                        move || {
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
                    planes,
                    free: Mutex::new((0..SLOTS).collect()),
                }),
                slots,
            })
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
impl Textures {
    pub fn create(_: &iced::wgpu::Device, _: u32, _: u32) -> Result<Self, String> {
        Err("zero-copy display is only implemented for Linux and Windows".to_owned())
    }
}

// --------------------------------------------------------------- decoder

/// One plane of a decoded frame in CUDA memory.
pub(super) struct Source {
    /// `CUdeviceptr` of the first byte.
    pub address: u64,
    pub row_bytes: usize,
}

#[cfg(any(target_os = "linux", windows))]
pub(super) use cuda::Importer;

#[cfg(not(any(target_os = "linux", windows)))]
pub(super) struct Importer;

#[cfg(not(any(target_os = "linux", windows)))]
impl Importer {
    pub fn new(_: &Arc<Pool>, _: *mut std::ffi::c_void) -> Result<Self, String> {
        Err("zero-copy display is only implemented for Linux and Windows".to_owned())
    }
    pub fn pool_id(&self) -> u64 {
        0
    }
    pub fn copy(&mut self, _: usize, _: [Source; 2]) -> Result<(), String> {
        Err("zero-copy display is only implemented for Linux and Windows".to_owned())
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

    use super::{Pool, Source};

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
            let api = Api::load()?;
            let mut importer = Self {
                api,
                context,
                pool_id: pool.id,
                slots: Vec::with_capacity(pool.planes.len()),
            };
            // On failure `importer` is dropped, which releases what it holds.
            importer.with_context(|importer| {
                for planes in &pool.planes {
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
                // either way and is closed once the import is over.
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
                #[cfg(windows)]
                drop(shared);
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
        pub fn copy(&mut self, index: usize, planes: [Source; 2]) -> Result<(), String> {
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
                check(unsafe { (importer.api.synchronize)() }, "waiting for a frame copy")?;
                Ok(())
            })
        }
    }

    impl Drop for Importer {
        fn drop(&mut self) {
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
