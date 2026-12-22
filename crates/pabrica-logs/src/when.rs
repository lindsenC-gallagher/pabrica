//! Time handling for the log viewer: parsing what a person types into a range
//! bound, and rendering an instant in UTC or in the machine's local zone.
//!
//! Both jobs are pure functions of their inputs, so `now` is passed in rather
//! than read from the clock. That keeps the tests deterministic.
//!
//! Day first, never month first. `31/01/2026` is the 31st of January, and
//! `01/02/2026` is the 1st of February. Guessing the US ordering would silently
//! hand the user a range for the wrong day, so that ordering is not accepted.
//! A slashed date whose first number cannot be a day, such as `01/31/2026`, is
//! rejected rather than reinterpreted.
//!
//! Daylight saving makes some local wall clock times impossible and others
//! repeat. An input that lands in a spring forward hour does not exist, and we
//! move forward to the next instant that does. An input in a repeated autumn
//! hour matches two instants, and we take the earlier one.

use chrono::{
    DateTime, Datelike, FixedOffset, Local, MappedLocalTime, NaiveDate, NaiveDateTime, NaiveTime,
    Offset, SecondsFormat, TimeDelta, TimeZone, Timelike, Utc,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Which zone a timestamp is read as, or written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Zone {
    #[default]
    Utc,
    /// The machine's current local zone, including its daylight saving rules.
    Local,
}

/// Longest daylight saving jump we step over to find the next valid instant.
const MAX_DST_JUMP_MINUTES: i64 = 180;

// ------------------------------------------------------------------ public API

/// Parses something a person typed into a moment.
///
/// Accepts, all case-insensitively:
///   now
///   2026-01-31 09:12:44.512     2026-01-31T09:12:44Z      2026-01-31 09:12
///   2026-01-31                  31/01/2026 09:12          09:12
///   -2h  -30m  -3d  -45s  -1w   (before `now`)
///   2h ago, 30 minutes ago, 3 days ago
///
/// A date with no time means midnight. A time with no date means today.
/// `zone` says how to read an input that carries no zone of its own. An input
/// with an explicit zone, such as a trailing Z or +13:00, keeps that zone.
/// Returns None when nothing sensible can be made of the input.
pub fn parse(input: &str, now: SystemTime, zone: Zone) -> Option<SystemTime> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    if s.eq_ignore_ascii_case("now") {
        return Some(now);
    }
    if let Some(secs) = parse_relative(s) {
        return shift(now, secs);
    }
    parse_absolute(s, now, zone)
}

/// Formats an instant for display, for example `2026-01-31 09:12:44.512`.
/// No zone suffix, because the view says which zone it is showing.
pub fn format(at: SystemTime, zone: Zone) -> String {
    format_nanos(nanos_of(at), zone)
}

/// Formats epoch nanoseconds the same way. This is the one the log view calls
/// for every visible row, so keep it cheap and allocation-light.
pub fn format_nanos(nanos: i64, zone: Zone) -> String {
    let dt = DateTime::from_timestamp_nanos(nanos);
    match zone {
        Zone::Utc => render(&dt.naive_utc()),
        Zone::Local => render(&dt.with_timezone(&Local).naive_local()),
    }
}

