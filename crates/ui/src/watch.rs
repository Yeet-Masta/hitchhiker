//! Watch page pieces below the player: headline, channel row, the tabbed
//! action bar, description, and the "Up Next" heading.

use iced::border::{self, Border};
use iced::widget::{button, column, container, image, row, scrollable, space, text};
use iced::{Bottom, Center, ContentFit, Element, Length, Padding, Theme};

use crate::icons::{self, Icon};
use crate::theme;

/// Inset of everything under the player (the title starts 20px in).
const INSET: f32 = 20.0;

pub struct Header<'a, Message> {
    pub title: &'a str,
    pub channel: &'a str,
    pub avatar: Option<&'a image::Handle>,
    /// e.g. "1.26M subscribers"
    pub subscribers: Option<&'a str>,
    /// The bare number, e.g. "23,530,717".
    pub views: Option<String>,
    /// e.g. "19M"
    pub likes: Option<&'a str>,
    /// Return YouTube Dislike's estimate, and the share of likes (0 to 1)
    /// that fills the sparkbar green.
    pub dislikes: Option<String>,
    pub like_ratio: Option<f32>,
    /// Opens the channel; `None` leaves the name as plain text.
    pub on_channel: Option<Message>,
    /// Whether this session subscribed to the channel.
    pub subscribed: bool,
    pub on_subscribe: Message,
    /// Shown under the channel row after Subscribe was pressed.
    pub subscribe_notice: Option<&'a str>,
    /// The account's rating: `Some(true)` liked, `Some(false)` disliked.
    pub liked: Option<bool>,
    pub on_like: Message,
    pub on_dislike: Message,
}

/// Title, channel row with Subscribe, view count, and the action tabs.
pub fn header<'a, Message: Clone + 'a>(h: Header<'a, Message>) -> Element<'a, Message> {
    let title = text(h.title)
        .size(24)
        .font(theme::FONT)
        .line_height(1.2)
        .color(theme::text_color());

    let avatar: Element<'a, Message> = match h.avatar {
        Some(handle) => image(handle.clone())
            .width(48)
            .height(48)
            .content_fit(ContentFit::Cover)
            .into(),
        None => container(icons::icon(Icon::User, 36.0, theme::WHITE))
            .center(48)
            .style(theme::fill(theme::input_border()))
            .into(),
    };

    let channel = column![
        button(text(h.channel).size(13).font(theme::FONT_BOLD))
            .padding(0)
            .style(|_: &Theme, status| button::Style {
                background: None,
                text_color: match status {
                    button::Status::Hovered | button::Status::Pressed => theme::link(),
                    _ => theme::text_strong(),
                },
                ..button::Style::default()
            })
            .on_press_maybe(h.on_channel),
        subscribe_button(h.subscribers, h.subscribed, h.on_subscribe),
    ]
    .spacing(7);

    let mut user_row = row![avatar, channel, space().width(Length::Fill)]
        .spacing(10)
        .align_y(Center);

    if let Some(views) = h.views {
        // The count sat over the like/dislike "sparkbar", the like count
        // under it. YouTube no longer publishes dislikes, so the bar is
        // one colour: green when there is a like count to show.
        const GREEN: iced::Color = iced::Color::from_rgb8(0x59, 0x9b, 0x22);
        const RED: iced::Color = iced::Color::from_rgb8(0xcc, 0x00, 0x00);
        let bar: Element<'a, Message> = match h.like_ratio {
            // With dislikes known, the period's two-colour sparkbar.
            Some(ratio) => {
                let green = (160.0 * ratio.clamp(0.0, 1.0)).round();
                row![
                    container(space()).width(green).height(2).style(theme::fill(GREEN)),
                    container(space())
                        .width(160.0 - green)
                        .height(2)
                        .style(theme::fill(RED)),
                ]
                .into()
            }
            None => container(space())
                .width(160)
                .height(2)
                .style(theme::fill(if h.likes.is_some() {
                    GREEN
                } else {
                    theme::input_border()
                }))
                .into(),
        };
        let mut stats = column![text(views).size(19).color(theme::text_stat()), bar]
            .spacing(5)
            .align_x(iced::Right);
        let line = match (h.likes, h.dislikes) {
            (Some(likes), Some(dislikes)) => Some(format!("{likes} likes, {dislikes} dislikes")),
            (Some(likes), None) => Some(format!("{likes} likes")),
            (None, Some(dislikes)) => Some(format!("{dislikes} dislikes")),
            (None, None) => None,
        };
        if let Some(line) = line {
            stats = stats.push(text(line).size(11).color(theme::text_muted()));
        }
        stats = stats.push(rating_buttons(h.liked, h.on_like, h.on_dislike));
        user_row = user_row.push(stats);
    }

    let mut top = column![title, user_row].spacing(12);
    if let Some(notice) = h.subscribe_notice {
        top = top.push(text(notice).size(12).color(theme::text_muted()));
    }

    crate::panel(column![
        container(top).padding(Padding {
            top: 14.0,
            bottom: 14.0,
            left: INSET,
            right: INSET,
        }),
        action_bar(),
    ])
}

