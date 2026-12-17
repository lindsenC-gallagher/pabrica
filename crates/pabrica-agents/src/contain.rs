//! Puts each agent process in a group that everything it starts stays in: a job object on
//! Windows, a session of its own on Linux. The API server asks the group who is calling, because
//! the parent chain breaks when an in-between process exits (Git Bash forks, see
//! `agents-claude.md`).

use std::io;
use std::sync::Arc;

use pabrica_core::ProcessGroup;

/// Sets `cmd` up to be contained by [`contain`]. On Windows the process starts suspended, with
/// no console window; on Linux it leads a new session, on macOS a new process group.
pub fn prepare_contained(cmd: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // Out of pabrica's session, so nothing it starts can join pabrica's session again.
        // SAFETY: `setsid` is async-signal-safe and touches no memory.
        unsafe {
            cmd.pre_exec(|| match libc::setsid() {
                -1 => Err(io::Error::last_os_error()),
                _ => Ok(()),
            });
        }
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
}

/// Puts process `pid`, just spawned from a [`prepare_contained`] command, in its own group. On
/// Windows it stays suspended until [`resume`], so it can be registered first (review 3,
/// finding 9). An error means no group could be made: kill the process, since an agent without
/// one is held only by the parent walk (finding 8).
pub fn contain(pid: u32) -> io::Result<Option<Arc<dyn ProcessGroup>>> {
    imp::contain(pid)
}

