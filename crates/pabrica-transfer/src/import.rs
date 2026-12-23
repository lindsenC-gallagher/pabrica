//! Import: reads an untrusted export file, shows what would change, then applies all or nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use pabrica_core::SecretKey;
use serde_json::Value;
use zeroize::Zeroizing;

use crate::bundle::{self, MAX_BYTES, Secrets};
use crate::{Cancel, Transfer, TransferError, files};

fn refuse<T>(why: impl Into<String>) -> Result<T, TransferError> {
    Err(TransferError::Refused(why.into()))
}

/// One config key that would change, with its value now and after.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyChange {
    pub key: String,
    pub old: Option<String>,
    pub new: Option<String>,
    /// Why to look twice: it changes commands, hosts, links or keys.
    pub care: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    /// Not on this PC yet; otherwise it replaces one that is.
    pub new: bool,
    /// Web addresses in it that the file here does not have.
    pub hosts: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretChange {
    pub name: String,
    /// The keystore has one already, so importing it replaces that one.
    pub exists: bool,
}

/// What the dialog shows. Secret names only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preview {
    pub config: Vec<KeyChange>,
    pub files: Vec<FileChange>,
    pub secrets: Vec<SecretChange>,
}

/// A checked file, held in memory from the preview to the import, so what is shown is what is
/// applied. No `Debug`: it holds secret values.
pub struct Import {
    files: BTreeMap<String, String>,
    secrets: Secrets,
    /// The files here when the preview was made.
    before: BTreeMap<String, Option<String>>,
    preview: Preview,
}

