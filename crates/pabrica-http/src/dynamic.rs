//! `{{$name}}` values made at send time, as VS Code REST Client defines them: `$guid` (or
//! `$uuid`), `$timestamp`, `$randomInt`, `$datetime` and `$localDatetime`. `$processEnv` and
//! `$dotenv` are left out: they would hand the engine's environment to whatever host a file names.

/// The clock and the dice dynamic variables read; the engine passes real ones, tests fixed ones.
pub struct Dynamic<'a> {
    /// Now, in milliseconds since 1970 UTC.
    pub now_ms: i64,
    /// The local time zone's offset from UTC, in seconds.
    pub local_offset_s: i32,
    /// 128 fresh random bits per call.
    pub random: &'a dyn Fn() -> u128,
}

const DAY_MS: i64 = 86_400_000;
/// The furthest a JavaScript date goes from 1970, so REST Client's limit too.
const MAX_MS: i64 = 100_000_000 * DAY_MS;
const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

impl Dynamic<'_> {
    /// The value of `$...` text such as `$randomInt 1 10`; none for a name or form it does not know.
    pub fn value(&self, text: &str) -> Option<String> {
        let mut parts = text.split_whitespace();
        let name = parts.next()?;
        let args: Vec<&str> = parts.collect();
        match (name, args.as_slice()) {
            ("$guid" | "$uuid" | "$random.uuid", []) => Some(uuid_v4((self.random)())),
            ("$timestamp", offset) => Some((self.at(offset)?.div_euclid(1000)).to_string()),
            ("$randomInt", []) => Some(self.between(0, 1000).to_string()),
            ("$randomInt", [lo, hi]) => {
                Some(self.between(lo.parse().ok()?, hi.parse().ok()?).to_string())
            }
            ("$datetime", [format, offset @ ..]) => {
                let ms = self.at(offset)?;
                match *format {
                    "iso8601" => Some(iso(ms, None)),
                    "rfc1123" => Some(rfc1123(ms, None)),
                    _ => None,
                }
            }
            ("$localDatetime", [format, offset @ ..]) => {
                let ms = self.at(offset)?;
                let off = self.local_offset_s;
                match *format {
                    "iso8601" => Some(iso(ms, Some(off))),
                    "rfc1123" => Some(rfc1123(ms, Some(off))),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Now moved by an optional `<n> <unit>` offset, such as `-3 d`.
    fn at(&self, offset: &[&str]) -> Option<i64> {
        match offset {
            [] => Some(self.now_ms),
            [n, unit] => add(self.now_ms, n.parse().ok()?, unit),
            _ => None,
        }
    }

    /// A whole number from `lo` up to but not including `hi`, as REST Client does.
    fn between(&self, lo: i64, hi: i64) -> i64 {
        if hi <= lo {
            return lo;
        }
        let span = hi.abs_diff(lo);
        lo.wrapping_add_unsigned(((self.random)() % u128::from(span)) as u64)
    }
}

/// 128 random bits as a version 4 UUID.
fn uuid_v4(bits: u128) -> String {
    let b = (((bits & !(0xF << 76)) | (0x4 << 76)) & !(0x3 << 62)) | (0x2 << 62);
    let h = format!("{b:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

/// `ms` moved by `n` of `unit` (y, M, w, d, h, m, s, ms); months keep the day where they can.
/// `None` past [`MAX_MS`].
fn add(ms: i64, n: i64, unit: &str) -> Option<i64> {
    let step = match unit {
        "ms" => 1,
        "s" => 1000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => DAY_MS,
        "w" => 7 * DAY_MS,
        "M" | "y" => {
            let months = if unit == "y" { n.checked_mul(12)? } else { n };
            let (day, rest) = (ms.div_euclid(DAY_MS), ms.rem_euclid(DAY_MS));
            let (y, m, d) = civil(day);
            let total = (y * 12 + i64::from(m) - 1).checked_add(months)?;
            if total.unsigned_abs() > 12 * 300_000 {
                return None;
            }
            let (y, m) = (total.div_euclid(12), total.rem_euclid(12) as u32 + 1);
            let d = d.min(month_len(y, m));
            return in_range(days_from_civil(y, m, d) * DAY_MS + rest);
        }
        _ => return None,
    };
    in_range(ms.checked_add(n.checked_mul(step)?)?)
}

fn in_range(ms: i64) -> Option<i64> {
    (ms.unsigned_abs() <= MAX_MS as u64).then_some(ms)
}

fn month_len(y: i64, m: u32) -> u32 {
    match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 as (year, month, day); Howard Hinnant's algorithm.
fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Date and time parts of `ms`, shifted by `offset_s` when given.
fn parts(ms: i64, offset_s: Option<i32>) -> (i64, (i64, u32, u32), i64, i64, i64, i64) {
    let ms = ms + i64::from(offset_s.unwrap_or(0)) * 1000;
    let day = ms.div_euclid(DAY_MS);
    let t = ms.rem_euclid(DAY_MS);
    (
        day,
        civil(day),
        t / 3_600_000,
        t / 60_000 % 60,
        t / 1000 % 60,
        t % 1000,
    )
}

/// `+13:00` with `colon`, else `+1300`.
fn zone(offset_s: i32, colon: bool) -> String {
    let sign = if offset_s < 0 { '-' } else { '+' };
    let m = offset_s.unsigned_abs() / 60;
    let sep = if colon { ":" } else { "" };
    format!("{sign}{:02}{sep}{:02}", m / 60, m % 60)
}

/// UTC as JavaScript's `toISOString`, or local as dayjs's `format()`.
fn iso(ms: i64, local: Option<i32>) -> String {
    let (_, (y, mo, d), h, mi, s, milli) = parts(ms, local);
    match local {
        None => format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{milli:03}Z"),
        Some(off) => format!(
            "{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}{}",
            zone(off, true)
        ),
    }
}

/// `Mon, 01 Jan 2024 00:00:00 GMT`, or with the local offset such as `+1300`.
fn rfc1123(ms: i64, local: Option<i32>) -> String {
    let (day, (y, mo, d), h, mi, s, _) = parts(ms, local);
    let wd = DAYS[day.rem_euclid(7) as usize];
    let tz = local.map_or_else(|| "GMT".to_owned(), |off| zone(off, false));
    format!(
        "{wd}, {d:02} {} {y:04} {h:02}:{mi:02}:{s:02} {tz}",
        MONTHS[mo as usize - 1]
    )
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// 2024-01-31T22:30:15.250Z, a Wednesday, in a +13:00 zone.
    const NOW: i64 = 1_706_740_215_250;

    fn with<T>(random: u128, f: impl FnOnce(&Dynamic) -> T) -> T {
        let r = move || random;
        f(&Dynamic {
            now_ms: NOW,
            local_offset_s: 13 * 3600,
            random: &r,
        })
    }

    #[test]
    fn dates_and_timestamps_follow_rest_client() {
        with(0, |d| {
            assert_eq!(d.value("$timestamp").as_deref(), Some("1706740215"));
            assert_eq!(d.value("$timestamp -1 h").as_deref(), Some("1706736615"));
            assert_eq!(
                d.value("$datetime iso8601").as_deref(),
                Some("2024-01-31T22:30:15.250Z")
            );
            assert_eq!(
                d.value("$datetime rfc1123").as_deref(),
                Some("Wed, 31 Jan 2024 22:30:15 GMT")
            );
            assert_eq!(
                d.value("$localDatetime iso8601").as_deref(),
                Some("2024-02-01T11:30:15+13:00")
            );
            assert_eq!(
                d.value("$localDatetime rfc1123").as_deref(),
                Some("Thu, 01 Feb 2024 11:30:15 +1300")
            );
            // A month on from 31 January is the end of February, in a leap year.
            assert_eq!(
                d.value("$datetime iso8601 1 M").as_deref(),
                Some("2024-02-29T22:30:15.250Z")
            );
            assert_eq!(
                d.value("$datetime iso8601 -1 y").as_deref(),
                Some("2023-01-31T22:30:15.250Z")
            );
            assert_eq!(
                d.value("$datetime iso8601 2 w").as_deref(),
                Some("2024-02-14T22:30:15.250Z")
            );
        });
    }

    #[test]
    fn uuids_and_random_numbers_use_the_dice() {
        with(u128::MAX, |d| {
            assert_eq!(
                d.value("$guid").as_deref(),
                Some("ffffffff-ffff-4fff-bfff-ffffffffffff")
            );
            assert_eq!(d.value("$uuid"), d.value("$guid"));
        });
        with(17, |d| {
            assert_eq!(d.value("$randomInt 10 20").as_deref(), Some("17"));
            assert_eq!(d.value("$randomInt -5 5").as_deref(), Some("2"));
            assert_eq!(d.value("$randomInt 3 3").as_deref(), Some("3"));
            assert_eq!(d.value("$randomInt").as_deref(), Some("17"));
        });
        let n = Cell::new(0u128);
        let next = || {
            n.set(n.get() + 1);
            n.get()
        };
        let d = Dynamic {
            now_ms: NOW,
            local_offset_s: 0,
            random: &next,
        };
        assert_ne!(d.value("$guid"), d.value("$guid"), "each use is new");
    }

    #[test]
    fn unknown_names_and_forms_are_none() {
        with(0, |d| {
            for t in [
                "$processEnv HOME",
                "$dotenv TOKEN",
                "$datetime",
                "$datetime \"DD-MM-YYYY\"",
                "$timestamp 1 fortnight",
                "$randomInt x 2",
                "$guid now",
            ] {
                assert_eq!(d.value(t), None, "{t}");
            }
        });
    }

    #[test]
    fn numbers_too_big_for_a_date_are_errors() {
        with(u128::MAX, |d| {
            for unit in ["ms", "s", "m", "h", "d", "w", "M", "y"] {
                for n in [
                    "999999999999999999",
                    "-999999999999999999",
                    "9223372036854775807",
                    "-9223372036854775808",
                ] {
                    for name in ["$timestamp", "$datetime iso8601", "$localDatetime rfc1123"] {
                        assert_eq!(d.value(&format!("{name} {n} {unit}")), None, "{n} {unit}");
                    }
                }
            }
            assert_eq!(d.value("$timestamp 999999999999 y"), None);
            assert!(d.value("$datetime iso8601 100000 y").is_some());
            let all = d.value("$randomInt -9223372036854775808 9223372036854775807");
            assert!(all.is_some());
        });
    }

    #[test]
    fn civil_dates_round_trip() {
        for day in [-719_468, -1, 0, 59, 11_016, 19_753, 2_932_896] {
            let (y, m, d) = civil(day);
            assert_eq!(days_from_civil(y, m, d), day);
        }
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(19_753), (2024, 1, 31));
    }
}
