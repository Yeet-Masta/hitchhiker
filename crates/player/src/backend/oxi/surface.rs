//! The video surface: an iced `shader` widget that uploads the current frame
//! as three single-channel textures and converts YUV to RGB on the GPU.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use iced::wgpu;
use iced::widget::shader::{self, Action, Viewport};
use iced::{mouse, window, Event, Rectangle};

use super::shared::{Placement, Shared, VideoFrame};
use super::zerocopy;
use crate::SurfaceEvent;

/// How soon to look again while playing but the next frame is not decoded
/// yet: it is late, so show it as soon as it comes.
const POLL_WITHOUT_FRAME: std::time::Duration = std::time::Duration::from_millis(10);
/// How soon to look again while the clock is held (loading, seeking,
/// buffering). Every look redraws the whole window; at 10 ms that was 100
/// redraws a second of an unchanged picture.
const POLL_WHILE_HELD: std::time::Duration = std::time::Duration::from_millis(40);
/// The longest wait for a queued frame. Anything that changes when frames
/// are due (a seek, pause, speed) arrives as a message, which redraws the
/// window anyway; this only bounds very slow video.
const LONGEST_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// PCI vendor id of the graphics card the surface draws on, known once the
/// first surface has drawn. The decode thread reads it to decode on the same
/// card (see `worker`).
pub(super) static RENDER_VENDOR: OnceLock<u32> = OnceLock::new();

/// The vendor of `device`'s graphics card, where the renderer runs on Vulkan.
fn vendor_of(device: &wgpu::Device) -> Option<u32> {
    #[cfg(any(target_os = "linux", windows))]
    // SAFETY: reads the physical device's properties while `hal` keeps the
    // device alive; Vulkan allows that from any thread.
    unsafe {
        let hal = device.as_hal::<wgpu::hal::api::Vulkan>()?;
        let properties = hal
            .shared_instance()
            .raw_instance()
            .get_physical_device_properties(hal.raw_physical_device());
        Some(properties.vendor_id)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = device;
        None
    }
}

pub(super) struct Surface {
    pub shared: Arc<Shared>,
}

impl shader::Program<SurfaceEvent> for Surface {
    type State = ();
    type Primitive = FramePrimitive;

    fn update(
        &self,
        _state: &mut Self::State,
        event: &Event,
        _bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Option<Action<SurfaceEvent>> {
        // While playing, every presented frame schedules a redraw for when
        // the next one is due. Redrawing at every refresh instead repaints
        // the whole window two or three times per video frame on a fast
        // display (60 fps video, 165 Hz panel) for nothing.
        match event {
            Event::Window(window::Event::RedrawRequested(now))
                if !self.shared.paused.load(Ordering::Relaxed)
                    && !self.shared.layer_active.load(Ordering::Relaxed) =>
            {
                // Not capped at the poll interval: for 60 fps video that
                // cut every 16.7 ms wait in two, and the first redraw had
                // nothing new to show.
                let wait = match self.shared.next_due() {
                    Some(due) => due.min(LONGEST_WAIT),
                    None if self.shared.clock().is_running() => POLL_WITHOUT_FRAME,
                    None => POLL_WHILE_HELD,
                };
                Some(Action::request_redraw_at(*now + wait))
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _state: &Self::State,
        _cursor: mouse::Cursor,
        _bounds: Rectangle,
    ) -> Self::Primitive {
        // On a layer of its own the picture is not drawn here: the window
        // leaves a hole for the layer beneath to show through.
        let layered = self.shared.layer_active.load(Ordering::Relaxed);
        FramePrimitive {
            frame: if layered { None } else { self.shared.present() },
            hole: layered.then(|| {
                *self
                    .shared
                    .layer_size
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
            }),
            shared: self.shared.clone(),
        }
    }
}

pub(super) struct FramePrimitive {
    shared: Arc<Shared>,
    frame: Option<Arc<VideoFrame>>,
    /// Set while the video is on a layer (`layer.rs`): the picture's size,
    /// whose place is cleared to transparent instead of drawn.
    hole: Option<(u32, u32)>,
}

impl std::fmt::Debug for FramePrimitive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FramePrimitive")
            .field("surface", &self.shared.id)
            .field("frame", &self.frame)
            .finish()
    }
}

impl shader::Primitive for FramePrimitive {
    type Pipeline = Pipeline;

