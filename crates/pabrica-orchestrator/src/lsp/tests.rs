use std::io::{self, BufReader};
use std::sync::atomic::{AtomicUsize, Ordering};

use lsp_server::{Message, Notification, Request, RequestId, Response};
use pabrica_core::{Topic, Topics};
use serde_json::json;

use super::*;

/// A fake server on in-memory pipes. It asks the client something first on every request
/// (which must be answered), then answers with `{"method": <method>}`.
fn fake_server(seen: flume::Sender<(String, Value)>) -> (LspClient, io::PipeWriter) {
    let (c2s_r, c2s_w) = io::pipe().unwrap();
    let (s2c_r, s2c_w) = io::pipe().unwrap();
    let mut out = s2c_w.try_clone().unwrap();
    std::thread::spawn(move || {
        let mut r = BufReader::new(c2s_r);
        while let Ok(Some(msg)) = Message::read(&mut r) {
            match msg {
                Message::Request(req) => {
                    Message::Request(Request::new(
                        RequestId::from(99),
                        "workspace/configuration".into(),
                        json!({"items": [{"section": "a"}, {"section": "b"}]}),
                    ))
                    .write(&mut out)
                    .unwrap();
                    let _ = seen.send((req.method.clone(), req.params));
                    Message::Response(Response::new_ok(req.id, json!({"method": req.method})))
                        .write(&mut out)
                        .unwrap();
                }
                Message::Notification(n) => {
                    let _ = seen.send((n.method, n.params));
                }
                Message::Response(r) => {
                    let _ = seen.send(("response".into(), r.response_result.unwrap_or_default()));
                }
            }
        }
    });
    (LspClient::over("fake-ls", s2c_r, c2s_w), s2c_w)
}

/// Starts fakes and counts them; keeps each server's pipe so a test can push notifications.
struct FakeLaunch {
    starts: AtomicUsize,
    seen: flume::Sender<(String, Value)>,
    pushes: Mutex<Vec<io::PipeWriter>>,
    /// The workspaces it was asked for.
    wss: Mutex<Vec<Workspace>>,
}

impl Launch for FakeLaunch {
    fn start(
        &self,
        _: &'static Server,
        ws: &Workspace,
    ) -> Pin<Box<dyn Future<Output = Started> + Send>> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        self.wss.lock().unwrap().push(ws.clone());
        let (c, push) = fake_server(self.seen.clone());
        self.pushes.lock().unwrap().push(push);
        Box::pin(async move { Ok(Arc::new(c)) })
    }
}

type Harness = (
    Arc<Hub>,
    Arc<FakeLaunch>,
    flume::Receiver<(String, Value)>,
    EventBus,
    PathBuf,
);

fn hub() -> Harness {
    let (tx, seen) = flume::unbounded();
    let launch = Arc::new(FakeLaunch {
        starts: AtomicUsize::new(0),
        seen: tx,
        pushes: Mutex::default(),
        wss: Mutex::default(),
    });
    let bus = EventBus::default();
    let hub = Hub::new(launch.clone(), bus.clone());
    let root = if cfg!(windows) {
        PathBuf::from(r"C:\Dev\shop")
    } else {
        PathBuf::from("/dev/shop")
    };
    hub.set_root(&RowId::from("row_1"), root.clone());
    (hub, launch, seen, bus, root)
}

fn methods(seen: &flume::Receiver<(String, Value)>, until: &str) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    while let Ok(m) = seen.recv_timeout(Duration::from_secs(5)) {
        let done = m.0 == until;
        out.push(m);
        if done {
            break;
        }
    }
    out
}

#[tokio::test]
async fn files_open_on_one_server_per_language_and_edits_follow_in_order() {
    let (hub, launch, seen, _, root) = hub();
    let row = RowId::from("row_1");
    let (a, b) = (
        root.join("src").join("a.ts"),
        root.join("src").join("b.tsx"),
    );
    let st = hub.open(&row, &a, "let a = 1".into()).await;
    assert_eq!(st.server.as_deref(), Some("fake-ls"));
    assert_eq!(st.note, None);
    hub.open(&row, &b, "<b/>".into()).await;
    assert_eq!(
        launch.starts.load(Ordering::SeqCst),
        1,
        "one TypeScript server"
    );

    hub.change(&row, &a, 3, "let a = 3".into());
    hub.change(&row, &a, 2, "stale".into());
    let r = hub
        .request(
            &row,
            &a,
            "textDocument/hover",
            json!({"textDocument": {"uri": client::file_uri(&a).unwrap().as_str()}, "position": {"line": 0, "character": 4}}),
        )
        .await
        .unwrap();
    assert_eq!(r, json!({"method": "textDocument/hover"}));
    let got = methods(&seen, "textDocument/hover");
    let opens: Vec<&Value> = got
        .iter()
        .filter(|(m, _)| m == "textDocument/didOpen")
        .map(|(_, p)| p)
        .collect();
    assert_eq!(opens.len(), 2);
    assert_eq!(opens[0]["textDocument"]["languageId"], "typescript");
    assert_eq!(opens[1]["textDocument"]["languageId"], "typescriptreact");
    let changes: Vec<&Value> = got
        .iter()
        .filter(|(m, _)| m == "textDocument/didChange")
        .map(|(_, p)| p)
        .collect();
    assert_eq!(changes.len(), 1, "the stale version is dropped: {got:?}");
    assert_eq!(changes[0]["contentChanges"][0]["text"], "let a = 3");
    // The server's own request was answered: one null per settings item.
    let answered = methods(&seen, "response");
    assert_eq!(answered.last().unwrap().1, json!([null, null]));

    hub.close(&row, &a);
    let got = methods(&seen, "textDocument/didClose");
    assert_eq!(got.last().unwrap().0, "textDocument/didClose");
}

