//! Rule D: a call from outside with no session token waits for my OK, unless it is harmless.

use pabrica_core::*;

use crate::state::State;

/// Reads, navigation, todos, reminders, titles, notifications and a refresh. A method that is not
/// here asks, so a new one does too.
pub(crate) fn harmless(command: &Command) -> bool {
    use Command::*;
    match command {
        c if !c.writes() => true,
        RowUpdate { patch, .. } => {
            *patch
                == RowPatch {
                    title: patch.title.clone(),
                    ..Default::default()
                }
        }
        TaskUpdate { patch, .. } => {
            *patch
                == TaskPatch {
                    title: patch.title.clone(),
                    ..Default::default()
                }
        }
        // Makes a row, which agents then start on.
        AppAction { name } => name != "todo::Promote",
        AppFocus | AppNavigate { .. } | AppBoardFilterSet { .. } => true,
        TodoCreate(_) | TodoUpdate { .. } | TodoDone { .. } | TodoDelete { .. } => true,
        ReminderSet { .. } | ReminderSnooze { .. } | ReminderDelete { .. } => true,
        Notify { .. }
        | NotificationRead { .. }
        | NotificationDismiss { .. }
        | NotificationSnooze { .. } => true,
        PrRefresh { .. } | PrRefreshAll => true,
        // Pages the window shows, and its own logs.
        LogsSetView { .. } | DevopsShowPod { .. } => true,
        HistoryRecord { .. } | ActionsRecord { .. } | ActionsRecordMany { .. } => true,
        _ => false,
    }
}

const AGENTS_START: &str =
    "Agents can then start on it, push its branch and raise a draft PR, when the queue runs.";
const NEXT_STEPS: &str = "It counts as done, and the steps that wait for it start.";

impl State {
    /// What `command` does and what follows from it, for the card.
    pub(crate) fn outcome(&self, command: &Command) -> String {
        use Command::*;
        let row = |id: &RowId| {
            let title = self.row(id).map_or(id.0.clone(), |r| r.title.clone());
            format!("the row \"{title}\"")
        };
        let task = |id: &TaskId| match self.task(id) {
            Ok(t) => {
                let of = self
                    .row(&t.row_id)
                    .map_or(String::new(), |r| r.title.clone());
                format!("\"{}\" of the row \"{of}\"", t.title)
            }
            Err(_) => format!("\"{}\"", id.0),
        };
        let plan = |id: &TaskId| self.task(id).is_ok_and(|t| t.kind == TaskKind::Plan);
        let params = serde_json::to_value(command)
            .ok()
            .and_then(|v| v.get("params").cloned())
            .unwrap_or_default();
        let patch = || {
            let p = params.get("patch").cloned().unwrap_or_default();
            pabrica_core::actions::shown_params(&p)
        };
        match command {
            RowCreate(n) => {
                let mut s = format!("create the row \"{}\"", n.title);
                if let StartAt::Step(k) = n.start {
                    let step = k.label();
                    s += &format!("\nIt starts at \"{step}\". The steps before it count as done.");
                }
                if n.yolo {
                    s += "\nYOLO is on: its agents decide without you.";
                }
                s += "\n";
                s += match n.hold {
                    true => "It is on hold, so no agent starts yet.",
                    false => AGENTS_START,
                };
                s
            }
            RowUpdate { id, patch: p } => {
                let mut s = format!("change {}\n{}", row(id), patch());
                if p.yolo == Some(true) {
                    s += "\nYOLO goes on: its agents decide without you, push and raise a draft PR.";
                }
                if p.hold == Some(false) {
                    s += &format!("\nIt comes off hold. {AGENTS_START}");
                }
                s
            }
            RowMove { id, .. } => format!(
                "move {}\nThe order says which row agents start on first.",
                row(id)
            ),
            RowClose { id } => format!(
                "close {}\nIts open tasks are cancelled, and its agents stop.",
                row(id)
            ),
            RowReopen { id } => format!("reopen {}\n{AGENTS_START}", row(id)),
            RowSplit { id } => format!(
                "split {}\nAn agent makes smaller rows from it, and agents can start on those.",
                row(id)
            ),
            TodoPromote { .. } => {
                "make a row from a todo\nIt goes on the board, where work on it can start.".into()
            }
            TaskCreate(n) => format!(
                "add the task \"{}\" ({}) to {}\n{AGENTS_START}",
                n.title,
                n.kind.label(),
                row(&n.row_id)
            ),
            TaskUpdate { id, .. } => format!("change {}\n{}", task(id), patch()),
            PlanApprove { id, .. } => approves(&task(id)),
            TaskTriage { id, fix: true, .. } if plan(id) => approves(&task(id)),
            TaskTriage { id, fix: true, .. } => format!(
                "approve {}\nAn agent can then do it, and push when it is done.",
                task(id)
            ),
            TaskTriage { id, note, .. } => match note {
                Some(n) => format!("send back {}\nAn agent works on it again: {n}", task(id)),
                None => format!("turn down {}\nThe draft is not used.", task(id)),
            },
            TaskComplete { id, .. } => format!("report {} as done\n{NEXT_STEPS}", task(id)),
            TaskClose { id, .. }
            | TaskMove {
                id,
                to: TaskStatus::Closed,
            } => format!("close {}\n{NEXT_STEPS}", task(id)),
            TaskMove { id, to } => format!(
                "move {} to {}\nAn agent that works on it stops, or another can start.",
                task(id),
                to.label()
            ),
            TaskReopen { id, .. } => format!("reopen {}\n{AGENTS_START}", task(id)),
            TaskRetry { id, .. } => format!("try {} again\nIt starts again now.", task(id)),
            TaskStart { id } => format!("start {}\nIt counts as in progress.", task(id)),
            TaskReply { id, text } => format!(
                "answer {} for you\n{text}\nIts agent goes on with this answer.",
                task(id)
            ),
            TaskFail { id, .. } => format!(
                "report that {} found the bug again\nAn agent fixes it again, and pushes when it is done.",
                task(id)
            ),
            TaskBlock { id, .. } => format!("block {}\nIt waits for you.", task(id)),
            TaskSnooze { id, .. } => format!("snooze {}\nIt is hidden until then.", task(id)),
            TaskAssign { id, agent } => match agent {
                Some(a) => format!("give {} to {}", task(id), a.0),
                None => format!("give {} to any agent\nOne can start on it.", task(id)),
            },
            OrchestratorResume => {
                "let the agents run again\nThey start on every row that is ready, push, and raise draft PRs.".into()
            }
            OrchestratorPause => "pause the queue\nNo agent starts until you resume it.".into(),
            _ => format!(
                "run {}\n{}",
                command.method(),
                pabrica_core::actions::shown_params(&params)
            ),
        }
    }
}

fn approves(task: &str) -> String {
    format!("approve the plan {task}\nAn agent then builds, pushes and raises a draft PR.")
}
