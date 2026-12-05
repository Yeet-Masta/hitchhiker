//! Reading an HLS master playlist.
//!
//! A master playlist lists the same video at several resolutions, each as a
//! playlist of its own, plus separate audio renditions. Handing a player the
//! master makes it open every one of them before it can choose; picking the
//! two playlists here lets it open exactly what it will play.

use std::collections::{BTreeMap, HashMap};

/// One resolution of a master playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Variant {
    pub height: u32,
    /// Frames per second, rounded; `0` when the playlist does not say.
    pub fps: u32,
    /// The variant's own playlist.
    pub url: String,
    /// The playlist of its audio, when audio is a separate rendition.
    pub audio_url: Option<String>,
}

/// Splits `KEY=value,KEY="quoted, value"` into pairs, quotes removed.
fn attributes(list: &str) -> HashMap<&str, &str> {
    let mut pairs = HashMap::new();
    let mut rest = list;
    while !rest.is_empty() {
        let Some((key, after)) = rest.split_once('=') else {
            break;
        };
        let (value, remainder) = match after.strip_prefix('"') {
            Some(quoted) => match quoted.split_once('"') {
                Some((value, remainder)) => (value, remainder),
                None => (quoted, ""),
            },
            None => match after.split_once(',') {
                Some((value, remainder)) => (value, remainder),
                None => (after, ""),
            },
        };
        pairs.insert(key.trim(), value);
        rest = remainder.trim_start_matches(',');
    }
    pairs
}

/// Ranks of an audio rendition, best last.
const DUBBED: u8 = 0;
const UNTAGGED: u8 = 1;
const DEFAULT: u8 = 2;
const ORIGINAL: u8 = 3;

/// How much an audio rendition is the video's own sound. YouTube tags each
/// one (`YT-EXT-XTAGS`, a base64 protobuf of key/value pairs) with `acont`:
/// `original`, `dubbed`, `dubbed-auto` and the like. Names are localised
/// ("English - original"), so the tag is what is read.
fn audio_rank(attrs: &HashMap<&str, &str>) -> u8 {
    let tags = attrs
        .get("YT-EXT-XTAGS")
        .and_then(|tags| base64_decode(tags))
        .unwrap_or_default();
    let has = |needle: &[u8]| tags.windows(needle.len()).any(|w| w == needle);
    if has(b"original") {
        ORIGINAL
    } else if attrs.get("DEFAULT") == Some(&"YES") {
        DEFAULT
    } else if has(b"dubbed") || has(b"descriptive") {
        DUBBED
    } else {
        UNTAGGED
    }
}

/// Standard or URL-safe base64, padding optional. `None` on anything else.
fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    };
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut bits, mut count) = (0u32, 0);
    for c in text.bytes().filter(|c| *c != b'=') {
        bits = (bits << 6) | u32::from(value(c)?);
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    Some(out)
}

