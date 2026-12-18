//! Theme files: loading, `extends`, saving and watching. Owned by stream S2.
//!
//! The resolved `Theme` type lives in pabrica-core because the protocol carries it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use serde_json::Value;

pub use pabrica_core::theme::*;

use crate::store::merge_patch;
use crate::watch::{DirWatcher, write_atomic};

pub const BUILTIN_DARK: &str = "pabrica-dark";
pub const BUILTIN_LIGHT: &str = "pabrica-light";
pub const BUILTIN_MOCHA: &str = "pabrica-catppuccin-mocha";

const BUILTINS: [(&str, &str); 3] = [
    (
        BUILTIN_DARK,
        include_str!("../assets/themes/pabrica-dark.yaml"),
    ),
    (
        BUILTIN_LIGHT,
        include_str!("../assets/themes/pabrica-light.yaml"),
    ),
    (
        BUILTIN_MOCHA,
        include_str!("../assets/themes/pabrica-catppuccin-mocha.yaml"),
    ),
];

/// `extends` chains longer than this are refused.
const MAX_EXTENDS: usize = 4;

#[derive(Debug, thiserror::Error)]
pub enum ThemeError {
    #[error("no theme named {0}")]
    NotFound(String),
    #[error("theme {name} does not parse: {message}")]
    Parse { name: String, message: String },
    #[error("theme `extends` forms a cycle: {0}")]
    Cycle(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone, Debug)]
pub enum ThemeChange {
    /// A theme file was added, changed or removed.
    Files,
    /// The named theme's file changed.
    Theme(String),
}

pub trait ThemeApi: Send + Sync {
    fn list(&self) -> Vec<ThemeInfo>;
    /// Resolves `extends`.
    fn load(&self, name: &str) -> Result<Theme, ThemeError>;
    /// Writes `<slug>.yaml` in the themes folder.
    fn save(&self, theme: &Theme) -> Result<PathBuf, ThemeError>;
    fn watch(&self) -> flume::Receiver<ThemeChange>;
}

/// A built-in theme, with no file on disk.
pub fn builtin_theme(name: &str) -> Option<Theme> {
    let raw = builtin_raw(name)?;
    serde_json::from_value(raw).ok()
}

fn builtin_raw(name: &str) -> Option<Value> {
    let (_, yaml) = BUILTINS.iter().find(|(n, _)| *n == name)?;
    serde_saphyr::from_str(yaml).ok()
}

/// `Harbour Night` -> `harbour-night`.
pub fn theme_slug(name: &str) -> String {
    let mut s = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c.to_ascii_lowercase());
        } else if !s.ends_with('-') {
            s.push('-');
        }
    }
    let s = s.trim_matches('-');
    if s.is_empty() {
        "theme".into()
    } else {
        s.into()
    }
}

/// The themes folder plus the embedded built-ins. Cheap to clone.
#[derive(Clone)]
pub struct ThemeStore {
    inner: Arc<Inner>,
}

struct Inner {
    dir: PathBuf,
    subscribers: Mutex<Vec<flume::Sender<ThemeChange>>>,
    watcher: Mutex<Option<DirWatcher>>,
}

/// One `*.yaml` in the themes folder.
struct ThemeFile {
    path: PathBuf,
    /// The `name` key, or the file stem when it does not parse.
    name: String,
    raw: Result<Value, String>,
}

