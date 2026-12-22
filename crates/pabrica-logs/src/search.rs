//! Parallel search over the indexed lines.
//!
//! A plain substring goes through `memchr::memmem`, which is much faster than a
//! regex for the common case. Anything else compiles to a byte regex. Results are
//! line numbers, deduplicated per line, so the total is bounded by the line count.

use memmap2::Mmap;
use parking_lot::RwLock;
use rayon::prelude::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

/// Lines per parallel task. Big enough to amortise the offset copy, small
/// enough to keep every core busy on a mid-sized file.
const BLOCK_LINES: usize = 65_536;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchKind {
    /// Case-sensitive substring.
    Literal,
    /// Case-insensitive substring.
    LiteralNoCase,
    /// Regular expression.
    Regex,
    /// Case-insensitive regular expression.
    RegexNoCase,
}

// See the note on filter::Pattern: boxing the Finder would cost more than the
// 288 bytes it saves, because this is read on every match.
#[allow(clippy::large_enum_variant)]
pub enum Matcher {
    Literal(memchr::memmem::Finder<'static>),
    Regex(regex::bytes::Regex),
}

impl Matcher {
    pub fn new(pattern: &str, kind: MatchKind) -> Result<Self, String> {
        if pattern.is_empty() {
            return Err("pattern is empty".into());
        }
        match kind {
            MatchKind::Literal => Ok(Matcher::Literal(
                memchr::memmem::Finder::new(pattern.as_bytes()).into_owned(),
            )),
            MatchKind::LiteralNoCase => build_regex(&regex::escape(pattern), true),
            MatchKind::Regex => build_regex(pattern, false),
            MatchKind::RegexNoCase => build_regex(pattern, true),
        }
    }

    /// Calls `f` with the start offset of every match, in increasing order.
    #[inline]
    fn for_each_match(&self, hay: &[u8], mut f: impl FnMut(usize)) {
        match self {
            Matcher::Literal(finder) => {
                for off in finder.find_iter(hay) {
                    f(off);
                }
            }
            Matcher::Regex(re) => {
                for m in re.find_iter(hay) {
                    f(m.start());
                }
            }
        }
    }

    /// Whether this slice matches at all, allocating nothing. For checking one
    /// line at a time, where the positions are not wanted.
    pub fn is_match(&self, hay: &[u8]) -> bool {
        match self {
            Matcher::Literal(finder) => finder.find(hay).is_some(),
            Matcher::Regex(re) => re.is_match(hay),
        }
    }

    /// Match ranges inside one short slice, for highlighting a visible row.
    pub fn ranges(&self, hay: &[u8]) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        match self {
            Matcher::Literal(finder) => {
                let n = finder.needle().len();
                for off in finder.find_iter(hay) {
                    out.push((off, off + n));
                }
            }
            Matcher::Regex(re) => {
                for m in re.find_iter(hay) {
                    if m.end() > m.start() {
                        out.push((m.start(), m.end()));
                    }
                }
            }
        }
        out
    }
}

fn build_regex(pattern: &str, no_case: bool) -> Result<Matcher, String> {
    regex::bytes::RegexBuilder::new(pattern)
        .case_insensitive(no_case)
        .unicode(false)
        .multi_line(false)
        .build()
        .map(Matcher::Regex)
        .map_err(|e| e.to_string())
}

#[derive(Default)]
pub struct SearchProgress {
    pub blocks_done: AtomicU64,
    pub blocks_total: AtomicU64,
}

impl SearchProgress {
    pub fn reset(&self) {
        self.blocks_done.store(0, Ordering::Relaxed);
        self.blocks_total.store(0, Ordering::Relaxed);
    }

    pub fn fraction(&self) -> f32 {
        let total = self.blocks_total.load(Ordering::Relaxed);
        if total == 0 {
            return 0.0;
        }
        self.blocks_done.load(Ordering::Relaxed) as f32 / total as f32
    }
}

#[derive(Debug, Default, Clone)]
pub struct SearchResult {
    /// Matching line numbers, ascending.
    pub lines: Vec<u32>,
    pub micros: u64,
    pub cancelled: bool,
}

