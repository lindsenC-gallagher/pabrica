//! The left sidebar: pages with badges, recent items, agents and queue state. Owned by S10.
//!
//! Modelled on the cc-workspaces sidebar. `Ctrl+0` focuses it, arrows move, Enter opens,
//! `p` pins, `Ctrl+B` or the header button collapses it to icons, labelled on hover.

use gpui::{
    Action, AnyElement, App, AppContext, Context, EventEmitter, FocusHandle, Focusable, FontWeight,
    Hsla, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Task, Window, div, prelude::FluentBuilder, px,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};

use gpui_component::{
    ActiveTheme, Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    h_flex,
    popover::Popover,
    v_flex,
};
use pabrica_core::{
    BoardFilter, BoardSnapshot, Command, DevopsView, EngineHandle, EntityRef, Notification,
    NotifyGroup, OrchestratorState, Page, RecentItem, Reply, Route, RowKind, SessionState, TaskId,
    TaskKind, TaskStatus, TodoFilter, Topic, Topics,
};

use crate::keymap::{
    self, ActiveKeys, AskClaude, Jump, NextKind, OpenPalette, OpenSelected, PrevKind, SelectNext,
    SelectPrev, ShowBoard, ShowDevops, ShowHistory, ShowSettings, ShowTodo, TogglePin,
};
use crate::panel::{self, Side};
use crate::theme::{remote_state_color, status_color};
use crate::todo::logic::badge_count;

pub enum SidebarEvent {
    Go(Route),
    AskClaude,
    Search,
    /// Open the feed on one group of notifications.
    Feed(NotifyGroup),
    /// Show this task on the board: a click on an active agent.
    JumpToTask(TaskId),
    /// Show this pinned page: its URL.
    OpenPin(String),
    /// Show only this kind of row on the board, or every kind.
    BoardKind(Option<RowKind>),
    /// Show this view of the DevOps page.
    DevopsView(DevopsView),
}

/// Agent work that runs without being asked, so it spends tokens (the Agents menu, U24).
pub const TOKEN_KINDS: [(TaskKind, &str); 10] = [
    (TaskKind::PrSummary, "Summarise PRs you review"),
    (TaskKind::CodeReview, "Code review PRs you review"),
    (
        TaskKind::AddressComment,
        "Fix review comments (bots, and AI-written ones)",
    ),
    (TaskKind::TriageComment, "Judge people's review comments"),
    (TaskKind::FixCi, "Fix failing CI"),
    (TaskKind::FixTests, "Fix failing tests"),
    (TaskKind::ResolveConflict, "Resolve merge conflicts"),
    (TaskKind::UpdateBranch, "Update branches that fall behind"),
    (TaskKind::CleanupReady, "Clean up when a PR is ready"),
    (TaskKind::CleanupMerged, "Clean up after a merge"),
];

/// The `orchestrator.manual_kinds` patch after switching `kind` on or off.
pub fn manual_kinds_patch(
    current: &BTreeSet<TaskKind>,
    kind: TaskKind,
    on: bool,
) -> serde_json::Value {
    let mut next = current.clone();
    set_manual(&mut next, kind, on);
    serde_json::json!({ "orchestrator": { "manual_kinds": next } })
}

fn set_manual(manual: &mut BTreeSet<TaskKind>, kind: TaskKind, on: bool) {
    if on {
        manual.remove(&kind);
    } else {
        manual.insert(kind);
    }
}

/// The Agents menu's boxes, top to bottom: the queue switch (`None`), then each kind, with its tick.
pub fn token_ticks(
    manual: &BTreeSet<TaskKind>,
    paused: bool,
) -> Vec<(Option<TaskKind>, &'static str, bool)> {
    let mut out = vec![(None, "Agents pick up work on their own", !paused)];
    out.extend(
        TOKEN_KINDS
            .iter()
            .map(|(k, label)| (Some(*k), *label, !manual.contains(k))),
    );
    out
}

/// The submenu entry after one `down` or up step from `at` in a submenu of `len`; `None` is
/// the line itself (stepping up off the first entry) or past the end (stepping down off the last).
pub fn sub_step(at: Option<usize>, len: usize, down: bool) -> Option<usize> {
    match (at, down) {
        (None, true) => (len > 0).then_some(0),
        (Some(n), true) => (n + 1 < len).then_some(n + 1),
        (Some(n), false) => n.checked_sub(1),
        (None, false) => None,
    }
}

/// The Board submenu: `None` is All, then each row kind by its plural name.
pub fn kind_entries() -> Vec<(Option<RowKind>, String)> {
    let mut out = vec![(None, "All".to_owned())];
    out.extend(RowKind::ALL.into_iter().map(|k| {
        let name = match k {
            RowKind::Personal => k.label().to_owned(),
            _ => format!("{}s", k.label()),
        };
        (Some(k), name)
    }));
    out
}

/// A sidebar section that folds to its title.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fold {
    Pinned,
    Recent,
    Agents,
}

impl Fold {
    const ALL: [Fold; 3] = [Fold::Pinned, Fold::Recent, Fold::Agents];

    fn key(self) -> &'static str {
        match self {
            Fold::Pinned => "pinned",
            Fold::Recent => "recent",
            Fold::Agents => "agents",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Fold::Pinned => "Pinned",
            Fold::Recent => "Recent",
            Fold::Agents => "Agents",
        }
    }
}

/// Folded sections from a `config.get` reply; unknown names are skipped.
pub fn folded_sections(config: &serde_json::Value) -> BTreeSet<Fold> {
    let names = config
        .pointer("/ui/sidebar/collapsed_sections")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    Fold::ALL
        .into_iter()
        .filter(|f| names.iter().any(|n| n.as_str() == Some(f.key())))
        .collect()
}

/// Flips `fold` in `folded` and returns the `config.patch` that saves the new set.
pub fn fold_patch(folded: &mut BTreeSet<Fold>, fold: Fold) -> serde_json::Value {
    if !folded.remove(&fold) {
        folded.insert(fold);
    }
    let names: Vec<_> = folded.iter().map(|f| f.key()).collect();
    serde_json::json!({ "ui": { "sidebar": { "collapsed_sections": names } } })
}

/// A live session on the board, for the agents summary.
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveAgent {
    pub task_id: TaskId,
    pub agent: String,
    pub task: String,
    pub state: SessionState,
}

pub struct Sidebar {
    engine: EngineHandle,
    /// Every agent but me, from `agent.list`, so idle ones show too.
    roster: Vec<pabrica_core::Agent>,
    /// Clone agents whose repo runs in a dev container: they show a container icon.
    container_agents: HashMap<String, std::path::PathBuf>,
    /// Container agents whose dev container runs now, from `docker ps` every 15 seconds.
    containers_up: std::collections::HashSet<String>,
    _docker: Option<Task<()>>,
    pub page: Page,
    pub(crate) cursor: usize,
    /// The cursor's entry in the open submenu under the cursor's page (Board kinds, DevOps views).
    sub: Option<usize>,
    focus: FocusHandle,
    recent: Vec<RecentItem>,
    /// Pinned web pages, from `ui.pins`, above Recent.
    pub(crate) pins: Vec<pabrica_config::PinConfig>,
    /// Icons by image URL; `None` while loading or when it failed.
    favicons: HashMap<String, Option<std::sync::Arc<gpui::Image>>>,
    blocked: u32,
    answered: u32,
    todo_due: u32,
    unread: BTreeMap<NotifyGroup, u32>,
    /// Unread titles per group, newest first, for the icons' hover list.
    unread_titles: BTreeMap<NotifyGroup, Vec<String>>,
    /// Sections folded to their title, from `ui.sidebar.collapsed_sections`.
    folded: BTreeSet<Fold>,
    /// The row kind the board shows, or every kind; kept in step by the shell.
    board_kind: Option<RowKind>,
    /// The DevOps view shown; kept in step by the shell.
    devops_view: DevopsView,
    /// `orchestrator.manual_kinds`: token-spending work switched off.
    manual_kinds: BTreeSet<TaskKind>,
    /// Connectors set up in config, by light slug: only these show a status bar light.
    connectors: BTreeSet<&'static str>,
    /// Pages switched off in Settings (`features.*`): not listed and not opened.
    pub(crate) off: Vec<Page>,
    queue: Option<OrchestratorState>,
    /// Each integration's health, for the status bar lights.
    health: Vec<pabrica_core::IntegrationHealth>,
    active: Vec<ActiveAgent>,
    recent_scroll: gpui::ScrollHandle,
    agents_scroll: gpui::ScrollHandle,
    _watch: Task<()>,
}

impl EventEmitter<SidebarEvent> for Sidebar {}

