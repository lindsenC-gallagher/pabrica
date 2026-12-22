//! A small LSP client for the Files tab: JSON-RPC over a language server's stdio (E2 in
//! DECISIONS). Framing comes from `lsp-server`, types from `lsp-types` 0.97 (gpui-component's).

use std::collections::HashMap;
use std::ffi::OsStr;
use std::future::Future;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lsp_server::{Message, Notification, Request, RequestId, Response};
use lsp_types as lt;
use pabrica_core::ProcessGroup;
use serde_json::Value;

/// The TypeScript server's program name and the hint when it is missing.
pub const TS_SERVER: &str = "typescript-language-server";
pub const TS_INSTALL_HINT: &str = "npm i -g typescript-language-server typescript";

type Reply = Result<Value, String>;
type Pending = Arc<Mutex<HashMap<RequestId, flume::Sender<Reply>>>>;
type Writer = Arc<Mutex<Box<dyn Write + Send>>>;
type Process = (std::process::Child, Option<Arc<dyn ProcessGroup>>);

/// A running language server, or a fake one in tests.
pub struct LspClient {
    writer: Writer,
    pending: Pending,
    next_id: AtomicI32,
    last_used: Mutex<Instant>,
    process: Mutex<Option<Process>>,
    diagnostics: flume::Receiver<lt::PublishDiagnosticsParams>,
}

impl LspClient {
    /// Talks to a server over `read` and `write`; a reader thread routes its replies.
    pub fn over(read: impl io::Read + Send + 'static, write: impl Write + Send + 'static) -> Self {
        let writer: Writer = Arc::new(Mutex::new(Box::new(write)));
        let pending: Pending = Arc::default();
        let (w, p) = (writer.clone(), pending.clone());
        let (diag_tx, diagnostics) = flume::unbounded();
        std::thread::Builder::new()
            .name("lsp-reader".into())
            .spawn(move || read_loop(BufReader::new(read), &w, &p, &diag_tx))
            .ok();
        Self {
            writer,
            pending,
            next_id: AtomicI32::new(1),
            last_used: Mutex::new(Instant::now()),
            process: Mutex::new(None),
            diagnostics,
        }
    }

    /// The server's `publishDiagnostics` notifications, in the order they came.
    pub fn diagnostics(&self) -> flume::Receiver<lt::PublishDiagnosticsParams> {
        self.diagnostics.clone()
    }

    /// The symbols of one file (`textDocument/documentSymbol`).
    pub fn document_symbols(
        &self,
        uri: lt::Uri,
    ) -> impl Future<Output = Result<Option<lt::DocumentSymbolResponse>, String>> + Send + 'static
    {
        self.request::<lt::request::DocumentSymbolRequest>(lt::DocumentSymbolParams {
            text_document: lt::TextDocumentIdentifier::new(uri),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        })
    }