impl Import {
    pub fn preview(&self) -> &Preview {
        &self.preview
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Imported {
    pub files: usize,
    pub secrets: Vec<String>,
    /// Where the files it replaced are.
    pub backup: PathBuf,
}

/// New files under temporary names; whatever is not renamed is deleted.
#[derive(Default)]
struct Staged(Vec<(PathBuf, String)>);

impl Drop for Staged {
    fn drop(&mut self) {
        for (tmp, _) in &self.0 {
            let _ = std::fs::remove_file(tmp);
        }
    }
}

fn write_new(path: &Path, text: &str) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()
}

/// Writes under a temporary name, then renames, so a reader never sees half a file.
fn put_file(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_file_name(format!(".pabrica-{}.tmp", uuid::Uuid::new_v4()));
    let r = write_new(&tmp, text).and_then(|()| std::fs::rename(&tmp, path));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

impl Transfer {
    /// Reads and checks `path` and works out what it would change. Changes nothing.
    pub fn open_import(&self, path: &Path) -> Result<Import, TransferError> {
        self.check_on()?;
        let mut bytes = Zeroizing::new(Vec::new());
        let file = File::open(path)?;
        if !file.metadata()?.is_file() {
            return refuse("That is not a file.");
        }
        file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        let body = bundle::decode(&bytes).map_err(TransferError::Refused)?;

        let Some(new_config) = body.files.get(files::CONFIG) else {
            return refuse("The file has no config.yaml in it.");
        };
        let mut seen = BTreeSet::new();
        for name in body.files.keys() {
            if !files::allowed(name) {
                return refuse(format!(
                    "The file wants to write \"{}\", which is not a pabrica config file.",
                    safe_text(name)
                ));
            }
            // Windows sees two names that differ only in case as one file.
            if !seen.insert(name.to_lowercase()) {
                return refuse(format!("The file holds {name} twice."));
            }
        }
        let (config, new_raw) = pabrica_config::read_config(new_config).map_err(|p| {
            let all: Vec<_> = p.iter().map(pabrica_config::describe).collect();
            TransferError::Refused(format!(
                "Its config.yaml does not work on this PC: {}",
                safe_text(&all.join("; "))
            ))
        })?;
        let rest_env = body.files.get(files::REST_ENV).map(String::as_str);
        let known = files::secret_names(&config, rest_env);
        let mut secrets = Vec::new();
        for name in body.secrets.keys() {
            let key = SecretKey(name.clone());
            if !known.contains(&key) {
                return refuse(format!(
                    "The file holds the secret \"{}\", which its own config does not use.",
                    safe_text(name)
                ));
            }
            secrets.push(SecretChange {
                name: name.clone(),
                exists: self.vault.is_set(&key)?,
            });
        }

        let before = self.now(&body.files)?;
        let old_raw = before[files::CONFIG]
            .as_deref()
            .and_then(|t| pabrica_config::read_config(t).ok())
            .map_or(Value::Null, |(_, raw)| raw);
        let changed = body
            .files
            .iter()
            .filter(|(k, v)| k.as_str() != files::CONFIG && before[*k].as_ref() != Some(*v))
            .map(|(k, v)| {
                let old = before[k].as_deref();
                let had = hosts(old.unwrap_or(""));
                FileChange {
                    path: k.clone(),
                    new: old.is_none(),
                    hosts: hosts(v).difference(&had).map(|h| safe_text(h)).collect(),
                }
            })
            .collect();
        Ok(Import {
            preview: Preview {
                config: config_changes(&old_raw, &new_raw),
                files: changed,
                secrets,
            },
            files: body.files,
            secrets: body.secrets,
            before,
        })
    }

    /// The files here that `incoming` would replace. A link among them is refused.
    fn now(
        &self,
        incoming: &BTreeMap<String, String>,
    ) -> Result<BTreeMap<String, Option<String>>, TransferError> {
        let mut out = BTreeMap::new();
        for name in incoming.keys() {
            if files::through_link(&self.config_dir, name)? {
                return refuse(format!(
                    "{name} is a link on this PC, and pabrica does not write through links here."
                ));
            }
            let text = match std::fs::read_to_string(self.config_dir.join(name)) {
                Ok(t) => Some(t),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return refuse(format!("Could not read {name}: {e}")),
            };
            out.insert(name.clone(), text);
        }
        Ok(out)
    }

    /// Applies `import`, with only the `ticked` secrets. Either all of it happens or none.
    /// `stamp` names the backup folder.
    pub fn import(
        &self,
        import: Import,
        ticked: &BTreeSet<String>,
        stamp: &str,
        cancel: &Cancel,
    ) -> Result<Imported, TransferError> {
        self.check_on()?;
        const MOVED: &str = "Something here changed since you opened the file. Open it again to see what it would do now.";
        if self.now(&import.files)? != import.before {
            return refuse(MOVED);
        }
        for s in &import.preview.secrets {
            if self.vault.is_set(&SecretKey(s.name.clone()))? != s.exists {
                return refuse(MOVED);
            }
        }

        let backup = self.back_up(stamp)?;
        let mut staged = Staged::default();
        for (name, text) in &import.files {
            if name == files::CONFIG || import.before[name].as_ref() == Some(text) {
                continue;
            }
            let path = self.config_dir.join(name);
            let dir = path.parent().unwrap_or(&self.config_dir);
            std::fs::create_dir_all(dir)?;
            let tmp = dir.join(format!(".pabrica-{}.tmp", uuid::Uuid::new_v4()));
            staged.0.push((tmp.clone(), name.clone()));
            write_new(&tmp, text)
                .map_err(|e| TransferError::Refused(format!("Could not write {name}: {e}")))?;
        }
        cancel.check()?;

        let chosen: Vec<_> = import
            .secrets
            .into_iter()
            .filter(|(k, _)| ticked.contains(k))
            .map(|(k, v)| (SecretKey(k), v))
            .collect();
        let names: Vec<String> = chosen.iter().map(|(k, _)| k.0.clone()).collect();
        let undo = self.vault.put(chosen)?;

        let mut renamed = Vec::new();
        let result = staged
            .0
            .iter()
            .try_for_each(|(tmp, name)| {
                std::fs::rename(tmp, self.config_dir.join(name))
                    .map_err(|e| format!("Could not write {name}: {e}"))?;
                renamed.push(name.clone());
                Ok(())
            })
            // Last, because the engine picks up the new secrets when the config changes.
            .and_then(|()| {
                self.config
                    .replace_text(
                        import.before[files::CONFIG].as_deref(),
                        &import.files[files::CONFIG],
                    )
                    .map_err(|e| format!("Could not write config.yaml: {e}"))
            });
        if let Err(why) = result {
            let mut stuck = self.vault.undo(undo);
            for name in renamed {
                let path = self.config_dir.join(&name);
                let r = match &import.before[&name] {
                    Some(old) => put_file(&path, old),
                    None => std::fs::remove_file(&path),
                };
                if r.is_err() {
                    stuck.push(name);
                }
            }
            return refuse(if stuck.is_empty() {
                format!("{why}. Nothing was changed.")
            } else {
                format!(
                    "{why}. These could not be put back: {}. The old files are in {}.",
                    stuck.join(", "),
                    backup.display()
                )
            });
        }
        Ok(Imported {
            files: renamed.len() + 1,
            secrets: names,
            backup,
        })
    }

    /// Copies every config file as it is now to `<data>/backups/before-import-<stamp>/config`.
    fn back_up(&self, stamp: &str) -> Result<PathBuf, TransferError> {
        let dir = self
            .data_dir
            .join("backups")
            .join(format!("before-import-{stamp}"));
        let copy = || -> std::io::Result<()> {
            let (now, _) = files::collect(&self.config_dir)?;
            for (name, text) in now {
                let to = dir.join("config").join(name);
                std::fs::create_dir_all(to.parent().unwrap_or(&dir))?;
                write_new(&to, &text)?;
            }
            Ok(())
        };
        copy().map_err(|e| {
            TransferError::Refused(format!(
                "Could not back up the config, so nothing was changed: {e}"
            ))
        })?;
        Ok(dir)
    }
}

/// Text from the file made safe to show: no control or direction marks that could disguise it.
pub(crate) fn safe_text(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\n' | '\t' => ' ',
            '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2069}'
            | '\u{feff}' => '\u{fffd}',
            c if c.is_control() => '\u{fffd}',
            c => c,
        })
        .collect()
}