#[tokio::test]
async fn requests_are_reads_inside_the_rows_folder_only() {
    let (hub, _, _, _, root) = hub();
    let row = RowId::from("row_1");
    let a = root.join("a.ts");
    hub.open(&row, &a, String::new()).await;
    let e = hub
        .request(&row, &a, "workspace/executeCommand", json!({}))
        .await
        .unwrap_err();
    assert!(e.contains("not a request"), "{e}");
    let outside = if cfg!(windows) {
        "file:///C:/Windows/win.ini"
    } else {
        "file:///etc/passwd"
    };
    let e = hub
        .request(
            &row,
            &a,
            "textDocument/hover",
            json!({"textDocument": {"uri": outside}, "position": {"line": 0, "character": 0}}),
        )
        .await
        .unwrap_err();
    assert!(e.contains("outside"), "{e}");
    let st = hub
        .open(
            &row,
            Path::new(if cfg!(windows) { r"C:\x.ts" } else { "/x.ts" }),
            String::new(),
        )
        .await;
    assert!(st.note.unwrap().contains("outside"));
    // A file of no known language gets no server and no note.
    let st = hub.open(&row, &root.join("README.md"), String::new()).await;
    assert_eq!(st, LspStatus::default());
    // A row whose folder was never given has none.
    let st = hub.open(&RowId::from("row_2"), &a, String::new()).await;
    assert!(st.note.unwrap().contains("folder"));
}

#[tokio::test]
async fn diagnostics_become_events_with_the_rows_spelling_of_the_path() {
    let (hub, launch, _, bus, root) = hub();
    let events = bus.subscribe(Topics::of(&[Topic::Lsp]));
    let row = RowId::from("row_1");
    let a = root.join("a.ts");
    hub.open(&row, &a, String::new()).await;
    // Servers lowercase the drive letter.
    let uri = client::file_uri(&a).unwrap().as_str().to_lowercase();
    let mut push = launch.pushes.lock().unwrap().pop().unwrap();
    Message::Notification(Notification::new(
        "textDocument/publishDiagnostics".into(),
        json!({"uri": uri, "diagnostics": [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "message": "nope"}]}),
    ))
    .write(&mut push)
    .unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(5), events.recv_async())
        .await
        .unwrap()
        .unwrap();
    match ev {
        Event::LspDiagnostics {
            row: r,
            path,
            diagnostics,
        } => {
            assert_eq!(r, row);
            if cfg!(windows) {
                assert_eq!(path, a, "spelled as under the row's folder");
            }
            assert_eq!(diagnostics[0]["message"], "nope");
        }
        e => panic!("{e:?}"),
    }
    assert!(
        Event::LspDiagnostics {
            row,
            path: a,
            diagnostics: Value::Null
        }
        .ui_only()
    );
}

#[tokio::test]
async fn an_idle_server_stops_and_the_next_request_starts_it_again() {
    let (hub, launch, seen, _, root) = hub();
    let row = RowId::from("row_1");
    let a = root.join("a.ts");
    hub.open(&row, &a, "x".into()).await;
    hub.stop_idle(IDLE);
    assert_eq!(hub.running(), 1, "not idle yet");
    hub.stop_idle(Duration::ZERO);
    assert_eq!(hub.running(), 0);
    hub.change(&row, &a, 2, "y".into());
    hub.request(&row, &a, "textDocument/documentSymbol", json!({}))
        .await
        .unwrap();
    assert_eq!(launch.starts.load(Ordering::SeqCst), 2);
    let got = methods(&seen, "textDocument/documentSymbol");
    let reopened = got
        .iter()
        .rfind(|(m, _)| m == "textDocument/didOpen")
        .unwrap();
    assert_eq!(reopened.1["textDocument"]["text"], "y", "the latest text");

    hub.stop(&row);
    assert_eq!(hub.running(), 0);
    let e = hub
        .request(&row, &a, "textDocument/hover", json!({}))
        .await
        .unwrap_err();
    assert!(e.contains("folder"), "{e}");
}

