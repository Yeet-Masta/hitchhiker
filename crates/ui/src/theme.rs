//! Colours, type and metrics of the Hitchhiker layout.
//!
//! Colours and type come from the stylesheets Rehike serves its templates
//! with (`www-core`, `www-guide`, `www-pageframe`, `www-home-c4`,
//! `www-results`); the selector is noted next to each. Those sheets are a
//! later Hitchhiker revision than the 2013-2014 target, so the layout
//! follows period screenshots instead: the 2014 revision's white masthead
//! over a grey page, a text-only guide on that grey, and content in white
//! `.yt-card` boxes lifted off the page by a hairline shadow.

use iced::border::{self, Border};
use iced::font::{Family, Weight};
use iced::widget::{button, container, text_input};
use iced::{Color, Font, Theme};
use std::sync::atomic::{AtomicBool, Ordering};

// ---------------------------------------------------------------- colours
//
// Colours that differ between the light and the dark scheme are functions;
// the ones that stay put (accents, the player chrome) are constants. The
// light values are Hitchhiker's own. There was no dark Hitchhiker, so the
// dark values are this project's: the same layout on near-black surfaces.

static DARK: AtomicBool = AtomicBool::new(false);
static MODERN: AtomicBool = AtomicBool::new(false);

/// The two looks the app can wear: Hitchhiker's 2013-2014 layout, or a
/// flat modern one (a fixed side bar with icons, rounded cards, red
/// accents, large grid thumbnails), in the manner of FreeTube.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Skin {
    #[default]
    Classic,
    Modern,
}

impl Skin {
    pub const ALL: [Skin; 2] = [Skin::Classic, Skin::Modern];

    pub fn label(self) -> &'static str {
        match self {
            Skin::Classic => "Hitchhiker (2014)",
            Skin::Modern => "Modern (FreeTube style)",
        }
    }

    /// The word the settings file stores.
    pub fn key(self) -> &'static str {
        match self {
            Skin::Classic => "classic",
            Skin::Modern => "modern",
        }
    }

    pub fn from_key(key: &str) -> Option<Skin> {
        Skin::ALL.into_iter().find(|skin| skin.key() == key)
    }
}

/// Switches every colour, metric and style function below to `skin`.
pub fn set_skin(skin: Skin) {
    MODERN.store(skin == Skin::Modern, Ordering::Relaxed);
}

pub fn skin() -> Skin {
    if is_modern() {
        Skin::Modern
    } else {
        Skin::Classic
    }
}

pub fn is_modern() -> bool {
    MODERN.load(Ordering::Relaxed)
}

/// Switches every colour function below to the dark or the light scheme.
/// Views pick the change up the next time they are built.
pub fn set_dark(dark: bool) {
    DARK.store(dark, Ordering::Relaxed);
}

pub fn is_dark() -> bool {
    DARK.load(Ordering::Relaxed)
}

const fn grey(level: u8) -> Color {
    Color::from_rgb8(level, level, level)
}

fn pick(light: Color, dark: Color) -> Color {
    if is_dark() {
        dark
    } else {
        light
    }
}

/// `classic` for Hitchhiker, `modern` for the modern skin.
fn by_skin<T>(classic: T, modern: T) -> T {
    if is_modern() {
        modern
    } else {
        classic
    }
}

/// The modern skin's accent, the red of its selected items and buttons.
const MODERN_RED: Color = Color::from_rgb8(0xf4, 0x43, 0x36);

/// `body { background }`: the page behind the guide and the cards.
pub fn page() -> Color {
    by_skin(pick(grey(0xf1), grey(0x17)), pick(grey(0xf1), grey(0x21)))
}
/// `.yt-card { background }`; also the masthead bar.
pub fn surface() -> Color {
    by_skin(pick(Color::WHITE, grey(0x22)), pick(Color::WHITE, grey(0x30)))
}
/// The modern skin's top bar and side bar; Hitchhiker's guide has none.
pub fn chrome() -> Color {
    by_skin(surface(), pick(Color::WHITE, grey(0x26)))
}
/// A side bar row under the pointer, and the selected one.
pub fn nav_hover() -> Color {
    pick(grey(0xe8), grey(0x44))
}
pub fn nav_selected() -> Color {
    pick(grey(0xd8), grey(0x55))
}
/// Text and icons on an accent colour or over video, in both schemes.
pub const WHITE: Color = Color::WHITE;
/// `#yt-masthead-container { border-bottom }`
pub fn masthead_border() -> Color {
    by_skin(pick(grey(0xe8), grey(0x0c)), pick(grey(0xdd), grey(0x18)))
}
/// Hairlines inside cards: `.guide-section-separator`, `.yt-card .yt-uix-tabs`
pub fn separator() -> Color {
    by_skin(pick(grey(0xe2), grey(0x33)), pick(grey(0xe0), grey(0x45)))
}

