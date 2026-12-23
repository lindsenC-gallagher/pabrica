//! Raising, routing and resolving notifications, and firing todo reminders.

use pabrica_core::*;

use crate::persist::Change;
use crate::state::{Effect, State, first_line, open_action};

/// Toasts for one row within this window collapse into the first one.
pub const GROUP_WINDOW_SECS: i64 = 30;

impl State {
    /// Raises a notification unless its cause already did. Returns its id when raised.
    #[allow(clippy::too_many_arguments)]
    pub fn notify(
        &mut self,
        kind: NotificationKind,
        title: String,
        body: String,
        target: Option<EntityRef>,
        actions: Vec<NotificationAction>,
        dedupe_key: String,
        now: Timestamp,
    ) -> Option<NotificationId> {
        // A running YOLO row only speaks up for a task that waits on me (U9).
        if self.yolo_quiet(kind, target.as_ref()) {
            return None;
        }
        let channel = self.prefs.channel(kind);
        if channel.off {
            return None;
        }
        let read_at = channel.silent.then_some(now);
        // A task that waits on me again (after a send-back rerun) shows its cleared notification again.
        let needs_me = matches!(
            kind,
            NotificationKind::HumanReviewReady
                | NotificationKind::MergeReady
                | NotificationKind::Mention
        );
        if needs_me
            && let Some(n) = self
                .notifications
                .iter_mut()
                .rev()
                .find(|n| n.dedupe_key == dedupe_key && n.resolved_at.is_some())
        {
            n.resolved_at = None;
            n.read_at = read_at;
            let n = n.clone();
            let id = n.id.clone();
            self.out.changes.push(Change::Notification(n.clone()));
            self.out.events.push(Event::Notified {
                notification: Box::new(n),
                delivery: Delivery {
                    in_app: read_at.is_none(),
                    os_toast: false,
                },
            });
            return Some(id);
        }
        let dup = self.notifications.iter().any(|n| {
            n.dedupe_key == dedupe_key
                // A cleared integration problem may come back.
                && !(kind == NotificationKind::IntegrationProblem && n.resolved_at.is_some())
        });
        if dup {
            return None;
        }
        // Name the task by its short ref, so I can tell Claude Code which one.
        let title = match &target {
            Some(EntityRef::Task(id)) => match self.task(id) {
                Ok(t) if t.seq > 0 => format!("{title} · {}", t.short_ref()),
                _ => title,
            },
            _ => title,
        };
        let n = Notification {
            id: NotificationId::new(),
            kind,
            level: kind.default_level(),
            title,
            body,
            target,
            actions,
            dedupe_key,
            created_at: now,
            read_at,
            resolved_at: None,
        };
        Some(self.raise(n, now))
    }

    fn raise(&mut self, n: Notification, now: Timestamp) -> NotificationId {
        let state = NotifyState {
            dnd_until: self.dnd_until,
            window_focused: false,
            tz_offset_secs: chrono::Local::now().offset().local_minus_utc(),
        };
        let mut delivery = route(&n, &self.prefs, &state, now);
        if delivery.os_toast
            && let Some(row) = n.target.as_ref().and_then(|t| self.row_of(t))
        {
            let recent = self
                .last_toast
                .get(&row)
                .is_some_and(|t| (now - *t).num_seconds() < GROUP_WINDOW_SECS);
            if recent {
                delivery.os_toast = false;
            } else {
                self.last_toast.insert(row, now);
            }
        }
        if delivery.os_toast {
            self.out.effects.push(Effect::Toast(n.clone()));
        }
        let id = n.id.clone();
        self.out.changes.push(Change::Notification(n.clone()));
        self.out.events.push(Event::Notified {
            notification: Box::new(n.clone()),
            delivery,
        });
        self.notifications.push(n);
        id
    }

