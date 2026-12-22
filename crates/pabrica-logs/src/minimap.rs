//! Minimap data: the whole file squeezed into a few hundred vertical buckets.
//!
//! Each bucket samples some of the lines it covers and keeps the worst severity,
//! any highlight colour and how many sampled lines matched the search. This
//! module computes numbers only. It draws nothing and knows nothing about the
//! viewer or the log file type, which keeps it fast to test.

use crate::parse::Level;
use rayon::prelude::*;

/// What one sampled line contributes to its bucket.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Sample {
    pub level: Option<Level>,
    /// Colour from a user highlight rule, which outranks the severity colour.
    pub highlight: Option<[u8; 3]>,
    /// The line matches the current search.
    pub is_match: bool,
}

/// One row of the minimap.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Bucket {
    /// First line of the file that falls in this bucket.
    pub first_line: u32,
    /// Number of file lines this bucket covers.
    pub line_span: u32,
    /// Most severe level seen in the sampled lines of this bucket.
    pub level: Option<Level>,
    /// Highlight colour to paint, when a sampled line carried one.
    pub highlight: Option<[u8; 3]>,
    /// How many sampled lines in this bucket matched the search.
    pub matches: u32,
    /// How many lines were actually sampled for this bucket.
    pub sampled: u32,
    /// Sampled lines at Warn.
    pub warns: u32,
    /// Sampled lines at Error or Fatal.
    pub errors: u32,
}

impl Bucket {
    /// Share of sampled lines at Error or above, from 0 to 1.
    ///
    /// The most severe level alone is not enough to draw with. On a large file
    /// one bucket covers tens of thousands of lines, so nearly every bucket
    /// contains at least one Fatal and a map painted by severity alone comes out
    /// one flat colour. Density is what shows where the trouble actually is.
    pub fn error_density(&self) -> f32 {
        if self.sampled == 0 {
            return 0.0;
        }
        self.errors as f32 / self.sampled as f32
    }

    /// Share of sampled lines at Warn, from 0 to 1.
    pub fn warn_density(&self) -> f32 {
        if self.sampled == 0 {
            return 0.0;
        }
        self.warns as f32 / self.sampled as f32
    }

