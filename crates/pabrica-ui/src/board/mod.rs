//! The board: rows as lanes, tasks as cards in four status columns. Owned by stream S11.

mod keys;
pub(crate) mod nav;
mod new_row;
mod new_task;
mod view;

pub(crate) use view::{status_bar, yolo_chip, yolo_key};

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::{
    AppContext, Context, Entity, FocusHandle, Focusable, IntoElement, ListAlignment, ListState,
    ParentElement, Render, ScrollHandle, Styled, Subscription, Task, Window, px,
};
use gpui_component::WindowExt;
use gpui_component::input::{InputEvent, InputState};
use pabrica_core::{
    Activity, Agent, BoardCounts, BoardFilter, BoardSnapshot, BranchUpdate, Command, EngineError,
    EngineHandle, Event, NewRow, Reply, RepoId, Resolution, RowId, RowKind, RowPatch, RowView,
    TaskId, TaskPatch, TaskStatus, TaskView, Topics,
};

use crate::ask::{self, Answer};
use crate::detail::{DetailEvent, DetailPane, DetailTarget, ROW_TAB_WI, SessionTabs};
use crate::keymap::Jump;
use nav::{Chip, Column, Dir, Grid, Sel, column_widths, scroll_to_show};

pub struct BoardView {
    engine: EngineHandle,
    filter: BoardFilter,
    snapshot: Option<BoardSnapshot>,
    /// Rows each quick filter chip would show on its own.
    chip_counts: [usize; 7],
    /// Counts over the whole board, for the "1/3" in column headers while a filter is on.
    totals: Option<BoardCounts>,
    error: Option<String>,
    status: Option<String>,
    sel: Option<Sel>,
    /// What was selected when it left the board, and what is selected in its place.
    gone: Option<(Sel, Option<Sel>)>,
    expanded: HashSet<RowId>,
    /// Virtualised lanes: only rows in view are laid out (acceptance 9).
    lanes: ListState,
    /// The selection moved: the next draw brings it into view.
    cursor_moved: bool,
    /// How wide the board was drawn last.
    drawn_w: gpui::Pixels,
    /// Sideways scroll of the grid when its columns do not fit.
    hscroll: ScrollHandle,
    agents: Vec<Agent>,
    detail: Option<Entity<DetailPane>>,
    /// Panes with text half typed, closed by another panel.
    aside: Vec<Entity<DetailPane>>,
    /// The kind a quick-added row gets without a `kind:` prefix.
    new_row_kind: RowKind,
    #[cfg(test)]
    form: Option<gpui::WeakEntity<new_row::NewRowForm>>,
    /// Hears the form that is open.
    _form_sub: Option<Subscription>,
    /// Repos from config, for the new-row form, and the one picked there.
    repos: Vec<RepoId>,
    /// Each repo's `origin` URL, so a pasted link picks its repo.
    repo_remotes: Vec<(RepoId, Option<String>)>,
    new_row_repo: Option<RepoId>,
    /// The pipelines in use (config over built-ins), for the new-row Start choices.
    pipelines: pabrica_core::PipelineTemplates,
    /// Repos by use, most used first, to sort the new-row repo list.
    repo_ranking: Vec<RepoId>,
    search: Option<Entity<InputState>>,
    /// Saved filter text to put in the search box on the next render.
    restore_text: Option<String>,
    save_filter: Option<Task<()>>,
    focus: FocusHandle,
    /// Take keyboard focus on the next render.
    refocus: bool,
    /// The board had the keys at the last render: its cursor shows full, not dimmed.
    pub(crate) keyed: bool,
    /// Background work the engine reports, and whether a `board.get` is in flight.
    activities: Vec<Activity>,
    /// When I last pressed Refresh: the sync after that says what it does.
    asked: Option<Instant>,
    /// The toolbar has no room for its long labels.
    pub(super) narrow: bool,
    fetching: bool,
    /// When the busy line's work began; it shows only after `nav::BUSY_DELAY`.
    busy_since: Option<Instant>,
    /// The last move by key; the next one waits for it.
    moves: Task<()>,
    /// A row is being dragged: every lane shows as one line so rows are easy to reorder.
    pub(super) dragging_row: bool,
    /// A row just created: selected and scrolled into view once a snapshot holds it.
    reveal_row: Option<RowId>,
    /// Index of the first graveyard (closed) row in the snapshot, when shown.
    pub(super) graveyard_at: Option<usize>,
    /// Each task's column at the last refresh, to spot cards that moved.
    columns: HashMap<TaskId, Column>,
    /// Cards sliding into a new column, by task.
    pub(super) slides: HashMap<TaskId, Slide>,
    slide_seq: u64,
    _subs: Vec<Subscription>,
    _watch: Task<()>,
}

/// How long a card takes to slide into its new column: slow enough to follow by eye.
pub(super) const SLIDE: Duration = Duration::from_millis(650);

/// A card moving between columns; `seq` gives each move its own animation id.
#[derive(Clone, Copy)]
pub(super) struct Slide {
    pub from: Column,
    pub to: Column,
    pub seq: u64,
    pub at: Instant,
}

/// The board opened its detail pane.
pub struct DetailOpened;

impl gpui::EventEmitter<DetailOpened> for BoardView {}

/// The open pane asked for its row's files, which open in an app tab.
pub struct OpenFiles {
    pub row: RowId,
    pub title: String,
}

impl gpui::EventEmitter<OpenFiles> for BoardView {}

/// Go to the tab where my Claude of this task runs.
pub struct ShowSession(pub TaskId);

impl gpui::EventEmitter<ShowSession> for BoardView {}

impl Focusable for BoardView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Calls `cmds` in order, up to the first error.
async fn call_all(engine: &EngineHandle, cmds: Vec<Command>) -> Result<(), EngineError> {
    for cmd in cmds {
        engine.call(cmd).await?;
    }
    Ok(())
}

fn swap_commands(patches: Vec<(TaskId, TaskPatch)>) -> Vec<Command> {
    (patches.into_iter())
        .map(|(id, patch)| Command::TaskUpdate { id, patch })
        .collect()
}

/// A form that closes with nothing typed in it is not kept, so no quit asks about its link.
fn drop_empty(id: &str, form: &Entity<new_row::NewRowForm>, cx: &mut gpui::App) {
    if !form.read(cx).has_text(cx) {
        crate::kept::sent(id, cx);
    }
}

impl BoardView {
    pub fn new(engine: EngineHandle, cx: &mut Context<Self>) -> Self {
        keys::bind(cx);
        let events = engine.subscribe(Topics::board());
        let watch = cx.spawn(async move |this, cx| {
            while let Ok(ev) = events.recv_async().await {
                if let Event::Activity { activities } = ev {
                    let gone = this.update(cx, |this, cx| {
                        this.activities = activities;
                        this.busy_changed(cx);
                    });
                    if gone.is_err() {
                        break;
                    }
                    continue;
                }
                // Coalesce a burst of events into one refetch, as the spec's 100 ms debounce.
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                while events.try_recv().is_ok() {}
                if this.update(cx, |this, cx| this.fetch(true, cx)).is_err() {
                    break;
                }
            }
        });
        let mut view = Self {
            engine,
            filter: BoardFilter::default(),
            snapshot: None,
            chip_counts: [0; 7],
            totals: None,
            error: None,
            status: None,
            sel: None,
            gone: None,
            expanded: HashSet::new(),
            dragging_row: false,
            keyed: false,
            reveal_row: None,
            graveyard_at: None,
            columns: HashMap::new(),
            slides: HashMap::new(),
            slide_seq: 0,
            lanes: ListState::new(0, ListAlignment::Top, px(400.0)),
            cursor_moved: false,
            drawn_w: px(0.),
            hscroll: ScrollHandle::new(),
            agents: Vec::new(),
            detail: None,
            aside: Vec::new(),
            new_row_kind: RowKind::Feature,
            #[cfg(test)]
            form: None,
            _form_sub: None,
            repos: Vec::new(),
            repo_remotes: Vec::new(),
            new_row_repo: None,
            pipelines: pabrica_core::default_pipelines(),
            repo_ranking: Vec::new(),
            search: None,
            restore_text: None,
            save_filter: None,
            focus: cx.focus_handle(),
            refocus: true,
            activities: Vec::new(),
            asked: None,
            narrow: false,
            fetching: false,
            busy_since: None,
            moves: Task::ready(()),
            _subs: Vec::new(),
            _watch: watch,
        };
        view.load_saved_filter(cx);
        view.refresh(cx);
        view.load_agents(cx);
        view
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.fetch(false, cx);
    }

