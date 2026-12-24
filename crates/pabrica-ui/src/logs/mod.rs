//! The Logs page: local files (rotated and gzipped parts joined) and CloudWatch log groups read
//! through the DevOps environments, shown with `pabrica-logs`. One tab per log. See
//! `docs/specs/logs.md`.

mod cloud;
pub mod logic;
mod panels;
mod rows;
mod s3;
mod viewer;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use gpui::{
    AnyElement, App, AppContext, ClipboardItem, Context, Entity, FocusHandle, Focusable,
    InteractiveElement, IntoElement, ParentElement, PathPromptOptions, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::scroll::{Scrollbar, ScrollbarMode};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Icon, IconName, Selectable, Sizable, Size, h_flex, v_flex};
use pabrica_core::{EngineHandle, LogsView};
use pabrica_logs::filter::{Rule, RuleSet};
use pabrica_logs::view::bookmarks::{Bookmarks, bookmarks_path};
use pabrica_logs::view::document::Document;
use pabrica_logs::view::settings::LogSettings;
use pabrica_logs::view::{export, join, scratch};
use pabrica_logs::when::{self, Zone};
use pabrica_logs::{MatchKind, Matcher, concat};

use viewer::{LogTab, ViewOpts};

use crate::form_frame::named_box;
use crate::tab_scroll::tab_row;
use crate::tab_strip;

gpui::actions!(
    logs,
    [
        OpenFile,
        FocusFind,
        FindNext,
        FindPrev,
        JumpToTime,
        ToggleBookmark,
        NextBookmark,
        PrevBookmark,
        ShowFilters,
        CloseTab,
        NextTab,
        PrevTab,
        MoveTabLeft,
        MoveTabRight,
        LineDown,
        LineUp,
        SelectDown,
        SelectUp,
        PageDown,
        PageUp,
        Top,
        Bottom,
        Escape,
        CopyLines,
        ToggleFollow,
        ToggleCloud,
        PickRecent,
        MergeOpen,
        SaveShownToFile,
        OpenConsole,
        ToggleWrap,
        ToggleJson,
        ToggleGap,
        ToggleZone,
        ToggleFileZone,
        ToggleMinimap,
        ToggleTimeline,
        ToggleSplit,
        SideFilters,
        SideBookmarks,
        SideSummary,
        SideTrace,
        FindRegex,
        FindCase,
        FindAllTabs,
        NextEnv,
        NextSource,
        ToggleMode,
        Read,
        AskAboutLog,
        /// The detail of the line with the cursor. In a list beside the log, what a click does.
        OpenLine,
        /// The same as a click on the row of a list, and the keys do not leave it.
        TickRow,
        /// A value of the line with the cursor, to show or hide the lines with it, or to trace it.
        PickValue,
        /// Star the log group with the cursor, or the S3 place.
        StarRow,
        /// From a box of the CloudWatch panel to its list.
        ToList
    ]
);

/// The page's key context.
pub const CONTEXT: &str = "LogsPage";
const TICK: Duration = Duration::from_millis(120);
/// In a window lower than this, the toolbar shows two rows and scrolls.
const SHORT: f32 = 720.0;
const TOOLS_H: f32 = 64.0;

struct Bound;
impl gpui::Global for Bound {}

fn bind(cx: &mut App) {
    use gpui::KeyBinding as K;
    if cx.has_global::<Bound>() {
        return;
    }
    cx.set_global(Bound);
    let c = Some(CONTEXT);
    let rows = Some("LogsPage && !Input");
    cx.bind_keys(crate::keymap::jump_bindings("LogsPage && !Input"));
    cx.bind_keys(crate::keymap::half_bindings("LogsPage && !Input"));
    cx.bind_keys([
        K::new("/", FocusFind, rows),
        K::new("ctrl-o", OpenFile, c),
        K::new("ctrl-f", FocusFind, c),
        K::new("f3", FindNext, c),
        K::new("shift-f3", FindPrev, c),
        K::new("ctrl-g", JumpToTime, c),
        K::new("ctrl-b", ToggleBookmark, c),
        K::new("f2", NextBookmark, c),
        K::new("shift-f2", PrevBookmark, c),
        K::new("ctrl-shift-f", ShowFilters, c),
        K::new("ctrl-w", CloseTab, c),
        K::new("ctrl-pagedown", NextTab, c),
        K::new("ctrl-pageup", PrevTab, c),
        K::new("]", NextTab, rows),
        K::new("[", PrevTab, rows),
        K::new("ctrl-shift-pagedown", MoveTabRight, c),
        K::new("ctrl-shift-pageup", MoveTabLeft, c),
        K::new("alt-f", ToggleFollow, c),
        K::new("alt-c", ToggleCloud, c),
        K::new("escape", Escape, c),
        K::new("down", LineDown, rows),
        K::new("j", LineDown, rows),
        K::new("up", LineUp, rows),
        K::new("k", LineUp, rows),
        K::new("shift-down", SelectDown, rows),
        K::new("shift-up", SelectUp, rows),
        K::new("pagedown", PageDown, rows),
        K::new("pageup", PageUp, rows),
        K::new("home", Top, rows),
        K::new("end", Bottom, rows),
        K::new("ctrl-c", CopyLines, rows),
        K::new("r", PickRecent, rows),
        K::new("m", MergeOpen, rows),
        K::new("x", SaveShownToFile, rows),
        K::new("c", OpenConsole, rows),
        K::new("w", ToggleWrap, rows),
        K::new("e", ToggleJson, rows),
        K::new("s", ToggleGap, rows),
        K::new("z", ToggleZone, rows),
        K::new("shift-z", ToggleFileZone, rows),
        K::new("shift-m", ToggleMinimap, rows),
        K::new("t", ToggleTimeline, rows),
        K::new("v", ToggleSplit, rows),
        K::new("1", SideFilters, rows),
        K::new("2", SideBookmarks, rows),
        K::new("3", SideSummary, rows),
        K::new("4", SideTrace, rows),
        K::new("a", AskAboutLog, rows),
        K::new("alt-r", FindRegex, c),
        K::new("alt-x", FindCase, c),
        K::new("alt-a", FindAllTabs, c),
        K::new("alt-e", NextEnv, c),
        K::new("alt-n", NextSource, c),
        K::new("alt-m", ToggleMode, c),
        K::new("ctrl-enter", Read, c),
        K::new("enter", OpenLine, rows),
        K::new("space", TickRow, Some("LogsList && !Input")),
        K::new("f", PickValue, rows),
        K::new("*", StarRow, Some("LogsList && !Input")),
        K::new("down", ToList, Some("LogsCloud > Input")),
    ]);
}

/// JetBrains Mono, as the terminal uses it, else the theme's mono font.
pub(crate) fn log_font(cx: &App) -> SharedString {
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

/// The side panel on the right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Filters,
    Bookmarks,
    Summary,
    Trace,
}

pub struct LogsPage {
    engine: EngineHandle,
    focus: FocusHandle,
    /// `<config>/logs`: settings, bookmarks and formats.
    dir: PathBuf,
    settings: LogSettings,
    bookmarks: Bookmarks,
    tabs: Vec<Entity<LogTab>>,
    strip: tab_strip::Strip,
    active: usize,
    /// The tab shown beside the active one.
    split: Option<usize>,
    /// Scrolling the left pane moves the right one to the same moment.
    sync_time: bool,
    last_sync: Option<i64>,
    side: Option<Side>,
    side_rows: rows::Rows,
    cloud_rows: rows::Rows,
    /// The CloudWatch panel, its boxes included.
    cloud_focus: FocusHandle,
    /// In a short window the panel and the toolbar scroll.
    cloud_scroll: gpui::ScrollHandle,
    tools_scroll: gpui::ScrollHandle,
    /// The CloudWatch browser shows on the left.
    cloud_open: bool,
    cloud: cloud::Cloud,
    s3: s3::S3Panel,
    /// The AWS console page each cloud read came from, by its scratch file.
    links: HashMap<PathBuf, String>,
    find: Entity<InputState>,
    find_regex: bool,
    find_case: bool,
    find_all: bool,
    jump: Entity<InputState>,
    alert: Entity<InputState>,
    alert_matcher: Option<Arc<Matcher>>,
    panels: panels::Panels,
    joins: Vec<(join::Join, PathBuf)>,
    exports: Vec<export::Export>,
    status: Option<String>,
    /// Problems with `formats.json`, said once in the status bar.
    format_problems: Vec<String>,
    pub shown: bool,
    _subs: Vec<Subscription>,
    _poll: Task<()>,
}

