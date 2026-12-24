//! Real language servers on a real repo, driven headless through the engine's `lsp` hub.
//! Ignored: needs `C:\Dev\command-centre` and the servers installed. Run with
//! `cargo test -p pabrica-orchestrator --test lsp_real -- --ignored --nocapture`.
//! `PABRICA_CPP_PROBES` names more C++ lookups: `path|token@line|token@line`, one file per line.
//! `PABRICA_TSGO_DIR` names a folder holding `tsgo/` when the test binary has none beside it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pabrica_core::{Event, EventBus, RowId, Topic, Topics};
use pabrica_orchestrator::lsp::servers::Places;
use pabrica_orchestrator::lsp::{Hub, SystemLaunch, client::file_uri};
use serde_json::{Value, json};

const REPO: &str = r"C:\Dev\command-centre";

fn hub() -> (Arc<Hub>, EventBus) {
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    let data = PathBuf::from(home).join(r".local\share\pabrica");
    let mut places = Places::system(&data);
    if let Some(d) = std::env::var_os("PABRICA_TSGO_DIR") {
        places.bundled.insert(0, d.into());
    }
    let bus = EventBus::default();
    let cache = std::env::temp_dir().join("pabrica-lsp-real");
    let hub = Hub::new(
        Arc::new(SystemLaunch {
            places,
            cache,
            containers: Arc::new(pabrica_orchestrator::DevContainers),
        }),
        bus.clone(),
    );
    hub.set_root(&RowId::from("row_cc"), REPO.into());
    (hub, bus)
}

/// Where `token` first appears after `skip` earlier lines, as an LSP position (ASCII lines).
fn find(text: &str, token: &str, skip: usize) -> Value {
    for (i, line) in text.lines().enumerate().skip(skip) {
        if let Some(c) = line.find(token) {
            return json!({"line": i, "character": c + 1});
        }
    }
    panic!("{token} not found");
}

fn summary(v: &Value) -> String {
    let s = v.to_string();
    if s.len() > 300 {
        format!("{}…", &s[..300])
    } else {
        s
    }
}

