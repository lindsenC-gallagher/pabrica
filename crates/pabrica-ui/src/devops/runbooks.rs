//! A runbook on the PagerDuty view, in place of the list: its text, with the charts, logs, pods and
//! diagrams it names between. It only reads: a cell can become no other command than those of
//! charts, logs, pods and canaries. Its cells and its questions to Claude are in `notebook.rs`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Window, div,
};
use gpui_component::alert::Alert;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::text::TextView;
use gpui_component::{ActiveTheme, Selectable, Sizable, h_flex, v_flex};
use pabrica_config::{Cell, Check, Diagram, Runbook, runbooks_for};
use pabrica_core::devops::CanaryRun;
use pabrica_core::{Command, DevopsView, Incident, Timestamp};

use super::health::{self, Health};
use super::notebook::Asks;
use super::time_range::TimeRange;
use super::{DevopsPage, REFRESH_KEYS, TAB_HINT, hint, step};
use crate::detail::caret::{Motion, TextCursor, words};
use crate::reading_cursor::Move;

pub(super) const OPEN_KEYS: &str = "alt-v";
pub(super) const LINK_KEYS: &str = "g x";
/// The place of its cells among the panels, after any dashboard's.
pub(super) const BOOK: usize = usize::MAX;
/// The same for its charts, which are kept by panel only.
pub(super) const CHARTS: usize = 1 << 20;

/// The runbook files, and the one open.
pub(super) struct Books {
    pub on: bool,
    /// `pagerduty.open_runbook`.
    pub auto: bool,
    pub dir: PathBuf,
    good: Vec<(PathBuf, Runbook)>,
    bad: Vec<(PathBuf, String)>,
    pub open: Option<Open>,
    /// How each part of a diagram is, by its cell and id.
    health: HashMap<(usize, String), (Health, String)>,
    pub canaries: HashMap<usize, Result<Vec<CanaryRun>, String>>,
    /// Counts the runs, so an old answer is dropped.
    run: u64,
    /// The last run of each cell that ran, and when.
    pub ran: HashMap<usize, (u64, Timestamp)>,
    pub asks: Asks,
    /// Hears the answers to the questions.
    pub chats: Option<gpui::Task<()>>,
}

pub(super) struct Open {
    pub path: PathBuf,
    /// Every runbook for the incident, the best first.
    fits: Vec<PathBuf>,
    pub incident: String,
    /// The selected cell. One that is text means the next that is not.
    pub at: usize,
    pub scroll: ScrollHandle,
    /// The character cursor in its text, in vim style.
    pub chars: TextCursor,
}

impl Default for Books {
    fn default() -> Self {
        Self {
            on: false,
            auto: false,
            // A test never reads my own files.
            dir: match cfg!(test) {
                true => PathBuf::new(),
                false => pabrica_config::Paths::from_system().runbooks_dir(),
            },
            good: Vec::new(),
            bad: Vec::new(),
            open: None,
            health: HashMap::new(),
            canaries: HashMap::new(),
            run: 0,
            ran: HashMap::new(),
            asks: Asks::new(),
            chats: None,
        }
    }
}

impl Books {
    pub fn read(&mut self) {
        (self.good, self.bad) = Default::default();
        if !self.on {
            return;
        }
        for (path, got) in pabrica_config::load_runbooks(&self.dir) {
            match got {
                Ok(book) => self.good.push((path, book)),
                Err(e) => self.bad.push((path, e)),
            }
        }
    }

    pub fn get(&self, path: &Path) -> Result<&Runbook, String> {
        if let Some((_, book)) = self.good.iter().find(|(p, _)| p == path) {
            return Ok(book);
        }
        let bad = self.bad.iter().find(|(p, _)| p == path);
        Err(bad.map_or("This runbook file is gone.".into(), |(_, e)| e.clone()))
    }

    pub fn fits(&self, incident: &Incident) -> Vec<PathBuf> {
        let all = runbooks_for(&self.good, incident);
        all.into_iter().cloned().collect()
    }
}

/// A file with a mistake in it, in the words of the check that found it.
fn broken(i: usize, error: &str) -> Alert {
    Alert::error(("devops-book-error", i), error.to_owned())
}

impl DevopsPage {
    #[cfg(test)]
    pub(crate) fn runbooks_on(&self) -> bool {
        self.books.on
    }

