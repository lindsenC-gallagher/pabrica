//! Side panels, the palette, engine events, screen reports, config and the top bar.

use gpui::{
    Context, Focusable, InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
    Window, div, px,
};
use gpui_component::{
    ActiveTheme, IconName, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    h_flex, v_flex,
};
use pabrica_core::{Appearance, Command, EntityRef, Event, Page, ScreenContext};

use crate::ask::{self, Answer};
use crate::detail::caret::words;
use crate::devops::DevopsPage;
use crate::keymap::{self, ActiveKeys, AskClaude, OpenPalette};
use crate::palette::kind_label;
use crate::panel::{self, Panels};
use crate::sidebar::{self};
use crate::theme::{apply_theme, builtin};

use super::*;

/// The words of a confirm dialog.
pub(super) struct ConfirmText {
    pub head: String,
    pub body: String,
    /// The API command it would run, in small text; none on my own question.
    pub command: Option<String>,
    pub yes: &'static str,
    pub no: &'static str,
    mine: bool,
}

/// My own question names the act on its button; anyone else's says what would run.
pub(super) fn confirm_text(title: &str, method: &str, mine: bool) -> ConfirmText {
    let (head, rest) = title.split_once('\n').unwrap_or((title, ""));
    let (yes, no) = match (mine, method) {
        (true, "pr.merge") => ("Merge", "Cancel"),
        (true, _) => ("OK", "Cancel"),
        (false, _) => ("Allow once", "Deny"),
    };
    ConfirmText {
        head: head.to_owned(),
        // Everything after the first line, such as each setting it changes, in full.
        body: rest.to_owned(),
        command: (!mine).then(|| format!("Command: {method}")),
        yes,
        no,
        mine,
    }
}

/// A question of the engine, as its dialog shows it.
struct Card {
    id: String,
    text: ConfirmText,
    per_connection: bool,
}

/// The questions of the engine: one on screen, the others wait behind it.
#[derive(Default)]
pub(super) struct Questions {
    shown: Option<(String, gpui_component::dialog::DialogId)>,
    waiting: std::collections::VecDeque<Card>,
    /// How many wait. The dialog is built while the workspace draws, so it cannot ask it.
    behind: std::rc::Rc<std::cell::Cell<usize>>,
}

impl Workspace {
    /// Opens the feed on `group` (`None` for all); the same group again closes it.
    pub(super) fn open_feed(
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
    pub(super) fn focus_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if panel::panels(cx).sidebar.collapsed {
            self.sidebar_peek.set(true);
        }
        self.sidebar.update(cx, |s, cx| s.focus_list(window, cx));
    }

    /// Collapses the sidebar again when only its key opened it, as the keys leave it.
    pub(super) fn end_peek(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar_peek.take() {
            panel::set_sidebar_collapsed(true, window, cx);
        }
    }

