//! How far each video has been watched, kept between runs in
//! `progress.conf` next to the settings: one line per video,
//! `<id> <position s> <duration s> <unix time>`.
//!
//! It drives two things: playback picks up where it was left, and
//! thumbnails carry the red resume bar Hitchhiker drew under watched videos
//! (`.resume-playback-progress-bar`).

use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Videos remembered; the ones watched longest ago are forgotten first.
const LIMIT: usize = 5000;
/// Resuming a few seconds in is not worth it, and neither is resuming the
/// credits: within this much of either end a video starts from the top.
const MARGIN: f32 = 15.0;

#[derive(Debug, Clone, Copy)]
struct Entry {
    position: f32,
    duration: f32,
    when: u64,
}

#[derive(Debug, Default)]
pub struct Progress {
    entries: HashMap<String, Entry>,
    /// Changed since the last save.
    dirty: bool,
}

impl Progress {
    pub fn load() -> Self {
        let entries = crate::settings::data_file("progress.conf")
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| parse(&text))
            .unwrap_or_default();
        Self {
            entries,
            dirty: false,
        }
    }

    /// Best effort, and only when something changed.
    pub fn save(&mut self) {
        if !self.dirty {
            return;
        }
        let Some(path) = crate::settings::data_file("progress.conf") else {
            return;
        };
        let mut entries: Vec<_> = self.entries.iter().collect();
        entries.sort_by_key(|(_, entry)| std::cmp::Reverse(entry.when));
        entries.truncate(LIMIT);
        let mut text = String::new();
        for (id, entry) in entries {
            text.push_str(&format!(
                "{id} {:.1} {:.1} {}\n",
                entry.position, entry.duration, entry.when
            ));
        }
        // Written beside it, then moved over it: a crash or a full disk
        // mid-write used to leave the file cut short or empty, and every
        // video's place with it.
        let partial = path.with_extension("conf.partial");
        let result = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&partial, text))
            .and_then(|()| std::fs::rename(&partial, &path));
        match result {
            Ok(()) => self.dirty = false,
            Err(e) => log::warn!("could not save watch progress to {}: {e}", path.display()),
        }
    }

    /// Notes that `id` has played up to `position` of `duration`.
    pub fn record(&mut self, id: &str, position: Duration, duration: Duration) {
        let (position, duration) = (position.as_secs_f32(), duration.as_secs_f32());
        if !(duration > 0.0 && position.is_finite()) || position < 1.0 {
            return;
        }
        let when = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let entry = Entry {
            position: position.min(duration),
            duration,
            when,
        };
        let changed = self
            .entries
            .get(id)
            .is_none_or(|old| (old.position - entry.position).abs() >= 1.0);
        if changed {
            self.entries.insert(id.to_owned(), entry);
            self.dirty = true;
        }
    }

    /// Where `id` should start: where it was left, unless that was right at
    /// the start or the end.
    pub fn resume_point(&self, id: &str) -> Option<Duration> {
        let entry = self.entries.get(id)?;
        if entry.position > MARGIN && entry.position < entry.duration - MARGIN {
            // A damaged file can hold any number; this must not panic.
            Duration::try_from_secs_f32(entry.position).ok()
        } else {
            None
        }
    }

    /// How much of `id` has been watched, 0 to 1; `None` if never played.
    /// Played to within the margin of the end counts as all of it.
    pub fn fraction(&self, id: &str) -> Option<f32> {
        let entry = self.entries.get(id)?;
        Some(if entry.position >= entry.duration - MARGIN {
            1.0
        } else {
            (entry.position / entry.duration).clamp(0.0, 1.0)
        })
    }
}

fn parse(text: &str) -> HashMap<String, Entry> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let id = parts.next()?;
            let position: f32 = parts.next()?.parse().ok()?;
            let duration: f32 = parts.next()?.parse().ok()?;
            // "inf", "NaN" and the like parse too; they are no position.
            let plausible = |x: f32| x.is_finite() && x >= 0.0;
            if !plausible(position) || !plausible(duration) {
                return None;
            }
            let when = parts.next()?.parse().ok()?;
            Some((
                id.to_owned(),
                Entry {
                    position,
                    duration,
                    when,
                },
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(s: f32) -> Duration {
        Duration::from_secs_f32(s)
    }

    #[test]
    fn damaged_lines_are_skipped_without_panicking() {
        let entries = parse("a 1e30 2e30 0\nb NaN 600 0\nc 30 inf 0\nd -5 600 0\ne 30.0 600.0 7\n");
        assert_eq!(entries.len(), 2, "{entries:?}");
        let progress = Progress { entries, dirty: false };
        assert_eq!(progress.resume_point("a"), None);
        assert_eq!(progress.resume_point("e"), Some(secs(30.0)));
    }

    #[test]
    fn resumes_only_in_the_middle() {
        let mut progress = Progress::default();
        progress.record("a", secs(5.0), secs(600.0));
        progress.record("b", secs(300.0), secs(600.0));
        progress.record("c", secs(595.0), secs(600.0));
        assert_eq!(progress.resume_point("a"), None);
        assert_eq!(progress.resume_point("b"), Some(secs(300.0)));
        assert_eq!(progress.resume_point("c"), None);
        assert_eq!(progress.fraction("b"), Some(0.5));
        assert_eq!(progress.fraction("c"), Some(1.0));
        assert_eq!(progress.fraction("d"), None);
    }

    #[test]
    fn reads_what_it_writes() {
        let text = "abc 12.5 100.0 1700000000\nbroken line\n";
        let entries = parse(text);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries["abc"].position, 12.5);
    }
}
