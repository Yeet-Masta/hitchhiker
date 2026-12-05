//! Hitchhiker-era YouTube look for iced.
//!
//! Pure presentation: every widget here is a function from borrowed data and
//! messages to an `Element`. The crate knows nothing about the network or the
//! video player, so it can be previewed and tested with made-up data.

pub mod controls;
pub mod fit;
pub mod format;
pub mod guide;
pub mod icons;
pub mod lockup;
pub mod masthead;
pub mod theme;
pub mod watch;

use iced::widget::{column, container, text};
use iced::{Element, Length, Padding};

/// `.yt-card.yt-card-has-padding`: a white block with its content inset.
pub fn card<'a, Message: 'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .width(Length::Fill)
        .padding(theme::CARD_PADDING)
        .style(theme::card)
        .into()
}

/// A white block whose content sets its own insets, edge-to-edge rules and
/// tab strips included: the watch page's sections.
pub fn panel<'a, Message: 'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .width(Length::Fill)
        .style(theme::card)
        .into()
}

/// A 1px horizontal rule in the separator colour.
pub fn hairline<'a, Message: 'a>() -> Element<'a, Message> {
    container(iced::widget::space())
        .width(Length::Fill)
        .height(1)
        .style(theme::fill(theme::separator()))
        .into()
}

/// `.branded-page-module-title`: the heading of a shelf or result list.
pub fn section_title<'a, Message: 'a>(title: impl text::IntoFragment<'a>) -> Element<'a, Message> {
    text(title)
        .size(15)
        .font(theme::FONT_MEDIUM)
        .color(theme::text_strong())
        .into()
}

/// A centred notice inside a card: loading text, an error, an empty state.
pub fn notice<'a, Message: 'a>(
    headline: impl text::IntoFragment<'a>,
    detail: Option<String>,
) -> Element<'a, Message> {
    let mut content = column![text(headline).size(15).color(theme::text_strong())].spacing(6);
    if let Some(detail) = detail {
        content = content.push(text(detail).size(12).color(theme::text_muted()));
    }
    card(container(content).padding(Padding::from([30, 0])))
}
