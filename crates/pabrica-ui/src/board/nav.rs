//! Pure board logic: selection, keyboard movement, reordering, filter chips, quick-add parsing.

use std::collections::{HashMap, HashSet};

use pabrica_core::{
    Activity, Agent, AgentId, BoardCounts, BoardFilter, BoardSnapshot, RepoId, RowId, RowKind,
    RowView, SessionState, TaskId, TaskPatch, TaskStatus, TaskView,
};

/// What the keyboard cursor is on: a row header or a card.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Sel {
    Row(RowId),
    Task(TaskId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pos {
    Header(usize),
    Card { row: usize, col: usize, idx: usize },
}

struct Lane {
    id: RowId,
    cols: [Vec<TaskId>; 4],
}

/// The visible cards in board order. Closed cards count only for expanded rows.
pub struct Grid {
    lanes: Vec<Lane>,
    /// Every task on the board, visible or not, to its lane index.
    task_row: HashMap<TaskId, usize>,
}

/// A board column. Blocked and Answered tasks have none of their own: they sit in In progress,
/// in red and in green. Waiting and Available split the Waiting status by `TaskView::available`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Waiting,
    Available,
    InProgress,
    Closed,
}

impl Column {
    pub const ALL: [Column; 4] = [
        Column::Waiting,
        Column::Available,
        Column::InProgress,
        Column::Closed,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Column::Waiting => "Waiting",
            Column::Available => "Available",
            Column::InProgress => "In progress",
            Column::Closed => "Closed",
        }
    }

    pub fn of(t: &TaskView) -> Self {
        match t.task.status {
            TaskStatus::Waiting if t.available => Column::Available,
            TaskStatus::Waiting => Column::Waiting,
            TaskStatus::InProgress | TaskStatus::Blocked | TaskStatus::Answered => {
                Column::InProgress
            }
            TaskStatus::Closed => Column::Closed,
        }
    }

    /// The status `task.move` gives a card dropped here. Waiting and Available both mean "back
    /// to the queue"; which of the two it shows in follows from its dependencies.
    pub fn drop_status(self) -> TaskStatus {
        match self {
            Column::Waiting | Column::Available => TaskStatus::Waiting,
            Column::InProgress => TaskStatus::InProgress,
            Column::Closed => TaskStatus::Closed,
        }
    }

    /// Position left to right.
    pub fn index(self) -> usize {
        self as usize
    }

    /// The row's cards in this column in board order: blocked first, then answered, then by
    /// task order.
    pub fn tasks(self, row: &RowView) -> Vec<&TaskView> {
        let mut out: Vec<&TaskView> = row.tasks.iter().filter(|t| Column::of(t) == self).collect();
        out.sort_by_key(|t| match t.task.status {
            TaskStatus::Blocked => 0,
            TaskStatus::Answered => 1,
            _ => 2,
        });
        out
    }
}

/// Grid columns: Work, then one per status column.
pub const COLS: usize = Column::ALL.len() + 1;
/// Flex weight of the Work column, then of each status column.
pub const COL_WEIGHTS: [f32; COLS] = [1.2, 1.0, 1.0, 1.0, 1.0];
/// Narrowest each column gets; below their sum the board scrolls sideways.
pub const COL_MINS: [f32; COLS] = [180.0, 110.0, 110.0, 110.0, 110.0];

/// Each column's width in a board `avail` wide, as flex lays them out: shared by weight, never
/// below its minimum.
pub fn column_widths(avail: f32) -> [f32; COLS] {
    let mut out = [0.0; COLS];
    let mut frozen = [false; COLS];
    loop {
        let used: f32 = (0..COLS).filter(|&i| frozen[i]).map(|i| out[i]).sum();
        let weight: f32 = (0..COLS)
            .filter(|&i| !frozen[i])
            .map(|i| COL_WEIGHTS[i])
            .sum();
        let free = (avail - used).max(0.0);
        let mut changed = false;
        let open: Vec<usize> = (0..COLS).filter(|&i| !frozen[i]).collect();
        for i in open {
            out[i] = free * COL_WEIGHTS[i] / weight;
            if out[i] < COL_MINS[i] {
                out[i] = COL_MINS[i];
                frozen[i] = true;
                changed = true;
            }
        }
        if !changed || frozen.iter().all(|f| *f) {
            return out;
        }
    }
}

/// The sideways scroll offset (gpui's: zero or negative) that shows the span `start..end` in a
/// viewport `view_w` wide, moving as little as possible.
pub fn scroll_to_show(offset: f32, view_w: f32, start: f32, end: f32) -> f32 {
    if start < -offset {
        -start
    } else if end > view_w - offset {
        -(end - view_w).min(start)
    } else {
        offset
    }
}

impl Grid {
    /// The grid column `sel` sits in: 0 for a row header, then one per status column.
    pub fn column(&self, sel: &Sel) -> Option<usize> {
        match self.locate(sel)? {
            Pos::Header(_) => Some(0),
            Pos::Card { col, .. } => Some(col + 1),
        }
    }

    pub fn build(snap: &BoardSnapshot, expanded: &HashSet<RowId>) -> Self {
        let mut task_row = HashMap::new();
        let lanes = snap
            .rows
            .iter()
            .enumerate()
            .map(|(i, rv)| {
                let mut cols: [Vec<TaskId>; 4] = Default::default();
                for t in &rv.tasks {
                    task_row.insert(t.task.id.clone(), i);
                }
                for col in Column::ALL {
                    if col == Column::Closed && !expanded.contains(&rv.row.id) {
                        continue;
                    }
                    cols[col.index()] = col.tasks(rv).iter().map(|t| t.task.id.clone()).collect();
                }
                Lane {
                    id: rv.row.id.clone(),
                    cols,
                }
            })
            .collect();
        Self { lanes, task_row }
    }

    /// The lane index of `sel` and how many cards sit above it in its column (0 for a header).
    pub fn place(&self, sel: &Sel) -> Option<(usize, usize)> {
        match self.locate(sel)? {
            Pos::Header(r) => Some((r, 0)),
            Pos::Card { row, idx, .. } => Some((row, idx)),
        }
    }

    fn locate(&self, sel: &Sel) -> Option<Pos> {
        match sel {
            Sel::Row(id) => self.lanes.iter().position(|l| &l.id == id).map(Pos::Header),
            Sel::Task(id) => {
                let row = *self.task_row.get(id)?;
                let lane = &self.lanes[row];
                lane.cols
                    .iter()
                    .enumerate()
                    .find_map(|(col, ids)| {
                        ids.iter()
                            .position(|t| t == id)
                            .map(|idx| Pos::Card { row, col, idx })
                    })
                    // A card that is now hidden (e.g. closed and collapsed) falls back to its row.
                    .or(Some(Pos::Header(row)))
            }
        }
    }

    fn sel_at(&self, pos: Pos) -> Sel {
        match pos {
            Pos::Header(r) => Sel::Row(self.lanes[r].id.clone()),
            Pos::Card { row, col, idx } => Sel::Task(self.lanes[row].cols[col][idx].clone()),
        }
    }

    /// The selection still valid after a refetch: same thing, its row, or the first row.
    pub fn normalize(&self, sel: Option<&Sel>) -> Option<Sel> {
        if self.lanes.is_empty() {
            return None;
        }
        let pos = sel.and_then(|s| self.locate(s)).unwrap_or(Pos::Header(0));
        Some(self.sel_at(pos))
    }

    /// Lands in `row`, preferring column `col`, then the nearest non-empty one, else the header.
    fn land(&self, row: usize, col: usize, from_above: bool) -> Pos {
        let cols = &self.lanes[row].cols;
        let mut order: Vec<usize> = (0..cols.len()).collect();
        order.sort_by_key(|c| (c.abs_diff(col), *c > col));
        for c in order {
            if !cols[c].is_empty() {
                let idx = if from_above { 0 } else { cols[c].len() - 1 };
                return Pos::Card { row, col: c, idx };
            }
        }
        Pos::Header(row)
    }

