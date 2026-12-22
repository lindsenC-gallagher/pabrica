//! Word wrap for the log view.
//!
//! The viewer draws with egui's `show_rows`, which wants a total row count and
//! a fixed row height, and only builds the rows on screen. With wrap on, one
//! file line can cover several display rows, so the view needs a map from
//! display row back to (line, segment). [`WrapIndex`] is that map.
//!
//! The log font is monospace, so a segment is a number of characters rather
//! than a measured width, which makes the whole module arithmetic instead of
//! text layout. Columns are counted in `char`s. A double-width CJK glyph and a
//! combining mark each count as one column, so a line of those wraps wider or
//! narrower than it looks on screen. That is a known limit and is not handled
//! here.

use rayon::prelude::*;

/// Splits one line into the segments it occupies when wrapped at `cols`
/// characters. Breaks at whitespace where it can, and hard breaks a run
/// longer than `cols`. Always returns at least one segment, even for an
/// empty line, because an empty line still occupies a row.
///
/// `cols == 0` means no wrapping, so the whole line comes back as one segment.
pub fn segments(text: &str, cols: usize) -> Vec<&str> {
    let mut out = Vec::new();
    for_each_segment(text, cols, |s| out.push(s));
    out
}

/// How many segments `text` occupies. Must agree with `segments().len()` for
/// every input, because the index is built from this and rendered from that.
/// Both run the same splitter, so they cannot drift apart.
pub fn segment_count(text: &str, cols: usize) -> u32 {
    let mut n = 0u32;
    for_each_segment(text, cols, |_| n = n.saturating_add(1));
    n
}

/// The one splitter both public functions run, so they always agree.
fn for_each_segment<'a>(text: &'a str, cols: usize, mut emit: impl FnMut(&'a str)) {
    if cols == 0 || text.is_empty() {
        emit(text);
        return;
    }

    let mut start = 0usize;
    let mut continuation = false;
    loop {
        if continuation {
            // A continuation drops the whitespace it starts with, the way a text
            // editor does. Trailing whitespace on the line goes with it.
            let rest = &text[start..];
            start += rest.len() - rest.trim_start().len();
            if start == text.len() {
                return;
            }
        }
        continuation = true;

        match break_point(text, start, cols) {
            Some(cut) => {
                emit(&text[start..cut]);
                start = cut;
            }
            None => {
                emit(&text[start..]);
                return;
            }
        }
    }
}

/// Byte index to cut the segment starting at `start`, or None when the rest of
/// the line fits in `cols` characters. The cut is always past `start`, so the
/// caller always moves forward and never emits an empty segment.
fn break_point(text: &str, start: usize, cols: usize) -> Option<usize> {
    let mut last_break = None;
    let mut seen_word = false;
    let mut prev_was_space = false;

    for (taken, (i, ch)) in text[start..].char_indices().enumerate() {
        if taken == cols {
            let end = start + i;
            // The segment is full. A whitespace character next is dropped by the
            // continuation anyway, so cutting right here loses nothing.
            if ch.is_whitespace() {
                return Some(end);
            }
            // Otherwise back up to the last whitespace run inside the segment.
            // With none, this is one run of non-whitespace and it hard breaks.
            return Some(last_break.unwrap_or(end));
        }
        if ch.is_whitespace() {
            if seen_word && !prev_was_space {
                last_break = Some(start + i);
            }
            prev_was_space = true;
        } else {
            seen_word = true;
            prev_was_space = false;
        }
    }
    None
}

/// Maps display rows to file lines when wrapping is on.
///
/// Storage is one cumulative row count per line, 8 bytes each. A 10 million
/// line file therefore costs 80 MB, which is why [`WrapIndex::memory_bytes`]
/// exists and why [`WrapIndex::identity`] allocates nothing at all.
pub struct WrapIndex {
    cols: usize,
    line_count: usize,
    /// Row just past each line, so line `i` starts at `ends[i - 1]` and line 0
    /// starts at 0. Empty means the identity index, where one line is one row.
    ends: Vec<u64>,
    total_rows: u64,
}

