//! A minimal logger, so the `log` calls in the workspace are visible
//! without pulling in a logging framework: to stderr, and to a file.
//!
//! `HH_LOG=debug|info|warn|error|off` selects the level on stderr (default:
//! `warn`). The file, `hitchhiker.log` in the app's local data folder
//! (`%LOCALAPPDATA%\hitchhiker` on Windows, next to the cache elsewhere),
//! always gets at least `info`, so a problem in a normal run leaves a trace.
//! It starts afresh once it passes `MAX_FILE`, keeping the previous one as
//! `hitchhiker.old.log`. A panic is written there too, with its backtrace.

use std::io::Write;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::Instant;

use log::{Level, LevelFilter, Log, Metadata, Record};

/// When logging started; each line says how long after, for timing.
static START: LazyLock<Instant> = LazyLock::new(Instant::now);
/// The log file, if it could be opened.
static FILE: OnceLock<Mutex<std::fs::File>> = OnceLock::new();
/// The log is started afresh past this size.
const MAX_FILE: u64 = 5 * 1024 * 1024;

struct Logger {
    stderr: LevelFilter,
    file: LevelFilter,
}

impl Logger {
    fn ours(metadata: &Metadata<'_>) -> bool {
        // Dependencies are chatty below `warn`; our own crates are not.
        let target = metadata.target();
        metadata.level() <= Level::Warn
            || target.starts_with("hh_")
            || target.starts_with("hitchhiker")
            || target == "panic"
            // Once, at start: which graphics adapter and present mode.
            || target.starts_with("iced_wgpu")
    }
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        Self::ours(metadata) && metadata.level() <= self.stderr.max(self.file)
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
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format!(
            "[{:>8.3} {:<5} {}] {}",
            START.elapsed().as_secs_f64(),
            record.level(),
            record.target(),
            record.args()
        );
        if record.level() <= self.stderr {
            eprintln!("{line}");
        }
        if record.level() <= self.file {
            write_file(&line);
        }
    }

    fn flush(&self) {
        if let Some(file) = FILE.get() {
            if let Ok(mut file) = file.lock() {
                let _ = file.flush();
            }
        }
    }
}

fn write_file(line: &str) {
    if let Some(file) = FILE.get() {
        if let Ok(mut file) = file.lock() {
            let _ = writeln!(file, "{line}");
        }
    }
}

/// Opens the log file for this run, after the last one.
fn open_file() -> Option<std::fs::File> {
    let dir = crate::cache::folder()?.parent()?.to_path_buf();
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("hitchhiker.log");
    if std::fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_FILE) {
        let _ = std::fs::rename(&path, dir.join("hitchhiker.old.log"));
    }
    std::fs::OpenOptions::new().create(true).append(true).open(path).ok()
}

pub fn init() {
    let stderr = match std::env::var("HH_LOG").as_deref() {
        Ok("off") => LevelFilter::Off,
        Ok("error") => LevelFilter::Error,
        Ok("info") => LevelFilter::Info,
        Ok("debug") => LevelFilter::Debug,
        _ => LevelFilter::Warn,
    };
    LazyLock::force(&START);
    let file = match open_file() {
        Some(file) => {
            let _ = FILE.set(Mutex::new(file));
            stderr.max(LevelFilter::Info)
        }
        None => LevelFilter::Off,
    };
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    write_file(&format!(
        "\n=== Hitchhiker {} started (unix time {started}) ===",
        env!("CARGO_PKG_VERSION")
    ));
    if log::set_boxed_logger(Box::new(Logger { stderr, file })).is_ok() {
        log::set_max_level(stderr.max(file));
    }

    // A panic goes to the log with where it happened and how it got there,
    // then on to the usual handler.
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        let thread = std::thread::current();
        log::error!(
            target: "panic",
            "thread '{}' panicked: {info}\n{backtrace}",
            thread.name().unwrap_or("unnamed")
        );
        log::logger().flush();
        usual(info);
    }));
}