    pub fn rows(&self) -> usize {
        self.lanes.len()
    }

    /// Which row `sel` is in.
    pub fn row_ix(&self, sel: &Sel) -> Option<usize> {
        match self.locate(sel)? {
            Pos::Header(r) | Pos::Card { row: r, .. } => Some(r),
        }
    }

    /// The `i`th row, or the last when there are fewer.
    pub fn row_at(&self, i: usize) -> Option<Sel> {
        let l = self.lanes.get(i).or(self.lanes.last());
        l.map(|l| Sel::Row(l.id.clone()))
    }

    pub fn step(&self, sel: Option<&Sel>, dir: Dir) -> Option<Sel> {
        if self.lanes.is_empty() {
            return None;
        }
        let Some(pos) = sel.and_then(|s| self.locate(s)) else {
            return Some(self.sel_at(Pos::Header(0)));
        };
        let last = self.lanes.len() - 1;
        let next = match (pos, dir) {
            (Pos::Header(r), Dir::Up) => Pos::Header(r.saturating_sub(1)),
            (Pos::Header(r), Dir::Down) => Pos::Header((r + 1).min(last)),
            (Pos::Header(_), Dir::Left) => pos,
            (Pos::Header(r), Dir::Right) => match self.land(r, 0, true) {
                Pos::Header(_) => pos,
                p => p,
            },
            (Pos::Card { row, col, idx }, Dir::Up) => {
                if idx > 0 {
                    Pos::Card {
                        row,
                        col,
                        idx: idx - 1,
                    }
                } else if row > 0 {
                    self.land(row - 1, col, false)
                } else {
                    pos
                }
            }
            (Pos::Card { row, col, idx }, Dir::Down) => {
                if idx + 1 < self.lanes[row].cols[col].len() {
                    Pos::Card {
                        row,
                        col,
                        idx: idx + 1,
                    }
                } else if row < last {
                    self.land(row + 1, col, true)
                } else {
                    pos
                }
            }
            (Pos::Card { row, col, idx }, Dir::Left) => {
                let cols = &self.lanes[row].cols;
                (0..col)
                    .rev()
                    .find(|c| !cols[*c].is_empty())
                    .map_or(Pos::Header(row), |c| Pos::Card {
                        row,
                        col: c,
                        idx: idx.min(cols[c].len() - 1),
                    })
            }
            (Pos::Card { row, col, idx }, Dir::Right) => {
                let cols = &self.lanes[row].cols;
                (col + 1..cols.len())
                    .find(|c| !cols[*c].is_empty())
                    .map_or(pos, |c| Pos::Card {
                        row,
                        col: c,
                        idx: idx.min(cols[c].len() - 1),
                    })
            }
        };
        Some(self.sel_at(next))
    }

    pub fn row_of(&self, sel: &Sel) -> Option<RowId> {
        match self.locate(sel)? {
            Pos::Header(r) | Pos::Card { row: r, .. } => Some(self.lanes[r].id.clone()),
        }
    }
}

/// The `before` argument of `row.move` that shifts `id` one place up or down among `rows`.
/// `None` means no move; `Some(None)` means the bottom of the board.
pub fn row_move_target(rows: &[RowId], id: &RowId, up: bool) -> Option<Option<RowId>> {
    let i = rows.iter().position(|r| r == id)?;
    if up {
        (i > 0).then(|| Some(rows[i - 1].clone()))
    } else if i + 1 >= rows.len() {
        None
    } else {
        Some(rows.get(i + 2).cloned())
    }
}

/// The `before` argument of `row.move` for row `id` dropped on row `onto`: it takes that place, so
/// it goes after `onto` when moving down. `None` means no move.
pub fn row_drop_target(rows: &[RowId], id: &RowId, onto: &RowId) -> Option<Option<RowId>> {
    let at = |r: &RowId| rows.iter().position(|x| x == r);
    let (from, to) = (at(id)?, at(onto)?);
    match from.cmp(&to) {
        std::cmp::Ordering::Equal => None,
        std::cmp::Ordering::Less => Some(rows.get(to + 1).cloned()),
        std::cmp::Ordering::Greater => Some(Some(onto.clone())),
    }
}

/// The column each task on the board sits in.
pub fn task_columns(snap: &BoardSnapshot) -> HashMap<TaskId, Column> {
    snap.rows
        .iter()
        .flat_map(|r| &r.tasks)
        .map(|t| (t.task.id.clone(), Column::of(t)))
        .collect()
}

/// Tasks that changed column between two refreshes, as `(task, from, to)`. New tasks are not moves.
pub fn column_moves(
    old: &HashMap<TaskId, Column>,
    new: &HashMap<TaskId, Column>,
) -> Vec<(TaskId, Column, Column)> {
    new.iter()
        .filter_map(|(id, &to)| {
            let from = *old.get(id)?;
            (from != to).then(|| (id.clone(), from, to))
        })
        .collect()
}

/// My open feature or bug row whose PR can merge now, so its lane turns green.
/// With no PR snapshot yet, an open Merge task says so.
pub fn ready_to_merge(v: &RowView) -> bool {
    use pabrica_core::TaskKind;
    if !v.row.is_open() || !matches!(v.row.kind, RowKind::Feature | RowKind::Bug) {
        return false;
    }
    match &v.pr {
        Some(p) => pabrica_core::is_merge_ready(p),
        None => {
            v.row.pr.is_some()
                && v.tasks
                    .iter()
                    .any(|t| t.task.kind == TaskKind::Merge && t.task.is_open())
        }
    }
}

/// Moves closed rows (the graveyard) below the open ones, each group keeping its rank order.
/// Returns the index of the first graveyard row, if any.
pub fn graveyard_last(rows: &mut [RowView]) -> Option<usize> {
    rows.sort_by_key(|r| !r.row.is_open());
    rows.iter().position(|r| !r.row.is_open())
}

/// Patches that swap a task's order with its neighbour in the row, or nothing at the edge.
/// `ordered` is the row's tasks as `(id, order)` in board order.
pub fn task_swap(ordered: &[(TaskId, i64)], id: &TaskId, up: bool) -> Vec<(TaskId, TaskPatch)> {
    let Some(i) = ordered.iter().position(|(t, _)| t == id) else {
        return Vec::new();
    };
    let j = if up {
        match i.checked_sub(1) {
            Some(j) => j,
            None => return Vec::new(),
        }
    } else if i + 1 < ordered.len() {
        i + 1
    } else {
        return Vec::new();
    };
    let (a, b) = (&ordered[i], &ordered[j]);
    // Equal orders would not swap anything, so spread them one apart.
    let (new_a, new_b) = if a.1 == b.1 {
        if up { (b.1 - 1, b.1) } else { (b.1 + 1, b.1) }
    } else {
        (b.1, a.1)
    };
    let patch = |order| TaskPatch {
        order: Some(order),
        ..Default::default()
    };
    vec![(a.0.clone(), patch(new_a)), (b.0.clone(), patch(new_b))]
}

/// The toolbar filter chips, in toolbar order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chip {
    AssignedToMe,
    BlockedOnMe,
    HasPr,
    DraftPr,
    HasSession,
    Reviewing,
    ClaudeAnswered,
}

