//! The DevOps page: one view at a time (Dashboards, Logs, AWS, Kubernetes, PagerDuty), picked
//! from the sidebar. All but PagerDuty read the environment picked at the top. Every call runs
//! only while its view shows. See `docs/specs/devops.md`.

mod copy;
mod health;
mod highlight;
mod incidents;
#[cfg(test)]
mod keys_tests;
mod kube;
mod kube_table;
mod lines;
mod live;
mod manage;
mod metrics;
mod model;
mod notebook;
mod pd_web;
mod pod_log;
#[cfg(test)]
mod pod_log_tests;
mod runbooks;
pub(crate) mod time_range;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::form_frame::named_box;
use crate::reading_cursor::Move;
use crate::tab_scroll::tab_row;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable,
    HighlightStyle, InteractiveElement, IntoElement, MouseButton, ParentElement, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window,
    div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem, ShowContextMenu};
use gpui_component::popover::Popover;
use gpui_component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_component::table::{DataTable, TableEvent, TableState};
use gpui_component::{
    ActiveTheme, Disableable, Selectable, Sizable, WindowExt as _, h_flex, v_flex,
};
use pabrica_config::{DevopsConfig, Panel};
use pabrica_core::{
    AwsStatus, Command, DevopsView, EngineHandle, Incident, IncidentStatus, KubeKind, LogLine,
    LogMode, LogQuery, LogResult, PodDetail, PodFilter, PodList, PodLogLine, Reply, ResourceList,
    Route,
};

pub use model::*;

use copy::{copy, copy_item, sel};
use kube::*;
use kube_table::KubeTable;

gpui::actions!(
    devops,
    [
        ShowDashboards,
        ShowLogs,
        ShowAws,
        ShowKubernetes,
        ShowPagerduty,
        SignIn,
        NextTab,
        PrevTab,
        NextEnv,
        PrevEnv,
        NextRegion,
        PrevRegion,
        FocusFilter,
        Refresh,
        ToggleFavourites,
        OpenColumns,
        Back,
        Follow,
        ToggleMode,
        Search,
        SaveToDashboard,
        NewDashboard,
        Manage,
        DeleteDashboard,
        IncidentDown,
        IncidentUp,
        AckIncident,
        ResolveIncident,
        TogglePodDock,
        FocusTable,
        RowDown,
        RowUp,
        OpenRow,
        ExpandRow,
        CollapseRow,
        LeaveTable,
        PickRange,
        PickRefresh,
        RangeBack,
        RangeForward,
        ZoomOut,
        ToggleUtc,
        ReloadFiles,
        NewPrometheus,
        OpenFolder,
        PodInTab,
        PodDetails,
        OpenPagerduty,
        OpenRunbook,
        /// Runs the selected cell of the open runbook, and selects the next.
        RunNext,
        /// The chat of the selected question, in Ask Claude.
        OpenAsk,
        /// The links and diagrams of the open runbook, to pick by key.
        PickLink,
        /// The trace of the line with the cursor, on Logs.
        OpenTrace,
        /// Every trace of the results, or of the dashboard, to pick by key.
        PickTrace,
        /// The CloudWatch link of the line with the cursor, on Logs.
        CopyLink,
        /// The pod table's columns, to sort by one.
        SortBy,
        /// Star the pod with the cursor, or its namespace.
        StarRow,
        /// Show one line of a chart, or add and remove one.
        PickChartLine,
        ToggleChartLine
    ]
);

/// The page's key context: its keys work anywhere in it, the filters included.
pub const CONTEXT: &str = "DevopsPage";
/// AWS sign-in ("login"); a modifier, so typing in the filters is not taken.
pub const SIGN_IN_KEYS: &str = "ctrl-shift-l";
// Every key has a modifier (or is F5 or Esc), so typing in the filters is never taken.
const TAB_HINT: &str = "Ctrl+PgUp/PgDn";
const ENV_KEYS: &str = "alt-e";
const REGION_KEYS: &str = "alt-r";
const FILTER_KEYS: &str = "ctrl-f";
const REFRESH_KEYS: &str = "f5";
const FAVS_KEYS: &str = "alt-a";
const COLUMNS_KEYS: &str = "alt-c";
const FOLLOW_KEYS: &str = "alt-f";
const MODE_KEYS: &str = "alt-m";
const SEARCH_KEYS: &str = "ctrl-enter";
const SAVE_KEYS: &str = "ctrl-s";
const NEW_DASH_KEYS: &str = "ctrl-n";
const MANAGE_KEYS: &str = "ctrl-e";
const DELETE_DASH_KEYS: &str = "ctrl-shift-delete";
const ACK_KEYS: &str = "ctrl-shift-a";
const RESOLVE_KEYS: &str = "ctrl-shift-r";
const DOCK_KEYS: &str = "alt-d";
/// The keys go to the details of the open pod, and back to its log.
const INFO_KEYS: &str = "alt-i";
/// Focuses the pod table; plain, like j and k, so it stays out of the filters.
const TABLE_KEYS: &str = "t";
/// The traces: `t` goes to the table on Kubernetes, and to this list on Logs and a dashboard.
const TRACE_KEYS: &str = "t";
const LINK_COPY_KEYS: &str = "y";
const SORT_KEYS: &str = "s";
const STAR_KEYS: &str = "*";
/// The pod table with the keys.
const TABLE: &str = "DevopsPage > DataTable";

struct Bound;
impl gpui::Global for Bound {}

fn bind(cx: &mut App) {
    use gpui::KeyBinding as K;
    if cx.has_global::<Bound>() {
        return;
    }
    cx.set_global(Bound);
    let c = Some(CONTEXT);
    cx.bind_keys(crate::reading_cursor::bindings("DevopsPage && !Input"));
    cx.bind_keys(crate::keymap::jump_bindings(TABLE));
    cx.bind_keys(crate::keymap::half_bindings(TABLE));
    cx.bind_keys([
        // From a text box too: Manage and its form are mostly boxes.
        K::new("pagedown", crate::reading_cursor::PageDown, c),
        K::new("pageup", crate::reading_cursor::PageUp, c),
        K::new(SIGN_IN_KEYS, SignIn, c),
        K::new("ctrl-1", ShowDashboards, c),
        K::new("ctrl-2", ShowLogs, c),
        K::new("ctrl-3", ShowAws, c),
        K::new("ctrl-4", ShowKubernetes, c),
        K::new("ctrl-5", ShowPagerduty, c),
        K::new("ctrl-pagedown", NextTab, c),
        K::new("ctrl-pageup", PrevTab, c),
        K::new(ENV_KEYS, NextEnv, c),
        K::new("alt-shift-e", PrevEnv, c),
        K::new(REGION_KEYS, NextRegion, c),
        K::new("alt-shift-r", PrevRegion, c),
        K::new(FILTER_KEYS, FocusFilter, c),
        K::new(REFRESH_KEYS, Refresh, c),
        K::new(FAVS_KEYS, ToggleFavourites, c),
        K::new(COLUMNS_KEYS, OpenColumns, c),
        K::new("escape", Back, c),
        K::new(FOLLOW_KEYS, Follow, c),
        K::new(MODE_KEYS, ToggleMode, c),
        K::new(SEARCH_KEYS, Search, c),
        K::new(SAVE_KEYS, SaveToDashboard, c),
        K::new(NEW_DASH_KEYS, NewDashboard, c),
        K::new(MANAGE_KEYS, Manage, c),
        K::new(DELETE_DASH_KEYS, DeleteDashboard, c),
        K::new("alt-down", IncidentDown, c),
        K::new("alt-up", IncidentUp, c),
        K::new(ACK_KEYS, AckIncident, c),
        K::new(RESOLVE_KEYS, ResolveIncident, c),
        K::new(DOCK_KEYS, TogglePodDock, c),
        K::new(TABLE_KEYS, FocusTable, Some("DevopsPage && !Input")),
        K::new("j", RowDown, Some(TABLE)),
        K::new("k", RowUp, Some(TABLE)),
        K::new("enter", OpenRow, Some(TABLE)),
        K::new("l", ExpandRow, Some(TABLE)),
        K::new("h", CollapseRow, Some(TABLE)),
        K::new("escape", LeaveTable, Some(TABLE)),
        K::new("alt-n", PickRange, c),
        K::new("alt-o", PickRefresh, c),
        K::new("alt-,", RangeBack, c),
        K::new("alt-.", RangeForward, c),
        K::new("alt-z", ZoomOut, c),
        K::new("alt-u", ToggleUtc, c),
        K::new("shift-f5", ReloadFiles, c),
        K::new("alt-y", NewPrometheus, c),
        K::new("ctrl-shift-o", OpenFolder, c),
        K::new("alt-x", PodInTab, c),
        K::new(INFO_KEYS, PodDetails, c),
        K::new("ctrl-o", OpenPagerduty, c),
        K::new(runbooks::OPEN_KEYS, OpenRunbook, c),
        K::new("shift-enter", RunNext, Some("DevopsPage && !Input")),
        K::new(notebook::OPEN_CHAT_KEYS, OpenAsk, c),
        K::new(runbooks::LINK_KEYS, PickLink, Some("DevopsPage && !Input")),
        K::new(
            "enter",
            OpenTrace,
            Some("DevopsPage && !Input && !DataTable"),
        ),
        K::new(TRACE_KEYS, PickTrace, Some("DevopsPage && !Input")),
        K::new(LINK_COPY_KEYS, CopyLink, Some("DevopsPage && !Input")),
        K::new(SORT_KEYS, SortBy, Some("DevopsPage && !Input")),
        K::new(STAR_KEYS, StarRow, Some("DevopsPage && !Input")),
        K::new(
            metrics::LINE_KEYS,
            PickChartLine,
            Some("DevopsPage && !Input"),
        ),
        K::new(
            metrics::ADD_LINE_KEYS,
            ToggleChartLine,
            Some("DevopsPage && !Input"),
        ),
    ]);
}

/// The view each of `Ctrl+1` to `Ctrl+5` shows, in sidebar order.
pub fn view_keys(view: DevopsView) -> String {
    let i = DevopsView::ALL.iter().position(|v| *v == view).unwrap_or(0);
    format!("Ctrl+{}", i + 1)
}

fn hint(keys: &str) -> impl IntoElement + use<> {
    crate::keymap::key_hint(&crate::keymap::display_keys(keys))
}

/// Scrolls a body that has no cursor.
fn scroll_to(scroll: &ScrollHandle, m: Move, window: &Window) {
    let (at, end) = (scroll.offset(), -scroll.max_offset().y);
    let y = match m {
        Move::Lines(n) => at.y - window.line_height() * n,
        Move::HalfPages(n) => at.y - scroll.bounds().size.height * 0.5 * n,
        Move::Top => px(0.),
        Move::Bottom => end,
        Move::To(y) => px(-y),
    };
    scroll.set_offset(gpui::point(at.x, y.max(end).min(px(0.))));
}

type PodTable = TableState<KubeTable>;

/// The row the table's cursor is on, by what it is of: its place changes when the list does.
fn selected_key(t: &PodTable) -> Option<(usize, RowKey)> {
    let ix = t.selected_row()?;
    Some((ix, t.delegate().key(ix)?))
}

/// The cursor back on that row, or on the one that has its place now.
fn select_key(
    t: &mut PodTable,
    was: Option<(usize, RowKey)>,
    cx: &mut Context<PodTable>,
) -> Option<usize> {
    let (ix, key) = was?;
    let d = t.delegate();
    let n = d.lines.len();
    let same = (0..n).find(|&i| d.key(i).as_ref() == Some(&key));
    let to = same.unwrap_or(ix.min(n.saturating_sub(1)));
    let moves = n > 0 && t.selected_row() != Some(to);
    moves.then(|| {
        t.set_selected_row(to, cx);
        to
    })
}

/// `i` steps `n` items forward or back, wrapping.
fn step(i: Option<usize>, n: usize, forward: bool) -> usize {
    match (i, forward) {
        (None, _) => 0,
        (Some(i), true) => (i + 1) % n,
        (Some(i), false) => (i + n - 1) % n,
    }
}

/// Lines a log list draws at most; the rest are counted.
const MAX_LINES: usize = 2000;
/// Rows a dashboard panel draws.
const PANEL_ROWS: usize = 40;
/// How often the open pod's log is tailed.
const LOG_POLL: Duration = Duration::from_secs(2);

/// The page asks the shell to go somewhere, so the route, history and sidebar follow.
#[derive(Clone, Debug, PartialEq)]
pub enum DevopsEvent {
    Go(Route),
    /// Open the AWS sign-in tab: PowerShell in `dir` with `aws sso login --profile <profile>` typed.
    SignIn {
        profile: String,
        dir: Option<String>,
    },
    /// Show the pod pane in an app tab.
    PodTab,
    /// Show this chat in Ask Claude.
    Chat(pabrica_core::ChatId),
    /// A runbook is for this new incident, and I want it to open by itself.
    Runbook(String),
}

impl EventEmitter<DevopsEvent> for DevopsPage {}

/// Where a dragged pod pane header was dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PodSpot {
    Right,
    Bottom,
    Tab,
}

/// The pod pane's header while it is dragged; drop it on an edge or the tab strip.
#[derive(Clone)]
pub struct DragPod(pub SharedString);

struct PodGhost(SharedString);

impl Render for PodGhost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .px_3()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme.primary)
            .bg(theme.secondary)
            .shadow_lg()
            .opacity(0.92)
            .text_sm()
            .child(self.0.clone())
    }
}

/// The DevOps page's pod pane in an app tab: drawn by the page, so the live log keeps running.
pub struct PodTab {
    page: Entity<DevopsPage>,
    _sub: Subscription,
}

impl PodTab {
    pub fn new(page: Entity<DevopsPage>, cx: &mut Context<Self>) -> Self {
        let _sub = cx.observe(&page, |_, _, cx| cx.notify());
        Self { page, _sub }
    }

    /// The tab's title: the open pod, if any.
    pub fn title(&self, cx: &App) -> String {
        match &self.page.read(cx).open_pod {
            Some((_, ns, name)) => format!("Pod: {ns} / {name}"),
            None => "Pod".into(),
        }
    }
}

impl Focusable for PodTab {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.page.read(cx).focus.clone()
    }
}

impl Render for PodTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = self.page.update(cx, |p, cx| {
            p.open_pod.is_some().then(|| p.render_pod_pane(window, cx))
        });
        let muted = cx.theme().muted_foreground;
        // The page is not drawn while its pod shows here, so this has its focus and its keys.
        let focus = self.page.read(cx).focus.clone();
        crate::reading_cursor::on_moves(div(), cx, |this: &mut Self, m, w, cx| {
            this.page.update(cx, |p, cx| p.move_in_pod(m, w, cx))
        })
        .map(|d| {
            self.page.update(cx, |_, cx| {
                let d = d.on_action(
                    cx.listener(|p, _: &ShowContextMenu, w, cx| p.pick_item_menu(w, cx)),
                );
                crate::item_menu::on_key(d, cx)
            })
        })
        .key_context(CONTEXT)
        .track_focus(&focus)
        .on_action(cx.listener(|this, _: &PodDetails, w, cx| {
            this.page.update(cx, |p, cx| p.pod_details(w, cx))
        }))
        .on_action(
            cx.listener(|this, _: &Follow, _, cx| this.page.update(cx, |p, cx| p.follow_log(cx))),
        )
        .on_action(cx.listener(|this, _: &Back, w, cx| {
            match this.page.read(cx).info.contains_focused(w, cx) {
                true => this.page.update(cx, |p, cx| p.pod_details(w, cx)),
                false => cx.propagate(),
            }
        }))
        .size_full()
        .bg(cx.theme().background)
        .child(pane.unwrap_or_else(|| {
            div()
                .p_4()
                .text_color(muted)
                .child("No pod open.")
                .into_any_element()
        }))
    }
}

enum PanelData {
    Loading,
    Pods(PodList),
    Logs(LogResult),
    Failed(String),
}

/// Which list of CloudWatch lines a line belongs to, for its "Copy all lines".
#[derive(Clone, Copy)]
enum LinesOf {
    Results,
    Trace,
    Panel(usize, usize),
}

type PodKey = (String, String, String);

/// What shows in the page's body: the view, its log or metrics dashboard, and Manage or its form.
type Body = (DevopsView, Option<usize>, Option<usize>, bool, bool);

pub struct DevopsPage {
    engine: EngineHandle,
    cfg: DevopsConfig,
    view: DevopsView,
    /// A route named the view, so the remembered one must not replace it when config loads.
    view_chosen: bool,
    /// Config has been read once; nothing is fetched before, so the right environment is used.
    loaded: bool,
    focus: FocusHandle,
    // Kubernetes
    pods: Option<PodList>,
    /// Deployments, services and the rest, for the kind picked.
    resources: Option<ResourceList>,
    pods_busy: bool,
    pod_filter: Entity<InputState>,
    table: Entity<TableState<KubeTable>>,
    /// Rows the cursor was put back on when the list changed: that is no click, so nothing opens.
    kept_rows: Vec<usize>,
    open_pod: Option<PodKey>,
    /// The pod pane shows in an app tab of its own, not beside the table.
    pub(crate) pod_in_tab: bool,
    /// The pod header is being dragged; `pod_dragging()` also checks the drag is still live.
    pod_dragging: bool,
    /// The open star-pattern dialog's Enter handler.
    _dialog_sub: Option<Subscription>,
    detail: Option<Result<PodDetail, String>>,
    /// The open pod's log, tailed while its pane shows.
    pod_log: pod_log::PodLog,
    log_errors: Vec<String>,
    log_busy: bool,
    last_log_poll: Option<Instant>,
    /// The Logs search results (or a trace's lines), and the line with the cursor.
    lines_scroll: ScrollHandle,
    lines_cursor: usize,
    /// The scroll of a dashboard, Manage or AWS, and which of them it is of.
    body_scroll: (Body, ScrollHandle),
    /// The page has the keys, as of the last paint: its cursors show full, not dimmed.
    keyed: bool,
    /// The details of the open pod, above its log.
    info: FocusHandle,
    info_scroll: ScrollHandle,
    log_keyed: bool,
    // Logs
    log_filter: Entity<InputState>,
    minutes: Entity<InputState>,
    /// Log groups of the environment to search; none ticked means all.
    groups: Vec<String>,
    mode: LogMode,
    logs: Option<Result<LogResult, String>>,
    logs_busy: bool,
    live: Option<live::Live>,
    /// The trace shown in place of the search result.
    trace: Option<(String, Result<LogResult, String>)>,
    // AWS
    aws: Option<Result<AwsStatus, String>>,
    aws_busy: bool,
    // PagerDuty
    incidents: Option<Result<Vec<Incident>, String>>,
    incidents_busy: bool,
    /// The incident the keys act on.
    pd: incidents::Cursor,
    books: runbooks::Books,
    // Dashboards
    dash_name: Entity<InputState>,
    /// A new title is in that box, not saved yet.
    name_typed: bool,
    /// The dashboard shown.
    last_dashboard: Option<usize>,
    /// Prometheus dashboard files; a picked one is shown in place of a log dashboard.
    /// Each log dashboard's file, beside `cfg.dashboards`; the old config list moved to files once.
    log_paths: Vec<std::path::PathBuf>,
    log_migrated: bool,
    /// The manage panel the gear opens, shown in place of the dashboard.
    manage: Option<manage::Manage>,
    metric_files: Vec<metrics::MetricFile>,
    metrics_pick: Option<usize>,
    metrics_data: HashMap<(usize, metrics::Part), metrics::PanelResult>,
    /// Lines picked in each timeseries panel's legend; a panel not here shows all.
    metrics_legend: HashMap<usize, metrics::LegendPick>,
    metrics_at: Option<Instant>,
    /// The time picker and auto refresh, over the file's own `range` and `refresh_secs`.
    metrics_range: Option<time_range::TimeRange>,
    metrics_refresh: Option<u32>,
    metrics_custom: Entity<InputState>,
    metrics_custom_error: Option<String>,
    panels: HashMap<(usize, usize), PanelData>,
    error: Option<String>,
    /// The Columns menu while open, so Alt+C can open it as a click does.
    columns_menu: Option<(Entity<PopupMenu>, Subscription)>,
    /// The line just ticked in it, so the menu is kept after that pick.
    column_ticked: Option<usize>,
    /// The shell shows the page now (no tab covers it); nothing polls while it is off.
    pub shown: bool,
    last_shown: Option<Instant>,
    last_pods: Option<Instant>,
    _subs: Vec<Subscription>,
    _poll: Task<()>,
}

