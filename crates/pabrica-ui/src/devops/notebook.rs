//! The cells of an open runbook, as in a notebook. `Alt+Down` and `Alt+Up` select one and
//! `Ctrl+Enter` runs it. An `ask` cell is a box whose question goes to Claude with what the page
//! shows. Its answer comes under it, and the chat is in Ask Claude too.

use std::collections::HashMap;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement, SharedString, Styled, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::text::TextView;
use gpui_component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use pabrica_config::{Cell, Panel, Runbook};
use pabrica_core::devops::CanaryRun;
use pabrica_core::{
    ChatDeltaKind, ChatId, ChatRole, Command, DevopsView, Event, Page, ScreenContext,
    ToolCallState, Topic, Topics,
};
use serde_json::json;

use super::runbooks::{BOOK, CHARTS};
use super::{DevopsEvent, DevopsPage, PanelData, copy, hint, metrics};
use crate::chat::{Conversation, chat_id};

pub(super) const RUN_KEYS: &str = "ctrl-enter";
pub(super) const OPEN_CHAT_KEYS: &str = "alt-j";
/// Of each cell, the most text that goes to Claude with a question.
const CELL_CHARS: usize = 4_000;
/// The runs of a canary on show.
const RUNS: usize = 10;

/// An `ask` cell: its box, and the chat its questions go to.
pub(super) struct Ask {
    pub input: Entity<TextareaState>,
    pub convo: Conversation,
    _sub: Subscription,
}

pub(super) type Asks = HashMap<usize, Ask>;

