//! The Files tab's language servers, run by the engine behind `lsp.*` (E2, A2 in later.md).
//! One server per row, language and workspace; it starts on the first file opened and stops
//! when the row detail closes or after 15 minutes unused.

pub mod client;
pub mod inside;
#[cfg(test)]
mod inside_tests;
pub mod servers;
#[cfg(test)]
mod tests;
pub mod vcxproj;

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pabrica_core::{Event, EventBus, LspStatus, RowId};
use serde_json::Value;
use tokio::sync::OnceCell;

pub use client::LspClient;
use inside::{Inside, PathMap, Place};
use servers::{Places, Server};
use vcxproj::Prepared;

/// A started server, or the plain note saying why there is none.
pub type Started = Result<Arc<LspClient>, String>;

/// Starts servers: the real programs, or fakes in tests.
pub trait Launch: Send + Sync {
    /// Starts `server` in `ws` and runs the `initialize` handshake.
    fn start(
        &self,
        server: &'static Server,
        ws: &Workspace,
    ) -> Pin<Box<dyn Future<Output = Started> + Send>>;

    /// Where the server of a row with a dev container runs. It never starts the container.
    fn place(
        &self,
        _server: &'static Server,
        _root: &Path,
    ) -> Pin<Box<dyn Future<Output = Place> + Send + '_>> {
        Box::pin(async { Place::default() })
    }

    /// What clangd needs for Visual Studio projects.
    fn vs(&self) -> Option<vcxproj::Env> {
        None
    }
}

/// Where a server runs: its folder, and any arguments that come from it (a C# solution, a C++
/// project's compile commands).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Workspace {
    pub dir: PathBuf,
    pub args: Vec<String>,
    /// The server in the dev container that has this folder; else it runs on this PC.
    pub inside: Option<Inside>,
}

const LEFT: &str = "The language server in the dev container stopped, so the one on this PC is used. Types from packages may be missing.";

/// How long a dev container that did not run, or had no server, is not looked at again.
const LOOK_AGAIN: Duration = Duration::from_secs(30);

/// How long a server may take to answer `initialize`.
const INIT_TIMEOUT: Duration = Duration::from_secs(120);
/// A server unused this long stops; the next request starts it again.
pub const IDLE: Duration = Duration::from_secs(15 * 60);
/// Requests the Files tab may send: reads only, nothing that changes files on disk.
pub const METHODS: [&str; 12] = [
    "textDocument/definition",
    "textDocument/declaration",
    "textDocument/typeDefinition",
    "textDocument/implementation",
    "textDocument/references",
    "textDocument/hover",
    "textDocument/documentSymbol",
    "textDocument/documentHighlight",
    "textDocument/signatureHelp",
    "textDocument/prepareRename",
    // The edits come back for the window to apply; the server writes nothing.
    "textDocument/rename",
    "workspace/symbol",
];

/// The real programs, found by [`Places`].
pub struct SystemLaunch {
    pub places: Places,
    /// pabrica's cache folder, for clangd's compile commands and index.
    pub cache: PathBuf,
    pub containers: Arc<dyn crate::Containers>,
}

/// The server in a container, through `docker exec` with its input and output piped.
fn spawn_inside(server: &'static Server, ws: &Workspace, i: &Inside) -> Result<LspClient, String> {
    let p = (i.program(server)).ok_or_else(|| format!("{} is not known", i.name))?;
    let args: Vec<String> = p.args.iter().map(|a| (*a).to_owned()).collect();
    let args = i.container().exec_args(&i.path, &args, &[], false);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let map = PathMap::new(&ws.dir, &i.workdir)?;
    let name = format!("{} in the dev container", i.name);
    LspClient::spawn(&name, Path::new("docker"), &args, &ws.dir, Some(map))
        .map_err(|e| format!("Could not start {name}: {e}"))
}

