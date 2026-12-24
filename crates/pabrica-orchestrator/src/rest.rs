//! `rest.send`: one request from a `.http` collection in `<config>/rest/`. Variables and keystore
//! secrets fill in here, so a secret never travels to the window or an API client.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use pabrica_config::{Config, SecretStore};
use pabrica_core::rest::{RestResponse, RestSend};
use pabrica_core::{Command, EngineError, ErrorCode, Reply, SecretKey};
use pabrica_http::{
    Body, Dynamic, EnvValue, EnvVars, Hider, hide_plain, parse_env, parse_http, resolve,
};
use pabrica_integrations::{
    HttpError, HttpRequest, HttpResponse, HttpTransport, Method, ReqwestTransport, TransportOptions,
};

type ReplyTx = flume::Sender<Result<Reply, EngineError>>;

/// The env file beside the collections, as VS Code REST Client and JetBrains name it.
pub const ENV_FILE: &str = "http-client.env.json";
/// Bigger bodies are refused rather than held in memory.
const MAX_BODY: usize = 32 * 1024 * 1024;

pub fn handles(c: &Command) -> bool {
    matches!(c, Command::RestSend(_))
}

/// The file `name` was written for and the process that did, when it is what a killed
/// `write_atomic` leaves of a REST file, which may have plain secrets in it.
fn leftover(name: &str) -> Option<(String, u32)> {
    // Before 2026-12-23 they ended in `.tmp`.
    let old = name
        .strip_suffix(".tmp")
        .map(|n| format!("{n}.pabrica-tmp"));
    let (file, pid) = pabrica_config::temp_writer(old.as_deref().unwrap_or(name))?;
    // A retry writes beside the temp file it will replace.
    let of = pabrica_config::temp_writer(file).map_or(file, |t| t.0);
    let ours = of == ENV_FILE || of.strip_suffix(".http").is_some_and(|f| !f.is_empty());
    ours.then(|| (file.to_owned(), pid))
}

/// Deletes the leftovers in `dir` whose writer is not a running pabrica. Without the file it was
/// for, one is the only copy, so it is kept.
pub fn remove_leftovers(dir: &Path, running: impl FnOnce() -> Vec<u32>) {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let found: Vec<_> = files
        .filter_map(|e| Some((leftover(e.file_name().to_str()?)?, e)))
        // Of the entry itself, so a link is not a file here.
        .filter(|((file, _), e)| {
            e.file_type().is_ok_and(|t| t.is_file()) && dir.join(file).exists()
        })
        .collect();
    if found.is_empty() {
        return;
    }
    let running = running();
    for (_, e) in found.iter().filter(|((_, pid), _)| !running.contains(pid)) {
        if let Err(err) = std::fs::remove_file(e.path()) {
            tracing::warn!("could not delete {}: {err}", e.path().display());
        }
    }
}

pub fn running_pabricas() -> Vec<u32> {
    let all = crate::outside::running().into_iter();
    all.filter(|p| p.name.to_lowercase().starts_with("pabrica"))
        .map(|p| p.pid)
        .collect()
}

/// Sends off the engine loop: a slow server must not stall the board.
pub fn spawn(
    command: Command,
    config: Arc<Config>,
    dir: PathBuf,
    secrets: Option<Arc<dyn SecretStore>>,
    // The Azure DevOps hosts a chat may only read from.
    read_only: Option<Vec<String>>,
    reply: ReplyTx,
) {
    tokio::spawn(async move {
        let _ = reply.send(run(command, &config, &dir, secrets.as_deref(), read_only).await);
    });
}

/// Refuses a write to Azure DevOps, looked at once the variables of the request are filled in.
struct ReadOnlyTfs<'a> {
    inner: &'a dyn HttpTransport,
    hosts: Vec<String>,
}

#[async_trait::async_trait]
impl HttpTransport for ReadOnlyTfs<'_> {
    async fn send(&self, req: HttpRequest) -> Result<HttpResponse, HttpError> {
        self.send_raw(req, MAX_BODY).await
    }

    async fn send_raw(&self, req: HttpRequest, max: usize) -> Result<HttpResponse, HttpError> {
        let reads = matches!(req.method, Method::Get | Method::Head | Method::Options);
        // Azure DevOps takes another method from a header.
        let other = (req.headers.iter()).any(|(k, _)| k.to_lowercase().contains("method-override"));
        if (!reads || other) && crate::tfs_routes::names_tfs(&req.url, &self.hosts) {
            return Err(HttpError::Transport(crate::tfs_routes::USE_PLAN.into()));
        }
        self.inner.send_raw(req, max).await
    }
}