impl WrapIndex {
    /// Builds the index. `segments_of` gives the segment count of a line and is
    /// called once per line, in parallel, so it must be `Sync`.
    ///
    /// A count of 0 is read as 1, because every line occupies at least one row.
    pub fn build(
        line_count: usize,
        cols: usize,
        segments_of: impl Fn(usize) -> u32 + Sync,
    ) -> Self {
        if line_count == 0 {
            return Self {
                cols,
                line_count: 0,
                ends: Vec::new(),
                total_rows: 0,
            };
        }

        // Counted in parallel, then summed in place so the index allocates once.
        let mut ends: Vec<u64> = (0..line_count)
            .into_par_iter()
            .map(|i| u64::from(segments_of(i).max(1)))
            .collect();

        let mut total = 0u64;
        for e in ends.iter_mut() {
            total = total.saturating_add(*e);
            *e = total;
        }

        Self {
            cols,
            line_count,
            ends,
            total_rows: total,
        }
    }

    /// An index for a file shown unwrapped, where one line is one row.
    /// Allocates nothing, because the arithmetic is the identity.
    pub fn identity(line_count: usize) -> Self {
        Self {
            cols: 0,
            line_count,
            ends: Vec::new(),
            total_rows: line_count as u64,
        }
    }

    fn is_identity(&self) -> bool {
        self.ends.is_empty()
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn line_count(&self) -> usize {
        self.line_count
    }

    /// Total display rows, which is what `show_rows` is given.
    pub fn total_rows(&self) -> u64 {
        self.total_rows
    }

    /// The line a display row belongs to, and which segment of it, zero based.
    /// Binary search, because this runs for every visible row on every frame.
    pub fn row_to_line(&self, row: u64) -> Option<(usize, u32)> {
        if row >= self.total_rows {
            return None;
        }
        if self.is_identity() {
            return Some((row as usize, 0));
        }
        let line = self.ends.partition_point(|&end| end <= row);
        let start = if line == 0 { 0 } else { self.ends[line - 1] };
        Some((line, (row - start) as u32))
    }

    /// The first display row of a line.
    pub fn line_to_row(&self, line: usize) -> Option<u64> {
        if line >= self.line_count {
            return None;
        }
        if self.is_identity() {
            return Some(line as u64);
        }
        Some(if line == 0 { 0 } else { self.ends[line - 1] })
    }

    /// How many display rows a line occupies, or 0 when the line is out of range.
    pub fn segments_for(&self, line: usize) -> u32 {
        if line >= self.line_count {
            return 0;
        }
        if self.is_identity() {
            return 1;
        }
        let start = if line == 0 { 0 } else { self.ends[line - 1] };
        (self.ends[line] - start) as u32
    }

    /// Bytes this index occupies, so the caller can decide whether to build one.
    pub fn memory_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.ends.capacity() * std::mem::size_of::<u64>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic xorshift, so the generated cases are the same every run.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    /// Everything that is not whitespace, in order. Wrapping may drop
    /// whitespace but must never lose or reorder anything else.
    fn squeeze(s: &str) -> String {
        s.chars().filter(|c| !c.is_whitespace()).collect()
    }

    fn random_line(rng: &mut Rng) -> String {
        const POOL: [char; 12] = [
            'a', 'b', 'c', 'z', ' ', ' ', ' ', '\t', 'é', '日', '🦀', '-',
        ];
        let len = rng.below(60);
        (0..len).map(|_| POOL[rng.below(POOL.len())]).collect()
    }

    fn check_invariants(text: &str, cols: usize) {
        let segs = segments(text, cols);
        assert_eq!(
            segs.len() as u32,
            segment_count(text, cols),
            "disagreement on {text:?} at cols {cols}"
        );
        assert!(!segs.is_empty(), "no segments for {text:?} at cols {cols}");

        for s in &segs {
            if cols > 0 {
                assert!(
                    s.chars().count() <= cols,
                    "segment {s:?} too wide for cols {cols} in {text:?}"
                );
            }
            if !text.is_empty() {
                assert!(!s.is_empty(), "empty segment from {text:?} at cols {cols}");
            }
        }

        assert_eq!(
            squeeze(&segs.concat()),
            squeeze(text),
            "content lost from {text:?} at cols {cols}"
        );
    }

    #[test]
    fn splits_the_awkward_cases() {
        assert_eq!(segments("", 5), [""]);
        assert_eq!(segments("abc", 5), ["abc"]);
        assert_eq!(segments("abcde", 5), ["abcde"]);
        assert_eq!(segments("hello world", 7), ["hello", "world"]);
        assert_eq!(segments("one two three", 5), ["one", "two", "three"]);
        assert_eq!(segments("abcdefgh", 5), ["abcde", "fgh"]);
        assert_eq!(
            segments("aaaaaaa bbbbbbb", 3),
            ["aaa", "aaa", "a", "bbb", "bbb", "b"]
        );
        assert_eq!(segments("a          b", 5), ["a    ", "b"]);
        assert_eq!(segments("     ", 2), ["  "]);
        assert_eq!(segments("    hello", 4), ["    ", "hell", "o"]);
    }

    #[test]
    fn wraps_by_character_not_byte() {
        // A naive byte split would land inside these characters and panic.
        assert_eq!(segments("αβγδε", 2), ["αβ", "γδ", "ε"]);
        assert_eq!(segments("日本語テキスト", 3), ["日本語", "テキス", "ト"]);
        assert_eq!(segments("🦀🦀🦀", 2), ["🦀🦀", "🦀"]);
        assert_eq!(segments("héllo wörld", 5), ["héllo", "wörld"]);
        assert_eq!(segment_count("日本語テキスト", 3), 3);
    }

    #[test]
    fn no_wrapping_when_cols_is_zero() {
        let long = "a".repeat(500);
        assert_eq!(segments(&long, 0), [long.as_str()]);
        assert_eq!(segment_count(&long, 0), 1);
        assert_eq!(segments("one two three", 0), ["one two three"]);
        assert_eq!(segments("", 0), [""]);
    }

    #[test]
    fn fixed_cases_hold_the_invariants() {
        let cases = [
            "",
            " ",
            "     ",
            "\t\t",
            "a",
            "abc",
            "abcde",
            "hello world",
            "one two three four five",
            "supercalifragilisticexpialidocious",
            "aaaaaaa bbbbbbb ccccccc",
            "a          b",
            "  leading",
            "trailing  ",
            "  both  ",
            "日本語のテキストです",
            "mixed héllo 日本 🦀 text",
            "🦀🦀🦀🦀🦀🦀🦀🦀",
            "word\tword\tword",
        ];
        for text in cases {
            for cols in 0..=40 {
                check_invariants(text, cols);
            }
        }
    }

    #[test]
    fn generated_cases_hold_the_invariants() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for _ in 0..600 {
            let text = random_line(&mut rng);
            for cols in 0..=40 {
                check_invariants(&text, cols);
            }
        }
    }

