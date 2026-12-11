//! Command line options.

use std::path::PathBuf;
use std::time::Duration;

use crate::app::Route;

pub const USAGE: &str = "\
Usage: hitchhiker [OPTIONS]

  --search <terms>        Start on the results page for <terms>
  --channel <channel id>  Start on a channel's page
  --tab <videos|playlists|about>  With --channel: open that tab
  --playlist <playlist id> Start on a playlist's page
  --recommended           Start on the recommended feed
  --subscriptions         Start on the subscriptions (signed in)
  --history               Start on the watch history (signed in)
  --all-subscriptions     Start on the subscribed channels (signed in)
  --channel-view <boxes|rows>  Their layout for this run (default: as set)
  --sign-in               Start on the sign-in page
  --watch <video id>      Start on the watch page of a video (id or URL)
  --at <seconds>          With --watch: start playback at this position
  --captions              With --watch: start with subtitles on
  --fullscreen            With --watch: start in fullscreen
  --dark, --light         Colour scheme for this run (default: as last left)
  --scale <factor>        Interface scale for this run, e.g. 1.5 (default:
                          as last set with Ctrl +/-, else fitted to the screen)
  --gpu <screen|high>     Graphics card to draw on (default: screen, the one
                          driving the display; high: the high-performance
                          one, which on most laptops copies every frame across)
  -h, --help              Show this help

Development aids:
  --screenshot <file.ppm> Save a screenshot of the window, then exit
  --after <seconds>       When to take it (default: 8)
  --mute                  Start with audio muted
  --filters               With --search: open the search filters
  --type <text>           Type <text> into the search box (shows suggestions)
  --speed <factor>        Play at this speed, 0.25 to 2 (default: 1)
  --hover <fraction>      With --watch: point at that place on the seek bar
  --menu <quality|subtitles|speed>  Open that player menu on the --watch video
  --replies               Open the replies of the first comment that has any
  --autoscroll <px/s>     Scroll the page by itself from 6 s in, and log how
                          smooth it was when the run ends (with --screenshot)
  --stream <n>            Start with the n-th quality option, best first
                          (default: 720p, or the nearest below it)";

#[derive(Debug, Clone)]
pub struct Options {
    pub start: Route,
    pub screenshot: Option<Screenshot>,
    pub mute: bool,
    /// With --search: open the filters panel.
    pub filters: bool,
    /// With --channel: the tab to open.
    pub tab: crate::app::ChannelTab,
    /// Typed into the search box once connected.
    pub typed: Option<String>,
    /// With --watch: where on the seek bar the pointer rests, 0 to 1.
    pub hover: Option<f32>,
    /// Playback speed to start at.
    pub speed: Option<f64>,
    /// Where playback of the `--watch` video starts.
    pub start_at: Option<Duration>,
    /// Which of a watch page's streams to try first.
    pub stream: Option<usize>,
    /// Overrides of the saved preferences, for this run only.
    pub dark: Option<bool>,
    /// `--skin classic|modern`: this run's look, not saved.
    pub skin: Option<hh_ui::theme::Skin>,
    /// `--channel-view boxes|rows`: All subscriptions' layout, not saved.
    pub channel_rows: Option<bool>,
    /// `--autoscroll <px/s>`: scroll the page by itself, timing each frame.
    pub autoscroll: Option<f32>,
    /// `--gpu high`: draw on the high-performance graphics card.
    pub gpu_high_performance: bool,
    pub scale: Option<f32>,
    /// Applied to the `--watch` video once it is on screen.
    pub captions: bool,
    pub fullscreen: bool,
    pub menu: Option<crate::app::PlayerMenu>,
    pub replies: bool,
    /// `--play`: with `--playlist`, play it through from its first video.
    pub play: bool,
}

#[derive(Debug, Clone)]
pub struct Screenshot {
    pub path: PathBuf,
    pub after: Duration,
}