impl Focusable for DevopsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl DevopsPage {
    pub fn new(engine: EngineHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind(cx);
        let pod_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("text, or status:crash (Ctrl+F)"));
        let page = cx.weak_entity();
        crate::unsaved::watch(&cx.entity(), cx, Self::unsaved, Self::save_unsaved);
        crate::recovery::keep(&cx.entity(), cx, Self::lost);
        let table = cx.new(|cx| {
            TableState::new(KubeTable::new(page), window, cx)
                .col_movable(false)
                .col_selectable(false)
        });
        let log_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("text or trace id (Ctrl+F)"));
        let minutes = cx.new(|cx| InputState::new(window, cx).placeholder("Minutes"));
        minutes.update(cx, |s, cx| s.set_value("60", window, cx));
        let dash_name = cx.new(|cx| InputState::new(window, cx).placeholder("of the dashboard"));
        let metrics_custom =
            cx.new(|cx| InputState::new(window, cx).placeholder("45m, or 09:00 to 12:30"));
        let subs = vec![
            cx.subscribe(&pod_filter, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.sync_table(cx);
                }
            }),
            cx.subscribe_in(
                &table,
                window,
                |this, _, ev: &TableEvent, window, cx| match ev {
                    // A key only moves the selection; Enter, l and h act on it.
                    TableEvent::SelectRow(ix) => {
                        if let Some(i) = this.kept_rows.iter().position(|k| k == ix) {
                            this.kept_rows.remove(i);
                        } else if !window.last_input_was_keyboard() {
                            this.select_row(*ix, cx)
                        }
                    }
                    TableEvent::ColumnWidthsChanged(w) => this.save_widths(w, cx),
                    _ => {}
                },
            ),
            cx.subscribe(&log_filter, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.run_logs(cx);
                }
            }),
            cx.subscribe(&metrics_custom, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.apply_custom_range(cx);
                }
            }),
            cx.subscribe(&dash_name, |this, _, ev: &InputEvent, cx| match ev {
                InputEvent::Change => {
                    this.name_typed = true;
                    cx.notify();
                }
                InputEvent::Blur if crate::unsaved::asking(cx) => {}
                InputEvent::PressEnter { .. } | InputEvent::Blur => this.rename_dashboard(cx),
                _ => {}
            }),
        ];
        // Pods refresh on a timer, but only while the page is on screen (it renders).
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let ok = this.update(cx, |this, cx| {
                    let secs = u64::from(this.cfg.refresh_secs);
                    let due = this
                        .last_pods
                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(secs));
                    let kube = this.shown && this.view == DevopsView::Kubernetes;
                    if secs > 0 && kube && due {
                        this.refresh_pods(cx);
                    }
                    // The open pod's log is tailed only while its pane is on screen.
                    let logs_due = this.last_log_poll.is_none_or(|t| t.elapsed() >= LOG_POLL);
                    if kube && this.open_pod.is_some() && logs_due {
                        this.poll_logs(cx);
                    }
                    if this.shown && this.view == DevopsView::Dashboards {
                        this.tick_metrics(cx);
                    }
                    if this.shown && this.view == DevopsView::Logs {
                        this.tick_live(cx);
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        });
        let mut page = Self {
            engine,
            cfg: DevopsConfig::default(),
            view: DevopsView::default(),
            view_chosen: false,
            loaded: false,
            focus: cx.focus_handle(),
            pods: None,
            resources: None,
            pods_busy: false,
            pod_filter,
            table,
            open_pod: None,
            pod_in_tab: false,
            pod_dragging: false,
            _dialog_sub: None,
            detail: None,
            pod_log: pod_log::PodLog::new(),
            log_errors: Vec::new(),
            log_busy: false,
            last_log_poll: None,
            lines_scroll: ScrollHandle::new(),
            body_scroll: Default::default(),
            lines_cursor: 0,
            kept_rows: Vec::new(),
            keyed: false,
            info: cx.focus_handle().tab_stop(true),
            info_scroll: ScrollHandle::new(),
            log_keyed: false,
            log_filter,
            minutes,
            groups: Vec::new(),
            mode: LogMode::Insights,
            logs: None,
            logs_busy: false,
            live: None,
            trace: None,
            aws: None,
            aws_busy: false,
            incidents: None,
            incidents_busy: false,
            pd: Default::default(),
            books: Default::default(),
            dash_name,
            name_typed: false,
            last_dashboard: None,
            log_paths: Vec::new(),
            log_migrated: false,
            manage: None,
            metric_files: Vec::new(),
            metrics_pick: None,
            metrics_data: HashMap::new(),
            metrics_legend: HashMap::new(),
            metrics_at: None,
            metrics_range: None,
            metrics_refresh: None,
            metrics_custom,
            metrics_custom_error: None,
            panels: HashMap::new(),
            error: None,
            columns_menu: None,
            column_ticked: None,
            shown: false,
            last_shown: None,
            last_pods: None,
            _subs: subs,
            _poll: poll,
        };
        page.reload_metric_files();
        page.load_config(false, cx);
        page
    }

    /// The view shown now.
    pub fn view(&self) -> DevopsView {
        self.view
    }

    /// Shows `view`, or the last one for `None`, and fetches what it needs. Called by the shell
    /// for `Route::Devops`, so the sidebar, palette and `app.navigate` all land here.
    pub fn set_view(&mut self, view: Option<DevopsView>, cx: &mut Context<Self>) {
        let Some(view) = view else {
            return;
        };
        self.view_chosen = true;
        if self.view != view {
            self.view = view;
            if self.cfg.view != Some(view) {
                self.cfg.view = Some(view);
                self.remember(serde_json::json!({ "view": view }), cx);
            }
            self.fetch(cx);
        }
        cx.notify();
    }

    fn go(&mut self, view: DevopsView, cx: &mut Context<Self>) {
        cx.emit(DevopsEvent::Go(Route::Devops(Some(view))));
    }

    /// Saves a `devops.*` setting the page remembers, such as the environment picked.
    fn remember(&self, devops: serde_json::Value, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        let patch = serde_json::json!({ "devops": devops });
        cx.background_spawn(async move {
            let _ = engine.call(Command::ConfigPatch { patch }).await;
        })
        .detach();
    }

    /// The target every view but PagerDuty reads: `integration`, or `integration/US` when the
    /// environment has regions. `None` when none is set up.
    fn env(&self) -> Option<String> {
        self.cfg.current_target()
    }

    pub fn set_env(&mut self, name: String, cx: &mut Context<Self>) {
        if self.cfg.current_env().map(|e| e.name.as_str()) == Some(name.as_str()) {
            return;
        }
        self.cfg.environment = Some(name.clone());
        self.remember(serde_json::json!({ "environment": name }), cx);
        self.refetch(cx);
    }

    pub fn set_region(&mut self, name: String, cx: &mut Context<Self>) {
        if self.cfg.current_region().map(|r| r.name.as_str()) == Some(name.as_str()) {
            return;
        }
        self.cfg.region = Some(name.clone());
        self.remember(serde_json::json!({ "region": name }), cx);
        self.refetch(cx);
    }

    /// The environment switcher for the top bar, shared by every view: one chip per environment,
    /// then one per region when the picked environment has them.
    pub fn switcher(page: &Entity<Self>, cx: &App) -> AnyElement {
        let this = page.read(cx);
        let theme = cx.theme();
        if this.cfg.environments.is_empty() {
            return muted("No environments yet. Add them in Settings → DevOps.", theme)
                .into_any_element();
        }
        // PagerDuty is one account for every environment.
        if this.view == DevopsView::Pagerduty {
            return div().into_any_element();
        }
        let env = this.cfg.current_env().map(|e| e.name.clone());
        let mut bar = h_flex().gap_1();
        for (i, e) in this.cfg.environments.iter().enumerate() {
            let (name, page) = (e.name.clone(), page.clone());
            let mut chip = Button::new(SharedString::from(format!("devops-env-{i}")))
                .label(e.name.clone())
                .small()
                .selected(env.as_deref() == Some(e.name.as_str()))
                .disabled(!this.env_usable(e))
                .on_click(move |_, _, cx| page.update(cx, |p, cx| p.set_env(name.clone(), cx)));
            if !this.env_usable(e) {
                chip = chip.tooltip("Prometheus dashboards only: pick it on Dashboards");
            }
            bar = bar.child(chip);
        }
        if this.cfg.environments.len() > 1 {
            bar = bar.child(hint(ENV_KEYS));
        }
        let regions = this
            .cfg
            .current_env()
            .map(|e| e.regions.clone())
            .unwrap_or_default();
        if !regions.is_empty() {
            let picked = this.cfg.current_region().map(|r| r.name.clone());
            bar = bar.child(div().w(px(1.0)).h(px(16.0)).mx_1().bg(theme.border));
            for (i, r) in regions.into_iter().enumerate() {
                let page = page.clone();
                let on = picked.as_deref() == Some(r.name.as_str());
                let label = if r.region.is_empty() {
                    r.name.clone()
                } else {
                    format!("{} · {}", r.name, r.region)
                };
                bar = bar.child(
                    Button::new(SharedString::from(format!("devops-region-{i}")))
                        .label(label)
                        .small()
                        .selected(on)
                        .on_click(move |_, _, cx| {
                            page.update(cx, |p, cx| p.set_region(r.name.clone(), cx))
                        }),
                );
            }
            bar = bar.child(hint(REGION_KEYS));
        }
        bar.into_any_element()
    }

    /// The AWS profile to sign in to, when something on screen failed for want of an SSO session.
    fn sso_needed(&self) -> Option<String> {
        let mut texts: Vec<&str> = self.error.iter().map(String::as_str).collect();
        if let Some(p) = &self.pods {
            texts.extend(p.errors.iter().map(String::as_str));
        }
        if let Some(r) = &self.resources {
            texts.extend(r.errors.iter().map(String::as_str));
        }
        match &self.logs {
            Some(Ok(l)) => texts.extend(l.errors.iter().map(String::as_str)),
            Some(Err(e)) => texts.push(e),
            None => {}
        }
        match &self.aws {
            Some(Ok(a)) => texts.extend(a.error.as_deref()),
            Some(Err(e)) => texts.push(e),
            None => {}
        }
        let fallback = self.cfg.current_env().map(|e| e.aws.profile.as_str());
        sso_profile(&texts, fallback)
    }

    /// Ctrl+Shift+L or `space m s`: sign in to the profile that failed, else the environment's.
    fn sign_in(&mut self, cx: &mut Context<Self>) {
        let profile = self.sso_needed().or_else(|| {
            self.cfg
                .current_env()
                .map(|e| e.aws.profile.clone())
                .filter(|p| !p.is_empty())
        });
        match profile {
            Some(profile) => cx.emit(DevopsEvent::SignIn {
                profile,
                dir: self.cfg.sign_in_dir.clone(),
            }),
            None => {
                self.error = Some(
                    "This environment has no AWS profile. Set one in Settings → DevOps.".into(),
                );
                cx.notify();
            }
        }
    }

    /// After a sign-in: everything is fetched again.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.refetch(cx);
    }

    /// Drops what the old environment or region showed and fetches the view again.
    fn refetch(&mut self, cx: &mut Context<Self>) {
        self.pods = None;
        self.resources = None;
        self.close_pod(cx);
        self.groups.clear();
        self.logs = None;
        self.live = None;
        self.trace = None;
        self.aws = None;
        self.panels.clear();
        self.metrics_data.clear();
        self.fetch(cx);
        if self.view == DevopsView::Dashboards {
            self.load_metrics(cx);
        }
        cx.notify();
    }

    /// Runs the calls the current view needs, and only those. Logs wait for Search.
    fn fetch(&mut self, cx: &mut Context<Self>) {
        if !self.loaded {
            return;
        }
        // Leaving Dashboards on a Prometheus-only environment moves to one this view can use.
        if self.cfg.current_env().is_some_and(|e| !self.env_usable(e)) {
            let next = self.cfg.environments.iter().find(|e| self.env_usable(e));
            if let Some(name) = next.map(|e| e.name.clone()) {
                return self.set_env(name, cx);
            }
        }
        match self.view {
            DevopsView::Kubernetes => self.refresh_pods(cx),
            DevopsView::Aws => self.load_aws(cx),
            DevopsView::Pagerduty => {
                self.load_incidents(cx);
                self.load_runbooks(cx);
            }
            DevopsView::Dashboards => {
                self.reload_metric_files();
                self.reload_log_files();
                let ix = self
                    .last_dashboard
                    .filter(|i| *i < self.cfg.dashboards.len())
                    .or((!self.cfg.dashboards.is_empty()).then_some(0));
                if let Some(ix) = ix {
                    self.last_dashboard = Some(ix);
                    self.load_panels(ix, cx);
                } else if self.metrics_pick.is_none() && !self.metric_files.is_empty() {
                    self.show_metrics(0, cx);
                }
            }
            DevopsView::Logs => {}
        }
    }

    /// Reads `devops.*`; with `fetch`, the view then loads its data.
    fn load_config(&mut self, fetch: bool, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::ConfigGet).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(Reply::Config(v)) = got {
                    this.cfg = devops_of(&v);
                    this.adopt_log_dashboards(cx);
                    this.loaded = true;
                    if !this.view_chosen {
                        this.view = this.cfg.view.unwrap_or_default();
                    }
                    this.sync_table(cx);
                }
                if fetch {
                    this.fetch(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_aws(&mut self, cx: &mut Context<Self>) {
        let Some(env) = self.env() else {
            return;
        };
        if self.aws_busy {
            return;
        }
        self.aws_busy = true;
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::DevopsAws { env: env.clone() }).await;
            let _ = this.update(cx, |this, cx| {
                this.aws_busy = false;
                if this.env().as_deref() != Some(env.as_str()) {
                    this.load_aws(cx);
                    return;
                }
                this.aws = Some(match got {
                    Ok(Reply::Aws(s)) => Ok(*s),
                    Ok(other) => Err(format!("Unexpected reply: {other:?}")),
                    Err(e) => Err(e.message),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn load_incidents(&mut self, cx: &mut Context<Self>) {
        if self.incidents_busy {
            self.pd.again = true;
            return;
        }
        self.incidents_busy = true;
        pd_web::load(self.engine.clone(), cx);
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::IncidentList).await;
            let _ = this.update(cx, |this, cx| {
                this.incidents_busy = false;
                if std::mem::take(&mut this.pd.again) {
                    return this.load_incidents(cx);
                }
                this.incidents = Some(match got {
                    Ok(Reply::Incidents(list)) => Ok(list),
                    Ok(other) => Err(format!("Unexpected reply: {other:?}")),
                    Err(e) => Err(e.message),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The kind of object the Kubernetes view lists.
    fn kind(&self) -> KubeKind {
        self.cfg.kube.kind.unwrap_or_default()
    }

    fn set_kind(&mut self, kind: KubeKind, cx: &mut Context<Self>) {
        if self.kind() == kind {
            return;
        }
        self.cfg.kube.kind = Some(kind);
        self.remember(serde_json::json!({ "kube": { "kind": kind } }), cx);
        self.resources = None;
        self.sync_table(cx);
        self.refresh_pods(cx);
    }

    /// Lists the kind picked; pods too when its rows expand to them.
    fn refresh_pods(&mut self, cx: &mut Context<Self>) {
        if self.pods_busy {
            return;
        }
        self.pods_busy = true;
        self.last_pods = Some(Instant::now());
        let engine = self.engine.clone();
        let kind = self.kind();
        let filter = env_pods(self.env().as_deref(), &PodFilter::default());
        let asked = (filter.env.clone(), kind);
        let need_pods = matches!(
            kind,
            KubeKind::Pods | KubeKind::Deployments | KubeKind::Services | KubeKind::Jobs
        );
        cx.spawn(async move |this, cx| {
            let pods = match need_pods {
                true => Some(
                    engine
                        .call(Command::DevopsPods {
                            filter: filter.clone(),
                        })
                        .await,
                ),
                false => None,
            };
            let resources = match kind {
                KubeKind::Pods => None,
                _ => Some(engine.call(Command::DevopsResources { kind, filter }).await),
            };
            let _ = this.update(cx, |this, cx| {
                this.pods_busy = false;
                // The environment or kind changed while this was out.
                if (this.env(), this.kind()) != asked {
                    this.refresh_pods(cx);
                    return;
                }
                this.error = None;
                match pods {
                    Some(Ok(Reply::Pods(list))) => this.pods = Some(*list),
                    Some(Ok(other)) => this.error = Some(format!("Unexpected reply: {other:?}")),
                    Some(Err(e)) => this.error = Some(e.message),
                    None => {}
                }
                match resources {
                    Some(Ok(Reply::Resources(list))) => this.resources = Some(*list),
                    Some(Ok(other)) => this.error = Some(format!("Unexpected reply: {other:?}")),
                    Some(Err(e)) => this.error = Some(e.message),
                    None => {}
                }
                this.sync_table(cx);
            });
        })
        .detach();
        self.sync_table(cx);
    }

    /// Hands the rows, columns, filter and favourites to the table.
    fn sync_table(&mut self, cx: &mut Context<Self>) {
        let kind = self.kind();
        let pods = self
            .pods
            .as_ref()
            .map(|l| l.pods.clone())
            .unwrap_or_default();
        let items = match kind {
            KubeKind::Pods => pods.iter().map(pod_item).collect(),
            _ => self
                .resources
                .as_ref()
                .map(|r| r.items.clone())
                .unwrap_or_default(),
        };
        let view = self.cfg.kube.clone();
        let text = self.pod_filter.read(cx).value().to_string();
        let open = self.open_pod.clone();
        let loading = self.pods_busy
            && match kind {
                KubeKind::Pods => self.pods.is_none(),
                _ => self.resources.is_none(),
            };
        let kept = self.table.update(cx, |t, cx| {
            let at = selected_key(t);
            let d = t.delegate_mut();
            let cols = visible_columns(kind, &view);
            let cols_changed = d.cols != cols;
            if d.kind != kind {
                d.sort = None;
                d.expanded.clear();
            }
            d.kind = kind;
            d.filter = parse_filter(&text, &cols);
            d.cols = cols;
            d.items = items;
            d.pods = pods;
            d.view = view;
            d.open = open;
            d.loading = loading;
            d.rebuild();
            if cols_changed {
                t.refresh(cx);
            }
            cx.notify();
            select_key(t, at, cx)
        });
        self.kept_rows.extend(kept);
        cx.notify();
    }

    /// A click (or arrow key) on a row: a pod opens its pane; a service or deployment shows its pods.
    fn select_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        let (pod, expand) = {
            let t = self.table.read(cx).delegate();
            let expand = match t.row(ix) {
                Some(kube_table::RowRef::Item(r)) if t.expandable(r) => Some(row_key(r)),
                _ => None,
            };
            (t.pod_key(ix), expand)
        };
        if let Some(key) = pod {
            if self.open_pod.as_ref() != Some(&key) {
                self.open_pod(key, cx);
            }
        } else if let Some(key) = expand {
            self.table.update(cx, |t, cx| {
                let d = t.delegate_mut();
                if !d.expanded.remove(&key) {
                    d.expanded.insert(key);
                }
                d.rebuild();
                cx.notify();
            });
        }
    }

    /// `t`: the keys go to the pod table, its first row selected if none is.
    fn focus_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view != DevopsView::Kubernetes {
            return;
        }
        if self.table.read(cx).selected_row().is_none() {
            self.step_row(1, cx);
        }
        window.focus(&self.table.focus_handle(cx), cx);
    }

    /// `s`: a column to sort by. The one it is sorted by turns round, as a click on it does.
    fn pick_sort(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view != DevopsView::Kubernetes {
            return cx.propagate();
        }
        let me = cx.entity().downgrade();
        let t = self.table.read(cx).delegate();
        let by = t.sort.clone();
        let choice = |label: String, sort: Option<(String, bool)>| {
            let me = me.clone();
            crate::link_picker::Item {
                label,
                does: std::rc::Rc::new(move |_, cx| {
                    let _ = me.update(cx, |this, cx| {
                        let kept = this.table.update(cx, |t, cx| {
                            let at = selected_key(t);
                            let d = t.delegate_mut();
                            d.sort = sort.clone();
                            d.rebuild();
                            t.refresh(cx);
                            select_key(t, at, cx)
                        });
                        this.kept_rows.extend(kept);
                        cx.notify();
                    });
                }),
            }
        };
        let mut items: Vec<_> = (t.cols.iter())
            .map(|c| {
                let name = if c.key == STAR { "Starred" } else { c.name };
                match &by {
                    Some((k, down)) if k == c.key => {
                        let now = if *down { "↓" } else { "↑" };
                        choice(
                            format!("{name} {now}  (turns it round)"),
                            Some((k.clone(), !down)),
                        )
                    }
                    _ => choice(name.to_owned(), Some((c.key.to_owned(), false))),
                }
            })
            .collect();
        if by.is_some() {
            items.push(choice("No sorting".into(), None));
        }
        let title = "Sort by  (j k move · Enter sorts · 1-9 picks · / filters · Esc closes)";
        crate::link_picker::open_titled(title, items, false, window, cx);
    }

    /// `*`: star the pod with the cursor, or all of its namespace. A star it has comes off.
    fn pick_star(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view != DevopsView::Kubernetes {
            return cx.propagate();
        }
        let t = self.table.read(cx);
        let row = t.selected_row().and_then(|ix| t.delegate().row(ix));
        let r = match row {
            Some(kube_table::RowRef::Item(r)) => r.clone(),
            Some(kube_table::RowRef::Pod(p)) => pod_item(p),
            None => {
                let text = "Select a row first, with t and then j or k.";
                return window.push_notification(text, cx);
            }
        };
        let view = &self.cfg.kube;
        let star = star_of(view, &r);
        let (ns, name) = toggle_key(view, &r);
        let me = cx.entity().downgrade();
        let toggle = |label: String, ns: &str, name: &str| {
            let (me, ns, name) = (me.clone(), ns.to_owned(), name.to_owned());
            crate::link_picker::Item {
                label,
                does: std::rc::Rc::new(move |_, cx| {
                    let _ = me.update(cx, |this, cx| this.toggle_favourite(&ns, &name, cx));
                }),
            }
        };
        let mut items = vec![match star {
            Some(f) => toggle(format!("Unstar {}", star_pattern(f, r.kind)), &ns, &name),
            None => toggle(format!("Star {name}"), &ns, &name),
        }];
        let whole = |f: &pabrica_config::Favourite| f.name == "*" && f.namespace == r.namespace;
        if !star.is_some_and(whole) {
            let act = if view.favourites.iter().any(whole) {
                "Unstar"
            } else {
                "Star"
            };
            let label = format!("{act} everything in the namespace {}", r.namespace);
            items.push(toggle(label, &r.namespace, "*"));
        }
        if let Some(f) = star {
            let shown = star_pattern(f, r.kind);
            items.push(crate::link_picker::Item {
                label: "Edit star pattern…".into(),
                does: std::rc::Rc::new(move |window, cx| {
                    let _ = me.update(cx, |p, cx| p.edit_star(&ns, &name, &shown, window, cx));
                }),
            });
        }
        let title = "Star  (j k move · Enter picks · Esc closes)";
        crate::link_picker::open_titled(title, items, false, window, cx);
    }

    /// `j` and `k` in the pod table: the selection moves, nothing opens.
    fn step_row(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.table.read(cx).delegate().lines.len();
        if n == 0 {
            return;
        }
        let next = match self.table.read(cx).selected_row() {
            Some(i) => i.saturating_add_signed(by).min(n - 1),
            None => 0,
        };
        self.table.update(cx, |t, cx| {
            t.set_selected_row(next, cx);
            t.scroll_to_row(next, cx);
        });
    }

    /// Enter opens the selected pod or flips a service open or shut, as a click does; `l`
    /// only opens (`open`), `h` only shuts.
    fn act_on_row(&mut self, open: Option<bool>, cx: &mut Context<Self>) {
        let Some(ix) = self.table.read(cx).selected_row() else {
            return;
        };
        let expanded = {
            let t = self.table.read(cx).delegate();
            match t.row(ix) {
                Some(kube_table::RowRef::Item(r)) if t.expandable(r) => {
                    Some(t.expanded.contains(&row_key(r)))
                }
                _ => None,
            }
        };
        match (open, expanded) {
            (Some(want), Some(is)) if want == is => {}
            (Some(false), None) => {}
            _ => self.select_row(ix, cx),
        }
    }

    pub(crate) fn toggle_favourite(&mut self, namespace: &str, name: &str, cx: &mut Context<Self>) {
        self.cfg.kube.toggle_favourite(namespace, name);
        self.save_kube(cx);
    }

    /// A dialog to change what a star covers, as a name or a `*` wildcard; Enter saves.
    pub(crate) fn edit_star(
        &mut self,
        namespace: &str,
        old: &str,
        shown: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(shown.to_owned()));
        crate::unsaved::watch_text(&input, "a star pattern", cx);
        let (ns, old) = (namespace.to_owned(), old.to_owned());
        let id = format!("star {ns}/{old}");
        crate::kept::keep_text(&id, &input, window, cx);
        let sub = cx.subscribe_in(
            &input,
            window,
            move |this, input, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    let pattern = input.read(cx).value().to_string();
                    this.cfg.kube.set_favourite_pattern(&ns, &old, &pattern);
                    this.save_kube(cx);
                    crate::kept::sent(&id, cx);
                    window.close_dialog(cx);
                }
            },
        );
        let save = input.downgrade();
        let leave = crate::kept::Leave::new(cx.focus_handle(), move |_, cx| {
            let _ = save.update(cx, |_, cx| {
                cx.emit(InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                })
            });
        });
        self._dialog_sub = Some(sub);
        let help = format!(
            "A name, or a wildcard where * stands for any run of characters (doors-api-*). Namespace: {}. Enter saves.",
            if namespace.is_empty() {
                "any"
            } else {
                namespace
            }
        );
        let opened = input.clone();
        window.open_dialog(cx, move |d, window, _| {
            let enter = leave.clone();
            let help = leave.hint(&help, window);
            let d = d.on_ok(move |_, window, cx| enter.enter(window, cx));
            d.w(px(480.0)).title("Star pattern").child(
                leave
                    .around(v_flex())
                    .track_focus(leave.form())
                    .gap_2()
                    .child(Input::new(&input))
                    .child(div().text_xs().child(help)),
            )
        });
        // The dialog takes the keys as it opens.
        opened.update(cx, |s, cx| s.focus(window, cx));
    }

    /// Adds `column:value` to the filter box, from a row's menu.
    pub(crate) fn add_filter(&mut self, term: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = format!("{} {term}", self.pod_filter.read(cx).value().trim());
        self.pod_filter
            .update(cx, |s, cx| s.set_value(text.trim().to_owned(), window, cx));
        self.sync_table(cx);
    }

    fn toggle_column(&mut self, key: &str, cx: &mut Context<Self>) {
        let kind = self.kind();
        toggle_column(&mut self.cfg.kube, kind, key);
        self.save_kube(cx);
    }

    fn set_show_all(&mut self, all: bool, cx: &mut Context<Self>) {
        self.cfg.kube.show_all = all;
        self.save_kube(cx);
    }

    fn save_widths(&mut self, widths: &[gpui::Pixels], cx: &mut Context<Self>) {
        let cols = self.table.read(cx).delegate().cols.clone();
        let kind = self.kind();
        let prefs = prefs_mut(&mut self.cfg.kube, kind);
        for (c, w) in cols.iter().zip(widths) {
            if c.key != STAR {
                prefs.widths.insert(c.key.to_owned(), f32::from(*w).round());
            }
        }
        self.save_kube(cx);
    }

    /// Saves `devops.kube` whole and redraws the table with it.
    fn save_kube(&mut self, cx: &mut Context<Self>) {
        self.remember(serde_json::json!({ "kube": self.cfg.kube }), cx);
        self.sync_table(cx);
    }

    /// Moves the pod pane between the right of the table and below it, and remembers where.
    fn toggle_pod_dock(&mut self, cx: &mut Context<Self>) {
        if self.open_pod.is_none() {
            return;
        }
        let spot = if self.cfg.kube.detail_bottom {
            PodSpot::Right
        } else {
            PodSpot::Bottom
        };
        self.dock_pod(spot, cx);
    }

    /// Puts the open pod pane at `spot`; an edge is remembered, a tab is not.
    pub fn dock_pod(&mut self, spot: PodSpot, cx: &mut Context<Self>) {
        self.pod_dragging = false;
        if self.open_pod.is_none() {
            return;
        }
        match spot {
            PodSpot::Tab => {
                if !self.pod_in_tab {
                    self.pod_in_tab = true;
                    cx.emit(DevopsEvent::PodTab);
                }
            }
            PodSpot::Right | PodSpot::Bottom => {
                let bottom = spot == PodSpot::Bottom;
                if self.cfg.kube.detail_bottom != bottom {
                    self.cfg.kube.detail_bottom = bottom;
                    self.remember(
                        serde_json::json!({ "kube": { "detail_bottom": bottom } }),
                        cx,
                    );
                }
            }
        }
        cx.notify();
    }

    /// The open pod as (context, namespace, name), for the window's saved state.
    pub fn open_pod_key(&self) -> Option<(String, String, String)> {
        self.open_pod.clone()
    }

    /// `devops.show_pod`: opens the pod's log pane on the Kubernetes view, as a click on its row does.
    pub fn show_pod(&mut self, key: (String, String, String), cx: &mut Context<Self>) {
        self.open_pod(key, cx);
        cx.notify();
    }

    /// Opens `key` straight into its app tab, as the last run left it; the shell adds the tab.
    pub fn restore_pod_tab(&mut self, key: (String, String, String), cx: &mut Context<Self>) {
        self.pod_in_tab = true;
        self.open_pod(key, cx);
    }

    /// A pod header drag is under way, so the drop zones show.
    pub fn pod_dragging(&self, cx: &App) -> bool {
        self.pod_dragging && cx.has_active_drag()
    }

    fn close_pod(&mut self, cx: &mut Context<Self>) {
        self.open_pod = None;
        self.detail = None;
        self.pod_log = pod_log::PodLog::new();
        self.log_errors.clear();
        self.sync_table(cx);
    }

    /// A Prometheus-only environment (production) is offered on Dashboards alone.
    fn env_usable(&self, e: &pabrica_config::Environment) -> bool {
        self.view == DevopsView::Dashboards || !e.prometheus_only()
    }

    fn cycle_env(&mut self, forward: bool, cx: &mut Context<Self>) {
        let names: Vec<String> = self
            .cfg
            .environments
            .iter()
            .filter(|e| self.env_usable(e))
            .map(|e| e.name.clone())
            .collect();
        if names.is_empty() {
            return;
        }
        let now = self.cfg.current_env().map(|e| e.name.clone());
        let i = names.iter().position(|n| Some(n) == now.as_ref());
        self.set_env(names[step(i, names.len(), forward)].clone(), cx);
    }

    fn cycle_region(&mut self, forward: bool, cx: &mut Context<Self>) {
        let names: Vec<String> = self
            .cfg
            .current_env()
            .map(|e| e.regions.iter().map(|r| r.name.clone()).collect())
            .unwrap_or_default();
        if names.is_empty() {
            return;
        }
        let now = self.cfg.current_region().map(|r| r.name.clone());
        let i = names.iter().position(|n| Some(n) == now.as_ref());
        self.set_region(names[step(i, names.len(), forward)].clone(), cx);
    }

    /// The next or previous kind on Kubernetes, or dashboard on Dashboards.
    fn cycle_tab(&mut self, forward: bool, cx: &mut Context<Self>) {
        match self.view {
            DevopsView::Kubernetes => {
                let all = KubeKind::ALL;
                let i = all.iter().position(|k| *k == self.kind());
                self.set_kind(all[step(i, all.len(), forward)], cx);
            }
            // Log dashboards first, then the Prometheus ones.
            DevopsView::Dashboards
                if !self.cfg.dashboards.is_empty() || !self.metric_files.is_empty() =>
            {
                let logs = self.cfg.dashboards.len();
                let at = match self.metrics_pick {
                    Some(m) => Some(logs + m),
                    None => self.last_dashboard,
                };
                let next = step(at, logs + self.metric_files.len(), forward);
                if next < logs {
                    self.show_dashboard(next, cx);
                } else {
                    self.metrics_data.clear();
                    self.show_metrics(next - logs, cx);
                }
            }
            DevopsView::Pagerduty => self.step_runbook(forward, cx),
            _ => {}
        }
        cx.notify();
    }

    /// The view's main text box: the Kubernetes filter, the log search or the dashboard name.
    /// `/` focuses the view's filter, as on Board, Todo, History and Settings, unless a box has the keys.
    fn slash_key(&mut self, ev: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if k.key == "/" && !self.typing(window, cx) && !k.modifiers.modified() {
            self.focus_filter(window, cx);
            cx.stop_propagation();
        }
    }

    /// One of the page's text boxes has the keys.
    fn typing(&self, window: &Window, cx: &App) -> bool {
        [
            &self.pod_filter,
            &self.log_filter,
            &self.minutes,
            &self.dash_name,
        ]
        .iter()
        .any(|i| i.read(cx).focus_handle(cx).is_focused(window))
            || self.asking(window, cx)
    }

    fn focus_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = match self.view {
            DevopsView::Kubernetes => &self.pod_filter,
            DevopsView::Logs => &self.log_filter,
            DevopsView::Dashboards if self.last_dashboard.is_some() => &self.dash_name,
            _ => return,
        };
        input.update(cx, |s, cx| s.focus(window, cx));
    }

    /// F5: fetch the view again (on Logs, run the search).
    fn refresh(&mut self, cx: &mut Context<Self>) {
        match self.view {
            DevopsView::Kubernetes => self.refresh_pods(cx),
            DevopsView::Logs => self.run_logs(cx),
            DevopsView::Aws => self.load_aws(cx),
            DevopsView::Pagerduty => {
                self.load_incidents(cx);
                self.run_all(cx);
            }
            DevopsView::Dashboards => {
                if let Some(ix) = self.last_dashboard {
                    self.load_panels(ix, cx)
                }
            }
        }
    }

    /// Esc leaves a text box (keeping its text), else closes the pod pane or the trace, else goes
    /// on to the shell.
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.typing(window, cx) {
            window.focus(&self.focus, cx);
            cx.notify();
        } else if self.info.contains_focused(window, cx) {
            self.pod_details(window, cx);
        } else if self.view == DevopsView::Kubernetes && self.open_pod.is_some() {
            self.close_pod(cx);
        } else if self.view == DevopsView::Pagerduty && self.books.open.is_some() {
            self.close_runbook(cx);
        } else if self.view == DevopsView::Logs && self.trace.is_some() {
            self.trace = None;
            self.lines_cursor = 0;
            cx.notify();
        } else if self.managing() {
            self.leave_manage(window, cx);
        } else if self.view == DevopsView::Dashboards && !self.metrics_legend.is_empty() {
            self.clear_legends(cx);
        } else {
            cx.propagate();
        }
    }

    fn pod_to_tab(&mut self, cx: &mut Context<Self>) {
        if !self.pod_in_tab {
            self.pod_in_tab = true;
            cx.emit(DevopsEvent::PodTab);
            cx.notify();
        }
    }

    /// Selects on PagerDuty. Else it moves the reading cursor: in the Logs results on the Logs tab, else in the pod log, where
    /// up stops following and `G` follows again.
    fn move_log_cursor(&mut self, m: Move, window: &mut Window, cx: &mut Context<Self>) {
        if self.view == DevopsView::Pagerduty {
            return match self.books.open {
                Some(_) => self.scroll_runbook(m, window, cx),
                None => self.move_incident(m, cx),
            };
        }
        if self.view == DevopsView::Logs {
            let lines = match self.trace.as_ref().map(|(_, r)| r).or(self.logs.as_ref()) {
                Some(Ok(r)) => (r.errors.len(), r.lines.len().min(MAX_LINES)),
                _ => return,
            };
            let row = window.line_height();
            self.lines_cursor = lines::step(m, self.lines_cursor, lines, &self.lines_scroll, row);
            return cx.notify();
        }
        if self.view == DevopsView::Kubernetes {
            return self.move_in_pod(m, window, cx);
        } else {
            scroll_to(&self.body_scroll(), m, window);
        }
        cx.notify();
    }

    /// In the open pod, in the part that has the keys: its details or its log.
    fn move_in_pod(&mut self, m: Move, window: &mut Window, cx: &mut Context<Self>) {
        match self.info.contains_focused(window, cx) {
            true => scroll_to(&self.info_scroll, m, window),
            false => self.pod_log.go(m, window.line_height()),
        }
        cx.notify();
    }

    fn pod_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let to = match self.info.contains_focused(window, cx) {
            true => &self.focus,
            false => &self.info,
        };
        window.focus(to, cx);
        cx.notify();
    }

    /// The scroll of what shows now. Another dashboard starts at its top.
    fn body_scroll(&mut self) -> ScrollHandle {
        let managing = self.managing();
        let shown = (
            self.view,
            self.last_dashboard,
            self.metrics_pick,
            managing,
            managing && self.editing(),
        );
        if self.body_scroll.0 != shown {
            self.body_scroll = (shown, ScrollHandle::new());
        }
        self.body_scroll.1.clone()
    }

    fn follow_log(&mut self, cx: &mut Context<Self>) {
        self.pod_log.follow();
        cx.notify();
    }

    /// Fills the Columns menu with a line per column, ticked when it shows.
    fn column_lines(
        &self,
        cx: &Context<Self>,
    ) -> impl FnOnce(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + use<> {
        let kind = self.kind();
        let hidden: Vec<String> = match self.cfg.kube.columns.get(kind.key()) {
            Some(p) => p.hidden.clone(),
            None => vec!["context".into()],
        };
        let page = cx.weak_entity();
        move |mut menu, _, _| {
            let all = columns(kind).into_iter().filter(|c| hideable(c.key));
            for (i, c) in all.enumerate() {
                let page = page.clone();
                let key = c.key;
                menu = menu.item(
                    PopupMenuItem::new(c.name)
                        .checked(!hidden.iter().any(|h| h == key))
                        .on_click(move |_, _, cx| {
                            let _ = page.update(cx, |p, cx| {
                                p.column_ticked = Some(i);
                                p.toggle_column(key, cx);
                            });
                        }),
                );
            }
            menu
        }
    }

    /// Opens the Columns menu; `Alt+C` and a click both land here.
    fn open_columns(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view != DevopsView::Kubernetes || self.columns_menu.is_some() {
            return;
        }
        let lines = self.column_lines(cx);
        let menu = PopupMenu::build(window, cx, lines);
        let sub = cx.subscribe_in(
            &menu,
            window,
            |this, menu, _: &gpui::DismissEvent, window, cx| {
                let Some(ticked) = this.column_ticked.take() else {
                    this.columns_menu = None;
                    window.focus(&this.focus, cx);
                    cx.notify();
                    return;
                };
                // The menu ends on every pick: keep it, with the new ticks and the same line.
                let lines = this.column_lines(cx);
                menu.update(cx, |m, cx| m.rebuild(window, cx, lines));
                let keys = menu.focus_handle(cx);
                window.focus(&keys, cx);
                window.defer(cx, move |window, cx| {
                    for _ in 0..=ticked {
                        keys.dispatch_action(&gpui_base::actions::SelectDown, window, cx);
                    }
                });
                cx.notify();
            },
        );
        menu.update(cx, |m, cx| m.focus_handle(cx).focus(window, cx));
        self.columns_menu = Some((menu, sub));
        cx.notify();
    }

    fn open_pod(&mut self, key: PodKey, cx: &mut Context<Self>) {
        self.open_pod = Some(key.clone());
        self.detail = None;
        self.pod_log = pod_log::PodLog::new();
        self.info_scroll = ScrollHandle::new();
        self.log_errors.clear();
        self.sync_table(cx);
        self.poll_logs(cx);
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let (context, namespace, name) = key.clone();
            // The log comes from the tail below, so only one line of it here.
            let got = engine
                .call(Command::DevopsPod {
                    context,
                    namespace,
                    name,
                    tail: 1,
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.open_pod.as_ref() != Some(&key) {
                    return;
                }
                this.detail = Some(match got {
                    Ok(Reply::Pod(p)) => Ok(*p),
                    Ok(other) => Err(format!("Unexpected reply: {other:?}")),
                    Err(e) => Err(e.message),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Fetches the open pod's newest log lines: its last 300 first, then only lines after the
    /// newest one held.
    fn poll_logs(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.open_pod.clone() else {
            return;
        };
        if self.log_busy {
            return;
        }
        self.log_busy = true;
        self.last_log_poll = Some(Instant::now());
        let since = self.pod_log.lines().iter().rev().find_map(|l| l.at);
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let (context, namespace, name) = key.clone();
            let got = engine
                .call(Command::DevopsPodLogs {
                    context,
                    namespace,
                    name,
                    container: None,
                    since,
                    tail: if since.is_some() { 1000 } else { 300 },
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.log_busy = false;
                if this.open_pod.as_ref() != Some(&key) {
                    return;
                }
                match got {
                    Ok(Reply::PodLogs(l)) => {
                        match since {
                            Some(_) => this.pod_log.add(l.lines),
                            None => this.pod_log.replace(l.lines),
                        }
                        this.log_errors = l.errors;
                    }
                    Ok(other) => this.log_errors = vec![format!("Unexpected reply: {other:?}")],
                    Err(e) => this.log_errors = vec![e.message],
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn current_query(&self, cx: &App) -> LogQuery {
        LogQuery {
            sources: self.env().into_iter().collect(),
            groups: self.groups.clone(),
            filter: self.log_filter.read(cx).value().trim().to_owned(),
            minutes: self.minutes.read(cx).value().trim().parse().unwrap_or(60),
            mode: self.mode,
            ..LogQuery::default()
        }
    }

    fn run_logs(&mut self, cx: &mut Context<Self>) {
        let q = self.current_query(cx);
        if self.is_live() {
            self.start_live(cx);
        }
        self.logs_busy = true;
        self.trace = None;
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::DevopsLogsQuery(q)).await;
            let _ = this.update(cx, |this, cx| {
                this.logs_busy = false;
                this.logs = Some(logs_of(got));
                this.lines_cursor = 0;
                if this.is_live() {
                    this.live_searched();
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_trace(&mut self, id: String, cx: &mut Context<Self>) {
        let query = self.current_query(cx);
        if self.view != DevopsView::Logs {
            self.go(DevopsView::Logs, cx);
        }
        self.logs_busy = true;
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine
                .call(Command::DevopsTrace {
                    id: id.clone(),
                    query,
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.logs_busy = false;
                this.trace = Some((id, logs_of(got)));
                this.lines_cursor = 0;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// `Enter`: the trace of the line with the cursor.
    fn open_cursor_trace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A button that has the keys keeps its Enter.
        if self.view != DevopsView::Logs || !self.focus.is_focused(window) {
            return cx.propagate();
        }
        let (None, Some(Ok(r))) = (&self.trace, &self.logs) else {
            return;
        };
        match r.lines.get(self.lines_cursor).and_then(|l| l.trace.clone()) {
            Some(id) => self.open_trace(id, cx),
            None => window.push_notification("This line has no trace.", cx),
        }
    }

    /// `t`: the traces of the results, or of the log panels on show.
    fn pick_trace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut found: Vec<(String, usize)> = Vec::new();
        let mut count = |lines: &[LogLine]| {
            for id in lines.iter().filter_map(|l| l.trace.as_ref()) {
                match found.iter_mut().find(|(f, _)| f == id) {
                    Some((_, n)) => *n += 1,
                    None => found.push((id.clone(), 1)),
                }
            }
        };
        match self.view {
            DevopsView::Logs if self.trace.is_none() => count(self.lines_of(LinesOf::Results)),
            DevopsView::Dashboards if self.manage.is_none() && self.metrics_pick.is_none() => {
                let d = self.last_dashboard.unwrap_or_default();
                let panels = self.cfg.dashboards.get(d).map_or(0, |d| d.panels.len());
                (0..panels).for_each(|p| count(self.lines_of(LinesOf::Panel(d, p))));
            }
            _ => return cx.propagate(),
        }
        if found.is_empty() {
            return window.push_notification("No line here has a trace.", cx);
        }
        let me = cx.entity().downgrade();
        let items = found.into_iter().map(|(id, n)| {
            let me = me.clone();
            let lines = if n == 1 { "line" } else { "lines" };
            crate::link_picker::Item {
                label: format!("{id}  ({n} {lines})"),
                does: std::rc::Rc::new(move |_, cx| {
                    let _ = me.update(cx, |this, cx| this.open_trace(id.clone(), cx));
                }),
            }
        });
        let title = "Traces  (j k move · Enter opens · / filters · Esc closes)";
        crate::link_picker::open_titled(title, items.collect(), false, window, cx);
    }

    /// The menu key where nothing has a cursor: the containers of a pod whose details have the
    /// keys, or the rows of the log and pod panels on show.
    fn pick_item_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut things = Vec::new();
        if self.info.contains_focused(window, cx) {
            if let Some(Ok(d)) = &self.detail {
                let containers = d.containers.iter();
                things.extend(
                    containers.map(|c| (c.name.clone(), container_copies(&c.name, &c.image))),
                );
            }
            return copy::pick_copies(things, window, cx);
        }
        let dash = match self.view {
            DevopsView::Dashboards if self.manage.is_none() && self.metrics_pick.is_none() => {
                self.last_dashboard.unwrap_or_default()
            }
            DevopsView::Pagerduty if self.books.open.is_some() => runbooks::BOOK,
            _ => return cx.propagate(),
        };
        let now = chrono::Utc::now();
        let mut panels: Vec<_> = self
            .panels
            .iter()
            .filter(|((d, _), _)| *d == dash)
            .collect();
        panels.sort_by_key(|(at, _)| **at);
        for (_, panel) in panels {
            match panel {
                PanelData::Pods(list) => {
                    things.extend(list.pods.iter().take(PANEL_ROWS).map(|p| {
                        let copies = pod_copies(p, &age(p.created, now));
                        (
                            format!("{} / {}  {}", p.namespace, p.name, p.status),
                            copies,
                        )
                    }))
                }
                PanelData::Logs(r) => {
                    let all = SharedString::from(copy::log_lines_text(&r.lines));
                    let shown = r
                        .lines
                        .iter()
                        .skip(r.lines.len().saturating_sub(PANEL_ROWS));
                    things.extend(shown.map(|l| {
                        let when = l.at.with_timezone(&chrono::Local).format("%H:%M:%S");
                        (
                            format!("{when} {}", l.message),
                            line_copies(l, self.line_link(l), all.clone()),
                        )
                    }));
                }
                PanelData::Loading | PanelData::Failed(_) => {}
            }
        }
        copy::pick_copies(things, window, cx);
    }

    fn new_dashboard(&mut self, cx: &mut Context<Self>) {
        let name = new_dashboard_name(&self.cfg.dashboards);
        self.cfg.dashboards.push(pabrica_config::Dashboard {
            name,
            panels: Vec::new(),
        });
        self.save_log(self.cfg.dashboards.len() - 1, cx);
        self.show_dashboard(self.cfg.dashboards.len() - 1, cx);
    }

    fn show_dashboard(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.cfg.dashboards.len() {
            return;
        }
        self.last_dashboard = Some(ix);
        // A title that could not be saved was for the other dashboard.
        self.name_typed = false;
        self.metrics_pick = None;
        self.load_panels(ix, cx);
    }

    fn rename_dashboard(&mut self, cx: &mut Context<Self>) {
        self.name_typed = false;
        let Some(ix) = self.last_dashboard else {
            return;
        };
        let name = self.dash_name.read(cx).value().trim().to_owned();
        match self.cfg.dashboards.get(ix) {
            Some(d) if !name.is_empty() && d.name != name => {}
            _ => return,
        }
        self.name_typed = !self.save_name(ix, name, cx);
        cx.notify();
    }

    /// Asks first, and only for the dashboard on screen.
    fn ask_delete_dashboard(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.on_metrics() || self.manage.is_some() {
            return;
        }
        let Some(name) = self.cfg.dashboards.get(ix).map(|d| d.name.clone()) else {
            return;
        };
        let me = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (me, name) = (me.clone(), name.clone());
            let alert = alert
                .title(format!("Delete the dashboard {name}?"))
                .description("The file moves to the backups folder, so it can be put back.");
            crate::ask::one_act(alert, "Delete", 'd', "Keep", move |_, cx| {
                let _ = me.update(cx, |this, cx| {
                    let there = this.cfg.dashboards.get(ix).is_some_and(|d| d.name == name);
                    if there {
                        this.delete_dashboard(ix, cx);
                    }
                });
            })
        });
    }

    fn delete_dashboard(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.delete_log(ix, cx) {
            self.panels.clear();
            self.name_typed = false;
            self.last_dashboard = None;
            self.fetch(cx);
        }
    }

    fn remove_panel(&mut self, d: usize, p: usize, cx: &mut Context<Self>) {
        if let Some(dash) = self.cfg.dashboards.get_mut(d)
            && p < dash.panels.len()
        {
            let panel = dash.panels.remove(p);
            let label = format!("Removed panel {}", crate::undo::quoted(panel.title()));
            let this = cx.entity().downgrade();
            crate::undo::push(
                label,
                move |cx| {
                    let _ = this.update(cx, |this, cx| {
                        if let Some(dash) = this.cfg.dashboards.get_mut(d) {
                            dash.panels.insert(p.min(dash.panels.len()), panel);
                            this.save_log(d, cx);
                            this.load_panels(d, cx);
                        }
                    });
                },
                cx,
            );
            self.save_log(d, cx);
            self.load_panels(d, cx);
        }
    }

    /// Runs every panel of dashboard `ix` against the environment picked.
    fn load_panels(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.panels.clear();
        let Some(d) = self.cfg.dashboards.get(ix) else {
            return;
        };
        let env = self.env();
        for (p, panel) in d.panels.clone().iter().enumerate() {
            self.load_panel((ix, p), panel, env.as_deref(), |_| true, cx);
        }
        cx.notify();
    }

    /// Runs one panel against `env` and keeps the answer under `at`, if `still` wanted.
    fn load_panel(
        &mut self,
        at: (usize, usize),
        panel: &Panel,
        env: Option<&str>,
        still: impl Fn(&Self) -> bool + 'static,
        cx: &mut Context<Self>,
    ) {
        self.panels.insert(at, PanelData::Loading);
        let cmd = panel_command(panel, env);
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(cmd).await;
            let _ = this.update(cx, |this, cx| {
                let data = match got {
                    Ok(Reply::Pods(l)) => PanelData::Pods(*l),
                    Ok(Reply::Logs(r)) => PanelData::Logs(*r),
                    Ok(other) => PanelData::Failed(format!("Unexpected reply: {other:?}")),
                    Err(e) => PanelData::Failed(e.message),
                };
                // A reload since may have replaced this slot.
                if still(this) && this.panels.contains_key(&at) {
                    this.panels.insert(at, data);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_group(&mut self, name: &str, cx: &mut Context<Self>) {
        match self.groups.iter().position(|s| s == name) {
            Some(i) => {
                self.groups.remove(i);
            }
            None => self.groups.push(name.to_owned()),
        }
        cx.notify();
    }

    /// The Dashboards view: a tab per dashboard, then the one picked.
    fn render_dashboards(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut tabs = h_flex().px_3().pt_2().gap_1();
        for (i, d) in self.cfg.dashboards.iter().enumerate() {
            tabs = tabs.child(
                Button::new(SharedString::from(format!("devops-dash-{i}")))
                    .label(d.name.clone())
                    .small()
                    .selected(self.last_dashboard == Some(i) && self.metrics_pick.is_none())
                    .on_click(cx.listener(move |this, _, _, cx| this.show_dashboard(i, cx))),
            );
        }
        if self.cfg.dashboards.len() + self.metric_files.len() > 1 {
            tabs = tabs.child(crate::keymap::key_hint(TAB_HINT));
        }
        tabs = tabs.children(self.metric_tabs(cx));
        tabs = tabs.child(
            Button::new("devops-new-dash")
                .child(hint(NEW_DASH_KEYS))
                .label("New dashboard")
                .small()
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| this.new_dashboard(cx))),
        );
        tabs = tabs.child(
            Button::new("devops-manage-dash")
                .icon(gpui_component::IconName::Settings)
                .child(hint(MANAGE_KEYS))
                .label("Manage")
                .small()
                .ghost()
                .selected(self.manage.is_some())
                .on_click(cx.listener(|this, _, window, cx| this.toggle_manage(window, cx))),
        );
        let body = match self.last_dashboard {
            _ if self.manage.is_some() => self.render_manage(cx),
            _ if self.metrics_pick.is_some() => {
                let scroll = self.body_scroll();
                self.render_metrics(self.metrics_pick.unwrap_or_default(), &scroll, cx)
            }
            Some(ix) if ix < self.cfg.dashboards.len() => {
                let name = self.cfg.dashboards[ix].name.clone();
                if !self.name_typed
                    && self.dash_name.read(cx).value().as_ref() != name.as_str()
                    && !self.dash_name.read(cx).focus_handle(cx).is_focused(window)
                {
                    self.dash_name
                        .update(cx, |s, cx| s.set_value(name, window, cx));
                }
                self.render_dashboard(ix, cx)
            }
            _ => div()
                .px_3()
                .py_2()
                .child(muted(
                    "No dashboards yet. Press New dashboard, or add a Prometheus dashboard file to the dashboards folder.",
                    cx.theme(),
                ))
                .into_any_element(),
        };
        v_flex()
            .size_full()
            .child(tabs)
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    /// The AWS view: the environment's profile, whether its sign-in works, and its log groups.
    fn render_aws(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let toolbar = h_flex().px_3().py_2().gap_2().child(
            Button::new("devops-aws-refresh")
                .child(hint(REFRESH_KEYS))
                .label(if self.aws_busy {
                    "Checking..."
                } else {
                    "Check again"
                })
                .small()
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| this.load_aws(cx))),
        );
        let mut body = v_flex()
            .id("devops-aws-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.body_scroll())
            .px_3()
            .pb_3()
            .gap_2();
        match &self.aws {
            None if self.env().is_none() => {}
            None => body = body.child(muted("Checking the sign-in...", &theme)),
            Some(Err(e)) => {
                body = body.child(
                    div()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(sel("devops-aws-failed", e.clone())),
                )
            }
            Some(Ok(s)) => {
                let or = |v: &str, blank: &str| {
                    if v.is_empty() {
                        blank.to_owned()
                    } else {
                        v.to_owned()
                    }
                };
                body = body
                    .child(kv("Profile", or(&s.profile, "default"), &theme))
                    .child(kv("Region", or(&s.region, "the profile's region"), &theme));
                body = match &s.error {
                    None => body.child(
                        div()
                            .text_sm()
                            .text_color(theme.success)
                            .child("Signed in: a read worked just now."),
                    ),
                    Some(e) => body.child(
                        div()
                            .text_sm()
                            .text_color(theme.danger)
                            .child(sel("devops-aws-error", e.clone())),
                    ),
                };
                body = body.child(section_title("Log groups", &theme));
                if s.groups.is_empty() {
                    body = body.child(muted("This environment has no log groups.", &theme));
                }
                let now = chrono::Utc::now();
                for (i, g) in s.groups.iter().enumerate() {
                    let last = match (&g.error, g.last_event) {
                        (Some(e), _) => e.clone(),
                        (None, Some(t)) => format!("last event {} ago", age(Some(t), now)),
                        (None, None) if s.signed_in => "no events".into(),
                        (None, None) => String::new(),
                    };
                    body = body.child(
                        h_flex()
                            .gap_3()
                            .text_sm()
                            .child(
                                div()
                                    .w(px(360.0))
                                    .truncate()
                                    .child(sel(("devops-aws-group", i), g.name.clone())),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .when(g.error.is_some(), |d| d.text_color(theme.danger))
                                    .when(g.error.is_none(), |d| {
                                        d.text_color(theme.muted_foreground)
                                    })
                                    .child(sel(("devops-aws-last", i), last)),
                            ),
                    );
                }
            }
        }
        v_flex()
            .size_full()
            .child(toolbar)
            .child(body)
            .into_any_element()
    }

    /// The PagerDuty view: open incidents with Acknowledge and Resolve, and a link to each row.
    fn render_pagerduty(&mut self, keyed: bool, cx: &mut Context<Self>) -> AnyElement {
        if let Some(book) = self.render_runbook(keyed, cx) {
            return book;
        }
        let theme = cx.theme().clone();
        let toolbar = h_flex().px_3().py_2().gap_2().child(
            Button::new("devops-pd-refresh")
                .child(hint(REFRESH_KEYS))
                .label(if self.incidents_busy {
                    "Loading..."
                } else {
                    "Refresh"
                })
                .small()
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
        );
        self.pd.forget_drawn();
        let mut body = v_flex().px_3().gap_1().children(self.broken_runbooks());
        match &self.incidents {
            None => body = body.child(muted("Loading incidents...", &theme)),
            Some(Err(e)) => {
                body = body.child(
                    div()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(sel("devops-pd-failed", e.clone())),
                )
            }
            Some(Ok(list)) if list.is_empty() => {
                body = body.child(muted(
                    "No open incidents. PagerDuty is set up in Settings → PagerDuty.",
                    &theme,
                ))
            }
            Some(Ok(list)) => {
                let now = chrono::Utc::now();
                for (i, inc) in list.iter().enumerate() {
                    body = body.child(self.incident_row(i, inc, now, &theme, cx));
                }
            }
        }
        v_flex()
            .size_full()
            .children(pd_web::bar(cx))
            .child(toolbar)
            .child(
                div()
                    .id("devops-pd-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.pd.scroll)
                    .child(body),
            )
            .into_any_element()
    }

    fn incident_row(
        &self,
        i: usize,
        inc: &Incident,
        now: chrono::DateTime<chrono::Utc>,
        theme: &gpui_component::Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let status = inc.status;
        let high = inc.urgency == pabrica_core::IncidentUrgency::High;
        let mut row = h_flex()
            .id(SharedString::from(format!("devops-pd-{}", inc.id)))
            .relative()
            .child(incidents::drawn(inc, cx))
            // Too narrow for one line, the buttons take a second one, so the title is read whole.
            .flex_wrap()
            .gap_x_3()
            .gap_y_1()
            .px_2()
            .py_1()
            .rounded_md()
            .text_sm()
            .child(
                div()
                    .w(px(100.0))
                    .flex_none()
                    .when(status == IncidentStatus::Triggered, |d| {
                        d.text_color(theme.danger)
                    })
                    .child(status.label()),
            )
            .child(
                div()
                    .w(px(50.0))
                    .flex_none()
                    .when(high, |d| d.text_color(theme.danger))
                    .child(inc.urgency.label()),
            )
            .child(
                div()
                    .w(px(160.0))
                    .flex_none()
                    .truncate()
                    .child(sel(("devops-pd-service", i), inc.service.name.clone())),
            )
            .child(
                div()
                    .debug_selector(|| "pd-title".into())
                    .flex_1()
                    .min_w(px(280.0))
                    .child(sel(("devops-pd-title", i), inc.numbered_title())),
            )
            .child(
                div()
                    .w(px(40.0))
                    .flex_none()
                    .text_color(theme.muted_foreground)
                    .child(age(Some(inc.created_at), now)),
            );
        let id = inc.id.clone();
        let selected = self.pd.id.as_ref() == Some(&id);
        row = crate::theme::keyboard_cursor(row, selected, self.keyed, cx);
        let mut steps = h_flex()
            .debug_selector(|| format!("pd-steps {id}"))
            .ml_auto()
            .gap_3()
            .children(self.runbook_button(inc, selected, cx));
        if incident_step_allowed(status, IncidentStatus::Acknowledged) {
            let id = id.clone();
            steps = steps.child(
                Button::new(SharedString::from(format!("devops-pd-ack-{id}")))
                    .label("Acknowledge")
                    .xsmall()
                    .ghost()
                    .when(selected, |b| b.child(hint(ACK_KEYS)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_incident(id.clone(), IncidentStatus::Acknowledged, cx)
                    })),
            );
        }
        if incident_step_allowed(status, IncidentStatus::Resolved) {
            steps = steps.child(
                Button::new(SharedString::from(format!("devops-pd-resolve-{id}")))
                    .label("Resolve")
                    .xsmall()
                    .ghost()
                    .when(selected, |b| b.child(hint(RESOLVE_KEYS)))
                    .on_click(
                        cx.listener(move |this, _, w, cx| this.ask_resolve(id.clone(), w, cx)),
                    ),
            );
        }
        let (title, pd_id, url) = (inc.title.clone(), inc.id.clone(), inc.url.clone());
        let row_id = SharedString::from(format!("devops-pd-steps-{}", inc.id));
        row.child(tab_row(row_id, steps, &self.pd.scroll, &self.focus))
            .children(selected.then(|| crate::item_menu::here(cx)))
            .context_menu(move |menu, _, _| {
                menu.item(copy_item("Copy title", title.clone()))
                    .item(copy_item("Copy incident id", pd_id.clone()))
                    .item(copy_item("Copy link", url.clone()))
            })
            .into_any_element()
    }

    fn render_pods(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let kind = self.kind();
        let mut kinds = h_flex().gap_1();
        for k in KubeKind::ALL {
            kinds = kinds.child(
                Button::new(SharedString::from(format!("devops-kind-{}", k.key())))
                    .label(k.label())
                    .small()
                    .selected(k == kind)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_kind(k, cx))),
            );
        }
        kinds = kinds.child(crate::keymap::key_hint(TAB_HINT));
        let has_favs = !self.cfg.kube.favourites.is_empty();
        let all = self.cfg.kube.show_all;
        let favs = has_favs.then(|| {
            h_flex()
                .gap_1()
                .child(
                    Button::new("devops-favs")
                        .child(hint(FAVS_KEYS))
                        .label("★ Favourites")
                        .small()
                        .selected(!all)
                        .tooltip("Only what you starred")
                        .on_click(cx.listener(|this, _, _, cx| this.set_show_all(false, cx))),
                )
                .child(
                    Button::new("devops-all")
                        .child(hint(FAVS_KEYS))
                        .label("All")
                        .small()
                        .selected(all)
                        .on_click(cx.listener(|this, _, _, cx| this.set_show_all(true, cx))),
                )
        });
        let page = cx.weak_entity();
        let menu = self.columns_menu.as_ref().map(|(m, _)| m.clone());
        // Controlled, so Alt+C opens the same menu a click does.
        let columns_menu = Popover::new("devops-columns-popover")
            .appearance(false)
            .overlay_closable(false)
            .open(menu.is_some())
            // Without it the popover takes the keys from the menu.
            .when_some(menu.as_ref(), |p, m| p.track_focus(&m.focus_handle(cx)))
            .on_open_change(move |open, window, cx| {
                let _ = page.update(cx, |p, cx| match open {
                    true => p.open_columns(window, cx),
                    false => {
                        p.columns_menu = None;
                        cx.notify();
                    }
                });
            })
            .trigger(
                Button::new("devops-columns")
                    .label("Columns")
                    .child(hint(COLUMNS_KEYS))
                    .small()
                    .ghost(),
            )
            .content(move |_, _, _| match &menu {
                Some(m) => m.clone().into_any_element(),
                None => div().into_any_element(),
            });
        let (shown, total) = {
            let t = self.table.read(cx).delegate();
            let items = t
                .lines
                .iter()
                .filter(|l| matches!(l, Line::Item(_)))
                .count();
            (items, t.items.len())
        };
        let toolbar = v_flex().px_3().py_2().gap_2().child(kinds).child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .debug_selector(|| "filter-box".into())
                        .flex_none()
                        .w(px(340.0))
                        .child(named_box("Filter", &self.pod_filter, cx)),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(hint(TABLE_KEYS))
                        .child("table"),
                )
                .children(favs)
                .child(
                    Button::new("devops-star")
                        .child(hint(STAR_KEYS))
                        .label("Star")
                        .small()
                        .ghost()
                        .tooltip("Star the selected row, or its namespace")
                        .on_click(cx.listener(|this, _, w, cx| this.pick_star(w, cx))),
                )
                .child(
                    Button::new("devops-sort")
                        .child(hint(SORT_KEYS))
                        .label("Sort by")
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, w, cx| this.pick_sort(w, cx))),
                )
                .child(columns_menu)
                .child(
                    Button::new("devops-pods-refresh")
                        .debug_selector(|| "filter-end".into())
                        .child(hint(REFRESH_KEYS))
                        .label(if self.pods_busy {
                            "Loading..."
                        } else {
                            "Refresh"
                        })
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| this.refresh_pods(cx))),
                )
                .child(div().flex_1())
                .child(muted(&format!("{shown} of {total}"), &theme)),
        );
        let errors: Vec<String> = self
            .pods
            .iter()
            .flat_map(|p| p.errors.clone())
            .chain(self.resources.iter().flat_map(|r| r.errors.clone()))
            .collect();
        let list = v_flex()
            .size_full()
            .children(errors.into_iter().enumerate().map(|(i, e)| {
                div()
                    .px_3()
                    .pb_1()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(sel(("devops-pods-error", i), e))
            }))
            .child(
                div().flex_1().min_h_0().child(
                    DataTable::new(&self.table)
                        .small()
                        .bordered(false)
                        .accessibility_label("Kubernetes objects"),
                ),
            );
        let body = match &self.open_pod {
            None => list.into_any_element(),
            Some(_) if self.pod_in_tab => list.into_any_element(),
            Some(_) if self.cfg.kube.detail_bottom => {
                let height = self.cfg.kube.detail_height.unwrap_or(320.0).max(160.0);
                let page = cx.weak_entity();
                v_resizable("devops-kube-split-bottom")
                    .on_resize(move |state, _, cx| {
                        let Some(h) = state.read(cx).sizes().get(1).copied() else {
                            return;
                        };
                        let _ = page.update(cx, |p, cx| {
                            p.cfg.kube.detail_height = Some(f32::from(h).round());
                            p.remember(
                                serde_json::json!({ "kube": { "detail_height": p.cfg.kube.detail_height } }),
                                cx,
                            );
                        });
                    })
                    .child(resizable_panel().child(list))
                    .child(
                        resizable_panel()
                            .size(px(height))
                            .size_range(px(160.0)..px(4000.0))
                            .child(self.render_pod_pane(window, cx)),
                    )
                    .into_any_element()
            }
            Some(_) => {
                let width = self.cfg.kube.detail_width.unwrap_or(560.0).max(280.0);
                let page = cx.weak_entity();
                h_resizable("devops-kube-split")
                    .on_resize(move |state, _, cx| {
                        let Some(w) = state.read(cx).sizes().get(1).copied() else {
                            return;
                        };
                        let _ = page.update(cx, |p, cx| {
                            p.cfg.kube.detail_width = Some(f32::from(w).round());
                            p.remember(
                                serde_json::json!({ "kube": { "detail_width": p.cfg.kube.detail_width } }),
                                cx,
                            );
                        });
                    })
                    .child(resizable_panel().child(list))
                    .child(
                        resizable_panel()
                            .size(px(width))
                            .size_range(px(280.0)..px(4000.0))
                            .child(self.render_pod_pane(window, cx)),
                    )
                    .into_any_element()
            }
        };
        let zones = self.pod_dragging(cx).then(|| {
            let zone = |id: &'static str, spot: PodSpot, label: &'static str| {
                div()
                    .id(id)
                    .absolute()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .border_2()
                    .border_dashed()
                    .border_color(theme.primary.opacity(0.6))
                    .bg(theme.primary.opacity(0.08))
                    .text_sm()
                    .text_color(theme.primary)
                    .child(label)
                    .drag_over::<DragPod>(|s, _, _, cx| s.bg(cx.theme().primary.opacity(0.25)))
                    .on_drop(cx.listener(move |this, _: &DragPod, _, cx| this.dock_pod(spot, cx)))
            };
            [
                zone("devops-drop-right", PodSpot::Right, "Dock right")
                    .top(px(56.0))
                    .bottom(px(96.0))
                    .right(px(8.0))
                    .w(px(140.0)),
                zone("devops-drop-bottom", PodSpot::Bottom, "Dock at bottom")
                    .left(px(8.0))
                    .right(px(156.0))
                    .bottom(px(8.0))
                    .h(px(80.0)),
                zone("devops-drop-tab", PodSpot::Tab, "Open in a tab")
                    .top(px(8.0))
                    .left(px(8.0))
                    .right(px(156.0))
                    .h(px(40.0)),
            ]
        });
        v_flex()
            .size_full()
            .child(toolbar)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(body)
                    .children(zones.into_iter().flatten()),
            )
            .into_any_element()
    }

    /// The pod pane, right of or below the table: the open pod's containers, events and live log.
    fn render_pod_pane(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let in_info = self.info.contains_focused(window, cx);
        let in_table = self.table.focus_handle(cx).contains_focused(window, cx);
        let here = self.focus.contains_focused(window, cx);
        self.log_keyed = here && !in_info && !in_table && !self.typing(window, cx);
        // The part with the keys has the coloured line and name.
        let part = |name: &str, keyed: bool| {
            h_flex()
                .px_3()
                .py_1()
                .gap_2()
                .border_t_1()
                .border_color(if keyed { theme.primary } else { theme.border })
                .text_xs()
                .text_color(if keyed {
                    theme.primary
                } else {
                    theme.muted_foreground
                })
                .child(name.to_owned())
        };
        let title = self
            .open_pod
            .as_ref()
            .map(|(_, ns, name)| format!("{ns} / {name}"))
            .unwrap_or_default();
        let page = cx.entity().downgrade();
        let header = h_flex()
            .id("devops-pod-header")
            .when(!self.pod_in_tab, |h| {
                h.cursor_grab()
                    .tooltip(|window, cx| {
                        gpui_component::tooltip::Tooltip::new(
                            "Drag to the right edge, the bottom, or the tab strip",
                        )
                        .build(window, cx)
                    })
                    .on_drag(DragPod(title.clone().into()), move |d, _, _, cx| {
                        let _ = page.update(cx, |p, cx| {
                            p.pod_dragging = true;
                            cx.notify();
                        });
                        cx.new(|_| PodGhost(d.0.clone()))
                    })
            })
            .px_3()
            .py_2()
            .gap_x_2()
            .gap_y_1()
            // Beside the table there is no room for both: the name takes the first line.
            .flex_wrap()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .debug_selector(|| "pod-title".into())
                    .flex_1()
                    .min_w(gpui::relative(0.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(sel("devops-pod-title", title)),
            );
        let buttons = h_flex()
            .debug_selector(|| "pod-buttons".into())
            .max_w_full()
            .flex_wrap()
            .gap_1()
            .when(!self.pod_in_tab, |h| {
                h.child(
                    Button::new("devops-pod-tab")
                        .label("In a tab")
                        .child(hint("alt-x"))
                        .xsmall()
                        .ghost()
                        .tooltip(
                            "Open the pod in an app tab of its own; closing the tab docks it again",
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.pod_to_tab(cx))),
                )
            })
            .when(!self.pod_in_tab, |h| {
                h.child(
                    Button::new("devops-pod-dock")
                        .child(hint(DOCK_KEYS))
                        .label(if self.cfg.kube.detail_bottom {
                            "Dock right"
                        } else {
                            "Dock at bottom"
                        })
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_pod_dock(cx))),
                )
            })
            .child(
                Button::new("devops-pod-close")
                    .child(hint("escape"))
                    .label("Close")
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.close_pod(cx))),
            );
        let header = header.child(buttons);
        let mut info = v_flex()
            .id("devops-pod-info")
            .track_focus(&self.info)
            .max_h(px(240.0))
            .overflow_y_scroll()
            .track_scroll(&self.info_scroll)
            .px_3()
            .py_2()
            .gap_1();
        match &self.detail {
            None => info = info.child(muted("Loading the pod...", &theme)),
            Some(Err(e)) => {
                info = info.child(
                    div()
                        .text_color(theme.danger)
                        .child(sel("devops-pod-error", e.clone())),
                )
            }
            Some(Ok(p)) => {
                for (i, e) in p
                    .errors
                    .iter()
                    .filter(|e| !e.starts_with("logs of"))
                    .enumerate()
                {
                    info = info.child(
                        div()
                            .text_sm()
                            .text_color(theme.danger)
                            .child(sel(("devops-pod-errors", i), e.clone())),
                    );
                }
                info = info.child(section_title("Containers", &theme));
                for (i, c) in p.containers.iter().enumerate() {
                    let state = match &c.reason {
                        Some(r) => format!("{} ({r})", c.state),
                        None => c.state.clone(),
                    };
                    let bad = c.is_bad();
                    let copies = container_copies(&c.name, &c.image);
                    info = info.child(
                        h_flex()
                            .id(("devops-container", i))
                            .flex_wrap()
                            .gap_x_3()
                            .text_sm()
                            .child(
                                div()
                                    .w(px(120.0))
                                    .flex_none()
                                    .truncate()
                                    .child(sel(("devops-container-name", i), c.name.clone())),
                            )
                            .child(
                                div()
                                    .w(px(170.0))
                                    .flex_none()
                                    .when(bad, |d| d.text_color(theme.danger))
                                    .child(sel(("devops-container-state", i), state)),
                            )
                            .child(div().flex_none().child(format!("{} restarts", c.restarts)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme.muted_foreground)
                                    .child(sel(("devops-container-image", i), c.image.clone())),
                            )
                            .context_menu(move |menu, _, _| {
                                copy::copies_menu(menu, copies.clone())
                            }),
                    );
                }
                info = info.child(section_title("Events", &theme));
                if p.events.is_empty() {
                    info = info.child(muted("No recent events.", &theme));
                }
                for (i, e) in p.events.iter().enumerate() {
                    let when =
                        e.at.map(|t| {
                            t.with_timezone(&chrono::Local)
                                .format("%H:%M:%S")
                                .to_string()
                        })
                        .unwrap_or_default();
                    let warn = e.kind == "Warning";
                    info = info.child(
                        h_flex()
                            .gap_3()
                            .text_sm()
                            .items_start()
                            .child(div().w(gpui::rems(5.0)).flex_none().child(when))
                            .child(
                                div()
                                    .w(px(130.0))
                                    .flex_none()
                                    .when(warn, |d| d.text_color(theme.danger))
                                    .child(sel(("devops-event-reason", i), e.reason.clone())),
                            )
                            .child(div().w(px(36.0)).flex_none().child(format!("x{}", e.count)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(sel(("devops-event-message", i), e.message.clone())),
                            ),
                    );
                }
            }
        }
        self.pod_log.resume_at_end();
        let following = self.pod_log.following();
        let info_bar = part("Details", in_info)
            .debug_selector(|| "pod-details-bar".into())
            .child(hint(INFO_KEYS))
            .when(in_info, |d| d.child("j k scroll · Shift+F10 copies"));
        let log_bar = part("Log", self.log_keyed)
            .when(here && !self.log_keyed, |d| d.child(hint("escape")))
            .child(
                div()
                    .text_xs()
                    .text_color(if following {
                        theme.success
                    } else {
                        theme.muted_foreground
                    })
                    .child(if following {
                        "● Live"
                    } else {
                        "Paused while you scroll"
                    }),
            )
            .child(div().flex_1())
            .when(!following, |d| {
                d.child(
                    Button::new("devops-log-follow")
                        .child(hint(FOLLOW_KEYS))
                        .label("Follow")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| this.follow_log(cx))),
                )
            });
        let multi = self.pod_log.multi();
        let mut log = v_flex()
            .id("devops-pod-log")
            .debug_selector(|| "devops-pod-log".into())
            .flex_1()
            .min_h_0()
            .on_scroll(cx.listener(|this, e: &gpui::ScrollEvent, window, cx| {
                this.pod_log
                    .wheel(e.delta.pixel_delta(window.line_height()).y);
                cx.notify();
            }))
            .px_3()
            .pb_2()
            .font_family(log_font(cx))
            .text_xs();
        for (i, e) in self.log_errors.iter().enumerate() {
            log = log.child(
                div()
                    .text_color(theme.danger)
                    .child(sel(("devops-log-error", i), e.clone())),
            );
        }
        if self.pod_log.lines().is_empty() {
            if self.log_errors.is_empty() {
                log = log.child(muted("No log lines yet.", &theme));
            }
        } else {
            let row = move |this: &mut Self, i: usize, _: &mut Window, cx: &mut Context<Self>| {
                let Some(l) = this.pod_log.lines().get(i) else {
                    return div().into_any_element();
                };
                let page = cx.weak_entity();
                let band = (this.pod_log.cursor() == i).then(|| {
                    let menu = this.log_keyed.then(|| crate::item_menu::here(cx));
                    let band = crate::reading_cursor::row_band(this.log_keyed, cx);
                    [
                        Some(band.into_any_element()),
                        menu.map(|m| m.into_any_element()),
                    ]
                });
                let band = band.into_iter().flatten().flatten().collect();
                pod_log_line(i, l, multi, band, &page, cx.theme())
            };
            let lines = gpui::list(self.pod_log.list.clone(), cx.processor(row));
            log = log.child(lines.flex_1().min_h_0());
        }
        v_flex()
            .size_full()
            .border_l_1()
            .border_color(theme.border)
            .child(header)
            .child(info_bar)
            .child(info)
            .child(log_bar)
            .child(log)
            .into_any_element()
    }

    fn render_logs(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut chips = h_flex().gap_1().flex_wrap();
        let groups = self
            .cfg
            .current_env()
            .map(|e| e.log_groups.clone())
            .unwrap_or_default();
        for (i, name) in groups.iter().enumerate() {
            let name = name.clone();
            let on = self.groups.contains(&name);
            chips = chips.child(
                Button::new(SharedString::from(format!("devops-group-{i}")))
                    .label(name.clone())
                    .small()
                    .when(on, |b| b.primary())
                    .when(!on, |b| b.ghost())
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_group(&name, cx))),
            );
        }
        let mode = self.mode;
        let toolbar = h_flex()
            .px_3()
            .py_2()
            .gap_2()
            .flex_wrap()
            .child(
                div()
                    .w(px(300.0))
                    .child(named_box("Find", &self.log_filter, cx)),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(div().w(px(70.0)).child(Input::new(&self.minutes).small()))
                    .child(muted("min", &theme)),
            )
            .child(chips)
            .child(
                Button::new("devops-mode-insights")
                    .child(hint(MODE_KEYS))
                    .label("Insights")
                    .small()
                    .selected(mode == LogMode::Insights)
                    .tooltip("Logs Insights: one query over each source's groups")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.mode = LogMode::Insights;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("devops-mode-filter")
                    .child(hint(MODE_KEYS))
                    .label("Filter")
                    .small()
                    .selected(mode == LogMode::Filter)
                    .tooltip("Plain text match, one group at a time")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.mode = LogMode::Filter;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("devops-logs-run")
                    .child(hint(SEARCH_KEYS))
                    .label(if self.logs_busy {
                        "Searching..."
                    } else {
                        "Search"
                    })
                    .small()
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.run_logs(cx))),
            )
            .child(
                Button::new("devops-logs-live")
                    .debug_selector(|| "devops-logs-live".into())
                    .child(hint(FOLLOW_KEYS))
                    .label("Live")
                    .small()
                    .ghost()
                    .selected(self.is_live())
                    .disabled(groups.is_empty())
                    .tooltip("Search, then add new lines every 5 seconds while this page shows")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_live(cx))),
            )
            .children(
                matches!(&self.logs, Some(Ok(r)) if !r.lines.is_empty()).then(|| {
                    Button::new("devops-logs-link")
                        .child(hint(LINK_COPY_KEYS))
                        .label("Copy link")
                        .small()
                        .ghost()
                        .tooltip("The CloudWatch link of the line with the cursor")
                        .on_click(cx.listener(|this, _, w, cx| this.copy_line_link(w, cx)))
                }),
            );
        let mut body = h_flex().flex_1().min_h_0().items_start();
        if groups.is_empty() {
            let text = match self.env() {
                Some(env) => format!("{env} has no log groups yet. Add them in Settings → DevOps."),
                None => "No environments yet. Add them in Settings → DevOps.".to_owned(),
            };
            body = body.child(
                div()
                    .debug_selector(|| "devops-logs-empty".into())
                    .flex_1()
                    .min_w_0()
                    .px_3()
                    .child(muted(&text, &theme)),
            );
        } else if let Some((id, result)) = &self.trace {
            let back = Button::new("devops-trace-back")
                .child(hint("escape"))
                .label("Back to results")
                .small()
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.trace = None;
                    this.lines_cursor = 0;
                    cx.notify();
                }));
            body = body.child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .size_full()
                    .child(
                        h_flex().px_3().gap_2().child(back).child(
                            div()
                                .text_sm()
                                .child(sel("devops-trace-title", format!("Trace {id}"))),
                        ),
                    )
                    .child(self.render_lines("devops-trace-lines", result, false, cx)),
            );
        } else if let Some(result) = &self.logs {
            if let Ok(r) = result
                && !r.traces.is_empty()
            {
                let mut traces = v_flex()
                    .id("devops-traces")
                    .w(px(260.0))
                    .h_full()
                    .overflow_y_scroll()
                    .px_3()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(section_title("Traces", &theme))
                            .child(hint(TRACE_KEYS)),
                    );
                for t in r.traces.iter().take(200) {
                    let (id, copy_id) = (t.id.clone(), t.id.clone());
                    traces = traces.child(
                        v_flex()
                            .id(SharedString::from(format!("trace-{}", t.id)))
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .hover(|d| d.bg(theme.secondary))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.open_trace(id.clone(), cx)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(theme.mono_font_family.clone())
                                    .truncate()
                                    .child(t.id.clone()),
                            )
                            .child(muted(
                                &format!("{} lines in {} groups", t.lines, t.groups.len()),
                                &theme,
                            ))
                            .context_menu(move |menu, _, _| {
                                menu.item(copy_item("Copy trace id", copy_id.clone()))
                            }),
                    );
                }
                body = body.child(traces);
            }
            body = body.child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .size_full()
                    .child(self.render_lines("devops-log-lines", result, true, cx)),
            );
        } else {
            body = body.child(
                div()
                    .debug_selector(|| "devops-logs-empty".into())
                    .flex_1()
                    .min_w_0()
                    .px_3()
                    .child(muted(
                        "Pick log groups and a time range, then Search. With none picked, it searches them all.",
                        &theme,
                    )),
            );
        }
        v_flex()
            .size_full()
            .child(toolbar)
            .child(body)
            .into_any_element()
    }

    fn render_lines(
        &self,
        id: &'static str,
        result: &Result<LogResult, String>,
        trace_links: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let mut list = v_flex()
            .id(id)
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.lines_scroll)
            .px_3()
            .pb_3();
        match result {
            Err(e) => {
                list = list.child(
                    div()
                        .text_color(theme.danger)
                        .child(sel("devops-lines-failed", e.clone())),
                )
            }
            Ok(r) => {
                for (i, e) in r.errors.iter().enumerate() {
                    list = list.child(
                        div()
                            .text_sm()
                            .text_color(theme.danger)
                            .child(sel(("devops-lines-error", i), e.clone())),
                    );
                }
                if r.lines.is_empty() {
                    list = list.child(muted("No lines in that time range.", &theme));
                }
                let of = if trace_links {
                    LinesOf::Results
                } else {
                    LinesOf::Trace
                };
                for (i, l) in r.lines.iter().take(MAX_LINES).enumerate() {
                    list = list.child(self.line_el(i, l, of, &theme, cx));
                }
                if r.lines.len() > MAX_LINES {
                    list = list.child(muted(
                        &format!(
                            "{} more lines not shown. Narrow the search.",
                            r.lines.len() - MAX_LINES
                        ),
                        &theme,
                    ));
                }
            }
        }
        list.into_any_element()
    }

    fn line_el(
        &self,
        i: usize,
        l: &LogLine,
        of: LinesOf,
        theme: &gpui_component::Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let trace_links = !matches!(of, LinesOf::Trace);
        let when =
            l.at.with_timezone(&chrono::Local)
                .format("%H:%M:%S%.3f")
                .to_string();
        let trace = l.trace.clone().filter(|_| trace_links).map(|t| {
            let id = t.clone();
            div()
                .id(SharedString::from(format!("line-trace-{i}")))
                .text_color(theme.link)
                .cursor_pointer()
                .child(short_trace(&t))
                .tooltip(|w, cx| {
                    let text = "Open the trace. Enter opens the one of the cursor's line, T lists them all.";
                    gpui_component::tooltip::Tooltip::new(text).build(w, cx)
                })
                .on_click(cx.listener(move |this, _, _, cx| this.open_trace(id.clone(), cx)))
        });
        let page = cx.weak_entity();
        let menu_line = l.clone();
        let here = !matches!(of, LinesOf::Panel(..)) && self.lines_cursor == i;
        h_flex()
            .id(("devops-line", i))
            .relative()
            .children(here.then(|| crate::reading_cursor::row_band(self.keyed, cx)))
            .children(here.then(|| crate::item_menu::here(cx)))
            .gap_3()
            .items_start()
            .py(px(1.0))
            .text_xs()
            .child(div().w(px(90.0)).flex_none().child(when))
            .child(
                div()
                    .w(px(200.0))
                    .flex_none()
                    .truncate()
                    .text_color(theme.muted_foreground)
                    .child(sel(
                        ("devops-line-source", i),
                        format!("{} {}", l.source, l.group),
                    )),
            )
            .children(trace)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family(theme.mono_font_family.clone())
                    .whitespace_normal()
                    .child(sel(("devops-line-message", i), l.message.clone())),
            )
            .context_menu(move |menu, _, cx| {
                let Some(p) = page.upgrade() else {
                    return menu;
                };
                let p = p.read(cx);
                let all = copy::log_lines_text(p.lines_of(of));
                let link = p.line_link(&menu_line);
                copy::copies_menu(menu, line_copies(&menu_line, link, all.into()))
            })
            .into_any_element()
    }

    fn lines_of(&self, of: LinesOf) -> &[LogLine] {
        let r = match of {
            LinesOf::Results => self.logs.as_ref().and_then(|r| r.as_ref().ok()),
            LinesOf::Trace => self.trace.as_ref().and_then(|(_, r)| r.as_ref().ok()),
            LinesOf::Panel(d, p) => match self.panels.get(&(d, p)) {
                Some(PanelData::Logs(r)) => Some(r),
                _ => None,
            },
        };
        r.map_or(&[], |r| &r.lines)
    }

    fn render_dashboard(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(dash) = self.cfg.dashboards.get(ix).cloned() else {
            return muted("That dashboard is gone.", &theme).into_any_element();
        };
        let scroll = self.body_scroll();
        let toolbar = h_flex()
            .px_3()
            .py_2()
            .gap_2()
            .flex_wrap()
            .child(
                div()
                    .flex_none()
                    .w(px(240.0))
                    .child(named_box("Name", &self.dash_name, cx)),
            )
            .child(
                Button::new("devops-dash-refresh")
                    .child(hint(REFRESH_KEYS))
                    .label("Refresh")
                    .small()
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| this.load_panels(ix, cx))),
            )
            .child(div().flex_1())
            .child(
                Button::new("devops-dash-delete")
                    .child(hint(DELETE_DASH_KEYS))
                    .label("Delete dashboard")
                    .small()
                    .ghost()
                    .on_click(
                        cx.listener(move |this, _, w, cx| this.ask_delete_dashboard(ix, w, cx)),
                    ),
            );
        let mut panels = v_flex().px_3().pb_3().gap_3();
        if dash.panels.is_empty() {
            panels = panels.child(muted(
                "No panels yet. Open Manage, press Open folder, and add a panel to its file.",
                &theme,
            ));
        }
        for (p, panel) in dash.panels.iter().enumerate() {
            let mut card = v_flex()
                .border_1()
                .border_color(theme.border)
                .rounded_md()
                .p_2()
                .gap_1()
                .child(tab_row(
                    ("devops-panel-head", p),
                    h_flex()
                        .child(
                            div()
                                .flex_1()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(panel.title().to_owned()),
                        )
                        .child(
                            Button::new(SharedString::from(format!("devops-panel-x-{p}")))
                                .label("Remove")
                                .small()
                                .ghost()
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.remove_panel(ix, p, cx)),
                                ),
                        ),
                    &scroll,
                    &self.focus,
                ));
            card = self.panel_body(card, (ix, p), p, &theme, cx);
            panels = panels.child(card);
        }
        v_flex()
            .size_full()
            .child(toolbar)
            .child(
                div()
                    .id("devops-dash-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .child(panels),
            )
            .into_any_element()
    }

    /// Fills the card of a log or pod panel with its answer. `p` is its place on the page.
    fn panel_body(
        &self,
        mut card: gpui::Div,
        at: (usize, usize),
        p: usize,
        theme: &gpui_component::Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let now = chrono::Utc::now();
        match self.panels.get(&at) {
            None | Some(PanelData::Loading) => card = card.child(muted("Loading...", theme)),
            Some(PanelData::Failed(e)) => {
                card = card.child(
                    div()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(sel(("devops-panel-failed", p), e.clone())),
                )
            }
            Some(PanelData::Pods(list)) => {
                for (i, e) in list.errors.iter().enumerate() {
                    card = card.child(
                        div()
                            .text_sm()
                            .text_color(theme.danger)
                            .child(sel(("devops-panel-error", p * 1000 + i), e.clone())),
                    );
                }
                let bad = list.pods.iter().filter(|p| pod_unhealthy(p)).count();
                card = card.child(muted(
                    &format!("{} pods, {bad} not healthy", list.pods.len()),
                    theme,
                ));
                card = card.child(pod_header(theme));
                for (i, pod) in list.pods.iter().take(PANEL_ROWS).enumerate() {
                    let row = p * 1000 + i;
                    card = card.child(pod_row_el(row, pod, &age(pod.created, now), theme));
                }
            }
            Some(PanelData::Logs(r)) => {
                for (i, e) in r.errors.iter().enumerate() {
                    card = card.child(
                        div()
                            .text_sm()
                            .text_color(theme.danger)
                            .child(sel(("devops-panel-error", p * 1000 + i), e.clone())),
                    );
                }
                card = card.child(muted(
                    &lines_and_traces(r.lines.len(), r.traces.len()),
                    theme,
                ));
                let start = r.lines.len().saturating_sub(PANEL_ROWS);
                for (i, l) in r.lines.iter().enumerate().skip(start) {
                    card = card.child(self.line_el(
                        p * 100_000 + i,
                        l,
                        LinesOf::Panel(at.0, at.1),
                        theme,
                        cx,
                    ));
                }
            }
        }
        card
    }
}

