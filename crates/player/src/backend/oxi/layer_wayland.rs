//! The video on a layer of its own (Linux, Wayland): a subsurface beneath
//! the window.
//!
//! The same idea as `layer.rs` on Windows. Our iced_wgpu draws the window
//! with premultiplied alpha and publishes its `wl_surface`; the video goes
//! into a desynchronised subsurface placed below it, and the window leaves a
//! transparent hole where the picture is. Every frame then reaches the
//! compositor without the window being drawn again.
//!
//! ```text
//!   decode thread                          layer thread
//!   -------------                          ------------
//!   Feeder::copy: the video processor      Shared::present picks the frame,
//!   copies the decoded surface into one    attaches that surface's
//!   of our own VA surfaces                 wl_buffer and commits
//! ```
//!
//! Our surfaces are shared with the compositor as dma-bufs once, through
//! `zwp_linux_dmabuf_v1`, and scaled by it through `wp_viewporter`. VA-API
//! only (Intel, AMD); NVIDIA and anything that fails stay in the window.
//!
//! Not on by default yet: it has been type-checked but not run on a real
//! Wayland session. `HH_LAYER=1` asks for it.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use iced_wgpu::window::composition;
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_region, wl_registry, wl_subcompositor, wl_subsurface, wl_surface,
};
use wayland_client::{
    delegate_noop, event_created_child, Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1, zwp_linux_dmabuf_v1,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};

use super::shared::{Placement, Shared, VideoFrame};
use super::zerocopy::{Exported, Pool, VaapiImporter};

/// A widget placement older than this means the widget is not being drawn:
/// take the picture off screen (see `layer.rs`).
const STALE: Duration = Duration::from_millis(1500);
/// The same while paused, when the app redraws only once a second: 1.5 s
/// was half a second of slack, and a slower redraw took a paused picture off
/// screen, leaving a black hole in the window until the next one.
const STALE_PAUSED: Duration = Duration::from_millis(2500);

/// Whether the video can go on a layer: the window is a Wayland one drawn
/// with premultiplied alpha.
pub(super) fn wanted() -> bool {
    !crate::layer_disabled() && composition::wayland().is_some()
}

/// The decode thread's half: copies frames into the layer's surfaces.
pub(super) struct Feeder {
    importer: VaapiImporter,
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
    /// Sets the layer up for `width` x `height` frames decoded on `display`
    /// (the decoder's `VADisplay`).
    pub fn new(
        owner: &Arc<Shared>,
        display: *mut c_void,
        width: u32,
        height: u32,
        wide: bool,
    ) -> Result<Self, String> {
        let (wl_display, parent) =
            composition::wayland().ok_or("the window is not drawn for a layer beneath it")?;
        let pool = Pool::for_layer(width, height, wide);
        let importer = VaapiImporter::new_owned(&pool, display)?;
        let exported = (0..pool.slots())
            .map(|index| importer.export(index))
            .collect::<Result<Vec<_>, _>>()?;

        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel();
        let (wl_display, parent) = (wl_display as usize, parent as usize);
        let thread = {
            let (pool, stop, shared) = (pool.clone(), stop.clone(), Arc::downgrade(owner));
            std::thread::Builder::new()
                .name("hh-video-layer".to_owned())
                .spawn(move || {
                    let presenter = match Presenter::new(wl_display, parent, &exported, pool.id) {
                        Ok(presenter) => {
                            let _ = ready_tx.send(Ok(()));
                            presenter
                        }
                        Err(error) => {
                            let _ = ready_tx.send(Err(error));
                            return;
                        }
                    };
                    presenter.run(&pool, &shared, &stop, (width, height));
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
            importer,
            pool,
            shared: Arc::downgrade(owner),
            stop,
            thread: Some(thread),
        })
    }

    /// Whether this layer is for frames of this size and depth.
    pub fn fits(&self, width: u32, height: u32, wide: bool) -> bool {
        (self.pool.width, self.pool.height, self.pool.wide) == (width, height, wide)
    }

    /// Copies decoded VA `surface` into surface `index`, and waits until
    /// that is done.
    pub fn copy(&mut self, index: usize, surface: u32) -> Result<(), String> {
        self.importer.copy(index, surface)
    }
}

/// What the layer thread's event queue hears.
#[derive(Default)]
struct State {
    /// The surfaces as buffers, by slot, as the compositor made them.
    made: Vec<Option<wl_buffer::WlBuffer>>,
    /// The compositor refused one of them.
    refused: bool,
    /// Buffers (by slot) the compositor has let go of since last asked.
    released: Vec<usize>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for State {
    fn event(
        state: &mut Self,
        buffer: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            if let Some(slot) = state
                .made
                .iter()
                .position(|made| made.as_ref() == Some(buffer))
            {
                state.released.push(slot);
            }
        }
    }
}

/// The answer to `create`: a buffer for the slot, or a refusal.
impl Dispatch<zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, usize> for State {
    fn event(
        state: &mut Self,
        params: &zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1,
        event: zwp_linux_buffer_params_v1::Event,
        slot: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_linux_buffer_params_v1::Event::Created { buffer } => {
                if let Some(made) = state.made.get_mut(*slot) {
                    *made = Some(buffer);
                }
            }
            zwp_linux_buffer_params_v1::Event::Failed => state.refused = true,
            _ => {}
        }
        params.destroy();
    }

