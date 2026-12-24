//! Row and task detail panes, with native PR and work item panes. Owned by stream S11.

mod avatar;
pub(crate) mod caret;
pub(crate) mod checks;
#[cfg(test)]
pub(crate) mod cut_tests;
mod drawn;
pub(crate) mod files;
mod ghplus;
#[cfg(test)]
mod left_tests;
#[cfg(test)]
mod load_tests;
mod more_keys;
mod pr_page;
mod questions;
mod remote;
mod session;
mod signoff;
mod snooze;
mod thread_reply;
mod timeline;
mod typed;
mod verify;
mod views;
mod wi_draft;
mod wi_form;
pub(crate) use typed::all_away;
pub(crate) use views::{assign_choices, one_line};

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, Styled, Subscription, Task, Window, div, px,
};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use gpui_component::{ActiveTheme, v_flex};
use pabrica_core::{
    AgentEventRecord, Command, EngineError, EngineHandle, EntityRef, PrDetail, PrRef, PrSnapshot,
    Reply, Resolution, RowDetail, RowId, Session, TaskDetail, TaskId, TaskKind, TaskStatus,
    TerminalTarget, Topic, Topics, WorkItemDetail, WorkItemRef, WorkItemSnapshot,
};

use drawn::{buttons_id, permission_id};
pub use session::{PendingPermission, pending_permission};

use crate::ask::{self, Answer};
use crate::keymap::detail as k;
use crate::panel::{self, Side};
use crate::reading_cursor::Move;
use crate::terminal::{TerminalEvent, TerminalView};

/// What the pane shows. PR and work item targets are for history and the palette to open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DetailTarget {
    Row(RowId),
    Task(TaskId),
    Pr(PrRef),
    WorkItem(WorkItemRef),
}

impl DetailTarget {
    pub fn entity(&self) -> EntityRef {
        match self {
            DetailTarget::Row(id) => EntityRef::Row(id.clone()),
            DetailTarget::Task(id) => EntityRef::Task(id.clone()),
            DetailTarget::Pr(pr) => EntityRef::Pr(pr.clone()),
            DetailTarget::WorkItem(wi) => EntityRef::WorkItem(wi.clone()),
        }
    }

    pub fn tabs(&self) -> &'static [&'static str] {
        match self {
            DetailTarget::Row(_) => &ROW_TABS,
            DetailTarget::Task(_) => &TASK_TABS,
            DetailTarget::Pr(_) => &["Pull request"],
            DetailTarget::WorkItem(_) => &["Work item"],
        }
    }
}

pub const ROW_TABS: [&str; 8] = [
    "Overview",
    "Tasks",
    "Artifacts",
    "Decisions",
    "PR",
    "Work item",
    "Timeline",
    "Terminal",
];
pub const TASK_TABS: [&str; 3] = ["Overview", "Session", "Terminal"];
pub const ROW_TAB_TASKS: usize = 1;
pub const ROW_TAB_PR: usize = 4;
pub const ROW_TAB_WI: usize = 5;
pub const ROW_TAB_TIMELINE: usize = 6;
pub const ROW_TAB_TERMINAL: usize = 7;
pub const TASK_TAB_SESSION: usize = 1;
pub const TASK_TAB_TERMINAL: usize = 2;
/// Smallest width of the pane; its width is `panel::Side::Detail`'s.
pub const DETAIL_MIN_W: f32 = crate::panel::DETAIL_MIN;

/// How long a PR or work item is open before it is read.
const OPEN_WAIT: Duration = Duration::from_millis(300);

/// What the pane tells its host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DetailEvent {
    Close,
    /// Give keyboard focus back to the board.
    FocusBoard,
    /// Open the row's files in an app tab, named `title`.
    OpenFiles {
        row: RowId,
        title: String,
    },
    /// Something else to open, from a pane that keeps its own target: a session tab, or a pane
    /// where my Claude runs.
    Open(DetailTarget),
    /// Go to the tab where my Claude of this task runs.
    ShowSession(TaskId),
}

/// The tasks whose session has a tab of its own, so the board and other panes can lead there.
#[derive(Default)]
pub(crate) struct SessionTabs(pub Vec<TaskId>);

impl gpui::Global for SessionTabs {}

impl SessionTabs {
    pub(crate) fn has(task: &TaskId, cx: &gpui::App) -> bool {
        cx.try_global::<Self>().is_some_and(|t| t.0.contains(task))
    }
}

pub struct DetailPane {
    pub(crate) engine: EngineHandle,
    target: DetailTarget,
    tab: usize,
    task: Option<TaskDetail>,
    transcript: Vec<AgentEventRecord>,
    row: Option<RowDetail>,
    /// A Human review's row has a Develop or Fix step, which Send back opens again.
    can_send_back: bool,
    /// Sessions of this row's tasks, for the Timeline tab.
    sessions: Vec<Session>,
    pr: Option<PrDetail>,
    pr_snap: Option<PrSnapshot>,
    /// Other open PRs on the board, for the duplicate check.
    other_prs: Vec<checks::OtherPr>,
    /// Bot comments opened from their one-line fold, by comment id.
    pub(crate) open_bot_comments: std::collections::HashSet<String>,
    /// The PR tab shows resolved review threads, not just a line counting them.
    pub(crate) show_resolved_threads: bool,
    /// The reply being written on one review thread.
    thread_reply: Option<thread_reply::ThreadReply>,
    /// The body's scroll, and the vim reading cursor in it.
    body_scroll: gpui::ScrollHandle,
    cursor: crate::reading_cursor::ReadingCursor,
    /// The character cursor, over the texts the body draws.
    chars: caret::TextCursor,
    /// The section headings of the last paint, by window y, for `}` and `{`.
    pub(super) heads: Vec<gpui::Pixels>,
    /// Each open review thread drawn last paint, as (thread index, window y), for `n` and `p`.
    pub(super) thread_marks: Vec<(usize, gpui::Pixels)>,
    /// Where the Tasks tab of a row drew each task.
    pub(super) task_marks: Vec<(pabrica_core::TaskId, gpui::Bounds<gpui::Pixels>)>,
    /// The Tasks tab has just opened, so its cursor goes to the first task that waits for me.
    to_waiting: bool,
    /// The thread to go to once the PR has loaded and painted, by its comment's number.
    want_thread: Option<u64>,
    /// The open thread at the cursor, which Enter replies to.
    pub(super) thread_here: Option<usize>,
    /// The first ADO integration (id, project), so a PR's `AB#` names a work item.
    ado: Option<(String, String)>,
    pub(crate) wi: Option<WorkItemDetail>,
    /// Findings, specs and folded translations for the PR shown.
    pub(crate) ghplus: ghplus::GhPlus,
    wi_snap: Option<WorkItemSnapshot>,
    remote_note: Option<String>,
    error: Option<String>,
    /// `error` is from an action: a reload that works does not clear it.
    action_failed: bool,
    /// What the work was like when `status` or `error` came: they go once it moves on.
    said_at: Option<String>,
    /// Not on screen, though its text is kept: a failure needs a message. Drawing it clears this.
    pub(crate) away: bool,
    /// The send keys of the text boxes, set again on the next draw when `relisten` is on.
    typed_subs: Vec<Subscription>,
    relisten: bool,
    /// Esc has just left a text box. In vim the next `a` means append, so it must not post.
    left_box: bool,
    /// Another pane was drawn in place of this one since its last draw.
    hidden: bool,
    /// The reply that Post reply sends to a reviewer's thread.
    post: Option<typed::Post>,
    /// Something may have changed: the next draw reads again, so a pane that is not on screen waits.
    due: bool,
    /// Counts down to the first read of a PR or work item, so moving quickly past one reads nothing.
    opening: Option<Task<()>>,
    /// The empty reply box that text of mine took the place of.
    replaced: Option<Entity<TextareaState>>,
    /// The PR whose merge waits for its answer: a second press must not ask again.
    merging: Option<pabrica_core::PrRef>,
    status: Option<String>,
    reply: Option<Entity<TextareaState>>,
    /// One box per question when an agent asks several at once.
    answers: questions::Answers,
    /// The task description being edited; agents get it as context.
    desc_edit: Option<Entity<TextareaState>>,
    /// The row title being edited: Enter saves, leaving the box cancels.
    title_edit: Option<Entity<InputState>>,
    /// The taken-over session; dropping it hands the session back.
    terminal: Option<(Entity<TerminalView>, Subscription)>,
    /// The session `terminal` was opened on.
    claude: Option<pabrica_core::SessionId>,
    /// The row's Files tab, made when first shown.
    /// The terminal is a plain shell (Ctrl+T), not a taken-over session.
    shell: bool,
    /// The Signoff view of a YOLO row (U9).
    signoff: signoff::SignoffState,
    /// What a key may decide on.
    drawn: drawn::Drawn,
    /// Shown in a tab: fills the page area, no resize edge.
    pub fill: bool,
    /// Links tell the host with `DetailEvent::Open` and leave this pane's target as it is.
    pub links_out: bool,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
    _watch: Task<()>,
}

impl EventEmitter<DetailEvent> for DetailPane {}

impl Focusable for DetailPane {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl DetailPane {
    pub fn new(engine: EngineHandle, target: DetailTarget, cx: &mut Context<Self>) -> Self {
        let events = engine.subscribe(Topics::of(&[
            Topic::Board,
            Topic::Sessions,
            Topic::Integrations,
        ]));
        let watch = cx.spawn(async move |this, cx| {
            while events.recv_async().await.is_ok() {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                while events.try_recv().is_ok() {}
                let mark = |this: &mut Self, cx: &mut Context<Self>| {
                    this.due = true;
                    cx.notify();
                };
                if this.update(cx, mark).is_err() {
                    break;
                }
            }
        });
        let mut pane = Self {
            engine,
            target: target.clone(),
            tab: 0,
            task: None,
            transcript: Vec::new(),
            can_send_back: false,
            sessions: Vec::new(),
            row: None,
            pr: None,
            pr_snap: None,
            other_prs: Vec::new(),
            open_bot_comments: Default::default(),
            show_resolved_threads: false,
            thread_reply: None,
            body_scroll: gpui::ScrollHandle::new(),
            cursor: Default::default(),
            chars: Default::default(),
            heads: Vec::new(),
            thread_marks: Vec::new(),
            task_marks: Vec::new(),
            to_waiting: false,
            want_thread: None,
            thread_here: None,
            ado: None,
            wi: None,
            ghplus: Default::default(),
            wi_snap: None,
            remote_note: None,
            error: None,
            action_failed: false,
            said_at: None,
            away: false,
            typed_subs: Vec::new(),
            relisten: false,
            left_box: false,
            hidden: false,
            post: None,
            due: false,
            opening: None,
            replaced: None,
            merging: None,
            status: None,
            reply: None,
            answers: Default::default(),
            desc_edit: None,
            title_edit: None,
            terminal: None,
            claude: None,
            shell: false,
            signoff: Default::default(),
            drawn: Default::default(),
            fill: false,
            links_out: false,
            focus: cx.focus_handle(),
            _subs: Vec::new(),
            _watch: watch,
        };
        pane.join_typed(cx);
        pane.open(target, cx);
        pane
    }

    pub fn target(&self) -> &DetailTarget {
        &self.target
    }