/// The "About / Share / Add to" strip. Only About exists so far.
fn action_bar<'a, Message: Clone + 'a>() -> Element<'a, Message> {
    // TODO(share, playlists): these tabs are labels only.
    container(
        row![
            tab("About", true, None),
            tab("Share", false, None),
            tab("Add to", false, None)
        ]
        .spacing(14)
        .align_y(Bottom),
    )
    .center_x(Length::Fill)
    .into()
}

/// One tab of a strip: bold label, red underline when it is the open one.
pub fn tab<'a, Message: Clone + 'a>(
    label: &'a str,
    active: bool,
    on_press: Option<Message>,
) -> Element<'a, Message> {
    let color = if active {
        theme::text_color()
    } else {
        theme::text_muted()
    };
    let content = column![
        container(text(label).size(11).font(theme::FONT_BOLD).color(color))
            .padding(Padding::from([8, 10])),
        // The active tab's red underline.
        container(space())
            .width(54)
            .height(2)
            .style(theme::fill(if active {
                theme::accent()
            } else {
                iced::Color::TRANSPARENT
            })),
    ]
    .align_x(Center);
    match on_press {
        Some(message) => button(content)
            .padding(0)
            .style(|_, status| button::Style {
                text_color: match status {
                    button::Status::Hovered => theme::text_color(),
                    _ => theme::text_muted(),
                },
                ..button::Style::default()
            })
            .on_press(message)
            .into(),
        None => content.into(),
    }
}

/// A channel page's tabs, left-aligned under its header.
pub fn tab_strip<'a, Message: Clone + 'a>(
    tabs: impl IntoIterator<Item = (&'a str, bool, Message)>,
) -> Element<'a, Message> {
    row(tabs
        .into_iter()
        .map(|(label, active, on_press)| tab(label, active, (!active).then_some(on_press))))
    .spacing(6)
    .align_y(Bottom)
    .into()
}

/// The red Subscribe button with its attached subscriber count.
/// Like and dislike, lit in the accent colour for the account's rating.
fn rating_buttons<'a, Message: Clone + 'a>(
    liked: Option<bool>,
    on_like: Message,
    on_dislike: Message,
) -> Element<'a, Message> {
    let one = |icon: Icon, lit: bool, label: &'static str, on_press: Message| {
        let color = if lit { theme::accent() } else { theme::text_muted() };
        button(
            row![icons::icon(icon, 14.0, color), text(label).size(11).color(color)]
                .spacing(5)
                .align_y(Center),
        )
        .padding(Padding::from([3, 6]))
        .style(move |_: &Theme, status| button::Style {
            background: matches!(status, button::Status::Hovered | button::Status::Pressed)
                .then(|| theme::input_border().into()),
            border: border::rounded(theme::radius()),
            ..button::Style::default()
        })
        .on_press(on_press)
    };
    row![
        one(Icon::ThumbUp, liked == Some(true), if liked == Some(true) { "Liked" } else { "Like" }, on_like),
        one(Icon::ThumbDown, liked == Some(false), "", on_dislike),
    ]
    .spacing(2)
    .into()
}

