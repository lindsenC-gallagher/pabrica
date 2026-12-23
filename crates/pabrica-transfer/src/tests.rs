use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;

use pabrica_config::{MapEnv, SecretError, SecretStore};

use super::*;

/// A value to look for everywhere it must not be.
pub(crate) const MARKER: &str = "sk-MARKER-A7f3-never-show-me";

/// A keystore in memory that counts the values read. Clones share it.
#[derive(Clone, Default)]
pub(crate) struct Store {
    values: Arc<Mutex<BTreeMap<String, String>>>,
    pub reads: Arc<AtomicUsize>,
    refuse: Option<&'static str>,
}

impl Store {
    pub fn with(v: &[(&str, &str)]) -> Self {
        let s = Self::default();
        v.iter().for_each(|(k, v)| s.put(k, v));
        s
    }

    pub fn refusing(mut self, key: &'static str) -> Self {
        self.refuse = Some(key);
        self
    }

    pub fn put(&self, k: &str, v: &str) {
        self.values.lock().unwrap().insert(k.into(), v.into());
    }

    pub fn value(&self, k: &str) -> Option<String> {
        self.values.lock().unwrap().get(k).cloned()
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl SecretStore for Store {
    fn get(&self, k: &SecretKey) -> Result<Option<String>, SecretError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.value(&k.0))
    }

    fn set(&self, k: &SecretKey, v: &str) -> Result<(), SecretError> {
        if self.refuse == Some(k.0.as_str()) {
            // A careless keystore error that quotes the value.
            return Err(SecretError::Other(format!("cannot store {v}")));
        }
        self.put(&k.0, v);
        Ok(())
    }

    fn delete(&self, k: &SecretKey) -> Result<(), SecretError> {
        self.values.lock().unwrap().remove(&k.0);
        Ok(())
    }

    fn is_set(&self, k: &SecretKey) -> Result<bool, SecretError> {
        Ok(self.value(&k.0).is_some())
    }
}

/// Never a real prompt: gives `answer` and keeps what it was asked.
#[derive(Clone)]
pub(crate) struct FakeHello {
    pub answer: Presence,
    pub asked: Arc<Mutex<Vec<String>>>,
    /// Cancelled while the prompt is up, as closing the dialog does.
    pub closes: Option<Cancel>,
}

impl Default for FakeHello {
    fn default() -> Self {
        Self {
            answer: Presence::Verified,
            asked: Default::default(),
            closes: None,
        }
    }
}

impl Hello for FakeHello {
    fn available(&self) -> Result<(), String> {
        Ok(())
    }

    fn ask(&self, _: Option<isize>, message: &str) -> Presence {
        self.asked.lock().unwrap().push(message.into());
        if let Some(c) = &self.closes {
            c.cancel();
        }
        self.answer
    }
}

pub(crate) struct Home {
    pub dir: tempfile::TempDir,
}