impl Focusable for LogsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl LogsPage {
    pub fn new(engine: EngineHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind(cx);
        let dir = pabrica_config::Paths::from_system().config_dir.join("logs");
        let format_problems = pabrica_logs::view::formats::install(&dir);
        let settings = LogSettings::load(&dir);
        let bookmarks = Bookmarks::load_from(&bookmarks_path(&dir));
        let find = cx.new(|cx| InputState::new(window, cx).placeholder("text (Ctrl+F)"));
        // A placeholder is cut off, not wrapped, so these fit their boxes; hover for the detail.
        let jump = cx.new(|cx| InputState::new(window, cx).placeholder("09:15 (Ctrl+G)"));
        let alert = cx.new(|cx| InputState::new(window, cx).placeholder("text in new lines"));
        alert.update(cx, |s, cx| s.set_value(settings.alert.clone(), window, cx));
        let mut cloud = cloud::Cloud::new(window, cx);
        cloud.set_engine(engine.clone());
        let s3 = s3::S3Panel::new(window, cx);
        let panels = panels::Panels::new(window, cx);
        let mut subs = vec![
            cx.subscribe_in(
                &find,
                window,
                |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => this.run_find(cx),
                    InputEvent::PressEnter { shift, .. } => this.step_find(!*shift, window, cx),
                    _ => {}
                },
            ),
            cx.subscribe(&jump, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.jump_to_typed(cx);
                }
            }),
            cx.subscribe(&alert, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.set_alert(cx);
                }
            }),
        ];
        subs.extend(cloud::subscriptions(&cloud, window, cx));
        subs.extend(s3::subscriptions(&s3, window, cx));
        subs.extend(panels::subscriptions(&panels, window, cx));
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
            }
        });
        let mut page = Self {
            engine,
            focus: cx.focus_handle(),
            dir,
            alert_matcher: None,
            settings,
            bookmarks,
            tabs: Vec::new(),
            strip: Default::default(),
            active: 0,
            split: None,
            sync_time: true,
            last_sync: None,
            side: None,
            side_rows: rows::Rows::new(|p| &mut p.side_rows, cx),
            cloud_rows: rows::Rows::new(|p| &mut p.cloud_rows, cx),
            cloud_focus: cx.focus_handle(),
            cloud_scroll: gpui::ScrollHandle::new(),
            tools_scroll: gpui::ScrollHandle::new(),
            cloud_open: false,
            cloud,
            s3,
            links: HashMap::new(),
            find,
            find_regex: false,
            find_case: false,
            find_all: false,
            jump,
            alert,
            panels,
            joins: Vec::new(),
            exports: Vec::new(),
            status: None,
            format_problems,
            shown: false,
            _subs: subs,
            _poll: poll,
        };
        page.set_alert(cx);
        page
    }

    /// The zone the range boxes read times in: the one the page shows.
    fn range_zone(&self) -> crate::devops::time_range::Zone {
        crate::devops::time_range::Zone::of(self.settings.zone == Zone::Utc)
    }

    fn opts(&self) -> ViewOpts {
        ViewOpts {
            wrap: self.settings.wrap,
            json: self.settings.expand_json,
            gap: self.settings.show_gap,
            zone: self.settings.zone,
            file_zone: self.settings.file_zone,
            minimap: self.settings.minimap,
            timeline: self.settings.timeline,
        }
    }

    /// Changes a view setting and keeps it.
    fn set(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut LogSettings)) {
        change(&mut self.settings);
        self.save_settings(cx)
    }

    fn toggle_cloud(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cloud_open = !self.cloud_open;
        if self.cloud_open {
            self.cloud.load(cx);
            self.focus_cloud(window, cx);
        } else {
            // The box that had the keys is gone.
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// `Alt+C`: shows the panel and gives it the keys. Pressed again there, it closes.
    fn key_cloud(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cloud_open && !self.cloud_focus.contains_focused(window, cx) {
            return self.focus_cloud(window, cx);
        }
        self.toggle_cloud(window, cx);
    }

    fn toggle_split(&mut self, cx: &mut Context<Self>) {
        self.split = match self.split {
            Some(_) => None,
            None if self.tabs.len() > 1 => Some((self.active + 1) % self.tabs.len()),
            None => None,
        };
        self.last_sync = None;
        cx.notify();
    }

    /// `1` to `4`: shows the panel and gives it the keys. Pressed again there, it closes.
    fn key_side(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        let there = self.side_rows.focus.contains_focused(window, cx);
        if self.side != Some(side) || there {
            self.toggle_side(side, window, cx);
        }
        if self.side.is_some() {
            window.focus(&self.side_rows.focus, cx);
        }
    }

    fn toggle_side(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        self.side = (self.side != Some(side)).then_some(side);
        self.side_rows.go(0);
        if self.side.is_none() && self.side_rows.focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
        if self.side == Some(Side::Summary) {
            self.panels.start_summary(&self.tabs, self.active, cx);
        }
        cx.notify();
    }

    fn set_find(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Self)) {
        change(self);
        self.run_find(cx);
        cx.notify();
    }

    /// The AWS console page the log on show was read from.
    fn console_link(&self, cx: &App) -> Option<String> {
        let tab = self.active_tab()?;
        self.links.get(&tab.read(cx).doc.path).cloned()
    }

    /// The files opened and the CloudWatch and S3 reads made lately, newest first.
    fn recent(&self, me: gpui::WeakEntity<Self>) -> Vec<crate::link_picker::Item> {
        let files = self.settings.recent_files.iter().cloned().map(|p| {
            let me = me.clone();
            crate::link_picker::Item {
                label: p.display().to_string(),
                does: std::rc::Rc::new(move |_, cx| {
                    let _ = me.update(cx, |this, cx| this.open_path(&p, cx));
                }),
            }
        });
        let reads = self.settings.recent_reads.iter().cloned().map(|r| {
            let me = me.clone();
            let mut label = match r.keys.as_slice() {
                [] => format!("CloudWatch: {} ({})", r.group, r.env),
                [key] => format!("S3: {}/{key} ({})", logic::split_place(&r.group).0, r.env),
                keys => format!("S3: {}, {} objects ({})", r.group, keys.len(), r.env),
            };
            let note = self.other_profile(&r);
            if let Some(n) = &note {
                label = format!("{label}. {n}");
            }
            crate::link_picker::Item {
                label,
                does: std::rc::Rc::new(move |window, cx| {
                    if !r.keys.is_empty() {
                        let _ = me.update(cx, |this, cx| this.fill_s3(&r, window, cx));
                        return;
                    }
                    let view = LogsView {
                        env: Some(r.env.clone()),
                        groups: Some(vec![r.group.clone()]),
                        filter: Some(r.filter.clone()),
                        fill_only: true,
                        ..LogsView::default()
                    };
                    let _ = me.update(cx, |this, cx| {
                        this.apply_view(view, window, cx);
                        if note.is_some() {
                            this.status = note.clone();
                        }
                    });
                }),
            }
        });
        files.chain(reads).collect()
    }

    fn pick_recent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.recent(cx.entity().downgrade());
        if items.is_empty() {
            self.status = Some("Nothing opened yet.".into());
            return cx.notify();
        }
        let title = "Recent logs  (j k move · Enter opens · / filters · Esc closes)";
        crate::link_picker::open_titled(title, items, false, window, cx)
    }

    fn save_settings(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = self.settings.save(&self.dir) {
            self.status = Some(format!("Could not save the Logs settings: {e}"));
        }
        let opts = self.opts();
        for t in &self.tabs {
            t.update(cx, |t, cx| {
                t.set_opts(opts);
                cx.notify();
            });
        }
        cx.notify();
    }

    fn active_tab(&self) -> Option<&Entity<LogTab>> {
        self.tabs.get(self.active)
    }

    /// Runs `f` on the active tab and repaints it.
    fn with_active<R>(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut LogTab) -> R,
    ) -> Option<R> {
        let tab = self.active_tab()?.clone();
        Some(tab.update(cx, |t, cx| {
            let r = f(t);
            cx.notify();
            r
        }))
    }

    /// The tab's rules changed: filter again.
    fn rules_changed(&mut self, cx: &mut Context<Self>) {
        self.with_active(cx, |t| t.doc.apply_rules());
        cx.notify();
    }

    pub fn add_rule(&mut self, rule: Rule, cx: &mut Context<Self>) {
        self.with_active(cx, |t| t.doc.rules.rules.push(rule));
        self.side = Some(Side::Filters);
        self.rules_changed(cx);
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        let alert = self.alert_matcher.clone();
        for (i, t) in self.tabs.clone().into_iter().enumerate() {
            // Tabs off screen are polled only to tail them for an alert.
            let on_screen = self.shown && (i == self.active || Some(i) == self.split);
            let tailing = t.read(cx).doc.tailer.is_some();
            if on_screen || (tailing && alert.is_some()) {
                let c = t.update(cx, |t, _| t.poll(alert.as_deref()));
                if c && on_screen {
                    t.update(cx, |_, cx| cx.notify());
                }
                changed |= c;
            }
        }
        changed |= self.poll_jobs(cx);
        changed |= self.panels.poll(&self.tabs, self.active, cx);
        if self.sync_split(cx) {
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    fn poll_jobs(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = !self.joins.is_empty() || !self.exports.is_empty();
        let mut done = Vec::new();
        for (i, (j, from)) in self.joins.iter_mut().enumerate() {
            if let Some(out) = j.poll() {
                done.push((i, out, j.path().to_path_buf(), from.clone()));
            }
        }
        for (i, out, path, from) in done.into_iter().rev() {
            self.joins.remove(i);
            match out {
                Ok(joined) => {
                    let parts = joined.headers.len();
                    if let Some(tab) = self.tabs.iter().find(|t| t.read(cx).doc.path == path) {
                        tab.update(cx, |t, _| {
                            t.doc.set_parts(joined.headers);
                            t.doc.joined_from = Some(from.clone());
                        });
                    }
                    self.status = Some(format!("Joined {parts} parts of {}", file_name(&from)));
                }
                Err(e) => self.status = Some(format!("Could not join {}: {e}", file_name(&from))),
            }
        }
        self.exports.retain_mut(|e| match e.poll() {
            Some(Ok(n)) => {
                self.status = Some(format!("Exported {n} lines to {}", e.path().display()));
                false
            }
            Some(Err(err)) => {
                self.status = Some(format!("Export failed: {err}"));
                false
            }
            None => true,
        });
        changed |= self.cloud.poll(cx);
        changed
    }

    /// Keeps the split pane at the moment the left one shows.
    fn sync_split(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(split), true) = (self.split, self.sync_time) else {
            return false;
        };
        let (Some(left), Some(right)) = (self.tabs.get(self.active), self.tabs.get(split)) else {
            return false;
        };
        let stamp = {
            let d = &left.read(cx).doc;
            d.line_of_row(d.top_row)
                .and_then(|l| d.line_text(l))
                .and_then(pabrica_logs::parse::detect_timestamp)
        };
        if stamp.is_none() || stamp == self.last_sync {
            return false;
        }
        self.last_sync = stamp;
        right.update(cx, |t, cx| {
            if let Some(n) = stamp {
                t.jump_to_nanos(n);
                t.mark = None;
            }
            cx.notify();
        });
        true
    }

    // --- opening ---------------------------------------------------------

    fn prompt_open(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Open logs".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = this.update(cx, |this, cx| {
                    for p in paths {
                        this.open_path(&p, cx);
                    }
                });
            }
        })
        .detach();
    }

    /// Opens `file`, and keeps its own files next to it.
    #[cfg(test)]
    pub(crate) fn open_for_test(&mut self, file: &Path, cx: &mut Context<Self>) {
        self.dir = file.with_extension("settings");
        self.settings = LogSettings::default();
        self.shown = true;
        assert!(self.open_path(file, cx));
    }

    /// Opens a log: a live file with rotated parts beside it is joined with them, a lone `.gz`
    /// is unpacked, and anything else is mapped as it is.
    pub fn open_path(&mut self, path: &Path, cx: &mut Context<Self>) -> bool {
        if let Some(i) = self.tabs.iter().position(|t| {
            let d = &t.read(cx).doc;
            d.path == path || d.joined_from.as_deref() == Some(path)
        }) {
            self.show_tab(i, cx);
            return true;
        }
        let parts = if concat::is_gzipped(path) {
            vec![concat::Part {
                path: path.to_path_buf(),
                order: concat::RotationKey::Current,
            }]
        } else if self.settings.join_rotated {
            concat::find_parts(path)
                .ok()
                .filter(|p| p.len() > 1 && p.last().is_some_and(|l| l.path == path))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let tab = if !parts.is_empty() {
            let out = match scratch::new_output_file("pabrica-joined") {
                Ok((p, _)) => p,
                Err(e) => {
                    self.status = Some(format!("Could not make a scratch file: {e}"));
                    cx.notify();
                    return false;
                }
            };
            let j = join::Join::start(parts, out.clone());
            self.joins.push((j, path.to_path_buf()));
            self.open_document(&out, Some(path), None, cx)
        } else {
            self.open_document(path, None, None, cx)
        };
        // Only a file that opened goes under Recent.
        if tab.is_some() {
            self.settings.opened(path);
            let _ = self.settings.save(&self.dir);
        }
        tab.is_some()
    }

    /// Opens `path` as a tab, named after `named_as` when it stands for another file.
    fn open_document(
        &mut self,
        path: &Path,
        named_as: Option<&Path>,
        cloud: Option<pabrica_logs::view::bookmarks::RecentFetch>,
        cx: &mut Context<Self>,
    ) -> Option<Entity<LogTab>> {
        let rules = RuleSet::default();
        let mut doc = match Document::open(path, rules) {
            Ok(d) => d,
            Err(e) => {
                self.status = Some(format!("Could not open {}: {e}", path.display()));
                cx.notify();
                return None;
            }
        };
        let title = match (&cloud, named_as) {
            (Some(c), _) => c.label(),
            (None, Some(p)) => file_name(p),
            (None, None) => file_name(path),
        };
        doc.joined_from = named_as.map(Path::to_path_buf);
        doc.cloudwatch = cloud;
        let (opts, page) = (self.opts(), cx.entity().downgrade());
        let tab = cx.new(|cx| LogTab::new(doc, title, opts, page, cx));
        self.tabs.push(tab.clone());
        self.active = self.tabs.len() - 1;
        self.run_find(cx);
        cx.notify();
        Some(tab)
    }

    fn show_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        if i >= self.tabs.len() {
            return;
        }
        self.active = i;
        if self.split == Some(i) {
            self.split = None;
        }
        self.tabs[i].update(cx, |t, _| t.doc.clear_alerts());
        self.last_sync = None;
        cx.notify();
    }

    fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if tab_strip::shift(&mut self.tabs, from, to) {
            self.active = tab_strip::moved(self.active, from, to);
            self.split = self.split.map(|s| tab_strip::moved(s, from, to));
            cx.notify();
        }
    }

    fn close_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        if i >= self.tabs.len() {
            return;
        }
        self.tabs[i].update(cx, |t, _| t.doc.set_tailing(false, 0));
        let gone = self.tabs.remove(i);
        self.links.remove(&gone.read(cx).doc.path);
        self.split = match self.split {
            Some(s) if s == i => None,
            Some(s) if s > i => Some(s - 1),
            s => s,
        };
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        } else if self.active > i {
            self.active -= 1;
        }
        cx.notify();
    }

    /// `Enter`: the detail of the line with the cursor. Again, and the keys go to the detail.
    fn open_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab().cloned() else {
            return cx.propagate();
        };
        // A button that has the keys keeps its Enter.
        if !self.focus.is_focused(window) && !tab.focus_handle(cx).is_focused(window) {
            return cx.propagate();
        }
        tab.update(cx, |t, cx| {
            let line = t.cursor_line();
            if line.is_some() && t.doc.detail_line == line {
                window.focus(&t.detail_focus, cx);
            }
            t.doc.detail_line = line;
            cx.notify();
        });
    }

    /// `f`: every value of the line with the cursor, as the right button offers for the one under it.
    fn pick_value(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let me = cx.entity().downgrade();
        let line = self.active_tab().and_then(|t| {
            let t = t.read(cx);
            let text = t.doc.line_text(t.cursor_line()?)?.to_owned();
            let parsed = pabrica_logs::parse::parse_line(&text, t.doc.format);
            Some(logic::picks(&text, &parsed))
        });
        let mut items = Vec::new();
        let mut add = |label: String, does: rows::Does| {
            let me = me.clone();
            items.push(crate::link_picker::Item {
                label,
                does: std::rc::Rc::new(move |w, cx| {
                    let _ = me.update(cx, |this, cx| does(this, w, cx));
                }),
            });
        };
        let line = line.unwrap_or_default();
        for id in logic::ids(&line) {
            add(
                format!("Trace this request ({id})"),
                std::rc::Rc::new(move |this, w, cx| {
                    this.trace(id.clone(), cx);
                    this.side_rows.go(0);
                    w.focus(&this.side_rows.focus, cx);
                }),
            );
        }
        for (label, action) in [
            ("Show only", pabrica_logs::filter::RuleAction::Include),
            ("Hide", pabrica_logs::filter::RuleAction::Exclude),
            ("Highlight", pabrica_logs::filter::RuleAction::Highlight),
        ] {
            for pick in &line {
                let rule = logic::quick_rule(pick, action, true);
                let what = match &pick.field {
                    Some((name, value)) => format!("where {name} is {value}"),
                    None => format!("lines with \"{}\"", pick.word),
                };
                add(
                    format!("{label} {what}"),
                    std::rc::Rc::new(move |this, _, cx| this.add_rule(rule.clone(), cx)),
                );
            }
        }
        if items.is_empty() {
            self.status = Some("Open a log first, and move to a line with j or k.".into());
            return cx.notify();
        }
        let title =
            "Filter by a value of this line  (/ filters the list · Enter picks · Esc closes)";
        crate::link_picker::open_titled(title, items, false, window, cx)
    }

    // --- find -------------------------------------------------------------

    fn match_kind(&self) -> MatchKind {
        match (self.find_regex, self.find_case) {
            (true, true) => MatchKind::Regex,
            (true, false) => MatchKind::RegexNoCase,
            (false, true) => MatchKind::Literal,
            (false, false) => MatchKind::LiteralNoCase,
        }
    }

    fn run_find(&mut self, cx: &mut Context<Self>) {
        let q = self.find.read(cx).value().to_string();
        let kind = self.match_kind();
        let all = self.find_all;
        for (i, t) in self.tabs.clone().into_iter().enumerate() {
            if all || i == self.active {
                t.update(cx, |t, cx| {
                    t.doc.start_search(&q, kind);
                    cx.notify();
                });
            }
        }
    }

    pub fn find_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.find.update(cx, |s, cx| s.set_value(text, window, cx));
        self.run_find(cx);
    }

    fn step_find(&mut self, forward: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.with_active(cx, |t| {
            t.doc.jump_match(if forward { 1 } else { -1 });
            t.mark = t.doc.selected_line;
        });
    }

    // --- bookmarks ----------------------------------------------------------

    pub fn bookmarked(&self, path: &Path, line: usize) -> bool {
        self.bookmarks.line_at(path, line).is_some()
    }

    pub fn toggle_bookmark(
        &mut self,
        path: &Path,
        line: usize,
        preview: &str,
        cx: &mut Context<Self>,
    ) {
        let tag = self.panels.tag(cx);
        if self.bookmarked(path, line) {
            let (this, p, text) = (cx.entity().downgrade(), path.to_owned(), preview.to_owned());
            crate::undo::push(
                format!("Removed the bookmark on line {}", line + 1),
                move |cx| {
                    let _ = this.update(cx, |l, cx| l.toggle_bookmark(&p, line, &text, cx));
                },
                cx,
            );
        }
        self.bookmarks.toggle_line(path, line, &tag, preview);
        if let Err(e) = self.bookmarks.save_to(&bookmarks_path(&self.dir)) {
            self.status = Some(format!("Could not save bookmarks: {e}"));
        }
        cx.notify();
        for t in &self.tabs {
            t.update(cx, |_, cx| cx.notify());
        }
    }

    fn bookmark_selected(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab().cloned() else {
            return;
        };
        let (path, line, text) = {
            let d = &tab.read(cx).doc;
            let Some(line) = d.selected_line else {
                self.status = Some("Click a line first, then Ctrl+B bookmarks it.".into());
                return cx.notify();
            };
            (
                d.path.clone(),
                line,
                d.line_text(line).unwrap_or_default().to_owned(),
            )
        };
        self.toggle_bookmark(&path, line, &text, cx);
    }

    fn step_bookmark(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab().cloned() else {
            return;
        };
        let (path, at) = {
            let d = &tab.read(cx).doc;
            (d.path.clone(), d.selected_line)
        };
        let mut lines: Vec<usize> = self
            .bookmarks
            .lines_for(&path)
            .iter()
            .map(|b| b.line)
            .collect();
        lines.sort_unstable();
        let next = match (at, forward) {
            (Some(a), true) => lines.iter().find(|l| **l > a).or(lines.first()),
            (Some(a), false) => lines.iter().rev().find(|l| **l < a).or(lines.last()),
            (None, true) => lines.first(),
            (None, false) => lines.last(),
        };
        if let Some(l) = next.copied() {
            tab.update(cx, |t, cx| {
                t.go_to_line(l);
                cx.notify();
            });
        }
    }

    // --- view ---------------------------------------------------------------

    fn jump_to_typed(&mut self, cx: &mut Context<Self>) {
        let text = self.jump.read(cx).value().to_string();
        let zone = self.settings.zone;
        let Some(at) = when::parse(&text, SystemTime::now(), zone) else {
            self.status = Some(format!("Could not read \"{text}\" as a time."));
            return cx.notify();
        };
        // The file's own clock: a bare stamp is read as file_zone, so shift into it.
        let mut nanos = when::nanos_since_epoch(at);
        nanos += when::display_shift_nanos(Zone::Utc, self.settings.file_zone);
        let found = self.with_active(cx, |t| t.jump_to_nanos(nanos));
        self.status = Some(match found {
            Some(true) => format!("Jumped to {}", when::format(at, zone)),
            Some(false) => "This log has no timestamps to jump by.".into(),
            None => "Open a log first.".into(),
        });
        cx.notify();
    }

    fn set_alert(&mut self, cx: &mut Context<Self>) {
        let text = self.alert.read(cx).value().trim().to_owned();
        let kind = if self.settings.alert_regex {
            MatchKind::RegexNoCase
        } else {
            MatchKind::LiteralNoCase
        };
        self.alert_matcher = (!text.is_empty())
            .then(|| Matcher::new(&text, kind).ok().map(Arc::new))
            .flatten();
        if self.settings.alert != text {
            self.settings.alert = text;
            let _ = self.settings.save(&self.dir);
        }
        cx.notify();
    }

    fn toggle_follow(&mut self, cx: &mut Context<Self>) {
        self.with_active(cx, |t| {
            let on = t.doc.tailer.is_none();
            t.doc.set_tailing(on, 500);
        });
        cx.notify();
    }

    fn export(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab().cloned() else {
            return;
        };
        let (log, visible, name) = {
            let d = &tab.read(cx).doc;
            (
                d.log.clone(),
                d.filter.visible.clone(),
                tab.read(cx).title.clone(),
            )
        };
        let dir = dirs_home();
        let rx = cx.prompt_for_new_path(&dir, Some(&format!("{name}.filtered.log")));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(path))) = rx.await {
                let _ = this.update(cx, |this, cx| {
                    this.exports.push(export::Export::start(log, visible, path));
                    this.status = Some("Exporting…".into());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn merge_open(&mut self, cx: &mut Context<Self>) {
        let sources: Vec<(String, Arc<pabrica_logs::LogFile>)> = self
            .tabs
            .iter()
            .map(|t| {
                let t = t.read(cx);
                (t.title.clone(), t.doc.log.clone())
            })
            .collect();
        if sources.len() < 2 {
            self.status = Some("Open two or more logs to merge them.".into());
            return cx.notify();
        }
        self.status = Some(format!("Merging {} logs…", sources.len()));
        let task =
            cx.background_spawn(
                async move { pabrica_logs::view::merge_files::write_merged(&sources) },
            );
        cx.spawn(async move |this, cx| {
            let got = task.await;
            let _ = this.update(cx, |this, cx| match got {
                Ok(path) => {
                    this.status = Some("Merged into one timeline.".into());
                    if let Some(t) = this.open_document(&path, None, None, cx) {
                        t.update(cx, |t, _| t.title = "Merged".into());
                    }
                }
                Err(e) => {
                    this.status = Some(format!("Merge failed: {e}"));
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Follows a request id across every open log.
    pub fn trace(&mut self, id: String, cx: &mut Context<Self>) {
        self.side = Some(Side::Trace);
        self.panels.start_trace(id, &self.tabs, cx);
        cx.notify();
    }

    /// `logs.set_view` from the API or a chat: fill the CloudWatch form in and read.
    pub fn apply_view(&mut self, view: LogsView, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(file) = view.file.as_deref().filter(|f| !f.trim().is_empty()) {
            self.cloud_open = false;
            // A file that cannot open leaves its error in the status.
            if self.open_path(Path::new(file.trim()), cx) {
                self.status = Some(format!("Opened by Ask Claude or the API: {file}"));
            }
            return cx.notify();
        }
        self.cloud_open = true;
        self.cloud.source = cloud::Source::CloudWatch;
        let zone = self.range_zone();
        self.cloud.apply_view(&view, zone, window, cx);
        if let Some(f) = &view.find {
            self.find_text(f, window, cx);
        }
        self.status = Some(format!("Set by Ask Claude: {}", cloud::describe(&view)));
        if !view.fill_only && self.cloud.loaded() {
            self.read_cloud(cx);
        } else if !view.fill_only {
            self.cloud.read_when_loaded = true;
            self.cloud.load(cx);
        }
        cx.notify();
    }

    // --- render -------------------------------------------------------------

    fn tab_strip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.tabs.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let mut tabs = Vec::new();
        for (i, t) in self.tabs.iter().enumerate() {
            let t = t.read(cx);
            let alerts = t.doc.alert_hits;
            let marks = h_flex()
                .gap_1()
                .pl_2()
                .when(Some(i) == self.split, |d| {
                    d.child(Icon::new(IconName::PanelRight).xsmall())
                })
                .when(t.doc.tailer.is_some(), |d| d.child("⟳"))
                .when(alerts > 0, |d| {
                    d.child(div().text_color(theme.danger).child(format!("▲{alerts}")))
                });
            let marked = Some(i) == self.split || t.doc.tailer.is_some() || alerts > 0;
            let x = Button::new(("logs-tab-close", i))
                .debug_selector(move || format!("logs-tab-x-{i}"))
                .icon(IconName::Close)
                .tooltip("Close (Ctrl+W)")
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.close_tab(i, cx)
                }));
            let tip = "Drag it, or press Ctrl+Shift+PageUp or PageDown, to move it";
            tabs.push(
                self.strip
                    .tab(t.title.clone(), tip, x)
                    .debug_selector(move || format!("logs-tab-{i}"))
                    .when(marked, |d| d.prefix(marks))
                    .on_aux_click(crate::middle_click::middle_click(
                        cx.listener(move |this, _, _, cx| this.close_tab(i, cx)),
                    ))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_tab(i, cx);
                        window.focus(&this.focus, cx);
                    })),
            );
        }
        let me = cx.entity().downgrade();
        let on_move = move |from, to, _: &mut Window, cx: &mut App| {
            let _ = me.update(cx, |this, cx| this.move_tab(from, to, cx));
        };
        let strip = (self.strip).render("logs-tabs", Size::Small, tabs, Some(self.active), on_move);
        Some(strip.into_any_element())
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.settings;
        let tool = |id: &'static str, label: &str, on: bool, tip: &'static str, key: &str| {
            Button::new(id)
                .label(label.to_owned())
                .small()
                .ghost()
                .selected(on)
                .tooltip(tip)
                .child(crate::keymap::key_hint(key))
        };
        // In a short window the buttons scroll.
        let count = std::cell::Cell::new(0usize);
        let at = |b: Button| {
            let id = ("logs-tool", count.replace(count.get() + 1));
            tab_row(id, div().child(b), &self.tools_scroll, &self.focus)
        };
        let following = self
            .active_tab()
            .is_some_and(|t| t.read(cx).doc.tailer.is_some());
        let filters = self
            .active_tab()
            .map_or(0, |t| t.read(cx).doc.rules.rules.len());
        let link = self.console_link(cx);
        let zone = match s.zone {
            Zone::Utc => "UTC",
            Zone::Local => "Local",
        };
        let file_zone = match s.file_zone {
            Zone::Utc => "File: UTC",
            Zone::Local => "File: local",
        };
        let filters = match filters {
            0 => "Filters".to_owned(),
            n => format!("Filters ({n})"),
        };
        h_flex()
            .px_3()
            .py_1()
            .gap_1()
            .flex_wrap()
            .child(at(Button::new("logs-open")
                .label("Open…")
                .small()
                .primary()
                .tooltip("Open log files. Rotated and .gz parts are joined")
                .child(crate::keymap::key_hint("Ctrl+O"))
                .on_click(cx.listener(|this, _, _, cx| this.prompt_open(cx)))))
            .child(at(tool(
                "logs-recent",
                "Recent",
                false,
                "Files and reads opened lately",
                "R",
            )
            .on_click(
                cx.listener(|this, _, window, cx| this.pick_recent(window, cx)),
            )))
            .child(at(tool(
                "logs-cloud",
                "CloudWatch",
                self.cloud_open,
                "Browse the log groups of a DevOps environment",
                "Alt+C",
            )
            .on_click(cx.listener(|this, _, w, cx| this.toggle_cloud(w, cx)))))
            .child(at(tool(
                "logs-merge",
                "Merge open",
                false,
                "Every open log in one timeline",
                "M",
            )
            .on_click(cx.listener(|this, _, _, cx| this.merge_open(cx)))))
            .child(at(tool(
                "logs-export",
                "Export…",
                false,
                "Write the lines the filters show to a file",
                "X",
            )
            .on_click(cx.listener(|this, _, _, cx| this.export(cx)))))
            .children(link.map(|url| {
                let tip = "Open this read in the AWS console: Logs Insights, or the S3 object";
                at(tool("logs-console", "AWS console", false, tip, "C")
                    .on_click(move |_, _, cx| crate::webview::open_external(&url, cx)))
            }))
            .child(div().w(px(8.0)))
            .child(at(tool(
                "logs-wrap",
                "Wrap",
                s.wrap,
                "Wrap long lines",
                "W",
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.set(cx, |s| s.wrap = !s.wrap)
            }))))
            .child(at(tool(
                "logs-json",
                "JSON",
                s.expand_json,
                "Expand JSON, one field a row",
                "E",
            )
            .on_click(
                cx.listener(|this, _, _, cx| this.set(cx, |s| s.expand_json = !s.expand_json)),
            )))
            .child(at(tool(
                "logs-gap",
                "Gap",
                s.show_gap,
                "Time since the previous line",
                "S",
            )
            .on_click(
                cx.listener(|this, _, _, cx| this.set(cx, |s| s.show_gap = !s.show_gap)),
            )))
            .child(at(tool(
                "logs-zone",
                zone,
                false,
                "Show times in UTC or local time. Hover a time to see the other",
                "Z",
            )
            .on_click(
                cx.listener(|this, _, _, cx| this.set(cx, |s| s.zone = other(s.zone))),
            )))
            .child(at(tool(
                "logs-file-zone",
                file_zone,
                false,
                "How a time with no zone in the file is read",
                "Shift+Z",
            )
            .on_click(
                cx.listener(|this, _, _, cx| this.set(cx, |s| s.file_zone = other(s.file_zone))),
            )))
            .child(at(tool(
                "logs-minimap",
                "Minimap",
                s.minimap,
                "The whole file down the right",
                "Shift+M",
            )
            .on_click(
                cx.listener(|this, _, _, cx| this.set(cx, |s| s.minimap = !s.minimap)),
            )))
            .child(at(tool(
                "logs-timeline",
                "Timeline",
                s.timeline,
                "When things happened",
                "T",
            )
            .on_click(
                cx.listener(|this, _, _, cx| this.set(cx, |s| s.timeline = !s.timeline)),
            )))
            .child(at(tool(
                "logs-follow",
                "Follow",
                following,
                "Tail the file",
                "Alt+F",
            )
            .on_click(cx.listener(|this, _, _, cx| this.toggle_follow(cx)))))
            .child(at(tool(
                "logs-split",
                "Split",
                self.split.is_some(),
                "Show the next tab beside this one, lined up by time",
                "V",
            )
            .on_click(cx.listener(|this, _, _, cx| this.toggle_split(cx)))))
            .child(div().w(px(8.0)))
            .children(
                [
                    (Side::Filters, "logs-side-filters", filters.as_str()),
                    (Side::Bookmarks, "logs-side-bookmarks", "Bookmarks"),
                    (Side::Summary, "logs-side-summary", "Summary"),
                    (Side::Trace, "logs-side-trace", "Trace"),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (side, id, label))| {
                    let on = self.side == Some(side);
                    at(tool(
                        id,
                        label,
                        on,
                        "Show or hide this panel",
                        &(i + 1).to_string(),
                    )
                    .on_click(cx.listener(move |this, _, w, cx| this.toggle_side(side, w, cx))))
                }),
            )
            .into_any_element()
    }

    fn find_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let (count, err, busy) = self
            .active_tab()
            .map(|t| {
                let d = &t.read(cx).doc;
                (
                    d.visible_matches(),
                    d.search.error.clone(),
                    d.search.running,
                )
            })
            .unwrap_or((0, None, false));
        let counts: Vec<String> = if self.find_all && self.tabs.len() > 1 {
            self.tabs
                .iter()
                .map(|t| {
                    let t = t.read(cx);
                    format!("{}: {}", t.title, t.doc.search.matches.len())
                })
                .collect()
        } else {
            Vec::new()
        };
        let find =
            |id: &'static str, label: &'static str, on: bool, tip: &'static str, key: &str| {
                Button::new(id)
                    .label(label)
                    .small()
                    .ghost()
                    .selected(on)
                    .tooltip(tip)
                    .child(crate::keymap::key_hint(key))
            };
        h_flex()
            .px_3()
            .pb_1()
            .gap_1()
            .flex_wrap()
            .child(div().w(px(260.0)).child(named_box("Find", &self.find, cx)))
            .child(
                find(
                    "logs-find-regex",
                    ".*",
                    self.find_regex,
                    "Regular expression",
                    "Alt+R",
                )
                .on_click(
                    cx.listener(|this, _, _, cx| {
                        this.set_find(cx, |t| t.find_regex = !t.find_regex)
                    }),
                ),
            )
            .child(
                find(
                    "logs-find-case",
                    "Aa",
                    self.find_case,
                    "Match case",
                    "Alt+X",
                )
                .on_click(
                    cx.listener(|this, _, _, cx| this.set_find(cx, |t| t.find_case = !t.find_case)),
                ),
            )
            .child(
                find(
                    "logs-find-all",
                    "All tabs",
                    self.find_all,
                    "Search every open log",
                    "Alt+A",
                )
                .on_click(
                    cx.listener(|this, _, _, cx| this.set_find(cx, |t| t.find_all = !t.find_all)),
                ),
            )
            .child(
                Button::new("logs-find-prev")
                    .label("◀")
                    .small()
                    .ghost()
                    .tooltip("Previous hit (Shift+F3)")
                    .on_click(cx.listener(|this, _, w, cx| this.step_find(false, w, cx))),
            )
            .child(
                Button::new("logs-find-next")
                    .label("▶")
                    .small()
                    .ghost()
                    .tooltip("Next hit (F3)")
                    .on_click(cx.listener(|this, _, w, cx| this.step_find(true, w, cx))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(if err.is_some() {
                        theme.danger
                    } else {
                        theme.muted_foreground
                    })
                    .child(match (err, busy) {
                        (Some(e), _) => e,
                        (None, true) => "Searching…".into(),
                        (None, false) => format!("{} hits", pabrica_logs::fmt_count(count)),
                    }),
            )
            .children(
                counts
                    .into_iter()
                    .map(|c| div().text_xs().text_color(theme.muted_foreground).child(c)),
            )
            .child(div().w(px(12.0)))
            .child(
                div()
                    .id("logs-jump")
                    .w(px(240.0))
                    .tooltip(|w, cx| {
                        Tooltip::new("Jump to a time: 09:15, -1h or now (Ctrl+G)").build(w, cx)
                    })
                    .child(named_box("Go to time", &self.jump, cx)),
            )
            .child(
                div()
                    .id("logs-alert")
                    .w(px(220.0))
                    .tooltip(|w, cx| {
                        Tooltip::new(
                            "While following, marks the tab with ▲ when a new line matches this",
                        )
                        .build(w, cx)
                    })
                    .child(named_box("Alert on", &self.alert, cx)),
            )
            .into_any_element()
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut bits: Vec<String> = Vec::new();
        if let Some(t) = self.active_tab() {
            let t = t.read(cx);
            let d = &t.doc;
            let stats = d.log.stats();
            bits.push(format!(
                "{} lines, {}",
                pabrica_logs::fmt_count(d.log.line_count()),
                pabrica_logs::fmt_bytes(d.log.file_bytes())
            ));
            if !d.log.indexing_done() {
                bits.push(format!("indexing {:.0}%", stats.progress() * 100.0));
            }
            bits.push(format!("{:?}", d.format));
            if let Some(v) = &d.filter.visible {
                bits.push(format!("{} shown", pabrica_logs::fmt_count(v.len())));
            }
            if d.filter.running {
                bits.push(format!("filtering {:.0}%", d.filter.fraction() * 100.0));
            }
            if let Some(e) = &d.filter.error {
                bits.push(format!("filter: {e}"));
            }
            if let Some(e) = &d.tail_error {
                bits.push(format!("stopped following: {e}"));
            }
            bits.push(
                d.joined_from
                    .as_ref()
                    .unwrap_or(&d.path)
                    .display()
                    .to_string(),
            );
        }
        for (j, from) in &self.joins {
            bits.push(format!(
                "joining {} parts of {} {:.0}%",
                j.part_count(),
                file_name(from),
                j.fraction() * 100.0
            ));
        }
        if let Some(s) = &self.status {
            bits.push(s.clone());
        }
        bits.extend(
            self.format_problems
                .iter()
                .map(|p| format!("formats.json: {p}")),
        );
        div()
            .px_3()
            .py_0p5()
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .flex()
            .items_center()
            .gap_1()
            .child(div().flex_1().min_w_0().child(bits.join("  ·  ")))
            .when(self.active_tab().is_some(), |d| {
                d.child(
                    Button::new("logs-line-detail")
                        .label("Line detail")
                        .child(crate::keymap::key_hint("Enter"))
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(|this, _, w, cx| {
                            w.focus(&this.focus, cx);
                            this.open_line(w, cx)
                        })),
                )
                .child(
                    Button::new("logs-line-value")
                        .label("Filter by a value")
                        .child(crate::keymap::key_hint("F"))
                        .xsmall()
                        .ghost()
                        .tooltip("Show, hide or highlight the lines with a value of this one, or trace its request")
                        .on_click(cx.listener(|this, _, w, cx| this.pick_value(w, cx))),
                )
            })
            .into_any_element()
    }

    fn empty_state(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        v_flex()
            .debug_selector(|| "logs-empty".into())
            .flex_1()
            .min_w_0()
            .p_6()
            .gap_2()
            .text_color(theme.muted_foreground)
            .child("No log open.")
            .child("Open a file with Open… (Ctrl+O), pick one under Recent, or read CloudWatch log groups or S3 log objects with CloudWatch (Alt+C).")
            .child("Rotated parts beside a live file (app.log.1, app.log.2.gz) are joined into one tab.")
            .into_any_element()
    }
}

