//! Claude subscription rate limits, from the CLI's `rate_limit_event` (5-hour and weekly windows).

use chrono::FixedOffset;
use serde::{Deserialize, Serialize};

use crate::ids::Timestamp;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitStatus {
    #[default]
    Allowed,
    AllowedWarning,
    Rejected,
}

/// One rate-limit window as last reported.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LimitWindow {
    /// Whole percent used, 0 to 100; `None` when the CLI did not say.
    #[serde(default)]
    pub used_pct: Option<u8>,
    #[serde(default)]
    pub resets_at: Option<Timestamp>,
    #[serde(default)]
    pub status: LimitStatus,
}

impl LimitWindow {
    /// From the CLI's 0..1 utilization; rounds down so 79.9% stays under an 80% threshold.
    pub fn pct_of(utilization: f64) -> u8 {
        (utilization.clamp(0.0, 1.0) * 100.0).floor() as u8
    }

    /// Percent used, counting a rejected window as full.
    pub fn used(&self) -> Option<u8> {
        match self.status {
            LimitStatus::Rejected => Some(100),
            _ => self.used_pct,
        }
    }

    fn expired(&self, now: Timestamp) -> bool {
        self.resets_at.is_some_and(|r| r <= now)
    }
}

/// The Claude windows pabrica watches. Each holds the latest report for it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ClaudeLimits {
    #[serde(default)]
    pub five_hour: Option<LimitWindow>,
    #[serde(default)]
    pub seven_day: Option<LimitWindow>,
}

impl ClaudeLimits {
    pub fn is_empty(&self) -> bool {
        self.five_hour.is_none() && self.seven_day.is_none()
    }

    /// Takes each window `newer` reports, then drops windows that have reset.
    pub fn merge(&mut self, newer: ClaudeLimits, now: Timestamp) {
        if newer.five_hour.is_some() {
            self.five_hour = newer.five_hour;
        }
        if newer.seven_day.is_some() {
            self.seven_day = newer.seven_day;
        }
        self.expire(now);
    }

    pub fn expire(&mut self, now: Timestamp) {
        for w in [&mut self.five_hour, &mut self.seven_day] {
            if w.as_ref().is_some_and(|w| w.expired(now)) {
                *w = None;
            }
        }
    }
}

/// The banner line for the worst window at or over `threshold` (0..1), or `None`.
pub fn limit_warning(
    limits: &ClaudeLimits,
    threshold: f32,
    now: Timestamp,
    tz: FixedOffset,
) -> Option<String> {
    let windows = [
        ("weekly", limits.seven_day.as_ref()),
        ("5-hour", limits.five_hour.as_ref()),
    ];
    let (name, w, pct) = windows
        .into_iter()
        .filter_map(|(n, w)| Some((n, w?)))
        .filter(|(_, w)| !w.expired(now))
        .filter_map(|(n, w)| {
            let pct = w.used();
            let over = pct.is_some_and(|p| f32::from(p) / 100.0 >= threshold);
            let warned = pct.is_none() && w.status == LimitStatus::AllowedWarning;
            (over || warned).then_some((n, w, pct))
        })
        // Weekly comes first, so it wins a tie.
        .reduce(|a, b| {
            if b.2.unwrap_or(0) > a.2.unwrap_or(0) {
                b
            } else {
                a
            }
        })?;
    let resets = w
        .resets_at
        .map(|r| format!(", resets {}", r.with_timezone(&tz).format("%a %H:%M")))
        .unwrap_or_default();
    Some(match pct {
        Some(p) => format!("Claude usage at {p}% of the {name} limit{resets}"),
        None => format!("Claude usage is near the {name} limit{resets}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(h: u32) -> Timestamp {
        chrono::Utc.with_ymd_and_hms(2026, 12, 14, h, 0, 0).unwrap()
    }

    fn win(pct: Option<u8>, status: LimitStatus, resets: Option<Timestamp>) -> Option<LimitWindow> {
        Some(LimitWindow {
            used_pct: pct,
            resets_at: resets,
            status,
        })
    }

    const UTC: FixedOffset = FixedOffset::east_opt(0).unwrap();

    #[test]
    fn below_threshold_is_quiet() {
        let l = ClaudeLimits {
            five_hour: win(Some(79), LimitStatus::Allowed, None),
            seven_day: win(None, LimitStatus::Allowed, None),
        };
        assert_eq!(limit_warning(&l, 0.8, at(0), UTC), None);
        assert_eq!(
            limit_warning(&ClaudeLimits::default(), 0.8, at(0), UTC),
            None
        );
    }

    #[test]
    fn worst_window_wins_and_shows_reset() {
        let l = ClaudeLimits {
            five_hour: win(Some(82), LimitStatus::Allowed, Some(at(14))),
            seven_day: win(Some(84), LimitStatus::AllowedWarning, Some(at(9))),
        };
        assert_eq!(
            limit_warning(&l, 0.8, at(0), UTC).as_deref(),
            Some("Claude usage at 84% of the weekly limit, resets Mon 09:00")
        );
    }

    #[test]
    fn rejected_counts_as_full() {
        let l = ClaudeLimits {
            five_hour: win(None, LimitStatus::Rejected, None),
            seven_day: win(Some(90), LimitStatus::Allowed, None),
        };
        assert_eq!(
            limit_warning(&l, 0.8, at(0), UTC).as_deref(),
            Some("Claude usage at 100% of the 5-hour limit")
        );
    }

    #[test]
    fn warning_without_a_number_still_shows() {
        let l = ClaudeLimits {
            five_hour: win(None, LimitStatus::AllowedWarning, None),
            seven_day: None,
        };
        assert_eq!(
            limit_warning(&l, 0.8, at(0), UTC).as_deref(),
            Some("Claude usage is near the 5-hour limit")
        );
    }

    #[test]
    fn a_window_past_its_reset_is_ignored() {
        let l = ClaudeLimits {
            five_hour: win(Some(95), LimitStatus::Allowed, Some(at(1))),
            seven_day: None,
        };
        assert_eq!(limit_warning(&l, 0.8, at(2), UTC), None);
    }

    #[test]
    fn merge_keeps_latest_per_window_and_drops_reset_ones() {
        let mut l = ClaudeLimits {
            five_hour: win(Some(50), LimitStatus::Allowed, Some(at(1))),
            seven_day: win(Some(81), LimitStatus::Allowed, Some(at(20))),
        };
        l.merge(
            ClaudeLimits {
                five_hour: None,
                seven_day: win(Some(85), LimitStatus::Allowed, Some(at(20))),
            },
            at(2),
        );
        assert_eq!(l.five_hour, None);
        assert_eq!(l.seven_day.and_then(|w| w.used_pct), Some(85));
    }

    #[test]
    fn utilization_rounds_down() {
        assert_eq!(LimitWindow::pct_of(0.799), 79);
        assert_eq!(LimitWindow::pct_of(1.5), 100);
    }
}
