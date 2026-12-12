//! The application's view of YouTube.
//!
//! This is the only crate that depends on `innertube-rs`. InnerTube is
//! YouTube's private API: unofficial, unversioned, and liable to change or
//! start refusing anonymous clients without notice. Keeping every upstream
//! type behind [`Client`] means such a break is fixed here, in one place.
//!
//! All methods are `async`, cancel-safe, and return `Send` futures, so they
//! can be handed straight to `iced::Task::perform`.
//!
//! Account pages (home, subscriptions, history, subscribing) go through
//! YouTube's TV client, the only one that accepts a device-flow sign-in;
//! everything public stays anonymous. See [`tv`].
//!
//! Not wrapped yet (see the TODOs at the bottom of this file): downloads,
//! comment replies.

pub mod community;
mod error;
mod extras;
mod hls;
mod model;
mod text;
mod tv;

use std::time::Duration;

use innertube_rs::endpoints::player::resolve_stream_url_full;
use innertube_rs::models::format::{FormatFilter, FormatType, QualityPreference, StreamingFormat};
use innertube_rs::models::next::RelatedVideo;
use innertube_rs::models::search::{SearchFilters, SearchTypeFilter};
use innertube_rs::models::video::{GetVideoInfoOptions, VideoInfo};
use innertube_rs::parser::nodes::video::VideoNode;
use innertube_rs::parser::{NodeListExt, Parser, YTNode};
use innertube_rs::Innertube;

pub use error::ApiError;
pub use model::{
    Account, Caption, CaptionTrack, Captions, ChannelAbout, ChannelLink, ChannelPage, ChannelSummary, ChatBatch, ChatKind, ChatMessage,
    Comment, CommentsPage, FeedMore, FeedPage, HomeMore, HomePage, SearchDate, SearchKind,
    PlaylistPage, PlaylistSummary, PlaylistsPage, SearchLength, SearchOptions, SearchSort, Shelf,
    Rating, SignInCode, Storyboard, StreamKind, StreamOption, VideoPage, VideoState, VideoSummary,
    WatchPage,
};
use model::{AccountRows, FeedNext, HomeNext, RowToken, TopicCursor, TopicState};

pub type Result<T> = std::result::Result<T, ApiError>;

/// A client playback nonce: 16 characters YouTube's players make up per
/// playback to tie its stats requests together.
fn playback_nonce() -> String {
    use std::hash::BuildHasher;
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    // Each `RandomState` is seeded at random: two of them give 128 bits.
    let random = || std::collections::hash_map::RandomState::new().hash_one(0u8);
    let mut bits = (u128::from(random()) << 64) | u128::from(random());
    (0..16)
        .map(|_| {
            let c = ALPHABET[(bits & 63) as usize] as char;
            bits >>= 6;
            c
        })
        .collect()
}

/// Shown on the home page when YouTube gives an anonymous client no feed,
/// `TOPICS_PER_PAGE` at a time as the page is scrolled.
const FALLBACK_SHELVES: &[&str] = &[
    "Music", "Gaming", "Sports", "News", "Comedy", "Science", "Movie trailers", "Animation",
    "Technology", "Cooking", "Travel", "History", "Space", "Nature documentaries", "Cars",
    "Podcasts", "Live music", "Minecraft", "Speedruns", "DIY", "Art", "Fitness", "Fashion",
    "Short films", "Retro games", "Engineering", "Animals", "Math", "Skateboarding",
    "Stand-up comedy", "Music videos", "Esports",
];
/// Topic shelves fetched per load (`topic_shelves` asks for four at once).
const TOPICS_PER_PAGE: usize = 4;
/// TV pages of the account's recommendations fetched per load.
const ACCOUNT_PAGES: usize = 2;
/// Shelf rows of the account's recommendations read at once, once the home
/// page itself has ended.
const ROWS_PER_LOAD: usize = 4;
/// New videos a load of the recommended feed's rows aims for (rows share
/// many videos, so one round of reads can bring only a handful)...
const FEED_RUN_VIDEOS: usize = 30;
/// ...in at most this many rounds of `ROWS_PER_LOAD` reads.
const FEED_RUN_ROUNDS: usize = 4;
/// Times the account's home page is read afresh, once every row has ended,
/// before the recommended feed turns to topic searches.
const ACCOUNT_REFRESHES: u8 = 8;
/// History and subscriptions: pages read at first, so the first screen is
/// full (scrolling loads the rest).
const LIST_FIRST_VIDEOS: usize = 40;
const LIST_FIRST_PAGES: usize = 4;

/// InnerTube client whose player response carries an HLS manifest.
const HLS_CLIENT: &str = "VISIONOS";
/// InnerTube client whose media URLs need no proof-of-origin token.
const STREAM_CLIENT: &str = "ANDROID_VR";

/// Tallest stream offered. Above this, decoding in software stops being a
/// given on ordinary hardware.
const MAX_SPLIT_HEIGHT: u32 = 2160;

/// Whether the player decodes video on the graphics card; see
/// [`prefer_hardware_codecs`].
static HARDWARE_CODECS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Tells stream choice whether video is decoded on the graphics card. Then
/// VP9 comes before H.264: decoders on graphics cards do far less work for
/// it (measured at 1080p60 on Intel Arc: 8.5% of the video engine for VP9,
/// 20% for H.264), its files are smaller, and nearly every card since 2017
/// decodes it. AV1 stays last: cards before about 2021 cannot decode it, and
/// in software it is the dearest of the three.
pub fn prefer_hardware_codecs(on: bool) {
    HARDWARE_CODECS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Cheapest codec to decode first. In software every machine handles H.264
/// best; on a graphics card VP9 is cheaper (see [`prefer_hardware_codecs`]).
/// Takes a MIME type or an HLS `CODECS` list.
pub(crate) fn codec_rank(codecs: &str) -> u8 {
    let hardware = HARDWARE_CODECS.load(std::sync::atomic::Ordering::Relaxed);
    if codecs.contains("vp9") || codecs.contains("vp09") {
        if hardware { 3 } else { 2 }
    } else if codecs.contains("avc1") {
        if hardware { 2 } else { 3 }
    } else if codecs.contains("av01") {
        1
    } else {
        0
    }
}

fn comments_page(
    result: innertube_rs::models::comments::CommentsResult,
    reply_tokens: Vec<Option<String>>,
) -> CommentsPage {
    // One token per thread, in order; if the counts disagree the two were
    // not read from the same list, and upstream's own tokens are all we have.
    let aligned = reply_tokens.len() == result.comments.len();
    let mut reply_tokens = reply_tokens.into_iter();
    CommentsPage {
        total: result.total_comments_text,
        comments: result
            .comments
            .into_iter()
            .map(|thread| {
                let own = aligned.then(|| reply_tokens.next().flatten()).flatten();
                let replies = own
                    .or_else(|| thread.comment.reply_continuation_token.clone())
                    .or(thread.replies_continuation_token);
                Comment {
                    replies,
                    ..comment(thread.comment)
                }
            })
            .filter(|c| !c.text.trim().is_empty())
            .collect(),
        continuation: result.continuation_token,
    }
}

fn comment(c: innertube_rs::models::comments::Comment) -> Comment {
    Comment {
        author: c.author_name,
        avatar_url: c.author_thumbnail,
        text: c.text,
        published: c.published_time,
        likes: c
            .like_count_text
            .or_else(|| c.like_count.map(|n| n.to_string()))
            .filter(|likes| !likes.is_empty() && likes != "0"),
        reply_count: c.reply_count.unwrap_or(0),
        pinned: c.is_pinned,
        by_uploader: c.is_author_channel_owner,
        replies: None,
    }
}

fn chat_message(message: innertube_rs::models::live_chat::LiveChatMessage) -> ChatMessage {
    use innertube_rs::models::live_chat::LiveChatMessage as M;
    let name = |author: Option<innertube_rs::parser::nodes::misc::author::AuthorNode>| {
        author.map(|a| a.name).unwrap_or_default()
    };
    match message {
        M::Text(m) => ChatMessage {
            kind: ChatKind::Text,
            author: name(m.author),
            text: m.message,
            amount: None,
            staff: m.is_moderator || m.is_owner,
        },
        M::SuperChat(m) => ChatMessage {
            kind: ChatKind::Paid,
            author: name(m.author),
            text: m.message.unwrap_or_default(),
            amount: Some(m.purchase_amount_text),
            staff: false,
        },
        M::Membership(m) => ChatMessage {
            kind: ChatKind::Member,
            author: name(m.author),
            text: m.message.or(m.header_subtext).unwrap_or_default(),
            amount: None,
            staff: false,
        },
        M::System(text) => ChatMessage {
            kind: ChatKind::System,
            author: String::new(),
            text,
            amount: None,
            staff: false,
        },
    }
}

/// Reads a storyboard spec: a URL template, then one
/// `width#height#count#columns#rows#interval#name#signature` per level,
/// separated by `|`. The last level has the largest frames. The name holds
/// `$M` where the sheet number goes, and keeps it.
fn parse_storyboard(spec: &str) -> Option<Storyboard> {
    let mut parts = spec.split('|');
    let base = parts.next()?;
    let levels: Vec<&str> = parts.collect();
    let (level, fields) = levels
        .iter()
        .enumerate()
        .rev()
        .map(|(i, level)| (i, level.split('#').collect::<Vec<_>>()))
        .find(|(_, fields)| fields.len() >= 8)?;
    let number = |i: usize| fields[i].parse::<u32>().ok();
    let url = base
        .replace("$L", &level.to_string())
        .replace("$N", fields[6]);
    let separator = if url.contains('?') { '&' } else { '?' };
    let storyboard = Storyboard {
        width: number(0)?,
        height: number(1)?,
        count: number(2)?,
        columns: number(3)?,
        rows: number(4)?,
        interval_ms: number(5)?,
        url: format!("{url}{separator}sigh={}", fields[7]),
    };
    (storyboard.width > 0 && storyboard.count > 0).then_some(storyboard)
}

/// Some of the account's home page: its shelves and where it goes on.
struct AccountPages {
    shelves: Vec<Shelf>,
    /// More shelves; `None` once the page has ended.
    next: Option<String>,
    /// The token continuing each shelf's row (see [`tv::row_tokens`]).
    rows: Vec<RowToken>,
}

/// Videos from several runs, one from each in turn.
fn interleave(runs: Vec<Vec<VideoSummary>>) -> Vec<VideoSummary> {
    let mut runs: Vec<_> = runs.into_iter().map(Vec::into_iter).collect();
    let mut videos = Vec::new();
    loop {
        let before = videos.len();
        for run in &mut runs {
            videos.extend(run.next());
        }
        if videos.len() == before {
            return videos;
        }
    }
}

impl TopicCursor {
    /// Every topic unread, starting from one that differs from launch to
    /// launch so the feed is not the same each time.
    fn new() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos() as usize);
        Self {
            start: nanos % FALLBACK_SHELVES.len(),
            topics: vec![TopicState::Fresh; FALLBACK_SHELVES.len()],
        }
    }
}