impl ThemeStore {
    /// Opens the folder. On first run (no folder yet) it is created and the built-ins written out
    /// as examples; they then shadow the embedded copies until deleted.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, ThemeError> {
        let dir = dir.into();
        if !dir.exists() {
            std::fs::create_dir_all(&dir)?;
            for (name, yaml) in BUILTINS {
                write_atomic(&dir.join(format!("{name}.yaml")), yaml)?;
            }
        }
        Ok(Self {
            inner: Arc::new(Inner {
                dir,
                subscribers: Mutex::new(Vec::new()),
                watcher: Mutex::new(None),
            }),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.inner.dir
    }

    /// Starts reporting file changes to [`ThemeApi::watch`] subscribers. Idempotent.
    pub fn watch_dir(&self) -> Result<(), ThemeError> {
        let mut slot = lock(&self.inner.watcher);
        if slot.is_some() {
            return Ok(());
        }
        let weak: Weak<Inner> = Arc::downgrade(&self.inner);
        let watcher = DirWatcher::new(&self.inner.dir, is_yaml, move |paths| {
            if let Some(inner) = weak.upgrade() {
                ThemeStore { inner }.changed(&paths);
            }
        })
        .map_err(|e| ThemeError::Io(std::io::Error::other(e.to_string())))?;
        *slot = Some(watcher);
        Ok(())
    }

    fn changed(&self, paths: &[PathBuf]) {
        let mut changes = vec![ThemeChange::Files];
        for p in paths {
            if let Ok(text) = std::fs::read_to_string(p)
                && let Ok(raw) = serde_saphyr::from_str::<Value>(&text)
                && let Some(name) = raw.get("name").and_then(Value::as_str)
            {
                changes.push(ThemeChange::Theme(name.to_owned()));
            }
        }
        let mut subs = lock(&self.inner.subscribers);
        subs.retain(|tx| changes.iter().all(|c| tx.send(c.clone()).is_ok()));
    }

    fn files(&self) -> Vec<ThemeFile> {
        let Ok(entries) = std::fs::read_dir(&self.inner.dir) else {
            return Vec::new();
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file() && is_yaml(p))
            .collect();
        paths.sort();
        paths
            .into_iter()
            .map(|path| {
                let stem = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let raw = std::fs::read_to_string(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|t| parse_raw(&t));
                let name = raw
                    .as_ref()
                    .ok()
                    .and_then(|r| r.get("name").and_then(Value::as_str))
                    .map(str::to_owned)
                    .unwrap_or(stem);
                ThemeFile { path, name, raw }
            })
            .collect()
    }

    /// The raw document for `name`: the first file defining it, else the built-in.
    fn find(&self, files: &[ThemeFile], name: &str) -> Result<(Value, bool), ThemeError> {
        if let Some(f) = files.iter().find(|f| f.name == name) {
            return f
                .raw
                .clone()
                .map(|r| (r, false))
                .map_err(|message| ThemeError::Parse {
                    name: name.into(),
                    message,
                });
        }
        builtin_raw(name)
            .map(|r| (r, true))
            .ok_or_else(|| ThemeError::NotFound(name.into()))
    }

    /// Merges `raw` over its base: the theme it `extends`, else the built-in of its appearance.
    fn resolve(
        &self,
        files: &[ThemeFile],
        name: &str,
        raw: Value,
        builtin: bool,
        chain: &mut Vec<String>,
    ) -> Result<Value, ThemeError> {
        if chain.iter().any(|n| n == name) {
            chain.push(name.into());
            return Err(ThemeError::Cycle(chain.join(" -> ")));
        }
        chain.push(name.into());
        let base = match raw.get("extends") {
            Some(Value::String(parent)) => {
                if chain.len() > MAX_EXTENDS {
                    return Err(parse_err(
                        chain[0].as_str(),
                        format!("`extends` is nested more than {MAX_EXTENDS} levels deep"),
                    ));
                }
                let (praw, pbuiltin) = self.find(files, parent).map_err(|e| match e {
                    ThemeError::NotFound(p) => {
                        parse_err(name, format!("`extends: {p}` names no theme"))
                    }
                    e => e,
                })?;
                Some(self.resolve(files, parent, praw, pbuiltin, chain)?)
            }
            Some(Value::Null) | None if !builtin => {
                match raw.get("appearance").and_then(Value::as_str) {
                    Some("light") => builtin_raw(BUILTIN_LIGHT),
                    Some(_) => builtin_raw(BUILTIN_DARK),
                    None => None,
                }
            }
            Some(Value::Null) | None => None,
            Some(_) => return Err(parse_err(name, "`extends` must be a theme name".into())),
        };
        Ok(match base {
            Some(mut b) => {
                merge_patch(&mut b, &raw);
                b
            }
            None => raw,
        })
    }

    fn load_from(
        &self,
        files: &[ThemeFile],
        name: &str,
        raw: Value,
        builtin: bool,
    ) -> Result<Theme, ThemeError> {
        let merged = self.resolve(files, name, raw, builtin, &mut Vec::new())?;
        let theme: Theme =
            serde_json::from_value(merged).map_err(|e| parse_err(name, e.to_string()))?;
        check_theme(&theme).map_err(|m| parse_err(name, m))?;
        Ok(theme)
    }
}

impl ThemeApi for ThemeStore {
    fn list(&self) -> Vec<ThemeInfo> {
        let files = self.files();
        let mut out: Vec<ThemeInfo> = BUILTINS
            .iter()
            .filter(|(n, _)| !files.iter().any(|f| f.name == *n))
            .filter_map(|(n, _)| builtin_theme(n))
            .map(|t| ThemeInfo {
                name: t.name,
                appearance: t.appearance,
                source: ThemeSource::BuiltIn,
                error: None,
            })
            .collect();
        for (i, f) in files.iter().enumerate() {
            let appearance = f
                .raw
                .as_ref()
                .ok()
                .and_then(|r| r.get("appearance").and_then(Value::as_str))
                .map_or(Appearance::Dark, |a| {
                    if a == "light" {
                        Appearance::Light
                    } else {
                        Appearance::Dark
                    }
                });
            let error = if let Some(first) = files[..i].iter().find(|g| g.name == f.name) {
                Some(format!(
                    "theme `{}` is already defined in {}",
                    f.name,
                    first.path.display()
                ))
            } else {
                match &f.raw {
                    Err(m) => Some(m.clone()),
                    Ok(raw) => self
                        .load_from(&files, &f.name, raw.clone(), false)
                        .err()
                        .map(|e| match e {
                            ThemeError::Parse { message, .. } => message,
                            e => e.to_string(),
                        }),
                }
            };
            out.push(ThemeInfo {
                name: f.name.clone(),
                appearance,
                source: ThemeSource::File(f.path.clone()),
                error,
            });
        }
        out
    }

