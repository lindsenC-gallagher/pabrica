//! The Prometheus dashboards' time picker, as in Grafana: a relative "last 6h" or a fixed span.

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};

/// The clock the dashboards show times in, picked on the toolbar as in Grafana.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Zone {
    #[default]
    Local,
    Utc,
}

impl Zone {
    pub fn of(utc: bool) -> Self {
        if utc { Zone::Utc } else { Zone::Local }
    }

    /// The wall-clock time at Unix millisecond `ms`.
    pub fn wall_ms(self, ms: i64) -> Option<NaiveDateTime> {
        let t = DateTime::from_timestamp_millis(ms)?;
        Some(match self {
            Zone::Local => t.with_timezone(&Local).naive_local(),
            Zone::Utc => t.naive_utc(),
        })
    }

    pub fn wall(self, secs: i64) -> Option<NaiveDateTime> {
        self.wall_ms(secs.checked_mul(1000)?)
    }

    /// The Unix seconds of a wall-clock time; the earlier one when a clock change repeats it.
    pub fn at(self, n: NaiveDateTime) -> Option<i64> {
        match self {
            Zone::Local => Local
                .from_local_datetime(&n)
                .earliest()
                .map(|d| d.timestamp()),
            Zone::Utc => Some(Utc.from_utc_datetime(&n).timestamp()),
        }
    }

    /// `ms` in `fmt`, or blank when out of range.
    pub fn format(self, ms: i64, fmt: &str) -> String {
        self.wall_ms(ms)
            .map(|t| t.format(fmt).to_string())
            .unwrap_or_default()
    }

    /// After a time, so UTC is never taken for local.
    pub fn suffix(self) -> &'static str {
        match self {
            Zone::Local => "",
            Zone::Utc => " UTC",
        }
    }
}

/// What a dashboard shows. Times are Unix seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeRange {
    /// Up to now, so each refresh moves it on.
    Last(u64),
    Between(i64, i64),
}

/// The picker's presets, as Grafana offers them.
pub const RANGE_PRESETS: [(&str, u64); 11] = [
    ("Last 5 minutes", 300),
    ("Last 15 minutes", 900),
    ("Last 30 minutes", 1_800),
    ("Last 1 hour", 3_600),
    ("Last 3 hours", 10_800),
    ("Last 6 hours", 21_600),
    ("Last 12 hours", 43_200),
    ("Last 24 hours", 86_400),
    ("Last 2 days", 172_800),
    ("Last 7 days", 604_800),
    ("Last 30 days", 2_592_000),
];

/// Auto-refresh choices; 0 is off.
pub const REFRESH_PRESETS: [(&str, u32); 9] = [
    ("Off", 0),
    ("5s", 5),
    ("10s", 10),
    ("30s", 30),
    ("1m", 60),
    ("5m", 300),
    ("15m", 900),
    ("30m", 1_800),
    ("1h", 3_600),
];

impl TimeRange {
    /// `(start, end)` at `now`.
    pub fn span(self, now: i64) -> (i64, i64) {
        match self {
            TimeRange::Last(s) => (
                now.saturating_sub(i64::try_from(s).unwrap_or(i64::MAX)),
                now,
            ),
            TimeRange::Between(a, b) => (a, b),
        }
    }

    pub fn secs(self) -> u64 {
        match self {
            TimeRange::Last(s) => s,
            TimeRange::Between(a, b) => b.saturating_sub(a).max(1).unsigned_abs(),
        }
    }

    /// The same length, moved back (or forward) by its own length. A relative range becomes fixed.
    pub fn shift(self, now: i64, forward: bool) -> TimeRange {
        let (a, b) = self.span(now);
        let d = b - a;
        let (a, b) = if forward {
            (a + d, b + d)
        } else {
            (a - d, b - d)
        };
        // Forward past now goes back to following now.
        if b >= now {
            TimeRange::Last(self.secs())
        } else {
            TimeRange::Between(a, b)
        }
    }

    /// Twice as long, around the same middle; a relative range just doubles.
    pub fn zoom_out(self, now: i64) -> TimeRange {
        match self {
            TimeRange::Last(s) => TimeRange::Last(s.saturating_mul(2)),
            TimeRange::Between(a, b) => {
                let half = (b - a) / 2;
                let (a, b) = (a - half, b + half);
                if b >= now {
                    TimeRange::Last((now - a).unsigned_abs())
                } else {
                    TimeRange::Between(a, b)
                }
            }
        }
    }

    /// `Last 6 hours`, `Last 45m`, or `22 Dec 09:00 to 12:30` (with ` UTC` in UTC).
    pub fn label(self, zone: Zone) -> String {
        match self {
            TimeRange::Last(s) => RANGE_PRESETS
                .iter()
                .find(|p| p.1 == s)
                .map_or_else(|| format!("Last {}", short_duration(s)), |p| p.0.to_owned()),
            TimeRange::Between(a, b) => {
                let (Some(a), Some(b)) = (zone.wall(a), zone.wall(b)) else {
                    return "Custom range".into();
                };
                let to = if a.date() == b.date() {
                    b.format("%H:%M")
                } else {
                    b.format("%d %b %H:%M")
                };
                format!("{} to {to}{}", a.format("%d %b %H:%M"), zone.suffix())
            }
        }
    }
}

