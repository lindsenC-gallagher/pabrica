//! Accepts socket connections and forwards each request to the engine. Owned by stream S9.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use interprocess::local_socket::tokio::{Listener, Stream, prelude::*};
use interprocess::local_socket::{ListenerNonblockingMode, ListenerOptions};
use pabrica_core::{AgentProcesses, Command, EngineHandle, ErrorCode, Event, Topics};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Semaphore;

use crate::{
    ApiClient, ApiError, Caller, Response, Standing, check_standing, parse_request, peer_pid,
    request_session, request_token, socket::to_name,
};

/// The bound API socket. Only one per socket name: a second bind fails with `AlreadyRunning`.
pub struct ApiServer {
    listener: Listener,
    socket: String,
}

impl ApiServer {
    /// Binds `socket`. Call from inside a tokio runtime.
    pub fn bind(socket: &str) -> Result<ApiServer, ApiError> {
        if ApiClient::connect(socket).is_ok() {
            return Err(ApiError::AlreadyRunning(socket.to_owned()));
        }
        prepare_path(socket)?;
        let opts = ListenerOptions::new()
            .name(to_name(socket)?)
            .nonblocking(ListenerNonblockingMode::Neither)
            // The probe above found nobody listening, so a leftover socket file is stale.
            .try_overwrite(true);
        let opts = secure(opts)?;
        let listener = opts.create_tokio().map_err(|e| match e.kind() {
            io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied => {
                ApiError::AlreadyRunning(socket.to_owned())
            }
            _ => ApiError::Io(e),
        })?;
        restrict_path(socket)?;
        Ok(ApiServer {
            listener,
            socket: socket.to_owned(),
        })
    }

    pub fn socket(&self) -> &str {
        &self.socket
    }