impl Focusable for Sidebar {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

const TOPICS: [Topic; 7] = [
    Topic::Board,
    Topic::Sessions,
    Topic::History,
    Topic::Todo,
    Topic::Notifications,
    Topic::Orchestrator,
    // Health changes, such as a DevOps fetch reaching a cluster, recolour the status bar lights.
    Topic::Integrations,
];

impl Sidebar {
    pub fn new(engine: EngineHandle, cx: &mut Context<Self>) -> Self {
        let events = engine.subscribe(Topics::of(&TOPICS));
        let watch = cx.spawn(async move |this, cx| {
            while events.recv_async().await.is_ok() {
                // Coalesce a burst of events into one refetch.
                while events.try_recv().is_ok() {}
                if this.update(cx, |s, cx| s.refresh(cx)).is_err() {
                    break;
                }
            }
        });
        let mut s = Self {
            engine,
            page: Page::Board,
            cursor: 0,
            sub: None,
            focus: cx.focus_handle(),
            recent: Vec::new(),
            pins: Vec::new(),
            health: Vec::new(),
            favicons: HashMap::new(),
            blocked: 0,
            answered: 0,
            todo_due: 0,
            unread: BTreeMap::new(),
            unread_titles: BTreeMap::new(),
            manual_kinds: BTreeSet::new(),
            connectors: BTreeSet::new(),
            off: Vec::new(),
            folded: BTreeSet::new(),
            board_kind: None,
            devops_view: DevopsView::default(),
            queue: None,
            active: Vec::new(),
            recent_scroll: gpui::ScrollHandle::new(),
            agents_scroll: gpui::ScrollHandle::new(),
            roster: Vec::new(),
            container_agents: Default::default(),
            containers_up: Default::default(),
            _docker: None,
            _watch: watch,
        };
        s.refresh(cx);
        s
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let board = engine
                .call(Command::BoardGet {
                    filter: BoardFilter::default(),
                })
                .await;
            let recent = engine.call(Command::HistoryRecent { limit: 15 }).await;
            let todos = engine
                .call(Command::TodoList {
                    filter: TodoFilter::default(),
                })
                .await;
            let unread = engine
                .call(Command::NotificationList {
                    unread_only: true,
                    limit: 1000,
                })
                .await;
            let queue = engine.call(Command::OrchestratorStatus).await;
            let roster = engine.call(Command::AgentList).await;
            let config = engine.call(Command::ConfigGet).await;
            let health = engine.call(Command::IntegrationStatus).await;
            let _ = this.update(cx, |s, cx| {
                if let Ok(Reply::Board(b)) = board {
                    s.blocked = b.counts.blocked;
                    s.answered = b.counts.answered;
                    s.active = active_agents(&b);
                }
                if let Ok(Reply::Agents(a)) = roster {
                    s.roster = a
                        .into_iter()
                        .filter(|a| a.enabled && a.role != pabrica_core::AgentRole::Human)
                        .collect();
                }
                if let Ok(Reply::Recent(r)) = recent {
                    s.recent = r;
                }
                if let Ok(Reply::Todos(t)) = todos {
                    let todos: Vec<_> = t.into_iter().map(|t| t.todo).collect();
                    s.todo_due =
                        badge_count(&todos, chrono::Utc::now(), crate::history::local_tz()) as u32;
                }
                if let Ok(Reply::Notifications(n)) = unread {
                    s.unread = unread_by_group(&n);
                    s.unread_titles = titles_by_group(&n);
                }
                if let Ok(Reply::Integrations(h)) = health {
                    s.health = h;
                }
                if let Ok(Reply::Config(c)) = config {
                    s.set_pins(&c, cx);
                    s.container_agents = container_agents(&c);
                    if s._docker.is_none() && !s.container_agents.is_empty() {
                        s._docker = Some(s.watch_containers(cx));
                    }
                    s.folded = folded_sections(&c);
                    s.connectors = connectors_on(&c);
                    s.off = pages_off(&c);
                    s.manual_kinds = c
                        .pointer("/orchestrator/manual_kinds")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .unwrap_or_default();
                }
                if let Ok(Reply::Orchestrator(q)) = queue {
                    s.queue = Some(q);
                }
                s.cursor = s.cursor.min(s.len().saturating_sub(1));
                cx.notify();
            });
        })
        .detach();
    }

    pub fn focus_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        panel::set_sidebar_collapsed(false, window, cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub fn is_collapsed(&self, cx: &App) -> bool {
        panel::panels(cx).sidebar.collapsed
    }

    pub fn width(&self, cx: &App) -> f32 {
        if self.is_collapsed(cx) {
            52.0
        } else {
            panel::panels(cx).width(Side::Sidebar, 0.0) * panel::text_scale(cx)
        }
    }

    /// Marks `page` as current and moves the keyboard cursor onto it, so one row stands out.
    pub fn set_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        if let Some(i) = Page::ALL.iter().position(|p| *p == page) {
            self.cursor = i;
        }
        cx.notify();
    }

    /// Switches one kind of token-spending work on or off; the open menu ticks at once.
    fn set_token_kind(&mut self, kind: TaskKind, on: bool, cx: &mut Context<Self>) {
        let patch = manual_kinds_patch(&self.manual_kinds, kind, on);
        set_manual(&mut self.manual_kinds, kind, on);
        cx.notify();
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let _ = engine.call(Command::ConfigPatch { patch }).await;
            let _ = this.update(cx, |s, cx| s.refresh(cx));
        })
        .detach();
    }

    /// The Agents header's menu: what runs by itself and spends tokens. A popover of boxes, not a
    /// menu, so it stays open while you tick; Esc or a click outside closes it.
    fn token_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let trigger = Button::new("token-menu")
            .icon(gpui_kit_assets::IconName::SlidersHorizontal)
            .ghost()
            .xsmall()
            .tooltip("What agents do on their own (spends tokens)");
        Popover::new("token-popover")
            .anchor(gpui::Anchor::BottomLeft)
            .trigger(trigger)
            .content(move |_, _, cx| {
                // Read on every draw, so a tick shows as soon as it lands.
                let Some(s) = this.upgrade() else {
                    return v_flex();
                };
                let s = s.read(cx);
                let paused = s.queue.as_ref().is_some_and(|q| q.paused);
                let mut list = v_flex().gap_2().min_w(px(260.0)).text_sm();
                for (i, (kind, label, on)) in
                    token_ticks(&s.manual_kinds, paused).into_iter().enumerate()
                {
                    let this = this.clone();
                    list = list.child(
                        Checkbox::new(("token-kind", i))
                            .label(label)
                            .checked(on)
                            .on_click(move |on, _, cx| {
                                let on = *on;
                                let _ = this.update(cx, |s, cx| match kind {
                                    Some(kind) => s.set_token_kind(kind, on, cx),
                                    None => s.toggle_queue(cx),
                                });
                            }),
                    );
                    if kind.is_none() {
                        list = list.child(div().h(px(1.0)).bg(cx.theme().border));
                    }
                }
                list
            })
    }

    /// `Some(running)` for a dev container agent, `None` for any other.
    fn container_up(&self, name: &str) -> Option<bool> {
        self.container_agents
            .contains_key(name)
            .then(|| self.containers_up.contains(name))
    }

    /// Polls Docker every 15 seconds for which agents' dev containers run.
    fn watch_containers(&self, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                let labels = cx
                    .background_executor()
                    .spawn(async { running_container_folders() })
                    .await;
                let alive = this.update(cx, |s, cx| {
                    s.containers_up = s
                        .container_agents
                        .iter()
                        .filter(|(_, p)| {
                            labels
                                .iter()
                                .any(|l| pabrica_agents::devcontainer::same_folder(l, p))
                        })
                        .map(|(n, _)| n.clone())
                        .collect();
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(15))
                    .await;
            }
        })
    }

    pub fn toggle_queue(&mut self, cx: &mut Context<Self>) {
        let cmd = if self.queue.as_ref().is_some_and(|q| q.paused) {
            Command::OrchestratorResume
        } else {
            Command::OrchestratorPause
        };
        if let Some(q) = self.queue.as_mut() {
            q.paused = !q.paused;
        }
        cx.notify();
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let _ = engine.call(cmd).await;
            let _ = this.update(cx, |s, cx| s.refresh(cx));
        })
        .detach();
    }

    /// The board's row kind changed (from here, a key or a cleared filter): tick it in the menu.
    pub fn set_board_kind(&mut self, kind: Option<RowKind>, cx: &mut Context<Self>) {
        if self.board_kind != kind {
            self.board_kind = kind;
            cx.notify();
        }
    }

    /// Board's submenu: All, then one entry per row kind.
    fn kind_menu(&self, focused: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, hover, accent, accent_fg) = (
            theme.muted_foreground,
            theme.sidebar_accent.opacity(0.4),
            theme.sidebar_accent,
            theme.sidebar_accent_foreground,
        );
        let mut menu = v_flex().gap_0p5();
        for (i, (kind, label)) in kind_entries().into_iter().enumerate() {
            let on = self.board_kind == kind;
            menu = menu.child(
                h_flex()
                    .id(("board-kind", i))
                    .pl(px(32.0))
                    .pr_2()
                    .h(gpui::rems(1.5))
                    .rounded_md()
                    .text_sm()
                    .text_color(muted)
                    .hover(move |s| s.bg(hover))
                    .when(on, |d| {
                        d.bg(accent)
                            .text_color(accent_fg)
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(self.sub == Some(i), |d| {
                        let (fill, edge) = crate::theme::cursor_colors(focused, cx);
                        d.bg(fill).border_1().border_color(edge)
                    })
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.set_board_kind(kind, cx);
                        cx.emit(SidebarEvent::BoardKind(kind));
                    }))
                    .child(label),
            );
        }
        menu
    }

    /// The DevOps view shown (from here, the palette or `app.navigate`): tick it in the menu.
    pub fn set_devops_view(&mut self, view: DevopsView, cx: &mut Context<Self>) {
        if self.devops_view != view {
            self.devops_view = view;
            cx.notify();
        }
    }

    /// DevOps's submenu: one entry per view, styled like Board's.
    fn devops_menu(&self, focused: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, hover, accent, accent_fg) = (
            theme.muted_foreground,
            theme.sidebar_accent.opacity(0.4),
            theme.sidebar_accent,
            theme.sidebar_accent_foreground,
        );
        let mut menu = v_flex().gap_0p5();
        for (i, view) in DevopsView::ALL.into_iter().enumerate() {
            let on = self.devops_view == view;
            menu = menu.child(
                h_flex()
                    .id(("devops-view", i))
                    .pl(px(32.0))
                    .pr_2()
                    .h(gpui::rems(1.5))
                    .rounded_md()
                    .text_sm()
                    .text_color(muted)
                    .hover(move |s| s.bg(hover))
                    .when(on, |d| {
                        d.bg(accent)
                            .text_color(accent_fg)
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(self.sub == Some(i), |d| {
                        let (fill, edge) = crate::theme::cursor_colors(focused, cx);
                        d.bg(fill).border_1().border_color(edge)
                    })
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.set_devops_view(view, cx);
                        cx.emit(SidebarEvent::DevopsView(view));
                    }))
                    .child(div().flex_1().child(view.label()))
                    .child(div().text_xs().child(crate::devops::view_keys(view))),
            );
        }
        menu
    }

    /// Pinned pages as listed: none while Pinned is folded.
    fn shown_pins(&self) -> &[pabrica_config::PinConfig] {
        if self.folded.contains(&Fold::Pinned) {
            &[]
        } else {
            &self.pins
        }
    }

    /// Recent items as listed: none while Recent is folded.
    fn shown_recent(&self) -> &[RecentItem] {
        if self.folded.contains(&Fold::Recent) {
            &[]
        } else {
            &self.recent
        }
    }

    /// Folds or unfolds a section and saves the set to `ui.sidebar.collapsed_sections`.
    fn toggle_fold(&mut self, fold: Fold, cx: &mut Context<Self>) {
        let patch = fold_patch(&mut self.folded, fold);
        self.cursor = self.cursor.min(self.len().saturating_sub(1));
        cx.notify();
        let engine = self.engine.clone();
        cx.spawn(async move |_, _| {
            let _ = engine.call(Command::ConfigPatch { patch }).await;
        })
        .detach();
    }

    /// A section title that folds its section on click, with a chevron showing which way.
    fn section_head(&self, fold: Fold, cx: &mut Context<Self>) -> impl IntoElement {
        let folded = self.folded.contains(&fold);
        let (muted, fg) = (cx.theme().muted_foreground, cx.theme().foreground);
        h_flex()
            .id(fold.key())
            .gap_1()
            .px_2()
            .pt_2()
            .pb_1()
            .text_xs()
            .text_color(muted)
            .cursor_pointer()
            .hover(move |s| s.text_color(fg))
            .on_click(cx.listener(move |s, _, _, cx| s.toggle_fold(fold, cx)))
            .child(
                Icon::new(if folded {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .xsmall(),
            )
            .child(fold.label())
    }

    /// Pages, then pinned pages, then recent items.
    pub(crate) fn len(&self) -> usize {
        self.agents_start() + self.agent_tasks().len()
    }

    /// The index of the first agent line, after the recent items.
    fn agents_start(&self) -> usize {
        self.recent_start() + self.shown_recent().len()
    }

    /// The tasks of the agent lines that have one, in the order they show; the cursor reaches them last.
    pub(crate) fn agent_tasks(&self) -> Vec<TaskId> {
        agent_lines(&self.roster, &self.active)
            .into_iter()
            .filter_map(|(_, a)| a.map(|a| a.task_id.clone()))
            .collect()
    }

    /// `l` or `h` on the Board row: the next or previous row kind, as a click in its submenu.
    fn step_kind(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if Page::ALL.get(self.cursor) != Some(&Page::Board) {
            return;
        }
        let kinds: Vec<_> = kind_entries().into_iter().map(|(k, _)| k).collect();
        let at = kinds
            .iter()
            .position(|k| *k == self.board_kind)
            .unwrap_or(0);
        let kind = kinds[(at as isize + by).rem_euclid(kinds.len() as isize) as usize];
        self.set_board_kind(kind, cx);
        cx.emit(SidebarEvent::BoardKind(kind));
        // Showing the board moves focus there; the keys stay here for the next h or l.
        cx.defer_in(window, |s, window, cx| window.focus(&s.focus, cx));
    }

    /// How many submenu entries show under line `i`: Board's kinds or DevOps's views on their page.
    fn sub_len(&self, i: usize, cx: &App) -> usize {
        if self.is_collapsed(cx) {
            return 0;
        }
        match Page::ALL.get(i) {
            Some(&p) if p == self.page && p == Page::Board => kind_entries().len(),
            Some(&p) if p == self.page && p == Page::Devops => DevopsView::ALL.len(),
            _ => 0,
        }
    }

    /// `j`: into the submenu under the cursor, through it, then on to the next line.
    fn step_down(&mut self, cx: &mut Context<Self>) {
        match sub_step(self.sub, self.sub_len(self.cursor, cx), true) {
            Some(n) => {
                self.sub = Some(n);
                cx.notify();
            }
            None => self.go_to(self.shown_from(self.cursor + 1, true), cx),
        }
    }

    /// The first line from `ix` (going down or up) whose page is not switched off.
    fn shown_from(&self, mut ix: usize, down: bool) -> usize {
        while Page::ALL.get(ix).is_some_and(|p| self.off.contains(p)) {
            ix = if down { ix + 1 } else { ix.saturating_sub(1) };
        }
        ix
    }

    /// `k`: back through the submenu, or onto the last entry of the one above.
    fn step_up(&mut self, cx: &mut Context<Self>) {
        if self.sub.is_some() {
            self.sub = sub_step(self.sub, self.sub_len(self.cursor, cx), false);
            return cx.notify();
        }
        self.go_to(self.shown_from(self.cursor.saturating_sub(1), false), cx);
        self.sub = self.sub_len(self.cursor, cx).checked_sub(1);
    }

    /// Enter: picks the submenu entry under the cursor, else opens the line.
    fn open_cursor(&mut self, cx: &mut Context<Self>) {
        match (self.sub, Page::ALL.get(self.cursor)) {
            (Some(n), Some(Page::Board)) => {
                if let Some((kind, _)) = kind_entries().get(n) {
                    self.set_board_kind(*kind, cx);
                    cx.emit(SidebarEvent::BoardKind(*kind));
                }
            }
            (Some(n), Some(Page::Devops)) => {
                if let Some(view) = DevopsView::ALL.get(n) {
                    self.set_devops_view(*view, cx);
                    cx.emit(SidebarEvent::DevopsView(*view));
                }
            }
            _ => self.open(self.cursor, cx),
        }
    }

    fn go_to(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.sub = None;
        self.cursor = ix.min(self.len().saturating_sub(1));
        self.scroll_to_cursor(cx);
        cx.notify();
    }

    /// The index of the first recent item.
    fn recent_start(&self) -> usize {
        Page::ALL.len() + self.shown_pins().len()
    }

    /// Scrolls Pinned and Recent so the cursor row shows, with its section title when it is first.
    fn scroll_to_cursor(&self, cx: &App) {
        if self.cursor >= self.agents_start() {
            return;
        }
        let Some(k) = self.cursor.checked_sub(Page::ALL.len()) else {
            return;
        };
        let pins = self.shown_pins().len();
        let pin_head = usize::from(!self.pins.is_empty() && !self.is_collapsed(cx));
        let child = if k < pins {
            pin_head + k
        } else {
            pin_head + pins + 1 + (k - pins)
        };
        // The first row of a section brings its title along.
        let first = k == 0 || k == pins;
        self.recent_scroll
            .scroll_to_item(child.saturating_sub(usize::from(first)));
    }

    /// Where recent item `j` (0-based) goes, for `Alt+1` to `Alt+9`.
    pub fn recent_route(&self, j: usize) -> Option<Route> {
        self.recent.get(j).map(|r| Route::Entity(r.target.clone()))
    }

    fn route_at(&self, ix: usize) -> Option<Route> {
        match Page::ALL.get(ix) {
            Some(p) => Some(page_route(*p)),
            None => self
                .shown_recent()
                .get(ix.checked_sub(self.recent_start())?)
                .map(|r| Route::Entity(r.target.clone())),
        }
    }

    fn open(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.cursor = ix;
        if let Some(id) = ix
            .checked_sub(self.agents_start())
            .and_then(|a| self.agent_tasks().get(a).cloned())
        {
            return cx.emit(SidebarEvent::JumpToTask(id));
        }
        if let Some(pin) = ix
            .checked_sub(Page::ALL.len())
            .and_then(|p| self.shown_pins().get(p))
        {
            return cx.emit(SidebarEvent::OpenPin(pin.url.clone()));
        }
        if let Some(r) = self.route_at(ix) {
            cx.emit(SidebarEvent::Go(r));
        }
    }

    fn toggle_pin(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self
            .cursor
            .checked_sub(self.recent_start())
            .and_then(|i| self.shown_recent().get(i))
        else {
            return;
        };
        let cmd = Command::HistoryPin {
            target: item.target.clone(),
            pinned: !item.pinned,
        };
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let _ = engine.call(cmd).await;
            let _ = this.update(cx, |s, cx| s.refresh(cx));
        })
        .detach();
    }
}

