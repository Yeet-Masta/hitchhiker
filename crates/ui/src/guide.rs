//! `#guide`: the left navigation column.
//!
//! Plain text rows, 175px wide. The selected row is a red bar across the
//! whole column with bold white text.

use iced::widget::{button, column, container, row, space, text};
use iced::{Center, Element, Length, Padding, Theme};

use crate::icons::{self, Icon};
use crate::theme;

pub struct GuideItem<'a, Message> {
    /// Only utility rows ("Browse channels") carried an icon.
    pub icon: Option<Icon>,
    pub label: &'a str,
    pub selected: bool,
    /// `None` renders the item greyed out (feature not available).
    pub on_press: Option<Message>,
}

pub struct GuideSection<'a, Message> {
    /// Section heading, e.g. "SUBSCRIPTIONS". The first section has none.
    pub title: Option<&'a str>,
    pub items: Vec<GuideItem<'a, Message>>,
}

const ITEM_HEIGHT: f32 = 24.0;
/// Left inset of row text inside the column.
const INSET: f32 = 13.0;

/// The docked guide.
///
/// `on_collapse` adds the "GUIDE" toggle row on top; pass it on pages where
/// the guide can be hidden (the watch page).
pub fn guide<'a, Message: Clone + 'a>(
    sections: Vec<GuideSection<'a, Message>>,
    footer: Option<Element<'a, Message>>,
    on_collapse: Option<Message>,
) -> Element<'a, Message> {
    if theme::is_modern() {
        return modern(sections, footer);
    }
    let mut content = column![].width(Length::Fill);

    if let Some(on_collapse) = on_collapse {
        content = content.push(toggle(on_collapse)).push(space().height(8));
    }

    for (index, section) in sections.into_iter().enumerate() {
        if index > 0 {
            content = content.push(separator());
        }
        if let Some(title) = section.title {
            content = content.push(
                container(
                    text(title.to_uppercase())
                        .size(11)
                        .font(theme::FONT_MEDIUM)
                        .color(theme::text_muted()),
                )
                .padding(Padding {
                    top: 2.0,
                    bottom: 6.0,
                    left: INSET - 8.0,
                    right: 0.0,
                }),
            );
        }
        for item in section.items {
            content = content.push(guide_item(item));
        }
    }

    if let Some(footer) = footer {
        content = content.push(separator()).push(footer);
    }

    container(content)
        .width(theme::guide_width())
        .padding(Padding::from([14, 0]))
        .into()
}

/// The guide when hidden: just the toggle, keeping the column's width so the
/// player stays where it is.
pub fn collapsed<'a, Message: Clone + 'a>(on_expand: Message) -> Element<'a, Message> {
    container(toggle(on_expand))
        .width(theme::guide_width())
        .padding(Padding::from([14, 0]))
        .into()
}

/// The three-bar icon with its "GUIDE" label.
fn toggle<'a, Message: Clone + 'a>(on_press: Message) -> Element<'a, Message> {
    button(
        row![
            icons::icon(Icon::Menu, 22.0, theme::input_border()),
            text("GUIDE")
                .size(11)
                .font(theme::FONT_BOLD)
                .color(theme::text_muted())
        ]
        .spacing(8)
        .align_y(Center),
    )
    .padding(Padding::from([4, 4]))
    .style(theme::button_bare(theme::text_muted()))
    .on_press(on_press)
    .into()
}

fn guide_item<'a, Message: Clone + 'a>(item: GuideItem<'a, Message>) -> Element<'a, Message> {
    let GuideItem {
        icon,
        label,
        selected,
        on_press,
    } = item;
    let enabled = on_press.is_some();

    let label = text(label).size(12).font(if selected {
        theme::FONT_BOLD
    } else {
        theme::FONT
    });

    let content: Element<'a, Message> = match icon {
        Some(icon) => {
            // An icon's tint cannot follow its button's hover state, so it
            // only inverts for the selected row.
            let tint = if selected {
                theme::WHITE
            } else {
                theme::input_border()
            };
            row![icons::icon(icon, 16.0, tint), label]
                .spacing(8)
                .align_y(Center)
                .into()
        }
        None => label.into(),
    };

    button(container(content).center_y(Length::Fill))
        .width(Length::Fill)
        .height(ITEM_HEIGHT)
        .padding(Padding {
            top: 0.0,
            bottom: 0.0,
            left: INSET,
            right: 6.0,
        })
        .style(move |_: &Theme, status| {
            let (background, text_color) = match (selected, status) {
                (true, _) => (Some(theme::accent().into()), theme::WHITE),
                (false, button::Status::Disabled) => (None, theme::input_border()),
                (false, button::Status::Hovered | button::Status::Pressed) => {
                    (Some(theme::guide_hover()), theme::WHITE)
                }
                (false, button::Status::Active) => (None, theme::text_strong()),
            };
            button::Style {
                background,
                text_color,
                ..button::Style::default()
            }
        })
        .on_press_maybe(if enabled { on_press } else { None })
        .into()
}