    pub(crate) fn row_of(&self, target: &EntityRef) -> Option<RowId> {
        match target {
            EntityRef::Row(id) => Some(id.clone()),
            EntityRef::Task(id) => self.task(id).ok().map(|t| t.row_id.clone()),
            EntityRef::Pr(pr) => self
                .rows
                .iter()
                .find(|r| r.pr.as_ref() == Some(pr))
                .map(|r| r.id.clone()),
            _ => None,
        }
    }

    /// Marks open notifications about `target` resolved: their cause has gone.
    pub fn resolve_notifications(&mut self, target: &EntityRef, now: Timestamp) {
        let mut any = false;
        for n in self
            .notifications
            .iter_mut()
            .filter(|n| n.target.as_ref() == Some(target) && n.resolved_at.is_none())
        {
            n.resolved_at = Some(now);
            self.out.changes.push(Change::Notification(n.clone()));
            any = true;
        }
        if any {
            self.out.events.push(Event::NotificationsChanged);
        }
    }

    /// Claude answered one of my `@claude` comments: say so, with a link to the reply.
    pub(crate) fn notify_answered(&mut self, id: &TaskId, now: Timestamp) {
        let Ok(i) = self.task_index(id) else {
            return;
        };
        let t = self.tasks[i].clone();
        let Some(answer) = &t.answer else {
            return;
        };
        let title = self
            .row(&t.row_id)
            .map_or_else(|_| t.title.clone(), |r| r.title.clone());
        let target = EntityRef::Task(t.id.clone());
        let actions = vec![
            open_action(target.clone()),
            NotificationAction {
                label: "Open in browser".into(),
                command: Command::AppNavigate {
                    route: Route::Entity(EntityRef::Url(answer.url.clone())),
                },
            },
        ];
        self.notify(
            NotificationKind::ClaudeAnswered,
            format!("Claude answered: {title}"),
            answer.excerpt.clone(),
            Some(target),
            actions,
            format!("claude-answered:{}", t.id),
            now,
        );
    }

    /// A task just landed in Blocked on me: say so.
    pub(crate) fn notify_needs_me(&mut self, i: usize, now: Timestamp) {
        let t = self.tasks[i].clone();
        let Ok(row) = self.row(&t.row_id).cloned() else {
            return;
        };
        let target = EntityRef::Task(t.id.clone());
        let open = open_action(target.clone());
        match t.kind {
            TaskKind::Merge => {
                let label = row.pr.as_ref().map_or_else(
                    || row.title.clone(),
                    |p| format!("{} #{}", row.title, p.number),
                );
                let sha = row
                    .pr
                    .as_ref()
                    .and_then(|p| self.pr_snapshot(p))
                    .map(|s| s.head_sha.clone())
                    .unwrap_or_default();
                let key = match &row.pr {
                    Some(p) => format!("merge-ready:{p}@{sha}"),
                    None => format!("merge-ready:{}", t.id),
                };
                let mut actions = vec![open];
                if let Some(pr) = row.pr.clone() {
                    actions.push(NotificationAction {
                        label: "Merge".into(),
                        command: Command::PrMerge {
                            pr,
                            method: MergeMethod::Squash,
                        },
                    });
                }
                self.notify(
                    NotificationKind::MergeReady,
                    format!("Ready to merge: {label}"),
                    String::new(),
                    Some(target),
                    actions,
                    key,
                    now,
                );
            }
            TaskKind::Signoff => {
                let n = self
                    .signoff_decisions(&row.id)
                    .iter()
                    .filter(|d| d.awaits_signoff())
                    .count();
                self.notify(
                    NotificationKind::HumanReviewReady,
                    format!("Signoff ready: {} ({n} decisions to check)", row.title),
                    String::new(),
                    Some(target),
                    vec![open],
                    format!("signoff:{}", t.id),
                    now,
                );
            }
            TaskKind::HumanReview => {
                self.notify(
                    NotificationKind::HumanReviewReady,
                    format!("Ready for your review: {}", row.title),
                    String::new(),
                    Some(target),
                    vec![open],
                    format!("human-review:{}", t.id),
                    now,
                );
            }
            TaskKind::ReReview => {
                let label = row.pr.as_ref().map_or_else(
                    || row.title.clone(),
                    |p| format!("{} #{}", row.title, p.number),
                );
                self.notify(
                    NotificationKind::HumanReviewReady,
                    format!("Your approval was reset: {label}"),
                    t.body_md.clone(),
                    Some(target),
                    vec![open],
                    format!("re-review:{}", t.id),
                    now,
                );
            }
            TaskKind::Mention => {
                let url = t.url.clone().unwrap_or_default();
                let mut actions = vec![open];
                if !url.is_empty() {
                    actions.push(NotificationAction {
                        label: "Open in browser".into(),
                        command: Command::AppNavigate {
                            route: Route::Entity(EntityRef::Url(url.clone())),
                        },
                    });
                }
                self.notify(
                    NotificationKind::Mention,
                    t.title.clone(),
                    t.body_md.clone(),
                    Some(target),
                    actions,
                    format!("mention:{url}"),
                    now,
                );
            }
            _ => {}
        }
    }