/// `.guide-item { color }`, `.watch-title`
pub fn text_color() -> Color {
    pick(grey(0x22), grey(0xee))
}
/// `.branded-page-module-title`, `.video-list .video-list-item .title`
pub fn text_strong() -> Color {
    by_skin(pick(grey(0x33), grey(0xdd)), pick(grey(0x11), Color::WHITE))
}
/// `.yt-lockup { color }`
pub fn text_muted() -> Color {
    by_skin(pick(grey(0x76), grey(0x99)), pick(grey(0x60), grey(0xaa)))
}
/// `.video-list-item .stat`, view counts
pub fn text_stat() -> Color {
    pick(grey(0x66), grey(0xaa))
}
/// `a { color }`, `.yt-lockup-title a`
pub fn link() -> Color {
    by_skin(
        pick(ACCENT_BLUE, Color::from_rgb8(0x5a, 0xa9, 0xe6)),
        pick(Color::from_rgb8(0x19, 0x76, 0xd2), Color::from_rgb8(0x64, 0xb5, 0xf6)),
    )
}
/// Video titles in lockups: links in Hitchhiker, plain strong text in the
/// modern skin.
pub fn title() -> Color {
    by_skin(link(), text_strong())
}
/// Selected guide rows, the seek bar's played part, the subscribe button.
pub fn accent() -> Color {
    by_skin(RED, MODERN_RED)
}
/// `.yt-uix-button-primary`, the same blue in both schemes.
const ACCENT_BLUE: Color = Color::from_rgb8(0x16, 0x7a, 0xc6);

/// `.guide-item.guide-item-selected { background }`
pub const RED: Color = Color::from_rgb8(0xcc, 0x18, 0x1e);
/// `.yt-uix-button-subscribe-branded { background-color }`
pub const SUBSCRIBE_RED: Color = Color::from_rgb8(0xe6, 0x21, 0x17);

/// A top-to-bottom gradient, the way the period's buttons were shaded.
pub fn vertical(top: Color, bottom: Color) -> iced::Background {
    iced::Gradient::Linear(
        iced::gradient::Linear::new(iced::Radians(std::f32::consts::PI))
            .add_stop(0.0, top)
            .add_stop(1.0, bottom),
    )
    .into()
}

/// `.yt-uix-button-default`: background and border, by state. The light
/// values are the 2013 sheet's: `linear-gradient(#fcfcfc, #f8f8f8)`, hover
/// `linear-gradient(#f8f8f8, #eee)` with a `#aaa` border.
fn button_colors(status: button::Status) -> (iced::Background, Color) {
    if is_modern() {
        let background = match status {
            button::Status::Hovered => pick(grey(0xd5), grey(0x50)),
            button::Status::Pressed => pick(grey(0xc8), grey(0x5a)),
            button::Status::Active | button::Status::Disabled => pick(grey(0xe6), grey(0x42)),
        };
        return (background.into(), background);
    }
    match status {
        button::Status::Hovered => (
            vertical(pick(grey(0xf8), grey(0x3a)), pick(grey(0xee), grey(0x30))),
            pick(grey(0xaa), grey(0x5a)),
        ),
        button::Status::Pressed => (
            pick(grey(0xe9), grey(0x2a)).into(),
            pick(grey(0xaa), grey(0x5a)),
        ),
        button::Status::Active | button::Status::Disabled => (
            vertical(pick(grey(0xfc), grey(0x30)), pick(grey(0xf8), grey(0x29))),
            pick(grey(0xd3), grey(0x3d)),
        ),
    }
}

/// `.guide-item:hover`: `linear-gradient(#444, #333)`.
pub fn guide_hover() -> iced::Background {
    vertical(grey(0x44), grey(0x33))
}

