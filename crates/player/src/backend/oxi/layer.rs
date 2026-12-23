//! The video on a layer of its own (Windows, DirectComposition).
//!
//! Drawing the picture inside the window made every video frame redraw and
//! present the whole window: 60 times a second for 60 fps video, though only
//! the picture changed. Here the picture goes to the system compositor as a
//! swap chain of its own, in a visual directly beneath the window's UI (see
//! iced_wgpu's `window::composition`, our addition). The UI clears a hole
//! where the picture goes, so controls and captions drawn over the video stay
//! on top. The window is drawn only when something in it changes, and the
//! display hardware can often show the layer directly as an overlay.
//!
//! ```text
//!   decode thread                          layer thread
//!   -------------                          ------------
//!   Feeder::copy: decoded slice  ------->  Shared::present picks the frame,
//!   into a texture of our own              copies it into the back buffer
//!   (same device, no Vulkan)               and presents
//! ```
//!
//! Everything stays on the decoder's Direct3D 11 device. 8-bit frames go to
//! an NV12 swap chain by plain copy, which is cheapest and is what Windows can
//! promote to a hardware overlay; the compositor scales them. Where the
//! driver offers no NV12 swap chain, and for 10-bit frames (P010), a small
//! shader (layer.hlsl) turns each frame into BGRA at its own size. The
//! video processor would do the same job, but it kept the Intel video
//! engine 16 to 19% busy at 1080p60, more than drawing the whole window did.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use iced_wgpu::window::composition;
use windows::core::{Interface, BOOL, PCSTR};
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCompile, D3DCOMPILE_OPTIMIZATION_LEVEL3};
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_SRV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

use super::shared::{ColorMatrix, Shared};
use super::zerocopy::Pool;

/// A widget placement older than this means the widget is not being drawn
/// (scrolled away, another page, the window minimised): stop presenting.
/// The app redraws at least four times a second while a video plays.
const STALE: Duration = Duration::from_millis(1500);
/// The same while paused, when the app redraws only once a second: 1.5 s
/// was half a second of slack, and a slower redraw took a paused picture off
/// screen, leaving a black hole in the window until the next one.
const STALE_PAUSED: Duration = Duration::from_millis(2500);

/// The pool whose layer the video visual shows. A new video's layer can
/// come up while the last one's is still closing; that one must not take the
/// new picture off screen.
static SHOWING: AtomicU64 = AtomicU64::new(0);

/// Whether the video can go on a layer: the window is drawn into a visual
/// and nobody turned the layer off with `HH_LAYER=off`.
pub(super) fn wanted() -> bool {
    !crate::layer_disabled() && composition::active()
}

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

/// NV12 and P010 need even sizes.
fn even(value: u32) -> u32 {
    value.max(2).div_ceil(2) * 2
}

/// The decoder's device and the textures frames are copied into, shared by
/// the decode thread (copies) and the layer thread (presents).
struct Gpu {
    context: *const DeviceContext,
    device: ID3D11Device,
    immediate: ID3D11DeviceContext,
    textures: Vec<ID3D11Texture2D>,
    width: u32,
    height: u32,
    wide: bool,
}

// SAFETY: Direct3D 11 devices and resources are free-threaded; the immediate
// context is used under the decoder's lock, as in `zerocopy`. `context`
// outlives the `Feeder`, which joins the layer thread before it goes.
unsafe impl Send for Gpu {}
unsafe impl Sync for Gpu {}

impl Gpu {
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
}

