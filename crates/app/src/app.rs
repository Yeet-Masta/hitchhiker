//! Application state, messages and the update loop.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use iced::widget::{image, operation, scrollable};
use iced::{Subscription, Task};

use hh_api::{
    ApiError, CaptionTrack, Captions, ChannelAbout, ChannelPage, ChatBatch, ChatMessage, Client, Comment,
    ChannelSummary, CommentsPage, FeedPage, HomePage, PlaylistPage, PlaylistsPage, SearchOptions, SignInCode, Storyboard, StreamKind, StreamOption, VideoPage, VideoSummary,
    WatchPage,
};
use hh_player::{
    Capabilities, MediaSource, PlaybackState, PlayerEvent, SurfaceEvent, VideoBackend,
};

use crate::options::Options;
use crate::settings::{self, Settings};

pub const APP_NAME: &str = "Hitchhiker";

/// Id of the page scroller, so navigation can jump back to the top.
pub const PAGE_SCROLL_ID: &str = "page";

/// Chat messages kept on screen; older ones scroll away for good.
const CHAT_LIMIT: usize = 300;
/// Subtitle language the `c` key starts with.
const DEFAULT_CAPTION_LANGUAGE: &str = "en";
/// What the left/right and up/down arrow keys change per press.
const SEEK_STEP: f64 = 5.0;
/// Completions shown under the search box.
const SUGGESTION_LIMIT: usize = 10;
/// What J and L jump by.
const JUMP_STEP: f64 = 10.0;
/// How often watch progress is noted and written while a video plays.
const PROGRESS_SAVE_INTERVAL: Duration = Duration::from_secs(10);
/// Pages kept in the back history.
const HISTORY_LIMIT: usize = 100;
/// How long the pointer rests on a video before its streams are fetched
/// ahead, how long those stay usable (YouTube's URLs last hours), and how
/// many videos' streams are kept.
const PREFETCH_AFTER: Duration = Duration::from_millis(250);
const PREFETCH_FRESH: Duration = Duration::from_secs(30 * 60);
const PREFETCH_KEPT: usize = 24;
const VOLUME_STEP: f64 = 0.05;
/// How long the fullscreen controls stay after the mouse last moved.
const CONTROLS_LINGER: Duration = Duration::from_secs(3);
/// `--autoscroll`: how often the page moves, and from when.
const AUTOSCROLL_TICK: Duration = Duration::from_millis(16);
const AUTOSCROLL_FROM: Duration = Duration::from_secs(6);
/// How much one Ctrl +/- press changes the interface scale.
const ZOOM_STEP: f32 = 0.1;

/// Further pages of the recommended feed in a row that brought nothing new
/// before it stops asking: the topics have run dry.
const FEED_DRY_RUNS: u8 = 4;
/// Channel descriptions asked for at once on the All subscriptions page.
const DESCRIPTION_REQUESTS: usize = 4;

/// Where the user is. Each variant maps to one Hitchhiker page template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// `feed.twig`
    Home,
    /// The endless run of recommended videos.
    Recommended,
    /// `results.twig`
    Search(String),
    /// `watch.twig`, by video id
    Watch(String),
    /// `channel.twig`, by channel id
    Channel(String),
    /// A playlist's page, by playlist id
    Playlist(String),
    /// The signed-in account's feeds.
    Subscriptions,
    /// Every channel the account subscribes to.
    SubscribedChannels,
    History,
    SignIn,
    /// The look, theme and size choices.
    Settings,
}

/// The tabs of a channel page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ChannelTab {
    #[default]
    Videos,
    Playlists,
    About,
}

/// A piece of remote data and where it is in its lifecycle.
#[derive(Debug, Clone, Default)]
pub enum Remote<T> {
    #[default]
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

#[derive(Debug, Clone)]
pub enum Message {
    Connected(Result<Client, ApiError>),
    Navigate(Route),
    /// Back and forward through the pages visited, as in a browser.
    Back,
    Forward,
    QueryChanged(String),
    SearchSubmitted,
    ToggleGuide,
    Retry,
    WindowResized(iced::Size),
    WindowOpened,
    /// Logical size of the screen the window opened on.
    MonitorSize(iced::window::Id, Option<iced::Size>),
    FitWindow(iced::window::Id, iced::Size),
    /// `--autoscroll`: move the page on a little.
    AutoScroll,
    /// `HH_PERF`: a frame was drawn.
    Frame(Instant),
    Zoom(Zoom),

    HomeLoaded(Result<HomePage, ApiError>),
    RecommendedLoaded(Result<FeedPage, ApiError>),
    RecommendedMoreLoaded(Result<FeedPage, ApiError>),
    /// Shelves for the end of the home page.
    HomeMoreLoaded(Result<HomePage, ApiError>),
    /// The page was scrolled; near the end, the next page of its list loads.
    PageScrolled(scrollable::Viewport),
    /// Query, whether this is a further page, and the page.
    SearchLoaded(String, bool, Result<VideoPage, ApiError>),
    RelatedLoaded(String, Result<VideoPage, ApiError>),
    ChannelLoaded(String, Box<Result<ChannelPage, ApiError>>),
    ChannelMoreLoaded(String, Result<VideoPage, ApiError>),
    ChannelTab(ChannelTab),
    /// Channel id, whether this is a further page, and the page.
    ChannelPlaylistsLoaded(String, bool, Result<PlaylistsPage, ApiError>),
    ChannelAboutLoaded(String, Result<ChannelAbout, ApiError>),
    PlaylistLoaded(String, Box<Result<PlaylistPage, ApiError>>),
    PlaylistMoreLoaded(String, Result<VideoPage, ApiError>),
    /// Open a web link in the system's browser.
    OpenLink(String),
    FeedLoaded(Route, Result<VideoPage, ApiError>),
    SubscribedChannelsLoaded(Result<Vec<ChannelSummary>, ApiError>),
    /// A further page of the Subscriptions or History list.
    FeedMoreLoaded(Route, Result<VideoPage, ApiError>),

    // Account
    /// The masthead's account button: sign in, or out.
    AccountPressed,
    SignInCodeReady(Result<SignInCode, ApiError>),
    SignedIn(Result<String, ApiError>),
    SessionRestored(Result<String, ApiError>),
    SignedOut,
    /// Subscribe to, or unsubscribe from, this channel id.
    SubscribePressed(String),
    SubscriptionChanged(String, bool, Result<(), ApiError>),
    WatchLoaded(String, Box<Result<WatchPage, ApiError>>),
    StreamsLoaded(String, Result<Vec<StreamOption>, ApiError>),
    ImageLoaded(String, Result<Vec<u8>, ApiError>),

    // Watch page
    ToggleDescription,
    /// A click on the picture.
    StageClicked,

    // Player
    Surface(SurfaceEvent),
    Tick,
    TogglePlayback,
    SeekPreview(f64),
    SeekCommit,
    VolumeChanged(f64),
    ToggleMute,
    /// Jump by this many seconds (negative is backwards).
    SeekBy(f64),
    /// Change the volume by this much of its range.
    VolumeBy(f64),
    /// Playback speed: set, or one step of `SPEEDS` up (`true`) or down.
    SetSpeed(f64),
    SpeedStep(bool),
    /// Seek to this fraction of the video (the number keys).
    SeekFraction(f64),
    /// The pointer moved over the seek bar (where, 0 to 1) or left it.
    SeekHover(Option<f32>),
    StoryboardLoaded(String, Result<Option<Storyboard>, ApiError>),
    /// Search: new filters (the results reload), and their panel.
    SearchFilter(SearchOptions),
    ToggleFilters,
    /// The window's close button: save, then quit.
    CloseRequested,
    /// Completions arrived for this text.
    SuggestionsLoaded(String, Result<Vec<String>, ApiError>),
    /// The mouse moved or clicked while in fullscreen.
    PointerActive,
    /// Open or close one of the player's pop-up menus.
    ToggleMenu(PlayerMenu),
    SelectQuality(usize),
    /// A subtitle language code, or `None` for "Off".
    SelectCaptions(Option<String>),
    CaptionTracksLoaded(String, Result<Vec<CaptionTrack>, ApiError>),
    ToggleTheme,
    SetDark(bool),
    SetSkin(hh_ui::theme::Skin),
    /// Narrow or widen the modern skin's side bar.
    ToggleNav,
    SetNavCollapsed(bool),
    /// Play the open playlist page's videos from this one on.
    PlayPlaylist(usize),
    /// Jump to this video of the queue.
    QueueJump(usize),
    /// Stop playing through the playlist.
    ClearQueue,
    ToggleAutoplay,
    /// The resolution videos start at, from the settings.
    SetQuality(u32),
    /// Show the All subscriptions page as rows (`true`) or boxes.
    SetChannelRows(bool),
    /// The disk cache's size in megabytes (0: off).
    SetCacheMegabytes(u32),
    /// Days an unused picture stays cached (0: no limit).
    SetCacheDays(u32),
    SetMemoryImages(usize),
    ToggleClearCacheOnExit,
    /// Empty the disk cache, the cached descriptions and the pictures in
    /// memory.
    ClearCache,
    /// What the disk cache holds now.
    CacheUsage(crate::cache::Usage),
    ChannelDescriptionLoaded(String, Result<Option<String>, ApiError>),
    /// YouTube's answer to adding a video to the account's watch history.
    MarkedWatched(String, Result<(), ApiError>),
    /// The queue's playlist ran out of fetched videos; here are more.
    QueueMoreLoaded(String, Result<VideoPage, ApiError>),
    /// Third-party services: switching them, and what they answered.
    ToggleDislikes,
    ToggleSponsorBlock,
    ToggleSponsorCategory(&'static str),
    ToggleDeArrow,
    VotesLoaded(String, Result<Option<hh_api::community::Votes>, ApiError>),
    SegmentsLoaded(String, Result<Vec<hh_api::community::Segment>, ApiError>),
    DeArrowLoaded(String, Result<Option<String>, ApiError>),
    AccountLoaded(Result<hh_api::Account, ApiError>),
    /// The pointer entered or left a video's lockup.
    VideoHovered(String),
    VideoUnhovered(String),
    /// A video stayed under the pointer long enough to fetch ahead.
    PrefetchDue(String),
    Prefetched(String, Result<Vec<StreamOption>, ApiError>),
    AccountPhotoLoaded(Result<Vec<u8>, ApiError>),
    VideoStateLoaded(String, Result<hh_api::VideoState, ApiError>),
    RatePressed(hh_api::Rating),
    RatingChanged(String, hh_api::Rating, Result<(), ApiError>),
    ToggleFullscreen,
    ExitFullscreen,
    ToggleCaptions,
    CaptionsLoaded(String, Result<Captions, ApiError>),
    /// Video id, whether this is a further page, and the page.
    CommentsLoaded(String, bool, Result<CommentsPage, ApiError>),
    MoreComments,
    /// Show or hide the replies of the comment at this index.
    ToggleReplies(usize),
    RepliesLoaded(String, usize, Result<Vec<Comment>, ApiError>),
    ChatStarted(String, Result<Option<String>, ApiError>),
    ChatPolled(String, Result<ChatBatch, ApiError>),

    ScreenshotTaken(iced::window::Screenshot),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerMenu {
    Quality,
    Captions,
    Speed,
}

/// The speeds the speed menu offers, as YouTube's does.
pub const SPEEDS: [f64; 8] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];

/// The replies under one comment.
#[derive(Debug, Clone)]
pub struct Replies {
    /// Hidden replies stay loaded, so showing them again is instant.
    pub shown: bool,
    pub comments: Remote<Vec<Comment>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zoom {
    In,
    Out,
    /// Back to the scale fitted to the screen.
    Reset,
}

/// Where a live stream's chat is in its lifecycle.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ChatStatus {
    /// Not a live stream.
    #[default]
    None,
    Connecting,
    Live,
    Ended,
    Unavailable(String),
}

/// Where signing in stands.
#[derive(Debug, Clone, Default)]
pub enum SignIn {
    #[default]
    Idle,
    /// Asking Google for a code.
    Requesting,
    /// Showing the code, waiting for the person to approve it.
    Waiting(SignInCode),
    Failed(String),
}

/// A playlist being played through, one video after another.
#[derive(Debug, Clone)]
pub struct Queue {
    pub playlist_id: String,
    pub title: String,
    pub videos: Vec<VideoSummary>,
    /// The playlist's further videos, not fetched yet.
    pub continuation: Option<String>,
    /// Which of `videos` is playing.
    pub index: usize,
    /// The playlist's length as YouTube gives it.
    pub count: Option<u32>,
}

/// State that only exists while a watch page is open.
#[derive(Debug, Default)]
pub struct WatchState {
    pub description_expanded: bool,
    /// What can be played, best first. Arrives separately from the page,
    /// usually before it.
    pub streams: Vec<StreamOption>,
    /// Index into `streams` of the stream being played.
    pub stream: usize,
    /// The player menu that is open, if any.
    pub menu: Option<PlayerMenu>,
    /// Streams that already failed, so fallback does not loop.
    pub failed_streams: Vec<usize>,
    /// Slider position while the user is dragging the seek bar.
    pub seek_preview: Option<f64>,
    /// Position to restore after switching streams.
    pub resume_at: Option<Duration>,
    /// The last error the player reported, shown over the stage.
    pub player_error: Option<String>,
    /// Whether the CC button is on, and the subtitles once fetched.
    pub captions_on: bool,
    pub captions: Remote<Captions>,
    /// Language of `captions`, and the languages there are to choose from.
    pub caption_language: Option<String>,
    pub caption_tracks: Remote<Vec<CaptionTrack>>,
    /// Replies by index of their comment in `comments`.
    pub replies: HashMap<usize, Replies>,
    pub comments: Remote<CommentsPage>,
    /// A further page of comments is on its way.
    pub comments_loading_more: bool,
    pub chat: Vec<ChatMessage>,
    pub chat_status: ChatStatus,
    /// The seek bar's preview frames, once fetched.
    pub storyboard: Option<Storyboard>,
    /// Where the pointer is over the seek bar, 0 to 1, while it is.
    pub seek_hover: Option<f32>,
    /// Return YouTube Dislike's counts, when that is switched on.
    pub votes: Option<hh_api::community::Votes>,
    /// SponsorBlock's segments to skip, and which of them were skipped.
    pub segments: Vec<hh_api::community::Segment>,
    pub skipped: Vec<usize>,
    /// What was skipped last and when, for the notice over the video.
    pub skip_notice: Option<(String, Instant)>,
    /// DeArrow's replacement for the title.
    pub dearrow_title: Option<String>,
    /// The account's like or dislike of the video, once known.
    pub rating: hh_api::Rating,
    /// Whether the account's rating was asked for already.
    pub rating_asked: bool,
}

pub struct App {
    pub client: Remote<Client>,
    pub route: Route,
    /// Pages to go back to, most recent last, each with where it was
    /// scrolled to; and the pages gone back from, for going forward again.
    pub back: Vec<(Route, f32)>,
    pub forward: Vec<(Route, f32)>,
    /// How far the current page is scrolled, kept for its history entry.
    pub scroll_y: f32,
    /// The query whose results `search` holds or is loading.
    shown_search: Option<String>,
    /// The search filters in force, and whether their panel is open.
    pub search_options: SearchOptions,
    pub filters_open: bool,
    /// Completions for what is typed in the search box, the one picked with
    /// the arrow keys, and the text they complete.
    pub suggestions: Vec<String>,
    pub suggestion: Option<usize>,
    typed: String,
    /// How far each video has been watched, saved now and then.
    pub progress: crate::progress::Progress,
    progress_saved: Instant,
    /// Settings changed but not written yet (the volume).
    settings_dirty: bool,
    pub query: String,
    pub guide_open: bool,
    pub window_width: f32,
    pub window_height: f32,
    pub fullscreen: bool,
    /// When the current route was opened; for the load-time log lines.
    opened: Instant,
    /// When the mouse last did something in fullscreen.
    pointer_active: Instant,
    /// Interface scale on top of the operating system's own.
    scale: f32,
    /// The scale fitted to the screen, once the screen's size is known.
    fitted_scale: f32,
    screen_known: bool,
    pub settings: Settings,

