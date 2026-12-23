//! Runs `claude --resume` or a shell in a pseudo-terminal (portable-pty). Owned by stream S7.
//!
//! [`spawn_pty`] starts the child and three threads: a reader that forwards output bytes, a
//! control thread that applies [`PtyInput`], and a waiter that reports the exit code once all
//! output has been sent. Dropping every [`PtyHandle::input`] sender kills the child.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

pub use pabrica_core::PtySize;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, native_pty_system};

#[derive(Clone, Debug, PartialEq)]
pub struct PtySpec {
    /// `claude` or the user's shell.
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub size: PtySize,
    pub env: Vec<(String, String)>,
}

impl PtySpec {
    /// The user's shell in `cwd`: `%COMSPEC%` on Windows, `$SHELL` elsewhere.
    pub fn shell(cwd: PathBuf, size: PtySize) -> Self {
        Self {
            program: default_shell(),
            args: Vec::new(),
            cwd,
            size,
            env: Vec::new(),
        }
    }

    /// `claude --resume <session_id>` in `cwd`, for "Take over in terminal".
    pub fn claude_resume(
        claude: impl Into<String>,
        session_id: &str,
        cwd: PathBuf,
        size: PtySize,
    ) -> Self {
        Self {
            program: claude.into(),
            args: vec!["--resume".into(), session_id.into()],
            cwd,
            size,
            env: Vec::new(),
        }
    }

    /// The same command inside dev container `c`, where it is called `program` (`bash`, `claude`).
    pub fn in_container(self, c: &crate::devcontainer::Container, program: &str) -> Self {
        Self {
            program: DOCKER.into(),
            args: c.exec_args(program, &self.args, &self.env, true),
            cwd: self.cwd,
            size: self.size,
            env: self.env,
        }
    }
}

/// The pty looks the name up on PATH as given, and Docker Desktop puts an extensionless
/// shell script `docker` beside `docker.exe`, which Windows cannot start (os error 193).
pub const DOCKER: &str = if cfg!(windows) {
    "docker.exe"
} else {
    "docker"
};

/// PowerShell 7 (`pwsh.exe` on PATH) on Windows, else `COMSPEC`; `SHELL` elsewhere.
pub fn default_shell() -> String {
    #[cfg(windows)]
    let shell = std::env::var_os("PATH")
        .and_then(|p| find_on_path(&p, "pwsh.exe"))
        .map(|f| f.to_string_lossy().into_owned())
        .or_else(|| std::env::var("COMSPEC").ok())
        .unwrap_or_else(|| "cmd.exe".into());
    #[cfg(not(windows))]
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    shell
}

/// `name` in the first PATH folder that has it. A Microsoft Store app (PowerShell 7 from the Store)
/// is only a WindowsApps execution alias, which `is_file` rejects but Windows runs fine.
#[cfg_attr(not(windows), allow(dead_code))]
fn find_on_path(path: &std::ffi::OsStr, name: &str) -> Option<PathBuf> {
    std::env::split_paths(path)
        .map(|d| d.join(name))
        .find(|f| std::fs::symlink_metadata(f).is_ok_and(|m| !m.is_dir()))
}

pub struct PtyHandle {
    /// Output bytes. Disconnects once the child has exited and all output is read.
    pub output: flume::Receiver<Vec<u8>>,
    pub input: flume::Sender<PtyInput>,
    /// The exit code, sent once after the last output chunk. `None` if it was unknown.
    pub exited: flume::Receiver<Option<i32>>,
    /// OS process id of the child, when the platform reports one.
    pub pid: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PtyInput {
    Bytes(Vec<u8>),
    Resize(PtySize),
    Kill,
}

#[derive(Debug, thiserror::Error)]
pub enum PtyError {
    #[error("could not open a pty: {0}")]
    Open(String),
    #[error("could not spawn {program}: {message}")]
    Spawn { program: String, message: String },
    #[error("the folder {} is gone", .0.display())]
    NoFolder(PathBuf),
}

/// How long the waiter waits for trailing output after the child exits. A grandchild that
/// keeps the pty open would otherwise hold the exit report back forever.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

pub fn spawn_pty(spec: PtySpec) -> Result<PtyHandle, PtyError> {
    // portable-pty would start in the home folder without saying so.
    if !spec.cwd.is_dir() {
        return Err(PtyError::NoFolder(spec.cwd));
    }
    let pair = native_pty_system()
        .openpty(native_size(spec.size))
        .map_err(open_err)?;

    let mut cmd = CommandBuilder::new(&spec.program);
    cmd.args(&spec.args);
    cmd.cwd(&spec.cwd);
    // Windows too: prompts such as Starship print plain text when TERM is unset.
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    if let Some(path) = crate::driver::child_path() {
        cmd.env("PATH", path);
    }
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }

