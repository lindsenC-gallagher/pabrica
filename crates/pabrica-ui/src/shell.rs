//! The app shell: sidebar, top bar, current page, overlays and the chat slot. Owned by S10.
//!
//! The shell is the one place that routes: every page change, entity open, palette choice and
//! shortcut ends in `Workspace::go` or `Workspace::run_action`.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;

use gpui::{
    Action, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Task,
    Window, div, px,
};
use gpui_component::{
    ActiveTheme, Icon, IconName, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    kbd::Kbd,
    tooltip::Tooltip,
    v_flex,
};
use pabrica_core::{
    Appearance, Command, EngineHandle, EntityRef, Event, Page, Route, RowId, ScreenContext, Topic,
    Topics,
};

use crate::board::BoardView;
use crate::chat::{ChatPanel, ChatPanelEvent};
use crate::detail::files::FilesView;
use crate::detail::{DETAIL_MIN_W, DetailEvent, DetailPane, DetailTarget};
use crate::devops::DevopsPage;
use crate::history::{HistoryPage, OpenEntity};
use crate::keymap::{
    self, ActiveKeys, AskClaude, Dismiss, FocusPaneLeft, FocusPaneNext, FocusPanePrev,
    FocusPaneRight, FocusSidebar, GoBack, GoForward, Leader, NewChat, OpenFeed, OpenMentions,
    OpenOtherFeed, OpenPalette, OpenPrFeed, OpenWaiting, Quit, SHORTCUTS, ShowBoard, ShowDevops,
    ShowHistory, ShowSettings, ShowTodo, ToggleKeyHints, ToggleModalDetail, TogglePinDetail,
    ToggleQueue, ToggleSidebar, VIM_SHORTCUTS, ZoomIn, ZoomOut, ZoomReset, display_keys,
};
use crate::leader::{self, Step};
use crate::palette::{Palette, PaletteEvent, Run, kind_label};
use crate::panel::{self, Panels, Side};
use crate::settings::SettingsPage;
use crate::sidebar::{self, Sidebar, SidebarEvent};
use crate::theme::{apply_theme, builtin};
use crate::toast::{Feed, FeedEvent, ToastStack};
use crate::todo::TodoPage;
use crate::webview::{CloseTab, NewTab, WebPane};

/// In-memory back/forward stack for this run.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NavStack {
    entries: Vec<Route>,
    cursor: usize,
}

impl NavStack {
    /// The stack the app starts with: just the board.
    pub fn start() -> Self {
        let mut nav = Self::default();
        nav.push(Route::Board);
        nav
    }

    /// Adds `route` after the current one, dropping anything forward of it.
    pub fn push(&mut self, route: Route) {
        if self.entries.get(self.cursor) == Some(&route) {
            return;
        }
        if !self.entries.is_empty() {
            self.entries.truncate(self.cursor + 1);
        }
        self.entries.push(route);
        self.cursor = self.entries.len() - 1;
    }

    pub fn back(&mut self) -> Option<&Route> {
        self.cursor = self.cursor.checked_sub(1)?;
        self.entries.get(self.cursor)
    }

    pub fn forward(&mut self) -> Option<&Route> {
        if self.cursor + 1 >= self.entries.len() {
            return None;
        }
        self.cursor += 1;
        self.entries.get(self.cursor)
    }
}

/// The page a route shows.
pub fn page_of(route: &Route) -> Page {
    match route {
        Route::Board => Page::Board,
        Route::Todo | Route::Entity(EntityRef::Todo(_)) => Page::Todo,
        Route::History => Page::History,
        Route::Devops(_) => Page::Devops,
        Route::Settings(_) => Page::Settings,
        Route::Entity(_) => Page::Board,
    }
}

/// The page `app.default_page` names in a `config.get` reply; Board if it names none.
pub fn start_page(config: &serde_json::Value) -> Page {
    config
        .pointer("/app/default_page")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or(Page::Board)
}

/// Launched by the login entry (`--at-login`) with `app.start_minimised` on.
pub fn start_minimised(config: &serde_json::Value, mut args: impl Iterator<Item = String>) -> bool {
    config.pointer("/app/start_minimised") == Some(&serde_json::Value::Bool(true))
        && args.any(|a| a == AT_LOGIN)
}

/// The argument the login entry starts pabrica with.
pub const AT_LOGIN: &str = "--at-login";

/// What Ask Claude sees: the page and the open item.
pub fn screen_context(page: Page, open: Option<&EntityRef>) -> ScreenContext {
    let mut ctx = ScreenContext::page_only(page);
    if let Some(e) = open {
        ctx.focus = Some(e.clone());
        ctx.summary = format!("{}, {} {}", page.label(), kind_label(e), e.key());
    }
    ctx
}

/// Puts the first entity in focus and the rest in the selection, and names them in the summary.
fn add_focus(ctx: &mut ScreenContext, entities: Vec<EntityRef>) {
    let mut it = entities.into_iter();
    let Some(first) = it.next() else {
        return;
    };
    let rest: Vec<EntityRef> = it.collect();
    let names: Vec<String> = std::iter::once(&first)
        .chain(&rest)
        .map(|e| format!("{} {}", kind_label(e), e.key()))
        .collect();
    let about = format!("Looking at {}", names.join(", "));
    ctx.summary = if ctx.summary.is_empty() {
        about
    } else {
        format!("{}. {about}", ctx.summary)
    };
    ctx.focus = Some(first);
    ctx.selection = rest;
}

/// A GitHub PR from its web URL, e.g. `https://github.com/o/r/pull/482/files`.
pub fn pr_from_url(url: &str) -> Option<pabrica_core::PrRef> {
    let rest = url.strip_prefix("https://")?;
    let mut parts = rest.split('/');
    let host = parts.next()?;
    let (owner, repo) = (parts.next()?, parts.next()?);
    if parts.next()? != "pull" {
        return None;
    }
    let number = parts.next()?.split(['?', '#']).next()?.parse().ok()?;
    Some(pabrica_core::PrRef {
        provider: pabrica_core::ProviderId::from(format!("github:{host}").as_str()),
        repo: format!("{owner}/{repo}"),
        number,
    })
}

