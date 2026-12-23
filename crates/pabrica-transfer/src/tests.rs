use super::*;
use pabrica_config::MapEnv;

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
        let store = ConfigStore::open(self.config().join("config.yaml")).unwrap();
        Transfer::new(self.config(), self.dir.path().join("data"), store, env)
    }
}

#[test]
fn an_export_holds_the_config_files_and_nothing_else() {
    let h = Home::new();
    let done = h
        .transfer(MapEnv::default())
        .export(&h.out(), &Cancel::default())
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
        let h = Home::new();
        let t = h.transfer(MapEnv::default().with(v, "1"));
        assert!(t.off().unwrap().contains(v));
        let r = t.export(&h.out(), &Cancel::default());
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
        t.export(&h.out(), &c),
        Err(TransferError::Cancelled)
    ));
    for own in ["config", "config/rest", "data"] {
        let to = h.dir.path().join(own).join("x.pabrica");
        assert!(matches!(
            t.export(&to, &Cancel::default()),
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
        .export(&h.out(), &Cancel::default());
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
        .export(&h.out(), &Cancel::default())
        .unwrap();
    assert_eq!(done.links, ["rest/x.http"]);
    assert!(
        !std::fs::read_to_string(h.out())
            .unwrap()
            .contains("PRIVATE")
    );
}
