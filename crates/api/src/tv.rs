//! Account pages as YouTube's TV client sends them.
//!
//! Signing in goes through Google's device flow for televisions, and YouTube
//! accepts the resulting sign-in only from its TV client (`TVHTML5`): every
//! other client gets "400 Request contains an invalid argument". The TV
//! client's pages are built from tiles (`tileRenderer`) that innertube-rs
//! does not model, so they are read here, the way `extras` reads the watch
//! page: by looking for the renderers wherever they sit.

use serde_json::Value;

use crate::model::{Shelf, VideoSummary};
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
pub(crate) fn row_tokens(page: &Value) -> Vec<String> {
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
    fn find(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                if let Some(shelf) = map.get("shelfRenderer") {
                    out.extend(first_token(shelf));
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

fn find_shelves(value: &Value, out: &mut Vec<Shelf>) {
    match value {
        Value::Object(map) => {
            if let Some(shelf) = map.get("shelfRenderer") {
                let title = shelf
                    .pointer("/headerRenderer/shelfHeaderRenderer/avatarLockup/avatarLockupRenderer/title")
                    .or_else(|| shelf.pointer("/headerRenderer/shelfHeaderRenderer/title"))
                    .or_else(|| shelf.get("title"))
                    .and_then(text_of)
                    .unwrap_or_else(|| "Recommended".to_owned());
                out.push(Shelf {
                    title,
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
    fn finds_each_shelf_row_and_where_it_goes_on() {
        let page = json!({ "sectionListRenderer": {
            "contents": [
                { "shelfRenderer": { "content": { "horizontalListRenderer": next("row1") } } },
                { "shelfRenderer": { "content": { "horizontalListRenderer": {} } } },
                { "shelfRenderer": { "content": { "horizontalListRenderer": next("row3") } } }
            ],
            "continuations": [{ "nextContinuationData": { "continuation": "page" } }]
        } });
        assert_eq!(row_tokens(&page), ["row1", "row3"]);
        assert_eq!(next_page(&page).as_deref(), Some("page"));
        let row = json!({ "continuationContents": { "horizontalListContinuation": next("row1b") } });
        assert_eq!(row_next(&row).as_deref(), Some("row1b"));
    }
}
