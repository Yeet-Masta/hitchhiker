//! Page composition: turns `App` state into `hh-ui` widgets.

use iced::widget::{button, column, container, row, scrollable, space, text};
use iced::{Element, Length, Padding};

use hh_api::{
    ChannelPage, ChannelSummary, ChatKind, SearchDate, SearchKind, SearchLength, SearchOptions, SearchSort,
    Shelf, VideoSummary, WatchPage,
};
use hh_player::PlaybackState;
use hh_ui::guide::{GuideItem, GuideSection};
use hh_ui::icons::Icon;
use hh_ui::masthead::Masthead;
use hh_ui::{controls, format, guide, lockup, masthead, theme, watch};

use crate::app::{
    App, ChannelTab, ChatStatus, Message, Zoom, PlayerMenu, Remote, Replies, Route, SignIn, APP_NAME,
    PAGE_SCROLL_ID,
};

/// Rows of grid items per home shelf.
const SHELF_ROWS: usize = 2;
/// Most videos a shelf ever shows (and fetches thumbnails for).
const SHELF_MAX: usize = SHELF_ROWS * MAX_COLUMNS;
const MAX_COLUMNS: usize = 6;
const MIN_COLUMNS: usize = 2;
/// Room kept free for the page scrollbar.
const SCROLLBAR_ALLOWANCE: f32 = 12.0;
/// The masthead's height, near enough, for working out how much of the
/// page is on screen.
const MASTHEAD_ALLOWANCE: f32 = 55.0;
/// Where a grid under a card's heading starts on the page.
const CARD_GRID_TOP: f32 = PAGE_TOP + theme::CARD_PADDING + HEADING_HEIGHT + HEADING_GAP;
/// Where a channel's uploads start, under its header, near enough.
const CHANNEL_GRID_TOP: f32 = 214.0;
/// Where a playlist page's list starts, under its header (roughly: the
/// header's height depends on its description).
const PLAYLIST_LIST_TOP: f32 = 200.0;
/// Banner art is 2560x423, give or take what YouTube crops.
const BANNER_RATIO: f32 = 6.2;
/// Padding around page content, inside the content column.
const CONTENT_PADDING: f32 = 20.0;
/// Space above a browse page's first card (`padded`'s top padding).
const PAGE_TOP: f32 = 14.0;
/// A card's heading (`hh_ui::section_title`) and the gap under it.
const HEADING_HEIGHT: f32 = 20.0;
const HEADING_GAP: f32 = 12.0;
/// The All subscriptions page as rows: a row's picture, and the room each
/// row takes (picture and gap). Fixed, so which rows are on screen follows
/// from the scroll position.
const CHANNEL_ROW_AVATAR: f32 = 96.0;
const CHANNEL_ROW_PITCH: f32 = CHANNEL_ROW_AVATAR + 24.0;
/// The same page as boxes: a box's least width, its height (picture, name
/// and button) and the gap between rows of them. Fixed for the same reason.
const CHANNEL_TILE: f32 = 150.0;
const CHANNEL_TILE_HEIGHT: f32 = 150.0;
const CHANNEL_GRID_GAP: f32 = 24.0;
/// Vertical gap between rows of grid lockups.
const ROW_GAP: f32 = 15.0;
/// Topics in the guide's "Best of" section. Each one runs a search.
const TOPICS: [&str; 5] = ["Music", "Sports", "Gaming", "News", "Live"];

/// The part of a shelf that is rendered (and whose thumbnails are fetched).
pub fn shelf_videos(shelf: &Shelf) -> impl Iterator<Item = &VideoSummary> {
    shelf.videos.iter().take(SHELF_MAX)
}

