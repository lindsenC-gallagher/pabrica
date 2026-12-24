//! The live config: load or create, validate, patch, save atomically, hot reload. Owned by stream S2.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock, Weak};

use async_trait::async_trait;
use pabrica_core::ConfigProblem;
use serde_json::{Map, Value};

use crate::config::{Config, ConfigApi, ConfigChange, ConfigError};
use crate::watch::{DirWatcher, temp_writer, write_atomic};

/// The commented file written on first run. It parses to `Config::default()`.
pub const DEFAULT_CONFIG_YAML: &str = include_str!("../assets/default-config.yaml");

/// Top-level keys in the order the file lists them.
const SECTIONS: [&str; 18] = [
    "app",
    "orchestrator",
    "agents",
    "repos",
    "integrations",
    "keymap",
    "notifications",
    "data",
    "network",
    "appearance",
    "ui",
    "devops",
    "pagerduty",
    "verification",
    "features",
    "timesheet",
    "extension",
    "voice",
];

/// `config.yaml` on disk, kept in memory as the last good config. Cheap to clone.
#[derive(Clone)]
pub struct ConfigStore {
    inner: Arc<Inner>,
}

struct Inner {
    path: PathBuf,
    state: RwLock<State>,
    subscribers: Mutex<Vec<flume::Sender<ConfigChange>>>,
    /// Serialises reloads and patches so a write never races a read of the file.
    write: Mutex<()>,
    watcher: Mutex<Option<DirWatcher>>,
    /// Where a copy of the file goes before each rewrite; none until `keep_copies_in`.
    copies: Mutex<Option<PathBuf>>,
}

/// How many before-rewrite copies of the config to keep.
const COPIES: usize = 10;

struct State {
    config: Arc<Config>,
    /// The file as JSON, unknown keys included, so a patch keeps them.
    raw: Value,
    /// The file text last loaded or written; an event with the same text is our own write.
    text: Option<String>,
    problems: Vec<ConfigProblem>,
    /// The file on disk does not load; `config` is the last good one.
    broken: bool,
}

struct Parsed {
    config: Config,
    raw: Value,
    warnings: Vec<ConfigProblem>,
}

