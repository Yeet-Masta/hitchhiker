//! The few preferences that survive a restart.
//!
//! Stored as `key=value` lines in `$XDG_CONFIG_HOME/hitchhiker/settings.conf`
//! (`~/.config/...` by default; `%APPDATA%\hitchhiker\` on Windows). Unknown keys and malformed lines are
//! ignored, so an old or hand-edited file never stops the app from starting.

use std::path::PathBuf;

/// Bounds of the user-chosen interface scale.
pub const SCALE_RANGE: std::ops::RangeInclusive<f32> = 0.5..=4.0;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    pub dark: bool,
    /// `None` means "pick one for the screen" (see `auto_scale`).
    pub scale: Option<f32>,
    /// The scale that fitted the screen at the last launch. A cache, not a
    /// preference: it lets the window open at the right size straight away.
    pub screen_scale: Option<f32>,
    /// Player volume, 0 to 1, as last left; `None` until it was changed.
    pub volume: Option<f64>,
    /// The look: Hitchhiker's or the modern one.
    pub skin: hh_ui::theme::Skin,
    /// Whether the modern skin's side bar shows only its icons.
    pub nav_collapsed: bool,
    /// Third-party services (`hh_api::community`), each off by default:
    /// they are other people's servers.
    pub dislikes: bool,
    pub sponsorblock: bool,
    /// SponsorBlock categories to skip, by the API's names.
    pub sponsorblock_categories: Vec<String>,
    pub dearrow: bool,
    /// Whether the first related video starts when one ends (outside a
    /// playlist, which always goes on to its next video).
    pub autoplay: bool,
    /// The resolution videos start at (the tallest offered that is not
    /// taller); `None` until one was picked, which means `DEFAULT_QUALITY`.
    pub quality: Option<u32>,
    /// Show at most 30 frames a second, for battery (the quality menu).
    pub max_30fps: bool,
    /// The All subscriptions page as rows (picture, name, handle,
    /// subscribers, description) instead of boxes.
    pub channel_rows: bool,
    /// Disk cache of pictures, in megabytes (0: off); `None` until set,
    /// which means `DEFAULT_CACHE_MB`.
    pub cache_mb: Option<u32>,
    /// Days an unused picture stays in the disk cache (0: until the size
    /// limit needs the room); `None` means `DEFAULT_CACHE_DAYS`.
    pub cache_days: Option<u32>,
    /// Empty the disk cache whenever the app closes.
    pub cache_clear_on_exit: bool,
    /// Pictures held in memory at once; `None` means `DEFAULT_MEMORY_IMAGES`.
    pub memory_images: Option<usize>,
}

pub const DEFAULT_CACHE_MB: u32 = 500;
pub const DEFAULT_CACHE_DAYS: u32 = 30;
pub const DEFAULT_MEMORY_IMAGES: usize = 1500;
/// The choices the settings offer.
pub const CACHE_SIZES_MB: [u32; 6] = [0, 100, 250, 500, 1000, 2000];
pub const CACHE_DAYS: [u32; 5] = [1, 7, 30, 90, 0];
pub const MEMORY_IMAGES: [usize; 4] = [500, 1500, 3000, 6000];

impl Settings {
    pub fn cache_limits(&self) -> crate::cache::Limits {
        crate::cache::Limits {
            megabytes: self.cache_mb.unwrap_or(DEFAULT_CACHE_MB),
            days: self.cache_days.unwrap_or(DEFAULT_CACHE_DAYS),
        }
    }

    pub fn memory_images(&self) -> usize {
        self.memory_images.unwrap_or(DEFAULT_MEMORY_IMAGES)
    }
}

/// The resolution videos start at until the user picks one.
pub const DEFAULT_QUALITY: u32 = 720;

/// The resolutions the settings offer, tallest first.
pub const QUALITIES: [u32; 8] = [2160, 1440, 1080, 720, 480, 360, 240, 144];

/// What SponsorBlock skips until the user picks: the three categories that
/// are never the video's own content.
pub fn default_categories() -> Vec<String> {
    ["sponsor", "selfpromo", "interaction"]
        .map(str::to_owned)
        .to_vec()
}

