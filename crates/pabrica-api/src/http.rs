//! The local endpoint pabrica's browser extension calls (`extension/` in this repo).
//!
//! Security rules (2026-12-20): a per-install secret, exact `Origin` and `Host` checks, no
//! wildcard CORS, the extension is a plain API client with no session (DECISIONS C7), it never
//! calls window-only, `app.*` or `secret.*` methods, and never acts on an untrusted row. An agent on
//! this PC could read the secret, so a call is also checked by who makes it (`peer.rs`).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use pabrica_core::{Access, Command, EngineHandle, EntityRef, PrRef, Reply, RowKind};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Request headers past this are refused.
const MAX_HEAD: usize = 16 * 1024;
/// Request bodies past this are refused.
pub const MAX_BODY: usize = 1 << 20;

/// The only methods the extension may call. Reads, plus the four writes its buttons need.
pub const EXTENSION_METHODS: &[&str] = &[
    "version",
    "board.get",
    "row.get",
    "pr.get",
    "pr.diff",
    "pr.findings",
    "pr.page",
    "pr.skill",
    "workitem.get",
    "workitem.checks",
    "workitem.fix",
    "inbox.get",
    "robot.jobs",
    "chat.for",
    "chat.get",
    "chat.send",
];

/// What the endpoint checks each request against.
#[derive(Clone, Debug)]
pub struct ExtensionSettings {
    pub port: u16,
    /// Exact `Origin` values allowed, e.g. `chrome-extension://abc...`.
    pub origins: Vec<String>,
    pub secret: String,
    /// Where `pr.page` saves summary pages.
    pub pages: PathBuf,
}

/// `Host` must name this port on loopback, which stops DNS rebinding.
pub fn host_ok(host: Option<&str>, port: u16) -> bool {
    host.is_some_and(|h| h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}"))
}

/// `Origin` must be one of the configured ones, exactly. `null` and wildcards never pass.
pub fn origin_ok<'a>(origin: Option<&'a str>, allowed: &[String]) -> Option<&'a str> {
    origin.filter(|o| *o != "null" && !o.contains('*') && allowed.iter().any(|a| a == o))
}

/// Compares in time that does not depend on where the strings differ.
pub fn secret_ok(given: Option<&str>, want: &str) -> bool {
    let Some(given) = given else { return false };
    if want.is_empty() || given.len() != want.len() {
        return false;
    }
    given
        .bytes()
        .zip(want.bytes())
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

/// On the allow-list, and never window-only, `app.*` or `secret.*`, whatever the list says.
pub fn method_ok(method: &str) -> bool {
    !method.starts_with("app.")
        && !method.starts_with("secret.")
        && EXTENSION_METHODS.contains(&method)
        && Command::info(method).is_some_and(|m| m.access != Access::WindowOnly)
}

/// A page token: 32 lowercase hex characters, as `pr.page` makes them.
pub fn page_token_ok(token: &str) -> bool {
    token.len() == 32
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// One parsed request.
#[derive(Debug, Default, PartialEq)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// An answer: status, extra headers, body.
#[derive(Debug, PartialEq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    fn json(status: u16, v: &Value) -> Self {
        Self {
            status,
            headers: vec![("Content-Type", "application/json".into())],
            body: v.to_string().into_bytes(),
        }
    }

    fn error(status: u16, message: &str) -> Self {
        Self::json(
            status,
            &json!({ "ok": false, "error": { "message": message } }),
        )
    }

    fn with_cors(mut self, origin: &str) -> Self {
        self.headers
            .push(("Access-Control-Allow-Origin", origin.to_owned()));
        self.headers.push(("Vary", "Origin".into()));
        self
    }

    fn bytes(&self) -> Vec<u8> {
        let reason = match self.status {
            200 => "OK",
            204 => "No Content",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            405 => "Method Not Allowed",
            413 => "Payload Too Large",
            _ => "Error",
        };
        let mut out = format!("HTTP/1.1 {} {reason}\r\n", self.status);
        for (k, v) in &self.headers {
            out.push_str(&format!("{k}: {v}\r\n"));
        }
        out.push_str(&format!(
            "Content-Length: {}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\n\r\n",
            self.body.len()
        ));
        let mut b = out.into_bytes();
        b.extend_from_slice(&self.body);
        b
    }
}

