//! The log engine behind the Logs page: memory-mapped access, parallel line indexing, parallel
//! search, parsing, filters, merging and tracing. Copied from timburr-core on 2026-12-22 and owned
//! here from now on; timburr itself is never edited. See `docs/specs/logs.md`.

pub mod cluster;
pub mod concat;
pub mod custom;
pub mod filter;
pub mod histogram;
mod index;
pub mod merge;
pub mod minimap;
pub mod parse;
pub mod pretty;
mod search;
pub mod seek;
pub mod tail;
pub mod trace;
mod util;
pub mod view;
pub mod w3c;
pub mod when;
pub mod wrap;

pub use parse::Level;
pub use search::{MatchKind, Matcher, SearchProgress, SearchResult};
pub use util::{fmt_bytes, fmt_count, fmt_gap, fmt_micros, GAP_WIDTH};

use memmap2::Mmap;
use parking_lot::{Mutex, RwLock};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Shared, append-only index state. Written by the background indexer thread,
/// read by whichever UI thread is drawing.
pub struct IndexState {
    /// Byte offset where each line begins. Grows while indexing runs.
    line_starts: RwLock<Vec<u64>>,
    bytes_indexed: AtomicU64,
    index_micros: AtomicU64,
    done: AtomicBool,
    /// Grows when [`LogFile::poll_growth`] maps more of an appended file.
    total_bytes: AtomicU64,
    /// Set when the last indexed line has no newline yet, so it is still being written.
    trailing_partial: AtomicBool,
    /// Set while a [`crate::tail::Tailer`] is following this file. A file with no
    /// trailing newline is ambiguous on its own: it is either a log caught part
    /// way through a write, or a static file that simply ends without one. Only
    /// the first should hold its last line back, and only a follower knows which.
    following: AtomicBool,
}

impl IndexState {
    fn new(total_bytes: u64) -> Self {
        Self {
            line_starts: RwLock::new(Vec::new()),
            bytes_indexed: AtomicU64::new(0),
            index_micros: AtomicU64::new(0),
            done: AtomicBool::new(false),
            total_bytes: AtomicU64::new(total_bytes),
            trailing_partial: AtomicBool::new(false),
            following: AtomicBool::new(false),
        }
    }
}

/// Longest line ever handed to a caller. Anything longer is machine output (a
/// base64 blob, a minified payload), and laying out megabytes of text as one row
/// stalls any UI, so it is cut off for display.
pub const MAX_LINE_BYTES: usize = 64 * 1024;

/// Mappings a file may collect before growth starts being coalesced. Short
/// tails never reach it, so their polls stay immediate.
const REMAP_FREE_MAPPINGS: usize = 32;

/// Past that, new bytes that justify a fresh mapping on their own.
const REMAP_MIN_GROWTH_BYTES: u64 = 1024 * 1024;

/// And the longest a smaller append waits before it gets one anyway, so a log
/// that trickles still appears promptly.
const REMAP_MAX_DELAY: Duration = Duration::from_millis(750);

#[derive(Debug, Clone, Copy)]
pub struct Stats {
    pub file_bytes: u64,
    pub bytes_indexed: u64,
    pub line_count: usize,
    pub index_micros: u64,
    pub indexing_done: bool,
}

impl Stats {
    pub fn progress(&self) -> f32 {
        if self.file_bytes == 0 {
            return 1.0;
        }
        (self.bytes_indexed as f64 / self.file_bytes as f64) as f32
    }

    /// Indexing throughput in bytes per second, or None while still running.
    pub fn index_bytes_per_sec(&self) -> Option<f64> {
        if !self.indexing_done || self.index_micros == 0 {
            return None;
        }
        Some(self.file_bytes as f64 / (self.index_micros as f64 / 1_000_000.0))
    }
}