impl Settings {
    pub fn load() -> Self {
        path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    /// Best effort: a preference that cannot be written is only logged.
    pub fn save(&self) {
        let Some(path) = path() else {
            return;
        };
        let result = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, self.to_text()));
        if let Err(e) = result {
            log::warn!("could not save settings to {}: {e}", path.display());
        }
    }

    fn parse(text: &str) -> Self {
        let mut settings = Self {
            sponsorblock_categories: default_categories(),
            ..Self::default()
        };
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match (key.trim(), value.trim()) {
                ("dark", value) => settings.dark = value == "true",
                ("skin", value) => {
                    settings.skin = hh_ui::theme::Skin::from_key(value).unwrap_or_default();
                }
                ("nav_collapsed", value) => settings.nav_collapsed = value == "true",
                ("dislikes", value) => settings.dislikes = value == "true",
                ("sponsorblock", value) => settings.sponsorblock = value == "true",
                ("dearrow", value) => settings.dearrow = value == "true",
                ("autoplay", value) => settings.autoplay = value == "true",
                ("max_30fps", value) => settings.max_30fps = value == "true",
                ("channel_view", value) => settings.channel_rows = value == "rows",
                ("cache_mb", value) => {
                    settings.cache_mb = value.parse().ok().filter(|mb| CACHE_SIZES_MB.contains(mb));
                }
                ("cache_days", value) => {
                    settings.cache_days = value.parse().ok().filter(|d| CACHE_DAYS.contains(d));
                }
                ("cache_clear_on_exit", value) => settings.cache_clear_on_exit = value == "true",
                ("memory_images", value) => {
                    settings.memory_images = value.parse().ok().filter(|n| MEMORY_IMAGES.contains(n));
                }
                ("sponsorblock_categories", value) => {
                    settings.sponsorblock_categories = value
                        .split(',')
                        .map(str::trim)
                        .filter(|key| hh_api::community::CATEGORIES.iter().any(|(k, _)| k == key))
                        .map(str::to_owned)
                        .collect();
                }
                ("scale", value) => {
                    settings.scale = value
                        .parse()
                        .ok()
                        .filter(|scale| SCALE_RANGE.contains(scale));
                }
                ("volume", value) => {
                    settings.volume = value
                        .parse()
                        .ok()
                        .filter(|volume| (0.0..=1.0).contains(volume));
                }
                ("quality", value) => {
                    settings.quality = value.parse().ok().filter(|h| QUALITIES.contains(h));
                }
                ("screen_scale", value) => {
                    settings.screen_scale = value
                        .parse()
                        .ok()
                        .filter(|scale| SCALE_RANGE.contains(scale));
                }
                _ => {}
            }
        }
        settings
    }

    fn to_text(&self) -> String {
        let mut text = format!("dark={}\n", self.dark);
        text.push_str(&format!("skin={}\n", self.skin.key()));
        if self.nav_collapsed {
            text.push_str("nav_collapsed=true\n");
        }
        text.push_str(&format!(
            "dislikes={}\nsponsorblock={}\nsponsorblock_categories={}\ndearrow={}\nautoplay={}\n",
            self.dislikes,
            self.sponsorblock,
            self.sponsorblock_categories.join(","),
            self.dearrow,
            self.autoplay
        ));
        if let Some(scale) = self.scale {
            text.push_str(&format!("scale={scale}\n"));
        }
        if let Some(scale) = self.screen_scale {
            text.push_str(&format!("screen_scale={scale}\n"));
        }
        if let Some(quality) = self.quality {
            text.push_str(&format!("quality={quality}
"));
        }
        if self.max_30fps {
            text.push_str("max_30fps=true\n");
        }
        if self.channel_rows {
            text.push_str("channel_view=rows\n");
        }
        if let Some(mb) = self.cache_mb {
            text.push_str(&format!("cache_mb={mb}\n"));
        }
        if let Some(days) = self.cache_days {
            text.push_str(&format!("cache_days={days}\n"));
        }
        if self.cache_clear_on_exit {
            text.push_str("cache_clear_on_exit=true\n");
        }
        if let Some(count) = self.memory_images {
            text.push_str(&format!("memory_images={count}\n"));
        }
        if let Some(volume) = self.volume {
            text.push_str(&format!("volume={volume:.2}\n"));
        }
        text
    }
}

/// The saved sign-in, if there is one.
pub fn load_credentials() -> Option<String> {
    std::fs::read_to_string(credentials_path()?)
        .ok()
        .filter(|text| !text.trim().is_empty())
}

/// Keeps the sign-in for the next launch. The file grants access to the
/// account, so it is created readable by its owner only.
pub fn save_credentials(credentials: &str) {
    let Some(path) = credentials_path() else {
        return;
    };
    let write = || -> std::io::Result<()> {
        use std::io::Write;

        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory)?;
        }
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(&path)?.write_all(credentials.as_bytes())
    };
    if let Err(e) = write() {
        log::warn!("could not save the sign-in to {}: {e}", path.display());
    }
}