/// A temporary tab (U10): a detail pane opened from a notification.
/// A tab in the strip after the app: a web page, or a row's files.
enum Tab {
    // The subscription is held only to keep it alive.
    Web(Entity<WebPane>, #[allow(dead_code)] Subscription),
    Files {
        view: Entity<FilesView>,
        row: RowId,
        title: String,
    },
    /// The DevOps pod pane, moved out of the page.
    Pod(Entity<crate::devops::PodTab>),
}

impl Tab {
    fn web(&self) -> Option<&Entity<WebPane>> {
        match self {
            Tab::Web(p, _) => Some(p),
            Tab::Files { .. } | Tab::Pod(_) => None,
        }
    }
}

struct Preview {
    pane: Entity<DetailPane>,
    _sub: Subscription,
}

pub struct Workspace {
    engine: EngineHandle,
    page: Page,
    open: Option<EntityRef>,
    nav: NavStack,
    sidebar: Entity<Sidebar>,
    board: Entity<BoardView>,
    todo: Entity<TodoPage>,
    history: Entity<HistoryPage>,
    devops: Entity<DevopsPage>,
    settings: Entity<SettingsPage>,
    /// Detail of the entity opened from search, history or a toast.
    detail: Option<(Entity<DetailPane>, Subscription)>,
    /// Web view tabs, like a browser's; hidden ones stay loaded.
    tabs: Vec<Tab>,
    /// The temporary terminal tab, such as the AWS sign-in. Like the preview it is a temp tab: one at
    /// a time, at the right end, closed as soon as you move to another tab or page.
    term: Option<(Entity<crate::terminal::TerminalView>, Subscription, String)>,
    term_active: bool,
    /// The tab showing in place of the page; `None` shows the app.
    active_tab: Option<usize>,
    /// Pinned pages opened so far, kept loaded; none sit in the tab strip.
    pinned: Vec<(Entity<WebPane>, Subscription)>,
    /// The pinned page in front, by index into `pinned`.
    active_pin: Option<usize>,
    /// A temporary tab, shown over the others while it lasts.
    preview: Option<Preview>,
    chat_panel: Entity<ChatPanel>,
    palette: Entity<Palette>,
    feed: Entity<Feed>,
    toasts: Entity<ToastStack>,
    limits: Entity<crate::limits::LimitsBanner>,
    restore: Entity<crate::restore::RestoreBanner>,
    feed_open: bool,
    chat_open: bool,
    /// The open leader menu (vim style): its title and entries.
    leader: Option<(&'static str, &'static [leader::Entry])>,
    /// What `app.screen` last heard, so a board redraw does not send it again.
    reported: Option<ScreenContext>,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
    _events: Task<()>,
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Workspace {
    pub fn new(engine: EngineHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let board = cx.new(|cx| BoardView::new(engine.clone(), cx));
        let sidebar = cx.new(|cx| Sidebar::new(engine.clone(), cx));
        let palette = cx.new(|cx| Palette::new(engine.clone(), window, cx));
        let feed = cx.new(|cx| Feed::new(engine.clone(), window, cx));
        let toasts = {
            let this = cx.entity().downgrade();
            let open: crate::toast::OpenFn = Rc::new(move |e, window, cx| {
                let _ = this.update(cx, |ws, cx| ws.open_preview(e, window, cx));
            });
            cx.new(|_| ToastStack::new(engine.clone(), open))
        };
        let todo = cx.new(|cx| TodoPage::new(engine.clone(), window, cx));
        let history = cx.new(|cx| HistoryPage::new(engine.clone(), window, cx));
        let devops = cx.new(|cx| DevopsPage::new(engine.clone(), window, cx));
        let settings = cx.new(|cx| SettingsPage::new(engine.clone(), window, cx));
        let chat_panel = cx.new(|cx| ChatPanel::new(engine.clone(), window, cx));
        let limits = cx.new(|cx| crate::limits::LimitsBanner::new(engine.clone(), cx));
        let restore = cx.new(|cx| crate::restore::RestoreBanner::new(engine.clone(), cx));
        let mut subs = vec![
            // The board opening or closing its detail pane changes how side panels fit.
            cx.observe(&board, |ws, board, cx| {
                // The sidebar ticks the kind the board shows, however it changed.
                let kind = board.read(cx).kind();
                ws.sidebar.update(cx, |s, cx| s.set_board_kind(kind, cx));
                // An open chat and `app.screen` follow the board selection and filter.
                ws.report_screen(cx);
                cx.notify()
            }),
            // The sidebar ticks the DevOps view shown.
            cx.observe(&devops, |ws, devops, cx| {
                let view = devops.read(cx).view();
                ws.sidebar.update(cx, |s, cx| s.set_devops_view(view, cx));
                // The top bar shows the view name and the environment switcher.
                cx.notify();
            }),
            cx.subscribe_in(
                &board,
                window,
                |this, _, ev: &crate::board::OpenFiles, window, cx| {
                    this.open_files(ev.row.clone(), ev.title.clone(), window, cx)
                },
            ),
            cx.subscribe(&board, |this, _, _: &crate::board::DetailOpened, cx| {
                // The board's pane replaces one opened from search, history or a toast.
                this.detail = None;
                this.close_right_except(RightPanel::Detail, cx)
            }),
            cx.subscribe_in(&todo, window, |this, _, ev: &OpenEntity, window, cx| {
                this.go(Route::Entity(ev.0.clone()), window, cx)
            }),
            cx.subscribe_in(&history, window, |this, _, ev: &OpenEntity, window, cx| {
                this.go(Route::Entity(ev.0.clone()), window, cx)
            }),
            cx.subscribe_in(&settings, window, |this, _, ev: &OpenEntity, window, cx| {
                this.go(Route::Entity(ev.0.clone()), window, cx)
            }),
            cx.subscribe_in(
                &chat_panel,
                window,
                |this, _, ev: &ChatPanelEvent, window, cx| match ev {
                    ChatPanelEvent::Close => this.close_chat(window, cx),
                    ChatPanelEvent::Finished => {
                        // Sent to the background: say so when the answer lands.
                        if !this.chat_open {
                            use gpui_component::WindowExt as _;
                            crate::telemetry::track(
                                cx,
                                pabrica_core::ActionKind::Notice,
                                "notice.shown",
                                Some("chat.answered".into()),
                                serde_json::Value::Null,
                            );
                            window.push_notification(
                                "Claude answered. Open Ask Claude to read it.",
                                cx,
                            );
                        }
                        cx.notify();
                    }
                    ChatPanelEvent::Open(e) => this.go(Route::Entity(e.clone()), window, cx),
                    ChatPanelEvent::RowCreated(id) => {
                        if this.page != Page::Board {
                            this.go(Route::Board, window, cx);
                        }
                        let id = id.clone();
                        this.board.update(cx, |b, cx| b.reveal(id, cx));
                    }
                },
            ),
            cx.subscribe_in(
                &devops,
                window,
                |this, _, ev: &crate::devops::DevopsEvent, window, cx| match ev {
                    crate::devops::DevopsEvent::Go(r) => this.go(r.clone(), window, cx),
                    crate::devops::DevopsEvent::SignIn { profile, dir } => {
                        this.open_sign_in(profile, dir.clone(), window, cx)
                    }
                    crate::devops::DevopsEvent::PodTab => this.open_pod_tab(cx),
                },
            ),
            cx.subscribe_in(
                &sidebar,
                window,
                |this, _, ev: &SidebarEvent, window, cx| match ev {
                    SidebarEvent::Go(r) => this.go(r.clone(), window, cx),
                    SidebarEvent::AskClaude => this.run_action(&AskClaude, window, cx),
                    SidebarEvent::Search => this.run_action(&OpenPalette, window, cx),
                    SidebarEvent::Feed(g) => this.open_feed(Some(*g), window, cx),
                    SidebarEvent::OpenPin(url) => this.open_pin(url.clone(), window, cx),
                    SidebarEvent::DevopsView(v) => this.go(Route::Devops(Some(*v)), window, cx),
                    SidebarEvent::BoardKind(kind) => {
                        this.go(Route::Board, window, cx);
                        let kind = *kind;
                        this.board.update(cx, |b, cx| b.set_kind(kind, cx));
                    }
                    SidebarEvent::JumpToTask(id) => {
                        this.go(Route::Board, window, cx);
                        let id = id.clone();
                        this.board
                            .update(cx, |b, cx| b.jump_to_task(id, window, cx));
                    }
                },
            ),
            cx.subscribe_in(
                &palette,
                window,
                |this, _, ev: &PaletteEvent, window, cx| {
                    window.close_dialog(cx);
                    match ev {
                        PaletteEvent::Go(r) => this.go(r.clone(), window, cx),
                        PaletteEvent::Run(Run::Action(a)) => {
                            this.run_action(a().as_ref(), window, cx)
                        }
                        PaletteEvent::Run(Run::Page(name)) => {
                            this.run_page_action(name, window, cx)
                        }
                        PaletteEvent::Run(Run::Theme(name)) => this.set_theme(name.clone(), cx),
                        PaletteEvent::NewRow(kind, url) => {
                            this.go(Route::Board, window, cx);
                            let (kind, url) = (*kind, url.clone());
                            this.board
                                .update(cx, |b, cx| b.new_row_from_link(kind, &url, window, cx));
                        }
                        // Any link opens in a tab on request, whatever `ui.webview` says.
                        PaletteEvent::Web(url) => this.open_web(url.clone(), window, cx),
                        PaletteEvent::Dismissed => {}
                    }
                },
            ),
            cx.subscribe_in(
                &feed,
                window,
                |this, _, ev: &FeedEvent, window, cx| match ev {
                    FeedEvent::Open(e) => this.open_preview(e.clone(), window, cx),
                    FeedEvent::Close => {
                        this.feed_open = false;
                        this.focus_page(window, cx);
                        cx.notify();
                    }
                },
            ),
        ];
        // An open leader menu takes the next key before any binding sees it.
        let leader_keys = {
            let (this, handle) = (cx.entity().downgrade(), window.window_handle());
            cx.intercept_keystrokes(move |ev, window, cx| {
                if window.window_handle() != handle {
                    return;
                }
                let taken = this
                    .update(cx, |ws, cx| ws.leader_key(&ev.keystroke, window, cx))
                    .unwrap_or(false);
                if taken {
                    cx.stop_propagation();
                }
            })
        };
        subs.push(leader_keys);
        subs.push(cx.observe_window_activation(window, |_, window, cx| {
            crate::telemetry::window_activation(window, cx)
        }));
        subs.push(cx.observe_window_bounds(window, |_, window, cx| {
            crate::telemetry::window_bounds(window, cx)
        }));
        let events = engine.subscribe(Topics::of(&[
            Topic::Theme,
            Topic::Notifications,
            Topic::App,
            Topic::Config,
        ]));
        let watch = cx.spawn_in(window, async move |this, cx| {
            while let Ok(ev) = events.recv_async().await {
                if this
                    .update_in(cx, |this, window, cx| this.on_event(ev, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let mut ws = Self {
            engine,
            page: Page::Board,
            open: None,
            nav: NavStack::default(),
            sidebar,
            board,
            todo,
            history,
            devops,
            settings,
            detail: None,
            tabs: Vec::new(),
            term: None,
            term_active: false,
            active_tab: None,
            pinned: Vec::new(),
            active_pin: None,
            preview: None,
            chat_panel,
            palette,
            feed,
            toasts,
            limits,
            restore,
            feed_open: false,
            chat_open: false,
            leader: None,
            reported: None,
            focus,
            _subs: subs,
            _events: watch,
        };
        ws.nav = NavStack::start();
        let (this, handle) = (cx.entity().downgrade(), window.window_handle());
        crate::webview::set_host(
            move |url, cx| {
                let this = this.clone();
                // Deferred: callers are often inside this window's own update.
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        this.update(cx, |ws, cx| ws.open_web(url, window, cx))
                    });
                });
            },
            cx,
        );
        ws.load_config(true, window, cx);
        ws.load_theme(cx);
        ws.report_screen(cx);
        #[cfg(debug_assertions)]
        ws.run_demo(window, cx);
        ws
    }

    /// Goes to `route`, records it for back/forward and, for an entity, in history.
    pub fn go(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        // Agent hits are `pabrica://agent/<id>` links; other links open in the browser.
        let route = match route {
            Route::Entity(EntityRef::Url(u)) if u.starts_with("pabrica://agent/") => {
                Route::Settings(Some("agents".into()))
            }
            Route::Entity(EntityRef::Url(u)) => {
                if crate::webview::policy(cx).opens_here(&u) {
                    self.open_web(u, window, cx);
                } else {
                    crate::webview::open_external(&u, cx);
                }
                return;
            }
            r => r,
        };
        if self.sidebar.read(cx).off.contains(&page_of(&route)) {
            window.push_notification(
                format!("{} is switched off in Settings → General.", page_of(&route).label()),
                cx,
            );
            return;
        }
        if let Route::Entity(e) = &route {
            self.call(Command::HistoryRecord { target: e.clone() }, cx);
        }
        self.nav.push(route.clone());
        self.show(route, window, cx);
    }

    /// Shows `url` in a web view tab, switching to its tab if one has it open already.
    /// Opens the browser instead if the web view cannot start.
    fn open_web(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        if !crate::webview::web_scheme(&url) {
            return crate::webview::open_external(&url, cx);
        }
        if let Some(i) =
            (self.tabs.iter()).position(|t| t.web().is_some_and(|p| p.read(cx).url() == url))
        {
            return self.switch_tab(Some(i), cx);
        }
        let pane = cx.new(|cx| WebPane::new(url.clone(), window, cx));
        if !pane.read(cx).started() {
            return crate::webview::open_external(&url, cx);
        }
        let sub = cx.subscribe_in(&pane, window, |ws, _, ev: &NewTab, window, cx| {
            ws.open_page_tab(ev.0.clone(), window, cx)
        });
        let close = cx.subscribe(&pane, |ws, pane, _: &CloseTab, cx| {
            if let Some(i) = ws.tabs.iter().position(|t| t.web() == Some(&pane)) {
                ws.close_tab(i, cx);
            }
        });
        crate::telemetry::ui(
            cx,
            "web.tab_open",
            Some(url.clone()),
            serde_json::Value::Null,
        );
        self.tabs
            .push(Tab::Web(pane, Subscription::join(sub, close)));
        self.switch_tab(Some(self.tabs.len() - 1), cx);
    }

    /// The row's files in an app tab, reusing the row's tab when one is open, with the keys in its tree.
    fn open_files(
        &mut self,
        row: RowId,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = self
            .tabs
            .iter()
            .position(|t| matches!(t, Tab::Files { row: r, .. } if *r == row));
        let i = match at {
            Some(i) => i,
            None => {
                let engine = self.engine.clone();
                let view = cx.new(|cx| FilesView::new(engine, row.clone(), cx));
                self.tabs.push(Tab::Files { view, row, title });
                self.tabs.len() - 1
            }
        };
        self.switch_tab(Some(i), cx);
        if let Some(Tab::Files { view, .. }) = self.tabs.get(i) {
            let back = self.focus.clone();
            view.update(cx, |f, cx| f.focus_tree(back, window, cx));
        }
    }

    /// A tab a page asked for with `window.open`; capped so a page cannot flood the window.
    fn open_page_tab(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        const MAX_TABS: usize = 20;
        if self.tabs.iter().filter(|t| t.web().is_some()).count() >= MAX_TABS {
            crate::telemetry::error(cx, "web.too_many_tabs", &url);
            return eprintln!("pabrica: not opening {url}: {MAX_TABS} web tabs are open");
        }
        self.open_web(url, window, cx);
    }

    /// Shows a pinned page in place of the page, with no tab. Its pane stays loaded when you leave.
    fn open_pin(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        if !crate::webview::web_scheme(&url) {
            return crate::webview::open_external(&url, cx);
        }
        let i = match self
            .pinned
            .iter()
            .position(|(p, _)| p.read(cx).home() == url)
        {
            Some(i) => i,
            None => {
                let pane = cx.new(|cx| WebPane::new(url.clone(), window, cx));
                if !pane.read(cx).started() {
                    return crate::webview::open_external(&url, cx);
                }
                // Links it opens in a new window become ordinary web tabs.
                let sub = cx.subscribe_in(&pane, window, |ws, _, ev: &NewTab, window, cx| {
                    ws.open_page_tab(ev.0.clone(), window, cx)
                });
                self.pinned.push((pane, sub));
                self.pinned.len() - 1
            }
        };
        self.preview = None;
        self.active_tab = None;
        self.leave_term(cx);
        self.active_pin = Some(i);
        cx.notify();
    }

    /// Opens `e` in a temporary tab at the right end of the strip, as a notification's Open
    /// does. It replaces any other temporary tab and closes once you switch away (U10).
    /// Links and items with no detail pane (todos) open as usual.
    fn open_preview(&mut self, e: EntityRef, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = detail_target(Some(&e)) else {
            return self.go(Route::Entity(e), window, cx);
        };
        self.call(Command::HistoryRecord { target: e.clone() }, cx);
        // One temp tab at a time: the preview replaces a terminal tab.
        self.leave_term(cx);
        let pane = cx.new(|cx| {
            let mut p = DetailPane::new(self.engine.clone(), target, cx);
            p.fill = true;
            p
        });
        let sub = cx.subscribe_in(&pane, window, |ws, _, ev: &DetailEvent, window, cx| {
            if let DetailEvent::OpenFiles { row, title } = ev {
                return ws.open_files(row.clone(), title.clone(), window, cx);
            }
            if *ev == DetailEvent::Close {
                ws.close_preview(cx);
            }
            ws.focus_page(window, cx);
        });
        window.focus(&pane.focus_handle(cx), cx);
        self.preview = Some(Preview { pane, _sub: sub });
        cx.notify();
    }

    /// The web tab or pinned page on show, if any.
    fn shown_web(&self) -> Option<Entity<WebPane>> {
        if self.preview.is_some() || self.term_active {
            return None;
        }
        let tab = self
            .active_tab
            .and_then(|i| self.tabs.get(i))
            .and_then(Tab::web);
        let pin = self
            .active_pin
            .and_then(|i| self.pinned.get(i))
            .map(|(p, _)| p);
        tab.or(pin).cloned()
    }

    /// Ctrl+Tab: the next of the app and its web tabs, wrapping round.
    fn step_tab(&mut self, forward: bool, cx: &mut Context<Self>) {
        let at = self.active_tab.map_or(0, |i| i + 1);
        self.switch_tab(step_slot(at, self.tabs.len() + 1, forward), cx);
    }

    /// Ctrl+W: closes the tab on show; the app itself never closes.
    fn close_shown_tab(&mut self, cx: &mut Context<Self>) {
        if self.preview.is_some() {
            self.close_preview(cx);
        } else if self.term_active {
            self.close_term(cx);
        } else if let Some(i) = self.active_tab {
            self.close_tab(i, cx);
        }
    }

    fn close_preview(&mut self, cx: &mut Context<Self>) {
        self.preview = None;
        cx.notify();
    }

    /// Shows tab `i`, or the app for `None`; a temporary tab closes as you leave it.
    fn switch_tab(&mut self, i: Option<usize>, cx: &mut Context<Self>) {
        self.preview = None;
        self.active_pin = None;
        self.active_tab = i;
        self.leave_term(cx);
        cx.notify();
    }

    /// A terminal tab running PowerShell with `aws sso login --profile <profile>` typed, so Enter
    /// signs in. Replaces any terminal tab already open.
    fn open_sign_in(
        &mut self,
        profile: &str,
        dir: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::terminal::{TerminalEvent, TerminalView};
        let engine = self.engine.clone();
        let target = pabrica_core::TerminalTarget::Local { cwd: dir };
        let command = format!("aws sso login --profile {profile}");
        let view = cx.new(|cx| {
            let mut v = TerminalView::open(engine, target, cx);
            v.pretype(command);
            v
        });
        let sub = cx.subscribe_in(&view, window, |ws, _, ev: &TerminalEvent, window, cx| {
            if *ev == TerminalEvent::ReleaseFocus {
                ws.switch_tab(None, cx);
                ws.focus_page(window, cx);
            }
        });
        crate::telemetry::ui(
            cx,
            "devops.sign_in",
            Some(profile.to_owned()),
            serde_json::Value::Null,
        );
        window.focus(&view.focus_handle(cx), cx);
        self.term = Some((view, sub, format!("AWS sign-in: {profile}")));
        self.preview = None;
        self.active_pin = None;
        self.active_tab = None;
        self.term_active = true;
        cx.notify();
    }

    /// Leaving the terminal tab closes it, as a temp tab does; the DevOps page then fetches again,
    /// as a sign-in may have finished.
    fn leave_term(&mut self, cx: &mut Context<Self>) {
        self.term_active = false;
        if self.term.take().is_some() {
            self.devops.update(cx, |d, cx| d.retry(cx));
        }
    }

    fn close_term(&mut self, cx: &mut Context<Self>) {
        self.leave_term(cx);
        cx.notify();
    }

    /// The DevOps pod pane in an app tab; one at a time.
    fn open_pod_tab(&mut self, cx: &mut Context<Self>) {
        let i = match self.tabs.iter().position(|t| matches!(t, Tab::Pod(_))) {
            Some(i) => i,
            None => {
                let page = self.devops.clone();
                self.tabs.push(Tab::Pod(cx.new(|cx| crate::devops::PodTab::new(page, cx))));
                self.tabs.len() - 1
            }
        };
        self.switch_tab(Some(i), cx);
    }

    fn close_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        match self.tabs.remove(i) {
            Tab::Web(pane, _) => {
                let url = pane.read(cx).url().to_owned();
                crate::telemetry::ui(cx, "web.tab_close", Some(url), serde_json::Value::Null);
            }
            // Closing the tab docks the pod back beside the table.
            Tab::Pod(_) => self.devops.update(cx, |d, cx| {
                d.pod_in_tab = false;
                cx.notify();
            }),
            Tab::Files { .. } => {}
        }
        self.active_tab = after_close(self.active_tab, i, self.tabs.len());
        cx.notify();
    }

    /// The tab strip: the app first, then one tab per web page, then any temporary tab.
    fn tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let tab = |id: gpui::ElementId, label: gpui::AnyElement, active: bool| {
            h_flex()
                .id(id)
                .h_full()
                .max_w(px(220.0))
                .min_w_0()
                .px_3()
                .gap_1()
                .items_center()
                .text_sm()
                .cursor_pointer()
                .border_r_1()
                .border_color(theme.border)
                .when(active, |t| t.bg(theme.background))
                .when(!active, |t| t.text_color(theme.muted_foreground))
                .child(label)
        };
        let mut strip = h_flex()
            .id("web-tabs")
            .h(px(34.0))
            .flex_none()
            .overflow_x_scroll()
            .bg(theme.title_bar)
            .border_b_1()
            .border_color(theme.title_bar_border)
            .child(
                tab(
                    "tab-app".into(),
                    Icon::new(gpui_kit_assets::IconName::Factory).into_any_element(),
                    self.preview.is_none() && self.active_tab.is_none() && !self.term_active,
                )
                .tooltip(|window, cx| Tooltip::new("pabrica").build(window, cx))
                .on_click(cx.listener(|ws, _, _, cx| ws.switch_tab(None, cx))),
            );
        for (i, t) in self.tabs.iter().enumerate() {
            let (title, icon) = match t {
                Tab::Web(pane, _) => (
                    pane.read(cx).title().to_owned(),
                    match pane.read(cx).icon() {
                        Some(image) => gpui::img(image).size(px(16.0)).into_any_element(),
                        None => Icon::new(IconName::Globe).small().into_any_element(),
                    },
                ),
                Tab::Files { title, .. } => (
                    format!("Files: {title}"),
                    Icon::new(gpui_kit_assets::IconName::Folder)
                        .small()
                        .into_any_element(),
                ),
                Tab::Pod(v) => (
                    v.read(cx).title(cx),
                    Icon::new(gpui_kit_assets::IconName::ShipWheel)
                        .small()
                        .into_any_element(),
                ),
            };
            strip = strip.child(
                tab(
                    ("tab-web", i).into(),
                    h_flex()
                        .min_w_0()
                        .gap_1p5()
                        .child(div().flex_none().child(icon))
                        .child(div().min_w_0().truncate().child(title))
                        .into_any_element(),
                    self.preview.is_none() && self.active_tab == Some(i),
                )
                .on_click(cx.listener(move |ws, _, _, cx| ws.switch_tab(Some(i), cx)))
                .child(
                    Button::new(("tab-close", i))
                        .icon(IconName::Close)
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            cx.stop_propagation();
                            ws.close_tab(i, cx)
                        })),
                ),
            );
        }
        // Temp tabs sit at the right end of the strip.
        if self.term.is_some() || self.preview.is_some() {
            strip = strip.child(div().flex_1().min_w(px(16.0)).h_full());
        }
        if let Some((_, _, title)) = &self.term {
            strip = strip.child(
                tab(
                    "tab-term".into(),
                    h_flex()
                        .min_w_0()
                        .gap_1p5()
                        .child(
                            div()
                                .flex_none()
                                .child(Icon::new(IconName::SquareTerminal).small()),
                        )
                        .child(div().min_w_0().truncate().italic().child(title.clone()))
                        .into_any_element(),
                    self.term_active,
                )
                .child(
                    Button::new("tab-term-close")
                        .icon(IconName::Close)
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(|ws, _, _, cx| {
                            cx.stop_propagation();
                            ws.close_term(cx)
                        })),
                ),
            );
        }
        if let Some(p) = &self.preview {
            let (kind, title) = p.pane.read(cx).heading();
            // Italic, like a preview tab in VS Code: it closes when you switch away.
            strip = strip.child(
                tab(
                    "tab-preview".into(),
                    div()
                        .min_w_0()
                        .truncate()
                        .italic()
                        .child(title.unwrap_or_else(|| kind.to_owned()))
                        .into_any_element(),
                    true,
                )
                .child(
                    Button::new("tab-preview-close")
                        .icon(IconName::Close)
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(|ws, _, _, cx| ws.close_preview(cx))),
                ),
            );
        }
        strip
    }

    fn show(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        // Any page change shows the app; the tabs stay open.
        self.active_tab = None;
        self.active_pin = None;
        self.preview = None;
        self.leave_term(cx);
        self.page = page_of(&route);
        self.open = match &route {
            Route::Entity(e) => Some(e.clone()),
            _ => None,
        };
        if let Route::Settings(Some(slug)) = &route {
            self.settings
                .update(cx, |s, cx| s.show_section(Some(slug), cx));
        }
        if let Route::Devops(view) = route {
            self.devops.update(cx, |d, cx| d.set_view(view, cx));
        }
        self.detail = detail_target(self.open.as_ref()).map(|target| {
            let pane = cx.new(|cx| DetailPane::new(self.engine.clone(), target, cx));
            let sub = cx.subscribe_in(&pane, window, |this, _, ev: &DetailEvent, window, cx| {
                if let DetailEvent::OpenFiles { row, title } = ev {
                    return this.open_files(row.clone(), title.clone(), window, cx);
                }
                // FocusBoard only moves focus, so a released terminal keeps its pane.
                if *ev == DetailEvent::Close {
                    this.detail = None;
                }
                this.focus_page(window, cx);
                cx.notify();
            });
            window.focus(&pane.focus_handle(cx), cx);
            (pane, sub)
        });
        if self.detail.is_some() {
            // Only one detail pane: this one replaces the board's own.
            self.board.update(cx, |b, cx| b.drop_detail(cx));
            self.close_right_except(RightPanel::Detail, cx);
        }
        if let Some(e) = &self.open {
            self.board.update(cx, |b, cx| b.select_entity(e, cx));
        }
        match (&route, self.page) {
            (Route::Entity(EntityRef::Todo(id)), _) => {
                let id = id.clone();
                self.todo.update(cx, |t, cx| t.open_todo(id, window, cx));
            }
            (_, Page::Todo) => window.focus(&self.todo.focus_handle(cx), cx),
            (_, Page::History) => window.focus(&self.history.focus_handle(cx), cx),
            (_, Page::Devops) => window.focus(&self.devops.focus_handle(cx), cx),
            (_, Page::Settings) => window.focus(&self.settings.focus_handle(cx), cx),
            // An opened item's pane keeps the keys it was given above.
            (_, Page::Board) if self.active_tab.is_none() && self.detail.is_none() => {
                window.focus(&self.board.focus_handle(cx), cx)
            }
            _ => {}
        }
        let page = self.page;
        self.sidebar.update(cx, |s, cx| s.set_page(page, cx));
        self.report_screen(cx);
        cx.notify();
    }

    /// Runs an action by name, as its key would: app actions here, page actions on their page.
    fn run_named(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        match cx.build_action(name, None) {
            Ok(a) if name.starts_with("pabrica::") => self.run_action(a.as_ref(), window, cx),
            // The palette is a dialog over the page: its actions must not move focus to the page.
            Ok(_) if name == "palette::Close" => self
                .palette
                .update(cx, |_, cx| cx.emit(PaletteEvent::Dismissed)),
            Ok(a) if name.starts_with("palette::") => {
                crate::telemetry::action(cx, a.as_ref(), "dispatch");
                window.dispatch_action(a, cx)
            }
            Ok(_) => self.run_page_action(name, window, cx),
            Err(_) => {
                crate::telemetry::error(cx, "action.unknown", name);
                eprintln!("pabrica: app.action: no action named {name}")
            }
        }
    }

    /// Runs a page's own action such as `board::NewRow` on its page, going there first.
    fn run_page_action(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let home = leader::page_menus()
            .find(|(_, _, entries)| entries.iter().any(|e| e.action() == Some(name)))
            .map(|(p, _, _)| p);
        if let Some(page) = home.filter(|p| *p != self.page) {
            self.go(sidebar::page_route(page), window, cx);
        }
        // A pane's own action (detail::CursorDown) keeps the focus it has.
        if home.is_some() {
            self.focus_page(window, cx);
        }
        if let Ok(a) = cx.build_action(name, None) {
            crate::telemetry::action(cx, a.as_ref(), "dispatch");
            window.dispatch_action(a, cx);
        }
    }

    /// Hands focus back to the page on show, so its own keys (the board's hjkl, d d) work again.
    fn focus_page(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.page {
            _ if self.active_tab.is_some() || self.preview.is_some() => {
                window.focus(&self.focus, cx)
            }
            Page::Board => window.focus(&self.board.focus_handle(cx), cx),
            Page::Todo => window.focus(&self.todo.focus_handle(cx), cx),
            Page::History => window.focus(&self.history.focus_handle(cx), cx),
            Page::Devops => window.focus(&self.devops.focus_handle(cx), cx),
            Page::Settings => window.focus(&self.settings.focus_handle(cx), cx),
        }
    }

    /// The one handler behind every shell shortcut and palette command.
    pub fn run_action(&mut self, a: &dyn Action, window: &mut Window, cx: &mut Context<Self>) {
        crate::telemetry::action(cx, a, "dispatch");
        let is = |b: &dyn Action| a.partial_eq(b);
        if is(&ShowBoard) {
            self.go(Route::Board, window, cx);
        } else if is(&ShowTodo) {
            self.go(Route::Todo, window, cx);
        } else if is(&ShowHistory) {
            self.go(Route::History, window, cx);
        } else if is(&ShowDevops) {
            self.go(Route::Devops(None), window, cx);
        } else if is(&ShowSettings) {
            self.go(Route::Settings(None), window, cx);
        } else if is(&GoBack)
            && let Some(p) = self.shown_web()
        {
            p.read(cx).back();
        } else if is(&GoForward)
            && let Some(p) = self.shown_web()
        {
            p.read(cx).forward();
        } else if is(&keymap::ReloadPage) {
            if let Some(p) = self.shown_web() {
                p.read(cx).reload();
            }
        } else if is(&keymap::FocusWebPage) {
            match self.shown_web() {
                Some(p) => p.read(cx).focus_page(),
                // `i` means nothing here; let the page have it.
                None => cx.propagate(),
            }
        } else if is(&keymap::ReleaseKeys) {
            self.focus_page(window, cx);
        } else if is(&keymap::OpenPageInBrowser) {
            if let Some(url) = self.shown_web().map(|p| p.read(cx).url().to_owned()) {
                crate::webview::open_external(&url, cx);
            }
        } else if is(&GoBack) {
            if let Some(r) = self.nav.back().cloned() {
                self.show(r, window, cx);
            }
        } else if is(&GoForward) {
            if let Some(r) = self.nav.forward().cloned() {
                self.show(r, window, cx);
            }
        } else if is(&FocusSidebar) {
            self.focus_sidebar(window, cx);
        } else if is(&ToggleSidebar) {
            let collapsed = panel::panels(cx).sidebar.collapsed;
            panel::set_sidebar_collapsed(!collapsed, window, cx);
            // Opening it puts you in it; closing it hands focus back to the page.
            if collapsed {
                self.focus_sidebar(window, cx);
            } else {
                self.focus_page(window, cx);
            }
        } else if is(&ToggleModalDetail) {
            panel::toggle_modal(window, cx);
        } else if is(&TogglePinDetail) {
            panel::toggle_pin(Side::Detail, window, cx);
        } else if is(&keymap::WidenPanel) || is(&keymap::NarrowPanel) {
            let side = if self.sidebar.focus_handle(cx).contains_focused(window, cx) {
                Side::Sidebar
            } else {
                Side::Detail
            };
            let by = if is(&keymap::WidenPanel) { 1.0 } else { -1.0 };
            panel::resize_by(side, by * panel::RESIZE_STEP, window, cx);
        } else if let Some(step) = [(&ZoomIn as &dyn Action, 1), (&ZoomOut, -1), (&ZoomReset, 0)]
            .into_iter()
            .find_map(|(z, s)| is(z).then_some(s))
        {
            crate::zoom::step(step, window, cx);
        } else if is(&OpenPalette) {
            self.open_palette(window, cx);
        } else if is(&ToggleKeyHints) {
            self.toggle_key_hints(window, cx);
        } else if is(&AskClaude) {
            if self.chat_open {
                self.close_chat(window, cx);
            } else {
                self.open_chat(window, cx);
            }
        } else if is(&keymap::NextAppTab) {
            self.step_tab(true, cx);
        } else if is(&keymap::PrevAppTab) {
            self.step_tab(false, cx);
        } else if is(&keymap::CloseAppTab) {
            self.close_shown_tab(cx);
        } else if is(&NewChat) {
            self.open_chat(window, cx);
            self.chat_panel.update(cx, |c, cx| c.new_chat(cx));
        } else if is(&OpenFeed) {
            self.open_feed(None, window, cx);
        } else if let Some(g) = feed_group(a) {
            self.open_feed(Some(g), window, cx);
        } else if is(&ToggleQueue) {
            self.sidebar.update(cx, |s, cx| s.toggle_queue(cx));
        } else if is(&Dismiss) {
            let had_panel = self.feed_open
                || self.chat_open
                || self.detail.is_some()
                || self.sidebar.focus_handle(cx).contains_focused(window, cx);
            self.feed_open = false;
            self.chat_open = false;
            self.detail = None;
            if had_panel {
                self.focus_page(window, cx);
            } else if self.page == Page::Settings {
                self.settings.update(cx, |s, cx| s.leave(window, cx));
            }
            cx.notify();
        } else if let Some(j) = keymap::recent_index(a) {
            if let Some(r) = self.sidebar.read(cx).recent_route(j) {
                self.go(r, window, cx);
            }
        } else if is(&Quit) {
            cx.quit();
        } else if is(&Leader) {
            self.leader = Some(("Leader", leader::ROOT));
            cx.notify();
        } else if let Some(step) = [
            (&FocusPaneLeft as &dyn Action, PaneStep::Left),
            (&FocusPaneRight, PaneStep::Right),
            (&FocusPaneNext, PaneStep::Next),
            (&FocusPanePrev, PaneStep::Prev),
        ]
        .into_iter()
        .find_map(|(p, s)| is(p).then_some(s))
        {
            let to = pane_move(
                self.current_pane(window, cx),
                step,
                self.right_focus(cx).is_some(),
            );
            self.focus_pane(to, window, cx);
        }
    }

    /// Handles a key while the leader menu is open; true if the menu took it.
    fn leader_key(
        &mut self,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, menu)) = self.leader else {
            return false;
        };
        let Some(key) = leader::typed(ks) else {
            return false;
        };
        // `w` opens the menu of the page on show.
        let page =
            leader::page_menu(self.page).filter(|_| std::ptr::eq(menu, leader::ROOT) && key == "w");
        let step = match page {
            Some((title, entries)) => Step::Open(title, entries),
            None => leader::step(menu, &key, self.page),
        };
        match step {
            Step::Open(title, entries) => self.leader = Some((title, entries)),
            Step::Close => self.leader = None,
            Step::Run(name) => {
                self.leader = None;
                if let Ok(a) = cx.build_action(name, None) {
                    if name.starts_with("pabrica::") {
                        self.run_action(a.as_ref(), window, cx);
                    } else {
                        self.run_page_action(name, window, cx);
                    }
                }
            }
        }
        cx.notify();
        true
    }

    /// The bottom-right which-key menu, while the leader is open.
    fn leader_menu(&self, cx: &Context<Self>) -> Option<gpui::AnyElement> {
        let (title, menu) = self.leader?;
        let theme = cx.theme();
        let page = leader::page_menu(self.page).filter(|_| std::ptr::eq(menu, leader::ROOT));
        let mut items = h_flex().flex_wrap().gap_1().w(px(440.0));
        // The root lists this page's keys too, under `w`.
        let page_items = page.map(|(name, entries)| (name, entries.iter().map(move |e| (e, true))));
        let rows = menu
            .iter()
            .filter(|e| !(page.is_some() && e.key == "w") && e.shows_on(self.page))
            .map(|e| (e, false))
            .chain(page_items.into_iter().flat_map(|(_, it)| it));
        let mut in_page = false;
        for (e, of_page) in rows {
            if of_page && !in_page {
                in_page = true;
                let name = page.map_or("", |p| p.0);
                items = items.child(
                    div()
                        .w_full()
                        .pt_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{name}: press w, then")),
                );
            }
            items = items.child(
                h_flex()
                    .w(px(216.0))
                    .gap_2()
                    .text_sm()
                    .child(Kbd::label(display_keys(e.key)))
                    .child(
                        div()
                            .truncate()
                            .when(e.is_group(), |d| d.text_color(theme.primary))
                            .child(leader_label(e, title)),
                    ),
            );
        }
        let head = h_flex()
            .justify_between()
            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
            .child(
                h_flex()
                    .gap_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Kbd::label("Esc"))
                    .child("close"),
            );
        Some(
            v_flex()
                .p_3()
                .gap_2()
                .bg(theme.popover)
                .border_1()
                .border_color(theme.border)
                .rounded_md()
                .shadow_lg()
                .child(head)
                .child(items)
                .into_any_element(),
        )
    }

    /// The pane that has focus: the sidebar, an open right-side panel, else the page.
    fn current_pane(&self, window: &Window, cx: &gpui::App) -> Pane {
        if self.sidebar.focus_handle(cx).contains_focused(window, cx) {
            Pane::Sidebar
        } else if self
            .right_focus(cx)
            .is_some_and(|f| f.contains_focused(window, cx))
        {
            Pane::Right
        } else {
            Pane::Page
        }
    }

    /// The open right-side panel's focus; one shows at a time (U8).
    fn right_focus(&self, cx: &gpui::App) -> Option<FocusHandle> {
        if self.feed_open {
            Some(self.feed.focus_handle(cx))
        } else if self.chat_open {
            Some(self.chat_panel.focus_handle(cx))
        } else if let Some((p, _)) = &self.detail {
            Some(p.focus_handle(cx))
        } else {
            // The task or row pane the board opens beside it.
            let board = matches!(self.page, Page::Board)
                && self.preview.is_none()
                && self.active_tab.is_none();
            board
                .then(|| self.board.read(cx).detail_pane())
                .flatten()
                .map(|p| p.focus_handle(cx))
        }
    }

    fn focus_pane(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
        let handle = match pane {
            Pane::Sidebar => return self.focus_sidebar(window, cx),
            Pane::Right => self.right_focus(cx),
            Pane::Page => Some(match (&self.preview, self.active_tab) {
                (Some(p), _) => p.pane.focus_handle(cx),
                (None, None) if self.term_active && self.term.is_some() => self
                    .term
                    .as_ref()
                    .map(|(v, _, _)| v.focus_handle(cx))
                    .unwrap_or_else(|| self.focus.clone()),
                (None, Some(_)) => self.focus.clone(),
                (None, None) => match self.page {
                    Page::Board => self.board.focus_handle(cx),
                    Page::Todo => self.todo.focus_handle(cx),
                    Page::History => self.history.focus_handle(cx),
                    Page::Devops => self.devops.focus_handle(cx),
                    Page::Settings => self.settings.focus_handle(cx),
                },
            }),
        };
        if let Some(h) = handle {
            window.focus(&h, cx);
            cx.notify();
        }
    }

    /// Debug builds only: runs `PABRICA_UI_DEMO` steps at start-up, so screenshots can show
    /// overlays without injecting keys. Steps are comma separated action names, e.g.
    /// `pabrica::OpenPalette`, `query:<text>` to type into the palette, `confirm` to press Enter
    /// in it, `notify:<title>` to raise a notification, `settings:<section>` to open Settings, or
    /// `board::SelectDown*40` to send a page action to the focused view, or
    /// `lightbox:<mermaid>` to open the diagram viewer, or `workitem:<id>` to open a sample
    /// work item's detail, or `preview:<id>` to open it as a notification does, or `width:sidebar=320` / `width:detail=700` to size a side panel.
    #[cfg(debug_assertions)]
    fn run_demo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(steps) = std::env::var("PABRICA_UI_DEMO") else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            for step in steps.split(',').map(str::trim) {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(600))
                    .await;
                let _ = this.update_in(cx, |ws, window, cx| match step.split_once(':') {
                    Some(("query", q)) => {
                        ws.palette.update(cx, |p, cx| p.type_query(q, window, cx))
                    }
                    Some(("settings", slug)) => {
                        ws.go(Route::Settings(Some(slug.into())), window, cx)
                    }
                    Some(("lightbox", src)) => crate::lightbox::demo(src, window, cx),
                    // `width:detail=700` sets a panel's width as a drag would.
                    Some(("width", spec)) => {
                        let (side, w) = spec.split_once('=').unwrap_or((spec, ""));
                        let side = if side == "sidebar" {
                            Side::Sidebar
                        } else {
                            Side::Detail
                        };
                        let window_w = f32::from(window.viewport_size().width);
                        let w = w.parse().unwrap_or(side.default_width());
                        panel::update(cx, |p| p.resize(side, w, window_w));
                        window.refresh();
                    }
                    Some(("web", url)) => crate::webview::open_here(url, cx),
                    // `agents:240` sets the sidebar's Agents height as its divider drag would.
                    Some(("agents", h)) => {
                        panel::update(cx, |p| p.agents_height = h.parse().ok());
                        window.refresh();
                    }
                    // `tab:2`: the open row detail's tab. `file:src/main.rs`: the row's files tab on that file.
                    Some(("tab", n)) => {
                        let n = n.parse().unwrap_or(0);
                        ws.board.update(cx, |b, cx| {
                            b.demo_detail(window, cx, |d, _, cx| d.set_tab(n, cx))
                        });
                    }
                    Some(("file", rel)) => {
                        let rel = rel.to_owned();
                        ws.board.update(cx, |b, cx| {
                            b.demo_detail(window, cx, |d, _, cx| d.open_files(cx))
                        });
                        let view = ws.tabs.iter().rev().find_map(|t| match t {
                            Tab::Files { view, .. } => Some(view.clone()),
                            _ => None,
                        });
                        if let Some(v) = view {
                            v.update(cx, |f, cx| f.open_rel(&rel, window, cx));
                        }
                    }
                    Some(("preview", id)) => {
                        let wi = pabrica_core::fixtures::sample::work_item(id.parse().unwrap_or(0));
                        ws.open_preview(EntityRef::WorkItem(wi), window, cx)
                    }
                    Some(("workitem", id)) => {
                        let wi = pabrica_core::fixtures::sample::work_item(id.parse().unwrap_or(0));
                        ws.go(Route::Entity(EntityRef::WorkItem(wi)), window, cx)
                    }
                    Some(("notify", title)) => ws.call(
                        Command::Notify {
                            title: title.into(),
                            body: "Sent by PABRICA_UI_DEMO".into(),
                            target: None,
                        },
                        cx,
                    ),
                    _ if step == "confirm" => ws.palette.update(cx, |p, cx| p.confirm_selected(cx)),
                    // `board::SelectDown*150` sends a page's own action to the focused view N times.
                    _ if step.contains("::") && !step.starts_with("pabrica::") => {
                        let (name, n) = step.split_once('*').unwrap_or((step, "1"));
                        for _ in 0..n.parse().unwrap_or(1) {
                            if let Ok(a) = cx.build_action(name, None) {
                                window.dispatch_action(a, cx);
                            }
                        }
                    }
                    _ => {
                        if let Ok(a) = cx.build_action(step, None) {
                            ws.run_action(a.as_ref(), window, cx);
                        }
                    }
                });
            }
        })
        .detach();
    }

    /// Opens the feed on `group` (`None` for all); the same group again closes it.
    fn open_feed(
        &mut self,
        group: Option<pabrica_core::NotifyGroup>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.feed_open = !(self.feed_open && self.feed.read(cx).group == group);
        if self.feed_open {
            self.close_right_except(RightPanel::Feed, cx);
            self.feed.update(cx, |f, cx| f.show_group(group, cx));
            window.focus(&self.feed.focus_handle(cx), cx);
        } else {
            self.focus_page(window, cx);
        }
        cx.notify();
    }

    /// Moves focus to the sidebar list, expanding it first.
    fn focus_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar.update(cx, |s, cx| s.focus_list(window, cx));
    }

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            window.close_dialog(cx);
            return;
        }
        let palette = self.palette.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .w(px(680.0))
                .margin_top(px(90.0))
                .close_button(false)
                .p_0()
                .child(palette.clone())
        });
        self.palette.update(cx, |p, cx| p.open(window, cx));
    }

    fn toggle_key_hints(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            window.close_dialog(cx);
            return;
        }
        crate::key_sheet::open(window, cx);
    }

    fn on_event(&mut self, ev: Event, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            Event::ThemeChanged { theme } => apply_theme(&theme, cx),
            Event::ConfigChanged => self.load_config(false, window, cx),
            Event::Notified {
                notification,
                delivery,
            } => {
                if delivery.in_app {
                    self.toasts.update(cx, |t, cx| t.push(*notification, cx));
                }
                if self.feed_open {
                    self.feed.update(cx, |f, cx| f.refresh(cx));
                }
            }
            Event::NotificationsChanged if self.feed_open => {
                self.feed.update(cx, |f, cx| f.refresh(cx));
            }
            Event::Navigate { route } => self.go(route, window, cx),
            Event::Action { name } => self.run_named(&name, window, cx),
            Event::Focus => window.activate_window(),
            Event::ConfirmRequest {
                id,
                title,
                command,
                per_connection,
            } => self.confirm(id, title, command.method(), per_connection, window, cx),
            _ => {}
        }
    }

    /// Asks you to allow a command an API client or agent wants to run, e.g. a merge. An API
    /// client's call can also be allowed for its whole connection, for 10 minutes (DECISIONS C7).
    /// Closing the dialog leaves it unanswered; the engine denies it after a while.
    fn confirm(
        &mut self,
        id: String,
        title: String,
        method: &'static str,
        per_connection: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let engine = self.engine.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let answer = |label: &'static str, allow: bool, for_connection: bool| {
                let (engine, id) = (engine.clone(), id.clone());
                Button::new(label)
                    .label(label)
                    .when(allow && !for_connection, |b| b.primary())
                    .on_click(move |_, window, cx| {
                        let id = id.clone();
                        let cmd = Command::AppConfirm {
                            id,
                            allow,
                            for_connection,
                        };
                        send(&engine, cmd, cx);
                        window.close_dialog(cx);
                    })
            };
            let mut buttons = h_flex()
                .gap_2()
                .justify_end()
                .child(answer("Deny", false, false));
            if per_connection {
                buttons = buttons.child(answer("Allow this connection for 10 minutes", true, true));
            }
            alert
                .title(title.clone())
                .description(format!("Runs `{method}`."))
                .footer(buttons.child(answer("Allow once", true, false)))
        });
    }

    fn screen(&self, cx: &gpui::App) -> ScreenContext {
        if self.page == Page::Settings && self.open.is_none() {
            return self.settings.read(cx).screen_context();
        }
        let mut ctx = screen_context(self.page, self.open.as_ref());
        // What is in front wins: a temporary tab, a web tab, a detail pane, then the board.
        let web = self
            .active_tab
            .filter(|_| self.preview.is_none())
            .and_then(|i| self.tabs.get(i))
            .and_then(Tab::web)
            .map(|p| p.read(cx).url().to_owned());
        let entities = if let Some(p) = &self.preview {
            p.pane.read(cx).context_entities()
        } else if let Some(url) = &web {
            ctx.summary = format!("Web tab: {url}");
            pr_from_url(url).map(EntityRef::Pr).into_iter().collect()
        } else if let Some((pane, _)) = &self.detail {
            pane.read(cx).context_entities()
        } else if self.page == Page::Board {
            self.board.read(cx).context_entities(cx)
        } else {
            Vec::new()
        };
        add_focus(&mut ctx, entities);
        if self.page == Page::Board {
            ctx.board_filter = Some(self.board.read(cx).filter().clone());
        }
        ctx
    }

    /// Tells the engine (for `app.screen`) and an open chat what is on screen.
    fn report_screen(&mut self, cx: &mut Context<Self>) {
        let ctx = self.screen(cx);
        if self.chat_open {
            let c = ctx.clone();
            self.chat_panel.update(cx, |p, cx| p.set_context(c, cx));
        }
        if self.reported.as_ref() != Some(&ctx) {
            self.reported = Some(ctx.clone());
            crate::telemetry::set_page(cx, &format!("{:?}", ctx.page).to_lowercase());
            self.call(Command::AppScreenSet { context: ctx }, cx);
        }
    }

    /// U8: the right side shows one panel at a time; opening `keep` closes the others.
    fn close_right_except(&mut self, keep: RightPanel, cx: &mut Context<Self>) {
        for p in keep.others() {
            match p {
                RightPanel::Detail => {
                    self.detail = None;
                    self.board.update(cx, |b, cx| b.drop_detail(cx));
                }
                RightPanel::Chat => self.chat_open = false,
                RightPanel::Feed => self.feed_open = false,
            }
        }
        cx.notify();
    }

    fn open_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Read the context first: opening the chat closes the detail pane it describes.
        let ctx = self.screen(cx);
        self.close_right_except(RightPanel::Chat, cx);
        self.chat_open = true;
        self.chat_panel.update(cx, |c, cx| {
            c.set_context(ctx, cx);
            c.focus_input(window, cx);
        });
        cx.notify();
    }

    /// Opens the chat about a PR or work item (Ask Claude, Draft reply and the checks on its pane).
    fn ask_about(
        &mut self,
        a: &crate::chat::AskAbout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_chat(window, cx);
        let (target, prompt) = (a.target.clone(), a.prompt.clone());
        self.chat_panel
            .update(cx, |c, cx| c.open_subject(target, prompt, cx));
    }

    fn close_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chat_open = false;
        self.focus_page(window, cx);
        cx.notify();
    }

    fn call(&self, cmd: Command, cx: &mut Context<Self>) {
        send(&self.engine, cmd, cx);
    }

    /// Reads config and applies its key overrides; at start-up also opens `app.default_page` unless you have moved already.
    fn load_config(&self, starting: bool, window: &mut Window, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(pabrica_core::Reply::Config(config)) = engine.call(Command::ConfigGet).await
            else {
                return;
            };
            let _ = this.update_in(cx, |ws, window, cx| {
                let overrides = config
                    .get("keymap")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                for problem in keymap::apply(&overrides, keymap::style_from_config(&config), cx) {
                    crate::telemetry::error(cx, "keymap.problem", &problem.to_string());
                    eprintln!("pabrica: {problem}");
                }
                crate::zoom::init(
                    ws.engine.clone(),
                    crate::zoom::from_config(&config),
                    crate::zoom::family_from_config(&config),
                    window,
                    cx,
                );
                crate::webview::init(&config, ws.engine.clone(), cx);
                if starting {
                    panel::init(ws.engine.clone(), Panels::from_config(&config), cx);
                    window.refresh();
                }
                ws.sidebar.update(cx, |s, cx| s.refresh(cx));
                cx.notify();
                let page = start_page(&config);
                if starting {
                    let names = cx
                        .all_action_names()
                        .iter()
                        .map(|n| n.to_string())
                        .collect();
                    ws.call(Command::AppSetActions { names }, cx);
                }
                if starting && start_minimised(&config, std::env::args()) {
                    window.minimize_window();
                }
                if starting && ws.nav == NavStack::start() && page != ws.page {
                    let route = sidebar::page_route(page);
                    ws.nav = NavStack::start();
                    ws.nav.push(route.clone());
                    ws.show(route, window, cx);
                }
                // Start on the page, so its keys work before the first click.
                if starting && ws.focus.is_focused(window) {
                    ws.focus_page(window, cx);
                }
            });
        })
        .detach();
    }

    /// Applies the engine's active theme; the built-in dark theme stays if it has none.
    fn load_theme(&self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |_, cx| {
            if let Ok(pabrica_core::Reply::Theme(t)) =
                engine.call(Command::ThemeGet { name: None }).await
            {
                cx.update(|cx| apply_theme(&t, cx));
            }
        })
        .detach();
    }

    fn set_theme(&self, name: String, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |_, cx| {
            // The engine answers with Event::ThemeChanged; without a theme service, switch locally.
            if engine
                .call(Command::ThemeSet { name: name.clone() })
                .await
                .is_err()
            {
                let appearance = if name.contains("light") {
                    Appearance::Light
                } else {
                    Appearance::Dark
                };
                cx.update(|cx| apply_theme(&builtin(appearance), cx));
            }
        })
        .detach();
    }

    fn top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let title: SharedString = match &self.open {
            Some(e) => {
                let loaded = self
                    .detail
                    .as_ref()
                    .and_then(|(p, _)| p.read(cx).heading().1);
                let name = loaded.unwrap_or_else(|| format!("{} {}", kind_label(e), e.key()));
                format!("{}  /  {name}", self.page.label()).into()
            }
            None if self.page == Page::Devops => {
                format!("DevOps  /  {}", self.devops.read(cx).view().label()).into()
            }
            None => self.page.label().into(),
        };
        let switcher = (self.page == Page::Devops && self.open.is_none())
            .then(|| DevopsPage::switcher(&self.devops, cx));
        let keys = ActiveKeys::get(cx);
        let search_keys = keys.label(&OpenPalette).unwrap_or_default();
        let ask_keys = keys.label(&AskClaude).unwrap_or_default();
        h_flex()
            .h(px(44.0))
            .flex_none()
            .px_4()
            .gap_3()
            .justify_between()
            .bg(theme.title_bar)
            .border_b_1()
            .border_color(theme.title_bar_border)
            .child(
                h_flex()
                    .gap_4()
                    .min_w_0()
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
                    .children(switcher),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("top-search")
                            .icon(IconName::Search)
                            .label("Search")
                            .child(crate::keymap::key_hint(&search_keys))
                            .outline()
                            .small()
                            .on_click(cx.listener(|ws, _, window, cx| {
                                ws.run_action(&OpenPalette, window, cx)
                            })),
                    )
                    .child(
                        Button::new("ask-claude")
                            .icon(IconName::Bot)
                            .label("Ask Claude")
                            // Not `.loading`: that makes the button ignore clicks, so chat could not reopen.
                            .children(
                                self.chat_panel
                                    .read(cx)
                                    .busy()
                                    .then(|| gpui_component::spinner::Spinner::new().xsmall()),
                            )
                            .child(crate::keymap::key_hint(&ask_keys))
                            .primary()
                            .small()
                            .on_click(cx.listener(|ws, _, window, cx| {
                                ws.run_action(&AskClaude, window, cx)
                            })),
                    ),
            )
    }

    fn page_view(&self) -> gpui::AnyElement {
        match self.page {
            Page::Board => self.board.clone().into_any_element(),
            Page::Todo => self.todo.clone().into_any_element(),
            Page::History => self.history.clone().into_any_element(),
            Page::Devops => self.devops.clone().into_any_element(),
            Page::Settings => self.settings.clone().into_any_element(),
        }
    }
}

