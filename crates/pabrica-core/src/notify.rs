//! Notifications and the pure rule that decides where they show.

use std::collections::BTreeMap;

use chrono::{DateTime, Datelike, Days, FixedOffset, NaiveTime, TimeZone, Weekday};
use serde::{Deserialize, Serialize};

use crate::ids::*;
use crate::protocol::Command;
use crate::refs::EntityRef;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Notification {
    pub id: NotificationId,
    pub kind: NotificationKind,
    pub level: Level,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub target: Option<EntityRef>,
    #[serde(default)]
    pub actions: Vec<NotificationAction>,
    /// One cause, one notification, e.g. `merge-ready:github:github.com/o/r#482@<sha>`.
    pub dedupe_key: String,
    pub created_at: Timestamp,
    #[serde(default)]
    pub read_at: Option<Timestamp>,
    #[serde(default)]
    pub resolved_at: Option<Timestamp>,
}

impl Notification {
    /// Read or resolved before `cutoff`, so retention may drop it. Unread ones stay.
    pub fn expired(&self, cutoff: Timestamp) -> bool {
        self.created_at < cutoff && (self.read_at.is_some() || self.resolved_at.is_some())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationKind {
    MergeReady,
    AgentQuestion,
    AgentPermission,
    HumanReviewReady,
    Mention,
    Reminder,
    AgentFailed,
    IntegrationProblem,
    WorkItemChanged,
    RowClosed,
    /// Claude replied to an `@claude` comment on one of my rows.
    ClaudeAnswered,
    /// A new PagerDuty incident.
    Incident,
    /// One of my PagerDuty on-call shifts starts soon, or has started.
    OnCallShift,
    Custom,
}

impl NotificationKind {
    /// Every kind, in the order Settings lists them.
    pub const ALL: [NotificationKind; 14] = [
        NotificationKind::Incident,
        NotificationKind::OnCallShift,
        NotificationKind::Mention,
        NotificationKind::ClaudeAnswered,
        NotificationKind::AgentQuestion,
        NotificationKind::AgentPermission,
        NotificationKind::AgentFailed,
        NotificationKind::MergeReady,
        NotificationKind::HumanReviewReady,
        NotificationKind::RowClosed,
        NotificationKind::Reminder,
        NotificationKind::IntegrationProblem,
        NotificationKind::WorkItemChanged,
        NotificationKind::Custom,
    ];

    /// Which sidebar icon counts it.
    pub fn group(self) -> NotifyGroup {
        use NotificationKind::*;
        match self {
            Mention | ClaudeAnswered => NotifyGroup::Mentions,
            AgentQuestion | AgentPermission | AgentFailed | Incident => NotifyGroup::WaitingOnMe,
            MergeReady | HumanReviewReady | RowClosed => NotifyGroup::Prs,
            Reminder | OnCallShift | IntegrationProblem | WorkItemChanged | Custom => {
                NotifyGroup::Other
            }
        }
    }

    /// The event's name in Settings.
    pub fn label(self) -> &'static str {
        use NotificationKind::*;
        match self {
            Incident => "New PagerDuty incident",
            OnCallShift => "PagerDuty on-call shift starting",
            Mention => "@mention on GitHub, Azure DevOps or GitLab",
            ClaudeAnswered => "Claude answered an @claude comment",
            AgentQuestion => "An agent asks you a question",
            AgentPermission => "An agent needs permission",
            AgentFailed => "An agent failed and stopped",
            MergeReady => "PR approved, green and ready to merge",
            HumanReviewReady => "PR ready for you to review and mark ready",
            RowClosed => "PR merged and its row closed",
            Reminder => "Reminder for a todo or the timesheet",
            IntegrationProblem => "Sign-in failed or rate limited",
            WorkItemChanged => "Work item changed state",
            Custom => "Sent by a script or agent (pabrica api notify)",
        }
    }

    pub fn default_level(self) -> Level {
        match self {
            NotificationKind::AgentFailed | NotificationKind::IntegrationProblem => Level::Warning,
            NotificationKind::WorkItemChanged | NotificationKind::RowClosed => Level::Info,
            _ => Level::Action,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Action,
    Warning,
    Info,
}

/// A button on a toast. It runs the same command as the matching board action.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NotificationAction {
    pub label: String,
    pub command: Command,
}

/// The sidebar icons notifications are counted under (U24).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifyGroup {
    /// @mentions on GitHub, Azure DevOps and GitLab, and `@claude` answers.
    Mentions,
    /// A session blocked on me: a question, a permission, a failure.
    WaitingOnMe,
    /// Ready to merge, ready for review, merged.
    Prs,
    Other,
}

impl NotifyGroup {
    pub const ALL: [NotifyGroup; 4] = [
        NotifyGroup::Mentions,
        NotifyGroup::WaitingOnMe,
        NotifyGroup::Prs,
        NotifyGroup::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            NotifyGroup::Mentions => "Mentions",
            NotifyGroup::WaitingOnMe => "Waiting on you",
            NotifyGroup::Prs => "Pull requests",
            NotifyGroup::Other => "Other",
        }
    }
}