pub fn page_route(p: Page) -> Route {
    match p {
        Page::Board => Route::Board,
        Page::Todo => Route::Todo,
        Page::History => Route::History,
        Page::Devops => Route::Devops(None),
        Page::Settings => Route::Settings(None),
    }
}

fn page_icon(p: Page) -> IconName {
    match p {
        Page::Board => IconName::LayoutDashboard,
        Page::Todo => IconName::CircleCheck,
        Page::History => IconName::BookOpen,
        Page::Devops => IconName::Network,
        Page::Settings => IconName::Settings,
    }
}

fn page_action(p: Page) -> Box<dyn Action> {
    match p {
        Page::Board => Box::new(ShowBoard),
        Page::Todo => Box::new(ShowTodo),
        Page::History => Box::new(ShowHistory),
        Page::Devops => Box::new(ShowDevops),
        Page::Settings => Box::new(ShowSettings),
    }
}

fn keys_of(action: &dyn Action, cx: &App) -> Option<String> {
    ActiveKeys::get(cx).label(action)
}

fn entity_icon(t: &EntityRef) -> IconName {
    match t {
        EntityRef::Row(_) => IconName::LayoutDashboard,
        EntityRef::Task(_) => IconName::Square,
        EntityRef::Todo(_) => IconName::CircleCheck,
        EntityRef::Pr(_) => IconName::Github,
        EntityRef::WorkItem(_) => IconName::FileText,
        EntityRef::Url(_) => IconName::Globe,
    }
}

/// Sessions on the board that are doing something; those waiting on you first.
pub fn active_agents(b: &BoardSnapshot) -> Vec<ActiveAgent> {
    let mut out: Vec<ActiveAgent> = b
        .rows
        .iter()
        .flat_map(|r| &r.tasks)
        .filter_map(|t| {
            let s = t.session.as_ref()?;
            matches!(
                s.state,
                SessionState::Starting
                    | SessionState::Running
                    | SessionState::WaitingHuman
                    | SessionState::Interactive
            )
            .then(|| ActiveAgent {
                task_id: t.task.id.clone(),
                agent: t
                    .assignee_name
                    .clone()
                    .or_else(|| t.task.assignee.as_ref().map(ToString::to_string))
                    .unwrap_or_else(|| "unassigned".into()),
                task: t.task.title.clone(),
                state: s.state,
            })
        })
        .collect();
    out.sort_by_key(|a| a.state != SessionState::WaitingHuman);
    out
}