impl App {
    pub fn view(&self) -> Element<'_, Message> {
        let started = std::time::Instant::now();
        let view = self.build();
        crate::perf::view(started.elapsed());
        view
    }

    fn build(&self) -> Element<'_, Message> {
        if self.fullscreen && matches!(self.route, Route::Watch(_)) {
            let page = match &self.watch {
                Remote::Ready(page) => Some(page),
                _ => None,
            };
            // Nothing but the player, edge to edge.
            let (stage, bar) = self.player_parts(page, self.window_width, self.window_height);
            let visible = self.fullscreen_controls_visible();
            let mut layers = iced::widget::stack![stage];
            if visible {
                layers = layers.push(container(bar).align_bottom(Length::Fill));
            }
            // With the controls gone the pointer goes too, until it moves.
            return iced::widget::mouse_area(
                container(layers)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .style(theme::fill(iced::Color::BLACK)),
            )
            .interaction(if visible {
                iced::mouse::Interaction::default()
            } else {
                iced::mouse::Interaction::Hidden
            })
            .into();
        }

        let masthead = masthead::masthead(Masthead {
            app_name: APP_NAME,
            query: &self.query,
            on_query_change: Box::new(Message::QueryChanged),
            on_search: Message::SearchSubmitted,
            on_home: Message::Navigate(Route::Home),
            dark: theme::is_dark(),
            on_toggle_theme: Message::ToggleTheme,
            signed_in: self.signed_in,
            on_account: Message::AccountPressed,
            account_name: self.account.as_ref().map(|account| account.name.as_str()),
            account_avatar: self.account_photo.as_ref(),
            on_back: (!self.back.is_empty()).then_some(Message::Back),
            on_forward: (!self.forward.is_empty()).then_some(Message::Forward),
            on_menu: Message::ToggleNav,
        });

        let is_watch = matches!(self.route, Route::Watch(_));

        let page = match &self.client {
            Remote::Failed(error) => self.padded(
                self.browse_width(),
                failure("Could not connect to YouTube", error),
            ),
            _ => match &self.route {
                Route::Home => self.home_page(),
                Route::Recommended => self.recommended_page(),
                Route::Search(query) => self.search_page(query),
                Route::Watch(_) => self.watch_page(),
                Route::Channel(_) => self.channel_page(),
                Route::Playlist(_) => self.playlist_page(),
                Route::Subscriptions => self.feed_page("Subscriptions"),
                Route::History => self.feed_page("Watch History"),
                Route::SubscribedChannels => self.subscribed_channels_page(),
                Route::SignIn => self.sign_in_page(),
                Route::Settings => self.settings_page(),
            },
        };

        let page = scrollable(page)
            .id(PAGE_SCROLL_ID)
            .on_scroll(Message::PageScrolled)
            .width(Length::Fill)
            .height(Length::Fill);

        // The whole page hangs off the left edge: margin, guide, content.
        // The guide sits on the grey page; the content is white cards.
        let mut body = row![space().width(theme::page_margin())];
        body = body.push(if theme::is_modern() {
            // The modern side bar stays on every page; its own toggle
            // (the menu button) narrows it instead.
            self.guide(None)
        } else if is_watch && !self.guide_open {
            guide::collapsed(Message::ToggleGuide)
        } else {
            self.guide(is_watch.then_some(Message::ToggleGuide))
        });
        body = body.push(page);

        let mut layers = iced::widget::stack![column![masthead, body]];
        if let Some(suggestions) = self.suggestion_list() {
            layers = layers.push(suggestions);
        }
        container(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::fill(theme::page()))
            .into()
    }

    /// The completions under the search box, as the site's
    /// `.gssb_c` dropdown: plain rows, the picked one shaded.
    fn suggestion_list(&self) -> Option<Element<'_, Message>> {
        if self.suggestions.is_empty() {
            return None;
        }
        let mut list = column![];
        for (index, suggestion) in self.suggestions.iter().enumerate() {
            let picked = self.suggestion == Some(index);
            list = list.push(
                button(
                    text(suggestion.as_str())
                        .size(13)
                        .font(if picked { theme::FONT_BOLD } else { theme::FONT })
                        .color(theme::text_color()),
                )
                .width(Length::Fill)
                .padding(Padding::from([4, 8]))
                .style(move |_, status| button::Style {
                    background: (picked
                        || matches!(status, button::Status::Hovered | button::Status::Pressed))
                    .then(|| theme::raised().into()),
                    ..button::Style::default()
                })
                .on_press(Message::Navigate(Route::Search(suggestion.clone()))),
            );
        }
        let boxed = container(list)
            .width(hh_ui::masthead::search_input_width())
            .padding(Padding::from([4, 0]))
            .style(|_| container::Style {
                background: Some(theme::surface().into()),
                border: iced::Border {
                    color: theme::input_border(),
                    width: 1.0,
                    radius: 0.0.into(),
                },
                shadow: iced::Shadow {
                    color: iced::Color::from_rgba8(0, 0, 0, 0.2),
                    offset: iced::Vector::new(0.0, 2.0),
                    blur_radius: 4.0,
                },
                ..container::Style::default()
            });
        Some(
            container(boxed)
                .padding(Padding {
                    top: hh_ui::masthead::search_bottom(),
                    left: hh_ui::masthead::search_left(),
                    ..Padding::ZERO
                })
                .into(),
        )
    }

    fn guide(&self, on_collapse: Option<Message>) -> Element<'_, Message> {
        let main = GuideSection {
            title: None,
            items: vec![
                GuideItem {
                    icon: theme::is_modern().then_some(Icon::Home),
                    label: "What to Watch",
                    selected: self.route == Route::Home,
                    on_press: Some(Message::Navigate(Route::Home)),
                },
                GuideItem {
                    icon: theme::is_modern().then_some(Icon::Popular),
                    label: "Recommended",
                    selected: self.route == Route::Recommended,
                    on_press: Some(Message::Navigate(Route::Recommended)),
                },
            ],
        };

        let best_of = GuideSection {
            title: Some("Best of YouTube"),
            items: TOPICS
                .into_iter()
                .map(|label| {
                    let route = Route::Search(label.to_owned());
                    GuideItem {
                        icon: theme::is_modern().then(|| topic_icon(label)),
                        label,
                        selected: self.route == route,
                        on_press: Some(Message::Navigate(route)),
                    }
                })
                .collect(),
        };

        // Always there, as on the site; without an account they explain.
        let library = GuideSection {
            title: Some("Library"),
            items: vec![
                GuideItem {
                    icon: theme::is_modern().then_some(Icon::History),
                    label: "Watch History",
                    selected: self.route == Route::History,
                    on_press: Some(Message::Navigate(Route::History)),
                },
                GuideItem {
                    icon: theme::is_modern().then_some(Icon::Subscriptions),
                    label: "My Subscriptions",
                    selected: matches!(
                        self.route,
                        Route::Subscriptions | Route::SubscribedChannels
                    ),
                    on_press: Some(Message::Navigate(Route::Subscriptions)),
                },
                GuideItem {
                    icon: Some(Icon::Settings),
                    label: "Settings",
                    selected: self.route == Route::Settings,
                    on_press: Some(Message::Navigate(Route::Settings)),
                },
            ],
        };

        // `#guide-builder-promo`, as shown to signed-out visitors.
        let promo = (!self.signed_in).then(|| {
            column![
                text("Sign in now to see your channels and recommendations!")
                    .size(12)
                    .line_height(1.3)
                    .color(theme::text_muted()),
                button(text("Sign in").size(11).font(theme::FONT_BOLD))
                    .padding(Padding::from([7, 10]))
                    .style(theme::button_primary)
                    .on_press(Message::Navigate(Route::SignIn)),
            ]
            .spacing(10)
            .padding(Padding {
                top: 0.0,
                bottom: 0.0,
                left: 13.0,
                right: 14.0,
            })
            .into()
        });

        guide::guide(vec![main, best_of, library], promo, on_collapse)
    }

    /// Width of the content column right of the guide.
    fn available_width(&self) -> f32 {
        self.window_width - theme::page_margin() - theme::guide_width() - SCROLLBAR_ALLOWANCE
    }

    /// Room for grid items inside a card in the content column.
    fn grid_room(&self) -> f32 {
        self.available_width() - 2.0 * (CONTENT_PADDING + theme::CARD_PADDING)
    }

    /// How many 196px grid items fit side by side. Hitchhiker's content
    /// column snapped between fixed widths the same way.
    fn grid_columns(&self) -> usize {
        let item = theme::grid_thumb().0 + theme::GAP;
        let fit = ((self.grid_room() + theme::GAP) / item).floor();
        (fit.max(0.0) as usize).clamp(MIN_COLUMNS, MAX_COLUMNS)
    }

    /// Width of one grid item: the columns share the room left over, so a
    /// wide window gets larger thumbnails instead of an empty strip.
    fn grid_item_width(&self) -> f32 {
        let columns = self.grid_columns() as f32;
        ((self.grid_room() - (columns - 1.0) * theme::GAP) / columns)
            .clamp(theme::grid_thumb().0, theme::grid_thumb_max())
            .floor()
    }

    /// Width of a card that holds exactly `grid_columns` items.
    fn browse_width(&self) -> f32 {
        let columns = self.grid_columns() as f32;
        columns * self.grid_item_width()
            + (columns - 1.0) * theme::GAP
            + 2.0 * theme::CARD_PADDING
    }

    /// Hitchhiker's search filter panel: a column per filter, each choice a
    /// link; the one in force is bold, and choosing it again clears it.
    fn filter_panel(&self) -> Element<'_, Message> {
        let options = self.search_options;
        let choice = |label: &'static str, on: bool, next: SearchOptions| -> Element<'_, Message> {
            button(
                text(label)
                    .size(12)
                    .font(if on { theme::FONT_BOLD } else { theme::FONT })
                    .color(if on { theme::text_color() } else { theme::link() }),
            )
            .padding(Padding::from([2, 0]))
            .style(theme::button_bare(theme::link()))
            .on_press(Message::SearchFilter(next))
            .into()
        };
        let heading = |label: &'static str| {
            text(label)
                .size(11)
                .font(theme::FONT_BOLD)
                .color(theme::text_muted())
        };
        let date = |label, value: SearchDate| {
            let on = options.date == value;
            choice(label, on, SearchOptions {
                date: if on { SearchDate::Any } else { value },
                ..options
            })
        };
        let kind = |label, value: SearchKind| {
            let on = options.kind == value;
            choice(label, on, SearchOptions {
                kind: if on { SearchKind::All } else { value },
                ..options
            })
        };
        let length = |label, value: SearchLength| {
            let on = options.length == value;
            choice(label, on, SearchOptions {
                length: if on { SearchLength::Any } else { value },
                ..options
            })
        };
        let sort = |label, value: SearchSort| {
            let on = options.sort == value;
            choice(label, on, SearchOptions {
                sort: if on { SearchSort::Relevance } else { value },
                ..options
            })
        };
        let columns = row![
            column![
                heading("UPLOAD DATE"),
                date("Today", SearchDate::Today),
                date("This week", SearchDate::Week),
                date("This month", SearchDate::Month),
                date("This year", SearchDate::Year),
            ]
            .spacing(4)
            .width(Length::Fill),
            column![
                heading("RESULT TYPE"),
                kind("Video", SearchKind::Videos),
                kind("Channel", SearchKind::Channels),
            ]
            .spacing(4)
            .width(Length::Fill),
            column![
                heading("DURATION"),
                length("Short (< 4 minutes)", SearchLength::Short),
                length("Medium (4-20 minutes)", SearchLength::Medium),
                length("Long (> 20 minutes)", SearchLength::Long),
            ]
            .spacing(4)
            .width(Length::Fill),
            column![
                heading("SORT BY"),
                sort("View count", SearchSort::ViewCount),
            ]
            .spacing(4)
            .width(Length::Fill),
        ]
        .spacing(16);
        column![hh_ui::hairline(), columns].spacing(12).into()
    }

    /// A channel among search results: `.yt-lockup-channel`, its avatar
    /// centred where a video's thumbnail would be.
    fn channel_result<'a>(&'a self, channel: &'a ChannelSummary) -> Element<'a, Message> {
        let (width, height) = theme::TILE_THUMB;
        let avatar: Element<'_, Message> = match channel
            .avatar_url
            .as_deref()
            .and_then(|url| self.image(url))
        {
            Some(handle) => iced::widget::image(handle.clone())
                .width(height)
                .height(height)
                .into(),
            None => container(space())
                .width(height)
                .height(height)
                .style(theme::fill(theme::thumb_placeholder()))
                .into(),
        };
        let mut details = column![text(channel.name.as_str())
            .size(15)
            .font(theme::FONT_BOLD)
            .color(theme::link())]
        .spacing(4);
        if let Some(subscribers) = &channel.subscribers {
            details = details.push(text(subscribers.as_str()).size(11).color(theme::text_muted()));
        }
        button(row![container(avatar).center_x(width), details].spacing(10))
            .padding(0)
            .style(theme::button_bare(theme::link()))
            .on_press(Message::Navigate(Route::Channel(channel.id.clone())))
            .into()
    }

    /// Width of the results card.
    fn search_width(&self) -> f32 {
        self.browse_width().max(700.0)
    }

    /// Browse-page content: left-aligned, inset from the guide's rule.
    fn padded<'a>(
        &self,
        width: f32,
        content: impl Into<Element<'a, Message>>,
    ) -> Element<'a, Message> {
        container(container(content).width(width))
            .padding(Padding {
                top: 14.0,
                bottom: 30.0,
                left: CONTENT_PADDING,
                right: CONTENT_PADDING,
            })
            .into()
    }

    /// Watch-page content: flush with the guide column, under the masthead.
    fn flush<'a>(&self, content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
        container(content)
            .padding(Padding {
                top: 14.0,
                bottom: 30.0,
                left: flush_left(),
                right: theme::GAP,
            })
            .into()
    }

    // ------------------------------------------------------------- home

    fn home_page(&self) -> Element<'_, Message> {
        let content: Element<'_, Message> = match &self.home {
            Remote::Idle | Remote::Loading => hh_ui::notice("Loading\u{2026}", None),
            Remote::Failed(error) => failure("Could not load the home page", error),
            Remote::Ready(page) if page.shelves.is_empty() => {
                hh_ui::notice("Nothing to show right now.", None)
            }
            Remote::Ready(page) => {
                let mut feed = column![].spacing(theme::GAP);
                // Shelves off screen are stood in for by space of their
                // exact height: an endless page stays as quick as a short one.
                let (from, to) = self.band();
                let mut y = PAGE_TOP;
                for shelf in &page.shelves {
                    let height = self.shelf_height(shelf);
                    feed = feed.push(if y + height < from || y > to {
                        space().height(height).into()
                    } else {
                        self.shelf(shelf)
                    });
                    y += height + theme::GAP;
                }
                // Scrolling near the end loads more by itself; the button
                // is there for when that has not happened yet.
                if let Some(more) = self.more_button(page.more.is_some()) {
                    feed = feed.push(hh_ui::card(more));
                }
                feed.into()
            }
        };
        self.padded(self.browse_width(), content)
    }

    /// The endless feed: one grid that keeps growing as it is scrolled.
    fn recommended_page(&self) -> Element<'_, Message> {
        let content: Element<'_, Message> = match &self.recommended {
            Remote::Idle | Remote::Loading => hh_ui::notice("Loading\u{2026}", None),
            Remote::Failed(error) => failure("Could not load recommended videos", error),
            Remote::Ready(feed) if feed.videos.is_empty() => {
                hh_ui::notice("Nothing to show right now.", None)
            }
            Remote::Ready(feed) => {
                let mut content =
                    column![
                        container(hh_ui::section_title("Recommended")).height(HEADING_HEIGHT),
                        self.video_grid(&feed.videos, CARD_GRID_TOP)
                    ]
                        .spacing(12);
                if let Some(more) = self.more_button(feed.more.is_some()) {
                    content = content.push(hh_ui::hairline()).push(more);
                }
                hh_ui::card(content)
            }
        };
        self.padded(self.browse_width(), content)
    }

    /// How many of a shelf's videos it shows: whole rows only, so a shelf
    /// never ends in a ragged line; a shelf shorter than one row shows what
    /// it has.
    fn shelf_shown(&self, shelf: &Shelf) -> usize {
        let columns = self.grid_columns();
        let count = shelf.videos.len().min(SHELF_ROWS * columns).min(SHELF_MAX);
        if count > columns {
            count - count % columns
        } else {
            count
        }
    }

    /// The exact height of a shelf's card.
    fn shelf_height(&self, shelf: &Shelf) -> f32 {
        let rows = self.shelf_shown(shelf).div_ceil(self.grid_columns()) as f32;
        let row = lockup::grid_height(self.grid_item_width());
        2.0 * theme::CARD_PADDING
            + HEADING_HEIGHT
            + HEADING_GAP
            + rows * row
            + (rows - 1.0).max(0.0) * ROW_GAP
    }

    /// The rows of a grid of `count` videos starting at `top` that are
    /// within `band`: first included, last excluded.
    fn grid_band(&self, count: usize, top: f32) -> (usize, usize) {
        let columns = self.grid_columns();
        let pitch = lockup::grid_height(self.grid_item_width()) + ROW_GAP;
        let rows = count.div_ceil(columns);
        let (from, to) = self.band();
        let first = (((from - top) / pitch).floor().max(0.0) as usize).min(rows);
        let last = (((to - top) / pitch).ceil().max(0.0) as usize).clamp(first, rows);
        (first, last)
    }

    /// The entries of a list of `count` rows `pitch` apart, starting at
    /// `top`, that are within `band`: first included, last excluded.
    fn list_band(&self, count: usize, top: f32, pitch: f32) -> (usize, usize) {
        let (from, to) = self.band();
        let first = (((from - top) / pitch).floor().max(0.0) as usize).min(count);
        let last = (((to - top) / pitch).ceil().max(0.0) as usize).clamp(first, count);
        (first, last)
    }

    /// Thumbnails of the videos the current page builds right now: what to
    /// fetch again after the image cache was emptied.
    pub fn visible_thumbnails(&self) -> Vec<String> {
        let grid = |videos: &[VideoSummary], top: f32| {
            let columns = self.grid_columns();
            let (first, last) = self.grid_band(videos.len(), top);
            grid_rows(videos, columns, first, last)
                .iter()
                .map(VideoSummary::thumbnail_url)
                .collect::<Vec<_>>()
        };
        match (&self.route, &self.home, &self.recommended) {
            (Route::Home, Remote::Ready(page), _) => {
                let (from, to) = self.band();
                let mut y = PAGE_TOP;
                let mut urls = Vec::new();
                for shelf in &page.shelves {
                    let height = self.shelf_height(shelf);
                    if y + height >= from && y <= to {
                        urls.extend(
                            shelf
                                .videos
                                .iter()
                                .take(self.shelf_shown(shelf))
                                .map(VideoSummary::thumbnail_url),
                        );
                    }
                    y += height + theme::GAP;
                }
                urls
            }
            (Route::Recommended, _, Remote::Ready(feed)) => grid(&feed.videos, CARD_GRID_TOP),
            (Route::Channel(_), ..) => match (&self.channel, self.channel_tab, &self.channel_playlists) {
                (Remote::Ready(page), ChannelTab::Videos, _) => {
                    grid(&page.uploads.videos, self.channel_grid_top())
                }
                (_, ChannelTab::Playlists, Remote::Ready(page)) => page
                    .playlists
                    .iter()
                    .filter_map(|playlist| playlist.thumbnail_url.clone())
                    .collect(),
                _ => Vec::new(),
            },
            (Route::Playlist(_), ..) => match &self.playlist {
                Remote::Ready(page) => {
                    let videos = &page.videos.videos;
                    let (first, last) = self.list_band(videos.len(), PLAYLIST_LIST_TOP, PLAYLIST_PITCH);
                    videos[first..last].iter().map(VideoSummary::thumbnail_url).collect()
                }
                _ => Vec::new(),
            },
            (Route::SubscribedChannels, ..) => match &self.subscribed_channels {
                Remote::Ready(channels) => self
                    .visible_channels(channels.len())
                    .filter_map(|i| channels.get(i)?.avatar_url.clone())
                    .collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// The part of the page, in page coordinates, worth building: what is
    /// on screen and a screenful either side of it.
    fn band(&self) -> (f32, f32) {
        let screen = (self.window_height - MASTHEAD_ALLOWANCE).max(200.0);
        (self.scroll_y - screen, self.scroll_y + 2.0 * screen)
    }

    fn shelf<'a>(&'a self, shelf: &'a Shelf) -> Element<'a, Message> {
        let shown = self.shelf_shown(shelf);
        let width = self.grid_item_width();
        let items = shelf.videos.iter().take(shown).map(|video| {
            prefetch_on_hover(
                lockup::grid(
                    self.lockup(video),
                    Message::Navigate(Route::Watch(video.id.clone())),
                    width,
                ),
                &video.id,
            )
        });

        container(hh_ui::card(
            column![
                container(hh_ui::section_title(shelf.title.as_str())).height(HEADING_HEIGHT),
                row(items).spacing(theme::GAP).wrap().vertical_spacing(ROW_GAP),
            ]
            .spacing(HEADING_GAP),
        ))
        .height(self.shelf_height(shelf))
        .into()
    }

    // ----------------------------------------------------------- search

    fn search_page<'a>(&'a self, query: &'a str) -> Element<'a, Message> {
        let content: Element<'_, Message> = match &self.search {
            Remote::Idle | Remote::Loading => hh_ui::notice("Searching\u{2026}", None),
            Remote::Failed(error) => failure("Search failed", error),
            Remote::Ready(page) if page.videos.is_empty() => hh_ui::notice(
                format!("No results for \u{201c}{query}\u{201d}"),
                Some("Check the spelling or try different keywords.".to_owned()),
            ),
            Remote::Ready(page) => {
                // `.num-results`: the count line above the list.
                let heading = text(format!(
                    "{} results for \u{201c}{query}\u{201d}",
                    page.videos.len()
                ))
                .size(11)
                .color(theme::text_muted());

                let heading = row![
                    heading,
                    space().width(Length::Fill),
                    button(
                        text(if self.filters_open {
                            "Filters \u{25b4}"
                        } else {
                            "Filters \u{25be}"
                        })
                        .size(11)
                        .font(theme::FONT_BOLD),
                    )
                    .padding(Padding::from([5, 10]))
                    .style(theme::button_default)
                    .on_press(Message::ToggleFilters),
                ]
                .align_y(iced::Center);
                let mut list = column![heading].spacing(14);
                if self.filters_open {
                    list = list.push(self.filter_panel());
                }
                for channel in &page.channels {
                    list = list.push(hh_ui::hairline()).push(self.channel_result(channel));
                }
                for playlist in &page.playlists {
                    // A playlist's tile: its count where a video's length goes.
                    let video = lockup::Video {
                        title: &playlist.title,
                        channel: "",
                        views: None,
                        published: Some("Playlist"),
                        duration: playlist.count.as_deref(),
                        description: None,
                        thumbnail: playlist.thumbnail_url.as_deref().and_then(|url| self.image(url)),
                        progress: None,
                    };
                    list = list.push(hh_ui::hairline()).push(lockup::tile(
                        video,
                        Message::Navigate(Route::Playlist(playlist.id.clone())),
                        self.search_width() - 2.0 * theme::CARD_PADDING,
                    ));
                }
                for video in &page.videos {
                    list = list.push(hh_ui::hairline()).push(prefetch_on_hover(
                        lockup::tile(
                            self.lockup(video),
                            Message::Navigate(Route::Watch(video.id.clone())),
                            self.search_width() - 2.0 * theme::CARD_PADDING,
                        ),
                        &video.id,
                    ));
                }
                if let Some(more) = self.more_button(page.continuation.is_some()) {
                    list = list.push(hh_ui::hairline()).push(more);
                }
                hh_ui::card(list)
            }
        };
        self.padded(self.search_width(), content)
    }

    // ------------------------------------------------------------ watch

    fn watch_page(&self) -> Element<'_, Message> {
        let (player_width, player_height) = self.player_size();
        let page = match &self.watch {
            Remote::Ready(page) => page,
            Remote::Failed(error) => {
                return self.flush(
                    container(failure("This video is unavailable", error)).width(player_width),
                )
            }
            Remote::Idle | Remote::Loading => {
                // The streams usually arrive first: the video is already
                // playing while the page around it loads.
                return self.flush(self.player(None, player_width, player_height));
            }
        };

        let main = column![
            hh_ui::panel(self.player(Some(page), player_width, player_height)),
            watch::header(watch::Header {
                title: self
                    .watch_state
                    .dearrow_title
                    .as_deref()
                    .filter(|_| self.settings.dearrow)
                    .unwrap_or(&page.title),
                channel: &page.channel.name,
                avatar: page
                    .channel
                    .avatar_url
                    .as_deref()
                    .and_then(|url| self.image(url)),
                subscribers: page.channel.subscribers.as_deref(),
                views: page.view_count.map(format::count),
                likes: page.likes.as_deref(),
                dislikes: self
                    .community_votes()
                    .map(|votes| format::count(votes.dislikes)),
                like_ratio: self.community_votes().map(|votes| votes.ratio()),
                on_channel: Some(Message::Navigate(Route::Channel(page.channel.id.clone()))),
                subscribed: self.subscribed.contains(&page.channel.id),
                on_subscribe: Message::SubscribePressed(page.channel.id.clone()),
                subscribe_notice: self.account_notice.as_deref(),
                liked: match self.watch_state.rating {
                    hh_api::Rating::Like => Some(true),
                    hh_api::Rating::Dislike => Some(false),
                    hh_api::Rating::None => None,
                },
                on_like: Message::RatePressed(hh_api::Rating::Like),
                on_dislike: Message::RatePressed(hh_api::Rating::Dislike),
            }),
            watch::description(
                &page.description,
                page.published.as_deref(),
                self.watch_state.description_expanded,
                Message::ToggleDescription,
            ),
        ]
        .spacing(theme::GAP)
        .width(player_width);
        let main = main.push(self.discussion());

        let mut related = column![].spacing(14);
        if let Some(chat) = self.live_chat() {
            related = related.push(chat);
        }
        let up_next = row![watch::up_next(), space().width(Length::Fill)]
            .push(
                iced::widget::checkbox(self.settings.autoplay)
                    .label("Autoplay")
                    .size(14)
                    .text_size(12)
                    .on_toggle(|_| Message::ToggleAutoplay),
            )
            .align_y(iced::Center);
        related = related.push(up_next);
        for video in &page.related {
            related = related.push(prefetch_on_hover(
                lockup::related(
                    self.lockup(video),
                    Message::Navigate(Route::Watch(video.id.clone())),
                ),
                &video.id,
            ));
        }
        // The watch page is always taller than the window: no extra space.
        if self.loading_more || page.related_continuation.is_some() {
            related = related.push(self.loading_footer(false));
        }
        let mut sidebar = column![].spacing(theme::GAP);
        if let Some(queue) = self.queue_panel() {
            sidebar = sidebar.push(queue);
        }
        let sidebar = container(sidebar.push(hh_ui::card(related))).width(theme::SIDEBAR_WIDTH);

        self.flush(row![main, sidebar].spacing(theme::GAP))
    }

    fn player<'a>(
        &'a self,
        page: Option<&'a WatchPage>,
        width: f32,
        height: f32,
    ) -> Element<'a, Message> {
        let (stage, bar) = self.player_parts(page, width, height);
        column![stage, bar].into()
    }

    /// The video stage and the control bar under (or, fullscreen, over) it.
    fn player_parts<'a>(
        &'a self,
        page: Option<&'a WatchPage>,
        width: f32,
        height: f32,
    ) -> (Element<'a, Message>, Element<'a, Message>) {
        let streams = &self.watch_state.streams;
        let state = self.playback_state();

        let overlay = match (&self.watch_state.player_error, &state) {
            (Some(error), _) => Some(controls::stage_message(
                "This video can't be played",
                Some(error.as_str()),
            )),
            (None, PlaybackState::Loading | PlaybackState::Idle) => {
                Some(controls::stage_message("Loading\u{2026}", None))
            }
            (None, PlaybackState::Buffering) => {
                Some(controls::stage_message("Buffering\u{2026}", None))
            }
            _ => None,
        };
        // A SponsorBlock skip is told about for a moment.
        let overlay = overlay.or_else(|| {
            let (label, when) = self.watch_state.skip_notice.as_ref()?;
            (when.elapsed() < SKIP_NOTICE).then(|| {
                controls::stage_message(format!("Skipped: {label}"), Some("SponsorBlock"))
            })
        });

        let surface = self.player.view().map(Message::Surface);
        let caption = match (&self.watch_state.captions, self.watch_state.captions_on) {
            (_, false) | (Remote::Idle, _) => None,
            (Remote::Loading, true) => Some("Loading subtitles\u{2026}"),
            (Remote::Failed(error), true) => Some(error.as_str()),
            (Remote::Ready(captions), true) => captions.at(self.player.position()),
        };
        let menu = match self.watch_state.menu {
            Some(PlayerMenu::Quality) => Some(controls::menu(
                "Quality",
                streams
                    .iter()
                    .enumerate()
                    .map(|(index, stream)| controls::MenuEntry {
                        label: stream.label.as_str().into(),
                        selected: index == self.watch_state.stream,
                        on_press: Some(Message::SelectQuality(index)),
                    })
                    .collect(),
            )),
            Some(PlayerMenu::Captions) => Some(controls::menu("Subtitles", self.caption_entries())),
            Some(PlayerMenu::Speed) => Some(controls::menu(
                "Speed",
                crate::app::SPEEDS
                    .iter()
                    .map(|&speed| controls::MenuEntry {
                        label: if speed == 1.0 {
                            "Normal".into()
                        } else {
                            format!("{speed}").into()
                        },
                        selected: (self.player.speed() - speed).abs() < 1e-3,
                        on_press: Some(Message::SetSpeed(speed)),
                    })
                    .collect(),
            )),
            None => None,
        };
        let preview = self.seek_preview(width);
        // Fullscreen lays the control bar over the stage's bottom edge.
        let inset = if self.fullscreen {
            controls::HEIGHT
        } else {
            0.0
        };
        let stage = controls::stage(
            surface,
            overlay,
            caption,
            menu,
            preview,
            Some(Message::StageClicked),
            Some(Message::ToggleFullscreen),
            inset,
            width,
            height,
        );

        let position = self
            .watch_state
            .seek_preview
            .unwrap_or_else(|| self.player.position().as_secs_f64());
        // Prefer what the backend measured; fall back to YouTube's metadata.
        let duration = self
            .player
            .duration()
            .or(page.and_then(|p| p.duration))
            .filter(|_| !page.is_some_and(|p| p.is_live))
            .map(|d| d.as_secs_f64());

        let bar = controls::controls(
            controls::Controls {
                playing: state.wants_playback() || state == PlaybackState::Loading,
                ended: state == PlaybackState::Ended,
                position,
                duration,
                buffered: self.player.buffered().map(|d| d.as_secs_f64()),
                volume: self.player.volume(),
                muted: self.player.muted(),
                quality: streams
                    .get(self.watch_state.stream)
                    .map(|stream| stream.label.as_str()),
                on_toggle_playback: Message::TogglePlayback,
                on_seek: Box::new(Message::SeekPreview),
                on_seek_release: Message::SeekCommit,
                on_volume: Box::new(Message::VolumeChanged),
                on_toggle_mute: Message::ToggleMute,
                on_quality: (streams.len() > 1).then_some(Message::ToggleMenu(PlayerMenu::Quality)),
                captions: self.watch_state.captions_on,
                on_captions: Message::ToggleMenu(PlayerMenu::Captions),
                fullscreen: self.fullscreen,
                on_toggle_fullscreen: Message::ToggleFullscreen,
                speed: self.player.speed(),
                on_speed: Message::ToggleMenu(PlayerMenu::Speed),
                on_seek_hover: Box::new(Message::SeekHover),
                marks: duration
                    .map(|duration| {
                        self.skippable_segments()
                            .map(|(_, s)| {
                                ((s.start / duration) as f32, (s.end / duration) as f32)
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            },
            width,
        );

        (stage, bar)
    }

    /// The frame and time over the seek bar where the pointer is, and how
    /// far from the stage's left edge it goes.
    fn seek_preview(&self, width: f32) -> Option<(Element<'_, Message>, f32)> {
        const FRAME: (f32, f32) = (160.0, 90.0);
        let fraction = self.watch_state.seek_hover?;
        let duration = self.player.duration()?.as_secs_f64();
        let time = text(format::timestamp(f64::from(fraction) * duration))
            .size(12)
            .font(theme::FONT_MEDIUM)
            .color(theme::WHITE);
        let frame = self.preview_frame().and_then(|(url, x, y)| {
            let storyboard = self.watch_state.storyboard.as_ref()?;
            let handle = self.image(&url)?;
            Some(
                iced::widget::image(handle.clone())
                    .crop(iced::Rectangle {
                        x,
                        y,
                        width: storyboard.width,
                        height: storyboard.height,
                    })
                    .width(FRAME.0)
                    .height(FRAME.1),
            )
        });
        let content: Element<'_, Message> = match frame {
            Some(frame) => column![frame, container(time).center_x(FRAME.0).padding(2)].into(),
            None => container(time).padding(Padding::from([2, 6])).into(),
        };
        let boxed = container(content)
            .padding(2)
            .style(theme::fill(iced::Color::from_rgba8(0x1b, 0x1b, 0x1b, 0.9)));
        let box_width = FRAME.0 + 4.0;
        let left = (fraction * width - box_width / 2.0).clamp(4.0, (width - box_width - 4.0).max(4.0));
        Some((boxed.into(), left))
    }

    /// The foot of a list that has further pages: "Loading…" and, below it,
    /// a screenful of space. Pages load the next batch when scrolled within a
    /// screen of their end, which a page shorter than the window never is;
    /// the space makes every such page scrollable, so the batches keep coming
    /// without a button. `None` at the end of the list.
    fn more_button(&self, has_more: bool) -> Option<Element<'_, Message>> {
        (self.loading_more || has_more).then(|| self.loading_footer(true))
    }

    /// "Loading…", centred; `tall` adds the screenful of space under it.
    fn loading_footer(&self, tall: bool) -> Element<'_, Message> {
        let label = container(
            text("Loading\u{2026}")
                .size(12)
                .font(theme::FONT_MEDIUM)
                .color(theme::text_muted()),
        )
        .center_x(Length::Fill)
        .padding(Padding::from([10, 0]));
        if tall {
            let screen = self.window_height / self.scale_factor().min(1.0);
            container(label)
                .height(screen)
                .width(Length::Fill)
                .into()
        } else {
            label.into()
        }
    }

    /// Videos as a wrapping grid of the home page's lockups.
    /// `top` is about where the grid starts on the page. Only the rows near
    /// the screen are built; the rest are space of the same height, which
    /// keeps a grid of a thousand videos as quick as one of twenty.
    fn video_grid<'a>(&'a self, videos: &'a [VideoSummary], top: f32) -> Element<'a, Message> {
        let width = self.grid_item_width();
        let columns = self.grid_columns();
        let pitch = lockup::grid_height(width) + ROW_GAP;
        let rows = videos.len().div_ceil(columns);
        let (first, last) = self.grid_band(videos.len(), top);

        let mut grid = column![space().height(first as f32 * pitch)];
        for chunk in grid_rows(videos, columns, first, last).chunks(columns) {
            let items = chunk.iter().map(|video| {
                prefetch_on_hover(
                    lockup::grid(
                        self.lockup(video),
                        Message::Navigate(Route::Watch(video.id.clone())),
                        width,
                    ),
                    &video.id,
                )
            });
            grid = grid.push(container(row(items).spacing(theme::GAP)).height(pitch));
        }
        grid.push(space().height((rows - last) as f32 * pitch))
            .into()
    }

    // ---------------------------------------------------------- channel

    fn channel_page(&self) -> Element<'_, Message> {
        let content: Element<'_, Message> = match &self.channel {
            Remote::Idle | Remote::Loading => hh_ui::notice("Loading\u{2026}", None),
            Remote::Failed(error) => failure("This channel could not be loaded", error),
            Remote::Ready(page) => {
                let channel = &page.channel;
                let mut content = column![].spacing(14);
                // `.branded-page-header-banner`: the channel art, or room
                // for it while it downloads, so the page does not jump.
                if let Some(url) = page.banner_url.as_deref() {
                    let (width, height) = self.banner_size();
                    content = content.push(match self.image(url) {
                        Some(handle) => Element::from(
                            iced::widget::image(handle.clone())
                                .width(width)
                                .height(height)
                                .content_fit(iced::ContentFit::Cover),
                        ),
                        None => container(space())
                            .width(width)
                            .height(height)
                            .style(theme::fill(theme::input_border()))
                            .into(),
                    });
                }
                let tab = self.channel_tab;
                content = content
                    .push(watch::channel_header(watch::Channel {
                        name: &channel.name,
                        avatar: channel
                            .avatar_url
                            .as_deref()
                            .and_then(|url| self.image(url)),
                        subscribers: channel.subscribers.as_deref(),
                        subscribed: self.subscribed.contains(&channel.id),
                        on_subscribe: Message::SubscribePressed(channel.id.clone()),
                        notice: self.account_notice.as_deref(),
                    }))
                    .push(column![
                        watch::tab_strip([
                            ("Videos", tab == ChannelTab::Videos, Message::ChannelTab(ChannelTab::Videos)),
                            (
                                "Playlists",
                                tab == ChannelTab::Playlists,
                                Message::ChannelTab(ChannelTab::Playlists),
                            ),
                            ("About", tab == ChannelTab::About, Message::ChannelTab(ChannelTab::About)),
                        ]),
                        hh_ui::hairline(),
                    ])
                    .push(match tab {
                        ChannelTab::Videos => self.channel_videos(page),
                        ChannelTab::Playlists => self.channel_playlists(),
                        ChannelTab::About => self.channel_about(),
                    });
                hh_ui::card(content)
            }
        };
        self.padded(self.browse_width(), content)
    }

    /// The banner's size: the card's width, and a sixth or so of that.
    fn banner_size(&self) -> (f32, f32) {
        let width = self.browse_width() - 2.0 * theme::CARD_PADDING;
        (width, (width / BANNER_RATIO).round())
    }

    /// Where the Videos tab's grid starts, below the banner if there is one.
    fn channel_grid_top(&self) -> f32 {
        let banner = match &self.channel {
            Remote::Ready(ChannelPage {
                banner_url: Some(_), ..
            }) => self.banner_size().1 + 14.0,
            _ => 0.0,
        };
        CHANNEL_GRID_TOP + banner
    }

    fn channel_videos<'a>(&'a self, page: &'a ChannelPage) -> Element<'a, Message> {
        let mut content = column![].spacing(14);
        if page.uploads.videos.is_empty() {
            content = content.push(muted("This channel has no videos to show."));
        } else {
            content = content.push(self.video_grid(&page.uploads.videos, self.channel_grid_top()));
        }
        if let Some(more) = self.more_button(page.uploads.continuation.is_some()) {
            content = content.push(hh_ui::hairline()).push(more);
        }
        content.into()
    }

    fn channel_playlists(&self) -> Element<'_, Message> {
        let page = match &self.channel_playlists {
            Remote::Idle | Remote::Loading => return muted("Loading\u{2026}"),
            Remote::Failed(error) => {
                return muted(format!("The playlists could not be loaded: {error}"))
            }
            Remote::Ready(page) if page.playlists.is_empty() => {
                return muted("This channel has no playlists.")
            }
            Remote::Ready(page) => page,
        };
        let width = self.grid_item_width();
        let items = page.playlists.iter().map(|playlist| {
            lockup::grid(
                lockup::Video {
                    title: &playlist.title,
                    channel: "",
                    views: None,
                    published: None,
                    // The count sits where a video has its length.
                    duration: playlist.count.as_deref(),
                    description: None,
                    thumbnail: playlist
                        .thumbnail_url
                        .as_deref()
                        .and_then(|url| self.image(url)),
                    progress: None,
                },
                Message::Navigate(Route::Playlist(playlist.id.clone())),
                width,
            )
        });
        let mut content = column![row(items).spacing(theme::GAP).wrap().vertical_spacing(ROW_GAP)]
            .spacing(14);
        if let Some(more) = self.more_button(page.continuation.is_some()) {
            content = content.push(hh_ui::hairline()).push(more);
        }
        content.into()
    }

    fn channel_about(&self) -> Element<'_, Message> {
        let about = match &self.channel_about {
            Remote::Idle | Remote::Loading => return muted("Loading\u{2026}"),
            Remote::Failed(error) => return muted(format!("About could not be loaded: {error}")),
            Remote::Ready(about) => about,
        };
        let heading = |label: &'static str| text(label).size(13).font(theme::FONT_BOLD).color(theme::text_strong());

        let mut main = column![].spacing(10).width(Length::Fill);
        if let Some(description) = &about.description {
            main = main.push(heading("Description")).push(
                text(description.trim())
                    .size(13)
                    .line_height(1.5)
                    .color(theme::text_color()),
            );
        }
        if !about.links.is_empty() {
            let links = about.links.iter().map(|link| {
                row![
                    button(text(link.title.as_str()).size(13).color(theme::link()))
                        .padding(0)
                        .style(theme::button_bare(theme::link()))
                        .on_press(Message::OpenLink(format!("https://{}", link.url))),
                    text(link.url.as_str()).size(11).color(theme::text_muted()),
                ]
                .spacing(8)
                .align_y(iced::Center)
                .into()
            });
            main = main
                .push(space().height(6))
                .push(heading("Links"))
                .push(column(links).spacing(6));
        }

        let mut stats = column![heading("Stats")].spacing(8).width(240);
        for fact in [
            &about.joined,
            &about.subscribers,
            &about.videos,
            &about.views,
            &about.country,
            &about.url,
        ]
        .into_iter()
        .flatten()
        {
            stats = stats
                .push(hh_ui::hairline())
                .push(text(fact.as_str()).size(12).color(theme::text_color()));
        }
        row![main, stats].spacing(30).into()
    }

    // ---------------------------------------------------------- playlist

    fn playlist_page(&self) -> Element<'_, Message> {
        let width = self.search_width();
        let content: Element<'_, Message> = match &self.playlist {
            Remote::Idle | Remote::Loading => hh_ui::notice("Loading\u{2026}", None),
            Remote::Failed(error) => failure("This playlist could not be loaded", error),
            Remote::Ready(page) => {
                let videos = &page.videos.videos;
                let first = videos.first();
                let (cover_width, cover_height) = theme::TILE_THUMB;
                let cover = lockup::thumbnail(
                    first.and_then(|video| self.image(&video.thumbnail_url())),
                    None,
                    None,
                    cover_width,
                    cover_height,
                );

                let mut details = column![text(page.title.as_str())
                    .size(20)
                    .font(theme::FONT_MEDIUM)
                    .color(theme::text_color())]
                .spacing(6)
                .width(Length::Fill);
                if let Some(channel) = &page.channel {
                    let by = button(text(format!("by {channel}")).size(12).color(theme::link()))
                        .padding(0)
                        .style(theme::button_bare(theme::link()));
                    details = details.push(match &page.channel_id {
                        Some(id) => by.on_press(Message::Navigate(Route::Channel(id.clone()))),
                        None => by,
                    });
                }
                let count = page.count.map(|count| match count {
                    1 => "1 video".to_owned(),
                    n => format!("{n} videos"),
                });
                let facts: Vec<&str> = [count.as_deref(), page.views.as_deref(), page.updated.as_deref()]
                    .into_iter()
                    .flatten()
                    .collect();
                details = details.push(muted(facts.join(" \u{2022} ")));
                if let Some(description) = &page.description {
                    let shown = hh_ui::fit::ellipsize(
                        description,
                        theme::FONT,
                        12.0,
                        1.4,
                        width - 2.0 * theme::CARD_PADDING - cover_width - 16.0,
                        3,
                    );
                    details = details.push(text(shown).size(12).line_height(1.4).color(theme::text_color()));
                }
                if first.is_some() {
                    details = details.push(
                        button(text("Play all").size(11).font(theme::FONT_BOLD))
                            .padding(Padding::from([7, 10]))
                            .style(theme::button_primary)
                            .on_press(Message::PlayPlaylist(0)),
                    );
                }

                // Only the rows near the screen are built: a playlist can
                // run to thousands of videos.
                let row_width = width - 2.0 * theme::CARD_PADDING;
                let (from, to) = self.list_band(videos.len(), PLAYLIST_LIST_TOP, PLAYLIST_PITCH);
                let mut list = column![space().height(from as f32 * PLAYLIST_PITCH)];
                for (index, video) in videos.iter().enumerate().take(to).skip(from) {
                    list = list.push(prefetch_on_hover(
                        container(lockup::playlist_row(
                            index + 1,
                            self.lockup(video),
                            Message::PlayPlaylist(index),
                            row_width,
                        ))
                        .height(PLAYLIST_PITCH),
                        &video.id,
                    ));
                }
                list = list.push(space().height((videos.len() - to) as f32 * PLAYLIST_PITCH));

                let mut content = column![
                    row![cover, details].spacing(16),
                    hh_ui::hairline(),
                    list,
                ]
                .spacing(14);
                if let Some(more) = self.more_button(page.videos.continuation.is_some()) {
                    content = content.push(hh_ui::hairline()).push(more);
                }
                hh_ui::card(content)
            }
        };
        self.padded(width, content)
    }

    // ------------------------------------------------------------ feeds

    /// Subscriptions or History: the account's videos, or why there are none.
    fn feed_page<'a>(&'a self, title: &'a str) -> Element<'a, Message> {
        let content: Element<'_, Message> = if !self.signed_in {
            hh_ui::card(
                column![
                    hh_ui::section_title(title),
                    text("Sign in to see this.")
                        .size(13)
                        .color(theme::text_muted()),
                    button(text("Sign in").size(11).font(theme::FONT_BOLD))
                        .padding(Padding::from([7, 10]))
                        .style(theme::button_primary)
                        .on_press(Message::Navigate(Route::SignIn)),
                ]
                .spacing(12),
            )
        } else {
            match &self.feed {
                Remote::Idle | Remote::Loading => hh_ui::notice("Loading\u{2026}", None),
                Remote::Failed(error) => failure("This could not be loaded", error),
                Remote::Ready(page) if page.videos.is_empty() && page.continuation.is_none() => {
                    hh_ui::notice("Nothing here yet.", None)
                }
                Remote::Ready(page) => {
                    let mut heading = row![hh_ui::section_title(title), space().width(Length::Fill)]
                        .align_y(iced::Alignment::Center);
                    // Top right of the subscriptions: every channel, to
                    // look through or unsubscribe from.
                    if self.route == Route::Subscriptions {
                        heading = heading.push(
                            button(text("All subscriptions").size(11).font(theme::FONT_BOLD))
                                .padding(Padding::from([2, 10]))
                                .style(theme::button_default)
                                .on_press(Message::Navigate(Route::SubscribedChannels)),
                        );
                    }
                    let mut content = column![
                        container(heading).height(HEADING_HEIGHT).center_y(HEADING_HEIGHT),
                        self.video_grid(&page.videos, CARD_GRID_TOP)
                    ]
                    .spacing(HEADING_GAP);
                    if let Some(more) = self.more_button(page.continuation.is_some()) {
                        content = content.push(more);
                    }
                    hh_ui::card(content)
                }
            }
        };
        self.padded(self.browse_width(), content)
    }

    /// Every channel the account subscribes to, A to Z: each one's picture
    /// and name (opening the channel) over its Subscribe button, which
    /// unsubscribes and, pressed again, subscribes once more.
    // The heading buttons are sized to fit the 20px heading row, which the
    // grids under it count on.
    fn subscribed_channels_page(&self) -> Element<'_, Message> {
        const TITLE: &str = "All subscriptions";
        let content: Element<'_, Message> = if !self.signed_in {
            hh_ui::card(
                column![
                    hh_ui::section_title(TITLE),
                    text("Sign in to see this.").size(13).color(theme::text_muted()),
                    button(text("Sign in").size(11).font(theme::FONT_BOLD))
                        .padding(Padding::from([7, 10]))
                        .style(theme::button_primary)
                        .on_press(Message::Navigate(Route::SignIn)),
                ]
                .spacing(12),
            )
        } else {
            match &self.subscribed_channels {
                Remote::Idle | Remote::Loading => hh_ui::notice("Loading\u{2026}", None),
                Remote::Failed(error) => failure("Your subscriptions could not be loaded", error),
                Remote::Ready(channels) if channels.is_empty() => {
                    hh_ui::notice("You are not subscribed to any channels yet.", None)
                }
                Remote::Ready(channels) => {
                    let heading = row![
                        hh_ui::section_title(TITLE),
                        text(format!("{} channels", channels.len()))
                            .size(12)
                            .color(theme::text_muted()),
                        space().width(Length::Fill),
                        button(text("Back to videos").size(11).font(theme::FONT_BOLD))
                            .padding(Padding::from([2, 10]))
                            .style(theme::button_default)
                            .on_press(Message::Navigate(Route::Subscriptions)),
                    ]
                    .spacing(10)
                    .align_y(iced::Alignment::Center);
                    let mut content = column![
                        container(heading).height(HEADING_HEIGHT).center_y(HEADING_HEIGHT)
                    ]
                    .spacing(HEADING_GAP);
                    if let Some(notice) = &self.account_notice {
                        content = content
                            .push(text(notice.as_str()).size(12).color(theme::text_muted()));
                    }
                    hh_ui::card(content.push(if self.settings.channel_rows {
                        self.channel_rows(channels)
                    } else {
                        self.channel_grid(channels)
                    }))
                }
            }
        };
        self.padded(self.browse_width(), content)
    }

    /// The channels of the All subscriptions page on or near the screen, by
    /// index, in either layout.
    pub(crate) fn visible_channels(&self, count: usize) -> std::ops::Range<usize> {
        let (per_row, pitch) = if self.settings.channel_rows {
            (1, CHANNEL_ROW_PITCH)
        } else {
            (self.channel_grid_columns(), CHANNEL_TILE_HEIGHT + CHANNEL_GRID_GAP)
        };
        let (from, to) = self.band();
        let row = |y: f32| ((y - CARD_GRID_TOP) / pitch).max(0.0) as usize;
        (row(from) * per_row).min(count)..((row(to) + 1) * per_row).min(count)
    }

    /// Channel boxes side by side in the grid.
    fn channel_grid_columns(&self) -> usize {
        let room = self.grid_room().max(CHANNEL_TILE);
        (((room + theme::GAP) / (CHANNEL_TILE + theme::GAP)).floor() as usize).max(1)
    }

    /// One channel per row, as YouTube's own channel list lays them out:
    /// the picture, then the name, handle, subscriber count and the start
    /// of the description, then the Subscribe button at the far end.
    fn channel_rows<'a>(&'a self, channels: &'a [ChannelSummary]) -> Element<'a, Message> {
        const AVATAR: f32 = CHANNEL_ROW_AVATAR;
        // Round pictures in the modern look, as FreeTube draws them.
        let corner = if theme::is_modern() { AVATAR / 2.0 } else { 0.0 };
        let mut list = column![].spacing(CHANNEL_ROW_PITCH - AVATAR);
        for channel in channels {
            let open = Message::Navigate(Route::Channel(channel.id.clone()));
            let avatar: Element<'_, Message> = match channel
                .avatar_url
                .as_deref()
                .and_then(|url| self.image(url))
            {
                Some(handle) => iced::widget::image(handle.clone())
                    .width(AVATAR)
                    .height(AVATAR)
                    .border_radius(corner)
                    .into(),
                None => container(space())
                    .width(AVATAR)
                    .height(AVATAR)
                    .style(move |theme: &iced::Theme| {
                        let mut style = theme::fill(theme::thumb_placeholder())(theme);
                        style.border = iced::border::rounded(corner);
                        style
                    })
                    .into(),
            };
            let avatar = button(avatar)
                .padding(0)
                .style(theme::button_bare(theme::link()))
                .on_press(open.clone());
            let name = button(
                text(channel.name.as_str())
                    .size(17)
                    .font(theme::FONT_MEDIUM)
                    .color(theme::link())
                    .wrapping(iced::widget::text::Wrapping::None),
            )
            .padding(0)
            .style(theme::button_bare(theme::link()))
            .on_press(open);
            let meta: Vec<&str> = [channel.handle.as_deref(), channel.subscribers.as_deref()]
                .into_iter()
                .flatten()
                .collect();
            let mut details = column![name].spacing(5);
            if !meta.is_empty() {
                details = details.push(
                    text(meta.join(" \u{2022} "))
                        .size(12)
                        .color(theme::text_muted())
                        .wrapping(iced::widget::text::Wrapping::None),
                );
            }
            if let Some(Some(description)) = self.descriptions.get(&channel.id) {
                // Two lines of it, as the list shows.
                details = details.push(
                    container(text(description).size(12).color(theme::text_muted()))
                        .height(34)
                        .clip(true),
                );
            }
            list = list.push(
                row![
                    avatar,
                    container(details).width(Length::Fill).clip(true),
                    watch::subscribe_button(
                        None,
                        self.subscribed.contains(&channel.id),
                        Message::SubscribePressed(channel.id.clone()),
                    ),
                ]
                .spacing(20)
                .height(AVATAR)
                .align_y(iced::Alignment::Center),
            );
        }
        list.into()
    }

    /// Channels in rows as wide as the page allows.
    fn channel_grid<'a>(&'a self, channels: &'a [ChannelSummary]) -> Element<'a, Message> {
        const AVATAR: f32 = 88.0;
        let room = self.grid_room().max(CHANNEL_TILE);
        let columns = self.channel_grid_columns();
        let width = (room - (columns - 1) as f32 * theme::GAP) / columns as f32;
        // Round pictures in the modern look, as FreeTube draws them.
        let corner = if theme::is_modern() { AVATAR / 2.0 } else { 0.0 };

        let tile = |channel: &'a ChannelSummary| -> Element<'a, Message> {
            let avatar: Element<'a, Message> = match channel
                .avatar_url
                .as_deref()
                .and_then(|url| self.image(url))
            {
                Some(handle) => iced::widget::image(handle.clone())
                    .width(AVATAR)
                    .height(AVATAR)
                    .border_radius(corner)
                    .into(),
                None => container(space())
                    .width(AVATAR)
                    .height(AVATAR)
                    .style(move |theme: &iced::Theme| {
                        let mut style = theme::fill(theme::thumb_placeholder())(theme);
                        style.border = iced::border::rounded(corner);
                        style
                    })
                    .into(),
            };
            let name = container(
                text(channel.name.as_str())
                    .size(13)
                    .font(theme::FONT_MEDIUM)
                    .color(theme::link())
                    .center()
                    // One line, so every button in a row sits level.
                    .wrapping(iced::widget::text::Wrapping::None),
            )
            .width(width)
            .center_x(width)
            .clip(true);
            let open = button(column![container(avatar).center_x(width), name].spacing(8))
                .padding(0)
                .style(theme::button_bare(theme::link()))
                .on_press(Message::Navigate(Route::Channel(channel.id.clone())));
            column![
                open,
                container(watch::subscribe_button(
                    None,
                    self.subscribed.contains(&channel.id),
                    Message::SubscribePressed(channel.id.clone()),
                ))
                .center_x(width),
            ]
            .spacing(6)
            .width(width)
            .height(CHANNEL_TILE_HEIGHT)
            .into()
        };

        let mut grid = column![].spacing(CHANNEL_GRID_GAP);
        for chunk in channels.chunks(columns) {
            grid = grid.push(row(chunk.iter().map(tile)).spacing(theme::GAP));
        }
        grid.into()
    }

    // --------------------------------------------------------- settings

    /// The cache: thumbnails and channel pictures kept on disk (how much,
    /// for how long, emptied on closing or now), pictures kept in memory,
    /// and what it holds at the moment.
    fn cache_settings(&self) -> Element<'_, Message> {
        use crate::settings::{CACHE_DAYS, CACHE_SIZES_MB, MEMORY_IMAGES};
        fn choice(label: String, on: bool, message: Message) -> Element<'static, Message> {
            button(text(label).size(13).font(if on { theme::FONT_BOLD } else { theme::FONT }))
                .padding(Padding::from([7, 14]))
                .style(if on {
                    theme::button_primary
                } else {
                    theme::button_default
                })
                .on_press(message)
                .into()
        }
        let heading = |title: &'static str, detail: &'static str| {
            column![
                text(title).size(13).font(theme::FONT_MEDIUM).color(theme::text_strong()),
                text(detail).size(12).color(theme::text_muted()),
            ]
            .spacing(2)
        };
        let limits = self.settings.cache_limits();

        let mut sizes = row![].spacing(8);
        for mb in CACHE_SIZES_MB {
            let label = match mb {
                0 => "Off".to_owned(),
                mb if mb >= 1000 => format!("{} GB", mb / 1000),
                mb => format!("{mb} MB"),
            };
            sizes = sizes.push(choice(label, mb == limits.megabytes, Message::SetCacheMegabytes(mb)));
        }
        let mut ages = row![].spacing(8);
        for days in CACHE_DAYS {
            let label = match days {
                0 => "Never".to_owned(),
                1 => "1 day".to_owned(),
                days => format!("{days} days"),
            };
            let message = Message::SetCacheDays(days);
            ages = ages.push(if limits.enabled() {
                choice(label, days == limits.days, message)
            } else {
                // Nothing on disk to drop.
                button(text(label).size(13))
                    .padding(Padding::from([7, 14]))
                    .style(theme::button_default)
                    .into()
            });
        }
        let wanted = self.settings.memory_images();
        let mut memory = row![].spacing(8);
        for count in MEMORY_IMAGES {
            memory = memory.push(choice(
                format!("{count}"),
                count == wanted,
                Message::SetMemoryImages(count),
            ));
        }

        let usage = match self.cache_usage {
            Some(usage) => format!(
                "Holding {} in {} pictures, and {} channel descriptions.",
                format_bytes(usage.bytes),
                usage.files,
                self.descriptions.len()
            ),
            None => "Measuring\u{2026}".to_owned(),
        };
        let clear = row![
            button(text("Clear cache now").size(12).font(theme::FONT_BOLD))
                .padding(Padding::from([7, 14]))
                .style(theme::button_default)
                .on_press(Message::ClearCache),
            text(usage).size(12).color(theme::text_muted()),
        ]
        .spacing(12)
        .align_y(iced::Center);

        column![
            text("Cache").size(14).font(theme::FONT_MEDIUM).color(theme::text_strong()),
            text("Thumbnails and channel pictures are kept on disk, so pages you have seen before draw without downloading them again.")
                .size(12)
                .color(theme::text_muted()),
            heading("Disk space", "The most the cache may use. The least recently used pictures go first when it is full."),
            sizes.wrap(),
            heading("Remove pictures unused for", "Older ones are dropped even when there is room."),
            ages.wrap(),
            iced::widget::checkbox(self.settings.cache_clear_on_exit)
                .label("Clear the cache whenever Hitchhiker closes")
                .size(14)
                .text_size(13)
                .on_toggle(|_| Message::ToggleClearCacheOnExit),
            heading("Pictures kept in memory", "More makes going back to a page faster, at the cost of memory."),
            memory.wrap(),
            clear,
        ]
        .spacing(8)
        .into()
    }

    /// The look, colour scheme, interface size and side bar choices.
    fn settings_page(&self) -> Element<'_, Message> {
        fn choice(label: &str, on: bool, message: Message) -> Element<'_, Message> {
            button(
                text(label)
                    .size(13)
                    .font(if on { theme::FONT_BOLD } else { theme::FONT }),
            )
            .padding(Padding::from([7, 14]))
            .style(if on {
                theme::button_primary
            } else {
                theme::button_default
            })
            .on_press(message)
            .into()
        }
        fn group<'a>(
            title: &'a str,
            detail: &'a str,
            choices: impl Into<Element<'a, Message>>,
        ) -> Element<'a, Message> {
            column![
                text(title)
                    .size(14)
                    .font(theme::FONT_MEDIUM)
                    .color(theme::text_strong()),
                text(detail).size(12).color(theme::text_muted()),
                choices.into(),
            ]
            .spacing(8)
            .into()
        }
        let skin = theme::skin();
        let mut looks = row![].spacing(8);
        for option in theme::Skin::ALL {
            looks = looks.push(choice(option.label(), option == skin, Message::SetSkin(option)));
        }
        let dark = theme::is_dark();
        let scheme = row![
            choice("Light", !dark, Message::SetDark(false)),
            choice("Dark", dark, Message::SetDark(true)),
        ]
        .spacing(8);
        let size = row![
            choice("Smaller", false, Message::Zoom(Zoom::Out)),
            choice("Default", false, Message::Zoom(Zoom::Reset)),
            choice("Larger", false, Message::Zoom(Zoom::In)),
            text(format!("{:.0}%", self.scale_factor() * 100.0))
                .size(13)
                .color(theme::text_muted()),
        ]
        .spacing(8)
        .align_y(iced::Center);

        let channel_view = row![
            choice("Boxes", !self.settings.channel_rows, Message::SetChannelRows(false)),
            choice("Rows", self.settings.channel_rows, Message::SetChannelRows(true)),
        ]
        .spacing(8);

        let wanted = self.settings.quality.unwrap_or(crate::settings::DEFAULT_QUALITY);
        let mut qualities = row![].spacing(8);
        for height in crate::settings::QUALITIES {
            let label = match height {
                2160 => "2160p (4K)",
                1440 => "1440p",
                1080 => "1080p",
                720 => "720p",
                480 => "480p",
                360 => "360p",
                240 => "240p",
                _ => "144p",
            };
            qualities = qualities.push(choice(
                label,
                height == wanted,
                Message::SetQuality(height),
            ));
        }

        let mut content = column![
            hh_ui::section_title("Settings"),
            group(
                "Look",
                "Hitchhiker's 2013–2014 layout, or a flat modern one with a side bar.",
                looks
            ),
            group("Theme", "Colour scheme for either look.", scheme),
            group("Interface size", "Also Ctrl+plus and Ctrl+minus.", size),
            group(
                "Subscribed channels",
                "How All subscriptions shows your channels: boxes in a grid, or one row each with the handle, subscriber count and description.",
                channel_view,
            ),
            group(
                "Playback",
                "What happens when a video ends. A playlist always goes on to its next video.",
                iced::widget::checkbox(self.settings.autoplay)
                    .label("Autoplay the first Up Next video")
                    .size(14)
                    .text_size(13)
                    .on_toggle(|_| Message::ToggleAutoplay),
            ),
            group(
                "Preferred quality",
                "Videos start at this resolution, or the closest lower one offered. The player's quality menu still switches any video.",
                qualities.wrap(),
            ),
            self.cache_settings(),
        ]
        .spacing(24);
        let s = &self.settings;
        let mut categories = column![].spacing(6);
        for (key, label) in hh_api::community::CATEGORIES {
            let on = s.sponsorblock_categories.iter().any(|c| c == key);
            categories = categories.push(
                iced::widget::checkbox(on)
                    .label(label)
                    .size(14)
                    .text_size(13)
                    .on_toggle_maybe(s.sponsorblock.then_some(move |_| {
                        Message::ToggleSponsorCategory(key)
                    })),
            );
        }
        let services = column![
            service(
                "Return YouTube Dislike",
                "Estimated dislike counts on watch pages (returnyoutubedislikeapi.com; gets the video id).",
                s.dislikes,
                Message::ToggleDislikes,
            ),
            service(
                "SponsorBlock",
                "Skips sponsor reads and other segments people marked, and shows them on the seek bar (sponsor.ajay.app; asked by a hash prefix, not the video id).",
                s.sponsorblock,
                Message::ToggleSponsorBlock,
            ),
            container(categories).padding(Padding {
                left: 28.0,
                ..Padding::ZERO
            }),
            service(
                "DeArrow",
                "Replaces clickbait video titles with ones people wrote (sponsor.ajay.app; asked by a hash prefix).",
                s.dearrow,
                Message::ToggleDeArrow,
            ),
        ]
        .spacing(12);
        content = content.push(group(
            "Third-party services",
            "Community projects outside YouTube. Off until switched on; each sends requests to its own server.",
            services,
        ));
        if skin == theme::Skin::Modern {
            let collapsed = theme::nav_collapsed();
            content = content.push(group(
                "Side bar",
                "The menu button at the top left switches this too.",
                row![
                    choice("Full", !collapsed, Message::SetNavCollapsed(false)),
                    choice("Icons only", collapsed, Message::SetNavCollapsed(true)),
                ]
                .spacing(8),
            ));
        }
        self.padded(self.browse_width(), hh_ui::card(content))
    }

    // ---------------------------------------------------------- sign in

    fn sign_in_page(&self) -> Element<'_, Message> {
        let muted = |line: &'static str| {
            text(line)
                .size(13)
                .line_height(1.4)
                .color(theme::text_muted())
        };
        let mut content = column![hh_ui::section_title("Sign in")].spacing(14);
        match &self.sign_in {
            SignIn::Idle | SignIn::Requesting => {
                content = content.push(muted("Asking Google for a sign-in code\u{2026}"));
            }
            SignIn::Failed(error) => {
                content = content
                    .push(
                        text("Signing in did not work.")
                            .size(13)
                            .color(theme::text_strong()),
                    )
                    .push(text(error.as_str()).size(12).color(theme::text_muted()))
                    .push(
                        button(text("Try again").size(11).font(theme::FONT_MEDIUM))
                            .padding(Padding::from([7, 10]))
                            .style(theme::button_default)
                            .on_press(Message::Retry),
                    );
            }
            SignIn::Waiting(code) => {
                // The code is what the eye has to find: large, spaced, alone.
                let code_box = container(
                    text(code.code.as_str())
                        .size(30)
                        .font(theme::FONT_BOLD)
                        .color(theme::text_color()),
                )
                .padding(Padding::from([10, 18]))
                .style(|_| container::Style {
                    background: Some(theme::raised().into()),
                    border: iced::Border {
                        color: theme::input_border(),
                        width: 1.0,
                        radius: 2.0.into(),
                    },
                    ..container::Style::default()
                });
                content = content
                    .push(muted("1. In a web browser, on this or any other device, open"))
                    .push(
                        text(code.url.as_str())
                            .size(16)
                            .font(theme::FONT_MEDIUM)
                            .color(theme::link()),
                    )
                    .push(muted("2. Enter this code there and approve the request:"))
                    .push(code_box)
                    .push(muted(
                        "This page moves on by itself once Google confirms. The code \
                         stops working after a few minutes.",
                    ))
                    .push(muted(
                        "Your password is typed into Google's page only; this application \
                         never sees it. Google will name the request \u{201c}YouTube on TV\u{201d}, \
                         which is the kind of sign-in this is.",
                    ));
            }
        }
        content = content.push(
            button(text("Cancel").size(11).font(theme::FONT_MEDIUM))
                .padding(Padding::from([7, 10]))
                .style(theme::button_default)
                .on_press(Message::Navigate(Route::Home)),
        );
        self.padded(self.browse_width().min(620.0), hh_ui::card(content))
    }

    /// The subtitle menu: "Off", then the video's languages.
    fn caption_entries(&self) -> Vec<controls::MenuEntry<'_, Message>> {
        let state = &self.watch_state;
        let mut entries = vec![controls::MenuEntry {
            label: "Off".into(),
            selected: !state.captions_on,
            on_press: Some(Message::SelectCaptions(None)),
        }];
        let status = |label: &'static str| controls::MenuEntry {
            label: label.into(),
            selected: false,
            on_press: None,
        };
        match &state.caption_tracks {
            Remote::Idle | Remote::Loading => entries.push(status("Loading\u{2026}")),
            Remote::Failed(_) => entries.push(status("Could not load the list")),
            Remote::Ready(tracks) if tracks.is_empty() => entries.push(status("None available")),
            Remote::Ready(tracks) => {
                // A language can be listed twice (written and automatic);
                // the first one is what asking for the language returns.
                let mut seen = Vec::new();
                for track in tracks {
                    if seen.contains(&&track.language) {
                        continue;
                    }
                    seen.push(&track.language);
                    entries.push(controls::MenuEntry {
                        label: track.name.as_str().into(),
                        selected: state.captions_on
                            && state.caption_language.as_deref() == Some(track.language.as_str()),
                        on_press: Some(Message::SelectCaptions(Some(track.language.clone()))),
                    });
                }
            }
        }
        entries
    }

    /// `#watch-discussion`: the comments, or nothing on a live stream (its
    /// discussion is the chat next to the player).
    fn discussion(&self) -> Option<Element<'_, Message>> {
        let state = match &self.watch_state.comments {
            Remote::Idle => return None,
            Remote::Loading => watch::Comments::Loading,
            Remote::Failed(reason) => watch::Comments::Unavailable(reason),
            Remote::Ready(page) => watch::Comments::Ready {
                total: page.total.as_deref(),
                comments: page
                    .comments
                    .iter()
                    .enumerate()
                    .map(|(index, c)| {
                        let toggle = Message::ToggleReplies(index);
                        let replies = match self.watch_state.replies.get(&index) {
                            _ if c.replies.is_none() => watch::Replies::None,
                            None | Some(Replies { shown: false, .. }) => watch::Replies::Hidden {
                                count: c.reply_count,
                                on_show: toggle,
                            },
                            Some(Replies { comments, .. }) => match comments {
                                Remote::Idle | Remote::Loading => watch::Replies::Loading,
                                Remote::Failed(_) => watch::Replies::Failed { on_retry: toggle },
                                Remote::Ready(replies) => watch::Replies::Shown {
                                    comments: replies
                                        .iter()
                                        .map(|r| self.comment(r, watch::Replies::None))
                                        .collect(),
                                    on_hide: toggle,
                                },
                            },
                        };
                        self.comment(c, replies)
                    })
                    .collect(),
                on_more: page.continuation.is_some().then_some(Message::MoreComments),
                loading_more: self.watch_state.comments_loading_more,
            },
        };
        Some(watch::comments(state))
    }

    fn comment<'a>(
        &'a self,
        c: &'a hh_api::Comment,
        replies: watch::Replies<'a, Message>,
    ) -> watch::Comment<'a, Message> {
        watch::Comment {
            author: &c.author,
            avatar: c.avatar_url.as_deref().and_then(|url| self.image(url)),
            text: &c.text,
            published: c.published.as_deref(),
            likes: c.likes.as_deref(),
            pinned: c.pinned,
            by_uploader: c.by_uploader,
            replies,
        }
    }

    fn live_chat(&self) -> Option<Element<'_, Message>> {
        let status = match &self.watch_state.chat_status {
            ChatStatus::None => return None,
            ChatStatus::Connecting => Some("Connecting to chat\u{2026}"),
            ChatStatus::Unavailable(reason) => Some(reason.as_str()),
            ChatStatus::Ended => Some("The chat has ended."),
            ChatStatus::Live => None,
        };
        let lines = self
            .watch_state
            .chat
            .iter()
            .map(|message| watch::ChatLine {
                author: &message.author,
                text: &message.text,
                amount: message.amount.as_deref(),
                staff: message.staff,
                notice: message.kind == ChatKind::System,
            })
            .collect();
        Some(watch::live_chat(lines, status))
    }

    /// `.player-width`: the large player when it fits next to the sidebar.
    /// The playlist being played through: its title, where in it this
    /// video is, and the videos around it.
    fn queue_panel(&self) -> Option<Element<'_, Message>> {
        /// Rows shown: a couple before the current video, the rest after.
        const BEFORE: usize = 2;
        const SHOWN: usize = 8;
        let queue = self.queue.as_ref()?;
        let total = queue.videos.len();
        let heading = row![
            column![
                text(queue.title.as_str())
                    .size(14)
                    .font(theme::FONT_BOLD)
                    .color(theme::text_strong()),
                text(format!(
                    "{} / {}",
                    queue.index + 1,
                    queue.count.map_or(total, |count| count as usize).max(total)
                ))
                .size(11)
                .color(theme::text_muted()),
            ]
            .spacing(2)
            .width(Length::Fill),
            button(text("\u{2715}").size(13))
                .padding(Padding::from([2, 6]))
                .style(theme::button_bare(theme::text_muted()))
                .on_press(Message::ClearQueue),
        ]
        .align_y(iced::Center);
        let row_width = theme::SIDEBAR_WIDTH - 2.0 * theme::CARD_PADDING;
        let from = queue.index.saturating_sub(BEFORE);
        let mut list = column![heading].spacing(6);
        for (index, video) in queue.videos.iter().enumerate().skip(from).take(SHOWN) {
            let row = prefetch_on_hover(
                lockup::playlist_row(index + 1, self.lockup(video), Message::QueueJump(index), row_width),
                &video.id,
            );
            list = list.push(if index == queue.index {
                container(row)
                    .style(theme::fill(theme::raised()))
                    .into()
            } else {
                row
            });
        }
        Some(hh_ui::card(list))
    }

    /// Return YouTube Dislike's counts, when switched on and in.
    fn community_votes(&self) -> Option<hh_api::community::Votes> {
        self.watch_state.votes.filter(|_| self.settings.dislikes)
    }

    fn player_size(&self) -> (f32, f32) {
        let available = self.available_width() - theme::GAP - flush_left();
        if theme::is_modern() {
            // The modern watch page's player takes whatever the related
            // column leaves, as wide as a 1080p picture at most.
            let width = (available - theme::GAP - theme::SIDEBAR_WIDTH)
                .clamp(theme::PLAYER_SMALL.0, 1280.0)
                .floor();
            return (width, (width * 9.0 / 16.0).round());
        }
        let needed = theme::PLAYER_LARGE.0 + theme::GAP + theme::SIDEBAR_WIDTH;
        if available >= needed {
            theme::PLAYER_LARGE
        } else {
            theme::PLAYER_SMALL
        }
    }

    fn lockup<'a>(&'a self, video: &'a VideoSummary) -> lockup::Video<'a> {
        lockup::Video {
            title: &video.title,
            channel: &video.channel,
            views: video.views.as_deref(),
            published: video.published.as_deref(),
            duration: if video.is_live {
                Some("LIVE")
            } else {
                video.duration.as_deref()
            },
            description: video.description.as_deref(),
            thumbnail: self.image(&video.thumbnail_url()),
            progress: self.progress.fraction(&video.id),
        }
    }
}

