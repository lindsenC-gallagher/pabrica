//! The left sidebar: pages with badges, recent items, agents and queue state. Owned by S10.
//!
//! Modelled on the cc-workspaces sidebar. `Ctrl+0` focuses it, arrows move, Enter opens,
//! `p` pins, `Ctrl+B` or the header button collapses it to icons, labelled on hover.

use gpui::{
    Action, AnyElement, App, Context, EventEmitter, FocusHandle, Focusable, FontWeight, Hsla,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Task, Window, div, prelude::FluentBuilder, px,
};
use std::collections::{BTreeMap, BTreeSet};

use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{
    ActiveTheme, Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    h_flex,
    menu::{DropdownMenu, PopupMenuItem},
    v_flex,
};
use pabrica_core::{
    BoardFilter, BoardSnapshot, Command, EngineHandle, EntityRef, Notification, NotifyGroup,
    OrchestratorState, Page, RecentItem, Reply, Route, SessionState, TaskId, TaskKind, TaskStatus,
    TodoFilter, Topic, Topics,
};

use crate::keymap::{
    self, ActiveKeys, AskClaude, OpenFeed, OpenPalette, OpenSelected, SelectNext, SelectPrev,
    ShowBoard, ShowHistory, ShowSettings, ShowTodo, TogglePin,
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
}

/// Agent work that runs without being asked, so it spends tokens (the Agents menu, U24).
pub const TOKEN_KINDS: [(TaskKind, &str); 10] = [
    (TaskKind::PrSummary, "Summarise PRs you review"),
    (TaskKind::CodeReview, "Code review PRs you review"),
    (TaskKind::AddressComment, "Fix bot review comments"),
    (TaskKind::TriageComment, "Triage people's review comments"),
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
    if on {
        next.remove(&kind);
    } else {
        next.insert(kind);
    }
    serde_json::json!({ "orchestrator": { "manual_kinds": next } })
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
    pub page: Page,
    cursor: usize,
    focus: FocusHandle,
    recent: Vec<RecentItem>,
    blocked: u32,
    answered: u32,
    todo_due: u32,
    unread: BTreeMap<NotifyGroup, u32>,
    /// Unread titles per group, newest first, for the icons' hover list.
    unread_titles: BTreeMap<NotifyGroup, Vec<String>>,
    /// `orchestrator.manual_kinds`: token-spending work switched off.
    manual_kinds: BTreeSet<TaskKind>,
    queue: Option<OrchestratorState>,
    active: Vec<ActiveAgent>,
    _watch: Task<()>,
}

impl EventEmitter<SidebarEvent> for Sidebar {}

impl Focusable for Sidebar {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

const TOPICS: [Topic; 6] = [
    Topic::Board,
    Topic::Sessions,
    Topic::History,
    Topic::Todo,
    Topic::Notifications,
    Topic::Orchestrator,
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
            focus: cx.focus_handle(),
            recent: Vec::new(),
            blocked: 0,
            answered: 0,
            todo_due: 0,
            unread: BTreeMap::new(),
            unread_titles: BTreeMap::new(),
            manual_kinds: BTreeSet::new(),
            queue: None,
            active: Vec::new(),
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
            let config = engine.call(Command::ConfigGet).await;
            let _ = this.update(cx, |s, cx| {
                if let Ok(Reply::Board(b)) = board {
                    s.blocked = b.counts.blocked;
                    s.answered = b.counts.answered;
                    s.active = active_agents(&b);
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
                if let Ok(Reply::Config(c)) = config {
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

    /// Pauses a running queue or resumes a paused one.
    fn set_token_kind(&mut self, kind: TaskKind, on: bool, cx: &mut Context<Self>) {
        let patch = manual_kinds_patch(&self.manual_kinds, kind, on);
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let _ = engine.call(Command::ConfigPatch { patch }).await;
            let _ = this.update(cx, |s, cx| s.refresh(cx));
        })
        .detach();
    }

    /// The Agents header's menu: what runs by itself and spends tokens.
    fn token_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let manual = self.manual_kinds.clone();
        let paused = self.queue.as_ref().is_some_and(|q| q.paused);
        Button::new("token-menu")
            .icon(gpui_kit_assets::IconName::SlidersHorizontal)
            .ghost()
            .xsmall()
            .tooltip("What agents do on their own (spends tokens)")
            .dropdown_menu(move |mut menu, _, _| {
                let queue = this.clone();
                menu = menu
                    .item(
                        PopupMenuItem::new("Agents pick up work on their own")
                            .checked(!paused)
                            .on_click(move |_, _, cx| {
                                let _ = queue.update(cx, |s, cx| s.toggle_queue(cx));
                            }),
                    )
                    .separator();
                for (kind, label) in TOKEN_KINDS {
                    let on = !manual.contains(&kind);
                    let this = this.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(on).on_click(
                        move |_, _, cx| {
                            let _ = this.update(cx, |s, cx| s.set_token_kind(kind, !on, cx));
                        },
                    ));
                }
                menu
            })
    }

    pub fn toggle_queue(&mut self, cx: &mut Context<Self>) {
        let cmd = if self.queue.as_ref().is_some_and(|q| q.paused) {
            Command::OrchestratorResume
        } else {
            Command::OrchestratorPause
        };
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let _ = engine.call(cmd).await;
            let _ = this.update(cx, |s, cx| s.refresh(cx));
        })
        .detach();
    }

    /// Pages, then recent items.
    fn len(&self) -> usize {
        Page::ALL.len() + self.recent.len()
    }

    /// Where recent item `j` (0-based) goes, for `Alt+1` to `Alt+9`.
    pub fn recent_route(&self, j: usize) -> Option<Route> {
        self.route_at(Page::ALL.len() + j)
    }

    fn route_at(&self, ix: usize) -> Option<Route> {
        match Page::ALL.get(ix) {
            Some(p) => Some(page_route(*p)),
            None => self
                .recent
                .get(ix - Page::ALL.len())
                .map(|r| Route::Entity(r.target.clone())),
        }
    }

    fn open(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.cursor = ix;
        if let Some(r) = self.route_at(ix) {
            cx.emit(SidebarEvent::Go(r));
        }
    }

    fn toggle_pin(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self
            .cursor
            .checked_sub(Page::ALL.len())
            .and_then(|i| self.recent.get(i))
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
        Page::Settings => Route::Settings(None),
    }
}