    /// Walks every row and line, which covers exact tiling and both round trips.
    fn check_tiling(index: &WrapIndex, counts: &[u32]) {
        assert_eq!(index.line_count(), counts.len());

        let mut row = 0u64;
        for (line, &n) in counts.iter().enumerate() {
            assert_eq!(index.segments_for(line), n, "segments of line {line}");
            assert_eq!(
                index.line_to_row(line),
                Some(row),
                "first row of line {line}"
            );
            for seg in 0..n {
                assert_eq!(
                    index.row_to_line(row),
                    Some((line, seg)),
                    "row {row} of line {line}"
                );
                row += 1;
            }
        }

        assert_eq!(index.total_rows(), row);
        assert_eq!(index.row_to_line(row), None);
        assert_eq!(index.row_to_line(u64::MAX), None);
        assert_eq!(index.line_to_row(counts.len()), None);
        assert_eq!(index.segments_for(counts.len()), 0);
    }

    #[test]
    fn index_tiles_the_rows_exactly() {
        let counts = [1u32, 3, 1, 1, 7, 2, 1, 4, 1, 1];
        let index = WrapIndex::build(counts.len(), 20, |i| counts[i]);
        assert_eq!(index.cols(), 20);
        assert_eq!(index.total_rows(), 22);
        check_tiling(&index, &counts);
    }

