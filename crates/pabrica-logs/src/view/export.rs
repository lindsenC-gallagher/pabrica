//! Writing what the view is showing out to a file.
//!
//! The point is evidence: the twelve lines that matter, pulled out of a four
//! gigabyte log and attached to a bug. So it writes exactly the lines the
//! filters left on screen, in order, with nothing added.
//!
//! It runs on a worker thread, because an unfiltered export is the whole file
//! and the copy takes as long as the disk does.

use crate::LogFile;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

/// Lines gathered per pass, so a whole-file export never builds one giant list
/// of line pointers. Matches the batch the copy path uses.
const BLOCK: usize = 65_536;

/// An export running on a worker thread.
pub struct Export {
    path: PathBuf,
    rx: Receiver<io::Result<u64>>,
    done: bool,
}

impl Export {
    /// Starts writing `visible` (or every line, when None) out to `out`.
    pub fn start(log: Arc<LogFile>, visible: Option<Arc<Vec<u32>>>, out: PathBuf) -> Self {
        let (tx, rx) = channel();
        let worker_out = out.clone();
        let spawned = std::thread::Builder::new()
            .name("timburr-export".into())
            .spawn(move || {
                let _ = tx.send(write_lines(&log, visible.as_deref(), &worker_out));
            });
        if spawned.is_err() {
            // Report it through the same channel the caller already polls.
            let (tx, dead) = channel();
            let _ = tx.send(Err(io::Error::other("could not start the export thread")));
            return Self {
                path: out,
                rx: dead,
                done: false,
            };
        }
        Self {
            path: out,
            rx,
            done: false,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn running(&self) -> bool {
        !self.done
    }

    /// Takes the outcome once the worker has one, and only once.
    pub fn poll(&mut self) -> Option<io::Result<u64>> {
        if self.done {
            return None;
        }
        let outcome = self.rx.try_recv().ok()?;
        self.done = true;
        Some(outcome)
    }
}

/// Writes the chosen lines to `out` and returns how many went in.
fn write_lines(log: &LogFile, visible: Option<&Vec<u32>>, out: &Path) -> io::Result<u64> {
    let mut writer = BufWriter::with_capacity(4 * 1024 * 1024, File::create(out)?);
    let mut written = 0u64;

    match visible {
        // A filtered view, so the lines are listed and read by number.
        Some(lines) => {
            for block in lines.chunks(BLOCK) {
                for text in log.lines_at(block) {
                    writer.write_all(text.as_bytes())?;
                    writer.write_all(b"\n")?;
                    written += 1;
                }
            }
        }
        // No filter, so every line goes, read in order.
        None => {
            let total = log.line_count();
            let mut start = 0;
            while start < total {
                let count = BLOCK.min(total - start);
                for text in log.lines(start, count) {
                    writer.write_all(text.as_bytes())?;
                    writer.write_all(b"\n")?;
                    written += 1;
                }
                start += count;
            }
        }
    }

    writer.flush()?;
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::write_lines;
    use crate::LogFile;
    use std::fs;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    /// A file under the temp dir that takes itself away when dropped.
    struct TempLog(std::path::PathBuf);

    impl TempLog {
        fn new(body: &str) -> Self {
            static SEQ: AtomicU32 = AtomicU32::new(0);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "timburr-export-test-{}-{nanos}-{seq}.log",
                std::process::id()
            ));
            fs::write(&path, body).expect("write log");
            Self(path)
        }

        fn sibling(&self, tag: &str) -> std::path::PathBuf {
            self.0.with_extension(tag)
        }
    }

    impl Drop for TempLog {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
            let _ = fs::remove_file(self.sibling("out"));
        }
    }

    #[test]
    fn exports_only_the_visible_lines_in_order() {
        let log = TempLog::new("alpha\nbravo\ncharlie\ndelta\n");
        let file = LogFile::open(&log.0).expect("open");
        while !file.indexing_done() {
            std::thread::yield_now();
        }

        let out = log.sibling("out");
        let visible = vec![1u32, 3];
        let count = write_lines(&file, Some(&visible), &out).expect("export");

        assert_eq!(count, 2);
        assert_eq!(
            fs::read_to_string(&out).expect("read out"),
            "bravo\ndelta\n"
        );
    }

    #[test]
    fn no_filter_exports_every_line() {
        let log = TempLog::new("one\ntwo\nthree\n");
        let file = LogFile::open(&log.0).expect("open");
        while !file.indexing_done() {
            std::thread::yield_now();
        }

        let out = log.sibling("out");
        let count = write_lines(&file, None, &out).expect("export");

        assert_eq!(count, 3);
        assert_eq!(
            fs::read_to_string(&out).expect("read out"),
            "one\ntwo\nthree\n"
        );
    }

    #[test]
    fn an_empty_filter_exports_nothing() {
        let log = TempLog::new("one\ntwo\n");
        let file = LogFile::open(&log.0).expect("open");
        while !file.indexing_done() {
            std::thread::yield_now();
        }

        let out = log.sibling("out");
        let count = write_lines(&file, Some(&Vec::new()), &out).expect("export");

        assert_eq!(count, 0);
        assert_eq!(fs::read_to_string(&out).expect("read out"), "");
    }
}
