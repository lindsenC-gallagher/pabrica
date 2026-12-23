//! Who is calling: the agent process group (job object) the client runs in, else its process and
//! its parents. A client under an agent the engine started must prove its session with the token
//! (see `agents-claude.md`).

use pabrica_core::{AgentProcesses, SessionId};

/// One process in a caller's chain. `started` is in OS units and only compared on one machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Proc {
    pub pid: u32,
    pub started: Option<u64>,
}

/// What the server needs from the OS process table. Tests use a fake.
pub trait ProcessTable {
    fn parent(&self, pid: u32) -> Option<u32>;
    fn started(&self, pid: u32) -> Option<u64>;
    /// The program's file name, where the table has it (Windows).
    fn name(&self, _pid: u32) -> Option<String> {
        None
    }
    /// The full path of the program, where the OS gives it (Windows).
    fn path(&self, _pid: u32) -> Option<String> {
        None
    }
    /// The session id, where the OS keeps one (Linux).
    fn session(&self, _pid: u32) -> Option<u32> {
        None
    }
}

/// Deeper chains are cut here: real ones are far shorter.
const MAX_DEPTH: usize = 64;

/// The connecting client and its ancestors, nearest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Caller {
    pub chain: Vec<Proc>,
    /// The agent session whose process group holds the client. Holds when the chain breaks.
    pub group: Option<SessionId>,
    /// The client is not in the live process table: it has exited, though a handle may keep it
    /// openable.
    pub gone: bool,
    /// The chain reaches the server through a child of it outside its session that is not one of
    /// its terminals: an orphan an agent left, adopted by the server (a Linux subreaper).
    pub adopted: bool,
}

impl Caller {
    /// Walks from `pid` up through its parents. A parent that started after its child is a
    /// reused pid, so the walk stops there; so it does at a loop or pid 0.
    pub fn walk(table: &impl ProcessTable, pid: u32) -> Caller {
        let mut chain = vec![Proc {
            pid,
            started: table.started(pid),
        }];
        while chain.len() < MAX_DEPTH {
            let child = chain.iter().rev().find_map(|p| p.started);
            let Some(parent) = chain.last().and_then(|c| table.parent(c.pid)) else {
                break;
            };
            if parent == 0 || chain.iter().any(|p| p.pid == parent) {
                break;
            }
            let started = table.started(parent);
            if let (Some(c), Some(p)) = (child, started)
                && p > c
            {
                break;
            }
            chain.push(Proc {
                pid: parent,
                started,
            });
        }
        Caller {
            gone: table.parent(pid).is_none(),
            chain,
            group: None,
            adopted: false,
        }
    }

    /// The chain of `pid` from this machine's process table.
    pub fn of_pid(pid: u32) -> Caller {
        Caller::walk(&os::Table::snapshot(), pid)
    }

    /// The chain of client `pid`, and the agent group it runs in. Asks the OS, so call it off
    /// async code, while the client is connected.
    pub fn of_client(pid: u32, agents: &AgentProcesses) -> Caller {
        let table = os::Table::snapshot();
        Caller {
            group: agents.session_containing(pid),
            ..Caller::walk(&table, pid)
        }
        .adopted_by(&table, std::process::id(), |p| agents.is_terminal(p))
    }

    /// Sets [`Caller::adopted`]: an agent's descendant can leave its session but never join the
    /// server's again, so a way up to the server from outside that session is not the server's.
    pub fn adopted_by(
        mut self,
        table: &impl ProcessTable,
        server: u32,
        is_terminal: impl Fn(u32) -> bool,
    ) -> Caller {
        let below = self
            .chain
            .iter()
            .position(|p| p.pid == server)
            .and_then(|i| i.checked_sub(1))
            .map(|i| self.chain[i].pid);
        self.adopted = below.is_some_and(|c| {
            !is_terminal(c)
                && matches!((table.session(c), table.session(server)), (Some(a), Some(b)) if a != b)
        });
        self
    }