    /// Accepts connections until the runtime shuts down.
    pub async fn run(self, engine: EngineHandle) {
        let open = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        loop {
            match self.listener.accept().await {
                Ok(conn) => {
                    let Some(slot) = slot(&open) else { continue };
                    let engine = engine.for_socket();
                    tokio::spawn(async move {
                        handle_conn(conn, engine).await;
                        drop(slot);
                    });
                }
                Err(e) => {
                    tracing::warn!("api accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }

    /// Binds `socket` and serves `engine` on it.
    pub async fn serve(socket: &str, engine: EngineHandle) -> Result<(), ApiError> {
        Self::bind(socket)?.run(engine).await;
        Ok(())
    }
}

/// Binds `socket` now and serves `engine` on a thread with its own tokio runtime.
/// Errors (e.g. `AlreadyRunning`) come back before the thread starts.
pub fn spawn_server(
    engine: EngineHandle,
    socket: &str,
) -> Result<std::thread::JoinHandle<()>, ApiError> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let server = rt.block_on(async { ApiServer::bind(socket) })?;
    Ok(std::thread::Builder::new()
        .name("pabrica-api".into())
        .spawn(move || rt.block_on(server.run(engine)))?)
}

/// The longest request line, in bytes. A longer one closes the connection (security review
/// 2026-12-21). The largest real request is an agent's artifact text, far below this.
pub const MAX_LINE: usize = 4 << 20;

/// Connections each transport serves at once. Past this a new one is closed at accept.
pub const MAX_CONNECTIONS: usize = 64;

/// A connection slot, or `None` (and a warning) when every slot is taken.
fn slot(open: &Arc<Semaphore>) -> Option<tokio::sync::OwnedSemaphorePermit> {
    let got = open.clone().try_acquire_owned().ok();
    if got.is_none() {
        tracing::warn!("api: {MAX_CONNECTIONS} connections are open; closing a new one");
    }
    got
}

/// Request lines of at most [`MAX_LINE`] bytes, without their line end.
struct Lines<R> {
    r: R,
    buf: Vec<u8>,
}

impl<R: AsyncBufRead + Unpin> Lines<R> {
    fn new(r: R) -> Self {
        Lines { r, buf: Vec::new() }
    }

    /// The next line, `None` at the end, or `InvalidData` for a line over the cap or not UTF-8.
    async fn next_line(&mut self) -> io::Result<Option<String>> {
        self.buf.clear();
        let cap = MAX_LINE as u64 + 1;
        let n = (&mut self.r)
            .take(cap)
            .read_until(b'\n', &mut self.buf)
            .await?;
        if n == 0 {
            return Ok(None);
        }
        if self.buf.last() == Some(&b'\n') {
            self.buf.pop();
            if self.buf.last() == Some(&b'\r') {
                self.buf.pop();
            }
        } else if n > MAX_LINE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("a request line is over {} MiB", MAX_LINE >> 20),
            ));
        }
        String::from_utf8(std::mem::take(&mut self.buf))
            .map(Some)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }
}

/// Numbers connections, so I can allow one for a while (DECISIONS C7).
static NEXT_CONNECTION: AtomicU64 = AtomicU64::new(1);

async fn handle_conn(conn: Stream, engine: EngineHandle) {
    let agents = AgentProcesses::shared();
    // Worked out at accept, before any request is read: a client that writes and exits, or
    // hides its process, is `Unknown` rather than plain (review 3, finding 3). An agent's
    // process is registered before it runs, so none can connect before it is known.
    // On Linux an adopted orphan can outlive its session, so it is checked with no agents left.
    let standing = if agents.is_empty() && !cfg!(target_os = "linux") {
        Standing::Plain
    } else {
        let caller = caller_of(&conn, &agents).await;
        if agents.is_empty() && !caller.as_ref().is_some_and(|c| c.adopted) {
            Standing::Plain
        } else {
            Standing::of(caller.as_ref(), &agents)
        }
    };
    serve_lines(Lines::new(BufReader::new(&conn)), &conn, standing, engine).await;
}

/// Binds a loopback TCP port for agents in dev containers, which cannot open this user's pipe.
/// Its callers are never known processes, so every call must carry a valid session token.
pub fn spawn_container_server(engine: EngineHandle) -> Result<u16, ApiError> {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    std::thread::Builder::new()
        .name("pabrica-api-tcp".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => return tracing::warn!("api tcp runtime: {e}"),
            };
            rt.block_on(async move {
                let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
                    return;
                };
                let open = Arc::new(Semaphore::new(MAX_CONNECTIONS));
                loop {
                    match listener.accept().await {
                        Ok((conn, _)) => {
                            let Some(slot) = slot(&open) else { continue };
                            let engine = engine.for_socket();
                            tokio::spawn(async move {
                                let (r, w) = conn.into_split();
                                let lines = Lines::new(BufReader::new(r));
                                serve_lines(lines, w, Standing::Unknown, engine).await;
                                drop(slot);
                            });
                        }
                        Err(e) => {
                            tracing::warn!("api tcp accept failed: {e}");
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                    }
                }
            });
        })?;
    pabrica_core::set_container_api_port(port);
    Ok(port)
}

async fn serve_lines<R, W>(
    mut lines: Lines<R>,
    mut out: W,
    standing: Standing,
    engine: EngineHandle,
) where
    R: AsyncBufRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let engine = engine.with_connection(NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed));
    // Anyone on the TCP port could grow the log, so a client that may be an agent is logged
    // once a request gets past the token check (security review 2026-12-21).
    let mut logged = standing == Standing::Plain;
    if logged {
        log_connection(&engine, "api.connect").await;
    }
    serve_requests(&mut lines, &mut out, standing, &engine, &mut logged).await;
    if logged {
        log_connection(&engine, "api.disconnect").await;
    }
}

/// Puts a connection opening or closing in the action log; a failure never stops serving.
async fn log_connection(engine: &EngineHandle, name: &str) {
    let log = Command::ActionsRecord {
        kind: pabrica_core::ActionKind::Connection,
        name: name.into(),
        target: None,
        payload: serde_json::Value::Null,
    };
    let _ = engine.call(log).await;
}