/// Lets a [`contain`]ed process run. On an error the caller must kill it.
pub fn resume(pid: u32) -> io::Result<()> {
    imp::resume(pid)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::mem::offset_of;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation, QueryInformationJobObject,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, OpenThread, PROCESS_SET_QUOTA, PROCESS_TERMINATE, ResumeThread,
        THREAD_SUSPEND_RESUME,
    };

    /// A job object. Closing the last handle kills every process still in it.
    #[derive(Debug)]
    pub struct Job(HANDLE);

    // SAFETY: a job handle may be used and closed from any thread.
    unsafe impl Send for Job {}
    // SAFETY: as above; the handle is only read after creation.
    unsafe impl Sync for Job {}

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: we own the handle.
            unsafe { CloseHandle(self.0) };
        }
    }

    struct Handle(HANDLE);

    impl Handle {
        fn process(access: u32, pid: u32) -> io::Result<Handle> {
            // SAFETY: plain call; the handle is closed on drop.
            let h = unsafe { OpenProcess(access, 0, pid) };
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Handle(h))
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: we opened it.
            unsafe { CloseHandle(self.0) };
        }
    }

    impl Job {
        pub fn new() -> io::Result<Job> {
            // SAFETY: no name and default security; the handle is owned by the result.
            let h = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Job(h);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: `info` is the struct this class expects and lives across the call.
            let ok = unsafe {
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }

        fn assign(&self, pid: u32) -> io::Result<()> {
            let p = Handle::process(PROCESS_SET_QUOTA | PROCESS_TERMINATE, pid)?;
            // SAFETY: both handles are live.
            if unsafe { AssignProcessToJobObject(self.0, p.0) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }

    impl Job {
        /// The ids of every process in the job, read from the job itself.
        fn pids(&self) -> Vec<u32> {
            let head =
                offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList) / size_of::<usize>();
            let mut room = 64;
            loop {
                // `usize` words, so the list is aligned like the struct.
                let mut buf = vec![0usize; head + room];
                // SAFETY: `buf` is writable for the length given and outlives the call.
                let ok = unsafe {
                    QueryInformationJobObject(
                        self.0,
                        JobObjectBasicProcessIdList,
                        buf.as_mut_ptr().cast(),
                        (buf.len() * size_of::<usize>()) as u32,
                        std::ptr::null_mut(),
                    )
                };
                // SAFETY: `buf` starts with the struct's two counts.
                let list = unsafe { &*buf.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>() };
                let (all, listed) = (
                    list.NumberOfAssignedProcesses as usize,
                    (list.NumberOfProcessIdsInList as usize).min(room),
                );
                if ok == 0 && (all <= room || room >= 1 << 16) {
                    return Vec::new();
                }
                if all > room && room < 1 << 16 {
                    room = all + 16;
                    continue;
                }
                return buf[head..head + listed].iter().map(|p| *p as u32).collect();
            }
        }
    }

    impl ProcessGroup for Job {
        /// Asks the job, so the client process never has to be opened (review 3, finding 3).
        fn contains(&self, pid: u32) -> bool {
            self.pids().contains(&pid)
        }
    }

    /// Resumes every thread of a suspended process. A new process has just its main thread.
    pub fn resume(pid: u32) -> io::Result<()> {
        // SAFETY: plain call; the handle is closed below.
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snap == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let snap = Handle(snap);
        let mut e = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut resumed = 0;
        // SAFETY: `snap` is a live snapshot and `e.dwSize` is set.
        let mut ok = unsafe { Thread32First(snap.0, &mut e) };
        while ok != 0 {
            if e.th32OwnerProcessID == pid {
                // SAFETY: plain call; the handle is closed by `Handle`.
                let t = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, e.th32ThreadID) };
                if !t.is_null() {
                    let t = Handle(t);
                    // SAFETY: `t` is a live thread handle.
                    if unsafe { ResumeThread(t.0) } != u32::MAX {
                        resumed += 1;
                    }
                }
            }
            // SAFETY: as above.
            ok = unsafe { Thread32Next(snap.0, &mut e) };
        }
        if resumed == 0 {
            return Err(io::Error::other(format!(
                "no thread of process {pid} resumed"
            )));
        }
        Ok(())
    }

    pub fn contain(pid: u32) -> io::Result<Option<Arc<dyn ProcessGroup>>> {
        // Assigned while suspended, so nothing it starts can escape the job.
        let job = Job::new()?;
        job.assign(pid)?;
        Ok(Some(Arc::new(job)))
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use std::time::{Duration, Instant};

    use pabrica_core::AgentProcesses;

    /// An agent's session (it leads one, see [`prepare_contained`]) and the id it was started
    /// for. Dropping the last handle ends whatever the session left running.
    #[derive(Debug)]
    pub struct Tree {
        root: Stat,
        marker: Option<String>,
    }

    impl ProcessGroup for Tree {
        /// Its session or group, or an inherited `PABRICA_SESSION_ID` of this session. The id is
        /// forgeable, so it only ever ties a process to a session, never frees one.
        fn contains(&self, pid: u32) -> bool {
            read_stat(pid).is_some_and(|s| s.sid == self.root.pid || s.pgrp == self.root.pid)
                || self.marker.is_some() && marker_of(pid) == self.marker
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            end_tree(self.root, self.marker.take());
        }
    }

    pub fn contain(pid: u32) -> io::Result<Option<Arc<dyn ProcessGroup>>> {
        become_subreaper();
        let root = read_stat(pid).ok_or_else(|| io::Error::other(format!("no process {pid}")))?;
        Ok(Some(Arc::new(Tree {
            root,
            marker: marker_of(pid),
        })))
    }

    /// Unix processes are not started suspended.
    pub fn resume(_pid: u32) -> io::Result<()> {
        Ok(())
    }

    /// Orphans of agents come to pabrica instead of init, so their parent walk ends here, and
    /// their exit can be reaped here.
    fn become_subreaper() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            // SAFETY: plain call with integer arguments.
            if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } != 0 {
                tracing::warn!(
                    "could not become a child subreaper: {}",
                    io::Error::last_os_error()
                );
            }
        });
    }

    fn read_stat(pid: u32) -> Option<Stat> {
        parse_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
    }

    fn marker_of(pid: u32) -> Option<String> {
        let env = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
        env.split(|b| *b == 0).find_map(|kv| {
            kv.strip_prefix(b"PABRICA_SESSION_ID=")
                .map(|v| String::from_utf8_lossy(v).into_owned())
        })
    }

    fn scan() -> Vec<Stat> {
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        dir.filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
            .filter_map(read_stat)
            .collect()
    }

    /// Sends `sig` to `p` unless its pid now names another process.
    fn signal(p: &Stat, sig: i32) {
        if read_stat(p.pid).is_some_and(|s| s.start == p.start && !s.zombie)
            && let Ok(pid) = i32::try_from(p.pid)
        {
            // SAFETY: plain call; the pid was checked just above.
            unsafe { libc::kill(pid, sig) };
        }
    }

    /// Reaps `pid` if it is my exited child. Never called for the agent, which tokio waits on.
    fn reap(pid: u32) {
        if let Ok(pid) = i32::try_from(pid) {
            let mut status = 0;
            // SAFETY: `status` is a valid out-pointer for the call.
            unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        }
    }

    /// SIGTERM to what the session left, SIGKILL to what stays, then reaps those that came to me.
    fn end_tree(root: Stat, marker: Option<String>) {
        let me = std::process::id();
        let terminals = AgentProcesses::shared();
        let targets = leftovers(&scan(), root, me, |pid| {
            marker.is_some() && !terminals.is_terminal(pid) && marker_of(pid) == marker
        });
        for t in &targets {
            signal(t, libc::SIGTERM);
        }
        let work = move || {
            let alive = |ts: &[Stat]| {
                ts.iter()
                    .filter(|t| read_stat(t.pid).is_some_and(|s| s.start == t.start && !s.zombie))
                    .count()
            };
            let deadline = Instant::now() + Duration::from_secs(2);
            while alive(&targets) > 0 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
            for t in &targets {
                signal(t, libc::SIGKILL);
            }
            // Killed parents hand their children to me, so sweep a few times.
            for _ in 0..20 {
                let table = scan();
                let mine: Vec<u32> = table
                    .iter()
                    .filter(|s| s.zombie && s.ppid == me && s.pid != root.pid)
                    .filter(|s| targets.iter().any(|t| t.pid == s.pid && t.start == s.start))
                    .map(|s| s.pid)
                    .chain(adopted_zombies(&table, me))
                    .collect();
                mine.iter().for_each(|p| reap(*p));
                if mine.is_empty() && alive(&targets) == 0 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        // A drop may run on an async worker: wait for the grace period elsewhere.
        if let Err(e) = std::thread::Builder::new()
            .name("pabrica-end-tree".into())
            .spawn(work)
        {
            tracing::warn!("could not wait for an agent's leftovers to exit: {e}");
        }
    }
}

/// macOS and the rest: no group check, only the parent walk, and no cleanup (a documented gap).
#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::*;

    pub fn contain(_pid: u32) -> io::Result<Option<Arc<dyn ProcessGroup>>> {
        Ok(None)
    }

    pub fn resume(_pid: u32) -> io::Result<()> {
        Ok(())
    }
}