/// Per-kind delivery from Settings: in the app, as an OS toast, both or neither.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "ChannelRepr")]
pub struct Channel {
    pub in_app: bool,
    /// Only while the window is not focused.
    pub os: bool,
    /// Never raised: not in the feed, not counted, no toast. Wins over the rest.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    /// In the feed but already read: no toast, no unread count.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub silent: bool,
}

impl Channel {
    pub const OFF: Channel = Channel {
        in_app: false,
        os: false,
        off: false,
        silent: false,
    };
    pub const IN_APP: Channel = Channel {
        in_app: true,
        os: false,
        off: false,
        silent: false,
    };
    pub const BOTH: Channel = Channel {
        in_app: true,
        os: true,
        off: false,
        silent: false,
    };
}

/// Reads the two switches, or the older `in_app` / `os_toast` / `off` word.
#[derive(Deserialize)]
#[serde(untagged)]
enum ChannelRepr {
    Word(String),
    Switches {
        #[serde(default)]
        in_app: bool,
        #[serde(default)]
        os: bool,
        #[serde(default)]
        off: bool,
        #[serde(default)]
        silent: bool,
    },
}

impl From<ChannelRepr> for Channel {
    fn from(r: ChannelRepr) -> Self {
        match r {
            ChannelRepr::Switches {
                in_app,
                os,
                off,
                silent,
            } => Channel {
                in_app,
                os,
                off,
                silent,
            },
            ChannelRepr::Word(w) => match w.as_str() {
                "in_app" => Channel::IN_APP,
                "os_toast" => Channel::BOTH,
                _ => Channel::OFF,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuietHours {
    pub start: NaiveTime,
    pub end: NaiveTime,
}

impl QuietHours {
    /// Handles ranges that cross midnight, like 22:00 to 07:00.
    pub fn contains(&self, t: NaiveTime) -> bool {
        if self.start <= self.end {
            t >= self.start && t < self.end
        } else {
            t >= self.start || t < self.end
        }
    }
}

/// `timesheet` in config.yaml: the weekly reminder to fill in the timesheet, in local time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TimesheetReminder {
    pub remind: bool,
    /// `Mon` to `Sun`.
    pub remind_day: Weekday,
    #[serde(serialize_with = "hour_minute")]
    pub remind_at: NaiveTime,
}

impl Default for TimesheetReminder {
    fn default() -> Self {
        Self {
            remind: true,
            remind_day: Weekday::Fri,
            remind_at: NaiveTime::from_hms_opt(16, 0, 0).unwrap_or_default(),
        }
    }
}

/// "16:00", as Settings shows it.
fn hour_minute<S: serde::Serializer>(t: &NaiveTime, s: S) -> Result<S::Ok, S::Error> {
    s.collect_str(&t.format("%H:%M"))
}

impl TimesheetReminder {
    /// The latest time it was due, at or before `now`.
    pub fn last_due<Tz: TimeZone>(&self, now: DateTime<Tz>) -> Option<DateTime<Tz>> {
        let today = now.date_naive();
        let back = today.weekday().days_since(self.remind_day);
        [back, back + 7].into_iter().find_map(|days| {
            let at = today.checked_sub_days(Days::new(days.into()))?;
            let at = at.and_time(self.remind_at);
            // A time the clocks skip goes off an hour later.
            let due = now
                .timezone()
                .from_local_datetime(&at)
                .earliest()
                .or_else(|| {
                    let later = at + chrono::Duration::hours(1);
                    now.timezone().from_local_datetime(&later).earliest()
                })?;
            (due <= now).then_some(due)
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NotifyPrefs {
    /// Kinds not listed use [`default_channel`].
    #[serde(default)]
    pub per_kind: BTreeMap<NotificationKind, Channel>,
    #[serde(default)]
    pub quiet_hours: Option<QuietHours>,
}

impl NotifyPrefs {
    /// The saved choice for a kind, else its default.
    pub fn channel(&self, kind: NotificationKind) -> Channel {
        self.per_kind
            .get(&kind)
            .copied()
            .unwrap_or_else(|| default_channel(kind.default_level()))
    }
}

pub fn default_channel(level: Level) -> Channel {
    match level {
        Level::Action | Level::Warning => Channel::BOTH,
        Level::Info => Channel::IN_APP,
    }
}

/// Runtime state the router needs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NotifyState {
    #[serde(default)]
    pub dnd_until: Option<Timestamp>,
    pub window_focused: bool,
    /// Local offset, for quiet hours.
    pub tz_offset_secs: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub in_app: bool,
    pub os_toast: bool,
}

/// Decides whether to toast, and where. The feed always gets the notification.
pub fn route(
    n: &Notification,
    prefs: &NotifyPrefs,
    state: &NotifyState,
    now: Timestamp,
) -> Delivery {
    let channel = prefs
        .per_kind
        .get(&n.kind)
        .copied()
        .unwrap_or_else(|| default_channel(n.level));
    if channel.off
        || channel.silent
        || channel == Channel::OFF
        || state.dnd_until.is_some_and(|u| u > now)
    {
        return Delivery::default();
    }
    if let Some(q) = prefs.quiet_hours {
        let tz = FixedOffset::east_opt(state.tz_offset_secs)
            .unwrap_or_else(|| FixedOffset::east_opt(0).expect("zero offset is valid"));
        if q.contains(now.with_timezone(&tz).time()) {
            return Delivery::default();
        }
    }
    Delivery {
        in_app: channel.in_app,
        os_toast: channel.os && !state.window_focused,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn n(kind: NotificationKind) -> Notification {
        Notification {
            id: NotificationId::from("ntf_1"),
            kind,
            level: kind.default_level(),
            title: "t".into(),
            body: String::new(),
            target: None,
            actions: vec![],
            dedupe_key: "k".into(),
            created_at: now(),
            read_at: None,
            resolved_at: None,
        }
    }

    fn now() -> Timestamp {
        Utc.with_ymd_and_hms(2026, 12, 16, 23, 30, 0).unwrap()
    }

    fn state(focused: bool) -> NotifyState {
        NotifyState {
            dnd_until: None,
            window_focused: focused,
            tz_offset_secs: 0,
        }
    }

    #[test]
    fn action_toasts_the_os_only_when_unfocused() {
        let p = NotifyPrefs::default();
        let d = route(&n(NotificationKind::MergeReady), &p, &state(false), now());
        assert_eq!(
            d,
            Delivery {
                in_app: true,
                os_toast: true
            }
        );
        let d = route(&n(NotificationKind::MergeReady), &p, &state(true), now());
        assert_eq!(
            d,
            Delivery {
                in_app: true,
                os_toast: false
            }
        );
    }

    #[test]
    fn info_never_toasts_the_os() {
        let d = route(
            &n(NotificationKind::RowClosed),
            &NotifyPrefs::default(),
            &state(false),
            now(),
        );
        assert_eq!(
            d,
            Delivery {
                in_app: true,
                os_toast: false
            }
        );
    }

    #[test]
    fn per_kind_off() {
        let mut p = NotifyPrefs::default();
        p.per_kind.insert(NotificationKind::Mention, Channel::OFF);
        let d = route(&n(NotificationKind::Mention), &p, &state(false), now());
        assert_eq!(d, Delivery::default());
    }

    #[test]
    fn off_and_silent_never_toast_even_with_both_switches_on() {
        let mut p = NotifyPrefs::default();
        for flag in ["off", "silent"] {
            let ch: Channel = serde_json::from_value(
                serde_json::json!({ "in_app": true, "os": true, flag: true }),
            )
            .unwrap();
            p.per_kind.insert(NotificationKind::Mention, ch);
            let d = route(&n(NotificationKind::Mention), &p, &state(false), now());
            assert_eq!(d, Delivery::default(), "{flag}");
        }
    }

    #[test]
    fn os_only_and_info_to_the_os_when_asked() {
        let mut p = NotifyPrefs::default();
        let os_only = Channel {
            in_app: false,
            os: true,
            ..Channel::OFF
        };
        p.per_kind.insert(NotificationKind::Mention, os_only);
        p.per_kind
            .insert(NotificationKind::RowClosed, Channel::BOTH);
        let d = route(&n(NotificationKind::Mention), &p, &state(false), now());
        assert_eq!(
            d,
            Delivery {
                in_app: false,
                os_toast: true
            }
        );
        assert!(route(&n(NotificationKind::RowClosed), &p, &state(false), now()).os_toast);
    }

    #[test]
    fn channels_read_old_words_and_new_switches() {
        let read = |v: serde_json::Value| serde_json::from_value::<Channel>(v).unwrap();
        assert_eq!(read(serde_json::json!("os_toast")), Channel::BOTH);
        assert_eq!(read(serde_json::json!("in_app")), Channel::IN_APP);
        assert_eq!(read(serde_json::json!("off")), Channel::OFF);
        let both = serde_json::json!({ "in_app": true, "os": true });
        assert_eq!(read(both), Channel::BOTH);
        assert!(!read(serde_json::json!({ "os": true })).in_app);
    }

    #[test]
    fn every_kind_has_a_group_and_a_label() {
        for k in NotificationKind::ALL {
            assert!(!k.label().is_empty());
            assert!(NotifyGroup::ALL.contains(&k.group()));
        }
        assert_eq!(NotificationKind::Mention.group(), NotifyGroup::Mentions);
        assert_eq!(
            NotificationKind::AgentQuestion.group(),
            NotifyGroup::WaitingOnMe
        );
        assert_eq!(NotificationKind::MergeReady.group(), NotifyGroup::Prs);
    }

    #[test]
    fn do_not_disturb_until_a_time() {
        let mut s = state(false);
        s.dnd_until = Some(now() + chrono::Duration::hours(1));
        let p = NotifyPrefs::default();
        assert_eq!(
            route(&n(NotificationKind::Reminder), &p, &s, now()),
            Delivery::default()
        );
        s.dnd_until = Some(now() - chrono::Duration::hours(1));
        assert!(route(&n(NotificationKind::Reminder), &p, &s, now()).in_app);
    }

    #[test]
    fn the_timesheet_reminder_defaults_to_friday_at_four_and_finds_its_last_time() {
        let r: TimesheetReminder = serde_json::from_str("{}").unwrap();
        assert_eq!(
            serde_json::to_value(r).unwrap(),
            serde_json::json!({ "remind": true, "remind_day": "Fri", "remind_at": "16:00" })
        );
        let nz = FixedOffset::east_opt(13 * 3600).unwrap();
        let last = |d, h, m| {
            let now = nz.with_ymd_and_hms(2026, 12, d, h, m, 0).unwrap();
            r.last_due(now).unwrap().format("%d %H:%M").to_string()
        };
        // 18 and 25 December 2026 are Fridays.
        assert_eq!(last(25, 15, 59), "18 16:00");
        assert_eq!(last(25, 16, 0), "25 16:00");
        assert_eq!(last(28, 9, 0), "25 16:00");
    }

    #[test]
    fn quiet_hours_cross_midnight() {
        let p = NotifyPrefs {
            per_kind: BTreeMap::new(),
            quiet_hours: Some(QuietHours {
                start: NaiveTime::from_hms_opt(22, 0, 0).unwrap(),
                end: NaiveTime::from_hms_opt(7, 0, 0).unwrap(),
            }),
        };
        assert_eq!(
            route(&n(NotificationKind::Reminder), &p, &state(false), now()),
            Delivery::default()
        );
        let noon = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
        assert!(route(&n(NotificationKind::Reminder), &p, &state(false), noon).os_toast);
    }
}