pub fn subscribe_button<'a, Message: Clone + 'a>(
    subscribers: Option<&'a str>,
    subscribed: bool,
    on_press: Message,
) -> Element<'a, Message> {
    let label = row![
        icons::icon(Icon::Play, 10.0, theme::WHITE),
        text(if subscribed {
            "Subscribed"
        } else {
            "Subscribe"
        })
        .size(12)
        .font(theme::FONT_BOLD)
    ]
    .spacing(7)
    .align_y(Center);

    let subscribe = button(container(label).center_y(Length::Fill))
        .height(24)
        .padding(Padding::from([0, 9]))
        .style(move |_: &Theme, status| {
            let background = match (subscribed, status) {
                // Grey once subscribed, as the site showed it.
                (true, _) => iced::Color::from_rgb8(0x76, 0x76, 0x76),
                (false, button::Status::Hovered | button::Status::Pressed) => theme::accent(),
                (false, _) => theme::SUBSCRIBE_RED,
            };
            button::Style {
                background: Some(background.into()),
                text_color: iced::Color::from_rgb8(0xfe, 0xfe, 0xfe),
                border: border::rounded(2),
                ..button::Style::default()
            }
        })
        .on_press(on_press);

    let Some(subscribers) = subscribers else {
        return subscribe.into();
    };
    // The site showed the bare number in a bubble next to the button.
    let count = subscribers
        .strip_suffix(" subscribers")
        .or_else(|| subscribers.strip_suffix(" subscriber"))
        .unwrap_or(subscribers);

    let count = container(text(count).size(11).color(theme::text_muted()))
        .padding(Padding::from([0, 6]))
        .center_y(22)
        .style(|_| container::Style {
            background: Some(theme::raised().into()),
            border: Border {
                color: theme::input_border(),
                width: 1.0,
                radius: 2.0.into(),
            },
            ..container::Style::default()
        });

    row![subscribe, count].spacing(5).align_y(Center).into()
}

/// Collapsed height of the description.
const DESCRIPTION_COLLAPSED_HEIGHT: f32 = 68.0;

/// The About panel: description with the "Show more" expander.
pub fn description<'a, Message: Clone + 'a>(
    body: &'a str,
    // The upload date as YouTube words it, e.g. "Mar 14, 2014".
    published: Option<&'a str>,
    expanded: bool,
    on_toggle: Message,
) -> Element<'a, Message> {
    let body = if body.trim().is_empty() {
        "No description available."
    } else {
        body
    };

    let body = text(body)
        .size(13)
        .line_height(1.3)
        .color(theme::text_strong());
    // `#watch-uploader-info`: the bold date line above the text.
    let body = match published {
        Some(date) => {
            // Premieres and streams come worded already ("Premiered Jan 1,
            // 2020", "Streamed live on ..."); plain dates start with a short
            // month name.
            let worded = date
                .split(' ')
                .next()
                .is_some_and(|word| word.len() > 4 && word.chars().all(char::is_alphabetic));
            let line = if worded {
                date.to_owned()
            } else {
                format!("Published on {date}")
            };
            column![
                text(line)
                    .size(13)
                    .font(theme::FONT_BOLD)
                    .color(theme::text_strong()),
                body
            ]
            .spacing(8)
        }
        None => column![body],
    };

    let body: Element<'a, Message> = if expanded {
        body.into()
    } else {
        container(body)
            .max_height(DESCRIPTION_COLLAPSED_HEIGHT)
            .clip(true)
            .into()
    };

    // "Show more" sits on the rule, small and bold.
    let expander = button(
        container(
            text(if expanded { "Show less" } else { "Show more" })
                .size(11)
                .font(theme::FONT_BOLD),
        )
        .center_x(Length::Fill),
    )
    .width(Length::Fill)
    .padding(Padding::from([8, 0]))
    .style(|_: &Theme, status| button::Style {
        background: None,
        text_color: match status {
            button::Status::Hovered | button::Status::Pressed => theme::text_color(),
            _ => theme::text_strong(),
        },
        ..button::Style::default()
    })
    .on_press(on_toggle);

    crate::panel(column![
        container(body)
            .padding(Padding {
                top: 14.0,
                bottom: 10.0,
                left: INSET,
                right: INSET,
            })
            .width(Length::Fill),
        container(crate::hairline()).padding(Padding::from([0, 110])),
        expander,
    ])
}

