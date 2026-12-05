//! `#yt-masthead`: logo, search box, Upload, account area.
//!
//! Grey bar across the top. The logo sits over the guide column and the
//! search box starts exactly where page content does.

use iced::border::{self, Border};
use iced::widget::{button, column, container, image, row, space, text, text_input};
use iced::{Center, Element, Length, Padding, Theme};

use crate::icons::{self, Icon};
use crate::theme;

/// Id of the search field, for `iced::widget::operation::focus`.
pub const SEARCH_INPUT_ID: &str = "masthead-search";

/// Input plus its 65px button, as wide as the period layout had it.
const SEARCH_WIDTH: f32 = 528.0;
/// `#masthead-search-terms { height }`
const SEARCH_HEIGHT: f32 = 29.0;
/// The modern skin's bar: height, search box and its round buttons.
const MODERN_HEIGHT: f32 = 56.0;
const MODERN_SEARCH_WIDTH: f32 = 560.0;
const MODERN_SEARCH_HEIGHT: f32 = 36.0;
const MODERN_BUTTON: f32 = 36.0;
const MODERN_SPACING: f32 = 8.0;

/// The search text field's width (the rest of the box is its button).
pub fn search_input_width() -> f32 {
    if theme::is_modern() {
        MODERN_SEARCH_WIDTH - 52.0
    } else {
        SEARCH_WIDTH - 65.0
    }
}
/// Where the search box starts from the window's left edge, and where its
/// bottom edge is: for the suggestions dropdown under it.
pub fn search_left() -> f32 {
    if theme::is_modern() {
        theme::guide_width() + 2.0 * (MODERN_BUTTON + MODERN_SPACING) + MODERN_SPACING
    } else {
        theme::page_margin() + theme::guide_width() + 10.0
    }
}
pub fn search_bottom() -> f32 {
    if theme::is_modern() {
        (MODERN_HEIGHT + MODERN_SEARCH_HEIGHT) / 2.0
    } else {
        10.0 + SEARCH_HEIGHT
    }
}

pub struct Masthead<'a, Message> {
    pub app_name: &'a str,
    pub query: &'a str,
    pub on_query_change: Box<dyn Fn(String) -> Message + 'a>,
    pub on_search: Message,
    pub on_home: Message,
    /// Whether the dark scheme is active; decides the toggle's icon.
    pub dark: bool,
    pub on_toggle_theme: Message,
    /// Decides whether the account button reads "Sign in" or "Sign out".
    pub signed_in: bool,
    pub on_account: Message,
    /// The signed-in account's name and picture, beside the button.
    pub account_name: Option<&'a str>,
    pub account_avatar: Option<&'a image::Handle>,
    /// The modern skin's history arrows and side bar toggle; `None` greys
    /// an arrow out.
    pub on_back: Option<Message>,
    pub on_forward: Option<Message>,
    pub on_menu: Message,
}

pub fn masthead<'a, Message: Clone + 'a>(m: Masthead<'a, Message>) -> Element<'a, Message> {
    if theme::is_modern() {
        return modern(m);
    }
    let logo = button(
        row![
            icons::logo_mark(22.0),
            text(m.app_name)
                .size(19)
                .font(theme::FONT_BOLD)
                .color(theme::text_color())
        ]
        .spacing(5)
        .align_y(Center),
    )
    .padding(0)
    .style(theme::button_bare(theme::text_color()))
    .on_press(m.on_home);

    let input = text_input("", m.query)
        .id(SEARCH_INPUT_ID)
        .on_input(m.on_query_change)
        .on_submit(m.on_search.clone())
        .size(16)
        .font(theme::FONT)
        .padding(Padding::from([4, 6]))
        .style(theme::search_input);

    // `.search-btn-component`: a default button fused to the input's right edge.
    let search_button = button(
        container(icons::icon(Icon::Search, 15.0, theme::text_strong())).center(Length::Fill),
    )
    .width(65)
    .height(SEARCH_HEIGHT)
    .padding(0)
    .style(|theme: &Theme, status| button::Style {
        border: Border {
            radius: border::right(2),
            ..theme::button_default(theme, status).border
        },
        ..theme::button_default(theme, status)
    })
    .on_press(m.on_search);

    let search = row![
        container(input).height(SEARCH_HEIGHT).width(Length::Fill),
        search_button
    ]
    .align_y(Center)
    .width(SEARCH_WIDTH);

    // TODO(uploads): the Upload button is a label only.
    let upload = row![
        button(text("Upload").size(11).font(theme::FONT_BOLD))
            .height(SEARCH_HEIGHT)
            .padding(Padding::from([7, 10]))
            .style(|theme: &Theme, status| button::Style {
                border: Border {
                    radius: border::left(2),
                    ..theme::button_default(theme, status).border
                },
                ..theme::button_default(theme, status)
            }),
        button(text("\u{25be}").size(11))
            .height(SEARCH_HEIGHT)
            .padding(Padding::from([7, 7]))
            .style(|theme: &Theme, status| button::Style {
                border: Border {
                    radius: border::right(2),
                    ..theme::button_default(theme, status).border
                },
                ..theme::button_default(theme, status)
            }),
    ];
    let sign_in = if m.signed_in {
        button(text("Sign out").size(11).font(theme::FONT_BOLD))
            .height(SEARCH_HEIGHT)
            .padding(Padding::from([7, 10]))
            .style(theme::button_default)
    } else {
        button(text("Sign in").size(11).font(theme::FONT_BOLD))
            .padding(Padding::from([7, 10]))
            .style(theme::button_primary)
    }
    .on_press(m.on_account);

    // Not part of the period layout: Hitchhiker had no dark scheme.
    let theme_toggle = button(
        container(icons::icon(
            if m.dark { Icon::Sun } else { Icon::Moon },
            15.0,
            theme::text_strong(),
        ))
        .center(Length::Fill),
    )
    .width(SEARCH_HEIGHT)
    .height(SEARCH_HEIGHT)
    .padding(0)
    .style(theme::button_default)
    .on_press(m.on_toggle_theme);

    let bar = row![
        // Logo over the guide column, so the search box starts at 220px.
        container(logo).width(theme::guide_width() - 3.0),
        search,
        space().width(16),
        upload,
        space().width(Length::Fill),
        theme_toggle,
        account_badge(m.account_name, m.account_avatar, 11.0, 24.0),
        sign_in,
    ]
    .spacing(10)
    .align_y(Center)
    .padding(Padding {
        top: 10.0,
        bottom: 10.0,
        left: theme::page_margin() + 3.0,
        right: 30.0,
    });

    column![
        container(bar)
            .width(Length::Fill)
            .style(theme::fill(theme::surface())),
        container(space())
            .width(Length::Fill)
            .height(1)
            .style(theme::fill(theme::masthead_border())),
    ]
    .into()
}

/// The account's picture and name; nothing when signed out.
fn account_badge<'a, Message: 'a>(
    name: Option<&'a str>,
    avatar: Option<&'a image::Handle>,
    size: f32,
    picture: f32,
) -> Element<'a, Message> {
    let mut badge = row![].spacing(8).align_y(Center);
    if let Some(name) = name {
        badge = badge.push(text(name).size(size).color(theme::text_strong()));
    }
    if let Some(avatar) = avatar {
        badge = badge.push(
            image(avatar.clone())
                .width(picture)
                .height(picture)
                .border_radius(picture / 2.0),
        );
    }
    badge.into()
}

