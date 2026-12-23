//! Bookmarks: log files the user keeps to hand, and tagged lines inside them.
//!
//! These live in their own `bookmarks.json` rather than in `Settings`, because
//! line bookmarks can grow large and are written on a different rhythm.
//!
//! Reading never fails. A missing or damaged file gives empty bookmarks, so the
//! app always starts. Writing goes through a temporary file and a rename, so an
//! interrupted write cannot leave half a file behind.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Longest preview kept, counted in characters rather than bytes.
const PREVIEW_CHARS: usize = 120;

/// A log file the user wants quick access to.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FileBookmark {
    pub path: PathBuf,
    /// Shown in the menu. Defaults to the file name.
    pub name: String,
    /// Set when the tab came from CloudWatch. The file behind one of those is a
    /// scratch copy that is gone by the next launch, so the bookmark reopens the
    /// read from these details rather than from `path`.
    #[serde(default)]
    pub fetch: Option<RecentFetch>,
}

impl FileBookmark {
    fn key(&self) -> String {
        bookmark_key(&self.path, self.fetch.as_ref())
    }
}

/// A specific line, tagged so it can be found again.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LineBookmark {
    pub line: usize,
    /// Short label the user types, for example "deadlock starts here".
    pub tag: String,
    /// First part of the line text, kept so the list is readable without
    /// opening the file, and so a shifted bookmark can be recognised.
    pub preview: String,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Bookmarks {
    pub files: Vec<FileBookmark>,
    /// Line bookmarks per file, keyed by the file path as a string.
    pub lines: BTreeMap<String, Vec<LineBookmark>>,
}

/// Full path to `bookmarks.json` in `dir`.
pub fn bookmarks_path(dir: &Path) -> PathBuf {
    dir.join("bookmarks.json")
}

/// A CloudWatch read: where a tab's lines came from, so a bookmark can read it again.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct RecentFetch {
    pub group: String,
    pub profile: String,
    pub region: String,
    /// The pabrica environment the profile and region came from, when there was one.
    pub env: String,
    pub filter: String,
    /// The objects an S3 read took; `group` is then `bucket/prefix`. Empty for CloudWatch.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<String>,
}

impl RecentFetch {
    /// One string that says whether two reads mean the same log.
    pub fn identity(&self) -> String {
        if !self.keys.is_empty() {
            let keys = self.keys.join("\n");
            return format!("s3:{}:{}:{keys}", self.profile, self.group);
        }
        format!("cloudwatch:{}:{}:{}", self.profile, self.region, self.group)
    }

    /// What to call this in a menu: the group.
    pub fn label(&self) -> String {
        self.group.clone()
    }
}

