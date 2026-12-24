//! A small LSP client: JSON-RPC over a language server's stdio (E2 in DECISIONS). Framing
//! comes from `lsp-server`, types from `lsp-types` 0.97 (gpui-component's).

use std::collections::HashMap;
use std::future::Future;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lsp_server::{Message, Notification, Request, RequestId, Response};
use lsp_types as lt;
use pabrica_core::ProcessGroup;
use serde_json::Value;

use super::inside::PathMap;

type Reply = Result<Value, String>;
type Pending = Arc<Mutex<HashMap<RequestId, flume::Sender<Reply>>>>;
type Process = (std::process::Child, Option<Arc<dyn ProcessGroup>>);

/// How long a server in a container has to exit, as only it can end itself there.
const EXIT_WAIT: Duration = Duration::from_secs(3);

/// A running language server, or a fake one in tests.
pub struct LspClient {
    /// What it is, e.g. "tsgo", for the Files tab.
    pub name: String,
    /// Messages go to a writer thread, so sending never blocks the engine loop.
    out: flume::Sender<Message>,
    pending: Pending,
    next_id: AtomicI32,
    last_used: Mutex<Instant>,
    process: Mutex<Option<Process>>,
    diagnostics: flume::Receiver<lt::PublishDiagnosticsParams>,
    /// It runs in a container, where paths and process ids differ.
    inside: bool,
    /// Its output ended.
    ended: Arc<AtomicBool>,
}

impl LspClient {
    /// Talks to a server over `read` and `write`; a reader thread routes its replies.
    pub fn over(
        name: impl Into<String>,
        read: impl io::Read + Send + 'static,
        write: impl Write + Send + 'static,
    ) -> Self {
        Self::mapped(name, read, write, None)
    }

    /// The same, with every path mapped to and from the server's container.
    pub fn mapped(
        name: impl Into<String>,
        read: impl io::Read + Send + 'static,
        write: impl Write + Send + 'static,
        map: Option<PathMap>,
    ) -> Self {
        let (inside, to) = (map.is_some(), map.clone());
        let (out, rx) = flume::unbounded::<Message>();
        let pending: Pending = Arc::default();
        let (diag_tx, diagnostics) = flume::unbounded();
        let mut write = write;
        std::thread::Builder::new()
            .name("lsp-writer".into())
            .spawn(move || {
                for mut msg in rx.iter() {
                    if let Some(m) = &to {
                        m.to_inside(&mut msg);
                    }
                    if msg.write(&mut write).and_then(|_| write.flush()).is_err() {
                        break;
                    }
                }
            })
            .ok();
        let (o, p) = (out.clone(), pending.clone());
        let ended = Arc::new(AtomicBool::new(false));
        let end = ended.clone();
        std::thread::Builder::new()
            .name("lsp-reader".into())
            .spawn(move || {
                read_loop(BufReader::new(read), &o, &p, &diag_tx, map.as_ref(), &end);
            })
            .ok();
        Self {
            name: name.into(),
            out,
            pending,
            next_id: AtomicI32::new(1),
            last_used: Mutex::new(Instant::now()),
            process: Mutex::new(None),
            diagnostics,
            inside,
            ended,
        }
    }

    /// Starts `program args` in `cwd`, in a process group so its children go with it.
    pub fn spawn(
        name: &str,
        program: &Path,
        args: &[&str],
        cwd: &Path,
        map: Option<PathMap>,
    ) -> io::Result<Self> {
        let mut cmd = std::process::Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        pabrica_agents::contain::prepare_contained(&mut cmd);
        let mut child = cmd.spawn()?;
        let group = match pabrica_agents::contain::contain(child.id())
            .and_then(|g| pabrica_agents::contain::resume(child.id()).map(|_| g))
        {
            Ok(g) => g,
            Err(e) => {
                let _ = child.kill();
                return Err(e);
            }
        };
        let (Some(stdout), Some(stdin)) = (child.stdout.take(), child.stdin.take()) else {
            let _ = child.kill();
            return Err(io::Error::other("no pipes to the language server"));
        };
        let client = Self::mapped(name, stdout, stdin, map);
        *lock(&client.process) = Some((child, group));
        Ok(client)
    }

    /// The server's `publishDiagnostics` notifications, in the order they came.
    pub fn diagnostics(&self) -> flume::Receiver<lt::PublishDiagnosticsParams> {
        self.diagnostics.clone()
    }

    /// Sends a request by method name; the future resolves with the raw result.
    pub fn request_value(
        &self,
        method: &str,
        params: Value,
    ) -> impl Future<Output = Result<Value, String>> + Send + 'static {
        *lock(&self.last_used) = Instant::now();
        let id = RequestId::from(self.next_id.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = flume::bounded(1);
        lock(&self.pending).insert(id.clone(), tx);
        let sent = self
            .out
            .send(Request::new(id.clone(), method.into(), params).into());
        if sent.is_err() {
            lock(&self.pending).remove(&id);
        }
        async move {
            sent.map_err(|_| "The language server stopped.".to_string())?;
            rx.recv_async()
                .await
                .map_err(|_| "The language server stopped.".to_string())?
        }
    }

