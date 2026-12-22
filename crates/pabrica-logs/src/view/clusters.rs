//! Counting what a log mostly says, on a worker thread.
//!
//! Clustering reads every line the filters left showing, so it costs about what
//! a filter pass costs. That is far too long to spend inside a frame, so it runs
//! on a worker and the panel shows progress while it goes.

use crate::cluster::{Cluster, Clusters as Counts};
use crate::LogFile;
use rayon::prelude::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

/// Lines handled per parallel block. Matches the filter's block size, since the
/// two do the same amount of reading per line.
const CHUNK: usize = 32_768;

/// Templates kept. Past this the list is a wall of one-offs nobody reads, and
/// the rows that matter are all near the top anyway.
const KEEP: usize = 500;

/// A run of clustering, and what it found.
pub struct Run {
    /// Blocks finished so far, for the progress share.
    done: Arc<AtomicUsize>,
    blocks: usize,
    cancel: Arc<AtomicBool>,
    rx: Option<Receiver<Outcome>>,
    /// What came back, once it has.
    pub result: Option<Outcome>,
}

/// What one pass found.
pub struct Outcome {
    pub top: Vec<Cluster>,
    /// Distinct templates found, which can exceed what `top` holds.
    pub distinct: usize,
    /// Lines counted, so a share of the file can be shown per row.
    pub lines: usize,
    pub micros: u64,
}

impl Run {
    /// Starts counting `visible` (or every line, when None) and returns at once.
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
            .name("timburr-cluster".into())
            .spawn(move || {
                let started = std::time::Instant::now();
                let counts = count(&log, visible.as_deref(), &worker_cancel, &worker_done);
                let (distinct, lines) = (counts.distinct(), counts.total());
                let _ = tx.send(Outcome {
                    top: counts.top(KEEP),
                    distinct,
                    lines,
                    micros: started.elapsed().as_micros() as u64,
                });
            });

        Self {
            done,
            blocks,
            cancel,
            rx: spawned.ok().map(|_| rx),
            result: None,
        }
    }

    /// Share of the work finished, from 0 to 1.
    pub fn fraction(&self) -> f32 {
        (self.done.load(Ordering::Relaxed) as f32 / self.blocks as f32).clamp(0.0, 1.0)
    }

    pub fn running(&self) -> bool {
        self.result.is_none()
    }

    /// Takes the outcome once the worker has one. True when this call took it.
    pub fn poll(&mut self) -> bool {
        if self.result.is_some() {
            return false;
        }
        let Some(rx) = &self.rx else {
            // A thread that never started is a run that will never report, so
            // it is finished with nothing rather than running forever.
            self.result = Some(Outcome {
                top: Vec::new(),
                distinct: 0,
                lines: 0,
                micros: 0,
            });
            return true;
        };
        match rx.try_recv() {
            Ok(outcome) => {
                self.result = Some(outcome);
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

/// Counts templates across the file in parallel blocks.
fn count(
    log: &LogFile,
    visible: Option<&Vec<u32>>,
    cancel: &AtomicBool,
    done: &AtomicUsize,
) -> Counts {
    let total = visible.map_or_else(|| log.line_count(), |v| v.len());
    let starts: Vec<usize> = (0..total).step_by(CHUNK).collect();

    starts
        .into_par_iter()
        .map(|start| {
            let mut counts = Counts::new();
            if cancel.load(Ordering::Relaxed) {
                return counts;
            }
            let count = CHUNK.min(total - start);
            match visible {
                // A filtered view, so the lines are listed and read by number.
                Some(lines) => {
                    let block = &lines[start..start + count];
                    for (offset, text) in log.lines_at(block).iter().enumerate() {
                        counts.add(block[offset], text);
                    }
                }
                None => {
                    for (offset, text) in log.lines(start, count).iter().enumerate() {
                        counts.add((start + offset) as u32, text);
                    }
                }
            }
            done.fetch_add(1, Ordering::Relaxed);
            counts
        })
        .reduce(Counts::new, |mut acc, part| {
            acc.merge(part);
            acc
        })
}

#[cfg(test)]
mod tests {
    use super::count;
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
                "timburr-cluster-test-{}-{nanos}-{seq}.log",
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

    #[test]
    fn counts_the_whole_file_when_nothing_is_filtered() {
        let log =
            TempLog::new("timeout after 1ms\ntimeout after 2ms\nrefused\ntimeout after 3ms\n");
        let counts = count(
            &log.open(),
            None,
            &AtomicBool::new(false),
            &AtomicUsize::new(0),
        );

        assert_eq!(counts.distinct(), 2);
        assert_eq!(counts.total(), 4);
        let top = counts.top(10);
        assert_eq!(top[0].template, "timeout after <n>ms");
        assert_eq!(top[0].count, 3);
    }

    #[test]
    fn a_filtered_view_counts_only_the_lines_showing() {
        let log = TempLog::new("alpha 1\nbravo 2\nalpha 3\nbravo 4\n");
        let visible = vec![1u32, 3];
        let counts = count(
            &log.open(),
            Some(&visible),
            &AtomicBool::new(false),
            &AtomicUsize::new(0),
        );

        assert_eq!(counts.total(), 2);
        let top = counts.top(10);
        assert_eq!(top.len(), 1);
        assert_eq!(top[0].template, "bravo <n>");
        assert_eq!(top[0].first_line, 1);
    }

    #[test]
    fn a_cancelled_run_counts_nothing() {
        let log = TempLog::new("one 1\ntwo 2\n");
        let counts = count(
            &log.open(),
            None,
            &AtomicBool::new(true),
            &AtomicUsize::new(0),
        );
        assert_eq!(counts.total(), 0);
    }
}
