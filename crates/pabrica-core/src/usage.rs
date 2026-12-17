//! Claude usage per turn, and the summaries Settings shows (DECISIONS U3).

use std::collections::BTreeMap;
use std::ops::AddAssign;

use chrono::{Days, FixedOffset, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::ids::*;
use crate::model::TaskKind;

/// The operation name of Ask Claude chat turns.
pub const CHAT_OPERATION: &str = "chat";

/// Token counts for one or more Claude calls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageTokens {
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_creation: u64,
}

impl UsageTokens {
    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_creation
    }

    /// `self` minus `earlier`, never below zero.
    pub fn since(&self, earlier: &UsageTokens) -> UsageTokens {
        UsageTokens {
            input: self.input.saturating_sub(earlier.input),
            output: self.output.saturating_sub(earlier.output),
            cache_read: self.cache_read.saturating_sub(earlier.cache_read),
            cache_creation: self.cache_creation.saturating_sub(earlier.cache_creation),
        }
    }
}

impl AddAssign for UsageTokens {
    fn add_assign(&mut self, o: UsageTokens) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.cache_creation += o.cache_creation;
    }
}

/// One model's share of one turn, from the CLI's result message.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelUsage {
    pub model: String,
    pub tokens: UsageTokens,
    pub cost_usd: f64,
}

/// One model's use in one turn of a session pabrica ran. Stored per turn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageRecord {
    pub at: Timestamp,
    #[serde(default)]
    pub session: Option<SessionId>,
    #[serde(default)]
    pub chat: Option<ChatId>,
    #[serde(default)]
    pub task: Option<TaskId>,
    #[serde(default)]
    pub row: Option<RowId>,
    #[serde(default)]
    pub agent: Option<AgentId>,
    /// A task kind such as `develop`, or `chat`.
    pub operation: String,
    pub model: String,
    pub tokens: UsageTokens,
    pub cost_usd: f64,
}

/// The operation name of a task kind, e.g. `fix_ci`.
pub fn operation_of(kind: TaskKind) -> String {
    match serde_json::to_value(kind) {
        Ok(serde_json::Value::String(s)) => s,
        _ => format!("{kind:?}").to_lowercase(),
    }
}

/// What the page calls an operation: `Develop`, `Ask Claude`, or the raw name.
pub fn operation_label(op: &str) -> String {
    if op == CHAT_OPERATION {
        return "Ask Claude".into();
    }
    serde_json::from_value::<TaskKind>(serde_json::Value::String(op.to_owned()))
        .map(|k| k.label().to_owned())
        .unwrap_or_else(|_| op.to_owned())
}

/// The period a usage summary covers, in local calendar days.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UsageRange {
    #[serde(rename = "today")]
    Today,
    #[default]
    #[serde(rename = "7d")]
    Week,
    #[serde(rename = "30d")]
    Month,
    #[serde(rename = "all")]
    All,
}

impl UsageRange {
    pub const ALL: [UsageRange; 4] = [
        UsageRange::Today,
        UsageRange::Week,
        UsageRange::Month,
        UsageRange::All,
    ];

    pub fn label(self) -> &'static str {
        match self {
            UsageRange::Today => "Today",
            UsageRange::Week => "7 days",
            UsageRange::Month => "30 days",
            UsageRange::All => "All time",
        }
    }

    /// The first local day in the range, or None for all time.
    pub fn first_day(self, today: NaiveDate) -> Option<NaiveDate> {
        let back = match self {
            UsageRange::Today => 0,
            UsageRange::Week => 6,
            UsageRange::Month => 29,
            UsageRange::All => return None,
        };
        today.checked_sub_days(Days::new(back))
    }

    /// The first instant in the range, for the store query.
    pub fn start(self, now: Timestamp, offset: FixedOffset) -> Option<Timestamp> {
        let day = self.first_day(local_day(now, offset))?;
        let local = day
            .and_hms_opt(0, 0, 0)?
            .and_local_timezone(offset)
            .single()?;
        Some(local.to_utc())
    }
}

/// Sums for a group of turns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageTotals {
    pub tokens: UsageTokens,
    pub cost_usd: f64,
    pub turns: u32,
}