/// A round, flat icon button of the modern bar.
fn round<'a, Message: Clone + 'a>(icon: Icon, on_press: Option<Message>) -> Element<'a, Message> {
    let tint = if on_press.is_some() {
        theme::text_color()
    } else {
        theme::input_border()
    };
    button(container(icons::icon(icon, 20.0, tint)).center(Length::Fill))
        .width(MODERN_BUTTON)
        .height(MODERN_BUTTON)
        .padding(0)
        .style(|_: &Theme, status| button::Style {
            background: matches!(status, button::Status::Hovered | button::Status::Pressed)
                .then(|| theme::nav_hover().into()),
            border: border::rounded(MODERN_BUTTON / 2.0),
            ..button::Style::default()
        })
        .on_press_maybe(on_press)
        .into()
}

/// The modern skin's top bar: menu and logo over the side bar, history
/// arrows, a rounded search box, then the theme toggle and account button.
fn modern<'a, Message: Clone + 'a>(m: Masthead<'a, Message>) -> Element<'a, Message> {
    let logo = button(
        row![
            icons::logo_mark(20.0),
            text(m.app_name)
                .size(18)
                .font(theme::FONT_BOLD)
                .color(theme::text_strong())
        ]
        .spacing(8)
        .align_y(Center),
    )
    .padding(0)
    .style(theme::button_bare(theme::text_strong()))
    .on_press(m.on_home);

    let input = text_input("Search", m.query)
        .id(SEARCH_INPUT_ID)
        .on_input(m.on_query_change)
        .on_submit(m.on_search.clone())
        .size(15)
        .font(theme::FONT)
        .padding(Padding::from([8, 16]))
        .style(theme::search_input);
    let search_button = button(
        container(icons::icon(Icon::Search, 18.0, theme::text_color())).center(Length::Fill),
    )
    .width(52)
    .height(MODERN_SEARCH_HEIGHT)
    .padding(0)
    .style(|theme: &Theme, status| button::Style {
        border: Border {
            radius: border::right(MODERN_SEARCH_HEIGHT / 2.0),
            ..theme::button_default(theme, status).border
        },
        ..theme::button_default(theme, status)
    })
    .on_press(m.on_search);
    let search = row![
        container(input)
            .height(MODERN_SEARCH_HEIGHT)
            .width(Length::Fill)
            .center_y(MODERN_SEARCH_HEIGHT),
        search_button
    ]
    .align_y(Center)
    .width(MODERN_SEARCH_WIDTH);

    let account = if m.signed_in {
        button(text("Sign out").size(13).font(theme::FONT_MEDIUM))
            .padding(Padding::from([8, 16]))
            .style(theme::button_default)
    } else {
        button(text("Sign in").size(13).font(theme::FONT_MEDIUM))
            .padding(Padding::from([8, 16]))
            .style(theme::button_primary)
    }
    .on_press(m.on_account);

    let bar = row![
        container(
            row![round(Icon::Menu, Some(m.on_menu)), logo]
                .spacing(12)
                .align_y(Center)
        )
        .padding(Padding {
            left: 12.0,
            ..Padding::ZERO
        })
        .width(theme::guide_width()),
        round(Icon::ArrowBack, m.on_back),
        round(Icon::ArrowForward, m.on_forward),
        search,
        space().width(Length::Fill),
        round(if m.dark { Icon::Sun } else { Icon::Moon }, Some(m.on_toggle_theme)),
        account_badge(m.account_name, m.account_avatar, 13.0, 32.0),
        account,
    ]
    .spacing(MODERN_SPACING)
    .align_y(Center)
    .height(MODERN_HEIGHT)
    .padding(Padding {
        right: 16.0,
        ..Padding::ZERO
    });

    column![
        container(bar)
            .width(Length::Fill)
            .style(theme::fill(theme::chrome())),
        container(space())
            .width(Length::Fill)
            .height(1)
            .style(theme::fill(theme::masthead_border())),
    ]
    .into()
}
