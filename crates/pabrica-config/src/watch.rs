//! File watching for config.yaml and the themes folder (notify). Owned by stream S2.

use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::{RecursiveMode, Watcher};

/// Editors save in bursts (truncate, write, rename); wait this long for quiet before reacting.
const DEBOUNCE: Duration = Duration::from_millis(150);

/// Watches one folder and calls back with the changed paths after a short quiet period.
/// Dropping it stops the watch and its thread.
pub struct DirWatcher {
    _watcher: notify::RecommendedWatcher,
}

impl DirWatcher {
    pub fn new(
        dir: &Path,
        filter: impl Fn(&Path) -> bool + Send + 'static,
        on_change: impl Fn(Vec<PathBuf>) + Send + 'static,
    ) -> notify::Result<Self> {
        let (tx, rx) = flume::unbounded::<PathBuf>();
        let mut watcher =
            notify::recommended_watcher(move |res: notify::Result<notify::Event>| match res {
                Ok(event) => {
                    for p in event.paths.into_iter().filter(|p| filter(p)) {
                        let _ = tx.send(p);
                    }
                }
                Err(e) => tracing::warn!("file watch error: {e}"),
            })?;
        watcher.watch(dir, RecursiveMode::NonRecursive)?;
        std::thread::Builder::new()
            .name("pabrica-config-watch".into())
            .spawn(move || {
                // Ends when the watcher (and with it the sender) is dropped.
                while let Ok(first) = rx.recv() {
                    let mut paths = vec![first];
                    while let Ok(p) = rx.recv_timeout(DEBOUNCE) {
                        paths.push(p);
                    }
                    paths.sort();
                    paths.dedup();
                    on_change(paths);
                }
            })
            .map_err(notify::Error::io)?;
        Ok(Self { _watcher: watcher })
    }
}

fn temp_name(file: &str, pid: u32) -> String {
    format!(".{file}.{pid}.pabrica-tmp")
}

/// The file and the process a temp file is from, when a killed write left `name` behind.
pub fn temp_writer(name: &str) -> Option<(&str, u32)> {
    let rest = name.strip_prefix('.')?.strip_suffix(".pabrica-tmp")?;
    let (file, pid) = rest.rsplit_once('.')?;
    let exact = !file.is_empty() && pid.bytes().all(|b| b.is_ascii_digit());
    exact.then(|| Some((file, pid.parse().ok()?)))?
}

/// Gives `to` the access rules and attributes of `from`, as far as the disk keeps them. Not with
/// ReplaceFileW, which does it too: while that runs, readers find no file or a locked one.
#[cfg(windows)]
fn copy_rules(from: &Path, to: &Path) {
    use std::os::windows::{ffi::OsStrExt as _, fs::MetadataExt as _};
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn GetFileSecurityW(
            name: *const u16,
            what: u32,
            into: *mut u16,
            bytes: u32,
            needs: *mut u32,
        ) -> i32;
        fn SetFileSecurityW(name: *const u16, what: u32, from: *const u16) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetFileAttributesW(name: *const u16, attributes: u32) -> i32;
    }
    const DACL: u32 = 4;
    const READ_ONLY: u32 = 1;
    let Ok(old) = std::fs::metadata(from) else {
        return;
    };
    let wide = |p: &Path| -> Vec<u16> { p.as_os_str().encode_wide().chain([0]).collect() };
    let (from, to) = (wide(from), wide(to));
    let mut needs = 0;
    // SAFETY: both names are zero-terminated and live through the calls, and `rules` has the bytes
    // it is said to have.
    unsafe {
        GetFileSecurityW(from.as_ptr(), DACL, std::ptr::null_mut(), 0, &mut needs);
        let mut rules = vec![0u16; needs.div_ceil(2) as usize];
        if GetFileSecurityW(from.as_ptr(), DACL, rules.as_mut_ptr(), needs, &mut needs) != 0 {
            // "Inherited from the folder" (0x400) is only taken over when asked for (0x100).
            if let Some(control) = rules.get_mut(1).filter(|c| **c & 0x400 != 0) {
                *control |= 0x100;
            }
            SetFileSecurityW(to.as_ptr(), DACL, rules.as_ptr());
        }
        SetFileAttributesW(to.as_ptr(), old.file_attributes() & !READ_ONLY);
    }
}

