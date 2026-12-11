//! Figures dug out of YouTube's raw responses: the watch page's, and
//! the channel page's banner, About panel and Playlists tab.
//!
//! innertube-rs models most of that response but not the upload date or the
//! like count. Their place in the JSON has moved before and will again, so
//! instead of fixed paths these look for the renderer that carries each one,
//! wherever it sits, and give up quietly when it is not there.

use serde_json::Value;

/// The first value stored under `key`, anywhere in `value`, depth first.
fn find<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map
            .get(key)
            .or_else(|| map.values().find_map(|v| find(v, key))),
        Value::Array(items) => items.iter().find_map(|v| find(v, key)),
        _ => None,
    }
}

/// Text as YouTube stores it: plain, or split into runs.
fn text(value: &Value) -> Option<String> {
    if let Some(simple) = value.get("simpleText").and_then(Value::as_str) {
        return Some(simple.to_owned());
    }
    let runs = value.get("runs")?.as_array()?;
    let joined: String = runs
        .iter()
        .filter_map(|run| run.get("text").and_then(Value::as_str))
        .collect();
    (!joined.is_empty()).then_some(joined)
}

/// The upload date, e.g. `"Mar 14, 2014"`.
pub(crate) fn published(page: &Value) -> Option<String> {
    let primary = find(page, "videoPrimaryInfoRenderer")?;
    text(primary.get("dateText")?)
}

/// The like count as displayed, e.g. `"1.2M"`. `None` when the uploader
/// hides it (the button then reads "Like").
pub(crate) fn likes(page: &Value) -> Option<String> {
    let button = find(page, "likeButtonViewModel")?;
    let title = find(button, "title")?.as_str()?.trim();
    title
        .starts_with(|c: char| c.is_ascii_digit())
        .then(|| title.to_owned())
}

/// The token for the next page of related videos. innertube-rs reports a
/// continuation for the watch page too, but it can be the comment section's.
pub(crate) fn related_continuation(page: &Value) -> Option<String> {
    let related = find(page, "secondaryResults")?;
    let item = find(related, "continuationItemRenderer")?;
    let endpoint = item.get("continuationEndpoint")?;
    find(endpoint, "token")?.as_str().map(str::to_owned)
}

/// A video as the related column's newer "lockup" items describe it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Lockup {
    pub id: String,
    pub title: String,
    pub channel: Option<String>,
    pub channel_id: Option<String>,
    /// The texts of the second metadata row, usually views and age.
    pub details: Vec<String>,
    /// The thumbnail badge: a duration, or "LIVE".
    pub badge: Option<String>,
}

