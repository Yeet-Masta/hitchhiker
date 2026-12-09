//! The player chrome: black stage, red progress bar, dark control strip.
//!
//! Backend-agnostic by construction: it is handed a ready-made surface
//! element and plain numbers, and reports intent through messages.

use iced::widget::{button, column, container, row, slider, space, stack, text};
use iced::{Center, Color, Element, Length, Padding, Theme};

use crate::format;
use crate::icons::{self, Icon};
use crate::theme;

pub struct Controls<'a, Message> {
    pub playing: bool,
    pub ended: bool,
    pub position: f64,
    /// `None` for live streams or before the duration is known.
    pub duration: Option<f64>,
    /// Seconds from the start that are downloaded, shown on the seek bar
    /// past the playhead.
    pub buffered: Option<f64>,
    pub volume: f64,
    pub muted: bool,
    /// Label of the active stream ("360p", "1080p60"); pressing it opens
    /// the quality menu.
    pub quality: Option<&'a str>,
    pub on_toggle_playback: Message,
    pub on_seek: Box<dyn Fn(f64) -> Message + 'a>,
    pub on_seek_release: Message,
    pub on_volume: Box<dyn Fn(f64) -> Message + 'a>,
    pub on_toggle_mute: Message,
    pub on_quality: Option<Message>,
    /// Whether subtitles are switched on; pressing CC opens their menu.
    pub captions: bool,
    pub on_captions: Message,
    pub fullscreen: bool,
    pub on_toggle_fullscreen: Message,
    /// Playback speed; pressing its button opens the speed menu.
    pub speed: f64,
    pub on_speed: Message,
    /// Where the pointer is over the seek bar (0 to 1), or `None` when it
    /// leaves: for the preview frame above it.
    pub on_seek_hover: Box<dyn Fn(Option<f32>) -> Message + 'a>,
    /// Stretches marked on the seek bar (SponsorBlock), as start and end
    /// fractions of the duration.
    pub marks: Vec<(f32, f32)>,
}

/// SponsorBlock's own colour for sponsor segments.
const SPONSOR_GREEN: Color = Color::from_rgb8(0x00, 0xd4, 0x00);

/// Height of the strip [`controls`] returns: seek bar plus button row.
pub const HEIGHT: f32 = SEEK_HEIGHT + BAR_HEIGHT;
const SEEK_HEIGHT: f32 = 12.0;
const BAR_HEIGHT: f32 = 27.0;

/// Stacks `overlay` (spinner text, error) and the current subtitle line
/// over the video surface on black.
#[allow(clippy::too_many_arguments)]
pub fn stage<'a, Message: Clone + 'a>(
    surface: Element<'a, Message>,
    overlay: Option<Element<'a, Message>>,
    caption: Option<&'a str>,
    menu: Option<Element<'a, Message>>,
    // The seek-bar preview and how far from the left it goes.
    preview: Option<(Element<'a, Message>, f32)>,
    // A click on the picture; a double click also sends `on_double_click`.
    on_click: Option<Message>,
    on_double_click: Option<Message>,
    // Space at the bottom that is covered (by the control bar, when it
    // overlays the stage in fullscreen); the menu sits above it.
    bottom_inset: f32,
    width: f32,
    height: f32,
) -> Element<'a, Message> {
    let mut picture = iced::widget::mouse_area(
        container(surface)
            .width(width)
            .height(height)
            .style(theme::fill(Color::BLACK)),
    );
    if let Some(on_click) = on_click {
        picture = picture.on_press(on_click);
    }
    if let Some(on_double_click) = on_double_click {
        picture = picture.on_double_click(on_double_click);
    }
    let mut layers = stack![picture];
    if let Some(caption) = caption {
        // Sized with the stage so it reads the same windowed and fullscreen.
        let size = (height / 22.0).clamp(14.0, 44.0);
        let line = container(
            text(caption)
                .size(size)
                .line_height(1.25)
                .color(theme::WHITE)
                .center(),
        )
        .padding(Padding::from([size * 0.15, size * 0.45]))
        .max_width(width * 0.8)
        .style(theme::fill(Color::from_rgba8(8, 8, 8, 0.75)));
        layers = layers.push(
            container(line)
                .center_x(Length::Fill)
                .align_bottom(Length::Fill)
                .padding(Padding::default().bottom(height * 0.05)),
        );
    }
    if let Some(overlay) = overlay {
        layers = layers.push(container(overlay).center(Length::Fill));
    }
    if let Some((preview, left)) = preview {
        layers = layers.push(
            container(preview)
                .align_bottom(Length::Fill)
                .padding(Padding::default().left(left).bottom(bottom_inset + 6.0)),
        );
    }
    if let Some(menu) = menu {
        layers = layers.push(
            container(menu)
                .align_right(Length::Fill)
                .align_bottom(Length::Fill)
                .padding(Padding::default().right(8).bottom(bottom_inset + 4.0)),
        );
    }
    container(layers).width(width).height(height).into()
}