/// The decode thread's half: copies frames into the layer's textures.
pub(super) struct Feeder {
    gpu: Arc<Gpu>,
    pub pool: Arc<Pool>,
    shared: Weak<Shared>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Feeder {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.upgrade() {
            shared.layer_active.store(false, Ordering::Release);
        }
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Feeder {
    /// Sets the layer up for `width` x `height` frames decoded by the device
    /// behind `context` (the decoder's `AVD3D11VADeviceContext`).
    pub fn new(
        owner: &Arc<Shared>,
        context: *mut c_void,
        width: u32,
        height: u32,
        wide: bool,
        bt709: bool,
        full_range: bool,
    ) -> Result<Self, String> {
        let context = context as *const DeviceContext;
        // SAFETY: `context` is the decoder's live device context.
        let (device, immediate) = unsafe {
            let device = ID3D11Device::from_raw_borrowed(&(*context).device)
                .ok_or("the decoder has no Direct3D device")?
                .clone();
            let immediate = ID3D11DeviceContext::from_raw_borrowed(&(*context).device_context)
                .ok_or("the decoder has no Direct3D context")?
                .clone();
            (device, immediate)
        };

        let pool = Pool::for_layer(width, height, wide);
        let mut textures = Vec::with_capacity(pool.slots());
        for _ in 0..pool.slots() {
            let description = D3D11_TEXTURE2D_DESC {
                Width: even(width),
                Height: even(height),
                MipLevels: 1,
                ArraySize: 1,
                Format: if wide {
                    DXGI_FORMAT_P010
                } else {
                    DXGI_FORMAT_NV12
                },
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                // Render target too: with shader-resource alone the Intel
                // driver refuses the video processor's input view.
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut texture = None;
            // SAFETY: plain object creation on a live device.
            unsafe { device.CreateTexture2D(&description, None, Some(&mut texture)) }
                .map_err(|e| format!("could not create a layer texture: {e}"))?;
            textures.push(texture.ok_or("Direct3D gave no texture")?);
        }
        let gpu = Arc::new(Gpu {
            context,
            device,
            immediate,
            textures,
            width,
            height,
            wide,
        });

        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread = {
            let (gpu, pool, stop, shared) = (
                gpu.clone(),
                pool.clone(),
                stop.clone(),
                Arc::downgrade(owner),
            );
            std::thread::Builder::new()
                .name("hh-video-layer".to_owned())
                .spawn(move || {
                    let presenter = match Presenter::new(&gpu, pool.id, bt709, full_range) {
                        Ok(presenter) => {
                            let _ = ready_tx.send(Ok(()));
                            presenter
                        }
                        Err(error) => {
                            let _ = ready_tx.send(Err(error));
                            return;
                        }
                    };
                    presenter.run(&pool, &shared, &stop);
                })
                .map_err(|e| format!("could not start the layer thread: {e}"))?
        };
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                let _ = thread.join();
                return Err(error);
            }
            Err(_) => {
                // The thread may be stuck in what timed out: waiting for it
                // would hang this (decode) thread with it. It sees `stop`
                // and ends by itself if it ever gets going.
                stop.store(true, Ordering::Release);
                drop(thread);
                return Err("the layer did not start".to_owned());
            }
        }
        *owner.layer_size.lock().unwrap_or_else(|e| e.into_inner()) = (width, height);
        owner.layer_active.store(true, Ordering::Release);
        Ok(Self {
            gpu,
            pool,
            shared: Arc::downgrade(owner),
            stop,
            thread: Some(thread),
        })
    }

    /// Whether this layer is for frames of this size and depth.
    pub fn fits(&self, width: u32, height: u32, wide: bool) -> bool {
        (self.gpu.width, self.gpu.height, self.gpu.wide) == (width, height, wide)
    }

    /// Copies slice `slice` of the decoder's texture array `source` into
    /// texture `index`. Same device and context as the later present, so
    /// the GPU runs it first; nothing to wait for.
    pub fn copy(&self, index: usize, source: *mut c_void, slice: u32) -> Result<(), String> {
        let target = self.gpu.textures.get(index).ok_or("no such texture slot")?;
        // SAFETY: `source` is the live texture of the frame being shown.
        let source = unsafe { ID3D11Texture2D::from_raw_borrowed(&source) }
            .ok_or("the frame has no texture")?;
        let region = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: even(self.gpu.width),
            bottom: even(self.gpu.height),
            back: 1,
        };
        self.gpu.locked(|context| {
            // SAFETY: both textures are live; decoder textures have one mip
            // level, so the slice is the subresource.
            unsafe {
                context.CopySubresourceRegion(target, 0, 0, 0, 0, source, slice, Some(&region))
            }
        });
        Ok(())
    }
}