/// Distance from one playlist row to the next.
const PLAYLIST_PITCH: f32 = lockup::PLAYLIST_ROW_HEIGHT + 10.0;

/// A line of muted text, for a part of a page with nothing (yet) to show.
/// How long "Skipped: Sponsor" stays over the video.
const SKIP_NOTICE: std::time::Duration = std::time::Duration::from_secs(3);

/// A third-party service's switch in Settings, with what it does.
fn service<'a>(
    name: &'a str,
    detail: &'a str,
    on: bool,
    toggle: Message,
) -> Element<'a, Message> {
    column![
        iced::widget::checkbox(on)
            .label(name)
            .size(16)
            .text_size(14)
            .font(theme::FONT_MEDIUM)
            .on_toggle(move |_| toggle.clone()),
        container(text(detail).size(12).color(theme::text_muted())).padding(Padding {
            left: 28.0,
            ..Padding::ZERO
        }),
    ]
    .spacing(4)
    .into()
}

/// `element`, a video's lockup, set to fetch the video's streams ahead
/// once the pointer rests on it (see `Message::VideoHovered`).
fn prefetch_on_hover<'a>(
    element: impl Into<Element<'a, Message>>,
    id: &str,
) -> Element<'a, Message> {
    iced::widget::mouse_area(element)
        .on_enter(Message::VideoHovered(id.to_owned()))
        .on_exit(Message::VideoUnhovered(id.to_owned()))
        .into()
}