/// The videos of a "more related videos" response and the token for the
/// page after it. innertube-rs does not read this response's item type.
pub(crate) fn related_page(response: &Value) -> (Vec<Lockup>, Option<String>) {
    let mut lists = Vec::new();
    find_all(response, "continuationItems", &mut lists);
    let items = lists.into_iter().filter_map(Value::as_array).flatten();

    let (mut videos, mut continuation) = (Vec::new(), None);
    for item in items {
        if let Some(next) = item.get("continuationItemRenderer") {
            continuation = find(next, "token")
                .and_then(Value::as_str)
                .map(str::to_owned);
            continue;
        }
        let Some(lockup) = item.get("lockupViewModel") else {
            continue;
        };
        if lockup.get("contentType").and_then(Value::as_str) != Some("LOCKUP_CONTENT_TYPE_VIDEO") {
            continue;
        }
        let (Some(id), Some(title)) = (
            lockup.get("contentId").and_then(Value::as_str),
            lockup
                .pointer("/metadata/lockupMetadataViewModel/title/content")
                .and_then(Value::as_str),
        ) else {
            continue;
        };
        // Rows of text parts: the channel first, then views and age.
        let rows: Vec<Vec<String>> = lockup
            .pointer(
                "/metadata/lockupMetadataViewModel/metadata/contentMetadataViewModel/metadataRows",
            )
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .map(|row| {
                        let mut parts = Vec::new();
                        find_all(row, "content", &mut parts);
                        parts
                            .into_iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut rows = rows.into_iter();
        videos.push(Lockup {
            id: id.to_owned(),
            title: title.to_owned(),
            channel: rows.next().and_then(|row| row.into_iter().next()),
            channel_id: lockup
                .pointer("/metadata/lockupMetadataViewModel/image")
                .and_then(|image| find(image, "browseId"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            details: rows.next().unwrap_or_default(),
            badge: lockup
                .get("contentImage")
                .and_then(|image| find(image, "thumbnailBadgeViewModel"))
                .and_then(|badge| badge.get("text"))
                .and_then(Value::as_str)
                .map(str::to_owned),
        });
    }
    (videos, continuation)
}

/// Every value stored under `key`, in document order, not looking inside
/// one that was found.
fn find_all<'a>(value: &'a Value, key: &str, found: &mut Vec<&'a Value>) {
    match value {
        Value::Object(map) => {
            for (name, child) in map {
                if name == key {
                    found.push(child);
                } else {
                    find_all(child, key, found);
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|v| find_all(v, key, found)),
        _ => {}
    }
}

/// For each comment thread of a comments response, in order, the token that
/// fetches its replies (`None` for a comment without any).
///
/// innertube-rs looks for it in one fixed place; YouTube has since moved it
/// (from `contents` to `subThreads`), so this takes it from wherever it is
/// under the thread's replies.
pub(crate) fn reply_tokens(comments: &Value) -> Vec<Option<String>> {
    let mut threads = Vec::new();
    find_all(comments, "commentThreadRenderer", &mut threads);
    threads
        .into_iter()
        .map(|thread| {
            let item = find(thread.get("replies")?, "continuationItemRenderer")?;
            find(item, "token")?.as_str().map(str::to_owned)
        })
        .collect()
}

// ------------------------------------------------------------ channel pages

/// The URL of the widest of `sources` (`[{url, width, height}]`).
fn widest(sources: &Value) -> Option<String> {
    sources
        .as_array()?
        .iter()
        .max_by_key(|source| source.get("width").and_then(Value::as_u64).unwrap_or(0))?
        .get("url")?
        .as_str()
        .map(str::to_owned)
}

/// A video thumbnail's 16:9 size (`mqdefault`) in place of the letterboxed
/// 4:3 ones playlists come with. Other images stay as they are.
fn unboxed(url: &str) -> String {
    let video = url
        .split_once("/vi/")
        .and_then(|(_, rest)| rest.split('/').next())
        .filter(|id| !id.is_empty());
    match video {
        Some(id) => format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg"),
        None => url.to_owned(),
    }
}

/// The channel art across the top of a channel page.
/// The description shown in a channel page's header.
pub(crate) fn description_preview(response: &Value) -> Option<String> {
    find(response, "descriptionPreviewViewModel")?
        .pointer("/description/content")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

pub(crate) fn channel_banner(response: &Value) -> Option<String> {
    let header = find(response, "pageHeaderViewModel")?;
    widest(find(header, "imageBannerViewModel")?.pointer("/image/sources")?)
}

/// The header's subscriber count, e.g. `"1.26M subscribers"`.
pub(crate) fn header_subscribers(response: &Value) -> Option<String> {
    let header = find(response, "pageHeaderViewModel")?;
    let mut parts = Vec::new();
    find_all(header.get("metadata")?, "content", &mut parts);
    parts
        .into_iter()
        .filter_map(Value::as_str)
        .find(|part| part.contains("subscriber"))
        .map(str::to_owned)
}

/// The token that fetches the About panel: the one behind the header's
/// description ("More about this channel").
pub(crate) fn about_token(response: &Value) -> Option<String> {
    let header = find(response, "pageHeaderViewModel")?;
    let description = find(header, "descriptionPreviewViewModel")?;
    find(find(description, "continuationCommand")?, "token")?
        .as_str()
        .map(str::to_owned)
}

/// The About panel's figures, from the response to [`about_token`].
pub(crate) fn channel_about(response: &Value) -> Option<crate::ChannelAbout> {
    let about = find(response, "aboutChannelViewModel")?;
    // Some figures are plain strings, others `{content}`.
    let field = |key: &str| {
        let value = about.get(key)?;
        value
            .as_str()
            .or_else(|| value.get("content").and_then(Value::as_str))
            .map(str::to_owned)
            .filter(|s| !s.is_empty())
    };
    let mut links = Vec::new();
    find_all(about, "channelExternalLinkViewModel", &mut links);
    Some(crate::ChannelAbout {
        description: field("description"),
        joined: field("joinedDateText"),
        views: field("viewCountText"),
        videos: field("videoCountText"),
        subscribers: field("subscriberCountText"),
        country: field("country"),
        url: field("displayCanonicalChannelUrl"),
        links: links
            .into_iter()
            .filter_map(|link| {
                Some(crate::ChannelLink {
                    title: link.pointer("/title/content")?.as_str()?.to_owned(),
                    url: link.pointer("/link/content")?.as_str()?.to_owned(),
                })
            })
            .collect(),
    })
}

/// The playlists of a Playlists tab, or of the next page of one.
pub(crate) fn playlists(response: &Value) -> crate::PlaylistsPage {
    let mut lists = Vec::new();
    let mut grids = Vec::new();
    find_all(response, "gridRenderer", &mut grids);
    lists.extend(grids.into_iter().filter_map(|grid| grid.get("items")));
    find_all(response, "continuationItems", &mut lists);
    let items = lists.into_iter().filter_map(Value::as_array).flatten();

    let mut page = crate::PlaylistsPage::default();
    for item in items {
        if let Some(next) = item.get("continuationItemRenderer") {
            page.continuation = find(next, "token")
                .and_then(Value::as_str)
                .map(str::to_owned);
            continue;
        }
        if let Some(playlist) = item.get("lockupViewModel").and_then(playlist_lockup) {
            page.playlists.push(playlist);
        }
    }
    page
}

/// A playlist's `lockupViewModel`; `None` for any other kind of lockup.
fn playlist_lockup(lockup: &Value) -> Option<crate::PlaylistSummary> {
    if lockup.get("contentType").and_then(Value::as_str) != Some("LOCKUP_CONTENT_TYPE_PLAYLIST") {
        return None;
    }
    let id = lockup.get("contentId").and_then(Value::as_str)?;
    let title = lockup
        .pointer("/metadata/lockupMetadataViewModel/title/content")
        .and_then(Value::as_str)?;
    let image = lockup.get("contentImage");
    Some(crate::PlaylistSummary {
        id: id.to_owned(),
        title: title.to_owned(),
        thumbnail_url: image
            .and_then(|image| find(image, "primaryThumbnail"))
            .and_then(|thumb| find(thumb, "sources"))
            .and_then(widest)
            .map(|url| unboxed(&url)),
        count: image
            .and_then(|image| find(image, "thumbnailBadgeViewModel"))
            .and_then(|badge| badge.get("text"))
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

/// The playlists among a search response's results (innertube-rs passes
/// over their `lockupViewModel`s).
pub(crate) fn search_playlists(response: &Value) -> Vec<crate::PlaylistSummary> {
    let mut lockups = Vec::new();
    find_all(response, "lockupViewModel", &mut lockups);
    lockups
        .into_iter()
        .filter_map(playlist_lockup)
        // Mixes (`RD…`) are endless radio lists made on the watch page;
        // their id opens no playlist page ("This playlist type is
        // unviewable"), so they are left out.
        .filter(|playlist| !playlist.id.starts_with("RD"))
        .collect()
}

/// The selected account in an `/account/accounts_list` answer.
pub fn account(answer: &Value) -> Option<crate::Account> {
    let mut items = Vec::new();
    find_all(answer, "accountItem", &mut items);
    let item = items
        .iter()
        .find(|item| item.get("isSelected").and_then(Value::as_bool) == Some(true))
        .or_else(|| items.first())?;
    Some(crate::Account {
        name: text(item.get("accountName")?)?,
        handle: item.get("channelHandle").and_then(text),
        photo: item
            .get("accountPhoto")
            .and_then(|photo| photo.get("thumbnails"))
            .and_then(Value::as_array)
            .and_then(|thumbs| thumbs.last())
            .and_then(|thumb| thumb.get("url"))
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

/// The account's rating and subscription in a signed-in `/next` answer.
pub fn video_state(answer: &Value) -> crate::VideoState {
    let in_entity = |entity: &str, key: &str| find(answer, entity).and_then(|e| e.get(key)).cloned();
    let rating = in_entity("likeStatusEntity", "likeStatus")
        .or_else(|| find(answer, "likeStatus").cloned());
    let subscribed = in_entity("subscriptionStateEntity", "subscribed")
        .or_else(|| find(answer, "subscribed").cloned());
    crate::VideoState {
        rating: match rating.as_ref().and_then(Value::as_str) {
            Some("LIKE") => crate::Rating::Like,
            Some("DISLIKE") => crate::Rating::Dislike,
            _ => crate::Rating::None,
        },
        channel: find(answer, "subscribeButtonRenderer")
            .and_then(|button| button.get("channelId"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        subscribed: subscribed.and_then(|s| s.as_bool()).unwrap_or(false),
    }
}

/// A video's channel as its watch page shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    pub avatar: Option<String>,
    /// e.g. `"4.56M subscribers"`.
    pub subscribers: Option<String>,
}

/// The channel row of a `/next` answer (`videoOwnerRenderer`).
pub fn owner(page: &Value) -> Option<Owner> {
    let owner = find(page, "videoOwnerRenderer")?;
    let avatar = owner
        .get("thumbnail")
        .and_then(|thumbnail| thumbnail.get("thumbnails"))
        .and_then(Value::as_array)
        .and_then(|thumbnails| thumbnails.last())
        .and_then(|thumbnail| thumbnail.get("url"))
        .and_then(Value::as_str)
        .map(|url| match url.strip_prefix("//") {
            Some(rest) => format!("https://{rest}"),
            None => url.to_owned(),
        });
    let subscribers = owner.get("subscriberCountText").and_then(text);
    Some(Owner {
        avatar,
        subscribers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn page() -> Value {
        json!({ "contents": { "twoColumnWatchNextResults": { "results": { "results": {
            "contents": [
                { "somethingElse": { "title": "not this" } },
                { "videoPrimaryInfoRenderer": {
                    "dateText": { "simpleText": "Mar 14, 2014" },
                    "videoActions": { "menuRenderer": { "topLevelButtons": [ {
                        "segmentedLikeDislikeButtonViewModel": { "likeButtonViewModel": {
                            "likeButtonViewModel": { "toggleButtonViewModel": {
                                "toggleButtonViewModel": { "defaultButtonViewModel": {
                                    "buttonViewModel": { "title": "1.2M" }
                                } }
                            } }
                        } }
                    } ] } }
                } }
            ]
        } } } } })
    }

    #[test]
    fn finds_both_figures() {
        assert_eq!(published(&page()).as_deref(), Some("Mar 14, 2014"));
        assert_eq!(likes(&page()).as_deref(), Some("1.2M"));
    }

    #[test]
    fn reads_text_split_into_runs() {
        let page = json!({ "videoPrimaryInfoRenderer": {
            "dateText": { "runs": [ { "text": "Premiered " }, { "text": "Jan 1, 2020" } ] }
        } });
        assert_eq!(published(&page).as_deref(), Some("Premiered Jan 1, 2020"));
    }

    #[test]
    fn finds_continuations() {
        let page = json!({ "contents": { "twoColumnWatchNextResults": {
            "results": { "results": { "contents": [ { "itemSectionRenderer": { "contents": [
                { "continuationItemRenderer": { "continuationEndpoint": {
                    "continuationCommand": { "token": "comments" } } } }
            ] } } ] } },
            "secondaryResults": { "secondaryResults": { "results": [ { "itemSectionRenderer": {
                "contents": [
                    { "lockupViewModel": {} },
                    { "continuationItemRenderer": { "continuationEndpoint": {
                        "continuationCommand": { "token": "related" } } } }
                ]
            } } ] } }
        } } });
        assert_eq!(related_continuation(&page).as_deref(), Some("related"));
        assert_eq!(related_continuation(&json!({})), None);

        let comments = json!({ "onResponseReceivedEndpoints": [ { "x": { "continuationItems": [
            { "commentThreadRenderer": { "replies": { "commentRepliesRenderer": { "subThreads": [
                { "continuationItemRenderer": { "continuationEndpoint": {
                    "continuationCommand": { "token": "first" } } } }
            ] } } } },
            { "commentThreadRenderer": { "commentViewModel": {} } },
            { "commentThreadRenderer": { "replies": { "commentRepliesRenderer": { "contents": [
                { "continuationItemRenderer": { "continuationEndpoint": {
                    "continuationCommand": { "token": "third" } } } }
            ] } } } },
            { "continuationItemRenderer": { "continuationEndpoint": {
                "continuationCommand": { "token": "next page" } } } }
        ] } } ] });
        assert_eq!(
            reply_tokens(&comments),
            vec![Some("first".to_owned()), None, Some("third".to_owned())]
        );
    }

    #[test]
    fn reads_related_lockups() {
        let response = json!({ "onResponseReceivedEndpoints": [ {
            "appendContinuationItemsAction": { "continuationItems": [
                { "lockupViewModel": {
                    "contentId": "abc123",
                    "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
                    "contentImage": { "thumbnailViewModel": { "overlays": [ {
                        "thumbnailBottomOverlayViewModel": { "badges": [ {
                            "thumbnailBadgeViewModel": { "text": "12:09" } } ] } } ] } },
                    "metadata": { "lockupMetadataViewModel": {
                        "title": { "content": "A video" },
                        "image": { "decoratedAvatarViewModel": { "rendererContext": {
                            "commandContext": { "onTap": { "innertubeCommand": {
                                "browseEndpoint": { "browseId": "UCxyz" } } } } } } },
                        "metadata": { "contentMetadataViewModel": { "metadataRows": [
                            { "metadataParts": [ { "text": { "content": "A channel" } } ] },
                            { "metadataParts": [
                                { "text": { "content": "1.2M views" } },
                                { "text": { "content": "3 years ago" } }
                            ] }
                        ] } }
                    } }
                } },
                { "lockupViewModel": { "contentId": "PL1", "contentType": "LOCKUP_CONTENT_TYPE_PLAYLIST" } },
                { "continuationItemRenderer": { "continuationEndpoint": {
                    "continuationCommand": { "token": "next" } } } }
            ] }
        } ] });
        let (videos, continuation) = related_page(&response);
        assert_eq!(
            videos,
            vec![Lockup {
                id: "abc123".to_owned(),
                title: "A video".to_owned(),
                channel: Some("A channel".to_owned()),
                channel_id: Some("UCxyz".to_owned()),
                details: vec!["1.2M views".to_owned(), "3 years ago".to_owned()],
                badge: Some("12:09".to_owned()),
            }]
        );
        assert_eq!(continuation.as_deref(), Some("next"));
        assert_eq!(related_page(&json!({})), (Vec::new(), None));
    }

    #[test]
    fn hidden_or_missing_counts_are_none() {
        let hidden = json!({ "likeButtonViewModel": { "buttonViewModel": { "title": "Like" } } });
        assert_eq!(likes(&hidden), None);
        assert_eq!(likes(&json!({})), None);
        assert_eq!(published(&json!([1, 2, 3])), None);
    }

    #[test]
    fn reads_the_selected_account() {
        let answer = json!({"contents": [{"accountSectionListRenderer": {"contents": [{
            "accountItemSectionRenderer": {"contents": [
                {"accountItem": {"accountName": {"simpleText": "other"}, "isSelected": false}},
                {"accountItem": {
                    "accountName": {"simpleText": "me"},
                    "channelHandle": {"simpleText": "@me"},
                    "accountPhoto": {"thumbnails": [{"url": "small"}, {"url": "big"}]},
                    "isSelected": true
                }}
            ]}
        }]}}]});
        let account = account(&answer).unwrap();
        assert_eq!(account.name, "me");
        assert_eq!(account.handle.as_deref(), Some("@me"));
        assert_eq!(account.photo.as_deref(), Some("big"));
    }

    #[test]
    fn reads_rating_and_subscription() {
        let answer = json!({"frameworkUpdates": {"entityBatchUpdate": {"mutations": [
            {"payload": {"subscriptionStateEntity": {"subscribed": true}}},
            {"payload": {"likeStatusEntity": {"likeStatus": "DISLIKE"}}}
        ]}}});
        let state = video_state(&answer);
        assert_eq!(state.rating, crate::Rating::Dislike);
        assert!(state.subscribed);
        assert_eq!(video_state(&json!({})), crate::VideoState::default());
    }

    #[test]
    fn reads_the_channel_row() {
        let page = json!({"contents": [{"videoOwnerRenderer": {
            "thumbnail": {"thumbnails": [{"url": "//small"}, {"url": "https://big"}]},
            "subscriberCountText": {"simpleText": "4.56M subscribers"}
        }}]});
        assert_eq!(
            owner(&page),
            Some(Owner {
                avatar: Some("https://big".to_owned()),
                subscribers: Some("4.56M subscribers".to_owned()),
            })
        );
        assert_eq!(owner(&json!({})), None);
    }
}