async fn serve_requests<R, W>(
    lines: &mut Lines<R>,
    out: &mut W,
    standing: Standing,
    engine: &EngineHandle,
    logged: &mut bool,
) where
    R: AsyncBufRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    loop {
        let line = match lines.next_line().await {
            Ok(Some(line)) => line,
            Ok(None) => return,
            Err(e) => {
                if e.kind() == io::ErrorKind::InvalidData {
                    let why = format!("{e}; closing the connection");
                    let _ = write_json(out, &Response::err(0, ErrorCode::InvalidParams, why)).await;
                }
                return;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let session = check_standing(
            &standing,
            request_session(&line),
            request_token(&line).as_deref(),
        );
        let (session, id, cmd) = match (session, parse_request(&line)) {
            (_, Err(bad)) => {
                if write_json(out, &bad).await.is_err() {
                    return;
                }
                continue;
            }
            (Err(why), Ok((id, _))) => {
                let refused = Response::err(id, ErrorCode::Forbidden, why);
                if write_json(out, &refused).await.is_err() {
                    return;
                }
                continue;
            }
            (Ok(session), Ok((id, cmd))) => (session, id, cmd),
        };
        let caller = engine.as_session(session).with_token(request_token(&line));
        // The engine checks the token and the method's access level before anything streams.
        let (cmd, topics) = match cmd {
            Command::EventsSubscribe { topics } => {
                let topics = topics_or_all(topics);
                let cmd = Command::EventsSubscribe {
                    topics: topics.clone(),
                };
                (cmd, Some(topics))
            }
            cmd => (cmd, None),
        };
        let answer = caller.call(cmd).await;
        let past_token = answer
            .as_ref()
            .err()
            .is_none_or(|e| e.code != ErrorCode::Forbidden);
        if past_token && !*logged {
            *logged = true;
            log_connection(engine, "api.connect").await;
        }
        let response = match answer {
            Ok(reply) => Response::ok(id, reply.to_result_value()),
            Err(e) => Response::from_engine(id, e),
        };
        if let (Some(topics), true) = (topics, response.ok) {
            // Subscribe before the ack so no event slips between them.
            let rx = engine.subscribe(topics);
            if write_json(out, &Response::ok(id, serde_json::Value::Null))
                .await
                .is_err()
            {
                return;
            }
            stream_events(lines, out, rx).await;
            return;
        }
        if write_json(out, &response).await.is_err() {
            return;
        }
    }
}

/// The client's agent group and process chain, or `None` when its process cannot be read.
async fn caller_of(conn: &Stream, agents: &AgentProcesses) -> Option<Caller> {
    match peer_pid(conn) {
        Ok(Some(pid)) => {
            let agents = agents.clone();
            tokio::task::spawn_blocking(move || Caller::of_client(pid, &agents))
                .await
                .ok()
        }
        Ok(None) => Some(Caller::default()),
        Err(e) => {
            tracing::warn!("api: cannot read the client's process id: {e}");
            None
        }
    }
}

fn topics_or_all(topics: Topics) -> Topics {
    if topics.0.is_empty() {
        Topics::all()
    } else {
        topics
    }
}

/// Forwards events until the client hangs up. The bus drops events for a slow client.
async fn stream_events<R, W>(lines: &mut Lines<R>, out: &mut W, rx: flume::Receiver<Event>)
where
    R: AsyncBufRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    loop {
        tokio::select! {
            ev = rx.recv_async() => match ev {
                Ok(ev) => if write_json(out, &ev).await.is_err() { return },
                Err(_) => return,
            },
            line = lines.next_line() => match line {
                Ok(Some(_)) => {}
                _ => return,
            },
        }
    }
}

async fn write_json<T: serde::Serialize, W: tokio::io::AsyncWrite + Unpin>(
    out: &mut W,
    value: &T,
) -> io::Result<()> {
    let mut buf = serde_json::to_vec(value).map_err(io::Error::other)?;
    buf.push(b'\n');
    out.write_all(&buf).await?;
    out.flush().await
}

