//! Community services built on top of YouTube, each optional and off until
//! switched on in Settings:
//!
//! - Return YouTube Dislike (`returnyoutubedislikeapi.com`): dislike
//!   estimates, since YouTube stopped publishing the count.
//! - SponsorBlock (`sponsor.ajay.app`): crowd-sourced segments (sponsor
//!   reads, intros, reminders to subscribe) that the player can skip.
//! - DeArrow (same server): crowd-sourced replacements for clickbait titles.
//!
//! These go through their own HTTP client, never YouTube's, so no YouTube
//! cookie or visitor id reaches them. SponsorBlock and DeArrow are asked by
//! the first four hex digits of the video id's SHA-256 only (their
//! k-anonymity lookup), so they never learn which video is being watched;
//! Return YouTube Dislike has no such lookup and gets the id.

use std::sync::LazyLock;
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{ApiError, Result};

const RYD: &str = "https://returnyoutubedislikeapi.com";
const SPONSORBLOCK: &str = "https://sponsor.ajay.app";

static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .user_agent(concat!("Hitchhiker/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_default()
});

/// Like and dislike counts as Return YouTube Dislike estimates them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Votes {
    pub likes: u64,
    pub dislikes: u64,
}

impl Votes {
    /// Share of likes among likes and dislikes, 0 to 1.
    pub fn ratio(self) -> f32 {
        let total = self.likes + self.dislikes;
        if total == 0 {
            1.0
        } else {
            self.likes as f32 / total as f32
        }
    }
}

/// The SponsorBlock categories, in the order Settings lists them, with the
/// name the API uses and the one shown.
pub const CATEGORIES: [(&str, &str); 8] = [
    ("sponsor", "Sponsor"),
    ("selfpromo", "Self-promotion"),
    ("interaction", "Interaction reminder"),
    ("intro", "Intro"),
    ("outro", "Endcards and credits"),
    ("preview", "Preview and recap"),
    ("music_offtopic", "Non-music in music videos"),
    ("filler", "Filler tangent"),
];

/// One stretch of a video to skip.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    /// The API's name for it, one of [`CATEGORIES`].
    pub category: String,
}

impl Segment {
    /// The category's display name.
    pub fn label(&self) -> &str {
        CATEGORIES
            .iter()
            .find(|(key, _)| *key == self.category)
            .map_or(self.category.as_str(), |(_, label)| label)
    }
}

/// The first four hex digits of the SHA-256 of `id`.
fn hash_prefix(id: &str) -> String {
    let digest = Sha256::digest(id.as_bytes());
    format!("{:02x}{:02x}", digest[0], digest[1])
}

async fn get_json(url: &str) -> Result<Option<Value>> {
    let network = |e: reqwest::Error| ApiError::Network(e.to_string());
    let response = HTTP.get(url).send().await.map_err(network)?;
    // Both servers answer 404 when they know nothing about the video.
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(ApiError::Upstream(format!("{url}: {}", response.status())));
    }
    let text = response.text().await.map_err(network)?;
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| ApiError::Upstream(format!("{url}: {e}")))
}

/// Return YouTube Dislike's counts for `id`.
pub async fn votes(id: &str) -> Result<Option<Votes>> {
    let Some(body) = get_json(&format!("{RYD}/votes?videoId={id}")).await? else {
        return Ok(None);
    };
    Ok(parse_votes(&body))
}

fn parse_votes(body: &Value) -> Option<Votes> {
    Some(Votes {
        likes: body.get("likes")?.as_u64()?,
        dislikes: body.get("dislikes")?.as_u64()?,
    })
}

/// SponsorBlock's skippable segments of `id` in `categories`, by start.
pub async fn segments(id: &str, categories: &[String]) -> Result<Vec<Segment>> {
    if categories.is_empty() {
        return Ok(Vec::new());
    }
    let list = serde_json::to_string(categories).unwrap_or_default();
    let url = format!(
        "{SPONSORBLOCK}/api/skipSegments/{}?categories={}&actionType=skip",
        hash_prefix(id),
        percent_encode(&list)
    );
    let Some(body) = get_json(&url).await? else {
        return Ok(Vec::new());
    };
    Ok(parse_segments(&body, id))
}

