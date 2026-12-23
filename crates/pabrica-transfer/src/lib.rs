//! Exports the config to one file and imports it back. See `docs/specs/config-and-secrets.md`.
//!
//! The window holds a [`Transfer`] directly. There is no engine command, API method, UI action
//! or CLI command for it, so nothing that talks to the engine or the socket can reach it.
//! Secrets also need a yes from Windows Hello, used up by the one export it was asked for.

mod bundle;
mod files;
mod hello;
mod import;
mod preview;
mod private;
mod vault;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pabrica_config::{ConfigApi as _, ConfigStore, Env};
use pabrica_core::SecretKey;

use bundle::{Body, Secrets};

pub use hello::{Hello, Presence, SystemHello};
pub use import::{Import, Imported};
pub use preview::{FileChange, KeyChange, Preview, SecretChange, name_text};
pub use vault::Vault;

#[derive(Debug, thiserror::Error)]
pub enum TransferError {
    /// Off for this run of the app, and why.
    #[error("{0}")]
    Off(String),
    #[error("Cancelled. Nothing was changed.")]
    Cancelled,
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

/// Debug switches that let a script or the socket act as the window.
const SWITCHES: [&str; 2] = ["PABRICA_E2E_SOCKET_AS_UI", "PABRICA_UI_DEMO"];

/// Set when the dialog closes; checked before anything is written.
#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    fn check(&self) -> Result<(), TransferError> {
        if self.0.load(Ordering::SeqCst) {
            return Err(TransferError::Cancelled);
        }
        Ok(())
    }
}

/// One export: where to, and which secrets go in it.
pub struct Request {
    pub target: PathBuf,
    /// Names from [`Transfer::stored_secrets`]; empty for none, which needs no Windows Hello.
    pub secrets: Vec<String>,
}

/// What an export did, for the dialog and the action log. Never a secret value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exported {
    pub files: usize,
    /// The names of the secrets in it.
    pub secrets: Vec<String>,
    /// Links in the config folder, which are never followed.
    pub links: Vec<String>,
    /// Unfinished exports in that folder, from a pabrica that was cut off, now deleted.
    pub leftovers: usize,
}

pub struct Transfer {
    config_dir: PathBuf,
    data_dir: PathBuf,
    config: ConfigStore,
    env: Box<dyn Env + Send + Sync>,
    vault: Vault,
    /// Why this run may not export, read once at start.
    off: Option<String>,
}

impl Transfer {
    pub fn new(
        config_dir: impl Into<PathBuf>,
        data_dir: impl Into<PathBuf>,
        config: ConfigStore,
        env: impl Env + Send + Sync + 'static,
        vault: Vault,
    ) -> Self {
        let off = SWITCHES.iter().find(|v| env.var(v).is_some()).map(|v| {
            format!("Off, because pabrica was started with the debug switch {v}. Start it without the switch to use this.")
        });
        Self {
            config_dir: config_dir.into(),
            data_dir: data_dir.into(),
            config,
            env: Box::new(env),
            vault,
            off,
        }
    }

    /// Why export is off in this run, if it is.
    pub fn off(&self) -> Option<&str> {
        self.off.as_deref()
    }

    fn check_on(&self) -> Result<(), TransferError> {
        self.off
            .clone()
            .map_or(Ok(()), |w| Err(TransferError::Off(w)))
    }

    /// What to warn about before writing into `target`'s folder.
    pub fn place_warnings(&self, target: &Path) -> Vec<String> {
        files::place_warnings(target.parent().unwrap_or(target), &*self.env)
    }

    /// The names of the secrets pabrica has stored, or why they cannot be exported. Shows no
    /// prompt. Blocks: run it off the window's thread.
    pub fn stored_secrets(&self) -> Result<Vec<String>, TransferError> {
        self.check_on()?;
        self.vault.available().map_err(TransferError::Refused)?;
        let env = if files::through_link(&self.config_dir, files::REST_ENV)? {
            None
        } else {
            std::fs::read_to_string(self.config_dir.join(files::REST_ENV)).ok()
        };
        let mut out = Vec::new();
        for key in files::secret_names(&self.config.current(), env.as_deref()) {
            if self.vault.is_set(&key)? {
                out.push(key.0);
            }
        }
        Ok(out)
    }

    /// Writes the export. With secrets, Windows Hello asks over `window` (an HWND) first, every
    /// time. Blocks until answered: run it off the window's thread.
    pub fn export(
        &self,
        request: Request,
        window: Option<isize>,
        cancel: &Cancel,
    ) -> Result<Exported, TransferError> {
        self.check_on()?;
        let target = request.target.as_path();
        self.check_target(target)?;
        cancel.check()?;
        let allowed = if request.secrets.is_empty() {
            None
        } else {
            let names = request.secrets.iter().cloned().map(SecretKey).collect();
            Some(self.vault.ask(names, target, window)?)
        };
        // The dialog may have closed while Windows Hello was up.
        cancel.check()?;
        let (files, links) = files::collect(&self.config_dir)?;
        self.check_config(&files, &links)?;
        let secrets = match allowed {
            None => Secrets::new(),
            Some(allowed) => {
                let env = files.get(files::REST_ENV).map(String::as_str);
                let ours = files::secret_names(&self.config.current(), env);
                if let Some(n) = request
                    .secrets
                    .iter()
                    .find(|n| !ours.iter().any(|k| k.0 == **n))
                {
                    return Err(TransferError::Refused(format!(
                        "The config no longer uses the secret {n}. Open the export again."
                    )));
                }
                self.vault.read(allowed)?
            }
        };
        let mut done = Exported {
            files: files.len(),
            secrets: request.secrets.clone(),
            links,
            leftovers: 0,
        };
        let body = Body { files, secrets };
        done.leftovers = self.write(target, &body, cancel)?;
        Ok(done)
    }

    fn write(&self, target: &Path, body: &Body, cancel: &Cancel) -> Result<usize, TransferError> {
        let bytes = bundle::encode(body).map_err(TransferError::Refused)?;
        cancel.check()?;
        private::write(target, &bytes, &|| cancel.check().is_ok()).map_err(|e| {
            if e.kind() == std::io::ErrorKind::Interrupted {
                TransferError::Cancelled
            } else {
                TransferError::Refused(format!("Could not write the file: {e}"))
            }
        })
    }

    /// An export without a working `config.yaml` would not import.
    fn check_config(
        &self,
        files: &std::collections::BTreeMap<String, String>,
        links: &[String],
    ) -> Result<(), TransferError> {
        if links.iter().any(|l| l == files::CONFIG) {
            return Err(TransferError::Refused(
                "config.yaml is a link, and pabrica does not follow links here.".into(),
            ));
        }
        if self.config.is_broken() || !files.contains_key(files::CONFIG) {
            return Err(TransferError::Refused(
                "config.yaml does not load. Fix it first, then export.".into(),
            ));
        }
        Ok(())
    }

    /// Not into pabrica's own folders: the daily backup would copy the file.
    fn check_target(&self, target: &Path) -> Result<(), TransferError> {
        let dir = target.parent().unwrap_or(target);
        let dir = std::fs::canonicalize(dir)
            .map_err(|e| TransferError::Refused(format!("Could not use that folder: {e}")))?;
        for own in [&self.config_dir, &self.data_dir] {
            if std::fs::canonicalize(own).is_ok_and(|o| dir.starts_with(o)) {
                return Err(TransferError::Refused(
                    "Choose a folder outside pabrica's own config and data folders.".into(),
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