/// Names of the clone agents of repos with `devcontainer` on, from a `config.get` reply.
pub fn container_agents(config: &serde_json::Value) -> HashMap<String, std::path::PathBuf> {
    let repos = config
        .get("repos")
        .and_then(|r| r.as_array())
        .cloned()
        .unwrap_or_default();
    repos
        .iter()
        .filter(|r| r.get("devcontainer").and_then(|d| d.as_bool()) == Some(true))
        .flat_map(|r| {
            let id = r
                .get("id")
                .and_then(|i| i.as_str())
                .unwrap_or_default()
                .to_owned();
            let prefix = r
                .get("agent_prefix")
                .and_then(|p| p.as_str())
                .map(str::to_owned);
            let pool = r
                .get("pool")
                .and_then(|p| p.as_array())
                .cloned()
                .unwrap_or_default();
            pool.into_iter().filter_map(move |p| {
                let path = std::path::PathBuf::from(p.as_str()?);
                Some((
                    pabrica_core::clone_agent_name(&id, prefix.as_deref(), &path),
                    path,
                ))
            })
        })
        .collect()
}

/// What an agent is doing, as its icon shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// No Claude Code running, or its session is idle: zzz.
    Asleep,
    /// Working: an orbit ring spins round the icon.
    Busy,
    /// Waiting on me: a red circle behind the icon.
    Blocked,
}

pub fn look(state: Option<SessionState>) -> Look {
    match state {
        Some(SessionState::WaitingHuman) => Look::Blocked,
        Some(SessionState::Starting | SessionState::Running | SessionState::Interactive) => {
            Look::Busy
        }
        _ => Look::Asleep,
    }
}

/// Dev container folders running now, as `docker ps` labels them. Empty when Docker is down.
fn running_container_folders() -> Vec<String> {
    let mut cmd = std::process::Command::new("docker");
    cmd.args([
        "ps",
        "--format",
        "{{.Label \"devcontainer.local_folder\"}}|{{.Label \"com.docker.compose.project.working_dir\"}}",
    ]);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
    cmd.output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(container_folder)
                .collect()
        })
        .unwrap_or_default()
}

/// The clone folder from one `local_folder|compose working_dir` line. A container started with
/// `docker compose` instead of `devcontainer up` has no `local_folder`, only `<clone>\.devcontainer`.
pub fn container_folder(line: &str) -> Option<String> {
    let (local, compose) = line.split_once('|')?;
    if !local.trim().is_empty() {
        return Some(local.trim().to_owned());
    }
    let compose = compose.trim().trim_end_matches(['\\', '/']);
    let clone = compose.strip_suffix(".devcontainer")?;
    Some(clone.trim_end_matches(['\\', '/']).to_owned()).filter(|c| !c.is_empty())
}

/// An agent's icon. A dev container agent's is green while its container runs, grey when it is
/// down; the look adds zzz, an orbit ring or a red circle.
fn agent_icon(container: Option<bool>, look: Look, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let color = match (look, container) {
        (Look::Blocked, _) => theme.danger_foreground,
        (_, Some(true)) => theme.success,
        (_, Some(false)) => theme.muted_foreground,
        (Look::Asleep, None) => theme.muted_foreground,
        (_, None) => theme.foreground,
    };
    let (ring, red) = (theme.info, theme.danger);
    let asleep = look == Look::Asleep;
    let icon = if container.is_some() {
        Icon::new(gpui_kit_assets::IconName::Container)
    } else {
        Icon::new(IconName::Bot)
    };
    let z = |(left, top, size): (f32, f32, f32)| {
        div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .text_size(px(size))
            .line_height(px(size))
            .font_weight(gpui::FontWeight::BOLD)
            .child("z")
    };
    div()
        .relative()
        .flex_none()
        .size(px(ICON_BOX))
        .flex()
        .items_center()
        .justify_center()
        .when(look == Look::Blocked, |d| d.rounded_full().bg(red))
        .when(look == Look::Busy, |d| {
            let at = px(ring_offset());
            d.child(
                div().absolute().left(at).top(at).child(
                    gpui_component::spinner::Spinner::new()
                        .icon(Icon::empty().data(THIN_RING))
                        .color(ring)
                        .with_size(px(RING)),
                ),
            )
        })
        .child(icon.xsmall().text_color(color))
        .when(asleep, |d| d.children(ZZZ.map(z)))
}

/// An agent icon's box, and the working ring drawn round it.
const ICON_BOX: f32 = 14.0;
const RING: f32 = 20.0;

/// Lucide's loader circle with a hairline stroke, so the ring does not crowd the icon.
const THIN_RING: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"><path d="M21 12a9 9 0 1 1-6.219-8.56"/></svg>"#;

/// Where the ring starts from the box's corner, so both share a centre.
fn ring_offset() -> f32 {
    -(RING - ICON_BOX) / 2.0
}

/// The idle marks as (left, top, size) from the icon's corner, rising to the right.
const ZZZ: [(f32, f32, f32); 3] = [(10.0, 3.0, 5.0), (13.0, 0.0, 6.0), (16.0, -3.0, 7.0)];

/// Room above the first agent line, so the top "z" is not clipped by the scroll area.
const AGENTS_TOP_ROOM: f32 = 4.0;

/// One line per agent: the roster in order with its active task, if any, then anyone else working.
pub fn agent_lines<'a>(
    roster: &'a [pabrica_core::Agent],
    active: &'a [ActiveAgent],
) -> Vec<(&'a str, Option<&'a ActiveAgent>)> {
    let mut out: Vec<_> = roster
        .iter()
        .map(|a| (a.name.as_str(), active.iter().find(|x| x.agent == a.name)))
        .collect();
    let others = active
        .iter()
        .filter(|x| !roster.iter().any(|a| a.name == x.agent));
    out.extend(others.map(|x| (x.agent.as_str(), Some(x))));
    out
}

/// Unread notifications counted under each sidebar icon.
pub fn unread_by_group(unread: &[Notification]) -> BTreeMap<NotifyGroup, u32> {
    let mut out = BTreeMap::new();
    for n in unread.iter().filter(|n| n.resolved_at.is_none()) {
        *out.entry(n.kind.group()).or_insert(0) += 1;
    }
    out
}

/// Unread titles per group, newest first.
pub fn titles_by_group(unread: &[Notification]) -> BTreeMap<NotifyGroup, Vec<String>> {
    let mut sorted: Vec<&Notification> =
        unread.iter().filter(|n| n.resolved_at.is_none()).collect();
    sorted.sort_by_key(|n| std::cmp::Reverse(n.created_at));
    let mut out: BTreeMap<NotifyGroup, Vec<String>> = BTreeMap::new();
    for n in sorted {
        out.entry(n.kind.group()).or_default().push(n.title.clone());
    }
    out
}

/// The icon's hover text: its name, then up to six unread titles.
pub fn hover_list(head: &str, titles: Option<&Vec<String>>) -> String {
    let titles = titles.map_or(&[][..], Vec::as_slice);
    if titles.is_empty() {
        return format!("{head}\nNothing unread");
    }
    let mut lines = vec![head.to_owned()];
    lines.extend(titles.iter().take(6).map(|t| format!("• {t}")));
    if titles.len() > 6 {
        lines.push(format!("and {} more", titles.len() - 6));
    }
    lines.join("\n")
}