    pub home: Remote<HomePage>,
    pub recommended: Remote<FeedPage>,
    pub search: Remote<VideoPage>,
    pub channel: Remote<ChannelPage>,
    pub channel_tab: ChannelTab,
    /// Pages of the recommended feed in a row that added nothing.
    feed_dry_runs: u8,
    pub channel_playlists: Remote<PlaylistsPage>,
    pub channel_about: Remote<ChannelAbout>,
    pub playlist: Remote<PlaylistPage>,
    /// The playlist being played through, if one is.
    pub queue: Option<Queue>,
    /// Where to go once the current video has ended (the next one).
    autoplay_next: Option<Route>,
    /// The Subscriptions or History list, whichever route is open.
    pub feed: Remote<VideoPage>,
    /// The All subscriptions page: every channel the account subscribes to.
    pub subscribed_channels: Remote<Vec<ChannelSummary>>,
    /// Channel descriptions for the rows view, kept between runs.
    pub descriptions: crate::descriptions::Descriptions,
    /// Pictures kept on disk between runs; `None` without a cache folder.
    disk_cache: Option<crate::cache::DiskCache>,
    /// What the disk cache holds, as last measured, for the settings page.
    pub cache_usage: Option<crate::cache::Usage>,
    /// Channels whose descriptions are wanted next, rows on screen first;
    /// at most `DESCRIPTION_REQUESTS` are asked for at once.
    description_queue: std::collections::VecDeque<String>,
    descriptions_in_flight: HashSet<String>,
    /// A further page of the current route's list is on its way.
    pub loading_more: bool,

    pub signed_in: bool,
    pub sign_in: SignIn,
    /// Stops the wait for a sign-in approval when the page is left.
    sign_in_wait: Option<iced::task::Handle>,
    /// Channels subscribed to in this session. YouTube does not say whether
    /// an account already subscribes to a channel, so this is all we know.
    pub subscribed: HashSet<String>,
    /// A line under the Subscribe button: a prompt to sign in, or an error.
    pub account_notice: Option<String>,
    /// The video whose lockup is under the pointer.
    hovered: Option<String>,
    /// Streams fetched ahead for videos the pointer rested on, by video,
    /// with when they arrived; and the fetches under way.
    prefetched: HashMap<String, (Instant, Vec<StreamOption>)>,
    prefetching: HashSet<String>,
    /// Who is signed in, and their picture, once YouTube said.
    pub account: Option<hh_api::Account>,
    pub account_photo: Option<image::Handle>,
    pub watch: Remote<WatchPage>,
    pub watch_state: WatchState,

    /// Thumbnails and avatars by URL. `None` while loading or after a failure.
    pub images: HashMap<String, Option<image::Handle>>,

    pub player: Box<dyn VideoBackend>,
    /// Held while a video plays, so the computer does not go to sleep.
    keep_awake: crate::awake::KeepAwake,

    options: Options,
    started: Instant,
    screenshot_requested: bool,
}

impl App {
    /// The interface scale to start with: this run's override, the user's
    /// own choice, or what fitted the screen last time.
    fn initial_scale(options: &Options, settings: &Settings) -> f32 {
        options
            .scale
            .or(settings.scale)
            .or(settings.screen_scale)
            .unwrap_or(1.0)
    }

    pub fn new(options: Options, mut settings: Settings) -> (Self, Task<Message>) {
        if let Some(rows) = options.channel_rows {
            settings.channel_rows = rows;
        }
        let cache_limits = settings.cache_limits();
        crate::perf::enable_from_env();
        if options.autoscroll.is_some() {
            crate::perf::enable();
        }
        let mut player = hh_player::default_backend();
        player.set_muted(options.mute);
        if let Some(speed) = options.speed {
            player.set_speed(speed);
        }
        if let Some(volume) = settings.volume {
            player.set_volume(volume);
        }
        log::info!("video backend: {}", player.name());
        hh_api::prefer_hardware_codecs(player.capabilities().hardware_decoding);

        hh_ui::theme::set_dark(options.dark.unwrap_or(settings.dark));
        hh_ui::theme::set_skin(options.skin.unwrap_or(settings.skin));
        hh_ui::theme::set_nav_collapsed(settings.nav_collapsed);
        let scale = Self::initial_scale(&options, &settings);

        let route = options.start.clone();
        let app = Self {
            client: Remote::Loading,
            query: match &route {
                Route::Search(query) => query.clone(),
                _ => String::new(),
            },
            // Only meaningful on the watch page, where the guide starts
            // collapsed; browse pages always dock it.
            guide_open: false,
            route,
            window_width: 1280.0,
            window_height: 800.0,
            fullscreen: false,
            opened: Instant::now(),
            back: Vec::new(),
            forward: Vec::new(),
            scroll_y: 0.0,
            shown_search: None,
            search_options: SearchOptions::default(),
            filters_open: options.filters,
            suggestions: Vec::new(),
            suggestion: None,
            typed: String::new(),
            progress: crate::progress::Progress::load(),
            progress_saved: Instant::now(),
            settings_dirty: false,
            pointer_active: Instant::now(),
            scale,
            fitted_scale: settings.screen_scale.unwrap_or(1.0),
            screen_known: false,
            settings,
            home: Remote::Idle,
            recommended: Remote::Idle,
            search: Remote::Idle,
            channel: Remote::Idle,
            channel_tab: options.tab,
            feed_dry_runs: 0,
            channel_playlists: Remote::Idle,
            channel_about: Remote::Idle,
            playlist: Remote::Idle,
            queue: None,
            autoplay_next: None,
            feed: Remote::Idle,
            subscribed_channels: Remote::Idle,
            descriptions: crate::descriptions::Descriptions::load(cache_limits),
            disk_cache: crate::cache::DiskCache::new(cache_limits),
            cache_usage: None,
            description_queue: std::collections::VecDeque::new(),
            descriptions_in_flight: HashSet::new(),
            loading_more: false,
            signed_in: false,
            sign_in: SignIn::Idle,
            sign_in_wait: None,
            subscribed: HashSet::new(),
            account_notice: None,
            account: None,
            account_photo: None,
            hovered: None,
            prefetched: HashMap::new(),
            prefetching: HashSet::new(),
            watch: Remote::Idle,
            watch_state: WatchState::default(),
            images: HashMap::new(),
            player,
            keep_awake: crate::awake::KeepAwake::default(),
            options,
            started: Instant::now(),
            screenshot_requested: false,
        };
        // The disk cache is brought within its limits once per run, at the
        // start, and again every few hundred pictures it takes in.
        let trim = match app.disk_cache.clone() {
            Some(cache) => Task::perform(async move { cache.trim().await }, Message::CacheUsage),
            None => Task::none(),
        };
        (
            app,
            Task::batch([Task::perform(crate::early::connect(), Message::Connected), trim]),
        )
    }

    pub fn title(&self) -> String {
        match (&self.route, &self.watch) {
            (Route::Watch(_), Remote::Ready(page)) => format!("{} - {APP_NAME}", page.title),
            (Route::Search(query), _) => format!("{query} - {APP_NAME}"),
            (Route::Channel(_), _) => match &self.channel {
                Remote::Ready(page) => format!("{} - {APP_NAME}", page.channel.name),
                _ => APP_NAME.to_owned(),
            },
            (Route::Playlist(_), _) => match &self.playlist {
                Remote::Ready(page) => format!("{} - {APP_NAME}", page.title),
                _ => APP_NAME.to_owned(),
            },
            (Route::Recommended, _) => format!("Recommended - {APP_NAME}"),
            (Route::Subscriptions, _) => format!("Subscriptions - {APP_NAME}"),
            (Route::SubscribedChannels, _) => format!("All subscriptions - {APP_NAME}"),
            (Route::History, _) => format!("History - {APP_NAME}"),
            (Route::SignIn, _) => format!("Sign in - {APP_NAME}"),
            (Route::Settings, _) => format!("Settings - {APP_NAME}"),
            _ => APP_NAME.to_owned(),
        }
    }

    pub fn scale_factor(&self) -> f32 {
        self.scale
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subscriptions = vec![
            iced::window::resize_events().map(|(_, size)| Message::WindowResized(size)),
            iced::window::open_events().map(|_| Message::WindowOpened),
            iced::window::close_requests().map(|_| Message::CloseRequested),
            iced::event::listen_with(shortcut),
        ];
        if self.fullscreen {
            // Only fullscreen cares where the mouse is; elsewhere a message
            // per mouse move would be wasted work.
            subscriptions.push(iced::event::listen_with(pointer_activity));
        }

        // The tick drives the player backend; it also serves the screenshot
        // timer, which is the only reason to tick off the watch page.
        if matches!(self.route, Route::Watch(_)) || self.options.screenshot.is_some() {
            // Every tick redraws the whole window. A paused, ended or failed
            // player changes nothing worth showing ten times a second, so
            // tick slowly then; pressing play is a message, which brings the
            // fast tick back at once.
            let idle = matches!(
                self.player.state(),
                hh_player::PlaybackState::Paused
                    | hh_player::PlaybackState::Ended
                    | hh_player::PlaybackState::Failed(_)
            ) && self.options.screenshot.is_none();
            let playing = self.player.state() == hh_player::PlaybackState::Playing
                && self.options.screenshot.is_none();
            let interval = if idle {
                hh_player::IDLE_TICK_INTERVAL
            } else if playing {
                hh_player::PLAYING_TICK_INTERVAL
            } else {
                hh_player::TICK_INTERVAL
            };
            subscriptions.push(iced::time::every(interval).map(|_| Message::Tick));
        }
        if self.options.autoscroll.is_some() {
            subscriptions.push(iced::time::every(AUTOSCROLL_TICK).map(|_| Message::AutoScroll));
        }
        if crate::perf::enabled() {
            subscriptions.push(iced::window::frames().map(Message::Frame));
        }
        Subscription::batch(subscriptions)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.update_inner(message);
        // Every change of playback state comes through a message.
        let playing = matches!(self.route, Route::Watch(_))
            && matches!(
                self.player.state(),
                hh_player::PlaybackState::Playing | hh_player::PlaybackState::Buffering
            );
        self.keep_awake.set(playing);
        task
    }