    event_created_child!(State, zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, [
        zwp_linux_buffer_params_v1::EVT_CREATED_OPCODE => (wl_buffer::WlBuffer, ()),
    ]);
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_subcompositor::WlSubcompositor);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore wl_region::WlRegion);
delegate_noop!(State: ignore wl_subsurface::WlSubsurface);
delegate_noop!(State: ignore zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1);
delegate_noop!(State: ignore wp_viewporter::WpViewporter);
delegate_noop!(State: ignore wp_viewport::WpViewport);

/// What the layer thread owns.
struct Presenter {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    surface: wl_surface::WlSurface,
    subsurface: wl_subsurface::WlSubsurface,
    viewport: wp_viewport::WpViewport,
    /// `wl_surface` version 4 has `damage_buffer`.
    damage_buffer: bool,
    /// Where the picture is, in the window's surface coordinates; `None`
    /// while it is off screen.
    placed: Option<(i32, i32, i32, i32)>,
}

impl Presenter {
    fn new(
        display: usize,
        parent: usize,
        exported: &[Exported],
        pool: u64,
    ) -> Result<Self, String> {
        // SAFETY: the window's display outlives the window, and so this
        // connection, which ends with the layer before the window goes.
        let backend = unsafe { Backend::from_foreign_display(display as *mut _) };
        let connection = Connection::from_backend(backend);
        // SAFETY: `parent` is the window's live `wl_surface`.
        let parent_id =
            unsafe { ObjectId::from_ptr(wl_surface::WlSurface::interface(), parent as *mut _) }
                .map_err(|_| "the window's surface is not a wl_surface".to_owned())?;
        let parent = wl_surface::WlSurface::from_id(&connection, parent_id)
            .map_err(|_| "the window's surface is gone".to_owned())?;

        let (globals, mut queue) = registry_queue_init::<State>(&connection)
            .map_err(|e| format!("could not list the compositor's globals: {e}"))?;
        let handle = queue.handle();
        let missing = |what: &'static str| move |e| format!("the compositor lacks {what}: {e}");
        let compositor: wl_compositor::WlCompositor = globals
            .bind(&handle, 1..=4, ())
            .map_err(missing("wl_compositor"))?;
        let subcompositor: wl_subcompositor::WlSubcompositor = globals
            .bind(&handle, 1..=1, ())
            .map_err(missing("wl_subcompositor"))?;
        // Version 2 lets every plane have its own buffer and modifier.
        let dmabuf: zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1 = globals
            .bind(&handle, 2..=3, ())
            .map_err(missing("zwp_linux_dmabuf_v1"))?;
        let viewporter: wp_viewporter::WpViewporter = globals
            .bind(&handle, 1..=1, ())
            .map_err(missing("wp_viewporter"))?;

        // Each surface as a buffer, before anything shows. `create`, not
        // `create_immed`: a refusal is then an event rather than a protocol
        // error, which would end the window's connection too (this is it).
        let mut state = State {
            made: vec![None; exported.len()],
            ..State::default()
        };
        for (slot, picture) in exported.iter().enumerate() {
            let params = dmabuf.create_params(&handle, slot);
            for (plane, &(object, offset, pitch)) in picture.planes.iter().enumerate() {
                let (fd, modifier) = picture
                    .objects
                    .get(object)
                    .ok_or("a shared surface names a buffer it does not have")?;
                params.add(
                    fd.as_fd(),
                    plane as u32,
                    offset,
                    pitch,
                    (modifier >> 32) as u32,
                    *modifier as u32,
                );
            }
            params.create(
                picture.width as i32,
                picture.height as i32,
                picture.fourcc,
                zwp_linux_buffer_params_v1::Flags::empty(),
            );
        }
        queue
            .roundtrip(&mut state)
            .map_err(|e| format!("the compositor connection failed: {e}"))?;
        if state.refused || state.made.iter().any(Option::is_none) {
            for buffer in state.made.iter().flatten() {
                buffer.destroy();
            }
            let _ = connection.flush();
            let format = exported
                .first()
                .map(|picture| String::from_utf8_lossy(&picture.fourcc.to_le_bytes()).into_owned())
                .unwrap_or_default();
            return Err(format!(
                "the compositor refused the video buffers ({format})"
            ));
        }

        let surface = compositor.create_surface(&handle, ());
        let subsurface = subcompositor.get_subsurface(&surface, &parent, &handle, ());
        // Beneath the window, which shows it through its hole; and on its
        // own clock, not the window's.
        subsurface.place_below(&parent);
        subsurface.set_desync();
        let viewport = viewporter.get_viewport(&surface, &handle, ());
        // Input goes to the window: the subsurface takes none.
        let region = compositor.create_region(&handle, ());
        surface.set_input_region(Some(&region));
        region.destroy();

        let presenter = Self {
            connection,
            queue,
            state,
            surface,
            subsurface,
            viewport,
            damage_buffer: compositor.version() >= 4,
            placed: None,
        };
        presenter
            .queue
            .flush()
            .map_err(|e| format!("the compositor connection failed: {e}"))?;
        log::info!(
            "video layer: Wayland subsurface, {} buffers (pool {pool})",
            exported.len()
        );
        Ok(presenter)
    }

