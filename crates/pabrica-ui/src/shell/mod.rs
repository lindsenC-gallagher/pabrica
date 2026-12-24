//! The app shell: sidebar, top bar, current page, overlays and the chat slot. Owned by S10.
//!
//! The shell is the one place that routes: every page change, entity open, palette choice and
//! shortcut ends in `Workspace::go` or `Workspace::run_action`.

use std::rc::Rc;

use gpui::{
    AppContext, Context, Entity, FocusHandle, Focusable, ParentElement, Styled, Subscription, Task,
    Window, px,
};
use gpui_component::{ActiveTheme, WindowExt, v_flex};
use pabrica_core::{
    Command, EngineHandle, EntityRef, Page, Route, RowId, ScreenContext, Topic, Topics,
};

use crate::board::BoardView;
use crate::chat::{ChatPanel, ChatPanelEvent};
use crate::detail::files::FilesView;
use crate::detail::{DetailPane, DetailTarget};
use crate::devops::DevopsPage;
use crate::history::{HistoryPage, OpenEntity};
use crate::keymap::{AskClaude, OpenPalette};
use crate::leader::{self};
use crate::palette::{Palette, PaletteEvent, Run, kind_label};
use crate::panel::{self, Side};
use crate::settings::SettingsPage;
use crate::sidebar::{Sidebar, SidebarEvent};
use crate::toast::{Feed, FeedEvent, ToastStack};
use crate::todo::TodoPage;
use crate::webview::WebPane;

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
        Route::Rest => Page::Rest,
        Route::Logs => Page::Logs,
        Route::Timesheet => Page::Timesheet,
        Route::Prs => Page::Prs,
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
    /// A session I have. One from before the last restart starts Claude when the tab is first shown.
    Session {
        pane: Entity<DetailPane>,
        session: pabrica_core::SessionId,
        _sub: Subscription,
    },
}

impl Tab {
    fn web(&self) -> Option<&Entity<WebPane>> {
        match self {
            Tab::Web(p, _) => Some(p),
            Tab::Files { .. } | Tab::Pod(_) | Tab::Session { .. } => None,
        }
    }
}

struct Preview {
    pane: Entity<DetailPane>,
    _sub: Subscription,
}