async fn run(
    command: Command,
    config: &Config,
    dir: &Path,
    secrets: Option<&dyn SecretStore>,
    read_only: Option<Vec<String>>,
) -> Result<Reply, EngineError> {
    let Command::RestSend(q) = command else {
        return Err(EngineError::unsupported(command.method()));
    };
    if !config.features.rest {
        return Err(EngineError::new(
            ErrorCode::Unsupported,
            "the REST page is switched off (features.rest)",
        ));
    }
    let http = ReqwestTransport::new(&TransportOptions {
        proxy: config.network.proxy.clone(),
        ..Default::default()
    })
    .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string()))?;
    let sent = match read_only {
        Some(hosts) => {
            let http = ReadOnlyTfs {
                inner: &http,
                hosts,
            };
            send(&q, dir, secrets, &http).await
        }
        None => send(&q, dir, secrets, &http).await,
    };
    sent.map(|r| Reply::Rest(Box::new(r)))
}

fn invalid(m: impl Into<String>) -> EngineError {
    EngineError::new(ErrorCode::InvalidParams, m)
}

/// A path inside `dir` for `name`, refusing anything that climbs out of it or is absolute.
fn inside(dir: &Path, name: &str) -> Result<PathBuf, EngineError> {
    let p = Path::new(name);
    if name.is_empty()
        || !p
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(invalid(format!("{name} is not inside the rest folder")));
    }
    Ok(dir.join(p))
}

fn method(m: &str) -> Result<Method, EngineError> {
    Ok(match m {
        "GET" => Method::Get,
        "POST" => Method::Post,
        "PUT" => Method::Put,
        "PATCH" => Method::Patch,
        "DELETE" => Method::Delete,
        "HEAD" => Method::Head,
        "OPTIONS" => Method::Options,
        other => {
            return Err(EngineError::new(
                ErrorCode::Unsupported,
                format!("{other} requests are not supported"),
            ));
        }
    })
}

/// The environment's variables over `$shared`; none when no environment is picked.
fn env_vars(dir: &Path, env: Option<&str>) -> Result<EnvVars, EngineError> {
    let Some(name) = env else {
        return Ok(EnvVars::new());
    };
    let path = dir.join(ENV_FILE);
    let text = std::fs::read_to_string(&path)
        .map_err(|e| EngineError::new(ErrorCode::NotFound, format!("{}: {e}", path.display())))?;
    let envs = parse_env(&text).map_err(|e| invalid(e.to_string()))?;
    envs.vars(name).ok_or_else(|| {
        EngineError::new(
            ErrorCode::NotFound,
            format!("{ENV_FILE} has no environment {name}"),
        )
    })
}