/// The shaders turning frames into a BGRA back buffer (layer.hlsl).
struct Converter {
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    constants: ID3D11Buffer,
    /// Per texture slot: views of its luma and chroma planes.
    planes: Vec<[ID3D11ShaderResourceView; 2]>,
    target: ID3D11RenderTargetView,
    /// The conversion in `constants`.
    matrix: std::cell::Cell<Option<ColorMatrix>>,
}

/// What the layer thread owns.
struct Presenter {
    gpu: Arc<Gpu>,
    swapchain: IDXGISwapChain1,
    /// The swap chain's size: the picture's own.
    size: (u32, u32),
    /// `None` with an NV12 swap chain, which frames are copied into as
    /// they are.
    converter: Option<Converter>,
    /// Whether the video visual shows the swap chain at the moment.
    shown: bool,
    placement: Option<[f32; 4]>,
    /// The pool this layer shows frames of; names it in `SHOWING`.
    pool: u64,
}

impl Presenter {
    fn new(gpu: &Arc<Gpu>, pool: u64, bt709: bool, full_range: bool) -> Result<Self, String> {
        let size = (even(gpu.width), even(gpu.height));
        // SAFETY: plain COM calls on live objects; the device is the
        // decoder's, free-threaded.
        unsafe {
            let dxgi: IDXGIDevice = gpu
                .device
                .cast()
                .map_err(|e| format!("no DXGI device: {e}"))?;
            let adapter = dxgi.GetAdapter().map_err(|e| format!("no adapter: {e}"))?;
            let factory: IDXGIFactory2 = adapter
                .GetParent()
                .map_err(|e| format!("no DXGI factory: {e}"))?;
            // NV12 where the driver takes it: the frame is copied as it is,
            // and the compositor can hand it to a hardware overlay. Drivers
            // offer NV12 swap chains only where the display has such an
            // overlay (it was refused on a laptop whose screen hangs off the
            // NVIDIA card); elsewhere, and for 10-bit frames, BGRA, which
            // the video processor converts into.
            let mut description = DXGI_SWAP_CHAIN_DESC1 {
                Width: size.0,
                Height: size.1,
                Format: DXGI_FORMAT_NV12,
                Stereo: BOOL(0),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 3,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: DXGI_SWAP_CHAIN_FLAG_YUV_VIDEO.0 as u32,
            };
            let nv12 = if gpu.wide || std::env::var_os("HH_LAYER_BGRA").is_some() {
                None
            } else {
                factory
                    .CreateSwapChainForComposition(&gpu.device, &description, None)
                    .inspect_err(|e| log::debug!("video layer: no NV12 swap chain: {e}"))
                    .ok()
            };
            let swapchain = match nv12 {
                Some(swapchain) => swapchain,
                None => {
                    description.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
                    description.Flags = 0;
                    factory
                        .CreateSwapChainForComposition(&gpu.device, &description, None)
                        .map_err(|e| format!("no swap chain for the layer: {e}"))?
                }
            };
            let format = description.Format;
            if format == DXGI_FORMAT_NV12 {
                // The copy keeps the decoder's samples, so the compositor is
                // told what they mean.
                let space = match (bt709, full_range) {
                    (true, false) => DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
                    (true, true) => DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709,
                    (false, false) => DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601,
                    (false, true) => DXGI_COLOR_SPACE_YCBCR_FULL_G22_NONE_P709_X601,
                };
                let chain: IDXGISwapChain3 = swapchain
                    .cast()
                    .map_err(|e| format!("the swap chain is too old: {e}"))?;
                chain
                    .SetColorSpace1(space)
                    .map_err(|e| format!("the compositor refuses the colour space: {e}"))?;
            }
            let converter = if format == DXGI_FORMAT_NV12 {
                None
            } else {
                Some(Self::converter(gpu, &swapchain)?)
            };
            log::info!("video layer: {format:?} swap chain");
            Ok(Self {
                gpu: gpu.clone(),
                swapchain,
                size,
                converter,
                shown: false,
                placement: None,
                pool,
            })
        }
    }