    /// Refetches the board; `animate` slides cards that changed column (engine events only).
    fn fetch(&mut self, animate: bool, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        let filter = self.filter.clone();
        let base = nav::without_chips(&filter);
        let totals = nav::totals_filter(&filter);
        self.fetching = true;
        self.busy_changed(cx);
        cx.spawn(async move |this, cx| {
            let result = engine.call(Command::BoardGet { filter }).await;
            let all = engine.call(Command::BoardGet { filter: totals }).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(Reply::Board(a)) = &all {
                    this.chip_counts = nav::chip_counts(&a.rows, &base);
                    this.totals = Some(a.counts.clone());
                }
                this.fetching = false;
                this.busy_changed(cx);
                match result {
                    Ok(Reply::Board(mut b)) => {
                        this.graveyard_at = nav::graveyard_last(&mut b.rows);
                        let columns = nav::task_columns(&b);
                        this.slides.retain(|_, s| s.at.elapsed() < SLIDE);
                        if animate {
                            for (id, from, to) in nav::column_moves(&this.columns, &columns) {
                                this.slide_seq += 1;
                                let slide = Slide {
                                    from,
                                    to,
                                    seq: this.slide_seq,
                                    at: Instant::now(),
                                };
                                this.slides.insert(id, slide);
                            }
                        }
                        this.columns = columns;
                        let shows = this.keep_place(&Grid::build(&b, &this.expanded));
                        this.sync_lanes(b.rows.len());
                        this.snapshot = Some(b);
                        if shows {
                            this.show_selected(cx);
                        }
                        this.error = None;
                        this.reveal_new_row(cx);
                    }
                    Ok(other) => this.error = Some(format!("Unexpected reply: {other:?}")),
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Starts or stops the busy clock, and redraws once the line is due so short work never flickers.
    fn busy_changed(&mut self, cx: &mut Context<Self>) {
        let busy = self.fetching || !self.activities.is_empty();
        match (busy, self.busy_since) {
            (true, None) => {
                self.busy_since = Some(Instant::now());
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(nav::BUSY_DELAY).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
            }
            (false, Some(_)) => {
                self.busy_since = None;
                cx.notify();
            }
            _ => cx.notify(),
        }
    }

    /// The busy line, once the work has run long enough to show, and whether its words show
    /// too. A sync nobody asked for runs nearly all the time, so it is only the spinner.
    pub(crate) fn busy_line(&self) -> Option<(String, bool)> {
        let since = self.busy_since?.elapsed();
        let asked = (self.asked).is_some_and(|t| t.elapsed() < Duration::from_secs(60));
        let all: Vec<_> = self.activities.iter().collect();
        let work: Vec<_> = (all.iter().copied())
            .filter(|a| asked || !a.key.starts_with("poll:"))
            .collect();
        match nav::busy_text(&work, false, since) {
            Some(text) => Some((text, true)),
            None if all.is_empty() => Some((nav::busy_text(&all, self.fetching, since)?, true)),
            None => Some((nav::busy_text(&all, self.fetching, since)?, false)),
        }
    }

    /// Keeps the lane list in step with the snapshot without losing the scroll position.
    fn sync_lanes(&mut self, count: usize) {
        let old = self.lanes.item_count();
        if old == count {
            self.lanes.remeasure_items(0..count);
        } else {
            self.lanes.splice(0..old, count);
        }
    }

    /// Selects and scrolls to the row waiting in `reveal_row`, once the snapshot has it.
    fn reveal_new_row(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.reveal_row.take() {
            if self.row_index(&id).is_some() {
                self.select(Sel::Row(id), cx);
            } else {
                self.reveal_row = Some(id);
            }
        }
    }

    /// Selects and scrolls to a row made elsewhere, such as from Ask Claude.
    pub(crate) fn reveal(&mut self, id: RowId, cx: &mut Context<Self>) {
        self.reveal_row = Some(id);
        self.reveal_new_row(cx);
    }

    /// Creates a row, then selects it and scrolls it into view.
    /// The form keeps its text when no row was made.
    fn create_row(
        &mut self,
        row: NewRow,
        (id, form): (String, Entity<new_row::NewRowForm>),
        cx: &mut Context<Self>,
    ) {
        crate::kept::sent(&id, cx);
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let result = engine.call(Command::RowCreate(row)).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(reply) => {
                        this.error = None;
                        this.status = Some("Row added".into());
                        if let Reply::Created { id } = reply {
                            this.reveal_row = Some(RowId(id));
                            // The refetch from the engine's event may have landed first.
                            this.reveal_new_row(cx);
                        }
                        this.load_repo_ranking(cx);
                    }
                    Err(e) => {
                        crate::kept::keep_refused(&id, &form, cx);
                        this.error = Some(e.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Scrolls lane `ix` so its `card`th card is in view. Card heights are estimated, since
    /// lanes off screen are not measured.
    fn reveal_card(&self, ix: usize, card: usize) {
        const CARD_H: f32 = 76.0;
        let view = self.lanes.viewport_bounds();
        let top = card as f32 * CARD_H;
        if let Some(b) = self.lanes.bounds_for_item(ix) {
            let card_top = b.top() + px(top);
            if card_top >= view.top() && card_top + px(CARD_H) <= view.bottom() {
                return;
            }
        }
        let offset = (top - f32::from(view.size.height) / 3.0).max(0.0);
        self.lanes.scroll_to(gpui::ListOffset {
            item_ix: ix,
            offset_in_item: px(offset),
        });
    }

    /// Goes in the selected card. The heights above are guesses, so once it is drawn, the lanes
    /// scroll until it shows.
    fn cursor_mark(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let me = cx.entity().downgrade();
        gpui::canvas(
            move |b, _, cx| {
                // The list is in use while it draws.
                cx.defer(move |cx| {
                    let _ = me.update(cx, |this, cx| this.show_cursor(b, cx));
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }

    /// Another width wraps the cards at other places, so the selected one can leave the view.
    fn width_mark(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let me = cx.entity().downgrade();
        gpui::canvas(
            move |b, _, cx| {
                cx.defer(move |cx| {
                    let _ = me.update(cx, |this, cx| {
                        if std::mem::replace(&mut this.drawn_w, b.size.width) != b.size.width {
                            this.show_selected(cx);
                        }
                    });
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }

    #[cfg(test)]
    pub(crate) fn selected_lane(&self) -> Option<usize> {
        Some(self.grid()?.place(self.sel.as_ref()?)?.0)
    }

    #[cfg(test)]
    pub(crate) fn filter_text_for_test(&mut self, text: &str, cx: &mut Context<Self>) {
        self.filter.text = (!text.is_empty()).then(|| text.to_owned());
        self.filter_changed(cx);
    }

    /// Keeps the selection for a new board. When its row has left, the row that took its place is
    /// next. When the row is back (undo, or a cleared filter), so is the selection. True on a jump.
    fn keep_place(&mut self, new: &Grid) -> bool {
        if let Some((old, stand_in)) = self.gone.take()
            && self.sel == stand_in
        {
            if new.row_ix(&old).is_some() {
                self.sel = new.normalize(Some(&old));
                // "Row closed" is no longer so.
                self.status = None;
                return true;
            }
            self.gone = Some((old, stand_in));
        }
        let Some(sel) = self.sel.clone().filter(|s| new.row_ix(s).is_none()) else {
            self.sel = new.normalize(self.sel.as_ref());
            if let Some((_, stand_in)) = &mut self.gone {
                *stand_in = self.sel.clone();
            }
            return false;
        };
        let was = self.grid().and_then(|g| g.row_ix(&sel)).unwrap_or(0);
        self.sel = new.row_at(was);
        let old = self.gone.take().map_or(sel, |(old, _)| old);
        self.gone = Some((old, self.sel.clone()));
        true
    }

    fn show_selected(&mut self, cx: &mut Context<Self>) {
        let at = self.sel.as_ref().and_then(|s| self.grid()?.place(s));
        if let Some((ix, card)) = at {
            self.reveal_card(ix, card);
            self.cursor_moved = true;
            cx.notify();
        }
    }

    fn show_cursor(&mut self, b: gpui::Bounds<gpui::Pixels>, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.cursor_moved) {
            return;
        }
        let view = self.lanes.viewport_bounds();
        let by = if b.top() < view.top() || b.size.height > view.size.height {
            b.top() - view.top()
        } else {
            (b.bottom() - view.bottom()).max(px(0.))
        };
        if by != px(0.) {
            self.lanes.scroll_by(by);
            cx.notify();
        }
    }

    /// Scrolls the grid sideways so grid column `col` is in view.
    fn reveal_column(&self, col: usize, scale: f32) {
        let view_w = f32::from(self.hscroll.bounds().size.width);
        // Column minimums are in rems, so they grow with the text.
        let widths = column_widths(view_w / scale).map(|w| w * scale);
        let start: f32 = widths[..col].iter().sum();
        let offset = self.hscroll.offset();
        let x = scroll_to_show(f32::from(offset.x), view_w, start, start + widths[col]);
        self.hscroll.set_offset(gpui::point(px(x), offset.y));
    }

    fn row_index(&self, id: &RowId) -> Option<usize> {
        self.snapshot
            .as_ref()?
            .rows
            .iter()
            .position(|r| &r.row.id == id)
    }

    /// Fetches which repos rows use most, for the new-row repo list.
    fn load_repo_ranking(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(Reply::RepoRanking(ranking)) = engine.call(Command::AppRepoRanking).await {
                let _ = this.update(cx, |this, _| this.repo_ranking = ranking);
            }
        })
        .detach();
    }

    /// Reads the repos for the new-row form from config, and the saved filter unless you filtered already.
    fn load_saved_filter(&mut self, cx: &mut Context<Self>) {
        self.load_repo_ranking(cx);
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let Ok(Reply::Config(config)) = engine.call(Command::ConfigGet).await else {
                return;
            };
            let repos = nav::config_repos(&config);
            let remotes = nav::config_repo_remotes(&config);
            let saved = match engine.call(Command::AppBoardFilter).await {
                Ok(Reply::BoardFilter(f)) => f,
                _ => BoardFilter::default(),
            };
            let _ = this.update(cx, |this, cx| {
                this.new_row_repo = nav::config_default_repo(&config, &repos);
                this.pipelines = nav::config_pipelines(&config);
                this.repos = repos;
                this.repo_remotes = remotes;
                if this.filter.is_empty() && !saved.is_empty() {
                    this.restore_text = saved.text.clone();
                    this.filter = saved;
                    this.refresh(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Refetches, then saves the filter in the store once typing pauses (not in `config.yaml`).
    fn filter_changed(&mut self, cx: &mut Context<Self>) {
        self.refresh(cx);
        let engine = self.engine.clone();
        let filter = self.filter.clone();
        self.save_filter = Some(cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let _ = engine.call(Command::AppBoardFilterSet { filter }).await;
        }));
    }

    fn load_agents(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(Reply::Agents(a)) = engine.call(Command::AgentList).await {
                let _ = this.update(cx, |this, _| this.agents = a);
            }
        })
        .detach();
    }

    /// Sends commands in order and reports the first error; the engine's events trigger the refetch.
    fn send(&mut self, cmds: Vec<Command>, done: impl Into<String>, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        let done = done.into();
        cx.spawn(async move |this, cx| {
            let result = call_all(&engine, cmds).await;
            let _ = this.update(cx, |this, cx| this.sent(result, done, cx));
        })
        .detach();
    }

    fn sent(&mut self, result: Result<(), EngineError>, done: String, cx: &mut Context<Self>) {
        match result {
            Err(e) => self.error = Some(e.to_string()),
            Ok(()) => {
                self.error = None;
                self.status = Some(done);
            }
        }
        cx.notify();
    }

    /// Sends the move `plan` works out from the engine's own board, once earlier moves are done:
    /// the board on screen is behind for 100 ms or more, so quick presses would repeat one move.
    fn send_move(
        &mut self,
        plan: impl FnOnce(&BoardSnapshot) -> Vec<Command> + 'static,
        done: &'static str,
        cx: &mut Context<Self>,
    ) {
        let engine = self.engine.clone();
        let filter = self.filter.clone();
        let earlier = std::mem::replace(&mut self.moves, Task::ready(()));
        self.moves = cx.spawn(async move |this, cx| {
            earlier.await;
            let result = match engine.call(Command::BoardGet { filter }).await {
                Ok(Reply::Board(b)) => match plan(&b) {
                    cmds if cmds.is_empty() => return,
                    cmds => call_all(&engine, cmds).await,
                },
                Ok(_) => return,
                Err(e) => Err(e),
            };
            let _ = this.update(cx, |this, cx| this.sent(result, done.into(), cx));
        });
    }

    fn grid(&self) -> Option<Grid> {
        self.snapshot
            .as_ref()
            .map(|s| Grid::build(s, &self.expanded))
    }

    fn row_view(&self, id: &RowId) -> Option<&RowView> {
        self.snapshot
            .as_ref()?
            .rows
            .iter()
            .find(|r| &r.row.id == id)
    }

    fn task_view(&self, id: &TaskId) -> Option<(&RowView, &TaskView)> {
        self.snapshot
            .as_ref()?
            .rows
            .iter()
            .find_map(|r| r.tasks.iter().find(|t| &t.task.id == id).map(|t| (r, t)))
    }

    /// A row or task as people say it: "R28 · Fix login".
    pub fn label_of(&self, e: &pabrica_core::EntityRef) -> Option<String> {
        match e {
            pabrica_core::EntityRef::Row(id) => self
                .row_view(id)
                .map(|r| format!("{} · {}", r.row.short_ref(), r.row.title)),
            pabrica_core::EntityRef::Task(id) => self
                .task_view(id)
                .map(|(_, t)| format!("{} · {}", t.task.short_ref(), t.task.title)),
            _ => None,
        }
    }

    /// For Ask Claude: the open detail pane's subject, else the selected card or row.
    pub fn context_entities(&self, cx: &gpui::App) -> Vec<pabrica_core::EntityRef> {
        if let Some(d) = &self.detail {
            return d.read(cx).context_entities();
        }
        let mut out = Vec::new();
        if let Some(t) = self.selected_task() {
            out.push(pabrica_core::EntityRef::Task(t));
        }
        if let Some(r) = self.selected_row() {
            if let Some(pr) = self.row_view(&r).and_then(|v| v.row.pr.clone()) {
                out.push(pabrica_core::EntityRef::Pr(pr));
            }
            out.push(pabrica_core::EntityRef::Row(r));
        }
        out
    }

    pub(crate) fn selected_row(&self) -> Option<RowId> {
        self.grid()?.row_of(self.sel.as_ref()?)
    }

    pub(crate) fn selected_task(&self) -> Option<TaskId> {
        match &self.sel {
            Some(Sel::Task(id)) => Some(id.clone()),
            _ => None,
        }
    }

    /// Selects the task, scrolls it into view and gives the board focus.
    /// Selects the row or task another page or the API opened, so the board shows where it is.
    pub fn select_entity(&mut self, e: &pabrica_core::EntityRef, cx: &mut Context<Self>) {
        match e {
            pabrica_core::EntityRef::Row(id) => self.select(Sel::Row(id.clone()), cx),
            pabrica_core::EntityRef::Task(id) => self.select(Sel::Task(id.clone()), cx),
            _ => {}
        }
    }

    /// The filter the board shows, for Ask Claude's view of the screen.
    pub fn filter(&self) -> &BoardFilter {
        &self.filter
    }

    pub fn jump_to_task(&mut self, id: TaskId, window: &mut Window, cx: &mut Context<Self>) {
        self.select(Sel::Task(id), cx);
        window.focus(&self.focus, cx);
    }

    pub(crate) fn select(&mut self, sel: Sel, cx: &mut Context<Self>) {
        if let Some(grid) = self.grid() {
            if let Some((ix, card)) = grid.place(&sel) {
                self.reveal_card(ix, card);
                self.cursor_moved = true;
            }
            if let Some(col) = grid.column(&sel) {
                self.reveal_column(col, crate::panel::text_scale(cx));
            }
        }
        self.sel = Some(sel);
        // An open pane follows the selection.
        if self.detail.is_some() {
            self.open_selected(cx);
        }
        cx.notify();
    }

    fn step(&mut self, dir: Dir, cx: &mut Context<Self>) {
        if let Some(next) = self.grid().and_then(|g| g.step(self.sel.as_ref(), dir)) {
            self.select(next, cx);
        }
    }

    /// Goes to the first or last row, or by half the rows in view.
    fn jump(&mut self, to: Jump, cx: &mut Context<Self>) {
        let Some(grid) = self.grid() else { return };
        let view = self.lanes.viewport_bounds();
        let shows = |i: &usize| {
            (self.lanes.bounds_for_item(*i))
                .is_some_and(|b| b.top() < view.bottom() && b.bottom() > view.top())
        };
        let half = ((0..grid.rows()).filter(shows).count() / 2).max(1);
        let at = self
            .sel
            .as_ref()
            .and_then(|s| grid.place(s))
            .map_or(0, |(ix, _)| ix);
        let to = match to {
            Jump::First => 0,
            Jump::Last => usize::MAX,
            Jump::HalfDown => at + half,
            Jump::HalfUp => at.saturating_sub(half),
        };
        if let Some(sel) = grid.row_at(to) {
            self.select(sel, cx);
        }
    }

    fn target_of(sel: &Sel) -> DetailTarget {
        match sel {
            Sel::Row(id) => DetailTarget::Row(id.clone()),
            Sel::Task(id) => DetailTarget::Task(id.clone()),
        }
    }

    /// Whether the pane already shows `sel`, so a click on it closes the pane.
    fn shows(open: Option<&DetailTarget>, sel: &Sel) -> bool {
        open == Some(&Self::target_of(sel))
    }

    /// A click on a row header or card opens it; a click on the one the pane shows closes the pane.
    pub(crate) fn click(&mut self, sel: Sel, cx: &mut Context<Self>) {
        let open = self.detail.as_ref().map(|d| d.read(cx).target().clone());
        if Self::shows(open.as_ref(), &sel) {
            self.close_detail(cx);
            return;
        }
        self.select(sel, cx);
        self.open_or_show_session(cx);
    }

    /// Opens the selected card. One whose Claude has a tab of its own leads there.
    fn open_or_show_session(&mut self, cx: &mut Context<Self>) {
        match self.selected_task().filter(|t| SessionTabs::has(t, cx)) {
            Some(task) => cx.emit(ShowSession(task)),
            None => self.open_selected(cx),
        }
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(sel) = self.sel.clone() {
            self.open_detail(Self::target_of(&sel), None, cx);
        }
    }

    /// `w`: the task that holds up the selected one, shown in the pane.
    pub(crate) fn open_waiting_for(&mut self, cx: &mut Context<Self>) {
        let task = self.selected_task().and_then(|id| {
            let (_, t) = self.task_view(&id)?;
            t.waiting_for.clone()
        });
        match task {
            Some(id) => self.show_task(id, cx),
            None => {
                self.status = Some("This card is not waiting for another task".into());
                cx.notify();
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn new_row_form_kind(&self, cx: &gpui::App) -> Option<RowKind> {
        Some(self.form.as_ref()?.upgrade()?.read(cx).kind)
    }

    /// The open New row form finds that `row` has its link.
    #[cfg(test)]
    pub(crate) fn link_is_on(&self, row: RowId, cx: &mut Context<Self>) {
        let form = self.form.as_ref().and_then(|f| f.upgrade()).unwrap();
        form.update(cx, |f, cx| f.found(row, cx));
    }

    /// `e`: `Try again` on the selected card.
    pub(crate) fn try_again_selected(&mut self, cx: &mut Context<Self>) {
        let failed = self.selected_task().filter(|id| {
            let block = self.task_view(id).map(|(_, t)| &t.task.block);
            matches!(
                block,
                Some(Some(pabrica_core::BlockReason::AgentFailed { .. }))
            )
        });
        if let Some(id) = failed {
            self.try_again(id, cx);
        }
    }

    #[cfg(test)]
    pub(crate) fn first_not_mine(&self) -> Option<TaskId> {
        let rows = self.snapshot.iter().flat_map(|s| &s.rows);
        let mut tasks = rows.flat_map(|r| &r.tasks);
        tasks
            .find(|t| t.session.is_none() && t.task.is_open())
            .map(|t| t.task.id.clone())
    }

    #[cfg(test)]
    pub(crate) fn first_queued(&self) -> Option<TaskId> {
        let rows = self.snapshot.iter().flat_map(|s| &s.rows);
        let mut tasks = rows.flat_map(|r| &r.tasks);
        tasks.find(|t| t.queue_paused).map(|t| t.task.id.clone())
    }

    /// `Resume` on a card that waits for the queue: it never pauses a queue that runs.
    pub(crate) fn resume_queue(&mut self, cx: &mut Context<Self>) {
        self.send(vec![Command::OrchestratorResume], "Queue resumed", cx);
    }

    pub(crate) fn resume_selected(&mut self, cx: &mut Context<Self>) {
        let task = self.selected_task();
        if task.is_some_and(|id| self.task_view(&id).is_some_and(|(_, t)| t.queue_paused)) {
            self.resume_queue(cx);
        }
    }

    pub(crate) fn try_again(&mut self, id: TaskId, cx: &mut Context<Self>) {
        let cmd = Command::TaskRetry {
            id,
            note: None,
            fresh: false,
        };
        self.send(vec![cmd], "Trying again", cx);
    }

    /// The session of mine that cards wait for, when there is only one. Its key then works from any card.
    fn only_mine(&self) -> Option<pabrica_core::SessionId> {
        let rows = self.snapshot.iter().flat_map(|s| &s.rows);
        let mut mine = rows
            .flat_map(|r| &r.tasks)
            .filter_map(|t| t.waits_on.as_ref()?.yours.as_ref());
        let first = mine.next()?;
        mine.all(|s| s == first).then(|| first.clone())
    }

    /// What the key hands back: the selected card's own session, or the one it waits for, when I have it.
    pub(crate) fn hands_back(&self) -> Option<pabrica_core::SessionId> {
        let on = self.selected_task().and_then(|id| {
            let (_, t) = self.task_view(&id)?;
            match nav::mine(t) {
                true => t.session.as_ref().map(|s| s.id.clone()),
                false => t.waits_on.as_ref()?.yours.clone(),
            }
        });
        on.or_else(|| self.only_mine())
    }

    fn hand_back(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.hands_back() {
            self.hand_back_session(id, cx);
        }
    }

    pub(crate) fn hand_back_session(
        &mut self,
        id: pabrica_core::SessionId,
        cx: &mut Context<Self>,
    ) {
        let cmd = Command::SessionHandBack { id };
        self.send(vec![cmd], "Handed back", cx);
    }

    pub(crate) fn show_task(&mut self, id: TaskId, cx: &mut Context<Self>) {
        self.select(Sel::Task(id), cx);
        self.open_or_show_session(cx);
    }

    /// Enter: opens the selection and moves the keys into its pane.
    fn open_selected_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_or_show_session(cx);
        if let Some(d) = &self.detail {
            window.focus(&d.focus_handle(cx), cx);
        }
    }

    pub(crate) fn open_detail(
        &mut self,
        target: DetailTarget,
        tab: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        // A pane where my Claude runs keeps its task. The shell gives it a tab once it is not here.
        let other = (self.detail.as_ref().map(|d| d.read(cx)))
            .is_some_and(|d| d.claude(cx).is_some() && d.target() != &target);
        match self.detail.as_ref().filter(|_| !other) {
            Some(d) => d.update(cx, |d, cx| {
                if d.target() != &target {
                    d.open(target, cx);
                }
            }),
            None => {
                let engine = self.engine.clone();
                let pane = cx.new(|cx| DetailPane::new(engine, target, cx));
                let sub = cx.subscribe(&pane, |this, pane, ev: &DetailEvent, cx| match ev {
                    // It has gone to a tab, which listens to it.
                    _ if this.detail.as_ref() != Some(&pane) => {}
                    DetailEvent::Close => this.close_detail(cx),
                    // A floating pane hides once focus goes back to the board.
                    DetailEvent::FocusBoard if !crate::panel::panels(cx).detail.pinned => {
                        this.close_detail(cx)
                    }
                    DetailEvent::FocusBoard => this.refocus = true,
                    DetailEvent::OpenFiles { row, title } => cx.emit(OpenFiles {
                        row: row.clone(),
                        title: title.clone(),
                    }),
                    DetailEvent::Open(target) => this.open_detail(target.clone(), None, cx),
                    DetailEvent::ShowSession(task) => cx.emit(ShowSession(task.clone())),
                });
                self._subs.push(sub);
                self.detail = Some(pane);
            }
        }
        // U8: the shell closes the chat and feed, so one right-side panel shows at a time.
        cx.emit(DetailOpened);
        if let (Some(tab), Some(d)) = (tab, &self.detail) {
            d.update(cx, |d, cx| d.set_tab(tab, cx));
        }
        cx.notify();
    }

    /// The open row's pane, for the shell to draw in the big modal.
    pub(crate) fn detail_pane(&self) -> Option<Entity<DetailPane>> {
        self.detail.clone()
    }

    pub fn has_detail(&self) -> bool {
        self.detail.is_some()
    }

    /// Closes the pane without taking focus, for another right-side panel opening (U8).
    pub(crate) fn drop_detail(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = self.detail.take() {
            if d.read(cx).has_typed(cx) {
                d.update(cx, |d, _| d.away = true);
                self.aside.push(d);
            }
            cx.notify();
        }
    }

    /// The pane goes on in a tab.
    pub(crate) fn give_away(&mut self, pane: &Entity<DetailPane>, cx: &mut Context<Self>) {
        self.aside.retain(|p| p != pane);
        if self.detail.as_ref() == Some(pane) {
            self.detail = None;
            cx.notify();
        }
    }

    /// The panel that closed the pane is gone: a half-typed one comes back.
    pub(crate) fn restore_detail(&mut self, cx: &mut Context<Self>) {
        if self.detail.is_none() {
            self.detail = self.aside.pop();
            cx.notify();
        }
    }

    pub(crate) fn close_detail(&mut self, cx: &mut Context<Self>) {
        self.detail = None;
        self.refocus = true;
        cx.notify();
    }

    fn with_detail(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut DetailPane, &mut Context<DetailPane>),
    ) {
        if let Some(d) = &self.detail {
            d.update(cx, f);
        }
    }

    // ---- Actions ----

    /// The new-row dialog, starting on the last kind and the default repo.
    fn open_new_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_new_row_with(self.new_row_kind, None, window, cx);
    }

    /// The new-row dialog on `kind`, with `link` in its Link box (a link pasted in search).
    pub fn new_row_from_link(
        &mut self,
        kind: RowKind,
        link: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_new_row_with(kind, Some(link), window, cx);
    }

    fn open_new_row_with(
        &mut self,
        kind: RowKind,
        link: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let repos = nav::rank_repos(&self.repos, &self.repo_ranking);
        let repo = self.new_row_repo.clone();
        let pipelines = self.pipelines.clone();
        let (remotes, engine) = (self.repo_remotes.clone(), self.engine.clone());
        let id = link.map_or("new row".to_owned(), |l| format!("new row from {l}"));
        let kept = crate::kept::waiting(&id, cx, |f: &new_row::NewRowForm| f.has_text(cx));
        let (id, kept) = kept.map_or((id, None), |(id, f)| (id, Some(f)));
        let form = match kept {
            Some(f) => {
                f.update(cx, |f, _| f.reopened(repos, remotes));
                f
            }
            None => cx.new(|cx| {
                let mut f =
                    new_row::NewRowForm::new(kind, repos, repo, remotes, engine, window, cx);
                if let Some(l) = link {
                    f.set_link(l, window, cx);
                }
                f
            }),
        };
        form.update(cx, |f, _| f.set_pipelines(pipelines));
        crate::kept::keep(&id, &form, cx);
        let form_id = id.clone();
        let sub = cx.subscribe_in(
            &form,
            window,
            move |this, form, ev: &new_row::NewRowEvent, window, cx| {
                match ev {
                    new_row::NewRowEvent::Create(row) => {
                        this.new_row_kind = row.kind;
                        this.create_row((**row).clone(), (id.clone(), form.clone()), cx);
                    }
                    new_row::NewRowEvent::ShowExisting { row, reopen } => {
                        if !form.read(cx).has_details(cx) {
                            crate::kept::sent(&id, cx);
                        }
                        if *reopen {
                            let id = row.clone();
                            this.send(vec![Command::RowReopen { id }], "Row reopened", cx);
                        }
                        this.open_row_tab(row.clone(), 0, cx);
                    }
                    new_row::NewRowEvent::Cancel => drop_empty(&id, form, cx),
                }
                window.close_dialog(cx);
                window.focus(&this.focus, cx);
            },
        );
        self._form_sub = Some(sub);
        #[cfg(test)]
        {
            self.form = Some(form.downgrade());
        }
        let board = self.focus.clone();
        let (rest, add) = (form.read(cx).rest.clone(), form.downgrade());
        let (closed, opened) = (form.clone(), form.clone());
        let leave = crate::kept::Leave::new(rest, move |_, cx| {
            let _ = add.update(cx, |f, cx| f.submit(cx));
        });
        window.open_dialog(cx, move |d, _, _| {
            let (board, enter) = (board.clone(), leave.clone());
            let (id, closed) = (form_id.clone(), closed.clone());
            let form = form.clone();
            d.w(px(560.0))
                .close_button(false)
                .p_0()
                // Esc closes the dialog itself; the keys go back to the board as Cancel's do.
                .on_close(move |_, window, cx| {
                    drop_empty(&id, &closed, cx);
                    window.focus(&board, cx)
                })
                .on_ok(move |_, window, cx| enter.enter(window, cx))
                .child(leave.around(gpui::div()).child(form))
        });
        opened.update(cx, |f, cx| f.focus_box(window, cx));
    }

    /// The form keeps its text when no task was made.
    fn create_task(
        &mut self,
        task: pabrica_core::NewTask,
        (id, form): (String, Entity<new_task::NewTaskForm>),
        cx: &mut Context<Self>,
    ) {
        crate::kept::sent(&id, cx);
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let result = engine.call(Command::TaskCreate(task)).await.map(|_| ());
            let _ = this.update(cx, |this, cx| {
                if result.is_err() {
                    crate::kept::keep_refused(&id, &form, cx);
                }
                this.sent(result, "Task added".into(), cx)
            });
        })
        .detach();
    }

    /// The new-task dialog for `row`.
    fn open_new_task(&mut self, row: RowId, window: &mut Window, cx: &mut Context<Self>) {
        let title = self
            .row_view(&row)
            .map_or(String::new(), |r| r.row.title.clone());
        let agents = self.agents.clone();
        let id = format!("new task on {row}");
        let kept = crate::kept::waiting(&id, cx, |f: &new_task::NewTaskForm| f.has_text(cx));
        let (id, kept) = kept.map_or((id, None), |(id, f)| (id, Some(f)));
        let form = match kept {
            Some(f) => f,
            None => cx.new(|cx| new_task::NewTaskForm::new(row, title, &agents, window, cx)),
        };
        crate::kept::keep(&id, &form, cx);
        let sub = cx.subscribe_in(
            &form,
            window,
            move |this, form, ev: &new_task::NewTaskEvent, window, cx| {
                if let new_task::NewTaskEvent::Create(t) = ev {
                    this.create_task((**t).clone(), (id.clone(), form.clone()), cx);
                }
                window.close_dialog(cx);
                window.focus(&this.focus, cx);
            },
        );
        self._form_sub = Some(sub);
        let opened = form.clone();
        let board = self.focus.clone();
        let (rest, add) = (form.read(cx).rest.clone(), form.downgrade());
        let leave = crate::kept::Leave::new(rest, move |_, cx| {
            let _ = add.update(cx, |f, cx| f.submit(cx));
        });
        window.open_dialog(cx, move |d, _, _| {
            let (board, enter) = (board.clone(), leave.clone());
            d.w(px(640.0))
                .close_button(false)
                .p_0()
                .on_close(move |_, window, cx| window.focus(&board, cx))
                .on_ok(move |_, window, cx| enter.enter(window, cx))
                .child(leave.around(gpui::div()).child(form.clone()))
        });
        opened.update(cx, |f, cx| f.focus_box(window, cx));
    }

    fn close_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected_task() else {
            return;
        };
        // What I approve and the button for it show in the pane only.
        if (self.task_view(&id)).is_some_and(|(_, t)| nav::closing_approves(&t.task)) {
            return self.open_selected_focused(window, cx);
        }
        let ends_row = self
            .task_view(&id)
            .is_some_and(|(r, _)| nav::closing_ends_row(r, &id));
        let mine = self
            .task_view(&id)
            .and_then(|(_, t)| nav::closes_mine(t, TaskStatus::Closed));
        let cmd = Command::TaskClose {
            id,
            resolution: Resolution::Done,
            note: None,
        };
        let board = cx.entity().downgrade();
        if !ends_row {
            let Some(asked) = mine else {
                return self.send(vec![cmd], "Task closed", cx);
            };
            return ask::closes_mine(asked, window, cx, move |_, cx| {
                let _ = board.update(cx, |b, cx| b.send(vec![cmd.clone()], "Task closed", cx));
            });
        }
        // The last open task: closing it closes the row too, so ask first.
        let row = "This is the row's last open task. Closing it closes the row; you can reopen it from the graveyard.";
        let description = match mine {
            Some((title, again)) => format!("{row} {title} too. {again}"),
            None => row.to_owned(),
        };
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (board, cmd) = (board.clone(), cmd.clone());
            let buttons = vec![
                Answer::cancel("last-task-cancel"),
                Answer::new(
                    "last-task-ok",
                    "Close task and row",
                    'y',
                    move |window, cx| {
                        let _ = board.update(cx, |b, cx| {
                            b.send(vec![cmd.clone()], "Task and row closed", cx)
                        });
                        window.close_dialog(cx);
                    },
                )
                .danger(),
            ];
            let alert = alert
                .title("Close the row too?")
                .description(description.clone());
            ask::answers(alert, buttons)
        });
    }

    fn reopen(&mut self, cx: &mut Context<Self>) {
        match self.sel.clone() {
            Some(Sel::Task(id)) => self.send(
                vec![Command::TaskReopen { id, note: None }],
                "Task reopened",
                cx,
            ),
            Some(Sel::Row(id)) if self.row_view(&id).is_some_and(|r| !r.row.is_open()) => {
                self.send(vec![Command::RowReopen { id }], "Row reopened", cx)
            }
            _ => {}
        }
    }

    fn start_task(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_task() else {
            return;
        };
        let mine = self.task_view(&id).is_some_and(|(_, t)| {
            t.task.is_assigned_to_me() && t.task.status == TaskStatus::Waiting
        });
        if mine {
            self.send(vec![Command::TaskStart { id }], "Started", cx);
        } else {
            self.status = Some("You can only start a waiting task that is assigned to you".into());
            cx.notify();
        }
    }

    fn reassign(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_task() else {
            return;
        };
        let Some((_, t)) = self.task_view(&id) else {
            return;
        };
        let Some(next) = nav::next_assignee(&self.agents, t.task.assignee.as_ref()) else {
            return;
        };
        let name = self
            .agents
            .iter()
            .find(|a| a.id == next)
            .map_or_else(|| next.0.clone(), |a| a.name.clone());
        let cmd = Command::TaskAssign {
            id,
            agent: Some(next),
        };
        self.send(vec![cmd], format!("Assigned to {name}"), cx);
    }

    /// A card dropped on a card: the same column reorders, another column moves it there.
    pub(crate) fn drop_on_card(
        &mut self,
        a: TaskId,
        b: TaskId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some((_, ta)), Some((_, tb))) = (self.task_view(&a), self.task_view(&b)) else {
            return;
        };
        let to = Column::of(tb);
        if Column::of(ta) == to {
            self.swap_tasks(a, b, cx);
        } else {
            self.drop_on_column(a, to, window, cx);
        }
    }

    /// A drag already put the card there: note its column so the refresh does not slide it.
    fn send_drag(&mut self, cmd: Command, col: Column, done: String, cx: &mut Context<Self>) {
        if let Command::TaskMove { id, .. } = &cmd {
            self.columns.insert(id.clone(), col);
        }
        self.send(vec![cmd], done, cx);
    }

    /// A card dropped on a column: `task.move` to its status, asking first if an agent is on it.
    pub(crate) fn drop_on_column(
        &mut self,
        id: TaskId,
        col: Column,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((row, t)) = self.task_view(&id) else {
            return;
        };
        let from = Column::of(t);
        let to = col.drop_status();
        if from == col {
            return;
        }
        if t.task.status == to {
            self.status = Some(format!(
                "Waiting and Available follow the task's dependencies, so it stays in {}",
                from.label()
            ));
            cx.notify();
            return;
        }
        let cmd = Command::TaskMove { id, to };
        let done = format!("Moved to {}", col.label());
        let (title, description) = if let Some(asked) = nav::closes_mine(t, to) {
            asked
        } else if nav::agent_working(t) {
            (
                format!(
                    "{} is working on this task",
                    t.assignee_name.as_deref().unwrap_or("An agent")
                ),
                format!("Move it to {} and stop the agent?", col.label()),
            )
        } else if let Some(left) = nav::pr_left_alone(t.task.kind, to, nav::marks_ready_next(row)) {
            (
                format!("Close {} without its button?", t.task.kind.label()),
                left.to_owned(),
            )
        } else {
            return self.send_drag(cmd, col, done, cx);
        };
        let board = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (board, cmd, done) = (board.clone(), cmd.clone(), done.clone());
            let buttons = vec![
                Answer::cancel("drag-cancel"),
                Answer::new("drag-move", "Move", 'y', move |window, cx| {
                    let (cmd, done) = (cmd.clone(), done.clone());
                    let _ = board.update(cx, |b, cx| b.send_drag(cmd, col, done, cx));
                    window.close_dialog(cx);
                })
                .primary(),
            ];
            let alert = alert.title(title.clone()).description(description.clone());
            ask::answers(alert, buttons)
        });
    }

    pub(crate) fn toggle_hold(
        &mut self,
        row: Option<RowId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = row.or_else(|| self.selected_row()) else {
            return;
        };
        let Some(hold) = self.row_view(&id).map(|r| !r.row.hold) else {
            return;
        };
        let patch = RowPatch {
            hold: Some(hold),
            ..Default::default()
        };
        if !hold {
            return self.send(vec![Command::RowUpdate { id, patch }], "Row released", cx);
        }
        let engine = self.engine.clone();
        cx.spawn_in(window, async move |this, cx| {
            let held = vec![Command::RowUpdate {
                id: id.clone(),
                patch,
            }];
            let result = call_all(&engine, held).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if result.is_ok() {
                    crate::running::ask(engine, Some(id), window, cx);
                }
                this.sent(result, "Row on hold".into(), cx);
            });
        })
        .detach();
    }

    /// YOLO on or off for a feature or bug row (U9): the one given, else the selected one.
    fn toggle_yolo(&mut self, row: Option<RowId>, cx: &mut Context<Self>) {
        let Some(id) = row.or_else(|| self.selected_row()) else {
            return;
        };
        let takes = self.row_view(&id).filter(|r| r.row.kind.takes_yolo());
        let Some(yolo) = takes.map(|r| !r.row.yolo) else {
            return;
        };
        let patch = RowPatch {
            yolo: Some(yolo),
            ..Default::default()
        };
        let msg = if yolo {
            "YOLO on: agents decide for you until the Signoff"
        } else {
            "YOLO off"
        };
        self.send(vec![Command::RowUpdate { id, patch }], msg, cx);
    }

    fn split(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.selected_row()
            && self
                .row_view(&id)
                .is_some_and(|r| r.row.kind == RowKind::Feature)
        {
            self.send(
                vec![Command::RowSplit { id }],
                "Split queued for the architect",
                cx,
            );
        }
    }

    pub(crate) fn move_row(&mut self, id: Option<RowId>, up: bool, cx: &mut Context<Self>) {
        let Some(id) = id.or_else(|| self.selected_row()) else {
            return;
        };
        self.rank_row(id, move |rows, id| nav::row_move_target(rows, id, up), cx);
    }

    /// Row `id` dropped on row `onto` takes its place.
    pub(crate) fn drop_row(&mut self, id: RowId, onto: RowId, cx: &mut Context<Self>) {
        self.rank_row(id, move |r, id| nav::row_drop_target(r, id, &onto), cx);
    }

    /// Moves a row to where `target` says among the open rows; the graveyard keeps no order.
    fn rank_row(
        &mut self,
        id: RowId,
        target: impl Fn(&[RowId], &RowId) -> Option<Option<RowId>> + 'static,
        cx: &mut Context<Self>,
    ) {
        let plan = move |b: &BoardSnapshot| {
            let open = b.rows.iter().filter(|r| r.row.is_open());
            let rows: Vec<RowId> = open.map(|r| r.row.id.clone()).collect();
            (target(&rows, &id).into_iter())
                .map(|before| Command::RowMove {
                    id: id.clone(),
                    before,
                })
                .collect()
        };
        self.send_move(plan, "Row moved", cx);
    }

    fn move_task(&mut self, up: bool, cx: &mut Context<Self>) {
        let Some(id) = self.selected_task() else {
            return;
        };
        let plan = move |b: &BoardSnapshot| {
            let row = (b.rows.iter()).find(|r| r.tasks.iter().any(|t| t.task.id == id));
            let tasks = row.into_iter().flat_map(|r| &r.tasks);
            let ordered: Vec<(TaskId, i64)> =
                tasks.map(|t| (t.task.id.clone(), t.task.order)).collect();
            swap_commands(nav::task_swap(&ordered, &id, up))
        };
        self.send_move(plan, "Task moved", cx);
    }

    /// Drop of one card on another in the same row swaps their order.
    pub(crate) fn swap_tasks(&mut self, a: TaskId, b: TaskId, cx: &mut Context<Self>) {
        let (Some((ra, ta)), Some((rb, tb))) = (self.task_view(&a), self.task_view(&b)) else {
            return;
        };
        if ra.row.id != rb.row.id || a == b {
            return;
        }
        let ordered = [(a.clone(), ta.task.order), (b, tb.task.order)];
        let up = ta.task.order > tb.task.order;
        let cmds = swap_commands(nav::task_swap(&ordered, &a, up));
        self.send(cmds, "Task moved", cx);
    }

    pub(crate) fn toggle_closed(&mut self, row: Option<RowId>, cx: &mut Context<Self>) {
        let Some(id) = row.or_else(|| self.selected_row()) else {
            return;
        };
        if let Some(ix) = self.row_index(&id) {
            self.lanes.remeasure_items(ix..ix + 1);
        }
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
        if let Some(g) = self.grid() {
            self.sel = g.normalize(self.sel.as_ref());
        }
        cx.notify();
    }

    /// `o`: the PR or work item in the app; `external` (Ctrl+O) in your browser.
    fn open_in_browser(&mut self, external: bool, cx: &mut Context<Self>) {
        if let Some(d) = &self.detail {
            d.update(cx, |d, cx| d.open_in_browser(external, cx));
        } else if let Some(url) = self.selected_url() {
            crate::webview::open_with(&url, external, cx);
        }
    }

    /// `Shift+O`: the PR or work item page in an in-app web tab, whatever the link policy says.
    fn open_here(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = &self.detail {
            d.update(cx, |d, cx| d.open_here(cx));
        } else if let Some(url) = self.selected_url() {
            crate::webview::open_here(&url, cx);
        }
    }

    fn selected_url(&self) -> Option<String> {
        match &self.sel {
            Some(Sel::Task(id)) => self.task_view(id).and_then(|(r, t)| {
                t.task
                    .url
                    .clone()
                    .or_else(|| r.pr.as_ref().map(|p| p.url.clone()))
            }),
            Some(Sel::Row(id)) => self.row_view(id).and_then(|r| {
                r.pr.as_ref()
                    .map(|p| p.url.clone())
                    .or_else(|| r.work_item.as_ref().map(|w| w.url.clone()))
            }),
            None => None,
        }
    }

    /// `row.update_branch` on the selected row, or on `row` from its button.
    pub(crate) fn update_branch(&mut self, row: Option<RowId>, cx: &mut Context<Self>) {
        let Some(id) = row.or_else(|| self.selected_row()) else {
            return;
        };
        if !self.row_view(&id).is_some_and(nav::can_update_branch) {
            return;
        }
        self.status = Some("Updating the branch…".into());
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let r = engine.call(Command::RowUpdateBranch { id }).await;
            let _ = this.update(cx, |this, cx| {
                match r {
                    Ok(Reply::BranchUpdated(u)) => {
                        this.error = None;
                        this.status = Some(
                            match u {
                                BranchUpdate::Merged => "Branch updated and pushed",
                                BranchUpdate::UpToDate => "The branch is already up to date",
                                BranchUpdate::Conflict => {
                                    "Merge conflict: a Resolve conflict task was made"
                                }
                            }
                            .into(),
                        );
                    }
                    Ok(_) => {}
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn refresh_all(&mut self, cx: &mut Context<Self>) {
        self.asked = Some(Instant::now());
        self.send(vec![Command::PrRefreshAll], "Refreshing every row", cx);
    }

    fn refresh_pr(&mut self, cx: &mut Context<Self>) {
        let pr = self
            .selected_row()
            .and_then(|id| self.row_view(&id).and_then(|r| r.row.pr.clone()));
        if let Some(pr) = pr {
            self.asked = Some(Instant::now());
            self.send(vec![Command::PrRefresh { pr }], "PR refresh requested", cx);
        }
    }

    /// Shows or hides the graveyard: closed rows, below the open ones. Saved with the filter.
    pub(crate) fn toggle_graveyard(&mut self, cx: &mut Context<Self>) {
        self.filter.include_closed = !self.filter.include_closed;
        self.filter_changed(cx);
        cx.notify();
    }

    /// Work that has run for a second.
    #[cfg(test)]
    pub(crate) fn set_busy(&mut self, activities: Vec<Activity>, asked: bool) {
        self.activities = activities;
        self.busy_since = Instant::now().checked_sub(Duration::from_secs(1));
        self.asked = asked.then(Instant::now);
    }

    #[cfg(test)]
    pub(crate) fn graveyard_shown(&self) -> bool {
        self.filter.include_closed
    }

    /// Shows only rows of `kind`, or every kind for `None`; keeps the other filters.
    pub(crate) fn set_kind(&mut self, kind: Option<RowKind>, cx: &mut Context<Self>) {
        let kinds: Vec<_> = kind.into_iter().collect();
        if self.filter.kinds != kinds {
            self.filter.kinds = kinds;
            self.filter_changed(cx);
            cx.notify();
        }
    }

    /// The one row kind the board shows, if it is narrowed to one.
    pub(crate) fn kind(&self) -> Option<RowKind> {
        nav::single_kind(&self.filter)
    }

    pub(crate) fn toggle_chip(&mut self, chip: Chip, cx: &mut Context<Self>) {
        chip.toggle(&mut self.filter);
        self.filter_changed(cx);
        cx.notify();
    }

    fn clear_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The graveyard is a view choice, not a filter: clearing keeps it.
        self.filter = BoardFilter {
            include_closed: self.filter.include_closed,
            ..Default::default()
        };
        if let Some(s) = &self.search {
            s.update(cx, |s, cx| s.clean(window, cx));
        }
        self.filter_changed(cx);
    }

    fn search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(s) = &self.search {
            return s.clone();
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter text"));
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, input, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let text = input.read(cx).value().trim().to_owned();
                    let text = (!text.is_empty()).then_some(text);
                    if this.filter.text != text {
                        this.filter.text = text;
                        this.filter_changed(cx);
                    }
                }
                InputEvent::PressEnter { .. } => window.focus(&this.focus, cx),
                _ => {}
            },
        );
        self._subs.push(sub);
        self.search = Some(input.clone());
        input
    }

    fn open_row_tab(&mut self, id: RowId, tab: usize, cx: &mut Context<Self>) {
        self.sel = Some(Sel::Row(id.clone()));
        self.open_detail(DetailTarget::Row(id), Some(tab), cx);
    }

    pub(crate) fn open_wi_tab(&mut self, id: RowId, cx: &mut Context<Self>) {
        self.open_row_tab(id, ROW_TAB_WI, cx);
    }
}

impl Render for BoardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.refocus) {
            window.focus(&self.focus, cx);
        }
        self.keyed = self.focus.is_focused(window);
        let search = self.search_input(window, cx);
        if let Some(text) = self.restore_text.take() {
            search.update(cx, |s, cx| s.set_value(text, window, cx));
        }
        view::render(self, search, window, cx)
    }
}

