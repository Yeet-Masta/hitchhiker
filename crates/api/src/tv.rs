//! Account pages as YouTube's TV client sends them.
//!
//! Signing in goes through Google's device flow for televisions, and YouTube
//! accepts the resulting sign-in only from its TV client (`TVHTML5`): every
//! other client gets "400 Request contains an invalid argument". The TV
//! client's pages are built from tiles (`tileRenderer`) that innertube-rs
//! does not model, so they are read here, the way `extras` reads the watch
//! page: by looking for the renderers wherever they sit.

use serde_json::Value;

use crate::model::{ChannelSummary, RowToken, Shelf, VideoSummary};
use crate::text;

/// Text as YouTube stores it: plain, or split into runs.
fn text_of(value: &Value) -> Option<String> {
    if let Some(simple) = value.get("simpleText").and_then(Value::as_str) {
        return Some(simple.to_owned());
    }
    let joined: String = value
        .get("runs")?
        .as_array()?
        .iter()
        .filter_map(|run| run.get("text").and_then(Value::as_str))
        .collect();
    (!joined.is_empty()).then_some(joined)
}

/// The first `browseEndpoint` under `value` that names a channel.
fn channel_id(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => {
            if let Some(id) = map
                .get("browseEndpoint")
                .and_then(|e| e.get("browseId"))
                .and_then(Value::as_str)
                .filter(|id| id.starts_with("UC"))
            {
                return Some(id.to_owned());
            }
            map.values().find_map(channel_id)
        }
        Value::Array(items) => items.iter().find_map(channel_id),
        _ => None,
    }
}