fn badge(n: u32, bg: Hsla, fg: Hsla) -> impl IntoElement {
    div()
        .px_1p5()
        .min_w(px(18.0))
        .h(px(18.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .text_xs()
        .child(n.to_string())
}

/// The header button that collapses the sidebar to icons, or expands it again.
fn collapse_button(collapsed: bool, cx: &App) -> Button {
    let keys = keys_of(&keymap::ToggleSidebar, cx).unwrap_or_default();
    let (icon, tip) = if collapsed {
        (IconName::PanelLeftOpen, "Expand")
    } else {
        (IconName::PanelLeftClose, "Collapse")
    };
    Button::new("sidebar-collapse")
        .icon(icon)
        .ghost()
        .small()
        .tooltip(format!("{tip}  {keys}"))
        .on_click(move |_, window, cx| panel::set_sidebar_collapsed(!collapsed, window, cx))
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.contains_focused(window, cx);
        let collapsed = self.is_collapsed(cx);
        let theme = cx.theme();
        let (muted, danger_fg, warning, warning_fg, success_fg) = (
            theme.muted_foreground,
            theme.danger_foreground,
            theme.warning,
            theme.warning_foreground,
            theme.success_foreground,
        );
        let blocked_red = status_color(TaskStatus::Blocked, cx);
        let answered_green = status_color(TaskStatus::Answered, cx);

        let mut nav = v_flex().gap_0p5();
        for (i, page) in Page::ALL.into_iter().enumerate() {
            if self.off.contains(&page) {
                continue;
            }
            let count = match page {
                Page::Board => (self.blocked, blocked_red, danger_fg),
                Page::Todo => (self.todo_due, warning, warning_fg),
                _ => (0, muted, muted),
            };
            let mut right = h_flex().gap_2();
            if count.0 > 0 {
                right = right.child(badge(count.0, count.1, count.2));
            }
            if page == Page::Board && self.answered > 0 {
                right = right.child(badge(self.answered, answered_green, success_fg));
            }
            if let Some(keys) = keys_of(page_action(page).as_ref(), cx) {
                right = right.child(div().text_xs().text_color(muted).child(keys));
            }
            let mut icon = Icon::new(page_icon(page));
            // Collapsed, the badge has no room, so the icon takes its colour.
            if collapsed && count.0 > 0 {
                icon = icon.text_color(count.1);
            }
            let icon = icon.into_any_element();
            let mut row = self.row(i, focused, icon, page.label().into(), right, cx);
            if page == self.page {
                let t = cx.theme();
                row = row
                    .bg(t.sidebar_accent)
                    .text_color(t.sidebar_accent_foreground)
                    .font_weight(FontWeight::SEMIBOLD);
            }
            nav = nav.child(row);
            if page == Page::Board && self.page == Page::Board && !collapsed {
                nav = nav.child(self.kind_menu(focused, cx));
            }
            if page == Page::Devops && self.page == Page::Devops && !collapsed {
                nav = nav.child(self.devops_menu(focused, cx));
            }
        }

        let mut recent = v_flex().gap_0p5();
        if !self.pins.is_empty() && !collapsed {
            recent = recent.child(self.section_head(Fold::Pinned, cx));
        }
        for (j, pin) in self.shown_pins().iter().enumerate() {
            let icon = match self.favicons.get(&pin_icon_url(pin)).cloned().flatten() {
                Some(image) => gpui::img(image).size(px(16.0)).into_any_element(),
                None => Icon::new(IconName::Globe)
                    .small()
                    .text_color(muted)
                    .into_any_element(),
            };
            let title = SharedString::from(pin.title.clone());
            let url = pin.url.clone();
            let line = self
                .row(
                    Page::ALL.len() + j,
                    focused,
                    icon,
                    title.clone(),
                    h_flex(),
                    cx,
                )
                .text_sm()
                .on_drag(DragPin(j, title), |d, _, _, cx| {
                    cx.new(|_| PinGhost(d.1.clone()))
                })
                // The line shows where the pin lands: above when moving up, below when down.
                .drag_over::<DragPin>(move |s, d, _, cx| {
                    let s = s.border_color(cx.theme().primary);
                    if d.0 > j {
                        s.border_t_2()
                    } else {
                        s.border_b_2()
                    }
                })
                .on_drop(cx.listener(move |s, d: &DragPin, _, cx| s.move_pin(d.0, j, cx)));
            recent = recent.child(if collapsed {
                line
            } else {
                line.tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(url.clone()).build(window, cx)
                })
            });
        }
        if !collapsed {
            if !self.recent.is_empty() {
                recent = recent.child(self.section_head(Fold::Recent, cx));
            }
            for (j, item) in self.shown_recent().iter().enumerate() {
                let mut right = h_flex().gap_1();
                if item.pinned {
                    right = right.child(Icon::new(IconName::Star).xsmall().text_color(muted));
                }
                if let Some(state) = item.state {
                    right = right.child(
                        div()
                            .size(px(8.0))
                            .rounded_full()
                            .bg(remote_state_color(state, cx)),
                    );
                }
                // No key hint: it squeezed the title; the keys are in the shortcut sheet.
                let icon = Icon::new(entity_icon(&item.target))
                    .small()
                    .text_color(muted)
                    .into_any_element();
                let i = self.recent_start() + j;
                let title = SharedString::from(item.title.clone());
                let mut line = self
                    .row(i, focused, icon, title.clone(), right, cx)
                    .text_sm();
                // The title is cut to fit; hover shows all of it.
                if !self.is_collapsed(cx) {
                    line = line.tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(title.clone()).build(window, cx)
                    });
                }
                recent = recent.child(line);
            }
        }

        let working = self
            .active
            .iter()
            .any(|a| look(Some(a.state)) == Look::Busy);
        let theme = cx.theme();
        let mut title = h_flex()
            .px_2()
            .h(px(32.0))
            .justify_between()
            .font_weight(FontWeight::SEMIBOLD)
            .child(
                h_flex()
                    .gap_1p5()
                    .when(!collapsed, |t| {
                        t.child(factory_logo(working, theme.muted_foreground))
                            .child("pabrica")
                    })
                    .when(!collapsed && pabrica_config::profile().is_demo(), |t| {
                        t.child(
                            div()
                                .id("demo-badge")
                                .px_1p5()
                                .rounded_sm()
                                .border_1()
                                .border_color(theme.warning)
                                .text_xs()
                                .text_color(theme.warning)
                                .child("Demo"),
                        )
                    }),
            );
        title = title.child(collapse_button(collapsed, cx));
        if collapsed {
            title = title.justify_center().px_0();
        }
        let root = v_flex()
            .relative()
            .track_focus(&self.focus)
            .key_context(keymap::SIDEBAR)
            .on_action(cx.listener(|s, _: &SelectPrev, _, cx| s.step_up(cx)))
            .on_action(cx.listener(|s, _: &SelectNext, _, cx| s.step_down(cx)))
            .on_action(cx.listener(|s, _: &NextKind, w, cx| s.step_kind(1, w, cx)))
            .on_action(cx.listener(|s, _: &keymap::MoveUp, _, cx| s.move_pin_by(-1, cx)))
            .on_action(cx.listener(|s, _: &keymap::MoveDown, _, cx| s.move_pin_by(1, cx)))
            .on_action(cx.listener(|s, _: &PrevKind, w, cx| s.step_kind(-1, w, cx)))
            .on_action(cx.listener(|s, _: &OpenSelected, _, cx| s.open_cursor(cx)))
            .on_action(cx.listener(|s, _: &TogglePin, _, cx| s.toggle_pin(cx)))
            .w(px(self.width(cx)))
            .flex_none()
            .h_full()
            .p_2()
            .gap_2()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(title)
            .child(nav)
            .child(crate::hover_scroll::hover_scroll_list(
                "sidebar-recent",
                &self.recent_scroll,
                recent,
            ))
            .child(self.footer(focused, cx))
            .child(crate::theme::focus_ring(focused, cx));
        let root = keymap::on_jumps(root, cx, |s, j: Jump, _, cx| {
            s.go_to(j.from(s.cursor, s.len()), cx)
        });
        // p_2 below the footer.
        let root = panel::on_resize_agents(root, 8.0);
        if collapsed {
            return root;
        }
        panel::on_resize(root.child(panel::handle(Side::Sidebar, cx)), Side::Sidebar)
    }
}

impl Sidebar {
    fn row(
        &self,
        i: usize,
        focused: bool,
        icon: AnyElement,
        label: SharedString,
        right: gpui::Div,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = cx.theme();
        let mut row = h_flex()
            .id(("sidebar-row", i))
            .gap_2()
            .px_2()
            .h(gpui::rems(1.875))
            .flex_none()
            .rounded_md()
            .border_1()
            .border_color(theme.transparent)
            // Fainter than the current page, so a stale hover never looks like a second selection.
            .hover(|s| s.bg(theme.sidebar_accent.opacity(0.4)))
            .on_click(cx.listener(move |s, _, _, cx| s.open(i, cx)))
            .child(icon);
        if self.is_collapsed(cx) {
            row = row.justify_center().tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(label.clone()).build(window, cx)
            });
        } else {
            row = row
                .child(div().flex_1().truncate().child(label))
                .child(right);
        }
        if i == self.cursor && self.sub.is_none() {
            let (fill, edge) = crate::theme::cursor_colors(focused, cx);
            row = row.bg(fill).border_color(edge);
        }
        row
    }

    fn footer(&self, focused: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let paused = self.queue.as_ref().is_some_and(|q| q.paused);
        let ask_keys = keys_of(&AskClaude, cx).unwrap_or_default();
        let search_keys = keys_of(&OpenPalette, cx).unwrap_or_default();

        let queue_button = Button::new("queue-toggle")
            .icon(if paused {
                IconName::Play
            } else {
                IconName::Pause
            })
            .ghost()
            .xsmall()
            .tooltip(if paused {
                "Resume the queue"
            } else {
                "Pause the queue"
            })
            .on_click(cx.listener(|s, _, _, cx| s.toggle_queue(cx)));
        // One icon per group; stacked on the collapsed rail.
        let mut bell_box = if self.is_collapsed(cx) {
            v_flex().items_center()
        } else {
            h_flex()
        }
        .gap_0p5();
        for group in NotifyGroup::ALL {
            let icon: Icon = match group {
                NotifyGroup::Mentions => gpui_kit_assets::IconName::AtSign.into(),
                NotifyGroup::WaitingOnMe => gpui_kit_assets::IconName::Hand.into(),
                NotifyGroup::Prs => gpui_kit_assets::IconName::GitPullRequest.into(),
                NotifyGroup::Other => IconName::Bell.into(),
            };
            let n = self.unread.get(&group).copied().unwrap_or(0);
            let action: Box<dyn gpui::Action> = match group {
                NotifyGroup::Mentions => Box::new(keymap::OpenMentions),
                NotifyGroup::WaitingOnMe => Box::new(keymap::OpenWaiting),
                NotifyGroup::Prs => Box::new(keymap::OpenPrFeed),
                NotifyGroup::Other => Box::new(keymap::OpenOtherFeed),
            };
            let head = format!(
                "{}  {}",
                group.label(),
                keys_of(action.as_ref(), cx).unwrap_or_default()
            );
            let tip = hover_list(&head, self.unread_titles.get(&group));
            let button = Button::new(SharedString::from(format!("feed-{group:?}")))
                .icon(icon)
                .ghost()
                .small()
                .tooltip(tip)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(SidebarEvent::Feed(group))));
            let mut cell = h_flex().child(button);
            if n > 0 {
                let (bg, fg) = match group {
                    NotifyGroup::WaitingOnMe => (theme.danger, theme.danger_foreground),
                    _ => (theme.primary, theme.primary_foreground),
                };
                cell = cell.child(badge(n, bg, fg));
            }
            bell_box = bell_box.child(cell);
        }
        let search = Button::new("search")
            .icon(IconName::Search)
            .ghost()
            .small()
            .tooltip(format!("Search  {search_keys}"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::Search)));
        let ask = Button::new("ask-claude-sidebar")
            .icon(IconName::Bot)
            .ghost()
            .small()
            .tooltip(format!("Ask Claude  {ask_keys}"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::AskClaude)));

        if self.is_collapsed(cx) {
            return v_flex()
                .gap_1()
                .items_center()
                .child(bell_box)
                .child(search)
                .child(ask);
        }

        let (busy, limit) = self
            .queue
            .as_ref()
            .map_or((0, 0), |q| (q.running_sessions, q.max_parallel_agents));
        let mut agents = v_flex().gap_0p5().pt(px(AGENTS_TOP_ROOM));
        // Which agent line with a task this is, for the keyboard cursor.
        let mut working = 0;
        for (i, (name, a)) in agent_lines(&self.roster, &self.active)
            .into_iter()
            .enumerate()
        {
            let line = h_flex()
                .id(("agent-line", i))
                .gap_2()
                .px_2()
                .rounded_sm()
                .text_xs();
            let Some(a) = a else {
                // No Claude Code running for this agent.
                agents = agents.child(
                    line.text_color(muted)
                        .child(agent_icon(self.container_up(name), Look::Asleep, cx))
                        .child(div().flex_none().pl_2().child(name.to_owned())),
                );
                continue;
            };
            let id = a.task_id.clone();
            let here = self.cursor == self.agents_start() + working;
            working += 1;
            let (fill, edge) = crate::theme::cursor_colors(focused, cx);
            agents =
                agents.child(
                    line.cursor_pointer()
                        .border_1()
                        .border_color(if here {
                            edge
                        } else {
                            gpui::transparent_black()
                        })
                        .when(here, |d| d.bg(fill))
                        .hover(|s| s.bg(cx.theme().sidebar_accent))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(SidebarEvent::JumpToTask(id.clone()))
                        }))
                        .child(agent_icon(self.container_up(name), look(Some(a.state)), cx))
                        .child(div().flex_none().pl_2().child(name.to_owned()))
                        .child(div().truncate().text_color(muted).child(a.task.clone())),
                );
        }
        // Short-lived Claude runs (Ask Claude, clone set-up) at the bottom; they come and go.
        for (i, t) in self.queue.iter().flat_map(|q| q.temp.iter()).enumerate() {
            let label = SharedString::from(format!("Temp: {}", t.label));
            agents = agents.child(
                h_flex()
                    .id(("temp-line", i))
                    .gap_2()
                    .px_2()
                    .text_xs()
                    .text_color(muted)
                    .child(
                        Icon::new(gpui_kit_assets::IconName::Hourglass)
                            .small()
                            .text_color(cx.theme().info),
                    )
                    .child(div().truncate().pl_2().child(label.clone()))
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(label.clone()).build(window, cx)
                    }),
            );
        }

        // Folded, Agents is just its title and Recent takes the room.
        let folded = self.folded.contains(&Fold::Agents);
        let height = panel::panels(cx).agents_height.filter(|_| !folded);
        let agents = match height {
            Some(_) => {
                crate::hover_scroll::hover_scroll("sidebar-agents", &self.agents_scroll, agents)
                    .into_any_element()
            }
            None => agents.into_any_element(),
        };
        let queue_line = h_flex()
            .px_2()
            .gap_2()
            .justify_between()
            .text_sm()
            .child(h_flex().gap_2().child(queue_button).child(if paused {
                "Queue paused"
            } else {
                "Queue running"
            }))
            .child(div().text_color(muted).child(format!("{busy} / {limit}")));
        let head = h_flex()
            .justify_between()
            .pr_1()
            .child(self.section_head(Fold::Agents, cx))
            .child(self.token_menu(cx));
        let theme = cx.theme();
        v_flex()
            .relative()
            .flex_none()
            .when_some(height, |d, h| d.h(px(h)))
            .when(!folded, |d| d.child(panel::agents_divider(cx)))
            .gap_2()
            .pt_2()
            .border_t_1()
            .border_color(theme.sidebar_border)
            .child(head)
            .when(!folded, |d| d.child(queue_line).child(agents))
            .child(
                h_flex()
                    .px_1()
                    .justify_between()
                    .child(bell_box)
                    .child(h_flex().child(search).child(ask)),
            )
    }
}