/// Text for the middle of the stage.
pub fn stage_message<'a, Message: 'a>(
    headline: impl text::IntoFragment<'a>,
    detail: Option<&'a str>,
) -> Element<'a, Message> {
    let mut content = column![text(headline).size(16).color(theme::WHITE)]
        .spacing(6)
        .align_x(Center)
        .max_width(520);
    if let Some(detail) = detail {
        content = content.push(text(detail).size(12).color(theme::PLAYER_TEXT).center());
    }
    container(content)
        .padding(12)
        .style(theme::fill(Color::from_rgba8(0, 0, 0, 0.6)))
        .into()
}

/// One line of a player pop-up menu.
pub struct MenuEntry<'a, Message> {
    pub label: std::borrow::Cow<'a, str>,
    pub selected: bool,
    /// `None` shows the line as plain text (a status such as "Loading…").
    pub on_press: Option<Message>,
}

/// A pop-up menu for the stage: what the quality and subtitle buttons open.
pub fn menu<'a, Message: Clone + 'a>(
    title: &'a str,
    entries: Vec<MenuEntry<'a, Message>>,
) -> Element<'a, Message> {
    let mut list = column![container(
        text(title)
            .size(11)
            .font(theme::FONT_BOLD)
            .color(theme::PLAYER_TEXT)
    )
    .padding(Padding::from([6, 12]))];
    for entry in entries {
        let color = if entry.selected {
            theme::WHITE
        } else {
            theme::PLAYER_TEXT
        };
        // A dot marks the active entry, as the period player's menus did.
        let mark = text(if entry.selected { "\u{25cf}" } else { "" })
            .size(8)
            .width(10)
            .color(theme::WHITE);
        let label = text(entry.label.into_owned())
            .size(12)
            .font(if entry.selected {
                theme::FONT_MEDIUM
            } else {
                theme::FONT
            })
            .color(color);
        list = list.push(
            button(row![mark, label].spacing(4).align_y(Center))
                .width(Length::Fill)
                .padding(Padding::from([5, 12]))
                .style(|_: &Theme, status| button::Style {
                    background: match status {
                        button::Status::Hovered | button::Status::Pressed => {
                            Some(Color::from_rgb8(0x3a, 0x3a, 0x3a).into())
                        }
                        _ => None,
                    },
                    ..button::Style::default()
                })
                .on_press_maybe(entry.on_press),
        );
    }
    container(iced::widget::scrollable(list).height(Length::Shrink))
        .width(170)
        .max_height(320)
        .padding(Padding::from([4, 0]))
        .style(|_| container::Style {
            background: Some(Color::from_rgba8(0x1b, 0x1b, 0x1b, 0.94).into()),
            border: iced::Border {
                color: Color::from_rgb8(0x44, 0x44, 0x44),
                width: 1.0,
                radius: 2.0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

pub fn controls<'a, Message: Clone + 'a>(
    c: Controls<'a, Message>,
    width: f32,
) -> Element<'a, Message> {
    let seekable = c.duration.is_some();
    let duration = c.duration.unwrap_or(0.0).max(0.1);

    let position = c.position.min(duration);
    let progress = slider(0.0..=duration, position, c.on_seek)
        .step(0.1)
        .on_release(c.on_seek_release)
        .height(SEEK_HEIGHT)
        .style(move |_: &Theme, status| {
            let mut style = rail_style(theme::accent(), status);
            if let (true, Some(buffered)) = (seekable, c.buffered) {
                style.rail.backgrounds.1 = cached_rail(
                    &style,
                    width,
                    position / duration,
                    (buffered / duration).clamp(0.0, 1.0),
                );
            }
            style
        });
    // Marks lie over the rail; they take no input, so the slider under
    // them still gets every click and drag.
    let progress: Element<'a, Message> = if c.marks.is_empty() || !seekable {
        progress.into()
    } else {
        let mut strip = iced::widget::Row::new();
        let mut at = 0.0;
        for (start, end) in c.marks {
            let (start, end) = (start.clamp(at, 1.0), end.clamp(0.0, 1.0));
            if end <= start {
                continue;
            }
            strip = strip
                .push(space().width(Length::FillPortion(((start - at) * 10_000.0) as u16)))
                .push(
                    container(space())
                        .width(Length::FillPortion((((end - start) * 10_000.0) as u16).max(1)))
                        .height(4)
                        .style(theme::fill(SPONSOR_GREEN)),
                );
            at = end;
        }
        strip = strip.push(space().width(Length::FillPortion(((1.0 - at) * 10_000.0) as u16)));
        iced::widget::stack![
            progress,
            container(strip.width(Length::Fill)).center_y(SEEK_HEIGHT)
        ]
        .into()
    };
    let left = (c.on_seek_hover)(None);
    let on_seek_hover = c.on_seek_hover;
    let progress = iced::widget::mouse_area(progress)
        .on_move(move |point| on_seek_hover(Some((point.x / width).clamp(0.0, 1.0))))
        .on_exit(left);

    let play_icon = match (c.ended, c.playing) {
        (true, _) => Icon::Replay,
        (false, true) => Icon::Pause,
        (false, false) => Icon::Play,
    };
    let volume_icon = if c.muted || c.volume <= 0.0 {
        Icon::Muted
    } else {
        Icon::Volume
    };

    let volume = slider(0.0..=1.0, if c.muted { 0.0 } else { c.volume }, c.on_volume)
        .step(0.02)
        .width(60)
        .height(12)
        .style(|_: &Theme, status| rail_style(theme::PLAYER_TEXT, status));

    let time = if seekable {
        format!(
            "{} / {}",
            format::timestamp(c.position),
            format::timestamp(duration)
        )
    } else {
        format::timestamp(c.position)
    };

    let mut bar = row![
        chrome_button(icons::icon(play_icon, 16.0, theme::PLAYER_TEXT))
            .on_press(c.on_toggle_playback),
        chrome_button(icons::icon(volume_icon, 16.0, theme::PLAYER_TEXT))
            .on_press(c.on_toggle_mute),
        volume,
        text(time).size(11).color(theme::PLAYER_TEXT),
        space().width(Length::Fill),
    ]
    .spacing(8)
    .align_y(Center)
    .padding(Padding::from([0, 8]))
    .height(BAR_HEIGHT);

    // Lit while subtitles are on, like the period player's CC button.
    let captions_color = if c.captions {
        theme::WHITE
    } else {
        theme::PLAYER_TEXT
    };
    bar = bar.push(
        chrome_button(icons::icon(Icon::Captions, 16.0, captions_color)).on_press(c.on_captions),
    );

    // The speed, shown only once it is not the normal one; the button is
    // always there to open the menu.
    let speed_label = if (c.speed - 1.0).abs() < 1e-3 {
        "Speed".to_owned()
    } else {
        format!("{}x", c.speed)
    };
    bar = bar.push(
        chrome_button(
            text(speed_label)
                .size(11)
                .font(theme::FONT_MEDIUM)
                .color(theme::PLAYER_TEXT),
        )
        .on_press(c.on_speed),
    );

    if let Some(quality) = c.quality {
        bar = bar.push(
            chrome_button(
                text(quality)
                    .size(11)
                    .font(theme::FONT_MEDIUM)
                    .color(theme::PLAYER_TEXT),
            )
            .on_press_maybe(c.on_quality),
        );
    }

    let fullscreen_icon = if c.fullscreen {
        Icon::FullscreenExit
    } else {
        Icon::Fullscreen
    };
    bar = bar.push(
        chrome_button(icons::icon(fullscreen_icon, 16.0, theme::PLAYER_TEXT))
            .on_press(c.on_toggle_fullscreen),
    );

    container(column![progress, bar])
        .width(width)
        .style(theme::fill(theme::PLAYER_CHROME))
        .into()
}

fn chrome_button<'a, Message: Clone + 'a>(
    content: impl Into<Element<'a, Message>>,
) -> button::Button<'a, Message> {
    button(content)
        .padding(Padding::from([4, 6]))
        .style(|_: &Theme, status| button::Style {
            background: match status {
                button::Status::Hovered | button::Status::Pressed => {
                    Some(Color::from_rgb8(0x33, 0x33, 0x33).into())
                }
                _ => None,
            },
            text_color: theme::PLAYER_TEXT,
            ..button::Style::default()
        })
}

