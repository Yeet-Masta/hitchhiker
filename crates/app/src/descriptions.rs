//! Channel descriptions for the All subscriptions page's rows, kept between
//! runs in `descriptions.conf` next to the settings: one line per channel,
//! `<channel id> <unix time> <description>`, the description on one line
//! (empty when the channel has none).
//!
//! Each description costs a request of about 100 KB, so one read in the
//! last `MAX_AGE` is shown from here instead of being fetched again. It is
//! part of the cache (`crate::cache`): not written while the cache is off,
//! dropped after the cache's age limit, and emptied with it.

use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Channels remembered; the ones read longest ago are forgotten first.
const LIMIT: usize = 2000;
/// How long a description is shown before it is read again.
const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const FILE: &str = "descriptions.conf";

#[derive(Debug, Clone)]
struct Entry {
    /// `None`: the channel has no description.
    text: Option<String>,
    when: u64,
}

#[derive(Debug, Default)]
pub struct Descriptions {
    entries: HashMap<String, Entry>,
    /// Changed since the last save.
    dirty: bool,
}

impl Descriptions {
    /// What was kept, less anything older than the cache's age limit.
    pub fn load(limits: crate::cache::Limits) -> Self {
        let mut entries = crate::settings::data_file(FILE)
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| parse(&text))
            .unwrap_or_default();
        if limits.days > 0 {
            let oldest = now().saturating_sub(u64::from(limits.days) * 24 * 60 * 60);
            entries.retain(|_, entry| entry.when >= oldest);
        }
        Self {
            entries,
            dirty: false,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Forgets every description, here and on disk.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.dirty = false;
        if let Some(path) = crate::settings::data_file(FILE) {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Best effort, and only when something changed and the cache is on.
    pub fn save(&mut self, limits: crate::cache::Limits) {
        if !self.dirty || !limits.enabled() {
            return;
        }
        let Some(path) = crate::settings::data_file(FILE) else {
            return;
        };
        let mut entries: Vec<_> = self.entries.iter().collect();
        entries.sort_by_key(|(_, entry)| std::cmp::Reverse(entry.when));
        entries.truncate(LIMIT);
        let mut text = String::new();
        for (id, entry) in entries {
            text.push_str(&format!(
                "{id} {} {}\n",
                entry.when,
                entry.text.as_deref().unwrap_or("")
            ));
        }
        let result = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, text));
        match result {
            Ok(()) => self.dirty = false,
            Err(e) => log::warn!("could not save channel descriptions to {}: {e}", path.display()),
        }
    }

    /// The description of channel `id` if one was read, even an old one:
    /// `Some(None)` when the channel has none.
    pub fn get(&self, id: &str) -> Option<Option<&str>> {
        self.entries.get(id).map(|entry| entry.text.as_deref())
    }

    /// Whether `id`'s description is known and recent enough to show
    /// without reading it again.
    pub fn is_fresh(&self, id: &str) -> bool {
        self.entries
            .get(id)
            .is_some_and(|entry| now().saturating_sub(entry.when) < MAX_AGE.as_secs())
    }

    /// Notes what channel `id`'s description is now.
    pub fn record(&mut self, id: &str, text: Option<String>) {
        // One line each in the file.
        let text = text
            .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|t| !t.is_empty());
        self.entries.insert(id.to_owned(), Entry { text, when: now() });
        self.dirty = true;
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn parse(text: &str) -> HashMap<String, Entry> {
    text.lines()
        .filter_map(|line| {
            let (id, rest) = line.split_once(' ')?;
            let (when, text) = rest.split_once(' ').unwrap_or((rest, ""));
            let when = when.parse().ok()?;
            let text = text.trim();
            Some((
                id.to_owned(),
                Entry {
                    text: (!text.is_empty()).then(|| text.to_owned()),
                    when,
                },
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_back_what_it_writes() {
        let mut descriptions = Descriptions::default();
        descriptions.record("UCa", Some("Two\nlines  and   spaces".to_owned()));
        descriptions.record("UCb", None);
        let text: String = descriptions
            .entries
            .iter()
            .map(|(id, e)| format!("{id} {} {}\n", e.when, e.text.as_deref().unwrap_or("")))
            .collect();
        let back = Descriptions {
            entries: parse(&text),
            dirty: false,
        };
        assert_eq!(back.get("UCa"), Some(Some("Two lines and spaces")));
        assert_eq!(back.get("UCb"), Some(None));
        assert_eq!(back.get("UCc"), None);
        assert!(back.is_fresh("UCa"));
    }

    #[test]
    fn skips_broken_lines() {
        let entries = parse("UCa 100 Hello there\nnonsense\nUCb notatime x\nUCc 5\n");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries["UCa"].text.as_deref(), Some("Hello there"));
        assert_eq!(entries["UCc"].text, None);
    }
}