    /// The agent session this caller runs under: its group's, else the nearest in its chain.
    pub fn agent_session(&self, agents: &AgentProcesses) -> Option<SessionId> {
        self.group
            .clone()
            .or_else(|| self.chain.iter().find_map(|p| agents.session_of(p.pid)))
    }
}

/// Where a socket client stands, worked out once per connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Standing {
    /// Not under any agent process: the human's CLI, a script, another app.
    Plain,
    /// Under the agent process of this session.
    Agent(SessionId),
    /// The peer's process could not be read, so it may be under an agent.
    Unknown,
}

impl Standing {
    /// A client that is gone or cannot be opened (an empty DACL) is `Unknown` (review 3, finding 3).
    pub fn of(caller: Option<&Caller>, agents: &AgentProcesses) -> Standing {
        match caller {
            None => Standing::Unknown,
            Some(c) => match c.agent_session(agents) {
                Some(s) => Standing::Agent(s),
                None if c.gone
                    || c.adopted
                    || c.chain.first().is_some_and(|p| p.started.is_none()) =>
                {
                    Standing::Unknown
                }
                None => Standing::Plain,
            },
        }
    }
}

/// The session a request speaks for, given where its sender stands, or why it is refused.
/// Plain clients pass as they are; the engine still checks any session and token they send.
pub fn check_standing(
    standing: &Standing,
    session: Option<SessionId>,
    token: Option<&str>,
) -> Result<Option<SessionId>, String> {
    const NEED: &str = "This process runs inside an agent session, so its calls must carry \
                        PABRICA_SESSION_TOKEN";
    match (standing, session, token) {
        (Standing::Plain, s, _) => Ok(s),
        (_, _, None) => Err(NEED.into()),
        (Standing::Unknown, s, Some(_)) => Ok(s),
        (Standing::Agent(a), None, Some(_)) => Ok(Some(a.clone())),
        (Standing::Agent(a), Some(s), Some(_)) if *a == s => Ok(Some(s)),
        (Standing::Agent(_), Some(_), Some(_)) => {
            Err("This process runs inside another agent session".into())
        }
    }
}

/// The peer's process id. `Ok(None)` where the OS does not say (macOS): such clients count as
/// plain, a documented gap.
// The pid is u32 on Windows but i32 on Unix.
#[allow(clippy::useless_conversion)]
pub fn peer_pid(
    conn: &impl interprocess::local_socket::traits::StreamCommon,
) -> std::io::Result<Option<u32>> {
    Ok(conn.peer_creds()?.pid().and_then(|p| u32::try_from(p).ok()))
}

/// The processes running now.
pub(crate) fn snapshot() -> impl ProcessTable {
    os::Table::snapshot()
}

