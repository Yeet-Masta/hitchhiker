//! Keeps the computer and its display awake while a video plays, as video
//! players do. Released when playback stops, pauses or the app closes.
//!
//! Windows: `SetThreadExecutionState`, which holds for as long as the thread
//! that set it lives or until it is cleared; call [`KeepAwake::set`] from one
//! thread (the UI thread). Linux: the freedesktop `org.freedesktop.ScreenSaver`
//! `Inhibit` call over D-Bus, which GNOME, KDE and most other desktops
//! answer; the inhibition lasts while the connection does. Elsewhere, or when
//! neither is available, nothing happens.

#[derive(Default)]
pub struct KeepAwake {
    on: bool,
    #[cfg(target_os = "linux")]
    linux: linux::Inhibitor,
}

impl KeepAwake {
    /// Asks for the computer to stay awake (`true`) or lets it sleep again.
    /// Cheap to call often: only a change does anything.
    pub fn set(&mut self, on: bool) {
        if std::mem::replace(&mut self.on, on) == on {
            return;
        }
        log::info!("keeping the computer awake: {on}");
        #[cfg(windows)]
        windows::set(on);
        #[cfg(target_os = "linux")]
        self.linux.set(on);
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        self.set(false);
    }
}

#[cfg(windows)]
mod windows {
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
    const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;
    const ES_CONTINUOUS: u32 = 0x8000_0000;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }

    pub fn set(on: bool) {
        let flags = if on {
            ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
        } else {
            ES_CONTINUOUS
        };
        // SAFETY: takes flags only; the previous state it returns is unused.
        if unsafe { SetThreadExecutionState(flags) } == 0 {
            log::warn!("could not change whether the computer may sleep");
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::sync::mpsc::{channel, Sender};

    /// D-Bus calls can block, so they run on a thread of their own, which
    /// holds the connection (and with it the inhibition).
    #[derive(Default)]
    pub struct Inhibitor {
        requests: Option<Sender<bool>>,
    }

    impl Inhibitor {
        pub fn set(&mut self, on: bool) {
            let requests = self.requests.get_or_insert_with(|| {
                let (sender, receiver) = channel::<bool>();
                let _ = std::thread::Builder::new()
                    .name("hh-keep-awake".to_owned())
                    .spawn(move || {
                        let mut held: Option<(zbus::blocking::Connection, u32)> = None;
                        for on in receiver {
                            match (on, held.take()) {
                                (true, None) => {
                                    held = inhibit()
                                        .inspect_err(|e| log::info!("cannot keep the screen awake: {e}"))
                                        .ok();
                                }
                                (false, Some((connection, cookie))) => {
                                    let _ = call(&connection, "UnInhibit", &(cookie,));
                                }
                                (_, still) => held = still,
                            }
                        }
                    });
                sender
            });
            let _ = requests.send(on);
        }
    }

    fn call<B: serde::Serialize + zbus::zvariant::DynamicType>(
        connection: &zbus::blocking::Connection,
        method: &str,
        body: &B,
    ) -> zbus::Result<zbus::message::Message> {
        connection.call_method(
            Some("org.freedesktop.ScreenSaver"),
            "/org/freedesktop/ScreenSaver",
            Some("org.freedesktop.ScreenSaver"),
            method,
            body,
        )
    }

    fn inhibit() -> zbus::Result<(zbus::blocking::Connection, u32)> {
        let connection = zbus::blocking::Connection::session()?;
        let cookie: u32 = call(&connection, "Inhibit", &("hitchhiker", "Playing a video"))?
            .body()
            .deserialize()?;
        Ok((connection, cookie))
    }
}