impl Options {
    pub fn from_args(args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut options = Options {
            start: Route::Home,
            screenshot: None,
            mute: false,
            filters: false,
            typed: None,
            tab: crate::app::ChannelTab::Videos,
            hover: None,
            speed: None,
            start_at: None,
            stream: None,
            dark: None,
            skin: None,
            channel_rows: None,
            autoscroll: None,
            gpu_high_performance: false,
            scale: None,
            captions: false,
            fullscreen: false,
            menu: None,
            replies: false,
            play: false,
        };
        let mut after = Duration::from_secs(8);
        let mut path = None;

        let mut args = args;
        while let Some(arg) = args.next() {
            let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
            match arg.as_str() {
                "--search" => options.start = Route::Search(value("--search")?),
                "--watch" => options.start = Route::Watch(video_id(&value("--watch")?)),
                "--screenshot" => path = Some(PathBuf::from(value("--screenshot")?)),
                "--after" => after = seconds("--after", &value("--after")?)?,
                "--at" => options.start_at = Some(seconds("--at", &value("--at")?)?),
                "--mute" => options.mute = true,
                "--filters" => options.filters = true,
                "--hover" => {
                    options.hover = Some(
                        value("--hover")?
                            .parse::<f32>()
                            .ok()
                            .filter(|f| (0.0..=1.0).contains(f))
                            .ok_or("--hover expects a fraction between 0 and 1")?,
                    );
                }
                "--type" => options.typed = Some(value("--type")?),
                "--speed" => {
                    options.speed = Some(
                        value("--speed")?
                            .parse::<f64>()
                            .ok()
                            .filter(|speed| (0.25..=2.0).contains(speed))
                            .ok_or("--speed expects a factor between 0.25 and 2")?,
                    );
                }
                "--menu" => {
                    options.menu = Some(match value("--menu")?.as_str() {
                        "quality" => crate::app::PlayerMenu::Quality,
                        "subtitles" => crate::app::PlayerMenu::Captions,
                        "speed" => crate::app::PlayerMenu::Speed,
                        _ => return Err("--menu expects quality, subtitles or speed".to_owned()),
                    });
                }
                "--channel" => options.start = Route::Channel(value("--channel")?),
                "--playlist" => options.start = Route::Playlist(value("--playlist")?),
                "--tab" => {
                    options.tab = match value("--tab")?.as_str() {
                        "videos" => crate::app::ChannelTab::Videos,
                        "playlists" => crate::app::ChannelTab::Playlists,
                        "about" => crate::app::ChannelTab::About,
                        _ => return Err("--tab expects videos, playlists or about".to_owned()),
                    };
                }
                "--recommended" => options.start = Route::Recommended,
                "--subscriptions" => options.start = Route::Subscriptions,
                "--history" => options.start = Route::History,
                "--all-subscriptions" => options.start = Route::SubscribedChannels,
                "--sign-in" => options.start = Route::SignIn,
                "--replies" => options.replies = true,
                "--play" => options.play = true,
                "--captions" => options.captions = true,
                "--fullscreen" => options.fullscreen = true,
                "--dark" => options.dark = Some(true),
                "--skin" => {
                    options.skin = Some(
                        hh_ui::theme::Skin::from_key(&value("--skin")?)
                            .ok_or("--skin expects classic or modern")?,
                    );
                }
                "--gpu" => {
                    options.gpu_high_performance = match value("--gpu")?.as_str() {
                        "screen" => false,
                        "high" => true,
                        _ => return Err("--gpu expects screen or high".into()),
                    };
                }
                "--autoscroll" => {
                    options.autoscroll = Some(
                        value("--autoscroll")?
                            .parse::<f32>()
                            .ok()
                            .filter(|speed| *speed > 0.0)
                            .ok_or("--autoscroll expects pixels per second")?,
                    );
                }
                "--channel-view" => {
                    options.channel_rows = Some(match value("--channel-view")?.as_str() {
                        "rows" => true,
                        "boxes" => false,
                        _ => return Err("--channel-view expects boxes or rows".into()),
                    });
                }
                "--settings" => options.start = Route::Settings,
                "--light" => options.dark = Some(false),
                "--scale" => {
                    options.scale = Some(
                        value("--scale")?
                            .parse()
                            .ok()
                            .filter(|scale| crate::settings::SCALE_RANGE.contains(scale))
                            .ok_or("--scale expects a factor between 0.5 and 4")?,
                    );
                }
                "--stream" => {
                    options.stream = Some(
                        value("--stream")?
                            .parse()
                            .map_err(|_| "--stream expects an index".to_owned())?,
                    );
                }
                "-h" | "--help" => {
                    println!("{USAGE}");
                    std::process::exit(0);
                }
                other => return Err(format!("unknown argument: {other}")),
            }
        }

        options.screenshot = path.map(|path| Screenshot { path, after });
        Ok(options)
    }
}

fn seconds(name: &str, input: &str) -> Result<Duration, String> {
    match input.parse::<f64>() {
        Ok(secs) if secs.is_finite() && secs >= 0.0 => Ok(Duration::from_secs_f64(secs)),
        _ => Err(format!("{name} expects a non-negative number of seconds")),
    }
}

/// Accepts a bare id or a pasted watch URL.
fn video_id(input: &str) -> String {
    let input = input.trim();
    for marker in ["v=", "youtu.be/", "/shorts/", "/embed/"] {
        if let Some((_, rest)) = input.split_once(marker) {
            return rest
                .split(['&', '?', '#', '/'])
                .next()
                .unwrap_or(rest)
                .to_owned();
        }
    }
    input.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Options, String> {
        Options::from_args(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn defaults_to_home() {
        let options = parse(&[]).unwrap();
        assert_eq!(options.start, Route::Home);
        assert!(options.screenshot.is_none());
    }

    #[test]
    fn parses_start_routes() {
        assert_eq!(
            parse(&["--search", "big buck bunny"]).unwrap().start,
            Route::Search("big buck bunny".into())
        );
        assert_eq!(
            parse(&["--watch", "aqz-KE-bpKQ"]).unwrap().start,
            Route::Watch("aqz-KE-bpKQ".into())
        );
    }

    #[test]
    fn extracts_ids_from_urls() {
        assert_eq!(
            video_id("https://www.youtube.com/watch?v=aqz-KE-bpKQ&t=3s"),
            "aqz-KE-bpKQ"
        );
        assert_eq!(video_id("https://youtu.be/aqz-KE-bpKQ?si=x"), "aqz-KE-bpKQ");
        assert_eq!(video_id(" aqz-KE-bpKQ "), "aqz-KE-bpKQ");
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse(&["--watch"]).is_err());
        assert!(parse(&["--after", "soon"]).is_err());
        assert!(parse(&["--at", "-5"]).is_err());
        assert!(parse(&["--frobnicate"]).is_err());
        assert!(parse(&["--scale", "40"]).is_err());
    }

    #[test]
    fn parses_appearance_overrides() {
        let options = parse(&["--dark", "--scale", "1.5"]).unwrap();
        assert_eq!(options.dark, Some(true));
        assert_eq!(options.scale, Some(1.5));
        assert_eq!(parse(&["--light"]).unwrap().dark, Some(false));
    }
}