    fn update_inner(&mut self, message: Message) -> Task<Message> {
        if !crate::perf::enabled() {
            return self.handle(message);
        }
        let kind = match &message {
            Message::PageScrolled(_) => "PageScrolled",
            Message::ImageLoaded(..) => "ImageLoaded",
            Message::ChannelDescriptionLoaded(..) => "ChannelDescriptionLoaded",
            Message::Frame(_) => "Frame",
            Message::Tick => "Tick",
            _ => "other",
        };
        let started = Instant::now();
        let task = self.handle(message);
        crate::perf::update(kind, started.elapsed());
        task
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Frame(at) => {
                crate::perf::frame(at);
                Task::none()
            }
            Message::AutoScroll => {
                let Some(speed) = self.options.autoscroll else {
                    return Task::none();
                };
                // From when the page has had time to load.
                if self.started.elapsed() < AUTOSCROLL_FROM {
                    return Task::none();
                }
                operation::scroll_by(
                    PAGE_SCROLL_ID,
                    scrollable::AbsoluteOffset {
                        x: 0.0,
                        y: speed * AUTOSCROLL_TICK.as_secs_f32(),
                    },
                )
            }
            Message::Connected(Ok(client)) => {
                self.client = Remote::Ready(client.clone());
                // The window-opened event can fire before anyone listens.
                let mut screen = self.probe_screen();
                if let Some(typed) = self.options.typed.take() {
                    screen = Task::batch([screen, Task::done(Message::QueryChanged(typed))]);
                }
                // Sign back in before loading anything, so that the first
                // page is already the account's.
                match settings::load_credentials() {
                    Some(credentials) => Task::batch([
                        screen,
                        Task::perform(
                            async move { client.restore_sign_in(&credentials).await },
                            Message::SessionRestored,
                        ),
                    ]),
                    None => Task::batch([screen, self.load_route()]),
                }
            }
            Message::SessionRestored(result) => {
                match result {
                    Ok(credentials) => {
                        self.signed_in = true;
                        settings::save_credentials(&credentials);
                    }
                    // Kept on disk: this may only be the network. Signing in
                    // again, or out, replaces it.
                    Err(e) => log::warn!("could not restore the saved sign-in: {e}"),
                }
                Task::batch([self.load_account(), self.load_route()])
            }
            Message::AccountPressed => {
                if !self.signed_in {
                    return self.navigate(Route::SignIn);
                }
                self.signed_in = false;
                self.subscribed.clear();
                self.account = None;
                self.account_photo = None;
                self.watch_state.rating = hh_api::Rating::None;
                settings::delete_credentials();
                self.home = Remote::Idle;
                self.recommended = Remote::Idle;
                let sign_out = match &self.client {
                    Remote::Ready(client) => {
                        let client = client.clone();
                        Task::perform(
                            async move {
                                if let Err(e) = client.sign_out().await {
                                    log::warn!("signing out with Google failed: {e}");
                                }
                            },
                            |()| Message::SignedOut,
                        )
                    }
                    _ => Task::none(),
                };
                Task::batch([sign_out, self.navigate(Route::Home)])
            }
            Message::SignedOut => Task::none(),
            Message::SignInCodeReady(result) => {
                if self.route != Route::SignIn {
                    return Task::none();
                }
                let (Ok(code), Remote::Ready(client)) = (&result, &self.client) else {
                    self.sign_in = SignIn::Failed(match result {
                        Err(e) => e.to_string(),
                        Ok(_) => "Not connected.".to_owned(),
                    });
                    return Task::none();
                };
                self.sign_in = SignIn::Waiting(code.clone());
                let (client, code) = (client.clone(), code.clone());
                let (wait, handle) = Task::perform(
                    async move { client.finish_sign_in(&code).await },
                    Message::SignedIn,
                )
                .abortable();
                self.sign_in_wait = Some(handle);
                wait
            }
            Message::SignedIn(result) => {
                self.sign_in_wait = None;
                match result {
                    Ok(credentials) => {
                        settings::save_credentials(&credentials);
                        self.signed_in = true;
                        self.sign_in = SignIn::Idle;
                        // The home feed is a different one now.
                        self.home = Remote::Idle;
                        self.recommended = Remote::Idle;
                        Task::batch([self.load_account(), self.navigate(Route::Home)])
                    }
                    Err(e) => {
                        self.sign_in = SignIn::Failed(e.to_string());
                        Task::none()
                    }
                }
            }
            Message::SubscribePressed(channel) => {
                let Remote::Ready(client) = &self.client else {
                    return Task::none();
                };
                if !self.signed_in {
                    self.account_notice =
                        Some("Sign in (top right) to subscribe to this channel.".to_owned());
                    return Task::none();
                }
                self.account_notice = None;
                let subscribe = !self.subscribed.contains(&channel);
                // Shown at once; put back if YouTube refuses.
                if subscribe {
                    self.subscribed.insert(channel.clone());
                } else {
                    self.subscribed.remove(&channel);
                }
                let client = client.clone();
                Task::perform(
                    async move {
                        let result = client.set_subscribed(&channel, subscribe).await;
                        (channel, result)
                    },
                    move |(channel, result)| {
                        Message::SubscriptionChanged(channel, subscribe, result)
                    },
                )
            }
            Message::SubscriptionChanged(channel, subscribe, result) => {
                if let Err(e) = result {
                    if subscribe {
                        self.subscribed.remove(&channel);
                    } else {
                        self.subscribed.insert(channel);
                    }
                    self.account_notice = Some(format!("That did not work: {e}"));
                }
                Task::none()
            }
            Message::VideoHovered(id) => {
                if self.prefetch_ready(&id).is_some() || self.prefetching.contains(&id) {
                    self.hovered = Some(id);
                    return Task::none();
                }
                self.hovered = Some(id.clone());
                // Passing over thumbnails on the way elsewhere fetches nothing.
                Task::perform(tokio::time::sleep(PREFETCH_AFTER), move |()| {
                    Message::PrefetchDue(id)
                })
            }
            Message::VideoUnhovered(id) => {
                if self.hovered.as_ref() == Some(&id) {
                    self.hovered = None;
                }
                Task::none()
            }
            Message::PrefetchDue(id) => {
                let Remote::Ready(client) = &self.client else {
                    return Task::none();
                };
                if self.hovered.as_ref() != Some(&id)
                    || self.prefetch_ready(&id).is_some()
                    || !self.prefetching.insert(id.clone())
                {
                    return Task::none();
                }
                let client = client.clone();
                Task::perform(
                    async move {
                        let result = client.streams(&id).await;
                        (id, result)
                    },
                    |(id, result)| Message::Prefetched(id, result),
                )
            }
            Message::Prefetched(id, result) => {
                self.prefetching.remove(&id);
                match result {
                    Ok(streams) => {
                        if self.prefetched.len() >= PREFETCH_KEPT {
                            let oldest = self
                                .prefetched
                                .iter()
                                .min_by_key(|(_, (at, _))| *at)
                                .map(|(id, _)| id.clone());
                            if let Some(oldest) = oldest {
                                self.prefetched.remove(&oldest);
                            }
                        }
                        self.prefetched.insert(id, (Instant::now(), streams));
                    }
                    Err(e) => log::debug!("fetching streams ahead for {id} failed: {e}"),
                }
                Task::none()
            }
            Message::AccountLoaded(result) => {
                let account = match result {
                    Ok(account) => account,
                    Err(e) => {
                        log::info!("could not read the account's name: {e}");
                        return Task::none();
                    }
                };
                let photo = account.photo.clone();
                self.account = Some(account);
                match (photo, &self.client) {
                    (Some(url), Remote::Ready(client)) => {
                        let client = client.clone();
                        Task::perform(
                            async move { client.fetch_image(&url).await },
                            Message::AccountPhotoLoaded,
                        )
                    }
                    _ => Task::none(),
                }
            }
            Message::AccountPhotoLoaded(result) => {
                match result {
                    Ok(bytes) if self.signed_in => {
                        self.account_photo = Some(image::Handle::from_bytes(bytes));
                    }
                    Ok(_) => {}
                    Err(e) => log::info!("could not fetch the account's picture: {e}"),
                }
                Task::none()
            }
            Message::VideoStateLoaded(id, result) => {
                if self.watching(&id) {
                    match result {
                        Ok(state) => {
                            self.watch_state.rating = state.rating;
                            if let Some(channel) = state.channel {
                                if state.subscribed {
                                    self.subscribed.insert(channel);
                                } else {
                                    self.subscribed.remove(&channel);
                                }
                            }
                        }
                        Err(e) => log::info!("could not read the account's rating: {e}"),
                    }
                }
                Task::none()
            }
            Message::RatePressed(rating) => {
                let (Remote::Ready(client), Route::Watch(id)) = (&self.client, &self.route) else {
                    return Task::none();
                };
                if !self.signed_in {
                    self.account_notice =
                        Some("Sign in (top right) to rate this video.".to_owned());
                    return Task::none();
                }
                self.account_notice = None;
                let previous = self.watch_state.rating;
                // Pressing the lit one takes the rating back.
                let rating = if rating == previous { hh_api::Rating::None } else { rating };
                self.watch_state.rating = rating;
                let (client, id) = (client.clone(), id.clone());
                Task::perform(
                    async move {
                        let result = client.set_rating(&id, rating).await;
                        (id, result)
                    },
                    move |(id, result)| Message::RatingChanged(id, previous, result),
                )
            }
            Message::RatingChanged(id, previous, result) => {
                if let Err(e) = result {
                    if self.watching(&id) {
                        self.watch_state.rating = previous;
                    }
                    self.account_notice = Some(format!("That did not work: {e}"));
                }
                Task::none()
            }
            Message::StageClicked => {
                // A click with a menu open is a click away from the menu.
                if self.watch_state.menu.take().is_none() {
                    self.player.toggle_playback();
                }
                Task::none()
            }
            Message::Connected(Err(e)) => {
                log::error!("could not connect: {e}");
                self.client = Remote::Failed(e.to_string());
                Task::none()
            }
            Message::Navigate(route) => self.navigate(route),
            Message::Back => match self.back.pop() {
                Some((route, offset)) => {
                    let here = (self.route.clone(), self.scroll_y);
                    self.forward.push(here);
                    self.go(route, Some(offset))
                }
                None => Task::none(),
            },
            Message::Forward => match self.forward.pop() {
                Some((route, offset)) => {
                    let here = (self.route.clone(), self.scroll_y);
                    self.back.push(here);
                    self.go(route, Some(offset))
                }
                None => Task::none(),
            },
            Message::QueryChanged(query) => {
                self.query = query.clone();
                self.typed = query.clone();
                self.suggestion = None;
                let (Remote::Ready(client), false) = (&self.client, query.trim().is_empty()) else {
                    self.suggestions.clear();
                    return Task::none();
                };
                let client = client.clone();
                Task::perform(
                    async move {
                        let result = client.suggestions(&query).await;
                        (query, result)
                    },
                    |(query, result)| Message::SuggestionsLoaded(query, result),
                )
            }
            Message::SuggestionsLoaded(query, result) => {
                // Only for what is still in the box.
                if query == self.typed {
                    match result {
                        Ok(mut suggestions) => {
                            suggestions.truncate(SUGGESTION_LIMIT);
                            self.suggestions = suggestions;
                        }
                        Err(e) => log::debug!("no search suggestions: {e}"),
                    }
                }
                Task::none()
            }
            Message::SearchFilter(options) => {
                self.search_options = options;
                self.search = Remote::Idle;
                self.load_route()
            }
            Message::ToggleFilters => {
                self.filters_open = !self.filters_open;
                Task::none()
            }
            Message::SearchSubmitted => {
                self.suggestions.clear();
                let query = self.query.trim().to_owned();
                if query.is_empty() {
                    Task::none()
                } else {
                    self.navigate(Route::Search(query))
                }
            }
            Message::ToggleGuide => {
                self.guide_open = !self.guide_open;
                Task::none()
            }
            Message::Retry => match self.client {
                Remote::Failed(_) => {
                    self.client = Remote::Loading;
                    Task::perform(Client::connect(), Message::Connected)
                }
                _ => {
                    // Force a reload of whatever the current route shows.
                    match self.route {
                        Route::Home => self.home = Remote::Idle,
                        Route::Recommended => self.recommended = Remote::Idle,
                        Route::Search(_) => self.search = Remote::Idle,
                        Route::Channel(_) => self.channel = Remote::Idle,
                        Route::Playlist(_) => self.playlist = Remote::Idle,
                        Route::Subscriptions | Route::History => self.feed = Remote::Idle,
                        Route::SubscribedChannels => self.subscribed_channels = Remote::Idle,
                        Route::SignIn => self.sign_in = SignIn::Idle,
                        Route::Settings => {}
                        Route::Watch(_) => {
                            self.watch = Remote::Idle;
                            // Stream URLs expire; a retry after a playback
                            // error fetches them again.
                            if self.watch_state.player_error.is_some() {
                                self.watch_state.streams.clear();
                            }
                        }
                    }
                    self.load_route()
                }
            },
            Message::WindowResized(size) => {
                self.window_width = size.width;
                self.window_height = size.height;
                Task::none()
            }
            Message::WindowOpened => self.probe_screen(),
            Message::MonitorSize(id, size) => {
                let Some(monitor) = size else {
                    return Task::none();
                };
                if std::mem::replace(&mut self.screen_known, true) {
                    return Task::none();
                }
                // Reported in units of the current scale; undo ours to get
                // the size the operating system works with.
                let monitor =
                    iced::Size::new(monitor.width * self.scale, monitor.height * self.scale);
                self.fitted_scale = settings::auto_scale(monitor.height);
                log::info!(
                    "screen is {:.0}x{:.0}; fitted interface scale {}",
                    monitor.width,
                    monitor.height,
                    self.fitted_scale
                );
                // Remembered so the next launch opens at this scale, with a
                // window sized for it, instead of adjusting after the fact.
                if self.settings.screen_scale != Some(self.fitted_scale) {
                    self.settings.screen_scale = Some(self.fitted_scale);
                    self.settings.save();
                }
                let chosen = self.options.scale.or(self.settings.scale);
                if chosen.is_some() || self.fitted_scale == self.scale {
                    return Task::none();
                }
                // First launch on this screen (or the screen changed): the
                // window is already open at the old scale. Rescale now and
                // ask for a window to match. Some platforms apply a resize
                // this late only at the next real resize event, so the
                // window can stay small until then; the next launch is right
                // from the start either way.
                self.scale = self.fitted_scale;
                if self.scale > 1.0 {
                    return iced::window::maximize(id, true);
                }
                let (width, height) = crate::WINDOW_SIZE;
                Task::done(Message::FitWindow(
                    id,
                    iced::Size::new(
                        width.min(monitor.width * 0.92 / self.scale),
                        height.min(monitor.height * 0.88 / self.scale),
                    ),
                ))
            }
            Message::FitWindow(id, size) => iced::window::resize(id, size),
            Message::Zoom(zoom) => {
                let scale = match zoom {
                    Zoom::In => Some(self.scale + ZOOM_STEP),
                    Zoom::Out => Some(self.scale - ZOOM_STEP),
                    Zoom::Reset => None,
                }
                // Tenths, so repeated steps do not drift.
                .map(|scale: f32| {
                    ((scale * 10.0).round() / 10.0)
                        .clamp(*settings::SCALE_RANGE.start(), *settings::SCALE_RANGE.end())
                });
                self.scale = scale.unwrap_or(self.fitted_scale);
                self.settings.scale = scale;
                self.settings.save();
                Task::none()
            }

            Message::HomeLoaded(Ok(page)) => {
                let urls: Vec<String> = page
                    .shelves
                    .iter()
                    .flat_map(crate::view::shelf_videos)
                    .map(VideoSummary::thumbnail_url)
                    .collect();
                self.home = Remote::Ready(page);
                self.fetch_images(urls)
            }
            Message::HomeMoreLoaded(result) => {
                self.loading_more = false;
                let Remote::Ready(home) = &mut self.home else {
                    return Task::none();
                };
                let page = match result {
                    Ok(page) => page,
                    Err(e) => {
                        log::warn!("could not load more of the home page: {e}");
                        return Task::none();
                    }
                };
                // Later pages repeat videos already shown; show each once.
                let mut seen: HashSet<String> = home
                    .shelves
                    .iter()
                    .flat_map(|shelf| shelf.videos.iter().map(|video| video.id.clone()))
                    .collect();
                let start = home.shelves.len();
                for mut shelf in page.shelves {
                    shelf.videos.retain(|video| seen.insert(video.id.clone()));
                    if !shelf.videos.is_empty() {
                        home.shelves.push(shelf);
                    }
                }
                home.more = page.more;
                if home.shelves.len() == start {
                    // Nothing new to scroll to: go straight on to the next.
                    return self.load_more();
                }
                let urls: Vec<String> = home.shelves[start..]
                    .iter()
                    .flat_map(crate::view::shelf_videos)
                    .map(VideoSummary::thumbnail_url)
                    .collect();
                self.fetch_images(urls)
            }
            Message::RecommendedLoaded(result) => match result {
                Ok(page) => {
                    self.feed_dry_runs = 0;
                    let urls = page
                        .videos
                        .iter()
                        .map(VideoSummary::thumbnail_url)
                        .collect();
                    self.recommended = Remote::Ready(page);
                    self.fetch_images(urls)
                }
                Err(e) => {
                    self.recommended = Remote::Failed(e.to_string());
                    Task::none()
                }
            },
            Message::RecommendedMoreLoaded(result) => {
                self.loading_more = false;
                let Remote::Ready(feed) = &mut self.recommended else {
                    return Task::none();
                };
                let page = match result {
                    Ok(page) => page,
                    Err(e) => {
                        log::warn!("could not load more recommended videos: {e}");
                        return Task::none();
                    }
                };
                // The mix repeats a video now and then; show each once.
                let known: HashSet<String> =
                    feed.videos.iter().map(|video| video.id.clone()).collect();
                let start = feed.videos.len();
                let mut seen = known;
                feed.videos.extend(
                    page.videos
                        .into_iter()
                        .filter(|video| seen.insert(video.id.clone())),
                );
                log::info!("recommended feed: {} videos", feed.videos.len());
                // No length limit: only the rows near the screen are built.
                feed.more = page.more;
                if feed.videos.len() == start {
                    self.feed_dry_runs += 1;
                    if self.feed_dry_runs >= FEED_DRY_RUNS {
                        log::info!("recommended feed: nothing new in {FEED_DRY_RUNS} pages; stopping");
                        feed.more = None;
                    }
                    if feed.more.is_some() {
                        // Nothing new in that run: go straight on to the next.
                        return self.load_more();
                    }
                    return Task::none();
                }
                self.feed_dry_runs = 0;
                let urls = feed.videos[start..]
                    .iter()
                    .map(VideoSummary::thumbnail_url)
                    .collect();
                self.fetch_images(urls)
            }
            Message::PageScrolled(viewport) => {
                self.scroll_y = viewport.absolute_offset().y;
                // Rows coming into view whose thumbnails the cache let go.
                let missing: Vec<String> = self
                    .visible_thumbnails()
                    .into_iter()
                    .filter(|url| !self.images.contains_key(url))
                    .collect();
                let fetch = Task::batch([self.fetch_images(missing), self.fetch_channel_descriptions()]);
                // Within a screenful of the end, the way YouTube's pages
                // fetch the next batch before the reader gets there.
                let seen = viewport.absolute_offset().y + viewport.bounds().height;
                if viewport.content_bounds().height - seen < viewport.bounds().height {
                    Task::batch([fetch, self.load_more()])
                } else {
                    fetch
                }
            }
            Message::HomeLoaded(Err(e)) => {
                self.home = Remote::Failed(e.to_string());
                Task::none()
            }
            Message::SearchLoaded(query, more, result) => {
                // A slow response for a query the user has since replaced.
                if self.route != Route::Search(query) {
                    return Task::none();
                }
                self.loading_more = false;
                match (result, &mut self.search, more) {
                    (Ok(mut page), Remote::Ready(shown), true) => {
                        let urls = page
                            .videos
                            .iter()
                            .map(VideoSummary::thumbnail_url)
                            .chain(page.playlists.iter().filter_map(|p| p.thumbnail_url.clone()))
                            .collect();
                        shown.playlists.append(&mut page.playlists);
                        append_page(&mut shown.videos, &mut shown.continuation, page);
                        self.fetch_images(urls)
                    }
                    (Ok(page), _, _) => {
                        let urls = page
                            .videos
                            .iter()
                            .map(VideoSummary::thumbnail_url)
                            .chain(page.channels.iter().filter_map(|c| c.avatar_url.clone()))
                            .chain(page.playlists.iter().filter_map(|p| p.thumbnail_url.clone()))
                            .collect();
                        self.search = Remote::Ready(page);
                        self.fetch_images(urls)
                    }
                    (Err(e), _, true) => {
                        log::warn!("could not load more results: {e}");
                        Task::none()
                    }
                    (Err(e), _, false) => {
                        self.search = Remote::Failed(e.to_string());
                        Task::none()
                    }
                }
            }
            Message::RelatedLoaded(id, result) => {
                if self.route != Route::Watch(id) {
                    return Task::none();
                }
                self.loading_more = false;
                match (result, &mut self.watch) {
                    (Ok(more), Remote::Ready(page)) => {
                        let urls = more
                            .videos
                            .iter()
                            .map(VideoSummary::thumbnail_url)
                            .collect();
                        append_page(&mut page.related, &mut page.related_continuation, more);
                        self.fetch_images(urls)
                    }
                    (Err(e), _) => {
                        log::warn!("could not load more related videos: {e}");
                        Task::none()
                    }
                    _ => Task::none(),
                }
            }
            Message::ChannelLoaded(id, result) => {
                if self.route != Route::Channel(id) {
                    return Task::none();
                }
                match *result {
                    Ok(page) => {
                        let mut urls: Vec<String> = page
                            .uploads
                            .videos
                            .iter()
                            .map(VideoSummary::thumbnail_url)
                            .collect();
                        urls.extend(page.channel.avatar_url.clone());
                        urls.extend(page.banner_url.clone());
                        self.channel = Remote::Ready(page);
                        Task::batch([self.fetch_images(urls), self.load_channel_tab()])
                    }
                    Err(e) => {
                        self.channel = Remote::Failed(e.to_string());
                        Task::none()
                    }
                }
            }
            Message::ChannelMoreLoaded(id, result) => {
                if self.route != Route::Channel(id) {
                    return Task::none();
                }
                self.loading_more = false;
                match (result, &mut self.channel) {
                    (Ok(more), Remote::Ready(page)) => {
                        let urls = more
                            .videos
                            .iter()
                            .map(VideoSummary::thumbnail_url)
                            .collect();
                        let uploads = &mut page.uploads;
                        append_page(&mut uploads.videos, &mut uploads.continuation, more);
                        self.fetch_images(urls)
                    }
                    (Err(e), _) => {
                        log::warn!("could not load more uploads: {e}");
                        Task::none()
                    }
                    _ => Task::none(),
                }
            }
            Message::ChannelTab(tab) => {
                self.channel_tab = tab;
                self.load_channel_tab()
            }
            Message::ChannelPlaylistsLoaded(id, more, result) => {
                if self.route != Route::Channel(id) {
                    return Task::none();
                }
                if more {
                    self.loading_more = false;
                }
                match (result, more, &mut self.channel_playlists) {
                    (Ok(next), true, Remote::Ready(page)) => {
                        let urls = next
                            .playlists
                            .iter()
                            .filter_map(|p| p.thumbnail_url.clone())
                            .collect();
                        for playlist in next.playlists {
                            if !page.playlists.iter().any(|known| known.id == playlist.id) {
                                page.playlists.push(playlist);
                            }
                        }
                        page.continuation = next.continuation;
                        self.fetch_images(urls)
                    }
                    (Ok(page), false, _) => {
                        let urls = page
                            .playlists
                            .iter()
                            .filter_map(|p| p.thumbnail_url.clone())
                            .collect();
                        self.channel_playlists = Remote::Ready(page);
                        self.fetch_images(urls)
                    }
                    (Err(e), false, _) => {
                        self.channel_playlists = Remote::Failed(e.to_string());
                        Task::none()
                    }
                    (Err(e), ..) => {
                        log::warn!("could not load more playlists: {e}");
                        Task::none()
                    }
                    _ => Task::none(),
                }
            }
            Message::ChannelAboutLoaded(id, result) => {
                if self.route == Route::Channel(id) {
                    self.channel_about = match result {
                        Ok(about) => Remote::Ready(about),
                        Err(e) => Remote::Failed(e.to_string()),
                    };
                }
                Task::none()
            }
            Message::PlaylistLoaded(id, result) => {
                if self.route != Route::Playlist(id) {
                    return Task::none();
                }
                match *result {
                    Ok(page) => {
                        let urls = page
                            .videos
                            .videos
                            .iter()
                            .map(VideoSummary::thumbnail_url)
                            .collect();
                        self.playlist = Remote::Ready(page);
                        let fetch = self.fetch_images(urls);
                        if std::mem::take(&mut self.options.play) {
                            return Task::batch([fetch, self.update(Message::PlayPlaylist(0))]);
                        }
                        fetch
                    }
                    Err(e) => {
                        self.playlist = Remote::Failed(e.to_string());
                        Task::none()
                    }
                }
            }
            Message::PlaylistMoreLoaded(id, result) => {
                if self.route != Route::Playlist(id) {
                    return Task::none();
                }
                self.loading_more = false;
                match (result, &mut self.playlist) {
                    (Ok(more), Remote::Ready(page)) => {
                        let urls = more
                            .videos
                            .iter()
                            .map(VideoSummary::thumbnail_url)
                            .collect();
                        let list = &mut page.videos;
                        append_page(&mut list.videos, &mut list.continuation, more);
                        self.fetch_images(urls)
                    }
                    (Err(e), _) => {
                        log::warn!("could not load more of the playlist: {e}");
                        Task::none()
                    }
                    _ => Task::none(),
                }
            }
            Message::OpenLink(url) => {
                // Only web links, handed to the browser as they are.
                if url.starts_with("https://") || url.starts_with("http://") {
                    if let Err(e) = std::process::Command::new("explorer").arg(&url).spawn() {
                        log::warn!("could not open {url}: {e}");
                    }
                }
                Task::none()
            }
            Message::SubscribedChannelsLoaded(result) => {
                if self.route != Route::SubscribedChannels {
                    return Task::none();
                }
                match result {
                    Ok(channels) => {
                        // Every one of them is subscribed: their buttons say so.
                        self.subscribed
                            .extend(channels.iter().map(|channel| channel.id.clone()));
                        self.subscribed_channels = Remote::Ready(channels);
                        // The pictures near the screen; the rest as it scrolls.
                        let urls = self.visible_thumbnails();
                        Task::batch([self.fetch_images(urls), self.fetch_channel_descriptions()])
                    }
                    Err(e) => {
                        self.subscribed_channels = Remote::Failed(e.to_string());
                        Task::none()
                    }
                }
            }
            Message::FeedLoaded(route, result) => {
                if self.route != route {
                    return Task::none();
                }
                match result {
                    Ok(page) => {
                        let urls = page.videos.iter().map(VideoSummary::thumbnail_url).collect();
                        self.feed = Remote::Ready(page);
                        self.fetch_images(urls)
                    }
                    Err(e) => {
                        self.feed = Remote::Failed(e.to_string());
                        Task::none()
                    }
                }
            }
            Message::FeedMoreLoaded(route, result) => {
                if self.route != route {
                    return Task::none();
                }
                self.loading_more = false;
                match (result, &mut self.feed) {
                    (Ok(more), Remote::Ready(page)) => {
                        let urls: Vec<String> =
                            more.videos.iter().map(VideoSummary::thumbnail_url).collect();
                        // A page of nothing but Shorts adds no videos; go
                        // straight on so the list does not stall.
                        let empty = urls.is_empty() && more.continuation.is_some();
                        append_page(&mut page.videos, &mut page.continuation, more);
                        if empty {
                            return self.load_more();
                        }
                        self.fetch_images(urls)
                    }
                    (Err(e), _) => {
                        log::warn!("could not load more of the list: {e}");
                        Task::none()
                    }
                    _ => Task::none(),
                }
            }
            Message::WatchLoaded(id, result) => {
                if self.route != Route::Watch(id) {
                    return Task::none();
                }
                log::info!("watch page data after {:.1?}", self.opened.elapsed());
                match *result {
                    Ok(page) => self.show_watch_page(page),
                    Err(e) => {
                        self.watch = Remote::Failed(e.to_string());
                        Task::none()
                    }
                }
            }
            Message::ImageLoaded(url, result) => {
                match result {
                    Ok(bytes) => {
                        self.images
                            .insert(url, Some(image::Handle::from_bytes(bytes)));
                    }
                    Err(e) => log::debug!("image {url} failed: {e}"),
                }
                Task::none()
            }

            Message::ToggleDescription => {
                self.watch_state.description_expanded = !self.watch_state.description_expanded;
                Task::none()
            }
            Message::Surface(event) => {
                let events = self.player.on_surface_event(event);
                self.handle_player_events(events);
                Task::none()
            }
            Message::Tick => {
                let events = self.player.tick();
                self.handle_player_events(events);
                // TEMP HH_T_QCYCLE="0,2,0": switch to the next stream index every HH_T_QPERIOD ms.
                {
                    use std::sync::Mutex;
                    static QC: Mutex<Option<(std::time::Instant, usize)>> = Mutex::new(None);
                    if let Ok(list) = std::env::var("HH_T_QCYCLE") {
                        let period = std::env::var("HH_T_QPERIOD").ok().and_then(|s| s.parse().ok()).unwrap_or(4000);
                        let list: Vec<usize> = list.split(',').filter_map(|s| s.parse().ok()).collect();
                        let mut qc = QC.lock().unwrap();
                        let (at, i) = qc.get_or_insert((std::time::Instant::now(), 0));
                        if at.elapsed() > std::time::Duration::from_millis(period) && *i < list.len() {
                            let index = list[*i];
                            *i += 1;
                            *at = std::time::Instant::now();
                            drop(qc);
                            log::info!("QCYCLE switch to {index}");
                            return self.update(Message::SelectQuality(index));
                        }
                    }
                }
                self.skip_segments();
                self.resume_if_ready();
                if self.autoplay_next.take().is_some() {
                    return self.play_next();
                }
                if self.progress_saved.elapsed() >= PROGRESS_SAVE_INTERVAL {
                    self.note_progress();
                    self.progress.save();
                    if std::mem::take(&mut self.settings_dirty) {
                        self.settings.save();
                    }
                    self.progress_saved = Instant::now();
                }
                // A seek preview asked for before the duration was known.
                let preview = match self.preview_frame() {
                    Some((url, ..)) if !self.images.contains_key(&url) => self.fetch_images(vec![url]),
                    _ => Task::none(),
                };
                Task::batch([preview, self.maybe_screenshot()])
            }
            Message::TogglePlayback => {
                // Also bound to the space bar, which must do nothing elsewhere.
                if matches!(self.route, Route::Watch(_)) {
                    self.player.toggle_playback();
                }
                Task::none()
            }
            Message::SeekPreview(seconds) => {
                self.watch_state.seek_preview = Some(seconds);
                Task::none()
            }
            Message::SeekCommit => {
                if let Some(seconds) = self.watch_state.seek_preview.take() {
                    if let Err(e) = self.player.seek(Duration::from_secs_f64(seconds.max(0.0))) {
                        // The bar snaps back; e.g. HD streams cannot seek
                        // with the GStreamer backend.
                        log::warn!("seek failed: {e}");
                    }
                }
                Task::none()
            }
            Message::VolumeChanged(volume) => {
                self.player.set_volume(volume);
                self.player.set_muted(false);
                self.remember_volume();
                Task::none()
            }
            Message::SetSpeed(speed) => {
                self.watch_state.menu = None;
                self.player.set_speed(speed);
                Task::none()
            }
            Message::SpeedStep(up) => {
                if matches!(self.route, Route::Watch(_)) {
                    let now = self.player.speed();
                    let next = if up {
                        SPEEDS.iter().find(|&&s| s > now + 1e-3)
                    } else {
                        SPEEDS.iter().rev().find(|&&s| s < now - 1e-3)
                    };
                    if let Some(&speed) = next {
                        self.player.set_speed(speed);
                    }
                }
                Task::none()
            }
            Message::SeekFraction(fraction) => {
                if !matches!(self.route, Route::Watch(_)) {
                    return Task::none();
                }
                if let Some(duration) = self.player.duration() {
                    let target = duration.mul_f64(fraction.clamp(0.0, 1.0));
                    if let Err(e) = self.player.seek(target) {
                        log::debug!("seek to {fraction} failed: {e}");
                    }
                }
                Task::none()
            }
            Message::SeekHover(fraction) => {
                self.watch_state.seek_hover = fraction;
                // The sheet with that frame, if it is not here yet.
                match (fraction, self.preview_frame()) {
                    (Some(_), Some((url, ..))) if !self.images.contains_key(&url) => {
                        self.fetch_images(vec![url])
                    }
                    _ => Task::none(),
                }
            }
            Message::StoryboardLoaded(id, result) => {
                if !matches!(&self.route, Route::Watch(current) if *current == id) {
                    return Task::none();
                }
                match result {
                    Ok(storyboard) => self.watch_state.storyboard = storyboard,
                    Err(e) => log::debug!("no seek previews: {e}"),
                }
                match self.options.hover.take() {
                    Some(fraction) => self.update(Message::SeekHover(Some(fraction))),
                    None => Task::none(),
                }
            }
            Message::SeekBy(seconds) => {
                if !matches!(self.route, Route::Watch(_)) {
                    return Task::none();
                }
                let target = (self.player.position().as_secs_f64() + seconds).max(0.0);
                if let Err(e) = self.player.seek(Duration::from_secs_f64(target)) {
                    log::debug!("seek by {seconds} s failed: {e}");
                }
                Task::none()
            }
            // The arrow keys walk the suggestions while they are open.
            Message::VolumeBy(change) if !self.suggestions.is_empty() => {
                let count = self.suggestions.len();
                self.suggestion = match (self.suggestion, change < 0.0) {
                    (None, false) => Some(0),
                    (None, true) => Some(count - 1),
                    (Some(i), false) => (i + 1 < count).then_some(i + 1),
                    (Some(i), true) => i.checked_sub(1),
                };
                self.query = match self.suggestion {
                    Some(i) => self.suggestions[i].clone(),
                    None => self.typed.clone(),
                };
                operation::move_cursor_to_end(hh_ui::masthead::SEARCH_INPUT_ID)
            }
            Message::VolumeBy(change) => {
                if matches!(self.route, Route::Watch(_)) {
                    let base = if self.player.muted() {
                        0.0
                    } else {
                        self.player.volume()
                    };
                    self.player.set_volume((base + change).clamp(0.0, 1.0));
                    self.player.set_muted(false);
                    self.remember_volume();
                }
                Task::none()
            }
            Message::PointerActive => {
                self.pointer_active = Instant::now();
                Task::none()
            }
            Message::ToggleMute => {
                self.player.set_muted(!self.player.muted());
                Task::none()
            }
            Message::ToggleMenu(menu) => {
                let open = self.watch_state.menu != Some(menu);
                self.watch_state.menu = open.then_some(menu);
                if open && menu == PlayerMenu::Captions {
                    return self.load_caption_tracks();
                }
                Task::none()
            }
            Message::SelectQuality(index) => {
                self.watch_state.menu = None;
                if index != self.watch_state.stream && index < self.watch_state.streams.len() {
                    self.watch_state.resume_at = Some(self.player.position());
                    self.watch_state.failed_streams.clear();
                    self.play_stream(index);
                }
                Task::none()
            }
            Message::SelectCaptions(language) => {
                self.watch_state.menu = None;
                match language {
                    Some(language) => self.show_captions(language),
                    None => {
                        self.watch_state.captions_on = false;
                        Task::none()
                    }
                }
            }
            Message::CaptionTracksLoaded(id, result) => {
                if self.route == Route::Watch(id) {
                    self.watch_state.caption_tracks = match result {
                        Ok(tracks) => Remote::Ready(tracks),
                        Err(e) => Remote::Failed(e.to_string()),
                    };
                }
                Task::none()
            }
            Message::ToggleReplies(index) => {
                let (Route::Watch(id), Remote::Ready(client), Remote::Ready(page)) =
                    (&self.route, &self.client, &self.watch_state.comments)
                else {
                    return Task::none();
                };
                if let Some(replies) = self.watch_state.replies.get_mut(&index) {
                    replies.shown = !replies.shown;
                    // A failed load is retried by showing them again.
                    if !(replies.shown && matches!(replies.comments, Remote::Failed(_))) {
                        return Task::none();
                    }
                }
                let Some(token) = page.comments.get(index).and_then(|c| c.replies.clone()) else {
                    return Task::none();
                };
                self.watch_state.replies.insert(
                    index,
                    Replies {
                        shown: true,
                        comments: Remote::Loading,
                    },
                );
                let (id, client) = (id.clone(), client.clone());
                Task::perform(
                    async move {
                        let result = client.comment_replies(&token).await;
                        (id, result)
                    },
                    move |(id, result)| Message::RepliesLoaded(id, index, result),
                )
            }
            Message::RepliesLoaded(id, index, result) => {
                if self.route != Route::Watch(id) {
                    return Task::none();
                }
                let Some(replies) = self.watch_state.replies.get_mut(&index) else {
                    return Task::none();
                };
                match result {
                    Ok(comments) => {
                        let avatars = comments
                            .iter()
                            .filter_map(|c| c.avatar_url.clone())
                            .collect();
                        replies.comments = Remote::Ready(comments);
                        self.fetch_images(avatars)
                    }
                    Err(e) => {
                        replies.comments = Remote::Failed(e.to_string());
                        Task::none()
                    }
                }
            }
            Message::StreamsLoaded(id, result) => {
                if !matches!(&self.route, Route::Watch(current) if *current == id) {
                    return Task::none();
                }
                // Leaving a video and coming back to it before its first
                // request answered sends a second one, and both answers pass
                // the check above: the second restarted the video (and its
                // chosen quality) and marked it watched again.
                if !self.watch_state.streams.is_empty() {
                    log::debug!("streams for {id} came again; already playing");
                    return Task::none();
                }
                log::info!("streams after {:.1?}", self.opened.elapsed());
                let (streams, preferred) = match result {
                    Ok(streams) => arrange_streams(
                        streams,
                        self.player.capabilities(),
                        self.settings.quality.unwrap_or(settings::DEFAULT_QUALITY),
                    ),
                    Err(e) => {
                        self.watch_state.player_error = Some(e.to_string());
                        return Task::none();
                    }
                };
                if streams.is_empty() {
                    self.watch_state.player_error =
                        Some("YouTube did not offer a stream this player can open.".to_owned());
                    return Task::none();
                }
                let first = self
                    .options
                    .stream
                    .filter(|index| *index < streams.len())
                    .unwrap_or(preferred);
                self.watch_state.streams = streams;
                // Where the command line says, else where it was left.
                self.watch_state.resume_at = self
                    .options
                    .start_at
                    .take()
                    .or_else(|| self.progress.resume_point(&id));
                self.play_stream(first);
                self.mark_watched(id)
            }
            Message::MarkedWatched(id, result) => {
                if let Err(e) = result {
                    log::warn!("could not add {id} to the watch history: {e}");
                }
                Task::none()
            }

            Message::ToggleTheme => self.update(Message::SetDark(!hh_ui::theme::is_dark())),
            Message::SetDark(dark) => {
                hh_ui::theme::set_dark(dark);
                self.settings.dark = dark;
                self.settings.save();
                Task::none()
            }
            Message::SetSkin(skin) => {
                hh_ui::theme::set_skin(skin);
                self.settings.skin = skin;
                self.settings.save();
                Task::none()
            }
            Message::ToggleNav => {
                self.update(Message::SetNavCollapsed(!hh_ui::theme::nav_collapsed()))
            }
            Message::ToggleDislikes => {
                self.settings.dislikes = !self.settings.dislikes;
                self.settings.save();
                self.load_community()
            }
            Message::ToggleSponsorBlock => {
                self.settings.sponsorblock = !self.settings.sponsorblock;
                self.settings.save();
                self.load_community()
            }
            Message::ToggleDeArrow => {
                self.settings.dearrow = !self.settings.dearrow;
                self.settings.save();
                self.load_community()
            }
            Message::ToggleSponsorCategory(key) => {
                let categories = &mut self.settings.sponsorblock_categories;
                match categories.iter().position(|c| c == key) {
                    Some(index) => {
                        categories.remove(index);
                    }
                    None => categories.push(key.to_owned()),
                }
                self.settings.save();
                Task::none()
            }
            Message::VotesLoaded(id, result) => {
                if self.watching(&id) {
                    match result {
                        Ok(votes) => self.watch_state.votes = votes,
                        Err(e) => log::info!("Return YouTube Dislike: {e}"),
                    }
                }
                Task::none()
            }
            Message::SegmentsLoaded(id, result) => {
                if self.watching(&id) {
                    match result {
                        Ok(segments) => {
                            log::info!("SponsorBlock: {} segments to skip", segments.len());
                            self.watch_state.segments = segments;
                            self.watch_state.skipped.clear();
                        }
                        Err(e) => log::info!("SponsorBlock: {e}"),
                    }
                }
                Task::none()
            }
            Message::DeArrowLoaded(id, result) => {
                if self.watching(&id) {
                    match result {
                        Ok(title) => self.watch_state.dearrow_title = title,
                        Err(e) => log::info!("DeArrow: {e}"),
                    }
                }
                Task::none()
            }
            Message::PlayPlaylist(index) => {
                let Remote::Ready(page) = &self.playlist else {
                    return Task::none();
                };
                let Some(video) = page.videos.videos.get(index) else {
                    return Task::none();
                };
                let route = Route::Watch(video.id.clone());
                self.queue = Some(Queue {
                    playlist_id: page.id.clone(),
                    title: page.title.clone(),
                    videos: page.videos.videos.clone(),
                    continuation: page.videos.continuation.clone(),
                    index,
                    count: page.count,
                });
                self.navigate(route)
            }
            Message::QueueJump(index) => {
                let Some(id) = self
                    .queue
                    .as_ref()
                    .and_then(|queue| queue.videos.get(index))
                    .map(|video| video.id.clone())
                else {
                    return Task::none();
                };
                self.navigate(Route::Watch(id))
            }
            Message::ClearQueue => {
                self.queue = None;
                Task::none()
            }
            Message::ToggleAutoplay => {
                self.settings.autoplay = !self.settings.autoplay;
                self.settings.save();
                Task::none()
            }
            Message::SetQuality(height) => {
                self.settings.quality = Some(height);
                self.settings.save();
                Task::none()
            }
            Message::SetCacheMegabytes(megabytes) => {
                self.settings.cache_mb = Some(megabytes);
                self.settings.save();
                self.apply_cache_limits()
            }
            Message::SetCacheDays(days) => {
                self.settings.cache_days = Some(days);
                self.settings.save();
                self.apply_cache_limits()
            }
            Message::SetMemoryImages(count) => {
                self.settings.memory_images = Some(count);
                self.settings.save();
                // Over the new limit: start over with what is on screen.
                if self.images.len() > count {
                    self.images.clear();
                    let urls = self.visible_thumbnails();
                    return self.fetch_images(urls);
                }
                Task::none()
            }
            Message::ToggleClearCacheOnExit => {
                self.settings.cache_clear_on_exit = !self.settings.cache_clear_on_exit;
                self.settings.save();
                Task::none()
            }
            Message::ClearCache => {
                self.descriptions.clear();
                self.images.clear();
                let refill = {
                    let urls = self.visible_thumbnails();
                    self.fetch_images(urls)
                };
                let clear = match self.disk_cache.clone() {
                    Some(cache) => {
                        Task::perform(async move { cache.clear().await }, Message::CacheUsage)
                    }
                    None => Task::none(),
                };
                Task::batch([clear, refill])
            }
            Message::CacheUsage(usage) => {
                self.cache_usage = Some(usage);
                Task::none()
            }
            Message::SetChannelRows(rows) => {
                self.settings.channel_rows = rows;
                self.settings.save();
                self.fetch_channel_descriptions()
            }
            Message::ChannelDescriptionLoaded(id, result) => {
                self.descriptions_in_flight.remove(&id);
                match result {
                    Ok(description) => self.descriptions.record(&id, description),
                    // Asked again when the row next comes into view.
                    Err(e) => log::debug!("no description for {id}: {e}"),
                }
                let next = self.request_descriptions();
                if self.descriptions_in_flight.is_empty() {
                    self.descriptions.save(self.settings.cache_limits());
                }
                next
            }
            Message::QueueMoreLoaded(playlist_id, result) => {
                let Some(queue) = self.queue.as_mut().filter(|q| q.playlist_id == playlist_id)
                else {
                    return Task::none();
                };
                match result {
                    Ok(more) => {
                        queue.continuation = more.continuation.clone();
                        queue.videos.extend(more.videos);
                        // Called because the last fetched video had ended.
                        self.play_next()
                    }
                    Err(e) => {
                        log::warn!("could not load more of the queue: {e}");
                        Task::none()
                    }
                }
            }
            Message::SetNavCollapsed(collapsed) => {
                hh_ui::theme::set_nav_collapsed(collapsed);
                self.settings.nav_collapsed = collapsed;
                self.settings.save();
                Task::none()
            }
            Message::ToggleFullscreen => {
                // Only a video goes fullscreen.
                let on = !self.fullscreen && matches!(self.route, Route::Watch(_));
                self.set_fullscreen(on)
            }
            Message::ExitFullscreen if !self.suggestions.is_empty() => {
                // Escape closes the suggestions first.
                self.suggestions.clear();
                self.query = self.typed.clone();
                Task::none()
            }
            Message::ExitFullscreen => {
                // Escape closes an open menu before it leaves fullscreen.
                if self.watch_state.menu.take().is_some() {
                    return Task::none();
                }
                self.set_fullscreen(false)
            }
            Message::CommentsLoaded(id, more, result) => {
                if self.route != Route::Watch(id) {
                    return Task::none();
                }
                self.watch_state.comments_loading_more = false;
                let page = match result {
                    Ok(page) => page,
                    Err(e) if more => {
                        // Keep what is on screen; the button allows a retry.
                        log::warn!("could not load more comments: {e}");
                        return Task::none();
                    }
                    Err(e) => {
                        log::info!("comments unavailable: {e}");
                        self.watch_state.comments = Remote::Failed(match e {
                            ApiError::Network(_) => "Comments could not be loaded.".to_owned(),
                            _ => "Comments are turned off for this video.".to_owned(),
                        });
                        return Task::none();
                    }
                };
                let avatars = page
                    .comments
                    .iter()
                    .filter_map(|c| c.avatar_url.clone())
                    .collect();
                // `--replies`: open the first thread there is, once.
                let open = std::mem::take(&mut self.options.replies)
                    .then(|| page.comments.iter().position(|c| c.replies.is_some()))
                    .flatten();
                match (&mut self.watch_state.comments, more) {
                    (Remote::Ready(shown), true) => {
                        shown.comments.extend(page.comments);
                        shown.continuation = page.continuation;
                    }
                    _ => self.watch_state.comments = Remote::Ready(page),
                }
                let mut tasks = vec![self.fetch_images(avatars)];
                if let Some(index) = open {
                    tasks.push(Task::done(Message::ToggleReplies(index)));
                }
                Task::batch(tasks)
            }
            Message::MoreComments => {
                let (Route::Watch(id), Remote::Ready(client), Remote::Ready(page)) =
                    (&self.route, &self.client, &self.watch_state.comments)
                else {
                    return Task::none();
                };
                let Some(token) = page.continuation.clone() else {
                    return Task::none();
                };
                if std::mem::replace(&mut self.watch_state.comments_loading_more, true) {
                    return Task::none();
                }
                let (id, client) = (id.clone(), client.clone());
                Task::perform(
                    async move {
                        let result = client.more_comments(&token).await;
                        (id, result)
                    },
                    |(id, result)| Message::CommentsLoaded(id, true, result),
                )
            }
            Message::ChatStarted(id, result) => {
                if self.route != Route::Watch(id.clone()) {
                    return Task::none();
                }
                match result {
                    Ok(Some(token)) => self.poll_chat(id, token, Duration::ZERO),
                    Ok(None) => {
                        self.watch_state.chat_status =
                            ChatStatus::Unavailable("Chat is disabled for this stream.".to_owned());
                        Task::none()
                    }
                    Err(e) => {
                        self.watch_state.chat_status =
                            ChatStatus::Unavailable(format!("Chat could not be loaded: {e}"));
                        Task::none()
                    }
                }
            }
            Message::ChatPolled(id, result) => {
                if self.route != Route::Watch(id.clone()) {
                    return Task::none();
                }
                match result {
                    Ok(batch) => {
                        self.watch_state.chat_status = ChatStatus::Live;
                        let chat = &mut self.watch_state.chat;
                        chat.extend(batch.messages);
                        if chat.len() > CHAT_LIMIT {
                            chat.drain(..chat.len() - CHAT_LIMIT);
                        }
                        match batch.continuation {
                            Some(token) => self.poll_chat(id, token, batch.poll_after),
                            None => {
                                self.watch_state.chat_status = ChatStatus::Ended;
                                Task::none()
                            }
                        }
                    }
                    Err(e) => {
                        log::warn!("live chat stopped: {e}");
                        self.watch_state.chat_status = if self.watch_state.chat.is_empty() {
                            ChatStatus::Unavailable(format!("Chat could not be loaded: {e}"))
                        } else {
                            ChatStatus::Ended
                        };
                        Task::none()
                    }
                }
            }
            Message::ToggleCaptions => {
                if !matches!(self.route, Route::Watch(_)) {
                    return Task::none();
                }
                if self.watch_state.captions_on {
                    self.watch_state.captions_on = false;
                    return Task::none();
                }
                // Back on in the language used last, English by default.
                let language = self
                    .watch_state
                    .caption_language
                    .clone()
                    .unwrap_or_else(|| DEFAULT_CAPTION_LANGUAGE.to_owned());
                self.show_captions(language)
            }
            Message::CaptionsLoaded(id, result) => {
                if self.route == Route::Watch(id) {
                    self.watch_state.captions = match result {
                        Ok(captions) => Remote::Ready(captions),
                        Err(e) => Remote::Failed(e.to_string()),
                    };
                }
                Task::none()
            }

            Message::ScreenshotTaken(screenshot) => {
                if let Some(target) = &self.options.screenshot {
                    match write_ppm(&target.path, &screenshot) {
                        Ok(()) => println!("screenshot written to {}", target.path.display()),
                        Err(e) => eprintln!("could not write screenshot: {e}"),
                    }
                }
                self.persist();
                crate::perf::report();
                iced::exit()
            }
            Message::CloseRequested => {
                self.persist();
                crate::perf::report();
                iced::exit()
            }
        }
    }

