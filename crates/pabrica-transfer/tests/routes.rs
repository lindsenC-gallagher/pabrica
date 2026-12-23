//! Export and import have no route but the window: no API method, and no engine or API code that
//! could call them.

use pabrica_core::Command;

fn crates_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

#[test]
fn only_the_window_and_the_app_depend_on_this_crate() {
    let users: Vec<String> = std::fs::read_dir(crates_dir())
        .unwrap()
        .flatten()
        .filter(|e| {
            std::fs::read_to_string(e.path().join("Cargo.toml")).is_ok_and(|t| {
                t.contains("pabrica-transfer") && !t.contains("name = \"pabrica-transfer\"")
            })
        })
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        users,
        ["pabrica-ui"],
        "the engine, API and agents must not reach it"
    );
}

/// The socket, `pabrica api`, agents, Ask Claude and the browser extension all send `Command`s.
#[test]
fn no_api_method_exports_imports_or_reads_a_secret() {
    for m in Command::METHODS {
        for word in [
            "export",
            "import",
            "transfer",
            "hello",
            "secret.get",
            "secret.read",
        ] {
            assert!(!m.name.contains(word), "{} looks like a way in", m.name);
        }
    }
    for name in [
        "config.export",
        "config.import",
        "secret.get",
        "secret.export",
    ] {
        assert!(Command::from_method(name, serde_json::Value::Null).is_err());
    }
}