/// 2700 → `45m`, 5400 → `90m`, 7200 → `2h`.
pub fn short_duration(s: u64) -> String {
    for (n, u) in [(604_800, "w"), (86_400, "d"), (3_600, "h"), (60, "m")] {
        if s.is_multiple_of(n) {
            return format!("{}{u}", s / n);
        }
    }
    format!("{s}s")
}

/// What the custom box takes: a duration (`45m`, `3d`), or `<from> to <to>` where each side is
/// `2026-12-22 09:00`, `09:00` (on the from day, else today) or `now`. `now` is Unix seconds; times are read in `zone`.
pub fn parse_range(text: &str, now: i64, zone: Zone) -> Result<TimeRange, String> {
    let t = text.trim();
    if let Some(s) = pabrica_config::duration_secs(t) {
        return Ok(TimeRange::Last(s));
    }
    let bad = || format!("\"{t}\" is not a range: try 45m, 3d, or 2026-12-22 09:00 to 12:30");
    let (from, to) = t.split_once(" to ").ok_or_else(bad)?;
    let today = zone.wall(now).ok_or_else(bad)?.date();
    let from = when(from, today, zone).ok_or_else(bad)?;
    let to = match to.trim() {
        "now" => now,
        other => {
            let day = zone.wall(from).map_or(today, |d| d.date());
            when(other, day, zone).ok_or_else(bad)?
        }
    };
    if from >= to {
        return Err("the start must be before the end".into());
    }
    if to >= now {
        return Ok(TimeRange::Last((now - from).unsigned_abs()));
    }
    Ok(TimeRange::Between(from, to))
}

/// `2026-12-22 09:00` or `09:00` on `day`, in `zone`.
fn when(text: &str, day: NaiveDate, zone: Zone) -> Option<i64> {
    let t = text.trim();
    let naive = NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M")
        .ok()
        .or_else(|| {
            NaiveTime::parse_from_str(t, "%H:%M")
                .ok()
                .map(|h| day.and_time(h))
        })?;
    zone.at(naive)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> i64 {
        when(
            s,
            NaiveDate::from_ymd_opt(2026, 12, 22).unwrap(),
            Zone::Local,
        )
        .unwrap()
    }

    #[test]
    fn durations_and_spans_parse() {
        let now = at("2026-12-22 16:00");
        assert_eq!(
            parse_range("45m", now, Zone::Local),
            Ok(TimeRange::Last(2_700))
        );
        assert_eq!(
            parse_range("2026-12-22 09:00 to 12:30", now, Zone::Local),
            Ok(TimeRange::Between(at("09:00"), at("12:30")))
        );
        assert_eq!(
            parse_range("2026-12-21 22:00 to 2026-12-22 02:00", now, Zone::Local),
            Ok(TimeRange::Between(at("2026-12-21 22:00"), at("02:00")))
        );
        // Up to now follows now.
        assert_eq!(
            parse_range("14:00 to now", now, Zone::Local),
            Ok(TimeRange::Last(7_200))
        );
        assert!(
            parse_range("12:00 to 09:00", now, Zone::Local)
                .unwrap_err()
                .contains("before")
        );
        assert!(
            parse_range("yesterday", now, Zone::Local)
                .unwrap_err()
                .contains("not a range")
        );
    }

    #[test]
    fn shifting_and_zooming_keep_the_length() {
        let now = at("16:00");
        let back = TimeRange::Last(3_600).shift(now, false);
        assert_eq!(back, TimeRange::Between(at("14:00"), at("15:00")));
        assert_eq!(back.shift(now, true), TimeRange::Last(3_600));
        assert_eq!(TimeRange::Last(3_600).zoom_out(now), TimeRange::Last(7_200));
        assert_eq!(
            TimeRange::Between(at("10:00"), at("12:00")).zoom_out(now),
            TimeRange::Between(at("09:00"), at("13:00"))
        );
    }

    #[test]
    fn labels_read_like_grafana() {
        assert_eq!(TimeRange::Last(21_600).label(Zone::Local), "Last 6 hours");
        assert_eq!(TimeRange::Last(2_700).label(Zone::Local), "Last 45m");
        assert_eq!(
            TimeRange::Between(at("09:00"), at("12:30")).label(Zone::Local),
            "22 Dec 09:00 to 12:30"
        );
        assert_eq!(short_duration(5_400), "90m");
    }

    #[test]
    fn utc_reads_and_labels_times_on_the_utc_clock() {
        let utc = |h: u32, m: u32| {
            Utc.with_ymd_and_hms(2026, 12, 22, h, m, 0)
                .unwrap()
                .timestamp()
        };
        let now = utc(16, 0);
        assert_eq!(
            parse_range("09:00 to 12:30", now, Zone::Utc),
            Ok(TimeRange::Between(utc(9, 0), utc(12, 30)))
        );
        assert_eq!(
            TimeRange::Between(utc(9, 0), utc(12, 30)).label(Zone::Utc),
            "22 Dec 09:00 to 12:30 UTC"
        );
        assert_eq!(Zone::Utc.format(utc(9, 5) * 1000, "%H:%M"), "09:05");
        // Local follows this machine's clock, whatever its zone.
        let local = DateTime::from_timestamp(utc(9, 5), 0)
            .unwrap()
            .with_timezone(&Local)
            .format("%H:%M")
            .to_string();
        assert_eq!(Zone::Local.format(utc(9, 5) * 1000, "%H:%M"), local);
        assert_eq!(Zone::of(true), Zone::Utc);
    }
}
