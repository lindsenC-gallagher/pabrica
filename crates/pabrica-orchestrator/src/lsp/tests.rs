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
    vs: Mutex<Option<vcxproj::Env>>,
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

    fn vs(&self) -> Option<vcxproj::Env> {
        self.vs.lock().unwrap().clone()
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
        vs: Mutex::default(),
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
    let root = p.parent().unwrap().parent().unwrap();
    assert_eq!(client::uri_path(root, u.as_str()).unwrap(), p);
    assert_eq!(client::uri_path(root, "https://example.com/x"), None);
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

/// Reading a share can send my Windows login to its host.
#[cfg(windows)]
#[test]
fn a_server_cannot_name_a_share_unless_the_row_is_on_it() {
    let (disk, share) = (Path::new(r"C:\Dev\shop"), Path::new(r"\\nas\code\shop"));
    for uri in [
        "file:////evil-host/share/x",
        "file://evil-host/share/x",
        "file://%5C%5Cevil-host/share/x",
        "file:///%5C%5Cevil-host/share/x",
        "file:////%3F/UNC/evil-host/share/x",
        "file:////./UNC/evil-host/share/x",
        "file:///%3F%3F/UNC/evil-host/share/x",
        "file:///C:x",
        "file:///C:/Dev/shop/../../x",
        "FILE:////evil-host/share/x",
    ] {
        for root in [disk, share] {
            assert_eq!(client::uri_path(root, uri), None, "{uri}");
            assert!(!client::may_name(root, false, uri), "{uri}");
        }
    }
    let own = "file:////NAS/code/shop/a.ts";
    assert!(client::uri_path(share, own).is_some());
    assert_eq!(client::uri_path(disk, own), None);
    // A header of the system, for a server on this PC only.
    let header = "file:///C:/Program%20Files/x.h";
    assert!(client::may_name(disk, false, header));
    assert!(!client::may_name(disk, true, header));
}

/// A made-up repo: a door library with a shared sheet, headers in `Common`, and a test program.
fn vs_repo() -> (tempfile::TempDir, PathBuf, vcxproj::Env) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    let put = |p: &str, text: &str| {
        let f = root.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, text).unwrap();
    };
    put("App/App.sln", "");
    put(
        "Sheets/Base.props",
        r#"<Project xmlns="http://schemas.microsoft.com/developer/msbuild/2003">
  <PropertyGroup>
    <SharedDir Condition="'$(SharedDir)'==''">$(SolutionDir)..\Common\</SharedDir>
    <Danger>$([System.IO.File]::ReadAllText('secret.txt'))</Danger>
  </PropertyGroup>
  <ItemDefinitionGroup>
    <ClCompile>
      <AdditionalIncludeDirectories>$(ProjectDir);$(SharedDir);%(AdditionalIncludeDirectories)</AdditionalIncludeDirectories>
      <PreprocessorDefinitions>BASE$(Danger);%(PreprocessorDefinitions)</PreprocessorDefinitions>
      <ForcedIncludeFiles>stdafx.h</ForcedIncludeFiles>
      <LanguageStandard>stdcpplatest</LanguageStandard>
      <RuntimeLibrary>MultiThreadedDebugDLL</RuntimeLibrary>
      <AdditionalOptions>/Zc:__cplusplus /w44062 -fplugin=evil.dll %(AdditionalOptions)</AdditionalOptions>
    </ClCompile>
  </ItemDefinitionGroup>
</Project>"#,
    );
    put("App/Door/Door.vcxproj", &door("DOOR"));
    put(
        "App/Door.Test/Door.Test.vcxproj",
        r#"<Project><ItemGroup><ClCompile Include="..\Door\Hinge.cpp" /></ItemGroup></Project>"#,
    );
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(ok.status.success(), "{ok:?}");
    };
    git(&["init", "-q"]);
    git(&["add", "."]);
    let env = vcxproj::Env {
        out: tmp.path().join("cache"),
        system: vec![PathBuf::from("vc-include")],
        msc: Some("1951".into()),
        search: Duration::from_secs(30),
    };
    (tmp, root, env)
}

