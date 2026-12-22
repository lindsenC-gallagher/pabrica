//! Follow a file that is still being written, the way `tail -f` does.
//!
//! The work itself is [`crate::LogFile::poll_growth`]. This module only drives it
//! on a background thread and tells the UI when there is something new to draw.

use crate::LogFile;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

struct Shared {
    changed: AtomicBool,
    growth_count: AtomicU64,
    running: AtomicBool,
    /// Why polling gave up, when it did. Read through [`Tailer::error`].
    error: Mutex<Option<String>>,
    /// Set by `stop`. The condvar wakes the thread at once instead of after the interval.
    stop: Mutex<bool>,
    wake: Condvar,
}

impl Shared {
    fn request_stop(&self) {
        let mut stop = self.stop.lock().unwrap_or_else(|e| e.into_inner());
        *stop = true;
        drop(stop);
        self.wake.notify_all();
    }

    /// Waits up to `interval`. Returns true when the thread should stop.
    fn sleep(&self, interval: Duration) -> bool {
        let stop = self.stop.lock().unwrap_or_else(|e| e.into_inner());
        if *stop {
            return true;
        }
        let (stop, _) = self
            .wake
            .wait_timeout(stop, interval)
            .unwrap_or_else(|e| e.into_inner());
        *stop
    }
}