impl Launch for SystemLaunch {
    fn start(
        &self,
        server: &'static Server,
        ws: &Workspace,
    ) -> Pin<Box<dyn Future<Output = Started> + Send>> {
        let found = self.places.find(server);
        let ws = ws.clone();
        Box::pin(async move {
            let client = match &ws.inside {
                Some(i) => spawn_inside(server, &ws, i)?,
                None => {
                    let (program, p) = found?;
                    let mut args: Vec<&str> = p.args.to_vec();
                    args.extend(ws.args.iter().map(String::as_str));
                    LspClient::spawn(p.name, &program, &args, &ws.dir, None)
                        .map_err(|e| format!("Could not start {}: {e}", p.name))?
                }
            };
            let name = client.name.clone();
            match tokio::time::timeout(INIT_TIMEOUT, client.initialize(ws.dir.clone())).await {
                Ok(Ok(())) => Ok(Arc::new(client)),
                Ok(Err(e)) => Err(format!("{name} did not start: {e}")),
                Err(_) => Err(format!(
                    "{name} did not answer within {} s.",
                    INIT_TIMEOUT.as_secs()
                )),
            }
        })
    }

    fn place(
        &self,
        server: &'static Server,
        root: &Path,
    ) -> Pin<Box<dyn Future<Output = Place> + Send + '_>> {
        let root = root.to_path_buf();
        Box::pin(async move { inside::place(&*self.containers, server, &root).await })
    }

    fn vs(&self) -> Option<vcxproj::Env> {
        Some(vcxproj::Env::system(&self.cache))
    }
}