fn door(define: &str) -> String {
    r#"<Project xmlns="http://schemas.microsoft.com/developer/msbuild/2003">
  <ItemGroup Label="ProjectConfigurations">
    <ProjectConfiguration Include="Debug|Win32" />
    <ProjectConfiguration Include="Debug|x64" />
  </ItemGroup>
  <Import Project="$(VCTargetsPath)\Microsoft.Cpp.Default.props" />
  <PropertyGroup Condition="'$(Configuration)|$(Platform)'=='Debug|x64'">
    <ConfigurationType>DynamicLibrary</ConfigurationType>
    <CharacterSet>Unicode</CharacterSet>
  </PropertyGroup>
  <ImportGroup Condition="'$(Platform)'!='Win32' and Exists('Door.vcxproj')">
    <Import Project="..\..\Sheets\Base.props" />
    <Import Project="missing.props" Condition="exists('missing.props')" />
  </ImportGroup>
  <ItemDefinitionGroup Condition="'$(Platform)'=='Win32'">
    <ClCompile><PreprocessorDefinitions>WRONG</PreprocessorDefinitions></ClCompile>
  </ItemDefinitionGroup>
  <ItemDefinitionGroup>
    <ClCompile><PreprocessorDefinitions>DEFINE;%(PreprocessorDefinitions)</PreprocessorDefinitions></ClCompile>
  </ItemDefinitionGroup>
  <ItemGroup>
    <ClCompile Include="Door.cpp" />
    <ClCompile Include="Legacy.cpp">
      <PreprocessorDefinitions Condition="'$(Platform)'=='x64'">LEGACY;%(PreprocessorDefinitions)</PreprocessorDefinitions>
      <ForcedIncludeFiles />
    </ClCompile>
    <ClInclude Include="$(SharedDir)Lock.h" />
  </ItemGroup>
  <Import Project="$(VCTargetsPath)\Microsoft.Cpp.targets" />
</Project>"#
        .replace("DEFINE", define)
}

/// The arguments written for a file name.
fn args_for(p: &vcxproj::Prepared, name: &str) -> Vec<String> {
    let text = std::fs::read_to_string(p.dir.join("compile_commands.json")).unwrap();
    let all: Vec<Value> = serde_json::from_str(&text).unwrap();
    let one = all
        .iter()
        .find(|e| e["file"].as_str().unwrap().ends_with(name))
        .unwrap();
    serde_json::from_value(one["arguments"].clone()).unwrap()
}

#[test]
fn a_visual_studio_projects_settings_become_compile_commands_without_running_it() {
    let (_tmp, root, env) = vs_repo();
    let app = root.join("App");
    let p = vcxproj::prepare(&env, &root, &app.join("Door").join("Door.cpp"))
        .unwrap()
        .unwrap();
    assert!(
        p.dir.starts_with(&env.out),
        "nothing is written in the repo"
    );
    let args = args_for(&p, "Door.cpp");
    let has = |a: &str| args.iter().any(|x| x == a);
    let inc = |d: PathBuf| format!("/I{}", d.display());
    for a in [
        "--target=x86_64-pc-windows-msvc",
        "-fmsc-version=1951",
        "/imsvcvc-include",
        "/std:c++latest",
        "/MDd",
        "/FIstdafx.h",
        "/Zc:__cplusplus",
        "/DDOOR",
        // The property function is left empty, never run.
        "/DBASE",
        "/D_WINDLL",
        "/DUNICODE",
        &inc(app.join("Door")),
        // From the solution's folder, in a sheet imported by the project.
        &inc(root.join("Common")),
    ] {
        assert!(has(a), "{a} in {args:?}");
    }
    assert!(
        !args
            .iter()
            .any(|a| a.contains("evil") || a.contains("WRONG"))
    );
    let legacy = args_for(&p, "Legacy.cpp");
    assert!(legacy.iter().any(|a| a == "/DLEGACY"));
    assert!(!legacy.iter().any(|a| a.starts_with("/FI")), "{legacy:?}");

    // A shared header and a file built only by another folder's project find their project.
    let of = |f: PathBuf| vcxproj::prepare(&env, &root, &f).unwrap().unwrap();
    let lock = of(root.join("Common").join("Lock.h"));
    assert_eq!(lock.project, p.project);
    assert!(args_for(&lock, "Lock.h").iter().any(|a| a == "/TP"));
    let hinge = of(app.join("Door").join("Hinge.cpp"));
    assert!(hinge.project.ends_with("Door.Test.vcxproj"));
    // A file in no project uses the project it sits in, and one near none has none.
    assert_eq!(of(app.join("Door").join("New.h")).project, p.project);
    let loose = vcxproj::prepare(&env, &root, &root.join("Common").join("Loose.h"));
    assert!(loose.unwrap().is_none());
}

