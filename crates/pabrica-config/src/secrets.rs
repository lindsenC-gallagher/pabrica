//! Tokens in the OS keystore, with an env-var fallback. Owned by stream S2.

use std::collections::HashMap;
use std::sync::Mutex;

use pabrica_core::SecretKey;

use crate::paths::{Env, SystemEnv};
use crate::profile::{Profile, profile};

/// The normal profile's keystore service; the account name is the [`SecretKey`].
pub const KEYRING_SERVICE: &str = "pabrica";

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("the keystore is unavailable: {0}")]
    Unavailable(String),
    #[error("{0}")]
    Other(String),
}

pub trait SecretStore: Send + Sync {
    fn get(&self, key: &SecretKey) -> Result<Option<String>, SecretError>;
    fn set(&self, key: &SecretKey, value: &str) -> Result<(), SecretError>;
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError>;

    /// Whether a secret is stored, for `secret.status`; never exposes the value.
    fn is_set(&self, key: &SecretKey) -> Result<bool, SecretError> {
        Ok(self.get(key)?.is_some())
    }
}

/// The variable read when the keystore cannot help: `github:github.com` -> `PABRICA_SECRET_GITHUB_GITHUB_COM`.
pub fn secret_env_var(key: &SecretKey) -> String {
    let id: String = key
        .0
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("PABRICA_SECRET_{id}")
}

/// The OS keystore: Windows Credential Manager, macOS Keychain or the Linux Secret Service.
/// Each profile has its own service, so demo tokens never touch the real ones.
#[derive(Clone, Copy, Debug)]
pub struct OsKeyring {
    pub service: &'static str,
}

impl OsKeyring {
    pub fn for_profile(p: Profile) -> Self {
        Self {
            service: p.keyring_service(),
        }
    }

    fn entry(&self, key: &SecretKey) -> Result<keyring::Entry, SecretError> {
        keyring::Entry::new(self.service, &key.0).map_err(map_keyring)
    }
}

impl Default for OsKeyring {
    /// The process profile's service.
    fn default() -> Self {
        Self::for_profile(profile())
    }
}

fn map_keyring(e: keyring::Error) -> SecretError {
    use keyring::Error as E;
    match e {
        E::NoDefaultStore | E::NoStorageAccess(_) | E::PlatformFailure(_) => {
            SecretError::Unavailable(e.to_string())
        }
        e => SecretError::Other(e.to_string()),
    }
}

impl SecretStore for OsKeyring {
    fn get(&self, key: &SecretKey) -> Result<Option<String>, SecretError> {
        match self.entry(key)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(map_keyring(e)),
        }
    }

    fn set(&self, key: &SecretKey, value: &str) -> Result<(), SecretError> {
        self.entry(key)?.set_password(value).map_err(map_keyring)
    }

    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        match self.entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(map_keyring(e)),
        }
    }

    /// Windows has no call that finds an entry without its value. This one never copies the
    /// value out, and the keyring crate wipes Windows' own copy at once.
    fn is_set(&self, key: &SecretKey) -> Result<bool, SecretError> {
        match self.entry(key)?.inner.get_credential() {
            Ok(_) => Ok(true),
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(e) => Err(map_keyring(e)),
        }
    }
}

/// Reads `PABRICA_SECRET_<ID>` when the inner store has no value or is unavailable.
/// Writes go only to the inner store; nothing is ever written to disk.
pub struct EnvFallback<S, E> {
    pub inner: S,
    pub env: E,
}

impl<S: SecretStore, E: Env + Send + Sync> SecretStore for EnvFallback<S, E> {
    fn get(&self, key: &SecretKey) -> Result<Option<String>, SecretError> {
        let from_env = || self.env.var(&secret_env_var(key)).filter(|v| !v.is_empty());
        match self.inner.get(key) {
            Ok(Some(v)) => Ok(Some(v)),
            Ok(None) => Ok(from_env()),
            Err(SecretError::Unavailable(m)) => match from_env() {
                Some(v) => Ok(Some(v)),
                None => Err(SecretError::Unavailable(m)),
            },
            Err(e) => Err(e),
        }
    }