/// HDR formats need tone mapping the player does not do.
fn is_hdr(format: &StreamingFormat) -> bool {
    format
        .quality_label
        .as_deref()
        .is_some_and(|label| label.contains("HDR"))
        || format
            .color_info
            .as_ref()
            .and_then(|c| c.transfer_characteristics.as_deref())
            .is_some_and(|t| t.contains("SMPTEST2084") || t.contains("ARIB_STD_B67"))
}

#[derive(Default)]
struct WatchExtras {
    published: Option<String>,
    likes: Option<String>,
    related_continuation: Option<String>,
    /// The channel's picture and subscriber count, as the page shows them.
    owner: Option<extras::Owner>,
}

/// A connected YouTube session. Cheap to clone; clones share their state.
#[derive(Clone)]
pub struct Client {
    /// Never signed in: everything public (search, watch pages, streams,
    /// comments, channels) goes through this one. YouTube refuses requests
    /// that carry the account's TV sign-in from the clients those use, with
    /// "400 Request contains an invalid argument", so sending it along would
    /// break every page the moment someone signs in.
    yt: Innertube,
    /// The same connection with the account's sign-in, used only for what
    /// belongs to the account: its feeds and its subscriptions.
    account: Innertube,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
}

impl Client {
    /// Opens a session: fetches YouTube's client config and the current
    /// player script (needed to decipher stream URLs). Takes about a second.
    pub async fn connect() -> Result<Self> {
        let started = std::time::Instant::now();
        // `Innertube::new` fetches the session's config, then the player
        // script; they come from different places, so fetch both at once.
        // The script needs no cookies, and gets a client of its own.
        let script_client = reqwest::Client::builder()
            .gzip(true)
            .brotli(true)
            .build()
            .map_err(|e| ApiError::Network(e.to_string()))?;
        let (session, player) = tokio::join!(
            innertube_rs::Session::create(innertube_rs::SessionOptions::default()),
            innertube_rs::Player::create(&script_client, None),
        );
        let yt = Innertube {
            session: std::sync::Arc::new(session?),
            player: std::sync::Arc::new(player?),
        };
        log::info!("connected in {:.1?}", started.elapsed());
        // A copy of the session (same configuration and HTTP connection
        // pool) whose sign-in state is its own.
        let account = Innertube {
            session: std::sync::Arc::new((*yt.session).clone()),
            player: yt.player.clone(),
        };
        Ok(Self { yt, account })
    }

    /// The first shelves of the home page.
    ///
    /// YouTube currently returns an empty home feed (and an empty Trending
    /// page) to clients without watch history, so when that happens this
    /// falls back to topical searches.
    pub async fn home(&self) -> Result<HomePage> {
        // Signed in, the page is the account's own recommendations.
        if self.signed_in() {
            match self.account_home(None, AccountRows::default()).await {
                Ok(page) if !page.shelves.is_empty() => return Ok(page),
                Ok(_) => log::info!("the account's home feed is empty; using topic shelves"),
                Err(e) => log::warn!("the account's home feed failed ({e}); using topic shelves"),
            }
        }
        match self.yt.get_home_feed(None).await {
            Ok(feed) if !feed.videos.is_empty() => {
                return Ok(HomePage {
                    shelves: vec![Shelf {
                        title: "Recommended".to_owned(),
                        videos: feed.videos.into_iter().filter_map(from_node).collect(),
                    }],
                    more: Some(HomeMore(HomeNext::Topics(0))),
                });
            }
            Ok(_) => log::info!("home feed is empty for anonymous sessions; using topic shelves"),
            Err(e) => log::warn!("home feed failed ({e}); using topic shelves"),
        }
        self.topic_shelves(0).await
    }

    /// The home page's shelves after a page whose `more` was `more`.
    pub async fn more_home(&self, more: &HomeMore) -> Result<HomePage> {
        match &more.0 {
            HomeNext::Account(token, rows) => self.account_home(Some(token), rows.clone()).await,
            HomeNext::Rows(rows) => self.account_home_rows(rows.clone()).await,
            HomeNext::Topics(start) => self.topic_shelves(*start).await,
        }
    }

    /// The recommended feed: a flat run of videos that goes on for as long as
    /// it is read. Signed in it is the account's recommendations: the home
    /// page's shelves, then more of each shelf's row, then the home page read
    /// afresh. Only after all that (or without an account) it mixes searches
    /// on many topics, a few pages of each in turn, starting somewhere
    /// different each launch.
    pub async fn feed(&self) -> Result<FeedPage> {
        if self.signed_in() {
            match self.account_feed(None, AccountRows::default()).await {
                Ok(page) if !page.videos.is_empty() => return Ok(page),
                Ok(_) => log::info!("the account's feed is empty; using topics"),
                Err(e) => log::warn!("the account's feed failed ({e}); using topics"),
            }
        }
        self.topic_feed(TopicCursor::new()).await
    }

    /// The feed after a run whose `more` was `more`.
    pub async fn more_feed(&self, more: &FeedMore) -> Result<FeedPage> {
        match &more.0 {
            FeedNext::Account(token, rows) => self.account_feed(Some(token), rows.clone()).await,
            FeedNext::Rows(rows) => self.account_rows(rows.clone()).await,
            FeedNext::Topics(cursor) => self.topic_feed(cursor.clone()).await,
        }
    }

    /// The account's home page as a run of the feed: the first pages, or
    /// those after `token`. Their shelves' rows join `rows`.
    /// Read on until about `FEED_RUN_VIDEOS` are new: a home page read
    /// afresh mostly repeats what was shown.
    async fn account_feed(&self, token: Option<&str>, mut rows: AccountRows) -> Result<FeedPage> {
        let mut token = token.map(str::to_owned);
        let mut videos: Vec<VideoSummary> = Vec::new();
        for round in 0..FEED_RUN_ROUNDS {
            let pages = match self.account_pages(token.as_deref()).await {
                Ok(pages) => pages,
                Err(e) if round == 0 => return Err(e),
                // What arrived is still worth showing; the next load retries.
                Err(e) => {
                    log::debug!("more of the account's feed failed: {e}");
                    break;
                }
            };
            rows.tokens.extend(pages.rows);
            videos.extend(
                pages
                    .shelves
                    .into_iter()
                    .flat_map(|shelf| shelf.videos)
                    .filter(|video| rows.seen.insert(video.id.clone())),
            );
            token = pages.next;
            if videos.len() >= FEED_RUN_VIDEOS || token.is_none() {
                break;
            }
        }
        let next = match token {
            Some(token) => FeedNext::Account(token, rows),
            None => FeedNext::Rows(rows),
        };
        Ok(FeedPage {
            videos,
            more: Some(FeedMore(next)),
        })
    }

    /// More of the account's shelves' rows: rounds of `ROWS_PER_LOAD` reads
    /// until about `FEED_RUN_VIDEOS` new videos have come. With no rows
    /// left the home page is read afresh, up to `ACCOUNT_REFRESHES` times;
    /// then topics.
    async fn account_rows(&self, mut rows: AccountRows) -> Result<FeedPage> {
        if rows.tokens.is_empty() {
            if rows.refreshes >= ACCOUNT_REFRESHES {
                log::info!("the account's recommendations have run out; using topics");
                return self.topic_feed(TopicCursor::new()).await;
            }
            rows.refreshes += 1;
            log::info!("the account's rows have ended; reading its home page afresh");
            return self.account_feed(None, rows).await;
        }
        let mut videos = Vec::new();
        for _ in 0..FEED_RUN_ROUNDS {
            if videos.len() >= FEED_RUN_VIDEOS || rows.tokens.is_empty() {
                break;
            }
            let runs = self.read_rows(&mut rows).await;
            videos.extend(interleave(runs.into_iter().map(|(_, run)| run).collect()));
        }
        Ok(FeedPage {
            videos,
            more: Some(FeedMore(FeedNext::Rows(rows))),
        })
    }