/// The heading of the related column.
pub fn up_next<'a, Message: 'a>() -> Element<'a, Message> {
    text("Up Next")
        .size(13)
        .font(theme::FONT_BOLD)
        .color(theme::text_color())
        .into()
}

// ----------------------------------------------------------------- comments

/// The replies under a comment, in whatever state they are.
pub enum Replies<'a, Message> {
    None,
    /// Not shown; `count` is YouTube's figure and may be 0 when unknown.
    Hidden {
        count: u64,
        on_show: Message,
    },
    Loading,
    Failed {
        on_retry: Message,
    },
    Shown {
        comments: Vec<Comment<'a, Message>>,
        on_hide: Message,
    },
}

pub struct Comment<'a, Message> {
    pub author: &'a str,
    pub avatar: Option<&'a image::Handle>,
    pub text: &'a str,
    pub published: Option<&'a str>,
    pub likes: Option<&'a str>,
    pub pinned: bool,
    pub by_uploader: bool,
    pub replies: Replies<'a, Message>,
}

/// What `#watch-discussion` currently has to show.
pub enum Comments<'a, Message> {
    Loading,
    /// Comments are off, or the request failed; the text says which.
    Unavailable(&'a str),
    Ready {
        /// e.g. "4,812 Comments"
        total: Option<&'a str>,
        comments: Vec<Comment<'a, Message>>,
        /// `Some` while there are more pages; `None` hides the button.
        on_more: Option<Message>,
        loading_more: bool,
    },
}

