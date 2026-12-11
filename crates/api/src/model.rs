//! Plain data the rest of the application works with.
//!
//! These types are owned by this crate on purpose: nothing from innertube-rs
//! appears in them, so an upstream change (or a different data source
//! entirely) never ripples past `hh-api`.

use std::time::Duration;

/// A video as it appears in a grid, a result list or the related column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoSummary {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub channel_id: Option<String>,
    /// Display text, e.g. `"1,234,567 views"` or `"11M views"`.
    pub views: Option<String>,
    /// Display text, e.g. `"3 weeks ago"`.
    pub published: Option<String>,
    /// Display text, e.g. `"12:09"`.
    pub duration: Option<String>,
    pub description: Option<String>,
    pub is_live: bool,
}

impl VideoSummary {
    /// 320x180 thumbnail. Built from the id rather than taken from the API
    /// response: the URL scheme is stable, always JPEG, and unsigned.
    pub fn thumbnail_url(&self) -> String {
        format!("https://i.ytimg.com/vi/{}/mqdefault.jpg", self.id)
    }
}

/// A titled row of videos on the home page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shelf {
    pub title: String,
    pub videos: Vec<VideoSummary>,
}

/// Some of the home page's shelves, and where the page goes on from them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomePage {
    pub shelves: Vec<Shelf>,
    /// Pass to `Client::more_home` for the next shelves; `None` at the end.
    pub more: Option<HomeMore>,
}

/// The sprite sheets of small frames YouTube shows over the seek bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Storyboard {
    /// One frame's size in pixels.
    pub width: u32,
    pub height: u32,
    /// Frames in all, and how a sheet lays them out.
    pub count: u32,
    pub columns: u32,
    pub rows: u32,
    /// Time between frames; 0 when the frames spread over the whole video.
    pub interval_ms: u32,
    /// Sheet URL with `$M` where the sheet number goes.
    pub(crate) url: String,
}

impl Storyboard {
    /// The sheet holding the frame for `seconds` into a video `duration`
    /// seconds long, and where on it that frame is (left, top), in pixels.
    pub fn frame(&self, seconds: f64, duration: f64) -> (String, u32, u32) {
        let index = if self.interval_ms > 0 {
            (seconds * 1000.0 / f64::from(self.interval_ms)) as u32
        } else if duration > 0.0 {
            (seconds / duration * f64::from(self.count)) as u32
        } else {
            0
        };
        let index = index.min(self.count.saturating_sub(1));
        let per_sheet = (self.columns * self.rows).max(1);
        let sheet = index / per_sheet;
        let cell = index % per_sheet;
        let x = (cell % self.columns.max(1)) * self.width;
        let y = (cell / self.columns.max(1)) * self.height;
        (self.url.replace("$M", &sheet.to_string()), x, y)
    }
}

/// A run of videos from the endless recommended feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedPage {
    pub videos: Vec<VideoSummary>,
    /// Pass to `Client::more_feed` for the next run; `None` at the very end.
    pub more: Option<FeedMore>,
}

/// Where the recommended feed continues. Opaque outside this crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedMore(pub(crate) FeedNext);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FeedNext {
    /// The account's recommendations: a continuation token of the TV page,
    /// and the rows of the shelves read so far.
    Account(String, AccountRows),
    /// The TV page has ended: more of each of its shelves' rows, in turn.
    Rows(AccountRows),
    /// Topic searches mixed together, each read page by page.
    Topics(TopicCursor),
}

/// Where the account's shelves' rows continue, once the TV home page has
/// run out of shelves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AccountRows {
    /// A continuation token per row still going, read in turn.
    pub tokens: std::collections::VecDeque<RowToken>,
    /// How many times the home page has been read afresh after its rows
    /// ran out; each read brings a new mix of recommendations.
    pub refreshes: u8,
    /// Every video the account's feed has brought so far. Shelves share
    /// videos, so a row that brings none of its own has looped round to the
    /// others' and is dropped.
    pub seen: std::collections::HashSet<String>,
}

/// Where one home shelf's row goes on, and the shelf's title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RowToken {
    pub title: String,
    pub token: String,
}

/// How far each topic of the mixed feed has been read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TopicCursor {
    /// The topic the next load starts from.
    pub start: usize,
    pub topics: Vec<TopicState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TopicState {
    Fresh,
    /// The search's continuation after the pages already shown.
    Next(String),
    Done,
}