    /// The next `ROWS_PER_LOAD` of the account's shelf rows, read at once:
    /// each one's title and the videos it brings that are new. A row that
    /// brings some goes back in line; one that brings none has looped round
    /// to videos already shown and is dropped, as is one that fails.
    async fn read_rows(&self, rows: &mut AccountRows) -> Vec<(String, Vec<VideoSummary>)> {
        let picks: Vec<RowToken> = (0..ROWS_PER_LOAD)
            .filter_map(|_| rows.tokens.pop_front())
            .collect();
        let read = |row: Option<&RowToken>| {
            let token = row.map(|row| row.token.clone());
            async move {
                let token = token?;
                Some(
                    self.account_request("/browse", serde_json::json!({ "continuation": token }))
                        .await,
                )
            }
        };
        let results = tokio::join!(
            read(picks.first()),
            read(picks.get(1)),
            read(picks.get(2)),
            read(picks.get(3))
        );
        let mut runs = Vec::new();
        for (row, result) in picks
            .into_iter()
            .zip([results.0, results.1, results.2, results.3])
        {
            match result {
                Some(Ok(page)) => {
                    let videos: Vec<VideoSummary> = tv::videos(&page)
                        .into_iter()
                        .filter(|video| rows.seen.insert(video.id.clone()))
                        .collect();
                    if !videos.is_empty() {
                        if let Some(token) = tv::row_next(&page) {
                            rows.tokens.push_back(RowToken {
                                title: row.title.clone(),
                                token,
                            });
                        }
                        runs.push((row.title, videos));
                    }
                }
                Some(Err(e)) => {
                    log::debug!("a row of the account's recommendations failed: {e}");
                }
                None => {}
            }
        }
        runs
    }

    /// One page from each of three topics, interleaved.
    async fn topic_feed(&self, mut cursor: TopicCursor) -> Result<FeedPage> {
        let count = FALLBACK_SHELVES.len();
        let picks: Vec<usize> = (0..count)
            .map(|step| (cursor.start + step) % count)
            .filter(|&i| cursor.topics[i] != TopicState::Done)
            .take(3)
            .collect();
        let Some(&last) = picks.last() else {
            return Ok(FeedPage {
                videos: Vec::new(),
                more: None,
            });
        };
        cursor.start = (last + 1) % count;

        let read = |pick: Option<usize>| {
            let state = pick.map(|i| cursor.topics[i].clone());
            async move {
                let i = pick?;
                let topic = FALLBACK_SHELVES[i];
                Some((
                    i,
                    match state? {
                        TopicState::Next(token) => {
                            self.more_search(topic, &SearchOptions::default(), &token).await
                        }
                        _ => self.search(topic).await,
                    },
                ))
            }
        };
        let results = tokio::join!(
            read(picks.first().copied()),
            read(picks.get(1).copied()),
            read(picks.get(2).copied())
        );

        let mut first_error = None;
        let mut runs = Vec::new();
        for (i, result) in [results.0, results.1, results.2].into_iter().flatten() {
            match result {
                Ok(page) => {
                    cursor.topics[i] = page
                        .continuation
                        .map_or(TopicState::Done, TopicState::Next);
                    runs.push(page.videos);
                }
                Err(e) => {
                    // Not tried again, or one broken topic would hold up
                    // every load.
                    cursor.topics[i] = TopicState::Done;
                    first_error = first_error.or(Some(e));
                }
            }
        }
        let videos = interleave(runs);
        if videos.is_empty() {
            if let Some(e) = first_error {
                return Err(e);
            }
        }
        let live = cursor.topics.iter().any(|t| *t != TopicState::Done);
        Ok(FeedPage {
            videos,
            more: live.then_some(FeedMore(FeedNext::Topics(cursor))),
        })
    }

    /// One search shelf per topic, `TOPICS_PER_PAGE` of them from `start`.
    async fn topic_shelves(&self, start: usize) -> Result<HomePage> {
        let topic = |i: usize| FALLBACK_SHELVES.get(start + i).copied();
        let search = |topic: Option<&'static str>| async move {
            Some((topic?, self.search(topic?).await))
        };
        let results = tokio::join!(
            search(topic(0)),
            search(topic(1)),
            search(topic(2)),
            search(topic(3))
        );