    /// After a video ends: the queue's next video, fetching more of the
    /// playlist first if it is needed, or with autoplay on the first related
    /// video. Nothing when neither applies.
    fn play_next(&mut self) -> Task<Message> {
        if let Some(queue) = &self.queue {
            if let Some(next) = queue.videos.get(queue.index + 1) {
                return self.navigate(Route::Watch(next.id.clone()));
            }
            if let (Some(token), Remote::Ready(client)) = (queue.continuation.clone(), &self.client) {
                let (client, playlist_id) = (client.clone(), queue.playlist_id.clone());
                return Task::perform(
                    async move {
                        let result = client.more_playlist(&token).await;
                        (playlist_id, result)
                    },
                    |(id, result)| Message::QueueMoreLoaded(id, result),
                );
            }
            // The end of the playlist.
            return Task::none();
        }
        if !self.settings.autoplay {
            return Task::none();
        }
        let next = match &self.watch {
            Remote::Ready(page) => page.related.first().map(|video| video.id.clone()),
            _ => None,
        };
        match next {
            Some(id) => self.navigate(Route::Watch(id)),
            None => Task::none(),
        }
    }

    /// Opens `route` as a new page: the current one goes onto the back
    /// history and the forward history is dropped.
    fn navigate(&mut self, route: Route) -> Task<Message> {
        // A video of the queue moves it along; any other video ends it.
        if let Route::Watch(id) = &route {
            if let Some(queue) = &mut self.queue {
                match queue.videos.iter().position(|video| video.id == *id) {
                    Some(index) => queue.index = index,
                    None => self.queue = None,
                }
            }
        }
        if route != self.route {
            self.back.push((self.route.clone(), self.scroll_y));
            if self.back.len() > HISTORY_LIMIT {
                self.back.remove(0);
            }
            self.forward.clear();
        }
        self.go(route, None)
    }

