//! Drives `ClaudeDriver` against a fake process that replays recorded `claude` output.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use pabrica_agents::*;
use pabrica_core::SessionId;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};
use tokio::sync::oneshot;

const PERMISSION_TURN: &str = include_str!("fixtures/opus_permission_turn.ndjson");
const BASH_TURN: &str = include_str!("fixtures/opus_bash_turn.ndjson");

/// The far side of a fake process, held by the test.
struct FakeProc {
    stdin: Lines<BufReader<DuplexStream>>,
    stdout: DuplexStream,
    exit: oneshot::Sender<Option<i32>>,
}

impl FakeProc {
    async fn read_json(&mut self) -> Option<Value> {
        let line = tokio::time::timeout(Duration::from_secs(5), self.stdin.next_line())
            .await
            .expect("driver wrote nothing")
            .unwrap()?;
        Some(serde_json::from_str(&line).unwrap())
    }

    async fn write(&mut self, lines: &str) {
        self.stdout.write_all(lines.as_bytes()).await.unwrap();
    }
}

struct FakeChild(Option<oneshot::Receiver<Option<i32>>>);

#[async_trait]
impl ChildProcess for FakeChild {
    async fn wait(&mut self) -> std::io::Result<Option<i32>> {
        Ok(match self.0.take() {
            Some(rx) => rx.await.unwrap_or(None),
            None => None,
        })
    }