/// `#watch-discussion`: the comment list under the description.
pub fn comments<'a, Message: Clone + 'a>(state: Comments<'a, Message>) -> Element<'a, Message> {
    let heading = |label: String| {
        text(label)
            .size(13)
            .font(theme::FONT_BOLD)
            .color(theme::text_color())
    };
    let note = |message: &'a str| text(message).size(13).color(theme::text_muted());

    let mut body = column![].spacing(18);
    let mut footer = None;
    match state {
        Comments::Loading => {
            body = body
                .push(heading("COMMENTS".to_owned()))
                .push(note("Loading comments\u{2026}"));
        }
        Comments::Unavailable(reason) => {
            body = body.push(heading("COMMENTS".to_owned())).push(note(reason));
        }
        Comments::Ready {
            total,
            comments,
            on_more,
            loading_more,
        } => {
            // "ALL COMMENTS (4,812)" in the period's wording.
            let count = total
                .and_then(|t| t.split_whitespace().next())
                .filter(|n| n.starts_with(|c: char| c.is_ascii_digit()));
            body = body.push(heading(match count {
                Some(count) => format!("ALL COMMENTS ({count})"),
                None => "ALL COMMENTS".to_owned(),
            }));
            if comments.is_empty() {
                body = body.push(note("No comments yet."));
            }
            for item in comments {
                body = body.push(comment(item, 48.0));
            }
            // Further pages load as the page is scrolled to its end.
            if loading_more || on_more.is_some() {
                footer = Some(text_button("Loading\u{2026}", None));
            }
        }
    }

    let mut card = column![container(body)
        .padding(Padding {
            top: 16.0,
            bottom: 16.0,
            left: INSET,
            right: INSET,
        })
        .width(Length::Fill)];
    if let Some(footer) = footer {
        card = card.push(crate::hairline()).push(footer);
    }
    crate::panel(card)
}

fn comment<'a, Message: Clone + 'a>(
    c: Comment<'a, Message>,
    avatar_size: f32,
) -> Element<'a, Message> {
    let avatar: Element<'a, Message> = match c.avatar {
        Some(handle) => image(handle.clone())
            .width(avatar_size)
            .height(avatar_size)
            .content_fit(ContentFit::Cover)
            .into(),
        None => container(icons::icon(Icon::User, avatar_size * 0.75, theme::WHITE))
            .center(avatar_size)
            .style(theme::fill(theme::input_border()))
            .into(),
    };

    let mut byline = row![text(c.author)
        .size(13)
        .font(theme::FONT_BOLD)
        .color(theme::link())]
    .spacing(8)
    .align_y(Center);
    if c.by_uploader {
        byline = byline.push(tag("uploader"));
    }
    if c.pinned {
        byline = byline.push(tag("pinned"));
    }
    if let Some(published) = c.published {
        byline = byline.push(text(published).size(11).color(theme::text_muted()));
    }

    let mut content = column![
        byline,
        text(c.text)
            .size(13)
            .line_height(1.3)
            .color(theme::text_strong()),
    ]
    .spacing(5)
    .width(Length::Fill);

    if let Some(likes) = c.likes {
        content = content.push(
            text(format!("{likes} likes"))
                .size(11)
                .color(theme::text_muted()),
        );
    }

    let link = |label: String, on_press: Message| -> Element<'a, Message> {
        button(text(label).size(11).font(theme::FONT_BOLD))
            .padding(0)
            .style(|_: &Theme, status| button::Style {
                background: None,
                text_color: match status {
                    button::Status::Hovered | button::Status::Pressed => theme::text_color(),
                    _ => theme::link(),
                },
                ..button::Style::default()
            })
            .on_press(on_press)
            .into()
    };
    match c.replies {
        Replies::None => {}
        Replies::Hidden { count, on_show } => {
            let label = match count {
                0 => "View replies".to_owned(),
                1 => "View reply".to_owned(),
                n => format!("View all {n} replies"),
            };
            content = content.push(link(label, on_show));
        }
        Replies::Loading => {
            content = content.push(
                text("Loading replies\u{2026}")
                    .size(11)
                    .color(theme::text_muted()),
            );
        }
        Replies::Failed { on_retry } => {
            content = content.push(link(
                "Replies could not be loaded. Try again".to_owned(),
                on_retry,
            ));
        }
        Replies::Shown { comments, on_hide } => {
            content = content.push(link("Hide replies".to_owned(), on_hide));
            let mut thread = column![].spacing(12).padding(Padding::default().top(6));
            for reply in comments {
                thread = thread.push(comment(reply, 32.0));
            }
            content = content.push(thread);
        }
    }

    row![avatar, content].spacing(10).into()
}