/// Where the home page continues. Opaque outside this crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeMore(pub(crate) HomeNext);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HomeNext {
    /// The account's recommendations: a continuation token of the TV page,
    /// and the rows of the shelves read so far.
    Account(String, AccountRows),
    /// The TV page has ended: more of each of its shelves' rows, in turn.
    Rows(AccountRows),
    /// Topic shelves, from this index into the topic list on.
    Topics(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelSummary {
    pub id: String,
    pub name: String,
    /// `@handle`, where the page gives one.
    pub handle: Option<String>,
    pub avatar_url: Option<String>,
    /// Display text, e.g. `"1.26M subscribers"`.
    pub subscribers: Option<String>,
}

/// How a stream is packaged; decides which player backends can open it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    /// One progressive file with audio and video.
    Progressive,
    /// HLS. With a `height`, `url` is the playlist of that one resolution
    /// and `audio_url`, if set, the playlist of its audio. Without a height,
    /// `url` is the master playlist listing them all.
    Hls,
    /// A video-only file plus a separate audio file ([`StreamOption::audio_url`]).
    /// This is how YouTube serves everything above 360p.
    Split,
}

/// One way of playing a video. A watch page offers these best-first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamOption {
    /// Short label for a quality menu, e.g. `"360p"`, `"1080p60"` or `"HD"`.
    pub label: String,
    pub kind: StreamKind,
    /// Signed, short-lived URL. Do not cache across sessions.
    pub url: String,
    /// The separate audio of a [`StreamKind::Split`] or [`StreamKind::Hls`]
    /// stream.
    pub audio_url: Option<String>,
    /// Picture height in pixels, when it is fixed and known.
    pub height: Option<u32>,
}

/// Everything the watch page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchPage {
    pub id: String,
    pub title: String,
    pub channel: ChannelSummary,
    pub description: String,
    pub view_count: Option<u64>,
    pub duration: Option<Duration>,
    pub is_live: bool,
    /// As YouTube words it, e.g. `"Mar 14, 2014"`.
    pub published: Option<String>,
    /// As YouTube words it, e.g. `"1.2M"`.
    pub likes: Option<String>,
    pub related: Vec<VideoSummary>,
    /// Pass to [`Client::more_related`](crate::Client::more_related).
    pub related_continuation: Option<String>,
}

/// A page of videos and how to get the next one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VideoPage {
    pub videos: Vec<VideoSummary>,
    /// Channels among search results; empty everywhere else.
    pub channels: Vec<ChannelSummary>,
    /// Playlists among search results; empty everywhere else.
    pub playlists: Vec<PlaylistSummary>,
    pub continuation: Option<String>,
}

/// The search filters Hitchhiker's "Filters" panel offered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct SearchOptions {
    pub date: SearchDate,
    pub kind: SearchKind,
    pub length: SearchLength,
    pub sort: SearchSort,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SearchDate {
    #[default]
    Any,
    Today,
    Week,
    Month,
    Year,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SearchKind {
    /// Videos, with matching channels first.
    #[default]
    All,
    Videos,
    Channels,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SearchLength {
    #[default]
    Any,
    /// Under four minutes.
    Short,
    /// Four to twenty minutes.
    Medium,
    /// Over twenty minutes.
    Long,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SearchSort {
    #[default]
    Relevance,
    ViewCount,
}

/// A channel and its most recent uploads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelPage {
    pub channel: ChannelSummary,
    pub uploads: VideoPage,
    /// The wide channel art over the page, if the channel has any.
    pub banner_url: Option<String>,
    /// Fetches the About tab with [`Client::channel_about`](crate::Client::channel_about).
    pub about_token: Option<String>,
}

/// A playlist as a channel's Playlists tab lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistSummary {
    pub id: String,
    pub title: String,
    pub thumbnail_url: Option<String>,
    /// Display text, e.g. `"95 videos"`.
    pub count: Option<String>,
}

/// A page of playlists and how to get the next one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlaylistsPage {
    pub playlists: Vec<PlaylistSummary>,
    pub continuation: Option<String>,
}

/// A channel's About tab. Every figure is display text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChannelAbout {
    pub description: Option<String>,
    /// E.g. `"Joined May 29, 2008"`.
    pub joined: Option<String>,
    pub views: Option<String>,
    pub videos: Option<String>,
    pub subscribers: Option<String>,
    pub country: Option<String>,
    /// E.g. `"www.youtube.com/@BlenderOfficial"`.
    pub url: Option<String>,
    pub links: Vec<ChannelLink>,
}