    /// `features.runbooks` and `pagerduty.open_runbook`, from the shell at start and after each change of the config.
    pub fn set_runbooks(&mut self, on: bool, auto: bool, cx: &mut Context<Self>) {
        self.books.auto = auto;
        if self.books.on != on {
            self.books.on = on;
            self.books.open = None;
            self.books.read();
            cx.notify();
        }
    }

    /// Reads the files again, and the cells that ran.
    pub(super) fn load_runbooks(&mut self, cx: &mut Context<Self>) {
        self.books.read();
        let ran: Vec<usize> = self.books.ran.keys().copied().collect();
        self.run_cells(&ran, cx);
    }

    /// F5: reads the files again, and runs every cell. It sends no question.
    pub(super) fn run_all(&mut self, cx: &mut Context<Self>) {
        self.books.read();
        self.forget_cells();
        let all = self.book().map_or(0, |b| b.cells.len());
        self.run_cells(&(0..all).collect::<Vec<_>>(), cx);
    }

    /// The cells of the runbook that just opened.
    fn opened(&mut self, cx: &mut Context<Self>) {
        self.books.asks.clear();
        self.forget_cells();
        if self.book().is_some_and(|b| b.run_on_open) {
            self.run_all(cx);
        }
        cx.notify();
    }

    /// The key: the runbook of the incident with the cursor.
    pub(super) fn key_runbook(&mut self, cx: &mut Context<Self>) {
        if self.view != DevopsView::Pagerduty || !self.books.on || self.books.open.is_some() {
            return;
        }
        match self.pd.id.clone() {
            Some(id) => self.open_runbook(&id, cx),
            None => {
                self.error = Some("Select an incident first, with Alt+Down.".into());
                cx.notify();
            }
        }
    }

    pub(super) fn open_runbook(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(incident) = self.incident(id) else {
            let why = match &self.incidents {
                Some(Ok(_)) => "That incident is no longer in this list. Select one with Alt+Down.",
                Some(Err(_)) => {
                    "The incidents could not be read, so no runbook can open. F5 reads them again."
                }
                None => "The incidents are still loading.",
            };
            self.error = Some(why.into());
            return cx.notify();
        };
        let (fits, title) = (self.books.fits(incident), incident.numbered_title());
        let Some(path) = fits.first().cloned() else {
            self.error = Some("No runbook is for this incident.".into());
            return cx.notify();
        };
        self.error = None;
        self.pd.id = Some(id.to_owned());
        self.books.open = Some(Open {
            path,
            fits,
            incident: title,
            at: 0,
            scroll: ScrollHandle::new(),
            chars: TextCursor::default(),
        });
        self.opened(cx);
    }

    pub(super) fn close_runbook(&mut self, cx: &mut Context<Self>) {
        self.books.open = None;
        self.books.asks.clear();
        self.forget_cells();
        cx.notify();
    }

    fn show_runbook(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.books.open {
            open.path = path;
            open.at = 0;
            open.scroll = ScrollHandle::new();
            open.chars.reset();
            self.opened(cx);
        }
    }

    /// The next or previous of those that fit the incident.
    pub(super) fn step_runbook(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(open) = &self.books.open else { return };
        let at = open.fits.iter().position(|p| *p == open.path);
        let next = open.fits.get(step(at, open.fits.len(), forward)).cloned();
        if let Some(next) = next.filter(|n| *n != open.path) {
            self.show_runbook(next, cx);
        }
    }

    pub(super) fn scroll_runbook(&mut self, m: Move, window: &Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.books.open else {
            return;
        };
        let at = |open: &Open| (open.chars.at.clone(), open.scroll.offset());
        let (was, view) = (at(open), open.scroll.bounds());
        let gone = |b: gpui::Bounds<_>| b.bottom() <= view.top() || b.top() >= view.bottom();
        let step = matches!(m, Move::Lines(_) | Move::HalfPages(_));
        // Charts and lists have no text for the cursor: past the last text, the keys scroll to them.
        let past = step && open.chars.bounds(cx).is_some_and(gone);
        let read = !past && (open.chars).read(m, window.line_height(), &open.scroll, cx);
        if !read || at(open) == was {
            super::scroll_to(&open.scroll, m, window);
        }
        cx.notify();
    }