/// `scheme://host` of every address in `text`.
fn hosts(text: &str) -> BTreeSet<String> {
    let ends = |c: char| c.is_whitespace() || "/\"'`<>),;?#\\".contains(c);
    text.match_indices("://")
        .filter_map(|(i, _)| {
            let start = text[..i]
                .rfind(|c: char| !c.is_ascii_alphanumeric())
                .map_or(0, |j| {
                    j + text[j..].chars().next().map_or(1, char::len_utf8)
                });
            let host = text[i + 3..].split(ends).next()?;
            (!host.is_empty() && start < i).then(|| format!("{}://{host}", &text[start..i]))
        })
        .collect()
}

fn leaves(v: &Value, key: String, out: &mut BTreeMap<String, String>) {
    let join = |k: &str| {
        if key.is_empty() {
            k.to_owned()
        } else {
            format!("{key}.{k}")
        }
    };
    match v {
        Value::Object(m) if !m.is_empty() => {
            m.iter().for_each(|(k, v)| leaves(v, join(k), out));
        }
        Value::Array(a) if !a.is_empty() => {
            (a.iter().enumerate()).for_each(|(i, v)| leaves(v, join(&i.to_string()), out));
        }
        Value::Null if key.is_empty() => {}
        Value::String(s) => {
            out.insert(key, safe_text(s));
        }
        v => {
            out.insert(key, v.to_string());
        }
    }
}

/// Every key that differs, the ones to look twice at first.
fn config_changes(old: &Value, new: &Value) -> Vec<KeyChange> {
    let (mut a, mut b) = (BTreeMap::new(), BTreeMap::new());
    leaves(old, String::new(), &mut a);
    leaves(new, String::new(), &mut b);
    let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    let mut out: Vec<KeyChange> = keys
        .into_iter()
        .filter(|k| a.get(*k) != b.get(*k))
        .map(|k| KeyChange {
            key: safe_text(k),
            old: a.get(k).cloned(),
            new: b.get(k).cloned(),
            care: care(k),
        })
        .collect();
    out.sort_by_key(|c| c.care.is_none());
    out
}

fn care(key: &str) -> Option<&'static str> {
    let under = |p: &str| key == p || key.strip_prefix(p).is_some_and(|r| r.starts_with('.'));
    let any = |ps: &[&str]| ps.iter().any(|p| under(p));
    if any(&[
        "agents.claude_path",
        "agents.allowed_tools",
        "agents.permission_mode",
        "agents.skills",
        "agents.instructions",
        "orchestrator.auto_start",
        "repos",
        "app.launch_at_login",
    ]) {
        Some("commands and what agents may do")
    } else if any(&[
        "agents.web_hosts",
        "ui.pins",
        "ui.webview",
        "ui.web_keys",
        "ui.pr_inbox_url",
    ]) {
        Some("links and web pages")
    } else if any(&[
        "integrations",
        "network",
        "devops",
        "pagerduty",
        "verification",
        "extension",
    ]) {
        Some("hosts pabrica talks to")
    } else if under("keymap") {
        Some("what a key does")
    } else {
        None
    }
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod tests;