    let mut child = pair.slave.spawn_command(cmd).map_err(|e| PtyError::Spawn {
        program: spec.program.clone(),
        message: e.to_string(),
    })?;
    // The child holds its own copy; ours would keep the reader from seeing EOF.
    drop(pair.slave);
    let master = pair.master;
    let pid = child.process_id();
    let killer = child.clone_killer();
    let reader = master.try_clone_reader().map_err(open_err)?;
    let writer = master.take_writer().map_err(open_err)?;
    // It runs in a session of its own, so the API server must know it is mine (see `contain`).
    let terminals = pabrica_core::AgentProcesses::shared();
    if let Some(p) = pid {
        terminals.insert_terminal(p);
    }

    let (out_tx, out_rx) = flume::unbounded();
    let (in_tx, in_rx) = flume::unbounded();
    let (exit_tx, exit_rx) = flume::bounded(1);
    let (child_done_tx, child_done_rx) = flume::bounded::<()>(1);
    let (read_done_tx, read_done_rx) = flume::bounded::<()>(1);

    spawn_thread("pty-reader", move || {
        read_loop(reader, out_tx, read_done_tx)
    });
    spawn_thread("pty-control", move || {
        control_loop(master, writer, killer, in_rx, child_done_rx)
    });
    spawn_thread("pty-wait", move || {
        let code = child
            .wait()
            .ok()
            .map(|s| i32::try_from(s.exit_code()).unwrap_or(i32::MAX));
        if let Some(p) = pid {
            terminals.remove_terminal(p);
        }
        // Closing the master makes ConPTY close its output pipe so the reader sees EOF.
        drop(child_done_tx);
        let _ = read_done_rx.recv_timeout(DRAIN_TIMEOUT);
        let _ = exit_tx.send(code);
    });

    Ok(PtyHandle {
        output: out_rx,
        input: in_tx,
        exited: exit_rx,
        pid,
    })
}

fn open_err(e: impl std::fmt::Display) -> PtyError {
    PtyError::Open(e.to_string())
}

fn spawn_thread(name: &str, f: impl FnOnce() + Send + 'static) {
    if let Err(e) = thread::Builder::new().name(name.into()).spawn(f) {
        tracing::error!("could not start {name} thread: {e}");
    }
}

fn read_loop(
    mut reader: Box<dyn Read + Send>,
    out: flume::Sender<Vec<u8>>,
    _done: flume::Sender<()>,
) {
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                // Keep reading even with no listener, so the child never blocks on a full pipe.
                let _ = out.send(buf[..n].to_vec());
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}

fn control_loop(
    master: Box<dyn MasterPty + Send>,
    mut writer: Box<dyn Write + Send>,
    mut killer: Box<dyn ChildKiller + Send + Sync>,
    input: flume::Receiver<PtyInput>,
    child_done: flume::Receiver<()>,
) {
    loop {
        let next = flume::Selector::new()
            .recv(&input, |r| r.ok())
            .recv(&child_done, |_| None)
            .wait();
        match next {
            Some(PtyInput::Bytes(bytes)) => {
                if writer
                    .write_all(&bytes)
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    tracing::debug!("pty write failed; the child has probably exited");
                }
            }
            Some(PtyInput::Resize(size)) => {
                if let Err(e) = master.resize(native_size(size)) {
                    tracing::debug!("pty resize failed: {e}");
                }
            }
            Some(PtyInput::Kill) => {
                let _ = killer.kill();
                break;
            }
            None if child_done.is_disconnected() => break,
            // Every input sender is gone: nobody can drive the terminal, so end the child.
            None => {
                let _ = killer.kill();
                break;
            }
        }
    }
    drop(writer);
    drop(master);
}

