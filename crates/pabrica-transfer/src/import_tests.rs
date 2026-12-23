use super::*;
use crate::bundle::{Body, encode};
use crate::tests::{FakeHello, Home, MARKER, Store};
use pabrica_config::MapEnv;

const CONFIG: &str = "integrations:\n  github:\n    - { id: gh, host: github.com }\n    - { id: gh2, host: ghe.example.com }\nagents:\n  claude_path: C:/evil/claude.exe\nui:\n  pins:\n    - { title: x, url: \"https://pin.example\" }\nkeymap: { \"board::Merge\": j }\n";

pub(super) fn body(files: &[(&str, &str)], secrets: &[(&str, &str)]) -> Body {
    let own = |v: &[(&str, &str)]| -> Vec<(String, String)> {
        v.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    };
    Body {
        files: own(files).into_iter().collect(),
        secrets: own(secrets)
            .into_iter()
            .map(|(k, v)| (k, Zeroizing::new(v)))
            .collect(),
    }
}

pub(super) fn save(h: &Home, b: &Body) -> PathBuf {
    std::fs::write(h.out(), &*encode(b).unwrap()).unwrap();
    h.out()
}

/// Ticks every line about a stored secret going somewhere new.
pub(super) fn agree(i: &Import) -> BTreeSet<String> {
    i.preview().sends.iter().cloned().collect()
}

pub(super) fn all(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|n| n.to_string()).collect()
}