    /// Reads what the compositor sent without waiting for it.
    fn dispatch(&mut self) -> Result<(), String> {
        self.queue
            .flush()
            .map_err(|e| format!("the compositor connection failed: {e}"))?;
        // No read of our own: the window's thread reads the connection for
        // every queue, ours included, and keeps a read prepared while it
        // sleeps. A second reader then waits in libwayland until that one
        // reads, which tied every frame to the window's own events (heavy
        // stutter) and could hold this thread, and a seek or a stop, for as
        // long as the window was idle.
        self.queue
            .dispatch_pending(&mut self.state)
            .map_err(|e| format!("the compositor connection failed: {e}"))?;
        Ok(())
    }

    /// Moves the subsurface to the picture's place inside the widget,
    /// letterboxed, or takes it off screen.
    fn place(&mut self, placement: Option<Placement>, picture: (u32, u32)) {
        let place = placement.map(|placement| {
            let [x, y, width, height] = placement.rect.map(|v| v / placement.scale.max(0.1));
            let aspect = picture.0 as f32 / picture.1.max(1) as f32;
            let (w, h) = if width / height.max(1.0) > aspect {
                (height * aspect, height)
            } else {
                (width, width / aspect.max(0.01))
            };
            (
                (x + (width - w) / 2.0).round() as i32,
                (y + (height - h) / 2.0).round() as i32,
                (w.round() as i32).max(1),
                (h.round() as i32).max(1),
            )
        });
        if place == self.placed {
            return;
        }
        match place {
            // The position is the parent's state: it moves with the
            // window's next commit, which follows the redraw that moved the
            // widget.
            Some((x, y, w, h)) => {
                self.subsurface.set_position(x, y);
                self.viewport.set_destination(w, h);
            }
            None => {
                self.surface.attach(None, 0, 0);
                self.surface.commit();
            }
        }
        self.placed = place;
    }