    #[test]
    fn identity_is_one_row_per_line() {
        let index = WrapIndex::identity(5);
        assert_eq!(index.cols(), 0);
        assert_eq!(index.total_rows(), 5);
        check_tiling(&index, &[1; 5]);

        // No cumulative array, so a huge file costs nothing to index unwrapped.
        let big = WrapIndex::identity(50_000_000);
        assert_eq!(big.total_rows(), 50_000_000);
        assert!(big.memory_bytes() < 128, "identity allocated a row array");
        assert_eq!(big.row_to_line(49_999_999), Some((49_999_999, 0)));
        assert_eq!(big.row_to_line(50_000_000), None);
    }

    #[test]
    fn zero_lines_and_out_of_range_return_none() {
        for index in [WrapIndex::build(0, 10, |_| 3), WrapIndex::identity(0)] {
            assert_eq!(index.line_count(), 0);
            assert_eq!(index.total_rows(), 0);
            assert_eq!(index.row_to_line(0), None);
            assert_eq!(index.line_to_row(0), None);
            assert_eq!(index.segments_for(0), 0);
        }

        let index = WrapIndex::build(3, 10, |_| 2);
        assert_eq!(index.row_to_line(6), None);
        assert_eq!(index.line_to_row(3), None);
        assert_eq!(index.segments_for(99), 0);
    }

    #[test]
    fn a_zero_segment_line_still_gets_a_row() {
        let index = WrapIndex::build(3, 10, |_| 0);
        assert_eq!(index.total_rows(), 3);
        check_tiling(&index, &[1, 1, 1]);
    }

    #[test]
    fn index_built_with_cols_zero_is_one_row_per_line() {
        let lines = ["short", "", "a much longer line than the others"];
        let index = WrapIndex::build(lines.len(), 0, |i| segment_count(lines[i], 0));
        assert_eq!(index.cols(), 0);
        assert_eq!(index.total_rows(), 3);
        check_tiling(&index, &[1, 1, 1]);
    }

    #[test]
    fn index_agrees_with_the_splitter() {
        let mut rng = Rng(0x1234_5678_9ABC_DEF0);
        let lines: Vec<String> = (0..400).map(|_| random_line(&mut rng)).collect();
        let cols = 11;

        let index = WrapIndex::build(lines.len(), cols, |i| segment_count(&lines[i], cols));
        let counts: Vec<u32> = lines
            .iter()
            .map(|l| segments(l, cols).len() as u32)
            .collect();
        check_tiling(&index, &counts);
    }

    #[test]
    fn large_build_stays_consistent() {
        const LINES: usize = 100_000;
        let index = WrapIndex::build(LINES, 80, |i| (i % 5 + 1) as u32);

        let expected: u64 = (0..LINES).map(|i| (i % 5 + 1) as u64).sum();
        assert_eq!(index.total_rows(), expected);
        assert_eq!(index.line_count(), LINES);

        // Every row maps to a line, in order, with no holes or repeats.
        let mut line = 0usize;
        let mut seg = 0u32;
        for row in 0..index.total_rows() {
            let got = index.row_to_line(row).expect("row has a line");
            assert_eq!(got, (line, seg), "row {row}");
            seg += 1;
            if seg == index.segments_for(line) {
                assert_eq!(index.line_to_row(line), Some(row + 1 - u64::from(seg)));
                line += 1;
                seg = 0;
            }
        }
        assert_eq!(line, LINES);
        assert_eq!(index.row_to_line(index.total_rows()), None);
    }

    #[test]
    fn memory_is_eight_bytes_per_line() {
        let index = WrapIndex::build(10_000, 40, |_| 2);
        let per_line = (index.memory_bytes() - std::mem::size_of::<WrapIndex>()) / 10_000;
        assert_eq!(per_line, 8);
    }
}