    pub(super) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            window.close_dialog(cx);
            return;
        }
        self.show_palette("", window, cx);
    }

    /// Search for a key by what it does; over another dialog, in its place.
    pub(super) fn search_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.read(cx).has_focus(window, cx) {
            return self.palette.update(cx, |p, cx| p.open("?", window, cx));
        }
        if window.has_active_dialog(cx) {
            window.close_dialog(cx);
        }
        self.show_palette("?", window, cx);
    }

    fn show_palette(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        let palette = self.palette.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .w(px(680.0))
                .margin_top(px(90.0))
                .close_button(false)
                .p_0()
                .child(palette.clone())
        });
        self.palette.update(cx, |p, cx| p.open(query, window, cx));
    }

    /// Closes the panel at the right, whichever it is.
    pub(super) fn close_side_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.feed_open {
            self.feed_open = false;
        } else if self.chat_open {
            self.chat_open = false;
        } else if self.pr_beside(cx).is_some() {
            return self.show_pr_pane(false, window, cx);
        } else if self.detail.is_some() {
            self.detail = None;
        } else if self.right_focus(cx).is_some() {
            return self.board.update(cx, |b, cx| b.close_detail(cx));
        } else {
            return;
        }
        self.focus_page(window, cx);
        cx.notify();
    }

    pub(super) fn toggle_key_hints(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            window.close_dialog(cx);
            return;
        }
        crate::key_sheet::open(window, cx);
    }

    /// [`Self::go`] for the API. An open dialog keeps the keys: its answers must work, and the page
    /// under it must not get them.
    fn go_behind(
        &mut self,
        route: pabrica_core::Route,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let held = (window.has_active_dialog(cx))
            .then(|| window.focused(cx))
            .flatten();
        self.go(route, window, cx);
        if let Some(h) = held {
            window.defer(cx, move |window, cx| {
                if window.has_active_dialog(cx) {
                    window.focus(&h, cx);
                }
            });
        }
    }

    /// The runbook of a new incident, by itself. Never while I type or answer something.
    pub(super) fn show_runbook(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let typing = (window.context_stack().iter())
            .any(|c| ["Input", "Terminal"].iter().any(|name| c.contains(name)));
        if typing || window.has_active_dialog(cx) {
            return;
        }
        let view = Some(pabrica_core::DevopsView::Pagerduty);
        self.go(pabrica_core::Route::Devops(view), window, cx);
        self.devops.update(cx, |d, cx| d.show_offered(id, cx));
    }

    pub(super) fn on_event(&mut self, ev: Event, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            Event::ThemeChanged { theme } => apply_theme(&theme, cx),
            Event::ConfigChanged => self.load_config(false, window, cx),
            Event::Notified {
                notification,
                delivery,
            } => {
                let incident = notification.dedupe_key.strip_prefix("incident:");
                if let Some(id) = incident.map(str::to_owned) {
                    self.devops.update(cx, |d, cx| d.offer_runbook(id, cx));
                }
                if delivery.in_app {
                    self.toasts.update(cx, |t, cx| t.push(*notification, cx));
                }
                if self.feed_open {
                    self.feed.update(cx, |f, cx| f.refresh(cx));
                }
            }
            Event::NotificationsChanged => {
                self.toasts.update(cx, |t, cx| t.prune(cx));
                if self.feed_open {
                    self.feed.update(cx, |f, cx| f.refresh(cx));
                }
            }
            Event::LogsView { view } => {
                self.go_behind(pabrica_core::Route::Logs, window, cx);
                if self.page == Page::Logs {
                    self.logs
                        .update(cx, |l, cx| l.apply_view(*view, window, cx));
                }
            }
            Event::ShowPod {
                context,
                namespace,
                name,
            } => {
                let kube = Some(pabrica_core::DevopsView::Kubernetes);
                self.go_behind(pabrica_core::Route::Devops(kube), window, cx);
                let key = (context, namespace, name);
                self.devops.update(cx, |d, cx| d.show_pod(key, cx));
            }
            Event::Navigate { route } => {
                // The palette is a dialog over the page: a page change from the API closes it.
                if self.palette.read(cx).has_focus(window, cx) {
                    window.close_dialog(cx);
                }
                self.go_behind(route, window, cx)
            }
            Event::Action { name } => self.run_named(&name, window, cx),
            Event::Focus => window.activate_window(),
            Event::ConfirmRequest {
                id,
                title,
                command,
                per_connection,
                mine,
            } => {
                let text = confirm_text(&title, command.method(), mine);
                self.confirm(id, text, per_connection, window, cx)
            }
            Event::ConfirmEnded { id, why } => {
                if let Some((_, dialog)) = self.asked.shown.take_if(|(q, _)| *q == id) {
                    window.close_dialog_by_id(dialog, cx);
                    window.push_notification(why, cx);
                    self.next_card(window, cx);
                } else if let Some(i) = self.asked.waiting.iter().position(|c| c.id == id)
                    && let Some(card) = self.asked.waiting.remove(i)
                {
                    self.count_cards(window);
                    // I never saw this one, so the message names it.
                    window.push_notification(format!("{}\n{why}", card.text.head), cx);
                }
            }
            _ => {}
        }
    }

    /// Asks you to allow a command an API client or agent wants to run, e.g. a merge. An API
    /// client's call can also be allowed for its whole connection, for 10 minutes (DECISIONS C7).
    /// Closing the dialog leaves it unanswered; the engine denies it after a while. Esc on my
    /// own question answers no at once. One question shows at a time.
    pub(super) fn confirm(
        &mut self,
        id: String,
        text: ConfirmText,
        per_connection: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let card = Card {
            id,
            text,
            per_connection,
        };
        self.asked.waiting.push_back(card);
        if self.asked.shown.is_none() || !window.has_active_dialog(cx) {
            self.next_card(window, cx);
        }
        self.count_cards(window);
    }

    fn count_cards(&self, window: &mut Window) {
        self.asked.behind.set(self.asked.waiting.len());
        window.refresh();
    }

    /// The question `id` has its answer, or I closed it: the next one shows.
    fn card_done(ws: &gpui::WeakEntity<Self>, id: String, window: &mut Window, cx: &mut gpui::App) {
        let ws = ws.clone();
        // Its dialog closes after this, and would take the new one with it.
        window.defer(cx, move |window, cx| {
            let _ = ws.update(cx, |w, cx| {
                if w.asked.shown.take_if(|(q, _)| *q == id).is_some() {
                    w.next_card(window, cx);
                }
            });
        });
    }

    fn next_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.asked.shown = None;
        let Some(card) = self.asked.waiting.pop_front() else {
            return;
        };
        self.count_cards(window);
        let Card {
            id,
            text,
            per_connection,
        } = card;
        let (engine, behind) = (self.engine.clone(), self.asked.behind.clone());
        let (question, ws) = (id.clone(), cx.entity().downgrade());
        let opened = cx.background_executor().now();
        let shown = ask::Text::default();
        let dialog = window.open_alert_dialog(cx, move |alert, window, cx| {
            let answer = |label: &'static str, key, allow: bool, for_connection: bool| {
                let (engine, id, ws) = (engine.clone(), id.clone(), ws.clone());
                let name = format!("confirm-{label}");
                let run = move |window: &mut Window, cx: &mut gpui::App| {
                    let id = id.clone();
                    let cmd = Command::AppConfirm {
                        id: id.clone(),
                        allow,
                        for_connection,
                    };
                    send(&engine, cmd, cx);
                    window.close_dialog(cx);
                    Self::card_done(&ws, id, window, cx);
                };
                match key {
                    Some(letter) => Answer::new(name, label, letter, run),
                    None => Answer::no(name, label, run),
                }
            };
            // Esc leaves someone else's question unanswered, so its no has a letter too.
            let no = (!text.mine).then_some('n');
            let mut buttons = vec![answer(text.no, no, false, false)];
            if per_connection {
                buttons.push(answer("Allow for 10 minutes", Some('t'), true, true));
            }
            buttons.push(answer(text.yes, Some('y'), true, false).primary());
            let (engine, id, ws) = (engine.clone(), id.clone(), ws.clone());
            let mine = text.mine;
            let more = match behind.get() {
                0 => None,
                1 => Some("1 more question waits behind this one.".to_owned()),
                n => Some(format!("{n} more questions wait behind this one.")),
            };
            let alert = alert
                .title(text.head.clone())
                .width(px(560.))
                // Many settings scroll here, so the buttons are always in view.
                .description(ask::long_text(
                    &shown,
                    window.viewport_size().height * 0.4,
                    cx,
                    |cx| {
                        v_flex()
                            .gap_2()
                            .child(words(text.body.clone()))
                            .children(per_connection.then(|| {
                                words(
                                    "Allow for 10 minutes covers every request on this connection.",
                                )
                            }))
                            .children(text.command.clone().map(|c| {
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(words(c))
                            }))
                            .children(more.map(|m| {
                                div()
                                    .debug_selector(|| "confirm-more".into())
                                    .child(words(m))
                            }))
                    },
                ))
                .on_cancel(move |_, window, cx| {
                    if ask::too_early(opened, cx) {
                        return false;
                    }
                    Self::card_done(&ws, id.clone(), window, cx);
                    if mine {
                        let cmd = Command::AppConfirm {
                            id: id.clone(),
                            allow: false,
                            for_connection: false,
                        };
                        send(&engine, cmd, cx);
                    }
                    true
                });
            ask::answers_from(alert, buttons, opened, &shown)
        });
        self.asked.shown = Some((question, dialog));
    }

    /// The tab in front of the page, for `app.screen`, with what it shows.
    pub(super) fn front_tab(&self, cx: &gpui::App) -> Option<(String, Vec<EntityRef>)> {
        if let Some(p) = &self.preview {
            let p = p.pane.read(cx);
            let (kind, title) = p.heading();
            let title = title.unwrap_or_else(|| kind.to_owned());
            return Some((format!("Temporary tab: {title}"), p.context_entities()));
        }
        let web = |url: String| {
            let pr = pr_from_url(&url).map(EntityRef::Pr).into_iter().collect();
            (format!("Web tab: {}", pabrica_core::bare_url(&url)), pr)
        };
        if self.term_active {
            let title = self.term.as_ref().map_or("", |(_, _, t)| t.as_str());
            return Some((format!("Terminal tab: {title}"), Vec::new()));
        }
        if let Some(tab) = self.active_tab.and_then(|i| self.tabs.get(i)) {
            return Some(match tab {
                Tab::Web(p, _) => web(p.read(cx).live_url()),
                Tab::Files { row, title, .. } => (
                    format!("Files tab: {title}"),
                    vec![EntityRef::Row(row.clone())],
                ),
                Tab::Pod(v) => (format!("{} tab", v.read(cx).title(cx)), Vec::new()),
                Tab::Session { pane, .. } => {
                    let p = pane.read(cx);
                    let title = tabs::session_title(p);
                    (format!("Session tab: {title}"), p.context_entities())
                }
            });
        }
        let (pin, _) = self.active_pin.and_then(|i| self.pinned.get(i))?;
        Some(web(pin.read(cx).live_url()))
    }

    pub(super) fn screen(&self, cx: &gpui::App) -> ScreenContext {
        let tab = self.front_tab(cx);
        if self.page == Page::Settings && self.open.is_none() && tab.is_none() {
            return self.settings.read(cx).screen_context();
        }
        let mut ctx = screen_context(self.page, self.open.as_ref());
        // What is in front wins: a temporary tab, another tab, a detail pane, then the page.
        let entities = if let Some((label, entities)) = tab {
            ctx.summary = label.clone();
            ctx.tab = Some(label);
            entities
        } else if let Some((pane, _)) = &self.detail {
            pane.read(cx).context_entities()
        } else if self.page == Page::Board {
            self.board.read(cx).context_entities(cx)
        } else {
            Vec::new()
        };
        add_focus(&mut ctx, entities);
        ctx.focus_label = match &ctx.focus {
            Some(pabrica_core::EntityRef::Todo(id)) => self.todo.read(cx).title_of(id),
            Some(e) => self.board.read(cx).label_of(e),
            None => None,
        };
        if self.page == Page::Board && ctx.tab.is_none() {
            ctx.board_filter = Some(self.board.read(cx).filter().clone());
        }
        ctx
    }

    /// Tells the engine (for `app.screen`) and an open chat what is on screen.
    pub(super) fn report_screen(&mut self, cx: &mut Context<Self>) {
        let mut ctx = self.screen(cx);
        let front = ctx.tab.is_some();
        self.sidebar.update(cx, |s, cx| s.set_tab_front(front, cx));
        if self.chat_open {
            let c = ctx.clone();
            self.chat_panel.update(cx, |p, cx| p.set_context(c, cx));
        }
        // After the chat's copy: only the engine needs it, to refuse a quit and keep folders.
        (ctx.unsaved, ctx.unsaved_files) = crate::unsaved::seen(cx);
        if self.reported.as_ref() != Some(&ctx) {
            self.reported = Some(ctx.clone());
            crate::telemetry::set_page(cx, &format!("{:?}", ctx.page).to_lowercase());
            // In place of a report that has not gone yet, so an older one never comes last.
            let engine = self.engine.clone();
            self._report = cx.background_spawn(async move {
                let _ = engine.call(Command::AppScreenSet { context: ctx }).await;
            });
        }
    }

    /// U8: the right side shows one panel at a time; opening `keep` closes the others.
    pub(super) fn close_right_except(&mut self, keep: RightPanel, cx: &mut Context<Self>) {
        for p in keep.others() {
            match p {
                RightPanel::Detail => {
                    // A half-typed reply is put aside, and comes back when the panel closes.
                    if let Some(d) = self.detail.take()
                        && d.0.read(cx).has_typed(cx)
                    {
                        d.0.update(cx, |d, _| d.away = true);
                        self.aside.push(d);
                    }
                    self.board.update(cx, |b, cx| b.drop_detail(cx));
                }
                RightPanel::Chat => self.chat_open = false,
                RightPanel::Feed => self.feed_open = false,
            }
        }
        cx.notify();
    }

    /// The chat or the notifications closed: a pane put aside for them comes back.
    pub(super) fn restore_detail(&mut self, cx: &mut Context<Self>) {
        if self.detail.is_none() && !self.board.read(cx).has_detail() {
            self.detail = self.aside.pop();
            if self.detail.is_none() {
                self.board.update(cx, |b, cx| b.restore_detail(cx));
            }
            cx.notify();
        }
    }

    /// Ask Claude: on a tab with a PR it opens that PR's own chat, as cards post on the chat's PR.
    /// Again closes the chat, unless it is another PR's.
    pub(super) fn ask_claude(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_pr = |e: &EntityRef| matches!(e, EntityRef::Pr(_));
        let screen = self.screen(cx);
        let pr = screen.focus.filter(|e| screen.tab.is_some() && is_pr(e));
        let about = self.chat_panel.read(cx).about().cloned().filter(is_pr);
        if self.chat_open && (pr.is_none() || about.is_none() || pr == about) {
            return self.close_chat(window, cx);
        }
        self.open_chat(window, cx);
        if let Some(pr) = pr {
            self.chat_panel.update(cx, |c, cx| {
                if c.about() != Some(&pr) {
                    c.open_subject(pr, None, cx);
                }
            });
        }
    }

    pub(super) fn open_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
    pub(super) fn ask_about(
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

    pub(super) fn close_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chat_open = false;
        self.focus_page(window, cx);
        cx.notify();
    }

    pub(super) fn call(&self, cmd: Command, cx: &mut Context<Self>) {
        send(&self.engine, cmd, cx);
    }

    /// Reads config and applies its key overrides; at start-up also opens `app.default_page` unless you have moved already.
    pub(super) fn load_config(&self, starting: bool, window: &mut Window, cx: &mut Context<Self>) {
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
                crate::zoom::init(ws.engine.clone(), &config, window, cx);
                crate::webview::init(&config, ws.engine.clone(), cx);
                ws.prs.update(cx, |p, cx| p.set_config(&config, window, cx));
                let vim = keymap::editor_vim_from_config(&config);
                ws.rest.update(cx, |r, cx| r.set_vim(vim, cx));
                let split = config.pointer("/ui/rest").cloned();
                let split = split.and_then(|v| serde_json::from_value(v).ok());
                ws.rest
                    .update(cx, |r, cx| r.set_split(split.unwrap_or_default(), cx));
                let on = |path| config.pointer(path) == Some(&true.into());
                let (books, auto) = (on("/features/runbooks"), on("/pagerduty/open_runbook"));
                ws.devops
                    .update(cx, |d, cx| d.set_runbooks(books, auto, cx));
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
    pub(super) fn load_theme(&self, cx: &mut Context<Self>) {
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

    pub(super) fn set_theme(&self, name: String, cx: &mut Context<Self>) {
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

    pub(super) fn top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let title: SharedString = match &self.open {
            Some(e) => {
                let loaded = self
                    .detail
                    .as_ref()
                    .and_then(|(p, _)| p.read(cx).heading().1);
                let name = loaded
                    .or_else(|| self.board.read(cx).label_of(e))
                    .unwrap_or_else(|| match e {
                        // Their ids are ours alone, so the kind says more.
                        EntityRef::Row(_) | EntityRef::Task(_) | EntityRef::Todo(_) => {
                            kind_label(e).to_owned()
                        }
                        _ => format!("{} {}", kind_label(e), e.key()),
                    });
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
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        // A page name is short, so only an open item's title gives way.
                        match self.open {
                            Some(_) => crate::detail::one_line(title),
                            None => crate::detail::one_line(title).flex_none(),
                        }
                        .debug_selector(|| "top-title".into())
                        .font_weight(gpui::FontWeight::SEMIBOLD),
                    )
                    .children((self.page == Page::Devops && self.open.is_none()).then(|| {
                        Button::new("devops-settings")
                            .icon(IconName::Settings)
                            .ghost()
                            .small()
                            .tooltip(
                                if self.devops.read(cx).view()
                                    == pabrica_core::DevopsView::Dashboards
                                {
                                    "Manage dashboards  Ctrl+E"
                                } else {
                                    "DevOps settings: environments and Prometheus  Ctrl+E"
                                },
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                // On Dashboards the gear manages them in place; elsewhere it opens Settings.
                                if this.devops.read(cx).view()
                                    == pabrica_core::DevopsView::Dashboards
                                {
                                    this.devops.update(cx, |p, cx| p.toggle_manage(window, cx));
                                } else {
                                    this.go(Route::Settings(Some("devops".into())), window, cx)
                                }
                            }))
                    }))
                    // The chips give way first when the bar is narrow, so the buttons stay reachable.
                    .children(switcher.map(|s| div().min_w_0().overflow_hidden().child(s))),
            )
            .child(
                h_flex()
                    .flex_none()
                    .debug_selector(|| "top-end".into())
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

    pub(super) fn page_view(&self) -> gpui::AnyElement {
        match self.page {
            Page::Board => self.board.clone().into_any_element(),
            Page::Todo => self.todo.clone().into_any_element(),
            Page::History => self.history.clone().into_any_element(),
            Page::Devops => self.devops.clone().into_any_element(),
            Page::Rest => self.rest.clone().into_any_element(),
            Page::Logs => self.logs.clone().into_any_element(),
            Page::Timesheet => self.timesheet.clone().into_any_element(),
            Page::Prs => self.prs.clone().into_any_element(),
            Page::Settings => self.settings.clone().into_any_element(),
        }
    }
}
