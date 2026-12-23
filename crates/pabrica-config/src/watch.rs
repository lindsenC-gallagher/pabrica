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
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(contents.as_bytes())?;
        // A script can still be run.
        #[cfg(unix)]
        if let Ok(m) = std::fs::metadata(path) {
            f.set_permissions(m.permissions())?;
        }
        f.sync_all()?;
        drop(f);
        if !still() {
            return Ok(false);
        }
        std::fs::rename(&tmp, path).map(|()| true)
    })();
    if !matches!(result, Ok(true)) {
        let _ = std::fs::remove_file(&tmp);
    }
    result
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