        let mut first_error = None;
        let mut shelves = Vec::new();
        for (title, result) in [results.0, results.1, results.2, results.3]
            .into_iter()
            .flatten()
        {
            match result {
                Ok(page) if !page.videos.is_empty() => shelves.push(Shelf {
                    title: title.to_owned(),
                    videos: page.videos,
                }),
                Ok(_) => {}
                Err(e) => first_error = first_error.or(Some(e)),
            }
        }
        let next = start + TOPICS_PER_PAGE;
        match (shelves.is_empty(), first_error) {
            (true, Some(e)) => Err(e),
            _ => Ok(HomePage {
                shelves,
                more: (next < FALLBACK_SHELVES.len()).then_some(HomeMore(HomeNext::Topics(next))),
            }),
        }
    }

    /// Video results for `query`, in YouTube's relevance order.
    pub async fn search(&self, query: &str) -> Result<VideoPage> {
        self.search_page(query, &SearchOptions::default(), None).await
    }

    /// Results for `query` narrowed by `options`.
    pub async fn search_with(&self, query: &str, options: &SearchOptions) -> Result<VideoPage> {
        self.search_page(query, options, None).await
    }

    /// The results after a page whose `continuation` was `token`.
    pub async fn more_search(
        &self,
        query: &str,
        options: &SearchOptions,
        token: &str,
    ) -> Result<VideoPage> {
        self.search_page(query, options, Some(token)).await
    }

    /// What people search for that starts like `query`, best first.
    pub async fn suggestions(&self, query: &str) -> Result<Vec<String>> {
        Ok(self.yt.get_search_suggestions(query, false).await?.suggestions)
    }

    async fn search_page(
        &self,
        query: &str,
        options: &SearchOptions,
        token: Option<&str>,
    ) -> Result<VideoPage> {
        use innertube_rs::models::search::{DurationFilter, SearchPrioritize, UploadDateFilter};
        let filters = SearchFilters {
            search_type: Some(match options.kind {
                // Unfiltered results are videos with the channels that match.
                SearchKind::All => SearchTypeFilter::All,
                SearchKind::Videos => SearchTypeFilter::Video,
                SearchKind::Channels => SearchTypeFilter::Channel,
            }),
            upload_date: match options.date {
                SearchDate::Any => None,
                SearchDate::Today => Some(UploadDateFilter::Today),
                SearchDate::Week => Some(UploadDateFilter::Week),
                SearchDate::Month => Some(UploadDateFilter::Month),
                SearchDate::Year => Some(UploadDateFilter::Year),
            },
            duration: match options.length {
                SearchLength::Any => None,
                SearchLength::Short => Some(DurationFilter::UnderThreeMins),
                SearchLength::Medium => Some(DurationFilter::ThreeToTwentyMins),
                SearchLength::Long => Some(DurationFilter::OverTwentyMins),
            },
            prioritize: match options.sort {
                SearchSort::Relevance => None,
                SearchSort::ViewCount => Some(SearchPrioritize::Popularity),
            },
            ..SearchFilters::default()
        };
        // Requested and parsed here rather than with `search_with_filters`,
        // which drops the channel results (`channelRenderer`).
        let mut payload = serde_json::json!({
            "query": query,
            "params": innertube_rs::utils::proto::encode_search_filters(&filters)?,
        });
        if let Some(token) = token {
            payload["continuation"] = token.into();
        }
        let response = self.yt.session.post_innertube("/search", payload).await?;
        let raw: serde_json::Value = response
            .json()
            .await
            .map_err(innertube_rs::InnertubeError::Network)?;
        let tree = Parser::parse_tree(&raw);

        let mut page = VideoPage {
            continuation: tree.find_continuation_token(),
            playlists: extras::search_playlists(&raw),
            ..VideoPage::default()
        };
        for node in tree {
            match node {
                YTNode::Video(v) if !v.id.is_empty() => page.videos.push(VideoSummary {
                    id: v.id,
                    title: v.title,
                    channel: v.author.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
                    channel_id: v.author.and_then(|a| a.id).and_then(non_empty),
                    views: v.view_count.as_deref().map(text::views),
                    published: v.published_time.as_deref().map(text::published),
                    duration: v.duration,
                    description: v.description_snippet,
                    is_live: v.is_live,
                }),
                YTNode::Channel(c) => {
                    let Some(id) = c.id.and_then(non_empty) else { continue };
                    page.channels.push(ChannelSummary {
                        handle: None,
                        id,
                        name: c.title,
                        avatar_url: avatar(c.thumbnail.thumbnails.iter().map(|t| (t.width, &t.url))),
                        // The first count is often the @handle.
                        subscribers: c
                            .video_count
                            .filter(|count| !count.starts_with('@'))
                            .or(c.subscriber_count.filter(|count| !count.starts_with('@'))),
                    });
                }
                YTNode::ChannelCard(c) if !c.id.is_empty() => page.channels.push(ChannelSummary {
                    handle: None,
                    id: c.id,
                    name: c.title,
                    avatar_url: avatar(c.avatar.thumbnails.iter().map(|t| (t.width, &t.url))),
                    subscribers: c.subscriber_count.or(c.video_count),
                }),
                _ => {}
            }
        }
        Ok(page)
    }

    /// More of a watch page's related videos, after `token`.
    pub async fn more_related(&self, token: &str) -> Result<VideoPage> {
        let raw = self
            .next(serde_json::json!({ "continuation": token }))
            .await?;
        let (lockups, continuation) = extras::related_page(&raw);
        Ok(VideoPage {
            continuation,
            channels: Vec::new(),
            playlists: Vec::new(),
            videos: lockups
                .into_iter()
                .map(|lockup| {
                    // Views and age are told apart by their wording.
                    let (views, published): (Vec<_>, Vec<_>) = lockup
                        .details
                        .iter()
                        .partition(|part| part.contains("view") || part.contains("watching"));
                    let is_live = lockup.badge.as_deref() == Some("LIVE");
                    VideoSummary {
                        id: lockup.id,
                        title: lockup.title,
                        channel: lockup.channel.unwrap_or_default(),
                        channel_id: lockup.channel_id,
                        views: views.first().map(|v| text::views(v)),
                        published: published.first().map(|p| text::published(p)),
                        duration: lockup.badge.filter(|_| !is_live),
                        description: None,
                        is_live,
                    }
                })
                .collect(),
        })
    }

    /// A channel's name, avatar, banner, subscriber count and newest uploads.
    pub async fn channel_page(&self, channel_id: &str) -> Result<ChannelPage> {
        // The Videos tab is fetched raw: its header also carries the banner
        // and the way to the About tab, which innertube-rs drops.
        let (channel, uploads) = tokio::join!(
            self.yt.get_channel(channel_id),
            self.browse(serde_json::json!({ "browseId": channel_id, "params": VIDEOS_TAB })),
        );
        let channel = channel?;
        let mut channel = ChannelSummary {
            handle: None,
            id: channel_id.to_owned(),
            name: channel.name,
            avatar_url: channel.image,
            subscribers: channel.followers,
        };
        let (mut banner_url, mut about_token) = (None, None);
        // A channel without a Videos tab is still a channel.
        let uploads = match uploads.and_then(|raw| {
            banner_url = extras::channel_banner(&raw);
            about_token = extras::about_token(&raw);
            if channel.subscribers.is_none() {
                channel.subscribers = extras::header_subscribers(&raw);
            }
            Ok(innertube_rs::endpoints::channel::parse_channel_videos_response(channel_id, &raw)?)
        }) {
            Ok(uploads) => channel_videos(uploads, &channel),
            Err(e) => {
                log::info!("no uploads for channel {channel_id}: {e}");
                VideoPage::default()
            }
        };
        Ok(ChannelPage {
            channel,
            uploads,
            banner_url,
            about_token,
        })
    }

    /// More of a channel's uploads, after `token`.
    pub async fn more_channel_videos(
        &self,
        channel: &ChannelSummary,
        token: &str,
    ) -> Result<VideoPage> {
        let uploads = self.yt.get_channel_videos(&channel.id, Some(token)).await?;
        Ok(channel_videos(uploads, channel))
    }

    /// A channel's Playlists tab.
    pub async fn channel_playlists(&self, channel_id: &str) -> Result<PlaylistsPage> {
        let raw = self
            .browse(serde_json::json!({ "browseId": channel_id, "params": PLAYLISTS_TAB }))
            .await?;
        Ok(extras::playlists(&raw))
    }

    /// More of a channel's playlists, after `token`.
    pub async fn more_channel_playlists(&self, token: &str) -> Result<PlaylistsPage> {
        let raw = self.browse(serde_json::json!({ "continuation": token })).await?;
        Ok(extras::playlists(&raw))
    }

    /// A channel's About tab, from [`ChannelPage::about_token`].
    pub async fn channel_about(&self, about_token: &str) -> Result<ChannelAbout> {
        let raw = self
            .browse(serde_json::json!({ "continuation": about_token }))
            .await?;
        extras::channel_about(&raw)
            .ok_or_else(|| ApiError::Upstream("the About tab came back empty".to_owned()))
    }

    /// A channel's description, or `None` if it has none. Read from its
    /// Community tab, the smallest page whose header carries it (about a
    /// sixth of its home page).
    pub async fn channel_description(&self, channel_id: &str) -> Result<Option<String>> {
        let raw = self
            .browse(serde_json::json!({ "browseId": channel_id, "params": COMMUNITY_TAB }))
            .await?;
        let description = raw
            .pointer("/metadata/channelMetadataRenderer/description")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .or_else(|| extras::description_preview(&raw));
        Ok(description
            .map(|d| d.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|d| !d.is_empty()))
    }

    /// A playlist's details and first videos.
    pub async fn playlist(&self, playlist_id: &str) -> Result<PlaylistPage> {
        let playlist = self.yt.get_playlist(playlist_id).await?;
        Ok(PlaylistPage {
            id: playlist_id.to_owned(),
            title: playlist.title,
            channel: playlist.author,
            channel_id: playlist.author_id,
            description: playlist.description.and_then(non_empty),
            count: playlist.video_count,
            views: playlist.view_count,
            updated: playlist.last_updated,
            videos: VideoPage {
                videos: playlist_videos(playlist.videos),
                channels: Vec::new(),
                playlists: Vec::new(),
                continuation: playlist.continuation_token,
            },
        })
    }

    /// More of a playlist's videos, after `token`.
    pub async fn more_playlist(&self, token: &str) -> Result<VideoPage> {
        let more = self.yt.get_playlist_continuation(token).await?;
        let videos = playlist_videos(more.videos);
        Ok(VideoPage {
            // A full last page still comes with a token, to an empty page.
            continuation: more.continuation_token.filter(|_| !videos.is_empty()),
            videos,
            channels: Vec::new(),
            playlists: Vec::new(),
        })
    }

    async fn browse(&self, payload: serde_json::Value) -> Result<serde_json::Value> {
        let response = self.yt.session.post_innertube("/browse", payload).await?;
        response
            .json()
            .await
            .map_err(|e| ApiError::Network(e.to_string()))
    }

    // ------------------------------------------------------------ accounts

    /// Starts signing in with Google's device flow, the one televisions use:
    /// the person approves on a web page, and no password is ever typed into
    /// or seen by this application.
    pub async fn begin_sign_in(&self) -> Result<SignInCode> {
        let (client, device) = self.yt.request_oauth_code().await?;
        Ok(SignInCode {
            url: device.verification_url.clone(),
            code: device.user_code.clone(),
            expires_in: Duration::from_secs(device.expires_in),
            client,
            device,
        })
    }

    /// Waits until the person has approved `code` (or it expired), then signs
    /// this session in. Returns the credentials as text for
    /// [`restore_sign_in`](Self::restore_sign_in); they grant access to the
    /// account, so store them like a password.
    pub async fn finish_sign_in(&self, code: &SignInCode) -> Result<String> {
        let tokens = self.yt.poll_oauth_token(&code.client, &code.device).await?;
        self.use_oauth_client(code.client.clone());
        self.account.session.sign_in_with_tokens(tokens).await?;
        self.saved_sign_in()
    }

    /// Signs in with credentials saved from an earlier
    /// [`finish_sign_in`](Self::finish_sign_in). Returns them again, renewed
    /// if they had run out, to be saved in place of the old ones.
    pub async fn restore_sign_in(&self, credentials: &str) -> Result<String> {
        let unreadable = |e: serde_json::Error| {
            ApiError::Upstream(format!("saved sign-in is unreadable: {e}"))
        };
        let saved: serde_json::Value = serde_json::from_str(credentials).map_err(unreadable)?;
        // Saves from before the client was kept hold the tokens alone; their
        // client is whatever YouTube TV uses, which innertube-rs looks up.
        let tokens = match saved.get("tokens") {
            Some(tokens) => {
                if let Some(client) = saved.get("client") {
                    self.use_oauth_client(
                        serde_json::from_value(client.clone()).map_err(unreadable)?,
                    );
                }
                serde_json::from_value(tokens.clone()).map_err(unreadable)?
            }
            None => serde_json::from_value(saved).map_err(unreadable)?,
        };
        self.account.session.sign_in_with_tokens(tokens).await?;
        self.saved_sign_in()
    }

    /// Google renews an access token only for the OAuth client it was
    /// issued to. Without this, innertube-rs finds a client again by reading
    /// YouTube's TV page, and falls back to a built-in one when that fails:
    /// either can differ from the client that signed in, and then every
    /// renewal (hourly, and at each start) is refused.
    fn use_oauth_client(&self, client: innertube_rs::models::oauth::OAuth2ClientID) {
        if let Ok(mut slot) = self.account.session.oauth_client.write() {
            *slot = Some(client);
        }
    }

    /// This session's credentials as text, tokens and their client together.
    fn saved_sign_in(&self) -> Result<String> {
        let failed = |e: serde_json::Error| ApiError::Upstream(e.to_string());
        let tokens = self
            .account
            .session
            .oauth_tokens()
            .ok_or_else(|| ApiError::Upstream("signed in without tokens".to_owned()))?;
        let client = self
            .account
            .session
            .oauth_client
            .read()
            .ok()
            .and_then(|client| client.clone());
        let saved = serde_json::json!({
            "client": serde_json::to_value(client).map_err(failed)?,
            "tokens": serde_json::to_value(tokens).map_err(failed)?,
        });
        serde_json::to_string(&saved).map_err(failed)
    }

    /// Signs out and revokes the credentials with Google.
    pub async fn sign_out(&self) -> Result<()> {
        Ok(self.account.session.sign_out().await?)
    }

    pub fn signed_in(&self) -> bool {
        self.account.session.is_authenticated()
    }

    /// Newest uploads of the channels the account subscribes to; more with
    /// [`Client::more_account_videos`].
    pub async fn subscriptions(&self) -> Result<VideoPage> {
        self.account_videos("FEsubscriptions").await
    }

    /// Every channel the account subscribes to, A to Z, with its picture,
    /// handle and subscriber count.
    pub async fn subscribed_channels(&self) -> Result<Vec<ChannelSummary>> {
        // The TV client's channel list; failing that, the subscriptions
        // page's tabs, which name each channel and show its picture only.
        let mut channels = match self.account_page("FEchannels").await {
            Ok(page) => tv::channel_tiles(&page),
            Err(e) => {
                log::warn!("the account's channel list failed ({e}); reading its subscriptions");
                Vec::new()
            }
        };
        if channels.is_empty() {
            channels = tv::subscribed_channels(&self.account_page("FEsubscriptions").await?);
        }
        channels.sort_by_cached_key(|channel| channel.name.to_lowercase());
        Ok(channels)
    }

    /// The account's watch history, most recent first; more with
    /// [`Client::more_account_videos`].
    pub async fn history(&self) -> Result<VideoPage> {
        self.account_videos("FEhistory").await
    }

    /// More of the subscriptions or the history, after a page whose
    /// `continuation` was `token`.
    pub async fn more_account_videos(&self, token: &str) -> Result<VideoPage> {
        let page = self
            .account_request("/browse", serde_json::json!({ "continuation": token }))
            .await?;
        Ok(VideoPage {
            videos: tv::videos(&page),
            continuation: tv::next_page(&page),
            ..VideoPage::default()
        })
    }

    /// The first pages of one of the account's video lists: enough of them
    /// to fill a screen, since only scrolling asks for more.
    async fn account_videos(&self, browse_id: &str) -> Result<VideoPage> {
        let page = self.account_page(browse_id).await?;
        let mut videos = tv::videos(&page);
        let mut continuation = tv::next_page(&page);
        for _ in 1..LIST_FIRST_PAGES {
            if videos.len() >= LIST_FIRST_VIDEOS {
                break;
            }
            let Some(token) = continuation.take() else {
                break;
            };
            match self.more_account_videos(&token).await {
                Ok(more) => {
                    for video in more.videos {
                        if !videos.iter().any(|v| v.id == video.id) {
                            videos.push(video);
                        }
                    }
                    continuation = more.continuation;
                }
                // What arrived is still worth showing; scrolling retries.
                Err(e) => {
                    log::debug!("more of {browse_id} failed: {e}");
                    continuation = Some(token);
                    break;
                }
            }
        }
        Ok(VideoPage {
            videos,
            continuation,
            ..VideoPage::default()
        })
    }

    /// Subscribes the account to a channel, or with `subscribe = false`
    /// removes the subscription.
    pub async fn set_subscribed(&self, channel_id: &str, subscribe: bool) -> Result<()> {
        // innertube-rs sends these as the WEB client, which refuses the
        // account's sign-in; the request itself is the same from TV.
        let (endpoint, params) = if subscribe {
            ("/subscription/subscribe", "EgIIAhgA")
        } else {
            ("/subscription/unsubscribe", "CgIIAhgA")
        };
        let payload = serde_json::json!({ "channelIds": [channel_id], "params": params });
        let answer = self.account_request(endpoint, payload).await?;
        match answer.get("error") {
            Some(error) => Err(ApiError::Upstream(format!("YouTube refused: {error}"))),
            None => Ok(()),
        }
    }

    /// The signed-in account's name, handle and picture.
    pub async fn account(&self) -> Result<Account> {
        let answer = self
            .account_request("/account/accounts_list", serde_json::json!({}))
            .await?;
        extras::account(&answer)
            .ok_or_else(|| ApiError::Upstream("no account in the account list".to_owned()))
    }

    /// Adds `video_id` to the account's watch history, as YouTube's own
    /// players do when playback starts: the player response for the account
    /// names a stats URL, and fetching it (with the account's sign-in and a
    /// playback id) records the view.
    pub async fn mark_watched(&self, video_id: &str) -> Result<()> {
        let sts = self.tv_signature_timestamp().await?;
        let payload = serde_json::json!({
            "videoId": video_id,
            "playbackContext": { "contentPlaybackContext": { "signatureTimestamp": sts } },
        });
        let player = self.account_request("/player", payload).await?;
        let base = player
            .pointer("/playbackTracking/videostatsPlaybackUrl/baseUrl")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                let status = player.pointer("/playabilityStatus/status").and_then(|s| s.as_str());
                let reason = player.pointer("/playabilityStatus/reason").and_then(|s| s.as_str());
                ApiError::Upstream(format!(
                    "no playback tracking URL ({} {})",
                    status.unwrap_or("?"),
                    reason.unwrap_or("")
                ))
            })?;
        let mut url = reqwest::Url::parse(base)
            .map_err(|e| ApiError::Upstream(format!("bad playback tracking URL: {e}")))?;
        url.query_pairs_mut()
            .append_pair("ver", "2")
            .append_pair("cpn", &playback_nonce());
        let session = &self.account.session;
        let mut headers = reqwest::header::HeaderMap::new();
        session.apply_auth_headers(&mut headers, false).await?;
        let response = session
            .http_client
            .get(url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| ApiError::Network(e.to_string()))?;
        if !response.status().is_success() {
            return Err(ApiError::Upstream(format!(
                "YouTube refused the view: {}",
                response.status()
            )));
        }
        Ok(())
    }

    /// The signature timestamp the TV client's `/player` wants: the 8-digit
    /// one of the player script's `_tcl` variant (yt-dlp's `FORCE_STS_V8`).
    /// With the usual 5-digit one it answers "The page needs to be
    /// reloaded". Read once per run.
    async fn tv_signature_timestamp(&self) -> Result<u64> {
        static STS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        if let Some(sts) = STS.get() {
            return Ok(*sts);
        }
        let url = format!(
            "{}/s/player/{}/player_ias_tcl.vflset/en_US/base.js",
            innertube_rs::constants::YOUTUBE_BASE_URL,
            self.yt.player.player_id
        );
        let script = async { self.yt.session.http_client.get(url).send().await?.text().await }
            .await
            .map_err(|e| ApiError::Network(e.to_string()))?;
        let sts = script
            .split_once("signatureTimestamp:")
            .and_then(|(_, rest)| {
                let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
                rest[..digits].parse().ok()
            })
            .ok_or_else(|| ApiError::Upstream("no signature timestamp in the TV player script".to_owned()))?;
        Ok(*STS.get_or_init(|| sts))
    }

    /// Whether the account rated `video_id` and subscribes to its channel.
    pub async fn video_state(&self, video_id: &str) -> Result<VideoState> {
        let answer = self
            .account_request("/next", serde_json::json!({ "videoId": video_id }))
            .await?;
        Ok(extras::video_state(&answer))
    }

    /// Likes or dislikes a video for the account, or with [`Rating::None`]
    /// takes the rating back.
    pub async fn set_rating(&self, video_id: &str, rating: Rating) -> Result<()> {
        let endpoint = match rating {
            Rating::Like => "/like/like",
            Rating::Dislike => "/like/dislike",
            Rating::None => "/like/removelike",
        };
        let payload = serde_json::json!({ "target": { "videoId": video_id } });
        let answer = self.account_request(endpoint, payload).await?;
        match answer.get("error") {
            Some(error) => Err(ApiError::Upstream(format!("YouTube refused: {error}"))),
            None => Ok(()),
        }
    }

    /// The account's home page for the Home tab: `ACCOUNT_PAGES` pages of
    /// its shelves, the first ones or those after `token`. Their shelves'
    /// rows join `rows`, read on once the page ends.
    async fn account_home(&self, token: Option<&str>, mut rows: AccountRows) -> Result<HomePage> {
        let pages = self.account_pages(token).await?;
        rows.tokens.extend(pages.rows);
        let mut shelves = pages.shelves;
        for shelf in &mut shelves {
            shelf.videos.retain(|video| rows.seen.insert(video.id.clone()));
        }
        shelves.retain(|shelf| !shelf.videos.is_empty());
        let next = match pages.next {
            Some(token) => HomeNext::Account(token, rows),
            None => HomeNext::Rows(rows),
        };
        Ok(HomePage {
            shelves,
            more: Some(HomeMore(next)),
        })
    }

    /// More of the home page's shelves once it has ended: a shelf for each
    /// row read on, under its first shelf's title. With no rows left the
    /// home page is read afresh, up to `ACCOUNT_REFRESHES` times; then the
    /// topic shelves.
    async fn account_home_rows(&self, mut rows: AccountRows) -> Result<HomePage> {
        if rows.tokens.is_empty() {
            if rows.refreshes >= ACCOUNT_REFRESHES {
                log::info!("the account's home rows have run out; using topic shelves");
                return self.topic_shelves(0).await;
            }
            rows.refreshes += 1;
            log::info!("the account's home rows have ended; reading its home page afresh");
            return self.account_home(None, rows).await;
        }
        let shelves = self
            .read_rows(&mut rows)
            .await
            .into_iter()
            .map(|(title, videos)| Shelf { title, videos })
            .collect();
        Ok(HomePage {
            shelves,
            more: Some(HomeMore(HomeNext::Rows(rows))),
        })
    }

    /// `ACCOUNT_PAGES` pages of the account's home page (about as much as
    /// YouTube's own shows before scrolling): the first ones, or those
    /// after `token`.
    async fn account_pages(&self, token: Option<&str>) -> Result<AccountPages> {
        let mut page = match token {
            None => self.account_page("FEwhat_to_watch").await?,
            Some(token) => {
                self.account_request("/browse", serde_json::json!({ "continuation": token }))
                    .await?
            }
        };
        let mut shelves = tv::shelves(&page);
        let mut rows = tv::row_tokens(&page);
        let mut next = tv::next_page(&page);
        for _ in 1..ACCOUNT_PAGES {
            let Some(token) = next.take() else {
                break;
            };
            match self
                .account_request("/browse", serde_json::json!({ "continuation": &token }))
                .await
            {
                Ok(more) => page = more,
                // What arrived is still worth showing; the next load retries.
                Err(e) => {
                    log::debug!("more of the account's home page failed: {e}");
                    next = Some(token);
                    break;
                }
            }
            shelves.extend(tv::shelves(&page));
            rows.extend(tv::row_tokens(&page));
            next = tv::next_page(&page);
        }
        // The TV pages repeat a video across shelves; show it once. (The app
        // also drops repeats of shelves it already shows.)
        let mut seen = std::collections::HashSet::new();
        for shelf in &mut shelves {
            shelf.videos.retain(|video| seen.insert(video.id.clone()));
        }
        shelves.retain(|shelf| !shelf.videos.is_empty());
        Ok(AccountPages { shelves, next, rows })
    }

    /// A browse page of the account's, as the TV client sees it.
    async fn account_page(&self, browse_id: &str) -> Result<serde_json::Value> {
        self.account_request("/browse", serde_json::json!({ "browseId": browse_id }))
            .await
    }

    /// A request with the account's sign-in, from the one client that
    /// accepts it (see [`tv`]).
    async fn account_request(
        &self,
        endpoint: &str,
        payload: serde_json::Value,
    ) -> Result<serde_json::Value> {
        if !self.signed_in() {
            return Err(ApiError::Upstream("not signed in".to_owned()));
        }
        let response = self
            .account
            .session
            .post_innertube_client("TV", endpoint, payload)
            .await?;
        response
            .json()
            .await
            .map_err(|e| ApiError::Network(e.to_string()))
    }

    /// What can be played for a video, best first. Separate from
    /// [`watch`](Self::watch) and quicker than it, so that playback can start
    /// while the rest of the page is still on its way.
    pub async fn streams(&self, video_id: &str) -> Result<Vec<StreamOption>> {
        let options = GetVideoInfoOptions {
            client: Some(HLS_CLIENT.to_owned()),
            ..GetVideoInfoOptions::default()
        };
        let info = self.yt.get_basic_info(video_id, Some(&options)).await;
        let hls_url = info
            .as_ref()
            .ok()
            .and_then(|i| i.player_response.streaming_data.as_ref())
            .and_then(|s| s.hls_manifest_url.clone());
        let mut streams = match hls_url {
            Some(url) => self.hls_streams(url).await,
            None => Vec::new(),
        };
        // HLS is what YouTube's media servers accept most reliably, and its
        // playlists cover every resolution. Plain files (one progressive
        // file, or separate video and audio files) cost another player
        // request and a probe each, so they are only looked up without it.
        if !streams.iter().any(|s| s.height.is_some()) {
            streams.extend(self.file_streams(video_id, info.as_ref().ok()).await);
        }
        match (streams.is_empty(), info) {
            // Nothing playable and the request itself failed: say why.
            (true, Err(e)) => Err(e.into()),
            (true, Ok(info)) => {
                let status = &info.player_response.playability_status;
                log::warn!("no playable stream for {video_id}: {status:?}");
                Err(ApiError::Unplayable(status.reason.clone().unwrap_or_else(
                    || "YouTube did not offer a stream this player can open.".to_owned(),
                )))
            }
            (false, _) => Ok(streams),
        }
    }

    /// Metadata and related videos for one video.
    pub async fn watch(&self, video_id: &str) -> Result<WatchPage> {
        // The second request is for two figures the first does not carry.
        let (info, mut extras) = tokio::join!(
            self.yt.get_info(video_id, None),
            self.watch_extras(video_id),
        );
        let info = info?;
        let response = &info.player_response;
        let details = response.video_details.as_ref().ok_or_else(|| {
            let status = &response.playability_status;
            match &status.reason {
                Some(reason) => ApiError::Unplayable(reason.clone()),
                None => ApiError::NotFound(format!("video {video_id} ({})", status.status)),
            }
        })?;

        // The watch page names the channel's picture and subscriber count;
        // looking the channel up instead takes a second or more.
        let channel = match extras.owner.take() {
            Some(owner) if owner.avatar.is_some() => ChannelSummary {
                handle: None,
                id: details.channel_id.clone(),
                name: details.author.clone(),
                avatar_url: owner.avatar,
                subscribers: owner.subscribers,
            },
            _ => self.channel(&details.channel_id, &details.author).await,
        };

        let related = info
            .watch_next
            .as_ref()
            .map(|next| next.related_videos.iter().map(from_related).collect())
            .unwrap_or_default();
        Ok(WatchPage {
            id: details.video_id.clone(),
            title: details.title.clone(),
            channel,
            description: details.short_description.clone().unwrap_or_default(),
            view_count: details.view_count.as_deref().and_then(|v| v.parse().ok()),
            duration: details
                .length_seconds
                .parse()
                .ok()
                .filter(|secs| *secs > 0)
                .map(Duration::from_secs),
            is_live: details.is_live.unwrap_or(false),
            published: extras.published,
            likes: extras.likes,
            related,
            related_continuation: extras.related_continuation,
        })
    }

    /// What `Innertube::get_info` does not carry: upload date, like count
    /// and the related videos' continuation, each `None` when YouTube's watch
    /// page data does not have it where it is expected.
    async fn watch_extras(&self, video_id: &str) -> WatchExtras {
        match self.next(serde_json::json!({ "videoId": video_id })).await {
            Ok(page) => WatchExtras {
                published: extras::published(&page),
                likes: extras::likes(&page),
                related_continuation: extras::related_continuation(&page),
                owner: extras::owner(&page),
            },
            Err(e) => {
                log::info!("watch page extras for {video_id} unavailable: {e}");
                WatchExtras::default()
            }
        }
    }

    /// The first page of a video's comments, in YouTube's "top" order.
    pub async fn comments(&self, video_id: &str) -> Result<CommentsPage> {
        let page = self
            .next(serde_json::json!({ "videoId": video_id }))
            .await?;
        let token = innertube_rs::endpoints::comments::extract_comment_continuation_token(&page)
            .ok_or_else(|| ApiError::NotFound("comments are turned off".to_owned()))?;
        self.more_comments(&token).await
    }

    /// The page after one whose `continuation` was `token`.
    pub async fn more_comments(&self, token: &str) -> Result<CommentsPage> {
        // Fetched raw rather than through `Innertube::get_comments` because
        // the reply tokens have to come from the raw data (see `extras`).
        let raw = self
            .next(serde_json::json!({
                "continuation": token,
                "contentCheckOk": true,
                "racyCheckOk": true,
            }))
            .await?;
        let parsed = innertube_rs::endpoints::comments::parse_comments_response(&raw)?;
        Ok(comments_page(parsed, extras::reply_tokens(&raw)))
    }

    /// One request to YouTube's watch-page endpoint, as raw data.
    /// The seek-bar preview frames of a video, at the largest size offered.
    /// `None` for videos without them (live streams, very short videos).
    pub async fn storyboard(&self, video_id: &str) -> Result<Option<Storyboard>> {
        let response = self
            .yt
            .session
            // The web client's answer is "unplayable" and carries none.
            .post_innertube_client(STREAM_CLIENT, "/player", serde_json::json!({ "videoId": video_id }))
            .await?;
        let page: serde_json::Value = response
            .json()
            .await
            .map_err(|e| ApiError::Network(e.to_string()))?;
        Ok(page
            .pointer("/storyboards/playerStoryboardSpecRenderer/spec")
            .and_then(serde_json::Value::as_str)
            .and_then(parse_storyboard))
    }

    async fn next(&self, payload: serde_json::Value) -> Result<serde_json::Value> {
        let response = self.yt.session.post_innertube("/next", payload).await?;
        response
            .json()
            .await
            .map_err(|e| ApiError::Network(e.to_string()))
    }

    /// The replies to a comment, given its [`Comment::replies`] token.
    pub async fn comment_replies(&self, token: &str) -> Result<Vec<Comment>> {
        // Replies arrive in the same shape as a page of comments.
        Ok(self.more_comments(token).await?.comments)
    }

    /// The subtitle languages a video has. Empty when it has none.
    pub async fn caption_tracks(&self, video_id: &str) -> Result<Vec<CaptionTrack>> {
        let tracks = self.yt.get_transcript_tracks(video_id).await?;
        Ok(tracks
            .into_iter()
            .map(|track| CaptionTrack {
                // Auto-generated tracks share a language code with written
                // ones; the name ("English (auto-generated)") tells them apart.
                automatic: track.kind.as_deref() == Some("asr"),
                language: track.language_code,
                name: track.name,
            })
            .collect())
    }

    /// A video's subtitles in `language` (a code such as `"en"`), or in
    /// whatever language it has if that one is missing. `NotFound` when the
    /// video has no captions at all.
    pub async fn captions(&self, video_id: &str, language: &str) -> Result<Captions> {
        let transcript = self
            .yt
            .get_transcript(video_id, Some(language))
            .await
            .map_err(|e| match ApiError::from(e) {
                ApiError::Upstream(message) if message.contains("No caption tracks") => {
                    ApiError::NotFound("this video has no subtitles".to_owned())
                }
                other => other,
            })?;
        let mut lines: Vec<Caption> = transcript
            .segments
            .into_iter()
            .filter_map(|segment| {
                let text = segment.text.replace('\n', " ").trim().to_owned();
                (!text.is_empty()).then(|| Caption {
                    start: Duration::from_millis(segment.start_ms),
                    end: Duration::from_millis(segment.end_ms.max(segment.start_ms)),
                    text,
                })
            })
            .collect();
        lines.sort_by_key(|line| line.start);
        if lines.is_empty() {
            return Err(ApiError::NotFound(
                "this video's subtitles are empty".to_owned(),
            ));
        }
        Ok(Captions {
            language: transcript.language,
            lines,
        })
    }

    /// The token to start polling a live stream's chat with, or `None` when
    /// the video has no chat (not live, or chat disabled).
    pub async fn live_chat(&self, video_id: &str) -> Result<Option<String>> {
        Ok(self.yt.get_live_chat_token(video_id).await?)
    }

    /// The chat messages that arrived since `token` was issued, after first
    /// waiting `delay` (pass the previous batch's `poll_after`).
    pub async fn poll_live_chat_after(&self, token: &str, delay: Duration) -> Result<ChatBatch> {
        tokio::time::sleep(delay).await;
        self.poll_live_chat(token).await
    }

    /// The chat messages that arrived since `token` was issued.
    pub async fn poll_live_chat(&self, token: &str) -> Result<ChatBatch> {
        let response = self.yt.get_live_chat(token).await?;
        Ok(ChatBatch {
            messages: response.messages.into_iter().map(chat_message).collect(),
            continuation: response.continuation_token,
            poll_after: Duration::from_millis(response.poll_timeout_ms.clamp(1_000, 30_000)),
        })
    }

    /// Downloads a small resource (thumbnail, avatar) from a YouTube image host.
    pub async fn fetch_image(&self, url: &str) -> Result<Vec<u8>> {
        if !url.starts_with("https://") {
            return Err(ApiError::Upstream(format!(
                "refusing non-https image URL: {url}"
            )));
        }
        let network = |e: &dyn std::fmt::Display| ApiError::Network(e.to_string());
        let response = self
            .yt
            .session
            .http_client
            .get(url)
            .send()
            .await
            .map_err(|e| network(&e))?;
        if !response.status().is_success() {
            return Err(ApiError::NotFound(format!("{url} ({})", response.status())));
        }
        let bytes = response.bytes().await.map_err(|e| network(&e))?;
        Ok(bytes.to_vec())
    }

    /// The best progressive (audio+video in one file) stream that actually
    /// answers. YouTube hands out URLs that later return 403 when it wants a
    /// proof-of-origin token, so each candidate is probed before use.
    async fn verified_progressive(&self, info: &VideoInfo) -> Option<StreamOption> {
        let filter = FormatFilter {
            format_type: FormatType::AudioVideo,
            quality: QualityPreference::Highest,
            container: None,
        };
        let format = info.select_format(&filter).ok()?;
        let height = format.height;
        let label = format
            .quality_label
            .clone()
            .unwrap_or_else(|| "SD".to_owned());
        let url = info
            .get_stream_url(&filter, &self.yt.player.decipherer)
            .inspect_err(|e| log::warn!("could not resolve stream URL: {e}"))
            .ok()?;

        let length = format
            .content_length
            .as_deref()
            .and_then(|l| l.parse().ok());
        self.url_works(&url, length).await.then_some(StreamOption {
            label,
            kind: StreamKind::Progressive,
            url,
            audio_url: None,
            height,
        })
    }

    /// Asks the media server for two bytes of `url`.
    ///
    /// The bytes come from deep inside the file when its length is known:
    /// YouTube serves the first megabytes of some URLs to anyone and refuses
    /// the rest (no proof-of-origin token), which a probe at offset zero
    /// would not notice.
    async fn url_works(&self, url: &str, content_length: Option<u64>) -> bool {
        let offset = content_length.map_or(0, |length| length.saturating_sub(2));
        let probe = self
            .yt
            .session
            .http_client
            .get(url)
            .header("Range", format!("bytes={offset}-{}", offset + 1))
            .send()
            .await;
        match probe {
            Ok(r) if r.status().is_success() => true,
            Ok(r) => {
                let client = url
                    .split(['?', '&'])
                    .find_map(|pair| pair.strip_prefix("c="))
                    .unwrap_or("?");
                log::warn!(
                    "stream URL probe at byte {offset} returned {} (client {client})",
                    r.status()
                );
                log::debug!("refused URL: {url}");
                false
            }
            Err(e) => {
                log::warn!("stream URL probe failed: {e}");
                false
            }
        }
    }

    /// [`split_streams`](Self::split_streams), or nothing when the server
    /// refuses them. One probe stands for the set: the URLs differ only in
    /// which file they name.
    async fn verified_split(&self, info: &VideoInfo) -> Vec<StreamOption> {
        let (streams, probe_length) = self.split_streams(info);
        match streams.last() {
            Some(smallest) if self.url_works(&smallest.url, probe_length).await => streams,
            _ => Vec::new(),
        }
    }

    /// One entry per resolution in the HLS master playlist, best first. All
    /// share the manifest URL; `height` tells a player which variant to pick.
    /// If the playlist cannot be read, a single entry without a height.
    async fn hls_streams(&self, url: String) -> Vec<StreamOption> {
        let playlist = async {
            let response = self.yt.session.http_client.get(&url).send().await.ok()?;
            response.text().await.ok()
        };
        let variants = playlist
            .await
            .map(|text| hls::variants(&text, MAX_SPLIT_HEIGHT))
            .unwrap_or_default();
        let mut streams: Vec<StreamOption> = variants
            .into_iter()
            .map(|variant| StreamOption {
                label: if variant.fps > 30 {
                    format!("{}p{}", variant.height, variant.fps)
                } else {
                    format!("{}p", variant.height)
                },
                kind: StreamKind::Hls,
                url: variant.url,
                audio_url: variant.audio_url,
                height: Some(variant.height),
            })
            .collect();
        // The master itself, for players that adapt on their own.
        streams.push(StreamOption {
            label: "HD".to_owned(),
            kind: StreamKind::Hls,
            url,
            audio_url: None,
            height: None,
        });
        streams
    }

    /// Streams served as plain files: the progressive file and the split
    /// video/audio pairs, from the first client whose URLs are seen to work.
    async fn file_streams(&self, video_id: &str, other: Option<&VideoInfo>) -> Vec<StreamOption> {
        let options = GetVideoInfoOptions {
            client: Some(STREAM_CLIENT.to_owned()),
            ..GetVideoInfoOptions::default()
        };
        let stream_info = self.yt.get_basic_info(video_id, Some(&options)).await;
        if let Err(e) = &stream_info {
            log::warn!("{STREAM_CLIENT} player request for {video_id} failed: {e}");
        }
        for candidate in [stream_info.as_ref().ok(), other].into_iter().flatten() {
            let mut streams = Vec::new();
            streams.extend(self.verified_progressive(candidate).await);
            streams.extend(self.verified_split(candidate).await);
            if !streams.is_empty() {
                return streams;
            }
            log::info!("a client's stream URLs for {video_id} are unusable; trying the next");
        }
        Vec::new()
    }

    /// One entry per resolution YouTube offers as separate video and audio
    /// files, best first, plus the byte length of the last entry's video.
    /// Empty when the response has no usable pair.
    fn split_streams(&self, info: &VideoInfo) -> (Vec<StreamOption>, Option<u64>) {
        let Some(data) = info.player_response.streaming_data.as_ref() else {
            return (Vec::new(), None);
        };
        let resolve = |format: &StreamingFormat| {
            resolve_stream_url_full(
                format,
                &self.yt.player.decipherer,
                info.po_token.as_deref(),
                None,
            )
            .inspect_err(|e| log::debug!("itag {}: {e}", format.itag))
            .ok()
        };
        let playable = |f: &&StreamingFormat| f.drm_families.as_ref().is_none_or(|d| d.is_empty());

        // The original-language track, without dynamic range compression.
        // A video with dubs (YouTube's automatic ones included) lists every
        // language. The format's xtags mark the original (`acont=original`)
        // and every dub; the client's own language can make a dub the
        // "default" track, so that flag and the track's name only break ties.
        // A dub is chosen only when nothing else is there.
        let original = |f: &&StreamingFormat| {
            let named = f
                .audio_track
                .as_ref()
                .is_none_or(|track| track.display_name.to_lowercase().contains("original"));
            let default = f.audio_track.as_ref().is_none_or(|t| t.audio_is_default);
            (f.is_original(), named, default)
        };
        let audio = data
            .adaptive_formats
            .iter()
            .filter(playable)
            .filter(|f| f.mime_type.starts_with("audio/"))
            .filter(|f| f.is_drc != Some(true))
            .max_by_key(|f| (original(f), f.bitrate));
        let Some(audio_url) = audio.and_then(resolve) else {
            return (Vec::new(), None);
        };

        let mut by_height = std::collections::BTreeMap::<u32, &StreamingFormat>::new();
        for format in data.adaptive_formats.iter().filter(playable) {
            let Some(height) = format.height else {
                continue;
            };
            if !format.mime_type.starts_with("video/")
                || height > MAX_SPLIT_HEIGHT
                || is_hdr(format)
            {
                continue;
            }
            let rank =
                |f: &StreamingFormat| (f.fps.unwrap_or(0), codec_rank(&f.mime_type), f.bitrate);
            by_height
                .entry(height)
                .and_modify(|best| {
                    if rank(format) > rank(best) {
                        *best = format;
                    }
                })
                .or_insert(format);
        }

        let smallest_length = by_height
            .values()
            .next()
            .and_then(|f| f.content_length.as_deref())
            .and_then(|l| l.parse().ok());
        let streams = by_height
            .into_iter()
            .rev()
            .filter_map(|(height, format)| {
                Some(StreamOption {
                    label: format
                        .quality_label
                        .clone()
                        .unwrap_or_else(|| format!("{height}p")),
                    kind: StreamKind::Split,
                    url: resolve(format)?,
                    audio_url: Some(audio_url.clone()),
                    height: Some(height),
                })
            })
            .collect();
        (streams, smallest_length)
    }

    /// Avatar and subscriber count need a separate request; if it fails the
    /// watch page still renders with the name it already knows.
    async fn channel(&self, id: &str, name: &str) -> ChannelSummary {
        let extra = match self.yt.get_channel(id).await {
            Ok(channel) => Some(channel),
            Err(e) => {
                log::warn!("channel lookup for {id} failed: {e}");
                None
            }
        };
        ChannelSummary {
            handle: None,
            id: id.to_owned(),
            name: name.to_owned(),
            avatar_url: extra.as_ref().and_then(|c| c.image.clone()),
            subscribers: extra.and_then(|c| c.followers),
        }
    }
}

