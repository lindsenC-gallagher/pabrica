//! Exports the config to one file. See `docs/specs/config-and-secrets.md`.
//!
//! The window holds a [`Transfer`] directly. There is no engine command, API method, UI action
//! or CLI command for it, so nothing that talks to the engine or the socket can reach it.

mod bundle;
mod files;
mod private;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pabrica_config::{ConfigStore, Env};

use bundle::Body;

#[derive(Debug, thiserror::Error)]
pub enum TransferError {
    /// Off for this run of the app, and why.
    #[error("{0}")]
    Off(String),
    #[error("Cancelled. Nothing was written.")]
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

/// What an export did, for the dialog and the action log. Never a secret value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exported {
    pub files: usize,
    /// Links in the config folder, which are never followed.
    pub links: Vec<String>,
}

pub struct Transfer {
    config_dir: PathBuf,
    data_dir: PathBuf,
    config: ConfigStore,
    env: Box<dyn Env + Send + Sync>,
    /// Why this run may not export, read once at start.
    off: Option<String>,
}

impl Transfer {
    pub fn new(
        config_dir: impl Into<PathBuf>,
        data_dir: impl Into<PathBuf>,
        config: ConfigStore,
        env: impl Env + Send + Sync + 'static,
    ) -> Self {
        let off = SWITCHES.iter().find(|v| env.var(v).is_some()).map(|v| {
            format!("Off, because pabrica was started with the debug switch {v}. Start it without the switch to use this.")
        });
        Self {
            config_dir: config_dir.into(),
            data_dir: data_dir.into(),
            config,
            env: Box::new(env),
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

    /// Writes the export to `target`. Blocks: run it off the window's thread.
    pub fn export(&self, target: &Path, cancel: &Cancel) -> Result<Exported, TransferError> {
        self.check_on()?;
        self.check_target(target)?;
        let (files, links) = files::collect(&self.config_dir)?;
        self.check_config(&files, &links)?;
        let done = Exported {
            files: files.len(),
            links,
        };
        let body = Body {
            files,
            ..Default::default()
        };
        self.write(target, &body, cancel)?;
        Ok(done)
    }

    fn write(&self, target: &Path, body: &Body, cancel: &Cancel) -> Result<(), TransferError> {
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
