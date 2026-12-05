//! Text that ends in "…" where it would overflow, like the site's
//! `.yt-ui-ellipsis-N`. iced 0.14 can only clip, so this lays the text out
//! with the same shaper iced draws with and shortens it until it fits.

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Mutex, OnceLock};

use iced::advanced::graphics::text::{cosmic_text, font_system, to_attributes};
use iced::Font;

/// Answers kept before the cache starts over. Views are rebuilt on every
/// update (sixty times a second while a video plays), so every lockup's
/// title would otherwise be laid out again each frame.
const CACHE_LIMIT: usize = 8192;

/// `None`: the text fits as it is.
type Cache = HashMap<u64, Option<String>>;

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

/// `text` as it fits in `lines` lines of `width` logical pixels at `size`
/// and `line_height` (relative), cut at a word where possible and ended with
/// an ellipsis when it had to be cut.
pub fn ellipsize<'a>(
    text: &'a str,
    font: Font,
    size: f32,
    line_height: f32,
    width: f32,
    lines: usize,
) -> Cow<'a, str> {
    if text.is_empty() || width <= 0.0 || lines == 0 {
        return Cow::Borrowed(text);
    }
    let key = {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (text, font, size.to_bits(), line_height.to_bits()).hash(&mut hasher);
        (width.to_bits(), lines).hash(&mut hasher);
        hasher.finish()
    };
    if let Some(answer) = cache().lock().ok().and_then(|cache| cache.get(&key).cloned()) {
        return answer.map_or(Cow::Borrowed(text), Cow::Owned);
    }

    let answer = shorten(text, font, size, line_height, width, lines);
    if let Ok(mut cache) = cache().lock() {
        if cache.len() >= CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(key, answer.clone());
    }
    answer.map_or(Cow::Borrowed(text), Cow::Owned)
}

fn shorten(
    text: &str,
    font: Font,
    size: f32,
    line_height: f32,
    width: f32,
    lines: usize,
) -> Option<String> {
    let Ok(mut fonts) = font_system().write() else {
        return None;
    };
    let fonts = fonts.raw();
    let mut buffer =
        cosmic_text::Buffer::new(fonts, cosmic_text::Metrics::new(size, size * line_height));
    buffer.set_size(fonts, Some(width), None);
    buffer.set_wrap(fonts, cosmic_text::Wrap::WordOrGlyph);
    let attributes = to_attributes(font);
    let mut fits = |candidate: &str| {
        buffer.set_text(fonts, candidate, &attributes, cosmic_text::Shaping::Advanced, None);
        buffer.shape_until_scroll(fonts, false);
        buffer.layout_runs().count() <= lines
    };
    if fits(text) {
        return None;
    }

    // The longest prefix (in characters) that still fits with "…" after it.
    let ends: Vec<usize> = text.char_indices().map(|(i, _)| i).skip(1).collect();
    let with_ellipsis = |end: usize| format!("{}\u{2026}", text[..end].trim_end());
    let (mut low, mut high) = (0, ends.len());
    while low < high {
        let middle = (low + high).div_ceil(2);
        if fits(&with_ellipsis(ends[middle - 1])) {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    if low == 0 {
        return Some("\u{2026}".to_owned());
    }
    let end = ends[low - 1];
    // Back to the last word break, unless that throws away most of the line.
    let cut = text[..end]
        .rfind(char::is_whitespace)
        .filter(|&space| space * 4 >= end * 3)
        .unwrap_or(end);
    Some(with_ellipsis(cut))
}