pub fn delete_credentials() {
    if let Some(path) = credentials_path() {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => log::warn!("could not remove {}: {e}", path.display()),
        }
    }
}

/// Another file of the application's own, next to the settings.
pub fn data_file(name: &str) -> Option<PathBuf> {
    Some(path()?.with_file_name(name))
}

fn credentials_path() -> Option<PathBuf> {
    Some(path()?.with_file_name("account.json"))
}

fn path() -> Option<PathBuf> {
    // Per-user application data: %APPDATA% on Windows, the XDG config
    // directory (default ~/.config) elsewhere.
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())?;
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?;
    Some(base.join("hitchhiker").join("settings.conf"))
}

/// The interface scale for a screen `height` logical pixels tall.
///
/// The 2013 layout set text at 11-13 px for the monitors of its day; on a
/// screen today that reads small, so the layout counts a screen 864 logical
/// pixels tall as its own size (1080p and the common 200% laptop panels come
/// out at 1.25) and taller ones proportionally larger, in quarter steps. The
/// operating system's own factor is applied before this one.
pub fn auto_scale(height: f32) -> f32 {
    let steps = (height / 864.0 * 4.0).round() / 4.0;
    if steps.is_finite() {
        steps.clamp(1.0, 3.0)
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        for settings in [
            Settings::default(),
            Settings {
                dark: true,
                scale: Some(1.25),
                screen_scale: Some(1.5),
                volume: Some(0.4),
                skin: hh_ui::theme::Skin::Modern,
                nav_collapsed: true,
                dislikes: true,
                sponsorblock: true,
                sponsorblock_categories: vec!["sponsor".to_owned(), "intro".to_owned()],
                dearrow: true,
                autoplay: true,
                quality: Some(1440),
                max_30fps: true,
                channel_rows: true,
                cache_mb: Some(0),
                cache_days: Some(7),
                cache_clear_on_exit: true,
                memory_images: Some(3000),
            },
        ] {
            assert_eq!(Settings::parse(&settings.to_text()), settings);
        }
    }

    #[test]
    fn ignores_what_it_does_not_understand() {
        let settings = Settings::parse("nonsense\ndark = true\nscale=900\nfuture=1\n");
        assert_eq!(
            settings,
            Settings {
                dark: true,
                scale: None,
                screen_scale: None,
                volume: None,
                sponsorblock_categories: default_categories(),
                ..Settings::default()
            }
        );
    }

    #[test]
    fn scales_up_only_on_tall_screens() {
        assert_eq!(auto_scale(768.0), 1.0);
        assert_eq!(auto_scale(900.0), 1.0);
        assert_eq!(auto_scale(1000.0), 1.25);
        assert_eq!(auto_scale(1080.0), 1.25);
        assert_eq!(auto_scale(1440.0), 1.75);
        assert_eq!(auto_scale(2160.0), 2.5);
        assert_eq!(auto_scale(9000.0), 3.0);
        assert_eq!(auto_scale(f32::NAN), 1.0);
    }
}