#[cfg(unix)]
fn prepare_path(socket: &str) -> Result<(), ApiError> {
    use std::os::unix::fs::DirBuilderExt;
    if let Some(dir) = std::path::Path::new(socket)
        .parent()
        .filter(|_| crate::socket::is_path(socket))
    {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    Ok(())
}

#[cfg(unix)]
fn restrict_path(socket: &str) -> Result<(), ApiError> {
    use std::os::unix::fs::PermissionsExt;
    if crate::socket::is_path(socket) {
        std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

// Windows: the pipe's DACL (see `secure`) does the restricting.
#[cfg(not(unix))]
fn prepare_path(_socket: &str) -> Result<(), ApiError> {
    Ok(())
}

#[cfg(not(unix))]
fn restrict_path(_socket: &str) -> Result<(), ApiError> {
    Ok(())
}

/// Windows: only this user may open the pipe. The listener already sets first-instance.
#[cfg(windows)]
fn secure(opts: ListenerOptions<'_>) -> Result<ListenerOptions<'_>, ApiError> {
    use interprocess::os::windows::local_socket::ListenerOptionsExt;
    use interprocess::os::windows::security_descriptor::SecurityDescriptor;
    let sddl = crate::winsec::only_me_sddl()?;
    let wide: Vec<u16> = sddl.encode_utf16().chain([0]).collect();
    let sddl = widestring::U16CStr::from_slice(&wide).map_err(io::Error::other)?;
    Ok(opts.security_descriptor(SecurityDescriptor::deserialize(sddl)?))
}

#[cfg(not(windows))]
fn secure(opts: ListenerOptions<'_>) -> Result<ListenerOptions<'_>, ApiError> {
    Ok(opts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_core::{EngineError, Reply};

    #[tokio::test]
    async fn a_line_over_the_cap_is_refused() {
        let ok = format!("{}\n", "a".repeat(MAX_LINE));
        let got = Lines::new(ok.as_bytes()).next_line().await.unwrap();
        assert_eq!(got.map(|l| l.len()), Some(MAX_LINE));
        let long = format!("{}\n{{}}\n", "a".repeat(MAX_LINE + 1));
        let err = Lines::new(long.as_bytes()).next_line().await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    /// An engine that refuses every token and counts what it was asked to log.
    fn refusing_engine() -> (EngineHandle, Arc<AtomicU64>) {
        let (handle, inbox) = EngineHandle::channel();
        let logged = Arc::new(AtomicU64::new(0));
        let count = logged.clone();
        std::thread::spawn(move || {
            while let Ok(env) = inbox.requests.recv() {
                if matches!(env.command, Command::ActionsRecord { .. }) {
                    count.fetch_add(1, Ordering::SeqCst);
                    let _ = env.reply.send(Ok(Reply::Ok));
                    continue;
                }
                let no =
                    EngineError::new(ErrorCode::Forbidden, "PABRICA_SESSION_TOKEN is not valid");
                let _ = env.reply.send(Err(no));
            }
        });
        (handle, logged)
    }

    #[tokio::test]
    async fn a_refused_subscribe_streams_nothing_and_logs_nothing() {
        let (engine, logged) = refusing_engine();
        let input = concat!(
            r#"{"id":1,"method":"events.subscribe","token":"x","params":{"topics":[]}}"#,
            "\n",
            r#"{"id":2,"method":"version","token":"x"}"#,
            "\n",
        );
        let mut out = Vec::new();
        serve_lines(
            Lines::new(input.as_bytes()),
            &mut out,
            Standing::Unknown,
            engine.for_socket(),
        )
        .await;
        let replies: Vec<Response> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(replies.len(), 2, "{replies:?}");
        assert!(replies.iter().all(|r| !r.ok), "{replies:?}");
        assert_eq!(replies[1].id, 2, "the connection did not switch to events");
        assert_eq!(
            logged.load(Ordering::SeqCst),
            0,
            "a bad token wrote to the log"
        );
    }
}
