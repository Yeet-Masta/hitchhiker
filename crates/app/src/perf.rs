//! A development aid for scrolling smoothness. With `HH_PERF=1` (or
//! `--autoscroll <px/s>`, which also scrolls the page by itself) this
//! records, while the page is scrolling, how far apart frames were drawn,
//! plus how long each `view` and `update` took. A frame gap well over 16 ms
//! is a visible stutter; comparing it with the view and update times says
//! whether building the page or laying it out and drawing it is to blame.
//! The summary goes to the log when the app closes.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Frames this soon after a scroll event count as scrolling.
const SCROLLING: Duration = Duration::from_millis(250);

#[derive(Debug, Default)]
struct Perf {
    views: Vec<Duration>,
    updates: Vec<Duration>,
    scroll_updates: Vec<Duration>,
    frames: Vec<Duration>,
    /// The slowest updates, by kind of message.
    slow: Vec<(Duration, &'static str)>,
    scrolls: usize,
    last_scroll: Option<Instant>,
    last_frame: Option<Instant>,
}

thread_local! {
    static PERF: RefCell<Perf> = RefCell::new(Perf::default());
}

static ENABLED: AtomicBool = AtomicBool::new(false);

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub fn enable() {
    ENABLED.store(true, Ordering::Relaxed);
}

/// On if `HH_PERF` is set to anything but `0`.
pub fn enable_from_env() {
    if std::env::var("HH_PERF").is_ok_and(|v| v != "0" && !v.is_empty()) {
        enable();
    }
}

fn scrolling(p: &Perf, now: Instant) -> bool {
    p.last_scroll.is_some_and(|at| now - at < SCROLLING)
}

pub fn view(took: Duration) {
    if enabled() {
        PERF.with(|p| {
            let mut p = p.borrow_mut();
            if scrolling(&p, Instant::now()) {
                p.views.push(took);
            }
        });
    }
}

pub fn update(kind: &'static str, took: Duration) {
    if !enabled() {
        return;
    }
    PERF.with(|p| {
        let mut p = p.borrow_mut();
        if kind == "PageScrolled" {
            p.scrolls += 1;
            p.scroll_updates.push(took);
            p.last_scroll = Some(Instant::now());
        } else if scrolling(&p, Instant::now()) {
            p.updates.push(took);
        }
        if took > Duration::from_millis(4) {
            p.slow.push((took, kind));
        }
    });
}

/// A frame was drawn.
pub fn frame(at: Instant) {
    PERF.with(|p| {
        let mut p = p.borrow_mut();
        if let (true, Some(last)) = (scrolling(&p, at), p.last_frame) {
            p.frames.push(at - last);
        }
        p.last_frame = Some(at);
    });
}

fn stats(name: &str, values: &mut [Duration]) -> String {
    if values.is_empty() {
        return format!("{name}: none");
    }
    values.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let at = |q: f64| values[((values.len() - 1) as f64 * q) as usize];
    let mean = values.iter().map(|d| ms(*d)).sum::<f64>() / values.len() as f64;
    format!(
        "{name}: n={} mean={mean:.2}ms p50={:.2} p95={:.2} p99={:.2} max={:.2}",
        values.len(),
        ms(at(0.5)),
        ms(at(0.95)),
        ms(at(0.99)),
        ms(*values.last().unwrap())
    )
}

/// Writes what was measured to the log.
pub fn report() {
    if !enabled() {
        return;
    }
    PERF.with(|p| {
        let mut p = p.borrow_mut();
        let late = p.frames.iter().filter(|g| **g > Duration::from_millis(25)).count();
        log::info!("perf scroll events: {}", p.scrolls);
        log::info!("perf {} (over 25 ms: {late})", stats("frame gap", &mut p.frames));
        log::info!("perf {}", stats("view", &mut p.views));
        log::info!("perf {}", stats("scroll update", &mut p.scroll_updates));
        log::info!("perf {}", stats("other update", &mut p.updates));
        p.slow.sort_by(|a, b| b.0.cmp(&a.0));
        for (took, kind) in p.slow.iter().take(8) {
            log::info!("perf slow update {kind}: {:.2}ms", took.as_secs_f64() * 1000.0);
        }
    });
}
