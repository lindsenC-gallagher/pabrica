//! Accepts socket connections and forwards each request to the engine. Owned by stream S9.

use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use interprocess::local_socket::tokio::{Listener, Stream, prelude::*};
use interprocess::local_socket::{ListenerNonblockingMode, ListenerOptions};
use pabrica_core::{AgentProcesses, Command, EngineHandle, ErrorCode, Event, Topics};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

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
        loop {
            match self.listener.accept().await {
                Ok(conn) => {
                    tokio::spawn(handle_conn(conn, engine.for_socket()));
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

/// Numbers connections, so I can allow one for a while (DECISIONS C7).
static NEXT_CONNECTION: AtomicU64 = AtomicU64::new(1);

async fn handle_conn(conn: Stream, engine: EngineHandle) {
    let engine = engine.with_connection(NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed));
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
    let mut lines = BufReader::new(&conn).lines();
    let mut out = &conn;
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        let session = check_standing(
            &standing,
            request_session(&line),
            request_token(&line).as_deref(),
        );
        let response = match (session, parse_request(&line)) {
            (_, Err(bad)) => bad,
            (Err(why), Ok((id, _))) => Response::err(id, ErrorCode::Forbidden, why),
            (Ok(_), Ok((id, Command::EventsSubscribe { topics }))) => {
                // Subscribe before the ack so no event slips between them.
                let rx = engine.subscribe(topics_or_all(topics));
                if write_json(&mut out, &Response::ok(id, serde_json::Value::Null))
                    .await
                    .is_err()
                {
                    return;
                }
                stream_events(&mut lines, &mut out, rx).await;
                return;
            }
            (Ok(session), Ok((id, cmd))) => match engine
                .as_session(session)
                .with_token(request_token(&line))
                .call(cmd)
                .await
            {
                Ok(reply) => Response::ok(id, reply.to_result_value()),
                Err(e) => Response::from_engine(id, e),
            },
        };
        if write_json(&mut out, &response).await.is_err() {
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
async fn stream_events<R>(
    lines: &mut tokio::io::Lines<R>,
    out: &mut &Stream,
    rx: flume::Receiver<Event>,
) where
    R: tokio::io::AsyncBufRead + Unpin,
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

async fn write_json<T: serde::Serialize>(out: &mut &Stream, value: &T) -> io::Result<()> {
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
