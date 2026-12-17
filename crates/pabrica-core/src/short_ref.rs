//! Short refs: `R7` for a row, `T42` for a task. Handles I can type in chat and to the API.

use std::fmt;

use crate::ids::{RowId, TaskId};
use crate::model::{Row, Task};
use crate::protocol::{Command, EngineError};
use crate::refs::EntityRef;
use crate::search::{SearchHit, SearchKind, SearchQuery};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShortRef {
    Row(u64),
    Task(u64),
}

impl ShortRef {
    /// `R7`, `t42`, ` T42 `; anything else is `None`.
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        let (kind, digits) = s.split_at_checked(1)?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let n: u64 = digits.parse().ok().filter(|n| *n > 0)?;
        match kind {
            "R" | "r" => Some(Self::Row(n)),
            "T" | "t" => Some(Self::Task(n)),
            _ => None,
        }
    }

    pub fn find_row(n: u64, rows: &[Row]) -> Option<&Row> {
        rows.iter().find(|r| r.seq == n)
    }

    pub fn find_task(n: u64, tasks: &[Task]) -> Option<&Task> {
        tasks.iter().find(|t| t.seq == n)
    }

    /// The full id this ref names, as a string.
    fn resolve(self, rows: &[Row], tasks: &[Task]) -> Result<String, EngineError> {
        match self {
            Self::Row(n) => Self::find_row(n, rows).map(|r| r.id.0.clone()),
            Self::Task(n) => Self::find_task(n, tasks).map(|t| t.id.0.clone()),
        }
        .ok_or_else(|| EngineError::not_found(self))
    }
}

impl fmt::Display for ShortRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Row(n) => write!(f, "R{n}"),
            Self::Task(n) => write!(f, "T{n}"),
        }
    }
}

/// Params that hold a row or task id. Only these are rewritten, so a title like "T1" is safe.
const ID_KEYS: &[&str] = &[
    "id",
    "row_id",
    "task_id",
    "row",
    "task",
    "parent",
    "before",
    "depends_on",
    "ref",
];

/// Swaps every `R<n>`/`T<n>` in the command's id params for the full id. Unknown refs are
/// `not_found`. A command with no short ref comes back untouched.
pub fn resolve_short_refs(
    cmd: Command,
    rows: &[Row],
    tasks: &[Task],
) -> Result<Command, EngineError> {
    let Ok(mut v) = serde_json::to_value(&cmd) else {
        return Ok(cmd);
    };
    let Some(params) = v.get_mut("params") else {
        return Ok(cmd);
    };
    if !rewrite(params, false, rows, tasks)? {
        return Ok(cmd);
    }
    serde_json::from_value(v)
        .map_err(|e| EngineError::new(crate::ErrorCode::InvalidParams, e.to_string()))
}

/// Returns whether anything changed.
fn rewrite(
    v: &mut serde_json::Value,
    id_slot: bool,
    rows: &[Row],
    tasks: &[Task],
) -> Result<bool, EngineError> {
    use serde_json::Value;
    Ok(match v {
        Value::String(s) if id_slot => match ShortRef::parse(s) {
            Some(r) => {
                *s = r.resolve(rows, tasks)?;
                true
            }
            None => false,
        },
        Value::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= rewrite(item, id_slot, rows, tasks)?;
            }
            changed
        }
        Value::Object(map) => {
            let mut changed = false;
            for (k, item) in map.iter_mut() {
                changed |= rewrite(item, ID_KEYS.contains(&k.as_str()), rows, tasks)?;
            }
            changed
        }
        _ => false,
    })
}

/// The palette's hit for a query that is a short ref, e.g. `T42`.
pub fn short_ref_hit(q: &SearchQuery, rows: &[Row], tasks: &[Task]) -> Option<SearchHit> {
    let wants = |k: SearchKind| q.kinds.is_empty() || q.kinds.contains(&k);
    let hit = |target, kind, title: String| SearchHit {
        target,
        kind,
        title,
        snippet: String::new(),
        score: 1000.0,
    };
    match ShortRef::parse(&q.text)? {
        ShortRef::Row(n) if wants(SearchKind::Row) => ShortRef::find_row(n, rows).map(|r| {
            hit(
                EntityRef::Row(r.id.clone()),
                SearchKind::Row,
                format!("{} {}", r.short_ref(), r.title),
            )
        }),
        ShortRef::Task(n) if wants(SearchKind::Task) => ShortRef::find_task(n, tasks).map(|t| {
            hit(
                EntityRef::Task(t.id.clone()),
                SearchKind::Task,
                format!("{} {}", t.short_ref(), t.title),
            )
        }),
        _ => None,
    }
}

/// The next free numbers, given what is already numbered.
pub fn next_seqs(rows: &[Row], tasks: &[Task]) -> (u64, u64) {
    (
        rows.iter().map(|r| r.seq).max().unwrap_or(0) + 1,
        tasks.iter().map(|t| t.seq).max().unwrap_or(0) + 1,
    )
}

/// Numbers every unnumbered row and task in creation order, after `last` (rows, tasks).
/// Returns the new last numbers and the ids it numbered.
pub fn backfill_seqs(
    rows: &mut [Row],
    tasks: &mut [Task],
    last: (u64, u64),
) -> ((u64, u64), Vec<RowId>, Vec<TaskId>) {
    let (mut r, mut t) = next_seqs(rows, tasks);
    r = r.max(last.0 + 1);
    t = t.max(last.1 + 1);
    let mut row_order: Vec<usize> = (0..rows.len()).filter(|i| rows[*i].seq == 0).collect();
    row_order.sort_by(|a, b| {
        (rows[*a].created_at, &rows[*a].id).cmp(&(rows[*b].created_at, &rows[*b].id))
    });
    let mut task_order: Vec<usize> = (0..tasks.len()).filter(|i| tasks[*i].seq == 0).collect();
    task_order.sort_by(|a, b| {
        (tasks[*a].created_at, tasks[*a].order, &tasks[*a].id).cmp(&(
            tasks[*b].created_at,
            tasks[*b].order,
            &tasks[*b].id,
        ))
    });
    let mut row_ids = Vec::new();
    for i in row_order {
        rows[i].seq = r;
        r += 1;
        row_ids.push(rows[i].id.clone());
    }
    let mut task_ids = Vec::new();
    for i in task_order {
        tasks[i].seq = t;
        t += 1;
        task_ids.push(tasks[i].id.clone());
    }
    ((r - 1, t - 1), row_ids, task_ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_prints() {
        assert_eq!(ShortRef::parse("R7"), Some(ShortRef::Row(7)));
        assert_eq!(ShortRef::parse(" t42 "), Some(ShortRef::Task(42)));
        for bad in ["", "R", "T0", "X3", "R7a", "row_1", "T-1", "TT1"] {
            assert_eq!(ShortRef::parse(bad), None, "{bad}");
        }
        assert_eq!(ShortRef::Task(42).to_string(), "T42");
    }

    #[test]
    fn untouched_without_refs_and_titles_are_never_rewritten() {
        let cmd = Command::TaskCreate(crate::NewTask::manual(RowId::from("row_x"), "T1"));
        assert_eq!(resolve_short_refs(cmd.clone(), &[], &[]).unwrap(), cmd);
    }
}
