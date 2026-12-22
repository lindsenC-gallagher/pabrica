//! The Logs page's own settings, in `settings.json` in its folder: saved filter sets, recent
//! files and reads, and the view switches. Reading never fails; writing is atomic.

use std::path::{Path, PathBuf};

use super::bookmarks::RecentFetch;
use crate::filter::RuleSet;
use crate::when::Zone;

/// Files and reads kept in the recent lists.
pub const MAX_RECENT: usize = 12;

/// A rule set saved under a name the user chose.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct FilterPreset {
    pub name: String,
    pub rules: RuleSet,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LogSettings {
    pub filter_presets: Vec<FilterPreset>,
    /// Newest first.
    pub recent_files: Vec<PathBuf>,
    /// Newest first.
    pub recent_reads: Vec<RecentFetch>,
    pub wrap: bool,
    pub expand_json: bool,
    pub show_gap: bool,
    /// Times are shown in this zone.
    pub zone: Zone,
    /// A time with no zone of its own in the file is read as this.
    pub file_zone: Zone,
    pub minimap: bool,
    /// The "when things happened" strip.
    pub timeline: bool,
    /// Opening a rotated log's live file joins its parts.
    pub join_rotated: bool,
    /// Tailing marks a tab when a new line matches this; empty is off.
    pub alert: String,
    pub alert_regex: bool,
}

impl Default for LogSettings {
    fn default() -> Self {
        Self {
            filter_presets: Vec::new(),
            recent_files: Vec::new(),
            recent_reads: Vec::new(),
            wrap: false,
            expand_json: false,
            show_gap: false,
            zone: Zone::Local,
            file_zone: Zone::Local,
            minimap: true,
            timeline: false,
            join_rotated: true,
            alert: String::new(),
            alert_regex: false,
        }
    }
}

impl LogSettings {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("settings.json")
    }

    pub fn load(dir: &Path) -> Self {
        std::fs::read_to_string(Self::path(dir))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let path = Self::path(dir);
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
    }

    /// Saves `rules` as `name`, replacing a set already called that.
    pub fn save_preset(&mut self, name: &str, rules: RuleSet) {
        let preset = FilterPreset {
            name: name.trim().to_string(),
            rules,
        };
        match self
            .filter_presets
            .iter_mut()
            .find(|p| p.name == preset.name)
        {
            Some(p) => *p = preset,
            None => self.filter_presets.push(preset),
        }
    }

    pub fn forget_preset(&mut self, name: &str) {
        self.filter_presets.retain(|p| p.name != name);
    }

    /// Puts `path` first in the recent files, once.
    pub fn opened(&mut self, path: &Path) {
        let key = super::bookmarks::path_key(path);
        self.recent_files
            .retain(|p| super::bookmarks::path_key(p) != key);
        self.recent_files.insert(0, path.to_path_buf());
        self.recent_files.truncate(MAX_RECENT);
    }

    /// Puts `read` first in the recent reads, once per group and profile.
    pub fn read(&mut self, read: RecentFetch) {
        self.recent_reads
            .retain(|r| r.identity() != read.identity());
        self.recent_reads.insert(0, read);
        self.recent_reads.truncate(MAX_RECENT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::{Op, Rule, RuleAction, Target};

    fn rules(value: &str) -> RuleSet {
        RuleSet {
            rules: vec![Rule::simple(
                RuleAction::Exclude,
                Target::Line,
                Op::Contains,
                value,
            )],
        }
    }

    #[test]
    fn a_preset_saved_twice_under_one_name_is_replaced() {
        let mut s = LogSettings::default();
        s.save_preset("noise", rules("a"));
        s.save_preset("noise ", rules("b"));
        assert_eq!(s.filter_presets.len(), 1);
        assert_eq!(s.filter_presets[0].rules, rules("b"));
        s.forget_preset("noise");
        assert!(s.filter_presets.is_empty());
    }

    #[test]
    fn recent_lists_put_the_newest_first_once_and_stay_short() {
        let mut s = LogSettings::default();
        for i in 0..20 {
            s.opened(Path::new(&format!("/logs/{i}.log")));
        }
        s.opened(Path::new("/logs/5.log"));
        assert_eq!(s.recent_files.len(), MAX_RECENT);
        assert_eq!(s.recent_files[0], Path::new("/logs/5.log"));
        assert_eq!(
            s.recent_files
                .iter()
                .filter(|p| p.ends_with("5.log"))
                .count(),
            1
        );
        let read = |g: &str| RecentFetch {
            group: g.into(),
            ..RecentFetch::default()
        };
        s.read(read("/a"));
        s.read(read("/b"));
        s.read(read("/a"));
        assert_eq!(s.recent_reads.len(), 2);
        assert_eq!(s.recent_reads[0].group, "/a");
    }

    #[test]
    fn settings_round_trip_and_a_missing_file_reads_as_default() {
        let dir =
            std::env::temp_dir().join(format!("pabrica-logs-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(LogSettings::load(&dir), LogSettings::default());
        let mut s = LogSettings {
            wrap: true,
            zone: Zone::Utc,
            ..LogSettings::default()
        };
        s.save_preset("errors", rules("x"));
        s.save(&dir).unwrap();
        assert_eq!(LogSettings::load(&dir), s);
        std::fs::remove_dir_all(&dir).ok();
    }
}