impl Home {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for d in ["config/themes", "config/rest", "config/logs", "data", "out"] {
            std::fs::create_dir_all(dir.path().join(d)).unwrap();
        }
        let h = Self { dir };
        h.put("config.yaml", "app:\n  theme: pabrica-dark\n");
        h.put("themes/mine.yaml", "name: mine\n");
        h.put("rest/api.http", "GET https://api.example.com/\n");
        h.put("logs/settings.json", "{}");
        h.put("config.yaml.bak", "old: 1\n");
        h
    }

    pub fn config(&self) -> PathBuf {
        self.dir.path().join("config")
    }

    pub fn put(&self, name: &str, text: &str) {
        std::fs::write(self.config().join(name), text).unwrap();
    }

    pub fn out(&self) -> PathBuf {
        self.dir.path().join("out").join("me.pabrica")
    }

    pub fn left_in_out(&self) -> usize {
        std::fs::read_dir(self.dir.path().join("out"))
            .unwrap()
            .count()
    }

    pub fn transfer(&self, env: MapEnv) -> Transfer {
        self.with_vault(env, Store::default(), FakeHello::default())
    }

    pub fn with_vault(&self, env: MapEnv, store: Store, hello: FakeHello) -> Transfer {
        let config = ConfigStore::open(self.config().join("config.yaml")).unwrap();
        let data = self.dir.path().join("data");
        Transfer::new(self.config(), data, config, env, Vault::new(store, hello))
    }

    /// The export of `secrets` to [`Home::out`].
    fn request(&self, secrets: &[&str]) -> Request {
        Request {
            target: self.out(),
            secrets: secrets.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// A config with two accounts, two stored secrets and one entry that is not pabrica's.
    fn with_secrets() -> (Self, Store) {
        let h = Self::new();
        h.put(
            "config.yaml",
            "integrations:\n  github:\n    - { id: gh, host: github.com }\n    - { id: gh2, host: ghe.example.com }\n",
        );
        h.put(
            "rest/http-client.env.json",
            r#"{ "dev": { "token": { "keystore": "rest:dev" } } }"#,
        );
        let store = Store::with(&[("gh", MARKER), ("rest:dev", MARKER), ("other-app", MARKER)]);
        (h, store)
    }
}

#[test]
fn an_export_holds_the_config_files_and_nothing_else() {
    let h = Home::new();
    let done = h
        .transfer(MapEnv::default())
        .export(h.request(&[]), None, &Cancel::default())
        .unwrap();
    assert_eq!(done.files, 3);
    let text = std::fs::read_to_string(h.out()).unwrap();
    let (header, body) = text.split_once('\n').unwrap();
    assert!(header.contains(r#""version":1"#), "{header}");
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    let names: Vec<_> = body["files"].as_object().unwrap().keys().collect();
    assert_eq!(names, ["config.yaml", "rest/api.http", "themes/mine.yaml"]);
    assert!(body.get("secrets").is_none());
}

#[test]
fn the_debug_switches_turn_it_off() {
    for v in ["PABRICA_E2E_SOCKET_AS_UI", "PABRICA_UI_DEMO"] {
        let (h, store) = Home::with_secrets();
        let hello = FakeHello::default();
        let t = h.with_vault(MapEnv::default().with(v, "1"), store.clone(), hello.clone());
        assert!(t.off().unwrap().contains(v));
        let r = t.export(h.request(&["gh"]), None, &Cancel::default());
        assert!(matches!(r, Err(TransferError::Off(_))), "{v}");
        assert!(t.stored_secrets().is_err());
        assert!(hello.asked.lock().unwrap().is_empty(), "no prompt either");
        assert_eq!(store.reads(), 0);
        let r = t.export(h.request(&[]), None, &Cancel::default());
        assert!(matches!(r, Err(TransferError::Off(_))), "{v}");
        assert_eq!(h.left_in_out(), 0);
    }
}

#[test]
fn a_closed_dialog_or_a_bad_place_writes_nothing() {
    let h = Home::new();
    let t = h.transfer(MapEnv::default());
    let c = Cancel::default();
    c.cancel();
    assert!(matches!(
        t.export(h.request(&[]), None, &c),
        Err(TransferError::Cancelled)
    ));
    for own in ["config", "config/rest", "data"] {
        let to = h.dir.path().join(own).join("x.pabrica");
        assert!(matches!(
            t.export(
                Request {
                    target: to.clone(),
                    secrets: vec![]
                },
                None,
                &Cancel::default()
            ),
            Err(TransferError::Refused(_))
        ));
        assert!(!to.exists());
    }
    assert_eq!(h.left_in_out(), 0);
}

#[test]
fn a_broken_config_is_not_exported() {
    let h = Home::new();
    h.put("config.yaml", "app: [\n");
    let r = h
        .transfer(MapEnv::default())
        .export(h.request(&[]), None, &Cancel::default());
    assert!(matches!(r, Err(TransferError::Refused(_))));
}

#[cfg(unix)]
#[test]
fn a_link_is_left_out_and_named() {
    let h = Home::new();
    let secret = h.dir.path().join("id_rsa");
    std::fs::write(&secret, "PRIVATE").unwrap();
    std::os::unix::fs::symlink(&secret, h.config().join("rest/x.http")).unwrap();
    let done = h
        .transfer(MapEnv::default())
        .export(h.request(&[]), None, &Cancel::default())
        .unwrap();
    assert_eq!(done.links, ["rest/x.http"]);
    assert!(
        !std::fs::read_to_string(h.out())
            .unwrap()
            .contains("PRIVATE")
    );
}

#[test]
fn only_pabricas_own_stored_secrets_are_listed_and_by_name() {
    let (h, store) = Home::with_secrets();
    let t = h.with_vault(MapEnv::default(), store.clone(), FakeHello::default());
    assert_eq!(t.stored_secrets().unwrap(), ["gh", "rest:dev"]);
    assert_eq!(store.reads(), 0);
    // Asked for by name, another entry is still refused.
    let e = t.export(h.request(&["other-app"]), None, &Cancel::default());
    assert!(e.unwrap_err().to_string().contains("no longer uses"));
    assert_eq!((store.reads(), h.left_in_out()), (0, 0));
}

#[test]
fn each_export_with_secrets_asks_once_and_one_without_does_not() {
    let (h, store) = Home::with_secrets();
    let hello = FakeHello::default();
    let t = h.with_vault(MapEnv::default(), store.clone(), hello.clone());
    t.export(h.request(&[]), None, &Cancel::default()).unwrap();
    assert!(hello.asked.lock().unwrap().is_empty());
    assert_eq!(store.reads(), 0);
    for n in 1..=2 {
        let done = t
            .export(h.request(&["gh"]), None, &Cancel::default())
            .unwrap();
        assert_eq!(hello.asked.lock().unwrap().len(), n, "a yes is not kept");
        assert_eq!(done.secrets, ["gh"]);
        assert!(!format!("{done:?}").contains(MARKER));
    }
    let asked = hello.asked.lock().unwrap()[0].clone();
    assert!(
        asked.starts_with("pabrica wants to export 1 secret, readable, to me.pabrica in "),
        "{asked}"
    );
    assert!(asked.ends_with("out"), "the folder too: {asked}");
    assert_eq!(store.reads(), 2, "only the secret asked for");
    let text = std::fs::read_to_string(h.out()).unwrap();
    assert_eq!(text.matches(MARKER).count(), 1);
}

#[test]
fn any_answer_but_verified_reads_and_writes_nothing() {
    use Presence::*;
    for answer in [
        NoDevice,
        NotSetUp,
        Policy,
        Busy,
        TooManyTries,
        Cancelled,
        Unclear,
    ] {
        let (h, store) = Home::with_secrets();
        let hello = FakeHello {
            answer,
            ..Default::default()
        };
        let t = h.with_vault(MapEnv::default(), store.clone(), hello);
        let e = t
            .export(h.request(&["gh"]), None, &Cancel::default())
            .unwrap_err();
        assert!(e.to_string().contains(answer.why_not()), "{e}");
        assert_eq!((store.reads(), h.left_in_out()), (0, 0), "{answer:?}");
    }
}

#[test]
fn a_dialog_closed_while_hello_is_up_exports_nothing_even_after_a_yes() {
    let (h, store) = Home::with_secrets();
    let cancel = Cancel::default();
    let hello = FakeHello {
        closes: Some(cancel.clone()),
        ..Default::default()
    };
    let t = h.with_vault(MapEnv::default(), store.clone(), hello);
    let r = t.export(h.request(&["gh"]), None, &cancel);
    assert!(matches!(r, Err(TransferError::Cancelled)));
    assert_eq!((store.reads(), h.left_in_out()), (0, 0));
}

#[test]
fn a_regions_prometheus_token_is_exported_too() {
    let h = Home::new();
    h.put(
        "config.yaml",
        "devops: { environments: [{ name: prod, regions: [{ name: AU }] }] }\n",
    );
    let store = Store::with(&[("prometheus:prod/AU", MARKER)]);
    let t = h.with_vault(MapEnv::default(), store, FakeHello::default());
    assert_eq!(t.stored_secrets().unwrap(), ["prometheus:prod/AU"]);
    let request = h.request(&["prometheus:prod/AU"]);
    t.export(request, None, &Cancel::default()).unwrap();
    assert!(std::fs::read_to_string(h.out()).unwrap().contains(MARKER));
}