type Key = (RowId, &'static str, Workspace);
type Cell = Arc<OnceCell<Started>>;

struct Doc {
    key: Key,
    language: &'static str,
    version: i32,
    text: String,
    /// Sent to the server with `didOpen` (false again after the server stops).
    opened: bool,
}

#[derive(Default)]
struct Inner {
    roots: HashMap<RowId, PathBuf>,
    servers: HashMap<Key, Cell>,
    docs: HashMap<(RowId, PathBuf), Doc>,
    /// The Visual Studio projects each row's C++ files came from.
    cpp: HashMap<RowId, Vec<Prepared>>,
    /// The rows of a repo that runs in a dev container.
    dev: HashSet<RowId>,
    /// Where the servers of such a row run, once looked up.
    places: HashMap<(RowId, &'static str), Looked>,
}

struct Looked {
    place: Place,
    /// When to look again, as the container can start later. `None` for one that is decided.
    again: Option<Instant>,
}

/// Every row's language servers and open files.
pub struct Hub {
    launch: Arc<dyn Launch>,
    bus: EventBus,
    inner: Mutex<Inner>,
}

impl Hub {
    pub fn new(launch: Arc<dyn Launch>, bus: EventBus) -> Arc<Self> {
        Arc::new(Self {
            launch,
            bus,
            inner: Mutex::default(),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn root(&self, row: &RowId) -> Option<PathBuf> {
        self.lock().roots.get(row).cloned()
    }

    /// The row's folder, from `row.folder`'s workspace.
    pub fn set_root(&self, row: &RowId, root: PathBuf) {
        self.lock().roots.insert(row.clone(), root);
    }

    /// Whether the row's repo runs in a dev container, so a server may have to run in it.
    pub fn set_container(&self, row: &RowId, on: bool) {
        let mut inner = self.lock();
        match on {
            true => inner.dev.insert(row.clone()),
            false => inner.dev.remove(row),
        };
    }

    async fn place(&self, row: &RowId, server: &'static Server, root: &Path) -> Place {
        let key = (row.clone(), server.id);
        {
            let inner = self.lock();
            if !inner.dev.contains(row) {
                return Place::default();
            }
            if let Some(p) = inner.places.get(&key)
                && p.again.is_none_or(|at| Instant::now() < at)
            {
                return p.place.clone();
            }
        }
        let place = self.launch.place(server, root).await;
        let again = (place.inside.is_none()).then(|| Instant::now() + LOOK_AGAIN);
        let mut inner = self.lock();
        // Two files opened at once get the same server.
        match inner.places.get(&key) {
            Some(p) if p.again.is_none() => p.place.clone(),
            _ => {
                let looked = Looked { place, again };
                inner
                    .places
                    .entry(key)
                    .insert_entry(looked)
                    .get()
                    .place
                    .clone()
            }
        }
    }

    /// Opens a file with its server, starting the server first. Never fails: a file with no
    /// server, or a server that cannot start, says so in the status.
    pub async fn open(&self, row: &RowId, path: &Path, text: String) -> LspStatus {
        let Some(root) = self.root(row) else {
            return note("Open the row's folder first.");
        };
        if !client::under(&root, path) {
            return note("This file is outside the row's folder.");
        }
        let Some((server, language)) = servers::for_path(path) else {
            return LspStatus::default();
        };
        let (ws, hint) = if server.id == servers::CPP.id {
            match self.cpp_workspace(row, &root, path).await {
                Ok(r) => r,
                Err(why) => return note(&why),
            }
        } else {
            let place = self.place(row, server, &root).await;
            let ws = workspace(server, &root, path);
            let inside = place.inside;
            if inside.is_some() {
                // Files opened before the container ran.
                self.move_files(&(row.clone(), server.id, ws.clone()), inside.clone());
            }
            (Workspace { inside, ..ws }, place.note)
        };
        let key = (row.clone(), server.id, ws);
        let doc = Doc {
            key: key.clone(),
            language,
            version: 1,
            text,
            opened: false,
        };
        self.lock()
            .docs
            .insert((row.clone(), path.to_path_buf()), doc);
        if server.id == servers::CPP.id {
            self.stop_unused(&key);
        }
        let asked_inside = key.2.inside.is_some();
        match self.client(row, path).await {
            Ok(c) => LspStatus {
                server: Some(c.name.clone()),
                note: match asked_inside && !c.inside() {
                    true => Some(LEFT.into()),
                    false => hint,
                },
            },
            Err(e) => note(&e),
        }
    }

    /// clangd's workspace: with the compile commands of the file's Visual Studio project, unless
    /// the repo brings its own. With it, a note when the project is a guess; the error says why
    /// the project was given up.
    async fn cpp_workspace(
        &self,
        row: &RowId,
        root: &Path,
        path: &Path,
    ) -> Result<(Workspace, Option<String>), String> {
        let project = if brings_commands(root, path) {
            None
        } else {
            self.cpp_project(row, root, path).await?
        };
        if let Some(p) = &project {
            let dir = p.dir.clone();
            let _ = tokio::task::spawn_blocking(move || vcxproj::used(&dir)).await;
        }
        let hint = project.as_ref().filter(|p| p.guess).map(|p| {
            let name = p.project.file_name().unwrap_or_default().to_string_lossy();
            format!("Finding this file's project took too long, so clangd uses the nearest as a guess: {name}.")
        });
        let args = match project {
            // The index gives definitions and references in the project's other files.
            Some(p) => vec![
                format!("--compile-commands-dir={}", p.dir.display()),
                "--background-index".into(),
                "--background-index-priority=background".into(),
                "-j=4".into(),
            ],
            None => vec!["--background-index=false".into()],
        };
        let ws = Workspace {
            dir: root.to_path_buf(),
            args,
            inside: None,
        };
        Ok((ws, hint))
    }

    async fn cpp_project(
        &self,
        row: &RowId,
        root: &Path,
        path: &Path,
    ) -> Result<Option<Prepared>, String> {
        let known = self.lock().cpp.get(row).cloned().unwrap_or_default();
        // Stay on a project already in use, so a shared header does not start another server.
        if let Some(p) = known.iter().find(|p| p.lists(path)) {
            return Ok(Some(self.refresh(row, root, p.clone()).await));
        }
        self.bus.publish(Event::LspNote {
            row: row.clone(),
            path: path.to_path_buf(),
            note: "Reading the Visual Studio project for clangd…".into(),
        });
        let (launch, r, f) = (self.launch.clone(), root.to_path_buf(), path.to_path_buf());
        let found = tokio::task::spawn_blocking(move || {
            launch.vs().map(|env| vcxproj::prepare(&env, &r, &f))
        })
        .await;
        Ok(match found {
            Ok(Some(Err(e))) if vcxproj::gave_up(&e) => return Err(e.to_string()),
            Ok(Some(Ok(Some(p)))) => {
                self.keep(row, p.clone());
                Some(p)
            }
            Ok(Some(Err(e))) => {
                tracing::warn!("compile commands for {}: {e}", path.display());
                None
            }
            _ => known.last().cloned(),
        })
    }

    fn keep(&self, row: &RowId, p: Prepared) {
        let mut inner = self.lock();
        let list = inner.cpp.entry(row.clone()).or_default();
        list.retain(|k| k.dir != p.dir);
        list.push(p);
    }

    /// Writes a project's compile commands again when a project file has changed.
    async fn refresh(&self, row: &RowId, root: &Path, p: Prepared) -> Prepared {
        let (launch, root, mut old) = (self.launch.clone(), root.to_path_buf(), p.clone());
        let new = tokio::task::spawn_blocking(move || {
            if !old.stale() {
                return None;
            }
            let new = vcxproj::write(&launch.vs()?, &root, &old.project);
            Some(new.unwrap_or_else(|e| {
                tracing::warn!("compile commands for {}: {e}", old.project.display());
                // The last good ones stay, and the next request does not read it all again.
                old.settle();
                old
            }))
        })
        .await;
        let Ok(Some(new)) = new else {
            return p;
        };
        self.keep(row, new.clone());
        // clangd looks at the new commands when a file changes: send the open ones again.
        let inner = self.lock();
        for ((r, path), doc) in &inner.docs {
            if r == row
                && doc.opened
                && new.lists(path)
                && let Some(Ok(c)) = inner.servers.get(&doc.key).and_then(|cell| cell.get())
                && let Ok(uri) = client::file_uri(path)
            {
                c.did_change(uri, doc.version, doc.text.clone());
            }
        }
        drop(inner);
        new
    }

    /// The new text of an open file; an older version than the last is dropped.
    pub fn change(&self, row: &RowId, path: &Path, version: i32, text: String) {
        let mut inner = self.lock();
        let Inner { servers, docs, .. } = &mut *inner;
        let Some(doc) = docs.get_mut(&(row.clone(), path.to_path_buf())) else {
            return;
        };
        if version <= doc.version {
            return;
        }
        doc.version = version;
        doc.text = text;
        if doc.opened
            && let Some(Ok(c)) = servers.get(&doc.key).and_then(|cell| cell.get())
            && let Ok(uri) = client::file_uri(path)
        {
            c.did_change(uri, version, doc.text.clone());
        }
    }

    pub fn close(&self, row: &RowId, path: &Path) {
        let mut inner = self.lock();
        let Some(doc) = inner.docs.remove(&(row.clone(), path.to_path_buf())) else {
            return;
        };
        if doc.opened
            && let Some(Ok(c)) = inner.servers.get(&doc.key).and_then(|cell| cell.get())
            && let Ok(uri) = client::file_uri(path)
        {
            c.did_close(uri);
        }
    }

    /// One read-only request to the server that has `path`, restarting it if it stopped idle.
    pub async fn request(
        &self,
        row: &RowId,
        path: &Path,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        if !METHODS.contains(&method) {
            return Err(format!("{method} is not a request the Files tab may send."));
        }
        let root = self.root(row).ok_or("Open the row's folder first.")?;
        // A server reads the files a request names: keep them inside the row's folder.
        if let Some(uri) = params.pointer("/textDocument/uri").and_then(Value::as_str) {
            match client::uri_path(&root, uri) {
                Some(p) if client::under(&root, &p) => {}
                _ => return Err("That file is outside the row's folder.".into()),
            }
        }
        let known = self.lock().cpp.get(row).cloned().unwrap_or_default();
        if let Some(p) = known.into_iter().find(|p| p.lists(path)) {
            self.refresh(row, &root, p).await;
        }
        let c = self.client(row, path).await?;
        let reply = c.request_value(method, params).await?;
        // The window reads the files a reply names.
        only_allowed(reply, &|uri| client::may_name(&root, c.inside(), uri))
    }

    /// The server for an open file. One in a container that stopped, or that does not start, is
    /// followed by the one on this PC.
    async fn client(&self, row: &RowId, path: &Path) -> Started {
        let (started, key) = self.start_for(row, path).await?;
        let gone = match &started {
            Ok(c) => c.ended(),
            Err(_) => true,
        };
        if key.2.inside.is_none() || !gone {
            return started;
        }
        if let Err(e) = &started {
            tracing::warn!("{e}");
        }
        let place = Place {
            inside: None,
            note: Some(LEFT.into()),
        };
        // One that ran ended with its container, which can start again.
        let again = (started.is_ok()).then(|| Instant::now() + LOOK_AGAIN);
        let left = Looked { place, again };
        self.lock().places.insert((key.0.clone(), key.1), left);
        self.move_files(&key, None);
        self.start_for(row, path).await?.0
    }

    /// Moves the files of a server to the one in a container, or to the one on this PC. Each
    /// opens there at its next request.
    fn move_files(&self, old: &Key, to: Option<Inside>) {
        let cell = {
            let mut inner = self.lock();
            for d in inner.docs.values_mut().filter(|d| d.key == *old) {
                d.key.2.inside = to.clone();
                d.opened = false;
            }
            inner.servers.remove(old)
        };
        shut(cell.into_iter().collect());
    }

    /// The server a file is set to use, started (and the file opened on it) if need be.
    async fn start_for(&self, row: &RowId, path: &Path) -> Result<(Started, Key), String> {
        let (cell, key) = {
            let mut inner = self.lock();
            let Inner { servers, docs, .. } = &mut *inner;
            let Some(doc) = docs.get(&(row.clone(), path.to_path_buf())) else {
                return Err("The file is not open with a language server.".into());
            };
            let cell = servers.entry(doc.key.clone()).or_default().clone();
            (cell, doc.key.clone())
        };
        let started = cell
            .get_or_init(|| {
                let server = servers::SERVERS
                    .iter()
                    .find(|s| s.id == key.1)
                    .copied()
                    .unwrap_or(&servers::TYPESCRIPT);
                let f = self.launch.start(server, &key.2);
                let (bus, row, root) = (self.bus.clone(), row.clone(), self.root(row));
                async move {
                    let c = f.await?;
                    forward_diagnostics(&c, bus, row, root.unwrap_or_default());
                    Ok(c)
                }
            })
            .await
            .clone();
        let c = match started {
            Ok(c) if !c.ended() => c,
            other => return Ok((other, key)),
        };
        let mut inner = self.lock();
        if let Some(doc) = inner.docs.get_mut(&(row.clone(), path.to_path_buf()))
            && !doc.opened
            && let Ok(uri) = client::file_uri(path)
        {
            c.did_open(uri, doc.language, doc.text.clone());
            doc.opened = true;
        }
        drop(inner);
        Ok((Ok(c), key))
    }

    /// Stops a row's servers and forgets its files, e.g. when the row detail closes.
    pub fn stop(&self, row: &RowId) {
        let gone: Vec<Cell> = {
            let mut inner = self.lock();
            inner.docs.retain(|(r, _), _| r != row);
            inner.roots.remove(row);
            inner.cpp.remove(row);
            inner.dev.remove(row);
            inner.places.retain(|(r, _), _| r != row);
            let keys: Vec<Key> = inner
                .servers
                .keys()
                .filter(|k| &k.0 == row)
                .cloned()
                .collect();
            keys.iter()
                .filter_map(|k| inner.servers.remove(k))
                .collect()
        };
        shut(gone);
    }

    /// Stops servers unused for `max`; their files reopen on them the next time they are asked.
    pub fn stop_idle(&self, max: Duration) {
        let gone: Vec<Cell> = {
            let mut inner = self.lock();
            let idle: Vec<Key> = inner
                .servers
                .iter()
                .filter(|(_, cell)| matches!(cell.get(), Some(Ok(c)) if c.idle() >= max))
                .map(|(k, _)| k.clone())
                .collect();
            for d in inner.docs.values_mut() {
                if idle.contains(&d.key) {
                    d.opened = false;
                }
            }
            idle.iter()
                .filter_map(|k| inner.servers.remove(k))
                .collect()
        };
        shut(gone);
    }

    /// Stops the row's other servers like `keep` with no file open: each clangd holds its
    /// project in memory, and going from file to file can cross many projects.
    fn stop_unused(&self, keep: &Key) {
        let gone: Vec<Cell> = {
            let mut inner = self.lock();
            let Inner { servers, docs, .. } = &mut *inner;
            servers
                .extract_if(|k, _| {
                    k.0 == keep.0
                        && k.1 == keep.1
                        && k != keep
                        && !docs.values().any(|d| d.key == *k)
                })
                .map(|(_, cell)| cell)
                .collect()
        };
        shut(gone);
    }

    /// How many servers run or are starting, for tests.
    pub fn running(&self) -> usize {
        self.lock().servers.len()
    }
}

fn shut(cells: Vec<Cell>) {
    for cell in cells {
        if let Some(Ok(c)) = cell.get() {
            c.shutdown();
        }
    }
}

fn note(s: &str) -> LspStatus {
    LspStatus {
        server: None,
        note: Some(s.into()),
    }
}

/// Whether the repo has compile commands of its own above `file`; clangd finds those itself.
fn brings_commands(root: &Path, file: &Path) -> bool {
    file.ancestors()
        .skip(1)
        .take_while(|d| client::under(root, d))
        .any(|d| {
            [
                "compile_commands.json",
                "build/compile_commands.json",
                "compile_flags.txt",
            ]
            .iter()
            .any(|f| d.join(f).is_file())
        })
}

/// The folder a server runs in: the row's folder, except C#, which wants the nearest solution.
pub fn workspace(server: &Server, root: &Path, file: &Path) -> Workspace {
    let plain = Workspace {
        dir: root.to_path_buf(),
        args: vec![],
        inside: None,
    };
    if server.id != servers::CSHARP.id {
        return plain;
    }
    let mut dir = file.parent();
    while let Some(d) = dir.filter(|d| client::under(root, d)) {
        let mut slns: Vec<PathBuf> = std::fs::read_dir(d)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("sln")))
                    .collect()
            })
            .unwrap_or_default();
        slns.sort();
        if let Some(sln) = slns.first() {
            return Workspace {
                dir: d.to_path_buf(),
                args: vec!["--solution".into(), sln.display().to_string()],
                inside: None,
            };
        }
        dir = d.parent();
    }
    plain
}

/// A reply without the places the server may not name. An edit with one is refused whole.
fn only_allowed(mut reply: Value, may: &dyn Fn(&str) -> bool) -> Result<Value, String> {
    if !names_other(&reply, may) {
        return Ok(reply);
    }
    tracing::warn!("a language server named a file it may not");
    match &mut reply {
        Value::Array(all) => {
            all.retain(|v| !names_other(v, may));
            Ok(reply)
        }
        Value::Object(o) if o.contains_key("changes") || o.contains_key("documentChanges") => {
            Err("The language server wants to change a file outside the row's folder.".into())
        }
        _ => Ok(Value::Null),
    }
}

/// Whether a `uri` anywhere in `v`, or a URI that is a key, is one the server may not name.
fn names_other(v: &Value, may: &dyn Fn(&str) -> bool) -> bool {
    match v {
        Value::Array(a) => a.iter().any(|v| names_other(v, may)),
        Value::Object(o) => o.iter().any(|(k, v)| {
            let uri = v.as_str().filter(|_| k.to_lowercase().ends_with("uri"));
            uri.is_some_and(|u| !may(u)) || !may(k) || names_other(v, may)
        }),
        _ => false,
    }
}

/// Publishes the server's diagnostics as `Event::LspDiagnostics`, paths spelled as on disk.
fn forward_diagnostics(c: &LspClient, bus: EventBus, row: RowId, root: PathBuf) {
    let rx = c.diagnostics();
    tokio::spawn(async move {
        while let Ok(p) = rx.recv_async().await {
            // Checked before the disk is asked how the path is spelled.
            let path = client::uri_path(&root, p.uri.as_str());
            let Some(path) = path.filter(|p| client::under(&root, p)) else {
                continue;
            };
            bus.publish(Event::LspDiagnostics {
                row: row.clone(),
                path: client::real_case(&root, path),
                diagnostics: serde_json::to_value(p.diagnostics).unwrap_or_default(),
            });
        }
    });
}