fn other(z: Zone) -> Zone {
    match z {
        Zone::Utc => Zone::Local,
        Zone::Local => Zone::Utc,
    }
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}

fn dirs_home() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

impl Render for LogsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let short = window.viewport_size().height < px(SHORT);
        let main: AnyElement = match self.active_tab() {
            None => self.empty_state(cx),
            Some(t) => {
                let left = div().flex_1().min_w_0().h_full().child(t.clone());
                match self.split.and_then(|s| self.tabs.get(s)) {
                    Some(r) => h_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(left)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .border_l_2()
                                .border_color(theme.border)
                                .child(r.clone()),
                        )
                        .into_any_element(),
                    None => left.into_any_element(),
                }
            }
        };
        v_flex()
            .id("logs-page")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .on_action(cx.listener(|this, _: &OpenFile, _, cx| this.prompt_open(cx)))
            .on_action(cx.listener(|this, _: &FocusFind, w, cx| {
                this.find.update(cx, |s, cx| s.focus(w, cx))
            }))
            .on_action(cx.listener(|this, _: &FindNext, w, cx| this.step_find(true, w, cx)))
            .on_action(cx.listener(|this, _: &FindPrev, w, cx| this.step_find(false, w, cx)))
            .on_action(cx.listener(|this, _: &JumpToTime, w, cx| {
                this.jump.update(cx, |s, cx| s.focus(w, cx))
            }))
            .on_action(cx.listener(|this, _: &ToggleBookmark, _, cx| this.bookmark_selected(cx)))
            .on_action(cx.listener(|this, _: &NextBookmark, _, cx| this.step_bookmark(true, cx)))
            .on_action(cx.listener(|this, _: &PrevBookmark, _, cx| this.step_bookmark(false, cx)))
            .on_action(cx.listener(|this, _: &ShowFilters, w, cx| {
                this.side = Some(Side::Filters);
                w.focus(&this.side_rows.focus, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenLine, w, cx| this.open_line(w, cx)))
            .on_action(cx.listener(|this, _: &PickValue, w, cx| this.pick_value(w, cx)))
            .on_action(cx.listener(|this, _: &CloseTab, _, cx| this.close_tab(this.active, cx)))
            .on_action(cx.listener(|this, _: &NextTab, _, cx| {
                if !this.tabs.is_empty() {
                    this.show_tab((this.active + 1) % this.tabs.len(), cx)
                }
            }))
            .on_action(cx.listener(|this, _: &MoveTabLeft, _, cx| {
                this.move_tab(this.active, this.active.saturating_sub(1), cx)
            }))
            .on_action(cx.listener(|this, _: &MoveTabRight, _, cx| {
                this.move_tab(this.active, this.active + 1, cx)
            }))
            .on_action(cx.listener(|this, _: &PrevTab, _, cx| {
                if !this.tabs.is_empty() {
                    let n = this.tabs.len();
                    this.show_tab((this.active + n - 1) % n, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &LineDown, _, cx| {
                this.with_active(cx, |t| t.step(1));
            }))
            .on_action(cx.listener(|this, _: &LineUp, _, cx| {
                this.with_active(cx, |t| t.step(-1));
            }))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| {
                this.with_active(cx, |t| t.extend(1));
            }))
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| {
                this.with_active(cx, |t| t.extend(-1));
            }))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| {
                this.with_active(cx, |t| t.page(true));
            }))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| {
                this.with_active(cx, |t| t.page(false));
            }))
            // The tab draws the lines, so the menu key goes to it first.
            .map(|d| match self.active_tab().cloned() {
                Some(tab) => tab.update(cx, |_, cx| crate::item_menu::on_key(d, cx)),
                None => d,
            })
            .map(|d| {
                crate::keymap::on_jumps(d, cx, |this: &mut Self, j, _, cx| {
                    this.with_active(cx, |t| t.jump(j.delta()));
                })
            })
            .on_action(cx.listener(|this, _: &Top, _, cx| {
                this.with_active(cx, |t| t.jump(isize::MIN / 2));
            }))
            .on_action(cx.listener(|this, _: &Bottom, _, cx| {
                this.with_active(cx, |t| t.jump(isize::MAX / 2));
            }))
            .on_action(cx.listener(|this, _: &ToggleFollow, _, cx| this.toggle_follow(cx)))
            .on_action(cx.listener(|this, _: &ToggleCloud, w, cx| this.key_cloud(w, cx)))
            .on_action(cx.listener(|this, _: &PickRecent, w, cx| this.pick_recent(w, cx)))
            .on_action(cx.listener(|this, _: &MergeOpen, _, cx| this.merge_open(cx)))
            .on_action(cx.listener(|this, _: &SaveShownToFile, _, cx| this.export(cx)))
            .on_action(cx.listener(|this, _: &OpenConsole, _, cx| {
                if let Some(url) = this.console_link(cx) {
                    crate::webview::open_external(&url, cx)
                }
            }))
            .on_action(
                cx.listener(|this, _: &ToggleWrap, _, cx| this.set(cx, |s| s.wrap = !s.wrap)),
            )
            .on_action(cx.listener(|this, _: &ToggleJson, _, cx| {
                this.set(cx, |s| s.expand_json = !s.expand_json)
            }))
            .on_action(
                cx.listener(|this, _: &ToggleGap, _, cx| {
                    this.set(cx, |s| s.show_gap = !s.show_gap)
                }),
            )
            .on_action(
                cx.listener(|this, _: &ToggleZone, _, cx| this.set(cx, |s| s.zone = other(s.zone))),
            )
            .on_action(cx.listener(|this, _: &ToggleFileZone, _, cx| {
                this.set(cx, |s| s.file_zone = other(s.file_zone))
            }))
            .on_action(cx.listener(|this, _: &ToggleMinimap, _, cx| {
                this.set(cx, |s| s.minimap = !s.minimap)
            }))
            .on_action(cx.listener(|this, _: &ToggleTimeline, _, cx| {
                this.set(cx, |s| s.timeline = !s.timeline)
            }))
            .on_action(cx.listener(|this, _: &ToggleSplit, _, cx| this.toggle_split(cx)))
            .on_action(
                cx.listener(|this, _: &SideFilters, w, cx| this.key_side(Side::Filters, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SideBookmarks, w, cx| this.key_side(Side::Bookmarks, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SideSummary, w, cx| this.key_side(Side::Summary, w, cx)),
            )
            .on_action(cx.listener(|this, _: &SideTrace, w, cx| this.key_side(Side::Trace, w, cx)))
            .on_action(cx.listener(|this, _: &FindRegex, _, cx| {
                this.set_find(cx, |t| t.find_regex = !t.find_regex)
            }))
            .on_action(cx.listener(|this, _: &NextEnv, w, cx| this.next_env(w, cx)))
            .on_action(cx.listener(|this, _: &NextSource, w, cx| this.next_source(w, cx)))
            .on_action(cx.listener(|this, _: &ToggleMode, _, cx| this.toggle_mode(cx)))
            .on_action(cx.listener(|this, _: &FindCase, _, cx| {
                this.set_find(cx, |t| t.find_case = !t.find_case)
            }))
            .on_action(cx.listener(|this, _: &FindAllTabs, _, cx| {
                this.set_find(cx, |t| t.find_all = !t.find_all)
            }))
            .on_action(cx.listener(|this, _: &Read, _, cx| this.read(cx)))
            .on_action(cx.listener(|this, _: &AskAboutLog, w, cx| this.ask_claude(w, cx)))
            .on_action(cx.listener(|this, _: &Escape, w, cx| {
                if !this.focus.is_focused(w) {
                    return w.focus(&this.focus, cx);
                }
                this.with_active(cx, |t| t.doc.detail_line = None);
            }))
            .on_action(cx.listener(|this, _: &CopyLines, _, cx| {
                let text = this.active_tab().and_then(|t| {
                    let d = &t.read(cx).doc;
                    let (a, b) = d.selected_range()?;
                    Some(d.selected_text(a, b, 32 * 1024 * 1024).0)
                });
                if let Some(text) = text {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }))
            .children(self.tab_strip(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    // Beside the toolbar, so the panel's list has the page's height.
                    .when(self.cloud_open, |d| d.child(self.render_cloud(window, cx)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(
                                div()
                                    .relative()
                                    .flex_none()
                                    .child(
                                        div()
                                            .id("logs-tools")
                                            .when(short, |d| {
                                                d.max_h(px(TOOLS_H))
                                                    .overflow_y_scroll()
                                                    .track_scroll(&self.tools_scroll)
                                                    .pr(px(crate::hover_scroll::GUTTER * 2.))
                                            })
                                            .child(self.toolbar(cx)),
                                    )
                                    // Always there, as nothing else says that more buttons follow.
                                    .when(short, |d| {
                                        let bar = Scrollbar::vertical(&self.tools_scroll);
                                        let bar = bar.mode(ScrollbarMode::Always);
                                        d.child(div().absolute().inset_0().child(bar))
                                    }),
                            )
                            .child(self.find_bar(cx))
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_h_0()
                                    .border_t_1()
                                    .border_color(theme.border)
                                    .child(main)
                                    .children(self.side.map(|s| self.render_side(s, window, cx))),
                            ),
                    ),
            )
            .child(self.status_bar(cx))
    }
}

#[cfg(test)]
mod keys_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_does_not_exist_shows_its_error_and_stays_out_of_recent() {
        let run = std::thread::Builder::new()
            .stack_size(4 * 1024 * 1024)
            .spawn(|| {
                let engine = pabrica_core::fixtures::FakeEngine::start();
                let mut app = gpui::TestAppContext::single();
                app.update(gpui_component::init);
                let (page, cx) =
                    app.add_window_view(|window, cx| LogsPage::new(engine, window, cx));
                let dir = tempfile::tempdir().unwrap();
                let (good, gone) = (dir.path().join("a.log"), dir.path().join("nope.log"));
                std::fs::write(&good, "one\n").unwrap();
                page.update_in(cx, |p, window, cx| {
                    p.dir = dir.path().join("settings");
                    p.settings = LogSettings::default();
                    let mut open = |file: &Path, cx: &mut Context<LogsPage>| {
                        let view = LogsView {
                            file: Some(file.display().to_string()),
                            ..LogsView::default()
                        };
                        p.apply_view(view, window, cx);
                        p.status.clone().unwrap_or_default()
                    };
                    assert!(open(&good, cx).starts_with("Opened by"));
                    assert!(open(&gone, cx).starts_with("Could not open"));
                    assert_eq!(p.settings.recent_files, [good]);
                });
            });
        run.unwrap().join().unwrap();
    }

    #[test]
    fn r_lists_the_recent_logs_and_the_one_picked_opens() {
        let dir = tempfile::tempdir().unwrap();
        let files = ["a.log", "b.log"].map(|n| dir.path().join(n));
        files
            .iter()
            .for_each(|f| std::fs::write(f, "one\n").unwrap());
        crate::link_picker::on_page(
            |window, cx| {
                let engine = pabrica_core::fixtures::FakeEngine::start();
                cx.new(|cx| LogsPage::new(engine, window, cx))
            },
            move |page, cx| {
                page.update(cx, |p, _| {
                    p.dir = dir.path().join("settings");
                    p.settings = LogSettings::default();
                    p.settings.recent_files = files.clone().into();
                });
                cx.simulate_keystrokes("r");
                assert!(crate::link_picker::is_open(cx));
                cx.simulate_keystrokes("j enter");
                assert!(!crate::link_picker::is_open(cx));
                page.read_with(cx, |p, cx| {
                    let open: Vec<_> = p.tabs.iter().map(|t| t.read(cx).title.clone()).collect();
                    assert_eq!(open, ["b.log"]);
                });
            },
        );
    }

    #[test]
    fn a_filled_box_still_shows_its_name_at_both_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.log");
        std::fs::write(&file, "one\n").unwrap();
        crate::link_picker::on_page(
            |window, cx| {
                let engine = pabrica_core::fixtures::FakeEngine::start();
                cx.new(|cx| LogsPage::new(engine, window, cx))
            },
            move |page, cx| {
                page.update_in(cx, |p, window, cx| {
                    p.dir = dir.path().join("settings");
                    p.settings = LogSettings::default();
                    assert!(p.open_path(&file, cx));
                    p.side = Some(Side::Bookmarks);
                    p.cloud_open = true;
                    let boxes = [&p.find, &p.jump, &p.alert];
                    for b in boxes.map(Clone::clone) {
                        b.update(cx, |s, cx| s.set_value("PANIC", window, cx));
                    }
                });
                for (w, h) in [(1100., 600.), (1500., 950.)] {
                    cx.simulate_resize(gpui::size(px(w), px(h)));
                    let names = [
                        "name-Find",
                        "name-Go to time",
                        "name-Alert on",
                        "name-Tag",
                        "name-Search",
                        "name-Groups",
                        "name-Filter",
                        "name-Time",
                    ];
                    for name in names {
                        let at = cx.debug_bounds(name).unwrap_or_else(|| panic!("no {name}"));
                        assert!(
                            at.size.width > px(10.) && at.right() < px(w),
                            "{name} {at:?}"
                        );
                    }
                }
            },
        );
    }

    #[test]
    fn the_x_of_a_log_and_of_its_line_close_them_and_the_page_keeps_the_keys() {
        let dir = tempfile::tempdir().unwrap();
        let files = ["a.log", "b.log"].map(|n| dir.path().join(n));
        files
            .iter()
            .for_each(|f| std::fs::write(f, "one\n").unwrap());
        crate::link_picker::on_page(
            |window, cx| {
                let engine = pabrica_core::fixtures::FakeEngine::start();
                cx.new(|cx| LogsPage::new(engine, window, cx))
            },
            move |page, cx| {
                page.update(cx, |p, cx| {
                    p.dir = dir.path().join("settings");
                    p.settings = LogSettings::default();
                    files.iter().for_each(|f| assert!(p.open_path(f, cx)));
                    p.with_active(cx, |t| t.doc.detail_line = Some(0));
                });
                let focus = page.read_with(cx, |p, _| p.focus.clone());
                let mut click = |id: &'static str| {
                    cx.run_until_parked();
                    let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}"));
                    cx.simulate_click(at.center(), gpui::Modifiers::default());
                    assert!(cx.update(|w, _| focus.is_focused(w)), "{id}");
                };
                click("log-detail-close");
                click("logs-tab-x-0");
                page.read_with(cx, |p, cx| {
                    assert_eq!(p.tabs.len(), 1);
                    let t = p.active_tab().unwrap().read(cx);
                    assert_eq!((t.title.as_str(), t.doc.detail_line), ("b.log", None));
                });
            },
        );
    }

    #[test]
    fn the_strip_of_logs_shows_the_open_one_and_moves_tabs_by_drag_and_key() {
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<PathBuf> = (0..12)
            .map(|i| dir.path().join(format!("service-{i}.log")))
            .collect();
        files
            .iter()
            .for_each(|f| std::fs::write(f, "one\n").unwrap());
        crate::link_picker::on_page(
            |window, cx| {
                let engine = pabrica_core::fixtures::FakeEngine::start();
                cx.new(|cx| LogsPage::new(engine, window, cx))
            },
            move |page, cx| {
                cx.simulate_resize(gpui::size(px(700.), px(500.)));
                page.update(cx, |p, cx| {
                    p.dir = dir.path().join("settings");
                    p.settings = LogSettings::default();
                    files.iter().for_each(|f| assert!(p.open_path(f, cx)));
                });
                cx.run_until_parked();
                let focus = page.read_with(cx, |p, _| p.focus.clone());
                let names = |cx: &mut gpui::VisualTestContext| -> Vec<String> {
                    page.read_with(cx, |p, cx| {
                        let name = |t: &Entity<LogTab>| t.read(cx).title.replace(".log", "");
                        p.tabs.iter().map(name).collect()
                    })
                };
                let seen = |i: usize, cx: &mut gpui::VisualTestContext| {
                    let strip = page.read_with(cx, |p, _| p.strip.view());
                    tab_strip::in_view(format!("logs-tab-{i}"), strip, cx)
                };
                assert!(seen(11, cx) && !seen(0, cx), "the log just opened");
                cx.simulate_keystrokes("ctrl-pagedown");
                assert!(seen(0, cx) && !seen(11, cx), "wrapped to the first");
                // The keys are in a box: a click on a tab brings them back to the page.
                cx.simulate_keystrokes("/");
                assert!(!cx.update(|w, _| focus.is_focused(w)));
                let at = cx.debug_bounds("logs-tab-1").unwrap().center();
                cx.simulate_click(at, gpui::Modifiers::default());
                assert!(cx.update(|w, _| focus.is_focused(w)));
                assert_eq!(page.read_with(cx, |p, _| p.active), 1);

                tab_strip::drag("logs-tab-1", "logs-tab-2", true, cx);
                assert_eq!(names(cx)[..3], ["service-0", "service-2", "service-1"]);
                assert_eq!(
                    page.read_with(cx, |p, _| p.active),
                    2,
                    "the same log is open"
                );
                assert!(cx.update(|w, _| focus.is_focused(w)), "after a drag");
                cx.simulate_keystrokes("ctrl-shift-pageup ctrl-shift-pageup ctrl-shift-pageup");
                assert_eq!(names(cx)[..3], ["service-1", "service-0", "service-2"]);
                cx.simulate_keystrokes("ctrl-shift-pagedown");
                assert_eq!(page.read_with(cx, |p, _| p.active), 1);
                assert_eq!(names(cx)[1], "service-1");
            },
        );
    }

    #[test]
    fn a_middle_click_closes_the_log_tab_under_it() {
        let run = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let engine = pabrica_core::fixtures::FakeEngine::start();
                let mut app = gpui::TestAppContext::single();
                app.update(gpui_component::init);
                let (page, cx) =
                    app.add_window_view(|window, cx| LogsPage::new(engine, window, cx));
                let dir = tempfile::tempdir().unwrap();
                page.update_in(cx, |p, window, cx| {
                    p.dir = dir.path().join("settings");
                    p.settings = LogSettings::default();
                    for name in ["a.log", "b.log"] {
                        let file = dir.path().join(name);
                        std::fs::write(&file, "one\n").unwrap();
                        let view = LogsView {
                            file: Some(file.display().to_string()),
                            ..LogsView::default()
                        };
                        p.apply_view(view, window, cx);
                    }
                    assert_eq!(p.tabs.len(), 2);
                });
                cx.run_until_parked();
                let at = cx.debug_bounds("logs-tab-0").expect("drawn").center();
                crate::middle_click::simulate(at, None, cx);
                page.read_with(cx, |p, cx| {
                    let left: Vec<_> = p.tabs.iter().map(|t| t.read(cx).title.clone()).collect();
                    assert_eq!(left, ["b.log"]);
                });
            });
        run.unwrap().join().unwrap();
    }
}