pub struct LogFile {
    pub path: PathBuf,
    /// Every mapping ever made for this file, oldest first. A mapping is fixed at
    /// the size it had when it was created, so following a growing file needs a new
    /// one. Entries are only ever appended, never removed or replaced, because
    /// `&str` values handed out earlier still point into the older mappings.
    maps: RwLock<Vec<Arc<Mmap>>>,
    state: Arc<IndexState>,
    /// Serialises [`LogFile::poll_growth`] so two pollers cannot index the same bytes twice.
    poll_lock: Mutex<()>,
    /// When the newest mapping was made, so small appends can be coalesced.
    last_remap: Mutex<Instant>,
}

impl LogFile {
    /// Maps the file and starts indexing on a background thread. Returns as soon
    /// as the mapping exists, so a UI can show the window before indexing ends.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let file = File::open(&path)?;
        let len = file.metadata()?.len();
        // SAFETY: the caller accepts that an external truncation of the file
        // while it is mapped is undefined. Log files are append-only in practice.
        let mmap = unsafe { Mmap::map(&file)? };
        let mmap = Arc::new(mmap);
        let state = Arc::new(IndexState::new(len));

        let (m, s) = (mmap.clone(), state.clone());
        std::thread::Builder::new()
            .name("timburr-index".into())
            .spawn(move || index::build(&m, &s))?;

