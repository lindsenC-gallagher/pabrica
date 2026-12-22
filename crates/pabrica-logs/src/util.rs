pub fn fmt_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.2} {}", UNITS[u])
    }
}

pub fn fmt_micros(us: u64) -> String {
    if us < 1_000 {
        format!("{us} us")
    } else if us < 1_000_000 {
        format!("{:.1} ms", us as f64 / 1_000.0)
    } else {
        format!("{:.2} s", us as f64 / 1_000_000.0)
    }
}

/// Width of the column [`fmt_gap`] fills, in characters.
pub const GAP_WIDTH: usize = 7;

/// The pause between two log lines, for the column beside them.
///
/// Always [`GAP_WIDTH`] characters wide so the column never shifts as you
/// scroll: `+1.234s`, `+15.2ms`, `-2.50s` for a line older than the one above
/// it, blank for no gap at all. The unit is chosen by size and the decimals by
/// what is left over, so the figure is as precise as the space allows.
pub fn fmt_gap(nanos: i64) -> String {
    if nanos == 0 {
        return " ".repeat(GAP_WIDTH);
    }
    let sign = if nanos < 0 { '-' } else { '+' };
    let magnitude = nanos.unsigned_abs();
    let (value, unit) = match magnitude {
        n if n < 1_000 => (n as f64, "ns"),
        n if n < 1_000_000 => (n as f64 / 1e3, "us"),
        n if n < 1_000_000_000 => (n as f64 / 1e6, "ms"),
        n if n < 60_000_000_000 => (n as f64 / 1e9, "s"),
        n if n < 3_600_000_000_000 => (n as f64 / 6e10, "m"),
        n => (n as f64 / 3.6e12, "h"),
    };

    // The sign and the unit are fixed, so the rest of the width goes on the
    // number, and whatever that leaves after the whole part goes on decimals.
    let whole = match value {
        v if v < 10.0 => 1,
        v if v < 100.0 => 2,
        v if v < 1000.0 => 3,
        _ => 4,
    };
    let room = GAP_WIDTH.saturating_sub(1 + unit.len());
    let decimals = room.saturating_sub(whole + 1);
    let text = format!("{sign}{value:.decimals$}{unit}");
    format!("{text:>GAP_WIDTH$}")
}

pub fn fmt_count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{fmt_gap, GAP_WIDTH};

    #[test]
    fn every_gap_fills_the_column_exactly() {
        let sizes = [
            0,
            1,
            999,
            1_000,
            999_999,
            1_000_000,
            999_999_999,
            1_000_000_000,
            59_999_999_999,
            60_000_000_000,
            3_599_999_999_999,
            3_600_000_000_000,
            99 * 3_600_000_000_000,
        ];
        for size in sizes {
            for signed in [size, -size] {
                let text = fmt_gap(signed);
                assert_eq!(
                    text.chars().count(),
                    GAP_WIDTH,
                    "{signed} gave {text:?}, which is {} wide",
                    text.chars().count()
                );
            }
        }
    }

    #[test]
    fn a_gap_carries_its_direction() {
        assert!(fmt_gap(1_500_000_000).starts_with('+'));
        assert!(fmt_gap(-1_500_000_000).trim_start().starts_with('-'));
        assert!(fmt_gap(0).trim().is_empty());
    }

    #[test]
    fn units_step_up_with_size() {
        assert!(fmt_gap(500).ends_with("ns"));
        assert!(fmt_gap(500_000).ends_with("us"));
        assert!(fmt_gap(500_000_000).ends_with("ms"));
        assert!(fmt_gap(5_000_000_000).ends_with('s'));
        assert!(fmt_gap(300_000_000_000).ends_with('m'));
        assert!(fmt_gap(7_200_000_000_000).ends_with('h'));
    }

    #[test]
    fn a_small_gap_keeps_its_precision() {
        // 1.5 seconds, with room for three decimals after the sign and unit.
        assert_eq!(fmt_gap(1_500_000_000).trim(), "+1.500s");
    }
}