/// A leader entry as the menu shows it; groups start with `+`, as in which-key.
fn leader_label(e: &leader::Entry, menu: &str) -> String {
    if e.is_group() {
        format!("+{}", e.label())
    } else {
        e.label_in(menu).to_owned()
    }
}

/// The panes Ctrl+HJKL moves between (vim style), left to right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Sidebar,
    Page,
    /// The open detail, chat or notifications panel.
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneStep {
    Left,
    Right,
    Next,
    Prev,
}

/// Where a pane move lands: Left and Right stop at the ends, Next and Prev wrap. The right pane
/// counts only while `right_open`.
pub fn pane_move(from: Pane, step: PaneStep, right_open: bool) -> Pane {
    let panes: &[Pane] = if right_open {
        &[Pane::Sidebar, Pane::Page, Pane::Right]
    } else {
        &[Pane::Sidebar, Pane::Page]
    };
    let n = panes.len();
    let i = panes.iter().position(|p| *p == from).unwrap_or(1);
    let j = match step {
        PaneStep::Left => i.saturating_sub(1),
        PaneStep::Right => (i + 1).min(n - 1),
        PaneStep::Next => (i + 1) % n,
        PaneStep::Prev => (i + n - 1) % n,
    };
    panes[j]
}

/// The detail pane for an opened entity; todos and links have none.
fn detail_target(e: Option<&EntityRef>) -> Option<DetailTarget> {
    match e? {
        EntityRef::Row(id) => Some(DetailTarget::Row(id.clone())),
        EntityRef::Task(id) => Some(DetailTarget::Task(id.clone())),
        EntityRef::Pr(pr) => Some(DetailTarget::Pr(pr.clone())),
        EntityRef::WorkItem(wi) => Some(DetailTarget::WorkItem(wi.clone())),
        EntityRef::Todo(_) | EntityRef::Url(_) => None,
    }
}

