//! The left sidebar: pages with badges, recent items, agents and queue state. Owned by S10.
//!
//! Modelled on the cc-workspaces sidebar. `Ctrl+0` focuses it, arrows move, Enter opens,
//! `p` pins, `Ctrl+B` or the header button collapses it to icons, labelled on hover.

use gpui::{
    Action, App, Context, EventEmitter, FocusHandle, Focusable, FontWeight, InteractiveElement,
    IntoElement, ParentElement, StatefulInteractiveElement, Styled, Task, Window, div,
    prelude::FluentBuilder, px,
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
    BoardFilter, Command, DevopsView, EngineHandle, EntityRef, NotifyGroup, OrchestratorState,
    Page, RecentItem, Reply, Route, RowKind, SessionState, TaskId, TaskKind, TodoFilter, Topic,
    Topics,
};

use crate::keymap::{
    ActiveKeys, ShowBoard, ShowDevops, ShowHistory, ShowRest, ShowSettings, ShowTimesheet, ShowTodo,
};
use crate::panel::{self, Side};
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
            RowKind::Personal | RowKind::Pabrica => k.label().to_owned(),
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

    fn keys(self) -> &'static str {
        match self {
            Fold::Pinned => "Z P",
            Fold::Recent => "Z R",
            Fold::Agents => "Z A",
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
    /// A tab is in front of the page, so no page is lit.
    pub(crate) tab_front: bool,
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
    /// PagerDuty alerts not acknowledged, and the shift I am on.
    alerts: u32,
    on_call: Option<pabrica_core::OnCall>,
    /// My open GitHub PRs, for the PRs entry's numbers.
    pub(crate) my_prs: crate::prs::MyPrs,
    /// The same from my board rows, the fallback when the search fails.
    board_prs: crate::prs::MyPrs,
    /// The last `author:@me` search's hits, the poll it followed, and when it ran.
    pr_hits: Option<Vec<pabrica_core::RemoteHit>>,
    pr_seen: Option<pabrica_core::Timestamp>,
    pr_at: Option<std::time::Instant>,
    unread: BTreeMap<NotifyGroup, u32>,
    /// Unread titles per group, newest first, for the icons' hover list.
    unread_titles: BTreeMap<NotifyGroup, Vec<String>>,
    /// Sections folded to their title, from `ui.sidebar.collapsed_sections`.
    folded: BTreeSet<Fold>,
    /// A folded section that is open while the cursor is in it.
    peek: Option<Fold>,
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
    /// The pages scroll too, in a window too low for them.
    nav_scroll: gpui::ScrollHandle,
    /// The cursor moved, so the next draw brings its line into view.
    cursor_moved: bool,
    /// The same for the line of another page or DevOps view.
    page_moved: bool,
    agents_scroll: gpui::ScrollHandle,
    /// How tall Agents and the whole sidebar were drawn last.
    drawn: (gpui::Pixels, gpui::Pixels),
    /// The token menu is open.
    token_open: bool,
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
            tab_front: false,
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
            my_prs: Default::default(),
            alerts: 0,
            on_call: None,
            board_prs: Default::default(),
            pr_hits: None,
            pr_seen: None,
            pr_at: None,
            unread: BTreeMap::new(),
            unread_titles: BTreeMap::new(),
            manual_kinds: BTreeSet::new(),
            connectors: BTreeSet::new(),
            off: Vec::new(),
            folded: BTreeSet::new(),
            peek: None,
            board_kind: None,
            devops_view: DevopsView::default(),
            queue: None,
            active: Vec::new(),
            recent_scroll: gpui::ScrollHandle::new(),
            nav_scroll: gpui::ScrollHandle::new(),
            cursor_moved: false,
            page_moved: false,
            agents_scroll: gpui::ScrollHandle::new(),
            drawn: Default::default(),
            roster: Vec::new(),
            container_agents: Default::default(),
            containers_up: Default::default(),
            _docker: None,
            token_open: false,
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
            let incidents = engine.call(Command::IncidentList).await;
            let on_call = engine.call(Command::IncidentOnCall).await;
            let _ = this.update(cx, |s, cx| {
                if let Ok(Reply::Board(b)) = board {
                    s.blocked = b.counts.blocked;
                    s.answered = b.counts.answered;
                    s.active = active_agents(&b);
                    s.board_prs = crate::prs::mine_on_board(&b.rows);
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
                let github = match &config {
                    Ok(Reply::Config(c)) => Some(crate::prs::github_ids(c)),
                    _ => None,
                };
                if let Ok(Reply::Config(c)) = config {
                    s.set_pins(&c, cx);
                    s.container_agents = container_agents(&c);
                    if s._docker.is_none() && !s.container_agents.is_empty() {
                        s._docker = Some(s.watch_containers(cx));
                    }
                    s.folded = folded_sections(&c);
                    s.peek = s.peek.filter(|f| s.folded.remove(f));
                    s.connectors = connectors_on(&c);
                    s.off = pages_off(&c);
                    // Switched off, the engine still has the incidents of its last read.
                    let on = c.pointer("/pagerduty/enabled") == Some(&true.into());
                    (s.alerts, s.on_call) = match (incidents, on_call) {
                        (Ok(Reply::Incidents(i)), Ok(Reply::OnCall(shift))) if on => {
                            let new = |i: &&pabrica_core::Incident| {
                                i.status == pabrica_core::IncidentStatus::Triggered
                            };
                            (i.iter().filter(new).count() as u32, shift)
                        }
                        _ => (0, None),
                    };
                    s.manual_kinds = c
                        .pointer("/orchestrator/manual_kinds")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .unwrap_or_default();
                }
                if let Ok(Reply::Orchestrator(q)) = queue {
                    s.queue = Some(q);
                }
                if let Some(ids) = github {
                    s.search_my_prs(ids, cx);
                }
                s.my_prs = crate::prs::pick(s.pr_hits.as_deref(), s.board_prs);
                s.cursor = s.cursor.min(s.len().saturating_sub(1));
                cx.notify();
            });
        })
        .detach();
    }

    /// Searches GitHub for my open PRs after a new poll, at most every half minute and only
    /// with quota to spare; the board's rows count meanwhile.
    fn search_my_prs(&mut self, ids: Vec<pabrica_core::ProviderId>, cx: &mut Context<Self>) {
        let poll = crate::prs::newest_poll(&self.health, &ids, chrono::Utc::now());
        let since = self.pr_at.map(|t| t.elapsed());
        if !crate::prs::search_due(poll, self.pr_seen, since) {
            return;
        }
        (self.pr_seen, self.pr_at) = (poll, Some(std::time::Instant::now()));
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let reply = engine
                .call(Command::SearchRemote {
                    text: crate::prs::MINE_QUERY.into(),
                    providers: ids,
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                s.pr_hits = match reply {
                    Ok(Reply::RemoteHits(h)) => Some(h),
                    _ => None,
                };
                s.my_prs = crate::prs::pick(s.pr_hits.as_deref(), s.board_prs);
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
        self.page_moved |= self.page != page;
        self.page = page;
        if let Some(i) = Page::ALL.iter().position(|p| *p == page) {
            self.cursor = i;
        }
        cx.notify();
    }

    /// A tab came in front of the page, or left: the page is lit only while it shows.
    pub fn set_tab_front(&mut self, front: bool, cx: &mut Context<Self>) {
        if self.tab_front != front {
            self.tab_front = front;
            cx.notify();
        }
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

    pub fn toggle_token_menu(&mut self, cx: &mut Context<Self>) {
        self.token_open = !self.token_open;
        cx.notify();
    }

    /// The Agents header's menu: what runs by itself and spends tokens. A popover of boxes, not a
    /// menu, so it stays open while you tick; Esc or a click outside closes it.
    fn token_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let trigger = Button::new("token-menu")
            .debug_selector(|| "token-menu".into())
            .icon(gpui_kit_assets::IconName::SlidersHorizontal)
            .ghost()
            .xsmall()
            .tooltip(format!(
                "What agents do on their own, which spends tokens  {}",
                keys_of(&crate::keymap::ToggleTokenMenu, cx).unwrap_or_default()
            ));
        let shut = this.clone();
        Popover::new("token-popover")
            .open(self.token_open)
            .on_open_change(move |open, _, cx| {
                let open = *open;
                let _ = shut.update(cx, |s, cx| {
                    s.token_open = open;
                    cx.notify();
                });
            })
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
                            .on_click(move |on, window, cx| {
                                let on = *on;
                                let _ = this.update(cx, |s, cx| match kind {
                                    Some(kind) => s.set_token_kind(kind, on, cx),
                                    None => s.toggle_queue(window, cx),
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

    /// The ticks of the token menu.
    #[cfg(test)]
    pub(crate) fn token_ticked(&self) -> Vec<bool> {
        let paused = self.queue.as_ref().is_some_and(|q| q.paused);
        let ticks = token_ticks(&self.manual_kinds, paused);
        ticks.into_iter().map(|t| t.2).collect()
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
                        .filter(|(_, p)| labels.iter().any(|l| pabrica_core::same_folder(l, p)))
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

    pub fn toggle_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pause = !self.queue.as_ref().is_some_and(|q| q.paused);
        let cmd = match pause {
            true => Command::OrchestratorPause,
            false => Command::OrchestratorResume,
        };
        if let Some(q) = self.queue.as_mut() {
            q.paused = !q.paused;
        }
        cx.notify();
        let engine = self.engine.clone();
        cx.spawn_in(window, async move |this, cx| {
            let done = engine.call(cmd).await.is_ok();
            let _ = this.update_in(cx, |s, window, cx| {
                s.refresh(cx);
                if pause && done {
                    crate::running::ask(engine, None, window, cx);
                }
            });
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
                        let d = d.bg(fill).border_1().border_color(edge);
                        d.relative().child(self.cursor_mark(cx))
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
            self.page_moved = true;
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
                    .relative()
                    .when(on, |d| d.child(self.page_mark(cx)))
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
                        let d = d.bg(fill).border_1().border_color(edge);
                        d.relative().child(self.cursor_mark(cx))
                    })
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.set_devops_view(view, cx);
                        cx.emit(SidebarEvent::DevopsView(view));
                    }))
                    .gap_2()
                    .child(div().child(view.label()))
                    .when(view == DevopsView::Pagerduty, |d| {
                        d.children(self.shift_dot(cx))
                    })
                    .child(div().flex_1())
                    .when(view == DevopsView::Pagerduty, |d| {
                        d.children(self.alert_badge(cx))
                    })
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

    #[cfg(test)]
    pub(crate) fn set_pager(&mut self, alerts: u32, on_call: Option<pabrica_core::OnCall>) {
        (self.alerts, self.on_call) = (alerts, on_call);
    }

    /// The sections by whether they are folded and hold the cursor.
    #[cfg(test)]
    pub(crate) fn folds(&self) -> Vec<(bool, bool, usize)> {
        let of = |f: &Fold| {
            let shut = self.shut(*f);
            let on = !shut && self.section(*f).contains(&self.cursor);
            (shut, on, self.lines_of(*f))
        };
        Fold::ALL.iter().map(of).collect()
    }

    #[cfg(test)]
    pub(crate) fn fold_all(&mut self) {
        self.folded.extend(Fold::ALL);
        self.cursor = 0;
    }

    #[cfg(test)]
    pub(crate) fn is_folded(&self, key: &str) -> bool {
        self.folded.iter().any(|f| f.key() == key)
    }

    /// Folds or unfolds a section and saves the set to `ui.sidebar.collapsed_sections`.
    fn toggle_fold(&mut self, fold: Fold, cx: &mut Context<Self>) {
        // A section open only for the cursor is saved as folded.
        let mut saved = self.folded.clone();
        saved.extend(self.peek.filter(|p| *p != fold));
        let patch = fold_patch(&mut saved, fold);
        fold_patch(&mut self.folded, fold);
        self.peek = self.peek.filter(|p| *p != fold);
        self.cursor = self.cursor.min(self.len().saturating_sub(1));
        cx.notify();
        let engine = self.engine.clone();
        cx.spawn(async move |_, _| {
            let _ = engine.call(Command::ConfigPatch { patch }).await;
        })
        .detach();
    }

    /// Moves the top edge of Agents by `by` px, as dragging it does. `None` fits its content.
    fn size_agents(&mut self, by: Option<f32>, cx: &mut Context<Self>) {
        if self.is_collapsed(cx) || self.folded.contains(&Fold::Agents) {
            return;
        }
        let (drawn, all) = (f32::from(self.drawn.0), f32::from(self.drawn.1));
        let now = crate::panel::panels(cx).agents_height.unwrap_or(drawn);
        let to = by.map(|by| crate::panel::agents_height(now + by, all));
        crate::panel::update(cx, |p| p.agents_height = to);
        cx.notify();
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
            .tooltip(move |window, cx| {
                let does = if folded { "Unfold" } else { "Fold" };
                let mut says = format!("{does}  {}", fold.keys());
                if fold == Fold::Agents && !folded {
                    says += "\nTaller, shorter, fit  Alt+Shift+Up, Alt+Shift+Down, =";
                }
                gpui_component::tooltip::Tooltip::new(says).build(window, cx)
            })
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

    /// How many lines a section has when it is open.
    fn lines_of(&self, fold: Fold) -> usize {
        match fold {
            Fold::Pinned => self.pins.len(),
            Fold::Recent => self.recent.len(),
            Fold::Agents => self.agent_tasks().len(),
        }
    }

    /// The lines of a section that show now.
    fn section(&self, fold: Fold) -> std::ops::Range<usize> {
        match fold {
            Fold::Pinned => Page::ALL.len()..self.recent_start(),
            Fold::Recent => self.recent_start()..self.agents_start(),
            Fold::Agents => self.agents_start()..self.len(),
        }
    }

    /// Opens the folded section next to the cursor's, if there is one, and goes into it.
    fn step_into_folded(&mut self, down: bool, cx: &mut Context<Self>) -> bool {
        let mut near = Fold::ALL.to_vec();
        if down {
            near.retain(|f| self.section(*f).start > self.cursor || self.shut(*f));
            near.retain(|f| self.section(*f).start == self.shown_from(self.cursor + 1, true));
        } else {
            near.retain(|f| self.section(*f).end == self.cursor);
            near.reverse();
        }
        let next = near.into_iter().find(|f| self.lines_of(*f) > 0);
        let Some(fold) = next.filter(|f| self.shut(*f)) else {
            return false;
        };
        self.folded.remove(&fold);
        let was = self.peek.replace(fold);
        let lines = self.section(fold);
        self.go_to(if down { lines.start } else { lines.end - 1 }, cx);
        if let Some(was) = was {
            self.fold_again(was);
        }
        true
    }

    fn shut(&self, fold: Fold) -> bool {
        self.folded.contains(&fold)
    }

    /// Folds a section that was open for the cursor; the cursor's line does not change.
    fn fold_again(&mut self, fold: Fold) {
        let lines = self.section(fold);
        if self.cursor >= lines.end {
            self.cursor -= lines.len();
        } else if self.cursor >= lines.start {
            self.cursor = lines.start.saturating_sub(1);
        }
        self.folded.insert(fold);
    }

    /// Folds the section open for the cursor again once the cursor, or the keys, left it.
    fn end_peek(&mut self, focused: bool) {
        let left = |f: &mut Fold| !focused || !self.section(*f).contains(&self.cursor);
        let mut peek = self.peek;
        if let Some(fold) = peek.take_if(left) {
            self.peek = None;
            self.fold_again(fold);
        }
    }

    /// `j`: into the submenu under the cursor, through it, then on to the next line.
    fn step_down(&mut self, cx: &mut Context<Self>) {
        match sub_step(self.sub, self.sub_len(self.cursor, cx), true) {
            Some(n) => {
                self.sub = Some(n);
                self.cursor_moved = true;
                cx.notify();
            }
            None if self.step_into_folded(true, cx) => {}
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
            self.cursor_moved = true;
            return cx.notify();
        }
        if self.step_into_folded(false, cx) {
            return;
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
        self.cursor_moved = true;
        self.scroll_to_cursor(cx);
        cx.notify();
    }

    /// Goes in the page line or submenu entry with the cursor.
    fn cursor_mark(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        crate::reading_cursor::mark(cx, |s: &mut Self, b| {
            if std::mem::take(&mut s.cursor_moved) {
                crate::reading_cursor::bring_into_view(&s.nav_scroll, b);
            }
        })
    }

    /// In the line of the page that shows.
    fn page_mark(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        crate::reading_cursor::mark(cx, |s: &mut Self, b| {
            // A submenu that just opened is not in the scroll height yet, so look again next time.
            s.page_moved &= !crate::reading_cursor::in_view(&s.nav_scroll, b);
            if s.page_moved {
                crate::reading_cursor::bring_into_view(&s.nav_scroll, b);
            }
        })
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
        if item.pinned {
            let (engine, target) = (engine.clone(), item.target.clone());
            let label = format!("Unpinned {}", crate::undo::quoted(&item.title));
            crate::undo::push(
                label,
                move |cx| {
                    let cmd = Command::HistoryPin {
                        target,
                        pinned: true,
                    };
                    let task = async move { engine.call(cmd).await };
                    gpui::AppContext::background_spawn(cx, task).detach();
                },
                cx,
            );
        }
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
        Page::Rest => Route::Rest,
        Page::Logs => Route::Logs,
        Page::Timesheet => Route::Timesheet,
        Page::Prs => Route::Prs,
        Page::Settings => Route::Settings(None),
    }
}

fn page_icon(p: Page) -> IconName {
    match p {
        Page::Board => IconName::LayoutDashboard,
        Page::Todo => IconName::CircleCheck,
        Page::History => IconName::BookOpen,
        Page::Devops => IconName::Network,
        Page::Rest => IconName::Globe,
        Page::Logs => IconName::FileText,
        Page::Timesheet => IconName::Calendar,
        Page::Prs => IconName::Github,
        Page::Settings => IconName::Settings,
    }
}

fn page_action(p: Page) -> Box<dyn Action> {
    match p {
        Page::Board => Box::new(ShowBoard),
        Page::Todo => Box::new(ShowTodo),
        Page::History => Box::new(ShowHistory),
        Page::Devops => Box::new(ShowDevops),
        Page::Rest => Box::new(ShowRest),
        Page::Logs => Box::new(crate::keymap::ShowLogs),
        Page::Timesheet => Box::new(ShowTimesheet),
        Page::Prs => Box::new(crate::keymap::ShowPrs),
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

mod agents;
mod lights;
mod pins;
mod render;
#[cfg(test)]
mod tests;

pub use agents::*;
pub use lights::*;
pub use pins::*;
