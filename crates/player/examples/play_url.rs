//! Milestone (a): play a URL through `dyn VideoBackend`, nothing else.
//!
//! ```sh
//! cargo run -p hh-player --example play_url                     # bundled sample URL
//! cargo run -p hh-player --example play_url -- <url>            # file path or http(s)://
//! cargo run -p hh-player --example play_url -- <video> <audio>  # separate streams
//! ```
//!
//! Doubles as a smoke test: `HH_QUIT_AFTER_SECS=8` exits after that long and
//! prints the final state, `HH_SEEK_TO_SECS=3` seeks there two seconds in,
//! and `HH_REPLAY=1` presses play once when the stream has ended.

use std::time::Duration;

use iced::widget::{button, column, container, row, slider, text};
use iced::{Element, Length, Subscription, Task};

use hh_player::{MediaSource, PlayerEvent, SurfaceEvent, VideoBackend, TICK_INTERVAL};

/// A short Big Buck Bunny clip (Creative Commons) from a public test host.
const DEFAULT_URL: &str =
    "https://test-videos.co.uk/vids/bigbuckbunny/mp4/h264/360/Big_Buck_Bunny_360_10s_1MB.mp4";

/// Prints log lines to stderr when `HH_LOG` names a level (`info`, `debug`).
struct StderrLog(log::LevelFilter);

impl log::Log for StderrLog {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= self.0
            && (metadata.target().starts_with("hh_player")
                || metadata.target().starts_with("iced_wgpu"))
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            eprintln!("{} {}: {}", record.level(), record.target(), record.args());
        }
    }

    fn flush(&self) {}
}

fn main() -> iced::Result {
    if let Some(level) = std::env::var("HH_LOG").ok().and_then(|l| l.parse().ok()) {
        let logger = Box::leak(Box::new(StderrLog(level)));
        if log::set_logger(logger).is_ok() {
            log::set_max_level(level);
        }
    }
    // The video on a layer beneath the window where the platform allows;
    // `HH_LAYER=off` keeps it in the window.
    hh_player::prefer_video_layer();
    iced::application(App::new, App::update, App::view)
        .title("hh-player: play_url")
        .subscription(App::subscription)
        .window(iced::window::Settings {
            transparent: hh_player::transparent_window(),
            ..iced::window::Settings::default()
        })
        .run()
}

#[derive(Debug, Clone)]
enum Message {
    Surface(SurfaceEvent),
    Tick,
    TogglePlayback,
    Seek(f64),
    Volume(f64),
}

struct App {
    player: Box<dyn VideoBackend>,
    last_event: String,
    /// Scripted actions for smoke tests; each fires once.
    seek_to: Option<Duration>,
    replay: bool,
    /// Exit after this long; lets the example double as a smoke test.
    quit_after: Option<Duration>,
    started: std::time::Instant,
    surface_events: u64,
}

impl App {
    fn new() -> Self {
        let mut args = std::env::args().skip(1);
        let url = args.next().unwrap_or_else(|| DEFAULT_URL.to_owned());
        let source = match args.next() {
            Some(audio_url) => MediaSource::Split {
                video_url: url,
                audio_url,
            },
            None => MediaSource::muxed(url),
        };
        let mut player = hh_player::default_backend();
        let last_event = match player.load(source) {
            Ok(()) => "loading".to_owned(),
            Err(e) => e.to_string(),
        };
        let quit_after = std::env::var("HH_QUIT_AFTER_SECS")
            .ok()
            .and_then(|s| s.parse().ok())
            .map(Duration::from_secs);
        // Smoke-test runs should not make noise.
        player.set_muted(quit_after.is_some());
        let seek_to = std::env::var("HH_SEEK_TO_SECS")
            .ok()
            .and_then(|s| s.parse().ok())
            .map(Duration::from_secs_f64);
        Self {
            player,
            last_event,
            seek_to,
            replay: std::env::var_os("HH_REPLAY").is_some(),
            quit_after,
            started: std::time::Instant::now(),
            surface_events: 0,
        }
    }

    fn record(&mut self, events: Vec<PlayerEvent>) {
        for event in events {
            println!(
                "[{:>6.2?}] {event:?} at {:.2?}",
                self.started.elapsed(),
                self.player.position()
            );
            if event == PlayerEvent::EndOfStream && std::mem::take(&mut self.replay) {
                println!("[{:>6.2?}] replaying", self.started.elapsed());
                self.player.play();
            }
            self.last_event = format!("{event:?}");
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Surface(event) => {
                self.surface_events += 1;
                let events = self.player.on_surface_event(event);
                self.record(events);
            }
            Message::Tick => {
                let events = self.player.tick();
                self.record(events);
                if self.started.elapsed() > Duration::from_secs(2) {
                    if let Some(target) = self.seek_to.take() {
                        let result = self.player.seek(target);
                        println!(
                            "[{:>6.2?}] seek to {target:?}: {result:?}",
                            self.started.elapsed()
                        );
                    }
                }
                if self.quit_after.is_some_and(|d| self.started.elapsed() > d) {
                    println!(
                        "final: state={:?} position={:?} duration={:?} size={:?} surface_events={}",
                        self.player.state(),
                        self.player.position(),
                        self.player.duration(),
                        self.player.video_size(),
                        self.surface_events,
                    );
                    return iced::exit();
                }
            }
            Message::TogglePlayback => self.player.toggle_playback(),
            Message::Seek(secs) => {
                if let Err(e) = self.player.seek(Duration::from_secs_f64(secs)) {
                    self.last_event = e.to_string();
                }
            }
            Message::Volume(v) => self.player.set_volume(v),
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let duration = self.player.duration().unwrap_or_default().as_secs_f64();
        let position = self.player.position().as_secs_f64();

        let surface = container(self.player.view().map(Message::Surface))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| container::background(iced::Color::BLACK));

        let controls = row![
            button(if self.player.state().wants_playback() {
                "Pause"
            } else {
                "Play"
            })
            .on_press(Message::TogglePlayback),
            slider(0.0..=duration.max(1.0), position, Message::Seek).step(0.5),
            text(format!("{position:.0}s / {duration:.0}s")),
            slider(0.0..=1.0, self.player.volume(), Message::Volume)
                .step(0.05)
                .width(100),
        ]
        .spacing(10)
        .padding(10)
        .align_y(iced::Center);

        column![
            surface,
            controls,
            container(text(format!(
                "{} | {:?} | {}",
                self.player.name(),
                self.player.state(),
                self.last_event
            )))
            .padding(10),
        ]
        .into()
    }

    fn subscription(&self) -> Subscription<Message> {
        iced::time::every(TICK_INTERVAL).map(|_| Message::Tick)
    }
}