fn first_chars(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

/// What a cell that has not run yet will read.
fn reads(cell: &Cell) -> String {
    match cell {
        Cell::Chart(p) => format!("Chart: {}", p.query.trim()),
        Cell::Panel(Panel::Logs { query, .. }) if query.filter.is_empty() => {
            format!("Logs of the last {} minutes", query.minutes)
        }
        Cell::Panel(Panel::Logs { query, .. }) => format!(
            "Logs of the last {} minutes with {}",
            query.minutes, query.filter
        ),
        Cell::Panel(Panel::Pods { .. }) => "Pods".into(),
        Cell::Diagram(d) => format!("Diagram with {} checks", d.checks.len()),
        Cell::Canary(c) => format!("Canary {}", c.name),
        Cell::Text(_) | Cell::Ask(_) => String::new(),
    }
}

/// How the newest runs ended, in words.
fn canary_line(runs: &[CanaryRun]) -> (Option<bool>, String) {
    let mut done = runs.iter().filter_map(|r| r.passed).peekable();
    let Some(&now) = done.peek() else {
        return (None, "No run has ended yet.".into());
    };
    let n = done.take_while(|p| *p == now).count();
    let word = if now { "passed" } else { "failed" };
    let text = match n {
        1 => format!("The last run {word}."),
        n => format!("The last {n} runs {word}."),
    };
    (Some(now), text)
}

impl DevopsPage {
    pub(super) fn book(&self) -> Option<&Runbook> {
        let open = self.books.open.as_ref()?;
        self.books.get(&open.path).ok()
    }

    fn cell(&self, i: usize) -> Option<&Cell> {
        self.book()?.cells.get(i)
    }

    /// The cells to select: all but the text.
    fn stops(&self) -> Vec<usize> {
        let cells = self.book().map_or(&[][..], |b| &b.cells);
        let one = |(i, c): (usize, &Cell)| (!matches!(c, Cell::Text(_))).then_some(i);
        cells.iter().enumerate().filter_map(one).collect()
    }

    fn selected_cell(&self) -> Option<usize> {
        let at = self.books.open.as_ref()?.at;
        let stops = self.stops();
        stops
            .iter()
            .copied()
            .find(|i| *i >= at)
            .or(stops.last().copied())
    }

    pub(super) fn step_cell(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let (stops, at) = (self.stops(), self.selected_cell());
        let Some(at) = at.and_then(|at| stops.iter().position(|i| *i == at)) else {
            return;
        };
        let to = stops[at.saturating_add_signed(by).min(stops.len() - 1)];
        if let Some(open) = &mut self.books.open {
            open.at = to;
            // The title and the line under it come first.
            open.scroll.scroll_to_item(to + 2);
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// `Ctrl+Enter`: runs the selected cell, or sends its question.
    pub(super) fn run_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.selected_cell() {
            self.run_one(i, window, cx);
        }
    }

    fn run_one(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.books.open {
            open.at = i;
        }
        match self.cell(i) {
            Some(Cell::Ask(_)) => self.send_ask(i, window, cx),
            _ => self.run_cells(&[i], cx),
        }
    }

    /// `Shift+Enter`: runs the selected cell and goes to the next. A question is only sent by
    /// `Ctrl+Enter`.
    pub(super) fn run_and_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.selected_cell() else {
            return cx.propagate();
        };
        if !matches!(self.cell(i), Some(Cell::Ask(_))) {
            self.run_cells(&[i], cx);
        }
        self.step_cell(1, window, cx);
    }

    /// `Enter`: into the box of a question, or runs the cell.
    pub(super) fn enter_cell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.selected_cell() else {
            return;
        };
        match self.books.asks.get(&i) {
            Some(ask) => ask.input.update(cx, |s, cx| s.focus(window, cx)),
            None => self.run_one(i, window, cx),
        }
    }

    pub(super) fn asking(&self, window: &Window, cx: &gpui::App) -> bool {
        let mut asks = self.books.asks.values();
        asks.any(|a| a.input.read(cx).focus_handle(cx).is_focused(window))
    }

    /// Makes the box of each `ask` cell that has none yet.
    pub(super) fn make_asks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cells = self.book().map_or(&[][..], |b| &b.cells);
        let new = cells.iter().enumerate().filter_map(|(i, c)| match c {
            Cell::Ask(q) if !self.books.asks.contains_key(&i) => Some((i, q.clone())),
            _ => None,
        });
        for (i, question) in new.collect::<Vec<_>>() {
            let input = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(2, 12)
                    .placeholder("Ask Claude about this incident")
                    .default_value(question)
            });
            crate::unsaved::watch_text(&input, "a question in a runbook", cx);
            let sub = cx.subscribe_in(&input, window, move |this, _, ev, window, cx| {
                if let InputEvent::PressEnter {
                    secondary: true, ..
                } = ev
                {
                    this.run_one(i, window, cx);
                }
            });
            let ask = Ask {
                input,
                convo: Conversation::default(),
                _sub: sub,
            };
            self.books.asks.insert(i, ask);
        }
    }

    fn send_ask(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let context = self.book_context();
        let Some(ask) = self.books.asks.get_mut(&i) else {
            return;
        };
        let text = ask.input.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return ask.input.update(cx, |s, cx| s.focus(window, cx));
        }
        // One question at a time. The next one is kept in its box, and the card says why.
        if ask.convo.busy {
            return;
        }
        ask.input.update(cx, |s, cx| s.set_value("", window, cx));
        let was = ask.convo.id().cloned();
        let shown = was.clone().unwrap_or_else(|| ChatId::from("new"));
        ask.convo.push_user(&shown, &text, None);
        self.watch_chats(cx);
        // The answer comes under it, so make room.
        if let Some(open) = &self.books.open {
            open.scroll.scroll_to_top_of_item(i + 2);
        }
        cx.notify();
        let engine = self.engine.clone();
        let path = self.books.open.as_ref().map(|o| o.path.clone());
        cx.spawn(async move |this, cx| {
            let sent = async {
                let chat = chat_id(&engine, was).await?;
                let _ = this.update(cx, |this, _| {
                    let same = this.books.open.as_ref().map(|o| &o.path) == path.as_ref();
                    if let Some(ask) = this.books.asks.get_mut(&i).filter(|_| same) {
                        ask.convo.adopt(&chat);
                    }
                });
                let send = Command::ChatSend {
                    chat,
                    text,
                    context: Some(context),
                };
                engine.call(send).await.map(|_| ()).map_err(|e| e.message)
            };
            if let Err(e) = sent.await {
                let _ = this.update(cx, |this, cx| {
                    if let Some(ask) = this.books.asks.get_mut(&i) {
                        ask.convo.busy = false;
                        ask.convo.error = Some(e);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    /// Hears the answers, from the first question on.
    fn watch_chats(&mut self, cx: &mut Context<Self>) {
        if self.books.chats.is_some() {
            return;
        }
        let events = self.engine.subscribe(Topics::of(&[Topic::Chat]));
        self.books.chats = Some(cx.spawn(async move |this, cx| {
            while let Ok(ev) = events.recv_async().await {
                let Event::ChatDelta { chat, delta } = ev else {
                    continue;
                };
                let heard = this.update(cx, |this, cx| this.hear(&chat, &delta, cx));
                if heard.is_err() {
                    break;
                }
            }
        }));
    }

    fn hear(&mut self, chat: &ChatId, delta: &ChatDeltaKind, cx: &mut Context<Self>) {
        let mut asks = self.books.asks.values_mut();
        if let Some(ask) = asks.find(|a| a.convo.id() == Some(chat)) {
            ask.convo.apply(chat, delta);
            cx.notify();
        }
    }

    /// `Alt+J`: the chat of the selected question in Ask Claude, where its requests are answered.
    pub(super) fn open_ask_chat(&mut self, cx: &mut Context<Self>) {
        let ask = self.selected_cell().and_then(|i| self.books.asks.get(&i));
        if let Some(id) = ask.and_then(|a| a.convo.id().cloned()) {
            cx.emit(DevopsEvent::Chat(id));
        }
    }

    /// What Claude gets with a question: the incident, and each cell with what it read.
    fn book_context(&self) -> ScreenContext {
        let mut c = ScreenContext::page_only(Page::Devops);
        let (Some(open), Some(book)) = (&self.books.open, self.book()) else {
            return c;
        };
        c.summary = format!("Runbook {} for the incident {}", book.title, open.incident);
        let cells = book.cells.iter().enumerate();
        let cells: Vec<_> = cells
            .filter(|(_, c)| !matches!(c, Cell::Ask(_)))
            .map(|(i, cell)| {
                let ran = self.books.ran.contains_key(&i);
                let result = ran.then(|| first_chars(&self.cell_text(i, cell), CELL_CHARS));
                match cell {
                    Cell::Text(t) => json!({ "text": first_chars(t, CELL_CHARS) }),
                    _ => json!({ "reads": reads(cell), "result": result }),
                }
            })
            .collect();
        c.detail = Some(json!({ "environment": self.book_env(book), "cells": cells }));
        c
    }

    /// The result of a cell as text.
    fn cell_text(&self, i: usize, cell: &Cell) -> String {
        match cell {
            Cell::Text(_) | Cell::Ask(_) => String::new(),
            Cell::Chart(p) => self.chart_text(CHARTS + i, p),
            Cell::Panel(_) => match self.panels.get(&(BOOK, i)) {
                None | Some(PanelData::Loading) => "Loading".into(),
                Some(PanelData::Failed(e)) => e.clone(),
                // The newest lines say most.
                Some(PanelData::Logs(r)) => {
                    copy::log_lines_text(&r.lines[r.lines.len().saturating_sub(30)..])
                }
                Some(PanelData::Pods(l)) => {
                    let line = |p: &pabrica_core::Pod| {
                        format!(
                            "{}/{} {} ready {} restarts {}",
                            p.namespace, p.name, p.status, p.ready, p.restarts
                        )
                    };
                    l.pods.iter().map(line).collect::<Vec<_>>().join("\n")
                }
            },
            Cell::Diagram(d) => {
                let line = |(id, check): (&String, &pabrica_config::Check)| {
                    let (health, why) = self.part_health(i, id, check);
                    format!("{id}: {}. {why}", health.label())
                };
                d.checks.iter().map(line).collect::<Vec<_>>().join("\n")
            }
            Cell::Canary(_) => match self.books.canaries.get(&i) {
                None => "Loading".into(),
                Some(Err(e)) => e.clone(),
                Some(Ok(runs)) => {
                    let line = |r: &CanaryRun| {
                        let how = r
                            .passed
                            .map_or("running", |p| if p { "passed" } else { "failed" });
                        format!("{} {how} {}", r.at, r.reason.as_deref().unwrap_or_default())
                    };
                    runs.iter().map(line).collect::<Vec<_>>().join("\n")
                }
            },
        }
    }

    pub(super) fn load_canary(
        &self,
        i: usize,
        name: &str,
        env: Option<&str>,
        still: impl Fn(&Self) -> bool + 'static,
        cx: &mut Context<Self>,
    ) {
        let cmd = Command::DevopsCanary {
            env: env.unwrap_or_default().to_owned(),
            name: name.to_owned(),
        };
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = match engine.call(cmd).await {
                Ok(pabrica_core::Reply::CanaryRuns(runs)) => Ok(runs),
                Ok(other) => Err(format!("Unexpected reply: {other:?}")),
                Err(e) => Err(e.message),
            };
            let _ = this.update(cx, |this, cx| {
                if still(this) {
                    this.books.canaries.insert(i, got);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn canary_card(&self, i: usize, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let runs = match self.books.canaries.get(&i) {
            None => return super::muted("Loading...", theme).into_any_element(),
            Some(Err(e)) => {
                let text = copy::sel(("devops-canary-failed", i), e.clone());
                return (div().text_sm().text_color(theme.danger).child(text)).into_any_element();
            }
            Some(Ok(runs)) => runs,
        };
        let colour = |passed: Option<bool>| match passed {
            Some(true) => theme.success,
            Some(false) => theme.danger,
            None => theme.muted_foreground,
        };
        let (now, line) = canary_line(runs);
        let rows = runs.iter().take(RUNS).map(|r| {
            let at = self.zone().wall(r.at.timestamp());
            let at = at.map_or_else(String::new, |t| t.format("%d %b %H:%M").to_string());
            let how = r
                .passed
                .map_or("Running", |p| if p { "Passed" } else { "Failed" });
            h_flex()
                .gap_2()
                .text_sm()
                .child(
                    div()
                        .flex_none()
                        .size_2()
                        .rounded_full()
                        .bg(colour(r.passed)),
                )
                .child(
                    div()
                        .flex_none()
                        .w(gpui::rems(7.))
                        .whitespace_nowrap()
                        .child(at),
                )
                .child(div().flex_none().w(px(70.)).child(how))
                .child(
                    div()
                        .min_w_0()
                        .text_color(theme.muted_foreground)
                        .child(r.reason.clone().unwrap_or_default()),
                )
        });
        v_flex()
            .gap_1()
            .child(div().text_color(colour(now)).child(line))
            .children(rows.collect::<Vec<_>>())
            .into_any_element()
    }

    /// A cell on the page: its Run button, when it was read, and what it read.
    pub(super) fn cell_frame(
        &self,
        i: usize,
        cell: &Cell,
        body: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let here = self.selected_cell() == Some(i);
        let ask = matches!(cell, Cell::Ask(_));
        let label = match (ask, body.is_some()) {
            (true, _) => "Ask",
            (_, true) => "Run again",
            _ => "Run",
        };
        let chat = self.books.asks.get(&i).filter(|a| a.convo.id().is_some());
        let bar = h_flex()
            .gap_2()
            .flex_wrap()
            .child(
                Button::new(("devops-cell-run", i))
                    .debug_selector(move || format!("runbook-run-{i}"))
                    .label(label)
                    .xsmall()
                    .outline()
                    .when(here, |b| b.child(hint(RUN_KEYS)))
                    .on_click(cx.listener(move |this, _, w, cx| this.run_one(i, w, cx))),
            )
            .when(chat.is_some(), |bar| {
                bar.child(
                    Button::new(("devops-cell-chat", i))
                        .label("Open in Ask Claude")
                        .xsmall()
                        .ghost()
                        .when(here, |b| b.child(hint(OPEN_CHAT_KEYS)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(open) = &mut this.books.open {
                                open.at = i;
                            }
                            this.open_ask_chat(cx);
                        })),
                )
            })
            .child(
                div()
                    .min_w_0()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(match self.read_at(i) {
                        Some(at) => format!("{}. {at}", reads(cell)),
                        None => reads(cell),
                    }),
            );
        v_flex()
            .debug_selector(move || format!("runbook-cell-{i}"))
            .flex_none()
            .w_full()
            .gap_2()
            .pl_3()
            .border_l_2()
            .border_color(if here { theme.primary } else { theme.border })
            .child(bar)
            .children(body)
            .into_any_element()
    }

    /// The box, the questions asked so far and their answers.
    pub(super) fn ask_card(&self, i: usize, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let ask = self.books.asks.get(&i)?;
        let said = ask.convo.messages.iter().enumerate().filter_map(|(n, m)| {
            if m.text_md.is_empty() {
                return None;
            }
            let text = match m.role {
                ChatRole::User => div()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(theme.muted)
                    .child(m.text_md.clone()),
                _ => {
                    let id = SharedString::from(format!("devops-ask-{i}-{n}"));
                    let view = TextView::markdown(id, m.text_md.clone());
                    div().child(
                        view.selectable(true)
                            .style(crate::markdown::code_style())
                            .on_link_click(|url, ev, _, cx| {
                                crate::webview::open_click(url, ev, cx)
                            }),
                    )
                }
            };
            Some(text.flex_none().text_sm())
        });
        let waits = ask.convo.messages.iter().any(|m| {
            let calls = m.tool_calls.iter();
            calls
                .clone()
                .any(|c| c.state == ToolCallState::AwaitingConfirm)
                || (m.proposals.iter()).any(|p| p.state == pabrica_core::ProposalState::Proposed)
        });
        let note = match () {
            () if waits => Some("Claude waits for your answer. Alt+J opens it in Ask Claude."),
            () if ask.convo.busy => {
                Some("Claude is answering. Your next question can go after that.")
            }
            () => None,
        };
        let card = v_flex()
            .gap_2()
            .children(said.collect::<Vec<_>>())
            .children(note.map(|n| super::muted(n, theme)))
            .children((ask.convo.error.clone()).map(|e| div().text_color(theme.danger).child(e)))
            .child(Textarea::new(&ask.input));
        Some(card.into_any_element())
    }

    /// A new incident, when `pagerduty.open_runbook` is on: asks to show it if a runbook is for it.
    pub fn offer_runbook(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.books.on || !self.books.auto || self.books.open.is_some() {
            return;
        }
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::IncidentList).await;
            let _ = this.update(cx, |this, cx| {
                let Ok(pabrica_core::Reply::Incidents(list)) = got else {
                    return;
                };
                this.incidents = Some(Ok(list));
                this.books.read();
                let fits = this.incident(&id).map(|i| !this.books.fits(i).is_empty());
                if fits == Some(true) && this.books.open.is_none() {
                    cx.emit(DevopsEvent::Runbook(id));
                }
            });
        })
        .detach();
    }

    /// The runbook of the incident with `id`, once its page shows.
    pub fn show_offered(&mut self, id: &str, cx: &mut Context<Self>) {
        self.set_view(Some(DevopsView::Pagerduty), cx);
        self.open_runbook(id, cx);
    }

    fn chart_text(&self, p: usize, panel: &pabrica_config::MetricsPanel) -> String {
        match self.metrics_data.get(&(p, metrics::Part::Lines)) {
            None => "Loading".into(),
            Some(Err(e)) => e.clone(),
            Some(Ok(series)) => metrics::text(series, panel),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_canary_says_how_its_last_runs_ended() {
        let runs = |marks: &str| -> Vec<CanaryRun> {
            let one = |m| CanaryRun {
                at: chrono::Utc::now(),
                passed: match m {
                    'p' => Some(true),
                    'f' => Some(false),
                    _ => None,
                },
                reason: None,
            };
            marks.chars().map(one).collect()
        };
        for (marks, want) in [
            ("", "No run has ended yet."),
            ("rppf", "The last 2 runs passed."),
            ("fpp", "The last run failed."),
        ] {
            assert_eq!(canary_line(&runs(marks)).1, want);
        }
    }
}