/// The panels that share the right side; one shows at a time (U8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RightPanel {
    Detail,
    Chat,
    Feed,
}

impl RightPanel {
    const ALL: [Self; 3] = [Self::Detail, Self::Chat, Self::Feed];

    /// The panels opening `self` closes.
    pub fn others(self) -> impl Iterator<Item = Self> {
        Self::ALL.into_iter().filter(move |p| *p != self)
    }
}

/// Narrowest the page may get: side panels overlay it rather than squeeze it below this.
pub const PAGE_MIN_W: f32 = 480.0;

/// Which side panels (in order, by width) dock beside the page; the rest overlay it from the
/// right. One docks only while the page keeps `PAGE_MIN_W` and `detail_min` (an open detail
/// pane's minimum width) still fits.
pub fn docked(avail: f32, detail_min: f32, panels: &[f32]) -> Vec<bool> {
    let mut room = avail - PAGE_MIN_W - detail_min;
    panels
        .iter()
        .map(|w| {
            let fits = *w <= room;
            if fits {
                room -= w;
            }
            fits
        })
        .collect()
}

fn side_panel(w: f32, cx: &Context<Workspace>) -> gpui::Div {
    let theme = cx.theme();
    let el = v_flex().relative().child(panel::handle(Side::Detail, cx));
    panel::on_resize(el, Side::Detail)
        .w(px(w))
        .flex_none()
        .h_full()
        .p_3()
        .gap_3()
        .bg(theme.sidebar)
        .border_l_1()
        .border_color(theme.border)
}