pub struct Workspace {
    engine: EngineHandle,
    asked: panels::Questions,
    page: Page,
    open: Option<EntityRef>,
    nav: NavStack,
    sidebar: Entity<Sidebar>,
    board: Entity<BoardView>,
    todo: Entity<TodoPage>,
    history: Entity<HistoryPage>,
    devops: Entity<DevopsPage>,
    rest: Entity<crate::rest::RestPage>,
    logs: Entity<crate::logs::LogsPage>,
    timesheet: Entity<crate::timesheet::TimesheetPage>,
    /// GitHub's PR inbox; its web view is made on the first visit and kept.
    prs: Entity<crate::prs::PrsPage>,
    settings: Entity<SettingsPage>,
    /// Detail of the entity opened from search, history or a toast.
    detail: Option<(Entity<DetailPane>, Subscription)>,
    /// Panes on this screen where my Claude runs. Kept, so that no way to close a pane ends it.
    with_claude: Vec<Entity<DetailPane>>,
    /// Panes with text half typed, closed by the chat or the notifications.
    aside: Vec<(Entity<DetailPane>, Subscription)>,
    /// The chat or the notifications were open in the last frame.
    had_panel: bool,
    /// Web view tabs, like a browser's; hidden ones stay loaded.
    tabs: Vec<Tab>,
    strip: crate::tab_strip::Strip,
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
    /// The session tab in front, so it takes the keys once as it comes forward.
    session_shown: Option<gpui::EntityId>,
    /// Our panes for the PRs open in web tabs.
    pr_panes: Vec<pr_beside::PrBeside>,
    /// You closed the PR pane, so it does not open by itself.
    pr_pane_closed: bool,
    chat_panel: Entity<ChatPanel>,
    /// Microphone mode: hold Space to ask Claude out loud.
    voice: Entity<crate::voice::Voice>,
    palette: Entity<Palette>,
    feed: Entity<Feed>,
    toasts: Entity<ToastStack>,
    limits: Entity<crate::limits::LimitsBanner>,
    restore: Entity<crate::restore::RestoreBanner>,
    stray: Entity<crate::stray::StrayBar>,
    feed_open: bool,
    chat_open: bool,
    /// The open leader menu (vim style): its title and entries.
    leader: Option<(&'static str, &'static [leader::Entry])>,
    /// The Space menu took the keys from a web page, which gets them back.
    page_lent: bool,
    /// Going to the collapsed sidebar opened it, so leaving it collapses it.
    sidebar_peek: std::cell::Cell<bool>,
    /// What `app.screen` last heard, so a board redraw does not send it again.
    reported: Option<ScreenContext>,
    _report: Task<()>,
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
        cx.observe_global::<crate::unsaved::Unsaved>(|ws, cx| ws.report_screen(cx))
            .detach();
        // Before the windows go: a terminal that closes later would give its session away.
        cx.on_app_quit(|ws, _| {
            ws.engine.stopping();
            async {}
        })
        .detach();
        let board = cx.new(|cx| BoardView::new(engine.clone(), cx));
        let sidebar = cx.new(|cx| Sidebar::new(engine.clone(), cx));
        crate::detail::files::bind(cx);
        crate::lightbox::bind(cx);
        let palette = cx.new(|cx| Palette::new(engine.clone(), window, cx));
        let feed = cx.new(|cx| Feed::new(engine.clone(), window, cx));
        let toasts = {
            let this = cx.entity().downgrade();
            let open: crate::toast::OpenFn = Rc::new(move |e, window, cx| {
                let _ = this.update(cx, |ws, cx| ws.open_preview(e, window, cx));
            });
            let this = cx.entity().downgrade();
            let feed: crate::toast::FeedFn = Rc::new(move |window, cx| {
                let _ = this.update(cx, |ws, cx| {
                    if !ws.feed_open {
                        ws.open_feed(None, window, cx);
                    }
                    ws.feed.update(cx, |f, cx| f.show_all(window, cx));
                });
            });
            cx.new(|_| ToastStack::new(engine.clone(), open, feed))
        };
        let todo = cx.new(|cx| TodoPage::new(engine.clone(), window, cx));
        let history = cx.new(|cx| HistoryPage::new(engine.clone(), window, cx));
        let devops = cx.new(|cx| DevopsPage::new(engine.clone(), window, cx));
        let rest = cx.new(|cx| {
            let dir = pabrica_config::Paths::from_system().rest_dir();
            crate::rest::RestPage::new(engine.clone(), dir, window, cx)
        });
        let logs = cx.new(|cx| crate::logs::LogsPage::new(engine.clone(), window, cx));
        let timesheet = cx.new(|cx| {
            let dir = pabrica_config::Paths::from_system()
                .config_dir
                .join("timesheet");
            crate::timesheet::TimesheetPage::new(dir, window, cx)
        });
        let prs = cx.new(crate::prs::PrsPage::new);
        let settings = cx.new(|cx| SettingsPage::new(engine.clone(), window, cx));
        let chat_panel = cx.new(|cx| ChatPanel::new(engine.clone(), window, cx));
        let voice = crate::voice::Voice::install(engine.clone(), cx);
        crate::undo::UndoList::install(engine.clone(), cx);
        let limits = cx.new(|cx| crate::limits::LimitsBanner::new(engine.clone(), cx));
        let restore = cx.new(|cx| crate::restore::RestoreBanner::new(engine.clone(), cx));
        let stray = cx.new(crate::stray::StrayBar::new);
        let mut subs = vec![
            cx.subscribe_in(
                &prs,
                window,
                |ws, _, ev: &crate::webview::NewTab, window, cx| {
                    ws.open_page_tab(ev.0.clone(), window, cx)
                },
            ),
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
            cx.subscribe_in(
                &board,
                window,
                |this, _, ev: &crate::board::ShowSession, window, cx| {
                    this.show_session_of(&ev.0, window, cx);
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
                    crate::devops::DevopsEvent::Chat(id) => {
                        this.open_chat(window, cx);
                        let id = id.clone();
                        this.chat_panel.update(cx, |c, cx| c.open_chat(id, cx));
                    }
                    crate::devops::DevopsEvent::Runbook(id) => this.show_runbook(id, window, cx),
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
                // Push-to-talk sees Space first: a hold talks, a tap stays a tap (the leader in vim style).
                let typing = ev
                    .context_stack
                    .iter()
                    .any(|c| c.contains("Input") || c.contains("Terminal"));
                let taken = this
                    .update(cx, |ws, cx| {
                        let ptt = ws
                            .voice
                            .update(cx, |v, cx| v.key_down(&ev.keystroke, typing, cx));
                        matches!(
                            ptt,
                            pabrica_voice::Ptt::Swallow | pabrica_voice::Ptt::Cancel
                        ) || ws.leader_key(&ev.keystroke, window, cx)
                    })
                    .unwrap_or(false);
                if taken {
                    cx.stop_propagation();
                }
            })
        };
        subs.push(leader_keys);
        // Space's key-up never comes once the window loses focus.
        subs.push(cx.observe_window_activation(window, |ws, window, cx| {
            if !window.is_window_active() {
                ws.voice.update(cx, |v, cx| v.cancel(cx));
            }
        }));
        subs.push(cx.subscribe_in(
            &voice,
            window,
            |ws, _, ev: &crate::voice::VoiceEvent, window, cx| match ev {
                crate::voice::VoiceEvent::Listening => {
                    ws.leader = None;
                    cx.notify();
                }
                crate::voice::VoiceEvent::Ask(text) => {
                    ws.open_chat(window, cx);
                    let text = text.clone();
                    ws.chat_panel.update(cx, |c, cx| c.ask_spoken(text, cx));
                    // The panel, not its text box, keeps the keys, so the next hold talks again.
                    let focus = ws.chat_panel.focus_handle(cx);
                    window.focus(&focus, cx);
                }
            },
        ));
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
        // What had the keys is no longer drawn, such as the board under a new tab: no key works then.
        cx.on_focus_lost(window, |ws, window, cx| {
            if !ws.terminal_has_keys(window, cx) {
                ws.focus_page(window, cx);
            }
        })
        .detach();
        let mut ws = Self {
            engine,
            asked: Default::default(),
            page: Page::Board,
            open: None,
            nav: NavStack::default(),
            sidebar,
            board,
            todo,
            history,
            devops,
            rest,
            logs,
            timesheet,
            prs,
            settings,
            detail: None,
            tabs: Vec::new(),
            strip: Default::default(),
            term: None,
            term_active: false,
            active_tab: None,
            pinned: Vec::new(),
            active_pin: None,
            preview: None,
            session_shown: None,
            pr_panes: Vec::new(),
            pr_pane_closed: false,
            chat_panel,
            voice,
            palette,
            feed,
            toasts,
            limits,
            restore,
            stray,
            feed_open: false,
            chat_open: false,
            with_claude: Vec::new(),
            aside: Vec::new(),
            had_panel: false,
            leader: None,
            page_lent: false,
            sidebar_peek: Default::default(),
            reported: None,
            _report: Task::ready(()),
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
        let (this, handle) = (cx.entity().downgrade(), window.window_handle());
        crate::webview::set_runner(
            move |name, in_page, cx| {
                let this = this.clone();
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        this.update(cx, |ws, cx| ws.run_from_page(name, in_page, window, cx))
                    });
                });
            },
            cx,
        );
        let this = cx.entity().downgrade();
        ws.chat_panel.update(cx, |c, _| {
            c.fresh = Some(std::rc::Rc::new(move |cx| {
                Some(this.upgrade()?.read(cx).screen(cx))
            }));
        });
        ws.load_config(true, window, cx);
        ws.toasts.update(cx, |t, cx| t.restore(cx));
        ws.start_window_state(window, cx);
        ws.follow_size(window, cx);
        ws.load_theme(cx);
        ws.report_screen(cx);
        #[cfg(all(debug_assertions, feature = "demo"))]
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
                format!(
                    "{} is switched off in Settings → General.",
                    page_of(&route).label()
                ),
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
}