    /// Compiles the conversion shaders and makes what they draw with.
    fn converter(gpu: &Gpu, swapchain: &IDXGISwapChain1) -> Result<Converter, String> {
        let compile = |entry: &[u8], target: &[u8]| -> Result<Vec<u8>, String> {
            let source = include_str!("layer.hlsl");
            let mut code = None;
            let mut errors = None;
            // SAFETY: the pointers name live buffers for the call.
            let result = unsafe {
                D3DCompile(
                    source.as_ptr().cast(),
                    source.len(),
                    PCSTR(c"layer.hlsl".as_ptr().cast()),
                    None,
                    None,
                    PCSTR(entry.as_ptr()),
                    PCSTR(target.as_ptr()),
                    D3DCOMPILE_OPTIMIZATION_LEVEL3,
                    0,
                    &mut code,
                    Some(&mut errors),
                )
            };
            let blob_bytes = |blob: &ID3DBlob| {
                // SAFETY: the blob owns that many bytes.
                unsafe {
                    std::slice::from_raw_parts(
                        blob.GetBufferPointer().cast::<u8>(),
                        blob.GetBufferSize(),
                    )
                    .to_vec()
                }
            };
            match (result, code) {
                (Ok(()), Some(code)) => Ok(blob_bytes(&code)),
                (result, _) => Err(format!(
                    "the layer's shader does not compile: {result:?} {}",
                    errors
                        .map(|e| String::from_utf8_lossy(&blob_bytes(&e)).into_owned())
                        .unwrap_or_default()
                )),
            }
        };
        let vertex_code = compile(b"vs_main\0", b"vs_4_0\0")?;
        let pixel_code = compile(b"ps_main\0", b"ps_4_0\0")?;
        // SAFETY: plain object creation on a live device.
        unsafe {
            let device = &gpu.device;
            let mut vertex = None;
            device
                .CreateVertexShader(&vertex_code, None, Some(&mut vertex))
                .map_err(|e| format!("no vertex shader: {e}"))?;
            let mut pixel = None;
            device
                .CreatePixelShader(&pixel_code, None, Some(&mut pixel))
                .map_err(|e| format!("no pixel shader: {e}"))?;
            let mut sampler = None;
            device
                .CreateSamplerState(
                    &D3D11_SAMPLER_DESC {
                        Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                        AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                        AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                        AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                        MipLODBias: 0.0,
                        MaxAnisotropy: 1,
                        ComparisonFunc: D3D11_COMPARISON_NEVER,
                        BorderColor: [0.0; 4],
                        MinLOD: 0.0,
                        MaxLOD: f32::MAX,
                    },
                    Some(&mut sampler),
                )
                .map_err(|e| format!("no sampler: {e}"))?;
            let mut constants = None;
            device
                .CreateBuffer(
                    &D3D11_BUFFER_DESC {
                        ByteWidth: 64,
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                        CPUAccessFlags: 0,
                        MiscFlags: 0,
                        StructureByteStride: 0,
                    },
                    None,
                    Some(&mut constants),
                )
                .map_err(|e| format!("no constant buffer: {e}"))?;
            let (luma_format, chroma_format) = if gpu.wide {
                (DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM)
            } else {
                (DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM)
            };
            let view =
                |texture: &ID3D11Texture2D, format| -> Result<ID3D11ShaderResourceView, String> {
                    let description = D3D11_SHADER_RESOURCE_VIEW_DESC {
                        Format: format,
                        ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                        Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                            Texture2D: D3D11_TEX2D_SRV {
                                MostDetailedMip: 0,
                                MipLevels: 1,
                            },
                        },
                    };
                    let mut view = None;
                    device
                        .CreateShaderResourceView(texture, Some(&description), Some(&mut view))
                        .map_err(|e| format!("no view of a frame's plane: {e}"))?;
                    view.ok_or_else(|| "Direct3D gave no view".to_owned())
                };
            let planes = gpu
                .textures
                .iter()
                .map(|texture| Ok([view(texture, luma_format)?, view(texture, chroma_format)?]))
                .collect::<Result<Vec<_>, String>>()?;
            // In flip-model swap chains under Direct3D 11, buffer 0 is always
            // the one to draw into: a view of it stays valid across presents.
            let buffer: ID3D11Texture2D = swapchain
                .GetBuffer(0)
                .map_err(|e| format!("no back buffer: {e}"))?;
            let mut target = None;
            device
                .CreateRenderTargetView(&buffer, None, Some(&mut target))
                .map_err(|e| format!("no view of the back buffer: {e}"))?;
            Ok(Converter {
                vertex: vertex.ok_or("Direct3D gave no vertex shader")?,
                pixel: pixel.ok_or("Direct3D gave no pixel shader")?,
                sampler: sampler.ok_or("Direct3D gave no sampler")?,
                constants: constants.ok_or("Direct3D gave no constant buffer")?,
                planes,
                target: target.ok_or("Direct3D gave no target view")?,
                matrix: std::cell::Cell::new(None),
            })
        }
    }

    /// Moves and scales the layer to the picture's place inside the widget
    /// (letterboxed, as `surface.rs` draws it), or takes it off screen.
    fn place(&mut self, placement: Option<[f32; 4]>) -> Result<(), String> {
        let chain: IDXGISwapChain2 = self
            .swapchain
            .cast()
            .map_err(|e| format!("the swap chain is too old: {e}"))?;
        let result = composition::with(|tree| {
            // SAFETY: plain COM calls on live objects, under the tree's lock.
            unsafe {
                let Some([x, y, width, height]) = placement else {
                    if SHOWING.load(Ordering::Acquire) != self.pool {
                        return Ok(());
                    }
                    SHOWING.store(0, Ordering::Release);
                    tree.video.SetContent(None)?;
                    return tree.device.Commit();
                };
                let picture = self.gpu.width as f32 / self.gpu.height.max(1) as f32;
                let (w, h) = if width / height.max(1.0) > picture {
                    (height * picture, height)
                } else {
                    (width, width / picture.max(0.01))
                };
                // The compositor scales the picture from its own size.
                chain.SetMatrixTransform(&DXGI_MATRIX_3X2_F {
                    _11: w / self.size.0 as f32,
                    _12: 0.0,
                    _21: 0.0,
                    _22: h / self.size.1 as f32,
                    _31: 0.0,
                    _32: 0.0,
                })?;
                tree.video.SetOffsetX2((x + (width - w) / 2.0).round())?;
                tree.video.SetOffsetY2((y + (height - h) / 2.0).round())?;
                tree.video.SetContent(&self.swapchain)?;
                SHOWING.store(self.pool, Ordering::Release);
                tree.device.Commit()
            }
        });
        match result {
            Some(Ok(())) => {
                self.shown = placement.is_some();
                Ok(())
            }
            Some(Err(e)) => Err(format!("could not place the layer: {e}")),
            None => Err("the window's visual tree is gone".to_owned()),
        }
    }

    /// Puts texture `index` in the back buffer and presents it.
    fn draw(&self, index: usize, matrix: ColorMatrix) -> Result<(), String> {
        let texture = self.gpu.textures.get(index).ok_or("no such texture slot")?;
        // SAFETY: plain COM calls on live objects, the immediate context
        // under the decoder's lock.
        unsafe {
            match &self.converter {
                None => {
                    let buffer: ID3D11Texture2D = self
                        .swapchain
                        .GetBuffer(0)
                        .map_err(|e| format!("no back buffer: {e}"))?;
                    self.gpu
                        .locked(|context| context.CopyResource(&buffer, texture));
                }
                Some(converter) => {
                    let [luma, chroma] = converter
                        .planes
                        .get(index)
                        .ok_or("no such texture slot")?
                        .clone();
                    if converter.matrix.get() != Some(matrix) {
                        let mut constants = [0f32; 16];
                        for (row, values) in matrix.iter().enumerate() {
                            constants[row * 4..row * 4 + 4].copy_from_slice(values);
                        }
                        // A 10-bit code c sits in a 16-bit sample as c * 64;
                        // the matrix expects 8-bit samples' c / 255 scale.
                        constants[12] = if self.gpu.wide {
                            65535.0 / (64.0 * 1020.0)
                        } else {
                            1.0
                        };
                        self.gpu.locked(|context| {
                            context.UpdateSubresource(
                                &converter.constants,
                                0,
                                None,
                                constants.as_ptr().cast(),
                                0,
                                0,
                            )
                        });
                        converter.matrix.set(Some(matrix));
                    }
                    let viewport = D3D11_VIEWPORT {
                        TopLeftX: 0.0,
                        TopLeftY: 0.0,
                        Width: self.size.0 as f32,
                        Height: self.size.1 as f32,
                        MinDepth: 0.0,
                        MaxDepth: 1.0,
                    };
                    // The context is the decoder's too; it uses none of this
                    // state, and nothing is left bound for it to trip over.
                    self.gpu.locked(|context| {
                        context.OMSetRenderTargets(Some(&[Some(converter.target.clone())]), None);
                        context.OMSetBlendState(None, None, u32::MAX);
                        context.OMSetDepthStencilState(None, 0);
                        context.RSSetState(None);
                        context.RSSetViewports(Some(&[viewport]));
                        context.IASetInputLayout(None);
                        context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                        context.VSSetShader(&converter.vertex, None);
                        context.PSSetShader(&converter.pixel, None);
                        context.PSSetShaderResources(0, Some(&[Some(luma), Some(chroma)]));
                        context.PSSetSamplers(0, Some(&[Some(converter.sampler.clone())]));
                        context.PSSetConstantBuffers(0, Some(&[Some(converter.constants.clone())]));
                        context.Draw(3, 0);
                        context.PSSetShaderResources(0, Some(&[None, None]));
                        context.OMSetRenderTargets(None, None);
                    });
                }
            }
            // Outside the lock: a present can wait for the display, and the
            // decoder should not wait with it.
            self.swapchain
                .Present(1, DXGI_PRESENT(0))
                .ok()
                .map_err(|e| format!("presenting the layer failed: {e}"))?;
        }
        Ok(())
    }

    /// Shows frames as the clock reaches them, until told to stop.
    fn run(mut self, pool: &Arc<Pool>, shared: &Weak<Shared>, stop: &AtomicBool) {
        if let Err(error) = self.present_frames(pool, shared, stop) {
            log::warn!("video layer: {error}");
            if let Some(shared) = shared.upgrade() {
                // Back to drawing in the window; the decode thread stops
                // feeding the layer with its next frame.
                shared.layer_active.store(false, Ordering::Release);
                shared.layer_failed.store(true, Ordering::Release);
            }
        }
        let _ = self.place(None);
    }

    fn present_frames(
        &mut self,
        pool: &Arc<Pool>,
        shared: &Weak<Shared>,
        stop: &AtomicBool,
    ) -> Result<(), String> {
        let mut last_frame = 0;
        // The frame last presented. Holding it keeps its texture from being
        // reused while the compositor may still show it (the pool also rests
        // released slots).
        let mut _current = None;
        loop {
            if stop.load(Ordering::Acquire) {
                return Ok(());
            }
            let Some(shared) = shared.upgrade() else {
                return Ok(());
            };
            if shared.interrupted() {
                return Ok(());
            }

            // Follow the widget, and leave the screen while it is not drawn.
            let placed = *shared.placement.lock().unwrap_or_else(|e| e.into_inner());
            let stale = if shared.paused.load(Ordering::Relaxed) { STALE_PAUSED } else { STALE };
            let visible = placed
                .filter(|placed| placed.at.elapsed() < stale)
                .map(|placed| placed.rect);
            let mut redraw = false;
            if visible != self.placement {
                redraw = visible.is_some() && !self.shown;
                self.place(visible)?;
                self.placement = visible;
            }

            // Frames are taken off the queue even while hidden, so the
            // decoder keeps going and the clock's frame is ready on return.
            if let Some(frame) = shared.present() {
                let fresh = frame.id != last_frame;
                if let Some(slot) = frame.gpu.as_ref().filter(|s| s.pool.id == pool.id) {
                    if self.shown && (fresh || redraw) {
                        self.draw(slot.index, frame.matrix)?;
                    }
                }
                last_frame = frame.id;
                _current = Some(frame);
            }

            let wait = match shared.next_due() {
                Some(due) => due.min(Duration::from_millis(20)),
                None => Duration::from_millis(10),
            };
            drop(shared);
            std::thread::sleep(wait);
        }
    }
}
