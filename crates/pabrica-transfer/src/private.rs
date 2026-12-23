//! Writes a file that only this account can read, from its first byte.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Removes the temporary file unless the rename took it.
struct Temp(Option<PathBuf>);

impl Drop for Temp {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Writes `bytes` beside `target` and renames it into place. `keep_going` is asked just before
/// the rename, so a cancelled export leaves nothing. Returns how many old temporary files it
/// deleted there, left by a pabrica that was killed before it could.
pub fn write(target: &Path, bytes: &[u8], keep_going: &dyn Fn() -> bool) -> io::Result<usize> {
    let dir = target
        .parent()
        .ok_or_else(|| io::Error::other("the file has no folder"))?;
    let tmp = dir.join(format!(".pabrica-{}.tmp", uuid::Uuid::new_v4()));
    let mut file = create(&tmp)?;
    let mut guard = Temp(Some(tmp.clone()));
    let me = owner(&file);
    let wrote = file.write_all(bytes).and_then(|()| file.sync_all());
    // Closed first: Windows will not rename or delete an open file.
    drop(file);
    wrote?;
    if !keep_going() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }
    std::fs::rename(&tmp, target)?;
    guard.0 = None;
    Ok(me.map_or(0, |me| remove_leftovers(dir, &me)))
}

/// Exactly the names `write` makes.
fn is_temp_name(name: &str) -> bool {
    (name.strip_prefix(".pabrica-"))
        .and_then(|n| n.strip_suffix(".tmp"))
        .is_some_and(|id| {
            uuid::Uuid::parse_str(id).is_ok_and(|u| u.get_version_num() == 4 && u.to_string() == id)
        })
}

/// Deletes this account's leftovers in `dirs`. A file made in the first one says who that is.
pub fn remove_mine(dirs: &[PathBuf]) -> io::Result<usize> {
    let Some(first) = dirs.first() else {
        return Ok(0);
    };
    let probe = first.join(format!(".pabrica-{}.tmp", uuid::Uuid::new_v4()));
    let file = create(&probe)?;
    let _gone = Temp(Some(probe));
    let me = owner(&file)?;
    drop(file);
    // Less the probe itself, which the first folder's sweep takes.
    let n: usize = dirs.iter().map(|d| remove_leftovers(d, &me)).sum();
    Ok(n.saturating_sub(1))
}

/// Deletes plain files with a temporary name that `me` owns. One in use is left alone.
fn remove_leftovers(dir: &Path, me: &str) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(is_temp_name))
        // Does not follow a link, so a link is not a file here.
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| File::open(p).and_then(|f| owner(&f)).is_ok_and(|o| o == me))
        .filter(|p| std::fs::remove_file(p).is_ok())
        .count()
}

#[cfg(unix)]
fn owner(file: &File) -> io::Result<String> {
    use std::os::unix::fs::MetadataExt;
    Ok(file.metadata()?.uid().to_string())
}

#[cfg(windows)]
fn owner(file: &File) -> io::Result<String> {
    win::owner_of(file)
}