/// One of the links a channel lists on its About tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelLink {
    pub title: String,
    /// As shown, without a scheme, e.g. `"blender.org"`.
    pub url: String,
}

/// A playlist and its first videos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistPage {
    pub id: String,
    pub title: String,
    pub channel: Option<String>,
    pub channel_id: Option<String>,
    pub description: Option<String>,
    pub count: Option<u32>,
    pub views: Option<String>,
    pub updated: Option<String>,
    pub videos: VideoPage,
}

/// What a person needs to sign this application in: open `url` in a browser
/// on any device and type `code` there. Nothing secret passes through the
/// application; Google hands it tokens once the person has approved.
#[derive(Debug, Clone)]
pub struct SignInCode {
    pub url: String,
    pub code: String,
    /// How long the code stays valid.
    pub expires_in: Duration,
    pub(crate) client: innertube_rs::models::oauth::OAuth2ClientID,
    pub(crate) device: innertube_rs::models::oauth::DeviceAndUserCode,
}

/// One top-level comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    pub author: String,
    pub avatar_url: Option<String>,
    pub text: String,
    /// As YouTube words it, e.g. `"3 years ago"`.
    pub published: Option<String>,
    /// As YouTube words it, e.g. `"1.2K"`.
    pub likes: Option<String>,
    pub reply_count: u64,
    pub pinned: bool,
    /// Written by the channel that uploaded the video.
    pub by_uploader: bool,
    /// Pass to [`Client::comment_replies`](crate::Client::comment_replies);
    /// `None` when there are no replies.
    pub replies: Option<String>,
}

/// A page of comments and how to get the next one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommentsPage {
    /// The headline count as YouTube words it, e.g. `"4,812 Comments"`.
    pub total: Option<String>,
    pub comments: Vec<Comment>,
    /// Pass to [`Client::more_comments`](crate::Client::more_comments).
    pub continuation: Option<String>,
}

/// A subtitle language a video offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptionTrack {
    /// Language code, e.g. `"en"`; pass to
    /// [`Client::captions`](crate::Client::captions).
    pub language: String,
    /// As YouTube names it, e.g. `"English (auto-generated)"`.
    pub name: String,
    /// Produced by speech recognition rather than written by someone.
    pub automatic: bool,
}

/// One subtitle line and when it is on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caption {
    pub start: Duration,
    pub end: Duration,
    pub text: String,
}

/// A caption track: its language and its lines in playback order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Captions {
    /// Language code of the track that was found, e.g. `"en"`.
    pub language: String,
    pub lines: Vec<Caption>,
}

impl Captions {
    /// The line to show at `position`, if any.
    pub fn at(&self, position: Duration) -> Option<&str> {
        // Lines are sorted by start; the last one that has started wins,
        // which is also right for the overlapping lines of auto-captions.
        let index = self.lines.partition_point(|line| line.start <= position);
        let line = self.lines[..index].last()?;
        (position < line.end).then_some(line.text.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatKind {
    Text,
    /// A paid message ("Super Chat").
    Paid,
    /// A membership announcement.
    Member,
    /// A notice from YouTube itself; `author` is empty.
    System,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub kind: ChatKind,
    pub author: String,
    pub text: String,
    /// The amount of a paid message, e.g. `"$5.00"`.
    pub amount: Option<String>,
    /// The channel owner or one of its moderators wrote it.
    pub staff: bool,
}

/// What one poll of a live chat returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatBatch {
    pub messages: Vec<ChatMessage>,
    /// Token for the next poll; `None` when the chat has ended.
    pub continuation: Option<String>,
    /// How long the server asks to wait before polling again.
    pub poll_after: Duration,
}

/// Who is signed in, as YouTube's account switcher shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub name: String,
    /// e.g. `"@someone"`, when the account has a channel.
    pub handle: Option<String>,
    /// The largest picture offered.
    pub photo: Option<String>,
}

/// The signed-in account's rating of a video.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rating {
    Like,
    Dislike,
    #[default]
    None,
}

/// What the signed-in account has done about one video and its channel.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VideoState {
    pub rating: Rating,
    /// The video's channel, and whether the account subscribes to it.
    pub channel: Option<String>,
    pub subscribed: bool,
}