/// A leader entry as the menu shows it; groups start with `+`, as in which-key.
fn leader_label(e: &leader::Entry, menu: &str) -> String {
    if e.is_group() {
        group_label(e.label())
    } else {
        e.label_in(menu).to_owned()
    }
}

fn group_label(name: &str) -> String {
    format!("+{}", name.to_lowercase())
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

/// The width of a panel beside a web page: the page keeps `PAGE_MIN_W` until the panel is at
/// its own minimum.
pub fn beside_web(avail: f32, w: f32) -> f32 {
    w.min(avail - PAGE_MIN_W).max(panel::DETAIL_MIN)
}

fn side_panel(w: f32, cx: &Context<Workspace>) -> gpui::Div {
    let theme = cx.theme();
    use gpui::InteractiveElement as _;
    let el = (v_flex().relative())
        .debug_selector(|| "side-panel".into())
        .child(crate::toast::keep_clear())
        .child(panel::handle(Side::Detail, cx));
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

mod actions;
#[cfg(all(debug_assertions, feature = "demo"))]
mod demo;
mod panels;
mod pr_beside;
mod render;
use render::feed_group;
#[cfg(test)]
mod tab_tests;
mod tabs;
#[cfg(test)]
mod tests;
mod window_state;

#[cfg(test)]
#[path = "../keyboard_tests.rs"]
mod keyboard_tests;
#[cfg(test)]
mod mouse_tests;
#[cfg(test)]
mod narrow_tests;
#[cfg(test)]
mod room_tests;
#[cfg(test)]
mod session_tests;
#[cfg(test)]
mod vim_tests;
#[cfg(test)]
mod web_tests;