impl UsageTotals {
    fn add(&mut self, r: &UsageRecord) {
        self.tokens += r.tokens;
        self.cost_usd += r.cost_usd;
        self.turns += 1;
    }
}

/// One line of a usage table: a model, an operation or a row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageGroup {
    /// The model name, operation name or row id.
    pub key: String,
    pub label: String,
    pub totals: UsageTotals,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageDay {
    pub day: NaiveDate,
    pub totals: UsageTotals,
}

/// Usage over a range, split four ways. Groups are sorted by cost, highest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageSummary {
    pub range: UsageRange,
    pub totals: UsageTotals,
    pub by_model: Vec<UsageGroup>,
    pub by_operation: Vec<UsageGroup>,
    /// Turns that belong to a row; chat turns are left out.
    pub by_row: Vec<UsageGroup>,
    /// Every local day in the range, oldest first, including days with no use.
    pub by_day: Vec<UsageDay>,
}

fn local_day(t: Timestamp, offset: FixedOffset) -> NaiveDate {
    t.with_timezone(&offset).date_naive()
}

/// Sums `records` that fall in `range`. Days are local to `offset`. Row labels are the row
/// ids; the engine swaps in titles.
pub fn summarize_usage(
    records: &[UsageRecord],
    range: UsageRange,
    now: Timestamp,
    offset: FixedOffset,
) -> UsageSummary {
    let today = local_day(now, offset);
    let first = range.first_day(today);
    let inside: Vec<&UsageRecord> = records
        .iter()
        .filter(|r| first.is_none_or(|f| local_day(r.at, offset) >= f))
        .collect();

    let mut totals = UsageTotals::default();
    let mut model = BTreeMap::<String, UsageTotals>::new();
    let mut op = BTreeMap::<String, UsageTotals>::new();
    let mut row = BTreeMap::<String, UsageTotals>::new();
    let mut day = BTreeMap::<NaiveDate, UsageTotals>::new();
    for r in &inside {
        totals.add(r);
        model.entry(r.model.clone()).or_default().add(r);
        op.entry(r.operation.clone()).or_default().add(r);
        if let Some(id) = &r.row {
            row.entry(id.0.clone()).or_default().add(r);
        }
        day.entry(local_day(r.at, offset)).or_default().add(r);
    }

    let groups = |m: BTreeMap<String, UsageTotals>, label: &dyn Fn(&str) -> String| {
        let mut v: Vec<UsageGroup> = m
            .into_iter()
            .map(|(key, totals)| UsageGroup {
                label: label(&key),
                key,
                totals,
            })
            .collect();
        v.sort_by(|a, b| b.totals.cost_usd.total_cmp(&a.totals.cost_usd));
        v
    };

    let start = first.or_else(|| day.keys().next().copied());
    let by_day = start
        .map(|s| {
            s.iter_days()
                .take_while(|d| *d <= today)
                .map(|d| UsageDay {
                    day: d,
                    totals: day.get(&d).copied().unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default();

    UsageSummary {
        range,
        totals,
        by_model: groups(model, &|k| k.to_owned()),
        by_operation: groups(op, &operation_label),
        by_row: groups(row, &|k| k.to_owned()),
        by_day,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn rec(at: Timestamp, op: &str, model: &str, row: Option<&str>, cost: f64) -> UsageRecord {
        UsageRecord {
            at,
            session: None,
            chat: None,
            task: None,
            row: row.map(RowId::from),
            agent: None,
            operation: op.into(),
            model: model.into(),
            tokens: UsageTokens {
                input: 10,
                output: 5,
                cache_read: 100,
                cache_creation: 20,
            },
            cost_usd: cost,
        }
    }

    fn at(d: u32, h: u32) -> Timestamp {
        Utc.with_ymd_and_hms(2026, 12, d, h, 0, 0).unwrap()
    }

    #[test]
    fn ranges_count_local_calendar_days() {
        let nz = FixedOffset::east_opt(13 * 3600).unwrap();
        // 17 Dec 02:00 in NZ is 16 Dec 13:00 UTC.
        let now = at(16, 13);
        let records = vec![
            rec(at(16, 12), "develop", "claude-opus-5-5", Some("row_a"), 1.0), // NZ 17th 01:00
            rec(at(16, 10), "develop", "claude-opus-5-5", Some("row_a"), 2.0), // NZ 16th 23:00
            rec(at(9, 12), "research", "claude-fable-5", Some("row_b"), 4.0),  // NZ 10th
            rec(at(1, 12), "chat", "claude-opus-5-5", None, 8.0),              // NZ 2nd
        ];
        let cost = |r| summarize_usage(&records, r, now, nz).totals.cost_usd;
        assert_eq!(cost(UsageRange::Today), 1.0);
        assert_eq!(cost(UsageRange::Week), 3.0);
        assert_eq!(cost(UsageRange::Month), 15.0);
        assert_eq!(cost(UsageRange::All), 15.0);
        assert_eq!(
            UsageRange::Today.start(now, nz),
            Some(Utc.with_ymd_and_hms(2026, 12, 16, 11, 0, 0).unwrap())
        );
        assert_eq!(UsageRange::All.start(now, nz), None);
    }

    #[test]
    fn summaries_group_by_model_operation_row_and_day() {
        let utc = FixedOffset::east_opt(0).unwrap();
        let now = at(17, 12);
        let records = vec![
            rec(at(17, 9), "develop", "claude-opus-5-5", Some("row_a"), 1.5),
            rec(at(17, 10), "chat", "claude-opus-5-5", None, 0.5),
            rec(at(15, 10), "research", "claude-fable-5", Some("row_b"), 3.0),
            rec(at(15, 11), "develop", "claude-opus-5-5", Some("row_a"), 1.0),
        ];
        let s = summarize_usage(&records, UsageRange::Week, now, utc);
        assert_eq!(s.totals.turns, 4);
        assert_eq!(s.totals.tokens.input, 40);
        assert_eq!(s.totals.tokens.cache_read, 400);
        let keys = |g: &[UsageGroup]| {
            g.iter()
                .map(|g| (g.label.clone(), g.totals.cost_usd))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            keys(&s.by_model),
            [
                ("claude-fable-5".into(), 3.0),
                ("claude-opus-5-5".into(), 3.0)
            ]
        );
        assert_eq!(
            keys(&s.by_operation),
            [
                ("Research".into(), 3.0),
                ("Dev".into(), 2.5),
                ("Ask Claude".into(), 0.5)
            ]
        );
        assert_eq!(
            keys(&s.by_row),
            [("row_b".into(), 3.0), ("row_a".into(), 2.5)]
        );
        assert_eq!(s.by_day.len(), 7);
        assert_eq!(
            s.by_day[0].day,
            NaiveDate::from_ymd_opt(2026, 12, 11).unwrap()
        );
        assert_eq!(s.by_day[4].totals.cost_usd, 4.0);
        assert_eq!(s.by_day[5].totals.turns, 0);
        assert_eq!(s.by_day[6].totals.cost_usd, 2.0);
    }

    #[test]
    fn all_time_days_start_at_the_first_turn() {
        let utc = FixedOffset::east_opt(0).unwrap();
        let s = summarize_usage(
            &[rec(at(14, 9), "fix_ci", "opus", None, 1.0)],
            UsageRange::All,
            at(17, 9),
            utc,
        );
        assert_eq!(s.by_day.len(), 4);
        assert_eq!(s.by_operation[0].label, "Fix CI");
        let empty = summarize_usage(&[], UsageRange::All, at(17, 9), utc);
        assert!(empty.by_day.is_empty());
        assert_eq!(empty.totals, UsageTotals::default());
    }

    #[test]
    fn operations_name_task_kinds_and_chat() {
        assert_eq!(operation_of(TaskKind::FixCi), "fix_ci");
        assert_eq!(operation_label("pr_summary"), "PR summary");
        assert_eq!(operation_label(CHAT_OPERATION), "Ask Claude");
        assert_eq!(operation_label("something_new"), "something_new");
    }

    #[test]
    fn ranges_use_short_wire_names() {
        assert_eq!(serde_json::to_value(UsageRange::Week).unwrap(), "7d");
        let r: UsageRange = serde_json::from_str("\"30d\"").unwrap();
        assert_eq!(r, UsageRange::Month);
    }
}