/// The standard-dynamic-range variants of a master playlist up to
/// `max_height`, tallest first, one per height.
///
/// Where a height comes in several encodings the highest frame rate wins,
/// then H.264 (every machine decodes it without help), then bitrate.
pub(crate) fn variants(playlist: &str, max_height: u32) -> Vec<Variant> {
    // Audio group id -> (rank, playlist). Where a video has dubbed tracks
    // (YouTube's automatic dubbing among them) every language sits in the
    // same group and none is marked DEFAULT, so the original is recognised
    // by YouTube's own tag on it (`acont` = `original`, see `audio_rank`).
    let mut audio = HashMap::<&str, (u8, &str)>::new();
    // The best rendition in any group: some groups list only the dubs.
    let mut best_anywhere: Option<(u8, &str)> = None;
    for line in playlist.lines() {
        let Some(list) = line.strip_prefix("#EXT-X-MEDIA:") else {
            continue;
        };
        let attrs = attributes(list);
        let (Some(&"AUDIO"), Some(group), Some(uri)) =
            (attrs.get("TYPE"), attrs.get("GROUP-ID"), attrs.get("URI"))
        else {
            continue;
        };
        let rank = audio_rank(&attrs);
        if audio.get(group).is_none_or(|(known, _)| rank > *known) {
            audio.insert(group, (rank, uri));
        }
        if best_anywhere.is_none_or(|(known, _)| rank > known) {
            best_anywhere = Some((rank, uri));
        }
    }
    // A group without the original borrows it from another group: a dub is
    // the wrong language, whatever its bitrate.
    if let Some((best, uri)) = best_anywhere.filter(|(rank, _)| *rank >= ORIGINAL) {
        for entry in audio.values_mut() {
            if entry.0 < ORIGINAL {
                *entry = (best, uri);
            }
        }
    }

    let mut by_height = BTreeMap::<u32, ((u32, u8, u64), Variant)>::new();
    let mut lines = playlist.lines();
    while let Some(line) = lines.next() {
        let Some(list) = line.strip_prefix("#EXT-X-STREAM-INF:") else {
            continue;
        };
        // The variant's URI is the next line that is not a tag or blank.
        let Some(url) = lines
            .by_ref()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))
        else {
            break;
        };
        let attrs = attributes(list);
        if attrs
            .get("VIDEO-RANGE")
            .is_some_and(|range| *range != "SDR")
        {
            continue;
        }
        let Some(height) = attrs
            .get("RESOLUTION")
            .and_then(|r| r.split_once('x'))
            .and_then(|(_, h)| h.parse::<u32>().ok())
            .filter(|h| (1..=max_height).contains(h))
        else {
            continue;
        };
        // Relative URIs would need the master's own URL; YouTube's are not.
        if !url.starts_with("https://") {
            continue;
        }
        let fps = attrs
            .get("FRAME-RATE")
            .and_then(|f| f.parse::<f32>().ok())
            .map_or(0, |f| f.round() as u32);
        let codecs = attrs.get("CODECS").copied().unwrap_or_default();
        let codec_rank = if codecs.contains("avc1") {
            2
        } else if codecs.contains("vp09") {
            1
        } else {
            0
        };
        let bandwidth = attrs
            .get("BANDWIDTH")
            .and_then(|b| b.parse().ok())
            .unwrap_or(0);
        let rank = (fps, codec_rank, bandwidth);
        let variant = Variant {
            height,
            fps,
            url: url.to_owned(),
            audio_url: attrs
                .get("AUDIO")
                .and_then(|group| audio.get(group))
                .map(|(_, uri)| (*uri).to_owned())
                .filter(|uri| uri.starts_with("https://")),
        };
        match by_height.get(&height) {
            Some((best, _)) if *best >= rank => {}
            _ => {
                by_height.insert(height, (rank, variant));
            }
        }
    }
    by_height.into_values().rev().map(|(_, v)| v).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASTER: &str = r#"#EXTM3U
