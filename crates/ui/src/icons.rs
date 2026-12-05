//! Monochrome icons, drawn for this project.
//!
//! Hitchhiker took its icons from a single sprite sheet. That sheet and the
//! YouTube logo are Google's assets and are not redistributed here; these are
//! simple stand-ins in the same spirit (flat, single colour, 20px in the
//! guide). They are tinted at draw time, so one shape serves every state.

use std::sync::LazyLock;

use iced::widget::svg::{self, Svg};
use iced::{Color, Theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Menu,
    Search,
    Home,
    Popular,
    Music,
    Sports,
    Gaming,
    News,
    Live,
    History,
    Subscriptions,
    Play,
    Pause,
    Replay,
    Volume,
    Muted,
    User,
    Upload,
    Captions,
    Fullscreen,
    FullscreenExit,
    Moon,
    Sun,
    ArrowBack,
    ArrowForward,
    Settings,
    ThumbUp,
    ThumbDown,
}

impl Icon {
    const ALL: [Icon; 28] = [
        Icon::Menu,
        Icon::Search,
        Icon::Home,
        Icon::Popular,
        Icon::Music,
        Icon::Sports,
        Icon::Gaming,
        Icon::News,
        Icon::Live,
        Icon::History,
        Icon::Subscriptions,
        Icon::Play,
        Icon::Pause,
        Icon::Replay,
        Icon::Volume,
        Icon::Muted,
        Icon::User,
        Icon::Upload,
        Icon::Captions,
        Icon::Fullscreen,
        Icon::FullscreenExit,
        Icon::Moon,
        Icon::Sun,
        Icon::ArrowBack,
        Icon::ArrowForward,
        Icon::Settings,
        Icon::ThumbUp,
        Icon::ThumbDown,
    ];