/// The file's text. Tries for 100 ms: an editor that is saving it can take it away for a moment.
fn read_settled(path: &Path) -> std::io::Result<String> {
    for _ in 0..5 {
        if let Ok(text) = std::fs::read_to_string(path) {
            return Ok(text);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    std::fs::read_to_string(path)
}

/// Makes a file that is not there yet, whole or not at all.
fn new_file(
    path: &Path,
    fill: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let mut f = std::fs::File::create_new(path)?;
    fill(&mut f).inspect_err(|_| {
        let _ = std::fs::remove_file(path);
    })
}

/// Writes the defaults as a new file, or reads the one that is there after all.
fn or_defaults(path: &Path) -> std::io::Result<String> {
    use std::io::Write as _;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match new_file(path, |f| f.write_all(DEFAULT_CONFIG_YAML.as_bytes())) {
        Ok(()) => Ok(DEFAULT_CONFIG_YAML.to_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => read_settled(path),
        Err(e) => Err(e),
    }
}

/// The newest temp file that a failed write of `path` left beside it.
fn kept_text(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    let files = std::fs::read_dir(path.parent()?).ok()?.flatten();
    files
        .filter(|e| {
            let of = e.file_name();
            of.to_str()
                .and_then(temp_writer)
                .is_some_and(|t| t.0 == name)
        })
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
        .map(|e| e.path())
}

fn missing(path: &Path, kept: &Path) -> ConfigProblem {
    ConfigProblem {
        key: None,
        line: None,
        message: format!(
            "{} is missing. A save that failed left its text in {}. Rename that file to use it, \
             or delete it and restart pabrica to start with the defaults.",
            path.display(),
            kept.display()
        ),
    }
}

impl ConfigStore {
    /// Loads `path`, writing the commented default file first if it does not exist.
    /// A file that does not load leaves the defaults active and reports problems; it is not overwritten.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, ConfigError> {
        let path = path.into();
        let read = read_settled(&path);
        let kept = if path.exists() {
            None
        } else {
            kept_text(&path)
        };
        let text = match read {
            Ok(t) => t,
            Err(_) if kept.is_some() => String::new(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => or_defaults(&path)?,
            Err(e) => return Err(e.into()),
        };
        // Not the defaults without a word: my settings are still there.
        let parsed = kept.map_or_else(|| parse(&text), |k| Err(vec![missing(&path, &k)]));
        let state = match parsed {
            Ok(p) => State {
                config: Arc::new(p.config),
                raw: p.raw,
                text: Some(text),
                problems: p.warnings,
                broken: false,
            },
            Err(problems) => {
                tracing::warn!("{} does not load: {}", path.display(), list(&problems));
                let config = Config::default();
                State {
                    raw: to_json(&config),
                    config: Arc::new(config),
                    text: Some(text),
                    problems,
                    broken: true,
                }
            }
        };
        Ok(Self {
            inner: Arc::new(Inner {
                path,
                state: RwLock::new(state),
                subscribers: Mutex::new(Vec::new()),
                write: Mutex::new(()),
                watcher: Mutex::new(None),
                copies: Mutex::new(None),
            }),
        })
    }

    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// From now on, copy the file into `dir` before each rewrite, keeping the newest 10.
    pub fn keep_copies_in(&self, dir: impl Into<PathBuf>) {
        *lock(&self.inner.copies) = Some(dir.into());
    }

    /// Copies the file as it is now into the copies folder, then drops the oldest beyond `COPIES`.
    fn copy_before_rewrite(&self) -> std::io::Result<()> {
        let Some(dir) = lock(&self.inner.copies).clone() else {
            return Ok(());
        };
        if !self.inner.path.exists() {
            return Ok(());
        }
        std::fs::create_dir_all(&dir)?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::fs::copy(
            &self.inner.path,
            dir.join(format!("config-{stamp:020}.yaml")),
        )?;
        let mut copies: Vec<_> = std::fs::read_dir(&dir)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("config-"))
            })
            .collect();
        copies.sort();
        for old in copies.iter().rev().skip(COPIES) {
            std::fs::remove_file(old)?;
        }
        Ok(())
    }

    /// Whether the file on disk currently fails to load.
    pub fn is_broken(&self) -> bool {
        read(&self.inner.state).broken
    }

    /// Starts reloading on file edits. Idempotent; stops when the last clone is dropped.
    pub fn watch_file(&self) -> Result<(), ConfigError> {
        let mut slot = lock(&self.inner.watcher);
        if slot.is_some() {
            return Ok(());
        }
        let dir = self.inner.path.parent().unwrap_or(Path::new("."));
        let name = self.inner.path.file_name().map(|n| n.to_owned());
        let weak: Weak<Inner> = Arc::downgrade(&self.inner);
        let watcher = DirWatcher::new(
            dir,
            move |p| p.file_name() == name.as_deref(),
            move |_| {
                if let Some(inner) = weak.upgrade() {
                    ConfigStore { inner }.reload();
                }
            },
        )
        .map_err(|e| ConfigError::Other(format!("cannot watch {}: {e}", dir.display())))?;
        *slot = Some(watcher);
        Ok(())
    }

    /// Re-reads the file. Returns true if subscribers were told about a change.
    pub fn reload(&self) -> bool {
        let _guard = lock(&self.inner.write);
        let Ok(text) = std::fs::read_to_string(&self.inner.path) else {
            // Deleted or mid-rename: keep what we have; the next event re-reads.
            return false;
        };
        let change = {
            let mut st = write(&self.inner.state);
            if st.text.as_deref() == Some(text.as_str()) {
                return false;
            }
            st.text = Some(text.clone());
            match parse(&text) {
                Ok(p) => {
                    st.config = Arc::new(p.config);
                    st.raw = p.raw;
                    st.problems = p.warnings;
                    st.broken = false;
                }
                Err(problems) => {
                    tracing::warn!("config edit rejected: {}", list(&problems));
                    st.problems = problems;
                    st.broken = true;
                }
            }
            ConfigChange {
                config: st.config.clone(),
                problems: st.problems.clone(),
            }
        };
        self.notify(change);
        true
    }

    /// Applies `patch` to the raw file, validates and writes. `strict` rejects new unknown keys.
    fn apply(&self, patch: &Value, strict: bool) -> Result<Arc<Config>, ConfigError> {
        let _guard = lock(&self.inner.write);
        let (mut raw, before) = {
            let st = read(&self.inner.state);
            if st.broken {
                // Rewriting now would throw away the hand edit that broke the file.
                return Err(ConfigError::Invalid(st.problems.clone()));
            }
            (st.raw.clone(), st.problems.clone())
        };
        merge_patch(&mut raw, patch);
        crate::devops::migrate_raw(&mut raw);
        let config: Config = serde_json::from_value(raw.clone()).map_err(|e| {
            ConfigError::Invalid(vec![ConfigProblem {
                key: None,
                line: None,
                message: e.to_string(),
            }])
        })?;
        let errors = config.validate();
        if !errors.is_empty() {
            return Err(ConfigError::Invalid(errors));
        }
        let warnings = unknown_key_problems(&raw, &to_json(&config));
        if strict {
            let new: Vec<_> = warnings
                .iter()
                .filter(|w| !before.iter().any(|b| b.key == w.key))
                .filter_map(|w| w.key.clone())
                .collect();
            if let Some(k) = new.into_iter().next() {
                return Err(ConfigError::BadPath(k));
            }
        }
        let text = render(&config, &raw);
        if let Err(e) = self.copy_before_rewrite() {
            tracing::warn!("no copy of the config before rewriting it: {e}");
        }
        write_atomic(&self.inner.path, &text)?;
        let config = Arc::new(config);
        let change = {
            let mut st = write(&self.inner.state);
            st.config = config.clone();
            st.raw = raw;
            st.text = Some(text);
            st.problems = warnings.into_iter().chain(config.warnings()).collect();
            ConfigChange {
                config: config.clone(),
                problems: st.problems.clone(),
            }
        };
        self.notify(change);
        Ok(config)
    }

    /// Replaces the whole file with `text`, if it still reads `expected` (`None`: no file).
    /// Always tells subscribers, so the engine also picks up secrets stored just before.
    pub fn replace_text(&self, expected: Option<&str>, text: &str) -> Result<(), ConfigError> {
        let _guard = lock(&self.inner.write);
        let now = match std::fs::read_to_string(&self.inner.path) {
            Ok(t) => Some(t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        if now.as_deref() != expected {
            return Err(ConfigError::Other(
                "config.yaml changed in the meantime".into(),
            ));
        }
        let parsed = parse(text).map_err(ConfigError::Invalid)?;
        if now.as_deref() != Some(text) {
            if let Err(e) = self.copy_before_rewrite() {
                tracing::warn!("no copy of the config before rewriting it: {e}");
            }
            write_atomic(&self.inner.path, text)?;
        }
        let change = {
            let mut st = write(&self.inner.state);
            st.config = Arc::new(parsed.config);
            st.raw = parsed.raw;
            st.text = Some(text.to_owned());
            st.problems = parsed.warnings;
            st.broken = false;
            ConfigChange {
                config: st.config.clone(),
                problems: st.problems.clone(),
            }
        };
        self.notify(change);
        Ok(())
    }

    fn notify(&self, change: ConfigChange) {
        lock(&self.inner.subscribers).retain(|tx| tx.send(change.clone()).is_ok());
    }
}

#[async_trait]
impl ConfigApi for ConfigStore {
    fn current(&self) -> Arc<Config> {
        read(&self.inner.state).config.clone()
    }

    async fn patch(&self, patch: Value) -> Result<Arc<Config>, ConfigError> {
        self.apply(&patch, false)
    }

    fn watch(&self) -> flume::Receiver<ConfigChange> {
        let (tx, rx) = flume::unbounded();
        lock(&self.inner.subscribers).push(tx);
        rx
    }

    fn problems(&self) -> Vec<ConfigProblem> {
        read(&self.inner.state).problems.clone()
    }

    fn get(&self, path: &str) -> Option<Value> {
        let st = read(&self.inner.state);
        let typed = to_json(&st.config);
        lookup(&typed, path)
            .or_else(|| lookup(&st.raw, path))
            .cloned()
    }

    /// Unlike a raw patch, a path that is not a config key is refused.
    async fn set(&self, path: &str, value: Value) -> Result<Arc<Config>, ConfigError> {
        let current = to_json(&self.current());
        let patch = patch_for_path(&current, path, value)?;
        self.apply(&patch, true)
    }
}

fn read<T>(l: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(|e| e.into_inner())
}

fn write<T>(l: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(|e| e.into_inner())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn to_json(c: &Config) -> Value {
    // Config is plain data with string keys; serialising it cannot fail.
    serde_json::to_value(c).unwrap_or(Value::Null)
}

/// One line for a banner or log: `line 4: orchestrator.max_parallel_agents: must be at least 1`.
pub fn describe(p: &ConfigProblem) -> String {
    let mut s = String::new();
    if let Some(l) = p.line {
        s.push_str(&format!("line {l}: "));
    }
    if let Some(k) = &p.key {
        s.push_str(&format!("{k}: "));
    }
    s.push_str(&p.message);
    s
}

fn list(problems: &[ConfigProblem]) -> String {
    problems.iter().map(describe).collect::<Vec<_>>().join("; ")
}

/// Reads and checks config text without using it: the config, and its keys as written.
pub fn read_config(text: &str) -> Result<(Config, Value), Vec<ConfigProblem>> {
    parse(text).map(|p| (p.config, p.raw))
}

/// Parses and validates file text. Errors leave the caller's config as it was.
fn parse(text: &str) -> Result<Parsed, Vec<ConfigProblem>> {
    let text = if text.trim().is_empty() { "{}" } else { text };
    let syntax = |e: serde_saphyr::Error| ConfigProblem {
        key: None,
        line: e.location().map(|l| l.line() as u32),
        message: first_line(&e.without_snippet().to_string()),
    };
    let config: Config = serde_saphyr::from_str(text).map_err(|e| {
        let mut p = syntax(e);
        p.key = failing_key(text);
        vec![p]
    })?;
    let mut raw: Value = serde_saphyr::from_str(text).map_err(|e| vec![syntax(e)])?;
    let moved = crate::devops::migrate_raw(&mut raw).then(|| ConfigProblem {
        key: Some("devops".into()),
        line: None,
        message: "kube_contexts and cloudwatch.sources are read as environments now; the next save writes them that way".into(),
    });
    if !raw.is_object() {
        return Err(vec![ConfigProblem {
            key: None,
            line: Some(1),
            message: "the file must be a mapping of sections such as `app:`".into(),
        }]);
    }
    drop_removed_keys(&mut raw);
    let errors: Vec<_> = config
        .validate()
        .into_iter()
        .map(|mut p| {
            p.line = p.key.as_deref().and_then(|k| find_line(text, k));
            p
        })
        .collect();
    if !errors.is_empty() {
        return Err(errors);
    }
    let warnings = unknown_key_problems(&raw, &to_json(&config))
        .into_iter()
        .chain(config.warnings())
        .chain(moved)
        .map(|mut p| {
            p.line = p.key.as_deref().and_then(|k| find_line(text, k));
            p
        })
        .collect();
    Ok(Parsed {
        config,
        raw,
        warnings,
    })
}

/// The dotted key a typed parse fails at, e.g. `devops.refresh_secs`, for the problem banner.
fn failing_key(text: &str) -> Option<String> {
    use serde_path_to_error::Segment;
    let mut key = None;
    let _ = serde_saphyr::with_deserializer_from_str(text, |de| {
        serde_path_to_error::deserialize::<_, Config>(de).map_err(|e| {
            let parts: Vec<String> = e
                .path()
                .iter()
                .map(|s| match s {
                    Segment::Seq { index } => index.to_string(),
                    Segment::Map { key } => key.clone(),
                    Segment::Enum { variant } => variant.clone(),
                    Segment::Unknown => "?".into(),
                })
                .collect();
            key = (!parts.is_empty()).then(|| parts.join("."));
            e.into_inner()
        })
    });
    key
}

/// Keys pabrica once read and dropped on purpose: no warning, and the next save leaves them out.
const REMOVED_KEYS: [(&str, &str); 2] = [("pagerduty", "auto_investigate"), ("pagerduty", "rules")];

fn drop_removed_keys(raw: &mut Value) {
    for (section, key) in REMOVED_KEYS {
        if let Some(s) = raw.get_mut(section).and_then(Value::as_object_mut) {
            s.remove(key);
        }
    }
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or_default().trim().to_owned()
}

fn unknown_key_problems(raw: &Value, typed: &Value) -> Vec<ConfigProblem> {
    let mut keys = Vec::new();
    unknown_keys(raw, typed, "", &mut keys);
    keys.into_iter()
        .filter(|k| !is_known(raw, k))
        .map(|k| ConfigProblem {
            message: "unknown key; kept in the file but not used".into(),
            key: Some(k),
            line: None,
        })
        .collect()
}

/// A known key with its default value is left out of the typed form too. A value that fits no
/// setting tells them apart: only an unknown key takes it.
fn is_known(raw: &Value, key: &str) -> bool {
    let mut odd = raw.clone();
    let Some(v) = odd.pointer_mut(&format!("/{}", key.replace('.', "/"))) else {
        return false;
    };
    *v = serde_json::json!([[[[]]]]);
    serde_json::from_value::<Config>(odd).is_err()
}

fn unknown_keys(raw: &Value, typed: &Value, prefix: &str, out: &mut Vec<String>) {
    let join = |k: &str| {
        if prefix.is_empty() {
            k.to_owned()
        } else {
            format!("{prefix}.{k}")
        }
    };
    match (raw, typed) {
        (Value::Object(r), Value::Object(t)) => {
            for (k, rv) in r {
                match t.get(k) {
                    Some(tv) => unknown_keys(rv, tv, &join(k), out),
                    // Empty values (`[]`, `{}`) are skipped when the typed config is written, not unknown.
                    None if !is_empty(rv) => out.push(join(k)),
                    None => {}
                }
            }
        }
        (Value::Array(r), Value::Array(t)) => {
            for (i, (rv, tv)) in r.iter().zip(t).enumerate() {
                unknown_keys(rv, tv, &join(&i.to_string()), out);
            }
        }
        _ => {}
    }
}

/// RFC 7396 JSON merge patch.
pub fn merge_patch(target: &mut Value, patch: &Value) {
    let Value::Object(p) = patch else {
        *target = patch.clone();
        return;
    };
    if !target.is_object() {
        *target = Value::Object(Map::new());
    }
    if let Value::Object(t) = target {
        for (k, v) in p {
            if v.is_null() {
                t.remove(k);
            } else {
                merge_patch(t.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
    }
}

fn segments(path: &str) -> Result<Vec<&str>, ConfigError> {
    let segs: Vec<&str> = path.split('.').collect();
    if path.is_empty() || segs.iter().any(|s| s.is_empty()) {
        return Err(ConfigError::BadPath(path.to_owned()));
    }
    Ok(segs)
}

/// The value at a dotted path; numeric segments index lists. Keys containing dots need a patch.
pub fn lookup<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    if path.is_empty() {
        return Some(v);
    }
    path.split('.').try_fold(v, |cur, seg| match cur {
        Value::Object(m) => m.get(seg),
        Value::Array(a) => a.get(seg.parse::<usize>().ok()?),
        _ => None,
    })
}

/// A merge patch that sets `path` to `value` in `current`. Lists are replaced whole,
/// because a merge patch cannot address one element.
pub fn patch_for_path(current: &Value, path: &str, value: Value) -> Result<Value, ConfigError> {
    let segs = segments(path)?;
    let bad = || ConfigError::BadPath(path.to_owned());

    fn replace(cur: Option<&Value>, segs: &[&str], value: Value) -> Option<Value> {
        let Some((seg, rest)) = segs.split_first() else {
            return Some(value);
        };
        match cur {
            Some(Value::Array(a)) => {
                let i: usize = seg.parse().ok()?;
                let mut a = a.clone();
                if i < a.len() {
                    a[i] = replace(a.get(i), rest, value)?;
                } else if i == a.len() {
                    a.push(replace(None, rest, value)?);
                } else {
                    return None;
                }
                Some(Value::Array(a))
            }
            Some(Value::Object(m)) => {
                let mut m = m.clone();
                let child = replace(m.get(*seg), rest, value)?;
                m.insert((*seg).to_owned(), child);
                Some(Value::Object(m))
            }
            None | Some(Value::Null) => {
                let child = replace(None, rest, value)?;
                Some(Value::Object(Map::from_iter([((*seg).to_owned(), child)])))
            }
            Some(_) => None,
        }
    }

    fn build(cur: Option<&Value>, segs: &[&str], value: Value) -> Option<Value> {
        let Some((seg, rest)) = segs.split_first() else {
            return Some(value);
        };
        match cur {
            Some(Value::Array(_)) => replace(cur, segs, value),
            Some(Value::Object(m)) => {
                let child = build(m.get(*seg), rest, value)?;
                Some(Value::Object(Map::from_iter([((*seg).to_owned(), child)])))
            }
            None | Some(Value::Null) => {
                let child = build(None, rest, value)?;
                Some(Value::Object(Map::from_iter([((*seg).to_owned(), child)])))
            }
            Some(_) => None,
        }
    }

    build(Some(current), &segs, value).ok_or_else(bad)
}

/// The 1-based line of a dotted key in block-style YAML, or of its nearest found parent.
fn find_line(text: &str, key: &str) -> Option<u32> {
    let lines: Vec<&str> = text.lines().collect();
    let indent = |l: &str| l.len() - l.trim_start().len();
    let skip = |l: &str| {
        let t = l.trim_start();
        t.is_empty() || t.starts_with('#')
    };
    let mut found: Option<usize> = None;
    let mut start = 0;
    let mut parent: isize = -1;
    for seg in key.split('.') {
        let mut hit = None;
        if let Ok(n) = seg.parse::<usize>() {
            let mut count = 0;
            let mut item_indent = None;
            for (i, l) in lines.iter().enumerate().skip(start) {
                if skip(l) {
                    continue;
                }
                let ind = indent(l) as isize;
                if ind <= parent && !l.trim_start().starts_with('-') {
                    break;
                }
                if l.trim_start().starts_with('-') && *item_indent.get_or_insert(ind) == ind {
                    if count == n {
                        hit = Some((i, ind));
                        break;
                    }
                    count += 1;
                }
            }
            let (i, ind) = hit?;
            found = Some(i);
            start = i;
            parent = ind;
        } else {
            let mut child = None;
            for (i, l) in lines.iter().enumerate().skip(start) {
                if skip(l) {
                    continue;
                }
                let t = l.trim_start();
                let (content, eff) = match t.strip_prefix("- ") {
                    Some(rest) => (rest, indent(l) as isize + 2),
                    None => (t, indent(l) as isize),
                };
                if eff <= parent {
                    break;
                }
                if *child.get_or_insert(eff) == eff && content.starts_with(&format!("{seg}:")) {
                    hit = Some((i, eff));
                    break;
                }
            }
            let Some((i, eff)) = hit else {
                return found.map(|i| i as u32 + 1);
            };
            found = Some(i);
            start = i + 1;
            parent = eff;
        }
    }
    found.map(|i| i as u32 + 1)
}

/// The template's header and the comment block above each top-level key.
fn template_comments() -> (String, BTreeMap<String, String>) {
    let mut header = String::new();
    let mut sections = BTreeMap::new();
    let mut block = String::new();
    let mut in_header = true;
    for l in DEFAULT_CONFIG_YAML.lines() {
        if l.starts_with('#') {
            block.push_str(l);
            block.push('\n');
        } else if l.trim().is_empty() {
            if in_header {
                header = std::mem::take(&mut block);
                in_header = false;
            }
            block.clear();
        } else if let Some((key, _)) = l.split_once(':').filter(|_| !l.starts_with(' ')) {
            sections.insert(key.to_owned(), std::mem::take(&mut block));
        }
    }
    (header, sections)
}

fn to_yaml<T: serde::Serialize>(v: &T) -> String {
    serde_saphyr::to_string(v).unwrap_or_default()
}

/// The file text for `config`, keeping unknown keys from `raw` and the template's comments.
fn render(config: &Config, raw: &Value) -> String {
    let (header, comments) = template_comments();
    let typed = to_json(config);
    let mut out = header;
    let mut section = |key: &str, yaml: String| {
        out.push('\n');
        if let Some(c) = comments.get(key) {
            out.push_str(c);
        }
        let yaml = yaml.trim_end();
        // A one-entry map serialises to one line, but still needs its own block.
        let nested = match serde_saphyr::from_str::<Value>(yaml) {
            Ok(Value::Object(m)) => !m.is_empty(),
            Ok(Value::Array(a)) => !a.is_empty(),
            _ => false,
        };
        if nested || yaml.contains('\n') {
            out.push_str(&format!("{key}:\n"));
            for l in yaml.lines() {
                out.push_str(&format!("  {l}\n"));
            }
        } else {
            out.push_str(&format!("{key}: {yaml}\n"));
        }
    };
    for key in SECTIONS {
        let r = raw.get(key);
        let mut unknown = Vec::new();
        if let (Some(r), Some(t)) = (r, typed.get(key)) {
            unknown_keys(r, t, "", &mut unknown);
        }
        let yaml = match (unknown.is_empty(), r) {
            (false, Some(r)) => to_yaml(r),
            _ => match key {
                "app" => to_yaml(&config.app),
                "orchestrator" => to_yaml(&config.orchestrator),
                "agents" => to_yaml(&config.agents),
                "repos" => to_yaml(&config.repos),
                "integrations" => to_yaml(&config.integrations),
                "keymap" => to_yaml(&config.keymap),
                "notifications" => to_yaml(&config.notifications),
                "ui" => to_yaml(&config.ui),
                "network" => to_yaml(&config.network),
                "appearance" => to_yaml(&config.appearance),
                "devops" => to_yaml(&config.devops),
                "pagerduty" => to_yaml(&config.pagerduty),
                "verification" => to_yaml(&config.verification),
                "features" => to_yaml(&config.features),
                "timesheet" => to_yaml(&config.timesheet),
                "extension" => to_yaml(&config.extension),
                "voice" => to_yaml(&config.voice),
                _ => to_yaml(&config.data),
            },
        };
        section(key, yaml);
    }
    if let Value::Object(m) = raw {
        for (k, v) in m.iter().filter(|(k, _)| !SECTIONS.contains(&k.as_str())) {
            section(k, to_yaml(v));
        }
    }
    out
}

fn is_empty(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    fn store() -> (tempfile::TempDir, ConfigStore) {
        let dir = tempfile::tempdir().unwrap();
        let s = ConfigStore::open(dir.path().join("config.yaml")).unwrap();
        (dir, s)
    }

    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        // The patch future never awaits, so one poll completes it.
        let mut f = std::pin::pin!(f);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        match f.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(v) => v,
            std::task::Poll::Pending => panic!("future did not complete"),
        }
    }

    #[test]
    fn template_parses_to_defaults() {
        let p = parse(DEFAULT_CONFIG_YAML).unwrap();
        assert_eq!(p.config, Config::default());
        assert!(p.warnings.is_empty(), "{:?}", p.warnings);
    }

    #[test]
    fn sections_cover_every_config_key() {
        let Value::Object(m) = to_json(&Config::default()) else {
            panic!()
        };
        for k in m.keys() {
            assert!(SECTIONS.contains(&k.as_str()), "{k} missing from SECTIONS");
        }
    }

    #[test]
    fn missing_file_is_created_with_comments_and_loads_cleanly() {
        let (dir, s) = store();
        let text = std::fs::read_to_string(dir.path().join("config.yaml")).unwrap();
        assert!(text.starts_with("# pabrica config"));
        assert_eq!(*s.current(), Config::default());
        assert!(s.problems().is_empty());
    }

    #[test]
    fn the_defaults_never_go_over_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new folder/config.yaml");
        assert_eq!(or_defaults(&path).unwrap(), DEFAULT_CONFIG_YAML);
        // It came back after it was found missing.
        std::fs::write(&path, "app: {}\n").unwrap();
        assert_eq!(or_defaults(&path).unwrap(), "app: {}\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "app: {}\n");
    }

    #[test]
    fn a_new_file_that_cannot_be_written_whole_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        let full = |f: &mut std::fs::File| {
            std::io::Write::write_all(f, b"app:")?;
            Err(std::io::ErrorKind::StorageFull.into())
        };
        assert!(new_file(&path, full).is_err() && !path.exists());
        // Not one that was there before.
        std::fs::write(&path, "app: {}\n").unwrap();
        assert!(new_file(&path, full).is_err() && path.exists());
    }

    #[test]
    fn a_file_that_is_away_for_a_moment_is_not_replaced_by_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let (path, away) = (dir.path().join("config.yaml"), dir.path().join("away"));
        let mine = "orchestrator:\n  max_parallel_agents: 1\n";
        std::fs::write(&away, mine).unwrap();
        let s = std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(40));
                std::fs::rename(&away, &path).unwrap();
            });
            ConfigStore::open(&path).unwrap()
        });
        assert_eq!(s.current().orchestrator.max_parallel_agents, 1);
        assert!(s.problems().is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), mine);
    }

    #[test]
    fn a_missing_file_with_a_kept_temp_file_beside_it_is_not_replaced_by_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        let kept = dir.path().join(".config.yaml.41.pabrica-tmp");
        std::fs::write(&kept, "orchestrator:\n  max_parallel_agents: 1\n").unwrap();
        let s = ConfigStore::open(&path).unwrap();
        let said = s.problems()[0].message.clone();
        assert!(said.contains(&kept.display().to_string()), "{said}");
        assert!(s.is_broken() && !path.exists() && kept.exists());
        block_on(s.patch(json!({ "features": { "devops": false } }))).unwrap_err();
        assert!(!path.exists());
        // I put it back.
        std::fs::rename(&kept, &path).unwrap();
        assert!(s.reload());
        assert_eq!(s.current().orchestrator.max_parallel_agents, 1);
        assert!(s.problems().is_empty() && !s.is_broken());
    }

    #[test]
    fn patch_round_trips_through_the_file() {
        let (dir, s) = store();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let patched = block_on(s.patch(json!({
            "orchestrator": { "max_parallel_agents": 1 },
            "app": { "theme": { "light": "pabrica-light", "dark": "pabrica-dark" } },
            "repos": [{ "id": "pabrica", "path": repo, "isolation": "in_place" }],
            "agents": { "models": { "develop": "opus" } },
            "features": { "devops": false },
        })))
        .unwrap();
        assert_eq!(patched.orchestrator.max_parallel_agents, 1);
        assert!(
            !patched.features.devops,
            "a feature switch survives the file"
        );
        let text = std::fs::read_to_string(s.path()).unwrap();
        assert!(text.contains("# The work queue."), "{text}");
        let reopened = ConfigStore::open(s.path()).unwrap();
        assert_eq!(*reopened.current(), *patched);
        assert!(reopened.problems().is_empty(), "{:?}", reopened.problems());
    }

    #[test]
    fn editor_vim_follows_the_keyboard_style_until_it_is_chosen() {
        let (_dir, s) = store();
        let patch = |p| block_on(s.patch(p)).unwrap();
        let file = || std::fs::read_to_string(s.path()).unwrap();
        assert!(!patch(json!({ "ui": { "undo_secs": 9 } })).editor_vim());
        assert!(patch(json!({ "app": { "keymap_style": "vim" } })).editor_vim());
        assert!(!file().contains("editor:"), "saving never writes a choice");
        let off = json!({ "ui": { "editor": { "vim": false } } });
        assert!(!patch(off).editor_vim(), "an explicit false wins");
        patch(json!({ "ui": { "undo_secs": 8 } }));
        assert!(file().contains("vim: false"), "{}", file());
        let unset = patch(json!({ "ui": { "editor": { "vim": null } } }));
        assert!(unset.editor_vim() && !file().contains("editor:"));
        patch(json!({ "ui": { "editor": { "vim": true } } }));
        let on = patch(json!({ "app": { "keymap_style": "default" } }));
        assert!(on.editor_vim(), "and so does an explicit true");
    }

    #[test]
    fn each_rewrite_keeps_a_copy_of_the_file_before_it() {
        let (dir, s) = store();
        let copies = dir.path().join("backups/config");
        s.keep_copies_in(&copies);
        let first = std::fs::read_to_string(s.path()).unwrap();
        for n in 1..=12u32 {
            let n = (n - 1) % 10 + 1;
            block_on(s.patch(json!({ "orchestrator": { "max_parallel_agents": n } }))).unwrap();
        }
        let mut kept: Vec<_> = std::fs::read_dir(&copies)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        kept.sort();
        assert_eq!(kept.len(), COPIES);
        let newest = std::fs::read_to_string(kept.last().unwrap()).unwrap();
        // The 11th patch set 1; the 12th copied the file before writing 2.
        assert!(newest.contains("max_parallel_agents: 1\n"), "{newest}");
        assert_ne!(
            std::fs::read_to_string(&kept[0]).unwrap(),
            first,
            "the oldest were dropped"
        );
    }

    #[test]
    fn one_entry_map_is_written_as_a_block() {
        let (dir, s) = store();
        block_on(s.patch(json!({ "keymap": { "pabrica::ShowBoard": "ctrl-shift-b" } }))).unwrap();
        let reopened = ConfigStore::open(dir.path().join("config.yaml")).unwrap();
        assert_eq!(
            reopened.get("keymap"),
            Some(json!({ "pabrica::ShowBoard": "ctrl-shift-b" }))
        );
    }

    #[test]
    fn invalid_patch_is_refused_and_not_written() {
        let (_dir, s) = store();
        let before = std::fs::read_to_string(s.path()).unwrap();
        let err = block_on(s.patch(json!({ "orchestrator": { "max_parallel_agents": 0 } })));
        assert!(matches!(err, Err(ConfigError::Invalid(_))));
        let err = block_on(s.patch(json!({ "orchestrator": { "max_parallel_agents": "x" } })));
        assert!(matches!(err, Err(ConfigError::Invalid(_))));
        assert_eq!(std::fs::read_to_string(s.path()).unwrap(), before);
        assert_eq!(s.current().orchestrator.max_parallel_agents, 3);
    }

    #[test]
    fn dotted_get_and_set() {
        let (_dir, s) = store();
        assert_eq!(s.get("orchestrator.max_active_rows"), Some(json!(2)));
        assert_eq!(s.get("agents.chat_model"), Some(json!("opus")));
        assert_eq!(s.get("nope.nothing"), None);

        block_on(s.set("agents.models.develop", json!("sonnet"))).unwrap();
        assert_eq!(
            s.current()
                .agents
                .model_for(pabrica_core::TaskKind::Develop),
            "sonnet"
        );

        block_on(s.set("keymap.new_row", json!("ctrl-n"))).unwrap();
        assert_eq!(s.current().keymap["new_row"], "ctrl-n");
        block_on(s.set("agents.claude_path", json!("C:/bin/claude.exe"))).unwrap();
        assert_eq!(
            s.get("agents.claude_path"),
            Some(json!("C:/bin/claude.exe"))
        );

        let typo = block_on(s.set("orchestrator.max_paralel_agents", json!(2)));
        assert!(
            matches!(typo, Err(ConfigError::BadPath(k)) if k == "orchestrator.max_paralel_agents")
        );
        assert!(matches!(
            block_on(s.set("orchestrator..x", json!(1))),
            Err(ConfigError::BadPath(_))
        ));
        assert!(matches!(
            block_on(s.set("orchestrator.max_active_rows.deeper", json!(1))),
            Err(ConfigError::BadPath(_))
        ));
    }

    #[test]
    fn empty_known_values_are_not_unknown() {
        let (_dir, s) = store();
        std::fs::write(s.path(), "orchestrator:\n  manual_kinds: []\n").unwrap();
        assert!(s.reload());
        assert!(
            s.problems().iter().all(|p| p.key.is_none()),
            "{:?}",
            s.problems()
        );
    }

    #[test]
    fn a_known_setting_with_its_default_value_is_not_unknown() {
        let (_dir, s) = store();
        std::fs::write(s.path(), "ui:\n  rest:\n    right: false\n  nope: false\n").unwrap();
        assert!(s.reload());
        let keys: Vec<_> = s.problems().into_iter().filter_map(|p| p.key).collect();
        assert_eq!(keys, ["ui.nope"]);
    }

    #[test]
    fn old_devops_keys_load_as_environments_and_the_next_save_rewrites_them() {
        let (_dir, s) = store();
        std::fs::write(
            s.path(),
            "devops:\n  kube_contexts:\n    - name: staging\n  cloudwatch:\n    sources:\n      - name: staging\n        log_groups: [/ecs/stg]\n",
        )
        .unwrap();
        assert!(s.reload());
        let envs = &s.current().devops.environments;
        assert_eq!(envs.len(), 1);
        assert_eq!(envs[0].kube.context, "staging");
        let problems = s.problems();
        assert_eq!(
            problems.len(),
            1,
            "a note, not an unknown key: {problems:?}"
        );
        assert!(problems[0].message.contains("environments"));

        block_on(s.set("devops.refresh_secs", json!(30))).unwrap();
        let text = std::fs::read_to_string(s.path()).unwrap();
        assert!(!text.contains("kube_contexts"), "{text}");
        assert!(
            text.contains("devops:\n  environments:\n  - name: staging"),
            "{text}"
        );
        let reopened = ConfigStore::open(s.path()).unwrap();
        assert!(reopened.problems().is_empty(), "{:?}", reopened.problems());
        assert_eq!(reopened.current().devops.environments, *envs);
    }

    #[test]
    fn removed_keys_load_without_a_warning_and_go_at_the_next_save() {
        let (_dir, s) = store();
        let old = "pagerduty:\n  auto_investigate: true\n  rules:\n    - service: P1\n      action: todo\n  future_knob: 7\n";
        std::fs::write(s.path(), old).unwrap();
        assert!(s.reload());
        let keys: Vec<_> = s.problems().into_iter().filter_map(|p| p.key).collect();
        assert_eq!(keys, ["pagerduty.future_knob"]);
        assert_eq!(std::fs::read_to_string(s.path()).unwrap(), old);

        block_on(s.set("devops.refresh_secs", json!(30))).unwrap();
        let text = std::fs::read_to_string(s.path()).unwrap();
        assert!(!text.contains("auto_investigate"), "{text}");
        assert!(!text.contains("rules:"), "{text}");
        assert!(text.contains("future_knob: 7"), "{text}");
    }

    #[test]
    fn unknown_keys_are_kept_with_a_warning() {
        let (_dir, s) = store();
        std::fs::write(
            s.path(),
            "orchestrator:\n  max_parallel_agents: 2\n  future_knob: 7\nfuture_section:\n  a: 1\n",
        )
        .unwrap();
        assert!(s.reload());
        assert_eq!(s.current().orchestrator.max_parallel_agents, 2);
        let problems = s.problems();
        let mut keys: Vec<_> = problems.iter().filter_map(|p| p.key.clone()).collect();
        keys.sort();
        assert_eq!(keys, ["future_section", "orchestrator.future_knob"]);
        let knob = problems
            .iter()
            .find(|p| p.key.as_deref() == Some("orchestrator.future_knob"));
        assert_eq!(knob.and_then(|p| p.line), Some(3));

        block_on(s.set("orchestrator.max_active_rows", json!(4))).unwrap();
        let text = std::fs::read_to_string(s.path()).unwrap();
        assert!(text.contains("future_knob: 7"), "{text}");
        assert!(text.contains("future_section:"), "{text}");
    }

    #[test]
    fn broken_edit_keeps_last_good_and_reports_the_line() {
        let (_dir, s) = store();
        let rx = s.watch();
        std::fs::write(
            s.path(),
            "app:\n  launch_at_login: true\norchestrator:\n  max_parallel_agents: 0\n",
        )
        .unwrap();
        assert!(s.reload());
        assert!(s.is_broken());
        assert!(!s.current().app.launch_at_login);
        let p = &s.problems()[0];
        assert_eq!(p.key.as_deref(), Some("orchestrator.max_parallel_agents"));
        assert_eq!(p.line, Some(4));
        let change = rx.try_recv().unwrap();
        assert_eq!(change.problems.len(), 1);

        std::fs::write(s.path(), "app:\n  launch_at_login: [oops\n").unwrap();
        assert!(s.reload());
        assert!(s.problems()[0].line.is_some(), "{:?}", s.problems());

        // A patch would overwrite the hand edit, so it waits until the file is fixed.
        let err = block_on(s.patch(json!({ "app": { "start_minimised": true } })));
        assert!(matches!(err, Err(ConfigError::Invalid(_))));

        std::fs::write(s.path(), "app:\n  launch_at_login: true\n").unwrap();
        assert!(s.reload());
        assert!(!s.is_broken());
        assert!(s.current().app.launch_at_login);
    }

    #[test]
    fn broken_file_at_startup_uses_defaults_and_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, "orchestrator: [1, 2\n").unwrap();
        let s = ConfigStore::open(&path).unwrap();
        assert!(s.is_broken());
        assert_eq!(*s.current(), Config::default());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "orchestrator: [1, 2\n"
        );
    }

    #[test]
    fn own_writes_and_unchanged_files_do_not_notify() {
        let (_dir, s) = store();
        let rx = s.watch();
        block_on(s.patch(json!({ "app": { "start_minimised": true } }))).unwrap();
        assert!(rx.try_recv().is_ok());
        assert!(!s.reload());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_file_edit_reaches_subscribers() {
        let (_dir, s) = store();
        s.watch_file().unwrap();
        let rx = s.watch();
        // Slow CI runners arm the watcher late and deliver late: rewrite until seen, 10 s at most.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let seen = loop {
            std::fs::write(s.path(), "orchestrator:\n  max_parallel_agents: 5\n").unwrap();
            match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(c) if c.config.orchestrator.max_parallel_agents == 5 => break Some(c),
                _ if std::time::Instant::now() >= deadline => break None,
                _ => {}
            }
        };
        let change = seen.expect("the file edit never reached the subscriber");
        assert_eq!(change.config.orchestrator.max_parallel_agents, 5);
    }

    #[test]
    fn a_bad_value_names_its_key() {
        let Err(p) = parse("devops:\n  refresh_secs: -5\n") else {
            panic!("a negative u32 must not parse")
        };
        assert_eq!(p[0].key.as_deref(), Some("devops.refresh_secs"));
        assert_eq!(p[0].line, Some(2));
        let Err(p) = parse("repos:\n  - id: a\n    path: [1]\n") else {
            panic!("a list is not a path")
        };
        assert_eq!(p[0].key.as_deref(), Some("repos.0.path"));
    }

    #[test]
    fn find_line_walks_nested_keys_and_list_items() {
        let text = "app:\n  theme: x\nagents:\n  roster:\n    - name: A\n      role: tester\n    - name: B\n      model: ''\n";
        assert_eq!(find_line(text, "app.theme"), Some(2));
        assert_eq!(find_line(text, "agents.roster.1.name"), Some(7));
        assert_eq!(find_line(text, "agents.roster.1.model"), Some(8));
        assert_eq!(find_line(text, "agents.roster.0.role"), Some(6));
        assert_eq!(find_line(text, "agents.missing"), Some(3));
        assert_eq!(find_line(text, "nothing"), None);
    }

    #[test]
    fn merge_patch_follows_rfc7396() {
        let mut v = json!({ "a": { "b": 1, "c": 2 }, "d": [1] });
        merge_patch(&mut v, &json!({ "a": { "b": null, "e": 3 }, "d": [2, 3] }));
        assert_eq!(v, json!({ "a": { "c": 2, "e": 3 }, "d": [2, 3] }));
    }

    #[test]
    fn replacing_the_text_needs_the_file_as_expected_and_always_tells_subscribers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, "app: {}\n").unwrap();
        let store = ConfigStore::open(&path).unwrap();
        let rx = store.watch();
        let new = "# kept\nagents: { chat_model: opus }\n";
        assert!(store.replace_text(Some("other"), new).is_err());
        assert!(store.replace_text(Some("app: {}\n"), "app: [\n").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "app: {}\n");
        assert!(rx.try_recv().is_err());
        store.replace_text(Some("app: {}\n"), new).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), new);
        assert_eq!(store.current().agents.chat_model, "opus");
        assert!(rx.try_recv().is_ok());
        store.replace_text(Some(new), new).unwrap();
        assert!(rx.try_recv().is_ok(), "told even when the text is the same");
    }
}