    fn load(&self, name: &str) -> Result<Theme, ThemeError> {
        let files = self.files();
        let (raw, builtin) = self.find(&files, name)?;
        self.load_from(&files, name, raw, builtin)
    }

    fn save(&self, theme: &Theme) -> Result<PathBuf, ThemeError> {
        if theme.name.trim().is_empty() {
            return Err(parse_err("", "`name` is empty".into()));
        }
        check_theme(theme).map_err(|m| parse_err(&theme.name, m))?;
        let files = self.files();
        let path = match files.iter().find(|f| f.name == theme.name) {
            Some(f) => f.path.clone(),
            None => {
                let slug = theme_slug(&theme.name);
                (1..)
                    .map(|n| match n {
                        1 => self.inner.dir.join(format!("{slug}.yaml")),
                        n => self.inner.dir.join(format!("{slug}-{n}.yaml")),
                    })
                    .find(|p| !p.exists())
                    .unwrap_or_else(|| self.inner.dir.join(format!("{slug}.yaml")))
            }
        };
        let yaml =
            serde_saphyr::to_string(theme).map_err(|e| parse_err(&theme.name, e.to_string()))?;
        write_atomic(&path, &yaml)?;
        Ok(path)
    }

    fn watch(&self) -> flume::Receiver<ThemeChange> {
        let (tx, rx) = flume::unbounded();
        lock(&self.inner.subscribers).push(tx);
        rx
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn is_yaml(p: &Path) -> bool {
    p.extension().is_some_and(|e| e == "yaml" || e == "yml")
}

fn parse_err(name: &str, message: String) -> ThemeError {
    ThemeError::Parse {
        name: name.into(),
        message,
    }
}

fn parse_raw(text: &str) -> Result<Value, String> {
    let raw: Value = serde_saphyr::from_str(text).map_err(|e| {
        let msg = e.without_snippet().to_string();
        let msg = msg.lines().next().unwrap_or_default().trim().to_owned();
        match e.location() {
            Some(l) => format!("line {}: {msg}", l.line()),
            None => msg,
        }
    })?;
    if !raw.is_object() {
        return Err("a theme file must be a mapping with `name`, `appearance` and colours".into());
    }
    Ok(raw)
}

/// Every colour parses, the terminal has 16 ANSI colours and the font size is positive.
fn check_theme(t: &Theme) -> Result<(), String> {
    let v = serde_json::to_value(t).map_err(|e| e.to_string())?;
    for section in ["colors", "status", "pr", "terminal"] {
        let mut bad = Vec::new();
        collect_bad_colours(&v[section], section, &mut bad);
        if let Some(b) = bad.into_iter().next() {
            return Err(b);
        }
    }
    if t.terminal.ansi.len() != 16 {
        return Err(format!(
            "terminal.ansi needs 16 colours, got {}",
            t.terminal.ansi.len()
        ));
    }
    if t.font.size.is_nan() || t.font.size <= 0.0 {
        return Err("font.size must be positive".into());
    }
    Ok(())
}

fn collect_bad_colours(v: &Value, key: &str, out: &mut Vec<String>) {
    match v {
        Value::String(s) if Color(s.clone()).rgba().is_none() => out.push(format!(
            "{key}: `{s}` is not a colour; use #rrggbb or #rrggbbaa"
        )),
        Value::Object(m) => {
            for (k, x) in m {
                collect_bad_colours(x, &format!("{key}.{k}"), out);
            }
        }
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                collect_bad_colours(x, &format!("{key}.{i}"), out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn empty_store() -> (tempfile::TempDir, ThemeStore) {
        let dir = tempfile::tempdir().unwrap();
        // An existing folder skips the first-run copy of the built-ins.
        let s = ThemeStore::open(dir.path()).unwrap();
        (dir, s)
    }

    fn luminance(c: &Color) -> f64 {
        let v = c.rgba().unwrap();
        let ch = |shift: u32| {
            let x = ((v >> shift) & 0xff) as f64 / 255.0;
            if x <= 0.03928 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(24) + 0.7152 * ch(16) + 0.0722 * ch(8)
    }

    fn contrast(a: &Color, b: &Color) -> f64 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn builtins_load_with_no_files_and_meet_contrast() {
        let (_dir, s) = empty_store();
        for name in [BUILTIN_DARK, BUILTIN_LIGHT, BUILTIN_MOCHA] {
            let t = s.load(name).unwrap();
            assert_eq!(t.name, name);
            assert!(
                contrast(&t.colors.text, &t.colors.background) >= 4.5,
                "{name}"
            );
            assert!(
                contrast(&t.colors.text_muted, &t.colors.background) >= 4.5,
                "{name}"
            );
        }
        let names: Vec<_> = s.list().into_iter().map(|i| i.name).collect();
        assert_eq!(names, [BUILTIN_DARK, BUILTIN_LIGHT, BUILTIN_MOCHA]);
    }

    #[test]
    fn first_run_writes_the_builtins_out() {
        let dir = tempfile::tempdir().unwrap();
        let s = ThemeStore::open(dir.path().join("themes")).unwrap();
        let list = s.list();
        assert_eq!(list.len(), 3);
        assert!(
            list.iter()
                .all(|i| matches!(i.source, ThemeSource::File(_)) && i.error.is_none())
        );
        assert_eq!(
            s.load(BUILTIN_LIGHT).unwrap(),
            builtin_theme(BUILTIN_LIGHT).unwrap()
        );
    }

    #[test]
    fn partial_theme_fills_from_its_base() {
        let (dir, s) = empty_store();
        std::fs::write(
            dir.path().join("mine.yaml"),
            "name: Mine\nappearance: light\ncolors:\n  accent: \"#ff0000\"\n",
        )
        .unwrap();
        let t = s.load("Mine").unwrap();
        let light = builtin_theme(BUILTIN_LIGHT).unwrap();
        assert_eq!(t.colors.accent, Color::from("#ff0000"));
        assert_eq!(t.colors.background, light.colors.background);
        assert_eq!(t.status, light.status);
    }

    #[test]
    fn extends_chains_and_cycles() {
        let (dir, s) = empty_store();
        let w = |f: &str, body: &str| std::fs::write(dir.path().join(f), body).unwrap();
        w("a.yaml", "name: A\nappearance: dark\nextends: B\n");
        w(
            "b.yaml",
            "name: B\nappearance: dark\nextends: pabrica-light\nstatus:\n  blocked: \"#aa0000\"\n",
        );
        let a = s.load("A").unwrap();
        assert_eq!(a.status.blocked, Color::from("#aa0000"));
        assert_eq!(
            a.colors.background,
            builtin_theme(BUILTIN_LIGHT).unwrap().colors.background
        );
        assert_eq!(a.extends.as_deref(), Some("B"));

        w("c.yaml", "name: C\nappearance: dark\nextends: D\n");
        w("d.yaml", "name: D\nappearance: dark\nextends: C\n");
        assert!(matches!(s.load("C"), Err(ThemeError::Cycle(c)) if c == "C -> D -> C"));
        let info = s.list().into_iter().find(|i| i.name == "C").unwrap();
        assert!(info.error.unwrap().contains("cycle"));

        w("e.yaml", "name: E\nappearance: dark\nextends: Nope\n");
        assert!(matches!(s.load("E"), Err(ThemeError::Parse { .. })));
    }

    #[test]
    fn bad_files_are_listed_with_errors_and_cannot_load() {
        let (dir, s) = empty_store();
        std::fs::write(
            dir.path().join("broken.yaml"),
            "name: Broken\ncolors: [oops\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("badcolour.yaml"),
            "name: BadColour\nappearance: dark\ncolors:\n  text: red\n",
        )
        .unwrap();
        let list = s.list();
        let broken = list.iter().find(|i| i.name == "broken").unwrap();
        assert!(
            broken.error.as_ref().unwrap().contains("line"),
            "{broken:?}"
        );
        let bad = list.iter().find(|i| i.name == "BadColour").unwrap();
        assert!(
            bad.error.as_ref().unwrap().contains("colors.text"),
            "{bad:?}"
        );
        assert!(s.load("broken").is_err());
        assert!(s.load("BadColour").is_err());
        assert!(matches!(s.load("Ghost"), Err(ThemeError::NotFound(_))));
    }

    #[test]
    fn save_writes_a_slug_file_and_shadows_builtins() {
        let (dir, s) = empty_store();
        let mut t = builtin_theme(BUILTIN_DARK).unwrap();
        t.name = "Harbour Night".into();
        let p = s.save(&t).unwrap();
        assert_eq!(p, dir.path().join("harbour-night.yaml"));
        assert_eq!(s.load("Harbour Night").unwrap(), t);

        let mut dark = builtin_theme(BUILTIN_DARK).unwrap();
        dark.colors.accent = Color::from("#123456");
        s.save(&dark).unwrap();
        assert_eq!(
            s.load(BUILTIN_DARK).unwrap().colors.accent,
            Color::from("#123456")
        );
        std::fs::remove_file(dir.path().join("pabrica-dark.yaml")).unwrap();
        assert_eq!(
            s.load(BUILTIN_DARK).unwrap(),
            builtin_theme(BUILTIN_DARK).unwrap()
        );

        t.colors.text = Color::from("nope");
        assert!(s.save(&t).is_err());
    }

    #[test]
    fn slugs() {
        assert_eq!(theme_slug("Harbour Night"), "harbour-night");
        assert_eq!(theme_slug("  Solarized (Dark)!"), "solarized-dark");
        assert_eq!(theme_slug("!!"), "theme");
    }

    #[test]
    fn saving_a_file_notifies_within_a_second() {
        let (dir, s) = empty_store();
        s.watch_dir().unwrap();
        let rx = s.watch();
        std::thread::sleep(Duration::from_millis(100));
        std::fs::write(dir.path().join("x.yaml"), "name: X\nappearance: dark\n").unwrap();
        let mut got = Vec::new();
        while let Ok(c) = rx.recv_timeout(Duration::from_secs(1)) {
            got.push(c);
            if got
                .iter()
                .any(|c| matches!(c, ThemeChange::Theme(n) if n == "X"))
            {
                break;
            }
        }
        assert!(matches!(got.first(), Some(ThemeChange::Files)), "{got:?}");
        assert!(
            got.iter()
                .any(|c| matches!(c, ThemeChange::Theme(n) if n == "X"))
        );
    }
}