#[tokio::test]
async fn clangd_gets_the_projects_commands_and_a_changed_project_file_writes_them_again() {
    let (_tmp, root, env) = vs_repo();
    let (hub, launch, seen, bus, _) = hub();
    *launch.vs.lock().unwrap() = Some(env.clone());
    let events = bus.subscribe(Topics::of(&[Topic::Lsp]));
    let row = RowId::from("row_vs");
    hub.set_root(&row, root.clone());
    let cpp = root.join("App").join("Door").join("Door.cpp");
    hub.open(&row, &cpp, "int a;".into()).await;
    let ws = launch.wss.lock().unwrap()[0].clone();
    assert_eq!(ws.dir, root);
    let dir = ws.args[0].strip_prefix("--compile-commands-dir=").unwrap();
    let db = Path::new(dir).join("compile_commands.json");
    let read = || std::fs::read_to_string(&db).unwrap();
    assert!(read().contains("/DDOOR"));
    match events.try_recv().unwrap() {
        Event::LspNote { path, note, .. } => {
            assert_eq!(path, cpp);
            assert!(note.contains("Visual Studio project"), "{note}");
        }
        e => panic!("{e:?}"),
    }
    // A shared header opens on the same server, with nothing more to prepare.
    let lock = root.join("Common").join("Lock.h");
    hub.open(&row, &lock, String::new()).await;
    assert_eq!(launch.starts.load(Ordering::SeqCst), 1);
    assert!(events.is_empty());

    let project = root.join("App").join("Door").join("Door.vcxproj");
    std::fs::write(project, door("DOOR_V2")).unwrap();
    hub.request(&row, &cpp, "textDocument/hover", json!({}))
        .await
        .unwrap();
    assert!(read().contains("/DDOOR_V2"));
    let got = methods(&seen, "textDocument/hover");
    assert!(
        got.iter().any(|(m, _)| m == "textDocument/didChange"),
        "the open file goes again: {got:?}"
    );

    // Another project's file gets its own server; the first stops, as its files are closed.
    let hinge = root.join("App").join("Door").join("Hinge.cpp");
    hub.close(&row, &lock);
    hub.open(&row, &hinge, String::new()).await;
    assert_eq!(hub.running(), 2, "Door.cpp is still open");
    hub.close(&row, &cpp);
    hub.open(&row, &hinge, String::new()).await;
    assert_eq!(hub.running(), 1);

    // A repo with compile commands of its own keeps them.
    std::fs::write(root.join("compile_commands.json"), "[]").unwrap();
    hub.stop(&row);
    hub.set_root(&row, root);
    hub.open(&row, &cpp, String::new()).await;
    let ws = launch.wss.lock().unwrap().last().unwrap().clone();
    assert_eq!(ws.args, ["--background-index=false"]);
}

