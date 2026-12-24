//! Running actions: pages, the leader menu and moving between panes.

use gpui::prelude::FluentBuilder as _;

use gpui::{
    Action, AppContext, Context, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
    ParentElement, StatefulInteractiveElement as _, Styled, Window, div, px,
};
use gpui_component::{ActiveTheme, h_flex, kbd::Kbd, v_flex};
use pabrica_core::{EntityRef, Page, Route};

use crate::detail::{DetailEvent, DetailPane};
use crate::keymap::{
    self, AskClaude, Dismiss, FocusPaneLeft, FocusPaneNext, FocusPanePrev, FocusPaneRight,
    FocusSidebar, GoBack, GoForward, Leader, NewChat, OpenFeed, OpenPalette, Quit, ShowBoard,
    ShowDevops, ShowHistory, ShowRest, ShowSettings, ShowTimesheet, ShowTodo, ToggleKeyHints,
    ToggleModalDetail, TogglePinDetail, ToggleQueue, ToggleSidebar, ZoomIn, ZoomOut, ZoomReset,
    display_keys,
};
use crate::leader::{self, Step};
use crate::palette::PaletteEvent;
use crate::panel::{self, Side};
use crate::sidebar::{self};

use super::*;

/// What is around the leader menu's entries, from the window's top to its bottom.
const LEADER_ROUND: f32 = 132.0;