/// Formats an instant as RFC3339 in UTC, for writing into a file header where
/// it must be unambiguous later.
pub fn format_rfc3339(at: SystemTime) -> String {
    DateTime::from_timestamp_nanos(nanos_of(at)).to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Re-renders a timestamp that was read as `from` so it reads as `to`.
///
/// `nanos` is what `parse::detect_timestamp` returned, which read a zoneless
/// timestamp as UTC. When the file's timestamps were really in local time,
/// pass `from: Zone::Local` and the offset is corrected before formatting.
/// Returns None when the two zones agree, so the caller can skip the work and
/// keep the original text.
pub fn reinterpret(nanos: i64, from: Zone, to: Zone) -> Option<String> {
    match (from, to) {
        (Zone::Utc, Zone::Local) => Some(format_nanos(nanos, Zone::Local)),
        (Zone::Local, Zone::Utc) => {
            let wall = DateTime::from_timestamp_nanos(nanos).naive_utc();
            let at = resolve_local(wall)?;
            Some(render(&at.naive_utc()))
        }
        _ => None,
    }
}

/// The machine's current UTC offset in seconds, for showing next to a zone
/// choice, for example "local (+13:00)".
pub fn local_offset_seconds() -> i32 {
    Local::now().offset().fix().local_minus_utc()
}

/// That offset as `+13:00` or `-05:30`.
pub fn local_offset_label() -> String {
    offset_label(local_offset_seconds())
}

// ------------------------------------------------------------------- rendering

fn offset_label(secs: i32) -> String {
    let sign = if secs < 0 { '-' } else { '+' };
    let total = secs.unsigned_abs() / 60;
    let mut out = String::with_capacity(6);
    out.push(sign);
    push2(&mut out, total / 60);
    out.push(':');
    push2(&mut out, total % 60);
    out
}

fn push2(out: &mut String, v: u32) {
    if v > 99 {
        out.push_str(&v.to_string());
        return;
    }
    out.push((b'0' + (v / 10) as u8) as char);
    out.push((b'0' + (v % 10) as u8) as char);
}

fn push3(out: &mut String, v: u32) {
    out.push((b'0' + (v / 100 % 10) as u8) as char);
    out.push((b'0' + (v / 10 % 10) as u8) as char);
    out.push((b'0' + (v % 10) as u8) as char);
}

/// `YYYY-MM-DD HH:MM:SS.mmm`, written a digit at a time so a visible row costs
/// one small allocation and no formatting machinery.
fn render(dt: &NaiveDateTime) -> String {
    let mut out = String::with_capacity(24);
    let y = dt.year();
    if (0..=9999).contains(&y) {
        push2(&mut out, y as u32 / 100);
        push2(&mut out, y as u32 % 100);
    } else {
        out.push_str(&y.to_string());
    }
    out.push('-');
    push2(&mut out, dt.month());
    out.push('-');
    push2(&mut out, dt.day());
    out.push(' ');
    push2(&mut out, dt.hour());
    out.push(':');
    push2(&mut out, dt.minute());
    out.push(':');
    push2(&mut out, dt.second());
    out.push('.');
    // A leap second reports more than a second of nanos, so clamp rather than overflow.
    push3(&mut out, (dt.nanosecond() / 1_000_000).min(999));
    out
}

// --------------------------------------------------------------- time plumbing

/// How far a file's timestamp moves when it is re-rendered from the zone the
/// file writes in into the zone the view is showing, in nanoseconds. Zero when
/// the two agree, which is the usual case.
///
/// `parse::detect_timestamp` reads a zoneless timestamp as UTC, so a local-time
/// log's timestamps are its wall clock read as UTC. This is the correction that
/// puts a file timestamp and a time the user typed into the same space.
pub fn display_shift_nanos(from: Zone, to: Zone) -> i64 {
    let seconds = match (from, to) {
        (Zone::Utc, Zone::Local) => local_offset_seconds() as i64,
        (Zone::Local, Zone::Utc) => -(local_offset_seconds() as i64),
        _ => 0,
    };
    seconds * 1_000_000_000
}

/// An instant as nanoseconds since the Unix epoch, the same scale
/// `parse::detect_timestamp` returns.
pub fn nanos_since_epoch(at: SystemTime) -> i64 {
    nanos_of(at)
}

fn nanos_of(at: SystemTime) -> i64 {
    match at.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_nanos()).unwrap_or(i64::MAX),
        Err(e) => i64::try_from(e.duration().as_nanos())
            .map(|v| -v)
            .unwrap_or(i64::MIN),
    }
}

fn shift(now: SystemTime, secs: i64) -> Option<SystemTime> {
    let d = Duration::from_secs(secs.unsigned_abs());
    if secs >= 0 {
        now.checked_add(d)
    } else {
        now.checked_sub(d)
    }
}

/// Turns a local wall clock time into an instant, choosing the earlier of an
/// ambiguous pair and stepping forward past a time daylight saving skipped.
fn resolve_local(wall: NaiveDateTime) -> Option<DateTime<Local>> {
    match Local.from_local_datetime(&wall) {
        MappedLocalTime::Single(dt) => Some(dt),
        MappedLocalTime::Ambiguous(earlier, _) => Some(earlier),
        MappedLocalTime::None => {
            for m in 1..=MAX_DST_JUMP_MINUTES {
                let t = wall.checked_add_signed(TimeDelta::try_minutes(m)?)?;
                match Local.from_local_datetime(&t) {
                    MappedLocalTime::Single(dt) | MappedLocalTime::Ambiguous(dt, _) => {
                        return Some(dt)
                    }
                    MappedLocalTime::None => {}
                }
            }
            None
        }
    }
}