/// Reads one request: headers up to [`MAX_HEAD`], a body up to [`MAX_BODY`].
pub async fn read_request<R: AsyncReadExt + Unpin>(r: &mut R) -> Result<HttpRequest, u16> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEAD {
            return Err(413);
        }
        let n = r.read(&mut chunk).await.map_err(|_| 400u16)?;
        if n == 0 {
            return Err(400);
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = std::str::from_utf8(&buf[..end]).map_err(|_| 400u16)?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (method, path) = (
        first.next().unwrap_or_default(),
        first.next().unwrap_or_default(),
    );
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    let mut req = HttpRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        headers,
        body: buf[end + 4..].to_vec(),
    };
    let len: usize = match req.header("content-length") {
        Some(v) => v.parse().map_err(|_| 400u16)?,
        None => 0,
    };
    if len > MAX_BODY {
        return Err(413);
    }
    while req.body.len() < len {
        let n = r.read(&mut chunk).await.map_err(|_| 400u16)?;
        if n == 0 {
            return Err(400);
        }
        req.body.extend_from_slice(&chunk[..n]);
    }
    req.body.truncate(len);
    Ok(req)
}

/// Numbers the extension's requests, so the engine knows them from other socket calls.
static NEXT: AtomicU64 = AtomicU64::new(pabrica_core::FROM_EXTENSION);

/// Answers one request. The engine handle is a plain socket client with no session.
pub async fn handle(
    req: &HttpRequest,
    s: &ExtensionSettings,
    engine: &EngineHandle,
) -> HttpResponse {
    if !host_ok(req.header("host"), s.port) {
        return HttpResponse::error(403, "wrong Host");
    }
    if req.method == "GET"
        && let Some(token) = req.path.strip_prefix("/page/")
    {
        return page(&s.pages, token);
    }
    let Some(origin) = origin_ok(req.header("origin"), &s.origins) else {
        return HttpResponse::error(403, "this Origin may not call pabrica");
    };
    if req.path != "/api" {
        return HttpResponse::error(404, "not found").with_cors(origin);
    }
    match req.method.as_str() {
        "OPTIONS" => {
            let mut r = HttpResponse {
                status: 204,
                headers: vec![
                    ("Access-Control-Allow-Methods", "POST".into()),
                    (
                        "Access-Control-Allow-Headers",
                        "content-type, x-pabrica-secret".into(),
                    ),
                    ("Access-Control-Max-Age", "600".into()),
                ],
                body: Vec::new(),
            };
            r = r.with_cors(origin);
            r
        }
        "POST" => call(req, s, engine).await.with_cors(origin),
        _ => HttpResponse::error(405, "POST only").with_cors(origin),
    }
}

async fn call(req: &HttpRequest, s: &ExtensionSettings, engine: &EngineHandle) -> HttpResponse {
    if !secret_ok(req.header("x-pabrica-secret"), &s.secret) {
        return HttpResponse::error(401, "wrong or missing secret");
    }
    let Ok(body) = serde_json::from_slice::<Value>(&req.body) else {
        return HttpResponse::error(400, "the body is not JSON");
    };
    let method = body
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !method_ok(method) {
        return HttpResponse::error(403, &format!("the extension may not call {method}"));
    }
    let params = body.get("params").cloned().unwrap_or(Value::Null);
    let cmd = match Command::from_method(method, params) {
        Ok(c) => c,
        Err(e) => return HttpResponse::error(400, &e.message),
    };
    let caller = engine
        .for_socket()
        .with_connection(NEXT.fetch_add(1, Ordering::Relaxed))
        .as_session(None);
    if cmd.writes()
        && let Some(pr) = target_pr(&cmd)
        && untrusted(&caller, &pr).await
    {
        return HttpResponse::error(
            403,
            "that PR is someone else's code: act on it from pabrica",
        );
    }
    match caller.call(cmd).await {
        Ok(reply) => HttpResponse::json(
            200,
            &json!({ "ok": true, "result": reply.to_result_value() }),
        ),
        Err(e) => HttpResponse::json(
            200,
            &json!({ "ok": false, "error": { "code": e.code, "message": e.message } }),
        ),
    }
}