#[cfg(test)]
mod tests {
    use pabrica_core::fixtures::FakeState;

    use super::*;

    #[test]
    fn active_agents_put_waiting_on_you_first() {
        let state = FakeState::sample();
        let board = state.board(&BoardFilter::default());
        let active = active_agents(&board);
        let first_running = active
            .iter()
            .position(|a| a.state != SessionState::WaitingHuman)
            .unwrap_or(active.len());
        assert!(
            active[first_running..]
                .iter()
                .all(|a| a.state != SessionState::WaitingHuman)
        );
    }

    #[test]
    fn the_session_state_picks_the_look() {
        assert_eq!(look(None), Look::Asleep);
        assert_eq!(look(Some(SessionState::Idle)), Look::Asleep);
        assert_eq!(look(Some(SessionState::Running)), Look::Busy);
        assert_eq!(look(Some(SessionState::WaitingHuman)), Look::Blocked);
    }

    #[test]
    fn a_container_started_by_compose_still_names_its_clone() {
        let f = |l: &str| super::container_folder(l);
        assert_eq!(
            f(r"c:\Dev\ws\1|c:\Dev\ws\1\.devcontainer").as_deref(),
            Some(r"c:\Dev\ws\1")
        );
        assert_eq!(
            f(r"|C:\Dev\ws\2\.devcontainer").as_deref(),
            Some(r"C:\Dev\ws\2")
        );
        assert_eq!(f(r"|C:\Dev\other"), None, "not a dev container");
        assert_eq!(f("|"), None);
    }

    #[test]
    fn only_dev_container_repos_give_container_agents() {
        let cfg = serde_json::json!({ "repos": [
            { "id": "cc-workspaces", "devcontainer": true, "pool": ["C:\\Dev\\cc-workspaces\\1"] },
            { "id": "gss", "pool": ["C:\\Dev\\gss\\2"] },
        ]});
        let names = container_agents(&cfg);
        assert!(names.contains_key("ccw-1"));
        assert!(!names.contains_key("gss-2"));
    }

    #[test]
    fn the_idle_zzz_fits_in_the_room_above_the_list() {
        // The icon sits 1px down in its line; anything above that comes out of the list's top room.
        let top = ZZZ.iter().map(|z| z.1).fold(f32::MAX, f32::min);
        assert!(top + 1.0 >= -AGENTS_TOP_ROOM, "top z at {top}");
    }

    #[test]
    fn the_working_ring_is_thin_and_shares_the_icon_centre() {
        assert_eq!(ring_offset() + RING / 2.0, ICON_BOX / 2.0);
        let svg = std::str::from_utf8(THIN_RING).unwrap();
        assert!(svg.starts_with("<svg") && svg.contains("stroke-width=\"1.2\""));
    }

    #[test]
    fn every_agent_gets_a_line_and_idle_ones_have_no_task() {
        let agent = |name: &str| pabrica_core::Agent {
            id: pabrica_core::AgentId::from(name),
            name: name.into(),
            role: pabrica_core::AgentRole::Dynamic,
            model: pabrica_core::ModelPolicy::Dynamic,
            enabled: true,
            skills: Default::default(),
        };
        let roster = [agent("ccw-1"), agent("ccw-2")];
        let busy = |who: &str| ActiveAgent {
            task_id: TaskId::from("task_1"),
            agent: who.into(),
            task: "Review".into(),
            state: SessionState::Running,
        };
        let active = [busy("ccw-2"), busy("Claude app")];
        let lines = agent_lines(&roster, &active);
        let names: Vec<_> = lines.iter().map(|(n, a)| (*n, a.is_some())).collect();
        assert_eq!(
            names,
            [("ccw-1", false), ("ccw-2", true), ("Claude app", true)]
        );
    }

    #[test]
    fn unread_is_counted_per_group_and_skips_resolved() {
        use pabrica_core::NotificationKind as K;
        let note = |kind: K, resolved: bool| {
            let mut n = FakeState::sample().notifications[0].clone();
            n.kind = kind;
            n.resolved_at = resolved.then(chrono::Utc::now);
            n
        };
        let counts = unread_by_group(&[
            note(K::Mention, false),
            note(K::ClaudeAnswered, false),
            note(K::AgentQuestion, false),
            note(K::MergeReady, true),
        ]);
        assert_eq!(counts.get(&NotifyGroup::Mentions), Some(&2));
        assert_eq!(counts.get(&NotifyGroup::WaitingOnMe), Some(&1));
        assert_eq!(counts.get(&NotifyGroup::Prs), None);
    }

    #[test]
    fn hover_lists_six_unread_titles_then_a_count() {
        let titles: Vec<String> = (1..=8).map(|i| format!("n{i}")).collect();
        let text = hover_list("Mentions", Some(&titles));
        assert!(text.starts_with("Mentions\n• n1"));
        assert!(text.ends_with("• n6\nand 2 more"));
        assert_eq!(hover_list("PRs", None), "PRs\nNothing unread");
    }

    #[test]
    fn token_switches_patch_manual_kinds() {
        let off = manual_kinds_patch(&BTreeSet::new(), TaskKind::CodeReview, false);
        assert_eq!(
            off,
            serde_json::json!({ "orchestrator": { "manual_kinds": ["code_review"] } })
        );
        let current: BTreeSet<_> = [TaskKind::CodeReview].into();
        let on = manual_kinds_patch(&current, TaskKind::CodeReview, true);
        assert_eq!(
            on,
            serde_json::json!({ "orchestrator": { "manual_kinds": [] } })
        );
    }

    #[test]
    fn the_agents_menu_ticks_follow_the_state_it_reads() {
        let mut manual = BTreeSet::new();
        let ticks = token_ticks(&manual, true);
        assert_eq!(ticks.len(), TOKEN_KINDS.len() + 1);
        assert_eq!(ticks[0], (None, "Agents pick up work on their own", false));
        assert!(ticks[1..].iter().all(|t| t.2));
        // Ticking off one kind changes only its own box, as the open menu redraws.
        set_manual(&mut manual, TaskKind::FixCi, false);
        let ticks = token_ticks(&manual, false);
        assert!(ticks[0].2);
        let off: Vec<_> = ticks.iter().filter(|t| !t.2).map(|t| t.0).collect();
        assert_eq!(off, [Some(TaskKind::FixCi)]);
    }

    #[test]
    fn j_and_k_walk_into_a_submenu_and_back_out() {
        assert_eq!(sub_step(None, 3, true), Some(0), "j enters the submenu");
        assert_eq!(sub_step(Some(1), 3, true), Some(2));
        assert_eq!(sub_step(Some(2), 3, true), None, "j off the end leaves it");
        assert_eq!(
            sub_step(Some(0), 3, false),
            None,
            "k off the top is the line"
        );
        assert_eq!(sub_step(None, 0, true), None, "no submenu: the next line");
    }