impl Workspace {
    pub(super) fn show(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        if let Route::Entity(EntityRef::Task(task)) = &route
            && self.show_session_of(task, window, cx)
        {
            return;
        }
        // Any page change shows the app; the tabs stay open.
        self.active_tab = None;
        self.active_pin = None;
        self.preview = None;
        self.leave_term(cx);
        self.page = page_of(&route);
        let on = self.page == Page::Logs;
        self.logs.update(cx, |l, _| l.shown = on);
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
        if route == Route::Rest {
            self.rest.update(cx, |r, cx| r.reload(window, cx));
        }
        if route == Route::Timesheet {
            self.timesheet.update(cx, |t, cx| t.reload(cx));
        }
        if route == Route::Prs {
            self.prs.update(cx, |p, cx| p.show(window, cx));
        }
        self.detail = detail_target(self.open.as_ref()).map(|target| {
            let pane = cx.new(|cx| DetailPane::new(self.engine.clone(), target, cx));
            let sub = cx.subscribe_in(&pane, window, |this, _, ev: &DetailEvent, window, cx| {
                if this.leads_elsewhere(ev, window, cx) {
                    return;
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
            (_, Page::Rest) => window.focus(&self.rest.focus_handle(cx), cx),
            (_, Page::Logs) => window.focus(&self.logs.focus_handle(cx), cx),
            (_, Page::Timesheet) => window.focus(&self.timesheet.focus_handle(cx), cx),
            (_, Page::Prs) => window.focus(&self.prs.focus_handle(cx), cx),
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
    pub(super) fn run_named(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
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

    /// Big view, wider and narrower are for the REST page's panes while they have the keys.
    fn rest_took(&self, a: &dyn Action, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.page != Page::Rest || !self.rest.read(cx).has_keys(window, cx) {
            return false;
        }
        let is = |b: &dyn Action| a.partial_eq(b);
        let (big, wider, narrower) = (
            is(&ToggleModalDetail),
            is(&keymap::WidenPanel),
            is(&keymap::NarrowPanel),
        );
        self.rest.update(cx, |r, cx| match (big, wider, narrower) {
            (true, ..) => r.toggle_full(window, cx),
            (_, true, _) => r.resize_pane(1.0, window, cx),
            (.., true) => r.resize_pane(-1.0, window, cx),
            _ => false,
        })
    }

    /// Runs a page's own action such as `board::NewRow` on its page, going there first.
    pub(super) fn run_page_action(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The DevOps page is not drawn yet when sent from another page, so it goes by route.
        if let Some(view) = devops_view_of(name) {
            return self.go(Route::Devops(Some(view)), window, cx);
        }
        let home = leader::home(name);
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

    /// The keys are for a terminal on show, also while its pane still loads and does not draw it.
    pub(super) fn terminal_has_keys(&self, window: &Window, cx: &Context<Self>) -> bool {
        let pane = match self.active_tab.and_then(|i| self.tabs.get(i)) {
            Some(super::Tab::Session { pane, .. }) => Some(pane.clone()),
            Some(_) => None,
            None => (self.detail.as_ref().map(|d| d.0.clone()))
                .or_else(|| self.board.read(cx).detail_pane())
                .filter(|_| self.page == Page::Board || self.detail.is_some()),
        };
        pane.is_some_and(|p| p.read(cx).terminal_keyed(window, cx))
    }

    /// Hands focus back to the page on show, so its own keys (the board's hjkl, d d) work again.
    pub(super) fn focus_page(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_peek(window, cx);
        if let Some(super::Tab::Files { view, .. }) = self.active_tab.and_then(|i| self.tabs.get(i))
        {
            let back = self.focus.clone();
            return view.update(cx, |f, cx| f.focus_tree(back, window, cx));
        }
        let focus = match self.active_tab.is_some() || self.preview.is_some() {
            true => self.focus.clone(),
            false => self.page_focus(cx),
        };
        window.focus(&focus, cx)
    }

    pub(super) fn page_focus(&self, cx: &gpui::App) -> gpui::FocusHandle {
        match self.page {
            Page::Board => self.board.focus_handle(cx),
            Page::Todo => self.todo.focus_handle(cx),
            Page::History => self.history.focus_handle(cx),
            Page::Devops => self.devops.focus_handle(cx),
            Page::Rest => self.rest.focus_handle(cx),
            Page::Logs => self.logs.focus_handle(cx),
            Page::Timesheet => self.timesheet.focus_handle(cx),
            Page::Prs => self.prs.focus_handle(cx),
            Page::Settings => self.settings.focus_handle(cx),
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
        } else if is(&ShowRest) {
            self.go(Route::Rest, window, cx);
        } else if is(&crate::keymap::ShowLogs) {
            self.go(Route::Logs, window, cx);
        } else if is(&ShowTimesheet) {
            self.go(Route::Timesheet, window, cx);
        } else if is(&keymap::ShowPrs) {
            self.go(Route::Prs, window, cx);
        } else if is(&ShowSettings) {
            self.go(Route::Settings(None), window, cx);
        } else if let Some(pages) = web_scroll(a) {
            match self.shown_web(cx) {
                Some(p) => {
                    p.read(cx)
                        .run_script(&crate::webview::keys::scroll_script(pages));
                }
                // Off a web tab Ctrl+F and Ctrl+B keep vim's forward and back.
                None if is(&keymap::WebPageUp) => self.run_action(&GoBack, window, cx),
                None if is(&keymap::WebPageDown) => self.run_action(&GoForward, window, cx),
                None => cx.propagate(),
            }
        } else if is(&GoBack)
            && let Some(p) = self.shown_web(cx)
        {
            p.read(cx).back();
        } else if is(&GoForward)
            && let Some(p) = self.shown_web(cx)
        {
            p.read(cx).forward();
        } else if is(&keymap::ReloadPage) {
            if let Some(p) = self.shown_web(cx) {
                p.read(cx).reload();
            }
        } else if is(&keymap::FocusWebPage) {
            match self.shown_web(cx) {
                Some(p) => p.read(cx).focus_page(),
                // `i` means nothing here; let the page have it.
                None => cx.propagate(),
            }
        } else if is(&keymap::ReleaseKeys) {
            self.focus_page(window, cx);
        } else if is(&keymap::OpenPageInBrowser) {
            if let Some(url) = self.shown_web(cx).map(|p| p.read(cx).url().to_owned()) {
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
            self.sidebar_peek.set(false);
            panel::set_sidebar_collapsed(!collapsed, window, cx);
            // Opening it puts you in it; closing it hands focus back to the page.
            if collapsed {
                self.focus_sidebar(window, cx);
            } else {
                self.focus_page(window, cx);
            }
        } else if self.rest_took(a, window, cx) {
            // The Space menu runs it here, past the page's own keys.
        } else if is(&ToggleModalDetail) {
            panel::toggle_modal(window, cx);
        } else if is(&TogglePinDetail) {
            // The feed has a pin of its own.
            match self.feed_open {
                true => panel::toggle_feed_pin(window, cx),
                false => panel::toggle_pin(Side::Detail, window, cx),
            }
        } else if is(&keymap::TogglePinFeed) {
            panel::toggle_feed_pin(window, cx);
            // With the feed closed the change would show nowhere.
            if !self.feed_open {
                self.open_feed(None, window, cx);
            }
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
        } else if let Some(step) = [
            (&keymap::EditorZoomIn as &dyn Action, 1),
            (&keymap::EditorZoomOut, -1),
            (&keymap::EditorZoomReset, 0),
        ]
        .into_iter()
        .find_map(|(z, s)| is(z).then_some(s))
        {
            crate::zoom::step_editor(step, window, cx);
        } else if is(&OpenPalette) {
            self.open_palette(window, cx);
        } else if is(&keymap::SearchKeys) {
            self.search_keys(window, cx);
        } else if is(&keymap::CloseSidePanel) {
            self.close_side_panel(window, cx);
        } else if is(&keymap::TogglePrPane) {
            self.toggle_pr_pane(window, cx);
        } else if is(&keymap::ToggleWebKeys) {
            if let Some(p) = self.shown_web(cx) {
                p.update(cx, |p, cx| p.toggle_keys_menu(cx));
            }
        } else if is(&ToggleKeyHints) {
            self.toggle_key_hints(window, cx);
        } else if is(&AskClaude) {
            self.ask_claude(window, cx);
        } else if is(&keymap::NextAppTab) {
            self.step_tab(true, cx);
            self.focus_page(window, cx);
        } else if is(&keymap::PrevAppTab) {
            self.step_tab(false, cx);
            self.focus_page(window, cx);
        } else if is(&keymap::MoveAppTabLeft) || is(&keymap::MoveAppTabRight) {
            if let Some(i) = self.active_tab {
                let to = if is(&keymap::MoveAppTabLeft) {
                    i.saturating_sub(1)
                } else {
                    i + 1
                };
                self.move_tab(i, to, cx);
            }
        } else if is(&keymap::CloseAppTab) {
            self.close_shown_tab(cx);
            self.focus_page(window, cx);
        } else if is(&NewChat) {
            self.open_chat(window, cx);
            self.chat_panel.update(cx, |c, cx| c.start_new(cx));
        } else if is(&OpenFeed) {
            self.open_feed(None, window, cx);
        } else if let Some(g) = feed_group(a) {
            self.open_feed(Some(g), window, cx);
        } else if is(&ToggleQueue) {
            self.sidebar.update(cx, |s, cx| s.toggle_queue(window, cx));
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
        } else if is(&keymap::HideNotice) {
            // The newest first; the bars at the top come last.
            let _ = self.toasts.update(cx, |t, cx| t.hide_front(cx))
                || crate::undo::hide_last(cx)
                || self.limits.update(cx, |l, cx| l.hide(cx))
                || self.restore.update(cx, |r, cx| r.hide(cx));
        } else if is(&keymap::PressNotice) {
            // Later: the button may open an item, which updates this workspace.
            let toasts = self.toasts.clone();
            window.defer(cx, move |window, cx| {
                toasts.update(cx, |t, cx| t.press_front(window, cx))
            });
        } else if is(&keymap::SnoozeNotice) {
            self.toasts.update(cx, |t, cx| t.snooze_front(window, cx));
        } else if is(&keymap::RestoreBackup) {
            // Later: it asks, and the question reads this workspace.
            let restore = self.restore.clone();
            window.defer(cx, move |window, cx| {
                restore.update(cx, |r, cx| r.press(window, cx))
            });
        } else if is(&keymap::ToggleTokenMenu) {
            self.sidebar.update(cx, |s, cx| s.toggle_token_menu(cx));
        } else if is(&keymap::PageHome) {
            if let Some(p) = self.shown_web(cx) {
                p.update(cx, |p, cx| p.go_home(cx));
            }
        } else if is(&keymap::UndoDelete) {
            crate::undo::undo_last(cx);
        } else if is(&keymap::ShowUnsaved) {
            self.stray.update(cx, |s, cx| s.open(window, cx));
        } else if is(&Quit) {
            crate::unsaved::quit(cx);
        } else if is(&Leader) {
            self.page_lent = self.shown_web(cx).is_some_and(|p| p.read(cx).take_lent());
            if self.page_lent {
                self.focus_page(window, cx);
            }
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
            // From a web page, whatever had the app's own focus before it.
            if self.shown_web(cx).is_some_and(|p| p.read(cx).take_lent()) {
                self.focus_page(window, cx);
            }
            let to = pane_move(
                self.current_pane(window, cx),
                step,
                self.right_focus(cx).is_some(),
            );
            self.focus_pane(to, window, cx);
        }
    }

    /// Handles a key while the leader menu is open; true if the menu took it.
    pub(super) fn leader_key(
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
        let root = std::ptr::eq(menu, leader::ROOT);
        if key == "backspace" {
            self.leader = (!root).then_some(("Leader", leader::ROOT));
            cx.notify();
            return true;
        }
        // `m` opens the focused panel's menu, else the page's.
        let screen = leader::screen_menu(self.focused_panel(window, cx), self.page)
            .filter(|_| root && key == leader::SCREEN);
        let step = match screen {
            Some((title, entries)) => Step::Open(title, entries),
            None => leader::step(menu, &key, self.page),
        };
        match step {
            Step::Open(title, entries) => self.leader = Some((title, entries)),
            Step::Close => {
                self.leader = None;
                self.keys_back(window.focused(cx), window, cx);
            }
            Step::Run(name) => {
                self.leader = None;
                let had = window.focused(cx);
                if let Ok(a) = cx.build_action(name, None) {
                    if name.starts_with("pabrica::") {
                        self.run_action(a.as_ref(), window, cx);
                    } else {
                        self.run_page_action(name, window, cx);
                    }
                }
                self.keys_back(had, window, cx);
            }
        }
        cx.notify();
        true
    }

    /// Gives a web page the keys the Space menu took from it, unless what ran moved them.
    fn keys_back(
        &mut self,
        had: Option<gpui::FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let still = window.focused(cx) == had && !window.has_active_dialog(cx);
        if std::mem::take(&mut self.page_lent)
            && still
            && let Some(p) = self.shown_web(cx)
        {
            p.read(cx).focus_page();
        }
    }

    /// The bottom-right which-key menu, while the leader is open.
    pub(super) fn leader_menu(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let (title, menu) = self.leader?;
        let theme = cx.theme();
        let root = std::ptr::eq(menu, leader::ROOT);
        let mut rows: Vec<(&str, String, bool)> = (menu.iter())
            .filter(|e| e.shows_on(self.page) && !e.quiet && !(root && e.key == leader::SCREEN))
            .map(|e| (e.key, leader_label(e, title), e.is_group()))
            .collect();
        if root {
            // This screen first, then the other groups.
            rows.sort_by_key(|r| !r.2);
            let screen = leader::screen_menu(self.focused_panel(window, cx), self.page);
            rows.splice(
                0..0,
                screen.map(|(name, _)| (leader::SCREEN, group_label(name), true)),
            );
        }
        let scale = panel::text_scale(cx);
        let room = (window.viewport_size() - gpui::size(px(80.0), px(LEADER_ROUND)))
            .map(|p| f32::from(p) / scale);
        let (cols, col_w) = leader::columns(rows.len(), room.width, room.height);
        let (tall, last) = (rows.len().div_ceil(cols).max(1), rows.len());
        let line = |i: usize, (key, label, group): (&'static str, String, bool)| {
            h_flex()
                .when(i + 1 == last, |d| d.debug_selector(|| "leader-last".into()))
                .h(gpui::rems((leader::ROW_H + 2.0) / 16.0))
                .gap_2()
                .text_sm()
                .child(
                    h_flex()
                        .flex_none()
                        .w(gpui::rems(1.75))
                        .justify_end()
                        .child(Kbd::label(display_keys(key))),
                )
                .child(div().text_color(theme.muted_foreground).child("→"))
                .child(
                    div()
                        .truncate()
                        .when(group, |d| d.text_color(theme.primary))
                        .child(label),
                )
        };
        let mut items = h_flex().items_start().gap_x_2();
        let mut lines = rows.into_iter().enumerate().peekable();
        while lines.peek().is_some() {
            let col = lines.by_ref().take(tall).map(|(i, r)| line(i, r));
            items = items.child(v_flex().w(gpui::rems(col_w / 16.0)).children(col));
        }
        // Where you are, as which-key says it: Space » +windows.
        let head = h_flex()
            .debug_selector(|| "leader-title".into())
            .justify_center()
            .gap_1()
            .text_sm()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .child("Space")
            .children((!root).then(|| format!("» {}", group_label(title))));
        let hint = |key: &'static str, does: &'static str| {
            h_flex().gap_1().child(Kbd::label(key)).child(does)
        };
        let foot = h_flex()
            .justify_center()
            .gap_3()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(hint("Esc", "close"))
            .children((!root).then(|| hint("⌫", "back")));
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
                .child(
                    div()
                        .id("leader-items")
                        .max_h(window.viewport_size().height - px(LEADER_ROUND))
                        .overflow_y_scroll()
                        .child(items),
                )
                .child(foot)
                .into_any_element(),
        )
    }

    /// The pane that has focus: the sidebar, an open right-side panel, else the page.
    pub(super) fn current_pane(&self, window: &Window, cx: &gpui::App) -> Pane {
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

    /// The status bar's keys: those of the pane that has the focus, most useful first.
    pub(super) fn footer_keys(
        &self,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> &'static [&'static str] {
        let vim = crate::keymap::ActiveKeys::get(cx).vim();
        let panel = self.focused_panel(window, cx);
        let pane = (self.pr_beside(cx))
            .or_else(|| self.detail.as_ref().map(|d| d.0.clone()))
            .or_else(|| self.board.read(cx).detail_pane());
        let terminal = pane.and_then(|p| p.read(cx).terminal().cloned());
        if terminal.is_some_and(|t| t.focus_handle(cx).is_focused(window)) {
            return &["Ctrl+\\ Ctrl+N leave the terminal"];
        }
        if window.has_focused_input(cx) {
            return match panel {
                // In the default style Esc closes the chat from its box too.
                Some(leader::Panel::Chat) if !vim => &["Esc close"],
                _ => &["Esc leave the box"],
            };
        }
        match (self.current_pane(window, cx), panel) {
            (_, Some(leader::Panel::Detail)) if vim => &[
                "j k line",
                "[ ] tabs",
                "Esc close",
                "Space menu",
                "Ctrl+H page",
                "d u half page",
                "g x links",
            ],
            (_, Some(leader::Panel::Detail)) => &[
                "j k line",
                "[ ] tabs",
                "Esc close",
                "d u half page",
                "g x links",
            ],
            (_, Some(leader::Panel::Feed)) => &[
                "j k move",
                "Enter open",
                "Esc close",
                "h l tabs",
                "x dismiss",
                "s snooze",
                "Shift+A all read",
            ],
            (_, Some(leader::Panel::Chat)) => &[
                "j k move",
                "Enter type",
                "Esc close",
                "m model",
                "Alt+E effort",
                "y copy",
            ],
            (Pane::Sidebar, _) => &["j k move", "Enter open", "p pin", "g g top", "Shift+G end"],
            _ if self.page != Page::Board
                || self.active_tab.is_some()
                || self.preview.is_some() =>
            {
                &[]
            }
            // Vim style has no Alt or Ctrl keys: rank and shell are under the leader.
            _ if vim => &[
                "hjkl move",
                "Enter open",
                "Space menu",
                "n row",
                "t task",
                "c close",
                "dd close row",
                "Space m k/j rank",
                "Space m t shell",
            ],
            _ => &[
                "hjkl move",
                "Enter open",
                "n row",
                "t task",
                "c close",
                "Alt+↑↓ rank",
                "Ctrl+T shell",
            ],
        }
    }

    /// The side panel that has the keys, if any; its menu takes the leader's `m`.
    pub(super) fn focused_panel(&self, window: &Window, cx: &gpui::App) -> Option<leader::Panel> {
        self.right_focus(cx)
            .filter(|f| f.contains_focused(window, cx))
            .map(|_| match (self.feed_open, self.chat_open) {
                (true, _) => leader::Panel::Feed,
                (_, true) => leader::Panel::Chat,
                _ => leader::Panel::Detail,
            })
    }

    /// The open right-side panel's focus; one shows at a time (U8).
    pub(super) fn right_focus(&self, cx: &gpui::App) -> Option<FocusHandle> {
        if self.feed_open {
            Some(self.feed.focus_handle(cx))
        } else if self.chat_open {
            Some(self.chat_panel.focus_handle(cx))
        } else if let Some(p) = self.pr_beside(cx) {
            Some(p.focus_handle(cx))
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

    pub(super) fn focus_pane(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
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
                (None, Some(i)) => match self.tabs.get(i) {
                    Some(Tab::Session { pane, .. }) => tabs::session_focus(pane.read(cx), cx),
                    _ => self.focus.clone(),
                },
                (None, None) => self.page_focus(cx),
            }),
        };
        if let Some(h) = handle {
            self.end_peek(window, cx);
            window.focus(&h, cx);
            cx.notify();
        }
        // Going to a web page means its own keys too.
        if pane == Pane::Page
            && let Some(p) = self.shown_web(cx)
        {
            p.read(cx).focus_page();
        }
    }
}

/// The DevOps view a `devops::Show…` action names.
pub(super) fn devops_view_of(name: &str) -> Option<pabrica_core::DevopsView> {
    use pabrica_core::DevopsView as V;
    Some(match name.strip_prefix("devops::Show")? {
        "Dashboards" => V::Dashboards,
        "Logs" => V::Logs,
        "Aws" => V::Aws,
        "Kubernetes" => V::Kubernetes,
        "Pagerduty" => V::Pagerduty,
        _ => return None,
    })
}

/// How many screens a web scroll action moves the page.
pub(super) fn web_scroll(a: &dyn gpui::Action) -> Option<f32> {
    let is = |b: &dyn gpui::Action| a.partial_eq(b);
    [
        (&keymap::WebPageDown as &dyn gpui::Action, 0.9),
        (&keymap::WebPageUp, -0.9),
        (&keymap::WebHalfDown, 0.5),
        (&keymap::WebHalfUp, -0.5),
    ]
    .into_iter()
    .find_map(|(b, n)| is(b).then_some(n))
}