/// Slot `at` of `n` (0 is the app, then each web tab) stepped once, as a tab index.
pub fn step_slot(at: usize, n: usize, forward: bool) -> Option<usize> {
    let next = if forward {
        (at + 1) % n
    } else {
        (at + n - 1) % n
    };
    next.checked_sub(1)
}

/// The tab to show after closing tab `closed`, leaving `left` tabs: closing the shown tab shows
/// the one now in its place, else the one before it, else the app; the others keep their tab.
pub fn after_close(active: Option<usize>, closed: usize, left: usize) -> Option<usize> {
    match active? {
        a if a > closed => Some(a - 1),
        a if a < closed => Some(a),
        _ if left == 0 => None,
        _ => Some(closed.min(left - 1)),
    }
}

fn send(engine: &EngineHandle, cmd: Command, cx: &mut gpui::App) {
    let engine = engine.clone();
    cx.background_spawn(async move {
        let _ = engine.call(cmd).await;
    })
    .detach();
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let layout = panel::panels(cx);
        let modal = layout.detail.modal;
        let detail_pinned = layout.detail.pinned && !modal;
        let board_detail =
            detail_pinned && self.page == Page::Board && self.board.read(cx).has_detail();
        let detail_min = if (self.detail.is_some() && detail_pinned) || board_detail {
            DETAIL_MIN_W
        } else {
            0.0
        };
        // The page slot holds the board's own detail pane, so it needs room for both.
        let page_min = PAGE_MIN_W + if board_detail { DETAIL_MIN_W } else { 0.0 };
        let sidebar_w = self.sidebar.read(cx).width(cx);
        let avail = f32::from(window.viewport_size().width) - sidebar_w;
        // Chat and feed take the detail pane's width and pin mode: they share the right side (U8).
        let right_w = layout.width(Side::Detail, f32::from(window.viewport_size().width));
        let mut panels: Vec<(f32, gpui::AnyElement)> = Vec::new();
        if self.feed_open {
            panels.push((right_w, self.feed.clone().into_any_element()));
        }
        if self.chat_open {
            panels.push((right_w, self.chat_panel.clone().into_any_element()));
        }
        let dock = docked(
            avail,
            detail_min,
            &panels.iter().map(|p| p.0).collect::<Vec<_>>(),
        )
        .into_iter()
        .map(|d| d && detail_pinned);
        let pin = self
            .active_pin
            .filter(|_| self.preview.is_none())
            .and_then(|i| self.pinned.get(i))
            .map(|(p, _)| p.clone());
        let shown_tab = self
            .active_tab
            .filter(|_| self.preview.is_none())
            .and_then(|i| self.tabs.get(i));
        let files: Option<gpui::AnyView> = shown_tab.and_then(|t| match t {
            Tab::Files { view, .. } => Some(view.clone().into()),
            Tab::Pod(view) => Some(view.clone().into()),
            Tab::Web(..) => None,
        });
        let web = shown_tab.and_then(Tab::web).cloned().or(pin);
        let term = self
            .term
            .as_ref()
            .filter(|_| self.term_active && self.preview.is_none())
            .map(|(v, _, _)| v.clone());
        // A tab, web, terminal or temporary, shows in place of the page and its top bar.
        let in_tab = web.is_some() || files.is_some() || self.preview.is_some() || term.is_some();
        let devops_shown = !in_tab && self.page == Page::Devops;
        if self.devops.read(cx).shown != devops_shown {
            self.devops.update(cx, |d, _| d.shown = devops_shown);
        }
        let mut row =
            h_flex()
                .size_full()
                .child(div().flex_1().h_full().min_w(px(page_min)).child(
                    match (&self.preview, &web, &term) {
                        (Some(p), _, _) => p.pane.clone().into_any_element(),
                        (None, _, Some(t)) => t.clone().into_any_element(),
                        (None, Some(pane), None) => pane.clone().into_any_element(),
                        (None, None, None) => match &files {
                            Some(f) => f.clone().into_any_element(),
                            None => self.page_view(),
                        },
                    },
                ));
        let mut overlay = h_flex().absolute().top_0().bottom_0().right_0();
        // The native web view draws over GPUI, so anything overlaying it hides it.
        let mut covered = window.has_active_dialog(cx) || self.leader.is_some();
        // Big view: the detail pane, chat and feed side by side in one modal over the window.
        let mut in_modal: Vec<gpui::AnyElement> = Vec::new();
        let board_pane = (modal && !in_tab && self.page == Page::Board)
            .then(|| self.board.read(cx).detail_pane())
            .flatten();
        match self.detail.as_ref().filter(|_| !in_tab) {
            Some((pane, _)) if modal => in_modal.push(pane.clone().into_any_element()),
            None if board_pane.is_some() => {
                in_modal.extend(board_pane.map(|p| p.into_any_element()));
            }
            Some((pane, _)) if detail_pinned => row = row.child(pane.clone()),
            Some((pane, _)) => {
                covered = true;
                overlay = overlay.child(
                    div()
                        .h_full()
                        .shadow_lg()
                        // Else the page under it takes the click and steals focus (Ask Claude's box).
                        .occlude()
                        .on_mouse_down_out(cx.listener(|ws, _, window, cx| {
                            ws.detail = None;
                            ws.focus_page(window, cx);
                            cx.notify();
                        }))
                        .child(pane.clone()),
                )
            }
            None => {}
        }
        for ((w, el), docks) in panels.into_iter().zip(dock) {
            if modal {
                in_modal.push(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .h_full()
                        .border_l_1()
                        .border_color(cx.theme().border)
                        .child(el)
                        .into_any_element(),
                );
                continue;
            }
            let panel = side_panel(w, cx).p_0().child(el);
            if docks {
                row = row.child(panel);
            } else {
                covered = true;
                overlay = overlay.child(panel.shadow_lg().occlude());
            }
        }
        let modal_el = (!in_modal.is_empty()).then(|| {
            covered = true;
            panel::modal_frame(h_flex().size_full().children(in_modal), cx)
        });
        for (i, pane) in self
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(i, t)| Some((i, t.web()?)))
        {
            pane.read(cx)
                .set_shown(self.preview.is_none() && self.active_tab == Some(i) && !covered);
        }
        for (i, (pane, _)) in self.pinned.iter().enumerate() {
            pane.read(cx).set_shown(
                self.preview.is_none()
                    && self.active_tab.is_none()
                    && self.active_pin == Some(i)
                    && !covered,
            );
        }
        let main = div()
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(row)
            .child(overlay);
        let mut root = h_flex()
            .relative()
            .w_full()
            .track_focus(&self.focus)
            .key_context(keymap::WORKSPACE);
        root = root.on_action(
            cx.listener(|ws, a: &crate::chat::AskAbout, window, cx| ws.ask_about(a, window, cx)),
        );
        // Vim keys reuse Back and Forward, which SHORTCUTS already routes.
        let vim = VIM_SHORTCUTS
            .iter()
            .filter(|s| keymap::shortcut_for((s.action)().as_ref()).is_none());
        for s in SHORTCUTS.iter().chain(vim) {
            let action = (s.action)();
            if s.context
                .is_none_or(|c| c != keymap::SIDEBAR && c != keymap::FEED)
            {
                root = root.on_boxed_action(
                    action.as_ref(),
                    cx.listener(|ws, a: &dyn Action, window, cx| ws.run_action(a, window, cx)),
                );
            }
        }
        let page = v_flex()
            .flex_1()
            .h_full()
            .min_w(px(0.0))
            .when(
                !self.tabs.is_empty() || self.preview.is_some() || self.term.is_some(),
                |p| p.child(self.tab_strip(cx)),
            )
            // A web tab has its own toolbar in place of the top bar.
            .when(!in_tab, |p| p.child(self.top_bar(cx)))
            .when(!in_tab, |p| p.child(self.limits.clone()))
            .child(self.restore.clone())
            .child(main);
        let hints = self.page == Page::Board && !in_tab;
        let lights = Sidebar::service_lights(&self.sidebar, cx);
        let status = crate::board::status_bar(self.board.read(cx), hints, lights, cx);
        crate::telemetry::panels(
            cx,
            &[
                ("detail", self.detail.is_some() || board_detail),
                ("chat", self.chat_open),
                ("feed", self.feed_open),
                ("sidebar", !layout.sidebar.collapsed),
                ("tab", self.active_tab.is_some()),
                ("preview", self.preview.is_some()),
                ("leader", self.leader.is_some()),
            ],
        );
        let theme = cx.theme();
        let root = root.bg(theme.background).text_color(theme.foreground);
        // The status bar spans the window under the sidebar and the side panels.
        v_flex()
            .relative()
            .size_full()
            .child(
                root.flex_1()
                    .min_h_0()
                    .child(self.sidebar.clone())
                    .child(page),
            )
            .child(status)
            .children(modal_el)
            .child(
                div()
                    .absolute()
                    .bottom(px(36.0))
                    .right_4()
                    .child(self.toasts.clone()),
            )
            .children(
                self.leader_menu(cx)
                    .map(|m| div().absolute().bottom(px(36.0)).right_4().child(m)),
            )
            .child(crate::telemetry::mouse_layer())
    }
}