#EXT-X-INDEPENDENT-SEGMENTS
#EXT-X-MEDIA:URI="https://example.invalid/audio/233",TYPE=AUDIO,GROUP-ID="233",NAME="Default",DEFAULT=YES,AUTOSELECT=YES
#EXT-X-MEDIA:URI="https://example.invalid/audio/234-dub",TYPE=AUDIO,GROUP-ID="234",NAME="Dub",DEFAULT=NO
#EXT-X-MEDIA:URI="https://example.invalid/audio/234",TYPE=AUDIO,GROUP-ID="234",NAME="Default",DEFAULT=YES
#EXT-X-MEDIA:URI="https://example.invalid/subs/en",TYPE=SUBTITLES,GROUP-ID="vtt",NAME="English"
#EXT-X-STREAM-INF:BANDWIDTH=813450,CODECS="avc1.4D401E,mp4a.40.2",RESOLUTION=640x360,FRAME-RATE=30,VIDEO-RANGE=SDR,AUDIO="233",SUBTITLES="vtt"
https://example.invalid/video/360
#EXT-X-STREAM-INF:BANDWIDTH=4553846,CODECS="avc1.4D4020,mp4a.40.2",RESOLUTION=1280x720,FRAME-RATE=60,VIDEO-RANGE=SDR,AUDIO="234"
https://example.invalid/video/720-avc
#EXT-X-STREAM-INF:BANDWIDTH=2000000,CODECS="vp09.00.31.08,mp4a.40.2",RESOLUTION=1280x720,FRAME-RATE=60,VIDEO-RANGE=SDR,AUDIO="234"
https://example.invalid/video/720-vp9
#EXT-X-STREAM-INF:BANDWIDTH=9000000,CODECS="vp09.00.51.08",RESOLUTION=3840x2160,FRAME-RATE=60,VIDEO-RANGE=SDR
https://example.invalid/video/2160-muxed
#EXT-X-STREAM-INF:BANDWIDTH=9000000,CODECS="vp09.02.51.10",RESOLUTION=3840x2160,FRAME-RATE=60,VIDEO-RANGE=PQ,AUDIO="234"
https://example.invalid/video/2160-hdr
#EXT-X-STREAM-INF:BANDWIDTH=90000000,CODECS="vp09.00.61.08",RESOLUTION=7680x4320,FRAME-RATE=60,VIDEO-RANGE=SDR,AUDIO="234"
https://example.invalid/video/4320
"#;

    #[test]
    fn picks_one_playlist_pair_per_height() {
        let found = variants(MASTER, 2160);
        let summary: Vec<_> = found
            .iter()
            .map(|v| (v.height, v.fps, v.url.rsplit('/').next().unwrap()))
            .collect();
        assert_eq!(
            summary,
            vec![
                (2160, 60, "2160-muxed"),
                (720, 60, "720-avc"),
                (360, 30, "360")
            ]
        );
        assert_eq!(
            found[0].audio_url, None,
            "no audio group: audio is in the variant"
        );
        assert_eq!(
            found[1].audio_url.as_deref(),
            Some("https://example.invalid/audio/234"),
            "the default rendition, not the dub listed before it"
        );
        assert_eq!(
            found[2].audio_url.as_deref(),
            Some("https://example.invalid/audio/233")
        );
    }

    #[test]
    fn tolerates_what_is_not_a_master_playlist() {
        assert!(variants("not a playlist", 2160).is_empty());
        assert!(variants("#EXT-X-STREAM-INF:RESOLUTION=640x360", 2160).is_empty());
    }

    #[test]
    fn splits_attribute_lists() {
        let attrs = attributes(r#"A=1,B="x,y",C=z"#);
        assert_eq!(attrs.get("A"), Some(&"1"));
        assert_eq!(attrs.get("B"), Some(&"x,y"));
        assert_eq!(attrs.get("C"), Some(&"z"));
    }

    /// As YouTube sends a video with automatic dubs: every language in each
    /// group, none marked DEFAULT, and the original missing from group 234.
    const DUBBED: &str = r#"#EXTM3U
#EXT-X-MEDIA:URI="https://example.invalid/233/ar",TYPE=AUDIO,GROUP-ID="233",LANGUAGE="ar",NAME="Arabic - dubbed",YT-EXT-XTAGS="Cg8KBWFjb250EgZkdWJiZWQKCgoEbGFuZxICYXI",DEFAULT=NO,AUTOSELECT=YES
#EXT-X-MEDIA:URI="https://example.invalid/233/en",TYPE=AUDIO,GROUP-ID="233",LANGUAGE="en",NAME="English - original",YT-EXT-XTAGS="ChEKBWFjb250EghvcmlnaW5hbAoKCgRsYW5nEgJlbg",DEFAULT=NO,AUTOSELECT=YES
#EXT-X-MEDIA:URI="https://example.invalid/234/ar",TYPE=AUDIO,GROUP-ID="234",LANGUAGE="ar",NAME="Arabic - dubbed",YT-EXT-XTAGS="Cg8KBWFjb250EgZkdWJiZWQKCgoEbGFuZxICYXI",DEFAULT=NO,AUTOSELECT=YES
#EXT-X-STREAM-INF:BANDWIDTH=800000,CODECS="avc1.4D401E,mp4a.40.2",RESOLUTION=640x360,FRAME-RATE=30,AUDIO="233"
https://example.invalid/video/360
#EXT-X-STREAM-INF:BANDWIDTH=4500000,CODECS="avc1.4D4020,mp4a.40.2",RESOLUTION=1280x720,FRAME-RATE=30,AUDIO="234"
https://example.invalid/video/720
"#;

    #[test]
    fn dubbed_videos_play_the_original_audio() {
        let found = variants(DUBBED, 2160);
        let audio: Vec<_> = found.iter().map(|v| v.audio_url.as_deref()).collect();
        assert_eq!(
            audio,
            [
                Some("https://example.invalid/233/en"),
                Some("https://example.invalid/233/en")
            ]
        );
    }
}