/// Polls a log file for growth on a background thread.
pub struct Tailer {
    shared: Arc<Shared>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl Tailer {
    /// Starts polling `log` every `interval`. Returns immediately.
    /// 250ms is a sensible interval for a viewer.
    pub fn start(log: Arc<LogFile>, interval: Duration) -> Self {
        let shared = Arc::new(Shared {
            changed: AtomicBool::new(false),
            growth_count: AtomicU64::new(0),
            running: AtomicBool::new(true),
            error: Mutex::new(None),
            stop: Mutex::new(false),
            wake: Condvar::new(),
        });
        // A trailing line with no newline is only held back while we follow.
        log.set_following(true);

        let worker = shared.clone();
        let handle = std::thread::Builder::new()
            .name("timburr-tail".into())
            .spawn(move || poll_loop(&log, interval, &worker))
            .ok();
        if handle.is_none() {
            shared.running.store(false, Ordering::Release);
        }

        Self {
            shared,
            handle: Mutex::new(handle),
        }
    }

    /// True when new lines have arrived since the last call. Clears the flag.
    pub fn take_changed(&self) -> bool {
        self.shared.changed.swap(false, Ordering::AcqRel)
    }

    /// How many times growth was seen.
    pub fn growth_count(&self) -> u64 {
        self.shared.growth_count.load(Ordering::Relaxed)
    }

    /// Signals the thread and waits for it to finish. Safe to call more than once.
    pub fn stop(&self) {
        self.shared.request_stop();
        let handle = self.handle.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(h) = handle {
            let _ = h.join();
        }
    }

    pub fn is_running(&self) -> bool {
        self.shared.running.load(Ordering::Acquire)
    }

    /// Why following stopped, when it stopped on its own rather than being asked to.
    pub fn error(&self) -> Option<String> {
        self.shared
            .error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl Drop for Tailer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn poll_loop(log: &LogFile, interval: Duration, shared: &Shared) {
    // Sleep first, so a `Tailer` dropped straight after `start` does no work.
    while !shared.sleep(interval) {
        match log.poll_growth() {
            Ok(true) => {
                shared.growth_count.fetch_add(1, Ordering::Relaxed);
                shared.changed.store(true, Ordering::Release);
            }
            Ok(false) => {}
            // Truncated, replaced or gone. Nothing this `LogFile` can do, so give
            // up, but keep the reason so the viewer can say why it stopped
            // instead of showing old lines as though they were still live.
            Err(e) => {
                *shared.error.lock().unwrap_or_else(|p| p.into_inner()) = Some(e.to_string());
                break;
            }
        }
    }
    log.set_following(false);
    shared.running.store(false, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::path::{Path, PathBuf};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_path(tag: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("timburr-tail-{tag}-{}-{n}.log", std::process::id()))
    }

    fn write_new(path: &Path, text: &str) {
        std::fs::write(path, text).expect("create temp log");
    }

    fn append(path: &Path, text: &str) {
        let mut f = OpenOptions::new()
            .append(true)
            .open(path)
            .expect("open for append");
        f.write_all(text.as_bytes()).expect("append");
        f.flush().expect("flush");
    }

    /// Opens the file and blocks until the first index pass has finished.
    fn open_indexed(path: &Path) -> LogFile {
        let log = LogFile::open(path).expect("open");
        for _ in 0..5_000 {
            if log.indexing_done() {
                return log;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("indexing never finished");
    }

    fn cleanup(log: LogFile, path: &Path) {
        // Windows keeps a mapped file pinned, so every mapping has to go first.
        drop(log);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn append_raises_line_count() {
        let path = temp_path("append");
        write_new(&path, "one\ntwo\nthree\n");
        let log = open_indexed(&path);
        assert_eq!(log.line_count(), 3);

        append(&path, "four\nfive\n");
        assert!(log.poll_growth().expect("poll"));
        assert_eq!(log.line_count(), 5);
        assert_eq!(log.line(3), Some("four"));
        assert_eq!(log.line(4), Some("five"));
        assert_eq!(log.file_bytes(), 24);

        cleanup(log, &path);
    }

    #[test]
    fn partial_line_is_held_back_until_its_newline() {
        let path = temp_path("partial");
        write_new(&path, "one\ntwo\n");
        let log = open_indexed(&path);
        assert_eq!(log.line_count(), 2);

        append(&path, "half a li");
        assert!(!log.poll_growth().expect("poll"));
        assert_eq!(log.line_count(), 2);
        assert!(log.is_growing());
        assert_eq!(log.line(2), None);

        append(&path, "ne\n");
        assert!(log.poll_growth().expect("poll"));
        assert_eq!(log.line_count(), 3);
        assert!(!log.is_growing());
        assert_eq!(log.line(2), Some("half a line"));

        cleanup(log, &path);
    }

    #[test]
    fn several_appends_in_a_row() {
        let path = temp_path("repeat");
        write_new(&path, "start\n");
        let log = open_indexed(&path);

        for i in 0..8 {
            append(&path, &format!("line {i}\n"));
            assert!(log.poll_growth().expect("poll"), "append {i} not seen");
            assert_eq!(log.line_count(), 2 + i);
        }
        assert_eq!(log.line(1), Some("line 0"));
        assert_eq!(log.line(8), Some("line 7"));

        cleanup(log, &path);
    }

    #[test]
    fn earlier_lines_survive_a_new_mapping() {
        let path = temp_path("generations");
        write_new(&path, "alpha\nbeta\n");
        let log = open_indexed(&path);
        let old = log.lines(0, 2);

        for i in 0..4 {
            append(&path, &format!("grow {i}\n"));
            log.poll_growth().expect("poll");
        }

        // These still point into the first mapping, which is kept alive.
        assert_eq!(old, vec!["alpha", "beta"]);
        assert_eq!(log.line_count(), 6);

        cleanup(log, &path);
    }

    #[test]
    fn no_growth_returns_false() {
        let path = temp_path("static");
        write_new(&path, "nothing\nnew\n");
        let log = open_indexed(&path);

        assert!(!log.poll_growth().expect("poll"));
        assert!(!log.poll_growth().expect("poll"));
        assert_eq!(log.line_count(), 2);

        cleanup(log, &path);
    }

    #[test]
    fn a_shorter_file_reports_an_error() {
        let path = temp_path("truncate");
        write_new(&path, "one\ntwo\nthree\n");
        let log = open_indexed(&path);

        let shrink = OpenOptions::new()
            .write(true)
            .open(&path)
            .and_then(|f| f.set_len(4));
        if shrink.is_err() {
            // Windows pins a mapped file at its mapped length, which is the same protection.
            cleanup(log, &path);
            return;
        }

        let err = log.poll_growth().expect_err("shrink must be reported");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(log.line_count(), 3, "state must be left alone");

        cleanup(log, &path);
    }

    #[test]
    fn tailer_sees_growth_and_stops_on_drop() {
        let path = temp_path("tailer");
        write_new(&path, "first\n");
        let log = Arc::new(open_indexed(&path));

        let tailer = Tailer::start(log.clone(), Duration::from_millis(10));
        assert!(tailer.is_running());
        append(&path, "second\nthird\n");

        let mut saw = false;
        for _ in 0..500 {
            if tailer.take_changed() {
                saw = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw, "tailer never reported growth");
        assert!(!tailer.take_changed(), "the flag must clear");
        assert!(tailer.growth_count() >= 1);
        assert_eq!(log.line_count(), 3);

        drop(tailer);
        let log = Arc::try_unwrap(log).unwrap_or_else(|_| panic!("tailer thread outlived drop"));
        cleanup(log, &path);
    }

    #[test]
    fn stop_is_idempotent_and_prompt() {
        let path = temp_path("stop");
        write_new(&path, "only\n");
        let log = Arc::new(open_indexed(&path));

        // A long interval proves stop wakes the thread rather than waiting it out.
        let tailer = Tailer::start(log.clone(), Duration::from_secs(60));
        let t0 = std::time::Instant::now();
        tailer.stop();
        tailer.stop();
        assert!(t0.elapsed() < Duration::from_secs(5));
        assert!(!tailer.is_running());

        drop(tailer);
        let log = Arc::try_unwrap(log).unwrap_or_else(|_| panic!("tailer thread outlived stop"));
        cleanup(log, &path);
    }
}