/// JetBrains Mono, as the terminal uses it, else the theme's mono font.
fn log_font(cx: &App) -> SharedString {
    static FONT: std::sync::OnceLock<Option<&str>> = std::sync::OnceLock::new();
    let found = *FONT.get_or_init(|| {
        let names = cx.text_system().all_font_names();
        crate::terminal::TERMINAL_FONTS
            .into_iter()
            .chain(["JetBrains Mono"])
            .find(|f| names.iter().any(|n| n == f))
    });
    found.map_or_else(|| cx.theme().mono_font_family.clone(), Into::into)
}

fn tok_color(t: highlight::Tok, theme: &gpui_component::Theme) -> gpui::Hsla {
    use highlight::{Level, Tok};
    match t {
        Tok::Time => theme.muted_foreground,
        Tok::Level(Level::Error) => theme.danger,
        Tok::Level(Level::Warn) => theme.warning,
        Tok::Level(Level::Info) => theme.info,
        Tok::Level(Level::Debug) => theme.muted_foreground,
        Tok::Key => theme.cyan,
        Tok::Str => theme.green,
        Tok::Num => theme.magenta,
        Tok::Punct => theme.muted_foreground,
    }
}

/// One pod log line: its local time, its container when there are several, and the text
/// coloured by [`highlight::highlight`]. The text selects with the mouse; right-click copies it or
/// the whole log.
fn pod_log_line(
    i: usize,
    l: &PodLogLine,
    multi: bool,
    band: Vec<AnyElement>,
    page: &gpui::WeakEntity<DevopsPage>,
    theme: &gpui_component::Theme,
) -> AnyElement {
    let spans = highlight::highlight(&l.text);
    let error = highlight::line_level(&spans) == Some(highlight::Level::Error);
    let highlights: Vec<_> = spans
        .into_iter()
        .map(|(r, t)| {
            (
                r,
                HighlightStyle {
                    color: Some(tok_color(t, theme)),
                    ..Default::default()
                },
            )
        })
        .collect();
    let when =
        l.at.map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%H:%M:%S%.3f")
                .to_string()
        })
        .unwrap_or_default();
    let (line, page) = (copy::pod_line_text(l, multi), page.clone());
    h_flex()
        .id(("devops-pod-line", i))
        .debug_selector(|| format!("pod-line-{i}"))
        .relative()
        .w_full()
        .gap_2()
        .items_start()
        .when(error, |d| d.bg(theme.danger.opacity(0.06)))
        .children(band)
        .child(
            div()
                .flex_none()
                .text_color(theme.muted_foreground)
                .child(when),
        )
        .when(multi, |d| {
            d.child(
                div()
                    .flex_none()
                    .text_color(theme.blue)
                    .child(format!("[{}]", l.container)),
            )
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .child(sel(("devops-pod-text", i), l.text.clone()).highlights(highlights)),
        )
        .context_menu(move |menu, _, cx| {
            let all = page
                .upgrade()
                .map(|p| {
                    let p = p.read(cx);
                    copy::pod_log_text(p.pod_log.lines(), multi)
                })
                .unwrap_or_default();
            menu.item(copy_item("Copy line", line.clone()))
                .item(copy_item("Copy whole log", all))
        })
        .into_any_element()
}