/// The notification tab a sidebar-button action opens.
fn feed_group(action: &dyn gpui::Action) -> Option<pabrica_core::NotifyGroup> {
    use pabrica_core::NotifyGroup::*;
    let a = action.as_any();
    [
        (a.is::<OpenMentions>(), Mentions),
        (a.is::<OpenWaiting>(), WaitingOnMe),
        (a.is::<OpenPrFeed>(), Prs),
        (a.is::<OpenOtherFeed>(), Other),
    ]
    .into_iter()
    .find_map(|(hit, g)| hit.then_some(g))
}

#[cfg(test)]
mod tests {
    use pabrica_core::{RowId, TodoId};

    use super::*;

    fn row(id: &str) -> Route {
        Route::Entity(EntityRef::Row(RowId::from(id)))
    }

    #[test]
    fn pr_urls_become_pr_refs_and_the_first_entity_is_the_focus() {
        let pr = pr_from_url("https://github.com/o/r/pull/482/files?w=1").unwrap();
        assert_eq!(
            (pr.provider.0.as_str(), pr.repo.as_str(), pr.number),
            ("github:github.com", "o/r", 482)
        );
        assert!(pr_from_url("https://github.com/o/r/issues/3").is_none());
        let mut ctx = ScreenContext::page_only(Page::Board);
        add_focus(
            &mut ctx,
            vec![EntityRef::Pr(pr.clone()), EntityRef::Row(RowId::from("r1"))],
        );
        assert_eq!(ctx.focus, Some(EntityRef::Pr(pr)));
        assert_eq!(ctx.selection.len(), 1);
        assert!(
            ctx.summary.contains("Looking at Pull request"),
            "{}",
            ctx.summary
        );
    }

