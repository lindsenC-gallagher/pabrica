//! Joining a rotated set in the background.
//!
//! A set can run to hundreds of files and hundreds of megabytes. Copying that on
//! the UI thread freezes the window for as long as the disk takes, so the copy
//! runs on a worker and the tab tails the file it is filling.
//!
//! The output is a file rather than memory for the same reason every other tab
//! is: the engine memory-maps what it reads, so the pages of a joined set the
//! user never scrolls to are never faulted in, and a set larger than RAM still
//! opens.

use crate::concat::{self, Joined, Part, Progress};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

/// A join running on a worker thread, writing into a file a tab can tail.
pub struct Join {
    path: PathBuf,
    parts: Vec<Part>,
    /// Sum of the parts, for the share written so far.
    total: u64,
    progress: Arc<Progress>,
    rx: Option<Receiver<std::io::Result<Joined>>>,
    /// Set once the worker has reported, so the tab is only finished once.
    done: bool,
}

impl Join {
    /// Starts the copy and returns at once. `out` is created by the caller, so
    /// the name is already claimed.
    pub fn start(parts: Vec<Part>, out: PathBuf) -> Self {
        let total = concat::total_bytes(&parts);
        let progress = Arc::new(Progress::default());
        let (tx, rx) = channel();

        let (worker_parts, worker_out, worker_progress) =
            (parts.clone(), out.clone(), progress.clone());
        let spawned = std::thread::Builder::new()
            .name("timburr-join".into())
            .spawn(move || {
                let result = concat::write_concatenated_reporting(
                    &worker_parts,
                    &worker_out,
                    &worker_progress,
                );
                let _ = tx.send(result);
            });

        Self {
            path: out,
            parts,
            total,
            progress,
            // A thread that will not start is a join that finished with nothing,
            // which the first poll reports as the error it is.
            rx: spawned.ok().map(|_| rx),
            done: false,
        }
    }

    /// File the joined log is being written to. Open and tail this.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn part_count(&self) -> usize {
        self.parts.len()
    }

    /// Share of the set copied so far, from 0 to 1.
    pub fn fraction(&self) -> f32 {
        if self.total == 0 {
            return 1.0;
        }
        (self.progress.written() as f32 / self.total as f32).clamp(0.0, 1.0)
    }

    pub fn running(&self) -> bool {
        !self.done
    }

    /// Takes the outcome when the worker has one. `None` while it is still
    /// copying, and once the outcome has already been taken.
    pub fn poll(&mut self) -> Option<std::io::Result<Joined>> {
        if self.done {
            return None;
        }
        let outcome = match &self.rx {
            Some(rx) => rx.try_recv().ok()?,
            None => Err(std::io::Error::other("could not start the join thread")),
        };
        self.done = true;
        Some(outcome)
    }

    /// Stops the copy. The half-written file is the caller's to remove.
    pub fn cancel(&self) {
        self.progress.cancel();
    }
}

impl Drop for Join {
    fn drop(&mut self) {
        // The worker holds its own handle on the progress, so it is left to
        // notice and end on its own rather than being joined here.
        self.cancel();
    }
}