    #[test]
    fn the_board_submenu_lists_all_then_every_row_kind() {
        let entries = kind_entries();
        assert_eq!(entries[0], (None, "All".to_owned()));
        assert_eq!(entries.len(), RowKind::ALL.len() + 1);
        let names: Vec<_> = entries.iter().map(|e| e.1.as_str()).collect();
        for want in [
            "Features",
            "Bugs",
            "PR reviews",
            "Work items",
            "Personal",
            "Prompts",
        ] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
    }

    #[test]
    fn folding_a_section_saves_the_set_and_reads_back() {
        let mut folded = BTreeSet::new();
        let patch = fold_patch(&mut folded, Fold::Agents);
        assert_eq!(
            patch,
            serde_json::json!({ "ui": { "sidebar": { "collapsed_sections": ["agents"] } } })
        );
        fold_patch(&mut folded, Fold::Pinned);
        let config = serde_json::json!({ "ui": { "sidebar": {
            "collapsed_sections": ["pinned", "agents", "nonsense"]
        } } });
        assert_eq!(folded_sections(&config), folded);
        // A second click unfolds.
        let patch = fold_patch(&mut folded, Fold::Agents);
        assert_eq!(
            patch["ui"]["sidebar"]["collapsed_sections"],
            serde_json::json!(["pinned"])
        );
        assert!(folded_sections(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn every_page_has_a_route_and_keys() {
        for p in Page::ALL {
            assert!(
                ActiveKeys::default()
                    .label(page_action(p).as_ref())
                    .is_some()
            );
            let r = page_route(p);
            assert!(!matches!(r, Route::Entity(_)));
        }
    }
}

/// The pabrica logo: a factory that puffs smoke while any agent is working.
fn factory_logo(working: bool, smoke: gpui::Hsla) -> impl IntoElement {
    use gpui::{Animation, AnimationExt as _};
    // One puff, starting `phase` of the way through the cycle, rising and fading from the chimney.
    let puff = |i: usize, phase: f32| {
        div()
            .absolute()
            .left(px(3.0 + i as f32 * 2.0))
            .top(px(0.0))
            .size(px(3.0))
            .rounded_full()
            .bg(smoke)
            .with_animation(
                ("smoke", i),
                Animation::new(std::time::Duration::from_millis(1800)).repeat(),
                move |d, delta| {
                    let t = (delta + phase) % 1.0;
                    d.top(px(-1.0 - t * 9.0))
                        .left(px(3.0 + i as f32 * 2.0 + t * 3.0))
                        .opacity(0.8 * (1.0 - t))
                },
            )
    };
    div()
        .relative()
        .flex_none()
        .child(Icon::new(gpui_kit_assets::IconName::Factory))
        .when(working, |d| {
            d.child(puff(0, 0.0))
                .child(puff(1, 0.33))
                .child(puff(2, 0.66))
        })
}

/// The image a pin shows: its own icon, else `/favicon.ico` on its site.
fn pin_icon_url(pin: &pabrica_config::PinConfig) -> String {
    if let Some(icon) = pin.icon.as_ref().filter(|i| !i.trim().is_empty()) {
        return icon.clone();
    }
    match pin.url.find("://").map(|i| i + 3) {
        Some(start) => {
            let end = pin.url[start..]
                .find('/')
                .map_or(pin.url.len(), |e| start + e);
            format!("{}/favicon.ico", &pin.url[..end])
        }
        None => String::new(),
    }
}

/// A pinned page being dragged: its index and title.
#[derive(Clone)]
struct DragPin(usize, SharedString);

/// What follows the pointer while a pin is dragged.
struct PinGhost(SharedString);

impl Render for PinGhost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(theme.sidebar_accent)
            .text_color(theme.sidebar_accent_foreground)
            .text_sm()
            .shadow_md()
            .child(self.0.clone())
    }
}

/// `list` with the item at `from` moved to `to`; out of range leaves it as it was.
pub fn moved<T: Clone>(list: &[T], from: usize, to: usize) -> Vec<T> {
    let mut out = list.to_vec();
    if from < out.len() && to < out.len() {
        let item = out.remove(from);
        out.insert(to, item);
    }
    out
}

impl Sidebar {
    /// Drops pin `from` on pin `to`'s place and saves the new order to `ui.pins`.
    /// Alt+K / Alt+J: moves the pin under the cursor up or down, as dragging it does.
    fn move_pin_by(&mut self, by: isize, cx: &mut Context<Self>) {
        let shown = self.shown_pins().len();
        let Some(from) = self
            .cursor
            .checked_sub(Page::ALL.len())
            .filter(|p| *p < shown)
        else {
            return;
        };
        let to = from.saturating_add_signed(by).min(shown - 1);
        self.move_pin(from, to, cx);
    }

    fn move_pin(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from == to {
            return;
        }
        self.pins = moved(&self.pins, from, to);
        self.cursor = Page::ALL.len() + to;
        cx.notify();
        let patch = serde_json::json!({ "ui": { "pins": self.pins } });
        let engine = self.engine.clone();
        cx.spawn(async move |_, _| {
            let _ = engine.call(Command::ConfigPatch { patch }).await;
        })
        .detach();
    }

    /// Takes `ui.pins` from config and starts loading any icon not seen yet.
    fn set_pins(&mut self, config: &serde_json::Value, cx: &mut Context<Self>) {
        self.pins = config
            .pointer("/ui/pins")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        for pin in self.pins.clone() {
            let url = pin_icon_url(&pin);
            if url.is_empty() || self.favicons.contains_key(&url) {
                continue;
            }
            self.favicons.insert(url.clone(), None);
            let engine = self.engine.clone();
            cx.spawn(async move |this, cx| {
                let image = crate::webview::fetch_icon(engine, url.clone())
                    .await
                    .map(|(format, b)| std::sync::Arc::new(gpui::Image::from_bytes(format, b)));
                let _ = this.update(cx, |s, cx| {
                    s.favicons.insert(url, image);
                    cx.notify();
                });
            })
            .detach();
        }
    }
}

#[cfg(test)]
mod pin_tests {
    use super::*;

    #[test]
    fn dragging_a_pin_moves_it_to_the_place_it_is_dropped_on() {
        let pins = ["a", "b", "c", "d"];
        assert_eq!(
            moved(&pins, 0, 2),
            ["b", "c", "a", "d"],
            "down: lands after c"
        );
        assert_eq!(
            moved(&pins, 3, 1),
            ["a", "d", "b", "c"],
            "up: lands before b"
        );
        assert_eq!(moved(&pins, 1, 3), ["a", "c", "d", "b"], "to the end");
        assert_eq!(moved(&pins, 1, 9), pins, "out of range: unchanged");
    }

    #[test]
    fn a_pin_uses_its_own_icon_or_its_site_favicon() {
        let pin = |url: &str, icon: Option<&str>| pabrica_config::PinConfig {
            title: "x".into(),
            url: url.into(),
            icon: icon.map(Into::into),
        };
        assert_eq!(
            pin_icon_url(&pin("https://loop.cloud.microsoft/p/abc", None)),
            "https://loop.cloud.microsoft/favicon.ico"
        );
        assert_eq!(
            pin_icon_url(&pin("https://example.com", None)),
            "https://example.com/favicon.ico"
        );
        assert_eq!(
            pin_icon_url(&pin("https://example.com/a", Some("https://cdn/i.png"))),
            "https://cdn/i.png"
        );
        assert_eq!(
            pin_icon_url(&pin("https://example.com/a", Some(" "))),
            "https://example.com/favicon.ico"
        );
    }
}

/// A service light in the status bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Light {
    /// Not set up, or not reachable: grey.
    Down,
    /// Signed out, rate limited or refused: red.
    Error,
    /// Working: green.
    Up,
}

/// The worst light among the accounts whose provider id starts with `prefix`, and why.
pub fn provider_light(health: &[pabrica_core::IntegrationHealth], prefix: &str) -> (Light, String) {
    use pabrica_core::HealthState as H;
    let mine: Vec<_> = health
        .iter()
        .filter(|h| h.id.as_str().starts_with(prefix))
        .collect();
    if mine.is_empty() {
        return (Light::Down, "not set up".into());
    }
    let light = |h: &pabrica_core::IntegrationHealth| match h.state {
        H::Connected => Light::Up,
        H::AuthFailed | H::RateLimited => Light::Error,
        H::Unreachable => Light::Down,
    };
    let worst = mine
        .iter()
        .map(|h| light(h))
        .min_by_key(|l| match l {
            Light::Error => 0,
            Light::Down => 1,
            Light::Up => 2,
        })
        .unwrap_or(Light::Down);
    let why = mine
        .iter()
        .map(|h| {
            let state = match h.state {
                H::Connected => "connected",
                H::AuthFailed => "sign-in failed",
                H::RateLimited => "rate limited",
                H::Unreachable => "unreachable",
            };
            let who = h
                .identity
                .as_deref()
                .map(|i| format!(" as {i}"))
                .unwrap_or_default();
            let msg = h
                .message
                .as_deref()
                .map(|m| format!(": {m}"))
                .unwrap_or_default();
            format!("{}: {state}{who}{msg}", h.id.as_str())
        })
        .collect::<Vec<_>>()
        .join("\n");
    (worst, why)
}

/// Pages whose feature is switched off in a `config.get` reply (`features.devops: false`).
pub fn pages_off(config: &serde_json::Value) -> Vec<Page> {
    let off = |k: &str| {
        config.pointer(&format!("/features/{k}")) == Some(&serde_json::Value::Bool(false))
    };
    [("devops", Page::Devops)]
        .into_iter()
        .filter_map(|(k, p)| off(k).then_some(p))
        .collect()
}