#[test]
fn each_file_finds_its_server_and_language() {
    let id = |p: &str| servers::for_path(Path::new(p)).map(|(s, l)| (s.id, l));
    assert_eq!(id("a.tsx"), Some(("typescript", "typescriptreact")));
    assert_eq!(id("a.MJS"), Some(("typescript", "javascript")));
    assert_eq!(id("Door.cs"), Some(("csharp", "csharp")));
    assert_eq!(id("door.h"), Some(("cpp", "cpp")));
    assert_eq!(id("door.c"), Some(("cpp", "c")));
    assert_eq!(id("ci.yml"), Some(("yaml", "yaml")));
    assert_eq!(id("door_spec.rb"), Some(("ruby", "ruby")));
    assert_eq!(id("README.md"), None);
    assert_eq!(id("Makefile"), None);
}

#[test]
fn bundled_tsgo_comes_first_then_tools_then_path_and_a_missing_one_says_how_to_install() {
    let dir = std::env::temp_dir().join(format!("pabrica-lsp-places-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let exe = if cfg!(windows) { ".exe" } else { "" };
    let mk = |p: PathBuf| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "").unwrap();
        p
    };
    let (app, tools, path) = (dir.join("app"), dir.join("tools"), dir.join("path"));
    let tsgo = mk(app.join("tsgo").join(format!("tsgo{exe}")));
    mk(path.join(format!("typescript-language-server{exe}")));
    let clangd = mk(tools
        .join("clangd_23.1.0")
        .join("bin")
        .join(format!("clangd{exe}")));
    let yaml = mk(tools
        .join("node")
        .join("node_modules")
        .join(".bin")
        .join(format!("yaml-language-server{exe}")));
    let places = Places {
        bundled: vec![app.clone()],
        tools: Some(tools.clone()),
        path: Some(std::env::join_paths([&path]).unwrap()),
        exts: vec![exe.into()],
        extra: vec![],
    };
    let (found, p) = places.find(&servers::TYPESCRIPT).unwrap();
    assert_eq!((found, p.args), (tsgo.clone(), &["--lsp", "--stdio"][..]));
    assert_eq!(places.find(&servers::CPP).unwrap().0, clangd);
    assert_eq!(places.find(&servers::YAML).unwrap().0, yaml);
    let hint = places.find(&servers::CSHARP).unwrap_err();
    assert!(hint.contains("dotnet tool install csharp-ls"), "{hint}");
    assert!(hint.contains(&tools.display().to_string()), "{hint}");

    // Without the bundle, the fallback on PATH.
    std::fs::remove_file(&tsgo).unwrap();
    let (found, p) = places.find(&servers::TYPESCRIPT).unwrap();
    assert_eq!(p.name, "typescript-language-server");
    assert!(found.starts_with(&path));
    assert!(
        places
            .find(&servers::RUBY)
            .unwrap_err()
            .contains("ruby-lsp")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn csharp_runs_on_the_nearest_solution_and_others_on_the_rows_folder() {
    let dir = std::env::temp_dir().join(format!("pabrica-lsp-sln-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let app = dir.join("Server").join("App");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(dir.join("Server").join("Server.sln"), "").unwrap();
    let ws = workspace(&servers::CSHARP, &dir, &app.join("Door.cs"));
    assert_eq!(ws.dir, dir.join("Server"));
    assert_eq!(ws.args[0], "--solution");
    assert!(ws.args[1].ends_with("Server.sln"));
    let ws = workspace(&servers::CSHARP, &dir, &dir.join("Loose.cs"));
    assert_eq!((ws.dir, ws.args.len()), (dir.clone(), 0));
    let ws = workspace(&servers::TYPESCRIPT, &dir, &app.join("a.ts"));
    assert_eq!(ws.dir, dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn paths_round_trip_through_file_uris_and_stay_under_the_root() {
    let p = if cfg!(windows) {
        PathBuf::from(r"C:\Dev\my repo\src\a#b.ts")
    } else {
        PathBuf::from("/home/me/my repo/src/a#b.ts")
    };
    let u = client::file_uri(&p).unwrap();
    assert!(u.as_str().contains("my%20repo"), "{}", u.as_str());
    assert_eq!(client::uri_path(u.as_str()).unwrap(), p);
    assert_eq!(client::uri_path("https://example.com/x"), None);
    let root = p.parent().unwrap().parent().unwrap();
    assert!(client::under(root, &p));
    assert!(
        !client::under(&root.join("sr"), &p),
        "a name prefix is not inside"
    );
    // A real file comes back as the disk spells it.
    let here = std::env::current_dir().unwrap().join("Cargo.toml");
    let lower = PathBuf::from(here.to_string_lossy().to_lowercase());
    if cfg!(windows) {
        assert_eq!(client::real_case(root, lower), here);
        assert!(client::under(
            Path::new(r"C:\Dev\my repo"),
            Path::new(r"c:/dev/MY REPO/src/x.ts")
        ));
    }
}