    /// Shows the buffer of slot `index`.
    fn show(&mut self, index: usize) {
        let Some(Some(buffer)) = self.state.made.get(index) else {
            return;
        };
        self.surface.attach(Some(buffer), 0, 0);
        if self.damage_buffer {
            self.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        } else {
            self.surface.damage(0, 0, i32::MAX, i32::MAX);
        }
        self.surface.commit();
    }

    /// Shows frames as the clock reaches them, until told to stop.
    fn run(
        mut self,
        pool: &Arc<Pool>,
        shared: &Weak<Shared>,
        stop: &AtomicBool,
        picture: (u32, u32),
    ) {
        if let Err(error) = self.present_frames(pool, shared, stop, picture) {
            log::warn!("video layer: {error}");
            if let Some(shared) = shared.upgrade() {
                shared.layer_active.store(false, Ordering::Release);
                shared.layer_failed.store(true, Ordering::Release);
            }
        }
        self.surface.attach(None, 0, 0);
        self.surface.commit();
        for buffer in self.state.made.iter().flatten() {
            buffer.destroy();
        }
        self.viewport.destroy();
        self.subsurface.destroy();
        self.surface.destroy();
        let _ = self.connection.flush();
    }

    fn present_frames(
        &mut self,
        pool: &Arc<Pool>,
        shared: &Weak<Shared>,
        stop: &AtomicBool,
        picture: (u32, u32),
    ) -> Result<(), String> {
        let mut last_frame = 0;
        // Frames whose buffers the compositor may still read, with their
        // slots: a slot goes back to the decoder only once its buffer is
        // released (and the pool has rested it).
        let mut held: VecDeque<(usize, Arc<VideoFrame>)> = VecDeque::new();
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
            self.dispatch()?;
            for slot in self.state.released.drain(..) {
                // The newest frame stays held until a newer one replaces it.
                if held.len() > 1 {
                    if let Some(at) = held.iter().position(|(held, _)| *held == slot) {
                        if at + 1 < held.len() {
                            held.remove(at);
                        }
                    }
                }
            }

            let placed = *shared.placement.lock().unwrap_or_else(|e| e.into_inner());
            let stale = if shared.paused.load(Ordering::Relaxed) { STALE_PAUSED } else { STALE };
            let visible = placed.filter(|placed| placed.at.elapsed() < stale);
            let was_shown = self.placed.is_some();
            self.place(visible, picture);
            let redraw = self.placed.is_some() && !was_shown;

            if let Some(frame) = shared.present() {
                let fresh = frame.id != last_frame;
                if let Some(slot) = frame.gpu.as_ref().filter(|s| s.pool.id == pool.id) {
                    if self.placed.is_some() && (fresh || redraw) {
                        self.show(slot.index);
                        held.push_back((slot.index, frame.clone()));
                        // Should the compositor never release, the decoder
                        // must still get its slots back.
                        while held.len() > pool.slots() / 2 {
                            held.pop_front();
                        }
                    }
                }
                last_frame = frame.id;
            }
            self.queue
                .flush()
                .map_err(|e| format!("the compositor connection failed: {e}"))?;

            let wait = match shared.next_due() {
                Some(due) => due.min(Duration::from_millis(20)),
                None => Duration::from_millis(10),
            };
            drop(shared);
            std::thread::sleep(wait);
        }
    }
}