impl Chip {
    pub const ALL: [Chip; 7] = [
        Chip::AssignedToMe,
        Chip::BlockedOnMe,
        Chip::HasPr,
        Chip::DraftPr,
        Chip::HasSession,
        Chip::Reviewing,
        Chip::ClaudeAnswered,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Chip::AssignedToMe => "Assigned to me",
            Chip::BlockedOnMe => "Blocked on me",
            Chip::ClaudeAnswered => "Claude answered",
            Chip::HasPr => "Has PR",
            Chip::DraftPr => "Draft PR",
            Chip::HasSession => "Has Claude session",
            Chip::Reviewing => "Reviewing",
        }
    }

    /// The label on a narrow board.
    pub fn short(self) -> &'static str {
        match self {
            Chip::AssignedToMe => "Mine",
            Chip::BlockedOnMe => "Blocked",
            Chip::ClaudeAnswered => "Answered",
            Chip::HasPr => "PR",
            Chip::DraftPr => "Draft",
            Chip::HasSession => "Session",
            Chip::Reviewing => "Reviewing",
        }
    }

    fn flag(self, f: &mut BoardFilter) -> &mut bool {
        match self {
            Chip::AssignedToMe => &mut f.assigned_to_me,
            Chip::BlockedOnMe => &mut f.blocked,
            Chip::ClaudeAnswered => &mut f.answered,
            Chip::HasPr => &mut f.has_pr,
            Chip::DraftPr => &mut f.draft_pr,
            Chip::HasSession => &mut f.has_session,
            Chip::Reviewing => &mut f.reviewing,
        }
    }

    pub fn is_on(self, f: &BoardFilter) -> bool {
        *self.flag(&mut f.clone())
    }

    pub fn toggle(self, f: &mut BoardFilter) {
        let v = self.flag(f);
        *v = !*v;
    }
}

/// A column header's count: `None` is the Work column (rows). Blocked and Answered sit in In progress.
pub fn column_count(c: &BoardCounts, col: Option<Column>) -> u32 {
    match col {
        None => c.rows,
        Some(Column::Waiting) => c.waiting,
        Some(Column::Available) => c.available,
        Some(Column::InProgress) => c.in_progress + c.blocked + c.answered,
        Some(Column::Closed) => c.closed,
    }
}

/// "2/5": shown on the board now, then everything the board could show with no filter on.
pub fn count_label(shown: u32, total: Option<u32>) -> String {
    match total {
        Some(t) => format!("{shown}/{t}"),
        None => shown.to_string(),
    }
}

/// What column totals count: every row the board can show, so closed rows only while the
/// graveyard is shown.
pub fn totals_filter(f: &BoardFilter) -> BoardFilter {
    BoardFilter {
        include_closed: f.include_closed,
        ..BoardFilter::default()
    }
}

/// The kind the board is narrowed to, when the filter names exactly one.
pub fn single_kind(f: &BoardFilter) -> Option<RowKind> {
    match f.kinds.as_slice() {
        [k] => Some(*k),
        _ => None,
    }
}

/// `f` with every chip off: the search and kinds still apply.
pub fn without_chips(f: &BoardFilter) -> BoardFilter {
    let mut base = f.clone();
    for c in Chip::ALL {
        *c.flag(&mut base) = false;
    }
    base
}

/// What each chip alone would show of `rows` (fetched with no chip on). The two that ask for me
/// count tasks, as the Board badge does. The others count rows.
pub fn chip_counts(rows: &[RowView], base: &BoardFilter) -> [usize; 7] {
    Chip::ALL.map(|c| {
        let mut f = base.clone();
        *c.flag(&mut f) = true;
        let rows = rows.iter().filter(|r| f.matches(r));
        let tasks = |s| rows.clone().map(|r| r.tasks_in(s).count()).sum();
        match c {
            Chip::BlockedOnMe => tasks(TaskStatus::Blocked),
            Chip::ClaudeAnswered => tasks(TaskStatus::Answered),
            _ => rows.clone().count(),
        }
    })
}

/// The next agent in the roster after `current`, for reassign. Disabled agents are skipped.
pub fn next_assignee(agents: &[Agent], current: Option<&AgentId>) -> Option<AgentId> {
    let enabled: Vec<&Agent> = agents.iter().filter(|a| a.enabled).collect();
    if enabled.is_empty() {
        return None;
    }
    let i = current
        .and_then(|c| enabled.iter().position(|a| &a.id == c))
        .map_or(0, |i| (i + 1) % enabled.len());
    Some(enabled[i].id.clone())
}

/// An agent session is running the task now: the card's spinner.
pub fn agent_working(t: &TaskView) -> bool {
    t.session
        .as_ref()
        .is_some_and(|s| matches!(s.state, SessionState::Running | SessionState::Starting))
}

/// I have the task's Claude session open in a terminal.
pub fn mine(t: &TaskView) -> bool {
    (t.session.as_ref()).is_some_and(|s| s.state == SessionState::Interactive)
}

/// What to say before the task goes `to` another status, when that closes the session I have.
pub fn closes_mine(t: &TaskView, to: pabrica_core::TaskStatus) -> Option<(String, String)> {
    let again = match to {
        pabrica_core::TaskStatus::Closed => {
            "The conversation is kept. Take over on the task's Terminal tab opens it again."
        }
        _ => {
            "The conversation is kept. Take over on the task's Terminal tab opens it again, until an agent starts the task afresh."
        }
    };
    let title = format!("Your Claude session on {} closes", t.task.short_ref());
    let ends = t.task.is_open() && matches!(to, TaskStatus::Waiting | TaskStatus::Closed);
    (mine(t) && ends && t.task.status != to).then(|| (title, again.to_owned()))
}

/// Closing the task as done is my approval, so `c` leaves it to the button that says so.
pub fn closing_approves(t: &pabrica_core::Task) -> bool {
    use pabrica_core::{BlockReason, TaskKind::*};
    let approves = match t.kind {
        HumanReview | Signoff => true,
        Plan => t.block == Some(BlockReason::PlanReview),
        _ => false,
    };
    approves && t.is_open()
}

/// The row has an open Mark ready step, which runs once my review is closed.
pub fn marks_ready_next(row: &RowView) -> bool {
    let step = |t: &TaskView| t.task.kind == pabrica_core::TaskKind::MarkReady && t.task.is_open();
    row.row.pr.is_some() && row.tasks.iter().any(step)
}

/// What a drop on Closed skips for a task that has its own button, said before it happens.
pub fn pr_left_alone(
    kind: pabrica_core::TaskKind,
    to: pabrica_core::TaskStatus,
    marks_ready_next: bool,
) -> Option<&'static str> {
    use pabrica_core::TaskKind::*;
    if to != pabrica_core::TaskStatus::Closed {
        return None;
    }
    match kind {
        HumanReview | Signoff if marks_ready_next => Some(
            "The next step of this row marks the PR ready for review, and it runs as soon as this is closed.",
        ),
        HumanReview => Some("This closes the task only. The PR is not marked ready for review."),
        Signoff => Some("This closes the task only. Nothing is signed off on the PR."),
        Merge => Some("This closes the task only. The PR is not merged."),
        _ => None,
    }
}

/// How many avatars a row header shows before a "+N" badge.
pub const AVATARS_SHOWN: usize = 4;

/// The "+N" badge for avatars past `AVATARS_SHOWN`, if any.
pub fn avatar_overflow(n: usize) -> Option<String> {
    (n > AVATARS_SHOWN).then(|| format!("+{}", n - AVATARS_SHOWN))
}

/// Work shorter than this never shows the busy line, so quick refreshes do not flicker.
pub const BUSY_DELAY: std::time::Duration = std::time::Duration::from_millis(200);

/// The busy line: the engine's work first, else the board's own refetch; nothing when idle or
/// before `BUSY_DELAY`.
pub fn busy_text(
    activities: &[&Activity],
    fetching: bool,
    elapsed: std::time::Duration,
) -> Option<String> {
    if elapsed < BUSY_DELAY {
        return None;
    }
    match activities {
        [] if fetching => Some("Refreshing board…".into()),
        [] => None,
        [one] => Some(format!("{}…", one.label)),
        [first, rest @ ..] => Some(format!("{}… (+{} more)", first.label, rest.len())),
    }
}

