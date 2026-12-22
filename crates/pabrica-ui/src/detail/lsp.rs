//! The Files tab's language server client. The engine runs the servers behind `lsp.*`
//! (orchestrator `lsp/`); this side only sends typed requests to it and reads the replies.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use lsp_types as lt;
use pabrica_core::{Command, EngineHandle, Reply, RowId};

/// One open file's language server, reached through the engine.
#[derive(Clone)]
pub struct LspClient {
    engine: EngineHandle,
    row: RowId,
    /// The open file; the engine picks the server by it.
    path: PathBuf,
    /// The server's name, e.g. "tsgo".
    pub name: String,
}

impl LspClient {
    pub fn new(engine: EngineHandle, row: RowId, path: PathBuf, name: String) -> Self {
        Self {
            engine,
            row,
            path,
            name,
        }
    }

    pub fn named(self, name: String) -> Self {
        Self { name, ..self }
    }

    /// Sends a request; the future resolves with its typed result.
    pub fn request<R: lt::request::Request>(
        &self,
        params: R::Params,
    ) -> impl Future<Output = Result<R::Result, String>> + Send + 'static {
        let cmd = Command::LspRequest {
            row: self.row.clone(),
            path: self.path.clone(),
            method: R::METHOD.into(),
            params: serde_json::to_value(params).unwrap_or_default(),
        };
        let engine = self.engine.clone();
        async move {
            match engine.call(cmd).await {
                Ok(Reply::LspResult(v)) => serde_json::from_value(v).map_err(|e| e.to_string()),
                Ok(_) => Err("The engine sent no answer.".into()),
                Err(e) => Err(e.message),
            }
        }
    }

    /// The whole text after an edit; run the future in the background.
    pub fn did_change(
        &self,
        version: i32,
        text: String,
    ) -> impl Future<Output = ()> + Send + 'static {
        self.send(Command::LspChange {
            row: self.row.clone(),
            path: self.path.clone(),
            version,
            text,
        })
    }

    pub fn did_close(&self) -> impl Future<Output = ()> + Send + 'static {
        self.send(Command::LspClose {
            row: self.row.clone(),
            path: self.path.clone(),
        })
    }

    fn send(&self, cmd: Command) -> impl Future<Output = ()> + Send + 'static {
        let engine = self.engine.clone();
        async move {
            let _ = engine.call(cmd).await;
        }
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
}

fn position(uri: lt::Uri, at: lt::Position) -> lt::TextDocumentPositionParams {
    lt::TextDocumentPositionParams {
        text_document: lt::TextDocumentIdentifier::new(uri),
        position: at,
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::time::Duration;

    fn uri(s: &str) -> lt::Uri {
        lt::Uri::from_str(s).unwrap()
    }

    /// A tiny block_on, so the tests need no runtime.
    fn block<T>(f: impl Future<Output = T>) -> T {
        use std::sync::Arc;
        use std::task::{Context, Poll, Wake, Waker};
        struct Unpark(std::thread::Thread);
        impl Wake for Unpark {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
        let mut cx = Context::from_waker(&waker);
        let mut f = std::pin::pin!(f);
        loop {
            if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
            std::thread::park_timeout(Duration::from_millis(50));
        }
    }

    /// An engine that answers `lsp.request` with `answer(method, params)` and records every command.
    fn engine(
        answer: impl Fn(&str, &Value) -> Value + Send + 'static,
    ) -> (EngineHandle, flume::Receiver<Command>) {
        let (handle, inbox) = EngineHandle::channel();
        let (seen_tx, seen) = flume::unbounded();
        std::thread::spawn(move || {
            while let Ok(env) = inbox.requests.recv() {
                let r = match &env.command {
                    Command::LspRequest { method, params, .. } => {
                        Ok(Reply::LspResult(answer(method, params)))
                    }
                    _ => Ok(Reply::Ok),
                };
                let _ = seen_tx.send(env.command);
                let _ = env.reply.send(r);
            }
        });
        (handle, seen)
    }

    #[test]
    fn requests_go_through_the_engine_typed_and_edits_follow() {
        let (engine, seen) = engine(|method, _| match method {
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
        let path = PathBuf::from("C:/r/a.ts");
        let client = LspClient::new(engine, RowId::from("row_1"), path.clone(), "tsgo".into());
        let a = uri("file:///C:/r/a.ts");
        let at = lt::Position::new(0, 4);
        let defs = block(client.definition(a.clone(), at)).unwrap();
        assert_eq!(defs[0].target_uri.as_str(), "file:///C:/r/b.ts");
        assert_eq!(
            defs[0].target_selection_range.start,
            lt::Position::new(3, 2)
        );
        match seen.recv_timeout(Duration::from_secs(5)).unwrap() {
            Command::LspRequest {
                row,
                path: p,
                method,
                params,
            } => {
                assert_eq!(
                    (row.as_str(), p, method.as_str()),
                    ("row_1", path.clone(), "textDocument/definition")
                );
                assert_eq!(params["position"]["character"], 4);
            }
            c => panic!("{c:?}"),
        }
        let refs = block(client.references(a.clone(), at)).unwrap();
        assert_eq!(
            refs.iter().map(|l| l.range.start.line).collect::<Vec<_>>(),
            [0, 9]
        );
        let hover = block(client.hover(a.clone(), at)).unwrap().unwrap();
        assert!(
            matches!(hover.contents, lt::HoverContents::Markup(m) if m.value == "const x: number")
        );
        assert!(
            block(client.document_symbols(a)).unwrap().is_none(),
            "null is none"
        );
        block(client.did_change(2, "let x = 2".into()));
        block(client.did_close());
        let rest: Vec<Command> = seen.drain().collect();
        assert!(rest.iter().any(
            |c| matches!(c, Command::LspChange { version: 2, text, .. } if text == "let x = 2")
        ));
        assert!(rest.iter().any(|c| matches!(c, Command::LspClose { .. })));
    }

    #[test]
    fn an_engine_error_comes_back_as_its_message() {
        let (handle, inbox) = EngineHandle::channel();
        std::thread::spawn(move || {
            while let Ok(env) = inbox.requests.recv() {
                let _ = env.reply.send(Err(pabrica_core::EngineError::new(
                    pabrica_core::ErrorCode::Rule,
                    "someone else's code",
                )));
            }
        });
        let client = LspClient::new(handle, RowId::from("row_1"), "a.ts".into(), String::new());
        let e = block(client.hover(uri("file:///a.ts"), lt::Position::new(0, 0))).unwrap_err();
        assert_eq!(e, "someone else's code");
    }

    #[test]
    fn symbols_come_in_both_shapes() {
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
}
