//! Parallel newline indexing.
//!
//! The file is walked in sequential waves so the UI sees progress a few times
//! per gigabyte. Each wave is split into chunks scanned in parallel with
//! `memchr`, which uses SIMD and runs at several GB/s on a modern core.

use crate::IndexState;
use memmap2::Mmap;
use rayon::prelude::*;
use std::sync::atomic::Ordering;
use std::time::Instant;

/// Bytes per progress update. Smaller means smoother progress, more lock traffic.
const WAVE_BYTES: usize = 128 * 1024 * 1024;
/// Bytes per parallel task inside a wave.
const CHUNK_BYTES: usize = 2 * 1024 * 1024;

pub fn build(mmap: &Mmap, state: &IndexState) {
    let t0 = Instant::now();
    let data = &mmap[..];
    let total = data.len();

    {
        let mut ls = state.line_starts.write();
        ls.clear();
        if total > 0 {
            ls.push(0);
        }
    }

    let mut pos = 0usize;
    let mut reserved = false;

    while pos < total {
        let end = (pos + WAVE_BYTES).min(total);
        let wave = &data[pos..end];

        let parts: Vec<Vec<u64>> = wave
            .par_chunks(CHUNK_BYTES)
            .enumerate()
            .map(|(i, chunk)| {
                let base = (pos + i * CHUNK_BYTES) as u64;
                let mut starts = Vec::with_capacity(chunk.len() / 48);
                for off in memchr::memchr_iter(b'\n', chunk) {
                    starts.push(base + off as u64 + 1);
                }
                starts
            })
            .collect();

        {
            let mut ls = state.line_starts.write();
            if !reserved {
                // Estimate the final line count from the first wave so the vector
                // grows once rather than doubling a dozen times on a huge file.
                let seen: usize = parts.iter().map(Vec::len).sum();
                if seen > 0 {
                    let est = (seen as f64 * (total as f64 / (end - pos) as f64)) as usize;
                    let have = ls.len();
                    ls.reserve(est.saturating_sub(have) + 1024);
                }
                reserved = true;
            }
            for p in parts {
                ls.extend_from_slice(&p);
            }
        }

        state.bytes_indexed.store(end as u64, Ordering::Relaxed);
        pos = end;
    }

    {
        // A file ending in a newline produces a start offset at EOF, which is not a line.
        let mut ls = state.line_starts.write();
        if ls.last() == Some(&(total as u64)) {
            ls.pop();
        }
        ls.shrink_to_fit();
    }

    // A file whose last byte is not a newline was caught part way through a
    // line. poll_growth records the same thing after an append, and `readable`
    // only acts on it while a tailer is following.
    let ends_mid_line = total > 0 && data[total - 1] != b'\n';
    state
        .trailing_partial
        .store(ends_mid_line, Ordering::Relaxed);

    state
        .index_micros
        .store(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
    state.done.store(true, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IndexState;
    use std::fs::File;
    use std::io::Write;

    /// Line starts worked out by a plain scan, to check the parallel one against.
    fn expected(text: &str) -> Vec<u64> {
        let mut out = vec![0u64];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' && i + 1 < text.len() {
                out.push((i + 1) as u64);
            }
        }
        if text.is_empty() {
            out.clear();
        }
        out
    }

    fn indexed(text: &str, name: &str) -> (Vec<u64>, bool) {
        let path = std::env::temp_dir().join(format!(
            "timburr-index-test-{}-{name}.log",
            std::process::id()
        ));
        let mut f = File::create(&path).unwrap();
        f.write_all(text.as_bytes()).unwrap();
        f.sync_all().unwrap();
        drop(f);
        let file = File::open(&path).unwrap();
        let mmap = unsafe { Mmap::map(&file).unwrap() };
        let state = IndexState::new(text.len() as u64);
        build(&mmap, &state);
        let starts = state.line_starts.read().clone();
        let partial = state.trailing_partial.load(Ordering::Relaxed);
        drop(mmap);
        let _ = std::fs::remove_file(&path);
        (starts, partial)
    }

    #[test]
    fn a_newline_exactly_on_a_chunk_boundary_is_indexed_once() {
        // Chunks are scanned in parallel and their offset lists joined back in
        // order, so a newline landing on a boundary is where a line could be
        // dropped or counted twice.
        let line = "x".repeat(15) + "\n"; // 16 bytes, divides CHUNK_BYTES exactly
        let text = line.repeat(CHUNK_BYTES / 16 + 3);
        let (starts, partial) = indexed(&text, "chunk");
        assert_eq!(starts, expected(&text));
        assert!(!partial, "the file ends with a newline");
    }

    #[test]
    fn a_file_ending_mid_line_is_marked_partial() {
        let (starts, partial) = indexed("one\ntwo\nhalf a li", "partial");
        assert_eq!(starts, vec![0, 4, 8]);
        assert!(partial, "the last line has no newline yet");
    }

    #[test]
    fn an_empty_file_indexes_to_nothing() {
        let (starts, partial) = indexed("", "empty");
        assert!(starts.is_empty());
        assert!(!partial);
    }

    #[test]
    fn a_file_of_only_newlines_gives_one_start_per_line() {
        let (starts, _) = indexed("\n\n\n", "newlines");
        assert_eq!(starts, vec![0, 1, 2]);
    }
}