    #[test]
    fn back_and_forward_walk_the_stack() {
        let mut nav = NavStack::default();
        nav.push(Route::Board);
        nav.push(row("r1"));
        nav.push(Route::Todo);
        assert_eq!(nav.back(), Some(&row("r1")));
        assert_eq!(nav.back(), Some(&Route::Board));
        assert_eq!(nav.back(), None);
        assert_eq!(nav.forward(), Some(&row("r1")));
        // Opening something new from the middle drops the forward entries.
        nav.push(Route::History);
        assert_eq!(nav.forward(), None);
        assert_eq!(nav.back(), Some(&row("r1")));
        assert_eq!(nav.back(), Some(&Route::Board));
    }

    #[test]
    fn repeated_route_is_not_pushed_twice() {
        let mut nav = NavStack::default();
        nav.push(Route::Board);
        nav.push(Route::Board);
        assert_eq!(nav.back(), None);
    }

    #[test]
    fn routes_pick_their_page() {
        for v in [None, Some(pabrica_core::DevopsView::Pagerduty)] {
            assert_eq!(page_of(&Route::Devops(v)), Page::Devops);
        }
        assert_eq!(
            page_of(&Route::Settings(Some("agents".into()))),
            Page::Settings
        );
        assert_eq!(
            page_of(&Route::Entity(EntityRef::Todo(TodoId::from("t1")))),
            Page::Todo
        );
        assert_eq!(page_of(&row("r1")), Page::Board);
    }

