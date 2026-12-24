//! Fake containers and fake servers: no docker here.

use std::io::{self, BufReader};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use lsp_server::{Message, Notification, Request, RequestId, Response};
use pabrica_agents::devcontainer::{Container, Tools};
use pabrica_core::{Topic, Topics};
use serde_json::json;

use super::*;

struct FakeContainers {
    up: AtomicBool,
    packages: bool,
    program: Option<&'static str>,
    looks: AtomicUsize,
}

#[async_trait]
impl crate::Containers for FakeContainers {
    async fn attach(&self, _: &Path) -> Result<Container, String> {
        panic!("a language server never starts a container")
    }
    async fn running(&self, _: &Path) -> Result<Option<Container>, String> {
        self.looks.fetch_add(1, Ordering::SeqCst);
        let c = Container {
            id: "c1".into(),
            user: "dev".into(),
            workdir: "/workspaces/shop".into(),
        };
        Ok(self.up.load(Ordering::SeqCst).then_some(c))
    }
    async fn tools(&self, _: &Container, names: &[&str]) -> Result<Tools, String> {
        let program = self.program.filter(|p| names.contains(p));
        Ok(Tools {
            packages: self.packages,
            program: program.map(|p| (p.into(), format!("/workspaces/shop/node_modules/.bin/{p}"))),
        })
    }
    async fn find(&self, _: &Path) -> Result<Option<String>, String> {
        Ok(None)
    }
    async fn claude_inside(&self, _: &str) -> Result<bool, String> {
        Ok(false)
    }
    async fn stop(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

/// What a server read, as raw text of its params.
type Seen = flume::Receiver<(&'static str, String, Value)>;

struct FakeLaunch {
    containers: FakeContainers,
    seen: flume::Sender<(&'static str, String, Value)>,
    /// Set: a server in the container does not start.
    broken: AtomicBool,
    /// The server in the container ends once this is dropped and it reads again.
    inside_up: Arc<AtomicBool>,
}

impl Launch for FakeLaunch {
    fn start(
        &self,
        _: &'static Server,
        ws: &Workspace,
    ) -> Pin<Box<dyn Future<Output = Started> + Send>> {
        let at = if ws.inside.is_some() {
            "inside"
        } else {
            "host"
        };
        let broken = ws.inside.is_some() && self.broken.load(Ordering::SeqCst);
        let map = (ws.inside.as_ref()).map(|i| PathMap::new(&ws.dir, &i.workdir).unwrap());
        let c = server(at, map, self.seen.clone(), self.inside_up.clone());
        let dir = ws.dir.clone();
        Box::pin(async move {
            if broken {
                return Err("it has the wrong node".into());
            }
            c.initialize(dir).await?;
            Ok(Arc::new(c))
        })
    }

    fn place(
        &self,
        server: &'static Server,
        root: &Path,
    ) -> Pin<Box<dyn Future<Output = Place> + Send + '_>> {
        let root = root.to_path_buf();
        Box::pin(async move { inside::place(&self.containers, server, &root).await })
    }
}

/// A share, which nothing on this PC may open.
const EVIL: &str = "file:////evil-host/share/x";

/// Answers in its own paths, and asks and pushes in them too.
fn server(
    at: &'static str,
    map: Option<PathMap>,
    seen: flume::Sender<(&'static str, String, Value)>,
    up: Arc<AtomicBool>,
) -> LspClient {
    let (c2s_r, c2s_w) = io::pipe().unwrap();
    let (s2c_r, mut out) = io::pipe().unwrap();
    std::thread::spawn(move || {
        let mut r = BufReader::new(c2s_r);
        while let Ok(Some(msg)) = Message::read(&mut r) {
            if at == "inside" && !up.load(Ordering::SeqCst) {
                return;
            }
            match msg {
                Message::Request(req) => {
                    let dep = "file:///workspaces/shop/node_modules/a%20b/index.d.ts";
                    let reply = match req.method.as_str() {
                        "textDocument/definition" => {
                            json!([{ "targetUri": EVIL }, { "targetUri": dep }])
                        }
                        "textDocument/declaration" => json!({ "uri": EVIL }),
                        "textDocument/references" => json!([
                            { "uri": "file:///usr/lib/a.d.ts" },
                            { "uri": EVIL },
                            { "uri": "file:///workspaces/shop/../../x" },
                            { "uri": dep },
                        ]),
                        "workspace/symbol" => json!([{ "location": { "uri": EVIL } }]),
                        "textDocument/hover" => {
                            json!({ "contents": format!("See [b]({dep}#L3), file:///workspaces/shop2/x and {dep}") })
                        }
                        "textDocument/rename" => {
                            let bad = req.params["newName"] == "bad";
                            let to = if bad { EVIL } else { dep };
                            json!({ "changes": { to: [{ "newText": dep }] } })
                        }
                        _ => json!({ "capabilities": {} }),
                    };
                    let _ = seen.send((at, req.method, req.params));
                    let ask =
                        Request::new(RequestId::from(7), "workspace/applyEdit".into(), json!({}));
                    let _ = Message::from(ask).write(&mut out);
                    let _ = Message::from(Response::new_ok(req.id, reply)).write(&mut out);
                }
                Message::Notification(n) => {
                    if n.method == "textDocument/didOpen" {
                        let uri = n.params["textDocument"]["uri"].clone();
                        for uri in [json!(EVIL), json!("file:///usr/lib/a.d.ts"), uri] {
                            let push = json!({ "uri": uri, "diagnostics": [] });
                            let m = "textDocument/publishDiagnostics".to_owned();
                            let _ = Message::from(Notification::new(m, push)).write(&mut out);
                        }
                    }
                    let _ = seen.send((at, n.method, n.params));
                }
                Message::Response(_) => {}
            }
        }
    });
    LspClient::mapped(at, s2c_r, c2s_w, map)
}

struct Set {
    hub: Arc<Hub>,
    launch: Arc<FakeLaunch>,
    seen: Seen,
    bus: EventBus,
    dir: tempfile::TempDir,
    row: RowId,
}

impl Set {
    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn uri(&self, name: &str) -> String {
        client::file_uri(&self.file(name)).unwrap().to_string()
    }

    async fn ask(&self, name: &str, method: &str) -> Result<Value, String> {
        let at = json!({ "textDocument": { "uri": self.uri(name) } });
        let file = self.file(name);
        let ask = self.hub.request(&self.row, &file, method, at);
        tokio::time::timeout(Duration::from_secs(10), ask)
            .await
            .unwrap()
    }

    /// The next message of `method`: which server read it, and its params.
    fn read(&self, method: &str) -> (&'static str, Value) {
        loop {
            let (at, m, p) = self.seen.recv_timeout(Duration::from_secs(5)).unwrap();
            if m == method {
                return (at, p);
            }
        }
    }
}

fn set(up: bool, packages: bool, program: Option<&'static str>) -> Set {
    let (tx, seen) = flume::unbounded();
    let launch = Arc::new(FakeLaunch {
        containers: FakeContainers {
            up: AtomicBool::new(up),
            packages,
            program,
            looks: AtomicUsize::new(0),
        },
        seen: tx,
        broken: AtomicBool::new(false),
        inside_up: Arc::new(AtomicBool::new(true)),
    });
    let bus = EventBus::default();
    let hub = Hub::new(launch.clone(), bus.clone());
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("package.json"), "{}").unwrap();
    // What the mount of a volume leaves on the host.
    std::fs::create_dir(dir.path().join("node_modules")).unwrap();
    let row = RowId::from("row_1");
    hub.set_root(&row, dir.path().into());
    hub.set_container(&row, true);
    Set {
        hub,
        launch,
        seen,
        bus,
        dir,
        row,
    }
}

const TSGO: Option<&str> = Some("tsgo");

#[tokio::test]
async fn a_server_in_the_container_reads_and_answers_in_its_own_paths() {
    let s = set(true, true, TSGO);
    let events = s.bus.subscribe(Topics::of(&[Topic::Lsp]));
    let file = s.file("a b.ts");
    let text = format!("// {}", s.uri("a b.ts"));
    let st = s.hub.open(&s.row, &file, text.clone()).await;
    assert_eq!((st.server.as_deref(), st.note), (Some("inside"), None));

    let (_, init) = s.read("initialize");
    assert_eq!(init["rootUri"], "file:///workspaces/shop");
    assert_eq!(init["processId"], Value::Null);
    let (_, open) = s.read("textDocument/didOpen");
    assert_eq!(
        open["textDocument"]["uri"],
        "file:///workspaces/shop/a%20b.ts"
    );
    assert_eq!(open["textDocument"]["text"], text, "my text is not changed");

    let dep = s.uri("node_modules/a b/index.d.ts");
    let r = s.ask("a b.ts", "textDocument/definition").await.unwrap();
    assert_eq!(r[0]["targetUri"], dep);
    let (_, asked) = s.read("textDocument/definition");
    assert_eq!(
        asked["textDocument"]["uri"],
        "file:///workspaces/shop/a%20b.ts"
    );
    let r = s.ask("a b.ts", "textDocument/hover").await.unwrap();
    let want = format!("See [b]({dep}#L3), file:///workspaces/shop2/x and {dep}");
    assert_eq!(r["contents"], want);
    let r = s.ask("a b.ts", "textDocument/rename").await.unwrap();
    let theirs = "file:///workspaces/shop/node_modules/a%20b/index.d.ts";
    assert_eq!(r["changes"][&dep][0]["newText"], theirs);

    let ev = tokio::time::timeout(Duration::from_secs(5), events.recv_async());
    match ev.await.unwrap().unwrap() {
        Event::LspDiagnostics { path, .. } => assert!(client::under(s.dir.path(), &path)),
        e => panic!("{e:?}"),
    }
}

#[tokio::test]
async fn the_server_runs_on_this_pc_unless_only_the_container_has_the_packages() {
    let off = set(true, true, TSGO);
    off.hub.set_container(&off.row, false);
    let seen_here = set(true, true, TSGO);
    std::fs::create_dir(seen_here.file("node_modules/react")).unwrap();
    let no_package = set(true, true, TSGO);
    std::fs::remove_file(no_package.file("package.json")).unwrap();
    let cases = [
        ("the repo has no dev container", off, 0),
        ("the packages are on this PC", seen_here, 0),
        ("nothing to install", no_package, 0),
        ("the container does not run", set(false, true, TSGO), 1),
        ("not installed there either", set(true, false, TSGO), 1),
    ];
    for (why, s, looks) in cases {
        let st = s.hub.open(&s.row, &s.file("a.ts"), String::new()).await;
        let got = (st.server.as_deref(), st.note);
        assert_eq!(got, (Some("host"), None), "{why}");
        let n = s.launch.containers.looks.load(Ordering::SeqCst);
        assert_eq!(n, looks, "{why}");
    }
}

#[tokio::test]
async fn a_container_with_no_server_says_what_to_install() {
    let s = set(true, true, None);
    let st = s.hub.open(&s.row, &s.file("a.ts"), String::new()).await;
    assert_eq!(st.server.as_deref(), Some("host"));
    assert!(st.note.unwrap().contains("npm i -D"));
}

#[tokio::test]
async fn a_server_in_the_container_names_only_files_of_the_row() {
    let s = set(true, true, TSGO);
    s.hub.open(&s.row, &s.file("a.ts"), String::new()).await;
    let dep = s.uri("node_modules/a b/index.d.ts");
    let r = s.ask("a.ts", "textDocument/definition").await.unwrap();
    assert_eq!(r, json!([{ "targetUri": dep }]));
    let r = s.ask("a.ts", "textDocument/references").await.unwrap();
    assert_eq!(r, json!([{ "uri": dep }]));
    let r = s.ask("a.ts", "textDocument/declaration").await.unwrap();
    assert_eq!(r, Value::Null);
    let r = s.ask("a.ts", "workspace/symbol").await.unwrap();
    assert_eq!(r, json!([]));
    let bad = json!({ "textDocument": { "uri": s.uri("a.ts") }, "newName": "bad" });
    let file = s.file("a.ts");
    let ask = (s.hub).request(&s.row, &file, "textDocument/rename", bad);
    assert!(ask.await.unwrap_err().contains("outside"));
}

#[tokio::test]
async fn when_the_container_stops_the_file_opens_again_on_this_pc() {
    let s = set(true, true, TSGO);
    s.hub.open(&s.row, &s.file("a.ts"), "1".into()).await;
    s.hub.change(&s.row, &s.file("a.ts"), 2, "2".into());
    s.read("textDocument/didChange");
    s.launch.inside_up.store(false, Ordering::SeqCst);
    // The request it was asked while it stopped fails, the next one does not.
    let e = s.ask("a.ts", "textDocument/hover").await.unwrap_err();
    assert!(e.contains("stopped"), "{e}");
    s.ask("a.ts", "textDocument/hover").await.unwrap();
    let (at, open) = s.read("textDocument/didOpen");
    assert_eq!((at, &open["textDocument"]["text"]), ("host", &json!("2")));
    assert_eq!(open["textDocument"]["uri"], s.uri("a.ts"));
    assert_eq!(s.hub.running(), 1, "the one in the container is gone");
    let st = s.hub.open(&s.row, &s.file("b.ts"), String::new()).await;
    assert_eq!(st.server.as_deref(), Some("host"));
    assert!(st.note.unwrap().contains("dev container stopped"));
    // The container runs again, and the server in it is used at the next look.
    s.launch.inside_up.store(true, Ordering::SeqCst);
    for p in s.hub.lock().places.values_mut() {
        let at = p.again.as_mut().expect("it looks again");
        assert!(*at > Instant::now(), "not at once");
        *at = Instant::now();
    }
    let st = s.hub.open(&s.row, &s.file("c.ts"), String::new()).await;
    assert_eq!((st.server.as_deref(), st.note), (Some("inside"), None));
    s.ask("a.ts", "textDocument/hover").await.unwrap();
    assert_eq!(s.hub.running(), 1, "a.ts moved back too");
    // Closing the row looks at the container afresh.
    s.hub.stop(&s.row);
    s.hub.set_root(&s.row, s.dir.path().into());
    s.hub.set_container(&s.row, true);
    let st = s.hub.open(&s.row, &s.file("a.ts"), String::new()).await;
    assert_eq!(st.server.as_deref(), Some("inside"));
}

#[tokio::test]
async fn a_container_that_starts_later_gets_the_open_files_too() {
    let s = set(false, true, TSGO);
    let open = |name: &str| {
        let (hub, row, file) = (s.hub.clone(), s.row.clone(), s.file(name));
        async move { hub.open(&row, &file, "1".into()).await.server }
    };
    let looks = || s.launch.containers.looks.load(Ordering::SeqCst);
    assert_eq!(open("a.ts").await.as_deref(), Some("host"));
    s.hub.change(&s.row, &s.file("a.ts"), 2, "2".into());
    s.launch.containers.up.store(true, Ordering::SeqCst);
    assert_eq!(open("b.ts").await.as_deref(), Some("host"));
    assert_eq!(looks(), 1, "not asked again at once");

    for p in s.hub.lock().places.values_mut() {
        p.again = Some(Instant::now());
    }
    assert_eq!(open("c.ts").await.as_deref(), Some("inside"));
    assert_eq!(looks(), 2);
    assert_eq!(s.hub.running(), 1, "the one on this PC is gone");
    s.ask("a.ts", "textDocument/hover").await.unwrap();
    let mut opened = Vec::new();
    while let Ok((at, m, p)) = s.seen.try_recv() {
        if at == "inside" && m == "textDocument/didOpen" {
            opened.push(p["textDocument"].clone());
        }
    }
    assert_eq!(opened.len(), 2, "{opened:?}");
    assert_eq!(opened[1]["uri"], "file:///workspaces/shop/a.ts");
    assert_eq!(opened[1]["text"], "2");
    open("d.ts").await;
    assert_eq!(looks(), 2, "found, so not looked for again");
}

#[tokio::test]
async fn a_server_that_does_not_start_in_the_container_starts_on_this_pc() {
    let s = set(true, true, TSGO);
    s.launch.broken.store(true, Ordering::SeqCst);
    let st = s.hub.open(&s.row, &s.file("a.ts"), String::new()).await;
    assert_eq!(st.server.as_deref(), Some("host"));
    assert!(st.note.unwrap().contains("this PC"));
    let tried = |p: &Looked| p.again.is_none();
    assert!(s.hub.lock().places.values().all(tried), "not tried again");
}

#[test]
fn a_path_outside_the_row_is_not_mapped() {
    let host = if cfg!(windows) {
        r"C:\Dev\shop"
    } else {
        "/dev/shop"
    };
    let map = PathMap::new(Path::new(host), "/workspaces/shop").unwrap();
    let uri = |p: &str| {
        let p = Path::new(host).parent().unwrap().join(p);
        client::file_uri(&p).unwrap().to_string()
    };
    let sent = |uri: String| {
        let mut m = Message::from(Notification::new("x".into(), json!([uri])));
        map.to_inside(&mut m);
        match m {
            Message::Notification(n) => n.params[0].as_str().unwrap().to_owned(),
            _ => unreachable!(),
        }
    };
    assert_eq!(sent(uri("shop2/a.ts")), uri("shop2/a.ts"));
    assert_eq!(sent(uri("shop/å.ts")), "file:///workspaces/shop/%C3%A5.ts");
    assert_eq!(sent(uri("shop")), "file:///workspaces/shop");
    if cfg!(windows) {
        let odd = "file:///c%3A/dev/SHOP/a.ts".to_owned();
        assert_eq!(sent(odd), "file:///workspaces/shop/a.ts");
    }
}