    /// The inside of a 24x24 `<svg>`.
    fn body(self) -> &'static str {
        match self {
            Icon::Menu => r#"<path d="M3 6h18v2H3zM3 11h18v2H3zM3 16h18v2H3z"/>"#,
            Icon::Search => {
                r#"<circle cx="10" cy="10" r="6" fill="none" stroke="black" stroke-width="2.5"/><path d="M14.6 14.6 21 21" fill="none" stroke="black" stroke-width="2.5" stroke-linecap="round"/>"#
            }
            Icon::Home => r#"<path d="M12 3 2 12h3v8h5v-6h4v6h5v-8h3z"/>"#,
            Icon::Popular => r#"<path d="M4 20v-8h3v8zM10.5 20V7h3v13zM17 20V3h3v17z"/>"#,
            Icon::Music => r#"<path d="M9 4v10.3A3.5 3.5 0 1 0 11 17.5V8h7V4z"/>"#,
            Icon::Sports => {
                r#"<g fill="none" stroke="black" stroke-width="2"><circle cx="12" cy="12" r="8"/><path d="M4 12h16M12 4c-4 4-4 12 0 16M12 4c4 4 4 12 0 16"/></g>"#
            }
            Icon::Gaming => {
                r#"<path fill-rule="evenodd" d="M7 7h10a5 5 0 0 1 0 10H7A5 5 0 0 1 7 7zM7 10v1.5H5.5v1H7V14h1v-1.5h1.5v-1H8V10zM16 11a1 1 0 1 0 0 2 1 1 0 0 0 0-2z"/>"#
            }
            Icon::News => {
                r#"<path fill-rule="evenodd" d="M4 4h16v16H4zM7 7v4h4V7zM13 7v1.5h4V7zM13 9.5V11h4V9.5zM7 13v1.5h10V13zM7 15.5V17h10v-1.5z"/>"#
            }
            Icon::Live => {
                r#"<circle cx="12" cy="12" r="3"/><circle cx="12" cy="12" r="7.5" fill="none" stroke="black" stroke-width="2"/>"#
            }
            Icon::History => {
                r#"<circle cx="12" cy="12" r="8" fill="none" stroke="black" stroke-width="2"/><path d="M12 7v5.5l3.5 2" fill="none" stroke="black" stroke-width="2" stroke-linecap="round"/>"#
            }
            Icon::Subscriptions => {
                r#"<path fill-rule="evenodd" d="M6 3h12v2H6zM4 6.5h16v2H4zM3 10h18v11H3zM10 12.5v6l5-3z"/>"#
            }
            Icon::Play => r#"<path d="M7 4v16l13-8z"/>"#,
            Icon::Pause => r#"<path d="M6 4h4v16H6zM14 4h4v16h-4z"/>"#,
            Icon::Replay => r#"<path d="M12 5V1.5L7 6l5 4.5V7a6 6 0 1 1-6 6H4a8 8 0 1 0 8-8z"/>"#,
            Icon::Volume => r#"<path d="M3 9v6h4l5 5V4L7 9zM14.5 8v8a4.5 4.5 0 0 0 0-8z"/>"#,
            Icon::Muted => {
                r#"<path d="M3 9v6h4l5 5V4L7 9z"/><path d="m15 9.5 5 5m0-5-5 5" fill="none" stroke="black" stroke-width="2" stroke-linecap="round"/>"#
            }
            Icon::User => {
                r#"<path d="M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM4 20c0-4 4-6 8-6s8 2 8 6z"/>"#
            }
            Icon::Upload => {
                r#"<path d="M11 16V8l-3.5 3.5L6 10l6-6 6 6-1.5 1.5L13 8v8zM5 18h14v2H5z"/>"#
            }
            Icon::Captions => {
                r#"<path fill-rule="evenodd" d="M3 5h18v14H3zM6.500 9.500v5h4.500v-1.800H9.400v.4H8.100v-2.200h1.300v.4H11V9.500zM13 9.500v5h4.500v-1.800h-1.600v.4h-1.300v-2.200h1.300v.4h1.600V9.500z"/>"#
            }
            Icon::Fullscreen => {
                r#"<path d="M4 4h6v2H6v4H4zM14 4h6v6h-2V6h-4zM4 14h2v4h4v2H4zM18 14h2v6h-6v-2h4z"/>"#
            }
            Icon::FullscreenExit => {
                r#"<path d="M8 4h2v6H4V8h4zM14 4h2v4h4v2h-6zM4 14h6v6H8v-4H4zM14 14h6v2h-4v4h-2z"/>"#
            }
            Icon::ArrowBack => r#"<path d="M20 11H7.8l5.6-5.6L12 4l-8 8 8 8 1.4-1.4L7.8 13H20z"/>"#,
            Icon::ArrowForward => r#"<path d="M4 11h12.2l-5.6-5.6L12 4l8 8-8 8-1.4-1.4 5.6-5.6H4z"/>"#,
            Icon::Settings => {
                r#"<path fill-rule="evenodd" d="M10.3 2h3.4l.5 2.6 1.6.9 2.5-.9 1.7 2.9-2 1.7v1.6l2 1.7-1.7 2.9-2.5-.9-1.6.9-.5 2.6h-3.4l-.5-2.6-1.6-.9-2.5.9-1.7-2.9 2-1.7v-1.6l-2-1.7 1.7-2.9 2.5.9 1.6-.9zM12 6.5a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7z" transform="translate(0 2)"/>"#
            }
            Icon::ThumbUp => r#"<path d="M2 10h4v11H2zM8 21h9.500a2 2 0 0 0 1.900-1.400l2-6.600A2 2 0 0 0 19.500 10.400H14l1-4.600A1.700 1.700 0 0 0 13.300 3.700L8 10z"/>"#,
            Icon::ThumbDown => r#"<path d="M22 14h-4V3h4zM16 3H6.500a2 2 0 0 0-1.900 1.400l-2 6.600A2 2 0 0 0 4.500 13.600H10l-1 4.600a1.700 1.700 0 0 0 1.700 2.100L16 14z"/>"#,
            Icon::Moon => r#"<path d="M12.500 3a9 9 0 1 0 8.500 11.500A7 7 0 0 1 12.500 3z"/>"#,
            Icon::Sun => {
                r#"<circle cx="12" cy="12" r="4.500"/><path d="M11 1.500h2v3.500h-2zM11 19h2v3.500h-2zM1.500 11H5v2H1.500zM19 11h3.500v2H19zM4.900 3.500l2.500 2.500L6 7.400 3.500 4.900zM18 16.600l2.500 2.500-1.400 1.400-2.500-2.500zM3.500 19.100 6 16.600 7.400 18l-2.500 2.500zM16.600 6l2.500-2.500 1.400 1.400L18 7.400z"/>"#
            }
        }
    }

    fn handle(self) -> svg::Handle {
        static HANDLES: LazyLock<Vec<svg::Handle>> = LazyLock::new(|| {
            Icon::ALL
                .iter()
                .map(|icon| {
                    let document = format!(
                        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">{}</svg>"#,
                        icon.body()
                    );
                    svg::Handle::from_memory(document.into_bytes())
                })
                .collect()
        });
        let index = Icon::ALL
            .iter()
            .position(|i| *i == self)
            .expect("every icon is listed in ALL");
        HANDLES[index].clone()
    }
}

/// A square icon of `size` pixels tinted with `color`.
pub fn icon<'a>(icon: Icon, size: f32, color: Color) -> Svg<'a, Theme> {
    iced::widget::svg(icon.handle())
        .width(size)
        .height(size)
        .style(move |_, _| svg::Style { color: Some(color) })
}

/// The application mark shown in the masthead: a red play tile.
///
/// TODO(branding): replace with real artwork. Deliberately not the YouTube
/// logo, which is a trademark.
pub fn logo_mark<'a>(height: f32) -> Svg<'a, Theme> {
    static HANDLE: LazyLock<svg::Handle> = LazyLock::new(|| {
        svg::Handle::from_memory(
            br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 30 22"><rect width="30" height="22" rx="5" fill="#cc181e"/><path d="M11.5 6v10l9-5z" fill="#fff"/></svg>"##
                .as_slice(),
        )
    });
    iced::widget::svg(HANDLE.clone())
        .height(height)
        .width(height * 30.0 / 22.0)
}
