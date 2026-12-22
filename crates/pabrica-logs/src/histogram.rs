//! Lines counted over time, for the strip that says when things happened.
//!
//! The minimap answers "where in the file", by line. This answers "when", by
//! clock. They differ whenever logging is bursty, which is exactly when the
//! question is worth asking: an hour of silence takes no space in the minimap
//! and half the strip here.

use crate::parse::Level;

/// Buckets across the strip by default. About one per pixel of a wide window,
/// which is as fine as the eye reads and as fine as a click can pick.
pub const DEFAULT_BUCKETS: usize = 240;

/// What one slice of time held.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Bucket {
    pub total: u32,
    pub warnings: u32,
    pub errors: u32,
}

/// Counts over a span of time, in equal buckets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Histogram {
    pub buckets: Vec<Bucket>,
    /// First moment covered, inclusive.
    pub start: i64,
    /// Last moment covered, inclusive. Equal to `start` for a file written in
    /// one instant, which is the case the bucket arithmetic has to survive.
    pub end: i64,
}

impl Histogram {
    /// An empty histogram covering `start..=end`.
    pub fn new(start: i64, end: i64, buckets: usize) -> Self {
        Self {
            buckets: vec![Bucket::default(); buckets.max(1)],
            start,
            end: end.max(start),
        }
    }

    /// Files one line under the bucket its timestamp falls in. A moment outside
    /// the span is counted in the nearest end bucket rather than dropped, so a
    /// line that arrived late still shows up.
    pub fn add(&mut self, nanos: i64, level: Option<Level>) {
        let at = self.bucket_of(nanos);
        let bucket = &mut self.buckets[at];
        bucket.total = bucket.total.saturating_add(1);
        match level {
            Some(Level::Warn) => bucket.warnings = bucket.warnings.saturating_add(1),
            Some(Level::Error) | Some(Level::Fatal) => {
                bucket.errors = bucket.errors.saturating_add(1)
            }
            _ => {}
        }
    }

    /// Adds another histogram's counts. The two must cover the same span with
    /// the same number of buckets, which they do when both came from one run.
    pub fn merge(&mut self, other: &Histogram) {
        for (mine, theirs) in self.buckets.iter_mut().zip(&other.buckets) {
            mine.total = mine.total.saturating_add(theirs.total);
            mine.warnings = mine.warnings.saturating_add(theirs.warnings);
            mine.errors = mine.errors.saturating_add(theirs.errors);
        }
    }

    /// Which bucket a moment falls in, clamped to the span.
    pub fn bucket_of(&self, nanos: i64) -> usize {
        let span = self.end.saturating_sub(self.start);
        if span <= 0 {
            return 0;
        }
        let offset = nanos.saturating_sub(self.start).clamp(0, span) as i128;
        let at = offset * self.buckets.len() as i128 / span as i128;
        (at as usize).min(self.buckets.len() - 1)
    }

    /// The moment a bucket begins.
    pub fn time_of(&self, bucket: usize) -> i64 {
        let span = self.end.saturating_sub(self.start);
        if span <= 0 || self.buckets.is_empty() {
            return self.start;
        }
        let offset = span as i128 * bucket as i128 / self.buckets.len() as i128;
        self.start.saturating_add(offset as i64)
    }

    /// Lines in the fullest bucket, which is what the bars are drawn against.
    pub fn busiest(&self) -> u32 {
        self.buckets.iter().map(|b| b.total).max().unwrap_or(0)
    }

    /// Lines counted across every bucket.
    pub fn total(&self) -> u64 {
        self.buckets.iter().map(|b| b.total as u64).sum()
    }

    /// How long one bucket covers, in nanoseconds. At least 1, so a caller can
    /// divide by it.
    pub fn bucket_nanos(&self) -> i64 {
        let span = self.end.saturating_sub(self.start);
        (span / self.buckets.len().max(1) as i64).max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::{Bucket, Histogram};
    use crate::parse::Level;

    const SECOND: i64 = 1_000_000_000;

    #[test]
    fn a_moment_lands_in_the_bucket_for_its_share_of_the_span() {
        let h = Histogram::new(0, 100 * SECOND, 10);
        assert_eq!(h.bucket_of(0), 0);
        assert_eq!(h.bucket_of(5 * SECOND), 0);
        assert_eq!(h.bucket_of(10 * SECOND), 1);
        assert_eq!(h.bucket_of(55 * SECOND), 5);
        assert_eq!(h.bucket_of(100 * SECOND), 9);
    }

    #[test]
    fn a_moment_outside_the_span_lands_in_the_nearest_end() {
        let h = Histogram::new(10 * SECOND, 20 * SECOND, 10);
        assert_eq!(h.bucket_of(0), 0);
        assert_eq!(h.bucket_of(i64::MAX), 9);
    }

    #[test]
    fn a_file_written_in_one_instant_has_one_bucket_to_fall_into() {
        let mut h = Histogram::new(5 * SECOND, 5 * SECOND, 10);
        h.add(5 * SECOND, None);
        assert_eq!(h.bucket_of(5 * SECOND), 0);
        assert_eq!(h.buckets[0].total, 1);
        assert_eq!(h.total(), 1);
    }

    #[test]
    fn severity_is_counted_apart_from_the_total() {
        let mut h = Histogram::new(0, 10 * SECOND, 2);
        h.add(0, Some(Level::Info));
        h.add(SECOND, Some(Level::Warn));
        h.add(2 * SECOND, Some(Level::Error));
        h.add(3 * SECOND, Some(Level::Fatal));
        h.add(4 * SECOND, None);

        assert_eq!(
            h.buckets[0],
            Bucket {
                total: 5,
                warnings: 1,
                errors: 2,
            }
        );
    }

    #[test]
    fn time_of_a_bucket_is_where_it_begins() {
        let h = Histogram::new(0, 100 * SECOND, 10);
        assert_eq!(h.time_of(0), 0);
        assert_eq!(h.time_of(5), 50 * SECOND);
        // Every bucket's own start falls back into that bucket.
        for at in 0..10 {
            assert_eq!(h.bucket_of(h.time_of(at)), at);
        }
    }

    #[test]
    fn merging_adds_the_counts_bucket_by_bucket() {
        let mut a = Histogram::new(0, 10 * SECOND, 2);
        a.add(0, Some(Level::Error));
        let mut b = Histogram::new(0, 10 * SECOND, 2);
        b.add(0, Some(Level::Warn));
        b.add(9 * SECOND, None);

        a.merge(&b);
        assert_eq!(a.buckets[0].total, 2);
        assert_eq!(a.buckets[0].errors, 1);
        assert_eq!(a.buckets[0].warnings, 1);
        assert_eq!(a.buckets[1].total, 1);
        assert_eq!(a.total(), 3);
    }

    #[test]
    fn the_busiest_bucket_is_what_the_bars_scale_against() {
        let mut h = Histogram::new(0, 10 * SECOND, 2);
        for _ in 0..7 {
            h.add(0, None);
        }
        h.add(9 * SECOND, None);
        assert_eq!(h.busiest(), 7);
    }

    #[test]
    fn a_bucket_always_covers_at_least_a_nanosecond() {
        let h = Histogram::new(0, 0, 10);
        assert!(h.bucket_nanos() >= 1);
    }

    #[test]
    fn asking_for_no_buckets_still_gives_one() {
        let mut h = Histogram::new(0, SECOND, 0);
        h.add(SECOND, None);
        assert_eq!(h.buckets.len(), 1);
        assert_eq!(h.total(), 1);
    }
}