    #[test]
    fn opening_a_right_panel_closes_the_other_two() {
        let others: Vec<_> = RightPanel::Chat.others().collect();
        assert_eq!(others, [RightPanel::Detail, RightPanel::Feed]);
        assert!(RightPanel::ALL.iter().all(|p| p.others().count() == 2));
    }

    #[test]
    fn side_panels_overlay_rather_than_squeeze_the_board() {
        // 1400 px window, sidebar open: 1148 px for the page and panels.
        let avail = 1148.0;
        assert_eq!(docked(avail, 0.0, &[420.0]), [true], "chat alone docks");
        assert_eq!(
            docked(avail, DETAIL_MIN_W, &[420.0]),
            [false],
            "chat overlays the detail pane"
        );
        assert_eq!(docked(avail, 0.0, &[380.0, 420.0]), [true, false]);
        // On a wide screen both fit beside a detail pane and the board keeps its minimum.
        assert_eq!(docked(2400.0, DETAIL_MIN_W, &[380.0, 420.0]), [true, true]);
    }

    #[test]
    fn closing_a_web_tab_picks_the_next_like_a_browser() {
        // Closing the shown tab shows its right neighbour, or the left one at the end.
        assert_eq!(after_close(Some(1), 1, 2), Some(1));
        assert_eq!(after_close(Some(2), 2, 2), Some(1));
        // Closing the last tab shows the app.
        assert_eq!(after_close(Some(0), 0, 0), None);
        // Closing another tab keeps the shown one.
        assert_eq!(after_close(Some(2), 0, 2), Some(1));
        assert_eq!(after_close(Some(0), 1, 1), Some(0));
        assert_eq!(after_close(None, 0, 1), None);
    }

    #[test]
    fn ctrl_tab_steps_through_the_app_and_its_tabs_and_wraps() {
        // Slots: the app (None), then tabs 0 and 1.
        assert_eq!(step_slot(0, 3, true), Some(0));
        assert_eq!(step_slot(2, 3, true), None);
        assert_eq!(step_slot(0, 3, false), Some(1));
        assert_eq!(step_slot(0, 1, true), None);
    }

    #[test]
    fn pane_moves_stop_at_the_ends_and_cycle_wraps() {
        use Pane::*;
        assert_eq!(pane_move(Page, PaneStep::Left, true), Sidebar);
        assert_eq!(pane_move(Sidebar, PaneStep::Left, true), Sidebar);
        assert_eq!(pane_move(Page, PaneStep::Right, true), Right);
        assert_eq!(pane_move(Page, PaneStep::Right, false), Page);
        assert_eq!(pane_move(Right, PaneStep::Next, true), Sidebar);
        assert_eq!(pane_move(Sidebar, PaneStep::Prev, false), Page);
        assert_eq!(pane_move(Sidebar, PaneStep::Next, false), Page);
    }

    #[test]
    fn starts_minimised_only_from_the_login_entry_with_the_switch_on() {
        let on = serde_json::json!({ "app": { "start_minimised": true } });
        let args = |a: &[&str]| {
            a.iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
                .into_iter()
        };
        assert!(start_minimised(&on, args(&["pabrica", AT_LOGIN])));
        assert!(!start_minimised(&on, args(&["pabrica"])));
        let off = serde_json::json!({ "app": { "start_minimised": false } });
        assert!(!start_minimised(&off, args(&["pabrica", AT_LOGIN])));
    }

    #[test]
    fn start_page_reads_app_default_page() {
        let cfg = |v: &str| serde_json::json!({ "app": { "default_page": v } });
        assert_eq!(start_page(&cfg("todo")), Page::Todo);
        assert_eq!(start_page(&cfg("board")), Page::Board);
        assert_eq!(start_page(&cfg("nonsense")), Page::Board);
        assert_eq!(start_page(&serde_json::json!({})), Page::Board);
    }

    #[test]
    fn screen_context_names_the_open_item() {
        let e = EntityRef::Row(RowId::from("r1"));
        let ctx = screen_context(Page::Board, Some(&e));
        assert_eq!(ctx.focus, Some(e));
        assert_eq!(ctx.summary, "Board, Row r1");
        assert_eq!(screen_context(Page::Todo, None).summary, "Todo");
    }
}

#[cfg(test)]
#[path = "keyboard_tests.rs"]
mod keyboard_tests;