#[tokio::test]
async fn opening_a_cpp_file_removes_project_folders_unused_for_30_days_and_follows_no_link() {
    let (tmp, root, env) = vs_repo();
    let (hub, launch, _, _, _) = hub();
    *launch.vs.lock().unwrap() = Some(env.clone());
    // A marked folder, last used this many days ago.
    let folder = |dir: PathBuf, days: u64| {
        std::fs::create_dir_all(dir.join("index")).unwrap();
        std::fs::write(dir.join("index").join("a.idx"), "").unwrap();
        let mark = std::fs::File::create(dir.join("last-used")).unwrap();
        let then = std::time::SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
        mark.set_modified(then).unwrap();
        dir
    };
    let link = |to: &Path, at: &Path| {
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, at).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .args([at, to])
                .output()
                .unwrap()
                .status
                .success()
        );
    };
    let old = folder(env.out.join("Old-1"), 31);
    let recent = folder(env.out.join("Recent-1"), 29);
    let unmarked = env.out.join("notes");
    std::fs::create_dir_all(&unmarked).unwrap();
    let outside = folder(tmp.path().join("outside"), 90);
    let linked = env.out.join("Linked-1");
    link(&outside, &linked);
    link(&outside, &old.join("inner"));

    let row = RowId::from("row_vs");
    hub.set_root(&row, root.clone());
    let cpp = root.join("App").join("Door").join("Door.cpp");
    hub.open(&row, &cpp, String::new()).await;
    assert!(!old.exists());
    assert!(recent.exists() && unmarked.exists());
    assert!(std::fs::symlink_metadata(&linked).is_ok(), "a link stays");
    assert!(outside.join("index").join("a.idx").exists());

    // The project in use keeps its folder, however old its mark was.
    let own = launch.wss.lock().unwrap()[0].args[0].clone();
    let own = PathBuf::from(own.strip_prefix("--compile-commands-dir=").unwrap());
    folder(own.clone(), 31);
    hub.open(&row, &cpp, String::new()).await;
    assert!(own.join("compile_commands.json").exists());
    // Cleared by hand, it comes back at the next request.
    std::fs::remove_dir_all(&own).unwrap();
    hub.request(&row, &cpp, "textDocument/hover", json!({}))
        .await
        .unwrap();
    assert!(own.join("compile_commands.json").exists());
}

/// Prepares `Door.cpp` with `Door.vcxproj` (and any `more` files beside it) swapped for these.
/// It runs on its own thread, so a hang fails the test and does not stop it.
fn prepare_with(
    project: &str,
    more: &[(&str, String)],
) -> Result<Option<vcxproj::Prepared>, String> {
    let (tmp, root, env) = vs_repo();
    let dir = root.join("App").join("Door");
    std::fs::write(dir.join("Door.vcxproj"), project).unwrap();
    for (name, text) in more {
        std::fs::write(dir.join(name), text).unwrap();
    }
    let (tx, rx) = flume::bounded(1);
    std::thread::spawn(move || {
        let r = vcxproj::prepare(&env, &root, &dir.join("Door.cpp"));
        let _ = tx.send(r.map_err(|e| e.to_string()));
        drop(tmp);
    });
    rx.recv_timeout(Duration::from_secs(20))
        .expect("reading the project hangs")
}