#[cfg(windows)]
mod os {
    use std::collections::HashMap;

    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };

    /// Parent ids and names from one Toolhelp snapshot; start times read live.
    pub struct Table(HashMap<u32, (u32, String)>);

    impl Table {
        pub fn snapshot() -> Table {
            let mut parents = HashMap::new();
            // SAFETY: plain call; the handle is closed below.
            let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
            if snap == INVALID_HANDLE_VALUE {
                return Table(parents);
            }
            let mut e = PROCESSENTRY32W {
                dwSize: size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            // SAFETY: `snap` is a live snapshot and `e.dwSize` is set.
            let mut ok = unsafe { Process32FirstW(snap, &mut e) };
            while ok != 0 {
                let name = e.szExeFile.split(|c| *c == 0).next().unwrap_or_default();
                let name = String::from_utf16_lossy(name);
                parents.insert(e.th32ProcessID, (e.th32ParentProcessID, name));
                // SAFETY: as above.
                ok = unsafe { Process32NextW(snap, &mut e) };
            }
            // SAFETY: we opened `snap` above.
            unsafe { CloseHandle(snap) };
            Table(parents)
        }
    }

    impl super::ProcessTable for Table {
        fn parent(&self, pid: u32) -> Option<u32> {
            self.0.get(&pid).map(|p| p.0)
        }

        fn name(&self, pid: u32) -> Option<String> {
            self.0.get(&pid).map(|p| p.1.clone())
        }

        fn path(&self, pid: u32) -> Option<String> {
            // SAFETY: plain call; the handle is closed below.
            let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if h.is_null() {
                return None;
            }
            let mut buf = vec![0u16; 32 * 1024];
            let mut len = buf.len() as u32;
            // SAFETY: `h` is a live process handle and `buf` has `len` writable units.
            let ok = unsafe {
                QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len)
            };
            // SAFETY: we opened `h` above.
            unsafe { CloseHandle(h) };
            (ok != 0).then(|| String::from_utf16_lossy(&buf[..len as usize]))
        }

        /// Creation time in 100 ns ticks since 1601.
        fn started(&self, pid: u32) -> Option<u64> {
            // SAFETY: plain call; the handle is closed below.
            let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if h.is_null() {
                return None;
            }
            let zero = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            let (mut c, mut x, mut k, mut u) = (zero, zero, zero, zero);
            // SAFETY: `h` is a live process handle and all four out-pointers are valid.
            let ok = unsafe { GetProcessTimes(h, &mut c, &mut x, &mut k, &mut u) };
            // SAFETY: we opened `h` above.
            unsafe { CloseHandle(h) };
            (ok != 0).then(|| (u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime))
        }
    }
}

#[cfg(target_os = "linux")]
mod os {
    /// Reads `/proc/<pid>/stat` on demand.
    pub struct Table;

    impl Table {
        pub fn snapshot() -> Table {
            Table
        }
    }

    fn stat(pid: u32) -> Option<(u32, u64)> {
        super::parse_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
    }

    impl super::ProcessTable for Table {
        fn parent(&self, pid: u32) -> Option<u32> {
            stat(pid).map(|s| s.0)
        }

        /// Clock ticks since boot.
        fn started(&self, pid: u32) -> Option<u64> {
            stat(pid).map(|s| s.1)
        }

        fn session(&self, pid: u32) -> Option<u32> {
            super::session_of_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
        }
    }
}

/// macOS and the rest: no table, so the chain is the client alone (a documented gap).
#[cfg(not(any(windows, target_os = "linux")))]
mod os {
    pub struct Table;

    impl Table {
        pub fn snapshot() -> Table {
            Table
        }
    }

    impl super::ProcessTable for Table {
        fn parent(&self, _pid: u32) -> Option<u32> {
            None
        }

        fn started(&self, _pid: u32) -> Option<u64> {
            None
        }
    }
}

/// The session id from a `/proc/<pid>/stat` line.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn session_of_stat(line: &str) -> Option<u32> {
    // After the name: state, ppid, pgrp, session.
    let mut f = line.get(line.rfind(')')? + 1..)?.split_whitespace();
    f.nth(3)?.parse().ok()
}