    /// Symbols across the workspace matching `query` (`workspace/symbol`).
    pub fn workspace_symbols(
        &self,
        query: String,
    ) -> impl Future<Output = Result<Vec<WorkspaceHit>, String>> + Send + 'static {
        let f = self.request::<lt::request::WorkspaceSymbolRequest>(lt::WorkspaceSymbolParams {
            query,
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        });
        async move { Ok(workspace_hits(f.await?)) }
    }

    /// Starts `program args` in `cwd`, in a process group so its children go with it.
    pub fn spawn(program: &Path, args: &[&str], cwd: &Path) -> io::Result<Self> {
        let mut cmd = std::process::Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        pabrica_contain::prepare_contained(&mut cmd);
        let mut child = cmd.spawn()?;
        let group = match pabrica_contain::contain(child.id())
            .and_then(|g| pabrica_contain::resume(child.id()).map(|_| g))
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
        let client = Self::over(stdout, stdin);
        *lock(&client.process) = Some((child, group));
        Ok(client)
    }

    /// Sends a request; the future resolves with its typed result.
    pub fn request<R: lt::request::Request>(
        &self,
        params: R::Params,
    ) -> impl Future<Output = Result<R::Result, String>> + Send + 'static {
        *lock(&self.last_used) = Instant::now();
        let id = RequestId::from(self.next_id.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = flume::bounded(1);
        lock(&self.pending).insert(id.clone(), tx);
        let sent = write(
            &self.writer,
            Request::new(id.clone(), R::METHOD.into(), params),
        );
        if sent.is_err() {
            lock(&self.pending).remove(&id);
        }
        async move {
            sent.map_err(|e| e.to_string())?;
            let value = rx
                .recv_async()
                .await
                .map_err(|_| "The language server stopped.".to_string())??;
            serde_json::from_value(value).map_err(|e| e.to_string())
        }
    }

    pub fn notify<N: lt::notification::Notification>(&self, params: N::Params) {
        *lock(&self.last_used) = Instant::now();
        let _ = write(&self.writer, Notification::new(N::METHOD.into(), params));
    }

    /// The `initialize` handshake, with the folder as the one workspace folder.
    pub async fn initialize(self: Arc<Self>, root: PathBuf) -> Result<(), String> {
        let uri = file_uri(&root)?;
        let name = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let params = lt::InitializeParams {
            process_id: Some(std::process::id()),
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

    pub fn definition(
        &self,
        uri: lt::Uri,
        at: lt::Position,
    ) -> impl Future<Output = Result<Vec<lt::LocationLink>, String>> + Send + 'static {
        let f = self.request::<lt::request::GotoDefinition>(lt::GotoDefinitionParams {
            text_document_position_params: position(uri, at),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        });
        async move { Ok(links(f.await?)) }
    }

    pub fn references(
        &self,
        uri: lt::Uri,
        at: lt::Position,
    ) -> impl Future<Output = Result<Vec<lt::Location>, String>> + Send + 'static {
        let f = self.request::<lt::request::References>(lt::ReferenceParams {
            text_document_position: position(uri, at),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
            context: lt::ReferenceContext {
                include_declaration: true,
            },
        });
        async move { Ok(f.await?.unwrap_or_default()) }
    }

    pub fn hover(
        &self,
        uri: lt::Uri,
        at: lt::Position,
    ) -> impl Future<Output = Result<Option<lt::Hover>, String>> + Send + 'static {
        self.request::<lt::request::HoverRequest>(lt::HoverParams {
            text_document_position_params: position(uri, at),
            work_done_progress_params: Default::default(),
        })
    }

    /// How long since the last request or notification.
    pub fn idle(&self) -> Duration {
        lock(&self.last_used).elapsed()
    }

    /// Asks the server to exit, then ends its process group either way.
    pub fn shutdown(&self) {
        let _ = write(
            &self.writer,
            Request::new(RequestId::from(0), "shutdown".into(), Value::Null),
        );
        let _ = write(&self.writer, Notification::new("exit".into(), Value::Null));
        if let Some((mut child, group)) = lock(&self.process).take() {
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

fn write(writer: &Writer, msg: impl Into<Message>) -> io::Result<()> {
    let mut w = lock(writer);
    msg.into().write(&mut *w)?;
    w.flush()
}

fn read_loop(
    mut read: impl BufRead,
    writer: &Writer,
    pending: &Pending,
    diagnostics: &flume::Sender<lt::PublishDiagnosticsParams>,
) {
    while let Ok(Some(msg)) = Message::read(&mut read) {
        match msg {
            Message::Response(r) => {
                if let Some(tx) = lock(pending).remove(&r.id) {
                    let _ = tx.send(r.response_result.map_err(|e| e.message));
                }
            }
            // We offer no client features, so a plain null answers anything the server asks.
            Message::Request(r) => {
                let _ = write(writer, Response::new_ok(r.id, Value::Null));
            }
            Message::Notification(n) if n.method == "textDocument/publishDiagnostics" => {
                if let Ok(p) = serde_json::from_value(n.params) {
                    let _ = diagnostics.send(p);
                }
            }
            Message::Notification(_) => {}
        }
    }
    // Dropping the senders fails every request still waiting.
    lock(pending).clear();
}

fn position(uri: lt::Uri, at: lt::Position) -> lt::TextDocumentPositionParams {
    lt::TextDocumentPositionParams {
        text_document: lt::TextDocumentIdentifier::new(uri),
        position: at,
    }
}

fn client_capabilities() -> lt::ClientCapabilities {
    lt::ClientCapabilities {
        text_document: Some(lt::TextDocumentClientCapabilities {
            definition: Some(lt::GotoCapability {
                link_support: Some(true),
                ..Default::default()
            }),
            hover: Some(lt::HoverClientCapabilities {
                content_format: Some(vec![lt::MarkupKind::Markdown, lt::MarkupKind::PlainText]),
                ..Default::default()
            }),
            references: Some(Default::default()),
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
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// One `workspace/symbol` answer: its name, kind, file, place (UTF-16) and container.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceHit {
    pub name: String,
    pub kind: lt::SymbolKind,
    pub uri: lt::Uri,
    pub at: lt::Position,
    pub container: Option<String>,
}

/// Both shapes of a `workspace/symbol` reply, flattened.
pub fn workspace_hits(r: Option<lt::WorkspaceSymbolResponse>) -> Vec<WorkspaceHit> {
    match r {
        None => vec![],
        Some(lt::WorkspaceSymbolResponse::Flat(v)) => v
            .into_iter()
            .map(|s| WorkspaceHit {
                name: s.name,
                kind: s.kind,
                uri: s.location.uri,
                at: s.location.range.start,
                container: s.container_name,
            })
            .collect(),
        Some(lt::WorkspaceSymbolResponse::Nested(v)) => v
            .into_iter()
            .map(|s| {
                let (uri, at) = match s.location {
                    lt::OneOf::Left(l) => (l.uri, l.range.start),
                    lt::OneOf::Right(w) => (w.uri, lt::Position::default()),
                };
                WorkspaceHit {
                    name: s.name,
                    kind: s.kind,
                    uri,
                    at,
                    container: s.container_name,
                }
            })
            .collect(),
    }
}

/// The UTF-16 column (LSP's unit) of character column `chars` on `line`.
pub fn utf16_col(line: &str, chars: u32) -> u32 {
    line.chars()
        .take(chars as usize)
        .map(|c| c.len_utf16() as u32)
        .sum()
}

/// The character column (the editor's unit) of UTF-16 column `units` on `line`.
pub fn char_col(line: &str, units: u32) -> u32 {
    let mut used = 0;
    line.chars()
        .take_while(|c| {
            used += c.len_utf16() as u32;
            used <= units
        })
        .count() as u32
}

/// An editor position (character column) as an LSP one (UTF-16 column).
pub fn to_lsp(text: &gpui_component::input::Rope, at: lt::Position) -> lt::Position {
    use gpui_component::input::RopeExt as _;
    let line = text.slice_line(at.line as usize).to_string();
    lt::Position::new(at.line, utf16_col(&line, at.character))
}

/// An LSP position (UTF-16 column) as an editor one (character column).
pub fn from_lsp(text: &gpui_component::input::Rope, at: lt::Position) -> lt::Position {
    use gpui_component::input::RopeExt as _;
    let line = text.slice_line(at.line as usize).to_string();
    lt::Position::new(at.line, char_col(&line, at.character))
}

/// Every shape a definition reply can take, as links (what the editor's hook wants).
pub fn links(r: Option<lt::GotoDefinitionResponse>) -> Vec<lt::LocationLink> {
    let from = |l: lt::Location| lt::LocationLink {
        origin_selection_range: None,
        target_uri: l.uri,
        target_range: l.range,
        target_selection_range: l.range,
    };
    match r {
        None => vec![],
        Some(lt::GotoDefinitionResponse::Scalar(l)) => vec![from(l)],
        Some(lt::GotoDefinitionResponse::Array(ls)) => ls.into_iter().map(from).collect(),
        Some(lt::GotoDefinitionResponse::Link(ls)) => ls,
    }
}

/// The LSP language id for a file, when the TypeScript server handles it.
pub fn ts_language_id(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        _ => return None,
    })
}

/// `file:///C:/a%20b/c.ts` for `C:\a b\c.ts`.
pub fn file_uri(path: &Path) -> Result<lt::Uri, String> {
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

/// The local path a `file:` URI names; `None` for any other scheme.
pub fn uri_path(uri: &lt::Uri) -> Option<PathBuf> {
    let rest = uri.as_str().strip_prefix("file://")?;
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

/// Finds `name` on `path_var` (PATH), trying each extension (PATHEXT on Windows), as `where` does.
pub fn find_on_path(name: &str, path_var: Option<&OsStr>, exts: &[&str]) -> Option<PathBuf> {
    std::env::split_paths(path_var?).find_map(|dir| {
        exts.iter()
            .map(|ext| dir.join(format!("{name}{ext}")))
            .find(|p| p.is_file())
    })
}

/// The extensions to try for a program name on this OS.
pub fn program_exts() -> Vec<String> {
    if cfg!(windows) {
        let var = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        var.split(';')
            .filter(|e| !e.is_empty())
            .map(str::to_lowercase)
            .collect()
    } else {
        vec![String::new()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    /// A fake server on in-memory pipes: answers each request with `answer(method, params)`.
    fn fake(
        answer: impl Fn(&str, &Value) -> Value + Send + 'static,
    ) -> (Arc<LspClient>, flume::Receiver<(String, Value)>) {
        let (c2s_r, c2s_w) = io::pipe().unwrap();
        let (s2c_r, mut s2c_w) = io::pipe().unwrap();
        let (seen_tx, seen) = flume::unbounded();
        thread::spawn(move || {
            let mut r = BufReader::new(c2s_r);
            while let Ok(Some(msg)) = Message::read(&mut r) {
                match msg {
                    Message::Request(req) => {
                        // Ask the client something first: it must answer and keep going.
                        Message::Request(Request::new(
                            RequestId::from(99),
                            "window/workDoneProgress/create".into(),
                            Value::Null,
                        ))
                        .write(&mut s2c_w)
                        .unwrap();
                        let result = answer(&req.method, &req.params);
                        let _ = seen_tx.send((req.method.clone(), req.params));
                        Message::Response(Response::new_ok(req.id, result))
                            .write(&mut s2c_w)
                            .unwrap();
                    }
                    Message::Notification(n) => {
                        let _ = seen_tx.send((n.method, n.params));
                    }
                    Message::Response(r) => {
                        let _ = seen_tx.send(("response".into(), serde_json::json!(r.id)));
                    }
                }
            }
        });
        (Arc::new(LspClient::over(s2c_r, c2s_w)), seen)
    }

    /// A tiny block_on, so the tests need no runtime.
    fn block<T>(f: impl Future<Output = T>) -> T {
        use std::task::{Context, Poll, Wake, Waker};
        struct Unpark(thread::Thread);
        impl Wake for Unpark {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = Waker::from(Arc::new(Unpark(thread::current())));
        let mut cx = Context::from_waker(&waker);
        let mut f = std::pin::pin!(f);
        loop {
            if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
            thread::park_timeout(Duration::from_millis(50));
        }
    }

    fn uri(s: &str) -> lt::Uri {
        lt::Uri::from_str(s).unwrap()
    }

    #[test]
    fn the_client_frames_requests_and_routes_each_reply_to_its_caller() {
        let (client, seen) = fake(|method, _| match method {
            "initialize" => serde_json::json!({"capabilities": {}}),
            "textDocument/definition" => serde_json::json!({
                "uri": "file:///C:/r/b.ts",
                "range": {"start": {"line": 3, "character": 2}, "end": {"line": 3, "character": 7}}
            }),
            "textDocument/references" => serde_json::json!([
                {"uri": "file:///C:/r/a.ts", "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}},
                {"uri": "file:///C:/r/c.ts", "range": {"start": {"line": 9, "character": 4}, "end": {"line": 9, "character": 5}}}
            ]),
            "textDocument/hover" => {
                serde_json::json!({"contents": {"kind": "markdown", "value": "const x: number"}})
            }
            _ => Value::Null,
        });
        block(client.clone().initialize(PathBuf::from("C:/r"))).unwrap();
        let (m, p) = seen.recv().unwrap();
        assert_eq!(m, "initialize");
        assert_eq!(p["workspaceFolders"][0]["uri"], "file:///C:/r");
        assert_eq!(
            p["capabilities"]["textDocument"]["definition"]["linkSupport"],
            true
        );
        // The client answered the server's own request, then said initialized.
        let rest: Vec<String> = (0..2).map(|_| seen.recv().unwrap().0).collect();
        assert!(rest.contains(&"response".to_string()), "{rest:?}");
        assert!(rest.contains(&"initialized".to_string()), "{rest:?}");

        let a = uri("file:///C:/r/a.ts");
        client.did_open(a.clone(), "typescript", "let x = 1".into());
        client.did_change(a.clone(), 2, "let x = 2".into());
        let at = lt::Position::new(0, 4);
        let defs = block(client.definition(a.clone(), at)).unwrap();
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].target_uri.as_str(), "file:///C:/r/b.ts");
        assert_eq!(
            defs[0].target_selection_range.start,
            lt::Position::new(3, 2)
        );

        let refs = block(client.references(a.clone(), at)).unwrap();
        assert_eq!(
            refs.iter().map(|l| l.range.start.line).collect::<Vec<_>>(),
            [0, 9]
        );
        let hover = block(client.hover(a, at)).unwrap().unwrap();
        assert!(
            matches!(hover.contents, lt::HoverContents::Markup(m) if m.value == "const x: number")
        );
        let methods: Vec<String> = seen.drain().map(|(m, _)| m).collect();
        assert!(methods.contains(&"textDocument/didOpen".to_string()));
        assert!(methods.contains(&"textDocument/didChange".to_string()));
    }

    #[test]
    fn a_null_definition_is_empty_and_a_dead_server_fails_waiting_requests() {
        let (client, _seen) = fake(|_, _| Value::Null);
        let a = uri("file:///x.ts");
        assert!(
            block(client.definition(a.clone(), lt::Position::new(0, 0)))
                .unwrap()
                .is_empty()
        );

        let (r, w) = io::pipe().unwrap();
        let (sr, sw) = io::pipe().unwrap();
        let client = LspClient::over(sr, w);
        let pending = client.definition(a, lt::Position::new(0, 0));
        drop(sw);
        drop(r);
        assert!(block(pending).is_err());
    }

    #[test]
    fn published_diagnostics_reach_the_client_and_symbols_come_in_both_shapes() {
        let (s2c_r, mut s2c_w) = io::pipe().unwrap();
        let (_c2s_r, c2s_w) = io::pipe().unwrap();
        let client = LspClient::over(s2c_r, c2s_w);
        let params = serde_json::json!({
            "uri": "file:///C:/r/a.ts",
            "diagnostics": [{"range": {"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 4}}, "message": "nope", "severity": 1}]
        });
        Message::Notification(Notification::new(
            "textDocument/publishDiagnostics".into(),
            params,
        ))
        .write(&mut s2c_w)
        .unwrap();
        let got = client
            .diagnostics()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(got.uri.as_str(), "file:///C:/r/a.ts");
        assert_eq!(got.diagnostics[0].message, "nope");

        let loc = lt::Location::new(
            uri("file:///a.ts"),
            lt::Range::new(lt::Position::new(4, 2), lt::Position::new(4, 3)),
        );
        #[allow(deprecated)]
        let flat = lt::SymbolInformation {
            name: "go".into(),
            kind: lt::SymbolKind::FUNCTION,
            tags: None,
            deprecated: None,
            location: loc.clone(),
            container_name: Some("Door".into()),
        };
        let hits = workspace_hits(Some(lt::WorkspaceSymbolResponse::Flat(vec![flat])));
        assert_eq!(
            (hits[0].name.as_str(), hits[0].at),
            ("go", lt::Position::new(4, 2))
        );
        let nested = lt::WorkspaceSymbol {
            name: "open".into(),
            kind: lt::SymbolKind::METHOD,
            tags: None,
            container_name: None,
            location: lt::OneOf::Left(loc),
            data: None,
        };
        let hits = workspace_hits(Some(lt::WorkspaceSymbolResponse::Nested(vec![nested])));
        assert_eq!(hits[0].kind, lt::SymbolKind::METHOD);
        assert!(workspace_hits(None).is_empty());
    }

    #[test]
    fn links_take_every_definition_shape() {
        let l = lt::Location::new(uri("file:///a.ts"), lt::Range::default());
        assert_eq!(links(Some(l.clone().into())).len(), 1);
        assert_eq!(
            links(Some(lt::GotoDefinitionResponse::Array(vec![l.clone(), l]))).len(),
            2
        );
        assert!(links(None).is_empty());
    }

    #[test]
    fn paths_round_trip_through_file_uris() {
        let p = if cfg!(windows) {
            PathBuf::from(r"C:\Dev\my repo\src\a#b.ts")
        } else {
            PathBuf::from("/home/me/my repo/src/a#b.ts")
        };
        let u = file_uri(&p).unwrap();
        assert!(u.as_str().contains("my%20repo"), "{}", u.as_str());
        assert!(u.as_str().contains("a%23b.ts"), "{}", u.as_str());
        assert_eq!(uri_path(&u).unwrap(), p);
        assert_eq!(uri_path(&uri("https://example.com/x")), None);
        if cfg!(windows) {
            assert!(u.as_str().starts_with("file:///C:/Dev/"));
        }
    }

    #[test]
    fn only_typescript_and_javascript_files_get_the_server() {
        assert_eq!(ts_language_id(Path::new("a.tsx")), Some("typescriptreact"));
        assert_eq!(ts_language_id(Path::new("a.MJS")), Some("javascript"));
        assert_eq!(ts_language_id(Path::new("a.cs")), None);
        assert_eq!(ts_language_id(Path::new("Makefile")), None);
    }

    #[test]
    fn the_server_is_found_on_path_with_its_extension() {
        let dir = std::env::temp_dir().join(format!("pabrica-lsp-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(b.join("tls.cmd"), "").unwrap();
        let path = std::env::join_paths([&a, &b]).unwrap();
        assert_eq!(
            find_on_path("tls", Some(&path), &[".exe", ".cmd"]),
            Some(b.join("tls.cmd"))
        );
        assert_eq!(find_on_path("nope", Some(&path), &[".exe", ".cmd"]), None);
        assert_eq!(find_on_path("tls", None, &[".cmd"]), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