fn from_node(node: VideoNode) -> Option<VideoSummary> {
    if node.id.is_empty() {
        return None;
    }
    let (channel, channel_id) = match node.author {
        Some(author) => (author.name, author.id),
        None => (String::new(), None),
    };
    Some(VideoSummary {
        id: node.id,
        title: node.title,
        channel,
        channel_id,
        views: node.view_count.as_deref().map(text::views),
        published: node.published_time.as_deref().map(text::published),
        duration: node.duration,
        description: node.description_snippet,
        is_live: node.is_live,
    })
}

fn from_related(video: &RelatedVideo) -> VideoSummary {
    VideoSummary {
        id: video.video_id.clone(),
        title: video.title.clone(),
        channel: video.author.clone(),
        channel_id: video.author_id.clone(),
        views: video.view_count_text.as_deref().map(text::views),
        published: video.published_time_text.as_deref().map(text::published),
        duration: video.duration_text.clone(),
        description: None,
        is_live: video.is_live,
    }
}

fn channel_videos(
    uploads: innertube_rs::models::channel::ChannelVideosResponse,
    channel: &ChannelSummary,
) -> VideoPage {
    VideoPage {
        continuation: uploads.continuation_token,
        channels: Vec::new(),
        playlists: Vec::new(),
        videos: uploads
            .videos
            .into_iter()
            .filter(|v| !v.video_id.is_empty())
            .map(|v| VideoSummary {
                id: v.video_id,
                title: v.title,
                channel: channel.name.clone(),
                channel_id: Some(channel.id.clone()),
                views: v.views.as_deref().map(text::views),
                published: v.published_time.as_deref().map(text::published),
                duration: v.duration,
                description: None,
                is_live: false,
            })
            .collect(),
    }
}