    /// Sends a request; the future resolves with its typed result.
    pub fn request<R: lt::request::Request>(
        &self,
        params: R::Params,
    ) -> impl Future<Output = Result<R::Result, String>> + Send + 'static {
        let params = serde_json::to_value(params).unwrap_or_default();
        let f = self.request_value(R::METHOD, params);
        async move { serde_json::from_value(f.await?).map_err(|e| e.to_string()) }
    }

    pub fn notify<N: lt::notification::Notification>(&self, params: N::Params) {
        *lock(&self.last_used) = Instant::now();
        let _ = self
            .out
            .send(Notification::new(N::METHOD.into(), params).into());
    }

    /// The `initialize` handshake, with the folder as the one workspace folder.
    pub async fn initialize(&self, root: PathBuf) -> Result<(), String> {
        let uri = file_uri(&root)?;
        let name = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        #[allow(deprecated)]
        let params = lt::InitializeParams {
            // A server ends when this process is gone, and a container does not see it.
            process_id: (!self.inside).then(std::process::id),
            root_uri: Some(uri.clone()),
            workspace_folders: Some(vec![lt::WorkspaceFolder { uri, name }]),
            capabilities: client_capabilities(),
            ..Default::default()
        };
        self.request::<lt::request::Initialize>(params).await?;
        self.notify::<lt::notification::Initialized>(lt::InitializedParams {});
        Ok(())
    }

    pub fn did_open(&self, uri: lt::Uri, language_id: &str, text: String) {
        self.notify::<lt::notification::DidOpenTextDocument>(lt::DidOpenTextDocumentParams {
            text_document: lt::TextDocumentItem::new(uri, language_id.into(), 1, text),
        });
    }

    /// The whole text after an edit (full sync: simple, and fast enough for one open file).
    pub fn did_change(&self, uri: lt::Uri, version: i32, text: String) {
        self.notify::<lt::notification::DidChangeTextDocument>(lt::DidChangeTextDocumentParams {
            text_document: lt::VersionedTextDocumentIdentifier::new(uri, version),
            content_changes: vec![lt::TextDocumentContentChangeEvent {
                range: None,
                range_length: None,
                text,
            }],
        });
    }

    pub fn did_close(&self, uri: lt::Uri) {
        self.notify::<lt::notification::DidCloseTextDocument>(lt::DidCloseTextDocumentParams {
            text_document: lt::TextDocumentIdentifier::new(uri),
        });
    }

    pub fn inside(&self) -> bool {
        self.inside
    }

    /// Whether the server's output ended: it stopped, or its container did.
    pub fn ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }

    /// How long since the last request or notification.
    pub fn idle(&self) -> Duration {
        lock(&self.last_used).elapsed()
    }

    /// Asks the server to exit, then ends its process group either way.
    pub fn shutdown(&self) {
        let _ = self
            .out
            .send(Request::new(RequestId::from(0), "shutdown".into(), Value::Null).into());
        let _ = self
            .out
            .send(Notification::new("exit".into(), Value::Null).into());
        if let Some((mut child, group)) = lock(&self.process).take() {
            if self.inside {
                std::thread::spawn(move || {
                    let end = Instant::now() + EXIT_WAIT;
                    while Instant::now() < end && matches!(child.try_wait(), Ok(None)) {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    drop(group);
                });
                return;
            }
            let _ = child.kill();
            drop(group);
        }
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn read_loop(
    mut read: impl BufRead,
    out: &flume::Sender<Message>,
    pending: &Pending,
    diagnostics: &flume::Sender<lt::PublishDiagnosticsParams>,
    map: Option<&PathMap>,
    ended: &AtomicBool,
) {
    while let Ok(Some(mut msg)) = Message::read(&mut read) {
        if let Some(m) = map {
            m.to_host(&mut msg);
        }
        match msg {
            Message::Response(r) => {
                if let Some(tx) = lock(pending).remove(&r.id) {
                    let _ = tx.send(r.response_result.map_err(|e| e.message));
                }
            }
            Message::Request(r) => {
                let _ = out.send(Response::new_ok(r.id, answer(&r.method, &r.params)).into());
            }
            Message::Notification(n) if n.method == "textDocument/publishDiagnostics" => {
                if let Ok(p) = serde_json::from_value(n.params) {
                    let _ = diagnostics.send(p);
                }
            }
            Message::Notification(_) => {}
        }
    }
    // Before the senders go, so who hears of it finds the server ended.
    ended.store(true, Ordering::SeqCst);
    // Dropping the senders fails every request still waiting.
    lock(pending).clear();
}

/// What we answer a server's own request: settings it asks for are empty, anything else null.
fn answer(method: &str, params: &Value) -> Value {
    match method {
        // One `null` per item asked for: "no settings, use your defaults".
        "workspace/configuration" => Value::Array(
            params["items"]
                .as_array()
                .map(|a| a.iter().map(|_| Value::Null).collect())
                .unwrap_or_default(),
        ),
        _ => Value::Null,
    }
}

fn client_capabilities() -> lt::ClientCapabilities {
    let goto = || {
        Some(lt::GotoCapability {
            link_support: Some(true),
            ..Default::default()
        })
    };
    lt::ClientCapabilities {
        text_document: Some(lt::TextDocumentClientCapabilities {
            definition: goto(),
            declaration: goto(),
            type_definition: goto(),
            implementation: goto(),
            hover: Some(lt::HoverClientCapabilities {
                content_format: Some(vec![lt::MarkupKind::Markdown, lt::MarkupKind::PlainText]),
                ..Default::default()
            }),
            references: Some(Default::default()),
            rename: Some(lt::RenameClientCapabilities {
                prepare_support: Some(true),
                ..Default::default()
            }),
            synchronization: Some(Default::default()),
            document_symbol: Some(lt::DocumentSymbolClientCapabilities {
                hierarchical_document_symbol_support: Some(true),
                ..Default::default()
            }),
            publish_diagnostics: Some(Default::default()),
            ..Default::default()
        }),
        workspace: Some(lt::WorkspaceClientCapabilities {
            symbol: Some(Default::default()),
            workspace_folders: Some(true),
            configuration: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// `file:///C:/a%20b/c.ts` for `C:\a b\c.ts`.
pub fn file_uri(path: &Path) -> Result<lt::Uri, String> {
    use std::str::FromStr;
    let s = path.to_string_lossy().replace('\\', "/");
    let s = s.strip_prefix("//?/").unwrap_or(&s);
    let mut out = String::from("file://");
    if !s.starts_with('/') {
        out.push('/');
    }
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/:".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    lt::Uri::from_str(&out).map_err(|e| format!("{out}: {e}"))
}

/// The path on this PC a `file:` URI names; `None` for any other scheme. A share is refused
/// unless the row's folder `root` is on it: opening one can offer my login to its host.
pub fn uri_path(root: &Path, uri: &str) -> Option<PathBuf> {
    let p = any_path(uri)?;
    let mut parts = p.components();
    let here = match parts.next() {
        Some(Component::Prefix(d)) => matches!(d.kind(), Prefix::Disk(_)) && p.is_absolute(),
        _ => !cfg!(windows) && p.is_absolute(),
    };
    let up = parts.any(|c| c == Component::ParentDir);
    (!up && (here || under(root, &p))).then_some(p)
}

/// Whether a server may name `uri`: any place that is no file, and the files of [`uri_path`].
/// A server in a container knows only the row's folder.
pub fn may_name(root: &Path, inside: bool, uri: &str) -> bool {
    let file = uri
        .get(..5)
        .is_some_and(|s| s.eq_ignore_ascii_case("file:"));
    !file || uri_path(root, uri).is_some_and(|p| !inside || under(root, &p))
}

fn any_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(rest.len());
    let mut it = rest.bytes();
    while let Some(b) = it.next() {
        if b == b'%' {
            let hex = [it.next()?, it.next()?];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            bytes.push(b);
        }
    }
    let s = String::from_utf8(bytes).ok()?;
    // `/C:/x` is a Windows drive path; drop the leading slash.
    let s = match s.as_bytes() {
        [b'/', d, b':', ..] if d.is_ascii_alphabetic() => s[1..].to_string(),
        _ => s,
    };
    Some(PathBuf::from(if cfg!(windows) {
        s.replace('/', "\\")
    } else {
        s
    }))
}

/// Whether `path` is inside `root`, ignoring case on Windows (servers lowercase drives).
pub fn under(root: &Path, path: &Path) -> bool {
    if cfg!(windows) {
        let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
        let (r, p) = (norm(root), norm(path));
        let r = r.trim_end_matches('\\');
        p == r || p.starts_with(&format!("{r}\\"))
    } else {
        path.starts_with(root)
    }
}

/// `p` spelled as under `root` when it is there in another case.
pub fn as_under(root: &Path, p: PathBuf) -> PathBuf {
    let (r, s) = (root.to_string_lossy(), p.to_string_lossy());
    if cfg!(windows)
        && let (Some(head), Some(tail)) = (s.get(..r.len()), s.get(r.len()..))
        && head.eq_ignore_ascii_case(&r)
    {
        return PathBuf::from(format!("{r}{tail}"));
    }
    p
}

/// `p` as the disk spells it (tsgo lowercases whole paths); else as under `root`.
pub fn real_case(root: &Path, p: PathBuf) -> PathBuf {
    match std::fs::canonicalize(&p) {
        Ok(c) if cfg!(windows) => {
            let s = c.to_string_lossy();
            PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s))
        }
        Ok(c) => c,
        Err(_) => as_under(root, p),
    }
}