/// A small outlined label next to a comment author.
fn tag<'a, Message: 'a>(label: &'a str) -> Element<'a, Message> {
    container(text(label).size(10).color(theme::text_muted()))
        .padding(Padding::from([1, 5]))
        .style(|_| container::Style {
            background: Some(theme::raised().into()),
            border: Border {
                color: theme::input_border(),
                width: 1.0,
                radius: 2.0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

/// A full-width text button on a rule, like the description's "Show more".
/// Without `on_press` it is a status line ("Loading…").
pub fn text_button<'a, Message: Clone + 'a>(
    label: &'a str,
    on_press: Option<Message>,
) -> Element<'a, Message> {
    button(container(text(label).size(11).font(theme::FONT_BOLD)).center_x(Length::Fill))
        .width(Length::Fill)
        .padding(Padding::from([8, 0]))
        .style(|_: &Theme, status| button::Style {
            background: None,
            text_color: match status {
                button::Status::Hovered | button::Status::Pressed => theme::text_color(),
                _ => theme::text_strong(),
            },
            ..button::Style::default()
        })
        .on_press_maybe(on_press)
        .into()
}

// ---------------------------------------------------------------- live chat

pub struct ChatLine<'a> {
    pub author: &'a str,
    pub text: &'a str,
    /// The amount of a paid message.
    pub amount: Option<&'a str>,
    /// Written by the channel or a moderator.
    pub staff: bool,
    /// A notice rather than something a viewer said.
    pub notice: bool,
}

/// Height of the chat box in the watch page's sidebar.
pub const CHAT_HEIGHT: f32 = 420.0;

/// The live chat box that sits above "Up Next" on a live stream.
/// `status` replaces the messages while there are none ("Connecting…").
pub fn live_chat<'a, Message: 'a>(
    lines: Vec<ChatLine<'a>>,
    status: Option<&'a str>,
) -> Element<'a, Message> {
    let header = container(
        text("Live chat")
            .size(13)
            .font(theme::FONT_BOLD)
            .color(theme::text_color()),
    )
    .padding(Padding::from([9, 12]))
    .width(Length::Fill);

    let body: Element<'a, Message> = if lines.is_empty() {
        container(
            text(status.unwrap_or("No messages yet."))
                .size(12)
                .color(theme::text_muted()),
        )
        .center(Length::Fill)
        .into()
    } else {
        let mut list = column![].spacing(7).padding(Padding::from([8, 12]));
        for line in lines {
            list = list.push(chat_line(line));
        }
        // Anchored to the bottom so new messages stay in view.
        scrollable(list)
            .anchor_bottom()
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    };

    container(column![header, crate::hairline(), body])
        .width(Length::Fill)
        .height(CHAT_HEIGHT)
        .style(|_| container::Style {
            background: Some(theme::raised().into()),
            border: Border {
                color: theme::separator(),
                width: 1.0,
                radius: 0.0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

fn chat_line<'a, Message: 'a>(line: ChatLine<'a>) -> Element<'a, Message> {
    if line.notice {
        return text(line.text)
            .size(12)
            .line_height(1.3)
            .color(theme::text_muted())
            .into();
    }
    let mut content = column![].spacing(2);
    let mut byline =
        row![text(line.author)
            .size(12)
            .font(theme::FONT_MEDIUM)
            .color(if line.staff {
                theme::link()
            } else {
                theme::text_muted()
            })]
        .spacing(6)
        .align_y(Center);
    if let Some(amount) = line.amount {
        byline = byline.push(
            container(
                text(amount)
                    .size(11)
                    .font(theme::FONT_BOLD)
                    .color(theme::WHITE),
            )
            .padding(Padding::from([1, 5]))
            .style(|_| container::Style {
                background: Some(theme::SUBSCRIBE_RED.into()),
                border: border::rounded(2),
                ..container::Style::default()
            }),
        );
    }
    content = content.push(byline);
    if !line.text.is_empty() {
        content = content.push(
            text(line.text)
                .size(12)
                .line_height(1.3)
                .color(theme::text_strong()),
        );
    }
    content.into()
}

// ------------------------------------------------------------- channel page

pub struct Channel<'a, Message> {
    pub name: &'a str,
    pub avatar: Option<&'a image::Handle>,
    pub subscribers: Option<&'a str>,
    pub subscribed: bool,
    pub on_subscribe: Message,
    pub notice: Option<&'a str>,
}

/// The head of a channel page: avatar, name, Subscribe.
pub fn channel_header<'a, Message: Clone + 'a>(c: Channel<'a, Message>) -> Element<'a, Message> {
    let avatar: Element<'a, Message> = match c.avatar {
        Some(handle) => image(handle.clone())
            .width(100)
            .height(100)
            .content_fit(ContentFit::Cover)
            .into(),
        None => container(icons::icon(Icon::User, 72.0, theme::WHITE))
            .center(100)
            .style(theme::fill(theme::input_border()))
            .into(),
    };
    let mut details = column![
        text(c.name)
            .size(20)
            .font(theme::FONT_MEDIUM)
            .color(theme::text_color()),
        subscribe_button(c.subscribers, c.subscribed, c.on_subscribe),
    ]
    .spacing(10);
    if let Some(notice) = c.notice {
        details = details.push(text(notice).size(12).color(theme::text_muted()));
    }
    container(row![avatar, details].spacing(16).align_y(Center))
        .padding(Padding {
            top: 0.0,
            bottom: 8.0,
            left: 0.0,
            right: 0.0,
        })
        .into()
}