    /// Shows `route`. `restore` is set when going back or forward: pages
    /// still loaded are shown as they were, at the offset they were left at.
    fn go(&mut self, route: Route, restore: Option<f32>) -> Task<Message> {
        if matches!(self.route, Route::Watch(_)) {
            self.note_progress();
            self.progress.save();
            if std::mem::take(&mut self.settings_dirty) {
                self.settings.save();
            }
            // Leaving (or replacing) a watch page: silence the old video now.
            self.player.unload();
        }
        if let Route::Search(query) = &route {
            self.query = query.clone();
        }
        // Each watch page starts with the guide collapsed again.
        self.guide_open = false;

        let kept = restore.is_some()
            && match &route {
                Route::Home | Route::Recommended => true,
                Route::Search(query) => {
                    self.shown_search.as_ref() == Some(query)
                        && matches!(self.search, Remote::Ready(_))
                }
                Route::Channel(id) => {
                    matches!(&self.channel, Remote::Ready(page) if &page.channel.id == id)
                }
                Route::Playlist(id) => {
                    matches!(&self.playlist, Remote::Ready(page) if &page.id == id)
                }
                _ => false,
            };
        match &route {
            _ if kept => {}
            Route::Home => {}
            // A fresh mix each time the page is opened.
            Route::Recommended => self.recommended = Remote::Idle,
            Route::Search(query) => {
                self.search = Remote::Idle;
                // A different query starts unfiltered.
                if self.shown_search.as_ref() != Some(query) {
                    self.search_options = SearchOptions::default();
                    self.filters_open = false;
                }
                self.shown_search = Some(query.clone());
            }
            Route::Watch(_) => {
                self.watch = Remote::Idle;
                self.watch_state = WatchState::default();
            }
            Route::Channel(_) => {
                self.channel = Remote::Idle;
                self.channel_tab = ChannelTab::Videos;
                self.channel_playlists = Remote::Idle;
                self.channel_about = Remote::Idle;
            }
            Route::Playlist(_) => self.playlist = Remote::Idle,
            Route::Subscriptions | Route::History => self.feed = Remote::Idle,
            Route::SubscribedChannels => self.subscribed_channels = Remote::Idle,
            Route::SignIn => self.sign_in = SignIn::Idle,
            Route::Settings => {}
        }
        self.loading_more = false;
        self.account_notice = None;
        self.suggestions.clear();
        self.suggestion = None;
        // Whatever sign-in was waiting for approval is abandoned with its page.
        if let Some(wait) = self.sign_in_wait.take() {
            wait.abort();
        }
        self.route = route;
        self.opened = Instant::now();

        // A video left by keyboard or by its end takes fullscreen with it.
        let leave_fullscreen = if matches!(self.route, Route::Watch(_)) {
            Task::none()
        } else {
            self.set_fullscreen(false)
        };
        Task::batch([
            leave_fullscreen,
            operation::scroll_to(
                PAGE_SCROLL_ID,
                scrollable::AbsoluteOffset {
                    x: 0.0,
                    y: if kept { restore.unwrap_or(0.0) } else { 0.0 },
                },
            ),
            self.load_route(),
        ])
    }

