//! Who is behind a connection to the extension endpoint: the browser, or an agent on this PC that
//! found the secret.

use std::net::SocketAddr;

use pabrica_core::AgentProcesses;

use crate::{Caller, ProcessTable, Standing};

/// Agents someone may run outside pabrica, which has no record of them.
const AGENT_PROGRAMS: [&str; 5] = ["claude", "codex", "copilot", "gemini", "opencode"];

const AGENT: &str = "An AI agent may not use the browser extension's endpoint. If this is your \
                     browser, an agent started it: close all its windows and open it yourself";
/// The browsers the extension is for.
const BROWSERS: [&str; 2] = ["msedge.exe", "chrome.exe"];
const NOT_BROWSER: &str =
    "Only the installed Edge and Chrome may use the browser extension's endpoint. This call came";
const UNKNOWN: &str = "pabrica cannot tell which program is calling, so it refuses";

/// Refuses a connection made by an agent, by a program an agent started, or by anything but a
/// browser. `client` gives the connection's process, `table` the processes running now and
/// `browsers` the paths of the installed browsers; `server` is pabrica itself.
pub fn check_client<T: ProcessTable>(
    client: impl Fn() -> Option<u32>,
    table: impl FnOnce() -> T,
    agents: &AgentProcesses,
    browsers: &[String],
    server: u32,
) -> Result<(), String> {
    let pid = client().ok_or(UNKNOWN)?;
    let table = table();
    let mut caller = Caller::walk(&table, pid);
    caller.group = agents.session_containing(pid);
    let path = table.path(pid);
    // Still its connection, so the pid was not reused meanwhile.
    if client() != Some(pid) {
        return Err(UNKNOWN.into());
    }
    // A browser pabrica opened is mine, whoever started pabrica.
    if let Some(i) = caller.chain.iter().position(|p| p.pid == server) {
        caller.chain.truncate(i.max(1));
    }
    let agent = (caller.chain.iter()).any(|p| {
        let name = table.name(p.pid).unwrap_or_default().to_lowercase();
        AGENT_PROGRAMS.contains(&name.trim_end_matches(".exe"))
    });
    let installed = (path.iter()).any(|p| {
        browsers
            .iter()
            .any(|b| b.to_lowercase() == p.to_lowercase())
    });
    match Standing::of(Some(&caller), agents) {
        Standing::Agent(_) => Err(AGENT.into()),
        _ if agent => Err(AGENT.into()),
        Standing::Unknown => Err(UNKNOWN.into()),
        // Git Bash ends the parent of what it runs, so an agent's curl can look like mine.
        Standing::Plain if !installed => {
            let name = table.name(pid).unwrap_or_default();
            let path = path.unwrap_or_else(|| "pabrica cannot read its path".into());
            Err(format!("{NOT_BROWSER} from {name} ({path})"))
        }
        Standing::Plain => Ok(()),
    }
}

/// [`check_client`] for a live connection. Asks the OS, so call it off async code. Only Windows
/// says whose connection it is; elsewhere every client passes, as chat.md says.
pub fn check_connection(client: SocketAddr, server: SocketAddr) -> Result<(), String> {
    if cfg!(not(windows)) {
        return Ok(());
    }
    check_client(
        || os::owner(client, server),
        crate::ancestry::snapshot,
        &AgentProcesses::shared(),
        &BROWSERS
            .iter()
            .flat_map(|b| os::installed(b))
            .collect::<Vec<_>>(),
        std::process::id(),
    )
}

#[cfg(not(windows))]
mod os {
    pub fn installed(_: &str) -> Vec<String> {
        Vec::new()
    }

    pub fn owner(_: std::net::SocketAddr, _: std::net::SocketAddr) -> Option<u32> {
        None
    }
}

#[cfg(windows)]
mod os {
    use std::ffi::c_void;
    use std::net::{Ipv4Addr, SocketAddr};

