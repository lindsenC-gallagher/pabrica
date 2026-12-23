//! The robot's job list (gh-plus toolbar robot): what pabrica works on now, what waits on me,
//! and what finished lately.

use serde::{Deserialize, Serialize};

use crate::{Activity, RowId, RowView, TaskId, TaskStatus, TaskStatusChange, Timestamp};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub title: String,
    /// The row it belongs to, for people.
    #[serde(default)]
    pub row_title: String,
    #[serde(default)]
    pub row: Option<RowId>,
    #[serde(default)]
    pub task: Option<TaskId>,
    /// What it is doing now, or how it ended.
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub at: Option<Timestamp>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RobotJobs {
    pub running: Vec<Job>,
    pub waiting_on_me: Vec<Job>,
    pub done: Vec<Job>,
}

/// Running tasks and background work, blocked tasks, and the newest `keep` closed tasks. Pure.
pub fn jobs(
    rows: &[RowView],
    changes: &[TaskStatusChange],
    activities: &[Activity],
    keep: usize,
) -> RobotJobs {
    let job = |r: &RowView, t: &crate::TaskView, detail: String, at| Job {
        title: t.task.title.clone(),
        row_title: r.row.title.clone(),
        row: Some(r.row.id.clone()),
        task: Some(t.task.id.clone()),
        detail,
        at,
    };
    let mut out = RobotJobs::default();
    for r in rows {
        for t in &r.tasks {
            match t.task.status {
                TaskStatus::InProgress if t.session.is_some() => {
                    let doing = t.session.as_ref().and_then(|s| s.last_action.clone());
                    out.running.push(job(r, t, doing.unwrap_or_default(), None));
                }
                TaskStatus::Blocked => {
                    let why = t
                        .task
                        .block
                        .as_ref()
                        .map(|b| b.summary())
                        .unwrap_or_default();
                    out.waiting_on_me.push(job(r, t, why, None));
                }
                _ => {}
            }
        }
    }
    out.running.extend(activities.iter().map(|a| Job {
        title: a.label.clone(),
        row_title: String::new(),
        row: None,
        task: None,
        detail: String::new(),
        at: None,
    }));
    for c in changes.iter().rev().filter(|c| c.to == TaskStatus::Closed) {
        if out.done.len() >= keep {
            break;
        }
        if out.done.iter().any(|d| d.task.as_ref() == Some(&c.task_id)) {
            continue;
        }
        let found = rows
            .iter()
            .find_map(|r| Some((r, r.tasks.iter().find(|t| t.task.id == c.task_id)?)));
        if let Some((r, t)) = found {
            let how = t
                .task
                .resolution
                .map(|res| format!("{res:?}").to_lowercase())
                .unwrap_or_else(|| "closed".into());
            out.done.push(job(r, t, how, Some(c.at)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BoardFilter;
    use crate::fixtures::FakeState;

    #[test]
    fn jobs_list_running_blocked_and_the_newest_closed_once() {
        let s = FakeState::sample();
        let rows = s.board(&BoardFilter::default()).rows;
        let closed: Vec<(RowId, TaskId)> = rows
            .iter()
            .flat_map(|r| r.tasks.iter().map(move |t| (r, t)))
            .filter(|(_, t)| t.task.status == TaskStatus::Closed)
            .map(|(r, t)| (r.row.id.clone(), t.task.id.clone()))
            .collect();
        assert!(!closed.is_empty(), "the sample has a closed task");
        let change = |i: usize, at| TaskStatusChange {
            task_id: closed[i % closed.len()].1.clone(),
            row_id: closed[i % closed.len()].0.clone(),
            from: TaskStatus::InProgress,
            to: TaskStatus::Closed,
            at,
            by: "pabrica".into(),
            why: None,
        };
        let now = chrono::Utc::now();
        let changes = vec![change(0, now), change(0, now)];
        let act = [Activity {
            key: "poll".into(),
            label: "Syncing 3 PRs from GitHub".into(),
        }];
        let j = jobs(&rows, &changes, &act, 5);
        assert_eq!(j.done.len(), 1, "a task closed twice is listed once");
        assert!(j.running.iter().any(|r| r.title.starts_with("Syncing")));
        let blocked = rows
            .iter()
            .flat_map(|r| &r.tasks)
            .filter(|t| t.task.status == TaskStatus::Blocked)
            .count();
        assert_eq!(j.waiting_on_me.len(), blocked);
        assert!(jobs(&rows, &changes, &[], 0).done.is_empty());
    }
}