/// Opens `rel`, then asks definition, references and hover at `token`. Retries while the
/// server is still loading the project. Returns what each gave, for the report.
async fn probe(
    hub: &Hub,
    rel: &str,
    token: &str,
    skip: usize,
) -> Vec<(String, Result<Value, String>)> {
    let row = RowId::from("row_cc");
    let path = Path::new(REPO).join(rel);
    let text = std::fs::read_to_string(&path).unwrap();
    let t0 = Instant::now();
    let status = hub.open(&row, &path, text.clone()).await;
    println!("\n== {rel}: {status:?} in {:?}", t0.elapsed());
    let Some(_) = status.server else {
        return vec![];
    };
    let uri = file_uri(&path).unwrap().as_str().to_string();
    let at = find(&text, token, skip);
    let mut out = Vec::new();
    for method in [
        "textDocument/definition",
        "textDocument/references",
        "textDocument/hover",
    ] {
        let mut params = json!({"textDocument": {"uri": uri}, "position": at});
        if method.ends_with("references") {
            params["context"] = json!({"includeDeclaration": true});
        }
        let t0 = Instant::now();
        let mut r = Err(String::new());
        // C# and C++ servers answer empty until the project has loaded.
        while t0.elapsed() < Duration::from_secs(90) {
            r = hub.request(&row, &path, method, params.clone()).await;
            let empty =
                matches!(&r, Ok(Value::Null)) || matches!(&r, Ok(Value::Array(a)) if a.is_empty());
            if !empty {
                break;
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
        match &r {
            Ok(v) => println!("{method} at {token} ({:?}): {}", t0.elapsed(), summary(v)),
            Err(e) => println!("{method} at {token}: error {e}"),
        }
        out.push((method.to_string(), r));
    }
    out
}

fn found(r: &[(String, Result<Value, String>)], method: &str) -> bool {
    r.iter().any(|(m, v)| {
        m.ends_with(method)
            && matches!(v, Ok(v) if !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()))
    })
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs C:\\Dev\\command-centre and real language servers"]
async fn real_servers_on_command_centre() {
    let (hub, bus) = hub();
    let diags = bus.subscribe(Topics::of(&[Topic::Lsp]));
    let ts = probe(
        &hub,
        r"AcceptanceTest\Elmo\AppHostE2ETest\modules\ExampleModule\example_module.spec.ts",
        "HomePage(",
        20,
    )
    .await;
    // tsgo's rename and diagnostics too.
    let row = RowId::from("row_cc");
    let spec = Path::new(REPO)
        .join(r"AcceptanceTest\Elmo\AppHostE2ETest\modules\ExampleModule\example_module.spec.ts");
    let text = std::fs::read_to_string(&spec).unwrap();
    let uri = file_uri(&spec).unwrap().as_str().to_string();
    let at = find(&text, "HomePage(", 20);
    for method in ["textDocument/prepareRename", "textDocument/rename"] {
        let params = json!({"textDocument": {"uri": uri}, "position": at, "newName": "StartPage"});
        let r = hub.request(&row, &spec, method, params).await;
        println!("{method}: {}", r.map(|v| summary(&v)).unwrap_or_else(|e| e));
    }
    hub.change(
        &row,
        &spec,
        2,
        format!("{text}\nconst broken: number = 'x';\n"),
    );
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(20) {
        if let Ok(Event::LspDiagnostics {
            path, diagnostics, ..
        }) = tokio::time::timeout(Duration::from_secs(20), diags.recv_async())
            .await
            .unwrap_or(Err(flume::RecvError::Disconnected))
        {
            println!(
                "diagnostics for {}: {}",
                path.display(),
                summary(&diagnostics)
            );
            if diagnostics.as_array().is_some_and(|a| !a.is_empty()) {
                break;
            }
        } else {
            println!("no diagnostics pushed; tsgo may want textDocument/diagnostic (pull)");
            break;
        }
    }
    let r = hub
        .request(
            &row,
            &spec,
            "textDocument/documentSymbol",
            json!({"textDocument": {"uri": uri}}),
        )
        .await;
    println!(
        "documentSymbol: {}",
        r.map(|v| summary(&v)).unwrap_or_else(|e| e)
    );
    let cs = probe(
        &hub,
        r"Customisations\ASICRegistryAndReporting\ASICCardholderCardsTile\ASICCardholderCardsTile\ASICCardPresentationModel.cs",
        "IASICCard",
        20,
    )
    .await;
    let yaml_path = Path::new(REPO).join("BuildVariables.yml");
    let row = RowId::from("row_cc");
    let st = hub
        .open(
            &row,
            &yaml_path,
            std::fs::read_to_string(&yaml_path).unwrap(),
        )
        .await;
    println!("\n== BuildVariables.yml: {st:?}");
    if st.server.is_some() {
        let uri = file_uri(&yaml_path).unwrap().as_str().to_string();
        let r = hub
            .request(
                &row,
                &yaml_path,
                "textDocument/documentSymbol",
                json!({"textDocument": {"uri": uri}}),
            )
            .await;
        println!(
            "documentSymbol: {}",
            r.map(|v| summary(&v)).unwrap_or_else(|e| e)
        );
    }
    let rb = Path::new(REPO).join(r"TestFramework");
    let rb_file = walk_first(&rb, "rb");
    if let Some(f) = rb_file {
        let st = hub
            .open(&row, &f, std::fs::read_to_string(&f).unwrap_or_default())
            .await;
        println!("\n== {}: {st:?}", f.display());
    }
    hub.stop(&row);
    assert!(found(&ts, "definition"), "tsgo finds the definition");
    println!(
        "C#: definition {}, references {}, hover {}",
        found(&cs, "definition"),
        found(&cs, "references"),
        found(&cs, "hover")
    );
}

/// clangd on the commands read from the repo's Visual Studio projects, kept in a new folder.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs C:\\Dev\\command-centre and clangd"]
async fn cpp_on_command_centre() {
    let data = tempfile::tempdir().unwrap();
    let bus = EventBus::default();
    let notes = bus.subscribe(Topics::of(&[Topic::Lsp]));
    let places = Places::system(data.path());
    let cache = data.path().to_path_buf();
    let hub = Hub::new(
        Arc::new(SystemLaunch {
            places,
            cache,
            containers: Arc::new(pabrica_orchestrator::DevContainers),
        }),
        bus,
    );
    let row = RowId::from("row_cc");
    hub.set_root(&row, REPO.into());
    let mut probes =
        vec![r"Customisations\Alcolizer\AlcolizerItemPart.cpp|updateRelatedDoors(@200".to_string()];
    let more = std::env::var("PABRICA_CPP_PROBES").unwrap_or_default();
    probes.extend(more.lines().map(str::to_string));
    let (mut tried, mut worked, mut first) = (0, 0, None);
    let mut last: Option<(PathBuf, String, Value)> = None;
    for p in &probes {
        // The tab closes a file before it opens the next.
        if let Some((path, ..)) = &last {
            hub.close(&row, path);
        }
        let mut parts = p.split('|');
        let rel = parts.next().unwrap();
        let path = Path::new(REPO).join(rel);
        let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
        let t0 = Instant::now();
        let status = hub.open(&row, &path, text.clone()).await;
        println!("\n== {rel}: {status:?} in {:?}", t0.elapsed());
        let uri = file_uri(&path).unwrap().as_str().to_string();
        for part in parts {
            let (token, skip) = part.rsplit_once('@').unwrap();
            let at = find(&text, token, skip.parse().unwrap());
            for method in ["definition", "references", "hover"] {
                let params = json!({
                    "textDocument": {"uri": uri}, "position": at,
                    "context": {"includeDeclaration": true},
                });
                let t = Instant::now();
                let m = format!("textDocument/{method}");
                let r = hub.request(&row, &path, &m, params).await;
                first.get_or_insert(t0.elapsed());
                tried += 1;
                let r = vec![(m, r)];
                let ok = found(&r, method);
                worked += ok as usize;
                let shown = r[0].1.as_ref().map(summary).unwrap_or_else(|e| e.clone());
                println!("{ok} {method} at {token} ({:?}): {shown}", t.elapsed());
            }
            last = Some((path.clone(), uri.clone(), at));
        }
    }
    for ev in notes.try_iter() {
        match ev {
            Event::LspNote { path, note, .. } => println!("{}: {note}", path.display()),
            Event::LspDiagnostics {
                path, diagnostics, ..
            } => println!(
                "{} diagnostics in {}: {}",
                diagnostics.as_array().map_or(0, Vec::len),
                path.display(),
                summary(&diagnostics)
            ),
            _ => {}
        }
    }
    println!("C++: {worked} of {tried} lookups worked; the first took {first:?}");
    if let Some(d) = std::env::var_os("PABRICA_CPP_KEEP") {
        println!("servers: {}", hub.running());
        tokio::time::sleep(Duration::from_secs(
            d.to_string_lossy().parse().unwrap_or(0),
        ))
        .await;
        // The index is built by now: the definition may move to a .cpp, with more references.
        let (path, uri, at) = last.unwrap();
        for m in ["textDocument/definition", "textDocument/references"] {
            let params = json!({
                "textDocument": {"uri": uri}, "position": at,
                "context": {"includeDeclaration": true},
            });
            let r = hub.request(&row, &path, m, params).await.unwrap();
            let mut files: Vec<&str> = r.as_array().map_or(vec![], |a| {
                a.iter().filter_map(|l| l["uri"].as_str()).collect()
            });
            files.dedup();
            println!("indexed {m}: {files:?}");
        }
        println!("kept in {}", data.keep().display());
    }
    hub.stop(&row);
    assert!(worked > 0, "clangd finds something");
}

fn walk_first(dir: &Path, ext: &str) -> Option<PathBuf> {
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Some(f) = walk_first(&p, ext) {
                return Some(f);
            }
        } else if p.extension().is_some_and(|x| x == ext) {
            return Some(p);
        }
    }
    None
}
