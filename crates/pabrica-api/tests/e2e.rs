//! End to end over a real local socket: server on `FakeEngine`, blocking client and CLI.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use pabrica_api::{ApiArgs, ApiClient, ApiError, run_cli_on, spawn_server};
use pabrica_core::fixtures::{FakeEngine, examples};
use pabrica_core::{Command, ErrorCode};
use serde_json::{Value, json};

/// A socket nobody else uses: a pipe name on Windows, a path in a temp dir elsewhere.
struct Sock {
    name: String,
    _dir: tempfile::TempDir,
}

fn sock() -> Sock {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = tempfile::tempdir().expect("temp dir");
    let n = N.fetch_add(1, Ordering::SeqCst);
    let name = if cfg!(windows) {
        format!("pabrica-test-{}-{n}", std::process::id())
    } else {
        dir.path()
            .join(format!("api{n}.sock"))
            .to_string_lossy()
            .into_owned()
    };
    Sock { name, _dir: dir }
}

fn serve() -> Sock {
    let s = sock();
    spawn_server(FakeEngine::start(), &s.name).expect("server starts");
    s
}

fn connect(s: &Sock) -> ApiClient {
    ApiClient::connect(&s.name).expect("connects")
}

fn cli(s: &Sock, args: &[&str], stdin: &str) -> (i32, String, String) {
    let pretty = args.contains(&"--pretty");
    let list = args.contains(&"--list");
    let mut pos = args
        .iter()
        .filter(|a| !a.starts_with("--"))
        .map(|a| (*a).to_owned());
    let a = ApiArgs {
        method: pos.next(),
        params: pos.next(),
        list,
        pretty,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_cli_on(a, &s.name, &mut stdin.as_bytes(), &mut out, &mut err);
    (
        code,
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    )
}

#[test]
fn round_trip() {
    let s = serve();
    let mut c = connect(&s);
    let v = c.call("version", Value::Null).unwrap();
    assert_eq!(v["protocol"], json!(pabrica_core::PROTOCOL_VERSION));

    let created = c
        .call(
            "row.create",
            json!({"kind": "bug", "title": "Crash on empty config"}),
        )
        .unwrap();
    let id = created["id"].as_str().unwrap().to_owned();
    let row = c.call("row.get", json!({ "id": id })).unwrap();
    assert!(row.to_string().contains("Crash on empty config"));

    let board = c.call("board.get", json!({})).unwrap();
    assert!(board.to_string().contains(&id));
}

#[test]
fn every_method_is_reachable_by_name() {
    let s = serve();
    let mut c = connect(&s);
    for cmd in examples() {
        if matches!(cmd, Command::EventsSubscribe { .. }) {
            continue; // switches the connection to streaming; covered below
        }
        let v = serde_json::to_value(&cmd).unwrap();
        let params = v.get("params").cloned().unwrap_or_default();
        let r = c.request(cmd.method(), params).unwrap();
        if let Some(e) = r.error {
            assert!(
                !matches!(e.code, ErrorCode::UnknownMethod | ErrorCode::InvalidParams),
                "{} was not understood: {}",
                cmd.method(),
                e.message
            );
        }
    }
}

#[test]
fn merge_confirm_and_permissions_are_refused_on_the_socket() {
    let s = serve();
    let mut c = connect(&s);
    let ui_only: Vec<Command> = examples().into_iter().filter(Command::ui_only).collect();
    let window_only = Command::METHODS
        .iter()
        .filter(|m| m.access == pabrica_core::Access::WindowOnly);
    assert_eq!(ui_only.len(), window_only.count());
    for cmd in ui_only {
        let v = serde_json::to_value(&cmd).unwrap();
        let params = v.get("params").cloned().unwrap_or_default();
        let r = c.request(cmd.method(), params).unwrap();
        assert_eq!(
            r.error.unwrap().code,
            ErrorCode::Forbidden,
            "{}",
            cmd.method()
        );
    }
}

#[test]
fn bad_requests_get_typed_errors_and_keep_the_connection() {
    let s = serve();
    let mut c = connect(&s);

    c.send_raw(b"{not json\n").unwrap();
    assert_eq!(
        c.read_response().unwrap().error.unwrap().code,
        ErrorCode::InvalidParams
    );

    let r = c.request("no.such", Value::Null).unwrap();
    assert_eq!(r.error.unwrap().code, ErrorCode::UnknownMethod);

    let r = c.request("row.get", json!({"wrong": 1})).unwrap();
    assert_eq!(r.error.unwrap().code, ErrorCode::InvalidParams);

    match c.call("row.get", json!({"id": "row_missing"})) {
        Err(ApiError::Remote(code, _)) => assert_eq!(code, ErrorCode::NotFound),
        other => panic!("expected not_found, got {other:?}"),
    }

    assert!(
        c.call("version", Value::Null).is_ok(),
        "connection still open"
    );
}

#[test]
fn not_running_is_exit_code_2() {
    let s = sock();
    assert!(matches!(
        ApiClient::connect(&s.name),
        Err(ApiError::NotRunning(_))
    ));
    let (code, _, err) = cli(&s, &["version"], "");
    assert_eq!(code, 2);
    assert!(err.contains("not running"), "{err}");
}

#[test]
fn a_second_server_on_the_same_socket_is_refused() {
    let s = serve();
    match spawn_server(FakeEngine::start(), &s.name) {
        Err(ApiError::AlreadyRunning(_)) => {}
        other => panic!("expected AlreadyRunning, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn subscribe_streams_events() {
    let s = serve();
    let (tx, rx) = mpsc::channel();
    let name = s.name.clone();
    let (ready_tx, ready_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let c = ApiClient::connect(&name).unwrap();
        let events = c
            .stream("events.subscribe", json!({"topics": ["board"]}))
            .unwrap();
        ready_tx.send(()).unwrap();
        for ev in events {
            if tx.send(ev).is_err() {
                break;
            }
        }
    });
    ready_rx.recv_timeout(Duration::from_secs(10)).unwrap();

    let mut c = connect(&s);
    c.call("row.create", json!({"kind": "bug", "title": "Watch me"}))
        .unwrap();
    let ev = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("an event arrives");
    assert_eq!(ev["type"], "changed");
    assert_eq!(ev["topic"], "board");
}

#[test]
fn a_slow_subscriber_never_stalls_the_engine() {
    let s = serve();
    // Subscribes and then never reads.
    let stalled = connect(&s).stream("events.subscribe", json!({})).unwrap();

    let (done_tx, done_rx) = mpsc::channel();
    let name = s.name.clone();
    std::thread::spawn(move || {
        let mut c = ApiClient::connect(&name).unwrap();
        for i in 0..3000 {
            c.call(
                "row.create",
                json!({"kind": "personal", "title": format!("r{i}")}),
            )
            .unwrap();
        }
        done_tx.send(()).unwrap();
    });
    done_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("writes finish while a subscriber is stuck");
    drop(stalled);
}

#[test]
fn cli_calls_prints_and_exits() {
    let s = serve();

    let (code, out, _) = cli(&s, &["version"], "");
    assert_eq!(code, 0);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["ok"], true);
    assert!(v.get("id").is_none());

    let (code, out, _) = cli(
        &s,
        &["row.create", "-"],
        r#"{"kind":"bug","title":"From stdin"}"#,
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("\"id\""));

    let (code, out, _) = cli(&s, &["row.get", r#"{"id":"row_missing"}"#, "--pretty"], "");
    assert_eq!(code, 1);
    assert!(out.contains("\n  \"error\""), "pretty output: {out}");
    assert!(out.contains("not_found"));

    let (code, out, _) = cli(&s, &["row.get", "{oops"], "");
    assert_eq!(code, 1);
    assert!(out.contains("invalid_params"));

    let (code, out, _) = cli(&s, &["--list"], "");
    assert_eq!(code, 0);
    for m in Command::METHODS {
        assert!(out.contains(m.name), "--list misses {}", m.name);
    }

    let (code, out, _) = cli(&s, &["help", "row.create"], "");
    assert_eq!(code, 0);
    assert!(out.contains("pabrica api row.create"));

    let (code, out, _) = cli(&s, &["docs"], "");
    assert_eq!(code, 0);
    assert!(out.contains("# pabrica control API"));
}

#[cfg(unix)]
#[test]
fn socket_file_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let s = serve();
    let mode = std::fs::metadata(&s.name).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn the_container_port_refuses_calls_without_a_session_token() {
    use std::io::{BufRead, BufReader, Write};
    let port = pabrica_api::spawn_container_server(FakeEngine::start()).expect("tcp port binds");
    let conn = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut out = conn.try_clone().unwrap();
    let mut lines = BufReader::new(conn).lines();
    let mut ask = |line: &str| {
        writeln!(out, "{line}").unwrap();
        serde_json::from_str::<serde_json::Value>(&lines.next().unwrap().unwrap()).unwrap()
    };
    let r = ask(r#"{"id":1,"method":"board.get"}"#);
    assert_eq!(r["ok"], false, "{r}");
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("PABRICA_SESSION_TOKEN"),
        "{r}"
    );
    assert_eq!(pabrica_core::container_api_port(), Some(port));
}
