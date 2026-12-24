//! Drawing the shell.

use gpui::prelude::FluentBuilder as _;

use gpui::{
    Action, Context, InteractiveElement, IntoElement, ParentElement, Render, Styled, Window, div,
    px,
};
use gpui_component::{ActiveTheme, WindowExt, h_flex, v_flex};
use pabrica_core::Page;

use crate::detail::DETAIL_MIN_W;
use crate::keymap::{
    self, OpenMentions, OpenOtherFeed, OpenPrFeed, OpenWaiting, SHORTCUTS, VIM_SHORTCUTS,
};
use crate::panel::{self, Side};
use crate::sidebar::Sidebar;

use super::pr_beside::{self, Share};
use super::*;

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::detail::all_away(cx);
        cx.defer_in(window, |ws, window, cx| ws.keep_sessions(window, cx));
        let layout = panel::panels(cx);
        // Tabs switch in many places; a change in what is in front reports the screen once.
        let front = self.front_tab(cx).map(|t| t.0);
        if self.reported.as_ref().is_some_and(|r| r.tab != front) {
            cx.defer_in(window, |ws, _, cx| ws.report_screen(cx));
        }
        if self.pr_panes_stale(window, cx) {
            cx.defer_in(window, |ws, window, cx| ws.sync_pr_panes(window, cx));
        }
        // A tab that closed by mouse leaves the keys here, where the page's own do not work.
        let covered = front.is_some() || self.active_pin.is_some() || self.term_active;
        if !covered && self.focus.is_focused(window) {
            self.focus_page(window, cx);
        }
        let has_panel = self.chat_open || self.feed_open;
        if std::mem::replace(&mut self.had_panel, has_panel) && !has_panel {
            cx.defer_in(window, |ws, _, cx| ws.restore_detail(cx));
        }
        let modal = layout.detail.modal;
        let detail_pinned = layout.detail.pinned && !modal;
        let board_detail =
            detail_pinned && self.page == Page::Board && self.board.read(cx).has_detail();
        // The native page draws over GPUI: a panel on top of it would hide it, so they sit side by side.
        let by_web = !modal && self.panels_dock_by_web(cx);
        let detail_min = if by_web {
            0.0
        } else if (self.detail.is_some() && detail_pinned) || board_detail {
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
        let pr_pane = self.pr_beside(cx);
        // The big view takes it only while it has the keys: one that opens by itself covers no page.
        let pr_big = modal
            && (pr_pane.as_ref()).is_some_and(|p| p.focus_handle(cx).contains_focused(window, cx));
        // Beside the PR pane there may be no room for a second column.
        let shared = (pr_pane.is_some() && by_web && (self.feed_open || self.chat_open))
            .then(|| pr_beside::share(avail, right_w));
        let (right_w, page_min) = match shared {
            Some(Share::Columns(w) | Share::Stacked(w)) => (w, 0.0),
            None if by_web || pr_pane.is_some() => (beside_web(avail, right_w), 0.0),
            None => (right_w, page_min),
        };
        let mut panels: Vec<(f32, gpui::AnyElement)> = Vec::new();
        let feed_pinned = layout.feed_pinned && !modal;
        if self.feed_open {
            // Pinned, it narrows to dock beside the page, as the detail pane does.
            let room = (avail - PAGE_MIN_W - detail_min).max(panel::DETAIL_MIN);
            let w = if feed_pinned {
                right_w.min(room)
            } else {
                right_w
            };
            panels.push((w, self.feed.clone().into_any_element()));
        }
        if self.chat_open {
            panels.push((right_w, self.chat_panel.clone().into_any_element()));
        }
        let below = matches!(shared, Some(Share::Stacked(_)))
            .then(|| panels.pop())
            .flatten();
        let dock = docked(
            avail,
            detail_min,
            &panels.iter().map(|p| p.0).collect::<Vec<_>>(),
        )
        .into_iter()
        .enumerate()
        .map(|(i, d)| {
            by_web
                || d && if self.feed_open && i == 0 {
                    feed_pinned
                } else {
                    detail_pinned
                }
        });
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
            Tab::Session { pane, .. } => Some(pane.clone().into()),
            Tab::Web(..) => None,
        });
        let session = shown_tab.and_then(|t| match t {
            Tab::Session { pane, .. } => Some(pane.entity_id()),
            _ => None,
        });
        if self.session_shown != session {
            self.session_shown = session;
            cx.defer_in(window, |ws, window, cx| ws.show_session(window, cx));
        }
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
        if let Some(pane) = pr_pane.clone().filter(|_| !pr_big) {
            row = row.child(self.pr_column(right_w, pane, below.map(|(_, el)| el), cx));
        }
        let mut overlay = h_flex().absolute().top_0().bottom_0().right_0();
        // The native web view draws over GPUI, so anything overlaying it hides it. The Space menu
        // gets a hole in the page instead (`webview::cover`).
        let mut covered =
            window.has_active_dialog(cx) || self.leader.is_some() && !crate::webview::cover::CUTS;
        // Big view: the detail pane, chat and feed side by side in one modal over the window.
        let mut in_modal: Vec<gpui::AnyElement> = Vec::new();
        let board_pane = (modal && !in_tab && self.page == Page::Board)
            .then(|| self.board.read(cx).detail_pane())
            .flatten();
        if let Some(pane) = pr_pane.filter(|_| pr_big) {
            let big = div().flex_1().min_w(px(0.0)).h_full().child(pane);
            in_modal.push(big.into_any_element());
        }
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
        for (i, ((w, el), docks)) in panels.into_iter().zip(dock).enumerate() {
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
                let floats = self.feed_open && i == 0 && !feed_pinned;
                overlay = overlay.child(panel.shadow_lg().occlude().when(floats, |p| {
                    p.on_mouse_down_out(cx.listener(
                        move |ws, ev: &gpui::MouseDownEvent, window, cx| {
                            // The sidebar's own buttons open and close it; a dialog is the feed's,
                            // and a toast needs its own click.
                            if ev.position.x < px(sidebar_w)
                                || window.has_active_dialog(cx)
                                || ws.toasts.read(cx).covers(ev.position)
                            {
                                return;
                            }
                            ws.feed_open = false;
                            ws.focus_page(window, cx);
                            cx.notify();
                        },
                    ))
                }));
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
        if let Some(pane) = self.prs.read(cx).pane() {
            pane.read(cx)
                .set_shown(!in_tab && self.page == Page::Prs && !covered);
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
        root = root.on_action(cx.listener(|ws, a: &crate::chat::AskText, window, cx| {
            ws.open_chat(window, cx);
            let prompt = a.prompt.clone();
            ws.chat_panel.update(cx, |c, cx| c.ask_new(prompt, cx));
        }));
        // Vim-only actions (web scrolling, the leader) are routed here too.
        let vim = VIM_SHORTCUTS
            .iter()
            .filter(|s| keymap::shortcut_for((s.action)().as_ref()).is_none());
        for s in SHORTCUTS.iter().chain(vim) {
            let action = (s.action)();
            if s.context
                .is_none_or(|c| ![keymap::SIDEBAR, keymap::FEED, keymap::FEED_LIST].contains(&c))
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
                !self.tabs.is_empty()
                    || self.preview.is_some()
                    || self.term.is_some()
                    // So a dragged pod pane header has a strip to drop on.
                    || self.devops.read(cx).pod_dragging(cx),
                |p| p.child(self.tab_strip(cx)),
            )
            // A web tab has its own toolbar in place of the top bar.
            .when(!in_tab, |p| p.child(self.top_bar(cx)))
            .when(!in_tab, |p| p.child(self.limits.clone()))
            .child(self.restore.clone())
            .child(self.stray.clone())
            .child(main);
        let keys = self.footer_keys(window, cx);
        let lights = Sidebar::service_lights(&self.sidebar, cx);
        let status = {
            let taken = self.toasts.read(cx).line_width();
            crate::board::status_bar(self.board.read(cx), keys, lights, taken, cx)
        };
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
            // A click in pabrica leaves the keys in a native page, so a panel beside it got none.
            .capture_any_mouse_down(cx.listener(|ws, _, _, cx| {
                if let Some(p) = ws.shown_web(cx) {
                    p.read(cx).release_keys();
                }
            }))
            // Push-to-talk ends when Space comes up, wherever the focus is.
            .capture_key_up(cx.listener(|ws, ev: &gpui::KeyUpEvent, _, cx| {
                ws.voice.update(cx, |v, cx| v.key_up(&ev.keystroke, cx))
            }))
            .child(
                root.flex_1()
                    .min_h_0()
                    .child(self.sidebar.clone())
                    .child(page)
                    // Inside, so the app's keys work in the big view too.
                    .children(modal_el),
            )
            .child(status)
            .child(crate::toast::layer(self.toasts.clone(), px(sidebar_w)))
            .children(self.leader_menu(window, cx).map(|m| {
                div()
                    .absolute()
                    .bottom(px(36.0))
                    .right_4()
                    .occlude()
                    .child(m)
            }))
            .child(self.voice.clone())
            .child(crate::telemetry::mouse_layer())
    }
}

/// The notification tab a sidebar-button action opens.
pub(super) fn feed_group(action: &dyn gpui::Action) -> Option<pabrica_core::NotifyGroup> {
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
