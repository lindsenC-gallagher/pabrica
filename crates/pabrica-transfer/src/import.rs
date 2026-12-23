//! Import: reads an untrusted export file, shows what would change, then applies all or nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use pabrica_config::ConfigApi as _;
use pabrica_core::SecretKey;
use zeroize::Zeroizing;

use crate::bundle::{self, MAX_BYTES, Secrets};
use crate::preview::{self, FileChange, Held, Preview, SecretChange, Settings, safe_text};
use crate::{Cancel, Transfer, TransferError, files, private};

fn refuse<T>(why: impl Into<String>) -> Result<T, TransferError> {
    Err(TransferError::Refused(why.into()))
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
    /// Temporary files of an import that was cut off, now deleted.
    pub leftovers: usize,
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
        // A file that does not load leaves pabrica on the config it has.
        let old = match before[files::CONFIG].as_deref() {
            Some(t) => pabrica_config::read_config(t)
                .unwrap_or_else(|_| ((*self.config.current()).clone(), Default::default())),
            None => Default::default(),
        };
        let changed = body
            .files
            .iter()
            .filter(|(k, v)| k.as_str() != files::CONFIG && before[*k].as_ref() != Some(*v))
            .map(|(k, v)| preview::file_change(k, before[k].as_deref(), v))
            .collect::<Result<Vec<FileChange>, _>>()?;
        let config = preview::config_changes(
            &Settings {
                config: &old.0,
                raw: &old.1,
            },
            &Settings {
                config: &config,
                raw: &new_raw,
            },
        )?;
        let preview = Preview {
            sends: self.sends(&body.files, &before)?,
            config,
            files: changed,
            secrets,
        };
        preview::check_size(&preview)?;
        Ok(Import {
            preview,
            files: body.files,
            secrets: body.secrets,
            before,
        })
    }

    /// Where a secret stored here would go that it does not go now, one sentence each.
    fn sends(
        &self,
        incoming: &BTreeMap<String, String>,
        before: &BTreeMap<String, Option<String>>,
    ) -> Result<Vec<String>, TransferError> {
        let read = |t: &str| pabrica_config::read_config(t).ok().map(|(c, _)| c);
        let old = match before[files::CONFIG].as_deref() {
            Some(t) => read(t).unwrap_or_else(|| (*self.config.current()).clone()),
            None => Default::default(),
        };
        let new = read(&incoming[files::CONFIG]).unwrap_or_default();
        let (http, env) = self.rest_now();
        let mut new_http = http.clone();
        new_http.extend(
            (incoming.iter())
                .filter(|(k, _)| k.ends_with(".http"))
                .map(|(k, v)| (k.clone(), v.clone())),
        );
        let new_env = incoming.get(files::REST_ENV).or(env.as_ref());
        let had = preview::destinations(&old, &http, env.as_deref())?;
        let will = preview::destinations(&new, &new_http, new_env.map(String::as_str))?;
        let mut out = Vec::new();
        for (held, by, to) in will.difference(&had) {
            let what = match held {
                Held::Gh(user) => {
                    format!("The token of your gh login {}", preview::name_text(user))
                }
                Held::Secret(name) => {
                    let key = SecretKey(name.clone());
                    // pabrica also uses one from an environment variable.
                    let var = self.env.var(&pabrica_config::secret_env_var(&key));
                    if var.is_none_or(|v| v.is_empty()) && !self.vault.is_set(&key)? {
                        continue;
                    }
                    format!("Your stored {}", preview::name_text(name))
                }
            };
            out.push(format!("{what} will be sent to {to} by {by}"));
        }
        if let Some(p) = preview::new_proxy(&old, &new) {
            out.push(format!(
                "Everything pabrica sends, stored secrets included, will go through {p}"
            ));
        }
        Ok(out)
    }

    /// The REST files as pabrica reads them, links and all.
    fn rest_now(&self) -> (BTreeMap<String, String>, Option<String>) {
        let http = std::fs::read_dir(self.config_dir.join("rest"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let text = name
                    .ends_with(".http")
                    .then(|| std::fs::read_to_string(e.path()).ok())??;
                Some((format!("rest/{name}"), text))
            })
            .collect();
        let env = std::fs::read_to_string(self.config_dir.join(files::REST_ENV)).ok();
        (http, env)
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

    /// Applies `import`, with only the `ticked` secrets. Either all of it happens or none. Every
    /// line of [`Preview::sends`] must be in `agreed`.
    /// `stamp` names the backup folder.
    pub fn import(
        &self,
        import: Import,
        ticked: &BTreeSet<String>,
        agreed: &BTreeSet<String>,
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

        // A request file outside the import may have changed too.
        if self.sends(&import.files, &import.before)? != import.preview.sends {
            return refuse(MOVED);
        }
        if !import.preview.sends.iter().all(|s| agreed.contains(s)) {
            return refuse(
                "Tick each stored secret that would go somewhere new, or do not import.",
            );
        }

        let backup = self.back_up(stamp)?;
        let leftovers = self.remove_leftovers();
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
            leftovers,
        })
    }

    /// Temporary files a killed import left in the config folders. Never looks through a link.
    fn remove_leftovers(&self) -> usize {
        let linked = |d: &&str| files::through_link(&self.config_dir, d).unwrap_or(true);
        let sub = files::FOLDERS.iter().filter(|d| !linked(d));
        let dirs = std::iter::once(self.config_dir.clone())
            .chain(sub.map(|d| self.config_dir.join(d)))
            .collect::<Vec<_>>();
        private::remove_mine(&dirs).unwrap_or(0)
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

#[cfg(test)]
#[path = "import_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "preview_tests.rs"]
mod preview_tests;