    fn set(&self, key: &SecretKey, value: &str) -> Result<(), SecretError> {
        self.inner.set(key, value)
    }

    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        self.inner.delete(key)
    }
}

/// The store the app uses: the process profile's OS keystore with the env-var fallback.
pub fn system_secret_store() -> EnvFallback<OsKeyring, SystemEnv> {
    EnvFallback {
        inner: OsKeyring::default(),
        env: SystemEnv,
    }
}

/// An in-memory store for tests.
#[derive(Debug, Default)]
pub struct MemorySecretStore {
    values: Mutex<HashMap<SecretKey, String>>,
}

impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl SecretStore for MemorySecretStore {
    fn get(&self, key: &SecretKey) -> Result<Option<String>, SecretError> {
        Ok(self.lock().get(key).cloned())
    }

    fn set(&self, key: &SecretKey, value: &str) -> Result<(), SecretError> {
        self.lock().insert(key.clone(), value.to_owned());
        Ok(())
    }

    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        self.lock().remove(key);
        Ok(())
    }
}

impl MemorySecretStore {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<SecretKey, String>> {
        self.values.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::MapEnv;

    struct Broken;
    impl SecretStore for Broken {
        fn get(&self, _: &SecretKey) -> Result<Option<String>, SecretError> {
            Err(SecretError::Unavailable("no dbus".into()))
        }
        fn set(&self, _: &SecretKey, _: &str) -> Result<(), SecretError> {
            Err(SecretError::Unavailable("no dbus".into()))
        }
        fn delete(&self, _: &SecretKey) -> Result<(), SecretError> {
            Err(SecretError::Unavailable("no dbus".into()))
        }
    }

    fn key() -> SecretKey {
        SecretKey("github:github.com".into())
    }

    #[test]
    fn env_var_names() {
        assert_eq!(secret_env_var(&key()), "PABRICA_SECRET_GITHUB_GITHUB_COM");
        assert_eq!(
            secret_env_var(&"ado:work".into()),
            "PABRICA_SECRET_ADO_WORK"
        );
    }

    #[test]
    fn memory_store_round_trip() {
        let s = MemorySecretStore::new();
        assert_eq!(s.get(&key()).unwrap(), None);
        s.set(&key(), "tok").unwrap();
        assert_eq!(s.get(&key()).unwrap().as_deref(), Some("tok"));
        assert!(s.is_set(&key()).unwrap());
        s.delete(&key()).unwrap();
        assert!(!s.is_set(&key()).unwrap());
    }

    #[test]
    fn env_fallback_when_missing_or_unavailable() {
        let env = MapEnv::default().with("PABRICA_SECRET_GITHUB_GITHUB_COM", "from-env");
        let s = EnvFallback {
            inner: MemorySecretStore::new(),
            env: env.clone(),
        };
        assert_eq!(s.get(&key()).unwrap().as_deref(), Some("from-env"));
        s.set(&key(), "stored").unwrap();
        assert_eq!(s.get(&key()).unwrap().as_deref(), Some("stored"));

        let s = EnvFallback { inner: Broken, env };
        assert_eq!(s.get(&key()).unwrap().as_deref(), Some("from-env"));
        assert!(matches!(
            s.set(&key(), "x"),
            Err(SecretError::Unavailable(_))
        ));
        let s = EnvFallback {
            inner: Broken,
            env: MapEnv::default(),
        };
        assert!(matches!(s.get(&key()), Err(SecretError::Unavailable(_))));
    }

    /// Touches the real OS keystore; run with `cargo test -p pabrica-config -- --ignored`.
    #[test]
    #[ignore]
    fn real_keystore_round_trip() {
        let k = SecretKey("pabrica-test:ignored-test".into());
        let s = OsKeyring::for_profile(Profile::Normal);
        s.set(&k, "secret-value").unwrap();
        assert_eq!(s.get(&k).unwrap().as_deref(), Some("secret-value"));
        s.delete(&k).unwrap();
        assert_eq!(s.get(&k).unwrap(), None);
    }
}