/// The PR a write acts on, when it names one.
fn target_pr(cmd: &Command) -> Option<PrRef> {
    match cmd {
        Command::PrSkill { pr, .. } => Some(pr.clone()),
        Command::ChatFor {
            target: EntityRef::Pr(pr),
            ..
        } => Some(pr.clone()),
        _ => None,
    }
}

/// An open row has the PR and holds someone else's code: a PR review row, or a row pabrica
/// runs on the host because its code is untrusted.
async fn untrusted(engine: &EngineHandle, pr: &PrRef) -> bool {
    let board = engine
        .call(Command::BoardGet {
            filter: Default::default(),
        })
        .await;
    let Ok(Reply::Board(b)) = board else {
        return true; // cannot tell, so refuse
    };
    for r in b.rows.iter().filter(|r| r.row.pr.as_ref() == Some(pr)) {
        if r.row.kind == RowKind::PrReview {
            return true;
        }
        let detail = engine
            .call(Command::RowGet {
                id: r.row.id.clone(),
            })
            .await;
        let host_untrusted = matches!(
            detail,
            Ok(Reply::Row(d)) if d.runs_in == Some(pabrica_core::RunsIn::Host(pabrica_core::HostReason::Untrusted))
        );
        if host_untrusted {
            return true;
        }
    }
    false
}

/// A saved summary page, by its token. It runs no script and loads nothing but images.
fn page(dir: &Path, token: &str) -> HttpResponse {
    if !page_token_ok(token) {
        return HttpResponse::error(404, "no such page");
    }
    match std::fs::read(dir.join(format!("{token}.html"))) {
        Ok(body) => HttpResponse {
            status: 200,
            headers: vec![
                ("Content-Type", "text/html; charset=utf-8".into()),
                (
                    "Content-Security-Policy",
                    "default-src 'none'; style-src 'unsafe-inline'; img-src https: data:".into(),
                ),
            ],
            body,
        },
        Err(_) => HttpResponse::error(404, "no such page"),
    }
}

/// The per-install secret in `<data>/extension/secret.txt`, made on first use.
pub fn extension_secret(data_dir: &Path) -> std::io::Result<String> {
    let path = data_dir.join("extension").join("secret.txt");
    if let Ok(s) = std::fs::read_to_string(&path)
        && s.trim().len() >= 32
    {
        return Ok(s.trim().to_owned());
    }
    let secret = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    std::fs::create_dir_all(path.parent().unwrap_or(data_dir))?;
    std::fs::write(&path, &secret)?;
    Ok(secret)
}

/// Says why the client of a connection (its address, then ours) may not call.
pub type ClientCheck = fn(SocketAddr, SocketAddr) -> Result<(), String>;

/// Serves `s` on 127.0.0.1 until the runtime stops, to clients that pass `check`.
pub async fn serve_extension(
    listener: tokio::net::TcpListener,
    s: ExtensionSettings,
    engine: EngineHandle,
    check: ClientCheck,
) {
    let s = Arc::new(s);
    let open = Arc::new(tokio::sync::Semaphore::new(crate::MAX_CONNECTIONS));
    loop {
        let Ok((conn, _)) = listener.accept().await else {
            continue;
        };
        let Ok(slot) = open.clone().try_acquire_owned() else {
            continue;
        };
        let (s, engine) = (s.clone(), engine.clone());
        tokio::spawn(async move {
            answer(conn, &s, &engine, check).await;
            drop(slot);
        });
    }
}

async fn answer(
    mut conn: TcpStream,
    s: &ExtensionSettings,
    engine: &EngineHandle,
    check: ClientCheck,
) {
    let read = tokio::time::timeout(std::time::Duration::from_secs(10), read_request(&mut conn));
    let resp = match read.await {
        Ok(Ok(req)) => match may_call(&req, &conn, check).await {
            Ok(()) => handle(&req, s, engine).await,
            Err(why) => {
                let r = HttpResponse::error(403, &why);
                match origin_ok(req.header("origin"), &s.origins) {
                    Some(o) => r.with_cors(o),
                    None => r,
                }
            }
        },
        Ok(Err(code)) => HttpResponse::error(code, "bad request"),
        Err(_) => return,
    };
    let _ = conn.write_all(&resp.bytes()).await;
    let _ = conn.shutdown().await;
}

