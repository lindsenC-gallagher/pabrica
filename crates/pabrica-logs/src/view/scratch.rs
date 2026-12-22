//! Scratch files under the temp folder: merged logs and CloudWatch reads land here.

use std::fs::File;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A new file `<stem>-<pid>-<n>.log` in the temp folder, created so no other file is replaced.
pub fn new_output_file(stem: &str) -> std::io::Result<(PathBuf, File)> {
    let pid = std::process::id();
    let dir = std::env::temp_dir();
    let mut last = None;
    for _ in 0..64 {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("{stem}-{pid}-{n}.log"));
        let mut opts = File::options();
        opts.write(true).create_new(true);
        // The temp folder is readable by every local account on Unix, and logs hold whatever was written.
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no free scratch file name")))
}
