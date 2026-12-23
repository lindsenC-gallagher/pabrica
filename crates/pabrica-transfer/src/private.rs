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
/// the rename, so a cancelled export leaves nothing.
pub fn write(target: &Path, bytes: &[u8], keep_going: &dyn Fn() -> bool) -> io::Result<()> {
    let dir = target
        .parent()
        .ok_or_else(|| io::Error::other("the file has no folder"))?;
    let tmp = dir.join(format!(".pabrica-{}.tmp", uuid::Uuid::new_v4()));
    let mut file = create(&tmp)?;
    let mut guard = Temp(Some(tmp.clone()));
    let wrote = file.write_all(bytes).and_then(|()| file.sync_all());
    // Closed first: Windows will not rename or delete an open file.
    drop(file);
    wrote?;
    if !keep_going() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }
    std::fs::rename(&tmp, target)?;
    guard.0 = None;
    Ok(())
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
        DACL_SECURITY_INFORMATION, GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        TOKEN_QUERY, TOKEN_USER, TokenUser,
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

    fn text_of(sd: PSECURITY_DESCRIPTOR) -> io::Result<String> {
        let mut s = PWSTR::null();
        // SAFETY: `sd` is a valid descriptor; `take` frees the string.
        unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut s,
                None,
            )
        }?;
        take(s)
    }

    /// The access list Windows really put on `file`.
    pub(super) fn access_of(file: &File) -> io::Result<String> {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the handle is open; `sd` is freed by `Local`.
        unsafe {
            GetSecurityInfo(
                HANDLE(file.as_raw_handle()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                None,
                None,
                Some(&mut sd),
            )
        }
        .ok()?;
        let _free = Local(sd.0);
        text_of(sd)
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
        let want = text_of(sd)?;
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