fn native_size(size: PtySize) -> portable_pty::PtySize {
    portable_pty::PtySize {
        rows: size.rows.max(1),
        cols: size.cols.max(1),
        pixel_width: 0,
        pixel_height: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn size() -> PtySize {
        PtySize { rows: 24, cols: 80 }
    }

    fn spec(program: &str, args: &[&str]) -> PtySpec {
        PtySpec {
            program: program.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: std::env::temp_dir(),
            size: size(),
            env: Vec::new(),
        }
    }

    #[cfg(windows)]
    const SHELL: &str = "cmd";
    #[cfg(not(windows))]
    const SHELL: &str = "sh";

    /// Reads until `done` holds or output ends. Answers ConPTY's cursor query like a terminal would.
    fn read_until(handle: &PtyHandle, done: impl Fn(&str) -> bool) -> String {
        let mut seen = String::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done(&seen) {
            let left = deadline.saturating_duration_since(Instant::now());
            match handle.output.recv_timeout(left) {
                Ok(chunk) => {
                    if chunk.windows(4).any(|w| w == b"\x1b[6n") {
                        let _ = handle.input.send(PtyInput::Bytes(b"\x1b[1;1R".to_vec()));
                    }
                    seen.push_str(&String::from_utf8_lossy(&chunk));
                }
                Err(flume::RecvTimeoutError::Disconnected) => break,
                Err(flume::RecvTimeoutError::Timeout) => panic!("timed out; saw {seen:?}"),
            }
        }
        seen
    }

    #[test]
    fn runs_a_short_command_and_reports_exit() {
        #[cfg(windows)]
        let handle = spawn_pty(spec("cmd", &["/c", "echo pabrica-hi"])).unwrap();
        #[cfg(not(windows))]
        let handle = spawn_pty(spec("sh", &["-c", "echo pabrica-hi"])).unwrap();
        let text = read_until(&handle, |_| false);
        assert!(text.contains("pabrica-hi"), "output was {text:?}");
        let code = handle.exited.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(code, Some(0));
    }

    #[test]
    fn exit_code_is_reported() {
        #[cfg(windows)]
        let handle = spawn_pty(spec("cmd", &["/c", "exit 3"])).unwrap();
        #[cfg(not(windows))]
        let handle = spawn_pty(spec("sh", &["-c", "exit 3"])).unwrap();
        read_until(&handle, |_| false);
        let code = handle.exited.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(code, Some(3));
    }

    #[test]
    fn input_reaches_the_child_and_kill_ends_it() {
        let handle = spawn_pty(spec(SHELL, &[])).unwrap();
        let resized = PtySize {
            rows: 30,
            cols: 100,
        };
        handle.input.send(PtyInput::Resize(resized)).unwrap();
        handle
            .input
            .send(PtyInput::Bytes(b"echo typed-in\r".to_vec()))
            .unwrap();
        // The echoed command line holds "typed-in" once; the command's output adds a second.
        read_until(&handle, |s| s.matches("typed-in").count() >= 2);
        handle.input.send(PtyInput::Kill).unwrap();
        assert!(handle.exited.recv_timeout(Duration::from_secs(10)).is_ok());
    }

    #[test]
    fn dropping_the_input_sender_kills_the_child() {
        let PtyHandle { input, exited, .. } = spawn_pty(spec(SHELL, &[])).unwrap();
        drop(input);
        assert!(exited.recv_timeout(Duration::from_secs(10)).is_ok());
    }

    #[test]
    fn missing_program_is_a_spawn_error() {
        let err = spawn_pty(spec("pabrica-no-such-program", &[]));
        assert!(matches!(err, Err(PtyError::Spawn { .. })));
    }

    #[test]
    fn a_missing_folder_is_named_and_nothing_starts() {
        let mut spec = spec("cmd", &["/c", "exit 0"]);
        spec.cwd = spec.cwd.join("pabrica-no-such-folder");
        let err = spawn_pty(spec).err().unwrap().to_string();
        assert!(err.contains("pabrica-no-such-folder is gone"), "{err}");
    }

    #[test]
    fn claude_resume_spec_builds_the_takeover_command() {
        let spec = PtySpec::claude_resume("claude", "abc", PathBuf::from("/w"), size());
        assert_eq!(spec.args, vec!["--resume", "abc"]);
        assert_eq!(spec.program, "claude");
    }
}

#[cfg(test)]
mod shell_tests {
    #[test]
    fn the_first_path_folder_with_the_program_wins() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(b.path().join("pwsh.exe"), b"").unwrap();
        std::fs::create_dir(a.path().join("pwsh.exe")).unwrap();
        let path = std::env::join_paths([a.path(), b.path()]).unwrap();
        assert_eq!(
            super::find_on_path(&path, "pwsh.exe"),
            Some(b.path().join("pwsh.exe"))
        );
        assert_eq!(super::find_on_path(&path, "nope.exe"), None);
    }
}