    /// Requests the next page of the list the current route shows.
    /// Fetches what the open channel tab shows, if it is not here yet.
    fn load_channel_tab(&mut self) -> Task<Message> {
        let (Route::Channel(id), Remote::Ready(client), Remote::Ready(page)) =
            (&self.route, &self.client, &self.channel)
        else {
            return Task::none();
        };
        let (id, client) = (id.clone(), client.clone());
        match self.channel_tab {
            ChannelTab::Videos => Task::none(),
            ChannelTab::Playlists => {
                if matches!(self.channel_playlists, Remote::Ready(_) | Remote::Loading) {
                    return Task::none();
                }
                self.channel_playlists = Remote::Loading;
                Task::perform(
                    async move {
                        let result = client.channel_playlists(&id).await;
                        (id, result)
                    },
                    |(id, result)| Message::ChannelPlaylistsLoaded(id, false, result),
                )
            }
            ChannelTab::About => {
                if matches!(self.channel_about, Remote::Ready(_) | Remote::Loading) {
                    return Task::none();
                }
                let Some(token) = page.about_token.clone() else {
                    self.channel_about = Remote::Failed("YouTube did not offer it".to_owned());
                    return Task::none();
                };
                self.channel_about = Remote::Loading;
                Task::perform(
                    async move {
                        let result = client.channel_about(&token).await;
                        (id, result)
                    },
                    |(id, result)| Message::ChannelAboutLoaded(id, result),
                )
            }
        }
    }

    fn load_more(&mut self) -> Task<Message> {
        // On a watch page the comments run on down the page beside the
        // related videos; both load further as it is scrolled.
        if matches!(self.route, Route::Watch(_)) {
            let comments = self.update(Message::MoreComments);
            return Task::batch([comments, self.load_list_more()]);
        }
        self.load_list_more()
    }

    /// The next page of the route's main list.
    fn load_list_more(&mut self) -> Task<Message> {
        let Remote::Ready(client) = &self.client else {
            return Task::none();
        };
        if self.loading_more {
            return Task::none();
        }
        let client = client.clone();
        let task = match (&self.route, &self.search, &self.watch, &self.channel) {
            (Route::Recommended, ..) => {
                let Remote::Ready(FeedPage {
                    more: Some(more), ..
                }) = &self.recommended
                else {
                    return Task::none();
                };
                let more = more.clone();
                Task::perform(
                    async move { client.more_feed(&more).await },
                    Message::RecommendedMoreLoaded,
                )
            }
            (Route::Home, ..) => {
                let Remote::Ready(HomePage {
                    more: Some(more), ..
                }) = &self.home
                else {
                    return Task::none();
                };
                let more = more.clone();
                Task::perform(
                    async move { client.more_home(&more).await },
                    Message::HomeMoreLoaded,
                )
            }
            (Route::Search(query), Remote::Ready(page), ..) => {
                let Some(token) = page.continuation.clone() else {
                    return Task::none();
                };
                let query = query.clone();
                let options = self.search_options;
                Task::perform(
                    async move {
                        let result = client.more_search(&query, &options, &token).await;
                        (query, result)
                    },
                    |(query, result)| Message::SearchLoaded(query, true, result),
                )
            }
            (Route::Watch(id), _, Remote::Ready(page), _) => {
                let Some(token) = page.related_continuation.clone() else {
                    return Task::none();
                };
                let id = id.clone();
                Task::perform(
                    async move {
                        let result = client.more_related(&token).await;
                        (id, result)
                    },
                    |(id, result)| Message::RelatedLoaded(id, result),
                )
            }
            (Route::Channel(id), ..) if self.channel_tab == ChannelTab::Playlists => {
                let Remote::Ready(PlaylistsPage {
                    continuation: Some(token),
                    ..
                }) = &self.channel_playlists
                else {
                    return Task::none();
                };
                let (id, token) = (id.clone(), token.clone());
                Task::perform(
                    async move {
                        let result = client.more_channel_playlists(&token).await;
                        (id, result)
                    },
                    |(id, result)| Message::ChannelPlaylistsLoaded(id, true, result),
                )
            }
            (Route::Channel(_), ..) if self.channel_tab == ChannelTab::About => return Task::none(),
            (Route::Playlist(id), ..) => {
                let Remote::Ready(page) = &self.playlist else {
                    return Task::none();
                };
                let Some(token) = page.videos.continuation.clone() else {
                    return Task::none();
                };
                let id = id.clone();
                Task::perform(
                    async move {
                        let result = client.more_playlist(&token).await;
                        (id, result)
                    },
                    |(id, result)| Message::PlaylistMoreLoaded(id, result),
                )
            }
            (Route::Channel(id), _, _, Remote::Ready(page)) => {
                let Some(token) = page.uploads.continuation.clone() else {
                    return Task::none();
                };
                let (id, channel) = (id.clone(), page.channel.clone());
                Task::perform(
                    async move {
                        let result = client.more_channel_videos(&channel, &token).await;
                        (id, result)
                    },
                    |(id, result)| Message::ChannelMoreLoaded(id, result),
                )
            }
            (Route::Subscriptions | Route::History, ..) => {
                let Remote::Ready(VideoPage {
                    continuation: Some(token),
                    ..
                }) = &self.feed
                else {
                    return Task::none();
                };
                let (route, token) = (self.route.clone(), token.clone());
                Task::perform(
                    async move {
                        let result = client.more_account_videos(&token).await;
                        (route, result)
                    },
                    |(route, result)| Message::FeedMoreLoaded(route, result),
                )
            }
            _ => return Task::none(),
        };
        self.loading_more = true;
        task
    }

    /// Switches subtitles on in `language`, fetching them if needed.
    fn show_captions(&mut self, language: String) -> Task<Message> {
        let (Route::Watch(id), Remote::Ready(client)) = (&self.route, &self.client) else {
            return Task::none();
        };
        self.watch_state.captions_on = true;
        let same = self.watch_state.caption_language.as_deref() == Some(language.as_str());
        if same
            && matches!(
                self.watch_state.captions,
                Remote::Ready(_) | Remote::Loading
            )
        {
            return Task::none();
        }
        self.watch_state.caption_language = Some(language.clone());
        self.watch_state.captions = Remote::Loading;
        let (id, client) = (id.clone(), client.clone());
        Task::perform(
            async move {
                let result = client.captions(&id, &language).await;
                (id, result)
            },
            |(id, result)| Message::CaptionsLoaded(id, result),
        )
    }

    fn load_caption_tracks(&mut self) -> Task<Message> {
        let (Route::Watch(id), Remote::Ready(client)) = (&self.route, &self.client) else {
            return Task::none();
        };
        if matches!(
            self.watch_state.caption_tracks,
            Remote::Ready(_) | Remote::Loading
        ) {
            return Task::none();
        }
        self.watch_state.caption_tracks = Remote::Loading;
        let (id, client) = (id.clone(), client.clone());
        Task::perform(
            async move {
                let result = client.caption_tracks(&id).await;
                (id, result)
            },
            |(id, result)| Message::CaptionTracksLoaded(id, result),
        )
    }

    /// Asks how large the window's screen is, until an answer has arrived.
    fn probe_screen(&self) -> Task<Message> {
        if self.screen_known {
            return Task::none();
        }
        iced::window::latest().and_then(|id| {
            iced::window::monitor_size(id).map(move |size| Message::MonitorSize(id, size))
        })
    }

    fn set_fullscreen(&mut self, on: bool) -> Task<Message> {
        if self.fullscreen == on {
            return Task::none();
        }
        self.fullscreen = on;
        self.pointer_active = Instant::now();
        let mode = if on {
            iced::window::Mode::Fullscreen
        } else {
            iced::window::Mode::Windowed
        };
        iced::window::latest().and_then(move |id| iced::window::set_mode(id, mode))
    }

    fn poll_chat(&mut self, id: String, token: String, delay: Duration) -> Task<Message> {
        let Remote::Ready(client) = &self.client else {
            return Task::none();
        };
        let client = client.clone();
        Task::perform(
            async move {
                let result = client.poll_live_chat_after(&token, delay).await;
                (id, result)
            },
            |(id, result)| Message::ChatPolled(id, result),
        )
    }

    /// Starts what a watch page loads besides the video itself: comments,
    /// or the chat when the video is a live stream.
    fn load_discussion(&mut self, id: String, is_live: bool) -> Task<Message> {
        let Remote::Ready(client) = &self.client else {
            return Task::none();
        };
        let client = client.clone();
        if is_live {
            self.watch_state.chat_status = ChatStatus::Connecting;
            Task::perform(
                async move {
                    let result = client.live_chat(&id).await;
                    (id, result)
                },
                |(id, result)| Message::ChatStarted(id, result),
            )
        } else {
            self.watch_state.comments = Remote::Loading;
            Task::perform(
                async move {
                    let result = client.comments(&id).await;
                    (id, result)
                },
                |(id, result)| Message::CommentsLoaded(id, false, result),
            )
        }
    }

