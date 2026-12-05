//! `.yt-lockup`: a video thumbnail with its title and metadata, in the three
//! arrangements Hitchhiker used.

use iced::widget::{button, column, container, image, rich_text, row, space, span, stack, text};
use iced::{ContentFit, Element, Font, Length, Padding};

use crate::{fit, theme};

/// What a lockup shows. Borrowed, so the caller keeps owning its data.
#[derive(Debug, Clone, Copy)]
pub struct Video<'a> {
    pub title: &'a str,
    pub channel: &'a str,
    pub views: Option<&'a str>,
    pub published: Option<&'a str>,
    pub duration: Option<&'a str>,
    pub description: Option<&'a str>,
    /// `None` while the thumbnail is still downloading.
    pub thumbnail: Option<&'a image::Handle>,
    /// How much of it has been watched, 0 to 1; `None` if never played.
    pub progress: Option<f32>,
}

const LINE_HEIGHT: f32 = 1.3;
/// Two 13px lines of grid title, rounded up.
const GRID_TITLE_HEIGHT: f32 = 34.0;
/// One 11px line of byline or metadata, rounded up.
const META_HEIGHT: f32 = 15.0;

/// Height of a grid lockup `width` wide. Every grid lockup is exactly this
/// tall, whatever its text, so long grids can be laid out without building
/// the rows that are off screen.
pub fn grid_height(width: f32) -> f32 {
    grid_thumb_height(width) + 4.0 + GRID_TITLE_HEIGHT + 1.0 + 2.0 * META_HEIGHT
}

fn grid_thumb_height(width: f32) -> f32 {
    (width * 9.0 / 16.0).round()
}

/// `.yt-lockup-grid`: thumbnail on top, `width` wide (at least the 196px
/// of `theme::grid_thumb()`; grids stretch it to fill their row). Used on the
/// home page.
pub fn grid<'a, Message: Clone + 'static>(
    video: Video<'a>,
    on_press: Message,
    width: f32,
) -> Element<'a, Message> {
    let height = grid_thumb_height(width);

    let content = column![
        thumbnail(video.thumbnail, video.duration, video.progress, width, height),
        space().height(4),
        // `.yt-lockup-grid .yt-lockup-title { font-size: 13px }`, two lines.
        container(title(video.title, 13.0, theme::FONT_MEDIUM, width, 2, on_press.clone()))
            .height(GRID_TITLE_HEIGHT),
        space().height(1),
        container(byline(video.channel, width)).height(META_HEIGHT),
        container(meta_line(video.views, video.published, width)).height(META_HEIGHT),
    ]
    .width(width)
    .height(grid_height(width));

    clickable(content, theme::title(), on_press)
}

/// `.yt-lockup-tile`: thumbnail left, text right, `row_width` wide in all.
/// Used for search results.
pub fn tile<'a, Message: Clone + 'static>(
    video: Video<'a>,
    on_press: Message,
    row_width: f32,
) -> Element<'a, Message> {
    let (width, height) = theme::TILE_THUMB;
    // `.yt-lockup-tile .yt-lockup-title { max-width: 499px }`
    let text_width = (row_width - width - 10.0).min(499.0);

    let mut details = column![
        // Feed and result titles: 15px bold link.
        title(video.title, 15.0, theme::FONT_BOLD, text_width, 2, on_press.clone()),
        space().height(3),
        byline(video.channel, text_width),
        meta_line(video.published, video.views, text_width),
    ]
    .width(Length::Fill)
    // `.yt-lockup-tile .yt-lockup-title { max-width: 499px }`
    .max_width(499);

    if let Some(description) = video.description {
        let description = fit::ellipsize(
            description,
            theme::FONT,
            12.0,
            LINE_HEIGHT,
            text_width,
            2,
        );
        details = details.push(space().height(4)).push(
            text(description)
                .size(12)
                .line_height(LINE_HEIGHT)
                .color(theme::text_muted()),
        );
    }

    let content = row![
        thumbnail(video.thumbnail, video.duration, video.progress, width, height),
        details
    ]
    .spacing(10);

    clickable(content, theme::title(), on_press)
}