fn utc_of(at: SystemTime) -> DateTime<Utc> {
    DateTime::from_timestamp_nanos(nanos_of(at))
}

// -------------------------------------------------------------------- relative

fn unit_seconds(unit: &str) -> Option<i64> {
    let u = unit.to_ascii_lowercase();
    let secs = match u.as_str() {
        "s" | "sec" | "secs" | "second" | "seconds" => 1,
        "m" | "min" | "mins" | "minute" | "minutes" => 60,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
        "d" | "day" | "days" => 86_400,
        "w" | "wk" | "wks" | "week" | "weeks" => 604_800,
        _ => return None,
    };
    Some(secs)
}

/// `-2h`, `+30m`, `2h ago`, `30 minutes ago`. A bare `2h` is rejected, because
/// nothing in it says whether the user meant forwards or backwards.
fn parse_relative(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut sign = 0i64;
    match b.first() {
        Some(b'-') => {
            sign = -1;
            i = 1;
        }
        Some(b'+') => {
            sign = 1;
            i = 1;
        }
        _ => {}
    }
    i = skip_ws(b, i);
    let ds = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i == ds {
        return None;
    }
    let n: i64 = s[ds..i].parse().ok()?;
    i = skip_ws(b, i);
    let us = i;
    while i < b.len() && b[i].is_ascii_alphabetic() {
        i += 1;
    }
    let mult = unit_seconds(&s[us..i])?;
    let rest = s[i..].trim();
    let ago = if rest.is_empty() {
        false
    } else if rest.eq_ignore_ascii_case("ago") {
        true
    } else {
        return None;
    };
    if sign == 0 && !ago {
        return None;
    }
    if sign == 1 && ago {
        return None;
    }
    let secs = n.checked_mul(mult)?;
    Some(if sign == 1 { secs } else { -secs })
}

// -------------------------------------------------------------------- absolute

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        i += 1;
    }
    i
}

fn take_digits(b: &[u8], p: usize, min: usize, max: usize) -> Option<(u32, usize)> {
    let mut i = p;
    let mut v = 0u32;
    while i < b.len() && i - p < max && b[i].is_ascii_digit() {
        v = v * 10 + (b[i] - b'0') as u32;
        i += 1;
    }
    if i - p < min {
        return None;
    }
    Some((v, i))
}

fn is_date_sep(c: u8) -> bool {
    c == b'-' || c == b'/' || c == b'.'
}

/// `YYYY-MM-DD`, or day first `DD/MM/YYYY`. `/`, `-` and `.` all separate.
fn scan_date(b: &[u8], p: usize) -> Option<(NaiveDate, usize)> {
    if let Some((y, i)) = take_digits(b, p, 4, 4) {
        if let Some(sep) = b.get(i).copied().filter(|c| is_date_sep(*c)) {
            let (mo, i) = take_digits(b, i + 1, 1, 2)?;
            if b.get(i).copied() != Some(sep) {
                return None;
            }
            let (d, i) = take_digits(b, i + 1, 1, 2)?;
            if b.get(i).is_some_and(|c| c.is_ascii_digit()) {
                return None;
            }
            return NaiveDate::from_ymd_opt(y as i32, mo, d).map(|nd| (nd, i));
        }
    }
    let (d, i) = take_digits(b, p, 1, 2)?;
    let sep = b.get(i).copied().filter(|c| is_date_sep(*c))?;
    let (mo, i) = take_digits(b, i + 1, 1, 2)?;
    if b.get(i).copied() != Some(sep) {
        return None;
    }
    let (y, i) = take_digits(b, i + 1, 4, 4)?;
    if b.get(i).is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    NaiveDate::from_ymd_opt(y as i32, mo, d).map(|nd| (nd, i))
}