    fn start_kill(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct FakeLauncher {
    launched: Mutex<Vec<LaunchSpec>>,
    procs: Mutex<Vec<FakeProc>>,
}

impl Launcher for FakeLauncher {
    fn launch(&self, spec: &LaunchSpec) -> Result<ProcessIo, AgentError> {
        let (stdin_w, stdin_r) = tokio::io::duplex(1 << 16);
        let (stdout_w, stdout_r) = tokio::io::duplex(1 << 16);
        let (exit, exit_rx) = oneshot::channel();
        self.launched.lock().unwrap().push(spec.clone());
        self.procs.lock().unwrap().push(FakeProc {
            stdin: BufReader::new(stdin_r).lines(),
            stdout: stdout_w,
            exit,
        });
        Ok(ProcessIo {
            stdin: Box::new(stdin_w),
            stdout: Box::new(stdout_r),
            child: Box::new(FakeChild(Some(exit_rx))),
        })
    }
}

fn spec(resume: Option<&str>) -> SessionSpec {
    SessionSpec {
        session: SessionId::from("ses_1"),
        resume: resume.map(str::to_owned),
        cwd: PathBuf::from("C:/work"),
        model: "opus".into(),
        effort: None,
        prompt: "Write note.txt".into(),
        system_append: "rules".into(),
        permission_mode: PermissionMode::Default,
        untrusted: false,
        skill_plugin: None,
        allowed_tools: Vec::new(),
        ask_first: Vec::new(),
        env: vec![],
        container: None,
    }
}

async fn start(resume: Option<&str>) -> (SessionHandle, FakeProc, Arc<FakeLauncher>) {
    let launcher = Arc::new(FakeLauncher::default());
    let driver = ClaudeDriver::with_launcher(PathBuf::from("claude"), launcher.clone());
    let handle = driver.start(spec(resume)).await.unwrap();
    let proc = launcher.procs.lock().unwrap().pop().unwrap();
    (handle, proc, launcher)
}

async fn next(h: &SessionHandle) -> AgentEvent {
    tokio::time::timeout(Duration::from_secs(5), h.events.recv_async())
        .await
        .expect("no event")
        .unwrap()
}

#[tokio::test]
async fn permission_round_trip_with_recorded_output() {
    let (h, mut p, _) = start(None).await;

    let init = p.read_json().await.unwrap();
    assert_eq!(init["request"]["subtype"], "initialize");
    let first = p.read_json().await.unwrap();
    assert_eq!(first["type"], "user");
    assert_eq!(first["message"]["content"], "Write note.txt");

    // Replay up to and including the permission request.
    let lines: Vec<&str> = PERMISSION_TURN.lines().collect();
    let cut = lines
        .iter()
        .position(|l| l.contains("can_use_tool"))
        .unwrap();
    p.write(&(lines[..=cut].join("\n") + "\n")).await;

    let started = next(&h).await;
    assert!(matches!(started, AgentEvent::Started { .. }), "{started:?}");
    let mut ev = next(&h).await;
    while !matches!(ev, AgentEvent::PermissionRequest { .. }) {
        assert!(!matches!(ev, AgentEvent::AssistantText(_)));
        ev = next(&h).await;
    }
    let AgentEvent::PermissionRequest {
        request_id, tool, ..
    } = ev
    else {
        unreachable!()
    };
    assert_eq!(tool, "Write");

    h.control
        .send(AgentControl::PermissionReply {
            request_id: request_id.clone(),
            allow: true,
            note: None,
        })
        .unwrap();
    let reply = p.read_json().await.unwrap();
    assert_eq!(reply["type"], "control_response");
    assert_eq!(reply["response"]["request_id"], request_id.as_str());
    assert_eq!(reply["response"]["response"]["behavior"], "allow");
    assert_eq!(
        reply["response"]["response"]["updatedInput"]["content"],
        "hi"
    );

    p.write(&(lines[cut + 1..].join("\n") + "\n")).await;
    let mut seen = vec![];
    loop {
        let e = next(&h).await;
        let end = matches!(e, AgentEvent::TurnEnded { .. });
        seen.push(e);
        if end {
            break;
        }
    }
    assert!(seen.contains(&AgentEvent::AssistantText("ok".into())));

    // Follow-up turn, then stop: stdin closes and the process exits.
    h.control
        .send(AgentControl::UserMessage("and again".into()))
        .unwrap();
    assert_eq!(
        p.read_json().await.unwrap()["message"]["content"],
        "and again"
    );
    h.control.send(AgentControl::Interrupt).unwrap();
    assert_eq!(
        p.read_json().await.unwrap()["request"]["subtype"],
        "interrupt"
    );
    h.control.send(AgentControl::Stop).unwrap();
    assert!(p.read_json().await.is_none(), "stdin should be closed");
    drop(p.stdout);
    p.exit.send(Some(0)).unwrap();
    assert_eq!(next(&h).await, AgentEvent::Exited { code: Some(0) });
}

#[tokio::test]
async fn deny_sends_the_note() {
    let (h, mut p, _) = start(None).await;
    p.read_json().await;
    p.read_json().await;
    p.write(
        r#"{"type":"control_request","request_id":"r9","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"rm -rf /"}}}
"#,
    )
    .await;
    assert!(matches!(
        next(&h).await,
        AgentEvent::PermissionRequest { .. }
    ));
    h.control
        .send(AgentControl::PermissionReply {
            request_id: "r9".into(),
            allow: false,
            note: Some("Not that".into()),
        })
        .unwrap();
    let reply = p.read_json().await.unwrap();
    assert_eq!(reply["response"]["response"]["behavior"], "deny");
    assert_eq!(reply["response"]["response"]["message"], "Not that");
}

#[tokio::test]
async fn resume_keeps_the_folder_and_session_id() {
    let (_h, _p, launcher) = start(Some("96f7ca68-752e-42a8-b576-4c5f77a426ce")).await;
    let l = launcher.launched.lock().unwrap()[0].clone();
    assert_eq!(l.cwd, PathBuf::from("C:/work"));
    let args = l.args.join(" ");
    assert!(args.contains("--resume 96f7ca68-752e-42a8-b576-4c5f77a426ce"));
}

#[tokio::test]
async fn crash_reports_exit() {
    let (h, p, _) = start(None).await;
    drop(p.stdout);
    p.exit.send(Some(1)).unwrap();
    let mut e = next(&h).await;
    while !matches!(e, AgentEvent::Exited { .. }) {
        e = next(&h).await;
    }
    assert_eq!(e, AgentEvent::Exited { code: Some(1) });
}

/// One real turn. Run with `cargo test -p pabrica-agents -- --ignored` when `claude` is installed.
#[tokio::test]
#[ignore = "runs the real claude CLI"]
async fn real_claude_turn() {
    let Ok(driver) = ClaudeDriver::locate(None) else {
        eprintln!("claude is not on PATH; skipping");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(None);
    s.cwd = dir.path().to_path_buf();
    s.prompt = "Reply with just: ok".into();
    s.system_append.clear();
    let h = driver.start(s).await.unwrap();
    // It runs contained, and still works after starting suspended.
    #[cfg(any(windows, target_os = "linux"))]
    assert!(h.group.as_ref().unwrap().contains(h.pid.unwrap()));
    let mut started = false;
    loop {
        let e = tokio::time::timeout(Duration::from_secs(180), h.events.recv_async())
            .await
            .unwrap()
            .unwrap();
        match e {
            AgentEvent::Started { .. } => started = true,
            AgentEvent::TurnEnded { is_error, .. } => {
                assert!(started && !is_error);
                break;
            }
            _ => {}
        }
    }
    h.control.send(AgentControl::Stop).unwrap();
}

#[tokio::test]
async fn each_turn_sends_its_usage_to_the_sink() {
    let launcher = Arc::new(FakeLauncher::default());
    let (sink, usage) = flume::unbounded();
    let driver = ClaudeDriver::with_launcher(PathBuf::from("claude"), launcher.clone())
        .with_usage_sink(sink);
    let h = driver.start(spec(None)).await.unwrap();
    let mut p = launcher.procs.lock().unwrap().pop().unwrap();
    p.write(&format!("{BASH_TURN}\n")).await;
    let u = tokio::time::timeout(Duration::from_secs(5), usage.recv_async())
        .await
        .expect("no usage")
        .unwrap();
    assert_eq!(u.session, SessionId::from("ses_1"));
    assert_eq!(u.models.len(), 1);
    assert_eq!(u.models[0].model, "claude-opus-5-5");
    assert_eq!(u.models[0].tokens.output, 81);
    assert_eq!(u.models[0].tokens.cache_read, 51063);
    assert_eq!(u.models[0].cost_usd, 0.1295206);
    drop(h);
}

#[tokio::test]
async fn finish_closes_stdin_but_still_reports_the_last_turn() {
    let launcher = Arc::new(FakeLauncher::default());
    let (sink, usage) = flume::unbounded();
    let driver = ClaudeDriver::with_launcher(PathBuf::from("claude"), launcher.clone())
        .with_usage_sink(sink);
    let h = driver.start(spec(None)).await.unwrap();
    let mut p = launcher.procs.lock().unwrap().pop().unwrap();
    h.control.send(AgentControl::Finish).unwrap();
    let mut lines = 0;
    while p.read_json().await.is_some() {
        lines += 1;
        assert!(lines < 5, "stdin should be closed");
    }
    // The turn that called task.complete ends after that, and its usage still arrives.
    p.write(&format!("{BASH_TURN}\n")).await;
    let u = tokio::time::timeout(Duration::from_secs(5), usage.recv_async())
        .await
        .expect("no usage")
        .unwrap();
    assert_eq!(u.models[0].tokens.output, 81);
}