/// A project that builds `Door.cpp`, with `body` first.
fn with_body(body: &str) -> String {
    format!(r#"<Project>{body}<ItemGroup><ClCompile Include="Door.cpp" /></ItemGroup></Project>"#)
}

#[test]
fn a_sheet_that_imports_itself_is_read_once() {
    let twice = r#"<Import Project="a.props" /><Import Project="A.props" />"#;
    let sheet = format!("<Project>{twice}</Project>");
    let p = prepare_with(&with_body(twice), &[("a.props", sheet)]);
    assert!(p.unwrap().is_some());
}

#[test]
fn a_project_with_too_many_imports_is_given_up() {
    let body: String = (0..600)
        .map(|i| format!(r#"<Import Project="{i}.props" />"#))
        .collect();
    let e = prepare_with(&with_body(&body), &[]).unwrap_err();
    assert!(e.contains("Door.vcxproj") && e.contains("files"), "{e}");
}

#[test]
fn a_project_whose_settings_keep_growing_is_given_up() {
    // 24 doublings of 4 bytes are 64 MB; 40 would be 4 TB.
    let grow = "<A>$(A)$(A)</A>".repeat(24);
    let body = format!("<PropertyGroup><A>1234</A>{grow}</PropertyGroup>");
    let e = prepare_with(&with_body(&body), &[]).unwrap_err();
    assert!(e.contains("Door.vcxproj") && e.contains("settings"), "{e}");
    let grow = "<A>%(A)%(A)</A>".repeat(24);
    let body = format!(
        "<ItemDefinitionGroup><ClCompile><A>1234</A>{grow}</ClCompile></ItemDefinitionGroup>"
    );
    assert!(prepare_with(&with_body(&body), &[]).is_err());
    // A long setting copied to each of many files adds up too.
    let body = format!(
        "<ItemDefinitionGroup><ClCompile><A>{}</A></ClCompile></ItemDefinitionGroup><ItemGroup><ClCompile Include=\"{}\" /></ItemGroup>",
        "x".repeat(100_000),
        "a.cpp;".repeat(1_000)
    );
    assert!(prepare_with(&with_body(&body), &[]).is_err());
}

#[test]
fn a_project_with_unclosed_brackets_is_read_in_time() {
    let body = format!(
        "<PropertyGroup><A>{}</A></PropertyGroup>",
        "$(".repeat(400_000)
    );
    assert!(prepare_with(&with_body(&body), &[]).unwrap().is_some());
}

#[test]
fn a_project_nested_too_deep_is_given_up_and_does_not_end_the_app() {
    let n = 100_000;
    let body = format!("{}{}", "<A>".repeat(n), "</A>".repeat(n));
    let e = prepare_with(&with_body(&body), &[]).unwrap_err();
    assert!(e.contains("Door.vcxproj") && e.contains("deep"), "{e}");
    for c in ["!".repeat(n), "(".repeat(n)] {
        let body = format!(r#"<PropertyGroup Condition="{c}true" />"#);
        let e = prepare_with(&with_body(&body), &[]).unwrap_err();
        assert!(e.contains("deep"), "{e}");
    }
}

#[tokio::test]
async fn a_project_given_up_says_so_in_the_tab_and_starts_no_server() {
    let (_tmp, root, env) = vs_repo();
    let (hub, launch, _, _, _) = hub();
    *launch.vs.lock().unwrap() = Some(env);
    let dir = root.join("App").join("Door");
    let deep = "<A>".repeat(200) + &"</A>".repeat(200);
    let row = RowId::from("row_vs");
    hub.set_root(&row, root);
    // A good project first; then its file goes bad while the source file is open.
    let cpp = dir.join("Door.cpp");
    let st = hub.open(&row, &cpp, String::new()).await;
    assert!(st.server.is_some());
    std::fs::write(dir.join("Door.vcxproj"), with_body(&deep)).unwrap();
    hub.request(&row, &cpp, "textDocument/hover", json!({}))
        .await
        .expect("the last good commands still serve");
    hub.stop(&row);
    hub.set_root(&row, dir.parent().unwrap().parent().unwrap().into());
    let starts = launch.starts.load(Ordering::SeqCst);
    let st = hub.open(&row, &cpp, String::new()).await;
    let note = st.note.unwrap();
    assert!(note.contains("Door.vcxproj"), "{note}");
    assert_eq!(st.server, None);
    assert_eq!(launch.starts.load(Ordering::SeqCst), starts);
}

#[test]
fn nested_groups_across_a_chain_of_sheets_count_together() {
    let deep = |i: usize| {
        let import = format!(r#"<Import Project="{i}.props" />"#);
        "<ImportGroup>".repeat(90) + &import + &"</ImportGroup>".repeat(90)
    };
    let names: Vec<String> = (0..99).map(|i| format!("{i}.props")).collect();
    let sheets: Vec<(&str, String)> = names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), format!("<Project>{}</Project>", deep(i + 1))))
        .collect();
    let e = prepare_with(&with_body(&deep(0)), &sheets).unwrap_err();
    assert!(e.contains("deep"), "{e}");
}

#[tokio::test]
async fn a_search_that_runs_out_of_time_guesses_the_nearest_project_and_says_so() {
    let (_tmp, root, env) = vs_repo();
    let (hub, launch, _, _, _) = hub();
    *launch.vs.lock().unwrap() = Some(vcxproj::Env {
        search: Duration::ZERO,
        ..env
    });
    let row = RowId::from("row_vs");
    hub.set_root(&row, root.clone());
    let door = root.join("App").join("Door").join("New.h");
    // The second is in no project's folder, so the nearest by path is used.
    for file in [door, root.join("App").join("Shared").join("util.h")] {
        let st = hub.open(&row, &file, String::new()).await;
        assert_eq!(st.server.as_deref(), Some("fake-ls"));
        let note = st.note.unwrap();
        assert!(
            note.contains("guess") && note.contains(".vcxproj"),
            "{note}"
        );
        let ws = launch.wss.lock().unwrap().last().unwrap().clone();
        assert!(ws.args[0].starts_with("--compile-commands-dir="));
    }
}
