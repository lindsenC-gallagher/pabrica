//! Building the over-time strip on a worker thread.
//!
//! The span comes from the first and last stamped lines, found by binary search
//! rather than by reading the file. Filling the buckets then costs one parallel
//! pass, the same as a filter.

use crate::histogram::{Histogram, DEFAULT_BUCKETS};
use crate::parse;
use crate::LogFile;
use rayon::prelude::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

/// Lines handled per parallel block, matching the filter's block size.
const CHUNK: usize = 32_768;

/// How far in from each end to look for a line carrying a timestamp, before
/// giving up on the file having a usable span.
const EDGE_SCAN: usize = 512;

/// A strip being built.
pub struct Run {
    done: Arc<AtomicUsize>,
    blocks: usize,
    cancel: Arc<AtomicBool>,
    rx: Option<Receiver<Option<Histogram>>>,
    /// The strip once it is built. `Some(None)` means the file has no usable
    /// timestamps, which is a finished answer rather than a missing one.
    pub result: Option<Option<Histogram>>,
}

impl Run {
    /// Starts building over `visible`, or every line when None.
    pub fn start(log: Arc<LogFile>, visible: Option<Arc<Vec<u32>>>) -> Self {
        let total = visible
            .as_ref()
            .map_or_else(|| log.line_count(), |v| v.len());
        let blocks = total.div_ceil(CHUNK).max(1);
        let done = Arc::new(AtomicUsize::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();

        let (worker_done, worker_cancel) = (done.clone(), cancel.clone());
        let spawned = std::thread::Builder::new()
            .name("timburr-histogram".into())
            .spawn(move || {
                let built = build(&log, visible.as_deref(), &worker_cancel, &worker_done);
                let _ = tx.send(built);
            });

        Self {
            done,
            blocks,
            cancel,
            rx: spawned.ok().map(|_| rx),
            result: None,
        }
    }

    pub fn fraction(&self) -> f32 {
        (self.done.load(Ordering::Relaxed) as f32 / self.blocks as f32).clamp(0.0, 1.0)
    }

    pub fn running(&self) -> bool {
        self.result.is_none()
    }

    /// Takes the outcome once the worker has one, and only once.
    pub fn poll(&mut self) -> bool {
        if self.result.is_some() {
            return false;
        }
        let Some(rx) = &self.rx else {
            self.result = Some(None);
            return true;
        };
        match rx.try_recv() {
            Ok(built) => {
                self.result = Some(built);
                true
            }
            Err(_) => false,
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// The nth line of the view, which is a file line number once a filter is on.
fn line_at(visible: Option<&Vec<u32>>, nth: usize) -> Option<usize> {
    match visible {
        Some(lines) => lines.get(nth).map(|n| *n as usize),
        None => Some(nth),
    }
}

/// The first timestamp at or after `from`, looking forward at most [`EDGE_SCAN`]
/// lines. The leading lines of a log are often a banner carrying none.
fn stamp_near(log: &LogFile, visible: Option<&Vec<u32>>, from: usize, total: usize) -> Option<i64> {
    (from..total.min(from + EDGE_SCAN))
        .filter_map(|nth| line_at(visible, nth))
        .filter_map(|line| log.line(line))
        .find_map(parse::detect_timestamp)
}

/// The last timestamp at or before `to`, looking backward the same distance.
fn stamp_near_back(log: &LogFile, visible: Option<&Vec<u32>>, to: usize) -> Option<i64> {
    (to.saturating_sub(EDGE_SCAN)..=to)
        .rev()
        .filter_map(|nth| line_at(visible, nth))
        .filter_map(|line| log.line(line))
        .find_map(parse::detect_timestamp)
}

/// Builds the strip, or None when the file carries no timestamps to build from.
fn build(
    log: &LogFile,
    visible: Option<&Vec<u32>>,
    cancel: &AtomicBool,
    done: &AtomicUsize,
) -> Option<Histogram> {
    let total = visible.map_or_else(|| log.line_count(), |v| v.len());
    if total == 0 {
        return None;
    }

    // The file is written in time order, so its span is its two ends.
    let start = stamp_near(log, visible, 0, total)?;
    let end = stamp_near_back(log, visible, total - 1)?;
    let template = Histogram::new(start.min(end), start.max(end), DEFAULT_BUCKETS);

    let starts: Vec<usize> = (0..total).step_by(CHUNK).collect();
    let filled = starts
        .into_par_iter()
        .map(|from| {
            let mut part = template.clone();
            if cancel.load(Ordering::Relaxed) {
                return part;
            }
            let count = CHUNK.min(total - from);
            match visible {
                Some(lines) => {
                    for text in log.lines_at(&lines[from..from + count]) {
                        add_line(&mut part, text);
                    }
                }
                None => {
                    for text in log.lines(from, count) {
                        add_line(&mut part, text);
                    }
                }
            }
            done.fetch_add(1, Ordering::Relaxed);
            part
        })
        .reduce(
            || template.clone(),
            |mut acc, part| {
                acc.merge(&part);
                acc
            },
        );

    Some(filled)
}

/// Counts one line, if it carries a timestamp to count it under.
fn add_line(into: &mut Histogram, text: &str) {
    if let Some(nanos) = parse::detect_timestamp(text) {
        into.add(nanos, parse::detect_level(text));
    }
}

#[cfg(test)]
mod tests {
    use super::build;
    use crate::LogFile;
    use std::fs;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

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
                "timburr-histogram-test-{}-{nanos}-{seq}.log",
                std::process::id()
            ));
            fs::write(&path, body).expect("write log");
            Self(path)
        }

        fn open(&self) -> LogFile {
            let file = LogFile::open(&self.0).expect("open");
            while !file.indexing_done() {
                std::thread::yield_now();
            }
            file
        }
    }