/// Badge text for an agent: "Me", "A1" for "Agent 1", "D" for "Developer".
pub fn initials(name: &str) -> String {
    if name.eq_ignore_ascii_case("me") {
        return "Me".into();
    }
    name.split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect()
}

/// The repo ids in `config.repos`, in file order.
pub fn config_repos(config: &serde_json::Value) -> Vec<RepoId> {
    let ids = config.get("repos").and_then(|r| r.as_array());
    ids.into_iter()
        .flatten()
        .filter_map(|r| r.get("id")?.as_str().map(RepoId::from))
        .collect()
}

/// Each configured repo with the `origin` URL of its folder, read from `.git/config`.
pub fn config_repo_remotes(config: &serde_json::Value) -> Vec<(RepoId, Option<String>)> {
    let repos = config.get("repos").and_then(|r| r.as_array());
    repos
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let id = RepoId::from(r.get("id")?.as_str()?);
            let path = r.get("path").and_then(|p| p.as_str());
            let origin = path.and_then(|p| super::new_row::origin_url(std::path::Path::new(p)));
            Some((id, origin))
        })
        .collect()
}

/// The repo a new row starts with: `app.default_repo` when it names a repo, else the first.
pub fn config_default_repo(config: &serde_json::Value, repos: &[RepoId]) -> Option<RepoId> {
    let set = config.pointer("/app/default_repo").and_then(|v| v.as_str());
    set.and_then(|id| repos.iter().find(|r| r.0 == id))
        .or(repos.first())
        .cloned()
}

/// The pipelines in use: config `pipelines` over the built-ins.
pub fn config_pipelines(config: &serde_json::Value) -> pabrica_core::PipelineTemplates {
    let set = config
        .get("pipelines")
        .and_then(|p| serde_json::from_value(p.clone()).ok())
        .unwrap_or_default();
    pabrica_core::effective_pipelines(&set)
}

