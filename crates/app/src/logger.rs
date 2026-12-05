//! A minimal stderr logger, so the `log` calls in the workspace are visible
//! without pulling in a logging framework.
//!
//! `HH_LOG=debug|info|warn|error|off` selects the level (default: `warn`).

use std::sync::LazyLock;
use std::time::Instant;

use log::{Level, LevelFilter, Log, Metadata, Record};

/// When logging started; each line says how long after, for timing.
static START: LazyLock<Instant> = LazyLock::new(Instant::now);

struct Stderr;

impl Log for Stderr {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        // Dependencies are chatty below `warn`; our own crates are not.
        let target = metadata.target();
        metadata.level() <= Level::Warn
            || target.starts_with("hh_")
            || target.starts_with("hitchhiker")
    }

    fn log(&self, record: &Record<'_>) {
        // iced_winit reports every frame the swapchain had no image for
        // within a second. That is expected while the display sleeps or
        // the window is hidden, and it retries on its own.
        if record.target().starts_with("iced_winit")
            && record.args().to_string().starts_with("Error Timeout ")
        {
            return;
        }
        if self.enabled(record.metadata()) {
            eprintln!(
                "[{:>8.3} {:<5} {}] {}",
                START.elapsed().as_secs_f64(),
                record.level(),
                record.target(),
                record.args()
            );
        }
    }

    fn flush(&self) {}
}

pub fn init() {
    let level = match std::env::var("HH_LOG").as_deref() {
        Ok("off") => LevelFilter::Off,
        Ok("error") => LevelFilter::Error,
        Ok("info") => LevelFilter::Info,
        Ok("debug") => LevelFilter::Debug,
        _ => LevelFilter::Warn,
    };
    LazyLock::force(&START);
    if log::set_logger(&Stderr).is_ok() {
        log::set_max_level(level);
    }
}