fn separator<'a, Message: 'a>() -> Element<'a, Message> {
    container(crate::hairline())
        .padding(Padding {
            top: 10.0,
            bottom: 10.0,
            left: INSET,
            right: 18.0,
        })
        .into()
}

/// The modern skin's side bar: a full-height column on the bar colour,
/// rows of icon and label (icons alone when collapsed).
fn modern<'a, Message: Clone + 'a>(
    sections: Vec<GuideSection<'a, Message>>,
    footer: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    let collapsed = theme::nav_collapsed();
    let mut content = column![].width(Length::Fill).spacing(2);
    for (index, section) in sections.into_iter().enumerate() {
        if index > 0 {
            content = content.push(
                container(crate::hairline())
                    .padding(Padding::from([8, if collapsed { 12 } else { 16 }])),
            );
        }
        if let Some(title) = section.title.filter(|_| !collapsed) {
            content = content.push(
                container(
                    text(title)
                        .size(13)
                        .font(theme::FONT_MEDIUM)
                        .color(theme::text_muted()),
                )
                .padding(Padding::from([4, 24])),
            );
        }
        for item in section.items {
            content = content.push(modern_item(item, collapsed));
        }
    }
    if let Some(footer) = footer.filter(|_| !collapsed) {
        content = content
            .push(container(crate::hairline()).padding(Padding::from([8, 16])))
            .push(footer);
    }
    container(iced::widget::scrollable(content.padding(Padding::from([8, 0]))))
        .width(theme::guide_width())
        .height(Length::Fill)
        .style(theme::fill(theme::chrome()))
        .into()
}

fn modern_item<'a, Message: Clone + 'a>(
    item: GuideItem<'a, Message>,
    collapsed: bool,
) -> Element<'a, Message> {
    let GuideItem {
        icon,
        label,
        selected,
        on_press,
    } = item;
    let tint = if selected {
        theme::accent()
    } else {
        theme::text_color()
    };
    let glyph = icons::icon(icon.unwrap_or(Icon::Play), 20.0, tint);
    let content: Element<'a, Message> = if collapsed {
        column![
            glyph,
            text(label)
                .size(10)
                .color(theme::text_color())
                .wrapping(text::Wrapping::None)
        ]
        .spacing(3)
        .align_x(Center)
        .width(Length::Fill)
        .into()
    } else {
        row![
            glyph,
            text(label)
                .size(14)
                .font(if selected {
                    theme::FONT_MEDIUM
                } else {
                    theme::FONT
                })
                .color(theme::text_color())
        ]
        .spacing(20)
        .align_y(Center)
        .into()
    };
    let row = button(container(content).center_y(Length::Fill))
        .width(Length::Fill)
        .height(if collapsed { 56.0 } else { 40.0 })
        .padding(Padding {
            top: 0.0,
            bottom: 0.0,
            left: if collapsed { 4.0 } else { 16.0 },
            right: if collapsed { 4.0 } else { 12.0 },
        })
        .style(move |_: &Theme, status| button::Style {
            background: match (selected, status) {
                (true, _) => Some(theme::nav_selected().into()),
                (false, button::Status::Hovered | button::Status::Pressed) => {
                    Some(theme::nav_hover().into())
                }
                _ => None,
            },
            border: iced::border::rounded(8),
            ..button::Style::default()
        })
        .on_press_maybe(on_press);
    container(row).padding(Padding::from([0, 8])).into()
}