/// The connectors with something set up in a `config.get` reply: an Azure DevOps or GitHub
/// account, or a DevOps environment with a cluster (`k8s`) or with AWS details or log groups (`aws`).
pub fn connectors_on(config: &serde_json::Value) -> BTreeSet<&'static str> {
    let filled = |v: Option<&serde_json::Value>| match v {
        Some(serde_json::Value::String(s)) => !s.is_empty(),
        Some(serde_json::Value::Array(a)) => !a.is_empty(),
        _ => false,
    };
    let envs = if pages_off(config).contains(&Page::Devops) {
        &[]
    } else {
        config
            .pointer("/devops/environments")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or_default()
    };
    let in_region = |e: &serde_json::Value, k: &str| {
        e.get("regions")
            .and_then(|r| r.as_array())
            .is_some_and(|r| r.iter().any(|r| filled(r.get(k))))
    };
    let k8s = |e: &serde_json::Value| filled(e.pointer("/kube/context")) || in_region(e, "context");
    let aws = |e: &serde_json::Value| {
        ["/aws/profile", "/aws/region", "/log_groups"]
            .iter()
            .any(|p| filled(e.pointer(p)))
            || in_region(e, "region")
    };
    [
        ("ado", filled(config.pointer("/integrations/ado"))),
        ("github", filled(config.pointer("/integrations/github"))),
        ("k8s", envs.iter().any(k8s)),
        ("aws", envs.iter().any(aws)),
    ]
    .into_iter()
    .filter_map(|(slug, on)| on.then_some(slug))
    .collect()
}

/// Kubernetes (`k8s`) or AWS (`aws`) light from on-demand `devops.*` calls: grey until the
/// DevOps page has fetched, red if any cluster or source failed last time, else green.
pub fn devops_light(health: &[pabrica_core::IntegrationHealth], prefix: &str) -> (Light, String) {
    use pabrica_core::HealthState as H;
    let mine: Vec<_> = health
        .iter()
        .filter(|h| h.id.as_str().split(':').next() == Some(prefix))
        .collect();
    if mine.is_empty() {
        return (
            Light::Down,
            "Not checked yet. Opening the DevOps page checks it.".into(),
        );
    }
    let failed = mine.iter().any(|h| h.state != H::Connected);
    let why = mine
        .iter()
        .map(|h| {
            let name = h.id.as_str().split_once(':').map_or("", |(_, n)| n);
            let when = h
                .last_poll
                .map(|t| {
                    format!(
                        " at {}",
                        t.with_timezone(&chrono::Local).format("%-I:%M %p")
                    )
                })
                .unwrap_or_default();
            match &h.message {
                Some(m) => format!("{name}: failed{when}: {m}"),
                None => format!("{name}: connected{when}"),
            }
        })
        .collect::<Vec<_>>()
        .join(
            "
",
        );
    (if failed { Light::Error } else { Light::Up }, why)
}

/// Claude's light: red when a usage window refuses, green once limits are known, else grey.
pub fn claude_light(limits: Option<&pabrica_core::limits::ClaudeLimits>) -> (Light, String) {
    use pabrica_core::limits::LimitStatus as S;
    let Some(l) = limits.filter(|l| !l.is_empty()) else {
        return (Light::Down, "no usage reported yet".into());
    };
    let windows = [("5 hour", &l.five_hour), ("7 day", &l.seven_day)];
    let refused = windows
        .iter()
        .any(|(_, w)| w.as_ref().is_some_and(|w| w.status == S::Rejected));
    let why = windows
        .iter()
        .filter_map(|(name, w)| {
            w.as_ref()
                .map(|w| format!("{name}: {}% used", w.used_pct.unwrap_or(0)))
        })
        .collect::<Vec<_>>()
        .join(", ");
    (if refused { Light::Error } else { Light::Up }, why)
}

impl Sidebar {
    /// TFS, GitHub and Claude icons for the status bar, coloured by their light. A click opens
    /// that service's Settings section; hover shows the full detail, wrapped.
    pub fn service_lights(sidebar: &gpui::Entity<Self>, cx: &gpui::App) -> AnyElement {
        let this = sidebar.read(cx);
        let theme = cx.theme();
        let color = |l: Light| match l {
            Light::Up => theme.success,
            Light::Error => theme.danger,
            Light::Down => theme.muted_foreground,
        };
        let lights = [
            (
                "svc-ado",
                Icon::new(gpui_kit_assets::IconName::SquareKanban),
                "Azure DevOps",
                "ado",
                provider_light(&this.health, "ado"),
            ),
            (
                "svc-github",
                Icon::new(IconName::Github),
                "GitHub",
                "github",
                provider_light(&this.health, "github"),
            ),
            (
                "svc-claude",
                Icon::new(IconName::Bot),
                "Claude",
                "usage",
                claude_light(this.queue.as_ref().map(|q| &q.claude_limits)),
            ),
            (
                "svc-k8s",
                Icon::new(gpui_kit_assets::IconName::ShipWheel),
                "Kubernetes",
                "devops",
                devops_light(&this.health, "k8s"),
            ),
            (
                "svc-aws",
                Icon::new(gpui_kit_assets::IconName::Cloud),
                "AWS",
                "devops",
                devops_light(&this.health, "aws"),
            ),
        ];
        let mut row = h_flex().gap_2().items_center();
        for (id, icon, name, slug, (light, why)) in lights {
            let key = id.trim_start_matches("svc-");
            if key != "claude" && !this.connectors.contains(key) {
                continue;
            }
            let sidebar = sidebar.clone();
            row = row.child(
                div()
                    .id(id)
                    .cursor_pointer()
                    .child(icon.xsmall().text_color(color(light)))
                    .on_click(move |_, _, cx| {
                        sidebar.update(cx, |_, cx| {
                            cx.emit(SidebarEvent::Go(Route::Settings(Some(slug.into()))))
                        })
                    })
                    .tooltip(move |window, cx| {
                        let why = why.clone();
                        gpui_component::tooltip::Tooltip::element(move |_, _| {
                            // Errors carry long URLs: wrap them rather than run off the screen.
                            v_flex()
                                .max_w(px(560.0))
                                .gap_1()
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                                .children(
                                    why.lines()
                                        .map(|l| div().whitespace_normal().child(l.to_owned())),
                                )
                        })
                        .build(window, cx)
                    }),
            );
        }
        row.into_any_element()
    }
}

#[cfg(test)]
mod light_tests {
    use super::*;
    use pabrica_core::{HealthState, IntegrationHealth};

    fn h(id: &str, state: HealthState) -> IntegrationHealth {
        IntegrationHealth {
            id: id.into(),
            state,
            identity: None,
            last_poll: None,
            rate: None,
            message: None,
        }
    }

    #[test]
    fn a_provider_shows_its_worst_account() {
        assert_eq!(provider_light(&[], "github").0, Light::Down);
        let up = [h("github:github.com", HealthState::Connected)];
        assert_eq!(provider_light(&up, "github").0, Light::Up);
        assert_eq!(provider_light(&up, "ado").0, Light::Down);
        let mixed = [
            h("ado:tfs", HealthState::Connected),
            h("ado:tfs2", HealthState::AuthFailed),
        ];
        assert_eq!(provider_light(&mixed, "ado").0, Light::Error);
        assert_eq!(
            provider_light(&[h("ado:tfs", HealthState::Unreachable)], "ado").0,
            Light::Down
        );
    }

    #[test]
    fn a_light_shows_only_for_a_connector_that_is_set_up() {
        let on = |c: serde_json::Value| connectors_on(&c).into_iter().collect::<Vec<_>>();
        assert!(on(serde_json::json!({})).is_empty());
        assert_eq!(
            on(serde_json::json!({
                "integrations": { "github": [{ "id": "github:github.com" }], "ado": [] },
                "devops": { "environments": [{ "name": "int", "kube": { "context": "int" } }] },
            })),
            ["github", "k8s"]
        );
        assert_eq!(
            on(serde_json::json!({ "devops": { "environments": [
                { "name": "x", "regions": [{ "name": "AU", "region": "ap-southeast-2" }] },
                { "name": "y", "kube": { "context": "" } },
            ] } })),
            ["aws"]
        );
    }

    #[test]
    fn a_switched_off_feature_hides_its_page_and_lights() {
        let cfg = |on: bool| {
            serde_json::json!({
                "features": { "devops": on },
                "devops": { "environments": [{ "name": "int", "kube": { "context": "int" } }] },
            })
        };
        assert!(pages_off(&cfg(true)).is_empty());
        assert!(
            pages_off(&serde_json::json!({})).is_empty(),
            "on unless said"
        );
        assert_eq!(pages_off(&cfg(false)), [Page::Devops]);
        assert!(connectors_on(&cfg(false)).is_empty());
        assert!(connectors_on(&cfg(true)).contains("k8s"));
    }

    #[test]
    fn devops_lights_are_grey_until_checked_then_red_on_any_failure() {
        assert_eq!(devops_light(&[], "k8s").0, Light::Down);
        let ok = h("k8s:integration", HealthState::Connected);
        let mut bad = h("k8s:staging", HealthState::Unreachable);
        bad.message = Some("sign in with aws sso login".into());
        assert_eq!(devops_light(std::slice::from_ref(&ok), "k8s").0, Light::Up);
        assert_eq!(
            devops_light(std::slice::from_ref(&ok), "aws").0,
            Light::Down,
            "other prefix"
        );
        let (light, why) = devops_light(&[ok, bad], "k8s");
        assert_eq!(light, Light::Error);
        assert!(
            why.contains("staging: failed: sign in with aws sso login"),
            "{why}"
        );
        assert!(why.contains("integration: connected"), "{why}");
    }

    #[test]
    fn claude_is_red_only_when_a_window_refuses() {
        use pabrica_core::limits::{ClaudeLimits, LimitStatus, LimitWindow};
        assert_eq!(claude_light(None).0, Light::Down);
        let mut l = ClaudeLimits {
            five_hour: Some(LimitWindow::default()),
            seven_day: None,
        };
        assert_eq!(claude_light(Some(&l)).0, Light::Up);
        l.five_hour.as_mut().unwrap().status = LimitStatus::Rejected;
        assert_eq!(claude_light(Some(&l)).0, Light::Error);
    }
}