    /// Share of sampled lines matching the search, from 0 to 1.
    pub fn match_density(&self) -> f32 {
        if self.sampled == 0 {
            return 0.0;
        }
        self.matches as f32 / self.sampled as f32
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MinimapConfig {
    /// Number of vertical buckets, normally the pixel height of the widget.
    pub buckets: usize,
    /// Cap on how many lines are sampled in total. Above this the map samples
    /// evenly rather than reading every line.
    pub max_samples: usize,
}

impl Default for MinimapConfig {
    fn default() -> Self {
        Self {
            buckets: 512,
            max_samples: 200_000,
        }
    }
}

/// Builds the minimap. `classify` is called with a line number and returns what
/// that line contributes. It is only called for sampled lines.
pub fn build(
    total_lines: usize,
    config: MinimapConfig,
    classify: impl Fn(usize) -> Sample + Sync,
) -> Vec<Bucket> {
    // A short file gets one bucket per line rather than a run of empty rows.
    let count = config.buckets.min(total_lines);
    if count == 0 {
        return Vec::new();
    }

    // Spread the sample budget over the buckets. The remainder goes to the first
    // few, so the total never creeps past max_samples.
    let per_bucket = config.max_samples / count;
    let remainder = config.max_samples % count;

    (0..count)
        .into_par_iter()
        .map(|i| {
            let start = i * total_lines / count;
            let end = (i + 1) * total_lines / count;
            let budget = per_bucket + usize::from(i < remainder);
            build_bucket(start, end - start, budget, &classify)
        })
        .collect()
}

fn build_bucket(
    start: usize,
    span: usize,
    budget: usize,
    classify: &(impl Fn(usize) -> Sample + Sync),
) -> Bucket {
    let mut bucket = Bucket {
        first_line: clamp_u32(start),
        line_span: clamp_u32(span),
        ..Bucket::default()
    };

    let take = budget.min(span);
    for j in 0..take {
        // Evenly spread, and strictly increasing because take <= span, so no
        // line is sampled twice. j = 0 always lands on the first line.
        let line = start + j * span / take;
        let sample = classify(line);
        bucket.sampled += 1;
        // None sorts below Some, so max keeps the most severe level seen.
        bucket.level = bucket.level.max(sample.level);
        if bucket.highlight.is_none() {
            bucket.highlight = sample.highlight;
        }
        bucket.matches += u32::from(sample.is_match);
        match sample.level {
            Some(Level::Warn) => bucket.warns += 1,
            Some(Level::Error | Level::Fatal) => bucket.errors += 1,
            _ => {}
        }
    }

    bucket
}

/// Maps a bucket index back to the line to scroll to.
pub fn bucket_to_line(buckets: &[Bucket], index: usize) -> Option<u32> {
    buckets.get(index).map(|b| b.first_line)
}

/// The line a point `fraction` of the way down the strip stands for.
///
/// Interpolates inside the bucket as well as between buckets. Landing on the
/// bucket's first line is wrong at the bottom of a large file, where one bucket
/// covers thousands of lines and the end of the strip would stop that far short
/// of the end of the file.
///
/// `fraction` is clamped to 0..=1, so 1.0 is the last line the buckets cover.
pub fn line_at_fraction(buckets: &[Bucket], fraction: f32) -> Option<u32> {
    if buckets.is_empty() {
        return None;
    }
    let fraction = fraction.clamp(0.0, 1.0);
    let scaled = fraction * buckets.len() as f32;
    let index = (scaled as usize).min(buckets.len() - 1);
    let bucket = &buckets[index];
    let within = (scaled - index as f32).clamp(0.0, 1.0);
    // The span counts lines, so its last line is one before the end of it.
    let last = bucket.line_span.saturating_sub(1) as f32;
    Some(
        bucket
            .first_line
            .saturating_add((within * last).round() as u32),
    )
}

/// Maps a line number to the bucket that contains it.
pub fn line_to_bucket(buckets: &[Bucket], line: u32) -> Option<usize> {
    let index = buckets
        .partition_point(|b| b.first_line <= line)
        .checked_sub(1)?;
    let bucket = &buckets[index];
    let end = bucket.first_line.saturating_add(bucket.line_span);
    (line < end).then_some(index)
}

// A severity-to-colour table used to live here as `bucket_colour` and
// `level_colour`. Nothing outside this module's own tests ever called them, the
// minimap widget picks its colours from `theme::Palette`, and the two tables had
// already drifted apart. The front end owns the theme, so it owns this decision.

fn clamp_u32(v: usize) -> u32 {
    v.min(u32::MAX as usize) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Mutex;

    fn plain(_line: usize) -> Sample {
        Sample::default()
    }

    fn cfg(buckets: usize, max_samples: usize) -> MinimapConfig {
        MinimapConfig {
            buckets,
            max_samples,
        }
    }

    /// Builds a map and also returns every line handed to the classifier.
    fn recording(total: usize, config: MinimapConfig) -> (Vec<Bucket>, Vec<usize>) {
        let seen = Mutex::new(Vec::new());
        let buckets = build(total, config, |line| {
            seen.lock().unwrap().push(line);
            Sample::default()
        });
        (buckets, seen.into_inner().unwrap())
    }

    #[test]
    fn the_bottom_of_the_strip_is_the_end_of_the_file() {
        // One bucket covers thousands of lines on a large file, so stopping at
        // the bucket's first line left the end of the strip that far short of
        // the end of the log.
        let total = 7_000_000;
        let map = build(total, cfg(800, 4096), plain);

        assert_eq!(line_at_fraction(&map, 1.0), Some(total as u32 - 1));
        assert_eq!(line_at_fraction(&map, 0.0), Some(0));
        // Past either end is still the end, because a drag runs off the strip.
        assert_eq!(line_at_fraction(&map, 2.0), Some(total as u32 - 1));
        assert_eq!(line_at_fraction(&map, -1.0), Some(0));
    }

    #[test]
    fn the_strip_maps_evenly_down_the_file() {
        let total = 10_000;
        let map = build(total, cfg(100, 4096), plain);

        for (fraction, expected) in [(0.25, 2_499), (0.5, 4_999), (0.75, 7_499)] {
            let line = line_at_fraction(&map, fraction).expect("a line");
            let off_by = (line as i64 - expected as i64).abs();
            assert!(
                off_by <= 1,
                "{fraction} gave {line}, wanted about {expected}"
            );
        }
    }

    #[test]
    fn a_line_is_in_the_bucket_the_strip_says_it_is() {
        let map = build(5_000, cfg(64, 4096), plain);
        for step in 0..=20 {
            let fraction = step as f32 / 20.0;
            let line = line_at_fraction(&map, fraction).expect("a line");
            assert!(
                line_to_bucket(&map, line).is_some(),
                "line {line} is nowhere"
            );
        }
    }

    #[test]
    fn no_buckets_maps_to_no_line() {
        assert_eq!(line_at_fraction(&[], 0.5), None);
    }

    #[test]
    fn tiles_the_file_exactly() {
        let line_counts = [1, 2, 3, 7, 10, 33, 64, 100, 999, 1000, 4096, 10_007];
        let bucket_counts = [1, 2, 3, 8, 50, 256, 512, 1000];

        for total in line_counts {
            for buckets in bucket_counts {
                let map = build(total, cfg(buckets, 64), plain);
                assert_eq!(
                    map.len(),
                    buckets.min(total),
                    "{total} lines, {buckets} buckets"
                );

                let mut next = 0u32;
                for (i, b) in map.iter().enumerate() {
                    assert_eq!(b.first_line, next, "bucket {i} of {total}/{buckets}");
                    assert!(b.line_span > 0, "bucket {i} of {total}/{buckets} is empty");
                    next = b.first_line + b.line_span;
                }
                assert_eq!(next as usize, total, "{total} lines, {buckets} buckets");
            }
        }
    }

    #[test]
    fn fewer_lines_than_buckets_gives_one_bucket_per_line() {
        let map = build(3, cfg(100, 1000), plain);
        assert_eq!(map.len(), 3);
        for (i, b) in map.iter().enumerate() {
            assert_eq!(b.first_line, i as u32);
            assert_eq!(b.line_span, 1);
        }
    }

    #[test]
    fn degenerate_inputs_return_empty_or_unsampled() {
        assert!(build(0, MinimapConfig::default(), plain).is_empty());
        assert!(build(1000, cfg(0, 1000), plain).is_empty());
        assert!(build(0, cfg(0, 0), plain).is_empty());

        let map = build(1000, cfg(10, 0), plain);
        assert_eq!(map.len(), 10);
        assert!(map.iter().all(|b| b.sampled == 0));
        assert_eq!(map.iter().map(|b| b.line_span).sum::<u32>(), 1000);
    }

    #[test]
    fn sampling_stays_within_the_budget() {
        for (total, buckets, max) in [
            (1_000_000usize, 400usize, 5_000usize),
            (1_000_000, 400, 401),
            (1_000_000, 400, 17),
            (50, 10, 5_000),
        ] {
            let map = build(total, cfg(buckets, max), plain);
            let sampled: u32 = map.iter().map(|b| b.sampled).sum();
            assert!(
                sampled as usize <= max,
                "{total}/{buckets}/{max} sampled {sampled}"
            );
        }
    }

    #[test]
    fn every_line_is_sampled_when_the_budget_allows() {
        let (map, seen) = recording(50, cfg(10, 1000));
        assert_eq!(seen.len(), 50);
        assert_eq!(seen.iter().collect::<HashSet<_>>().len(), 50);
        assert!(map.iter().all(|b| b.sampled == b.line_span));
    }

    #[test]
    fn sampling_includes_the_first_line_and_never_repeats() {
        let (map, seen) = recording(100_000, cfg(300, 3_000));
        let unique: HashSet<usize> = seen.iter().copied().collect();
        assert_eq!(unique.len(), seen.len(), "a line was sampled twice");

        for b in &map {
            assert!(b.sampled > 0);
            assert!(
                unique.contains(&(b.first_line as usize)),
                "bucket at line {} missed its first line",
                b.first_line
            );
        }

        // Every sampled line falls inside the map it came from.
        for line in unique {
            assert!(line_to_bucket(&map, line as u32).is_some());
        }
    }

    #[test]
    fn keeps_the_most_severe_level() {
        let levels = [
            Level::Info,
            Level::Error,
            Level::Debug,
            Level::Warn,
            Level::Trace,
            Level::Fatal,
            Level::Info,
            Level::Debug,
        ];
        let map = build(8, cfg(2, 100), |line| Sample {
            level: Some(levels[line]),
            ..Sample::default()
        });

        assert_eq!(map.len(), 2);
        assert_eq!(map[0].level, Some(Level::Error));
        assert_eq!(map[1].level, Some(Level::Fatal));

        let none = build(4, cfg(1, 100), plain);
        assert_eq!(none[0].level, None);
    }

    #[test]
    fn counts_matches_and_carries_a_highlight() {
        let map = build(10, cfg(1, 100), |line| Sample {
            level: None,
            highlight: (line == 7).then_some([1, 2, 3]),
            is_match: line % 2 == 0,
        });
        assert_eq!(map[0].sampled, 10);
        assert_eq!(map[0].matches, 5);
        assert_eq!(map[0].highlight, Some([1, 2, 3]));
    }

    #[test]
    fn bucket_and_line_round_trip() {
        let map = build(10_000, cfg(333, 1_000), plain);

        for i in 0..map.len() {
            let line = bucket_to_line(&map, i).expect("bucket has a line");
            assert_eq!(line_to_bucket(&map, line), Some(i));
        }

        // Every line of the file lands in the one bucket that covers it.
        for line in 0..10_000u32 {
            let i = line_to_bucket(&map, line).expect("line has a bucket");
            let b = map[i];
            assert!(line >= b.first_line && line < b.first_line + b.line_span);
        }

        assert_eq!(bucket_to_line(&map, map.len()), None);
        assert_eq!(line_to_bucket(&map, 10_000), None);
        assert_eq!(line_to_bucket(&[], 0), None);
        assert_eq!(bucket_to_line(&[], 0), None);
    }
}