impl BoardView {
    /// `d d`: closes the selected open row after asking.
    /// Shift+K: the selected row's header lines in full, as hovering them shows.
    pub(crate) fn show_row_info(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self
            .selected_row()
            .and_then(|id| self.row_view(&id))
            .cloned()
        else {
            return;
        };
        let lines = nav::header_lines(&view);
        let title = format!("{} {}", view.row.short_ref(), view.row.title);
        window.open_dialog(cx, move |dialog, _, cx| {
            let muted = gpui_component::ActiveTheme::theme(cx).muted_foreground;
            let mut body = gpui_component::v_flex().gap_2();
            for (k, v) in &lines {
                body = body.child(
                    gpui_component::h_flex()
                        .items_start()
                        .gap_3()
                        .child(
                            gpui::div()
                                .flex_none()
                                .w(gpui::px(80.0))
                                .text_color(muted)
                                .child(k.clone()),
                        )
                        .child(gpui::div().flex_1().min_w_0().child(v.clone())),
                );
            }
            dialog.title(title.clone()).child(body)
        });
    }

    pub(crate) fn close_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self
            .selected_row()
            .and_then(|id| self.row_view(&id))
            .cloned()
        else {
            return;
        };
        if !view.row.is_open() {
            return;
        }
        let board = cx.entity().downgrade();
        crate::detail::confirm_close_row(&view, window, cx, move |cmd, cx| {
            let _ = board.update(cx, |b, cx| b.send(vec![cmd], "Row closed", cx));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicking_what_the_pane_shows_closes_it() {
        let row = Sel::Row("row_feature".into());
        let task = Sel::Task("task_3".into());
        let showing = DetailTarget::Task("task_3".into());
        assert!(BoardView::shows(Some(&showing), &task), "same card: close");
        assert!(
            !BoardView::shows(Some(&showing), &row),
            "another one: switch"
        );
        assert!(!BoardView::shows(None, &task), "nothing open: open");
    }
}