/// `.yt-uix-button-primary` and its hover/active states
pub const PRIMARY: Color = ACCENT_BLUE;
pub const PRIMARY_HOVER: Color = Color::from_rgb8(0x12, 0x6d, 0xb3);
pub const PRIMARY_ACTIVE: Color = Color::from_rgb8(0x09, 0x5b, 0x99);

/// `.masthead-search-terms-border { border }`
pub fn input_border() -> Color {
    by_skin(pick(grey(0xcc), grey(0x3d)), pick(grey(0xc4), grey(0x55)))
}
pub const INPUT_FOCUS: Color = Color::from_rgb8(0x1c, 0x62, 0xb9);

/// A panel one step off the surface: count bubbles, the chat box.
pub fn raised() -> Color {
    by_skin(pick(grey(0xfa), grey(0x2a)), pick(grey(0xf5), grey(0x3a)))
}

/// `.yt-thumb { background }`, darkened one step so it shows on white cards.
pub fn thumb_placeholder() -> Color {
    by_skin(pick(grey(0xe2), grey(0x30)), pick(grey(0xdd), grey(0x42)))
}

/// The HTML5 player chrome of the period.
pub const PLAYER_CHROME: Color = Color::from_rgb8(0x1b, 0x1b, 0x1b);
pub const PLAYER_RAIL: Color = Color::from_rgb8(0x44, 0x44, 0x44);
/// The stretch of the seek bar past the playhead that is already downloaded.
pub const PLAYER_CACHED: Color = Color::from_rgb8(0x2e, 0x2e, 0x2e);
pub const PLAYER_TEXT: Color = Color::from_rgb8(0xcc, 0xcc, 0xcc);

// ---------------------------------------------------------------- metrics

/// Blank strip left of the guide; the logo lines up with it. The modern
/// skin's side bar starts at the window's edge.
pub fn page_margin() -> f32 {
    by_skin(45.0, 0.0)
}
/// The guide column. Content (and the search box) starts at
/// `page_margin() + guide_width()`: 220px in Hitchhiker.
pub fn guide_width() -> f32 {
    by_skin(175.0, if NAV_COLLAPSED.load(Ordering::Relaxed) { 72.0 } else { 210.0 })
}

static NAV_COLLAPSED: AtomicBool = AtomicBool::new(false);

/// Narrows the modern skin's side bar to its icons.
pub fn set_nav_collapsed(collapsed: bool) {
    NAV_COLLAPSED.store(collapsed, Ordering::Relaxed);
}
pub fn nav_collapsed() -> bool {
    NAV_COLLAPSED.load(Ordering::Relaxed)
}
/// Smallest grid thumbnail: `.yt-lockup-grid .yt-lockup-title { max-width }`
/// (196x110) in Hitchhiker; larger in the modern skin.
pub fn grid_thumb() -> (f32, f32) {
    by_skin((196.0, 110.0), (250.0, 141.0))
}
/// Largest grid thumbnail, which rows stretch to before adding a column.
pub fn grid_thumb_max() -> f32 {
    by_skin(280.0, 360.0)
}
/// Corner rounding of cards, buttons and thumbnails.
pub fn radius() -> f32 {
    by_skin(2.0, 8.0)
}
/// Thumbnails in result and feed lists.
pub const TILE_THUMB: (f32, f32) = (185.0, 104.0);
/// Thumbnails in the watch page's "Up Next" column.
pub const RELATED_THUMB: (f32, f32) = (120.0, 68.0);
/// `.player-width`: the two player sizes the watch page switches between.
pub const PLAYER_LARGE: (f32, f32) = (854.0, 480.0);
pub const PLAYER_SMALL: (f32, f32) = (640.0, 360.0);
/// Width of the related column next to the player.
pub const SIDEBAR_WIDTH: f32 = 390.0;
/// Gap between cards: `.yt-card { margin: 0 0 10px }`
pub const GAP: f32 = 10.0;
/// `.yt-card .yt-card-has-padding { padding: 15px }`
pub const CARD_PADDING: f32 = 15.0;

// ------------------------------------------------------------------ fonts

/// `body { font: 12px "YouTube Noto", Roboto, arial, sans-serif }`
pub const FONT: Font = Font::with_name("Roboto");
/// `font-weight: 500`, used for titles and buttons.
pub const FONT_MEDIUM: Font = Font {
    family: Family::Name("Roboto"),
    weight: Weight::Medium,
    ..Font::DEFAULT
};
pub const FONT_BOLD: Font = Font {
    family: Family::Name("Roboto"),
    weight: Weight::Bold,
    ..Font::DEFAULT
};