    /// Starts whatever request the current route still needs.
    fn load_route(&mut self) -> Task<Message> {
        let Remote::Ready(client) = &self.client else {
            // Not connected yet; `Connected` calls this again.
            return Task::none();
        };
        let client = client.clone();

        match &self.route {
            Route::Home => {
                if matches!(self.home, Remote::Ready(_) | Remote::Loading) {
                    return Task::none();
                }
                self.home = Remote::Loading;
                Task::perform(async move { client.home().await }, Message::HomeLoaded)
            }
            Route::Recommended => {
                if matches!(self.recommended, Remote::Ready(_) | Remote::Loading) {
                    return Task::none();
                }
                self.recommended = Remote::Loading;
                Task::perform(
                    async move { client.feed().await },
                    Message::RecommendedLoaded,
                )
            }
            Route::Search(query) => {
                if matches!(self.search, Remote::Loading) {
                    return Task::none();
                }
                self.search = Remote::Loading;
                let query = query.clone();
                let options = self.search_options;
                Task::perform(
                    async move {
                        let result = client.search_with(&query, &options).await;
                        (query, result)
                    },
                    |(query, result)| Message::SearchLoaded(query, false, result),
                )
            }
            Route::Channel(id) => {
                if matches!(self.channel, Remote::Loading) {
                    return Task::none();
                }
                self.channel = Remote::Loading;
                let id = id.clone();
                Task::perform(
                    async move {
                        let result = client.channel_page(&id).await;
                        (id, result)
                    },
                    |(id, result)| Message::ChannelLoaded(id, Box::new(result)),
                )
            }
            Route::Playlist(id) => {
                if matches!(self.playlist, Remote::Ready(_) | Remote::Loading) {
                    return Task::none();
                }
                self.playlist = Remote::Loading;
                let id = id.clone();
                Task::perform(
                    async move {
                        let result = client.playlist(&id).await;
                        (id, result)
                    },
                    |(id, result)| Message::PlaylistLoaded(id, Box::new(result)),
                )
            }
            Route::SubscribedChannels => {
                if !self.signed_in
                    || matches!(self.subscribed_channels, Remote::Ready(_) | Remote::Loading)
                {
                    return Task::none();
                }
                self.subscribed_channels = Remote::Loading;
                Task::perform(
                    async move { client.subscribed_channels().await },
                    Message::SubscribedChannelsLoaded,
                )
            }
            Route::Subscriptions | Route::History => {
                // Without an account the page says so instead of loading.
                if !self.signed_in || matches!(self.feed, Remote::Loading) {
                    return Task::none();
                }
                self.feed = Remote::Loading;
                let route = self.route.clone();
                Task::perform(
                    async move {
                        let result = match route {
                            Route::History => client.history().await,
                            _ => client.subscriptions().await,
                        };
                        (route, result)
                    },
                    |(route, result)| Message::FeedLoaded(route, result),
                )
            }
            // The cache's size, as the settings page shows it.
            Route::Settings => match self.disk_cache.clone() {
                Some(cache) => Task::perform(async move { cache.usage().await }, Message::CacheUsage),
                None => Task::none(),
            },
            Route::SignIn => {
                if !matches!(self.sign_in, SignIn::Idle) {
                    return Task::none();
                }
                self.sign_in = SignIn::Requesting;
                Task::perform(
                    async move { client.begin_sign_in().await },
                    Message::SignInCodeReady,
                )
            }
            Route::Watch(id) => {
                if matches!(self.watch, Remote::Loading) {
                    return Task::none();
                }
                self.watch = Remote::Loading;
                // Two requests: the streams come back first and start the
                // player while the page around it is still loading.
                let page = {
                    let (id, client) = (id.clone(), client.clone());
                    Task::perform(
                        async move {
                            let result = client.watch(&id).await;
                            (id, result)
                        },
                        |(id, result)| Message::WatchLoaded(id, Box::new(result)),
                    )
                };
                let storyboard = if self.watch_state.storyboard.is_none() {
                    let (id, client) = (id.clone(), client.clone());
                    Task::perform(
                        async move {
                            let result = client.storyboard(&id).await;
                            (id, result)
                        },
                        |(id, result)| Message::StoryboardLoaded(id, result),
                    )
                } else {
                    Task::none()
                };
                let prefetched = if self.watch_state.streams.is_empty() {
                    let id = id.clone();
                    self.take_prefetched(&id)
                } else {
                    None
                };
                let Route::Watch(id) = &self.route else {
                    return Task::none();
                };
                let streams = if let Some(streams) = prefetched {
                    self.watch_state.player_error = None;
                    Task::done(Message::StreamsLoaded(id.clone(), Ok(streams)))
                } else if self.watch_state.streams.is_empty() {
                    self.watch_state.player_error = None;
                    let id = id.clone();
                    Task::perform(
                        async move {
                            let result = client.streams(&id).await;
                            (id, result)
                        },
                        |(id, result)| Message::StreamsLoaded(id, result),
                    )
                } else {
                    Task::none()
                };
                Task::batch([streams, page, storyboard, self.load_community()])
            }
        }
    }

    /// Streams fetched ahead for `id` that are still fresh.
    fn prefetch_ready(&self, id: &str) -> Option<&Vec<StreamOption>> {
        self.prefetched
            .get(id)
            .filter(|(at, _)| at.elapsed() < PREFETCH_FRESH)
            .map(|(_, streams)| streams)
    }

    /// Takes the streams fetched ahead for `id`, if they are still fresh.
    fn take_prefetched(&mut self, id: &str) -> Option<Vec<StreamOption>> {
        let fresh = self.prefetch_ready(id).is_some();
        let (_, streams) = self.prefetched.remove(id)?;
        fresh.then_some(streams)
    }

    /// Fetches who is signed in, for the masthead.
    fn load_account(&self) -> Task<Message> {
        match &self.client {
            Remote::Ready(client) if self.signed_in => {
                let client = client.clone();
                Task::perform(async move { client.account().await }, Message::AccountLoaded)
            }
            _ => Task::none(),
        }
    }

    /// Whether the watch page of `id` is the one open.
    fn watching(&self, id: &str) -> bool {
        matches!(&self.route, Route::Watch(current) if current == id)
    }

    /// Asks the third-party services that are switched on about the video
    /// being watched, for what they have not answered yet.
    fn load_community(&mut self) -> Task<Message> {
        let Route::Watch(id) = &self.route else {
            return Task::none();
        };
        let mut tasks = Vec::new();
        if self.settings.dislikes && self.watch_state.votes.is_none() {
            let id = id.clone();
            tasks.push(Task::perform(
                async move {
                    let result = hh_api::community::votes(&id).await;
                    (id, result)
                },
                |(id, result)| Message::VotesLoaded(id, result),
            ));
        }
        if self.settings.sponsorblock && self.watch_state.segments.is_empty() {
            let id = id.clone();
            // Asked for every category, so changing the choice later needs
            // no new request; `skip_segments` filters.
            let categories: Vec<String> = hh_api::community::CATEGORIES
                .iter()
                .map(|(key, _)| (*key).to_owned())
                .collect();
            tasks.push(Task::perform(
                async move {
                    let result = hh_api::community::segments(&id, &categories).await;
                    (id, result)
                },
                |(id, result)| Message::SegmentsLoaded(id, result),
            ));
        }
        if self.signed_in && !self.watch_state.rating_asked {
            self.watch_state.rating_asked = true;
            if let Remote::Ready(client) = &self.client {
                let (client, id) = (client.clone(), id.clone());
                tasks.push(Task::perform(
                    async move {
                        let result = client.video_state(&id).await;
                        (id, result)
                    },
                    |(id, result)| Message::VideoStateLoaded(id, result),
                ));
            }
        }
        if self.settings.dearrow && self.watch_state.dearrow_title.is_none() {
            let id = id.clone();
            tasks.push(Task::perform(
                async move {
                    let result = hh_api::community::title(&id).await;
                    (id, result)
                },
                |(id, result)| Message::DeArrowLoaded(id, result),
            ));
        }
        Task::batch(tasks)
    }

    /// SponsorBlock segments chosen in Settings, by their index in
    /// `watch_state.segments`.
    pub fn skippable_segments(&self) -> impl Iterator<Item = (usize, &hh_api::community::Segment)> {
        let on = self.settings.sponsorblock;
        self.watch_state
            .segments
            .iter()
            .enumerate()
            .filter(move |(_, segment)| {
                on && self
                    .settings
                    .sponsorblock_categories
                    .contains(&segment.category)
            })
    }

    /// Jumps past a SponsorBlock segment playback has run into. Each is
    /// skipped once: seeking back into one plays it.
    fn skip_segments(&mut self) {
        if !matches!(self.route, Route::Watch(_)) || !self.player.state().wants_playback() {
            return;
        }
        let position = self.player.position().as_secs_f64();
        let hit = self
            .skippable_segments()
            .find(|(index, segment)| {
                !self.watch_state.skipped.contains(index)
                    && position >= segment.start
                    && position < segment.end - 0.5
                    // Only when playback ran into it, not after a seek
                    // landed well inside it.
                    && position < segment.start + 1.5
            })
            .map(|(index, segment)| (index, segment.end, segment.label().to_owned()));
        let Some((index, end, label)) = hit else {
            return;
        };
        self.watch_state.skipped.push(index);
        // Segment times are submitted by SponsorBlock's users: a huge or
        // broken end made `from_secs_f64` panic. Past the end is the end.
        let end = match self.player.duration() {
            Some(duration) => end.min(duration.as_secs_f64()),
            None => end,
        };
        let Ok(target) = Duration::try_from_secs_f64(end) else {
            log::debug!("SponsorBlock: ignoring a segment ending at {end}");
            return;
        };
        match self.player.seek(target) {
            Ok(()) => {
                log::info!("SponsorBlock: skipped {label} to {end:.1}s");
                self.watch_state.skip_notice = Some((label, Instant::now()));
            }
            Err(e) => log::debug!("SponsorBlock skip failed: {e}"),
        }
    }

    fn show_watch_page(&mut self, page: WatchPage) -> Task<Message> {
        let mut urls: Vec<String> = page
            .related
            .iter()
            .map(VideoSummary::thumbnail_url)
            .collect();
        urls.extend(page.channel.avatar_url.clone());

        let discussion = self.load_discussion(page.id.clone(), page.is_live);
        self.watch = Remote::Ready(page);
        // Like `--at`, these apply to the video named on the command line.
        let mut tasks = vec![self.fetch_images(urls), discussion];
        if std::mem::take(&mut self.options.captions) {
            tasks.push(Task::done(Message::ToggleCaptions));
        }
        if let Some(menu) = self.options.menu.take() {
            tasks.push(Task::done(Message::ToggleMenu(menu)));
        }
        if std::mem::take(&mut self.options.fullscreen) {
            tasks.push(Task::done(Message::ToggleFullscreen));
        }
        Task::batch(tasks)
    }

    /// Adds a video whose playback is starting to the account's YouTube
    /// watch history, as YouTube's own players do.
    fn mark_watched(&self, id: String) -> Task<Message> {
        let Remote::Ready(client) = &self.client else {
            return Task::none();
        };
        if !self.signed_in {
            return Task::none();
        }
        let client = client.clone();
        Task::perform(
            async move {
                let result = client.mark_watched(&id).await;
                (id, result)
            },
            |(id, result)| Message::MarkedWatched(id, result),
        )
    }

    fn play_stream(&mut self, index: usize) {
        let Some(stream) = self.watch_state.streams.get(index) else {
            return;
        };
        self.watch_state.stream = index;
        self.watch_state.player_error = None;
        log::info!(
            "playing stream {index}: {} ({:?})",
            stream.label,
            stream.kind
        );

        // A backend that can start at a position opens the new stream there,
        // so nothing of the video's start shows first.
        let start = if self.player.capabilities().start_position {
            self.watch_state.resume_at.take()
        } else {
            None
        };
        let loaded = match start {
            Some(start) => self.player.load_at(media_source(stream), start),
            None => self.player.load(media_source(stream)),
        };
        if let Err(e) = loaded {
            log::warn!("player rejected stream {index}: {e}");
            self.stream_failed(e.to_string());
        }
    }

    /// Moves on to the next untried stream, or surfaces the error.
    fn stream_failed(&mut self, error: String) {
        let current = self.watch_state.stream;
        // The next stream carries on from here.
        if self.watch_state.resume_at.is_none() && self.player.position() > Duration::ZERO {
            self.watch_state.resume_at = Some(self.player.position());
        }
        if !self.watch_state.failed_streams.contains(&current) {
            self.watch_state.failed_streams.push(current);
        }
        // Streams are ordered best first: step down before trying anything
        // above the one that just failed.
        let untried = |i: &usize| !self.watch_state.failed_streams.contains(i);
        let next = (current + 1..self.watch_state.streams.len())
            .find(untried)
            .or_else(|| (0..current).rev().find(untried));
        match next {
            Some(next) => {
                log::warn!("stream {current} failed ({error}); falling back to stream {next}");
                self.play_stream(next);
            }
            None => self.watch_state.player_error = Some(error),
        }
    }

    fn handle_player_events(&mut self, events: Vec<PlayerEvent>) {
        for event in events {
            log::debug!("player: {event:?}");
            match event {
                PlayerEvent::Loaded { .. } => {
                    log::info!("first picture after {:.1?}", self.opened.elapsed());
                }
                PlayerEvent::Error(error) => self.stream_failed(error),
                PlayerEvent::EndOfStream => {
                    if let (Route::Watch(id), Some(duration)) = (&self.route, self.player.duration())
                    {
                        self.progress.record(id, duration, duration);
                        self.progress.save();
                        // The tick that delivered this goes on to the next.
                        self.autoplay_next = Some(self.route.clone());
                    }
                }
                PlayerEvent::StateChanged(_) => {}
            }
        }
    }

    /// Keeps the volume for the next launch (written with the watch
    /// progress, not on every step of a slider drag).
    fn remember_volume(&mut self) {
        self.settings.volume = Some(self.player.volume());
        self.settings_dirty = true;
    }

    /// The storyboard frame for where the pointer is over the seek bar: its
    /// sheet's URL and its place on the sheet.
    pub fn preview_frame(&self) -> Option<(String, u32, u32)> {
        let fraction = self.watch_state.seek_hover?;
        let storyboard = self.watch_state.storyboard.as_ref()?;
        let duration = self.player.duration()?.as_secs_f64();
        Some(storyboard.frame(f64::from(fraction) * duration, duration))
    }

    /// Notes how far the current video has played, if one is playing.
    /// Writes what is kept between runs, before quitting.
    fn persist(&mut self) {
        self.note_progress();
        self.progress.save();
        if self.settings.cache_clear_on_exit {
            self.descriptions.clear();
            if let Some(cache) = &self.disk_cache {
                cache.clear_now();
            }
        } else {
            self.descriptions.save(self.settings.cache_limits());
        }
        if std::mem::take(&mut self.settings_dirty) {
            self.settings.save();
        }
    }