        Ok(Self {
            path,
            maps: RwLock::new(vec![mmap]),
            state,
            poll_lock: Mutex::new(()),
            last_remap: Mutex::new(Instant::now()),
        })
    }

    /// Bytes of the newest mapping, borrowed for as long as `&self`.
    fn data(&self) -> &[u8] {
        let maps = self.maps.read();
        let Some(newest) = maps.last() else {
            return &[];
        };
        let (ptr, len) = (newest.as_ptr(), newest.len());
        drop(maps);
        if len == 0 {
            return &[];
        }
        // SAFETY: `ptr` addresses the pages of an `Mmap` owned by an `Arc` held in
        // `self.maps`. `poll_growth` only pushes onto that vector and never removes or
        // replaces an entry, so that `Arc` is never dropped while the `LogFile` lives,
        // and neither is the mapping it owns. The mapping is read-only and its pages
        // never move, so the address and length stay valid for the whole borrow of
        // `self`. A later push may reallocate the vector, which moves the `Arc`
        // handles but not the pages they point at.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    }

    fn data_len(&self) -> u64 {
        self.maps.read().last().map_or(0, |m| m.len()) as u64
    }

    /// How many lines have a known end offset, so they can be handed to a caller.
    fn readable(&self, indexed: usize) -> usize {
        let mut n = indexed;
        if !self.indexing_done() {
            n = n.saturating_sub(1);
        }
        // Held back only while something is following. A static file that ends
        // without a newline is complete, and hiding its last line would lose data.
        if self.state.trailing_partial.load(Ordering::Relaxed)
            && self.state.following.load(Ordering::Relaxed)
        {
            n = n.saturating_sub(1);
        }
        n
    }

    /// Tells the file whether anything is following it. Set by [`crate::tail::Tailer`].
    pub fn set_following(&self, following: bool) {
        self.state.following.store(following, Ordering::Relaxed);
    }

    /// Checks whether the file grew and, if so, maps it again and indexes only the
    /// appended bytes. Returns true when the number of readable lines went up.
    ///
    /// The old mapping is kept alive, so `&str` values handed out before the call
    /// stay valid. Later reads use the new mapping.
    ///
    /// A final line with no newline yet is held back until its newline arrives, so a
    /// half-written log line is never shown. A poll can therefore see new bytes and
    /// still return false.
    ///
    /// While the initial index is still running this returns `Ok(false)` and does
    /// nothing. A later poll picks the growth up.
    ///
    /// If the file is now shorter than what is already mapped it was truncated or
    /// replaced. The call returns `io::ErrorKind::InvalidData`, changes no state, and
    /// keeps serving the last good mapping. Reopen the path to follow the new file.
    pub fn poll_growth(&self) -> io::Result<bool> {
        if !self.indexing_done() {
            return Ok(false);
        }
        // Polling for growth is what following means, so a half-written last
        // line is held back from here on even if the caller drives the poll
        // itself rather than going through a `Tailer`.
        self.state.following.store(true, Ordering::Relaxed);
        let _guard = self.poll_lock.lock();

        let old_len = self.data_len();
        let on_disk = std::fs::metadata(&self.path)?.len();
        if on_disk == old_len {
            return Ok(false);
        }
        if on_disk < old_len {
            return Err(shrank(&self.path, old_len, on_disk));
        }
        // Every mapping ever made is kept alive, because line text handed out
        // earlier still points into it, so a long tail would otherwise hold one
        // mapping per poll forever. Throttling only starts once enough have
        // piled up to be worth worrying about, which keeps a poll straight
        // after an append returning the new lines at once, as callers expect.
        let held = self.maps.read().len();
        if held >= REMAP_FREE_MAPPINGS {
            let grown = on_disk - old_len;
            let waited = self.last_remap.lock().elapsed();
            if grown < REMAP_MIN_GROWTH_BYTES && waited < REMAP_MAX_DELAY {
                return Ok(false);
            }
        }

        let file = File::open(&self.path)?;
        // SAFETY: same contract as `open`. An external truncation while the file is
        // mapped is undefined, and log files are append-only in practice.
        let map = Arc::new(unsafe { Mmap::map(&file)? });
        let new_len = map.len() as u64;
        if new_len < old_len {
            return Err(shrank(&self.path, old_len, new_len));
        }
        if new_len == old_len {
            return Ok(false);
        }

        *self.last_remap.lock() = Instant::now();
        let before = self.line_count();
        let data = &map[..];

        {
            // The mapping and its line starts are published together, so a reader
            // drawing mid-update never pairs the new end of file with the old
            // last line and draws the whole appended chunk as one row.
            let mut ls = self.state.line_starts.write();
            self.maps.write().push(map.clone());
            let from = old_len as usize;
            if from == 0 {
                if ls.is_empty() {
                    ls.push(0);
                }
            } else if data[from - 1] == b'\n' && ls.last() != Some(&old_len) {
                // Indexing drops the offset just past a final newline, since nothing
                // started there yet. The appended bytes make it a line start.
                ls.push(old_len);
            }
            for off in memchr::memchr_iter(b'\n', &data[from..]) {
                ls.push(old_len + off as u64 + 1);
            }
            if ls.last() == Some(&new_len) {
                ls.pop();
            }
        }

        self.state
            .trailing_partial
            .store(data[new_len as usize - 1] != b'\n', Ordering::Relaxed);
        self.state.total_bytes.store(new_len, Ordering::Relaxed);
        self.state.bytes_indexed.store(new_len, Ordering::Relaxed);
        Ok(self.line_count() > before)
    }

    /// True when the last poll found a line still being written.
    pub fn is_growing(&self) -> bool {
        self.state.trailing_partial.load(Ordering::Relaxed)
    }

    pub fn stats(&self) -> Stats {
        Stats {
            file_bytes: self.state.total_bytes.load(Ordering::Relaxed),
            bytes_indexed: self.state.bytes_indexed.load(Ordering::Relaxed),
            line_count: self.state.line_starts.read().len(),
            index_micros: self.state.index_micros.load(Ordering::Relaxed),
            indexing_done: self.state.done.load(Ordering::Relaxed),
        }
    }

    /// Number of lines that can be read right now.
    ///
    /// While indexing runs the final entry is the start of a line whose end is
    /// not known yet, so it is held back. Reporting it would let a caller ask for
    /// a line that appears to run to the end of the file. A line still being
    /// appended to is held back for the same reason.
    pub fn line_count(&self) -> usize {
        let len = self.state.line_starts.read().len();
        self.readable(len)
    }

    pub fn file_bytes(&self) -> u64 {
        self.state.total_bytes.load(Ordering::Relaxed)
    }

    pub fn indexing_done(&self) -> bool {
        self.state.done.load(Ordering::Relaxed)
    }

    /// Line holding `byte`, or None while indexing has not reached that far.
    ///
    /// Answering early would name the last line indexed so far, which is not the
    /// line the caller asked about, so an unreached offset gives None instead.
    pub fn line_at_byte(&self, byte: u64) -> Option<usize> {
        if byte >= self.file_bytes() {
            return None;
        }
        let (after, known) = {
            let starts = self.state.line_starts.read();
            (starts.partition_point(|s| *s <= byte), starts.len())
        };
        // Sitting past the last indexed start means indexing has not reached this
        // offset yet, so the line it lands on is not known.
        if after == 0 || (after == known && !self.indexing_done()) {
            return None;
        }
        Some(after - 1)
    }

    /// Borrowed view of `count` lines starting at `start`, trailing newline removed.
    /// The read lock is released before any byte slicing, so this never stalls the indexer.
    pub fn lines(&self, start: usize, count: usize) -> Vec<&str> {
        let offsets = self.window_offsets(start, count);
        if offsets.len() < 2 {
            return Vec::new();
        }
        let data = self.data();
        offsets
            .windows(2)
            .map(|w| slice_line(data, w[0], w[1]))
            .collect()
    }

    /// Same as [`LogFile::lines`] but without the display cut, so a caller that
    /// scans sees what `search` sees. Filtering has to agree with search about
    /// what a line contains, and a line over [`MAX_LINE_BYTES`] is where they
    /// would otherwise disagree.
    pub fn lines_full(&self, start: usize, count: usize) -> Vec<&str> {
        let offsets = self.window_offsets(start, count);
        if offsets.len() < 2 {
            return Vec::new();
        }
        let data = self.data();
        offsets
            .windows(2)
            .map(|w| slice_line_limited(data, w[0], w[1], false))
            .collect()
    }

    /// Same as [`lines`], but the caller supplies the line numbers (used by a filtered view).
    pub fn lines_at(&self, numbers: &[u32]) -> Vec<&str> {
        let ls = self.state.line_starts.read();
        let file_len = self.data_len();
        let readable = self.readable(ls.len());
        let pairs: Vec<(u64, u64)> = numbers
            .iter()
            .filter_map(|&n| {
                let i = n as usize;
                // See window_offsets: the end is only known once the next start is.
                if i >= readable {
                    return None;
                }
                let s = *ls.get(i)?;
                let e = ls.get(i + 1).copied().unwrap_or(file_len);
                Some((s, e))
            })
            .collect();
        drop(ls);
        let data = self.data();
        pairs
            .into_iter()
            .map(|(s, e)| slice_line(data, s, e))
            .collect()
    }

    pub fn line(&self, n: usize) -> Option<&str> {
        self.lines(n, 1).into_iter().next()
    }

    fn window_offsets(&self, start: usize, count: usize) -> Vec<u64> {
        let ls = self.state.line_starts.read();
        // Only lines whose following start is known can be read. Falling back to
        // EOF for the last one would hand back a "line" covering the whole
        // unindexed remainder of the file.
        let readable = self.readable(ls.len());
        let end = start.saturating_add(count).min(readable);
        if start >= end {
            return Vec::new();
        }
        let mut v = Vec::with_capacity(end - start + 1);
        v.extend_from_slice(&ls[start..end]);
        v.push(ls.get(end).copied().unwrap_or_else(|| self.data_len()));
        v
    }

    /// Scan every indexed line for `matcher`, returning the matching line numbers.
    /// Runs across all cores. `cancel` is polled per block so a superseded search stops early.
    pub fn search(
        &self,
        matcher: &Matcher,
        cancel: &AtomicBool,
        progress: &SearchProgress,
    ) -> SearchResult {
        let newest = self.maps.read().last().cloned();
        match newest {
            Some(m) => search::run(&m, &self.state.line_starts, matcher, cancel, progress),
            None => SearchResult::default(),
        }
    }

    /// Byte ranges inside a single line that `matcher` hits, for highlighting.
    pub fn highlight(&self, matcher: &Matcher, line: &str) -> Vec<(usize, usize)> {
        matcher.ranges(line.as_bytes())
    }
}