#[cfg(unix)]
fn create(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(windows)]
fn create(path: &Path) -> io::Result<File> {
    win::create(path)
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};

    use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
        ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
        SE_FILE_OBJECT,
    };
    use windows::Win32::Security::{
        DACL_SECURITY_INFORMATION, GetTokenInformation, OBJECT_SECURITY_INFORMATION,
        OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
        TOKEN_USER, TokenUser,
    };
    use windows::Win32::Storage::FileSystem::{
        CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::{HSTRING, PWSTR};

    const READ_WRITE: u32 = 0x8000_0000 | 0x4000_0000;

    /// Memory Windows allocated for us.
    struct Local(*mut core::ffi::c_void);

    impl Drop for Local {
        fn drop(&mut self) {
            // SAFETY: allocated by the Win32 call that filled it.
            unsafe { LocalFree(Some(HLOCAL(self.0))) };
        }
    }

    fn take(s: PWSTR) -> io::Result<String> {
        let _free = Local(s.0.cast());
        // SAFETY: a NUL-terminated string from the call that filled it.
        unsafe { s.to_string() }.map_err(io::Error::other)
    }

    /// `D:P(A;;FA;;;<my SID>)`: nothing inherited, and only this account has access.
    fn only_me() -> io::Result<String> {
        let mut token = HANDLE::default();
        // SAFETY: the pseudo-handle needs no closing; `token` is closed below.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }?;
        let mut buf = [0u64; 64];
        let mut len = 0;
        // SAFETY: the buffer is 512 bytes and u64-aligned, enough for TOKEN_USER and any SID.
        let got = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr().cast()),
                512,
                &mut len,
            )
        };
        // SAFETY: opened above.
        let _ = unsafe { CloseHandle(token) };
        got?;
        let mut sid = PWSTR::null();
        // SAFETY: the buffer holds a TOKEN_USER; `take` frees the string.
        unsafe { ConvertSidToStringSidW((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut sid) }?;
        Ok(format!("D:P(A;;FA;;;{})", take(sid)?))
    }

    fn text_of(sd: PSECURITY_DESCRIPTOR, part: OBJECT_SECURITY_INFORMATION) -> io::Result<String> {
        let mut s = PWSTR::null();
        // SAFETY: `sd` is a valid descriptor; `take` frees the string.
        unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                part,
                &mut s,
                None,
            )
        }?;
        take(s)
    }

    /// The access list Windows really put on `file`.
    pub(super) fn access_of(file: &File) -> io::Result<String> {
        security_of(file, DACL_SECURITY_INFORMATION)
    }

    pub(super) fn owner_of(file: &File) -> io::Result<String> {
        security_of(file, OWNER_SECURITY_INFORMATION)
    }

    fn security_of(file: &File, part: OBJECT_SECURITY_INFORMATION) -> io::Result<String> {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the handle is open; `sd` is freed by `Local`.
        unsafe {
            GetSecurityInfo(
                HANDLE(file.as_raw_handle()),
                SE_FILE_OBJECT,
                part,
                None,
                None,
                None,
                None,
                Some(&mut sd),
            )
        }
        .ok()?;
        let _free = Local(sd.0);
        text_of(sd, part)
    }

    pub(super) fn create(path: &Path) -> io::Result<File> {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: a valid SDDL string; `sd` is freed by `Local`.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &HSTRING::from(only_me()?),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
        }?;
        let _free = Local(sd.0);
        let want = text_of(sd, DACL_SECURITY_INFORMATION)?;
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        // SAFETY: every pointer outlives the call; the handle passes to `File`, which closes it.
        let file = unsafe {
            File::from_raw_handle(
                CreateFileW(
                    &HSTRING::from(path),
                    READ_WRITE,
                    FILE_SHARE_NONE,
                    Some(&attrs),
                    CREATE_NEW,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )?
                .0,
            )
        };
        // A FAT or some network drive ignores the access list without an error.
        if access_of(&file).ok().as_deref() != Some(want.as_str()) {
            drop(file);
            let _ = std::fs::remove_file(path);
            return Err(io::Error::other(
                "this drive cannot keep the file private to your Windows account",
            ));
        }
        Ok(file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_is_private_from_the_start_and_after_the_rename() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("out.pabrica");
        std::fs::write(&target, "an older file anyone could read").unwrap();
        let check = |p: &Path| {
            #[cfg(windows)]
            {
                let a = win::access_of(&File::open(p).unwrap()).unwrap();
                assert!(a.starts_with("D:P(A;;FA;;;"), "{a}");
                assert_eq!(a.matches("(A;").count(), 1, "one account only: {a}");
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(p.metadata().unwrap().permissions().mode() & 0o777, 0o600);
            }
        };
        write(&target, b"new", &|| {
            let tmp = std::fs::read_dir(dir.path())
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|e| e == "tmp"))
                .unwrap();
            check(&tmp);
            true
        })
        .unwrap();
        check(&target);
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
    }

    #[test]
    fn an_export_cut_off_by_a_kill_is_deleted_by_the_next_one() {
        let dir = tempfile::tempdir().unwrap();
        let at = |n: &str| dir.path().join(n);
        let id = uuid::Uuid::new_v4();
        let old = at(&format!(".pabrica-{id}.tmp"));
        drop(create(&old).unwrap());
        let keep = [
            ".pabrica-notes.tmp".to_owned(),
            format!(".pabrica-{}.tmp", id.simple()),
            format!(".pabrica-{id}.tmp.txt"),
            format!("my.pabrica-{id}.tmp"),
        ];
        keep.iter()
            .for_each(|n| std::fs::write(at(n), "mine").unwrap());
        // A folder with the name is not a file.
        let folder = at(&format!(".pabrica-{}.tmp", uuid::Uuid::new_v4()));
        std::fs::create_dir(&folder).unwrap();
        assert_eq!(remove_leftovers(dir.path(), "someone else"), 0);
        assert!(old.exists(), "another account's file stays");

        assert!(write(&at("a.pabrica"), b"x", &|| true).is_ok_and(|n| n == 1));
        assert!(!old.exists());
        assert!(keep.iter().all(|n| at(n).exists()) && folder.exists());
        assert!(write(&at("a.pabrica"), b"x", &|| true).is_ok_and(|n| n == 0));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_with_a_temporary_name_stays() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir
            .path()
            .join(format!(".pabrica-{}.tmp", uuid::Uuid::new_v4()));
        std::os::unix::fs::symlink("/etc/hosts", &link).unwrap();
        assert!(write(&dir.path().join("a"), b"x", &|| true).is_ok_and(|n| n == 0));
        assert!(link.symlink_metadata().is_ok());
    }

    #[test]
    fn a_failed_or_cancelled_write_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("out.pabrica");
        assert!(write(&target, b"x", &|| false).is_err());
        // A folder in the way makes the rename fail.
        std::fs::create_dir_all(target.join("in-the-way")).unwrap();
        assert!(write(&target, b"x", &|| true).is_err());
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().collect();
        assert_eq!(left.len(), 1, "{left:?}");
    }
}