    fn note_progress(&mut self) {
        let Route::Watch(id) = &self.route else {
            return;
        };
        // Not before a pending resume has been applied: the position is
        // still the start then, and would overwrite the real one.
        if self.watch_state.resume_at.is_some() {
            return;
        }
        if let Some(duration) = self.player.duration() {
            self.progress.record(id, self.player.position(), duration);
        }
    }

    /// Applies a pending start position once the stream is really running.
    /// Seeking a pipeline that is still settling can stall it.
    fn resume_if_ready(&mut self) {
        if self.watch_state.resume_at.is_none()
            || self.player.state() != PlaybackState::Playing
            || self.player.position() < Duration::from_millis(500)
        {
            return;
        }
        if let Some(position) = self.watch_state.resume_at.take() {
            if let Err(e) = self.player.seek(position) {
                log::warn!("could not resume at {position:?}: {e}");
            }
        }
    }

    /// Requests every URL that is not cached or in flight yet.
    /// Descriptions of the channels whose rows are on or near the screen,
    /// on the All subscriptions page as rows, unless read recently.
    fn fetch_channel_descriptions(&mut self) -> Task<Message> {
        if self.route != Route::SubscribedChannels || !self.settings.channel_rows {
            return Task::none();
        }
        let Remote::Ready(channels) = &self.subscribed_channels else {
            return Task::none();
        };
        // Only what is on screen now: rows scrolled past are not worth
        // waiting behind.
        self.description_queue = self
            .visible_channels(channels.len())
            .filter_map(|i| channels.get(i))
            .filter(|channel| {
                !self.descriptions.is_fresh(&channel.id)
                    && !self.descriptions_in_flight.contains(&channel.id)
            })
            .map(|channel| channel.id.clone())
            .collect();
        self.request_descriptions()
    }

    /// Asks for queued descriptions while fewer than `DESCRIPTION_REQUESTS`
    /// are on their way.
    fn request_descriptions(&mut self) -> Task<Message> {
        let Remote::Ready(client) = &self.client else {
            return Task::none();
        };
        let mut tasks = Vec::new();
        while self.descriptions_in_flight.len() < DESCRIPTION_REQUESTS {
            let Some(id) = self.description_queue.pop_front() else {
                break;
            };
            self.descriptions_in_flight.insert(id.clone());
            let client = client.clone();
            tasks.push(Task::perform(
                async move {
                    let result = client.channel_description(&id).await;
                    (id, result)
                },
                |(id, result)| Message::ChannelDescriptionLoaded(id, result),
            ));
        }
        Task::batch(tasks)
    }

    fn fetch_images(&mut self, urls: Vec<String>) -> Task<Message> {
        let Remote::Ready(client) = &self.client else {
            return Task::none();
        };
        let mut urls = urls;
        if self.images.len() + urls.len() > self.settings.memory_images() {
            // Crude but bounded: start over, with what is on screen first.
            self.images.clear();
            let mut visible = self.visible_thumbnails();
            visible.append(&mut urls);
            urls = visible;
        }

        let mut tasks = Vec::new();
        for url in urls {
            if self.images.contains_key(&url) {
                continue;
            }
            self.images.insert(url.clone(), None);
            let client = client.clone();
            let disk = self.disk_cache.clone();
            tasks.push(Task::perform(
                async move {
                    // From disk if it was seen before; else downloaded, and
                    // kept for next time.
                    if let Some(disk) = &disk {
                        if let Some(bytes) = disk.get(&url).await {
                            return (url, Ok(bytes));
                        }
                    }
                    let result = client.fetch_image(&url).await;
                    if let (Some(disk), Ok(bytes)) = (&disk, &result) {
                        disk.put(&url, bytes.clone()).await;
                    }
                    (url, result)
                },
                |(url, result)| Message::ImageLoaded(url, result),
            ));
        }
        Task::batch(tasks)
    }

    /// Puts the cache settings in force: the folder is trimmed to them
    /// (emptied if the cache is now off), and so are the descriptions.
    fn apply_cache_limits(&mut self) -> Task<Message> {
        let limits = self.settings.cache_limits();
        if !limits.enabled() {
            self.descriptions.clear();
        }
        let Some(cache) = self.disk_cache.as_ref().map(|c| c.with_limits(limits)) else {
            return Task::none();
        };
        self.disk_cache = Some(cache.clone());
        Task::perform(async move { cache.trim().await }, Message::CacheUsage)
    }

    pub fn image(&self, url: &str) -> Option<&image::Handle> {
        self.images.get(url)?.as_ref()
    }

    /// Whether the control bar is shown over a fullscreen video: while the
    /// mouse is in use, while seeking, and whenever the video is not running.
    pub fn fullscreen_controls_visible(&self) -> bool {
        self.pointer_active.elapsed() < CONTROLS_LINGER
            || self.watch_state.seek_preview.is_some()
            || !matches!(
                self.player.state(),
                PlaybackState::Playing | PlaybackState::Buffering
            )
    }

    pub fn playback_state(&self) -> PlaybackState {
        self.player.state()
    }

    fn maybe_screenshot(&mut self) -> Task<Message> {
        let Some(target) = &self.options.screenshot else {
            return Task::none();
        };
        if self.screenshot_requested || self.started.elapsed() < target.after {
            return Task::none();
        }
        self.screenshot_requested = true;
        iced::window::latest()
            .and_then(iced::window::screenshot)
            .map(Message::ScreenshotTaken)
    }
}

/// Adds a further page to a list. Pages overlap at times; a video already
/// in the list is not added twice.
fn append_page(videos: &mut Vec<VideoSummary>, continuation: &mut Option<String>, page: VideoPage) {
    // A set, not a scan per video: lists run to thousands.
    let mut known: HashSet<String> = videos.iter().map(|video| video.id.clone()).collect();
    videos.extend(
        page.videos
            .into_iter()
            .filter(|video| known.insert(video.id.clone())),
    );
    *continuation = page.continuation;
}

/// Keyboard shortcuts. Ctrl combinations work everywhere; plain keys only
/// when no widget (the search box) took the key press for itself.
fn shortcut(
    event: iced::Event,
    status: iced::event::Status,
    _window: iced::window::Id,
) -> Option<Message> {
    use iced::keyboard::{key::Named, Event, Key};

    // The mouse's back and forward buttons, wherever the pointer is.
    if let iced::Event::Mouse(iced::mouse::Event::ButtonPressed(button)) = event {
        return match button {
            iced::mouse::Button::Back => Some(Message::Back),
            iced::mouse::Button::Forward => Some(Message::Forward),
            _ => None,
        };
    }
    let iced::Event::Keyboard(Event::KeyPressed { key, modifiers, .. }) = event else {
        return None;
    };
    match key.as_ref() {
        Key::Named(Named::BrowserBack) => return Some(Message::Back),
        Key::Named(Named::BrowserForward) => return Some(Message::Forward),
        Key::Named(Named::ArrowLeft) if modifiers.alt() => return Some(Message::Back),
        Key::Named(Named::ArrowRight) if modifiers.alt() => return Some(Message::Forward),
        _ => {}
    }
    if modifiers.command() {
        return match key.as_ref() {
            Key::Character("=" | "+") => Some(Message::Zoom(Zoom::In)),
            Key::Character("-") => Some(Message::Zoom(Zoom::Out)),
            Key::Character("0") => Some(Message::Zoom(Zoom::Reset)),
            _ => None,
        };
    }
    if status == iced::event::Status::Captured || modifiers.alt() || modifiers.logo() {
        return None;
    }
    match key.as_ref() {
        Key::Named(Named::Escape) => Some(Message::ExitFullscreen),
        Key::Named(Named::F11) | Key::Character("f") => Some(Message::ToggleFullscreen),
        Key::Named(Named::Space) | Key::Character("k") => Some(Message::TogglePlayback),
        Key::Character("m") => Some(Message::ToggleMute),
        Key::Character("c") => Some(Message::ToggleCaptions),
        // The keyboard never brings the fullscreen controls back; only the
        // mouse does. These work the same windowed and fullscreen.
        Key::Named(Named::ArrowLeft) => Some(Message::SeekBy(-SEEK_STEP)),
        Key::Named(Named::ArrowRight) => Some(Message::SeekBy(SEEK_STEP)),
        Key::Named(Named::ArrowUp) => Some(Message::VolumeBy(VOLUME_STEP)),
        Key::Named(Named::ArrowDown) => Some(Message::VolumeBy(-VOLUME_STEP)),
        // YouTube's own keys: J and L jump ten seconds, the digits to that
        // tenth of the video, Home and End to either end, < and > change speed.
        Key::Character("j") => Some(Message::SeekBy(-JUMP_STEP)),
        Key::Character("l") => Some(Message::SeekBy(JUMP_STEP)),
        Key::Character("<") => Some(Message::SpeedStep(false)),
        Key::Character(">") => Some(Message::SpeedStep(true)),
        Key::Named(Named::Home) => Some(Message::SeekFraction(0.0)),
        Key::Named(Named::End) => Some(Message::SeekFraction(0.999)),
        Key::Character(digit) if digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() => {
            Some(Message::SeekFraction(f64::from(digit.as_bytes()[0] - b'0') / 10.0))
        }
        _ => None,
    }
}

fn pointer_activity(
    event: iced::Event,
    _status: iced::event::Status,
    _window: iced::window::Id,
) -> Option<Message> {
    use iced::mouse::Event;

    matches!(
        event,
        iced::Event::Mouse(Event::CursorMoved { .. } | Event::ButtonPressed(_))
    )
    .then_some(Message::PointerActive)
}

/// The only place the API's stream description meets the player's.
fn media_source(stream: &StreamOption) -> MediaSource {
    match (stream.kind, &stream.audio_url) {
        // Two inputs to keep in sync, whether files or playlists.
        (StreamKind::Split | StreamKind::Hls, Some(audio_url)) => MediaSource::Split {
            video_url: stream.url.clone(),
            audio_url: audio_url.clone(),
        },
        (StreamKind::Hls, _) => MediaSource::Manifest {
            url: stream.url.clone(),
            max_height: stream.height,
        },
        (StreamKind::Progressive | StreamKind::Split, _) => MediaSource::muxed(stream.url.clone()),
    }
}

/// Resolution a video starts at when the backend offers a choice: sharp
/// enough for the 854x480 player, cheap enough to decode on anything.

/// Keeps the streams this backend can play, best first, and picks the one to
/// start with.
///
/// Fixed-resolution streams are sorted tallest first, one per resolution.
/// Where a resolution comes in several kinds the simplest transport wins:
/// one file, then HLS (small sequential requests, which YouTube's servers
/// accept most reliably), then a split pair. Streams without a fixed
/// resolution go last.
fn arrange_streams(
    streams: Vec<StreamOption>,
    capabilities: Capabilities,
    preferred_height: u32,
) -> (Vec<StreamOption>, usize) {
    let mut streams: Vec<StreamOption> = streams
        .into_iter()
        .filter(|s| match (s.kind, s.height, &s.audio_url) {
            (StreamKind::Progressive, ..) => true,
            (StreamKind::Split, _, audio) => capabilities.split_streams && audio.is_some(),
            // A master playlist: for backends that adapt by themselves.
            (StreamKind::Hls, None, _) => capabilities.adaptive_manifests,
            // One resolution's playlist, with its audio in a second one...
            (StreamKind::Hls, Some(_), Some(_)) => capabilities.split_streams,
            // ...or carrying its own.
            (StreamKind::Hls, Some(_), None) => capabilities.manifest_variants,
        })
        .collect();

    // Next to its own resolutions a master playlist is redundant.
    if streams
        .iter()
        .any(|s| s.kind == StreamKind::Hls && s.height.is_some())
    {
        streams.retain(|s| s.kind != StreamKind::Hls || s.height.is_some());
    }

    let rank = |kind: StreamKind| match kind {
        StreamKind::Progressive => 0,
        StreamKind::Hls => 1,
        StreamKind::Split => 2,
    };
    // Stable sorts: equal keys keep the order the API gave them.
    streams.sort_by_key(|s| rank(s.kind));
    let mut heights = Vec::new();
    streams.retain(|s| match s.height {
        Some(height) if heights.contains(&height) => false,
        Some(height) => {
            heights.push(height);
            true
        }
        None => true,
    });
    streams.sort_by_key(|s| std::cmp::Reverse(s.height));

    let preferred = streams
        .iter()
        .position(|s| s.height.is_some_and(|h| h <= preferred_height))
        .unwrap_or(0);
    (streams, preferred)
}

/// Binary PPM: no encoder dependency, and every image tool reads it.
fn write_ppm(path: &std::path::Path, screenshot: &iced::window::Screenshot) -> std::io::Result<()> {
    use std::io::Write;

    let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
    write!(
        file,
        "P6\n{} {}\n255\n",
        screenshot.size.width, screenshot.size.height
    )?;
    for pixel in screenshot.rgba.as_chunks::<4>().0 {
        file.write_all(&pixel[..3])?;
    }
    file.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(kind: StreamKind, height: Option<u32>) -> StreamOption {
        StreamOption {
            label: height.map_or("HD".to_owned(), |h| format!("{h}p")),
            kind,
            url: "https://example.invalid/v".to_owned(),
            audio_url: (kind == StreamKind::Split).then(|| "https://example.invalid/a".to_owned()),
            height,
        }
    }

    fn offered() -> Vec<StreamOption> {
        vec![
            stream(StreamKind::Progressive, Some(360)),
            stream(StreamKind::Hls, Some(1080)),
            stream(StreamKind::Hls, Some(720)),
            stream(StreamKind::Hls, Some(360)),
            stream(StreamKind::Hls, None),
            stream(StreamKind::Split, Some(2160)),
            stream(StreamKind::Split, Some(1080)),
        ]
    }

    fn summary(streams: &[StreamOption]) -> Vec<(StreamKind, Option<u32>)> {
        streams.iter().map(|s| (s.kind, s.height)).collect()
    }

    #[test]
    fn full_backend_gets_one_entry_per_height_and_starts_at_720p() {
        let caps = Capabilities {
            split_streams: true,
            adaptive_manifests: true,
            manifest_variants: true,
            ..Capabilities::default()
        };
        let (streams, preferred) = arrange_streams(offered(), caps, 720);
        assert_eq!(
            summary(&streams),
            vec![
                (StreamKind::Split, Some(2160)),
                (StreamKind::Hls, Some(1080)),
                (StreamKind::Hls, Some(720)),
                (StreamKind::Progressive, Some(360)),
            ]
        );
        assert_eq!(preferred, 2);
    }

    #[test]
    fn adaptive_only_backend_gets_one_hls_entry() {
        let caps = Capabilities {
            split_streams: false,
            adaptive_manifests: true,
            manifest_variants: false,
            ..Capabilities::default()
        };
        let (streams, preferred) = arrange_streams(offered(), caps, 720);
        assert_eq!(
            summary(&streams),
            vec![
                (StreamKind::Progressive, Some(360)),
                (StreamKind::Hls, None)
            ]
        );
        assert_eq!(streams[1].label, "HD");
        assert_eq!(preferred, 0);
    }

    #[test]
    fn bare_backend_keeps_only_single_files() {
        let (streams, preferred) = arrange_streams(offered(), Capabilities::default(), 720);
        assert_eq!(
            summary(&streams),
            vec![(StreamKind::Progressive, Some(360))]
        );
        assert_eq!(preferred, 0);
    }
}