/// Parses, fills in and sends one request. Redirects are not followed, so a token only reaches the host it names.
pub async fn send(
    q: &RestSend,
    dir: &Path,
    secrets: Option<&dyn SecretStore>,
    http: &dyn HttpTransport,
) -> Result<RestResponse, EngineError> {
    if !q.file.ends_with(".http") || q.file.contains(['/', '\\']) {
        return Err(invalid(format!("{} is not a .http file name", q.file)));
    }
    let text = match &q.text {
        Some(t) => t.clone(),
        None => {
            let path = inside(dir, &q.file)?;
            std::fs::read_to_string(&path).map_err(|e| {
                EngineError::new(ErrorCode::NotFound, format!("{}: {e}", path.display()))
            })?
        }
    };
    let file = parse_http(&text).map_err(|e| invalid(format!("{}: {e}", q.file)))?;
    let req = match &q.name {
        Some(n) => file
            .requests
            .iter()
            .find(|r| r.name.as_deref() == Some(n.as_str()) || r.label() == *n),
        None => file.requests.get(q.request),
    }
    .ok_or_else(|| {
        let which = q
            .name
            .as_deref()
            .map(hide_plain)
            .unwrap_or_else(|| format!("request {}", q.request));
        EngineError::new(ErrorCode::NotFound, format!("{} has no {which}", q.file))
    })?;
    let env = env_vars(dir, q.env.as_deref())?;
    let secret = |key: &str| {
        secrets
            .and_then(|s| s.get(&SecretKey(key.to_owned())).ok())
            .flatten()
    };
    // All of the environment's, as a reply may hold one this request did not use.
    let hider = Hider::new(env.values().filter_map(|v| match v {
        EnvValue::Secret { keystore } => secret(keystore),
        _ => None,
    }));
    // A block, so the borrowed dice are gone before the send awaits.
    let r = {
        let random = || uuid::Uuid::new_v4().as_u128();
        let now = chrono::Local::now();
        let dynamic = Dynamic {
            now_ms: now.timestamp_millis(),
            local_offset_s: now.offset().local_minus_utc(),
            random: &random,
        };
        resolve(req, &file.variables, &env, &secret, &dynamic)
    }
    .map_err(|e| invalid(e.to_string()))?;
    let body = match r.body {
        Some(Body::Text(t)) => Some(t.into_bytes()),
        Some(Body::File(p)) => {
            let shown = hider.hide(&p).0;
            let path = inside(dir, &p)
                .map_err(|_| invalid(format!("{shown} is not inside the rest folder")))?;
            Some(
                std::fs::read(&path)
                    .map_err(|e| EngineError::new(ErrorCode::NotFound, format!("{shown}: {e}")))?,
            )
        }
        None => None,
    };
    let request_headers = (r.headers.iter())
        .map(|(k, v)| (hider.hide(k).0, sent_value(&hider, k, v)))
        .collect();
    let start = Instant::now();
    let resp = http
        .send_raw(
            HttpRequest {
                method: method(&r.method)?,
                url: r.url,
                headers: r.headers,
                body,
            },
            MAX_BODY,
        )
        .await
        // It may quote the URL.
        .map_err(|e| EngineError::new(ErrorCode::Remote, hider.hide(&e.to_string()).0))?;
    let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    let label = req.label();
    // A body can be 32 MB, so this stays off the async threads.
    let read = tokio::task::spawn_blocking(move || {
        let size = resp.body.len() as u64;
        let (body, binary) = match String::from_utf8(resp.body) {
            Ok(s) => (s, false),
            Err(e) => (String::from_utf8_lossy(e.as_bytes()).into_owned(), true),
        };
        let mut hidden = false;
        let mut hide = |text: &str| {
            let (out, any) = hider.hide(text);
            hidden |= any;
            out
        };
        let headers = resp.headers.iter().map(|(k, v)| (hide(k), hide(v)));
        let headers = headers.collect();
        let body = hide(&body);
        RestResponse {
            status: resp.status,
            headers,
            request_headers,
            body,
            binary,
            size,
            elapsed_ms,
            request: hide_plain(&hider.hide(&label).0),
            hidden,
        }
    });
    read.await
        .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string()))
}

