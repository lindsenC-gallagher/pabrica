//! The weekly reminder to fill in the timesheet. The last week handled is saved, so a PC asleep
//! or an app closed at the set time gets it once, late, and a restart never repeats it.

use chrono::{DateTime, Datelike, NaiveDate, TimeZone};
use pabrica_core::*;
use serde::{Deserialize, Serialize};

use crate::state::State;

pub(crate) const KV: &str = "timesheet.reminded";

/// A reminder missed by more than this is dropped. Four days reaches the Tuesday after a long weekend.
const LATE: chrono::Duration = chrono::Duration::days(4);

/// The setting the reminder last ran under, and the date of the last due time dealt with.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reminded {
    setting: TimesheetReminder,
    date: NaiveDate,
}

impl State {
    /// Raises the timesheet reminder when its time has come; `now` is local.
    pub(crate) fn remind_timesheet<Tz: TimeZone>(&mut self, now: DateTime<Tz>) {
        let setting = self.timesheet;
        let Some(due) = setting.last_due(now.clone()) else {
            return;
        };
        let date = due.date_naive();
        // A date still to come was saved while the clock was ahead.
        let last = (self.timesheet_reminded).filter(|l| l.date <= now.date_naive());
        if last.is_some_and(|l| l.setting == setting && l.date >= date) {
            return;
        }
        let done = Reminded { setting, date };
        self.timesheet_reminded = Some(done);
        self.kv(KV, serde_json::to_value(done).unwrap_or_default());
        // A first run, or a new day or time, waits for its next turn.
        let same = last.is_some_and(|l| l.setting == setting);
        if !same || !setting.remind || now.clone() - due > LATE {
            return;
        }
        self.notify(
            NotificationKind::Reminder,
            "Fill in your timesheet".into(),
            format!("For the week of {}.", week_of(date)),
            None,
            vec![NotificationAction {
                label: "Open Timesheet".into(),
                command: Command::AppNavigate {
                    route: Route::Timesheet,
                },
            }],
            format!("timesheet:{date}T{}", setting.remind_at),
            now.to_utc(),
        );
    }
}