fn logs_of(got: Result<Reply, pabrica_core::EngineError>) -> Result<LogResult, String> {
    match got {
        Ok(Reply::Logs(r)) => Ok(*r),
        Ok(other) => Err(format!("Unexpected reply: {other:?}")),
        Err(e) => Err(e.message),
    }
}

/// The first and last few characters of a long trace id.
fn short_trace(id: &str) -> String {
    let n = id.chars().count();
    if n <= 14 {
        return id.to_owned();
    }
    let head: String = id.chars().take(6).collect();
    let tail: String = id.chars().skip(n - 6).collect();
    format!("{head}..{tail}")
}

fn muted(text: &str, theme: &gpui_component::Theme) -> gpui::Div {
    div()
        .text_sm()
        .text_color(theme.muted_foreground)
        .child(text.to_owned())
}

fn kv(key: &str, value: String, theme: &gpui_component::Theme) -> gpui::Div {
    h_flex()
        .gap_3()
        .text_sm()
        .child(
            div()
                .w(px(80.0))
                .text_color(theme.muted_foreground)
                .child(key.to_owned()),
        )
        .child(sel(SharedString::from(format!("devops-kv-{key}")), value))
}

fn section_title(text: &str, theme: &gpui_component::Theme) -> gpui::Div {
    div()
        .pt_1()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(text.to_owned())
}

