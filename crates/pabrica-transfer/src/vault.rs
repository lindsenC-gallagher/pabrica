//! The only code here that reads a stored secret. An export must pass Windows Hello to get one;
//! an import only keeps what it replaces until it has finished.

use std::path::Path;

use pabrica_config::{SecretError, SecretStore};
use pabrica_core::SecretKey;
use zeroize::Zeroizing;

use crate::TransferError;
use crate::bundle::Secrets;
use crate::hello::{Hello, Presence};

/// pabrica's own keystore entries behind Windows Hello. Both fields stay private to this file.
pub struct Vault {
    store: Box<dyn SecretStore>,
    hello: Box<dyn Hello>,
}

/// One yes, for these names only. Only [`Vault::ask`] makes one, and reading uses it up.
#[must_use]
pub(crate) struct Allowed(Vec<SecretKey>);

/// What an import replaced, kept only until it has finished. The values stay in this file.
#[derive(Default)]
#[must_use]
pub(crate) struct Replaced(Vec<(SecretKey, Option<Zeroizing<String>>)>);

impl Vault {
    /// `store` must hold pabrica's entries only, such as `OsKeyring`.
    pub fn new(store: impl SecretStore + 'static, hello: impl Hello + 'static) -> Self {
        Self {
            store: Box::new(store),
            hello: Box::new(hello),
        }
    }

    pub(crate) fn available(&self) -> Result<(), String> {
        self.hello.available()
    }

    pub(crate) fn is_set(&self, key: &SecretKey) -> Result<bool, TransferError> {
        self.store.is_set(key).map_err(|e| keystore(key, &e))
    }

    /// Shows Windows Hello for this export. Anything but a clear yes is an error.
    pub(crate) fn ask(
        &self,
        names: Vec<SecretKey>,
        target: &Path,
        window: Option<isize>,
    ) -> Result<Allowed, TransferError> {
        let n = names.len();
        let s = if n == 1 { "" } else { "s" };
        let file = shorten(&target.file_name().unwrap_or_default().to_string_lossy());
        let folder = shorten(&target.parent().unwrap_or(target).to_string_lossy());
        let message =
            format!("pabrica wants to export {n} secret{s}, readable, to {file} in {folder}");
        match self.hello.ask(window, &message) {
            Presence::Verified => Ok(Allowed(names)),
            p => Err(TransferError::Refused(format!(
                "{} Nothing was written.",
                p.why_not()
            ))),
        }
    }

    /// Stores each value, all or none, and hands back what was there before.
    pub(crate) fn put(
        &self,
        values: Vec<(SecretKey, Zeroizing<String>)>,
    ) -> Result<Replaced, TransferError> {
        let mut done = Replaced::default();
        for (key, value) in values {
            let r = self.store.get(&key).and_then(|old| {
                done.0.push((key.clone(), old.map(Zeroizing::new)));
                self.store.set(&key, &value)
            });
            if let Err(e) = r {
                let why = keystore(&key, &e);
                let stuck = self.undo(done);
                return Err(if stuck.is_empty() {
                    TransferError::Refused(format!("{why}. Nothing was changed."))
                } else {
                    TransferError::Refused(format!(
                        "{why}. These secrets could not be put back: {}.",
                        stuck.join(", ")
                    ))
                });
            }
        }
        Ok(done)
    }

    /// Puts back what `put` replaced. Returns the names it could not.
    pub(crate) fn undo(&self, replaced: Replaced) -> Vec<String> {
        let mut stuck = Vec::new();
        for (key, old) in replaced.0.into_iter().rev() {
            let r = match &old {
                Some(v) => self.store.set(&key, v),
                None => self.store.delete(&key),
            };
            if r.is_err() {
                stuck.push(key.0);
            }
        }
        stuck
    }

    pub(crate) fn read(&self, allowed: Allowed) -> Result<Secrets, TransferError> {
        let mut out = Secrets::new();
        for key in allowed.0 {
            let value = self.store.get(&key).map_err(|e| keystore(&key, &e))?;
            let value = value.map(Zeroizing::new).ok_or_else(|| {
                TransferError::Refused(format!(
                    "The secret {} is no longer in the keystore.",
                    key.0
                ))
            })?;
            out.insert(key.0, value);
        }
        Ok(out)
    }
}

/// Keeps both ends of a long path: the drive and the last folders say most.
fn shorten(s: &str) -> String {
    const ENDS: (usize, usize) = (25, 50);
    let c: Vec<char> = crate::preview::safe_text(s).chars().collect();
    if c.len() <= ENDS.0 + ENDS.1 + 3 {
        return c.into_iter().collect();
    }
    let part = |c: &[char]| c.iter().collect::<String>();
    format!("{}...{}", part(&c[..ENDS.0]), part(&c[c.len() - ENDS.1..]))
}

/// Names the entry, never its value: a decoding error can quote the data it could not read.
fn keystore(key: &SecretKey, e: &SecretError) -> TransferError {
    let why = match e {
        SecretError::Unavailable(m) => m.as_str(),
        SecretError::Other(_) => "it refused the entry",
    };
    TransferError::Refused(format!("The keystore failed on {}: {why}", key.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_folder_keeps_its_drive_and_last_folders() {
        assert_eq!(shorten("C:\\out"), "C:\\out");
        let long = format!("D:\\start\\{}\\last\\place", "x".repeat(300));
        let s = shorten(&long);
        assert_eq!(s.chars().count(), 78);
        assert!(
            s.starts_with("D:\\start\\") && s.ends_with("\\last\\place"),
            "{s}"
        );
    }
}