    pub(crate) fn notify_permission(
        &mut self,
        task: &Task,
        session: &SessionId,
        request_id: &str,
        tool: &str,
        (detail, whole): (&str, bool),
        now: Timestamp,
    ) {
        let who = task
            .assignee
            .as_ref()
            .map_or_else(|| "An agent".into(), |a| self.agent_name(a));
        let answer = |label: &str, allow: bool| NotificationAction {
            label: label.into(),
            command: Command::SessionPermission {
                id: session.clone(),
                request_id: request_id.into(),
                allow,
                note: None,
            },
        };
        let (detail, tool) = (&*spell_hidden(detail), &*spell_hidden(tool));
        let more = detail.trim().lines().count().saturating_sub(1);
        let open = open_action(EntityRef::Task(task.id.clone()));
        // A one-click Allow is only safe when the whole command is in the title, uncut, and is
        // all of the request.
        let (title, actions) = if whole && more == 0 && detail.trim().chars().count() <= 80 {
            let title = format!("{who} wants to run {tool}: {}", first_line(detail));
            (
                title,
                vec![answer("Allow", true), answer("Deny", false), open],
            )
        } else {
            let cut = match more {
                0 if !whole => "and more".to_owned(),
                0 => "cut short".to_owned(),
                n => format!("+{n} more lines"),
            };
            let title = format!("{who} wants to run {tool}: {} ({cut})", first_line(detail));
            let review = NotificationAction {
                label: "Open to review".into(),
                ..open
            };
            (title, vec![review, answer("Deny", false)])
        };
        self.notify(
            NotificationKind::AgentPermission,
            title,
            detail.into(),
            Some(EntityRef::Task(task.id.clone())),
            actions,
            format!("permission:{session}:{request_id}"),
            now,
        );
    }

