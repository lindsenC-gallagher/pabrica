//! The only code here that reads a secret value. An export must pass Windows Hello to get one.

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
        file: &str,
        window: Option<isize>,
    ) -> Result<Allowed, TransferError> {
        let n = names.len();
        let s = if n == 1 { "" } else { "s" };
        let message = format!("pabrica wants to export {n} secret{s}, readable, to {file}");
        match self.hello.ask(window, &message) {
            Presence::Verified => Ok(Allowed(names)),
            p => Err(TransferError::Refused(format!(
                "{} Nothing was written.",
                p.why_not()
            ))),
        }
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

/// Names the entry, never its value: a decoding error can quote the data it could not read.
fn keystore(key: &SecretKey, e: &SecretError) -> TransferError {
    let why = match e {
        SecretError::Unavailable(m) => m.as_str(),
        SecretError::Other(_) => "it refused the entry",
    };
    TransferError::Refused(format!("The keystore failed on {}: {why}", key.0))
}