    fn prepare(
        &self,
        pipeline: &mut Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        viewport: &Viewport,
    ) {
        // Where the layer goes, if there is one; a fresh time says the widget
        // is on screen.
        let scale = viewport.scale_factor();
        *self
            .shared
            .placement
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Placement {
            rect: [
                bounds.x * scale,
                bounds.y * scale,
                bounds.width * scale,
                bounds.height * scale,
            ],
            scale,
            at: std::time::Instant::now(),
        });
        if let Some(size) = self.hole {
            pipeline.prepare_hole(device, queue, self.shared.id, size, bounds, scale);
            return;
        }
        // The decode thread may be waiting for textures it can decode into.
        pipeline.provide_shared_textures(device, &self.shared);
        let Some(frame) = &self.frame else {
            return;
        };
        match &frame.gpu {
            Some(slot) => {
                pipeline.show_shared(queue, self.shared.id, frame, slot, bounds);
                if std::env::var_os("HH_ZC_PROBE").is_some() {
                    pipeline.probe(device, queue, self.shared.id, slot);
                }
            }
            None => pipeline.upload(device, queue, self.shared.id, frame, bounds),
        }
    }

    fn draw(&self, pipeline: &Pipeline, render_pass: &mut wgpu::RenderPass<'_>) -> bool {
        let surface = self.shared.id;
        if self.hole.is_some() {
            if let Some((_, bind_group)) = pipeline.holes.get(&surface) {
                render_pass.set_pipeline(&pipeline.hole_pipeline);
                render_pass.set_bind_group(0, bind_group, &[]);
                render_pass.draw(0..6, 0..1);
            }
            return true;
        }
        let shared = pipeline
            .shared_targets
            .get(&surface)
            .and_then(|target| target.bind_groups.get(target.showing?));
        let bind_group = shared.or_else(|| pipeline.targets.get(&surface).map(|t| &t.bind_group));
        if let Some(bind_group) = bind_group {
            render_pass.set_pipeline(&pipeline.pipeline);
            render_pass.set_bind_group(0, bind_group, &[]);
            render_pass.draw(0..6, 0..1);
        }
        true
    }
}

/// GPU resources of one surface.
struct Target {
    textures: [wgpu::Texture; 3],
    uniforms: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    /// Frame width, height and plane arrangement the textures were made for.
    layout: (u32, u32, bool),
    uploaded: u64,
    /// Cleared by `trim`; a target nobody drew for a frame is released.
    used: bool,
}

/// A surface's textures that the decoder writes into directly (`zerocopy`).
struct SharedTarget {
    textures: zerocopy::Textures,
    /// One per texture slot, in slot order.
    bind_groups: Vec<wgpu::BindGroup>,
    uniforms: wgpu::Buffer,
    /// The slot on screen; `None` while frames arrive the copying way.
    showing: Option<usize>,
    /// The playback session these belong to; they go when it does.
    session: Weak<Shared>,
}

pub(super) struct Pipeline {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    linear_target: bool,
    targets: HashMap<u64, Target>,
    shared_targets: HashMap<u64, SharedTarget>,
    /// Writes transparent black where the picture would go, for a video on
    /// a layer beneath the window (`layer.rs`). No blending: it replaces
    /// whatever is drawn below, so the layer shows through.
    hole_pipeline: wgpu::RenderPipeline,
    /// Per surface, the uniforms and bind group of its hole.
    holes: HashMap<u64, (wgpu::Buffer, wgpu::BindGroup)>,
    /// Bound in place of planes for drawing a hole, which samples nothing.
    blank: wgpu::TextureView,
    /// Frames drawn from a shared texture, each with the number of the
    /// prepare that last drew it. Holding a frame keeps its texture slot
    /// from going back to the decoder until the GPU is done sampling it:
    /// releasing it as soon as the next frame came along let the decoder
    /// write into a texture a queued draw still read, which showed as a
    /// black frame at 1440p and up.
    held: VecDeque<(u64, Arc<VideoFrame>)>,
    /// Numbers the prepares that drew a shared frame.
    prepared: u64,
    /// Every prepare up to this number has its GPU work finished.
    finished: Arc<AtomicU64>,
}