fn page_icon(p: Page) -> IconName {
    match p {
        Page::Board => IconName::LayoutDashboard,
        Page::Todo => IconName::CircleCheck,
        Page::History => IconName::BookOpen,
        Page::Settings => IconName::Settings,
    }
}

fn page_action(p: Page) -> Box<dyn Action> {
    match p {
        Page::Board => Box::new(ShowBoard),
        Page::Todo => Box::new(ShowTodo),
        Page::History => Box::new(ShowHistory),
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
        .with_size(px(28.0))
        .tooltip(format!("{tip}  {keys}"))
        .on_click(move |_, window, cx| panel::set_sidebar_collapsed(!collapsed, window, cx))
}

fn section(label: &'static str, cx: &App) -> impl IntoElement {
    div()
        .px_2()
        .pt_2()
        .pb_1()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(label)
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
        }

        let mut recent = v_flex().gap_0p5();
        if !collapsed {
            if !self.recent.is_empty() {
                recent = recent.child(section("Recent", cx));
            }
            for (j, item) in self.recent.iter().enumerate() {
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
                if let Some(keys) = keymap::open_recent(j).and_then(|a| keys_of(a.as_ref(), cx)) {
                    right = right.child(div().text_xs().text_color(muted).child(keys));
                }
                let icon = Icon::new(entity_icon(&item.target))
                    .small()
                    .text_color(muted)
                    .into_any_element();
                let i = Page::ALL.len() + j;
                let title = SharedString::from(item.title.clone());
                recent = recent.child(self.row(i, focused, icon, title, right, cx).text_sm());
            }
        }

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
                        t.child(Icon::new(gpui_kit_assets::IconName::Factory))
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
            .on_action(cx.listener(|s, _: &SelectPrev, _, cx| {
                s.cursor = s.cursor.saturating_sub(1);
                cx.notify();
            }))
            .on_action(cx.listener(|s, _: &SelectNext, _, cx| {
                s.cursor = (s.cursor + 1).min(s.len().saturating_sub(1));
                cx.notify();
            }))
            .on_action(cx.listener(|s, _: &OpenSelected, _, cx| s.open(s.cursor, cx)))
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
            .child(
                div()
                    .id("sidebar-recent")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scrollbar()
                    .child(recent),
            )
            .child(self.footer(cx));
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
        if focused && i == self.cursor {
            row = row.border_color(theme.ring);
        }
        row
    }

    fn footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let paused = self.queue.as_ref().is_some_and(|q| q.paused);
        let ask_keys = keys_of(&AskClaude, cx).unwrap_or_default();
        let search_keys = keys_of(&OpenPalette, cx).unwrap_or_default();
        let feed_keys = keys_of(&OpenFeed, cx).unwrap_or_default();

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
            let head = match group {
                NotifyGroup::Other => format!("Other notifications  {feed_keys}"),
                g => g.label().to_owned(),
            };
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
        let mut agents = v_flex().gap_0p5();
        for (i, a) in self.active.iter().take(4).enumerate() {
            let id = a.task_id.clone();
            let dot = if a.state == SessionState::WaitingHuman {
                status_color(TaskStatus::Blocked, cx)
            } else {
                status_color(TaskStatus::InProgress, cx)
            };
            agents =
                agents.child(
                    h_flex()
                        .id(("active-agent", i))
                        .gap_2()
                        .px_2()
                        .rounded_sm()
                        .text_xs()
                        .cursor_pointer()
                        .hover(|s| s.bg(cx.theme().sidebar_accent))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(SidebarEvent::JumpToTask(id.clone()))
                        }))
                        .child(div().flex_none().size(px(6.0)).rounded_full().bg(dot))
                        .child(div().flex_none().child(a.agent.clone()))
                        .child(div().truncate().text_color(muted).child(a.task.clone())),
                );
        }
        if self.active.len() > 4 {
            agents = agents.child(
                div()
                    .px_2()
                    .text_xs()
                    .text_color(muted)
                    .child(format!("and {} more", self.active.len() - 4)),
            );
        }

        let theme = cx.theme();
        v_flex()
            .gap_2()
            .pt_2()
            .border_t_1()
            .border_color(theme.sidebar_border)
            .child(
                h_flex()
                    .justify_between()
                    .pr_1()
                    .child(section("Agents", cx))
                    .child(self.token_menu(cx)),
            )
            .child(
                h_flex()
                    .px_2()
                    .gap_2()
                    .justify_between()
                    .text_sm()
                    .child(h_flex().gap_2().child(queue_button).child(if paused {
                        "Queue paused"
                    } else {
                        "Queue running"
                    }))
                    .child(div().text_color(muted).child(format!("{busy} / {limit}"))),
            )
            .child(agents)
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