/// One row of `/proc/<pid>/stat`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct Stat {
    pid: u32,
    ppid: u32,
    pgrp: u32,
    sid: u32,
    /// Clock ticks since boot: tells a reused pid apart.
    start: u64,
    zombie: bool,
}

/// Parses a `/proc/<pid>/stat` line. The name may hold spaces and `)`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_stat(line: &str) -> Option<Stat> {
    let (head, tail) = line.split_at(line.rfind(')')?);
    let pid = head.split_whitespace().next()?.parse().ok()?;
    // After the name: state, ppid, pgrp, session, then starttime is the 20th.
    let f: Vec<&str> = tail[1..].split_whitespace().collect();
    Some(Stat {
        pid,
        zombie: matches!(*f.first()?, "Z" | "X"),
        ppid: f.get(1)?.parse().ok()?,
        pgrp: f.get(2)?.parse().ok()?,
        sid: f.get(3)?.parse().ok()?,
        start: f.get(19)?.parse().ok()?,
    })
}

/// What an agent's session left running: its session and group, the orphans I adopted that carry
/// its id (`marked`), and everything below those. Never me or a process of my own session.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn leftovers(table: &[Stat], root: Stat, me: u32, marked: impl Fn(u32) -> bool) -> Vec<Stat> {
    let my_sid = table.iter().find(|s| s.pid == me).map(|s| s.sid);
    let mine = |s: &Stat| s.pid == me || Some(s.sid) == my_sid;
    let mut out: Vec<Stat> = table
        .iter()
        .filter(|s| !mine(s))
        .filter(|s| {
            *s == &root || s.sid == root.pid || s.pgrp == root.pid || s.ppid == me && marked(s.pid)
        })
        .copied()
        .collect();
    loop {
        let more: Vec<Stat> = table
            .iter()
            .filter(|s| !mine(s) && !out.contains(s) && out.iter().any(|o| o.pid == s.ppid))
            .copied()
            .collect();
        if more.is_empty() {
            return out;
        }
        out.extend(more);
    }
}