/// `.related-list-item`: 120x68 thumbnail left, dark bold title. Watch sidebar.
pub fn related<'a, Message: Clone + 'static>(
    video: Video<'a>,
    on_press: Message,
) -> Element<'a, Message> {
    let (width, height) = theme::RELATED_THUMB;
    let text_width = theme::SIDEBAR_WIDTH - 2.0 * theme::CARD_PADDING - width - 8.0;

    let details = column![
        title(video.title, 13.0, theme::FONT_BOLD, text_width, 2, on_press.clone()),
        space().height(2),
        byline(video.channel, text_width),
        // `.video-list-item .stat { font-size: .9166em }`
        text(video.views.unwrap_or_default())
            .size(11)
            .line_height(1.4)
            .color(theme::text_stat()),
    ]
    .width(Length::Fill);

    let content = row![
        thumbnail(video.thumbnail, video.duration, video.progress, width, height),
        details
    ]
    .spacing(8);

    clickable(content, theme::text_strong(), on_press)
}

/// Height of a [`playlist_row`]: its thumbnail's.
pub const PLAYLIST_ROW_HEIGHT: f32 = theme::RELATED_THUMB.1;

/// `.pl-video`: one entry of a playlist page, numbered, with a small
/// thumbnail. Always [`PLAYLIST_ROW_HEIGHT`] tall.
pub fn playlist_row<'a, Message: Clone + 'static>(
    index: usize,
    video: Video<'a>,
    on_press: Message,
    row_width: f32,
) -> Element<'a, Message> {
    const INDEX_WIDTH: f32 = 34.0;
    let (width, height) = theme::RELATED_THUMB;
    let text_width = (row_width - INDEX_WIDTH - width - 12.0).max(40.0);
    let content = row![
        container(
            text(index.to_string())
                .size(11)
                .color(theme::text_muted())
        )
        .center_x(INDEX_WIDTH)
        .center_y(height),
        thumbnail(video.thumbnail, video.duration, video.progress, width, height),
        column![
            title(video.title, 13.0, theme::FONT_BOLD, text_width, 2, on_press.clone()),
            space().height(2),
            byline(video.channel, text_width),
        ]
        .width(text_width),
    ]
    .spacing(6)
    .height(height);
    clickable(content, theme::text_strong(), on_press)
}