/// The one key used for a file everywhere in this module. Paths are resolved
/// where the file still exists, and case is ignored on Windows, so the same
/// file opened two ways gets one set of bookmarks.
pub fn path_key(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy().into_owned();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// Cuts the line text down to one readable line: at most [`PREVIEW_CHARS`]
/// characters, never splitting a character, with control characters spaced out.
fn short_preview(text: &str) -> String {
    text.chars()
        .take(PREVIEW_CHARS)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// The one key that says whether two bookmarks mean the same log. A CloudWatch
/// read is keyed by the group it came from, so reading that group again is the
/// same bookmark even though it lands in a new scratch file every time.
fn bookmark_key(path: &Path, fetch: Option<&RecentFetch>) -> String {
    match fetch {
        Some(fetch) => fetch.identity(),
        None => path_key(path),
    }
}

/// The file name, or the whole path when there is not one.
fn default_name(path: &Path) -> String {
    match path.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => path.to_string_lossy().into_owned(),
    }
}

fn temp_sibling(path: &Path) -> PathBuf {
    let mut name = match path.file_name() {
        Some(name) => name.to_os_string(),
        None => OsString::from("bookmarks.json"),
    };
    name.push(".tmp");
    path.with_file_name(name)
}

impl Bookmarks {
    pub fn load_from(path: &Path) -> Self {
        let mut bookmarks: Self = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        // An earlier version wrote the scratch file a CloudWatch read landed in.
        // That file is long gone, and the read is found by its group, so drop it.
        for mark in &mut bookmarks.files {
            if mark.fetch.is_some() {
                mark.path = PathBuf::new();
            }
        }
        bookmarks
    }

    /// Atomic: writes a temp file then renames.
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let text = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp = temp_sibling(path);
        std::fs::write(&tmp, text)?;
        match std::fs::rename(&tmp, path) {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(e)
            }
        }
    }

    // --- files ---

    pub fn is_file_bookmarked(&self, path: &Path, fetch: Option<&RecentFetch>) -> bool {
        let key = bookmark_key(path, fetch);
        self.files.iter().any(|f| f.key() == key)
    }

    /// Adds, or does nothing when already present. An empty `name` falls back
    /// to the file name.
    ///
    /// A CloudWatch read keeps no path. The file behind one is a scratch copy
    /// with a different name every read, so storing it would bookmark something
    /// that is gone by the next launch and would not be recognised as already
    /// bookmarked the next time the same group is read.
    pub fn add_file(&mut self, path: &Path, name: &str, fetch: Option<RecentFetch>) {
        if self.is_file_bookmarked(path, fetch.as_ref()) {
            return;
        }
        let name = match (name.trim(), &fetch) {
            ("", Some(fetch)) => fetch.label(),
            ("", None) => default_name(path),
            (name, _) => name.to_string(),
        };
        let path = match fetch {
            Some(_) => PathBuf::new(),
            None => path.to_path_buf(),
        };
        self.files.push(FileBookmark { path, name, fetch });
    }

    /// What to call this file in a list. A bookmark's own name wins, because it
    /// is the only place a CloudWatch read's group survives the scratch file.
    pub fn name_for(&self, path: &Path) -> String {
        let key = path_key(path);
        match self.files.iter().find(|f| f.key() == key) {
            Some(f) => f.name.clone(),
            None => default_name(path),
        }
    }

    pub fn remove_file(&mut self, path: &Path, fetch: Option<&RecentFetch>) {
        let key = bookmark_key(path, fetch);
        self.files.retain(|f| f.key() != key);
    }

    pub fn toggle_file(&mut self, path: &Path, name: &str, fetch: Option<RecentFetch>) -> bool {
        if self.is_file_bookmarked(path, fetch.as_ref()) {
            self.remove_file(path, fetch.as_ref());
            false
        } else {
            self.add_file(path, name, fetch);
            true
        }
    }

    // --- lines ---

    /// Bookmarks for one file, ordered by line number.
    pub fn lines_for(&self, path: &Path) -> &[LineBookmark] {
        match self.lines.get(&path_key(path)) {
            Some(entries) => entries.as_slice(),
            None => &[],
        }
    }

    pub fn line_at(&self, path: &Path, line: usize) -> Option<&LineBookmark> {
        self.lines_for(path).iter().find(|b| b.line == line)
    }

    /// Adds or replaces the bookmark on that line. Keeps the list sorted by line.
    pub fn set_line(&mut self, path: &Path, line: usize, tag: &str, preview: &str) {
        let bookmark = LineBookmark {
            line,
            tag: tag.to_string(),
            preview: short_preview(preview),
        };
        let entries = self.lines.entry(path_key(path)).or_default();
        match entries.iter_mut().find(|b| b.line == line) {
            Some(existing) => *existing = bookmark,
            None => {
                entries.push(bookmark);
                entries.sort_by_key(|b| b.line);
            }
        }
    }

    pub fn remove_line(&mut self, path: &Path, line: usize) {
        let key = path_key(path);
        if let Some(entries) = self.lines.get_mut(&key) {
            entries.retain(|b| b.line != line);
            if entries.is_empty() {
                self.lines.remove(&key);
            }
        }
    }

    /// Adds when absent, removes when present. Returns true when it now exists.
    pub fn toggle_line(&mut self, path: &Path, line: usize, tag: &str, preview: &str) -> bool {
        if self.line_at(path, line).is_some() {
            self.remove_line(path, line);
            false
        } else {
            self.set_line(path, line, tag, preview);
            true
        }
    }

    /// Every line bookmark across every file whose tag or preview contains
    /// `needle`, case-insensitively. Empty `needle` returns all of them.
    /// Results are ordered by file path then line.
    pub fn search_tags(&self, needle: &str) -> Vec<(PathBuf, LineBookmark)> {
        let needle = needle.to_lowercase();
        let mut found = Vec::new();
        for (key, entries) in &self.lines {
            let mut hits: Vec<&LineBookmark> = entries
                .iter()
                .filter(|b| {
                    needle.is_empty()
                        || b.tag.to_lowercase().contains(&needle)
                        || b.preview.to_lowercase().contains(&needle)
                })
                .collect();
            hits.sort_by_key(|b| b.line);
            found.extend(hits.into_iter().map(|b| (PathBuf::from(key), b.clone())));
        }
        found
    }

    /// Total line bookmarks held.
    pub fn line_count(&self) -> usize {
        self.lines.values().map(Vec::len).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    /// Unique path under the system temp directory. Nothing is created here.
    fn temp_path(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "timburr-bookmarks-test-{tag}-{}-{n}-{nanos}",
            std::process::id()
        ))
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn sample() -> Bookmarks {
        let mut b = Bookmarks::default();
        b.add_file(Path::new("/logs/one.log"), "", None);
        b.add_file(Path::new("/logs/two.log"), "", None);
        b.set_line(
            Path::new("/logs/one.log"),
            7,
            "start here",
            "opening the pool",
        );
        b.set_line(Path::new("/logs/one.log"), 90, "", "no tag on this one");
        b.set_line(
            Path::new("/logs/two.log"),
            3,
            "deadlock",
            "thread 4 waiting",
        );
        b
    }

    #[test]
    fn default_is_empty() {
        let b = Bookmarks::default();
        assert!(b.files.is_empty());
        assert!(b.lines.is_empty());
        assert_eq!(b.line_count(), 0);
    }

    #[test]
    fn save_then_load_returns_the_same_bookmarks() {
        let dir = temp_path("roundtrip");
        let path = dir.join("bookmarks.json");
        let original = sample();

        original.save_to(&path).unwrap();
        assert_eq!(Bookmarks::load_from(&path), original);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_leaves_no_temporary_file_behind() {
        let dir = temp_path("atomic");
        let path = dir.join("bookmarks.json");

        sample().save_to(&path).unwrap();
        assert!(path.exists());
        assert!(!dir.join("bookmarks.json.tmp").exists());

        let entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries.len(), 1, "unexpected files: {entries:?}");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_file_loads_empty() {
        let path = temp_path("missing").join("bookmarks.json");
        assert!(!path.exists());
        assert_eq!(Bookmarks::load_from(&path), Bookmarks::default());
    }

    #[test]
    fn corrupt_file_loads_empty() {
        let dir = temp_path("corrupt");
        let path = dir.join("bookmarks.json");
        write(&path, "{ not json ][ at all");

        assert_eq!(Bookmarks::load_from(&path), Bookmarks::default());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_fields_fall_back_to_empty() {
        let dir = temp_path("partial");
        let path = dir.join("bookmarks.json");
        write(
            &path,
            r#"{"files": [{"path": "/logs/a.log", "name": "a"}]}"#,
        );

        let loaded = Bookmarks::load_from(&path);
        assert_eq!(loaded.files.len(), 1);
        assert!(loaded.lines.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn bookmarks_path_names_its_own_file() {
        let path = bookmarks_path(&std::env::temp_dir());
        assert_eq!(path.file_name().unwrap(), "bookmarks.json");
        assert!(path.is_absolute());
    }

    #[test]
    fn file_bookmarks_add_ignore_duplicates_and_remove() {
        let mut b = Bookmarks::default();
        let path = Path::new("/logs/app.log");

        assert!(!b.is_file_bookmarked(path, None));
        b.add_file(path, "", None);
        b.add_file(path, "", None);
        assert_eq!(b.files.len(), 1);
        assert_eq!(b.files[0].name, "app.log");
        assert!(b.is_file_bookmarked(path, None));

        b.remove_file(path, None);
        assert!(b.files.is_empty());
        assert!(!b.is_file_bookmarked(path, None));

        // Removing something that was never there is harmless.
        b.remove_file(path, None);
        assert!(b.files.is_empty());
    }

    fn read_of(group: &str) -> RecentFetch {
        RecentFetch {
            group: group.to_string(),
            profile: "integration".to_string(),
            region: "ap-southeast-2".to_string(),
            ..RecentFetch::default()
        }
    }

    #[test]
    fn a_cloudwatch_bookmark_keeps_the_group_and_not_the_scratch_file() {
        let mut b = Bookmarks::default();
        let path = Path::new("/tmp/timburr-cloudwatch-aws_lambda_foo-9-0.log");
        let fetch = read_of("/aws/lambda/foo");

        b.add_file(path, "/aws/lambda/foo (integration)", Some(fetch.clone()));

        assert_eq!(b.files[0].name, "/aws/lambda/foo (integration)");
        assert_eq!(b.files[0].fetch, Some(fetch));
        // The scratch file is gone by the next launch, so it is not worth
        // keeping and would only point the bookmark at nothing.
        assert_eq!(b.files[0].path, PathBuf::new());
    }

    #[test]
    fn reading_the_same_group_again_is_the_same_bookmark() {
        let mut b = Bookmarks::default();
        let first = Path::new("/tmp/timburr-cloudwatch-aws_lambda_foo-9-0.log");
        let second = Path::new("/tmp/timburr-cloudwatch-aws_lambda_foo-77-3.log");
        let fetch = read_of("/aws/lambda/foo");

        b.add_file(first, "", Some(fetch.clone()));

        // A second read of the group lands in a different file, and the tab it
        // opens has to show as already bookmarked rather than adding a copy.
        assert!(b.is_file_bookmarked(second, Some(&fetch)));
        b.add_file(second, "", Some(fetch.clone()));
        assert_eq!(b.files.len(), 1);
        assert_eq!(b.files[0].name, "/aws/lambda/foo");

        assert!(!b.toggle_file(second, "", Some(fetch)));
        assert!(b.files.is_empty());
    }

    #[test]
    fn an_old_bookmark_loses_the_scratch_path_it_was_saved_with() {
        let dir = temp_path("cloudwatch-migrate");
        let path = dir.join("bookmarks.json");
        write(
            &path,
            r#"{"files":[{"path":"/tmp/timburr-cloudwatch-foo-9-0.log",
                "name":"/aws/lambda/foo (integration)",
                "fetch":{"group":"/aws/lambda/foo","profile":"integration"}}],"lines":{}}"#,
        );

        let loaded = Bookmarks::load_from(&path);

        assert_eq!(loaded.files[0].path, PathBuf::new());
        assert_eq!(loaded.files[0].name, "/aws/lambda/foo (integration)");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn two_groups_are_two_bookmarks() {
        let mut b = Bookmarks::default();
        let path = Path::new("/tmp/timburr-cloudwatch-x-1-0.log");
        b.add_file(path, "", Some(read_of("/aws/lambda/foo")));
        b.add_file(path, "", Some(read_of("/aws/lambda/bar")));
        assert_eq!(b.files.len(), 2);
    }

    #[test]
    fn an_unbookmarked_file_is_named_by_its_file_name() {
        let b = Bookmarks::default();
        assert_eq!(b.name_for(Path::new("/logs/app.log")), "app.log");
    }

    #[test]
    fn toggle_file_goes_both_ways() {
        let mut b = Bookmarks::default();
        let path = Path::new("/logs/app.log");

        assert!(b.toggle_file(path, "", None));
        assert!(b.is_file_bookmarked(path, None));
        assert!(!b.toggle_file(path, "", None));
        assert!(!b.is_file_bookmarked(path, None));
    }

    #[test]
    fn set_line_replaces_rather_than_duplicating() {
        let mut b = Bookmarks::default();
        let path = Path::new("/logs/app.log");

        b.set_line(path, 12, "first", "one");
        b.set_line(path, 12, "second", "two");

        assert_eq!(b.lines_for(path).len(), 1);
        let found = b.line_at(path, 12).unwrap();
        assert_eq!(found.tag, "second");
        assert_eq!(found.preview, "two");
        assert_eq!(b.line_count(), 1);
    }

    #[test]
    fn lines_stay_sorted_when_inserted_out_of_order() {
        let mut b = Bookmarks::default();
        let path = Path::new("/logs/app.log");

        for line in [40, 5, 900, 1] {
            b.set_line(path, line, "t", "p");
        }

        let numbers: Vec<usize> = b.lines_for(path).iter().map(|x| x.line).collect();
        assert_eq!(numbers, vec![1, 5, 40, 900]);
    }

    #[test]
    fn an_empty_tag_is_allowed() {
        let mut b = Bookmarks::default();
        let path = Path::new("/logs/app.log");

        b.set_line(path, 3, "", "untagged line");
        assert_eq!(b.line_at(path, 3).unwrap().tag, "");
        assert_eq!(b.line_count(), 1);
    }

    #[test]
    fn removing_the_last_line_drops_the_map_entry() {
        let mut b = Bookmarks::default();
        let path = Path::new("/logs/app.log");

        b.set_line(path, 1, "a", "one");
        b.set_line(path, 2, "b", "two");
        b.remove_line(path, 1);
        assert_eq!(b.lines.len(), 1);

        b.remove_line(path, 2);
        assert!(
            b.lines.is_empty(),
            "empty vector left behind: {:?}",
            b.lines
        );
        assert!(b.lines_for(path).is_empty());
        assert_eq!(b.line_count(), 0);

        // Removing from a file with no bookmarks is harmless.
        b.remove_line(path, 2);
        assert!(b.lines.is_empty());
    }

    #[test]
    fn toggle_line_goes_both_ways() {
        let mut b = Bookmarks::default();
        let path = Path::new("/logs/app.log");

        assert!(b.toggle_line(path, 8, "tag", "preview"));
        assert!(b.line_at(path, 8).is_some());

        assert!(!b.toggle_line(path, 8, "tag", "preview"));
        assert!(b.line_at(path, 8).is_none());
        assert!(b.lines.is_empty());
    }

    #[test]
    fn preview_is_cut_at_a_character_boundary() {
        let mut b = Bookmarks::default();
        let path = Path::new("/logs/app.log");

        // Character 120 is multi-byte, so a byte-wise cut would split it.
        let text = format!(
            "{}{}",
            "a".repeat(119),
            "\u{65e5}\u{672c}\u{8a9e}".repeat(10)
        );
        b.set_line(path, 1, "t", &text);

        let preview = &b.line_at(path, 1).unwrap().preview;
        assert_eq!(preview.chars().count(), PREVIEW_CHARS);
        assert!(preview.ends_with('\u{65e5}'));
        assert!(preview.len() > PREVIEW_CHARS, "expected multi-byte content");
    }

    #[test]
    fn short_previews_are_kept_whole() {
        let mut b = Bookmarks::default();
        let path = Path::new("/logs/app.log");

        b.set_line(path, 1, "t", "short enough");
        assert_eq!(b.line_at(path, 1).unwrap().preview, "short enough");
    }

    #[test]
    fn control_characters_become_spaces() {
        let mut b = Bookmarks::default();
        let path = Path::new("/logs/app.log");

        b.set_line(path, 1, "t", "a\tb\r\nc\u{7}d");
        assert_eq!(b.line_at(path, 1).unwrap().preview, "a b  c d");
    }

    #[test]
    fn search_tags_matches_tag_and_preview_case_insensitively() {
        let b = sample();

        let by_tag = b.search_tags("DEADLOCK");
        assert_eq!(by_tag.len(), 1);
        assert_eq!(by_tag[0].1.line, 3);

        let by_preview = b.search_tags("POOL");
        assert_eq!(by_preview.len(), 1);
        assert_eq!(by_preview[0].1.line, 7);

        assert!(b.search_tags("nothing matches this").is_empty());
    }

    #[test]
    fn search_tags_with_an_empty_needle_returns_everything_in_order() {
        let mut b = Bookmarks::default();
        let second = Path::new("/logs/zz.log");
        let first = Path::new("/logs/aa.log");

        b.set_line(second, 5, "z5", "p");
        b.set_line(first, 20, "a20", "p");
        b.set_line(first, 2, "a2", "p");

        let all = b.search_tags("");
        assert_eq!(all.len(), 3);
        assert_eq!(all.len(), b.line_count());

        let tags: Vec<&str> = all.iter().map(|(_, x)| x.tag.as_str()).collect();
        assert_eq!(tags, vec!["a2", "a20", "z5"]);
        assert_eq!(all[0].0, PathBuf::from(path_key(first)));
        assert_eq!(all[2].0, PathBuf::from(path_key(second)));
    }

    #[test]
    fn line_count_adds_up_across_files() {
        let b = sample();
        assert_eq!(b.line_count(), 3);
        assert_eq!(Bookmarks::default().line_count(), 0);
    }

    #[test]
    fn two_spellings_of_an_existing_file_share_one_key() {
        let dir = temp_path("normalise");
        let file = dir.join("app.log");
        write(&file, "hello");
        let other = dir.join(".").join("app.log");

        let mut b = Bookmarks::default();
        b.set_line(&file, 4, "one", "first");
        b.set_line(&other, 9, "two", "second");

        assert_eq!(b.lines.len(), 1, "expected one key: {:?}", b.lines);
        assert_eq!(b.lines_for(&other).len(), 2);
        assert_eq!(b.line_at(&other, 4).unwrap().tag, "one");

        b.add_file(&file, "", None);
        assert!(b.is_file_bookmarked(&other, None));
        assert!(!b.toggle_file(&other, "", None));
        assert!(b.files.is_empty());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(windows)]
    #[test]
    fn case_is_ignored_for_a_file_that_is_gone() {
        let mut b = Bookmarks::default();
        b.set_line(Path::new(r"C:\Logs\Gone.log"), 1, "t", "p");
        b.set_line(Path::new(r"c:\logs\gone.LOG"), 2, "t", "p");

        assert_eq!(b.lines.len(), 1);
        assert_eq!(b.line_count(), 2);
    }
}