/// The tabs of a channel page, as `browse` parameters.
const VIDEOS_TAB: &str = "EgZ2aWRlb3PyBgQKAjoA";
/// `params` of a channel's Community tab.
const COMMUNITY_TAB: &str = "Egljb21tdW5pdHnyBgQKAkoA";
const PLAYLISTS_TAB: &str = "EglwbGF5bGlzdHPyBgQKAkIA";

fn playlist_videos(
    videos: Vec<innertube_rs::models::playlist::PlaylistVideoItem>,
) -> Vec<VideoSummary> {
    videos
        .into_iter()
        // Deleted and private entries have nothing to open.
        .filter(|v| v.is_playable && !v.id.is_empty())
        .map(|v| VideoSummary {
            id: v.id,
            title: v.title,
            channel: v.author,
            channel_id: v.author_id,
            views: None,
            published: None,
            duration: v.duration,
            description: None,
            is_live: false,
        })
        .collect()
}

fn non_empty(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

/// The widest of a channel's avatars. Search gives them without a scheme.
fn avatar<'a>(sizes: impl Iterator<Item = (Option<u32>, &'a String)>) -> Option<String> {
    sizes.max_by_key(|(width, _)| *width).map(|(_, url)| match url.strip_prefix("//") {
        Some(rest) => format!("https://{rest}"),
        None => url.clone(),
    })
}

