//! Hitchhiker: a native desktop YouTube client with the 2013-2014 layout.
//!
//! ```text
//! hitchhiker                      start on the home page
//! hitchhiker --search <terms>     start on a results page
//! hitchhiker --watch <video id>   start on a watch page
//! ```
//!
//! This crate is the glue: routing and state (`app`), page composition
//! (`view`). Everything it shows comes from `hh-ui`, everything it knows
//! about YouTube from `hh-api`, and video goes through `hh-player`'s
//! `VideoBackend` trait.

// A window, not a console program: launching the exe from Explorer must not
// open an empty terminal behind it. Launched from a terminal, `attach_console`
// connects the output back to that terminal.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod awake;
mod cache;
mod descriptions;
mod early;
mod logger;
mod options;
mod perf;
mod progress;
mod settings;
mod view;

use app::App;

/// Size of the window at interface scale 1, in logical pixels.
pub const WINDOW_SIZE: (f32, f32) = (1280.0, 800.0);

/// Points stdout and stderr at the terminal the program was started from, if
/// there is one and they do not already go somewhere (a pipe, a file). The
/// window subsystem starts a program with no console, so without this the log
/// and the command line's messages would vanish.
#[cfg(windows)]
fn attach_console() {
    use std::ffi::c_void;
    use std::os::windows::io::IntoRawHandle;

    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const STD_ERROR_HANDLE: u32 = -12i32 as u32;

    extern "system" {
        fn AttachConsole(process: u32) -> i32;
        fn GetStdHandle(which: u32) -> *mut c_void;
        fn SetStdHandle(which: u32, handle: *mut c_void) -> i32;
    }

    // SAFETY: plain Win32 calls on this process's own standard handles; the
    // handle given to `SetStdHandle` is leaked on purpose, it lives as long
    // as the process.
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            // Started from Explorer or a shortcut: no terminal to join.
            return;
        }
        for which in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            let current = GetStdHandle(which);
            if current.is_null() || current as isize == -1 {
                if let Ok(console) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
                    SetStdHandle(which, console.into_raw_handle());
                }
            }
        }
    }
}

fn main() -> iced::Result {
    #[cfg(windows)]
    attach_console();
    // Before any thread starts: this sets an environment variable.
    early::prefer_vulkan();
    // Also before any thread: the video on a layer of its own beneath the
    // window (Windows, Direct3D 12), so playing it does not redraw the whole
    // window for every frame. Vulkan, as above, stays the fallback should
    // that not come up; `HH_LAYER=off` turns it off.
    hh_player::prefer_video_layer();
    logger::init();

    let options = match options::Options::from_args(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}\n\n{}", options::USAGE);
            std::process::exit(2);
        }
    };
    // Still before any thread starts: this sets an environment variable,
    // read when the window's renderer comes up.
    early::choose_gpu(options.gpu_high_performance);
    let settings = settings::Settings::load();

    // YouTube's config and player script, while the window comes up.
    early::start_connecting();

    let start_maximized = settings
        .scale
        .or(settings.screen_scale)
        .is_some_and(|scale| scale > 1.0);
    // Loaded before the window exists: the window's size is counted in
    // units of the interface scale, so starting at the right scale is what
    // makes it open at the right size.
    let mut application = iced::application(
        move || App::new(options.clone(), settings.clone()),
        App::update,
        App::view,
    )
    .title(App::title)
    .theme(|_: &App| hh_ui::theme::theme())
    .subscription(App::subscription)
    .scale_factor(App::scale_factor)
    .default_font(hh_ui::theme::FONT)
    .window(iced::window::Settings {
        size: iced::Size::new(WINDOW_SIZE.0, WINDOW_SIZE.1),
        // A scaled-up interface wants the whole screen; a window of
        // WINDOW_SIZE at that scale would not fit on it anyway.
        maximized: start_maximized,
        // Closing first saves the watch progress and settings.
        exit_on_close_request: false,
        // See there: on Wayland the video layer shows through the window.
        transparent: hh_player::transparent_window(),
        icon: iced::window::icon::from_file_data(include_bytes!("../../../assets/icon-256.png"), None)
            .map_err(|e| log::warn!("no window icon: {e}"))
            .ok(),
        ..iced::window::Settings::default()
    });

    for font in hh_ui::theme::FONT_FILES {
        application = application.font(font);
    }

    application.run()
}