/// Frames held past this are let go regardless, so a stalled callback
/// cannot starve the decoder of slots.
const MAX_HELD: usize = 8;

const UNIFORM_BYTES: usize = 4 * 4 * 4;

impl shader::Pipeline for Pipeline {
    fn new(device: &wgpu::Device, _queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        // On Direct3D 12 (the window drawn into a visual, Windows) wgpu's
        // device does not say; our iced_wgpu notes it from the adapter.
        #[cfg(windows)]
        let vendor = vendor_of(device).or_else(|| {
            iced_wgpu::window::composition::ADAPTER_VENDOR
                .get()
                .copied()
        });
        #[cfg(not(windows))]
        let vendor = vendor_of(device);
        if let Some(vendor) = vendor {
            let _ = RENDER_VENDOR.set(vendor);
        }
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("hh-player yuv shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("yuv.wgsl").into()),
        });

        let texture_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("hh-player yuv layout"),
            entries: &[
                texture_entry(0),
                texture_entry(1),
                texture_entry(2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("hh-player yuv pipeline layout"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let make_pipeline = |entry_point: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("hh-player yuv pipeline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry_point),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                multiview: None,
                cache: None,
            })
        };
        let pipeline = make_pipeline("fs_main");
        let hole_pipeline = make_pipeline("fs_hole");
        let blank = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("hh-player blank plane"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("hh-player yuv sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        Self {
            pipeline,
            layout,
            sampler,
            linear_target: format.is_srgb(),
            targets: HashMap::new(),
            shared_targets: HashMap::new(),
            hole_pipeline,
            holes: HashMap::new(),
            blank,
            held: VecDeque::new(),
            prepared: 0,
            finished: Arc::new(AtomicU64::new(0)),
        }
    }

    fn trim(&mut self) {
        self.targets
            .retain(|_, target| std::mem::take(&mut target.used));
        // Not by use: the decoder keeps writing into these while the
        // surface is scrolled out of view.
        self.shared_targets
            .retain(|_, target| target.session.strong_count() > 0);
    }
}

impl Pipeline {
    fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface: u64,
        frame: &VideoFrame,
        bounds: &Rectangle,
    ) {
        // Larger than the renderer can hold (a GPU that only meets
        // downlevel limits, 2048 on some OpenGL drivers): creating the
        // textures would be a validation error. Say so once, draw nothing.
        if !fits(device, frame.width, frame.height) {
            return;
        }
        let layout = (frame.width, frame.height, frame.interleaved);
        if self
            .targets
            .get(&surface)
            .is_none_or(|t| t.layout != layout)
        {
            let target = self.create_target(device, frame);
            self.targets.insert(surface, target);
        }
        if let Some(shared) = self.shared_targets.get_mut(&surface) {
            shared.showing = None;
        }
        let uniforms = self.uniforms(frame, bounds);
        let Some(target) = self.targets.get_mut(&surface) else {
            return;
        };
        target.used = true;

        if target.uploaded != frame.id {
            target.uploaded = frame.id;
            for (texture, (data, width, height, stride)) in
                target.textures.iter().zip(&frame.planes)
            {
                // Rows as the decoder laid them out, padding and all: wgpu
                // skips it, so nothing repacks them first.
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    data,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(*stride),
                        rows_per_image: Some(*height),
                    },
                    wgpu::Extent3d {
                        width: *width,
                        height: *height,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }

        queue.write_buffer(&target.uniforms, 0, &uniforms);
    }

    /// Readies the hole for a `size` picture on a layer, letterboxed inside
    /// `bounds` as the layer places it.
    fn prepare_hole(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface: u64,
        (width, height): (u32, u32),
        bounds: &Rectangle,
        scale: f32,
    ) {
        let picture = width as f32 / height.max(1) as f32;
        let area = bounds.width / bounds.height.max(1.0);
        let (sx, sy) = if picture > area {
            (1.0, area / picture)
        } else {
            (picture / area, 1.0)
        };
        // A physical pixel short on every side: the layer's edge is rounded
        // to whole pixels, and a sliver of hole past it would show whatever
        // is behind the window.
        let inset = |fraction: f32, extent: f32| {
            let pixels = (extent * scale * fraction).max(1.0);
            (fraction * (pixels - 2.0).max(0.0) / pixels).max(0.0)
        };
        let values: [f32; 16] = [
            inset(sx, bounds.width),
            inset(sy, bounds.height),
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
        ];
        let mut bytes = [0u8; UNIFORM_BYTES];
        for (chunk, value) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(values) {
            *chunk = value.to_ne_bytes();
        }
        let (layout, sampler, blank) = (&self.layout, &self.sampler, &self.blank);
        let (uniforms, _) = self.holes.entry(surface).or_insert_with(|| {
            let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("hh-player hole uniforms"),
                size: UNIFORM_BYTES as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("hh-player hole bind group"),
                layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(blank),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(blank),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(blank),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: uniforms.as_entire_binding(),
                    },
                ],
            });
            (uniforms, bind_group)
        });
        queue.write_buffer(uniforms, 0, &bytes);
    }

    /// The shader's uniform block for drawing `frame` into `bounds`.
    fn uniforms(&self, frame: &VideoFrame, bounds: &Rectangle) -> [u8; UNIFORM_BYTES] {
        // Fit the picture inside the bounds, keeping its aspect ratio.
        let picture = frame.width as f32 / frame.height.max(1) as f32;
        let area = bounds.width / bounds.height.max(1.0);
        let (sx, sy) = if picture > area {
            (1.0, area / picture)
        } else {
            (picture / area, 1.0)
        };
        let linear = if self.linear_target { 1.0 } else { 0.0 };
        let values: [[f32; 4]; 4] = [
            [
                sx,
                sy,
                linear,
                if frame.wide {
                    2.0
                } else if frame.interleaved {
                    1.0
                } else {
                    0.0
                },
            ],
            frame.matrix[0],
            frame.matrix[1],
            frame.matrix[2],
        ];
        let mut bytes = [0u8; UNIFORM_BYTES];
        for (chunk, value) in bytes
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(values.iter().flatten())
        {
            *chunk = value.to_ne_bytes();
        }
        bytes
    }

    /// Creates the textures the decode thread asked for, if it did.
    fn provide_shared_textures(&mut self, device: &wgpu::Device, shared: &Arc<Shared>) {
        let mut link = shared.gpu();
        let Some((width, height, interop, wide)) = link.wanted.filter(|_| !link.failed) else {
            return;
        };
        if link.pool.as_ref().is_some_and(|pool| {
            (pool.width, pool.height, pool.interop, pool.wide) == (width, height, interop, wide)
        }) {
            return;
        }
        if !fits(device, width, height) {
            link.failed = true;
            return;
        }
        let textures = match zerocopy::Textures::create(device, width, height, interop, wide) {
            Ok(textures) => textures,
            Err(error) => {
                log::info!("showing frames without copying is not possible: {error}");
                link.failed = true;
                return;
            }
        };
        log::debug!("created shared textures for {width}x{height} frames");
        link.pool = Some(textures.pool.clone());
        drop(link);

        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hh-player yuv uniforms"),
            size: UNIFORM_BYTES as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // The layout has a third texture for planar frames; these have two.
        let unused = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("hh-player unused plane"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());
        let bind_groups = textures
            .slots
            .iter()
            .map(|[luma, chroma]| {
                let luma = luma.create_view(&wgpu::TextureViewDescriptor::default());
                let chroma = chroma.create_view(&wgpu::TextureViewDescriptor::default());
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("hh-player shared bind group"),
                    layout: &self.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&luma),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&chroma),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&unused),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::Sampler(&self.sampler),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: uniforms.as_entire_binding(),
                        },
                    ],
                })
            })
            .collect();
        self.shared_targets.insert(
            shared.id,
            SharedTarget {
                textures,
                bind_groups,
                uniforms,
                showing: None,
                session: Arc::downgrade(shared),
            },
        );
    }

    /// Puts a frame that is already in one of the shared textures on screen.
    fn show_shared(
        &mut self,
        queue: &wgpu::Queue,
        surface: u64,
        frame: &Arc<VideoFrame>,
        slot: &zerocopy::Slot,
        bounds: &Rectangle,
    ) {
        self.hold(queue, frame);
        let uniforms = self.uniforms(frame, bounds);
        let Some(target) = self.shared_targets.get_mut(&surface) else {
            return;
        };
        // A frame from a pool that has since been replaced (the resolution
        // changed) has no textures any more; the last picture stays up.
        if target.textures.pool.id != slot.pool.id {
            return;
        }
        target.showing = Some(slot.index);
        queue.write_buffer(&target.uniforms, 0, &uniforms);
    }

    /// TEMP: reads one middle row of a slot's luma and chroma back through
    /// Vulkan and logs when they are black.
    fn probe(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface: u64,
        slot: &zerocopy::Slot,
    ) {
        let Some(target) = self.shared_targets.get(&surface) else {
            return;
        };
        // Plane views of one Direct3D image cannot be copied from.
        if target.textures.pool.id != slot.pool.id || slot.pool.interop == zerocopy::Interop::D3d11
        {
            return;
        }
        let Some(textures) = target.textures.slots.get(slot.index) else {
            return;
        };
        let index = slot.index;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("probe"),
            size: 512,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("probe"),
        });
        for (i, (texture, px)) in [(&textures[0], 256u32), (&textures[1], 128u32)]
            .into_iter()
            .enumerate()
        {
            let size = texture.size();
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: size.width / 2 - px / 2,
                        y: size.height / 2,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 256 * i as u64,
                        bytes_per_row: Some(256),
                        rows_per_image: None,
                    },
                },
                wgpu::Extent3d {
                    width: px,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
        }
        queue.submit([encoder.finish()]);
        let probe = buffer.clone();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                if result.is_err() {
                    return;
                }
                let data = probe.slice(..).get_mapped_range();
                let avg = |b: &[u8]| b.iter().map(|&x| x as u32).sum::<u32>() / b.len() as u32;
                let (y, c) = (avg(&data[..256]), avg(&data[256..]));
                static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if y < 20 || n % 240 == 0 {
                    log::debug!("VKPROBE #{n} slot {index} luma avg {y} chroma avg {c}");
                }
                drop(data);
                probe.unmap();
            });
    }

    /// Keeps `frame` until the GPU has finished the work this prepare is
    /// about to submit, and lets go of frames whose draws are done.
    fn hold(&mut self, queue: &wgpu::Queue, frame: &Arc<VideoFrame>) {
        self.prepared += 1;
        let mark = self.prepared;
        let finished = self.finished.clone();
        // Registered before this frame's commands are submitted, so it
        // fires once everything drawn by earlier prepares is done.
        queue.on_submitted_work_done(move || {
            finished.fetch_max(mark - 1, Ordering::Release);
        });
        match self.held.back_mut() {
            Some((last, held)) if Arc::ptr_eq(held, frame) => *last = mark,
            _ => self.held.push_back((mark, frame.clone())),
        }
        let done = self.finished.load(Ordering::Acquire);
        while self
            .held
            .front()
            .is_some_and(|(drawn, _)| *drawn <= done || self.held.len() > MAX_HELD)
        {
            self.held.pop_front();
        }
    }

    fn create_target(&self, device: &wgpu::Device, frame: &VideoFrame) -> Target {
        let textures = [0, 1, 2].map(|i| {
            let (_, width, height, _) = frame.planes[i];
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("hh-player yuv plane"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: if frame.interleaved && i == 1 {
                    wgpu::TextureFormat::Rg8Unorm
                } else {
                    wgpu::TextureFormat::R8Unorm
                },
                usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        });
        let views = [0, 1, 2]
            .map(|i: usize| textures[i].create_view(&wgpu::TextureViewDescriptor::default()));
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hh-player yuv uniforms"),
            size: UNIFORM_BYTES as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("hh-player yuv bind group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&views[0]),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&views[1]),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&views[2]),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: uniforms.as_entire_binding(),
                },
            ],
        });
        Target {
            textures,
            uniforms,
            bind_group,
            layout: (frame.width, frame.height, frame.interleaved),
            uploaded: 0,
            used: true,
        }
    }
}

/// Whether frames of `width` x `height` fit in the renderer's textures;
/// logs the first time they do not.
fn fits(device: &wgpu::Device, width: u32, height: u32) -> bool {
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let max = device.limits().max_texture_dimension_2d;
    let fits = width <= max && height <= max;
    if !fits && !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
        log::warn!("{width}x{height} frames are larger than this graphics driver's {max} pixel textures; choose a lower quality");
    }
    fits
}