/// `(ppid, starttime)` from a `/proc/<pid>/stat` line. The name may hold spaces and `)`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_stat(line: &str) -> Option<(u32, u64)> {
    let mut f = line.get(line.rfind(')')? + 1..)?.split_whitespace();
    // After the name: state, ppid, then starttime is the 20th. A zombie has exited.
    if matches!(f.next()?, "Z" | "X") {
        return None;
    }
    let ppid = f.next()?.parse().ok()?;
    let start = f.nth(17)?.parse().ok()?;
    Some((ppid, start))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// pid -> (parent, started)
    struct Fake(HashMap<u32, (u32, Option<u64>)>);

    impl Fake {
        fn new(rows: &[(u32, u32, Option<u64>)]) -> Fake {
            Fake(rows.iter().map(|&(p, pp, s)| (p, (pp, s))).collect())
        }
    }

    impl ProcessTable for Fake {
        fn parent(&self, pid: u32) -> Option<u32> {
            self.0.get(&pid).map(|r| r.0)
        }
        fn started(&self, pid: u32) -> Option<u64> {
            self.0.get(&pid).and_then(|r| r.1)
        }
    }

    fn pids(c: &Caller) -> Vec<u32> {
        c.chain.iter().map(|p| p.pid).collect()
    }

    #[test]
    fn walks_up_to_the_root() {
        // node(40) <- npm(30) <- claude(20) <- pabrica(10) <- explorer(1) <- 0
        let t = Fake::new(&[
            (40, 30, Some(400)),
            (30, 20, Some(300)),
            (20, 10, Some(200)),
            (10, 1, Some(100)),
            (1, 0, Some(1)),
        ]);
        assert_eq!(pids(&Caller::walk(&t, 40)), [40, 30, 20, 10, 1]);
    }

    #[test]
    fn a_parent_younger_than_its_child_is_a_reused_pid() {
        // 30 died; its pid now belongs to a process that started after 40.
        let t = Fake::new(&[
            (40, 30, Some(400)),
            (30, 20, Some(500)),
            (20, 10, Some(200)),
        ]);
        assert_eq!(pids(&Caller::walk(&t, 40)), [40]);
    }

    #[test]
    fn an_unknown_start_is_skipped_but_checked_against_the_last_known() {
        // 30 cannot be opened; 20 started after 40, so it is not 30's real parent.
        let t = Fake::new(&[(40, 30, Some(400)), (30, 20, None), (20, 10, Some(450))]);
        assert_eq!(pids(&Caller::walk(&t, 40)), [40, 30]);
        let t = Fake::new(&[(40, 30, Some(400)), (30, 20, None), (20, 10, Some(150))]);
        assert_eq!(pids(&Caller::walk(&t, 40)), [40, 30, 20, 10]);
    }

    #[test]
    fn loops_and_missing_parents_end_the_walk() {
        let t = Fake::new(&[(5, 6, None), (6, 5, None)]);
        assert_eq!(pids(&Caller::walk(&t, 5)), [5, 6]);
        assert_eq!(pids(&Caller::walk(&Fake::new(&[]), 9)), [9]);
    }

    #[test]
    fn finds_the_nearest_agent_session() {
        let t = Fake::new(&[(40, 30, Some(4)), (30, 20, Some(3)), (20, 10, Some(2))]);
        let c = Caller::walk(&t, 40);
        let agents = AgentProcesses::default();
        assert_eq!(Standing::of(Some(&c), &agents), Standing::Plain);
        agents.insert("ses_a".into(), 20);
        assert_eq!(
            Standing::of(Some(&c), &agents),
            Standing::Agent("ses_a".into())
        );
        assert_eq!(Standing::of(None, &agents), Standing::Unknown);
    }

    #[test]
    fn a_client_that_is_gone_or_cannot_be_opened_is_unknown() {
        let agents = AgentProcesses::default();
        agents.insert("ses_a".into(), 20);
        // No start time: the process exited, or it denies being opened.
        let gone = Caller::walk(&Fake::new(&[(40, 30, None)]), 40);
        assert_eq!(Standing::of(Some(&gone), &agents), Standing::Unknown);
        assert!(check_standing(&Standing::Unknown, None, None).is_err());
        // Exited, so not in the live table, though a handle still opens it.
        let exited = Caller::walk(&Fake::new(&[]), 40);
        assert!(exited.gone);
        assert_eq!(Standing::of(Some(&exited), &agents), Standing::Unknown);
    }

    /// A [`Fake`] with Linux session ids.
    struct Sessions(Fake, HashMap<u32, u32>);

    impl ProcessTable for Sessions {
        fn parent(&self, pid: u32) -> Option<u32> {
            self.0.parent(pid)
        }
        fn started(&self, pid: u32) -> Option<u64> {
            self.0.started(pid)
        }
        fn session(&self, pid: u32) -> Option<u32> {
            self.1.get(&pid).copied()
        }
    }

    #[test]
    fn an_orphan_that_reaches_the_server_from_outside_its_session_is_unknown() {
        // pabrica(10, session 1) is a subreaper. 40 left agent 20's session with setsid and was
        // adopted when its parent exited; 50 is pabrica's own child (git); 60 is its terminal.
        let t = Sessions(
            Fake::new(&[
                (40, 10, Some(400)),
                (20, 10, Some(200)),
                (50, 10, Some(500)),
                (61, 60, Some(610)),
                (60, 10, Some(600)),
                (10, 1, Some(100)),
            ]),
            HashMap::from([(40, 40), (20, 20), (50, 1), (61, 60), (60, 60), (10, 1)]),
        );
        let agents = AgentProcesses::default();
        agents.insert("ses_a".into(), 20);
        agents.insert_terminal(60);
        let of = |pid| {
            let c = Caller::walk(&t, pid).adopted_by(&t, 10, |p| agents.is_terminal(p));
            Standing::of(Some(&c), &agents)
        };
        assert_eq!(of(40), Standing::Unknown);
        assert_eq!(of(50), Standing::Plain);
        assert_eq!(of(61), Standing::Plain);
        assert_eq!(of(20), Standing::Agent("ses_a".into()));
        // The server itself, and a table without sessions (Windows, macOS), are never adopted.
        assert_eq!(of(10), Standing::Plain);
        let c = Caller::walk(&t.0, 40).adopted_by(&t.0, 10, |_| false);
        assert!(!c.adopted);
    }

    #[test]
    fn the_agent_group_counts_even_when_the_chain_is_broken() {
        // The client's parent exited (a Git Bash fork), so the walk stops at the client.
        let c = Caller {
            group: Some("ses_job".into()),
            ..Caller::walk(&Fake::new(&[(40, 30, Some(4))]), 40)
        };
        let agents = AgentProcesses::default();
        agents.insert("ses_job".into(), 20);
        assert_eq!(
            Standing::of(Some(&c), &agents),
            Standing::Agent("ses_job".into())
        );
    }

    #[test]
    fn under_an_agent_a_call_needs_that_agents_token() {
        let a = Standing::Agent("ses_a".into());
        let s = |x: &str| Some(SessionId::from(x));
        assert!(check_standing(&a, None, None).is_err());
        assert!(check_standing(&a, s("ses_a"), None).is_err());
        assert_eq!(check_standing(&a, None, Some("t")), Ok(s("ses_a")));
        assert_eq!(check_standing(&a, s("ses_a"), Some("t")), Ok(s("ses_a")));
        assert!(check_standing(&a, s("ses_b"), Some("t")).is_err());

        assert!(check_standing(&Standing::Unknown, None, None).is_err());
        assert_eq!(
            check_standing(&Standing::Unknown, s("ses_b"), Some("t")),
            Ok(s("ses_b"))
        );
        assert_eq!(check_standing(&Standing::Plain, None, None), Ok(None));
        assert_eq!(
            check_standing(&Standing::Plain, s("ses_b"), None),
            Ok(s("ses_b"))
        );
    }

    #[test]
    fn parses_proc_stat_with_a_tricky_name() {
        let line = "1234 (a b) c) S 77 1234 1234 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 1 0 987654 \
                    1000 100 18446744073709551615";
        assert_eq!(parse_stat(line), Some((77, 987654)));
        assert_eq!(session_of_stat(line), Some(1234));
        assert_eq!(parse_stat("garbage"), None);
        assert_eq!(parse_stat(&line.replace(") S ", ") Z ")), None, "a zombie");
    }

    #[cfg(windows)]
    #[test]
    fn my_own_chain_starts_with_me_and_reaches_my_parent() {
        let c = Caller::of_pid(std::process::id());
        assert_eq!(c.chain[0].pid, std::process::id());
        assert!(c.chain[0].started.is_some());
        assert!(c.chain.len() >= 2, "{c:?}");
    }
}