/// `HH:MM`, optionally `:SS`, optionally a `.` or `,` fraction.
fn scan_time(b: &[u8], p: usize) -> Option<(NaiveTime, usize)> {
    let (h, i) = take_digits(b, p, 1, 2)?;
    if b.get(i).copied() != Some(b':') {
        return None;
    }
    let (mi, mut i) = take_digits(b, i + 1, 2, 2)?;
    let mut sec = 0;
    if b.get(i).copied() == Some(b':') {
        let (s, j) = take_digits(b, i + 1, 2, 2)?;
        sec = s;
        i = j;
    }
    let mut nano = 0;
    if matches!(b.get(i), Some(b'.') | Some(b',')) {
        let start = i + 1;
        let mut j = start;
        let mut v = 0u32;
        while j < b.len() && b[j].is_ascii_digit() {
            if j - start < 9 {
                v = v * 10 + (b[j] - b'0') as u32;
            }
            j += 1;
        }
        if j > start {
            let mut scale = 9usize.saturating_sub(j - start);
            while scale > 0 {
                v *= 10;
                scale -= 1;
            }
            nano = v;
            i = j;
        }
    }
    NaiveTime::from_hms_nano_opt(h, mi, sec, nano).map(|t| (t, i))
}

/// `Z`, `UTC`, `GMT`, or a signed offset as `+13`, `+1300` or `+13:00`.
fn scan_zone(b: &[u8], p: usize) -> Option<(i32, usize)> {
    match b.get(p) {
        Some(b'Z') | Some(b'z') => return Some((0, p + 1)),
        Some(c) if c.is_ascii_alphabetic() => {
            let mut i = p;
            while i < b.len() && b[i].is_ascii_alphabetic() {
                i += 1;
            }
            let w = &b[p..i];
            if w.eq_ignore_ascii_case(b"utc") || w.eq_ignore_ascii_case(b"gmt") {
                return Some((0, i));
            }
            return None;
        }
        _ => {}
    }
    let sign = match b.get(p) {
        Some(b'+') => 1,
        Some(b'-') => -1,
        _ => return None,
    };
    let (oh, mut i) = take_digits(b, p + 1, 2, 2)?;
    if b.get(i).copied() == Some(b':') {
        i += 1;
    }
    let om = match take_digits(b, i, 2, 2) {
        Some((m, j)) => {
            i = j;
            m
        }
        None => 0,
    };
    Some((sign * (oh as i32 * 3600 + om as i32 * 60), i))
}

