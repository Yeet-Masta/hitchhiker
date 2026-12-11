//! Work started before the window exists, so that it overlaps the half
//! second or more the GPU and the window take to come up.

use std::sync::{Mutex, OnceLock};

use hh_api::{ApiError, Client};

type Connecting = tokio::task::JoinHandle<Result<Client, ApiError>>;

/// The runtime the early connection is made on. Kept for the life of the
/// program: the connections the client pools were opened on it, and its
/// threads keep driving them for requests made from iced's runtime.
static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static CONNECTING: Mutex<Option<Connecting>> = Mutex::new(None);

/// Starts connecting to YouTube (see [`connect`]).
pub fn start_connecting() {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("hh-early")
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            log::warn!("could not start connecting early: {e}");
            return;
        }
    };
    let handle = runtime.spawn(Client::connect());
    if let Ok(mut slot) = CONNECTING.lock() {
        *slot = Some(handle);
    }
    let _ = RUNTIME.set(runtime);
}

/// The connection [`start_connecting`] began, the first time; a new one
/// after that, or when there was no early start.
pub async fn connect() -> Result<Client, ApiError> {
    let early = CONNECTING.lock().ok().and_then(|mut slot| slot.take());
    match early {
        Some(handle) => match handle.await {
            Ok(result) => result,
            Err(e) => {
                log::warn!("the early connection did not finish: {e}");
                Client::connect().await
            }
        },
        None => Client::connect().await,
    }
}

/// Has wgpu draw on the graphics card that drives the screen, unless
/// `--gpu high` asks for the high-performance one or `WGPU_POWER_PREF` was
/// set.
///
/// On a laptop with two graphics cards the screen usually hangs off the
/// integrated one. Drawn on the discrete card, every frame is then copied
/// across before it is shown: measured on a 120 Hz screen, frames came 25 to
/// 33 ms apart while scrolling, against a steady 8.3 ms drawn on the
/// integrated card. Where there is a single card both choices pick it.
pub fn choose_gpu(high_performance: bool) {
    if std::env::var_os("WGPU_POWER_PREF").is_some() {
        return;
    }
    let preference = if high_performance { "high" } else { "low" };
    // SAFETY: called before any other thread exists to read the environment.
    unsafe { std::env::set_var("WGPU_POWER_PREF", preference) };
}

/// Has wgpu use Vulkan alone, where the Vulkan loader is installed and
/// nobody chose otherwise with `WGPU_BACKEND`. Left to itself wgpu also
/// brings up Direct3D 12 and OpenGL to compare adapters, which costs about
/// 0.4 s before the window appears; and the video's zero-copy path needs
/// Vulkan anyway. Windows only: on Linux the other choice is OpenGL, which
/// starts quickly, and a Vulkan loader may have no driver but a software one.
pub fn prefer_vulkan() {
    #[cfg(windows)]
    {
        if std::env::var_os("WGPU_BACKEND").is_some() {
            return;
        }
        // SAFETY: the loader's initialisers have no preconditions; the
        // library is unloaded again at once.
        if unsafe { libloading::Library::new("vulkan-1.dll") }.is_ok() {
            // SAFETY: no other thread exists yet to read the environment.
            unsafe { std::env::set_var("WGPU_BACKEND", "vulkan") };
        }
    }
}