fn shrank(path: &Path, was: u64, now: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{} shrank from {was} to {now} bytes", path.display()),
    )
}

fn slice_line(data: &[u8], start: u64, end: u64) -> &str {
    slice_line_limited(data, start, end, true)
}

/// `limit` applies [`MAX_LINE_BYTES`]. It is a display cost, so a caller that
/// scans rather than draws passes false and sees the whole line, the way
/// `search` already does by reading the mapped bytes directly.
fn slice_line_limited(data: &[u8], start: u64, end: u64, limit: bool) -> &str {
    let s = start as usize;
    let mut e = (end as usize).min(data.len());
    if e > s && data[e - 1] == b'\n' {
        e -= 1;
    }
    if e > s && data[e - 1] == b'\r' {
        e -= 1;
    }
    if limit && e - s > MAX_LINE_BYTES {
        e = s + MAX_LINE_BYTES;
        // Never split a UTF-8 sequence: step back off any continuation byte.
        while e > s && data[e] & 0xC0 == 0x80 {
            e -= 1;
        }
    }
    match std::str::from_utf8(&data[s..e]) {
        Ok(text) => text,
        // One stray byte must not hide the whole line, so show what does decode.
        Err(bad) => std::str::from_utf8(&data[s..s + bad.valid_up_to()]).unwrap_or(""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_bad_byte_keeps_the_rest_of_the_line() {
        // A Latin-1 writer puts 0xE9 where an accent belongs. Throwing the whole
        // line away hid text the user needs, while search still matched it.
        let data = b"2026-01-31 09:00:00 INFO caf\xe9 opened";
        let line = slice_line(data, 0, data.len() as u64);
        assert_eq!(line, "2026-01-31 09:00:00 INFO caf");
    }

    #[test]
    fn a_valid_line_is_returned_whole_without_its_ending() {
        let data = b"hello world\r\n";
        assert_eq!(slice_line(data, 0, data.len() as u64), "hello world");
    }

    #[test]
    fn a_static_file_with_no_trailing_newline_still_shows_its_last_line() {
        // The bytes cannot say whether a file ends mid-write or simply ends, so
        // the last line is held back only while something is following. Nothing
        // follows this one, so all three lines are readable.
        let path = std::env::temp_dir().join(format!("timburr-static-{}.log", std::process::id()));
        std::fs::write(
            &path,
            "one
two
three",
        )
        .unwrap();
        let log = LogFile::open(&path).unwrap();
        while !log.indexing_done() {
            std::thread::yield_now();
        }
        assert_eq!(log.line_count(), 3);
        assert_eq!(log.line(2), Some("three"));
        drop(log);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_byte_offset_resolves_to_the_line_holding_it() {
        let path = std::env::temp_dir().join(format!("timburr-atbyte-{}.log", std::process::id()));
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        let log = LogFile::open(&path).unwrap();
        while !log.indexing_done() {
            std::thread::yield_now();
        }

        assert_eq!(log.line_at_byte(0), Some(0));
        assert_eq!(log.line_at_byte(3), Some(0));
        assert_eq!(log.line_at_byte(4), Some(1));
        assert_eq!(log.line_at_byte(8), Some(2));
        // Past the end of a finished file there is no line to name.
        assert_eq!(log.line_at_byte(14), None);

        drop(log);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_long_line_is_cut_on_a_char_boundary() {
        // The cut is a display limit, so it must never split a character.
        let mut text = "e\u{0301}".repeat(MAX_LINE_BYTES);
        text.push('\n');
        let data = text.as_bytes();
        let line = slice_line(data, 0, data.len() as u64);
        assert!(line.len() <= MAX_LINE_BYTES);
        assert!(text.starts_with(line));
    }
}