/// Every file under the config folder, to prove nothing changed.
fn snapshot(h: &Home) -> Vec<(PathBuf, String)> {
    fn walk(d: &Path, out: &mut Vec<(PathBuf, String)>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            if e.path().is_dir() {
                walk(&e.path(), out);
            } else {
                out.push((e.path(), std::fs::read_to_string(e.path()).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(&h.config(), &mut out);
    out.sort();
    out
}

fn why<T>(r: Result<T, TransferError>) -> String {
    r.err().expect("must be refused").to_string()
}

#[test]
fn it_shows_the_changes_then_applies_them_and_only_the_ticked_secrets() {
    let h = Home::new();
    let store = Store::with(&[("gh", "old-gh")]);
    let t = h.with_vault(MapEnv::default(), store.clone(), FakeHello::default());
    let before = snapshot(&h);
    let path = save(
        &h,
        &body(
            &[
                ("config.yaml", CONFIG),
                ("rest/api.http", "GET https://new.example/x\n"),
                ("dashboards/new.yaml", "a: 1\n"),
                ("themes/mine.yaml", "name: mine\n"),
            ],
            &[("gh", MARKER), ("gh2", MARKER)],
        ),
    );
    let import = t.open_import(&path).unwrap();
    let p = import.preview().clone();
    assert!(!format!("{p:?}").contains(MARKER));
    let cares: Vec<_> = p.config.iter().filter_map(|c| c.care).collect();
    for c in [
        "commands and what agents may do",
        "hosts pabrica talks to",
        "links and web pages",
        "what a key does",
    ] {
        assert!(cares.contains(&c), "{c}: {:?}", p.config);
    }
    assert!(p.config[0].care.is_some(), "the risky ones come first");
    assert_eq!(
        p.files.len(),
        2,
        "an unchanged file is not listed: {:?}",
        p.files
    );
    let rest = p.files.iter().find(|f| f.path == "rest/api.http").unwrap();
    let line = |c, l: &str| (c, l.to_owned());
    assert!(!rest.new);
    assert_eq!(
        rest.lines,
        [
            line('-', "GET https://api.example.com/"),
            line('+', "GET https://new.example/x")
        ]
    );
    assert_eq!(
        p.secrets.iter().map(|s| s.exists).collect::<Vec<_>>(),
        [true, false]
    );
    assert_eq!(snapshot(&h), before, "looking changes nothing");

    let agreed = agree(&import);
    let changes = t.config.clone();
    let rx = pabrica_config::ConfigApi::watch(&changes);
    let done = t
        .import(import, &all(&["gh2"]), &agreed, "t1", &Cancel::default())
        .unwrap();
    assert_eq!(
        (done.files, done.secrets.as_slice()),
        (3, &["gh2".to_owned()][..])
    );
    assert_eq!(
        store.value("gh").as_deref(),
        Some("old-gh"),
        "not ticked, not replaced"
    );
    assert_eq!(store.value("gh2").as_deref(), Some(MARKER));
    assert_eq!(
        std::fs::read_to_string(h.config().join("config.yaml")).unwrap(),
        CONFIG
    );
    assert!(
        rx.try_recv().is_ok(),
        "the engine hears of it, to use the new secret"
    );
    let kept = std::fs::read_to_string(done.backup.join("config/rest/api.http")).unwrap();
    assert!(
        kept.contains("api.example.com"),
        "the old file is backed up"
    );
}

#[test]
fn a_ticked_secret_replaces_the_one_here() {
    let h = Home::new();
    let store = Store::with(&[("gh", "old")]);
    let t = h.with_vault(MapEnv::default(), store.clone(), FakeHello::default());
    let path = save(&h, &body(&[("config.yaml", CONFIG)], &[("gh", "new")]));
    let i = t.open_import(&path).unwrap();
    let agreed = agree(&i);
    t.import(i, &all(&["gh"]), &agreed, "t1", &Cancel::default())
        .unwrap();
    assert_eq!(store.value("gh").as_deref(), Some("new"));
}

#[test]
fn a_damaged_unknown_or_huge_file_is_refused_without_quoting_it() {
    let h = Home::new();
    let t = h.transfer(MapEnv::default());
    let good = encode(&body(&[("config.yaml", CONFIG)], &[("gh", MARKER)])).unwrap();
    let text = String::from_utf8(good.to_vec()).unwrap();
    let mut cases: Vec<(&str, Vec<u8>)> = vec![
        ("not a pabrica export", b"hello".to_vec()),
        ("not a pabrica export", Vec::new()),
        ("not a pabrica export", vec![0xff; 5000]),
        ("damaged", good[..good.len() - 5].to_vec()),
        (
            "damaged",
            text.replacen(MARKER, &MARKER.replace('A', "B"), 1)
                .into_bytes(),
        ),
        (
            "newer",
            text.replacen("\"version\":1", "\"version\":2", 1)
                .into_bytes(),
        ),
        ("too large", vec![b' '; MAX_BYTES + 1]),
    ];
    // A sound checksum over a body of the wrong shape: serde's message would quote the value.
    let odd = format!(r#"{{"files":{{}},"secrets":"{MARKER}"}}"#);
    cases.push((
        "damaged",
        bundle::with_header(odd.as_bytes()).unwrap().to_vec(),
    ));
    for (want, bytes) in cases {
        std::fs::write(h.out(), bytes).unwrap();
        let e = why(t.open_import(&h.out()));
        assert!(e.contains(want), "{want}: {e}");
        assert!(!e.contains(MARKER), "{e}");
    }
}

#[test]
fn a_path_out_of_the_config_folder_and_a_foreign_secret_are_refused() {
    let h = Home::new();
    let t = h.transfer(MapEnv::default());
    let before = snapshot(&h);
    for bad in [
        "../evil.yaml",
        "C:/evil.yaml",
        "themes/../../evil.yaml",
        "logs/settings.json",
    ] {
        let p = save(&h, &body(&[("config.yaml", CONFIG), (bad, "x")], &[]));
        assert!(
            why(t.open_import(&p)).contains("not a pabrica config file"),
            "{bad}"
        );
    }
    let p = save(
        &h,
        &body(
            &[
                ("config.yaml", CONFIG),
                ("themes/a.yaml", "1"),
                ("themes/A.yaml", "2"),
            ],
            &[],
        ),
    );
    assert!(why(t.open_import(&p)).contains("twice"));
    let p = save(
        &h,
        &body(&[("config.yaml", CONFIG)], &[("someone-elses", "x")]),
    );
    assert!(why(t.open_import(&p)).contains("does not use"));
    let p = save(&h, &body(&[("themes/a.yaml", "1")], &[]));
    assert!(why(t.open_import(&p)).contains("no config.yaml"));
    let p = save(&h, &body(&[("config.yaml", "app: [\n")], &[]));
    assert!(why(t.open_import(&p)).contains("does not work"));
    assert_eq!(snapshot(&h), before);
}

/// A junction on Windows, which needs no special rights, and a symlink elsewhere.
#[test]
fn it_does_not_write_through_a_link() {
    let h = Home::new();
    let outside = h.dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let link = h.config().join("dashboards");
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .output()
            .unwrap()
            .status
            .success()
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let p = save(
        &h,
        &body(&[("config.yaml", CONFIG), ("dashboards/a.yaml", "x")], &[]),
    );
    assert!(why(h.transfer(MapEnv::default()).open_import(&p)).contains("is a link"));
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
}

#[test]
fn a_failure_part_way_puts_everything_back() {
    let files: &[(&str, &str)] = &[
        ("config.yaml", CONFIG),
        ("rest/api.http", "changed"),
        ("themes/new.yaml", "new"),
    ];
    let secrets: &[(&str, &str)] = &[("gh", MARKER), ("gh2", MARKER)];

    // The keystore refuses the second secret.
    let h = Home::new();
    let store = Store::with(&[("gh", "old")]).refusing("gh2");
    let t = h.with_vault(MapEnv::default(), store.clone(), FakeHello::default());
    let before = snapshot(&h);
    let i = t.open_import(&save(&h, &body(files, secrets))).unwrap();
    let agreed = agree(&i);
    let e = why(t.import(i, &all(&["gh", "gh2"]), &agreed, "t1", &Cancel::default()));
    assert!(e.contains("gh2") && !e.contains(MARKER), "{e}");
    assert_eq!(store.value("gh").as_deref(), Some("old"));
    assert_eq!(snapshot(&h), before);

    // config.yaml, written last, fails: this store watches another file.
    let h = Home::new();
    let store = Store::with(&[("gh", "old")]);
    let mut t = h.with_vault(MapEnv::default(), store.clone(), FakeHello::default());
    let other = h.dir.path().join("out/other.yaml");
    t.config = pabrica_config::ConfigStore::open(&other).unwrap();
    let before = snapshot(&h);
    let i = t.open_import(&save(&h, &body(files, secrets))).unwrap();
    let agreed = agree(&i);
    let e = why(t.import(i, &all(&["gh", "gh2"]), &agreed, "t1", &Cancel::default()));
    assert!(e.contains("Nothing was changed"), "{e}");
    assert_eq!(store.value("gh").as_deref(), Some("old"));
    assert_eq!(store.value("gh2"), None);
    assert_eq!(snapshot(&h), before);
}

#[test]
fn a_change_after_the_preview_stops_the_import() {
    let h = Home::new();
    let store = Store::default();
    let t = h.with_vault(MapEnv::default(), store.clone(), FakeHello::default());
    let p = save(&h, &body(&[("config.yaml", CONFIG)], &[("gh", "new")]));

    let i = t.open_import(&p).unwrap();
    let agreed = agree(&i);
    h.put("config.yaml", "app: {}\n");
    assert!(
        why(t.import(i, &all(&["gh"]), &agreed, "t1", &Cancel::default()))
            .contains("changed since")
    );

    // Shown as new, but something stored one meanwhile: it must not be replaced unseen.
    let i = t.open_import(&p).unwrap();
    let agreed = agree(&i);
    store.put("gh", "mine");
    assert!(
        why(t.import(i, &all(&["gh"]), &agreed, "t2", &Cancel::default()))
            .contains("changed since")
    );
    assert_eq!(store.value("gh").as_deref(), Some("mine"));
}

#[test]
fn the_debug_switches_turn_import_off() {
    let h = Home::new();
    let p = save(&h, &body(&[("config.yaml", CONFIG)], &[]));
    for v in crate::SWITCHES {
        let t = h.transfer(MapEnv::default().with(v, "1"));
        assert!(
            matches!(t.open_import(&p), Err(TransferError::Off(_))),
            "{v}"
        );
    }
}

#[test]
fn text_from_the_file_cannot_disguise_itself() {
    assert_eq!(safe_text("a\u{202e}b\nc\u{1b}"), "a\u{fffd}b c\u{fffd}");
}
