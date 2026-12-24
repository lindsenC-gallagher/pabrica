//! App tabs: web pages, Files, the pod pane, sign-in terminals and previews.

use gpui::prelude::FluentBuilder as _;

use gpui::{
    AppContext, Context, Entity, Focusable, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use gpui_component::{
    ActiveTheme, Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    h_flex,
    notification::Notification,
    tooltip::Tooltip,
};
use pabrica_core::{Command, EntityRef, Route, RowId};

use crate::detail::files::FilesView;
use crate::detail::{DetailEvent, DetailPane, SessionTabs};
use crate::middle_click::middle_click;
use crate::webview::review::ShowThread;
use crate::webview::{CloseTab, NewTab, WebPane};

use super::*;

impl Workspace {
    /// Shows `url` in a web view tab, switching to its tab if one has it open already.
    /// Opens the browser instead if the web view cannot start.
    pub(super) fn open_web(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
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
        let thread = cx.subscribe_in(&pane, window, |ws, pane, ev: &ShowThread, window, cx| {
            ws.show_thread(pane, ev.0, window, cx)
        });
        let sub = Subscription::join(sub, thread);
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
    pub(super) fn open_files(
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

    /// A tab a page asked for; capped so a page cannot flood the window.
    pub(super) fn open_page_tab(
        &mut self,
        url: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !crate::webview::policy(cx).opens_here(&url) {
            return crate::webview::open_external(&url, cx);
        }
        const MAX_TABS: usize = 20;
        struct TooManyTabs;
        let mut web = self.tabs.iter().filter_map(|t| t.web());
        let open = web.clone().count();
        if open >= MAX_TABS && !web.any(|p| p.read(cx).url() == url) {
            crate::telemetry::error(cx, "web.too_many_tabs", &url);
            // One id, so a page that asks again and again shows one message.
            let say = Notification::warning(format!(
                "{MAX_TABS} web tabs are open. Close one to open this link."
            ));
            return window.push_notification(say.id::<TooManyTabs>(), cx);
        }
        self.open_web(url, window, cx);
    }

    /// Shows a pinned page in place of the page, with no tab. Its pane stays loaded when you leave.
    pub(super) fn open_pin(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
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
                let thread =
                    cx.subscribe_in(&pane, window, |ws, pane, ev: &ShowThread, window, cx| {
                        ws.show_thread(pane, ev.0, window, cx)
                    });
                self.pinned.push((pane, Subscription::join(sub, thread)));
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
    pub(super) fn open_preview(
        &mut self,
        e: EntityRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = detail_target(Some(&e)) else {
            return self.go(Route::Entity(e), window, cx);
        };
        if let EntityRef::Task(task) = &e
            && self.show_session_of(task, window, cx)
        {
            return;
        }
        self.call(Command::HistoryRecord { target: e.clone() }, cx);
        // One temp tab at a time: the preview replaces a terminal tab.
        self.leave_term(cx);
        let pane = cx.new(|cx| {
            let mut p = DetailPane::new(self.engine.clone(), target, cx);
            p.fill = true;
            p
        });
        let sub = cx.subscribe_in(&pane, window, |ws, _, ev: &DetailEvent, window, cx| {
            if ws.leads_elsewhere(ev, window, cx) {
                return;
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

    /// The web tab, pinned page or PRs page on show, if any.
    pub(super) fn shown_web(&self, cx: &gpui::App) -> Option<Entity<WebPane>> {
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
        let prs =
            (self.page == Page::Prs && self.active_tab.is_none() && self.active_pin.is_none())
                .then(|| self.prs.read(cx).pane())
                .flatten();
        tab.or(pin).or(prs).cloned()
    }

    /// Whether chat and notifications dock beside a web page whatever their pin says.
    pub(super) fn panels_dock_by_web(&self, cx: &gpui::App) -> bool {
        // On the PRs page an open detail pane shares the side, as on the other pages.
        let tab = self.active_tab.is_some() || self.active_pin.is_some();
        self.shown_web(cx).is_some() && (tab || self.detail.is_none())
    }

    /// An app action from a web page's toolbar, or its key pressed in the page (`in_page`).
    pub(super) fn run_from_page(
        &mut self,
        name: &'static str,
        in_page: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A click shows or hides the PR pane; its key also moves the keys into an open one.
        if !in_page && name == gpui::Action::name(&crate::keymap::TogglePrPane) {
            let open = self.pr_beside(cx).is_some();
            crate::telemetry::action(cx, &crate::keymap::TogglePrPane, "click");
            return self.show_pr_pane(!open, window, cx);
        }
        self.run_named(name, window, cx);
        // The key closed the panel: the page it was pressed in keeps the keys.
        let taken = (self.right_focus(cx)).is_some_and(|f| f.contains_focused(window, cx));
        if in_page
            && !taken
            && let Some(p) = self.shown_web(cx)
        {
            p.read(cx).focus_page();
        }
    }

    /// Ctrl+Tab: the next of the app and its web tabs, wrapping round.
    pub(super) fn step_tab(&mut self, forward: bool, cx: &mut Context<Self>) {
        let at = self.active_tab.map_or(0, |i| i + 1);
        self.switch_tab(step_slot(at, self.tabs.len() + 1, forward), cx);
    }

    /// Ctrl+W: closes the tab on show; the app itself never closes.
    pub(super) fn close_shown_tab(&mut self, cx: &mut Context<Self>) {
        if self.preview.is_some() {
            self.close_preview(cx);
        } else if self.term_active {
            self.close_term(cx);
        } else if let Some(i) = self.active_tab {
            self.close_tab(i, cx);
        }
    }

    pub(super) fn close_preview(&mut self, cx: &mut Context<Self>) {
        self.preview = None;
        cx.notify();
    }

    /// Shows tab `i`, or the app for `None`; a temporary tab closes as you leave it.
    pub(super) fn switch_tab(&mut self, i: Option<usize>, cx: &mut Context<Self>) {
        self.preview = None;
        self.active_pin = None;
        self.active_tab = i;
        self.leave_term(cx);
        cx.notify();
    }

    /// A terminal tab running PowerShell with `aws sso login --profile <profile>` typed, so Enter
    /// signs in. Replaces any terminal tab already open.
    pub(super) fn open_sign_in(
        &mut self,
        profile: &str,
        dir: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::terminal::{TerminalEvent, TerminalView};
        let engine = self.engine.clone();
        window_state::note_sign_in(profile, dir.clone(), cx);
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
    pub(super) fn leave_term(&mut self, cx: &mut Context<Self>) {
        self.term_active = false;
        if self.term.take().is_some() {
            self.devops.update(cx, |d, cx| d.retry(cx));
        }
    }

    pub(super) fn close_term(&mut self, cx: &mut Context<Self>) {
        self.leave_term(cx);
        cx.notify();
    }

    /// The DevOps pod pane in an app tab; one at a time.
    pub(super) fn open_pod_tab(&mut self, cx: &mut Context<Self>) {
        let i = match self.tabs.iter().position(|t| matches!(t, Tab::Pod(_))) {
            Some(i) => i,
            None => {
                let page = self.devops.clone();
                self.tabs
                    .push(Tab::Pod(cx.new(|cx| crate::devops::PodTab::new(page, cx))));
                self.tabs.len() - 1
            }
        };
        self.switch_tab(Some(i), cx);
    }

    /// A tab for a session you had taken over before a restart. Claude waits until you show it,
    /// so ten sessions do not start ten processes.
    pub(super) fn add_session_tab(
        &mut self,
        task: pabrica_core::TaskId,
        session: pabrica_core::SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = DetailTarget::Task(task);
        let pane = cx.new(|cx| DetailPane::new(self.engine.clone(), target, cx));
        self.session_tab(pane, session, window, cx);
    }

    fn session_tab(
        &mut self,
        pane: Entity<DetailPane>,
        session: pabrica_core::SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        pane.update(cx, |p, cx| {
            p.fill = true;
            // Another target here would close the terminal, which hands the session back.
            p.links_out = true;
            p.away = false;
            cx.notify();
        });
        let sub = cx.subscribe_in(&pane, window, |ws, pane, ev: &DetailEvent, window, cx| {
            if ws.leads_elsewhere(ev, window, cx) {
                return;
            }
            let at = (ws.tabs.iter())
                .position(|t| matches!(t, Tab::Session { pane: p, .. } if p == pane));
            if let (DetailEvent::Close, Some(i)) = (ev, at) {
                ws.close_tab(i, cx);
            }
            ws.focus_page(window, cx);
        });
        // The strip shows the task's title, which loads after the tab opens.
        let titled = cx.observe(&pane, |_, _, cx| cx.notify());
        self.tabs.push(Tab::Session {
            pane,
            session,
            _sub: Subscription::join(sub, titled),
        });
        cx.notify();
    }

    /// A pane asked for something that opens in another place.
    pub(super) fn leads_elsewhere(
        &mut self,
        ev: &DetailEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match ev {
            DetailEvent::OpenFiles { row, title } => {
                self.open_files(row.clone(), title.clone(), window, cx)
            }
            DetailEvent::Open(t) => self.go(Route::Entity(t.entity()), window, cx),
            DetailEvent::ShowSession(task) => {
                self.show_session_of(task, window, cx);
            }
            DetailEvent::Close | DetailEvent::FocusBoard => return false,
        }
        true
    }

    /// The panes on this screen that are not in a session tab.
    fn panes(&self, cx: &gpui::App) -> Vec<Entity<DetailPane>> {
        let board = self.board.read(cx).detail_pane();
        let mut all: Vec<_> = board.into_iter().collect();
        all.extend(self.detail.iter().map(|d| d.0.clone()));
        all.extend(self.preview.iter().map(|p| p.pane.clone()));
        all.extend(self.pr_panes.iter().map(|p| p.pane.clone()));
        all
    }

    /// After each frame: my Claude in a pane that is no longer on the screen goes on in a tab.
    pub(super) fn keep_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panes = self.panes(cx);
        for p in &panes {
            if !self.with_claude.contains(p) && p.read(cx).claude(cx).is_some() {
                self.with_claude.push(p.clone());
            }
        }
        for pane in std::mem::take(&mut self.with_claude) {
            let Some(session) = pane.read(cx).claude(cx) else {
                continue;
            };
            if panes.contains(&pane) {
                self.with_claude.push(pane);
                continue;
            }
            self.move_to_tab(&pane, session, window, cx);
            struct Moved;
            let on = pane.read(cx).task_and_row().map(|(t, _)| t.short_ref());
            let say = Notification::info(format!(
                "Your Claude session on {} goes on in a tab of its own. Ctrl+Tab goes to it. Hand back there gives it to the agent.",
                on.unwrap_or_else(|| "this task".into())
            ));
            window.push_notification(say.id::<Moved>(), cx);
        }
        let mine = |t: &Tab| match t {
            Tab::Session { pane, .. } => match pane.read(cx).target() {
                DetailTarget::Task(t) => Some(t.clone()),
                _ => None,
            },
            _ => None,
        };
        let tasks: Vec<_> = self.tabs.iter().filter_map(mine).collect();
        if cx.default_global::<SessionTabs>().0 != tasks {
            cx.set_global(SessionTabs(tasks));
            cx.notify();
        }
    }

    fn move_to_tab(
        &mut self,
        pane: &Entity<DetailPane>,
        session: pabrica_core::SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let had_keys = pane.focus_handle(cx).contains_focused(window, cx)
            || session_focus(pane.read(cx), cx).is_focused(window);
        self.with_claude.retain(|p| p != pane);
        self.aside.retain(|(p, _)| p != pane);
        self.detail.take_if(|d| d.0 == *pane);
        self.preview.take_if(|p| p.pane == *pane);
        self.board.update(cx, |b, cx| b.give_away(pane, cx));
        self.session_tab(pane.clone(), session, window, cx);
        if had_keys {
            self.focus_page(window, cx);
        }
    }

    /// Goes to the tab with my session of `task`. One in a pane gets its tab first.
    pub(super) fn show_session_of(
        &mut self,
        task: &pabrica_core::TaskId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let on = DetailTarget::Task(task.clone());
        let here = self.with_claude.iter().find(|p| *p.read(cx).target() == on);
        if let Some(pane) = here.cloned()
            && let Some(session) = pane.read(cx).claude(cx)
        {
            self.move_to_tab(&pane, session, window, cx);
        }
        let at = self
            .tabs
            .iter()
            .position(|t| matches!(t, Tab::Session { pane, .. } if *pane.read(cx).target() == on));
        if at.is_some() {
            self.switch_tab(at, cx);
        }
        at.is_some()
    }

    /// The session tab in front starts Claude if the session is still mine, and takes the keys.
    /// With none in front, a hidden terminal gives the keys back, else it would take your typing.
    pub(super) fn show_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self.active_tab.and_then(|i| self.tabs.get(i));
        let Some(Tab::Session { pane, session, .. }) = tab else {
            let hidden = self.tabs.iter().any(|t| match t {
                Tab::Session { pane, .. } => {
                    pane.focus_handle(cx).contains_focused(window, cx)
                        || session_focus(pane.read(cx), cx).is_focused(window)
                }
                _ => false,
            });
            if hidden {
                self.focus_page(window, cx);
            }
            return;
        };
        let focus = session_focus(pane.read(cx), cx);
        window.focus(&focus, cx);
        let DetailTarget::Task(task) = pane.read(cx).target().clone() else {
            return;
        };
        if pane.read(cx).terminal().is_some() {
            return;
        }
        let (engine, id) = (self.engine.clone(), session.clone());
        let shown = pane.entity_id();
        cx.spawn_in(window, async move |ws, cx| {
            let now = engine.call(Command::TaskGet { id: task }).await;
            let _ = ws.update_in(cx, |ws, window, cx| {
                let tab = ws.active_tab.and_then(|i| ws.tabs.get(i));
                let Some(Tab::Session { pane, .. }) = tab else {
                    return;
                };
                if pane.entity_id() != shown || pane.read(cx).terminal().is_some() {
                    return;
                }
                pane.clone().update(cx, |p, cx| match not_mine(now, &id) {
                    Some(why) => p.not_taken_over(&why, cx),
                    None => p.take_over_session(id, window, cx),
                });
            });
        })
        .detach();
    }

    pub(super) fn close_tab(&mut self, i: usize, cx: &mut Context<Self>) {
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
            // Dropping its pane closes the terminal, which hands the session back.
            Tab::Files { .. } | Tab::Session { .. } => {}
        }
        self.active_tab = after_close(self.active_tab, i, self.tabs.len());
        cx.notify();
    }

    /// The tab strip: the app first, then one tab per web page, then any temporary tab.
    pub(super) fn tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let tab = |id: gpui::ElementId, label: gpui::AnyElement, active: bool| {
            let name = id.to_string();
            h_flex()
                .id(id)
                .debug_selector(move || name)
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
            .drag_over::<crate::devops::DragPod>(|s, _, _, cx| {
                s.bg(cx.theme().primary.opacity(0.2))
            })
            .on_drop(cx.listener(|ws, _: &crate::devops::DragPod, _, cx| {
                ws.devops
                    .update(cx, |d, cx| d.dock_pod(crate::devops::PodSpot::Tab, cx))
            }))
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
                        // A light backing in dark themes, so a black favicon such as GitHub's shows.
                        Some(image) if theme.mode.is_dark() => div()
                            .p(px(1.0))
                            .rounded(px(3.0))
                            .bg(gpui::white().opacity(0.85))
                            .child(gpui::img(image).size(px(14.0)))
                            .into_any_element(),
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
                Tab::Session { pane, .. } => (
                    session_title(pane.read(cx)),
                    Icon::new(IconName::SquareTerminal)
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
                .on_aux_click(middle_click(
                    cx.listener(move |ws, _, _, cx| ws.close_tab(i, cx)),
                ))
                .child(
                    Button::new(("tab-close", i))
                        .icon(IconName::Close)
                        .tooltip(close_tip(cx))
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
                .on_aux_click(middle_click(cx.listener(|ws, _, _, cx| ws.close_term(cx))))
                .child(
                    Button::new("tab-term-close")
                        .icon(IconName::Close)
                        .tooltip(close_tip(cx))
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
                .on_aux_click(middle_click(
                    cx.listener(|ws, _, _, cx| ws.close_preview(cx)),
                ))
                .child(
                    Button::new("tab-preview-close")
                        .icon(IconName::Close)
                        .tooltip(close_tip(cx))
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(|ws, _, _, cx| ws.close_preview(cx))),
                ),
            );
        }
        strip
    }
}

/// `T9 Fix · Login fails`, as many tasks are called "Review"; "Task" until it has loaded.
pub(super) fn session_title(pane: &DetailPane) -> String {
    let Some((task, row)) = pane.task_and_row() else {
        return "Task".into();
    };
    format!("{} {} · {}", task.short_ref(), task.title, row.title)
}

/// Why session `id` must not open in a terminal again: an agent, or nobody, has the task now.
fn not_mine(
    task: Result<pabrica_core::Reply, pabrica_core::EngineError>,
    id: &pabrica_core::SessionId,
) -> Option<String> {
    let t = match task {
        Ok(pabrica_core::Reply::Task(t)) => t,
        Ok(_) => return Some("The task could not be read".into()),
        Err(e) => return Some(e.message),
    };
    if !t.view.task.is_open() {
        return Some("This task is closed, so its session was not opened".into());
    }
    let mine = (t.session.iter())
        .any(|s| s.id == *id && s.state == pabrica_core::SessionState::Interactive);
    (!mine).then(|| "This session was handed back, so it was not opened again".into())
}

/// What takes the keys in a session tab: its terminal, or the pane once you handed it back.
pub(super) fn session_focus(pane: &DetailPane, cx: &gpui::App) -> gpui::FocusHandle {
    match pane.terminal() {
        Some(t) => t.focus_handle(cx),
        None => pane.focus_handle(cx),
    }
}

/// `Close  Ctrl+W`: the key closes the tab in front.
fn close_tip(cx: &gpui::App) -> String {
    let keys = crate::keymap::ActiveKeys::get(cx).label(&crate::keymap::CloseAppTab);
    format!("Close  {}", keys.unwrap_or_default())
}