pub fn run(
    mmap: &Mmap,
    line_starts: &RwLock<Vec<u64>>,
    matcher: &Matcher,
    cancel: &AtomicBool,
    progress: &SearchProgress,
) -> SearchResult {
    let t0 = Instant::now();
    let file_len = mmap.len() as u64;
    let n_lines = line_starts.read().len();
    if n_lines == 0 {
        return SearchResult::default();
    }

    let n_blocks = n_lines.div_ceil(BLOCK_LINES);
    progress.blocks_done.store(0, Ordering::Relaxed);
    progress
        .blocks_total
        .store(n_blocks as u64, Ordering::Relaxed);

    let blocks: Vec<Vec<u32>> = (0..n_blocks)
        .into_par_iter()
        .map(|b| {
            if cancel.load(Ordering::Relaxed) {
                return Vec::new();
            }
            let lo = b * BLOCK_LINES;
            let hi = ((b + 1) * BLOCK_LINES).min(n_lines);

            // Copy this block's offsets so the indexer is never blocked by a long search.
            let offsets: Vec<u64> = {
                let ls = line_starts.read();
                let hi = hi.min(ls.len());
                if lo >= hi {
                    return Vec::new();
                }
                let mut v = Vec::with_capacity(hi - lo + 1);
                v.extend_from_slice(&ls[lo..hi]);
                v.push(ls.get(hi).copied().unwrap_or(file_len));
                v
            };

            let start = offsets[0] as usize;
            let end = (*offsets.last().unwrap() as usize).min(mmap.len());
            let hay = &mmap[start..end];

            let mut out: Vec<u32> = Vec::new();
            // Matches arrive in increasing order, so walk the offsets with a cursor
            // instead of binary searching for every hit.
            let mut cursor = 0usize;
            matcher.for_each_match(hay, |off| {
                let abs = (start + off) as u64;
                while cursor + 1 < offsets.len() && offsets[cursor + 1] <= abs {
                    cursor += 1;
                }
                let line = (lo + cursor) as u32;
                if out.last() != Some(&line) {
                    out.push(line);
                }
            });

            progress.blocks_done.fetch_add(1, Ordering::Relaxed);
            out
        })
        .collect();

    let cancelled = cancel.load(Ordering::Relaxed);
    let total: usize = blocks.iter().map(Vec::len).sum();
    let mut lines = Vec::with_capacity(total);
    for b in blocks {
        lines.extend_from_slice(&b);
    }

    SearchResult {
        lines,
        micros: t0.elapsed().as_micros() as u64,
        cancelled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    /// A file backed mapping plus the line-start table `run` expects, built by a
    /// plain scan so the test never depends on the indexer it is checking against.
    fn mapped(text: &str, name: &str) -> (Mmap, RwLock<Vec<u64>>, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!(
            "timburr-search-test-{}-{name}.log",
            std::process::id()
        ));
        let mut f = File::create(&path).unwrap();
        f.write_all(text.as_bytes()).unwrap();
        f.sync_all().unwrap();
        drop(f);
        let file = File::open(&path).unwrap();
        let mmap = unsafe { Mmap::map(&file).unwrap() };
        let mut starts = vec![0u64];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' && i + 1 < text.len() {
                starts.push((i + 1) as u64);
            }
        }
        (mmap, RwLock::new(starts), path)
    }

    fn find(text: &str, needle: &str, name: &str) -> Vec<u32> {
        let (mmap, starts, path) = mapped(text, name);
        let matcher = Matcher::new(needle, MatchKind::Literal).unwrap();
        let result = run(
            &mmap,
            &starts,
            &matcher,
            &AtomicBool::new(false),
            &SearchProgress::default(),
        );
        drop(mmap);
        let _ = std::fs::remove_file(&path);
        assert!(!result.cancelled);
        result.lines
    }

    #[test]
    fn a_match_on_either_side_of_a_block_boundary_lands_on_the_right_line() {
        // The file is split into BLOCK_LINES blocks searched in parallel, and
        // inside a block the match offset walks a cursor over that block's own
        // line starts. The boundary is where that arithmetic can slip, and it
        // was never exercised.
        let last_of_block = BLOCK_LINES - 1;
        let mut text = String::with_capacity(BLOCK_LINES * 8 + 64);
        for i in 0..BLOCK_LINES + 3 {
            if i == last_of_block || i == BLOCK_LINES {
                text.push_str("NEEDLE here\n");
            } else {
                text.push_str("filler line\n");
            }
        }
        assert_eq!(
            find(&text, "NEEDLE", "boundary"),
            vec![last_of_block as u32, BLOCK_LINES as u32]
        );
    }

    #[test]
    fn every_line_can_match_without_duplicates() {
        let text = "aaa\n".repeat(BLOCK_LINES + 5);
        let hits = find(&text, "aaa", "dense");
        assert_eq!(hits.len(), BLOCK_LINES + 5);
        assert!(hits.windows(2).all(|w| w[0] < w[1]), "sorted and unique");
    }

    #[test]
    fn several_matches_on_one_line_report_that_line_once() {
        let text = "one x x x\ntwo\nthree x\n";
        assert_eq!(find(text, "x", "dupes"), vec![0, 2]);
    }

    #[test]
    fn a_file_with_no_lines_finds_nothing() {
        let (mmap, _, path) = mapped("", "empty");
        let matcher = Matcher::new("x", MatchKind::Literal).unwrap();
        let result = run(
            &mmap,
            &RwLock::new(Vec::new()),
            &matcher,
            &AtomicBool::new(false),
            &SearchProgress::default(),
        );
        drop(mmap);
        let _ = std::fs::remove_file(&path);
        assert!(result.lines.is_empty());
    }
}
