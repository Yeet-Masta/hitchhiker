//! Normalises the display strings InnerTube returns.
//!
//! Different endpoints phrase the same thing differently ("11M" vs
//! "11,034,201 views", "3w ago" vs "3 weeks ago"). The UI wants one form.

/// `"11M"` -> `"11M views"`; strings that already say what they count pass through.
pub(crate) fn views(raw: &str) -> String {
    let raw = raw.trim();
    let lower = raw.to_ascii_lowercase();
    if lower.contains("view") || lower.contains("watching") || lower.contains("waiting") {
        raw.to_owned()
    } else {
        format!("{raw} views")
    }
}

/// `"3w ago"` -> `"3 weeks ago"`. Anything unrecognised passes through.
pub(crate) fn published(raw: &str) -> String {
    let raw = raw.trim();
    let Some(rest) = raw.strip_suffix(" ago") else {
        return raw.to_owned();
    };
    // Some surfaces prefix the age, e.g. "Streamed 3w ago".
    let (prefix, age) = match rest.rsplit_once(' ') {
        Some((prefix, age)) => (Some(prefix), age),
        None => (None, rest),
    };
    let digits = age.chars().take_while(char::is_ascii_digit).count();
    let (number, unit) = age.split_at(digits);
    let Ok(n) = number.parse::<u32>() else {
        return raw.to_owned();
    };
    let unit = match unit {
        "y" | "yr" => "year",
        "mo" => "month",
        "w" | "wk" => "week",
        "d" => "day",
        "h" | "hr" => "hour",
        "m" | "min" => "minute",
        "s" | "sec" => "second",
        _ => return raw.to_owned(),
    };
    let plural = if n == 1 { "" } else { "s" };
    match prefix {
        Some(prefix) => format!("{prefix} {n} {unit}{plural} ago"),
        None => format!("{n} {unit}{plural} ago"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_gets_a_unit_only_when_missing() {
        assert_eq!(views("11M"), "11M views");
        assert_eq!(views("37,404,879 views"), "37,404,879 views");
        assert_eq!(views("1 view"), "1 view");
        assert_eq!(views("2.1K watching"), "2.1K watching");
    }

    #[test]
    fn published_expands_abbreviations() {
        assert_eq!(published("11y ago"), "11 years ago");
        assert_eq!(published("1mo ago"), "1 month ago");
        assert_eq!(published("3w ago"), "3 weeks ago");
        assert_eq!(published("1d ago"), "1 day ago");
        assert_eq!(published("45min ago"), "45 minutes ago");
        assert_eq!(published("Streamed 2h ago"), "Streamed 2 hours ago");
    }

    #[test]
    fn published_leaves_long_form_alone() {
        assert_eq!(published("3 weeks ago"), "3 weeks ago");
        assert_eq!(published("Premieres tomorrow"), "Premieres tomorrow");
        assert_eq!(published("x ago"), "x ago");
    }
}