fn parse_segments(body: &Value, id: &str) -> Vec<Segment> {
    let mut segments: Vec<Segment> = body
        .as_array()
        .into_iter()
        .flatten()
        .filter(|video| video.get("videoID").and_then(Value::as_str) == Some(id))
        .filter_map(|video| video.get("segments")?.as_array())
        .flatten()
        .filter_map(|segment| {
            let times = segment.get("segment")?.as_array()?;
            let (start, end) = (times.first()?.as_f64()?, times.get(1)?.as_f64()?);
            let category = segment.get("category")?.as_str()?.to_owned();
            (end > start).then_some(Segment {
                start,
                end,
                category,
            })
        })
        .collect();
    segments.sort_by(|a, b| a.start.total_cmp(&b.start));
    segments
}

/// DeArrow's replacement title for `id`, if the community wrote one that
/// is trusted (locked, or not voted down).
pub async fn title(id: &str) -> Result<Option<String>> {
    let url = format!("{SPONSORBLOCK}/api/branding/{}", hash_prefix(id));
    let Some(body) = get_json(&url).await? else {
        return Ok(None);
    };
    Ok(parse_title(&body, id))
}

fn parse_title(body: &Value, id: &str) -> Option<String> {
    body.get(id)?
        .get("titles")?
        .as_array()?
        .iter()
        .find(|title| {
            let original = title.get("original").and_then(Value::as_bool) == Some(true);
            let locked = title.get("locked").and_then(Value::as_bool) == Some(true);
            let votes = title.get("votes").and_then(Value::as_i64).unwrap_or(0);
            !original && (locked || votes >= 0)
        })?
        .get("title")?
        .as_str()
        // A `>` before a word asks DeArrow's own formatter to leave the
        // word alone; there is no formatter here, so it only needs to go.
        .map(|title| title.replace(" >", " ").trim_start_matches('>').trim().to_owned())
        .filter(|title| !title.is_empty())
}

fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn prefix_is_four_hex_digits_of_sha256() {
        // sha256("aqz-KE-bpKQ") starts with these bytes.
        let prefix = hash_prefix("aqz-KE-bpKQ");
        assert_eq!(prefix.len(), 4);
        assert!(prefix.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(prefix, format!("{:x}", Sha256::digest(b"aqz-KE-bpKQ"))[..4]);
    }

    #[test]
    fn keeps_only_this_videos_segments_in_order() {
        let body = json!([
            {"videoID": "other", "segments": [{"segment": [1.0, 2.0], "category": "sponsor"}]},
            {"videoID": "abc", "segments": [
                {"segment": [50.0, 60.0], "category": "outro"},
                {"segment": [10.0, 20.5], "category": "sponsor"},
                {"segment": [30.0, 30.0], "category": "intro"}
            ]}
        ]);
        let segments = parse_segments(&body, "abc");
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].start, 10.0);
        assert_eq!(segments[0].label(), "Sponsor");
        assert_eq!(segments[1].category, "outro");
    }

    #[test]
    fn picks_a_trusted_replacement_title() {
        let body = json!({"abc": {"titles": [
            {"title": "Bad", "original": false, "votes": -2, "locked": false},
            {"title": "Original", "original": true, "votes": 5, "locked": false},
            {"title": "How the >iPhone was made", "original": false, "votes": 0, "locked": false}
        ]}});
        assert_eq!(parse_title(&body, "abc").as_deref(), Some("How the iPhone was made"));
        assert_eq!(parse_title(&body, "missing"), None);
    }

    #[test]
    fn reads_votes() {
        let votes = parse_votes(&json!({"likes": 300, "dislikes": 100, "rating": 4.0})).unwrap();
        assert_eq!(votes.dislikes, 100);
        assert!((votes.ratio() - 0.75).abs() < 1e-6);
    }

    #[test]
    fn encodes_the_category_list() {
        assert_eq!(percent_encode(r#"["sponsor"]"#), "%5B%22sponsor%22%5D");
    }
}