fn lines_and_traces(lines: usize, traces: usize) -> String {
    let s = |n| if n == 1 { "" } else { "s" };
    format!("{lines} line{}, {traces} trace{}", s(lines), s(traces))
}

const POD_COLS: [(&str, f32); 7] = [
    ("Namespace", 90.0),
    ("Name", 0.0),
    ("Ready", 60.0),
    ("Status", 140.0),
    ("Restarts", 70.0),
    ("Age", 50.0),
    ("Node", 90.0),
];

fn cell(text: String, w: f32) -> gpui::Div {
    let d = div().truncate().child(text);
    if w > 0.0 {
        d.w(px(w)).flex_none()
    } else {
        d.flex_1().min_w_0()
    }
}

fn pod_header(theme: &gpui_component::Theme) -> gpui::Div {
    POD_COLS.iter().fold(
        h_flex()
            .gap_3()
            .px_2()
            .text_xs()
            .text_color(theme.muted_foreground),
        |row, (name, w)| row.child(cell((*name).to_owned(), *w)),
    )
}

/// A dashboard pod row; right-click copies the pod's name or the whole row.
fn pod_row_el(
    ix: usize,
    p: &pabrica_core::Pod,
    age: &str,
    theme: &gpui_component::Theme,
) -> impl IntoElement {
    let bad = pod_unhealthy(p);
    let vals = pod_row(p, age);
    let copies = pod_copies(p, age);
    let mut row = h_flex()
        .id(("devops-panel-pod", ix))
        .gap_3()
        .px_2()
        .py(px(2.0))
        .rounded_md()
        .text_sm();
    for (i, (v, (_, w))) in vals.into_iter().zip(POD_COLS).enumerate() {
        let c = cell(v, w);
        row = row.child(if i == 3 && bad {
            c.text_color(theme.danger)
        } else {
            c
        });
    }
    row.context_menu(move |menu, _, _| copy::copies_menu(menu, copies.clone()))
}