    /// Shows something else in the same pane and records the visit.
    pub fn open(&mut self, target: DetailTarget, cx: &mut Context<Self>) {
        if (self.links_out || self.claude(cx).is_some()) && self.target != target {
            cx.emit(DetailEvent::Open(target));
            return;
        }
        if self.target != target || self.task.is_none() && self.row.is_none() {
            self.put_typed(cx);
            self.cursor = Default::default();
            self.chars.docs.borrow_mut().clear();
            self.chars.reset();
            self.task = None;
            self.row = None;
            self.transcript.clear();
            self.signoff.decisions = None;
            self.signoff.failed = None;
            self.sessions.clear();
            self.pr = None;
            self.pr_snap = None;
            self.wi = None;
            self.wi_snap = None;
            self.ghplus = Default::default();
            self.remote_note = None;
            self.status = None;
            self.tab = 0;
            self.terminal = None;
            self.title_edit = None;
        }
        self.target = target;
        self.claim_typed(cx);
        self.error = None;
        self.action_failed = false;
        let engine = self.engine.clone();
        let entity = self.target.entity();
        cx.spawn(async move |_, _| {
            // History is best effort; a failure must not block the pane.
            let _ = engine.call(Command::HistoryRecord { target: entity }).await;
        })
        .detach();
        self.due = false;
        self.opening = match self.target {
            DetailTarget::Pr(_) | DetailTarget::WorkItem(_) => {
                Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(OPEN_WAIT).await;
                    let _ = this.update(cx, |this, cx| {
                        this.opening = None;
                        this.due = true;
                        cx.notify();
                    });
                }))
            }
            _ => None,
        };
        if self.opening.is_none() {
            self.load(cx);
        }
        cx.notify();
    }

    /// `}` and `{`: the cursor to the next section heading, or back to this section.s.
    fn jump_section(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let origin = self.body_scroll.bounds().origin.y + self.body_scroll.offset().y;
        let ys: Vec<f32> = self.heads.iter().map(|y| f32::from(*y - origin)).collect();
        // A pixel of slack, so a cursor on a heading is not before it.
        let at = self.cursor.y + if forward { 1.0 } else { -1.0 };
        if let Some(y) = crate::reading_cursor::section_jump(&ys, at, forward) {
            self.move_cursor(Move::To(y), window, cx);
        }
    }

    /// The open review threads drawn, as (thread index, content y).
    fn thread_ys(&self) -> Vec<(usize, f32)> {
        let origin = self.body_scroll.bounds().origin.y + self.body_scroll.offset().y;
        let ys = self.thread_marks.iter();
        ys.map(|(i, y)| (*i, f32::from(*y - origin))).collect()
    }

    /// The last open thread that starts above the cursor, or else the first one.
    fn thread_at_cursor(&self) -> Option<usize> {
        let ys = self.thread_ys();
        let above = ys.iter().rev().find(|(_, y)| *y <= self.cursor.y + 1.);
        above.or(ys.first()).map(|(i, _)| *i)
    }

    fn on_row_tasks(&self) -> bool {
        matches!(self.target, DetailTarget::Row(_)) && self.tab == ROW_TAB_TASKS
    }

    fn task_at_cursor(&self) -> Option<pabrica_core::TaskId> {
        let origin = self.body_scroll.bounds().origin.y + self.body_scroll.offset().y;
        let y = origin + gpui::px(self.cursor.y + 2.);
        let last = (self.task_marks.iter()).rfind(|(_, b)| b.top() <= y);
        last.or(self.task_marks.first()).map(|(id, _)| id.clone())
    }

    fn go_to_waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.task_marks.is_empty() || !std::mem::take(&mut self.to_waiting) {
            return;
        }
        let blocked = |id| {
            let tasks = &self.row.as_ref()?.view.tasks;
            let t = tasks.iter().find(|t| &t.task.id == id)?;
            (t.task.status == TaskStatus::Blocked).then_some(())
        };
        let first = (self.task_marks.iter()).position(|(id, _)| blocked(id).is_some());
        // The first task has the cursor already.
        if let Some((_, b)) = first.filter(|i| *i > 0).map(|i| &self.task_marks[i]) {
            let origin = self.body_scroll.bounds().origin.y + self.body_scroll.offset().y;
            let y = f32::from(b.top() - origin);
            self.move_cursor(Move::To(y), window, cx);
        }
    }

    /// `Enter` on the PR tab, and on a task of the Tasks tab. On a button that Tab went to, Enter presses that button.
    fn reply_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) {
            return cx.propagate();
        }
        if self.on_row_tasks() {
            return match self.task_at_cursor() {
                Some(id) => self.open(DetailTarget::Task(id), cx),
                None => cx.propagate(),
            };
        }
        let threads = self.pr.as_ref().map(|pr| &pr.threads);
        let at = self.thread_at_cursor().and_then(|i| threads?.get(i));
        match at.map(|t| t.id.clone()) {
            Some(id) => self.open_thread_reply(id, window, cx),
            None => cx.propagate(),
        }
    }

    /// A line in the PR tab's jump list: the cursor and view to that thread.
    pub(super) fn jump_to_thread(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, y)) = self.thread_ys().into_iter().find(|(t, _)| *t == i) {
            self.move_cursor(Move::To(y), window, cx);
        }
    }

    /// Goes to the open thread with this comment, now or once the PR has loaded. It takes no keys.
    pub(crate) fn show_thread(&mut self, comment: u64, cx: &mut Context<Self>) {
        self.want_thread = Some(comment);
        cx.notify();
    }

    fn go_to_wanted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pr) = &self.pr
            && let Some(comment) = self.want_thread.take()
            && let Some(i) = crate::webview::review::thread_at(&pr.threads, comment)
        {
            self.jump_to_thread(i, window, cx);
        }
    }

    /// `n` and `p`: the cursor to the next or previous open review thread.
    fn step_thread(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let ys: Vec<f32> = self.thread_ys().into_iter().map(|(_, y)| y).collect();
        let at = self.cursor.y + if forward { 1.0 } else { -1.0 };
        if let Some(y) = crate::reading_cursor::section_jump(&ys, at, forward) {
            self.move_cursor(Move::To(y), window, cx);
        }
    }

    /// Moves the reading cursor and scrolls the body to keep it in view.
    fn move_cursor(&mut self, m: Move, window: &mut Window, cx: &mut Context<Self>) {
        if let (Move::Lines(n), Some(_)) = (m, &self.chars.at) {
            let motion = if n > 0. {
                caret::Motion::Down
            } else {
                caret::Motion::Up
            };
            if self.move_caret(motion, cx) {
                return;
            }
        }
        let was = self.body_scroll.offset().y;
        self.cursor.go(m, window.line_height(), &self.body_scroll);
        if self.chars.at.is_some() && !matches!(m, Move::Lines(_)) {
            // The texts are where the last paint had them, so by the old offset.
            let y = self.body_scroll.bounds().top() + was + gpui::px(self.cursor.y + 2.);
            self.chars.snap(y, cx);
        }
        cx.notify();
    }

    /// Moves the character cursor; false when it cannot go that way.
    fn move_caret(&mut self, m: caret::Motion, cx: &mut Context<Self>) -> bool {
        if !self.chars.go(m, &self.body_scroll, cx) {
            return false;
        }
        self.cursor.y = self.chars.y;
        cx.notify();
        true
    }

    /// `v` or `V`: starts a selection at the cursor, or ends it when the same key is pressed again.
    fn toggle_visual(&mut self, mode: caret::Visual, cx: &mut Context<Self>) {
        self.chars.toggle_visual(mode);
        cx.notify();
    }

    /// `y`: copies the selection and leaves visual mode.
    fn yank(&mut self, cx: &mut Context<Self>) {
        let Some(text) = self.chars.yank(cx) else {
            return;
        };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.status = Some("Copied".into());
        cx.notify();
    }

    pub fn set_tab(&mut self, tab: usize, cx: &mut Context<Self>) {
        self.tab = tab.min(self.target.tabs().len() - 1);
        self.to_waiting = self.on_row_tasks();
        self.cursor = Default::default();
        self.chars.reset();
        self.load_remote_for_tab(cx);
        cx.notify();
    }

    pub fn step_tab(&mut self, forward: bool, cx: &mut Context<Self>) {
        let n = self.target.tabs().len();
        let tab = if forward {
            (self.tab + 1) % n
        } else {
            (self.tab + n - 1) % n
        };
        self.set_tab(tab, cx);
    }

    /// Drops "Allowed" or "Conflict" once the task or row has moved on since. A failure that
    /// has text of mine is kept, as nowhere else has it.
    fn drop_old_words(&mut self, now: String) {
        let failed = self.error.as_ref().filter(|_| self.action_failed);
        if self.status.is_none() && failed.is_none() {
            self.said_at = None;
            return;
        }
        match &self.said_at {
            None => self.said_at = Some(now),
            Some(then) if *then == now => {}
            Some(_) => {
                self.said_at = None;
                self.status = None;
                if failed.is_some_and(|e| !e.contains(TYPED)) {
                    (self.error, self.action_failed) = (None, false);
                }
            }
        }
    }

    fn clear_load_error(&mut self) {
        if !self.action_failed {
            self.error = None;
        }
    }

    fn load_failed(&mut self, r: Result<Reply, pabrica_core::EngineError>) {
        self.error = Some(describe(r));
        self.action_failed = false;
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        let asked = self.target.clone();
        match self.target.clone() {
            DetailTarget::Task(id) => {
                cx.spawn(async move |this, cx| {
                    let detail = engine.call(Command::TaskGet { id }).await;
                    let session = match &detail {
                        Ok(Reply::Task(t)) => t.session.as_ref().map(|s| s.id.clone()),
                        _ => None,
                    };
                    let review = match &detail {
                        Ok(Reply::Task(t)) if t.view.task.kind == TaskKind::HumanReview => {
                            Some(t.row.id.clone())
                        }
                        _ => None,
                    };
                    let steps = match review {
                        Some(id) => engine.call(Command::RowGet { id }).await.ok(),
                        None => None,
                    };
                    let transcript = match session {
                        Some(id) => engine
                            .call(Command::SessionTranscript { id, after: None })
                            .await
                            .ok(),
                        None => None,
                    };
                    let _ = this.update(cx, |this, cx| {
                        if this.target != asked {
                            return;
                        }
                        match detail {
                            Ok(Reply::Task(t)) => {
                                if t.view.task.kind == TaskKind::Signoff {
                                    this.load_signoff(t.row.id.clone(), cx);
                                }
                                let t = *t;
                                let on = &t.view.task;
                                this.drop_old_words(format!("{:?} {:?}", on.status, on.block));
                                this.task = Some(t);
                                this.can_send_back = matches!(steps, Some(Reply::Row(r))
                                    if r.view.tasks.iter().any(|t| sent_back_to(&t.task)));
                                this.clear_load_error();
                            }
                            other => this.load_failed(other),
                        }
                        this.transcript = match transcript {
                            Some(Reply::Transcript(t)) => t,
                            _ => Vec::new(),
                        };
                        cx.notify();
                    });
                })
                .detach();
            }
            DetailTarget::Row(id) => {
                cx.spawn(async move |this, cx| {
                    let detail = engine.call(Command::RowGet { id }).await;
                    let _ = this.update(cx, |this, cx| {
                        if this.target != asked {
                            return;
                        }
                        match detail {
                            Ok(Reply::Row(r)) => {
                                let tasks = r.view.tasks.iter().map(|t| t.task.status);
                                let tasks: Vec<_> = tasks.collect();
                                let pr = r.view.pr.as_ref().map(|p| p.state);
                                this.drop_old_words(format!("{tasks:?} {pr:?}"));
                                this.pr_snap = r.view.pr.clone();
                                this.wi_snap = r.view.work_item.clone();
                                this.row = Some(*r);
                                this.clear_load_error();
                                this.load_remote_for_tab(cx);
                            }
                            other => this.load_failed(other),
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            DetailTarget::Pr(_) | DetailTarget::WorkItem(_) => {
                // From cache at once; the engine refreshes a stale copy in the background.
                self.load_remote(false, cx);
            }
        }
    }

    fn load_sessions(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(Reply::Sessions(all)) = engine.call(Command::SessionList { task: None }).await
            {
                let _ = this.update(cx, |this, cx| {
                    let tasks: Vec<TaskId> = this
                        .row
                        .iter()
                        .flat_map(|r| r.view.tasks.iter().map(|t| t.task.id.clone()))
                        .collect();
                    this.sessions = all
                        .into_iter()
                        .filter(|s| s.task_id.as_ref().is_some_and(|t| tasks.contains(t)))
                        .collect();
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Reads the tab's detail from cache on every board change; the engine refreshes a stale
    /// copy in the background and the board change that follows brings it here.
    fn load_remote_for_tab(&mut self, cx: &mut Context<Self>) {
        let wanted = match (&self.target, self.tab) {
            (DetailTarget::Row(_), ROW_TAB_PR | ROW_TAB_WI) => true,
            (DetailTarget::Row(_), ROW_TAB_TIMELINE) => {
                self.load_sessions(cx);
                self.row.as_ref().is_some_and(|r| r.view.row.pr.is_some())
            }
            _ => false,
        };
        if wanted {
            self.load_remote(false, cx);
        }
    }

    /// What Ask Claude should know this pane is about: the target, then its row's PR and row.
    pub fn context_entities(&self) -> Vec<EntityRef> {
        let mut out = vec![self.target.entity()];
        let row = self
            .task
            .as_ref()
            .map(|t| &t.row)
            .or(self.row.as_ref().map(|r| &r.view.row));
        if let Some(row) = row {
            if let Some(pr) = &row.pr {
                out.push(EntityRef::Pr(pr.clone()));
            }
            out.push(EntityRef::Row(row.id.clone()));
        }
        out.dedup();
        out
    }

    fn remote_ref(&self) -> Option<EntityRef> {
        match (&self.target, self.tab) {
            (DetailTarget::Pr(pr), _) => Some(EntityRef::Pr(pr.clone())),
            (DetailTarget::WorkItem(wi), _) => Some(EntityRef::WorkItem(wi.clone())),
            (DetailTarget::Row(_), ROW_TAB_PR | ROW_TAB_TIMELINE) => self
                .row
                .as_ref()
                .and_then(|r| r.view.row.pr.clone())
                .map(EntityRef::Pr),
            (DetailTarget::Row(_), ROW_TAB_WI) => self
                .row
                .as_ref()
                .and_then(|r| r.view.row.work_item.clone())
                .map(EntityRef::WorkItem),
            _ => None,
        }
    }

    fn load_remote(&mut self, fresh: bool, cx: &mut Context<Self>) {
        let Some(target) = self.remote_ref() else {
            return;
        };
        let asked = self.target.clone();
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let cmd = match &target {
                EntityRef::Pr(pr) => Command::PrGet {
                    pr: pr.clone(),
                    fresh,
                },
                EntityRef::WorkItem(wi) => Command::WorkItemGet {
                    wi: wi.clone(),
                    fresh,
                },
                _ => return,
            };
            let result = engine.call(cmd).await;
            let is_pr = matches!(result, Ok(Reply::Pr(_)));
            let (board, config) = match is_pr {
                true => (
                    engine
                        .call(Command::BoardGet {
                            filter: Default::default(),
                        })
                        .await
                        .ok(),
                    engine.call(Command::ConfigGet).await.ok(),
                ),
                false => (None, None),
            };
            let _ = this.update(cx, |this, cx| {
                if this.target != asked {
                    return;
                }
                if let Some(Reply::Board(b)) = board {
                    this.other_prs = checks::OtherPr::from_board(&b);
                }
                if let Some(Reply::Config(c)) = config {
                    let a = &c["integrations"]["ado"][0];
                    this.ado = a["id"]
                        .as_str()
                        .zip(a["project"].as_str())
                        .map(|(i, p)| (i.into(), p.into()));
                }
                match result {
                    Ok(Reply::Pr(p)) => {
                        this.pr_snap = Some(p.snapshot.clone());
                        let pr = p.snapshot.pr.clone();
                        this.pr = Some(*p);
                        this.load_ghplus(pr, cx);
                        this.remote_note = None;
                    }
                    Ok(Reply::WorkItem(w)) => {
                        this.wi_snap = Some(w.snapshot.clone());
                        this.wi = Some(*w);
                        this.remote_note = None;
                    }
                    // A failed fresh fetch keeps what the cache gave.
                    other
                        if match target {
                            EntityRef::Pr(_) => this.pr.is_none(),
                            _ => this.wi.is_none(),
                        } =>
                    {
                        this.remote_note = Some(describe(other));
                    }
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Runs commands in order, stopping at the first error, then reloads.
    fn run(&mut self, cmds: Vec<Command>, done: &'static str, cx: &mut Context<Self>) {
        let merge = cmds.iter().find_map(|c| match c {
            Command::PrMerge { pr, .. } => Some(pr.clone()),
            _ => None,
        });
        // Its box is emptied by now, so a failure is the last place that has it.
        let mine = cmds.iter().find_map(typed_text);
        let engine = self.engine.clone();
        let work = async move {
            for cmd in cmds {
                if let Err(e) = engine.call(cmd).await {
                    return Err(with_typed(e.to_string(), mine));
                }
            }
            Ok(())
        };
        self.run_work(work, merge, done, cx)
    }

    /// Runs `work` for what the pane shows now. The result shows in the pane only while it still
    /// shows that; a failure is a message in the window otherwise.
    fn run_work(
        &mut self,
        work: impl Future<Output = Result<(), String>> + 'static,
        merge: Option<pabrica_core::PrRef>,
        done: &'static str,
        cx: &mut Context<Self>,
    ) {
        let (target, what, id) = (self.target.clone(), self.name(), cx.entity_id());
        self.status = None;
        cx.spawn(async move |this, cx| {
            let mut failed = work.await.err();
            let _ = this.update(cx, |this, cx| {
                if merge.is_some() && this.merging == merge {
                    this.merging = None;
                }
                cx.notify();
                if this.target != target || this.away {
                    return;
                }
                this.action_failed = failed.is_some();
                this.said_at = None;
                this.status = (failed.is_none() && !done.is_empty()).then(|| done.into());
                this.error = failed.take();
                this.load(cx);
            });
            if let Some(e) = failed {
                cx.update(|cx| say_failed(id, &what, &e, cx));
            }
        })
        .detach();
    }

    /// What the pane shows, for a message that comes after it shows something else.
    fn name(&self) -> String {
        self.heading()
            .1
            .unwrap_or_else(|| "An earlier action".into())
    }

    pub fn refresh_remote(&mut self, cx: &mut Context<Self>) {
        self.reload_signoff(cx);
        if let Some(EntityRef::Pr(pr)) = self.remote_ref() {
            self.run(vec![Command::PrRefresh { pr }], "Refresh requested", cx);
        }
        self.ghplus.retry_diff();
        self.load_remote(true, cx);
    }

    pub fn url(&self) -> Option<String> {
        match &self.target {
            DetailTarget::Task(_) => self.task.as_ref().and_then(|t| {
                let task = &t.view.task;
                // An answered mention opens Claude's reply.
                task.answer
                    .as_ref()
                    .map(|a| a.url.clone())
                    .or_else(|| task.url.clone())
                    .or_else(|| t.row.pr.as_ref().and_then(remote::pr_web_url))
            }),
            DetailTarget::Row(_) if self.tab == ROW_TAB_WI => {
                self.wi_snap.as_ref().map(|w| w.url.clone())
            }
            DetailTarget::Row(_) => self
                .pr_snap
                .as_ref()
                .map(|p| p.url.clone())
                .or_else(|| {
                    let row = &self.row.as_ref()?.view.row;
                    row.pr.as_ref().and_then(remote::pr_web_url)
                })
                .or_else(|| self.wi_snap.as_ref().map(|w| w.url.clone())),
            DetailTarget::Pr(pr) => self
                .pr_snap
                .as_ref()
                .map(|p| p.url.clone())
                .or_else(|| remote::pr_web_url(pr)),
            DetailTarget::WorkItem(_) => self.wi_snap.as_ref().map(|w| w.url.clone()),
        }
    }

    /// `o`: opens the PR or work item, in the app unless `external` (Ctrl+O, Ctrl+click).
    pub fn open_in_browser(&mut self, external: bool, cx: &mut Context<Self>) {
        match self.url() {
            Some(url) => crate::webview::open_with(&url, external, cx),
            None => self.status = Some("Nothing to open".into()),
        }
        cx.notify();
    }

    /// Opens the page in an in-app web tab, whatever the link policy says.
    pub fn open_here(&mut self, cx: &mut Context<Self>) {
        match self.url().filter(|u| crate::webview::web_scheme(u)) {
            Some(url) => crate::webview::open_here(&url, cx),
            None => self.status = Some("Nothing to open here".into()),
        }
        cx.notify();
    }

    pub fn pending(&self) -> Option<PendingPermission> {
        pending_permission(&self.transcript)
    }

    /// A key answers only the request on screen. One that just came has not been read.
    pub fn answer_permission_by_key(&mut self, allow: bool, cx: &mut Context<Self>) {
        let Some(id) = self.pending().map(|p| permission_id(&p)) else {
            return self.answer_permission(allow, cx);
        };
        let (read, say) = (
            self.had_time(&id, cx),
            "Read what it wants to run, then press the key again",
        );
        // Overview and Session show it.
        let tab = match self.tab {
            TASK_TAB_SESSION => TASK_TAB_SESSION,
            _ => 0,
        };
        if !self.seen(&id, Some(tab), say, cx) {
            return;
        }
        if !read {
            self.status = Some(say.into());
            return cx.notify();
        }
        self.answer_permission(allow, cx);
    }

    pub fn answer_permission(&mut self, allow: bool, cx: &mut Context<Self>) {
        let (Some(p), Some(session)) = (
            self.pending(),
            self.task
                .as_ref()
                .and_then(|t| t.session.as_ref())
                .map(|s| s.id.clone()),
        ) else {
            self.status = Some("No permission request is waiting".into());
            cx.notify();
            return;
        };
        let cmd = Command::SessionPermission {
            id: session,
            request_id: p.request_id,
            allow,
            note: None,
        };
        self.run(vec![cmd], if allow { "Allowed" } else { "Denied" }, cx);
    }

    /// The session of my Claude that runs in this pane. The pane then keeps its task.
    pub(crate) fn claude(&self, cx: &gpui::App) -> Option<pabrica_core::SessionId> {
        let runs = |(t, _): &(Entity<TerminalView>, Subscription)| !t.read(cx).ended();
        let open = !self.shell && self.terminal.as_ref().is_some_and(runs);
        self.claude.clone().filter(|_| open)
    }

    /// The task, when its session is open in a tab and this pane is another one.
    pub(super) fn in_own_tab(&self, cx: &gpui::App) -> Option<TaskId> {
        match &self.target {
            DetailTarget::Task(t) if !self.links_out && SessionTabs::has(t, cx) => Some(t.clone()),
            _ => None,
        }
    }

    /// Opens `claude --resume` on the task's session in the Terminal tab and focuses it.
    pub fn take_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(task) = self.in_own_tab(cx) {
            return cx.emit(DetailEvent::ShowSession(task));
        }
        let session = self
            .task
            .as_ref()
            .and_then(|t| t.session.as_ref())
            .map(|s| s.id.clone());
        let Some(id) = session else {
            self.status = Some("This task has no session to take over".into());
            cx.notify();
            return;
        };
        // The tab shows one terminal, so my Claude takes the place of the shell.
        if self.terminal.is_some() && self.shell {
            let then = |p: &mut Self, w: &mut Window, cx: &mut Context<Self>| {
                p.close_shell(cx);
                p.take_over(w, cx);
            };
            return self.ask_close_shell(then, window, cx);
        }
        self.take_over_session(id, window, cx);
    }

    /// Opens `claude --resume` on session `id` before the task has loaded, as the start-up restore does.
    pub fn take_over_session(
        &mut self,
        id: pabrica_core::SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tab = TASK_TAB_TERMINAL;
        if self.terminal.is_none() || self.shell {
            self.start_terminal(TerminalTarget::Session { id }, window, cx);
        }
        if let Some((term, _)) = &self.terminal {
            term.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    /// Its terminal tab is on show and has the keys.
    pub(crate) fn terminal_keyed(&self, window: &Window, cx: &gpui::App) -> bool {
        let term = self.terminal.as_ref().map(|(t, _)| t.focus_handle(cx));
        let tab = match self.target {
            DetailTarget::Row(_) => ROW_TAB_TERMINAL,
            _ => TASK_TAB_TERMINAL,
        };
        self.tab == tab && term.is_some_and(|t| t.is_focused(window))
    }

    /// I have this task's Claude session.
    pub(crate) fn mine(&self) -> bool {
        (self.task.as_ref()).is_some_and(|t| crate::board::nav::mine(&t.view))
    }

    /// Before my text leaves its box: false while I have the session, as the engine then refuses it.
    pub(super) fn agent_can_hear(&mut self, cx: &mut Context<Self>) -> bool {
        if self.mine() {
            self.error = Some("You have this session. Hand it back first.".into());
            self.action_failed = true;
            cx.notify();
            return false;
        }
        true
    }

    /// The terminal of `session` ended: say why when its task moved on, or when it goes back.
    fn terminal_ended(
        &mut self,
        session: pabrica_core::SessionId,
        ended: gpui::EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let DetailTarget::Task(task) = self.target.clone() else {
            return;
        };
        let engine = self.engine.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Reply::Sessions(all)) = engine
                .call(Command::SessionList {
                    task: Some(task.clone()),
                })
                .await
            else {
                return;
            };
            let state = all.iter().find(|s| s.id == session).map(|s| s.state);
            let now = engine.call(Command::TaskGet { id: task.clone() }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                // I may have taken it over again since.
                if (this.terminal.as_ref()).is_none_or(|(t, _)| t.entity_id() != ended) {
                    return;
                }
                let why = match (state, &now) {
                    (Some(pabrica_core::SessionState::Ended), Ok(Reply::Task(t))) => {
                        let how = match t.view.task.status {
                            pabrica_core::TaskStatus::Closed => "was closed".to_owned(),
                            to => format!("moved to {}", to.label()),
                        };
                        format!("The task {how}, so your Claude session closed.")
                    }
                    (Some(pabrica_core::SessionState::Interactive), _) => {
                        let open = matches!(&now, Ok(Reply::Task(t)) if t.view.task.is_open());
                        this.status = Some(match open {
                            true => {
                                "Claude ended. Its session goes back to an agent in 15 seconds."
                                    .into()
                            }
                            false => "Claude ended.".into(),
                        });
                        cx.notify();
                        return this.look_again(session, ended, window, cx);
                    }
                    _ => "Claude ended, and its session went back to an agent.".to_owned(),
                };
                this.status = Some(format!("{why} Take over opens it again."));
                if let Some((term, _)) = this.terminal.take()
                    && term.focus_handle(cx).is_focused(window)
                {
                    window.focus(&this.focus, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Until its session has gone back, a terminal that ended is still shown.
    fn look_again(
        &mut self,
        session: pabrica_core::SessionId,
        ended: gpui::EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let wait = std::time::Duration::from_secs(16);
            cx.background_executor().timer(wait).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.terminal_ended(session, ended, window, cx)
            });
        })
        .detach();
    }

    /// The Terminal tab without a terminal, saying `why`; its Take over button is there to press.
    pub fn not_taken_over(&mut self, why: &str, cx: &mut Context<Self>) {
        self.tab = TASK_TAB_TERMINAL;
        self.status = Some(why.into());
        cx.notify();
    }

    /// Ctrl+T: a plain shell in the row's worktree, in the Terminal tab.
    pub fn open_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The tab shows one terminal, so the shell takes the place of my Claude.
        if self.terminal.is_some() && !self.shell {
            let on = self.task.as_ref().map(|t| t.view.task.short_ref());
            let title = format!(
                "Your Claude session on {} goes back to its agent",
                on.unwrap_or_default()
            );
            let why = "The shell opens in its place. What you typed and did not send is lost. The conversation is kept.";
            let me = cx.weak_entity();
            let asked = self.terminal.as_ref().map(|(t, _)| t.entity_id());
            return ask::closes_mine((title, why.into()), window, cx, move |window, cx| {
                let _ = me.update(cx, |p, cx| {
                    // The pane may show another task by now: that one was not asked about.
                    if p.terminal.as_ref().map(|(t, _)| t.entity_id()) == asked {
                        p.hand_back(cx);
                        p.open_shell(window, cx)
                    }
                });
            });
        }
        let (row, tab) = match &self.target {
            DetailTarget::Row(id) => (Some(id.clone()), ROW_TAB_TERMINAL),
            DetailTarget::Task(_) => (
                self.task.as_ref().map(|t| t.row.id.clone()),
                TASK_TAB_TERMINAL,
            ),
            _ => (None, 0),
        };
        let Some(row) = row else {
            self.status = Some("Open a row or task first".into());
            cx.notify();
            return;
        };
        self.tab = tab;
        if !self.shell || self.terminal.is_none() {
            self.start_terminal(TerminalTarget::Shell { row }, window, cx);
        }
        if let Some((term, _)) = &self.terminal {
            term.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    fn start_terminal(
        &mut self,
        target: TerminalTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shell = matches!(target, TerminalTarget::Shell { .. });
        let session = match &target {
            TerminalTarget::Session { id } => Some(id.clone()),
            _ => None,
        };
        self.claude = session.clone();
        (self.error, self.status, self.action_failed) = (None, None, false);
        let engine = self.engine.clone();
        let term = cx.new(|cx| TerminalView::open(engine, target, cx));
        let sub = cx.subscribe_in(
            &term,
            window,
            move |this, term, ev: &TerminalEvent, window, cx| {
                match ev {
                    TerminalEvent::Exited { code } => {
                        this.status = Some(match code {
                            Some(c) => format!("Terminal exited with code {c}"),
                            None => "Terminal exited".into(),
                        });
                        if let Some(id) = session.clone() {
                            this.terminal_ended(id, term.entity_id(), window, cx);
                        }
                    }
                    // Without the dead terminal, Take over tries again.
                    TerminalEvent::Failed(e) => {
                        this.error = Some(e.clone());
                        this.action_failed = true;
                        // The keys would go with it, and Ctrl+T would do nothing.
                        if term.focus_handle(cx).is_focused(window) {
                            window.focus(&this.focus, cx);
                        }
                        this.terminal = None;
                    }
                    TerminalEvent::ReleaseFocus => cx.emit(DetailEvent::FocusBoard),
                }
                cx.notify();
            },
        );
        self.terminal = Some((term, sub));
    }

    /// Closes the terminal, which gives the session back to the headless driver.
    pub fn hand_back(&mut self, cx: &mut Context<Self>) {
        if !self.shell && self.terminal.take().is_some() {
            self.status = Some("Handed back".into());
        } else if self.mine()
            && let Some(s) = self.task.as_ref().and_then(|t| t.session.as_ref())
        {
            let id = s.id.clone();
            self.run(vec![Command::SessionHandBack { id }], "Handed back", cx);
        }
        if !self.shell && matches!(self.target, DetailTarget::Task(_)) {
            self.tab = TASK_TAB_SESSION;
        }
        cx.notify();
    }

    pub(super) fn close_shell(&mut self, cx: &mut Context<Self>) {
        self.terminal = None;
        self.tab = 0;
        cx.notify();
    }

    pub(crate) fn task_and_row(&self) -> Option<(&pabrica_core::Task, &pabrica_core::Row)> {
        self.task.as_ref().map(|t| (&t.view.task, &t.row))
    }

    pub(crate) fn shell(&self) -> bool {
        self.shell
    }

    pub(crate) fn terminal(&self) -> Option<&Entity<TerminalView>> {
        self.terminal.as_ref().map(|(t, _)| t)
    }

    /// A review comment that waits for Fix it or Dismiss: Fix it sends the note in the box.
    fn fix_takes_note(&self) -> bool {
        self.task.as_ref().is_some_and(|t| {
            let t = &t.view.task;
            t.kind == TaskKind::TriageComment && t.status == TaskStatus::Blocked
        })
    }

    /// Shows the reply box and puts the cursor in it.
    pub fn focus_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.reply_draft().is_some() {
            self.open_note(window, cx);
        } else if let Some(pr) = self.ask_pr() {
            remote::ask(&pr, None, "key", window, cx);
        } else if self.fix_takes_note() {
            self.open_note(window, cx);
        } else if let Some(why) = self.no_reply() {
            self.status = Some(why);
            cx.notify();
        } else if let DetailTarget::Task(_) = self.target {
            self.tab = TASK_TAB_SESSION;
            let input = self.reply_input(window, cx);
            input.update(cx, |s, cx| s.focus(window, cx));
            cx.notify();
        }
    }

    /// Text is typed here that closing the pane would lose.
    pub(crate) fn has_typed(&self, cx: &gpui::App) -> bool {
        self.desc_edit.is_some()
            || self.title_edit.is_some()
            || (self.reply.iter().chain(&self.answers.boxes)).any(|i| typed::filled(i, cx))
            || self.signoff.has_text(cx)
            || self.post.iter().any(|p| p.edited(cx))
            || self.thread_reply.iter().any(|r| r.has_text(cx))
    }

    #[cfg(test)]
    pub(crate) fn reply_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.send_reply(window, cx);
    }

    #[cfg(test)]
    pub(crate) fn set_merge_waits(&mut self, why: &str, cx: &mut Context<Self>) {
        self.task.as_mut().unwrap().merge_waits = Some(why.into());
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn show_threads(&mut self, pr: pabrica_core::PrDetail, cx: &mut Context<Self>) {
        self.pr_snap = Some(pr.snapshot.clone());
        self.pr = Some(pr);
        self.set_tab(ROW_TAB_PR, cx);
    }

    #[cfg(test)]
    pub(crate) fn thread_here(&self) -> Option<usize> {
        self.thread_at_cursor()
    }

    #[cfg(test)]
    pub(crate) fn replies_to(&self) -> Option<&str> {
        Some(self.thread_reply.as_ref()?.thread())
    }

    #[cfg(test)]
    pub(crate) fn reload_now(&mut self, cx: &mut Context<Self>) {
        self.load(cx);
    }

    #[cfg(test)]
    pub(crate) fn type_reply(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.reply_input(window, cx);
        input.update(cx, |i, cx| i.set_value(text.to_owned(), window, cx));
    }

    /// The lines under the pane: what was done, and what failed.
    #[cfg(test)]
    pub(crate) fn messages(&self) -> (Option<String>, Option<String>) {
        (self.status.clone(), self.error.clone())
    }

    #[cfg(test)]
    pub(crate) fn type_thread_reply(&mut self, text: &str, w: &mut Window, cx: &mut Context<Self>) {
        self.open_thread_reply("T1".into(), w, cx);
        let input = self.thread_reply.as_ref().map(|r| r.input.clone()).unwrap();
        input.update(cx, |i, cx| i.set_value(text.to_owned(), w, cx));
    }

    #[cfg(test)]
    pub(crate) fn typed_thread_reply(&self, cx: &gpui::App) -> Option<String> {
        let r = self.thread_reply.as_ref()?;
        Some(r.input.read(cx).value().to_string())
    }

    #[cfg(test)]
    pub(crate) fn say_done(
        &mut self,
        cmds: Vec<Command>,
        done: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.run(cmds, done, cx);
    }

    #[cfg(test)]
    pub(crate) fn status_text(&self) -> Option<String> {
        self.status.clone()
    }

    #[cfg(test)]
    pub(crate) fn typed_reply(&self, cx: &gpui::App) -> String {
        (self.reply.as_ref()).map_or(String::new(), |i| i.read(cx).value().to_string())
    }

    fn reply_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        if let Some(i) = &self.reply {
            return i.clone();
        }
        let input = cx.new(|cx| TextareaState::new(window, cx).placeholder("Reply to the agent"));
        crate::unsaved::watch_text(&input, self.on_this("a reply to the agent"), cx);
        self.relisten = true;
        self.reply = Some(input.clone());
        input
    }

    /// On a Human review the note goes with Send back.
    pub(super) fn sends_back(&self) -> bool {
        let task = self.task.as_ref().map(|t| &t.view.task);
        self.can_send_back && task.is_some_and(|t| t.kind == TaskKind::HumanReview && t.is_open())
    }

    /// Why a note on this task would reach no agent, or `None` when one gets it.
    pub(super) fn no_reply(&self) -> Option<String> {
        let t = self.task.as_ref()?;
        let task = &t.view.task;
        if self.sends_back() {
            return None;
        }
        if task.status == TaskStatus::Closed
            && let Err(e) = pabrica_core::check_row_open(&t.row)
        {
            return Some(e.message);
        }
        if task.kind == TaskKind::HumanReview && task.is_open() {
            return Some("No agent works on this task, and the row has no Develop or Fix step to open again.".into());
        }
        let why = pabrica_core::check_reply(task).err()?.message;
        Some(why)
    }

    /// The PR to ask Claude about, on a task of mine that no agent works on.
    pub(super) fn ask_pr(&self) -> Option<EntityRef> {
        let t = self.task.as_ref()?;
        let kind = t.view.task.kind;
        (t.view.task.is_open()
            && matches!(
                kind,
                TaskKind::Mention | TaskKind::ReReview | TaskKind::Merge
            ))
        .then(|| t.row.pr.clone().map(EntityRef::Pr))?
    }

    fn send_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(input), DetailTarget::Task(id)) = (self.reply.clone(), self.target.clone())
        else {
            return;
        };
        let text = input.read(cx).value().trim().to_owned();
        if text.is_empty() || !self.agent_can_hear(cx) {
            return;
        }
        if self.reply_draft().is_some() && self.reply_sending() {
            self.error = Some("Your note was not sent, because the reply is being posted".into());
            return cx.notify();
        }
        if self.sends_back() {
            self.send_back_now(cx);
            return cx.emit(DetailEvent::FocusBoard);
        }
        if let Some(why) = self.no_reply() {
            self.error = Some(format!("Your note was not sent. {why}"));
            return cx.notify();
        }
        input.update(cx, |s, cx| s.clean(window, cx));
        self.run(vec![Command::TaskReply { id, text }], "Reply sent", cx);
        cx.emit(DetailEvent::FocusBoard);
    }

    /// Opens the description editor on the task's current text.
    fn edit_description(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = &self.task else { return };
        let text = t.view.task.body_md.clone();
        let input = cx.new(|cx| {
            let mut s = TextareaState::new(window, cx)
                .placeholder("Extra context for the agent, in markdown. Ctrl+Enter saves.");
            s.set_value(text, window, cx);
            s
        });
        crate::unsaved::watch_text(&input, self.on_this("a description"), cx);
        self.relisten = true;
        input.update(cx, |s, cx| s.focus(window, cx));
        self.desc_edit = Some(input);
        cx.notify();
    }

    /// Saves the description; a running agent is not interrupted, later sessions read it.
    fn save_description(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(input), DetailTarget::Task(id)) = (self.desc_edit.take(), self.target.clone())
        else {
            return;
        };
        let body_md = input.read(cx).value().trim().to_owned();
        let patch = pabrica_core::TaskPatch {
            body_md: Some(body_md),
            ..Default::default()
        };
        self.run(
            vec![Command::TaskUpdate { id, patch }],
            "Description saved",
            cx,
        );
        window.focus(&self.focus, cx);
    }

    /// Turns the row title into a text box.
    fn edit_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = &self.row else { return };
        let text = r.view.row.title.clone();
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Row title");
            s.set_value(text, window, cx);
            s
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => this.save_title(window, cx),
                InputEvent::Blur if crate::unsaved::asking(cx) => {}
                InputEvent::Blur => {
                    this.title_edit = None;
                    cx.notify();
                }
                _ => {}
            },
        );
        self._subs.push(sub);
        input.update(cx, |s, cx| s.focus(window, cx));
        crate::unsaved::watch_text(&input, "a row title", cx);
        self.title_edit = Some(input);
        cx.notify();
    }

    fn save_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(input), DetailTarget::Row(id)) = (self.title_edit.take(), self.target.clone())
        else {
            return;
        };
        let title = input.read(cx).value().trim().to_owned();
        if title.is_empty() || self.row.as_ref().is_some_and(|r| r.view.row.title == title) {
            window.focus(&self.focus, cx);
            return cx.notify();
        }
        let patch = pabrica_core::RowPatch {
            title: Some(title),
            ..Default::default()
        };
        self.run(vec![Command::RowUpdate { id, patch }], "Title saved", cx);
        window.focus(&self.focus, cx);
    }

    pub(crate) fn close_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (DetailTarget::Row(_), Some(row)) = (&self.target, &self.row) else {
            return;
        };
        let pane = cx.entity().downgrade();
        confirm_close_row(&row.view, window, cx, move |cmd, cx| {
            let _ = pane.update(cx, |p, cx| p.run(vec![cmd], "Row closed", cx));
        });
    }

    /// `f` or the Files button: the row's files in an app tab, with the whole window.
    pub(crate) fn open_files(&mut self, cx: &mut Context<Self>) {
        if let DetailTarget::Row(row) = &self.target {
            let title = self.heading().1.unwrap_or_else(|| row.0.clone());
            cx.emit(DetailEvent::OpenFiles {
                row: row.clone(),
                title,
            });
        }
    }

    /// `g x`: every link in what the pane has loaded, the links of a work item, and the checks,
    /// specs, screenshots, tasks and dated events, to pick by key.
    fn pick_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.pickable(cx);
        crate::link_picker::open(items, window, cx);
    }

    pub(crate) fn pickable(&self, cx: &Context<Self>) -> Vec<crate::link_picker::Item> {
        use crate::link_picker::{Item, links_in};
        let mut md: Vec<&str> = Vec::new();
        if let Some(t) = &self.task {
            md.push(&t.view.task.body_md);
        }
        if let Some(r) = &self.row {
            md.push(&r.view.row.body_md);
        }
        if let Some(p) = &self.pr {
            md.push(&p.body_md);
            md.extend(p.comments.iter().map(|c| c.body_md.as_str()));
            let threads = p.threads.iter().flat_map(|t| &t.comments);
            md.extend(threads.map(|c| c.body_md.as_str()));
        }
        if let Some(w) = &self.wi {
            md.extend([w.description_md.as_str(), w.acceptance_md.as_str()]);
            md.extend(w.comments.iter().map(|c| c.body_md.as_str()));
        }
        let mut items: Vec<Item> = Vec::new();
        if let Some(w) = &self.wi {
            let me = cx.entity().downgrade();
            for l in &w.links {
                let label = format!("{}: {}", l.name, l.url);
                items.push(match remote::link_target(l) {
                    Some(t) => {
                        let me = me.clone();
                        Item {
                            label,
                            does: std::rc::Rc::new(move |_, cx| {
                                let _ = me.update(cx, |p, cx| p.open(t.clone(), cx));
                            }),
                        }
                    }
                    None => Item::url(label, l.url.clone()),
                });
            }
        }
        for (label, url) in md.into_iter().flat_map(links_in) {
            if !items.iter().any(|i| i.label.ends_with(&url)) {
                items.push(Item::url(format!("{label}  {url}"), url));
            }
        }
        let row_pr = self.row.as_ref().and_then(|r| r.view.pr.as_ref());
        let snap = self.pr.as_ref().map(|p| &p.snapshot).or(row_pr);
        if let Some(url) = snap.and_then(crate::board::nav::branch_url) {
            items.push(Item::url("Branch on GitHub", url));
        }
        for c in self.pr.iter().flat_map(|p| &p.checks) {
            if let Some(url) = &c.url {
                items.push(Item::url(format!("Check: {}", c.name), url.clone()));
            }
        }
        if let Some(r) = &self.row {
            for t in &r.view.tasks {
                let (me, id) = (cx.entity().downgrade(), t.task.id.clone());
                items.push(Item {
                    label: format!("Task: {}", t.task.title),
                    does: std::rc::Rc::new(move |_, cx| {
                        let to = DetailTarget::Task(id.clone());
                        let _ = me.update(cx, |p, cx| p.open(to, cx));
                    }),
                });
            }
            for e in timeline::row_timeline(r, &self.sessions, self.pr.as_ref()) {
                if let Some(url) = e.url {
                    items.push(Item::url(format!("Timeline: {}", e.text), url));
                }
            }
        }
        items.extend(self.spec_items(cx));
        let of_task = self.task.iter().flat_map(|t| &t.artifacts);
        let of_row = self.row.iter().flat_map(|r| &r.artifacts);
        let artifacts: Vec<_> = of_task.chain(of_row).cloned().collect();
        for (label, path) in verify::shots(&artifacts) {
            let does = move |_: &mut Window, cx: &mut gpui::App| {
                crate::webview::open_image(&path, cx);
            };
            items.push(Item {
                label,
                does: std::rc::Rc::new(does),
            });
        }
        items
    }

    /// `a` and `b`: the task's main and send-back buttons, by its kind. On a Signoff, `b`
    /// rejects the first decision still waiting, with a note.
    fn decide(&mut self, yes: bool, window: &mut Window, cx: &mut Context<Self>) {
        use pabrica_core::BlockReason;
        if std::mem::take(&mut self.left_box) {
            let said =
                "You just left a text box, so nothing was sent. Press the key again if you mean it";
            self.status = Some(said.into());
            return cx.notify();
        }
        if self.decide_reply(yes, cx) {
            return;
        }
        let Some(t) = &self.task else { return };
        let task = &t.view.task;
        if task.status == TaskStatus::Closed {
            return;
        }
        // A note that goes out has a check of its own, on its text.
        let buttons = match task.kind {
            TaskKind::HumanReview => yes || !self.has_note(cx),
            TaskKind::Plan => task.block == Some(BlockReason::PlanReview) && !self.has_note(cx),
            TaskKind::TriageComment => {
                task.status == TaskStatus::Blocked
                    && task.block != Some(BlockReason::ReplyDraft)
                    && !(yes && self.has_note(cx))
            }
            _ => false,
        };
        if buttons && !self.buttons_shown(cx) {
            return;
        }
        let Some(t) = &self.task else { return };
        let task = &t.view.task;
        match task.kind {
            TaskKind::HumanReview if yes => self.approve(cx),
            TaskKind::HumanReview => self.send_back(cx),
            TaskKind::Signoff if yes => self.approve_all(window, cx),
            TaskKind::Signoff => {
                if let Some(id) = self.first_decision()
                    && self.decision_shown(&id, cx)
                {
                    self.start_reject(id, window, cx);
                }
            }
            TaskKind::Plan if task.block == Some(BlockReason::PlanReview) => self.triage(yes, cx),
            _ if task.block == Some(BlockReason::WorkItemDraft) && yes => {
                self.write_wi_draft(true, cx)
            }
            _ if task.block == Some(BlockReason::WorkItemDraft) => {
                self.send_wi_draft_back(window, cx)
            }
            _ if task.block == Some(BlockReason::ReplyDraft) && yes => self.triage(true, cx),
            _ if task.block == Some(BlockReason::ReplyDraft) => self.discard_draft(window, cx),
            TaskKind::TriageComment if task.status == TaskStatus::Blocked => self.triage(yes, cx),
            _ => {}
        }
    }

    /// Before `a` or `b` presses one of the task's buttons: false when they were not in view.
    fn buttons_shown(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.task.as_ref().map(|t| buttons_id(&t.view.task)) else {
            return false;
        };
        self.seen(
            &id,
            Some(0),
            "Look at the task, then press the key again",
            cx,
        )
    }

    /// Shift+M: merges a Merge task's PR. The engine asks first, showing the PR (`app.confirm`).
    fn merge_by_key(&mut self, cx: &mut Context<Self>) {
        let Some(t) = &self.task else { return };
        if t.view.task.kind == TaskKind::Merge && t.view.task.status != TaskStatus::Closed {
            self.merge(cx);
        }
    }

    /// Shift+C: reopens a closed task, as its Reopen button does.
    fn reopen(&mut self, cx: &mut Context<Self>) {
        let Some(t) = &self.task else { return };
        if t.view.task.status != TaskStatus::Closed {
            return;
        }
        let id = t.view.task.id.clone();
        self.run(vec![Command::TaskReopen { id, note: None }], "Reopened", cx);
    }

    /// `z o` / `z c`: unfolds or folds every bot comment, as a click on each does.
    fn fold_bots(&mut self, open: bool, cx: &mut Context<Self>) {
        if !open {
            self.open_bot_comments.clear();
        } else {
            let pr = self.pr.iter().flat_map(|p| &p.comments);
            let wi = self.wi.iter().flat_map(|w| &w.comments);
            let bots = pr.chain(wi).filter(|c| c.is_bot).map(|c| c.id.clone());
            self.open_bot_comments.extend(bots);
        }
        cx.notify();
    }

    /// `e`: the row title or the task description, as a click on it does.
    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.edit_thread_reply(window, cx) {
            return;
        }
        match self.target {
            DetailTarget::Row(_) => self.edit_title(window, cx),
            DetailTarget::Task(_) if self.reply_draft().is_some() => self.edit_draft(window, cx),
            DetailTarget::Task(_) => {
                self.tab = 0;
                self.edit_description(window, cx)
            }
            _ => {}
        }
    }

    /// Esc in a text box: back to the pane so its keys work. A description saves, as Todo's editor
    /// does; a reply or answer keeps its draft; a title edit is dropped, as on blur.
    fn leave_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.contains_focused(window, cx) {
            return cx.propagate();
        }
        if (self.desc_edit.as_ref()).is_some_and(|i| i.focus_handle(cx).is_focused(window)) {
            return self.save_description(window, cx);
        }
        self.left_box = !self.focus.is_focused(window);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn cancel_description(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.desc_edit = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn close_task(&mut self, cx: &mut Context<Self>) {
        if self.discard_wi_draft(cx) {
            return;
        }
        // Closing a Signoff accepts what waits in it, and only Approve shows that first.
        if self.signoff_unknown(cx) {
            return;
        }
        if self.is_open_signoff() && !self.undecided().is_empty() {
            self.status = Some("Decisions wait here. Approve or reject them to close it.".into());
            return cx.notify();
        }
        let task = self.task.as_ref().map(|t| &t.view.task);
        if task.is_some_and(crate::board::nav::closing_approves) {
            self.status =
                Some("Closing this approves it. Use the Approve button to do that.".into());
            return cx.notify();
        }
        let closed = pabrica_core::TaskStatus::Closed;
        let asked =
            (self.task.as_ref()).and_then(|t| crate::board::nav::closes_mine(&t.view, closed));
        let Some(asked) = asked else {
            return self.close_task_now(cx);
        };
        let (me, target, id) = (cx.weak_entity(), self.target.clone(), cx.entity_id());
        let close = move |_: &mut Window, cx: &mut gpui::App| {
            let _ = me.update(cx, |p, cx| {
                if p.target == target {
                    p.close_task_now(cx)
                }
            });
        };
        cx.defer(move |cx| {
            cx.with_window(id, |w, cx| ask::closes_mine(asked, w, cx, close));
        });
    }

    fn close_task_now(&mut self, cx: &mut Context<Self>) {
        if let Some(t) = &self.task {
            let id = t.view.task.id.clone();
            self.run(
                vec![Command::TaskClose {
                    id,
                    resolution: Resolution::Done,
                    note: None,
                }],
                "Closed",
                cx,
            );
            // Nothing left to do here once it is closed.
            cx.emit(DetailEvent::Close);
        }
    }

    /// `s`: starts the task when it waits on me, as the Start button does.
    fn start_task(&mut self, cx: &mut Context<Self>) {
        let Some(t) = &self.task else { return };
        let task = &t.view.task;
        if task.is_assigned_to_me() && task.status == pabrica_core::TaskStatus::Waiting {
            let id = task.id.clone();
            self.run(vec![Command::TaskStart { id }], "Started", cx);
        } else {
            self.status = Some("You can only start a waiting task that is assigned to you".into());
            cx.notify();
        }
    }

    /// Human review and Signoff: close it, then mark a draft PR ready.
    fn approve(&mut self, cx: &mut Context<Self>) {
        if self.signoff_unknown(cx) {
            return;
        }
        let Some(t) = &self.task else { return };
        let mut cmds = vec![Command::TaskClose {
            id: t.view.task.id.clone(),
            resolution: Resolution::Done,
            note: None,
        }];
        let said = match t.row.pr.clone() {
            Some(pr) => {
                cmds.push(Command::PrMarkReady { pr });
                "Approved. The PR is ready for review"
            }
            None => "Approved",
        };
        self.run(cmds, said, cx);
    }

    /// The row header's YOLO chip, like the board's (U9).
    fn toggle_yolo(&mut self, cx: &mut Context<Self>) {
        let Some(cmd) = self.row.as_ref().and_then(|r| yolo_toggle(&r.view.row)) else {
            return;
        };
        let on = matches!(&cmd, Command::RowUpdate { patch, .. } if patch.yolo == Some(true));
        let msg = if on {
            "YOLO on: agents decide for you until the Signoff"
        } else {
            "YOLO off"
        };
        self.run(vec![cmd], msg, cx);
    }

    /// Human review: reopen the row's develop or fix task with the note from the reply box.
    fn send_back(&mut self, cx: &mut Context<Self>) {
        if self.has_note(cx) && !self.text_shown(cx) {
            return;
        }
        self.send_back_now(cx);
    }

    fn send_back_now(&mut self, cx: &mut Context<Self>) {
        let Some(t) = &self.task else { return };
        let row = t.row.id.clone();
        let note = self.take_note(cx);
        let engine = self.engine.clone();
        let mine = note.clone();
        let work = async move {
            let tasks = match engine.call(Command::RowGet { id: row }).await {
                Ok(Reply::Row(r)) => r.view.tasks,
                other => return Err(describe(other)),
            };
            let develop = (tasks.into_iter().rev())
                .find(|t| sent_back_to(&t.task))
                .ok_or("This row has no develop or fix task to send back")?;
            let id = develop.task.id;
            let sent = engine.call(Command::TaskReopen { id, note }).await;
            sent.map(|_| ()).map_err(|e| e.to_string())
        };
        let work = async move { work.await.map_err(|e| with_typed(e, mine)) };
        self.run_work(work, None, "Sent back", cx);
    }

    /// Merge task "Not yet": snooze it; the engine keeps it out of the queue until then.
    fn snooze(&mut self, s: snooze::Snooze, cx: &mut Context<Self>) {
        let Some(t) = &self.task else { return };
        let until = s.until(chrono::Local::now());
        let cmd = Command::TaskSnooze {
            id: t.view.task.id.clone(),
            until,
        };
        self.run(vec![cmd], "Snoozed", cx);
    }

    /// A task whose agent failed: try it again, the reply box as a note; `fresh` starts over.
    fn retry(&mut self, fresh: bool, cx: &mut Context<Self>) {
        let Some(t) = &self.task else { return };
        if !matches!(
            t.view.task.block,
            Some(pabrica_core::BlockReason::AgentFailed { .. })
        ) {
            return;
        }
        let id = t.view.task.id.clone();
        if !self.agent_can_hear(cx) || self.has_note(cx) && !self.text_shown(cx) {
            return;
        }
        let cmd = Command::TaskRetry {
            id,
            note: self.take_note(cx),
            fresh,
        };
        self.run(
            vec![cmd],
            if fresh {
                "Starting over"
            } else {
                "Trying again"
            },
            cx,
        );
    }

    /// My call on a comment, a plan or a drafted reply. Post reply sends its own box; the others
    /// take the reply box as a note, when the engine passes one on.
    fn triage(&mut self, fix: bool, cx: &mut Context<Self>) {
        let Some(t) = &self.task else { return };
        let id = t.view.task.id.clone();
        let kind = t.view.task.kind;
        let plan = kind == TaskKind::Plan;
        let draft = t.view.task.block == Some(pabrica_core::BlockReason::ReplyDraft);
        let msg = match (plan, fix) {
            // The pane says it is posted once the host confirms it.
            _ if draft && fix => "",
            _ if draft => "Draft discarded",
            (true, true) => "Plan approved",
            (true, false) => "Sent back to the agent",
            (false, true) => "Sent to an agent to fix",
            (false, false) => "Dismissed",
        };
        let takes_note = match kind {
            _ if draft => false,
            TaskKind::Plan => true,
            _ => fix,
        };
        let posting = t.view.task.reply_on_its_way();
        if draft && (posting || self.draft_swapped(cx) || fix && self.edit_unread(cx)) {
            return;
        }
        let goes_out = draft && fix || takes_note && self.has_note(cx);
        if !self.agent_can_hear(cx) || goes_out && !self.text_shown(cx) {
            return;
        }
        // A discarded draft goes. One that is sent is kept until the host confirms it.
        self.post.take_if(|_| draft && !fix);
        let note = match &self.post {
            Some(p) if draft => {
                let text = p.input.read(cx).value().trim().to_owned();
                if text.is_empty() {
                    self.error = Some("Write the reply first, or press Discard".into());
                    return cx.notify();
                }
                Some(text)
            }
            // Not drawn yet, so I have not read it.
            None if draft && fix => return,
            _ if takes_note => self.take_note(cx),
            _ => None,
        };
        self.run(vec![Command::TaskTriage { id, fix, note }], msg, cx);
    }

    /// `task.assign` from the Assignee menu: an agent, me, or `None` to let pabrica pick.
    pub(super) fn set_row_agent(
        &mut self,
        agent: Option<pabrica_core::AgentId>,
        cx: &mut Context<Self>,
    ) {
        let Some(r) = &self.row else { return };
        let patch = pabrica_core::RowPatch {
            agent: Some(agent),
            ..Default::default()
        };
        self.run(
            vec![Command::RowUpdate {
                id: r.view.row.id.clone(),
                patch,
            }],
            "Row agent set",
            cx,
        );
    }

    fn assign(&mut self, agent: Option<pabrica_core::AgentId>, cx: &mut Context<Self>) {
        let Some(t) = &self.task else { return };
        let cmd = Command::TaskAssign {
            id: t.view.task.id.clone(),
            agent,
        };
        self.run(vec![cmd], "Assigned", cx);
    }

    /// Merge task: merge the PR. The engine closes the task when the merge lands.
    fn merge(&mut self, cx: &mut Context<Self>) {
        let Some(t) = &self.task else { return };
        let Some(pr) = t.row.pr.clone() else {
            self.error = Some("This row has no PR".into());
            cx.notify();
            return;
        };
        if self.merging.as_ref() == Some(&pr) {
            return;
        }
        self.merging = Some(pr.clone());
        let cmd = Command::PrMerge {
            pr,
            method: pabrica_core::MergeMethod::Squash,
        };
        self.run(vec![cmd], "Merged", cx);
    }
}

fn describe(r: Result<Reply, EngineError>) -> String {
    match r {
        Ok(other) => format!("Unexpected reply: {other:?}"),
        Err(e) => e.message,
    }
}

const TYPED: &str = "What you typed: ";

/// A failure, with the text of mine that its box no longer has.
fn with_typed(error: String, mine: Option<String>) -> String {
    match mine {
        Some(t) => format!("{error}\n{TYPED}{t}"),
        None => error,
    }
}

/// The step a Human review sends back to.
fn sent_back_to(task: &pabrica_core::Task) -> bool {
    matches!(task.kind, TaskKind::Develop | TaskKind::Fix)
}

/// The text of mine a command takes out of its box.
fn typed_text(cmd: &Command) -> Option<String> {
    match cmd {
        Command::TaskReply { text, .. } => Some(text.clone()),
        Command::DecisionReview { note, .. }
        | Command::TaskRetry { note, .. }
        | Command::TaskTriage { note, .. } => note.clone(),
        Command::TaskUpdate { patch, .. } => patch.body_md.clone(),
        Command::RowUpdate { patch, .. } => patch.title.clone(),
        _ => None,
    }
}

/// The key of `action` in the key style in use.
pub(crate) fn key_of(action: &dyn gpui::Action, cx: &gpui::App) -> String {
    let key = crate::keymap::ActiveKeys::get(cx).label(action);
    let key = key.unwrap_or_default();
    // As on the other chips: a plain letter is a capital, and Shift is spelled out.
    match key.chars().next() {
        Some(c) if key.len() == 1 && c.is_ascii_uppercase() => format!("Shift+{c}"),
        _ if key.len() == 1 => key.to_uppercase(),
        _ => key,
    }
}

/// The key chip of Send back, Reject and Dismiss, whose key vim style moves.
fn back_hint(cx: &gpui::App) -> impl IntoElement + use<> {
    crate::keymap::key_hint(&key_of(&k::SendBack, cx))
}

/// A failure with no place left in `pane`, which may be closed: a message in the window, so it is
/// not missed.
fn say_failed(pane: gpui::EntityId, what: &str, error: &str, cx: &mut gpui::App) {
    use gpui_component::{WindowExt as _, notification::Notification};
    let text = format!("{what}: {error}");
    #[cfg(test)]
    left_tests::SAID.with(|s| s.borrow_mut().push(text.clone()));
    let mut show = Some(Notification::error(text).autohide(false));
    let mut push = |window: &mut Window, cx: &mut gpui::App| {
        if let Some(n) = show.take() {
            window.push_notification(n, cx)
        }
    };
    if cx.with_window(pane, &mut push).is_none()
        && let Some(w) = cx.windows().first()
    {
        let _ = w.update(cx, |_, window, cx| push(window, cx));
    }
}

impl Render for DetailPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.away = false;
        self.forget_drawn();
        if self.opening.is_none() && std::mem::take(&mut self.due) {
            self.load(cx);
        }
        // A thread's place is known once this frame has painted.
        if self.want_thread.is_some() && self.pr.is_some() {
            cx.defer_in(window, Self::go_to_wanted);
        }
        self.heads.clear();
        self.thread_here = self.thread_at_cursor();
        self.thread_marks.clear();
        self.task_marks.clear();
        if self.to_waiting && self.row.is_some() {
            cx.defer_in(window, Self::go_to_waiting);
        }
        let theme = cx.theme().clone();
        let reply = match self.target {
            // Loaded first, so "Not saved" can name the task.
            DetailTarget::Task(_) if self.task.is_some() => {
                self.answer_boxes(window, cx);
                Some(self.reply_input(window, cx))
            }
            _ => None,
        };
        self.sync_post(window, cx);
        self.sync_typed(window, cx);
        let session_footer = (matches!(self.target, DetailTarget::Task(_))
            && self.tab == TASK_TAB_SESSION)
            .then(|| views::session_footer(self, reply.clone(), cx));
        self.chars.begin(cx);
        let body = match &self.target {
            DetailTarget::Task(_) => views::task_body(self, reply, cx).into_any_element(),
            DetailTarget::Row(_) => views::row_body(self, cx).into_any_element(),
            DetailTarget::Pr(_) => remote::pr_body(self, cx).into_any_element(),
            DetailTarget::WorkItem(_) => remote::wi_body(self, cx).into_any_element(),
        };
        let mut footer = v_flex().px_3().gap_1();
        if let Some(e) = &self.error {
            footer = footer.child(div().text_xs().text_color(theme.danger).child(e.clone()));
        }
        if let Some(s) = &self.status {
            footer = footer.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(s.clone()),
            );
        }
        let terminal_tab = match self.target {
            DetailTarget::Task(_) => self.tab == TASK_TAB_TERMINAL,
            DetailTarget::Row(_) => self.tab == ROW_TAB_TERMINAL,
            _ => false,
        };
        // A terminal sizes itself to its slot, so it must not sit in a scroll view.
        let (caret_mode, again) = self.chars.end(self.focus.is_focused(window), cx);
        if again {
            cx.notify();
        }
        let body = if terminal_tab && self.terminal.is_some() {
            div()
                .id("detail-body")
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(body)
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .child(crate::hover_scroll::hover_scroll(
                    "detail-body",
                    &self.body_scroll,
                    div().relative().p_3().child(body).when(
                        !caret_mode && self.cursor.moved,
                        |d| {
                            d.child(self.cursor.band(
                                window.line_height(),
                                self.focus.is_focused(window),
                                cx,
                            ))
                        },
                    ),
                ))
                .into_any_element()
        };
        let layout = panel::panels(cx);
        let w = layout.width(Side::Detail, f32::from(window.viewport_size().width));
        let pane =
            crate::reading_cursor::on_moves(v_flex().id("detail-pane"), cx, Self::move_cursor);
        let pane = crate::reading_cursor::on_sections(pane, cx, Self::jump_section);
        let pane = more_keys::bind(pane, cx);
        let keyed = self.focus.contains_focused(window, cx);
        let pane = pane
            .relative()
            .track_focus(&self.focus)
            // A click in the pane gives it the keys, so j and k move its cursor.
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.focus.contains_focused(window, cx) {
                        window.focus(&this.focus, cx);
                    }
                }),
            )
            .key_context(if self.chars.visual.is_some() {
                "Detail Visual"
            } else {
                "Detail"
            })
            .map(|pane| {
                let this = cx.entity().downgrade();
                caret::on_motions(pane, move |m, _, cx| {
                    let _ = this.update(cx, |this, cx| this.move_caret(m, cx));
                })
            })
            .on_action(cx.listener(|this, _: &caret::VisualChar, _, cx| {
                this.toggle_visual(caret::Visual::Char, cx)
            }))
            .on_action(cx.listener(|this, _: &caret::VisualLine, _, cx| {
                this.toggle_visual(caret::Visual::Line, cx)
            }))
            .on_action(cx.listener(|this, _: &caret::Yank, _, cx| this.yank(cx)))
            .on_action(cx.listener(|this, _: &caret::LeaveVisual, _, cx| {
                this.chars.visual = None;
                cx.notify();
            }))
            .on_action(
                cx.listener(|this, _: &k::OpenInBrowser, _, cx| this.open_in_browser(false, cx)),
            )
            .on_action(
                cx.listener(|this, _: &k::OpenInSystemBrowser, _, cx| {
                    this.open_in_browser(true, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &k::OpenHere, _, cx| this.open_here(cx)))
            .on_action(cx.listener(|this, _: &k::Refresh, _, cx| this.refresh_remote(cx)))
            .on_action(cx.listener(|this, _: &k::NextTab, _, cx| this.step_tab(true, cx)))
            .on_action(cx.listener(|this, _: &k::PrevTab, _, cx| this.step_tab(false, cx)))
            .on_action(cx.listener(|this, _: &k::OpenShell, w, cx| this.open_shell(w, cx)))
            .on_action(
                cx.listener(|this, _: &k::Allow, _, cx| this.answer_permission_by_key(true, cx)),
            )
            .on_action(
                cx.listener(|this, _: &k::Deny, _, cx| this.answer_permission_by_key(false, cx)),
            )
            .on_action(cx.listener(|this, _: &k::FocusReply, w, cx| this.focus_reply(w, cx)))
            .on_action(cx.listener(|this, _: &k::CloseTask, _, cx| this.close_task(cx)))
            .on_action(cx.listener(|this, _: &k::HandBack, w, cx| {
                if this.mine() {
                    this.hand_back(cx);
                    w.focus(&this.focus, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &k::StartTask, _, cx| this.start_task(cx)))
            .on_action(cx.listener(|this, _: &k::TryAgain, _, cx| this.retry(false, cx)))
            .on_action(cx.listener(|this, _: &k::StartOver, _, cx| {
                if !this.run_again(cx) {
                    this.retry(true, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &k::LeaveInput, w, cx| this.leave_input(w, cx)))
            .on_action(cx.listener(|this, _: &k::Edit, w, cx| this.edit(w, cx)))
            .on_action(cx.listener(|this, _: &k::Files, _, cx| this.open_files(cx)))
            .on_action(cx.listener(|this, _: &k::Links, w, cx| this.pick_link(w, cx)))
            .on_action(cx.listener(|this, _: &k::Approve, w, cx| this.decide(true, w, cx)))
            .on_action(cx.listener(|this, _: &k::SendBack, w, cx| this.decide(false, w, cx)))
            .on_action(cx.listener(|this, _: &k::Merge, _, cx| this.merge_by_key(cx)))
            .on_action(cx.listener(|this, _: &k::Reopen, _, cx| this.reopen(cx)))
            .on_action(cx.listener(|this, _: &k::OpenFolds, _, cx| this.fold_bots(true, cx)))
            .on_action(cx.listener(|this, _: &k::CloseFolds, _, cx| this.fold_bots(false, cx)))
            .on_action(cx.listener(|this, _: &k::ReplyThread, w, cx| this.reply_thread(w, cx)))
            .on_action(cx.listener(|this, _: &k::NextThread, w, cx| this.step_thread(true, w, cx)))
            .on_action(cx.listener(|this, _: &k::PrevThread, w, cx| this.step_thread(false, w, cx)))
            .on_action(cx.listener(|_, _: &k::Close, window, cx| {
                // In the big view, Esc goes back to the side first.
                if panel::panels(cx).detail.modal {
                    panel::toggle_modal(window, cx);
                } else {
                    cx.emit(DetailEvent::Close)
                }
            }))
            .h_full()
            .overflow_hidden()
            .bg(theme.background)
            .child(crate::toast::keep_clear())
            .child(views::header(self, cx))
            .child(views::tab_bar(self, cx))
            .child(body)
            .children(session_footer)
            .child(footer.pb_2())
            .child(crate::theme::focus_ring(keyed, cx));
        if self.fill {
            return pane.size_full();
        }
        if layout.detail.modal {
            return pane.flex_1().min_w(px(0.0));
        }
        let pane = pane
            // Pinned, it narrows before the board does; see the layout notes in docs/specs/board.md.
            .w(px(w))
            .min_w(px(DETAIL_MIN_W))
            .flex_shrink(if layout.detail.pinned { 1. } else { 0. })
            .border_l_1()
            .border_color(theme.border)
            .child(panel::handle(Side::Detail, cx));
        panel::on_resize(pane, Side::Detail)
    }
}

/// How a PR chip should read at a glance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChipTone {
    Good,
    Bad,
    Busy,
    Plain,
}

/// The YOLO flip for a feature or bug row; other rows take no YOLO.
fn yolo_toggle(row: &pabrica_core::Row) -> Option<Command> {
    row.kind.takes_yolo().then(|| Command::RowUpdate {
        id: row.id.clone(),
        patch: pabrica_core::RowPatch {
            yolo: Some(!row.yolo),
            ..Default::default()
        },
    })
}

/// Asks before closing a row, naming any agent the close would stop; OK hands `row.close` to `send`.
pub(crate) fn confirm_close_row(
    row: &pabrica_core::RowView,
    window: &mut Window,
    cx: &mut gpui::App,
    send: impl Fn(Command, &mut gpui::App) + 'static,
) {
    use gpui_component::WindowExt as _;
    let working: Vec<String> = row
        .tasks
        .iter()
        .filter(|t| crate::board::nav::agent_working(t))
        .map(|t| t.assignee_name.clone().unwrap_or_else(|| "an agent".into()))
        .collect();
    let mut description = if working.is_empty() {
        "Nothing works on its open tasks after that. You can reopen it from the graveyard."
            .to_owned()
    } else {
        format!(
            "This stops {}, and nothing works on its open tasks after that.",
            working.join(", ")
        )
    };
    let closed = pabrica_core::TaskStatus::Closed;
    for (title, again) in
        (row.tasks.iter()).filter_map(|t| crate::board::nav::closes_mine(t, closed))
    {
        description.push_str(&format!(" {title} too. {again}"));
    }
    let (id, send) = (row.row.id.clone(), std::rc::Rc::new(send));
    let label = format!("Closed row {}", crate::undo::quoted(&row.row.title));
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (id, send, label) = (id.clone(), send.clone(), label.clone());
        let buttons = vec![
            Answer::cancel("row-close-cancel"),
            Answer::new("row-close-ok", "Close row", 'y', move |window, cx| {
                send(Command::RowClose { id: id.clone() }, cx);
                let (send, id) = (send.clone(), id.clone());
                crate::undo::push(
                    label.clone(),
                    move |cx| send(Command::RowReopen { id }, cx),
                    cx,
                );
                window.close_dialog(cx);
            })
            .danger(),
        ];
        let alert = alert
            .title("Close this row?")
            .description(description.clone());
        ask::answers(alert, buttons)
    });
}

#[cfg(test)]
impl DetailPane {
    pub(crate) fn cursor_y(&self) -> f32 {
        self.cursor.y
    }

    pub(crate) fn chars(&self) -> &caret::TextCursor {
        &self.chars
    }

    pub(crate) fn caret(&self) -> Option<(caret::Caret, bool)> {
        let at = self.chars.at.clone()?;
        Some((at, self.chars.visual.is_some()))
    }

    /// Shows `d` as if the engine had served it; the fake engine has no PRs to give.
    #[cfg(test)]
    pub(crate) fn show_pr(&mut self, d: PrDetail, cx: &mut Context<Self>) {
        self.pr_snap = Some(d.snapshot.clone());
        self.pr = Some(d);
        cx.notify();
    }

    /// The open review threads drawn, as (thread index, content y).
    #[cfg(test)]
    pub(crate) fn open_thread_ys(&self) -> Vec<(usize, f32)> {
        self.thread_ys()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_core::{Row, RowKind, RowState};

    fn row(kind: RowKind, yolo: bool) -> Row {
        Row {
            id: RowId::from("row_1"),
            kind,
            title: "t".into(),
            body_md: String::new(),
            state: RowState::Open,
            rank: 1,
            hold: false,
            yolo,
            parent: None,
            depends_on: vec![],
            repo: None,
            branch: None,
            pr: None,
            work_item: None,
            agent: None,
            created_at: chrono::Utc::now(),
            closed_at: None,
            seq: 0,
        }
    }

    #[test]
    fn the_row_pane_yolo_chip_flips_feature_and_bug_rows_only() {
        let flip = |kind, on| match yolo_toggle(&row(kind, on)) {
            Some(Command::RowUpdate { patch, .. }) => patch.yolo,
            _ => None,
        };
        assert_eq!(flip(RowKind::Feature, false), Some(true));
        assert_eq!(flip(RowKind::Bug, true), Some(false));
        assert_eq!(flip(RowKind::PrReview, false), None);
        assert_eq!(flip(RowKind::Personal, false), None);
    }

    /// Waits for the fake engine, on its own thread: it answers in order.
    fn settle(engine: &EngineHandle, cx: &mut gpui::VisualTestContext) {
        for _ in 0..10 {
            cx.run_until_parked();
            engine.call_blocking(Command::AgentList).unwrap();
        }
        cx.run_until_parked();
    }

    #[test]
    fn an_answer_for_what_i_left_does_not_show_on_what_i_opened_next() {
        let run = std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(|| {
                let state = pabrica_core::fixtures::FakeState::sample();
                let task = |i: usize| DetailTarget::Task(state.tasks[i].id.clone());
                let (a, b) = (task(0), task(1));
                let snap = state.prs[0].clone();
                let prs: Vec<_> = state.prs.iter().map(|p| p.pr.clone()).collect();
                let engine = pabrica_core::fixtures::FakeEngine::start_with(state);
                let mut app = gpui::TestAppContext::single();
                app.update(gpui_component::init);
                let mut pane = None;
                let (_, cx) = app.add_window_view(|window, cx| {
                    let p = cx.new(|cx| DetailPane::new(engine.clone(), a.clone(), cx));
                    pane = Some(p.clone());
                    gpui_component::Root::new(p, window, cx)
                });
                let pane = pane.unwrap();
                settle(&engine, cx);
                let gone = Command::TaskGet {
                    id: "no_such_task".into(),
                };
                for (cmd, fails) in [
                    (
                        Command::BoardGet {
                            filter: Default::default(),
                        },
                        false,
                    ),
                    (gone, true),
                ] {
                    pane.update(cx, |p, cx| {
                        p.open(a.clone(), cx);
                        p.run(vec![cmd.clone()], "Merged", cx);
                        p.open(b.clone(), cx);
                    });
                    settle(&engine, cx);
                    pane.read_with(cx, |p, _| {
                        assert_eq!((&p.status, &p.error), (&None, &None), "fails: {fails}");
                    });
                    let said = cx.update(|window, cx| {
                        use gpui_component::WindowExt as _;
                        window.notifications(cx).len()
                    });
                    assert_eq!(said, usize::from(fails), "a failure is not lost");
                    // Still on it: it shows.
                    pane.update(cx, |p, cx| p.run(vec![cmd], "Merged", cx));
                    settle(&engine, cx);
                    pane.read_with(cx, |p, _| {
                        assert_eq!((p.status.is_some(), p.error.is_some()), (!fails, fails));
                    });
                }

                // A slow read of the first task never fills the second one's pane.
                pane.update(cx, |p, cx| {
                    p.open(a.clone(), cx);
                    p.target = b.clone();
                });
                settle(&engine, cx);
                pane.read_with(cx, |p, _| {
                    assert!(p.task.is_none(), "the first task's detail")
                });

                // A reply sent on one PR leaves the reply I write on the next one alone.
                let pr = |i: usize| DetailTarget::Pr(prs[i].clone());
                pane.update(cx, |p, cx| p.open(pr(0), cx));
                settle(&engine, cx);
                pane.update_in(cx, |p, window, cx| {
                    let detail = serde_json::json!({ "snapshot": snap, "author": "", "body_md": "",
                        "checks": [], "threads": [], "comments": [] });
                    p.pr = Some(serde_json::from_value(detail).unwrap());
                    p.open_thread_reply("T1".into(), window, cx);
                    p.thread_reply.as_mut().unwrap().draft = Some("Done.".into());
                    p.send_thread_reply(cx);
                    p.open(pr(1), cx);
                    p.open_thread_reply("T2".into(), window, cx);
                });
                settle(&engine, cx);
                pane.read_with(cx, |p, _| {
                    let r = p.thread_reply.as_ref().expect("my text is still there");
                    assert!(r.error.is_none(), "the first reply's failure");
                    assert_eq!(p.status, None);
                });
            })
            .unwrap();
        run.join().unwrap();
    }

    /// Every sample task's pane, overview and session tab, drawn on a 768 KB stack. A debug
    /// build's 1 MB main thread overflowed here once: `task_actions` alone took 640 KB.
    #[test]
    fn every_task_pane_draws_on_a_small_stack() {
        let run = std::thread::Builder::new()
            .stack_size(768 * 1024)
            .spawn(|| {
                let state = pabrica_core::fixtures::FakeState::sample();
                let ids: Vec<TaskId> = state.tasks.iter().map(|t| t.id.clone()).collect();
                let engine = pabrica_core::fixtures::FakeEngine::start_with(state);
                let mut app = gpui::TestAppContext::single();
                app.update(gpui_component::init);
                for id in ids {
                    let Ok(Reply::Task(detail)) =
                        engine.call_blocking(Command::TaskGet { id: id.clone() })
                    else {
                        panic!("no detail for {id}");
                    };
                    let engine = engine.clone();
                    let (pane, cx) = app.add_window_view(|_, cx| {
                        DetailPane::new(engine, DetailTarget::Task(id), cx)
                    });
                    for tab in [0, TASK_TAB_SESSION] {
                        pane.update(cx, |p, _| {
                            p.task = Some((*detail).clone());
                            p.tab = tab;
                        });
                        let pane = pane.clone();
                        cx.draw(
                            gpui::point(px(0.), px(0.)),
                            gpui::size(px(900.), px(900.)),
                            |_, _| pane.into_element(),
                        );
                    }
                }
            })
            .unwrap();
        run.join().unwrap();
    }
}