    /// `h`, `l`, `w`, `b`, `e`, `0` and `$` in its text.
    pub(super) fn runbook_motion(&mut self, m: Motion, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.books.open
            && open.chars.go(m, &open.scroll, cx)
        {
            cx.notify();
        }
    }

    fn forget_cells(&mut self) {
        self.books.ran.clear();
        self.books.canaries.clear();
        self.books.health.clear();
        self.panels.retain(|(d, _), _| *d != BOOK);
        self.metrics_data.retain(|(p, _), _| *p < CHARTS);
        self.metrics_legend.retain(|p, _| *p < CHARTS);
    }

    /// What its cells read: the runbook's own environment, else the one picked on the page.
    pub(super) fn book_env(&self, book: &Runbook) -> Option<String> {
        let own = book.environment.clone();
        own.or_else(|| self.cfg.current_target())
    }

    /// Reads the cells at `which` that read something.
    pub(super) fn run_cells(&mut self, which: &[usize], cx: &mut Context<Self>) {
        cx.notify();
        let Some(book) = self.book().cloned() else {
            return;
        };
        self.books.run += 1;
        let run = self.books.run;
        let fresh = move |this: &Self, i: usize| this.books.ran.get(&i).is_some_and(|r| r.0 == run);
        let env = self.book_env(&book);
        let secs = pabrica_config::duration_secs(&book.range).unwrap_or(3_600);
        let span = TimeRange::Last(secs).span(chrono::Utc::now().timestamp());
        // Checks that need the same read share it, so a namespace is listed once.
        type Parts = Vec<((usize, String), Check)>;
        let mut reads: Vec<(Command, Parts)> = Vec::new();
        let cells = book.cells.iter().enumerate();
        for (i, cell) in cells.filter(|(i, _)| which.contains(i)) {
            if matches!(cell, Cell::Text(_) | Cell::Ask(_)) {
                continue;
            }
            self.books.ran.insert(i, (run, chrono::Utc::now()));
            let still = move |this: &Self| fresh(this, i);
            match cell {
                Cell::Text(_) | Cell::Ask(_) => {}
                Cell::Canary(c) => {
                    self.books.canaries.remove(&i);
                    self.load_canary(i, &c.name, env.as_deref(), still, cx);
                }
                Cell::Diagram(d) => {
                    for (id, check) in &d.checks {
                        let Some(cmd) = health::command(check, env.as_deref(), span) else {
                            continue;
                        };
                        let part = ((i, id.clone()), check.clone());
                        match reads.iter_mut().find(|(c, _)| *c == cmd) {
                            Some((_, parts)) => parts.push(part),
                            None => reads.push((cmd, vec![part])),
                        }
                    }
                }
                Cell::Panel(panel) => {
                    self.load_panel((BOOK, i), panel, env.as_deref(), still, cx);
                }
                Cell::Chart(panel) => match &env {
                    Some(env) => self.query_panel(CHARTS + i, panel, env, span, still, cx),
                    None => {
                        let e = "Pick an environment first, or name one in the runbook.";
                        let key = (CHARTS + i, super::metrics::Part::Lines);
                        self.metrics_data.insert(key, Err(e.into()));
                    }
                },
            }
        }
        for (cmd, parts) in reads {
            let engine = self.engine.clone();
            cx.spawn(async move |this, cx| {
                let got = engine.call(cmd).await;
                let _ = this.update(cx, |this, cx| {
                    for (at, check) in parts {
                        if fresh(this, at.0) {
                            this.books.health.insert(at, health::judge(&check, &got));
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// "Read at 14:05", in the clock the page uses, for a cell that ran.
    pub(super) fn read_at(&self, i: usize) -> Option<String> {
        let (_, at) = self.books.ran.get(&i)?;
        let at = self.zone().wall(at.timestamp())?;
        Some(format!("Read at {}", at.format("%H:%M")))
    }

    /// How one part is now. An alarm is read from the incidents the page has.
    pub(super) fn part_health(&self, cell: usize, id: &str, check: &Check) -> (Health, String) {
        if let Check::Alarm(service) = check {
            return health::alarm(service, self.incidents.as_ref());
        }
        let known = self.books.health.get(&(cell, id.to_owned())).cloned();
        known.unwrap_or((Health::Unknown, "Loading...".into()))
    }

    /// A diagram's Mermaid source with the colours of now.
    fn coloured(&self, cell: usize, d: &Diagram, theme: &gpui_component::Theme) -> String {
        health::coloured(&d.flow, theme, |id| {
            let check = d.checks.get(id);
            check.map_or(Health::Unknown, |c| self.part_health(cell, id, c).0)
        })
    }

    /// The charts of the open runbook, each with the place of its answers.
    pub(super) fn book_charts(&self) -> Vec<(usize, &pabrica_config::MetricsPanel)> {
        let open = self.books.open.as_ref();
        let open = open.filter(|_| self.view == DevopsView::Pagerduty);
        let book = open.and_then(|o| self.books.get(&o.path).ok());
        let cells = book.map_or(&[][..], |b| &b.cells).iter().enumerate();
        cells
            .filter_map(|(i, c)| match c {
                Cell::Chart(panel) => Some((CHARTS + i, panel)),
                _ => None,
            })
            .collect()
    }

    /// `g x`: the links and the diagrams of the open runbook, to pick by key.
    pub(super) fn pick_book_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view != DevopsView::Pagerduty {
            return;
        }
        let Some(open) = &self.books.open else { return };
        let Ok(book) = self.books.get(&open.path) else {
            return;
        };
        let mut source = String::new();
        for (i, cell) in book.cells.iter().enumerate() {
            match cell {
                Cell::Text(text) => source.push_str(&format!("{text}\n\n")),
                Cell::Diagram(d) => {
                    let flow = self.coloured(i, d, cx.theme());
                    source.push_str(&format!("```mermaid\n{flow}\n```\n\n"));
                }
                Cell::Chart(_) | Cell::Panel(_) | Cell::Canary(_) | Cell::Ask(_) => {}
            }
        }
        let items = crate::markdown::picks(&source, crate::markdown::default_renderer(), cx);
        crate::link_picker::open(items, window, cx);
    }

    fn diagram_card(&self, i: usize, d: &Diagram, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let rows = d.checks.iter().map(|(id, check)| {
            let (health, why) = self.part_health(i, id, check);
            h_flex()
                .gap_2()
                .text_sm()
                .child(
                    div()
                        .flex_none()
                        .size_2()
                        .rounded_full()
                        .bg(health.colours(theme).0),
                )
                .child(div().flex_none().child(id.clone()))
                .child(
                    div()
                        .min_w_0()
                        .text_color(theme.muted_foreground)
                        .child(format!("{}: {why}", health.label())),
                )
        });
        v_flex()
            .debug_selector(|| "runbook-diagram".into())
            .gap_1()
            .child(crate::markdown::diagram(
                format!("devops-book-diagram-{i}").into(),
                self.coloured(i, d, theme),
                &crate::markdown::InApp,
                theme.is_dark(),
                cx,
            ))
            .children(rows.collect::<Vec<_>>())
            .into_any_element()
    }

    /// Above the incidents: each file that cannot be read, and why.
    pub(super) fn broken_runbooks(&self) -> Vec<AnyElement> {
        let bad = self.books.bad.iter().enumerate();
        bad.map(|(i, (_, e))| broken(i, e).into_any_element())
            .collect()
    }

    /// The button on an incident that has a runbook.
    pub(super) fn runbook_button(
        &self,
        incident: &Incident,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> Option<Button> {
        self.books.fits(incident).first()?;
        let id = incident.id.clone();
        Some(
            Button::new(SharedString::from(format!("devops-pd-book-{id}")))
                .debug_selector(|| "pd-runbook".into())
                .label("Open runbook")
                .xsmall()
                .ghost()
                .when(selected, |b| b.child(hint(OPEN_KEYS)))
                .on_click(cx.listener(move |this, _, _, cx| this.open_runbook(&id, cx))),
        )
    }

    pub(super) fn render_runbook(
        &mut self,
        keyed: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.books.open.as_ref()?.chars.begin(cx);
        let drawn = self.draw_runbook(cx);
        let (_, again) = self.books.open.as_mut()?.chars.end(keyed, cx);
        if again {
            cx.notify();
        }
        drawn
    }

    fn draw_runbook(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.books.open.as_ref()?;
        let theme = cx.theme().clone();
        let book = self.books.get(&open.path);
        let toolbar = h_flex()
            .px_3()
            .py_2()
            .gap_2()
            .flex_wrap()
            .child(
                Button::new("devops-book-back")
                    .label("Incidents")
                    .icon(gpui_component::IconName::ArrowLeft)
                    .child(hint("escape"))
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.close_runbook(cx))),
            )
            .child(
                Button::new("devops-book-refresh")
                    .label("Run all")
                    .child(hint(REFRESH_KEYS))
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.run_all(cx))),
            )
            .child(
                Button::new("devops-book-links")
                    .label("Links")
                    .child(hint(LINK_KEYS))
                    .small()
                    .ghost()
                    .tooltip("The links and diagrams of this runbook")
                    .on_click(cx.listener(|this, _, w, cx| this.pick_book_link(w, cx))),
            )
            .when(open.fits.len() > 1, |bar| {
                let tabs = open.fits.iter().enumerate().map(|(i, path)| {
                    let title = self.books.get(path).map_or_else(
                        |_| {
                            path.file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into()
                        },
                        |b| b.title.clone(),
                    );
                    let to = path.clone();
                    Button::new(("devops-book-tab", i))
                        .label(title)
                        .small()
                        .selected(*path == open.path)
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.show_runbook(to.clone(), cx)),
                        )
                });
                bar.children(tabs.collect::<Vec<_>>())
                    .child(crate::keymap::key_hint(TAB_HINT))
            });
        let muted = |text: String| {
            div()
                .flex_none()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(words(text))
        };
        let mut page = div()
            .id("devops-book")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&open.scroll)
            .px_3()
            .pb_3()
            .gap_3();
        match book {
            Err(e) => page = page.child(broken(0, &e)),
            Ok(book) => {
                let env = self.book_env(book);
                let env = env.unwrap_or_else(|| "no environment".into());
                page = page
                    .child(
                        div()
                            .debug_selector(|| "runbook".into())
                            .flex_none()
                            .text_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(words(book.title.clone())),
                    )
                    .child(muted(format!(
                        "{}. Reads {env}, the last {}. Alt+Down selects a cell, Ctrl+Enter runs it, Shift+Enter also goes to the next.",
                        open.incident, book.range,
                    )));
                for (i, cell) in book.cells.iter().enumerate() {
                    let ran = self.books.ran.contains_key(&i);
                    let body = match cell {
                        Cell::Text(text) => {
                            let id = SharedString::from(format!("devops-book-text-{i}"));
                            let vim = crate::keymap::ActiveKeys::get(cx).vim();
                            let mut docs = open.chars.docs.borrow_mut();
                            let state = vim.then(|| docs.view_for(id.clone(), text)).flatten();
                            drop(docs);
                            let view = match state {
                                Some(state) => TextView::new(&state),
                                None => TextView::markdown(id, text.clone()),
                            };
                            let view = view
                                .selectable(true)
                                .style(crate::markdown::code_style())
                                .on_link_click(|url, ev, _, cx| {
                                    crate::webview::open_click(url, ev, cx)
                                });
                            page = page.child(div().flex_none().child(view));
                            continue;
                        }
                        Cell::Ask(_) => self.ask_card(i, cx),
                        _ if !ran => None,
                        Cell::Canary(_) => Some(self.canary_card(i, cx)),
                        Cell::Chart(panel) => Some(
                            self.metric_card(BOOK, CHARTS + i, panel, cx)
                                .into_any_element(),
                        ),
                        Cell::Diagram(d) => Some(self.diagram_card(i, d, cx)),
                        Cell::Panel(panel) => {
                            let card = v_flex()
                                .border_1()
                                .border_color(theme.border)
                                .rounded_md()
                                .p_2()
                                .gap_1()
                                .when(!panel.title().is_empty(), |c| {
                                    c.child(
                                        div()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .child(panel.title().to_owned()),
                                    )
                                });
                            let card = self.panel_body(card, (BOOK, i), i, &theme, cx);
                            Some(card.into_any_element())
                        }
                    };
                    page = page.child(self.cell_frame(i, cell, body, cx));
                }
            }
        }
        Some(
            v_flex()
                .size_full()
                .child(toolbar)
                .child(page)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
#[path = "runbooks_tests.rs"]
mod tests;
