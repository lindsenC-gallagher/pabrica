//! The Files tab's language servers, run by the engine behind `lsp.*` (E2, A2 in later.md).
//! One server per row, language and workspace; it starts on the first file opened and stops
//! when the row detail closes or after 15 minutes unused.

pub mod client;
pub mod servers;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pabrica_core::{Event, EventBus, LspStatus, RowId};
use serde_json::Value;
use tokio::sync::OnceCell;

pub use client::LspClient;
use servers::{Places, Server};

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
}

/// Where a server runs: its folder, and any arguments that come from it (a C# solution).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Workspace {
    pub dir: PathBuf,
    pub args: Vec<String>,
}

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
            let (program, p) = found?;
            let mut args: Vec<&str> = p.args.to_vec();
            args.extend(ws.args.iter().map(String::as_str));
            let client = LspClient::spawn(p.name, &program, &args, &ws.dir)
                .map_err(|e| format!("Could not start {}: {e}", p.name))?;
            match tokio::time::timeout(INIT_TIMEOUT, client.initialize(ws.dir.clone())).await {
                Ok(Ok(())) => Ok(Arc::new(client)),
                Ok(Err(e)) => Err(format!("{} did not start: {e}", p.name)),
                Err(_) => Err(format!(
                    "{} did not answer within {} s.",
                    p.name,
                    INIT_TIMEOUT.as_secs()
                )),
            }
        })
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
        let key = (row.clone(), server.id, workspace(server, &root, path));
        let doc = Doc {
            key,
            language,
            version: 1,
            text,
            opened: false,
        };
        self.lock()
            .docs
            .insert((row.clone(), path.to_path_buf()), doc);
        match self.client(row, path).await {
            Ok(c) => LspStatus {
                server: Some(c.name.clone()),
                note: None,
            },
            Err(e) => note(&e),
        }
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
            match client::uri_path(uri) {
                Some(p) if client::under(&root, &p) => {}
                _ => return Err("That file is outside the row's folder.".into()),
            }
        }
        let c = self.client(row, path).await?;
        c.request_value(method, params).await
    }

    /// The server for an open file, started (and the file opened on it) if need be.
    async fn client(&self, row: &RowId, path: &Path) -> Started {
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
        let c = started?;
        let mut inner = self.lock();
        if let Some(doc) = inner.docs.get_mut(&(row.clone(), path.to_path_buf()))
            && !doc.opened
            && let Ok(uri) = client::file_uri(path)
        {
            c.did_open(uri, doc.language, doc.text.clone());
            doc.opened = true;
        }
        Ok(c)
    }

    /// Stops a row's servers and forgets its files, e.g. when the row detail closes.
    pub fn stop(&self, row: &RowId) {
        let gone: Vec<Cell> = {
            let mut inner = self.lock();
            inner.docs.retain(|(r, _), _| r != row);
            inner.roots.remove(row);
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

/// The folder a server runs in: the row's folder, except C#, which wants the nearest solution.
pub fn workspace(server: &Server, root: &Path, file: &Path) -> Workspace {
    let plain = Workspace {
        dir: root.to_path_buf(),
        args: vec![],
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
            };
        }
        dir = d.parent();
    }
    plain
}

/// Publishes the server's diagnostics as `Event::LspDiagnostics`, paths spelled as on disk.
fn forward_diagnostics(c: &LspClient, bus: EventBus, row: RowId, root: PathBuf) {
    let rx = c.diagnostics();
    tokio::spawn(async move {
        while let Ok(p) = rx.recv_async().await {
            let Some(path) = client::uri_path(p.uri.as_str()) else {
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