/// Writes through a temp file in the same folder, then renames, so readers never see half a file.
pub fn write_atomic(path: &Path, contents: &str) -> std::io::Result<()> {
    write_atomic_if(path, contents, || true).map(drop)
}

/// As [`write_atomic`], but asks `still` just before the swap, and changes nothing on a no.
/// Returns whether it wrote.
pub fn write_atomic_if(
    path: &Path,
    contents: &str,
    still: impl FnOnce() -> bool,
) -> std::io::Result<bool> {
    write_with(path, contents, still, |tmp, path| {
        std::fs::rename(tmp, path)
    })
}

fn write_with(
    path: &Path,
    contents: &str,
    still: impl FnOnce() -> bool,
    replace: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<bool> {
    use std::io::Write;
    // Through a link, so the link stays and its target does not keep the old text.
    let target = path.is_symlink().then(|| path.canonicalize()).transpose()?;
    let path = target.as_deref().unwrap_or(path);
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    let pid = std::process::id();
    let tmp = dir.join(temp_name(&name, pid));
    // A failed write kept its text in `tmp`: this one goes beside it until it is whole.
    let new = if tmp.exists() && !path.exists() {
        dir.join(temp_name(&temp_name(&name, pid), pid))
    } else {
        tmp.clone()
    };
    let written = (|| {
        let mut f = std::fs::File::create(&new)?;
        #[cfg(windows)]
        copy_rules(path, &new);
        f.write_all(contents.as_bytes())?;
        // A script can still be run.
        #[cfg(unix)]
        if let Ok(m) = std::fs::metadata(path) {
            f.set_permissions(m.permissions())?;
        }
        f.sync_all()?;
        drop(f);
        Ok(still())
    })();
    if !matches!(written, Ok(true)) {
        let _ = std::fs::remove_file(&new);
        return written;
    }
    if new != tmp {
        std::fs::rename(&new, &tmp)?;
    }
    match replace(&tmp, path) {
        Ok(()) => Ok(true),
        // Windows can fail with the old file gone, and then this is the only copy.
        Err(e) if !path.exists() => Err(std::io::Error::new(
            e.kind(),
            format!("{e}. The new text is in {}", tmp.display()),
        )),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_replaces_and_leaves_no_temp() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.yaml");
        write_atomic(&p, "one").unwrap();
        write_atomic(&p, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "two");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_reader_always_finds_the_file_while_it_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.yaml");
        write_atomic(&p, "text").unwrap();
        let done = std::sync::atomic::AtomicBool::new(false);
        let done = &done;
        std::thread::scope(|s| {
            let reader = s.spawn(|| {
                let mut failed = Vec::new();
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    failed.extend(std::fs::read_to_string(&p).err());
                }
                failed
            });
            let saved: Vec<_> = (0..200).map(|_| write_atomic(&p, "text")).collect();
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            let failed = reader.join().unwrap();
            assert!(failed.is_empty(), "{} reads: {:?}", failed.len(), failed[0]);
            assert!(saved.iter().all(|r| r.is_ok()), "{saved:?}");
        });
    }

    #[test]
    fn a_no_just_before_the_swap_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.yaml");
        write_atomic(&p, "one").unwrap();
        assert!(!write_atomic_if(&p, "two", || false).unwrap());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "one");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_script_can_still_be_run_after_a_write() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("run.sh");
        std::fs::write(&p, "old").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        write_atomic(&p, "new").unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }

    #[test]
    fn the_last_copy_of_the_text_is_never_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.yaml");
        std::fs::write(&p, "old").unwrap();
        let fail = || Err(std::io::Error::other("no swap"));
        // The old file is still there: only the temp file goes.
        let e = write_with(&p, "new", || true, |_, _| fail()).unwrap_err();
        assert_eq!(e.to_string(), "no swap");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "old");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        // Windows took the old file away and then failed.
        let half = |_: &Path, to: &Path| {
            std::fs::remove_file(to).unwrap();
            fail()
        };
        let e = write_with(&p, "new", || true, half)
            .unwrap_err()
            .to_string();
        let kept = std::fs::read_dir(dir.path()).unwrap().next();
        let kept = kept.expect("the temp file").unwrap().path();
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "new");
        assert!(e.contains(&kept.display().to_string()), "{e}");
        // Saving again: until the newer text is whole, the kept file is not touched.
        let still = || {
            assert_eq!(std::fs::read_to_string(&kept).unwrap(), "new");
            false
        };
        assert!(!write_with(&p, "newer", still, |_, _| fail()).unwrap());
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "new");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        // It fails again, now with no old file from the start.
        let e = write_with(&p, "newer", || true, |_, _| fail()).unwrap_err();
        assert!(e.to_string().contains(&kept.display().to_string()), "{e}");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "newer");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        // And then it works.
        write_atomic(&p, "newest").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "newest");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn only_our_own_temp_files_are_taken_for_leftovers() {
        assert_eq!(temp_writer(&temp_name("a.rs", 41)), Some(("a.rs", 41)));
        for other in [
            ".a.rs.41.tmp",
            "a.rs.41.pabrica-tmp",
            ".a.rs.pabrica-tmp",
            ".a.rs.4x.pabrica-tmp",
            ".a.rs..pabrica-tmp",
            ".41.pabrica-tmp",
            ".a.rs.41.pabrica-tmp.bak",
        ] {
            assert_eq!(temp_writer(other), None, "{other}");
        }
    }

    #[test]
    fn a_link_is_kept_and_its_target_written() {
        let dir = tempfile::tempdir().unwrap();
        let (target, link) = (dir.path().join("target.yaml"), dir.path().join("a.yaml"));
        std::fs::write(&target, "old secret").unwrap();
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&target, &link);
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&target, &link);
        // Windows lets only some accounts make links.
        if made.is_err() {
            eprintln!("skipped: this account cannot make links");
            return;
        }
        write_atomic(&link, "new").unwrap();
        assert!(link.is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
    }

    #[cfg(windows)]
    #[test]
    fn a_write_keeps_the_files_own_access_rule_and_attributes() {
        use std::os::windows::fs::MetadataExt as _;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.txt");
        std::fs::write(&p, "old").unwrap();
        let run = |cmd: &str, args: &[&str]| {
            let out = std::process::Command::new(cmd)
                .args(args)
                .arg(&p)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let rule = std::process::Command::new("icacls")
            .arg(&p)
            .args(["/grant", "*S-1-1-0:(RX)"])
            .output()
            .unwrap();
        assert!(rule.status.success(), "{rule:?}");
        run("attrib", &["+h"]);
        let state = || {
            let attributes = std::fs::metadata(&p).unwrap().file_attributes();
            (run("icacls", &[]), attributes & 2)
        };
        let before = state();
        assert!(before.0.contains("(RX)") && before.1 == 2, "{before:?}");
        write_atomic(&p, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "new");
        assert_eq!(state(), before);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn watcher_reports_changes() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = flume::unbounded();
        let _w = DirWatcher::new(
            dir.path(),
            |p| p.extension().is_some_and(|e| e == "yaml"),
            move |paths| {
                let _ = tx.send(paths);
            },
        )
        .unwrap();
        std::fs::write(dir.path().join("x.txt"), "ignored").unwrap();
        std::fs::write(dir.path().join("x.yaml"), "a: 1").unwrap();
        let paths = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(paths.iter().all(|p| p.extension().unwrap() == "yaml"));
    }
}