/// A header's value to show: secrets of the keystore hidden, and one typed in plain text too.
fn sent_value(hider: &Hider, name: &str, value: &str) -> String {
    let shown = hider.hide(value).0;
    match pabrica_http::looks_secret(name, &shown.replace(pabrica_http::HIDDEN, "")) {
        true => pabrica_http::HIDDEN.into(),
        false => hide_plain(&shown),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use pabrica_config::MemorySecretStore;

    use super::*;

    #[test]
    fn files_a_killed_save_left_go_and_nothing_else_does() {
        let d = tempfile::tempdir().unwrap();
        let gone = [
            ".http-client.env.json.41.tmp",
            ".my api.http.42.tmp",
            ".my api.http.42.pabrica-tmp",
        ];
        let kept = [
            ".http-client.env.json.77.tmp",
            "http-client.env.json.41.tmp",
            ".http-client.env.json.tmp",
            ".http-client.env.json.41.tmp.bak",
            ".http-client.env.json.4x.tmp",
            ".http-client.env.json..tmp",
            ".http.41.tmp",
            ".notes.txt.41.tmp",
            // The save failed with its file gone, so this is the only copy.
            ".lost.http.41.pabrica-tmp",
            "my api.http",
            "a.http",
            ENV_FILE,
        ];
        for n in gone.iter().chain(&kept) {
            std::fs::write(d.path().join(n), "x").unwrap();
        }
        std::fs::create_dir(d.path().join(".b.http.41.tmp")).unwrap();
        remove_leftovers(d.path(), || vec![77]);
        for n in gone {
            assert!(!d.path().join(n).exists(), "{n}");
        }
        for n in kept.iter().chain(&[".b.http.41.tmp"]) {
            assert!(d.path().join(n).exists(), "{n}");
        }
        remove_leftovers(&d.path().join("no such folder"), || unreachable!());
        assert!(
            running_pabricas().contains(&std::process::id()),
            "this test's own process"
        );
    }

    /// Records what was sent and answers with a fixed JSON body.
    #[derive(Default)]
    struct Fake {
        sent: Mutex<Vec<HttpRequest>>,
    }

    #[async_trait::async_trait]
    impl HttpTransport for Fake {
        async fn send(&self, req: HttpRequest) -> Result<HttpResponse, HttpError> {
            self.sent.lock().unwrap().push(req);
            Ok(HttpResponse {
                status: 201,
                headers: vec![("content-type".into(), "application/json".into())],
                body: br#"{"id":7}"#.to_vec(),
            })
        }
    }

    const FILE: &str = "@api = {{host}}/api

### List cardholders
GET {{api}}/cardholders
Authorization: GGL-API-KEY {{token}}

###
# @name create
POST {{api}}/cardholders
Content-Type: application/json

< ./body.json
";

    fn folder() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("cc.http"), FILE).unwrap();
        std::fs::write(d.path().join("body.json"), r#"{"firstName":"Sam"}"#).unwrap();
        std::fs::write(
            d.path().join(ENV_FILE),
            r#"{ "dev": { "host": "https://cc.local", "token": { "keystore": "rest:dev" } } }"#,
        )
        .unwrap();
        d
    }

    fn keystore() -> MemorySecretStore {
        let s = MemorySecretStore::new();
        s.set(&SecretKey("rest:dev".into()), "s3cret").unwrap();
        s
    }

    fn q(name: &str) -> RestSend {
        RestSend {
            file: "cc.http".into(),
            name: Some(name.into()),
            env: Some("dev".into()),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_request_fills_in_the_keystore_secret_and_reports_what_came_back() {
        let d = folder();
        let fake = Fake::default();
        let r = send(&q("List cardholders"), d.path(), Some(&keystore()), &fake)
            .await
            .unwrap();
        let sent = fake.sent.lock().unwrap().remove(0);
        assert_eq!(sent.method, Method::Get);
        assert_eq!(sent.url, "https://cc.local/api/cardholders");
        assert_eq!(sent.header("Authorization"), Some("GGL-API-KEY s3cret"));
        assert_eq!((r.status, r.size, r.binary), (201, 8, false));
        assert_eq!(r.body, r#"{"id":7}"#);
        assert_eq!(r.request, "List cardholders");
        let auth = (r.request_headers.iter()).find(|(k, _)| k == "Authorization");
        let hidden = format!("GGL-API-KEY {}", pabrica_http::HIDDEN);
        assert_eq!(auth.unwrap().1, hidden);
        // The secret stays in the engine.
        assert!(!serde_json::to_string(&r).unwrap().contains("s3cret"));
    }

    /// A server that sends back what it was sent, or fails quoting the URL.
    struct Echo {
        fail: bool,
    }

    #[async_trait::async_trait]
    impl HttpTransport for Echo {
        async fn send(&self, req: HttpRequest) -> Result<HttpResponse, HttpError> {
            if self.fail {
                return Err(HttpError::Transport(format!("no route to {}", req.url)));
            }
            let auth = req.header("Authorization").unwrap_or_default().to_owned();
            Ok(HttpResponse {
                status: 302,
                headers: vec![
                    ("location".into(), req.url.clone()),
                    ("x-auth".into(), auth.clone()),
                ],
                body: serde_json::json!({ "auth": auth, "id": 7 })
                    .to_string()
                    .into_bytes(),
            })
        }
    }

    #[tokio::test]
    async fn a_chat_reads_from_azure_devops_and_writes_nothing_there() {
        let d = folder();
        let text = "### a\nGET https://tfs.example.com/x\n\n### b\nPATCH https://{{h}}/x\n\n{}\n\n### c\nGET https://tfs.example.com/x\nX-HTTP-Method-Override: PATCH\n\n### d\nPOST https://other.example.com/x\n\n{}\n";
        std::fs::write(
            d.path().join("t.http"),
            text.replace("{{h}}", "TFS.example.com"),
        )
        .unwrap();
        let fake = Fake::default();
        let http = ReadOnlyTfs {
            inner: &fake,
            hosts: vec!["tfs.example.com".into()],
        };
        for (request, goes) in [(0, true), (1, false), (2, false), (3, true)] {
            let q = RestSend {
                file: "t.http".into(),
                request,
                ..Default::default()
            };
            let r = send(&q, d.path(), None, &http).await;
            assert_eq!(r.is_ok(), goes, "{request}: {r:?}");
        }
        assert_eq!(fake.sent.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_secret_the_server_sends_back_is_hidden_in_the_reply_and_in_errors() {
        const MARK: &str = "mark/er+77";
        let d = folder();
        let text = "### GET it\nGET https://x/{{token}}?q=mark%2Fer%2B77\nAuthorization: Basic dTptYXJrL2VyKzc3\n\n### File\nPOST https://x\n\n< ./{{token}}.json\n### Out\nPOST https://x\n\n< ../{{token}}\n";
        std::fs::write(d.path().join("cc.http"), text).unwrap();
        let store = MemorySecretStore::new();
        store.set(&SecretKey("rest:dev".into()), MARK).unwrap();
        let clean = |s: &str| {
            for m in [MARK, "mark%2Fer%2B77", "YXJrL2VyKzc3", "mark"] {
                assert!(!s.contains(m), "{m} in {s}");
            }
        };
        let r = send(&q("GET it"), d.path(), Some(&store), &Echo { fail: false })
            .await
            .unwrap();
        clean(&serde_json::to_string(&r).unwrap());
        assert!(r.hidden && r.headers[0].1.starts_with("https://x/"));
        assert!(r.body.contains("\"id\":7"), "the rest stays: {}", r.body);
        for (name, fail) in [("GET it", true), ("File", false), ("Out", false)] {
            let e = send(&q(name), d.path(), Some(&store), &Echo { fail })
                .await
                .unwrap_err();
            clean(&e.message);
            assert!(e.message.contains("••••••"), "{}", e.message);
        }
        // No such reply, no note.
        let r = send(&q("GET it"), d.path(), Some(&store), &Fake::default())
            .await
            .unwrap();
        assert!(!r.hidden);
    }

    #[tokio::test]
    async fn dynamic_variables_fill_in_fresh_on_each_send() {
        let d = folder();
        let fake = Fake::default();
        let mut cmd = q("x");
        cmd.text = Some("### x\nGET https://cc.local/{{$guid}}?n={{$randomInt 1 2}}\n".into());
        for _ in 0..2 {
            send(&cmd, d.path(), None, &fake).await.unwrap();
        }
        let sent = fake.sent.lock().unwrap();
        assert!(sent[0].url.ends_with("?n=1"), "{}", sent[0].url);
        assert_eq!(sent[0].url.len(), "https://cc.local/".len() + 36 + 4);
        assert_ne!(sent[0].url, sent[1].url, "a new uuid each time");
    }
    #[tokio::test]
    async fn unsaved_text_and_a_file_body_from_the_rest_folder_are_sent() {
        let d = folder();
        let fake = Fake::default();
        let mut cmd = q("create");
        cmd.text = Some(FILE.replace("/cardholders\nContent", "/people\nContent"));
        send(&cmd, d.path(), Some(&keystore()), &fake)
            .await
            .unwrap();
        let sent = fake.sent.lock().unwrap().remove(0);
        assert_eq!(sent.url, "https://cc.local/api/people");
        assert_eq!(sent.body.as_deref(), Some(&br#"{"firstName":"Sam"}"#[..]));
    }

    #[tokio::test]
    async fn missing_secrets_bad_names_and_paths_outside_the_folder_are_refused() {
        let d = folder();
        let fake = Fake::default();
        let none = MemorySecretStore::new();
        let e = send(&q("List cardholders"), d.path(), Some(&none), &fake)
            .await
            .unwrap_err();
        assert_eq!(e.message, "the secret rest:dev is not in the keystore");
        let e = send(&q("nope"), d.path(), None, &fake).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::NotFound);
        let mut up = q("create");
        up.file = "../cc.http".into();
        assert!(send(&up, d.path(), None, &fake).await.is_err());
        let mut escape = q("create");
        escape.text = Some(FILE.replace("./body.json", "../../secret.txt"));
        let e = send(&escape, d.path(), Some(&keystore()), &fake)
            .await
            .unwrap_err();
        assert!(e.message.contains("not inside the rest folder"), "{e}");
        let mut no_env = q("List cardholders");
        no_env.env = Some("prod".into());
        let e = send(&no_env, d.path(), None, &fake).await.unwrap_err();
        assert_eq!(e.message, "http-client.env.json has no environment prod");
        assert!(fake.sent.lock().unwrap().is_empty(), "nothing went out");
    }

    #[test]
    fn an_agent_never_sends_and_an_api_client_waits_for_my_ok() {
        // C7: a plain client could read a secret by sending it to its own server.
        let c = Command::RestSend(q("create"));
        assert_eq!(c.access(), pabrica_core::Access::Confirm);
    }

    #[tokio::test]
    async fn the_feature_switch_refuses_the_command() {
        let mut config = Config::default();
        config.features.rest = false;
        let d = folder();
        let e = run(
            Command::RestSend(q("create")),
            &config,
            d.path(),
            None,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::Unsupported);
    }
}
