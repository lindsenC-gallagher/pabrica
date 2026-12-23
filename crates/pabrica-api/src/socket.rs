//! Where the API socket lives and how a name string becomes an `interprocess` name. Owned by S9.

use std::io;
use std::path::PathBuf;

use interprocess::local_socket::{GenericFilePath, GenericNamespaced, Name, prelude::*};

/// Overrides the socket on every OS: a pipe name or path on Windows, a socket path elsewhere.
pub const SOCKET_ENV: &str = "PABRICA_SOCKET";

/// The socket for this user, from the real environment.
pub fn default_socket() -> String {
    resolve_socket(|k| std::env::var(k).ok())
}

/// The socket for this user, from `var`.
///
/// `PABRICA_SOCKET` wins. Windows uses the named pipe `pabrica-<user>`. Elsewhere it is
/// `$XDG_RUNTIME_DIR/pabrica.sock`, else `pabrica.sock` in the data folder.
pub fn resolve_socket(var: impl Fn(&str) -> Option<String>) -> String {
    let set = |k: &str| var(k).filter(|v| !v.trim().is_empty());
    if let Some(s) = set(SOCKET_ENV) {
        return s;
    }
    if cfg!(windows) {
        let user = set("USERNAME").unwrap_or_else(|| "user".into());
        let user: String = user
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        return format!("pabrica-{user}");
    }
    if let Some(dir) = set("XDG_RUNTIME_DIR") {
        return path_string(PathBuf::from(dir).join("pabrica.sock"));
    }
    let data = set("PABRICA_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| set("XDG_DATA_HOME").map(|d| PathBuf::from(d).join("pabrica")))
        .or_else(|| set("HOME").map(|h| PathBuf::from(h).join(".local/share/pabrica")))
        .unwrap_or_else(|| std::env::temp_dir().join("pabrica"));
    path_string(data.join("pabrica.sock"))
}

fn path_string(p: PathBuf) -> String {
    p.to_string_lossy().into_owned()
}

/// True when `socket` is a filesystem path (or a `\\.\pipe\` path) rather than a bare name.
pub(crate) fn is_path(socket: &str) -> bool {
    socket.contains('/') || socket.contains('\\')
}

/// A bare name is namespaced (a named pipe on Windows); anything with a separator is a path.
pub(crate) fn to_name(socket: &str) -> io::Result<Name<'_>> {
    if is_path(socket) {
        #[cfg(unix)]
        check_folder(std::path::Path::new(socket), &std::env::temp_dir())?;
        socket.to_fs_name::<GenericFilePath>()
    } else {
        socket.to_ns_name::<GenericNamespaced>()
    }
}

/// Anyone can make the fallback folder in the shared temp folder first, and listen there as me.
#[cfg(unix)]
fn check_folder(socket: &std::path::Path, temp: &std::path::Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let dir = temp.join("pabrica");
    if socket.parent() != Some(&dir) {
        return Ok(());
    }
    let m = match std::fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        m => m?,
    };
    // SAFETY: it takes nothing and cannot fail.
    let me = unsafe { libc::geteuid() };
    match only_mine(m.is_dir(), m.uid(), m.mode(), me) {
        true => Ok(()),
        false => Err(io::Error::other(format!(
            "{} is not a private folder of yours, so pabrica does not use it. Set {SOCKET_ENV} to another path.",
            dir.display()
        ))),
    }
}

/// A folder and no link, mine, and nobody else can write in it.
#[cfg(any(unix, test))]
fn only_mine(is_dir: bool, owner: u32, mode: u32, me: u32) -> bool {
    is_dir && owner == me && mode & 0o022 == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fallback_folder_must_be_mine_and_private() {
        assert!(only_mine(true, 1000, 0o40700, 1000));
        assert!(!only_mine(false, 1000, 0o120777, 1000), "a link");
        assert!(!only_mine(true, 1001, 0o40700, 1000), "of someone else");
        assert!(!only_mine(true, 1000, 0o40777, 1000), "open to all");
    }

    #[cfg(unix)]
    #[test]
    fn a_fallback_folder_open_to_all_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("pabrica");
        let socket = dir.join("pabrica.sock");
        assert!(check_folder(&socket, temp.path()).is_ok(), "not there yet");
        std::fs::create_dir(&dir).unwrap();
        let mode = |m| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(m)).unwrap();
        mode(0o700);
        assert!(check_folder(&socket, temp.path()).is_ok());
        mode(0o777);
        assert!(check_folder(&socket, temp.path()).is_err());
    }

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    #[test]
    fn override_wins() {
        let s = resolve_socket(env(&[(SOCKET_ENV, "/tmp/x.sock"), ("USERNAME", "bob")]));
        assert_eq!(s, "/tmp/x.sock");
    }

    #[cfg(windows)]
    #[test]
    fn windows_uses_a_per_user_pipe() {
        assert_eq!(
            resolve_socket(env(&[("USERNAME", "Lin Dsen")])),
            "pabrica-Lin_Dsen"
        );
    }

    #[cfg(unix)]
    #[test]
    fn unix_prefers_runtime_dir_then_data_dir() {
        assert_eq!(
            resolve_socket(env(&[("XDG_RUNTIME_DIR", "/run/user/1")])),
            "/run/user/1/pabrica.sock"
        );
        assert_eq!(
            resolve_socket(env(&[("PABRICA_DATA_DIR", "/d"), ("HOME", "/h")])),
            "/d/pabrica.sock"
        );
        assert_eq!(
            resolve_socket(env(&[("HOME", "/h")])),
            "/h/.local/share/pabrica/pabrica.sock"
        );
    }
}
