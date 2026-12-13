//! hitchhiker addition: the window's content as a DirectComposition visual.
//!
//! An ordinary swap chain on a window is opaque: nothing the system
//! compositor shows can be beneath it. Drawn into a visual instead, with
//! premultiplied alpha, the window can leave holes, and other visuals of the
//! same tree show through them. The video player puts its picture in the
//! `video` visual, below the UI, and has the UI clear a hole where the
//! picture goes. Every video frame then reaches the screen without the
//! window being drawn again.
//!
//! Asked for with `HH_COMPOSITION=1` before the window opens. Needs the
//! Direct3D 12 backend; anything that fails leaves the window drawn as
//! before.
//!
//! On Wayland the same request draws the window with premultiplied alpha
//! and publishes its `wl_surface` ([`wayland`]); the player puts the video
//! in a subsurface beneath it.
#![allow(unsafe_code)]

/// Whether the program asked for the window's content as a visual (on
/// Wayland: with premultiplied alpha, its surface published).
pub fn wanted() -> bool {
    cfg!(any(windows, target_os = "linux"))
        && matches!(
            std::env::var("HH_COMPOSITION")
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
                .as_str(),
            "1" | "on" | "yes" | "true"
        )
}

/// PCI vendor id of the graphics card the window is drawn on, once known.
/// For code that needs it outside wgpu's own types (on Direct3D 12 there is
/// no other way to ask from a device).
pub static ADAPTER_VENDOR: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

/// The window's `wl_display` and `wl_surface`, set once it is drawn with
/// premultiplied alpha.
#[cfg(target_os = "linux")]
static WAYLAND: std::sync::OnceLock<(usize, usize)> = std::sync::OnceLock::new();

/// The window's Wayland display and surface (raw `wl_display` and
/// `wl_surface` pointers), when its content can show a subsurface placed
/// beneath it through transparent pixels.
#[cfg(target_os = "linux")]
pub fn wayland() -> Option<(*mut std::ffi::c_void, *mut std::ffi::c_void)> {
    WAYLAND.get().map(|&(display, surface)| (display as _, surface as _))
}

/// The display and surface of `window`, where it is a Wayland window.
#[cfg(target_os = "linux")]
pub(crate) fn wayland_of(
    window: &(impl wgpu::rwh::HasWindowHandle + wgpu::rwh::HasDisplayHandle),
) -> Option<(usize, usize)> {
    let display = match window.display_handle().ok()?.as_raw() {
        wgpu::rwh::RawDisplayHandle::Wayland(handle) => handle.display.as_ptr() as usize,
        _ => return None,
    };
    match window.window_handle().ok()?.as_raw() {
        wgpu::rwh::RawWindowHandle::Wayland(handle) => {
            Some((display, handle.surface.as_ptr() as usize))
        }
        _ => None,
    }
}

/// Notes that the Wayland window `handles` is drawn with premultiplied
/// alpha.
#[cfg(target_os = "linux")]
pub(crate) fn publish_wayland(handles: (usize, usize)) {
    let _ = WAYLAND.set(handles);
}

#[cfg(windows)]
pub use imp::*;

#[cfg(windows)]
mod imp {
    use std::sync::Mutex;

    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::DirectComposition::{
        DCompositionCreateDevice2, IDCompositionDevice, IDCompositionTarget,
        IDCompositionVisual,
    };
    use windows::core::{IUnknown, Interface};

    /// A window's visual tree: the UI on top, the video directly beneath.
    pub struct Tree {
        /// The device every visual of the tree belongs to. Changes to any
        /// visual show once this is committed.
        pub device: IDCompositionDevice,
        /// Holds the window's UI swap chain.
        pub ui: IDCompositionVisual,
        /// Free for the video's swap chain.
        pub video: IDCompositionVisual,
        /// The window, as an `HWND`.
        pub window: isize,
        _target: IDCompositionTarget,
        _root: IDCompositionVisual,
    }

    // SAFETY: DirectComposition objects may be used from any thread; the
    // tree is only reached through `TREE`'s lock, which serialises use.
    unsafe impl Send for Tree {}

    static TREE: Mutex<Option<Tree>> = Mutex::new(None);

    /// Runs `work` on the window's tree, if there is one, under its lock.
    pub fn with<T>(work: impl FnOnce(&Tree) -> T) -> Option<T> {
        TREE.lock().ok()?.as_ref().map(work)
    }

    /// Whether the window is drawn into a visual.
    pub fn active() -> bool {
        with(|_| ()).is_some()
    }

    /// Builds the tree for `window` and returns the UI visual (a raw
    /// `IDCompositionVisual`, for wgpu).
    pub(crate) fn create(window: isize) -> Result<*mut std::ffi::c_void, String> {
        // SAFETY: plain COM calls; every object is kept in `TREE`.
        unsafe {
            let device: IDCompositionDevice =
                DCompositionCreateDevice2(None::<&IUnknown>)
                    .map_err(|e| format!("no DirectComposition device: {e}"))?;
            // Above the window's own (GDI) content, which is left unpainted.
            let target = device
                .CreateTargetForHwnd(HWND(window as _), true)
                .map_err(|e| format!("could not compose onto the window: {e}"))?;
            let root = device.CreateVisual().map_err(|e| e.to_string())?;
            let ui = device.CreateVisual().map_err(|e| e.to_string())?;
            let video = device.CreateVisual().map_err(|e| e.to_string())?;
            root.AddVisual(&ui, false, None)
                .and_then(|()| root.AddVisual(&video, false, &ui))
                .and_then(|()| target.SetRoot(&root))
                .and_then(|()| device.Commit())
                .map_err(|e| format!("could not build the visual tree: {e}"))?;
            let raw = ui.as_raw();
            *TREE.lock().map_err(|e| e.to_string())? = Some(Tree {
                device,
                ui,
                video,
                window,
                _target: target,
                _root: root,
            });
            Ok(raw)
        }
    }

    /// Drops the tree, after a failure to use it.
    pub(crate) fn discard() {
        if let Ok(mut tree) = TREE.lock() {
            *tree = None;
        }
    }

    /// Shows what changed in the tree (a new UI swap chain).
    pub(crate) fn commit() {
        let _ = with(|tree| {
            // SAFETY: plain COM call on a live device.
            if let Err(e) = unsafe { tree.device.Commit() } {
                log::warn!("DirectComposition commit failed: {e}");
            }
        });
    }
}

/// The window's handle, where it is a Win32 window.
#[cfg(windows)]
pub(crate) fn hwnd_of(window: &impl wgpu::rwh::HasWindowHandle) -> Option<isize> {
    match window.window_handle().ok()?.as_raw() {
        wgpu::rwh::RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}