/// `.yt-thumb` with the `.video-time` badge in its bottom-right corner and,
/// for a video watched before, the red resume bar along its bottom edge.
pub fn thumbnail<'a, Message: 'a>(
    handle: Option<&image::Handle>,
    duration: Option<&'a str>,
    progress: Option<f32>,
    width: f32,
    height: f32,
) -> Element<'a, Message> {
    let picture: Element<'a, Message> = match handle {
        Some(handle) => image(handle.clone())
            .width(width)
            .height(height)
            .content_fit(ContentFit::Cover)
            .border_radius(if theme::is_modern() { theme::radius() } else { 0.0 })
            .into(),
        None => container(space())
            .width(width)
            .height(height)
            .style(|_: &iced::Theme| container::Style {
                background: Some(theme::thumb_placeholder().into()),
                border: iced::border::rounded(if theme::is_modern() { theme::radius() } else { 0.0 }),
                ..container::Style::default()
            })
            .into(),
    };

    let picture: Element<'a, Message> = match progress {
        // `.resume-playback-background { height: 4px; background: #ccc;
        //   opacity: .6 }` under `.resume-playback-progress-bar
        //   { background: #e62117 }`
        Some(progress) => stack![
            picture,
            container(row![
                container(space())
                    .width((width * progress).max(2.0))
                    .height(4)
                    .style(theme::fill(theme::SUBSCRIBE_RED)),
                container(space())
                    .width(Length::Fill)
                    .height(4)
                    .style(theme::fill(iced::Color::from_rgba8(0xcc, 0xcc, 0xcc, 0.6))),
            ])
            .width(width)
            .height(height)
            .align_bottom(height)
        ]
        .into(),
        None => picture,
    };

    let Some(duration) = duration else {
        return picture;
    };

    // `.video-time { right: 2px; bottom: 2px; padding: 0 4px; height: 14px;
    //   font-size: 11px; font-weight: 500; background: #000; opacity: .75 }`
    let badge = container(
        text(duration)
            .size(11)
            .font(theme::FONT_MEDIUM)
            .color(theme::WHITE),
    )
    .padding(Padding::from([0, 4]))
    .style(|_: &iced::Theme| container::Style {
        background: Some(iced::Color::from_rgba8(0, 0, 0, 0.75).into()),
        border: iced::border::rounded(if theme::is_modern() { 4.0 } else { 0.0 }),
        ..container::Style::default()
    });

    stack![
        picture,
        container(badge)
            .width(width)
            .height(height)
            .align_right(width)
            .align_bottom(height)
            .padding(Padding {
                top: 2.0,
                right: 2.0,
                left: 2.0,
                // Above the resume bar, as on the site.
                bottom: if progress.is_some() { 6.0 } else { 2.0 },
            })
    ]
    .into()
}

/// The title: a link, at most `lines` lines of `width`, ended with "…"
/// where it is cut, and underlined while the pointer is on it (`a:hover`).
/// It sets no colour, so it takes the lockup's colour from the enclosing
/// button.
fn title<'a, Message: Clone + 'static>(
    value: &'a str,
    size: f32,
    font: Font,
    width: f32,
    lines: usize,
    on_press: Message,
) -> Element<'a, Message> {
    let shown = fit::ellipsize(value, font, size, LINE_HEIGHT, width, lines);
    rich_text([span(shown).link(on_press)])
        .on_link_click(std::convert::identity)
        .size(size)
        .font(font)
        .line_height(LINE_HEIGHT)
        .width(width)
        .into()
}

/// `.yt-lockup-byline`: "by Channel" in the muted lockup colour.
fn byline<'a, Message: 'a>(channel: &'a str, width: f32) -> Element<'a, Message> {
    if channel.is_empty() {
        return space().into();
    }
    single_line(format!("by {channel}"), width)
}

/// `.yt-lockup-meta-info`: items separated by a bullet.
fn meta_line<'a, Message: 'a>(
    first: Option<&'a str>,
    second: Option<&'a str>,
    width: f32,
) -> Element<'a, Message> {
    let line = match (first, second) {
        (Some(a), Some(b)) => format!("{a} \u{2022} {b}"),
        (Some(a), None) | (None, Some(a)) => a.to_owned(),
        (None, None) => return space().into(),
    };
    single_line(line, width)
}

/// One muted 11px line, ended with "…" where it would run past `width`:
/// `white-space: nowrap; text-overflow: ellipsis`.
fn single_line<'a, Message: 'a>(line: String, width: f32) -> Element<'a, Message> {
    let shown = fit::ellipsize(&line, theme::FONT, 11.0, LINE_HEIGHT, width, 1).into_owned();
    container(
        text(shown)
            .size(11)
            .line_height(LINE_HEIGHT)
            .color(theme::text_muted())
            .wrapping(text::Wrapping::None),
    )
    .width(Length::Fill)
    .clip(true)
    .into()
}

fn clickable<'a, Message: Clone + 'a>(
    content: impl Into<Element<'a, Message>>,
    title_color: iced::Color,
    on_press: Message,
) -> Element<'a, Message> {
    button(content)
        .padding(0)
        .style(theme::button_bare(title_color))
        .on_press(on_press)
        .into()
}