fn parse_absolute(s: &str, now: SystemTime, zone: Zone) -> Option<SystemTime> {
    let b = s.as_bytes();
    let mut pos = 0;
    let mut date = None;
    if let Some((d, p)) = scan_date(b, pos) {
        date = Some(d);
        pos = p;
    }
    let mut time = None;
    let mut tpos = pos;
    if date.is_some() {
        tpos = skip_ws(b, pos);
        if matches!(b.get(tpos), Some(b'T') | Some(b't'))
            && b.get(tpos + 1).is_some_and(|c| c.is_ascii_digit())
        {
            tpos += 1;
        }
    }
    if let Some((t, p)) = scan_time(b, tpos) {
        time = Some(t);
        pos = p;
    }
    if date.is_none() && time.is_none() {
        return None;
    }
    let mut offset = None;
    if let Some((o, p)) = scan_zone(b, skip_ws(b, pos)) {
        offset = Some(o);
        pos = p;
    }
    if skip_ws(b, pos) != b.len() {
        return None;
    }

    let midnight = NaiveTime::from_hms_opt(0, 0, 0)?;
    let at = match offset {
        Some(secs) => {
            let tz = FixedOffset::east_opt(secs)?;
            let d = date.unwrap_or_else(|| utc_of(now).with_timezone(&tz).date_naive());
            let wall = d.and_time(time.unwrap_or(midnight));
            tz.from_local_datetime(&wall).single()?.with_timezone(&Utc)
        }
        None => match zone {
            Zone::Utc => {
                let d = date.unwrap_or_else(|| utc_of(now).date_naive());
                Utc.from_utc_datetime(&d.and_time(time.unwrap_or(midnight)))
            }
            Zone::Local => {
                let d = date.unwrap_or_else(|| utc_of(now).with_timezone(&Local).date_naive());
                resolve_local(d.and_time(time.unwrap_or(midnight)))?.with_timezone(&Utc)
            }
        },
    };
    Some(SystemTime::from(at))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NS: i64 = 1_000_000_000;

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32, ns: u32) -> SystemTime {
        SystemTime::from(
            NaiveDate::from_ymd_opt(y, mo, d)
                .unwrap()
                .and_hms_nano_opt(h, mi, s, ns)
                .unwrap()
                .and_utc(),
        )
    }

    #[test]
    fn matching_zones_need_no_display_shift() {
        assert_eq!(display_shift_nanos(Zone::Utc, Zone::Utc), 0);
        assert_eq!(display_shift_nanos(Zone::Local, Zone::Local), 0);
    }

    #[test]
    fn crossing_zones_shifts_by_the_local_offset_and_back() {
        let out = display_shift_nanos(Zone::Utc, Zone::Local);
        let back = display_shift_nanos(Zone::Local, Zone::Utc);
        assert_eq!(out, -back);
        assert_eq!(out, local_offset_seconds() as i64 * NS);
    }

    #[test]
    fn nanos_since_epoch_matches_a_known_instant() {
        assert_eq!(nanos_since_epoch(utc(1970, 1, 1, 0, 0, 1, 0)), NS);
        assert_eq!(nanos_since_epoch(utc(1969, 12, 31, 23, 59, 59, 0)), -NS);
    }

    /// A fixed `now`: 2026-02-14 03:04:05 UTC.
    fn fixed_now() -> SystemTime {
        utc(2026, 2, 14, 3, 4, 5, 0)
    }

    fn got(input: &str, zone: Zone) -> Option<SystemTime> {
        parse(input, fixed_now(), zone)
    }

    fn ns_of(at: SystemTime) -> i64 {
        nanos_of(at)
    }

    // ------------------------------------------------------------ accepted forms

    #[test]
    fn now_keyword() {
        assert_eq!(got("now", Zone::Utc), Some(fixed_now()));
        assert_eq!(got("  NOW  ", Zone::Local), Some(fixed_now()));
        assert_eq!(got("Now", Zone::Utc), Some(fixed_now()));
    }

    #[test]
    fn full_datetime_forms() {
        assert_eq!(
            got("2026-01-31 09:12:44.512", Zone::Utc),
            Some(utc(2026, 1, 31, 9, 12, 44, 512_000_000))
        );
        assert_eq!(
            got("2026-01-31T09:12:44Z", Zone::Utc),
            Some(utc(2026, 1, 31, 9, 12, 44, 0))
        );
        assert_eq!(
            got("2026-01-31t09:12:44z", Zone::Utc),
            Some(utc(2026, 1, 31, 9, 12, 44, 0))
        );
        assert_eq!(
            got("2026-01-31 09:12", Zone::Utc),
            Some(utc(2026, 1, 31, 9, 12, 0, 0))
        );
        assert_eq!(
            got("2026-01-31 09:12:44,512", Zone::Utc),
            Some(utc(2026, 1, 31, 9, 12, 44, 512_000_000))
        );
    }

    #[test]
    fn date_only_is_midnight() {
        assert_eq!(
            got("2026-01-31", Zone::Utc),
            Some(utc(2026, 1, 31, 0, 0, 0, 0))
        );
        assert_eq!(
            got("2026-1-3", Zone::Utc),
            Some(utc(2026, 1, 3, 0, 0, 0, 0))
        );
    }

    #[test]
    fn slashed_dates_are_day_first() {
        assert_eq!(
            got("31/01/2026 09:12", Zone::Utc),
            Some(utc(2026, 1, 31, 9, 12, 0, 0))
        );
        assert_eq!(
            got("31/01/2026", Zone::Utc),
            Some(utc(2026, 1, 31, 0, 0, 0, 0))
        );
        // Never read as the 2nd of January.
        assert_eq!(
            got("01/02/2026", Zone::Utc),
            Some(utc(2026, 2, 1, 0, 0, 0, 0))
        );
        assert_eq!(
            got("31-01-2026", Zone::Utc),
            Some(utc(2026, 1, 31, 0, 0, 0, 0))
        );
        assert_eq!(
            got("31.01.2026", Zone::Utc),
            Some(utc(2026, 1, 31, 0, 0, 0, 0))
        );
        // A month first date whose first number cannot be a day is rejected.
        assert_eq!(got("01/31/2026", Zone::Utc), None);
    }

    #[test]
    fn bare_time_uses_todays_date() {
        assert_eq!(got("09:12", Zone::Utc), Some(utc(2026, 2, 14, 9, 12, 0, 0)));
        assert_eq!(
            got("09:12:44.500", Zone::Utc),
            Some(utc(2026, 2, 14, 9, 12, 44, 500_000_000))
        );
        assert_eq!(got("9:12", Zone::Utc), Some(utc(2026, 2, 14, 9, 12, 0, 0)));
    }

    #[test]
    fn whitespace_is_forgiving() {
        assert_eq!(
            got("  2026-01-31   09:12:44  ", Zone::Utc),
            Some(utc(2026, 1, 31, 9, 12, 44, 0))
        );
        assert_eq!(
            got("2026-01-31T09:12:44 Z", Zone::Utc),
            Some(utc(2026, 1, 31, 9, 12, 44, 0))
        );
        assert_eq!(
            got("\t09:12\t", Zone::Utc),
            Some(utc(2026, 2, 14, 9, 12, 0, 0))
        );
    }

    #[test]
    fn relative_signed_forms() {
        let n = fixed_now();
        assert_eq!(got("-2h", Zone::Utc), Some(n - Duration::from_secs(7200)));
        assert_eq!(got("-30m", Zone::Utc), Some(n - Duration::from_secs(1800)));
        assert_eq!(
            got("-3d", Zone::Utc),
            Some(n - Duration::from_secs(259_200))
        );
        assert_eq!(got("-45s", Zone::Utc), Some(n - Duration::from_secs(45)));
        assert_eq!(
            got("-1w", Zone::Utc),
            Some(n - Duration::from_secs(604_800))
        );
        assert_eq!(got("+2h", Zone::Utc), Some(n + Duration::from_secs(7200)));
        assert_eq!(got("- 2 h", Zone::Utc), Some(n - Duration::from_secs(7200)));
        assert_eq!(got("-2H", Zone::Utc), Some(n - Duration::from_secs(7200)));
    }

    #[test]
    fn relative_ago_forms() {
        let n = fixed_now();
        assert_eq!(
            got("2h ago", Zone::Utc),
            Some(n - Duration::from_secs(7200))
        );
        assert_eq!(
            got("30 minutes ago", Zone::Utc),
            Some(n - Duration::from_secs(1800))
        );
        assert_eq!(
            got("3 days ago", Zone::Utc),
            Some(n - Duration::from_secs(259_200))
        );
        assert_eq!(
            got("45 SECONDS AGO", Zone::Utc),
            Some(n - Duration::from_secs(45))
        );
        assert_eq!(
            got("2 weeks ago", Zone::Utc),
            Some(n - Duration::from_secs(1_209_600))
        );
        assert_eq!(
            got("1 hour ago", Zone::Utc),
            Some(n - Duration::from_secs(3600))
        );
        assert_eq!(
            got("10 mins ago", Zone::Utc),
            Some(n - Duration::from_secs(600))
        );
    }

    #[test]
    fn bare_relative_without_a_direction_is_rejected() {
        assert_eq!(got("2h", Zone::Utc), None);
        assert_eq!(got("+2h ago", Zone::Utc), None);
    }

    // --------------------------------------------------------------------- zones

    #[test]
    fn zoneless_input_differs_by_the_local_offset() {
        // The text is built from the current local wall clock, so the offset that
        // applies to it is the one local_offset_seconds() reports.
        let now = SystemTime::now();
        let text = format(now, Zone::Local);
        let as_local = parse(&text, now, Zone::Local).expect("local");
        let as_utc = parse(&text, now, Zone::Utc).expect("utc");
        assert_eq!(
            ns_of(as_utc) - ns_of(as_local),
            local_offset_seconds() as i64 * NS
        );
    }

    #[test]
    fn bare_time_uses_todays_date_in_the_requested_zone() {
        let off = local_offset_seconds();
        // A local wall clock near midnight, so UTC sits on the other side of it.
        let hour = if off < 0 { 23 } else { 0 };
        let wall = NaiveDate::from_ymd_opt(2026, 6, 15)
            .unwrap()
            .and_hms_opt(hour, 30, 0)
            .unwrap();
        let now = SystemTime::from(resolve_local(wall).unwrap().with_timezone(&Utc));

        let utc_date = utc_of(now).date_naive();
        let local_date = utc_of(now).with_timezone(&Local).date_naive();
        if off != 0 {
            assert_ne!(utc_date, local_date, "test setup should straddle midnight");
        }

        let at_utc = parse("00:10", now, Zone::Utc).expect("utc");
        assert_eq!(
            at_utc,
            SystemTime::from(Utc.from_utc_datetime(&utc_date.and_hms_opt(0, 10, 0).unwrap()))
        );

        let at_local = parse("00:10", now, Zone::Local).expect("local");
        let want = resolve_local(local_date.and_hms_opt(0, 10, 0).unwrap()).unwrap();
        assert_eq!(at_local, SystemTime::from(want.with_timezone(&Utc)));
    }

    #[test]
    fn explicit_zone_in_the_input_wins() {
        for zone in [Zone::Utc, Zone::Local] {
            assert_eq!(
                got("2026-01-31T09:12:44Z", zone),
                Some(utc(2026, 1, 31, 9, 12, 44, 0))
            );
            assert_eq!(
                got("2026-01-31T09:12:44+13:00", zone),
                Some(utc(2026, 1, 30, 20, 12, 44, 0))
            );
            assert_eq!(
                got("2026-01-31T09:12:44-0530", zone),
                Some(utc(2026, 1, 31, 14, 42, 44, 0))
            );
            assert_eq!(
                got("2026-01-31 09:12 +13", zone),
                Some(utc(2026, 1, 30, 20, 12, 0, 0))
            );
            assert_eq!(
                got("2026-01-31 09:12 UTC", zone),
                Some(utc(2026, 1, 31, 9, 12, 0, 0))
            );
        }
    }

    #[test]
    fn a_bare_time_with_an_explicit_zone_uses_that_zones_date() {
        // At the fixed now the +13:00 wall clock already reads 2026-02-14 16:04,
        // so 00:10 on that day is 2026-02-13 11:10 UTC.
        assert_eq!(
            got("00:10+13:00", Zone::Utc),
            Some(utc(2026, 2, 13, 11, 10, 0, 0))
        );
    }

    // ------------------------------------------------------------------ rejections

    #[test]
    fn nonsense_is_rejected() {
        for bad in [
            "",
            "   ",
            "\t\t",
            "tomorrow",
            "yesterday",
            "2026-13-45",
            "25:99",
            "banana",
            "999999-01-01",
            "2026-02-30",
            "09:",
            ":12",
            "2026-01-31 09:12 nonsense",
            "2026-01-31 09:12 +99:99",
            "-2x",
            "-h",
            "--",
            "/",
            "0/0/0000",
            "2026",
        ] {
            for zone in [Zone::Utc, Zone::Local] {
                assert_eq!(parse(bad, fixed_now(), zone), None, "input {bad:?}");
            }
        }
    }

    #[test]
    fn absurd_values_do_not_panic() {
        // Past what an i64 of nanoseconds can hold, so the formatters must clamp.
        // The platform's own SystemTime range is narrower still, so step down
        // until one exists rather than overflowing inside the test.
        for secs in [1_000_000_000_000u64, 100_000_000_000, 1_000_000_000] {
            let d = Duration::from_secs(secs);
            if let Some(huge) = SystemTime::UNIX_EPOCH.checked_add(d) {
                let _ = format(huge, Zone::Utc);
                let _ = format(huge, Zone::Local);
                let _ = format_rfc3339(huge);
            }
            if let Some(tiny) = SystemTime::UNIX_EPOCH.checked_sub(d) {
                let _ = format(tiny, Zone::Utc);
                let _ = format(tiny, Zone::Local);
                let _ = format_rfc3339(tiny);
            }
        }
        for n in [i64::MIN, i64::MAX, 0, -1] {
            let _ = format_nanos(n, Zone::Utc);
            let _ = format_nanos(n, Zone::Local);
        }
        let _ = parse(&"9".repeat(400), fixed_now(), Zone::Utc);
        let _ = parse(&format!("-{}h", "9".repeat(30)), fixed_now(), Zone::Utc);
        let _ = parse("-9223372036854775807w", fixed_now(), Zone::Utc);
    }

    // ---------------------------------------------------------------------- format

    #[test]
    fn format_layout() {
        assert_eq!(
            format(utc(2026, 1, 31, 9, 12, 44, 512_000_000), Zone::Utc),
            "2026-01-31 09:12:44.512"
        );
        assert_eq!(format_nanos(0, Zone::Utc), "1970-01-01 00:00:00.000");
    }

    #[test]
    fn format_and_format_nanos_agree() {
        for at in [
            utc(2026, 1, 31, 9, 12, 44, 512_000_000),
            utc(1970, 1, 1, 0, 0, 0, 0),
            utc(1999, 12, 31, 23, 59, 59, 999_000_000),
        ] {
            for zone in [Zone::Utc, Zone::Local] {
                assert_eq!(format(at, zone), format_nanos(nanos_of(at), zone));
            }
        }
    }

    #[test]
    fn format_nanos_handles_zero_and_negative() {
        assert_eq!(format_nanos(0, Zone::Utc), "1970-01-01 00:00:00.000");
        assert_eq!(format_nanos(-1, Zone::Utc), "1969-12-31 23:59:59.999");
        assert_eq!(format_nanos(-NS, Zone::Utc), "1969-12-31 23:59:59.000");
        assert_eq!(
            format_nanos(-2_208_988_800 * NS, Zone::Utc),
            "1900-01-01 00:00:00.000"
        );
    }

    #[test]
    fn format_in_local_differs_by_the_offset() {
        let now = SystemTime::now();
        let in_utc = parse(&format(now, Zone::Utc), now, Zone::Utc).unwrap();
        let in_local = parse(&format(now, Zone::Local), now, Zone::Utc).unwrap();
        assert_eq!(
            ns_of(in_local) - ns_of(in_utc),
            local_offset_seconds() as i64 * NS
        );
    }

    // ----------------------------------------------------------------- reinterpret

    #[test]
    fn reinterpret_returns_none_when_the_zones_match() {
        let n = nanos_of(utc(2026, 1, 31, 9, 12, 44, 0));
        assert_eq!(reinterpret(n, Zone::Utc, Zone::Utc), None);
        assert_eq!(reinterpret(n, Zone::Local, Zone::Local), None);
    }

    #[test]
    fn reinterpret_shifts_by_the_local_offset() {
        let n = nanos_of(SystemTime::now());
        let off = local_offset_seconds() as i64 * NS;

        let to_local = reinterpret(n, Zone::Utc, Zone::Local).expect("utc to local");
        assert_eq!(to_local, format_nanos(n + off, Zone::Utc));

        let to_utc = reinterpret(n, Zone::Local, Zone::Utc).expect("local to utc");
        assert_eq!(to_utc, format_nanos(n - off, Zone::Utc));
    }

    #[test]
    fn reinterpret_never_panics_on_extremes() {
        for n in [i64::MIN, i64::MAX, 0, -1] {
            let _ = reinterpret(n, Zone::Utc, Zone::Local);
            let _ = reinterpret(n, Zone::Local, Zone::Utc);
        }
    }

    // --------------------------------------------------------------------- rfc3339

    #[test]
    fn rfc3339_round_trips_through_parse() {
        for at in [
            utc(2026, 1, 31, 9, 12, 44, 512_000_000),
            utc(1970, 1, 1, 0, 0, 0, 0),
            utc(2026, 12, 31, 23, 59, 59, 999_000_000),
        ] {
            let text = format_rfc3339(at);
            assert!(text.ends_with('Z'), "{text}");
            for zone in [Zone::Utc, Zone::Local] {
                assert_eq!(parse(&text, fixed_now(), zone), Some(at), "{text}");
            }
        }
    }

    // ---------------------------------------------------------------------- offset

    #[test]
    fn offset_label_layout() {
        assert_eq!(offset_label(13 * 3600), "+13:00");
        assert_eq!(offset_label(-(5 * 3600 + 30 * 60)), "-05:30");
        assert_eq!(offset_label(0), "+00:00");
        assert_eq!(offset_label(45 * 60), "+00:45");
        let label = local_offset_label();
        assert_eq!(label.len(), 6, "{label}");
        assert!(label.starts_with('+') || label.starts_with('-'), "{label}");
        assert_eq!(local_offset_label(), offset_label(local_offset_seconds()));
    }

    #[test]
    fn zone_default_is_utc() {
        assert_eq!(Zone::default(), Zone::Utc);
    }
}