    // Declared here because windows-sys has it behind a feature nothing else in pabrica needs.
    #[link(name = "iphlpapi")]
    unsafe extern "system" {
        fn GetExtendedTcpTable(
            table: *mut c_void,
            size: *mut u32,
            order: i32,
            family: u32,
            class: i32,
            reserved: u32,
        ) -> u32;
    }
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            key: isize,
            subkey: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            size: *mut u32,
        ) -> u32;
    }
    /// `HKEY_LOCAL_MACHINE` and `HKEY_CURRENT_USER`: installed for everyone, or for me.
    const ROOTS: [isize; 2] = [
        0x8000_0002_u32 as i32 as isize,
        0x8000_0001_u32 as i32 as isize,
    ];
    const RRF_RT_REG_SZ: u32 = 2;

    /// The full paths Windows has for `program` under App Paths.
    pub fn installed(program: &str) -> Vec<String> {
        let key = format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{program}");
        let key: Vec<u16> = key.encode_utf16().chain([0]).collect();
        let read = |root| {
            let mut buf = vec![0u16; 32 * 1024];
            let mut size = (buf.len() * 2) as u32;
            // SAFETY: `key` ends in a zero, a null value name is the default value, and `buf` has
            // `size` writable bytes.
            let r = unsafe {
                RegGetValueW(
                    root,
                    key.as_ptr(),
                    std::ptr::null(),
                    RRF_RT_REG_SZ,
                    std::ptr::null_mut(),
                    buf.as_mut_ptr().cast(),
                    &mut size,
                )
            };
            let path = String::from_utf16_lossy(buf.split(|c| *c == 0).next()?);
            let path = path.trim_matches('"');
            (r == 0 && !path.is_empty()).then(|| path.to_owned())
        };
        ROOTS.into_iter().filter_map(read).collect()
    }

    const AF_INET: u32 = 2;
    const TCP_TABLE_OWNER_PID_CONNECTIONS: i32 = 4;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    /// `MIB_TCPROW_OWNER_PID`: state, local address and port, remote address and port, pid.
    const ROW: usize = 6;

    /// The process that holds the `client` end of a connection to `server`.
    pub fn owner(client: SocketAddr, server: SocketAddr) -> Option<u32> {
        let table = table()?;
        let count = *table.first()? as usize;
        // Both are in network byte order; a port takes the low 16 bits.
        let addr = |ip: u32, port: u32| {
            SocketAddr::from((Ipv4Addr::from(ip.to_ne_bytes()), u16::from_be(port as u16)))
        };
        table[1..]
            .as_chunks::<ROW>()
            .0
            .iter()
            .take(count)
            .find(|r| addr(r[1], r[2]) == client && addr(r[3], r[4]) == server)
            .map(|r| r[5])
            .filter(|pid| *pid != 0)
    }

    fn table() -> Option<Vec<u32>> {
        let mut size = 64 * 1024u32;
        // The table can grow between two calls.
        for _ in 0..5 {
            let mut buf = vec![0u32; (size as usize).div_ceil(4)];
            size = (buf.len() * 4) as u32;
            // SAFETY: `buf` has `size` writable bytes, aligned for the table's u32 fields.
            let r = unsafe {
                GetExtendedTcpTable(
                    buf.as_mut_ptr().cast(),
                    &mut size,
                    0,
                    AF_INET,
                    TCP_TABLE_OWNER_PID_CONNECTIONS,
                    0,
                )
            };
            match r {
                0 => return Some(buf),
                ERROR_INSUFFICIENT_BUFFER => {}
                _ => return None,
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    const PABRICA: u32 = 10;

    /// pid, parent, started, name
    type Row = (u32, u32, Option<u64>, &'static str);

    struct Fake(Vec<Row>);

    impl Fake {
        fn row(&self, pid: u32) -> Option<&Row> {
            self.0.iter().find(|r| r.0 == pid)
        }
    }

    impl ProcessTable for Fake {
        fn parent(&self, pid: u32) -> Option<u32> {
            self.row(pid).map(|r| r.1)
        }
        fn started(&self, pid: u32) -> Option<u64> {
            self.row(pid).and_then(|r| r.2)
        }
        fn name(&self, pid: u32) -> Option<String> {
            self.row(pid).map(|r| r.3.to_owned())
        }
        /// 70 is a copy, and the path of 80 cannot be read.
        fn path(&self, pid: u32) -> Option<String> {
            let dir = if pid == 70 { "Temp" } else { "Apps" };
            let name = self.name(pid).filter(|_| pid != 80)?;
            Some(format!(r"C:\{dir}\{name}"))
        }
    }

    /// Explorer, my browser with its network process, and pabrica started by an agent.
    fn pc(more: &[Row]) -> Fake {
        let mut rows = more.to_vec();
        rows.extend([
            (1, 0, Some(1), "explorer.exe"),
            (5, 1, Some(5), "Claude.exe"),
            (6, 5, Some(6), "bash.exe"),
            (PABRICA, 6, Some(10), "pabrica.exe"),
            (20, 1, Some(20), "msedge.exe"),
            (21, 20, Some(21), "msedge.exe"),
        ]);
        Fake(rows)
    }

    fn installed() -> [String; 2] {
        [r"c:\apps\MSEDGE.exe", r"C:\Apps\chrome.exe"].map(Into::into)
    }

    fn check(pid: u32, table: Fake, agents: &AgentProcesses) -> Result<(), String> {
        check_client(|| Some(pid), || table, agents, &installed(), PABRICA)
    }

    fn refused(why: &str) -> Result<(), String> {
        Err(why.into())
    }

    #[test]
    fn a_program_with_a_browsers_name_in_another_folder_is_refused() {
        let agents = AgentProcesses::default();
        let copy = [(70, 1, Some(70), "msedge.exe")];
        let why = check(70, pc(&copy), &agents).unwrap_err();
        assert!(
            why.ends_with(r"from msedge.exe (C:\Temp\msedge.exe)"),
            "{why}"
        );
        let hidden = [(80, 1, Some(80), "chrome.exe")];
        let why = check(80, pc(&hidden), &agents).unwrap_err();
        assert!(
            why.ends_with("from chrome.exe (pabrica cannot read its path)"),
            "{why}"
        );
    }

    #[test]
    fn the_browser_passes_however_pabrica_was_started() {
        let agents = AgentProcesses::default();
        agents.insert("ses_a".into(), 30);
        assert_eq!(check(21, pc(&[]), &agents), Ok(()));
        // Chrome was not open, so a link in pabrica started it.
        let mine = [
            (40, PABRICA, Some(40), "chrome.exe"),
            (41, 40, Some(41), "chrome.exe"),
        ];
        assert_eq!(check(41, pc(&mine), &agents), Ok(()));
        // pabrica restarted since, so its old pid is gone, or is an agent's now.
        let old = (40, 9, Some(40), "chrome.exe");
        assert_eq!(check(40, pc(&[old]), &agents), Ok(()));
        let reused = [old, (9, 5, Some(90), "claude.exe")];
        assert_eq!(check(40, pc(&reused), &agents), Ok(()));
    }

    #[test]
    fn an_agent_and_what_it_starts_are_refused() {
        let agents = AgentProcesses::default();
        // One pabrica did not start.
        assert_eq!(check(5, pc(&[]), &agents), refused(AGENT));
        for name in ["curl.exe", "msedge.exe"] {
            let started = [(50, 6, Some(50), name)];
            assert_eq!(check(50, pc(&started), &agents), refused(AGENT), "{name}");
        }
        // One it did, under a name it does not know.
        agents.insert("ses_a".into(), 30);
        let own = [
            (30, PABRICA, Some(30), "node.exe"),
            (31, 30, Some(31), "curl.exe"),
        ];
        assert_eq!(check(31, pc(&own), &agents), refused(AGENT));
        assert_eq!(check(30, pc(&own), &agents), refused(AGENT));
        // Started by me in a terminal in pabrica.
        let typed = [
            (60, PABRICA, Some(60), "pwsh.exe"),
            (61, 60, Some(61), "claude.exe"),
            (62, 61, Some(62), "curl.exe"),
        ];
        assert_eq!(check(62, pc(&typed), &agents), refused(AGENT));
    }

    /// Git Bash ends the parent of a program it runs, so nothing leads from Claude's curl to Claude.
    #[test]
    fn only_a_browser_passes_when_no_agent_is_found() {
        let agents = AgentProcesses::default();
        let lost = [(50, 49, Some(50), "curl.exe")];
        let mine = [(60, 1, Some(60), "pwsh.exe")];
        for why in [check(50, pc(&lost), &agents), check(60, pc(&mine), &agents)] {
            assert!(why.unwrap_err().starts_with(NOT_BROWSER));
        }
    }

    #[derive(Debug)]
    struct Group(u32);

    impl pabrica_core::ProcessGroup for Group {
        fn contains(&self, pid: u32) -> bool {
            pid == self.0
        }
    }

    #[test]
    fn an_agents_group_counts_when_the_parent_has_exited() {
        let agents = AgentProcesses::default();
        agents.insert_in("ses_a".into(), 30, Some(std::sync::Arc::new(Group(50))));
        let curl = [(50, 49, Some(50), "curl.exe")];
        assert_eq!(check(50, pc(&curl), &agents), refused(AGENT));
    }

    #[test]
    fn a_client_that_cannot_be_found_is_refused() {
        let agents = AgentProcesses::default();
        assert_eq!(
            check_client(|| None, || pc(&[]), &agents, &installed(), PABRICA),
            refused(UNKNOWN)
        );
        assert_eq!(
            check(99, pc(&[]), &agents),
            refused(UNKNOWN),
            "it has exited"
        );
        let hidden = [(50, 1, None, "curl.exe")];
        assert_eq!(check(50, pc(&hidden), &agents), refused(UNKNOWN));
        // It exited while we looked, so pid 21 may be another process by now.
        let first = Cell::new(true);
        let owner = || first.replace(false).then_some(21);
        assert_eq!(
            check_client(owner, || pc(&[]), &agents, &installed(), PABRICA),
            refused(UNKNOWN)
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_says_whose_connection_it_is() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let server = l.local_addr().unwrap();
        let c = std::net::TcpStream::connect(server).unwrap();
        let client = c.local_addr().unwrap();
        assert_eq!(os::owner(client, server), Some(std::process::id()));
        assert_eq!(os::owner(server, server), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_gives_the_path_of_a_program() {
        let me = std::env::current_exe().unwrap();
        let got = crate::ancestry::snapshot()
            .path(std::process::id())
            .unwrap();
        assert_eq!(got.to_lowercase(), me.to_string_lossy().to_lowercase());
        assert!(os::installed("no such program.exe").is_empty());
    }

    /// Edge started by this process, as a link in pabrica starts it.
    #[cfg(windows)]
    #[test]
    #[ignore = "starts Edge"]
    fn edge_opened_by_pabrica_passes() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let server = l.local_addr().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut edge = std::process::Command::new(
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        )
        .args(["--headless", "--no-first-run"])
        .arg(format!("--user-data-dir={}", dir.path().display()))
        .arg(format!("http://{server}/"))
        .spawn()
        .unwrap();
        let (_conn, client) = l.accept().unwrap();
        let owner = os::owner(client, server);
        let got = check_connection(client, server);
        let _ = edge.kill();
        let _ = edge.wait();
        assert_ne!(owner, Some(std::process::id()), "Edge made the call");
        assert_eq!(got, Ok(()));
    }
}