/// The rail right of the playhead: [`theme::PLAYER_CACHED`] up to
/// `buffered`, the plain rail after it. Positions are fractions of the
/// duration; `width` is the slider's.
///
/// iced fills that part of the rail as one quad starting at the handle's
/// middle, so the edge is placed within that quad.
fn cached_rail(style: &slider::Style, width: f32, position: f64, buffered: f64) -> iced::Background {
    let handle = match style.handle.shape {
        slider::HandleShape::Circle { radius } => radius * 2.0,
        slider::HandleShape::Rectangle { width, .. } => f32::from(width),
    };
    let track = (width - handle).max(1.0);
    let start = track * position as f32 + handle / 2.0;
    let end = track * buffered as f32 + handle / 2.0;
    let length = width - start;
    if length <= 0.0 || end <= start {
        return theme::PLAYER_RAIL.into();
    }
    let edge = ((end - start) / length).clamp(0.0, 1.0);
    // Stops at equal offsets replace each other; a hair apart they still
    // give a sharp edge.
    let after = (edge + 0.0005).min(1.0);
    iced::gradient::Linear::new(iced::Radians(std::f32::consts::FRAC_PI_2))
        .add_stop(0.0, theme::PLAYER_CACHED)
        .add_stop(edge, theme::PLAYER_CACHED)
        .add_stop(after, theme::PLAYER_RAIL)
        .add_stop(1.0, theme::PLAYER_RAIL)
        .into()
}