/// `repos` with the most used first, per `ranking`; unused ones keep their config order after.
pub fn rank_repos(repos: &[RepoId], ranking: &[RepoId]) -> Vec<RepoId> {
    let mut out = repos.to_vec();
    out.sort_by_key(|r| ranking.iter().position(|x| x == r).unwrap_or(usize::MAX));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_an_approval_or_merge_by_drag_says_the_pr_is_left_alone() {
        use pabrica_core::{TaskKind, TaskStatus};
        for kind in [TaskKind::HumanReview, TaskKind::Signoff, TaskKind::Merge] {
            assert!(
                pr_left_alone(kind, TaskStatus::Closed, false).is_some(),
                "{kind:?}"
            );
            assert!(
                pr_left_alone(kind, TaskStatus::Waiting, true).is_none(),
                "{kind:?}"
            );
            let next = pr_left_alone(kind, TaskStatus::Closed, true).unwrap();
            let marks = kind != TaskKind::Merge;
            assert_eq!(next.contains("marks the PR ready"), marks, "{kind:?}");
        }
        assert!(pr_left_alone(TaskKind::Develop, TaskStatus::Closed, true).is_none());
    }

    #[test]
    fn the_new_row_repo_list_puts_the_most_used_first() {
        let repos: Vec<RepoId> = vec!["a".into(), "b".into(), "c".into(), "d".into()];
        let ranking: Vec<RepoId> = vec!["c".into(), "gone".into(), "a".into()];
        let names: Vec<RepoId> = vec!["c".into(), "a".into(), "b".into(), "d".into()];
        assert_eq!(rank_repos(&repos, &ranking), names);
    }
    use pabrica_core::fixtures::FakeState;
    use pabrica_core::fixtures::sample;

    fn board() -> BoardSnapshot {
        FakeState::sample().board(&BoardFilter::default())
    }

    fn row_ids(s: &BoardSnapshot) -> Vec<String> {
        s.rows.iter().map(|r| r.row.id.0.clone()).collect()
    }

    #[test]
    fn each_chip_narrows_and_chips_combine_with_and() {
        let state = FakeState::sample();
        let all = state.board(&BoardFilter::default()).rows.len();
        for chip in Chip::ALL {
            let mut f = BoardFilter::default();
            chip.toggle(&mut f);
            assert!(chip.is_on(&f), "{chip:?}");
            let n = state.board(&f).rows.len();
            assert!(n > 0 && n <= all, "{chip:?} gave {n} of {all}");
        }
        let count = |chip: Chip| {
            let mut f = BoardFilter::default();
            chip.toggle(&mut f);
            state.board(&f).rows.len()
        };
        assert_eq!(count(Chip::HasPr), 2);
        assert_eq!(count(Chip::DraftPr), 1);
        assert_eq!(count(Chip::HasSession), 3);
        assert_eq!(count(Chip::Reviewing), 1);
        let mut f = BoardFilter::default();
        Chip::BlockedOnMe.toggle(&mut f);
        assert_eq!(
            row_ids(&state.board(&f)),
            ["row_feature", "row_review"],
            "blocked"
        );
        Chip::Reviewing.toggle(&mut f);
        assert_eq!(
            row_ids(&state.board(&f)),
            ["row_review"],
            "blocked AND reviewing"
        );
        Chip::DraftPr.toggle(&mut f);
        assert!(state.board(&f).rows.is_empty(), "review PR is not a draft");
        Chip::DraftPr.toggle(&mut f);
        assert!(!Chip::DraftPr.is_on(&f), "toggle twice turns it off");
    }

    #[test]
    fn hjkl_moves_between_cards_and_rows() {
        let snap = board();
        let grid = Grid::build(&snap, &HashSet::new());
        // Nothing selected: start at the first row header.
        let s = grid.step(None, Dir::Down);
        assert_eq!(s, Some(Sel::Row("row_feature".into())));
        // Right from the header: the first non-empty column (Waiting: Review).
        let s = grid.step(s.as_ref(), Dir::Right).unwrap();
        assert_eq!(s, Sel::Task("task_4".into()));
        // Down within Waiting: Test, then Human review.
        let s = grid.step(Some(&s), Dir::Down).unwrap();
        assert_eq!(s, Sel::Task("task_5".into()));
        // Right: In progress, keeping the index: blocked Address comment, answered Claude
        // mention, then Develop.
        let s = grid.step(Some(&s), Dir::Right).unwrap();
        assert_eq!(s, Sel::Task("task_29".into()));
        assert_eq!(
            grid.step(Some(&s), Dir::Up),
            Some(Sel::Task("task_7".into()))
        );
        let s = grid.step(Some(&s), Dir::Down).unwrap();
        assert_eq!(s, Sel::Task("task_3".into()));
        // Right again stays, because Closed is collapsed.
        assert_eq!(grid.step(Some(&s), Dir::Right).unwrap(), s);
        // Down off the bottom of In progress lands in the next row, same column.
        let s = grid.step(Some(&s), Dir::Down).unwrap();
        assert_eq!(s, Sel::Task("task_8".into()), "bug row investigate");
        // Left from the leftmost non-empty column goes to the header.
        let s = grid.step(Some(&s), Dir::Left).unwrap();
        let s = grid.step(Some(&s), Dir::Left).unwrap();
        assert_eq!(s, Sel::Row("row_bug".into()));
        // Up from a header goes to the header above; never past the top.
        let s = grid.step(Some(&s), Dir::Up).unwrap();
        assert_eq!(s, Sel::Row("row_feature".into()));
        assert_eq!(grid.step(Some(&s), Dir::Up).unwrap(), s);
    }

    #[test]
    fn blocked_then_answered_tasks_sit_first_in_in_progress() {
        let col = |status, available| {
            let mut t = board().rows[0].tasks[0].clone();
            t.task.status = status;
            t.available = available;
            Column::of(&t)
        };
        assert_eq!(col(TaskStatus::Blocked, false), Column::InProgress);
        assert_eq!(col(TaskStatus::Answered, false), Column::InProgress);
        assert_eq!(col(TaskStatus::InProgress, false), Column::InProgress);
        assert_eq!(col(TaskStatus::Waiting, false), Column::Waiting);
        assert_eq!(col(TaskStatus::Waiting, true), Column::Available);
        assert_eq!(col(TaskStatus::Closed, false), Column::Closed);
        assert_eq!(
            Column::ALL.map(Column::label),
            ["Waiting", "Available", "In progress", "Closed"]
        );
        let snap = board();
        let feature = &snap.rows[0];
        let ids: Vec<&str> = Column::InProgress
            .tasks(feature)
            .iter()
            .map(|t| t.task.id.0.as_str())
            .collect();
        assert_eq!(
            ids,
            ["task_7", "task_29", "task_3"],
            "blocked Address comment, then the answered Claude mention, then Develop"
        );
    }

    #[test]
    fn expanding_closed_makes_closed_cards_reachable() {
        let snap = board();
        let mut open = HashSet::new();
        open.insert(RowId::from("row_feature"));
        let grid = Grid::build(&snap, &open);
        let s = grid
            .step(Some(&Sel::Task("task_7".into())), Dir::Right)
            .unwrap();
        assert_eq!(s, Sel::Task("task_1".into()), "Research is closed");
    }

    #[test]
    fn a_hidden_card_falls_back_to_its_row() {
        let grid = Grid::build(&board(), &HashSet::new());
        let closed = Sel::Task("task_1".into());
        assert_eq!(
            grid.normalize(Some(&closed)),
            Some(Sel::Row("row_feature".into()))
        );
        assert_eq!(
            grid.normalize(Some(&Sel::Task("gone".into()))),
            Some(Sel::Row("row_feature".into()))
        );
        assert_eq!(
            grid.row_of(&Sel::Task("task_8".into())),
            Some("row_bug".into())
        );
    }

    #[test]
    fn row_moves_compute_the_before_row() {
        let rows: Vec<RowId> = ["a", "b", "c", "d"].map(RowId::from).to_vec();
        assert_eq!(
            row_move_target(&rows, &"c".into(), true),
            Some(Some("b".into()))
        );
        assert_eq!(row_move_target(&rows, &"a".into(), true), None);
        assert_eq!(
            row_move_target(&rows, &"b".into(), false),
            Some(Some("d".into()))
        );
        assert_eq!(
            row_move_target(&rows, &"c".into(), false),
            Some(None),
            "to bottom"
        );
        assert_eq!(row_move_target(&rows, &"d".into(), false), None);
    }

    #[test]
    fn moving_a_row_changes_board_order_in_the_engine() {
        let mut state = FakeState::sample();
        let rows: Vec<RowId> = board().rows.iter().map(|r| r.row.id.clone()).collect();
        let before = row_move_target(&rows, &"row_bug".into(), true).unwrap();
        state
            .handle(pabrica_core::Command::RowMove {
                id: "row_bug".into(),
                before,
            })
            .unwrap();
        let order = row_ids(&state.board(&BoardFilter::default()));
        assert_eq!(&order[..2], ["row_bug", "row_feature"]);
    }

    #[test]
    fn task_swap_exchanges_orders() {
        let t = |s: &str, o| (TaskId::from(s), o);
        let ordered = [t("x", 1), t("y", 2), t("z", 2)];
        let p = task_swap(&ordered, &"y".into(), true);
        assert_eq!(p[0].0, "y".into());
        assert_eq!(p[0].1.order, Some(1));
        assert_eq!(p[1].1.order, Some(2));
        let p = task_swap(&ordered, &"y".into(), false);
        assert_eq!(
            (p[0].1.order, p[1].1.order),
            (Some(3), Some(2)),
            "ties spread"
        );
        assert!(task_swap(&ordered, &"x".into(), true).is_empty());
        assert!(task_swap(&ordered, &"z".into(), false).is_empty());
    }

    #[test]
    fn only_a_task_that_changes_column_slides() {
        let before = task_columns(&board());
        let id = before
            .iter()
            .find(|(_, c)| **c == Column::InProgress)
            .map(|(id, _)| id.clone())
            .unwrap();
        let mut after = before.clone();
        after.insert(id.clone(), Column::Closed);
        after.insert(TaskId::from("task_new"), Column::Waiting);
        assert_eq!(
            column_moves(&before, &after),
            [(id, Column::InProgress, Column::Closed)]
        );
        assert!(
            column_moves(&HashMap::new(), &after).is_empty(),
            "first load"
        );
        assert_eq!(Column::Closed.index() - Column::InProgress.index(), 1);
    }

    #[test]
    fn a_lane_is_green_when_my_pr_can_merge() {
        use pabrica_core::{CheckRollup, Mergeable, PrState, ReviewDecision, TaskKind};
        let b = FakeState::sample().board(&BoardFilter::default());
        let mut v = b
            .rows
            .iter()
            .find(|r| r.row.kind == RowKind::Feature && r.pr.is_some())
            .expect("a feature with a PR")
            .clone();
        let p = v.pr.as_mut().unwrap();
        p.state = PrState::Open;
        p.draft = false;
        p.review = ReviewDecision::Approved;
        p.checks = CheckRollup::Success;
        p.mergeable = Mergeable::Mergeable;
        assert!(ready_to_merge(&v));
        v.pr.as_mut().unwrap().mergeable = Mergeable::Conflict;
        assert!(!ready_to_merge(&v), "a conflict is not ready");
        assert!(!can_update_branch(&v));
        v.pr.as_mut().unwrap().mergeable = Mergeable::Behind;
        assert!(can_update_branch(&v), "behind: Update branch shows");
        assert_eq!(
            merge_text(v.pr.as_ref().unwrap()).0,
            "behind",
            "the Merge line says so"
        );
        v.pr.as_mut().unwrap().mergeable = Mergeable::Mergeable;
        v.row.kind = RowKind::PrReview;
        assert!(!ready_to_merge(&v), "someone else's PR");
        // No snapshot yet: an open Merge task stands in.
        v.row.kind = RowKind::Feature;
        assert!(v.row.pr.is_some());
        v.pr = None;
        v.tasks.retain(|t| t.task.kind != TaskKind::Merge);
        assert!(!ready_to_merge(&v));
        v.tasks[0].task.kind = TaskKind::Merge;
        v.tasks[0].task.status = TaskStatus::Waiting;
        assert!(ready_to_merge(&v));
    }

    #[test]
    fn a_row_kind_narrows_the_board_and_combines_with_the_other_filters() {
        let state = FakeState::sample();
        let mut f = BoardFilter {
            kinds: vec![RowKind::Feature],
            ..Default::default()
        };
        assert_eq!(single_kind(&f), Some(RowKind::Feature));
        let features = state.board(&f).rows;
        assert!(!features.is_empty());
        assert!(features.iter().all(|r| r.row.kind == RowKind::Feature));
        f.assigned_to_me = true;
        let mine = state.board(&f).rows;
        assert!(mine.len() <= features.len());
        assert!(mine.iter().all(|r| r.row.kind == RowKind::Feature));
        assert_eq!(single_kind(&BoardFilter::default()), None, "All");
    }

    #[test]
    fn the_graveyard_is_hidden_by_default_and_shown_last() {
        let state = FakeState::sample();
        let mut hidden = state.board(&BoardFilter::default());
        assert_eq!(graveyard_last(&mut hidden.rows), None);
        let shown = BoardFilter {
            include_closed: true,
            ..Default::default()
        };
        let mut b = state.board(&shown);
        // Rank it first, so only the sort puts it at the bottom.
        let done = b.rows.iter().position(|r| !r.row.is_open()).unwrap();
        let dead = b.rows.remove(done);
        b.rows.insert(0, dead);
        let open: Vec<RowId> = hidden.rows.iter().map(|r| r.row.id.clone()).collect();
        let at = graveyard_last(&mut b.rows).unwrap();
        assert_eq!(at, open.len());
        let ids: Vec<RowId> = b.rows[..at].iter().map(|r| r.row.id.clone()).collect();
        assert_eq!(ids, open, "open rows keep their order");
        assert_eq!(b.rows[at].row.id, RowId::from("row_done"));
        // Down from the last open row reaches the graveyard only when it is shown.
        let last = Sel::Row(open[open.len() - 1].clone());
        let none = HashSet::new();
        // Hidden: Down stops on the last open row.
        assert_eq!(
            Grid::build(&hidden, &none).step(Some(&last), Dir::Down),
            Some(last.clone())
        );
        assert_eq!(
            Grid::build(&b, &none).step(Some(&last), Dir::Down),
            Some(Sel::Row("row_done".into()))
        );
    }

    #[test]
    fn reassign_cycles_through_the_roster() {
        let agents = sample::agents();
        assert_eq!(next_assignee(&agents, None), Some("architect".into()));
        assert_eq!(
            next_assignee(&agents, Some(&"reviewer".into())),
            Some(AgentId::me())
        );
        assert_eq!(
            next_assignee(&agents, Some(&AgentId::me())),
            Some("architect".into())
        );
    }

    #[test]
    fn repos_come_from_config_in_order() {
        let c = serde_json::json!({ "repos": [{ "id": "app", "path": "." }, { "id": "web", "path": "w" }] });
        assert_eq!(config_repos(&c), [RepoId::from("app"), RepoId::from("web")]);
        assert!(config_repos(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn initials_for_badges() {
        assert_eq!(initials("Me"), "Me");
        assert_eq!(initials("Agent 1"), "A1");
        assert_eq!(initials("developer"), "D");
    }

    /// The sample board copied out to `rows` rows and about `tasks` tasks.
    pub(crate) fn big_board(rows: usize, tasks: usize) -> FakeState {
        let base = FakeState::sample();
        let mut state = base.clone();
        state.rows.clear();
        state.tasks.clear();
        // Open rows only: the default filter hides closed ones.
        let open: Vec<_> = base.rows.iter().filter(|r| r.is_open()).collect();
        for i in 0..rows {
            let src = open[i % open.len()];
            let mut row = src.clone();
            row.id = RowId(format!("{}_{i}", src.id.0));
            row.rank = i as i64;
            row.depends_on.clear();
            let mine: Vec<_> = base.tasks.iter().filter(|t| t.row_id == src.id).collect();
            for j in 0..tasks / rows {
                let mut t = mine[j % mine.len()].clone();
                t.id = TaskId(format!("{}_{i}_{j}", t.id.0));
                t.row_id = row.id.clone();
                t.order = j as i64;
                t.depends_on.clear();
                state.tasks.push(t);
            }
            state.rows.push(row);
        }
        state
    }

    #[test]
    fn a_big_board_builds_and_moves_quickly() {
        let state = big_board(200, 2000);
        let snap = state.board(&BoardFilter::default());
        assert_eq!(snap.rows.len(), 200);
        assert_eq!(snap.rows.iter().map(|r| r.tasks.len()).sum::<usize>(), 2000);
        let start = std::time::Instant::now();
        let mut sel = Grid::build(&snap, &HashSet::new()).normalize(None);
        for _ in 0..400 {
            let grid = Grid::build(&snap, &HashSet::new());
            sel = grid.step(sel.as_ref(), Dir::Down).or(sel);
        }
        // Each key press rebuilds the grid: under 5 ms each even in an unoptimised test build.
        assert!(
            start.elapsed() < std::time::Duration::from_millis(2000),
            "{:?}",
            start.elapsed()
        );
        assert!(sel.is_some());
    }

    #[test]
    fn available_holds_what_the_engine_says_an_agent_can_start_now() {
        let snap = board();
        let feature = &snap.rows[0];
        let ids = |c: Column| {
            c.tasks(feature)
                .iter()
                .map(|t| t.task.id.0.clone())
                .collect::<Vec<_>>()
        };
        assert!(ids(Column::Available).is_empty(), "Review waits on Develop");
        assert_eq!(ids(Column::Waiting), ["task_4", "task_5", "task_6"]);
    }

    #[test]
    fn the_busy_line_waits_200_ms_then_names_the_work() {
        let ms = std::time::Duration::from_millis;
        let act = |label: &str| Activity {
            key: label.into(),
            label: label.into(),
        };
        assert_eq!(busy_text(&[], false, ms(900)), None, "idle");
        assert_eq!(busy_text(&[], true, ms(150)), None, "too quick to show");
        assert_eq!(
            busy_text(&[], true, ms(250)).as_deref(),
            Some("Refreshing board…")
        );
        let one = [act("Syncing 3 PRs from GitHub")];
        assert_eq!(
            busy_text(&[&one[0]], true, ms(250)).as_deref(),
            Some("Syncing 3 PRs from GitHub…")
        );
        let two = [
            act("Syncing 3 PRs from GitHub"),
            act("Checking Azure DevOps"),
        ];
        assert_eq!(
            busy_text(&[&two[0], &two[1]], false, ms(250)).as_deref(),
            Some("Syncing 3 PRs from GitHub… (+1 more)")
        );
    }

    #[test]
    fn avatars_past_four_fold_into_a_count() {
        assert_eq!(avatar_overflow(4), None);
        assert_eq!(avatar_overflow(6).as_deref(), Some("+2"));
    }

    #[test]
    fn a_drop_moves_to_the_column_status() {
        let mut t = board().rows[0].tasks[0].clone();
        t.session = None;
        assert!(!agent_working(&t), "no session, nobody to ask");
        assert_eq!(Column::Waiting.drop_status(), TaskStatus::Waiting);
        assert_eq!(Column::Available.drop_status(), TaskStatus::Waiting);
        assert_eq!(Column::InProgress.drop_status(), TaskStatus::InProgress);
        assert_eq!(Column::Closed.drop_status(), TaskStatus::Closed);
    }

    #[test]
    fn columns_share_the_width_by_weight_when_they_fit() {
        let w = column_widths(1040.0);
        let want = [240.0, 200.0, 200.0, 200.0, 200.0];
        assert!(
            w.iter().zip(want).all(|(a, b)| (a - b).abs() < 0.01),
            "{w:?}"
        );
        // Both side panels pinned at the default window size: all five still fit.
        let w = column_widths(628.0);
        assert!(w.iter().zip(COL_MINS).all(|(w, min)| *w >= min), "{w:?}");
        assert!((w.iter().sum::<f32>() - 628.0).abs() < 0.01);
    }

    #[test]
    fn columns_stop_at_their_minimum_and_the_board_scrolls() {
        assert_eq!(column_widths(300.0), COL_MINS);
        // Work hits its minimum first; the status columns share what is left.
        let w = column_widths(700.0);
        assert_eq!(w[0], 180.0);
        assert!((w[1] - 130.0).abs() < 0.01, "{w:?}");
    }

    #[test]
    fn scrolling_shows_a_column_with_the_least_movement() {
        // Already in view: no change.
        assert_eq!(scroll_to_show(-100.0, 400.0, 150.0, 300.0), -100.0);
        // Off to the left: its start lines up with the left edge.
        assert_eq!(scroll_to_show(-200.0, 400.0, 100.0, 250.0), -100.0);
        // Off to the right: its end lines up with the right edge.
        assert_eq!(scroll_to_show(0.0, 400.0, 350.0, 500.0), -100.0);
        // Wider than the view: its start wins.
        assert_eq!(scroll_to_show(0.0, 100.0, 50.0, 400.0), -50.0);
    }

    #[test]
    fn the_grid_column_follows_the_selection() {
        let snap = board();
        let grid = Grid::build(&snap, &HashSet::new());
        let row = &snap.rows[0];
        assert_eq!(grid.column(&Sel::Row(row.row.id.clone())), Some(0));
        let waiting = Column::Waiting.tasks(row)[0].task.id.clone();
        assert_eq!(grid.column(&Sel::Task(waiting)), Some(1));
    }

    #[test]
    fn each_chip_counts_what_it_alone_would_show() {
        let mut f = BoardFilter::default();
        Chip::HasPr.toggle(&mut f);
        let base = without_chips(&f);
        assert!(
            !Chip::HasPr.is_on(&base),
            "counts ignore the chips that are on"
        );
        let b = board();
        let counts = chip_counts(&b.rows, &base);
        for (i, c) in Chip::ALL.into_iter().enumerate() {
            let mut one = base.clone();
            c.toggle(&mut one);
            let shown: Vec<_> = b.rows.iter().filter(|r| one.matches(r)).collect();
            let want = match c {
                Chip::BlockedOnMe => b.counts.blocked as usize,
                Chip::ClaudeAnswered => b.counts.answered as usize,
                _ => shown.len(),
            };
            assert_eq!(counts[i], want, "{}", c.label());
        }
        assert!(counts.iter().any(|&n| n > 0) && counts.iter().any(|&n| n < b.rows.len()));
    }

    #[test]
    fn column_headers_count_their_tasks_and_show_the_total_while_filtered() {
        let c = BoardCounts {
            rows: 2,
            waiting: 1,
            in_progress: 1,
            blocked: 2,
            answered: 1,
            ..Default::default()
        };
        assert_eq!(column_count(&c, None), 2);
        assert_eq!(
            column_count(&c, Some(Column::InProgress)),
            4,
            "blocked and answered sit there"
        );
        assert_eq!(count_label(1, Some(3)), "1/3");
        assert_eq!(count_label(3, Some(3)), "3/3");
        assert_eq!(count_label(3, None), "3");
    }

    #[test]
    fn column_totals_leave_out_the_hidden_graveyard() {
        let state = FakeState::sample();
        let mut f = BoardFilter {
            text: Some("x".into()),
            assigned_to_me: true,
            ..Default::default()
        };
        let hidden = state.board(&totals_filter(&f));
        assert!(
            hidden.rows.iter().all(|r| r.row.is_open()),
            "no graveyard rows"
        );
        assert_eq!(
            totals_filter(&f),
            BoardFilter::default(),
            "other filters dropped"
        );
        f.include_closed = true;
        let shown = state.board(&totals_filter(&f));
        assert!(
            shown.counts.rows > hidden.counts.rows,
            "the graveyard counts once shown"
        );
    }

    #[test]
    fn new_rows_start_on_the_default_repo_or_the_first() {
        let repos: Vec<RepoId> = vec!["a".into(), "b".into()];
        let cfg = |d: serde_json::Value| serde_json::json!({"app": {"default_repo": d}});
        assert_eq!(
            config_default_repo(&cfg("b".into()), &repos),
            Some("b".into())
        );
        assert_eq!(
            config_default_repo(&cfg("gone".into()), &repos),
            Some("a".into())
        );
        assert_eq!(
            config_default_repo(&cfg(serde_json::Value::Null), &repos),
            Some("a".into())
        );
        assert_eq!(config_default_repo(&cfg("b".into()), &[]), None);
    }
}

/// A work item type as the row header labels it: "Feature Backlog Item" is "FBI", "Bug" stays.
pub fn wi_short_kind(kind: &str) -> String {
    let words: Vec<&str> = kind.split_whitespace().collect();
    match words.len() {
        0 => "FBI".into(),
        1 => words[0].into(),
        _ => words.iter().filter_map(|w| w.chars().next()).collect(),
    }
}

/// `<repo>:<branch>` for the row header: the row's repo (else the PR's repo name), and the PR's
/// head branch (else the row's own).
pub fn branch_line(view: &pabrica_core::RowView) -> Option<String> {
    let branch = view
        .pr
        .as_ref()
        .map(|p| p.head_branch.clone())
        .filter(|b| !b.is_empty())
        .or_else(|| view.row.branch.clone())?;
    let repo = view.row.repo.as_ref().map(ToString::to_string).or_else(|| {
        let pr = view.row.pr.as_ref()?;
        Some(pr.repo.rsplit('/').next().unwrap_or(&pr.repo).to_owned())
    });
    Some(match repo {
        Some(r) => format!("{r}:{branch}"),
        None => branch,
    })
}

#[cfg(test)]
mod header_tests {
    use super::*;

    #[test]
    fn work_item_types_shorten_to_initials() {
        assert_eq!(wi_short_kind("Feature Backlog Item"), "FBI");
        assert_eq!(wi_short_kind("Bug"), "Bug");
        assert_eq!(wi_short_kind(""), "FBI");
    }

    #[test]
    fn only_the_last_open_task_of_a_row_without_a_pr_ends_the_row() {
        let board = pabrica_core::fixtures::FakeState::sample()
            .board(&pabrica_core::BoardFilter::default());
        let mut view = board
            .rows
            .iter()
            .find(|r| {
                r.row.kind == pabrica_core::RowKind::Feature
                    && r.row.pr.is_none()
                    && r.tasks.len() >= 2
            })
            .cloned()
            .expect("a feature row with two tasks and no PR");
        for t in &mut view.tasks {
            t.task.status = TaskStatus::Waiting;
        }
        let (a, b) = (view.tasks[0].task.id.clone(), view.tasks[1].task.id.clone());
        assert!(!closing_ends_row(&view, &a));
        for t in view.tasks.iter_mut().skip(1) {
            t.task.status = TaskStatus::Closed;
        }
        assert!(closing_ends_row(&view, &a));
        assert!(
            !closing_ends_row(&view, &b),
            "b is already closed; a stays open"
        );
    }

    #[test]
    fn approved_and_merge_lines_read_the_pr() {
        use pabrica_core::{CheckRollup as C, Mergeable as M, PrState, ReviewDecision as R};
        let board = pabrica_core::fixtures::FakeState::sample()
            .board(&pabrica_core::BoardFilter::default());
        let mut pr = board
            .rows
            .iter()
            .find_map(|r| r.pr.clone())
            .expect("a sample PR");
        (pr.state, pr.draft, pr.mergeable, pr.review, pr.checks) =
            (PrState::Open, false, M::Mergeable, R::Approved, C::Success);
        assert_eq!(approved_text(&pr).0, "yes");
        assert_eq!(merge_text(&pr).0, "mergeable");
        pr.review = R::ReviewRequired;
        assert_eq!(
            (approved_text(&pr).0, merge_text(&pr).0),
            ("waiting", "blocked")
        );
        pr.approvers = vec!["ben".into()];
        assert_eq!(approved_text(&pr).0, "approved, more needed");
        pr.approvers.clear();
        pr.url = "https://github.com/o/r/pull/7".into();
        pr.head_branch = "danny/AB#192407-setup".into();
        assert_eq!(
            branch_url(&pr).as_deref(),
            Some("https://github.com/o/r/tree/danny/AB%23192407-setup")
        );
        pr.checks = C::Failure;
        assert_eq!(merge_text(&pr).0, "ci fail");
        pr.review = R::None;
        assert_eq!(approved_text(&pr).0, "no");
        pr.state = PrState::Merged;
        assert_eq!(merge_text(&pr).0, "merged");
    }

    #[test]
    fn a_row_header_copies_its_title_ref_and_whatever_links_it_has() {
        let board = pabrica_core::fixtures::FakeState::sample()
            .board(&pabrica_core::BoardFilter::default());
        let with_pr = board.rows.iter().find(|r| r.pr.is_some()).unwrap();
        let items = row_copy_items(with_pr);
        assert_eq!(items[0], ("Copy title", with_pr.row.title.clone()));
        assert_eq!(items[1], ("Copy row ref", with_pr.row.short_ref()));
        let url = with_pr.pr.as_ref().unwrap().url.clone();
        assert!(items.contains(&("Copy PR link", url)));
        let bare = board
            .rows
            .iter()
            .find(|r| r.pr.is_none() && r.row.work_item.is_none() && r.row.branch.is_none())
            .unwrap();
        assert_eq!(row_copy_items(bare).len(), 2);
    }

    #[test]
    fn shift_k_lines_name_the_pr_in_full_and_skip_what_is_missing() {
        use pabrica_core::fixtures::FakeState;
        let board = FakeState::sample().board(&pabrica_core::BoardFilter::default());
        let with_pr = board
            .rows
            .iter()
            .find(|r| r.pr.is_some())
            .expect("a sample row with a PR");
        let lines = header_lines(with_pr);
        let pr = with_pr.pr.as_ref().unwrap();
        assert!(lines.contains(&("PR".into(), format!("#{} {}", pr.pr.number, pr.title))));
        let bare = board
            .rows
            .iter()
            .find(|r| r.row.pr.is_none() && r.row.work_item.is_none() && r.row.branch.is_none())
            .expect("a bare sample row");
        assert!(
            header_lines(bare)
                .iter()
                .all(|(k, _)| k != "PR" && !k.starts_with("ADO"))
        );
    }
}

/// The right-click Copy entries on a row header: menu label, then the text it copies.
pub fn row_copy_items(view: &RowView) -> Vec<(&'static str, String)> {
    let mut out = vec![
        ("Copy title", view.row.title.clone()),
        ("Copy row ref", view.row.short_ref()),
    ];
    if let Some(p) = &view.pr {
        out.push(("Copy PR link", p.url.clone()));
    }
    if let Some(w) = &view.row.work_item {
        out.push(("Copy work item", format!("AB#{}", w.id)));
    }
    let branch = view
        .pr
        .as_ref()
        .map(|p| p.head_branch.clone())
        .filter(|b| !b.is_empty())
        .or_else(|| view.row.branch.clone());
    out.extend(branch.map(|b| ("Copy branch", b)));
    out
}

/// The row header's lines in full, for Shift+K: label, then value.
pub fn header_lines(view: &pabrica_core::RowView) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(w) = &view.row.work_item {
        let snap = view.work_item.as_ref();
        let kind = snap.map(|s| s.kind.clone()).unwrap_or_default();
        let title = snap.map_or(String::new(), |s| format!(" {}", s.title));
        out.push((
            format!("ADO {}", if kind.is_empty() { "item".into() } else { kind }),
            format!("AB#{}{title}", w.id),
        ));
    }
    match (&view.pr, &view.row.pr) {
        (Some(p), _) => out.push(("PR".into(), format!("#{} {}", p.pr.number, p.title))),
        (None, Some(pr)) => out.push(("PR".into(), format!("#{}", pr.number))),
        (None, None) => {}
    }
    out.extend(branch_line(view).map(|b| ("Branch".to_owned(), b)));
    out
}

/// The row header's "Approved:" value: yes, no, waiting (a review is required) or changes requested.
pub fn approved_text(pr: &pabrica_core::PrSnapshot) -> (&'static str, crate::detail::ChipTone) {
    use crate::detail::ChipTone::*;
    use pabrica_core::ReviewDecision as R;
    match pr.review {
        R::Approved => ("yes", Good),
        // GitHub keeps REVIEW_REQUIRED until branch protection is met, even with approvals.
        R::ReviewRequired if !pr.approvers.is_empty() => ("approved, more needed", Busy),
        R::ReviewRequired => ("waiting", Bad),
        R::ChangesRequested => ("changes requested", Bad),
        R::None => ("no", Plain),
    }
}

/// The row header's "Merge:" value: ci fail, mergeable, or blocked (conflict, behind, checks or review pending).
/// Whether the row's own open PR is behind its base, so Update branch applies.
pub fn can_update_branch(view: &RowView) -> bool {
    view.row.kind != pabrica_core::RowKind::PrReview
        && view.pr.as_ref().is_some_and(|p| {
            p.state == pabrica_core::PrState::Open && p.mergeable == pabrica_core::Mergeable::Behind
        })
}

pub fn merge_text(pr: &pabrica_core::PrSnapshot) -> (&'static str, crate::detail::ChipTone) {
    use crate::detail::ChipTone::*;
    use pabrica_core::{CheckRollup as C, Mergeable as M, PrState as S, ReviewDecision as R};
    match pr.state {
        S::Merged => return ("merged", Good),
        S::Closed => return ("closed", Plain),
        S::Open => {}
    }
    if pr.checks == C::Failure {
        return ("ci fail", Bad);
    }
    if pr.mergeable == M::Behind {
        return ("behind", Busy);
    }
    let review_ok = matches!(pr.review, R::Approved | R::None);
    let checks_ok = matches!(pr.checks, C::Success | C::None);
    if pr.mergeable == M::Mergeable && review_ok && checks_ok {
        ("mergeable", Good)
    } else {
        ("blocked", Busy)
    }
}

/// Whether closing `task` would make the engine close its whole row, by the engine's own rule.
pub fn closing_ends_row(view: &RowView, task: &TaskId) -> bool {
    let tasks: Vec<pabrica_core::Task> = view
        .tasks
        .iter()
        .map(|t| {
            let mut t = t.task.clone();
            if &t.id == task {
                t.status = TaskStatus::Closed;
            }
            t
        })
        .collect();
    pabrica_core::rules::row_should_close(&view.row, &tasks, view.pr.as_ref())
}

/// The branch's page on the forge, from the PR's URL: `…/o/r/pull/7` gives `…/o/r/tree/<head>`.
pub fn branch_url(pr: &pabrica_core::PrSnapshot) -> Option<String> {
    let (repo, _) = pr.url.rsplit_once("/pull/")?;
    (!pr.head_branch.is_empty()).then(|| format!("{repo}/tree/{}", encode_branch(&pr.head_branch)))
}

/// Percent-encodes a branch for a URL path, keeping its `/` (a `#` would start a fragment).
fn encode_branch(branch: &str) -> String {
    branch
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Starts and ends gently, so a sliding card can be followed to where it lands.
pub fn ease_in_out_cubic(t: f32) -> f32 {
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

#[cfg(test)]
mod slide_tests {
    use super::*;

    #[test]
    fn a_card_slides_slowly_and_eases_in_and_out() {
        assert!(
            super::super::SLIDE.as_millis() >= 500,
            "slow enough to follow"
        );
        assert_eq!(ease_in_out_cubic(0.0), 0.0);
        assert_eq!(ease_in_out_cubic(0.5), 0.5);
        assert_eq!(ease_in_out_cubic(1.0), 1.0);
        // Gentle at both ends, so a tenth of the time moves the card well under a tenth of the way.
        assert!(ease_in_out_cubic(0.1) < 0.01);
        assert!(ease_in_out_cubic(0.9) > 0.99);
        let steps: Vec<f32> = (0..=20)
            .map(|i| ease_in_out_cubic(i as f32 / 20.0))
            .collect();
        assert!(steps.windows(2).all(|w| w[1] >= w[0]), "never goes back");
    }
}