/// One tile as a video, or `None` for anything else: Shorts, ads (which
/// have no watch endpoint), playlists and channels.
fn video(tile: &Value) -> Option<VideoSummary> {
    if tile.get("contentType").and_then(Value::as_str) != Some("TILE_CONTENT_TYPE_VIDEO") {
        return None;
    }
    let id = tile
        .pointer("/onSelectCommand/watchEndpoint/videoId")
        .and_then(Value::as_str)?
        .to_owned();
    let metadata = tile.pointer("/metadata/tileMetadataRenderer")?;
    let title = metadata.get("title").and_then(text_of)?;

    // Line one is the channel; line two holds views and age, or
    // "N watching" for a live stream, separated by bullet items.
    let lines: Vec<Vec<String>> = metadata
        .get("lines")
        .and_then(Value::as_array)
        .map(|lines| {
            lines
                .iter()
                .map(|line| {
                    line.pointer("/lineRenderer/items")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|item| {
                                    item.pointer("/lineItemRenderer/text").and_then(text_of)
                                })
                                .map(|t| t.trim().to_owned())
                                .filter(|t| !t.is_empty() && t != "•")
                                .collect()
                        })
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default();
    let channel = lines
        .first()
        .and_then(|line| line.first())
        .cloned()
        .unwrap_or_default();
    let details = lines.get(1).cloned().unwrap_or_default();

    let overlays = tile
        .pointer("/header/tileHeaderRenderer/thumbnailOverlays")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut duration = None;
    let mut is_live = false;
    for overlay in overlays {
        let Some(status) = overlay.get("thumbnailOverlayTimeStatusRenderer") else {
            continue;
        };
        if status.get("style").and_then(Value::as_str) == Some("LIVE") {
            is_live = true;
        } else if let Some(text) = status.get("text").and_then(text_of) {
            duration = Some(text);
        }
    }

    let views = details
        .iter()
        .find(|d| d.contains("view") || d.contains("watching"))
        .map(|d| text::views(d));
    let published = details
        .iter()
        .find(|d| d.contains("ago") || d.starts_with("Streamed") || d.starts_with("Premiered"))
        .map(|d| text::published(d));

    Some(VideoSummary {
        id,
        title,
        channel,
        channel_id: tile.get("onLongPressCommand").and_then(channel_id),
        views,
        published,
        duration,
        description: None,
        is_live,
    })
}

/// Every video tile under `value`, in page order, each video once.
fn collect(value: &Value, out: &mut Vec<VideoSummary>) {
    match value {
        Value::Object(map) => {
            if let Some(tile) = map.get("tileRenderer") {
                if let Some(video) = video(tile) {
                    if !out.iter().any(|v| v.id == video.id) {
                        out.push(video);
                    }
                }
                return;
            }
            // The subscriptions page has a tab per channel after the first
            // ("All"); those repeat what the first already lists.
            if let Some(first_tab) = map
                .get("tvSecondaryNavRenderer")
                .and_then(|nav| nav.pointer("/sections/0/tvSecondaryNavSectionRenderer/tabs/0"))
            {
                return collect(first_tab, out);
            }
            for child in map.values() {
                collect(child, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect(item, out)),
        _ => {}
    }
}

/// The channels the account subscribes to, as the subscriptions page lists
/// them: a tab per channel after "All", most recently active first. A tab
/// names its channel only inside its `params`, a base64 protobuf.
pub(crate) fn subscribed_channels(page: &Value) -> Vec<ChannelSummary> {
    let Some(tabs) = find_key(page, "tvSecondaryNavRenderer")
        .and_then(|nav| nav.pointer("/sections/0/tvSecondaryNavSectionRenderer/tabs"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut channels: Vec<ChannelSummary> = Vec::new();
    for tab in tabs {
        let Some(tab) = tab.get("tabRenderer") else {
            continue;
        };
        let Some(id) = tab
            .pointer("/endpoint/browseEndpoint/params")
            .and_then(Value::as_str)
            .and_then(channel_in_params)
        else {
            continue;
        };
        if channels.iter().any(|c| c.id == id) {
            continue;
        }
        let name = tab
            .get("title")
            .and_then(|t| t.as_str().map(str::to_owned).or_else(|| text_of(t)))
            .unwrap_or_default();
        let avatar_url = tab
            .pointer("/thumbnail/thumbnails")
            .and_then(Value::as_array)
            .and_then(|all| all.last())
            .and_then(|t| t.get("url"))
            .and_then(Value::as_str)
            .map(|url| match url.strip_prefix("//") {
                Some(rest) => format!("https://{rest}"),
                None => url.to_owned(),
            });
        channels.push(ChannelSummary {
            handle: None,
            id,
            name,
            avatar_url,
            subscribers: None,
        });
    }
    channels
}

/// The channel tiles of a TV page (the account's channel list), in order:
/// each one's id, name, handle, subscriber count and picture.
pub(crate) fn channel_tiles(page: &Value) -> Vec<ChannelSummary> {
    fn find(value: &Value, out: &mut Vec<ChannelSummary>) {
        match value {
            Value::Object(map) => {
                if let Some(tile) = map.get("tileRenderer") {
                    out.extend(channel_tile(tile).filter(|c| !out.iter().any(|o| o.id == c.id)));
                    return;
                }
                map.values().for_each(|child| find(child, out));
            }
            Value::Array(items) => items.iter().for_each(|item| find(item, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    find(page, &mut out);
    out
}

fn channel_tile(tile: &Value) -> Option<ChannelSummary> {
    if tile.get("contentType").and_then(Value::as_str) != Some("TILE_CONTENT_TYPE_CHANNEL") {
        return None;
    }
    let id = tile
        .pointer("/onSelectCommand/browseEndpoint/browseId")
        .or_else(|| tile.get("contentId"))
        .and_then(Value::as_str)
        .filter(|id| id.starts_with("UC"))?
        .to_owned();
    let metadata = tile.pointer("/metadata/tileMetadataRenderer")?;
    let name = metadata.get("title").and_then(text_of)?;
    let lines: Vec<String> = metadata
        .get("lines")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|line| line.pointer("/lineRenderer/items"))
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(|item| item.pointer("/lineItemRenderer/text").and_then(text_of))
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty() && t != "•")
        .collect();
    let avatar_url = tile
        .pointer("/header/tileHeaderRenderer/thumbnail/thumbnails")
        .and_then(Value::as_array)
        .and_then(|all| all.last())
        .and_then(|t| t.get("url"))
        .and_then(Value::as_str)
        .map(|url| match url.strip_prefix("//") {
            Some(rest) => format!("https://{rest}"),
            None => url.to_owned(),
        });
    Some(ChannelSummary {
        id,
        name,
        handle: lines.iter().find(|l| l.starts_with('@')).cloned(),
        avatar_url,
        subscribers: lines.iter().find(|l| l.contains("subscriber")).cloned(),
    })
}

/// The first value under `key` anywhere in `value`.
fn find_key<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map
            .get(key)
            .or_else(|| map.values().find_map(|child| find_key(child, key))),
        Value::Array(items) => items.iter().find_map(|item| find_key(item, key)),
        _ => None,
    }
}

/// The channel id (`UC` and 22 more) inside a tab's URL-escaped base64
/// `params`.
fn channel_in_params(params: &str) -> Option<String> {
    let params = params.replace("%3D", "=").replace("%3d", "=");
    let bytes = base64_decode(&params)?;
    bytes.windows(24).find_map(|w| {
        let ok = w.starts_with(b"UC")
            && w[2..]
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_');
        ok.then(|| String::from_utf8_lossy(w).into_owned())
    })
}

/// Standard or URL-safe base64, padding optional.
fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut bits, mut count) = (0u32, 0u32);
    for c in text.bytes().take_while(|&c| c != b'=') {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    Some(out)
}

/// The videos of a TV browse page (subscriptions, history), in order.
pub(crate) fn videos(page: &Value) -> Vec<VideoSummary> {
    let mut out = Vec::new();
    collect(page, &mut out);
    out
}

/// The TV home page as shelves, each with its own title where it has one.
pub(crate) fn shelves(page: &Value) -> Vec<Shelf> {
    let mut shelves = Vec::new();
    find_shelves(page, &mut shelves);
    shelves.retain(|shelf| !shelf.videos.is_empty());
    shelves
}

/// The token for the rest of a page: of the home page's shelves, of the
/// subscriptions list, or of the history grid, from the page or from an
/// earlier continuation of it.
pub(crate) fn next_page(page: &Value) -> Option<String> {
    match page {
        Value::Object(map) => {
            // Only the subscriptions' first tab ("All"); see `collect`.
            if let Some(first_tab) = map
                .get("tvSecondaryNavRenderer")
                .and_then(|nav| nav.pointer("/sections/0/tvSecondaryNavSectionRenderer/tabs/0"))
            {
                return next_page(first_tab);
            }
            for key in [
                "sectionListRenderer",
                "sectionListContinuation",
                "gridRenderer",
                "gridContinuation",
            ] {
                if let Some(token) = map
                    .get(key)
                    .and_then(|list| list.pointer("/continuations/0/nextContinuationData/continuation"))
                    .and_then(Value::as_str)
                {
                    return Some(token.to_owned());
                }
            }
            // Not inside shelves: their tokens continue a single row.
            map.iter()
                .filter(|(key, _)| key.as_str() != "shelfRenderer")
                .find_map(|(_, child)| next_page(child))
        }
        Value::Array(items) => items.iter().find_map(next_page),
        _ => None,
    }
}

/// The token that continues each shelf's row, for the shelves that have
/// one, in page order. A home shelf shows five or so videos; its row goes on
/// for many more, ten at a time.
pub(crate) fn row_tokens(page: &Value) -> Vec<RowToken> {
    fn first_token(value: &Value) -> Option<String> {
        match value {
            Value::Object(map) => {
                if let Some(token) = map
                    .get("nextContinuationData")
                    .and_then(|data| data.get("continuation"))
                    .and_then(Value::as_str)
                {
                    return Some(token.to_owned());
                }
                map.values().find_map(first_token)
            }
            Value::Array(items) => items.iter().find_map(first_token),
            _ => None,
        }
    }
    fn find(value: &Value, out: &mut Vec<RowToken>) {
        match value {
            Value::Object(map) => {
                if let Some(shelf) = map.get("shelfRenderer") {
                    out.extend(first_token(shelf).map(|token| RowToken {
                        title: shelf_title(shelf),
                        token,
                    }));
                    return;
                }
                map.values().for_each(|child| find(child, out));
            }
            Value::Array(items) => items.iter().for_each(|item| find(item, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    find(page, &mut out);
    out
}

/// The token for more of a shelf's row, from a continuation of that row.
pub(crate) fn row_next(page: &Value) -> Option<String> {
    page.pointer("/continuationContents/horizontalListContinuation/continuations/0/nextContinuationData/continuation")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// A home shelf's heading, or "Recommended" for one without.
fn shelf_title(shelf: &Value) -> String {
    shelf
        .pointer("/headerRenderer/shelfHeaderRenderer/avatarLockup/avatarLockupRenderer/title")
        .or_else(|| shelf.pointer("/headerRenderer/shelfHeaderRenderer/title"))
        .or_else(|| shelf.get("title"))
        .and_then(text_of)
        .unwrap_or_else(|| "Recommended".to_owned())
}

fn find_shelves(value: &Value, out: &mut Vec<Shelf>) {
    match value {
        Value::Object(map) => {
            if let Some(shelf) = map.get("shelfRenderer") {
                out.push(Shelf {
                    title: shelf_title(shelf),
                    videos: videos(shelf),
                });
                return;
            }
            map.values().for_each(|child| find_shelves(child, out));
        }
        Value::Array(items) => items.iter().for_each(|item| find_shelves(item, out)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tile(content_type: &str, id: &str) -> Value {
        json!({ "tileRenderer": {
            "contentType": content_type,
            "header": { "tileHeaderRenderer": { "thumbnailOverlays": [
                { "thumbnailOverlayTimeStatusRenderer": { "text": { "simpleText": "38:09" } } }
            ] } },
            "metadata": { "tileMetadataRenderer": {
                "title": { "simpleText": "A title" },
                "lines": [
                    { "lineRenderer": { "items": [
                        { "lineItemRenderer": { "text": { "runs": [{ "text": "Some Channel" }] } } }
                    ] } },
                    { "lineRenderer": { "items": [
                        { "lineItemRenderer": { "text": { "runs": [{ "text": "482K views" }] } } },
                        { "lineItemRenderer": { "text": { "runs": [{ "text": "•" }] } } },
                        { "lineItemRenderer": { "text": { "runs": [{ "text": "5 days ago" }] } } }
                    ] } }
                ]
            } },
            "onSelectCommand": { "watchEndpoint": { "videoId": id } },
            "onLongPressCommand": { "showMenuCommand": { "menu": { "menuRenderer": { "items": [
                { "menuNavigationItemRenderer": { "navigationEndpoint": {
                    "browseEndpoint": { "browseId": "UCabcdefghijklmnopqrstuv" } } } }
            ] } } } }
        } })
    }

    #[test]
    fn reads_a_video_tile_and_skips_the_rest() {
        let page = json!({ "items": [
            tile("TILE_CONTENT_TYPE_VIDEO", "q7qQC0Ea76M"),
            tile("TILE_CONTENT_TYPE_SHORTS", "shortshort1"),
            tile("TILE_CONTENT_TYPE_VIDEO", "q7qQC0Ea76M"),
            { "tileRenderer": { "metadata": {} } }
        ] });
        let found = videos(&page);
        assert_eq!(found.len(), 1);
        let video = &found[0];
        assert_eq!(video.id, "q7qQC0Ea76M");
        assert_eq!(video.title, "A title");
        assert_eq!(video.channel, "Some Channel");
        assert_eq!(video.channel_id.as_deref(), Some("UCabcdefghijklmnopqrstuv"));
        assert_eq!(video.duration.as_deref(), Some("38:09"));
        assert!(video.views.is_some() && video.published.is_some());
        assert!(!video.is_live);
    }

    #[test]
    fn subscriptions_read_only_the_first_tab() {
        let page = json!({ "tvSecondaryNavRenderer": { "sections": [
            { "tvSecondaryNavSectionRenderer": { "tabs": [
                { "tabRenderer": { "content": tile("TILE_CONTENT_TYPE_VIDEO", "aaaaaaaaaaa") } },
                { "tabRenderer": { "content": tile("TILE_CONTENT_TYPE_VIDEO", "bbbbbbbbbbb") } }
            ] } }
        ] } });
        let ids: Vec<_> = videos(&page).into_iter().map(|v| v.id).collect();
        assert_eq!(ids, ["aaaaaaaaaaa"]);
    }

    fn next(token: &str) -> Value {
        json!({ "continuations": [{ "nextContinuationData": { "continuation": token } }] })
    }

    #[test]
    fn finds_where_the_history_grid_and_subscriptions_go_on() {
        let history = json!({ "contents": { "gridRenderer": next("grid") } });
        assert_eq!(next_page(&history).as_deref(), Some("grid"));
        let more = json!({ "continuationContents": { "gridContinuation": next("grid2") } });
        assert_eq!(next_page(&more).as_deref(), Some("grid2"));
        // Only the first tab's list continues the subscriptions.
        let subscriptions = json!({ "tvSecondaryNavRenderer": { "sections": [
            { "tvSecondaryNavSectionRenderer": { "tabs": [
                { "tabRenderer": { "content": { "sectionListRenderer": next("all") } } },
                { "tabRenderer": { "content": { "sectionListRenderer": next("one") } } }
            ] } }
        ] } });
        assert_eq!(next_page(&subscriptions).as_deref(), Some("all"));
    }

    #[test]
    fn reads_the_subscribed_channels_from_the_tabs() {
        let page = json!({ "tvSecondaryNavRenderer": { "sections": [
            { "tvSecondaryNavSectionRenderer": { "tabs": [
                { "tabRenderer": { "title": "All", "endpoint": { "browseEndpoint": { "browseId": "FEsubscriptions" } } } },
                { "tabRenderer": {
                    "title": "Ephemeral Rift",
                    "endpoint": { "browseEndpoint": { "params": "igMaChhVQ2hSVi1zQ2w1Rm1hNHFtX2hGcERLQlE%3D" } },
                    "thumbnail": { "thumbnails": [
                        { "url": "//yt3.example/a=s48" }, { "url": "//yt3.example/a=s176" }
                    ] }
                } }
            ] } }
        ] } });
        let channels = subscribed_channels(&page);
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].id, "UChRV-sCl5Fma4qm_hFpDKBQ");
        assert_eq!(channels[0].name, "Ephemeral Rift");
        assert_eq!(channels[0].avatar_url.as_deref(), Some("https://yt3.example/a=s176"));
    }

    #[test]
    fn reads_a_channel_tile() {
        let page = json!({ "items": [
            { "tileRenderer": {
                "contentType": "TILE_CONTENT_TYPE_CHANNEL",
                "contentId": "UCOWvWMl5PJthijBZ_-lZG1Q",
                "header": { "tileHeaderRenderer": { "thumbnail": { "thumbnails": [
                    { "url": "//yt3.example/a=s88" }, { "url": "//yt3.example/a=s176" }
                ] } } },
                "metadata": { "tileMetadataRenderer": {
                    "title": { "simpleText": "3D gif dubstep" },
                    "lines": [
                        { "lineRenderer": { "items": [{ "lineItemRenderer": { "text": { "simpleText": "@3Dgifdubstep" } } }] } },
                        { "lineRenderer": { "items": [{ "lineItemRenderer": { "text": { "simpleText": "40.4K subscribers" } } }] } }
                    ]
                } },
                "onSelectCommand": { "browseEndpoint": { "browseId": "UCOWvWMl5PJthijBZ_-lZG1Q" } }
            } },
            tile("TILE_CONTENT_TYPE_VIDEO", "aaaaaaaaaaa")
        ] });
        let channels = channel_tiles(&page);
        assert_eq!(channels.len(), 1);
        let c = &channels[0];
        assert_eq!(c.id, "UCOWvWMl5PJthijBZ_-lZG1Q");
        assert_eq!(c.name, "3D gif dubstep");
        assert_eq!(c.handle.as_deref(), Some("@3Dgifdubstep"));
        assert_eq!(c.subscribers.as_deref(), Some("40.4K subscribers"));
        assert_eq!(c.avatar_url.as_deref(), Some("https://yt3.example/a=s176"));
    }

    #[test]
    fn finds_each_shelf_row_and_where_it_goes_on() {
        let page = json!({ "sectionListRenderer": {
            "contents": [
                { "shelfRenderer": { "title": { "simpleText": "Gaming" }, "content": { "horizontalListRenderer": next("row1") } } },
                { "shelfRenderer": { "content": { "horizontalListRenderer": {} } } },
                { "shelfRenderer": { "content": { "horizontalListRenderer": next("row3") } } }
            ],
            "continuations": [{ "nextContinuationData": { "continuation": "page" } }]
        } });
        let rows = row_tokens(&page);
        let tokens: Vec<_> = rows.iter().map(|r| r.token.as_str()).collect();
        assert_eq!(tokens, ["row1", "row3"]);
        assert_eq!(rows[0].title, "Gaming");
        assert_eq!(rows[1].title, "Recommended");
        assert_eq!(next_page(&page).as_deref(), Some("page"));
        let row = json!({ "continuationContents": { "horizontalListContinuation": next("row1b") } });
        assert_eq!(row_next(&row).as_deref(), Some("row1b"));
    }
}