// Out of scope for the MVP. innertube-rs already has the endpoints named
// below; each needs a model type in `model.rs` and a method on `Client`.
//
// TODO(accounts): saving videos to the account's playlists.
// TODO(comment replies): only the first page of a comment's replies is
//   fetched; long threads have continuations.
// TODO(downloads): `Innertube::download(video_id, &filter)` streams bytes.
// TODO(subtitle translation): tracks marked translatable can be fetched in
//   other languages (`&tlang=`); only the languages a video ships are offered.
// TODO(live chat): sending messages needs an account; replays of finished
//   streams use a different continuation and are not wrapped.

#[cfg(test)]
mod tests {
    use super::*;

    /// iced runs these futures on a multi-threaded executor.
    #[test]
    fn futures_are_send() {
        fn assert_send<T: Send>(_: T) {}
        fn check(client: &'static Client) {
            assert_send(Client::connect());
            assert_send(client.home());
            assert_send(client.search(""));
            assert_send(client.watch(""));
            assert_send(client.fetch_image(""));
        }
        let _ = check;
    }

    #[test]
    fn thumbnail_url_is_derived_from_the_id() {
        let video = VideoSummary {
            id: "abc123".into(),
            title: String::new(),
            channel: String::new(),
            channel_id: None,
            views: None,
            published: None,
            duration: None,
            description: None,
            is_live: false,
        };
        assert_eq!(
            video.thumbnail_url(),
            "https://i.ytimg.com/vi/abc123/mqdefault.jpg"
        );
    }