fn pod_row(p: &pabrica_core::Pod, age: &str) -> [String; 7] {
    [
        p.namespace.clone(),
        p.name.clone(),
        p.ready.clone(),
        p.status.clone(),
        p.restarts.to_string(),
        age.to_owned(),
        p.node.clone().unwrap_or_default(),
    ]
}

fn pod_copies(p: &pabrica_core::Pod, age: &str) -> copy::Copies {
    vec![
        ("Copy pod name", p.name.clone().into()),
        ("Copy row", copy::row_text(pod_row(p, age)).into()),
    ]
}

fn container_copies(name: &str, image: &str) -> copy::Copies {
    vec![
        ("Copy container name", name.to_owned().into()),
        ("Copy image", image.to_owned().into()),
    ]
}

/// `all` is every line of its list.
fn line_copies(l: &LogLine, link: String, all: SharedString) -> copy::Copies {
    let mut copies: copy::Copies = vec![
        ("Copy message", l.message.clone().into()),
        ("Copy line", copy::log_line_text(l).into()),
    ];
    if let Some(t) = &l.trace {
        copies.push(("Copy trace id", t.clone().into()));
    }
    copies.push(("Copy CloudWatch link", link.into()));
    copies.push(("Copy all lines", all));
    copies
}

impl Render for DevopsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stale = self.last_shown.is_none_or(|t| {
            t.elapsed() > Duration::from_secs(u64::from(self.cfg.refresh_secs).max(30) + 2)
        });
        self.last_shown = Some(Instant::now());
        self.keyed = self.focus.contains_focused(window, cx);
        if stale {
            // Back on the page after a while: reread the environments, then fetch the view.
            self.load_config(true, cx);
        }
        let theme = cx.theme().clone();
        let body = match self.view {
            DevopsView::Dashboards => self.render_dashboards(window, cx),
            DevopsView::Logs => self.render_logs(cx),
            DevopsView::Aws => self.render_aws(cx),
            DevopsView::Kubernetes => self.render_pods(window, cx),
            DevopsView::Pagerduty => {
                self.make_asks(window, cx);
                self.render_pagerduty(self.focus.is_focused(window), cx)
            }
        };
        let footer = self.error.clone().map(|e| {
            div()
                .px_3()
                .py_1()
                .text_xs()
                .border_t_1()
                .border_color(theme.border)
                .text_color(theme.danger)
                .child(e)
        });
        let sso = self.sso_needed().map(|profile| {
            let dir = self.cfg.sign_in_dir.clone();
            h_flex()
                .px_3()
                .py_2()
                .gap_2()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .child(format!("AWS sign-in needed for profile {profile}.")),
                )
                .child(
                    Button::new("devops-sso")
                        .label("Sign in")
                        .child(crate::keymap::key_hint(SIGN_IN_KEYS))
                        .small()
                        .primary()
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(DevopsEvent::SignIn {
                                profile: profile.clone(),
                                dir: dir.clone(),
                            })
                        })),
                )
        });
        crate::reading_cursor::on_moves(v_flex(), cx, Self::move_log_cursor)
            .size_full()
            .track_focus(&self.focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.focus.contains_focused(window, cx) {
                        window.focus(&this.focus, cx)
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &ShowDashboards, _, cx| this.go(DevopsView::Dashboards, cx)),
            )
            .on_action(cx.listener(|this, _: &ShowLogs, _, cx| this.go(DevopsView::Logs, cx)))
            .on_action(cx.listener(|this, _: &ShowAws, _, cx| this.go(DevopsView::Aws, cx)))
            .on_action(
                cx.listener(|this, _: &ShowKubernetes, _, cx| this.go(DevopsView::Kubernetes, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ShowPagerduty, _, cx| this.go(DevopsView::Pagerduty, cx)),
            )
            .key_context(
                match self.view == DevopsView::Pagerduty && self.books.open.is_some() {
                    true => "DevopsPage Runbook",
                    false => CONTEXT,
                },
            )
            .map(|el| {
                let this = cx.entity().downgrade();
                crate::detail::caret::on_motions(el, move |m, _, cx| {
                    let _ = this.update(cx, |p, cx| p.runbook_motion(m, cx));
                })
            })
            .on_key_down(cx.listener(Self::slash_key))
            .on_action(cx.listener(|this, _: &SignIn, _, cx| this.sign_in(cx)))
            .on_action(cx.listener(|this, _: &NextTab, _, cx| this.cycle_tab(true, cx)))
            .on_action(cx.listener(|this, _: &PrevTab, _, cx| this.cycle_tab(false, cx)))
            .on_action(cx.listener(|this, _: &NextEnv, _, cx| this.cycle_env(true, cx)))
            .on_action(cx.listener(|this, _: &PrevEnv, _, cx| this.cycle_env(false, cx)))
            .on_action(cx.listener(|this, _: &NextRegion, _, cx| this.cycle_region(true, cx)))
            .on_action(cx.listener(|this, _: &PrevRegion, _, cx| this.cycle_region(false, cx)))
            .on_action(cx.listener(|this, _: &FocusFilter, w, cx| this.focus_filter(w, cx)))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.refresh(cx)))
            .on_action(cx.listener(|this, _: &IncidentDown, w, cx| this.step_item(1, w, cx)))
            .on_action(cx.listener(|this, _: &TogglePodDock, _, cx| this.toggle_pod_dock(cx)))
            .on_action(cx.listener(|this, _: &IncidentUp, w, cx| this.step_item(-1, w, cx)))
            .on_action(cx.listener(|this, _: &AckIncident, w, cx| {
                this.key_incident(IncidentStatus::Acknowledged, w, cx)
            }))
            .on_action(cx.listener(|this, _: &ResolveIncident, w, cx| {
                this.key_incident(IncidentStatus::Resolved, w, cx)
            }))
            .on_action(cx.listener(|this, _: &Back, w, cx| this.back(w, cx)))
            .on_action(cx.listener(|this, _: &FocusTable, w, cx| this.focus_table(w, cx)))
            // Before the one of `on_jumps`, which is for an item with a cursor.
            .on_action(cx.listener(|this, _: &ShowContextMenu, w, cx| this.pick_item_menu(w, cx)))
            .map(|d| {
                crate::keymap::on_jumps(d, cx, |this: &mut Self, j, _, cx| {
                    this.step_row(j.delta(), cx)
                })
            })
            .on_action(cx.listener(|this, _: &RowDown, _, cx| this.step_row(1, cx)))
            .on_action(cx.listener(|this, _: &RowUp, _, cx| this.step_row(-1, cx)))
            .on_action(cx.listener(|this, _: &OpenRow, _, cx| this.act_on_row(None, cx)))
            .on_action(cx.listener(|this, _: &ExpandRow, _, cx| this.act_on_row(Some(true), cx)))
            .on_action(cx.listener(|this, _: &CollapseRow, _, cx| this.act_on_row(Some(false), cx)))
            .on_action(cx.listener(|this, _: &LeaveTable, w, cx| w.focus(&this.focus, cx)))
            .on_action(cx.listener(|this, _: &OpenColumns, w, cx| this.open_columns(w, cx)))
            .on_action(cx.listener(|this, _: &PickRange, w, cx| this.pick_range(w, cx)))
            .on_action(cx.listener(|this, _: &PickRefresh, w, cx| this.pick_refresh(w, cx)))
            .on_action(cx.listener(|this, _: &RangeBack, _, cx| this.shift_range(false, cx)))
            .on_action(cx.listener(|this, _: &RangeForward, _, cx| this.shift_range(true, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom_out(cx)))
            .on_action(cx.listener(|this, _: &ToggleUtc, _, cx| {
                if this.on_metrics() {
                    this.set_utc(!this.cfg.utc, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ReloadFiles, _, cx| this.reload_files(cx)))
            .on_action(cx.listener(|this, _: &NewPrometheus, w, cx| {
                if this.managing() && !this.editing() {
                    this.new_prometheus(w, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenFolder, _, cx| {
                if this.managing() {
                    manage::open_folder(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &PodInTab, _, cx| {
                if this.view == DevopsView::Kubernetes && this.open_pod.is_some() {
                    this.pod_to_tab(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &PodDetails, w, cx| {
                let shown = this.open_pod.is_some() && !this.pod_in_tab;
                match this.view == DevopsView::Kubernetes && shown {
                    true => this.pod_details(w, cx),
                    false => cx.propagate(),
                }
            }))
            .on_action(cx.listener(|this, _: &OpenPagerduty, _, cx| {
                if this.view == DevopsView::Pagerduty {
                    pd_web::open(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenRunbook, _, cx| this.key_runbook(cx)))
            .on_action(cx.listener(|this, _: &PickLink, w, cx| this.pick_book_link(w, cx)))
            .on_action(cx.listener(|this, _: &OpenTrace, w, cx| {
                match this.books.open.is_some() && this.focus.is_focused(w) {
                    true if this.view == DevopsView::Pagerduty => this.enter_cell(w, cx),
                    _ => this.open_cursor_trace(w, cx),
                }
            }))
            .on_action(cx.listener(|this, _: &RunNext, w, cx| this.run_and_next(w, cx)))
            .on_action(cx.listener(|this, _: &OpenAsk, _, cx| this.open_ask_chat(cx)))
            .on_action(cx.listener(|this, _: &PickTrace, w, cx| this.pick_trace(w, cx)))
            .on_action(cx.listener(|this, _: &CopyLink, w, cx| this.copy_line_link(w, cx)))
            .on_action(cx.listener(|this, _: &SortBy, w, cx| this.pick_sort(w, cx)))
            .on_action(cx.listener(|this, _: &StarRow, w, cx| this.pick_star(w, cx)))
            .on_action(
                cx.listener(|this, _: &PickChartLine, w, cx| this.pick_chart_line(false, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ToggleChartLine, w, cx| this.pick_chart_line(true, w, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleFavourites, _, cx| {
                if this.view == DevopsView::Kubernetes && !this.cfg.kube.favourites.is_empty() {
                    this.set_show_all(!this.cfg.kube.show_all, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Follow, _, cx| {
                if this.view == DevopsView::Logs {
                    this.toggle_live(cx);
                } else if this.open_pod.is_some() {
                    this.follow_log(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleMode, _, cx| {
                if this.view == DevopsView::Logs {
                    this.mode = match this.mode {
                        LogMode::Insights => LogMode::Filter,
                        LogMode::Filter => LogMode::Insights,
                    };
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &Search, w, cx| {
                if this.view == DevopsView::Logs {
                    this.run_logs(cx);
                } else if this.view == DevopsView::Pagerduty {
                    this.run_selected(w, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SaveToDashboard, window, cx| {
                if this.managing() {
                    this.save_editor(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Manage, window, cx| {
                if this.view == DevopsView::Dashboards {
                    this.toggle_manage(window, cx);
                } else {
                    cx.emit(DevopsEvent::Go(Route::Settings(Some("devops".into()))));
                }
            }))
            .on_action(cx.listener(|this, _: &NewDashboard, window, cx| {
                if this.managing() {
                    this.add_in_manage(window, cx);
                } else if this.view == DevopsView::Dashboards {
                    this.new_dashboard(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &DeleteDashboard, w, cx| {
                if let (DevopsView::Dashboards, Some(ix)) = (this.view, this.last_dashboard) {
                    this.ask_delete_dashboard(ix, w, cx);
                }
            }))
            .children(sso)
            .child(div().flex_1().min_h_0().child(body))
            .children(footer)
            .relative()
            .child(crate::theme::focus_ring(self.keyed, cx))
    }
}

/// The profile in an `aws sso login --profile X` hint, or `fallback` when a text only says the SSO
/// session is gone. `None` when nothing failed for that reason.
fn sso_profile(texts: &[&str], fallback: Option<&str>) -> Option<String> {
    let hit = texts.iter().find(|t| {
        let l = t.to_lowercase();
        l.contains("aws sso login")
            || (l.contains("sso") && (l.contains("expired") || l.contains("token")))
    })?;
    if let Some(i) = hit.find("--profile ") {
        let p: String = hit[i + "--profile ".len()..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c))
            .collect();
        if !p.is_empty() {
            return Some(p);
        }
    }
    fallback.filter(|p| !p.is_empty()).map(str::to_owned)
}

#[cfg(test)]
mod sso_tests {
    use super::sso_profile;

    #[test]
    fn the_profile_comes_from_the_hint_else_the_environment() {
        let hint =
            "AWS: token expired. Sign in with `aws sso login --profile staging`, then retry.";
        assert_eq!(sso_profile(&[hint], Some("x")).as_deref(), Some("staging"));
        let kube =
            "iau: Error when retrieving token from sso: Token has expired and refresh failed";
        assert_eq!(
            sso_profile(&["ok", kube], Some("integration")).as_deref(),
            Some("integration")
        );
        assert_eq!(
            sso_profile(&["connection refused"], Some("integration")),
            None
        );
        assert_eq!(sso_profile(&[kube], Some("")), None);
        // Only profile-name characters are taken, so nothing else can reach the command line.
        let evil = "aws sso login --profile a;rm -rf /";
        assert_eq!(sso_profile(&[evil], None).as_deref(), Some("a"));
    }
}

#[cfg(test)]
mod local_terminal_tests {
    use pabrica_core::{Command, PtySize, TerminalTarget};

    #[test]
    fn only_a_local_shell_is_window_only() {
        let size = PtySize { rows: 1, cols: 1 };
        let open = |target| Command::TerminalOpen { target, size };
        assert!(open(TerminalTarget::Local { cwd: None }).ui_only());
        assert!(
            !open(TerminalTarget::Shell {
                row: pabrica_core::RowId("r".into())
            })
            .ui_only()
        );
    }
}

#[cfg(test)]
mod kube_view_tests {
    use gpui::px;
    use pabrica_core::{KubeKind, KubeResource, Pod, PodDetail, PodList, PodLogLine, ResourceList};

    use super::*;

    fn pod(name: &str, status: &str, ready: &str, restarts: u32) -> Pod {
        Pod {
            context: "dev".into(),
            namespace: "doors".into(),
            name: name.into(),
            ready: ready.into(),
            status: status.into(),
            restarts,
            created: None,
            node: None,
            labels: [("app".to_owned(), "doors-api".to_owned())].into(),
        }
    }

    /// What is left of the smallest window beside the sidebar.
    #[test]
    fn an_incidents_title_and_the_pod_panes_buttons_fit_the_smallest_window() {
        let run = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let engine = pabrica_core::fixtures::FakeEngine::start();
                let mut app = gpui::TestAppContext::single();
                app.update(gpui_component::init);
                let (page, cx) =
                    app.add_window_view(|window, cx| DevopsPage::new(engine, window, cx));
                let size = gpui::size(px(850.), px(490.));
                cx.simulate_resize(size);
                cx.run_until_parked();
                let pod = pod(
                    "alarms-worker-5f8d7c9b8-xyz12",
                    "CrashLoopBackOff",
                    "0/1",
                    14,
                );
                page.update(cx, |p, cx| {
                    p.loaded = true;
                    p.view = DevopsView::Pagerduty;
                    p.incidents = Some(Ok(vec![Incident {
                        id: "Q1".into(),
                        number: 1042,
                        title: "alarms-worker: queue is not reachable".into(),
                        status: IncidentStatus::Triggered,
                        urgency: pabrica_core::IncidentUrgency::High,
                        service: pabrica_core::IncidentService {
                            id: "S1".into(),
                            name: "alarms-worker".into(),
                        },
                        url: String::new(),
                        created_at: chrono::Utc::now(),
                        assignees: Vec::new(),
                    }]));
                    cx.notify();
                });
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let title = cx.debug_bounds("pd-title").unwrap();
                let steps = cx.debug_bounds("pd-steps Q1").unwrap();
                assert!(title.size.width >= px(280.), "{title:?}");
                assert!(steps.right() <= size.width, "{steps:?}");

                page.update(cx, |p, cx| {
                    p.view = DevopsView::Kubernetes;
                    p.pods = Some(PodList {
                        pods: vec![pod.clone()],
                        errors: Vec::new(),
                    });
                    p.sync_table(cx);
                    p.select_row(0, cx);
                    cx.notify();
                });
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let title = cx.debug_bounds("pod-title").unwrap();
                let buttons = cx.debug_bounds("pod-buttons").unwrap();
                assert!(title.size.width >= px(200.), "{title:?}");
                assert!(title.right() <= size.width, "{title:?}");
                assert!(buttons.right() <= size.width, "{buttons:?}");
            })
            .unwrap();
        run.join().unwrap();
    }

    /// A service expands to its two pods, a pod opens the pane on the right with a coloured log,
    /// and all of it draws.
    #[test]
    fn a_service_expands_to_its_pods_and_a_pod_opens_its_pane() {
        let run = std::thread::Builder::new()
            .stack_size(4 * 1024 * 1024)
            .spawn(|| {
                let engine = pabrica_core::fixtures::FakeEngine::start();
                let mut app = gpui::TestAppContext::single();
                app.update(gpui_component::init);
                let (page, cx) =
                    app.add_window_view(|window, cx| DevopsPage::new(engine, window, cx));
                let pods = vec![
                    pod("doors-api-7d9c5b6f4-abcde", "Running", "1/1", 0),
                    pod("doors-api-7d9c5b6f4-fghij", "CrashLoopBackOff", "0/1", 7),
                ];
                page.update(cx, |p, cx| {
                    p.loaded = true;
                    p.view = DevopsView::Kubernetes;
                    p.cfg.kube.kind = Some(KubeKind::Services);
                    p.pods = Some(PodList {
                        pods: pods.clone(),
                        errors: Vec::new(),
                    });
                    p.resources = Some(ResourceList {
                        items: vec![KubeResource {
                            kind: KubeKind::Services,
                            context: "dev".into(),
                            namespace: "doors".into(),
                            name: "doors-api".into(),
                            created: None,
                            fields: Default::default(),
                            selector: [("app".to_owned(), "doors-api".to_owned())].into(),
                            unhealthy: false,
                        }],
                        errors: Vec::new(),
                    });
                    p.sync_table(cx);
                    p.select_row(0, cx);
                });
                let lines = page.read_with(cx, |p, cx| p.table.read(cx).delegate().lines.len());
                assert_eq!(lines, 3, "the service and its two pods");

                page.update(cx, |p, cx| {
                    p.select_row(2, cx);
                    assert_eq!(
                        p.open_pod.as_ref().map(|k| k.2.as_str()),
                        Some("doors-api-7d9c5b6f4-fghij")
                    );
                    p.detail = Some(Ok(PodDetail {
                        pod: pods[1].clone(),
                        containers: Vec::new(),
                        events: Vec::new(),
                        logs: String::new(),
                        errors: Vec::new(),
                    }));
                    p.pod_log.add(vec![PodLogLine {
                        at: Some(chrono::Utc::now()),
                        container: "api".into(),
                        text: r#"{"level":"error","msg":"boom","n":1}"#.into(),
                    }]);
                });
                let page2 = page.clone();
                cx.draw(
                    gpui::point(px(0.), px(0.)),
                    gpui::size(px(1400.), px(900.)),
                    |_, _| page2.into_element(),
                );
                // Starring the service's name keeps only favourites.
                page.update(cx, |p, cx| p.toggle_favourite("doors", "other", cx));
                let lines = page.read_with(cx, |p, cx| p.table.read(cx).delegate().lines.len());
                assert_eq!(lines, 0, "favourites only, and the service is not one");
            })
            .unwrap();
        run.join().unwrap();
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn one_trace_is_not_called_traces() {
        assert_eq!(lines_and_traces(2, 1), "2 lines, 1 trace");
    }

    #[test]
    fn tabs_environments_and_regions_wrap_both_ways() {
        assert_eq!(step(None, 3, true), 0);
        assert_eq!(step(Some(2), 3, true), 0);
        assert_eq!(step(Some(0), 3, false), 2);
        assert_eq!(step(Some(1), 3, false), 0);
    }

    #[test]
    fn every_page_key_parses_and_views_read_ctrl_1_to_5() {
        for k in [
            SIGN_IN_KEYS,
            ENV_KEYS,
            REGION_KEYS,
            FILTER_KEYS,
            REFRESH_KEYS,
            FAVS_KEYS,
            COLUMNS_KEYS,
            FOLLOW_KEYS,
            MODE_KEYS,
            SEARCH_KEYS,
            SAVE_KEYS,
            NEW_DASH_KEYS,
            DELETE_DASH_KEYS,
            ACK_KEYS,
            RESOLVE_KEYS,
            DOCK_KEYS,
        ] {
            gpui::Keystroke::parse(k).unwrap_or_else(|_| panic!("bad keys {k}"));
        }
        assert_eq!(view_keys(DevopsView::Dashboards), "Ctrl+1");
        assert_eq!(view_keys(DevopsView::Pagerduty), "Ctrl+5");
    }
}

/// Acknowledge only a triggered incident; resolve any that is not resolved yet.
fn incident_step_allowed(from: IncidentStatus, to: IncidentStatus) -> bool {
    match to {
        IncidentStatus::Acknowledged => from == IncidentStatus::Triggered,
        IncidentStatus::Resolved => from != IncidentStatus::Resolved,
        IncidentStatus::Triggered => false,
    }
}

#[cfg(test)]
mod incident_key_tests {
    use super::*;

    #[test]
    fn keys_only_take_the_steps_the_buttons_offer() {
        use IncidentStatus::*;
        assert!(incident_step_allowed(Triggered, Acknowledged));
        assert!(!incident_step_allowed(Acknowledged, Acknowledged));
        assert!(incident_step_allowed(Acknowledged, Resolved));
        assert!(!incident_step_allowed(Resolved, Resolved));
    }
}

#[cfg(test)]
mod keyboard_tests {
    use pabrica_core::{KubeKind, KubeResource, Pod, PodList, ResourceList};

    use super::*;

    fn pod(name: &str) -> Pod {
        Pod {
            context: "dev".into(),
            namespace: "doors".into(),
            name: name.into(),
            ready: "1/1".into(),
            status: "Running".into(),
            restarts: 0,
            created: None,
            node: None,
            labels: [("app".to_owned(), "doors-api".to_owned())].into(),
        }
    }

    /// Not the button that opened the menu, which would close it with nothing changed.
    #[test]
    fn space_hides_the_column_at_the_cursor_once_the_config_is_loaded() {
        let run = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                use crate::keymap::{KeymapStyle, apply, bind};
                for style in [KeymapStyle::Default, KeymapStyle::Vim] {
                    for key in ["space", "enter"] {
                        let engine = pabrica_core::fixtures::FakeEngine::start();
                        let mut app = gpui::TestAppContext::single();
                        app.update(|cx| {
                            gpui_component::init(cx);
                            bind(cx);
                        });
                        let (page, cx) =
                            app.add_window_view(|window, cx| DevopsPage::new(engine, window, cx));
                        page.update_in(cx, |p, window, cx| {
                            apply(&Default::default(), style, cx);
                            p.loaded = true;
                            p.view = DevopsView::Kubernetes;
                            window.focus(&p.focus, cx);
                        });
                        cx.update(|window, cx| window.draw(cx).clear(cx));
                        let shown = |cx: &mut gpui::VisualTestContext| {
                            page.read_with(cx, |p, _| visible_columns(p.kind(), &p.cfg.kube).len())
                        };
                        let before = shown(cx);
                        let press = |k: &str, cx: &mut gpui::VisualTestContext| {
                            cx.simulate_keystrokes(k);
                            cx.run_until_parked();
                            cx.update(|window, cx| window.draw(cx).clear(cx));
                        };
                        for k in ["alt-c", "down", "down", key] {
                            press(k, cx);
                        }
                        assert_ne!(shown(cx), before, "{key} in {style:?}");
                        // Still open, at the same line: the key again takes the tick back.
                        press(key, cx);
                        assert_eq!(shown(cx), before, "{key} again in {style:?}");
                        press("escape", cx);
                        page.read_with(cx, |p, _| assert!(p.columns_menu.is_none()));
                    }
                }
            });
        run.unwrap().join().unwrap();
    }

    /// `/` and Esc leave the filter; `t` takes the pod table, which j, k, l, h and Enter drive.
    #[test]
    fn the_filter_and_the_pod_table_work_by_key() {
        let run = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let engine = pabrica_core::fixtures::FakeEngine::start();
                let mut app = gpui::TestAppContext::single();
                app.update(gpui_component::init);
                let (page, cx) =
                    app.add_window_view(|window, cx| DevopsPage::new(engine, window, cx));
                page.update(cx, |p, cx| {
                    p.loaded = true;
                    p.view = DevopsView::Kubernetes;
                    p.cfg.kube.kind = Some(KubeKind::Services);
                    p.pods = Some(PodList {
                        pods: vec![pod("doors-api-a"), pod("doors-api-b")],
                        errors: Vec::new(),
                    });
                    p.resources = Some(ResourceList {
                        items: vec![KubeResource {
                            kind: KubeKind::Services,
                            context: "dev".into(),
                            namespace: "doors".into(),
                            name: "doors-api".into(),
                            created: None,
                            fields: Default::default(),
                            selector: [("app".to_owned(), "doors-api".to_owned())].into(),
                            unhealthy: false,
                        }],
                        errors: Vec::new(),
                    });
                    p.sync_table(cx);
                });
                let focus = page.read_with(cx, |p, _| p.focus.clone());
                cx.update(|window, cx| window.focus(&focus, cx));
                let draw = |cx: &mut gpui::VisualTestContext| {
                    cx.update(|window, cx| window.draw(cx).clear(cx))
                };
                let focused = |cx: &mut gpui::VisualTestContext| cx.update(|w, cx| w.focused(cx));
                let lines = |cx: &mut gpui::VisualTestContext| {
                    page.read_with(cx, |p, cx| p.table.read(cx).delegate().lines.len())
                };
                draw(cx);

                cx.simulate_keystrokes("/ d o");
                assert_ne!(focused(cx), Some(focus.clone()), "/ is in the filter");
                cx.simulate_keystrokes("escape");
                assert_eq!(focused(cx), Some(focus.clone()), "Esc leaves the filter");
                let text = page.read_with(cx, |p, cx| p.pod_filter.read(cx).value().to_string());
                assert_eq!(text, "do", "the filter keeps its text");

                draw(cx);
                cx.simulate_keystrokes("t");
                let table = page.read_with(cx, |p, cx| p.table.focus_handle(cx));
                assert_eq!(focused(cx), Some(table), "t takes the table");
                assert_eq!(lines(cx), 1, "the service starts shut");
                draw(cx);
                cx.simulate_keystrokes("l");
                assert_eq!(lines(cx), 3, "l opens the service");
                draw(cx);
                cx.simulate_keystrokes("j j");
                let open = page.read_with(cx, |p, _| p.open_pod.clone());
                assert_eq!(open, None, "moving opens nothing");
                draw(cx);
                cx.simulate_keystrokes("enter");
                let open = page.read_with(cx, |p, _| p.open_pod.clone().map(|k| k.2));
                assert_eq!(open.as_deref(), Some("doors-api-b"), "Enter opens the pod");
                draw(cx);
                cx.simulate_keystrokes("k k h");
                assert_eq!(lines(cx), 1, "h shuts the service");
                draw(cx);
                cx.simulate_keystrokes("escape");
                assert_eq!(
                    focused(cx),
                    Some(focus),
                    "Esc gives the keys back to the page"
                );
            })
            .unwrap();
        run.join().unwrap();
    }
}

#[cfg(test)]
mod pod_dock_tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    /// Dropping the pod header on an edge docks and remembers it; on the tab strip it asks for a tab.
    #[test]
    fn dropping_the_pod_header_docks_it_or_opens_a_tab() {
        let run = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let engine = pabrica_core::fixtures::FakeEngine::start();
                let mut app = gpui::TestAppContext::single();
                app.update(gpui_component::init);
                let (page, cx) =
                    app.add_window_view(|window, cx| DevopsPage::new(engine, window, cx));
                let tabs = Rc::new(Cell::new(0));
                let seen = tabs.clone();
                let _sub = cx.update(|_, cx| {
                    cx.subscribe(&page, move |_, e: &DevopsEvent, _| {
                        if matches!(e, DevopsEvent::PodTab) {
                            seen.set(seen.get() + 1);
                        }
                    })
                });
                page.update(cx, |p, cx| {
                    p.dock_pod(PodSpot::Bottom, cx);
                    assert!(!p.cfg.kube.detail_bottom, "no pod open, nothing moves");
                    p.open_pod = Some(("dev".into(), "doors".into(), "api-1".into()));
                    p.pod_dragging = true;
                    p.dock_pod(PodSpot::Bottom, cx);
                    assert!(p.cfg.kube.detail_bottom);
                    assert!(!p.pod_dragging, "a drop ends the drag");
                    p.dock_pod(PodSpot::Right, cx);
                    assert!(!p.cfg.kube.detail_bottom);
                    p.dock_pod(PodSpot::Tab, cx);
                    p.dock_pod(PodSpot::Tab, cx);
                    assert!(p.pod_in_tab);
                });
                cx.run_until_parked();
                assert_eq!(tabs.get(), 1, "one tab, however often it is dropped there");
            })
            .unwrap();
        run.join().unwrap();
    }
}