/// "21 Dec", the Monday of `date`'s week.
fn week_of(date: NaiveDate) -> String {
    let back = date.weekday().num_days_from_monday();
    (date - chrono::Duration::days(back.into()))
        .format("%-d %b")
        .to_string()
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;
    use pabrica_config::Config;

    use super::*;
    use crate::persist::{Change, EngineStore as _, Loaded};

    /// December 2026 in New Zealand; the 18th and 25th are Fridays.
    fn at(day: u32, hour: u32, minute: u32) -> DateTime<FixedOffset> {
        let nz = FixedOffset::east_opt(13 * 3600).unwrap();
        nz.with_ymd_and_hms(2026, 12, day, hour, minute, 0).unwrap()
    }

    fn state(kv: Option<serde_json::Value>, config: &Config) -> State {
        let kv = kv.into_iter().map(|v| (KV.to_owned(), v)).collect();
        let loaded = Loaded {
            kv,
            ..Loaded::default()
        };
        State::new(loaded, config, at(1, 0, 0).to_utc())
    }

    fn count(s: &State) -> usize {
        s.notifications.len()
    }

    fn saved(s: &State) -> Option<serde_json::Value> {
        (s.out.changes.iter().rev()).find_map(|c| match c {
            Change::Kv(k, v) if k == KV => Some(v.clone()),
            _ => None,
        })
    }

    #[test]
    fn it_fires_once_on_friday_at_four_and_opens_the_page() {
        let mut s = state(None, &Config::default());
        s.remind_timesheet(at(23, 9, 0));
        s.remind_timesheet(at(25, 15, 59));
        assert_eq!(count(&s), 0, "a first run does not remind for last week");
        s.remind_timesheet(at(25, 16, 0));
        s.remind_timesheet(at(25, 16, 1));
        s.remind_timesheet(at(28, 9, 0));
        assert_eq!(count(&s), 1);
        let n = &s.notifications[0];
        assert_eq!(n.body, "For the week of 21 Dec.");
        let open = Command::AppNavigate {
            route: Route::Timesheet,
        };
        assert_eq!(n.actions[0].command, open);
    }

    #[test]
    fn due_while_the_pc_sleeps_fires_once_on_wake() {
        let mut s = state(None, &Config::default());
        s.remind_timesheet(at(25, 15, 17));
        s.remind_timesheet(at(25, 16, 43));
        s.remind_timesheet(at(25, 16, 44));
        assert_eq!(count(&s), 1);
    }

    #[test]
    fn a_time_missed_while_closed_fires_once_late_even_across_a_restart() {
        let c = Config::default();
        let mut s = state(None, &c);
        s.remind_timesheet(at(23, 9, 0));
        // Closed on Friday, opened on Monday.
        let mut s = state(saved(&s), &c);
        s.remind_timesheet(at(28, 9, 0));
        assert_eq!(count(&s), 1);
        // A restart with the notification long pruned does not repeat it.
        let mut s = state(saved(&s), &c);
        s.remind_timesheet(at(28, 9, 5));
        assert_eq!(count(&s), 0);
    }

    #[tokio::test]
    async fn closed_on_thursday_and_opened_on_monday_reminds_through_the_real_database() {
        let clock = std::sync::Arc::new(crate::FakeClock::new(at(24, 9, 0).to_utc()));
        let store = pabrica_store::Store::open_in_memory().unwrap();
        let es = crate::SqliteEngineStore::new(store, clock);
        let c = Config::default();
        let mut s = state(None, &c);
        s.remind_timesheet(at(24, 9, 0));
        es.apply(std::mem::take(&mut s.out.changes)).await.unwrap();
        let mut s = State::new(es.load().await.unwrap(), &c, at(28, 9, 0).to_utc());
        s.remind_timesheet(at(28, 9, 0));
        assert_eq!(count(&s), 1);
    }

    #[test]
    fn a_clock_that_was_ahead_does_not_silence_the_weeks_until_then() {
        let mut s = state(None, &Config::default());
        s.remind_timesheet(at(31, 9, 0));
        // Set right again: this Friday still counts, once.
        s.remind_timesheet(at(23, 9, 0));
        s.remind_timesheet(at(25, 16, 0));
        s.remind_timesheet(at(25, 16, 1));
        assert_eq!(count(&s), 1);
    }

    #[test]
    fn a_reminder_missed_by_most_of_a_week_is_dropped() {
        let c = Config::default();
        let mut s = state(None, &c);
        s.remind_timesheet(at(16, 9, 0));
        s.remind_timesheet(at(24, 9, 0));
        assert_eq!(count(&s), 0);
        s.remind_timesheet(at(25, 16, 0));
        assert_eq!(count(&s), 1);
    }

    #[test]
    fn off_or_a_hidden_page_never_reminds_and_a_new_time_waits_its_turn() {
        for off in ["remind", "page"] {
            let mut c = Config::default();
            c.timesheet.remind = off != "remind";
            c.features.timesheet = off != "page";
            let mut s = state(None, &c);
            s.remind_timesheet(at(23, 9, 0));
            s.remind_timesheet(at(25, 16, 0));
            assert_eq!(count(&s), 0, "{off}");
            // Back on after the time: not for this week.
            s.apply_config(&Config::default());
            s.remind_timesheet(at(25, 17, 0));
            assert_eq!(count(&s), 0, "{off}");
        }
        let mut c = Config::default();
        let mut s = state(None, &c);
        s.remind_timesheet(at(21, 9, 0));
        c.timesheet.remind_day = chrono::Weekday::Tue;
        s.apply_config(&c);
        s.remind_timesheet(at(22, 17, 0));
        assert_eq!(count(&s), 0, "set after today's time");
        s.remind_timesheet(at(29, 16, 0));
        assert_eq!(count(&s), 1);
    }
}