fn rail_style(filled: Color, status: slider::Status) -> slider::Style {
    let active = !matches!(status, slider::Status::Active);
    slider::Style {
        rail: slider::Rail {
            backgrounds: (filled.into(), theme::PLAYER_RAIL.into()),
            width: if active { 5.0 } else { 3.0 },
            border: iced::Border::default(),
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle {
                radius: if active { 6.0 } else { 0.0 },
            },
            background: theme::WHITE.into(),
            border_width: 0.0,
            border_color: Color::TRANSPARENT,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stops(background: iced::Background) -> Vec<(f32, Color)> {
        match background {
            iced::Background::Gradient(iced::Gradient::Linear(linear)) => {
                linear.stops.iter().flatten().map(|s| (s.offset, s.color)).collect()
            }
            _ => Vec::new(),
        }
    }

    #[test]
    fn cached_edge_sits_where_the_download_ends() {
        // No handle (not hovered): the right quad runs from 25% to the end;
        // cached up to 50% is a third of it.
        let style = rail_style(theme::accent(), slider::Status::Active);
        let stops = stops(cached_rail(&style, 400.0, 0.25, 0.5));
        assert_eq!(stops.len(), 4);
        assert!((stops[1].0 - 1.0 / 3.0).abs() < 1e-3, "{stops:?}");
        assert_eq!(stops[0].1, theme::PLAYER_CACHED);
        assert_eq!(stops[3].1, theme::PLAYER_RAIL);
    }

    #[test]
    fn nothing_cached_ahead_is_the_plain_rail() {
        let style = rail_style(theme::accent(), slider::Status::Hovered);
        assert_eq!(cached_rail(&style, 400.0, 0.5, 0.4), theme::PLAYER_RAIL.into());
    }
}