/// Checks who sends a call. Preflights and summary pages need no secret, so they pass.
async fn may_call(req: &HttpRequest, conn: &TcpStream, check: ClientCheck) -> Result<(), String> {
    const FAILED: &str = "pabrica could not check which program is calling";
    if req.method != "POST" {
        return Ok(());
    }
    let (Ok(client), Ok(server)) = (conn.peer_addr(), conn.local_addr()) else {
        return Err(FAILED.into());
    };
    tokio::task::spawn_blocking(move || check(client, server))
        .await
        .unwrap_or_else(|_| Err(FAILED.into()))
}

/// Reads `extension` from the config and, when it is on, serves it on its own thread.
/// Returns the port, or `None` when the endpoint is off.
pub fn spawn_extension_server(
    engine: EngineHandle,
    data_dir: PathBuf,
) -> Result<Option<u16>, crate::ApiError> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let cfg = rt.block_on(engine.call(Command::ConfigGet));
    let ext = match cfg {
        Ok(Reply::Config(v)) => v.get("extension").cloned().unwrap_or_default(),
        _ => Value::Null,
    };
    if ext.get("enabled").and_then(Value::as_bool) != Some(true) {
        return Ok(None);
    }
    let port = ext
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .unwrap_or(47831);
    let origins: Vec<String> = ext
        .get("origins")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|o| o.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let settings = ExtensionSettings {
        port,
        origins,
        secret: extension_secret(&data_dir)?,
        pages: data_dir.join("pages"),
    };
    let std_listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))?;
    std_listener.set_nonblocking(true)?;
    std::thread::Builder::new()
        .name("pabrica-extension".into())
        .spawn(move || {
            rt.block_on(async move {
                match tokio::net::TcpListener::from_std(std_listener) {
                    Ok(l) => {
                        serve_extension(l, settings, engine, crate::peer::check_connection).await
                    }
                    Err(e) => tracing::warn!("extension endpoint: {e}"),
                }
            });
        })?;
    Ok(Some(port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_origin_and_secret_checks_are_exact() {
        assert!(host_ok(Some("127.0.0.1:47831"), 47831));
        assert!(host_ok(Some("localhost:47831"), 47831));
        assert!(!host_ok(Some("evil.example:47831"), 47831), "DNS rebinding");
        assert!(!host_ok(Some("127.0.0.1:1"), 47831));
        assert!(!host_ok(None, 47831));

        let allowed = vec!["chrome-extension://abc".to_owned()];
        assert_eq!(
            origin_ok(Some("chrome-extension://abc"), &allowed),
            Some("chrome-extension://abc")
        );
        assert_eq!(origin_ok(Some("https://github.com"), &allowed), None);
        assert_eq!(origin_ok(Some("chrome-extension://abcd"), &allowed), None);
        assert_eq!(origin_ok(None, &allowed), None);
        assert_eq!(origin_ok(Some("null"), &["null".into()]), None);
        assert_eq!(origin_ok(Some("*"), &["*".into()]), None, "no wildcard");

        assert!(secret_ok(Some("s3cret"), "s3cret"));
        assert!(!secret_ok(Some("s3creT"), "s3cret"));
        assert!(!secret_ok(Some(""), ""), "an empty secret never passes");
        assert!(!secret_ok(None, "s3cret"));
    }

    #[test]
    fn only_listed_methods_pass_and_never_window_only_app_or_secret() {
        for m in [
            "board.get",
            "pr.skill",
            "workitem.fix",
            "chat.send",
            "inbox.get",
        ] {
            assert!(method_ok(m), "{m}");
        }
        for m in [
            "app.navigate",
            "app.action",
            "secret.set",
            "secret.list",
            "pr.merge",
            "pr.reply",
            "chat.approve",
            "config.patch",
            "terminal.open",
            "nope",
        ] {
            assert!(!method_ok(m), "{m}");
        }
        for m in EXTENSION_METHODS {
            let info = Command::info(m).unwrap_or_else(|| panic!("{m} is a method"));
            assert_ne!(info.access, Access::WindowOnly, "{m}");
        }
        assert!(page_token_ok("0123456789abcdef0123456789abcdef"));
        assert!(!page_token_ok("../../secret.txt"));
        assert!(!page_token_ok("0123456789ABCDEF0123456789ABCDEF"));
    }

    fn settings(pages: PathBuf) -> ExtensionSettings {
        ExtensionSettings {
            port: 47831,
            origins: vec!["chrome-extension://ext".into()],
            secret: "x".repeat(64),
            pages,
        }
    }

    fn req(method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> HttpRequest {
        HttpRequest {
            method: method.into(),
            path: path.into(),
            headers: headers
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            body: body.as_bytes().to_vec(),
        }
    }

    fn post(body: &str, secret: &str) -> HttpRequest {
        req(
            "POST",
            "/api",
            &[
                ("Host", "127.0.0.1:47831"),
                ("Origin", "chrome-extension://ext"),
                ("x-pabrica-secret", secret),
            ],
            body,
        )
    }

    fn body(r: &HttpResponse) -> Value {
        serde_json::from_slice(&r.body).unwrap_or_default()
    }

    #[tokio::test]
    async fn requests_are_checked_before_the_engine_sees_them() {
        let engine = pabrica_core::fixtures::FakeEngine::start();
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path().to_path_buf());
        let good = "x".repeat(64);
        let board = r#"{"method":"board.get","params":{}}"#;

        let ok = handle(&post(board, &good), &s, &engine).await;
        assert_eq!(ok.status, 200);
        assert_eq!(body(&ok)["ok"], true);
        let cors: Vec<_> = ok
            .headers
            .iter()
            .filter(|(k, _)| *k == "Access-Control-Allow-Origin")
            .collect();
        assert_eq!(
            cors,
            [&(
                "Access-Control-Allow-Origin",
                "chrome-extension://ext".to_owned()
            )]
        );

        assert_eq!(handle(&post(board, "wrong"), &s, &engine).await.status, 401);
        let mut no_origin = post(board, &good);
        no_origin.headers.retain(|(k, _)| k != "Origin");
        assert_eq!(handle(&no_origin, &s, &engine).await.status, 403);
        let mut rebound = post(board, &good);
        rebound.headers[0].1 = "attacker.example:47831".into();
        assert_eq!(handle(&rebound, &s, &engine).await.status, 403);

        for m in ["app.navigate", "secret.list", "pr.merge", "config.patch"] {
            let r = handle(
                &post(&format!(r#"{{"method":"{m}","params":{{}}}}"#), &good),
                &s,
                &engine,
            )
            .await;
            assert_eq!(r.status, 403, "{m}");
        }

        let pre = req(
            "OPTIONS",
            "/api",
            &[
                ("Host", "localhost:47831"),
                ("Origin", "chrome-extension://ext"),
            ],
            "",
        );
        let r = handle(&pre, &s, &engine).await;
        assert_eq!(r.status, 204);
        assert!(
            r.headers.iter().any(
                |(k, v)| *k == "Access-Control-Allow-Headers" && v.contains("x-pabrica-secret")
            )
        );
        assert!(!r.headers.iter().any(|(_, v)| v == "*"), "no wildcard CORS");
    }

    #[tokio::test]
    async fn only_a_checked_call_reaches_the_engine_as_the_extensions() {
        let (engine, inbox) = EngineHandle::channel();
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path().to_path_buf());
        let good = "x".repeat(64);
        let send = json!({ "method": "chat.send", "params": { "chat": "chat_1", "text": "Hi" } });
        let send = send.to_string();
        let fifth = json!({ "method": "row.close", "params": { "id": "row_1" } }).to_string();
        let mut elsewhere = post(&send, &good);
        elsewhere.headers[1].1 = "https://evil.example".into();
        for (r, status) in [
            (elsewhere, 403),
            (post(&send, "wrong"), 401),
            (post(&fifth, &good), 403),
        ] {
            assert_eq!(handle(&r, &s, &engine).await.status, status);
            assert!(inbox.requests.is_empty(), "{status}");
        }
        let answer = std::thread::spawn(move || {
            let e = inbox.requests.recv().unwrap();
            let _ = e.reply.send(Ok(Reply::Ok));
            (e.origin, e.session, e.connection)
        });
        assert_eq!(handle(&post(&send, &good), &s, &engine).await.status, 200);
        let (origin, session, connection) = answer.join().unwrap();
        assert_eq!((origin, session), (pabrica_core::Origin::Socket, None));
        assert!(connection.unwrap() >= pabrica_core::FROM_EXTENSION);
    }

    /// Sends one good call to a server that uses `check`, and gives the whole answer.
    async fn over_tcp(check: ClientCheck) -> String {
        let engine = pabrica_core::fixtures::FakeEngine::start();
        let dir = tempfile::tempdir().unwrap();
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let s = ExtensionSettings {
            port,
            ..settings(dir.path().to_path_buf())
        };
        let secret = s.secret.clone();
        tokio::spawn(serve_extension(l, s, engine, check));
        let mut c = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let body = r#"{"method":"board.get","params":{}}"#;
        let req = format!(
            "POST /api HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: chrome-extension://ext\r\n\
             x-pabrica-secret: {secret}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        c.write_all(req.as_bytes()).await.unwrap();
        let mut out = String::new();
        c.read_to_string(&mut out).await.unwrap();
        out
    }

    #[tokio::test]
    async fn a_refused_client_gets_no_answer_even_with_the_right_secret() {
        assert!(over_tcp(|_, _| Ok(())).await.starts_with("HTTP/1.1 200"));
        let no = over_tcp(|_, _| Err("an agent".into())).await;
        assert!(no.starts_with("HTTP/1.1 403"), "{no}");
        // The extension can read why.
        assert!(no.contains("Access-Control-Allow-Origin: chrome-extension://ext"));
        assert!(no.contains("an agent") && !no.contains("result"), "{no}");
    }

    #[tokio::test]
    async fn the_extension_never_acts_on_someone_elses_pr() {
        let engine = pabrica_core::fixtures::FakeEngine::start();
        let Ok(Reply::Board(b)) = engine
            .call(Command::BoardGet {
                filter: Default::default(),
            })
            .await
        else {
            panic!()
        };
        let review = b
            .rows
            .iter()
            .find(|r| r.row.kind == RowKind::PrReview && r.row.pr.is_some())
            .expect("the sample has a PR review row");
        let pr = review.row.pr.clone().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path().to_path_buf());
        let call = json!({ "method": "pr.skill", "params": { "pr": pr, "skill": "review" } });
        let r = handle(&post(&call.to_string(), &"x".repeat(64)), &s, &engine).await;
        assert_eq!(r.status, 403);
        assert!(
            body(&r)["error"]["message"]
                .as_str()
                .unwrap()
                .contains("someone else")
        );
    }

    #[tokio::test]
    async fn pages_are_served_by_token_only_and_run_no_script() {
        let engine = pabrica_core::fixtures::FakeEngine::start();
        let dir = tempfile::tempdir().unwrap();
        let token = "0123456789abcdef0123456789abcdef";
        std::fs::write(dir.path().join(format!("{token}.html")), "<h1>Hi</h1>").unwrap();
        let s = settings(dir.path().to_path_buf());
        let get = |path: &str| req("GET", path, &[("Host", "127.0.0.1:47831")], "");
        let r = handle(&get(&format!("/page/{token}")), &s, &engine).await;
        assert_eq!(
            (r.status, r.body.as_slice()),
            (200, b"<h1>Hi</h1>".as_slice())
        );
        assert!(
            r.headers.iter().any(
                |(k, v)| *k == "Content-Security-Policy" && v.starts_with("default-src 'none'")
            )
        );
        assert_eq!(
            handle(&get("/page/..%2fsecret"), &s, &engine).await.status,
            404
        );
        assert_eq!(
            handle(&get(&format!("/page/{}", "f".repeat(32))), &s, &engine)
                .await
                .status,
            404
        );
    }

    #[tokio::test]
    async fn a_request_is_read_with_its_body_and_a_huge_one_is_refused() {
        let raw = b"POST /api HTTP/1.1\r\nHost: 127.0.0.1:1\r\nContent-Length: 4\r\n\r\nabcd";
        let r = read_request(&mut &raw[..]).await.unwrap();
        assert_eq!(
            (r.method.as_str(), r.path.as_str(), r.body.as_slice()),
            ("POST", "/api", b"abcd".as_slice())
        );
        assert_eq!(r.header("host"), Some("127.0.0.1:1"));
        let big = format!(
            "POST /api HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY + 1
        );
        assert_eq!(read_request(&mut big.as_bytes()).await.unwrap_err(), 413);
    }

    #[test]
    fn the_secret_is_made_once_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let a = extension_secret(dir.path()).unwrap();
        assert_eq!(a.len(), 64);
        assert_eq!(extension_secret(dir.path()).unwrap(), a);
    }
}