/// Exited orphans I adopted from agents: outside my session and not leading one. My own children
/// (tokio's, a PTY's, the agents themselves) are in my session or lead their own, so their
/// waiters keep them.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn adopted_zombies(table: &[Stat], me: u32) -> Vec<u32> {
    let Some(my_sid) = table.iter().find(|s| s.pid == me).map(|s| s.sid) else {
        return Vec::new();
    };
    table
        .iter()
        .filter(|s| s.zombie && s.ppid == me && s.sid != my_sid && s.pid != s.sid)
        .map(|s| s.pid)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(pid: u32, ppid: u32, pgrp: u32, sid: u32) -> Stat {
        Stat {
            pid,
            ppid,
            pgrp,
            sid,
            start: u64::from(pid),
            zombie: false,
        }
    }

    #[test]
    fn parses_proc_stat_with_a_tricky_name() {
        let line = "1234 (a b) c) S 77 900 901 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 1 0 987654 1";
        let s = parse_stat(line).unwrap();
        assert_eq!((s.pid, s.ppid, s.pgrp, s.sid), (1234, 77, 900, 901));
        assert_eq!((s.start, s.zombie), (987654, false));
        assert!(parse_stat(&line.replace(") S ", ") Z ")).unwrap().zombie);
        assert_eq!(parse_stat("garbage"), None);
    }

    #[test]
    fn a_session_leaves_its_tree_and_its_marked_orphans_behind() {
        // pabrica(10, session 1) runs agent 20 (session 20) and a terminal 60 (session 60).
        let me = 10;
        let table = [
            st(1, 0, 1, 1),
            st(10, 1, 10, 1),
            st(20, 10, 20, 20),
            st(21, 20, 21, 20), // moved to its own group, still in the session
            st(30, 10, 30, 30), // setsid + double fork, adopted by me, carries the id
            st(31, 30, 30, 30),
            st(40, 10, 40, 40), // the same, with a cleared environment: a gap
            st(50, 10, 10, 1),  // my own child, e.g. git
            st(60, 10, 60, 60),
            st(61, 60, 61, 60),
        ];
        let marked = |pid| pid == 30 || pid == 60;
        let mut got: Vec<u32> = leftovers(&table, table[2], me, |p| marked(p) && p != 60)
            .iter()
            .map(|s| s.pid)
            .collect();
        got.sort();
        assert_eq!(got, [20, 21, 30, 31]);
    }

    #[test]
    fn only_adopted_orphans_are_reaped_by_me() {
        let z = |s: Stat| Stat { zombie: true, ..s };
        let table = [
            st(10, 1, 10, 1),
            z(st(20, 10, 20, 20)), // an agent: tokio waits on it
            z(st(31, 10, 30, 30)), // adopted from an agent
            z(st(50, 10, 10, 1)),  // my own child: its Child waits on it
            z(st(61, 60, 60, 60)), // not mine to reap
        ];
        assert_eq!(adopted_zombies(&table, 10), [31]);
        assert!(adopted_zombies(&table, 99).is_empty());
    }

    /// Starts `cmd` contained, as the launcher does.
    #[cfg(any(windows, target_os = "linux"))]
    fn spawn(mut cmd: std::process::Command) -> (std::process::Child, Arc<dyn ProcessGroup>) {
        prepare_contained(&mut cmd);
        let child = cmd.spawn().unwrap();
        let group = contain(child.id()).unwrap().expect("a group on this OS");
        resume(child.id()).unwrap();
        (child, group)
    }
    #[cfg(windows)]
    #[test]
    fn a_contained_process_waits_for_resume_and_a_missing_job_fails() {
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/C", "exit 0"]);
        prepare_contained(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let job = contain(child.id()).unwrap().expect("a job");
        // Still suspended: there is time to register it before it can start anything.
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(child.try_wait().unwrap().is_none());
        assert!(job.contains(child.id()));
        resume(child.id()).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(0));
        // No process, no job: the launcher refuses to start the agent.
        assert!(contain(u32::MAX - 2).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_contained_process_runs_in_its_job_and_dies_with_it() {
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/C", "ping -n 30 127.0.0.1 >NUL"]);
        let (mut child, job) = spawn(cmd);
        assert!(job.contains(child.id()));
        assert!(!job.contains(std::process::id()));
        // The job resumed it: it is running, not stuck suspended.
        assert!(child.try_wait().unwrap().is_none());
        drop(job);
        let started = std::time::Instant::now();
        child.wait().unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_contained_process_leads_its_own_group() {
        let mut cmd = std::process::Command::new("sleep");
        cmd.arg("5");
        let (mut child, group) = spawn(cmd);
        assert!(group.contains(child.id()));
        assert!(!group.contains(std::process::id()));
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
