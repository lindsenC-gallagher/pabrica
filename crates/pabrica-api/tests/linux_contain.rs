//! An agent's descendant that leaves its session (setsid, then a double fork) is still refused
//! without a token, and is killed when the session ends. Linux only.
#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use pabrica_api::{ApiClient, spawn_server};
use pabrica_core::AgentProcesses;
use pabrica_core::fixtures::FakeEngine;

const PROBE: &str = "PABRICA_PROBE_SOCKET";
const MIDDLE: &str = "PABRICA_PROBE_MIDDLE";
const ORPHAN: &str = "PABRICA_PROBE_ORPHAN";
const CLEAR: &str = "PABRICA_PROBE_CLEAR";
const SERVER: &str = "PABRICA_PROBE_SERVER";
const PROBE_ARGS: [&str; 4] = ["--exact", "probe_child", "--nocapture", "--test-threads=1"];

fn ppid(pid: u32) -> Option<u32> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    s.get(s.rfind(')')? + 1..)?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// Alive: in the table and not a zombie.
fn alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| {
        !s.rsplit(')')
            .next()
            .unwrap_or("")
            .trim_start()
            .starts_with('Z')
    })
}

/// The child side. Does nothing unless a test below runs this binary with `PROBE` set.
#[test]
fn probe_child() {
    let Ok(sock) = std::env::var(PROBE) else {
        return;
    };
    if std::env::var_os(MIDDLE).is_some() {
        // Leave the agent's session, start the probe, and exit so the probe is orphaned.
        // SAFETY: plain call.
        assert_ne!(unsafe { libc::setsid() }, -1);
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args(PROBE_ARGS);
        if std::env::var_os(CLEAR).is_some() {
            // A cleared environment drops the session id too.
            c.env_clear()
                .env(PROBE, &sock)
                .env(SERVER, std::env::var(SERVER).unwrap());
        }
        #[allow(clippy::zombie_processes)]
        c.env_remove(MIDDLE).env(ORPHAN, "1").spawn().unwrap();
        return;
    }
    let server: u32 = std::env::var(SERVER).unwrap().parse().unwrap();
    // Connect once adopted by the server, the subreaper: the agent is no longer above me.
    let deadline = Instant::now() + Duration::from_secs(20);
    while ppid(std::process::id()) != Some(server) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let r =
        ApiClient::connect(&sock).and_then(|mut c| c.request("version", serde_json::Value::Null));
    let verdict = match r {
        Ok(r) => {
            let code = r.error.map(|e| format!("{:?}", e.code)).unwrap_or_default();
            format!("ok={} code={code}", r.ok)
        }
        Err(e) => format!("error={e}"),
    };
    println!("PROBE pid={} {verdict}", std::process::id());
    // Stay behind after the session, so its end has something to kill.
    std::thread::sleep(Duration::from_secs(60));
}

/// Runs an agent (`sh`) that starts a background `sleep` and the escaping probe, then reads the
/// probe's pid and verdict, and the sleep's pid.
struct Escape {
    agent: std::process::Child,
    group: std::sync::Arc<dyn pabrica_core::ProcessGroup>,
    probe: u32,
    verdict: String,
    bg: u32,
}

fn run(sock: &str, clear: bool) -> Escape {
    let mut c = Command::new("sh");
    c.arg("-c")
        .arg(r#""$0" "$@"; sleep 60 & echo "BG=$!"; sleep 30"#)
        .arg(std::env::current_exe().unwrap())
        .args(PROBE_ARGS)
        .env(PROBE, sock)
        .env(MIDDLE, "1")
        .env(SERVER, std::process::id().to_string())
        .env("PABRICA_SESSION_ID", "ses_escape")
        .env_remove("PABRICA_SESSION_TOKEN")
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if clear {
        c.env(CLEAR, "1");
    }
    pabrica_agents::contain::prepare_contained(&mut c);
    let mut agent = c.spawn().unwrap();
    let group = pabrica_agents::contain::contain(agent.id())
        .unwrap()
        .expect("a group on Linux");
    AgentProcesses::shared().insert_in("ses_escape".into(), agent.id(), Some(group.clone()));
    pabrica_agents::contain::resume(agent.id()).unwrap();

    let (mut probe, mut verdict, mut bg) = (0, String::new(), 0);
    for line in BufReader::new(agent.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        if let Some(b) = line.strip_prefix("BG=") {
            bg = b.trim().parse().unwrap();
        }
        if let Some(i) = line.find("PROBE pid=") {
            let rest = &line[i + "PROBE pid=".len()..];
            let (p, v) = rest.split_once(' ').unwrap();
            probe = p.parse().unwrap();
            verdict = v.to_owned();
        }
        if probe != 0 && bg != 0 {
            break;
        }
    }
    Escape {
        agent,
        group,
        probe,
        verdict,
        bg,
    }
}

fn gone_within(pid: u32, secs: u64) -> bool {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while std::path::Path::new(&format!("/proc/{pid}")).exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    !std::path::Path::new(&format!("/proc/{pid}")).exists()
}

#[test]
fn an_escaped_orphan_is_refused_and_killed_when_the_session_ends() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("api.sock").to_string_lossy().into_owned();
    spawn_server(FakeEngine::start(), &sock).unwrap();
    let agents = AgentProcesses::shared();

    // It keeps the session id: its group ties it to the session.
    let Escape {
        mut agent,
        group,
        probe,
        verdict,
        bg,
    } = run(&sock, false);
    assert_eq!(verdict, "ok=false code=Forbidden");
    assert!(alive(probe) && alive(bg));
    assert_eq!(ppid(probe), Some(std::process::id()));
    agent.kill().unwrap();
    agent.wait().unwrap();
    agents.remove(&"ses_escape".into());
    drop(group);
    assert!(
        gone_within(probe, 10),
        "the escaped probe outlived its session"
    );
    assert!(
        gone_within(bg, 10),
        "the background sleep outlived its session"
    );

    // A cleared environment: refused all the same, since it reaches me from outside my
    // session. Not tied to the session, so it is not killed (a documented gap).
    let Escape {
        mut agent,
        group,
        probe,
        verdict,
        ..
    } = run(&sock, true);
    assert_eq!(verdict, "ok=false code=Forbidden");
    agent.kill().unwrap();
    agent.wait().unwrap();
    agents.remove(&"ses_escape".into());
    drop(group);
    // SAFETY: plain calls on a child of mine.
    unsafe {
        libc::kill(probe as i32, libc::SIGKILL);
        libc::waitpid(probe as i32, std::ptr::null_mut(), 0);
    }
}
