//! Finding the line nearest a moment in time.
//!
//! Log files are written in time order, so the line for a given moment is found
//! by binary search rather than by reading the file. A 34M line log costs about
//! 25 line reads.
//!
//! Not every line carries a timestamp. A stack trace or a wrapped message
//! continues the line above it, so a probe that lands on one looks outward for a
//! neighbour that has one.

/// How far either side of a probe to look for a line carrying a timestamp.
///
/// Without a cap, a file with no timestamps at all would read every line at
/// every probe. A run of unstamped lines longer than this is a file the search
/// cannot answer for, and saying so beats scanning gigabytes to find out.
const NEIGHBOUR_LIMIT: usize = 64;

/// The line whose timestamp is nearest `target`, in a file written in time
/// order. `timestamp_at` gives a line's timestamp in epoch nanoseconds, or None
/// when that line carries none.
///
/// Returns None when no line within reach of a probe carries a timestamp.
pub fn line_at_time(
    line_count: usize,
    target: i64,
    timestamp_at: impl Fn(usize) -> Option<i64>,
) -> Option<usize> {
    let mut lo = 0;
    let mut hi = line_count;
    // The nearest line seen so far, so a target between two lines, or outside
    // the file altogether, still lands somewhere sensible.
    let mut best: Option<(usize, u64)> = None;

    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let Some((line, stamp)) = stamped_near(mid, lo, hi, &timestamp_at) else {
            break;
        };
        let distance = stamp.abs_diff(target);
        if best.is_none_or(|(_, best)| distance < best) {
            best = Some((line, distance));
        }
        match stamp.cmp(&target) {
            std::cmp::Ordering::Equal => return Some(line),
            std::cmp::Ordering::Less => lo = line + 1,
            std::cmp::Ordering::Greater => hi = line,
        }
    }

    best.map(|(line, _)| line)
}

/// The nearest line to `probe` within `lo..hi` that carries a timestamp,
/// looking both ways at once so a run of unstamped lines is stepped over from
/// whichever side ends sooner.
fn stamped_near(
    probe: usize,
    lo: usize,
    hi: usize,
    timestamp_at: &impl Fn(usize) -> Option<i64>,
) -> Option<(usize, i64)> {
    if let Some(stamp) = timestamp_at(probe) {
        return Some((probe, stamp));
    }
    let (mut back, mut forward) = (probe, probe);
    for _ in 0..NEIGHBOUR_LIMIT {
        let mut moved = false;
        if back > lo {
            back -= 1;
            moved = true;
            if let Some(stamp) = timestamp_at(back) {
                return Some((back, stamp));
            }
        }
        if forward + 1 < hi {
            forward += 1;
            moved = true;
            if let Some(stamp) = timestamp_at(forward) {
                return Some((forward, stamp));
            }
        }
        if !moved {
            break;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::line_at_time;

    /// One timestamp per line, a second apart, starting at 1000.
    fn every_second(line: usize) -> Option<i64> {
        Some(1000 + line as i64 * 1_000_000_000)
    }

    #[test]
    fn finds_an_exact_timestamp() {
        let at = line_at_time(100, 1000 + 42 * 1_000_000_000, every_second);
        assert_eq!(at, Some(42));
    }

    #[test]
    fn finds_the_first_and_last_lines() {
        assert_eq!(line_at_time(100, 1000, every_second), Some(0));
        assert_eq!(
            line_at_time(100, 1000 + 99 * 1_000_000_000, every_second),
            Some(99)
        );
    }

    #[test]
    fn lands_on_the_nearer_of_two_lines() {
        // 400ms past line 10, so line 10 is nearer than line 11.
        let at = line_at_time(100, 1000 + 10 * 1_000_000_000 + 400_000_000, every_second);
        assert_eq!(at, Some(10));
        // 600ms past, so line 11 is nearer.
        let at = line_at_time(100, 1000 + 10 * 1_000_000_000 + 600_000_000, every_second);
        assert_eq!(at, Some(11));
    }

    #[test]
    fn a_time_before_the_file_lands_on_the_first_line() {
        assert_eq!(line_at_time(100, 0, every_second), Some(0));
    }

    #[test]
    fn a_time_after_the_file_lands_on_the_last_line() {
        assert_eq!(line_at_time(100, i64::MAX / 2, every_second), Some(99));
    }

    #[test]
    fn an_empty_file_has_no_line() {
        assert_eq!(line_at_time(0, 1000, every_second), None);
    }

    #[test]
    fn steps_over_lines_that_carry_no_timestamp() {
        // Only every tenth line is stamped, the rest being continuations.
        let at = line_at_time(1000, 1000 + 500 * 1_000_000_000, |line| {
            (line.is_multiple_of(10)).then(|| 1000 + line as i64 * 1_000_000_000)
        });
        assert_eq!(at, Some(500));
    }

    #[test]
    fn a_file_with_no_timestamps_has_no_answer() {
        assert_eq!(line_at_time(1000, 1000, |_| None), None);
    }

    #[test]
    fn repeated_timestamps_land_inside_the_run() {
        // Every line in the middle hundred shares one second, which is what a
        // burst of logging in the same millisecond looks like.
        let at = line_at_time(300, 100 * 1_000_000_000, |line| {
            let second = match line {
                l if l < 100 => l,
                l if l < 200 => 100,
                l => l - 99,
            };
            Some(second as i64 * 1_000_000_000)
        });
        let at = at.expect("a line");
        assert!((100..200).contains(&at), "landed on {at}");
    }
}