/// Gap between the side bar and a page that sets no padding of its own:
/// Hitchhiker's watch page sits against the guide, the modern one does not.
fn flush_left() -> f32 {
    if theme::is_modern() {
        16.0
    } else {
        0.0
    }
}

/// The modern side bar's icon for a "Best of" topic.
fn topic_icon(topic: &str) -> Icon {
    match topic {
        "Music" => Icon::Music,
        "Sports" => Icon::Sports,
        "Gaming" => Icon::Gaming,
        "News" => Icon::News,
        "Live" => Icon::Live,
        _ => Icon::Search,
    }
}

fn muted<'a>(line: impl text::IntoFragment<'a>) -> Element<'a, Message> {
    text(line).size(13).color(theme::text_muted()).into()
}

/// An error card with a retry button.
fn failure<'a>(headline: &'a str, error: &'a str) -> Element<'a, Message> {
    hh_ui::card(
        container(
            column![
                text(headline).size(15).color(theme::text_strong()),
                text(error).size(12).color(theme::text_muted()),
                button(text("Try again").size(11).font(theme::FONT_MEDIUM))
                    .padding(Padding::from([7, 10]))
                    .style(theme::button_default)
                    .on_press(Message::Retry),
            ]
            .spacing(10)
            .align_x(iced::Center),
        )
        .center_x(Length::Fill)
        .padding(30),
    )
}

/// `1234567` -> `"1.2 MB"`.
fn format_bytes(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1000.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else if mb >= 10.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{mb:.1} MB")
    }
}

/// The videos of grid rows `first..last`, `columns` to a row. Rows past
/// the end give nothing: the last row may be partial, and a band below it
/// (a scroll position left from before a navigation or a resize) used to
/// slice past the end of the list and panic.
fn grid_rows<T>(videos: &[T], columns: usize, first: usize, last: usize) -> &[T] {
    let start = first.saturating_mul(columns).min(videos.len());
    let end = last.saturating_mul(columns).min(videos.len()).max(start);
    &videos[start..end]
}

#[cfg(test)]
mod grid_tests {
    use super::grid_rows;

    #[test]
    fn rows_past_a_partial_last_row_are_empty() {
        let videos = [1, 2, 3, 4, 5];
        assert_eq!(grid_rows(&videos, 3, 0, 1), &[1, 2, 3]);
        assert_eq!(grid_rows(&videos, 3, 1, 2), &[4, 5]);
        // The band below the grid: rows 2.. of a 2-row grid.
        assert!(grid_rows(&videos, 3, 2, 2).is_empty());
        assert!(grid_rows(&videos, 3, 2, 5).is_empty());
    }
}