    impl Drop for TempLog {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    fn built(body: &str) -> Option<crate::histogram::Histogram> {
        let log = TempLog::new(body);
        build(
            &log.open(),
            None,
            &AtomicBool::new(false),
            &AtomicUsize::new(0),
        )
    }

    #[test]
    fn the_span_runs_from_the_first_stamp_to_the_last() {
        let h = built(
            "2026-01-31T00:00:00Z INFO start\n\
             2026-01-31T00:30:00Z INFO middle\n\
             2026-01-31T01:00:00Z INFO end\n",
        )
        .expect("a histogram");

        assert_eq!(h.total(), 3);
        // An hour apart, so the ends are an hour apart too.
        assert_eq!(h.end - h.start, 3_600 * 1_000_000_000);
        // First and last lines land at opposite ends of the strip.
        assert_eq!(h.bucket_of(h.start), 0);
        assert_eq!(h.bucket_of(h.end), h.buckets.len() - 1);
    }

    #[test]
    fn errors_are_counted_apart_from_the_total() {
        let h = built(
            "2026-01-31T00:00:00Z INFO fine\n\
             2026-01-31T00:00:01Z ERROR broke\n\
             2026-01-31T00:00:02Z WARN odd\n",
        )
        .expect("a histogram");

        let errors: u32 = h.buckets.iter().map(|b| b.errors).sum();
        let warnings: u32 = h.buckets.iter().map(|b| b.warnings).sum();
        assert_eq!(h.total(), 3);
        assert_eq!(errors, 1);
        assert_eq!(warnings, 1);
    }

    #[test]
    fn a_file_with_no_timestamps_has_no_strip() {
        assert!(built("nothing\nhere\ncarries a time\n").is_none());
    }

    #[test]
    fn lines_with_no_timestamp_are_skipped_rather_than_guessed_at() {
        let h = built(
            "2026-01-31T00:00:00Z INFO start\n\
             \tat com.example.Thing.method(Thing.java:42)\n\
             2026-01-31T00:00:10Z INFO end\n",
        )
        .expect("a histogram");
        assert_eq!(h.total(), 2);
    }

    #[test]
    fn a_banner_before_the_first_stamped_line_does_not_stop_the_strip() {
        let h = built(
            "==== application starting ====\n\
             built from commit abcdef\n\
             2026-01-31T00:00:00Z INFO start\n\
             2026-01-31T00:00:10Z INFO end\n",
        )
        .expect("a histogram");
        assert_eq!(h.total(), 2);
    }

    #[test]
    fn an_empty_file_has_no_strip() {
        assert!(built("").is_none());
    }
}