    /// Fires due reminders and lets snoozed notifications toast again.
    pub fn fire_reminders(&mut self, now: Timestamp) {
        for id in due_reminders(&self.todos, &self.reminders, now) {
            let Some(r) = self.reminders.iter_mut().find(|r| r.id == id) else {
                continue;
            };
            let Some(todo) = self.todos.iter().find(|t| t.id == r.todo_id).cloned() else {
                continue;
            };
            let due = reminder_due_at(&todo, r).unwrap_or(now);
            r.fired_at = Some(now);
            let r = r.clone();
            self.out.changes.push(Change::Reminder(r.clone()));
            let target = EntityRef::Todo(todo.id.clone());
            let title = match todo.due_at {
                Some(d) => format!(
                    "Reminder: {} (due {})",
                    todo.title,
                    d.with_timezone(&chrono::Local).format("%H:%M")
                ),
                None => format!("Reminder: {}", todo.title),
            };
            self.notify(
                NotificationKind::Reminder,
                title,
                String::new(),
                Some(target.clone()),
                vec![
                    open_action(target),
                    NotificationAction {
                        label: "Done".into(),
                        command: Command::TodoDone {
                            id: todo.id.clone(),
                            done: true,
                        },
                    },
                    NotificationAction {
                        label: "Remind in 1 h".into(),
                        command: Command::ReminderSnooze {
                            id: r.id.clone(),
                            until: now + chrono::Duration::hours(1),
                        },
                    },
                ],
                format!("reminder:{}@{}", r.id, due.timestamp()),
                now,
            );
        }
        let woke: Vec<NotificationId> = self
            .snoozed
            .iter()
            .filter(|(_, until)| **until <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in woke {
            self.snoozed.remove(&id);
            if let Some(n) = self
                .notifications
                .iter_mut()
                .find(|n| n.id == id && n.resolved_at.is_none())
            {
                n.read_at = None;
                self.out.changes.push(Change::Notification(n.clone()));
                self.out.events.push(Event::Notified {
                    notification: Box::new(n.clone()),
                    delivery: Delivery {
                        in_app: true,
                        os_toast: false,
                    },
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};
    use pabrica_config::Config;

    use super::*;

    fn raise(s: &mut State, kind: NotificationKind, key: &str) -> Option<NotificationId> {
        let now = Utc.with_ymd_and_hms(2026, 12, 18, 9, 0, 0).unwrap();
        s.notify(
            kind,
            "t".into(),
            String::new(),
            None,
            vec![],
            key.into(),
            now,
        )
    }

    fn list(s: &mut State, unread_only: bool) -> Vec<Notification> {
        let now = Utc.with_ymd_and_hms(2026, 12, 18, 9, 1, 0).unwrap();
        match s.handle(
            Command::NotificationList {
                unread_only,
                limit: 50,
            },
            now,
        ) {
            Ok(Reply::Notifications(l)) => l,
            r => panic!("{r:?}"),
        }
    }

    #[test]
    fn an_off_kind_is_never_kept_and_a_silent_one_arrives_read() {
        let now = Utc.with_ymd_and_hms(2026, 12, 18, 8, 0, 0).unwrap();
        let mut s = State::new(Default::default(), &Config::default(), now);
        let wi = NotificationKind::WorkItemChanged;
        // Raised before it was turned off: hidden from then on too.
        raise(&mut s, wi, "old");
        s.prefs.per_kind.insert(
            wi,
            Channel {
                off: true,
                ..Channel::BOTH
            },
        );
        assert_eq!(raise(&mut s, wi, "new"), None);
        assert!(list(&mut s, false).is_empty());

        let m = NotificationKind::Mention;
        s.prefs.per_kind.insert(
            m,
            Channel {
                silent: true,
                ..Channel::BOTH
            },
        );
        assert!(raise(&mut s, m, "m").is_some());
        let all = list(&mut s, false);
        assert_eq!(all.len(), 1);
        assert!(all[0].read_at.is_some(), "silent arrives read");
        assert!(list(&mut s, true).is_empty(), "and never counts as unread");
    }
}

#[cfg(test)]
mod pr_summary_tests {
    use chrono::{TimeZone, Utc};
    use pabrica_config::Config;

    use super::*;

    #[test]
    fn a_finished_pr_summary_fills_the_code_review_task() {
        let now = Utc.with_ymd_and_hms(2026, 12, 18, 8, 0, 0).unwrap();
        let mut s = State::new(Default::default(), &Config::default(), now);
        let row = s.create_row(NewRow::new(RowKind::PrReview, "Review: x"), now);
        let task = |s: &State, k: TaskKind| {
            s.tasks
                .iter()
                .find(|t| t.row_id == row && t.kind == k)
                .cloned()
                .unwrap()
        };
        let summary = task(&s, TaskKind::PrSummary);
        s.handle(
            Command::TaskComplete {
                id: summary.id,
                summary: "## What it does\nAdds X.".into(),
                artifacts: vec![],
                verdict: None,
            },
            now,
        )
        .unwrap();
        assert_eq!(
            task(&s, TaskKind::CodeReview).body_md,
            "## What it does\nAdds X."
        );
    }
}
