//! The real `OsKeyring` over a fake Windows store, so opening the dialog is seen to read no value.
#![cfg(windows)]

use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use keyring_core::api::{CredentialApi, CredentialStoreApi};
use keyring_core::{Credential, Entry, Error, Result};
use pabrica_config::{ConfigStore, MapEnv, OsKeyring};
use pabrica_transfer::{Cancel, Hello, Presence, Request, Transfer, Vault};

static READS: AtomicUsize = AtomicUsize::new(0);

struct Fake;
struct Cred(String);

impl CredentialStoreApi for Fake {
    fn vendor(&self) -> String {
        "fake".into()
    }
    fn id(&self) -> String {
        "fake".into()
    }
    fn build(&self, _: &str, user: &str, _: Option<&HashMap<&str, &str>>) -> Result<Entry> {
        Ok(Entry::new_with_credential(Arc::new(Cred(user.into()))))
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl CredentialApi for Cred {
    fn set_secret(&self, _: &[u8]) -> Result<()> {
        unreachable!("an export stores nothing")
    }
    fn get_secret(&self) -> Result<Vec<u8>> {
        READS.fetch_add(1, Ordering::SeqCst);
        Ok(b"value".to_vec())
    }
    fn delete_credential(&self) -> Result<()> {
        unreachable!("an export deletes nothing")
    }
    fn get_credential(&self) -> Result<Option<Arc<Credential>>> {
        if self.0 == "gh" {
            Ok(None)
        } else {
            Err(Error::NoEntry)
        }
    }
    fn get_specifiers(&self) -> Option<(String, String)> {
        None
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct Yes;

impl Hello for Yes {
    fn available(&self) -> std::result::Result<(), String> {
        Ok(())
    }
    fn ask(&self, _: Option<isize>, _: &str) -> Presence {
        assert_eq!(
            READS.load(Ordering::SeqCst),
            0,
            "nothing is read before the yes"
        );
        Presence::Verified
    }
}

#[test]
fn no_value_is_read_from_the_windows_keystore_before_hello() {
    // The keyring crate sets the real store once, on first use; replace it after that.
    assert!(keyring::Entry::store_status().is_ok());
    keyring_core::set_default_store(Arc::new(Fake));

    let dir = tempfile::tempdir().unwrap();
    for d in ["config", "data", "out"] {
        std::fs::create_dir(dir.path().join(d)).unwrap();
    }
    let config = dir.path().join("config");
    std::fs::write(
        config.join("config.yaml"),
        "integrations:\n  github:\n    - { id: gh, host: github.com }\n    - { id: gh2, host: ghe.example.com }\n",
    )
    .unwrap();
    let live = ConfigStore::open(config.join("config.yaml")).unwrap();
    let vault = Vault::new(
        OsKeyring {
            service: "pabrica-fake",
        },
        Yes,
    );
    let t = Transfer::new(
        config,
        dir.path().join("data"),
        live,
        MapEnv::default(),
        vault,
    );

    let secrets = t.stored_secrets().unwrap();
    assert_eq!(secrets, ["gh"]);
    assert_eq!(READS.load(Ordering::SeqCst), 0);
    let target = dir.path().join("out/a.pabrica");
    t.export(Request { target, secrets }, None, &Cancel::default())
        .unwrap();
    assert_eq!(READS.load(Ordering::SeqCst), 1);
}