/// Roboto is bundled (Apache-2.0) so the app looks the same everywhere.
/// Pass each of these to `iced::application(..).font(..)`.
pub const FONT_FILES: [&[u8]; 3] = [
    include_bytes!("../assets/fonts/Roboto-Regular.ttf"),
    include_bytes!("../assets/fonts/Roboto-Medium.ttf"),
    include_bytes!("../assets/fonts/Roboto-Bold.ttf"),
];

// ----------------------------------------------------------------- styles

/// The base theme for the current scheme, with Hitchhiker's blue as primary.
/// iced's own widgets (scrollbars, text selection) take their colours here.
pub fn theme() -> Theme {
    Theme::custom(
        "Hitchhiker".to_owned(),
        iced::theme::Palette {
            background: surface(),
            text: text_color(),
            primary: by_skin(link(), MODERN_RED),
            success: Color::from_rgb8(0x61, 0xad, 0x15),
            warning: Color::from_rgb8(0xf2, 0xa6, 0x00),
            danger: accent(),
        },
    )
}

/// `.yt-card { background: #fff; box-shadow: 0 1px 2px rgba(0,0,0,.1) }`:
/// a content block lifted off the grey page.
pub fn card(_: &Theme) -> container::Style {
    container::Style {
        background: Some(surface().into()),
        border: border::rounded(by_skin(0.0, radius())),
        shadow: iced::Shadow {
            color: Color::from_rgba8(0, 0, 0, if is_dark() { 0.5 } else { 0.1 }),
            offset: iced::Vector::new(0.0, 1.0),
            blur_radius: 2.0,
        },
        ..container::Style::default()
    }
}

pub fn fill(color: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(color.into()),
        ..container::Style::default()
    }
}

/// `.yt-uix-button-default`
pub fn button_default(_: &Theme, status: button::Status) -> button::Style {
    let (background, border_color) = button_colors(status);
    button::Style {
        background: Some(background),
        text_color: text_strong(),
        border: Border {
            color: border_color,
            width: by_skin(1.0, 0.0),
            radius: by_skin(2.0, 20.0).into(),
        },
        ..button::Style::default()
    }
}

/// `.yt-uix-button-primary` (the blue "Sign in" button)
pub fn button_primary(_: &Theme, status: button::Status) -> button::Style {
    let background = match (is_modern(), status) {
        (false, button::Status::Hovered) => PRIMARY_HOVER,
        (false, button::Status::Pressed) => PRIMARY_ACTIVE,
        (false, _) => PRIMARY,
        (true, button::Status::Hovered) => Color::from_rgb8(0xe5, 0x39, 0x35),
        (true, button::Status::Pressed) => Color::from_rgb8(0xd3, 0x2f, 0x2f),
        (true, _) => MODERN_RED,
    };
    button::Style {
        background: Some(background.into()),
        text_color: WHITE,
        border: border::rounded(by_skin(2.0, 20.0)),
        ..button::Style::default()
    }
}

/// A button with no chrome: the clickable area of a lockup or a logo.
/// Text inside that sets no colour of its own inherits `color`.
pub fn button_bare(color: Color) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, _| button::Style {
        background: None,
        text_color: color,
        ..button::Style::default()
    }
}

/// `#masthead-search-terms`
pub fn search_input(_: &Theme, status: text_input::Status) -> text_input::Style {
    let border_color = match status {
        text_input::Status::Focused { .. } if is_modern() => MODERN_RED,
        text_input::Status::Focused { .. } => INPUT_FOCUS,
        text_input::Status::Hovered => pick(grey(0xb9), grey(0x55)),
        text_input::Status::Active | text_input::Status::Disabled => input_border(),
    };
    text_input::Style {
        background: by_skin(pick(Color::WHITE, grey(0x12)), pick(grey(0xf1), grey(0x21))).into(),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: border::left(by_skin(2.0, 20.0)),
        },
        icon: text_muted(),
        placeholder: text_muted(),
        value: text_color(),
        selection: pick(
            Color::from_rgb8(0xb5, 0xd5, 0xff),
            Color::from_rgb8(0x1f, 0x4f, 0x80),
        ),
    }
}