    /// Hits the real service. `cargo test -p hh-api -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "needs network access to YouTube"]
    async fn live_search_and_watch() {
        let client = Client::connect().await.expect("connect");

        let results = client
            .search("big buck bunny")
            .await
            .expect("search")
            .videos;
        assert!(!results.is_empty(), "search returned nothing");
        println!("search: {} results, first: {:?}", results.len(), results[0]);

        let page = client.watch("aqz-KE-bpKQ").await.expect("watch");
        println!(
            "watch: {:?} by {:?}, {:?} views, {} related",
            page.title,
            page.channel,
            page.view_count,
            page.related.len(),
        );
        assert!(!page.title.is_empty());
        assert!(!page.related.is_empty(), "no related videos");

        let streams = client.streams("aqz-KE-bpKQ").await.expect("streams");
        println!(
            "streams: {:?}",
            streams
                .iter()
                .map(|s| (&s.label, s.kind))
                .collect::<Vec<_>>()
        );
        assert!(!streams.is_empty(), "no playable stream");

        let shelves = client.home().await.expect("home").shelves;
        println!(
            "home: {:?}",
            shelves
                .iter()
                .map(|s| (&s.title, s.videos.len()))
                .collect::<Vec<_>>()
        );
        assert!(!shelves.is_empty(), "home is empty");

        let thumb = client
            .fetch_image(&results[0].thumbnail_url())
            .await
            .expect("thumbnail");
        assert!(thumb.starts_with(&[0xFF, 0xD8]), "thumbnail is not a JPEG");
    }
}
