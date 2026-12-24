//! The Timesheet page: the week's Outlook events matched to OnePlan tasks by the rules in
//! `<config>/timesheet/config.yml`, reviewed on a Monday-to-Friday grid, then the hours by task
//! and day. Outlook and OnePlan are read, and OnePlan filled, by scripts run inside their own
//! signed-in web tabs (`webview::bridge`). Nothing is ever submitted. See `docs/specs/timesheet.md`.

mod files;
mod keys;

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Styled, Subscription, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::{ActiveTheme, Disableable as _, Sizable, h_flex, v_flex};
use pabrica_timesheet::jiff::civil::Date;
use pabrica_timesheet::jiff::{Span, Zoned};
use pabrica_timesheet::oneplan::{self, OnePlanWeek, SyncResult};
use pabrica_timesheet::script::{self, ScriptEvent};
use pabrica_timesheet::{
    Config, ConfigFile, EventOverride, Match, MatchRule, Row, Summary, WeekState, format_hours,
    monday_of, outlook, parse_hours,
};
use serde_json::Value;

use crate::webview::bridge;

pub use files::*;
use keys::CONTEXT;

/// A script running in a web tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    Outlook,
    Sync,
    /// Reading OnePlan's lines before a fill.
    FillRead,
    Fill,
}

impl Job {
    fn site(self) -> bridge::Site {
        match self {
            Job::Outlook => outlook::is_outlook_host,
            _ => oneplan::is_oneplan_host,
        }
    }

    fn url(self) -> &'static str {
        match self {
            Job::Outlook => outlook::OUTLOOK_URL,
            _ => oneplan::ONEPLAN_URL,
        }
    }

    fn app(self) -> &'static str {
        match self {
            Job::Outlook => "Outlook",
            _ => "OnePlan",
        }
    }

    /// How long to wait for the script's end.
    fn timeout(self) -> Duration {
        Duration::from_secs(match self {
            Job::Fill => 300,
            _ => 60,
        })
    }
}

struct Running {
    job: Job,
    id: String,
    progress: String,
    _task: gpui::Task<()>,
}

pub struct TimesheetPage {
    pub(crate) dir: PathBuf,
    pub(crate) config: Option<Config>,
    pub(crate) config_error: Option<String>,
    pub(crate) monday: Date,
    pub(crate) week: WeekState,
    /// The event being edited, by key.
    pub(crate) selected: Option<String>,
    /// The matrix cell being edited: task id and date.
    pub(crate) cell: Option<(String, Date)>,
    hours: Entity<InputState>,
    /// The box has hours that were not applied.
    typed: bool,
    _subs: [Subscription; 2],
    running: Option<Running>,
    pub(crate) note: Option<String>,
    pub(crate) error: Option<String>,
    /// OnePlan's last answer for this week, kept for a fill.
    oneplan: Option<OnePlanWeek>,
    pub(crate) sync: Option<SyncResult>,
    pub(crate) confirm_fill: bool,
    /// The task picker's cursor while `t` has it open.
    picking: Option<usize>,
    scroll: gpui::ScrollHandle,
    /// Scroll the cursor into view at the next paint.
    reveal: Rc<Cell<bool>>,
    focus: FocusHandle,
}

impl Focusable for TimesheetPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn today(config: Option<&Config>) -> Date {
    let now = Zoned::now();
    match config {
        Some(c) => now.with_time_zone(c.timezone.clone()).date(),
        None => now.date(),
    }
}

fn add_days(d: Date, n: i64) -> Date {
    d.checked_add(Span::new().days(n)).unwrap_or(d)
}

/// "21 Dec 2026".
fn long_date(d: Date) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let m = MONTHS[usize::try_from(d.month() - 1).unwrap_or(0)];
    format!("{} {m} {}", d.day(), d.year())
}

impl TimesheetPage {
    pub fn new(dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        keys::bind(cx);
        let hours = cx.new(|cx| InputState::new(window, cx).placeholder("Hours, like 1.5 or 90m"));
        let enter = cx.subscribe_in(&hours, window, |this, _, ev, window, cx| {
            if let InputEvent::Change = ev {
                this.typed = true;
                cx.notify();
            }
            if let InputEvent::PressEnter { .. } = ev {
                this.apply_hours(cx);
                if this.error.is_none() {
                    window.focus(&this.focus, cx);
                }
            }
        });
        // The hours box goes when nothing is picked; if it had the keys, no key worked after.
        let lost = cx.on_focus_lost(window, |this, window, cx| {
            if this.hours.focus_handle(cx).is_focused(window) {
                window.focus(&this.focus, cx);
            }
        });
        let mut page = Self {
            dir,
            config: None,
            config_error: None,
            monday: monday_of(today(None)),
            week: WeekState::default(),
            selected: None,
            cell: None,
            hours,
            typed: false,
            _subs: [enter, lost],
            running: None,
            note: None,
            error: None,
            oneplan: None,
            sync: None,
            confirm_fill: false,
            picking: None,
            scroll: Default::default(),
            reveal: Default::default(),
            focus: cx.focus_handle(),
        };
        page.reload(cx);
        let names = |p: &Self, _: &App| {
            let names = p.typing().map(|_| "timesheet hours".to_owned());
            names.into_iter().collect()
        };
        crate::recovery::keep(&cx.entity(), cx, Self::lost);
        crate::unsaved::watch(&cx.entity(), cx, names, |p, _, cx| p.apply_hours(cx));
        page
    }

    /// What the hours typed and not applied are for.
    fn typing(&self) -> Option<String> {
        if !self.typed {
            return None;
        }
        if let Some((task, date)) = &self.cell {
            return Some(format!("{} on {}", self.task_name(task), long_date(*date)));
        }
        let key = self.selected.as_ref()?;
        let row = self.rows().into_iter().find(|r| r.key == *key);
        Some(row.map_or_else(
            || "an event".to_owned(),
            |r| format!("\"{}\" on {}", r.event.subject, long_date(r.event.date)),
        ))
    }

    /// For the recovery file.
    fn lost(&self, cx: &App) -> Vec<crate::recovery::Lost> {
        let hours = self.typing().map(|what| crate::recovery::Lost {
            kind: crate::recovery::BOX.into(),
            name: format!("the timesheet hours for {what}"),
            text: self.hours.read(cx).value().to_string(),
            base: None,
        });
        hours.into_iter().collect()
    }

    /// Reads the rules file and the week again, as on each visit.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        match load_config(&self.dir) {
            Ok(c) => {
                self.config = c;
                self.config_error = None;
            }
            Err(e) => {
                self.config = None;
                self.config_error = Some(e);
            }
        }
        self.week = load_week(&self.dir, self.monday);
        cx.notify();
    }

    pub(crate) fn go_week(&mut self, monday: Date, cx: &mut Context<Self>) {
        self.monday = monday_of(monday);
        self.week = load_week(&self.dir, self.monday);
        self.selected = None;
        self.cell = None;
        self.oneplan = None;
        self.confirm_fill = false;
        self.picking = None;
        self.note = None;
        self.error = None;
        cx.notify();
    }

    fn save_week(&mut self) {
        if let Err(e) = save_week(&self.dir, self.monday, &self.week) {
            self.error = Some(e);
        }
    }

    pub(crate) fn rows(&self) -> Vec<Row> {
        self.config
            .as_ref()
            .and_then(|c| self.week.rows(c).ok())
            .unwrap_or_default()
    }

    pub(crate) fn summary(&self) -> Option<Result<Summary, String>> {
        let c = self.config.as_ref()?;
        Some(self.week.summary(c, self.monday).map_err(|e| e.to_string()))
    }

    pub(crate) fn set_override(&mut self, key: &str, o: EventOverride, cx: &mut Context<Self>) {
        self.week.set_override(key, o);
        self.save_week();
        cx.notify();
    }

    fn current_override(&self, key: &str) -> EventOverride {
        self.week.overrides.get(key).cloned().unwrap_or_default()
    }

    pub(crate) fn set_day_type(
        &mut self,
        date: Date,
        task: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.week.set_day_type(date, task);
        self.save_week();
        cx.notify();
    }

    /// Enter in the hours box: the picked event's hours, or the picked cell's manual hours.
    pub(crate) fn apply_hours(&mut self, cx: &mut Context<Self>) {
        let text = self.hours.read(cx).value().to_string();
        let Some(h) = parse_hours(&text) else {
            self.error = Some(format!("\"{text}\" is not a number of hours"));
            return cx.notify();
        };
        self.error = None;
        self.note = None;
        self.typed = false;
        if let Some(key) = self.selected.clone() {
            let mut o = self.current_override(&key);
            o.hours = (h > 0.0).then_some(h);
            self.set_override(&key, o, cx);
        } else if let Some((task, date)) = self.cell.clone() {
            self.week.set_manual(&task, date, h);
            if h > 0.0 && self.week.day_types.contains_key(&date) {
                self.note = Some(
                    "Saved, but these hours do not count: the day is marked as a holiday or leave. D on it changes that.".into(),
                );
            }
            self.save_week();
            cx.notify();
        }
    }

    pub(crate) fn select_event(
        &mut self,
        key: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cell = None;
        self.picking = None;
        let hours = key
            .as_ref()
            .and_then(|k| self.week.overrides.get(k))
            .and_then(|o| o.hours)
            .map(|h| h.to_string())
            .unwrap_or_default();
        self.hours
            .update(cx, |s, cx| s.set_value(hours, window, cx));
        self.typed = false;
        self.selected = key;
        cx.notify();
    }

    pub(crate) fn select_cell(
        &mut self,
        task: String,
        date: Date,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = None;
        self.picking = None;
        let hours = self
            .week
            .manual
            .get(&task)
            .and_then(|d| d.get(&date))
            .map(|h| h.to_string())
            .unwrap_or_default();
        self.hours
            .update(cx, |s, cx| s.set_value(hours, window, cx));
        self.typed = false;
        self.cell = Some((task, date));
        cx.notify();
    }

    /// Adds a rule that gives events containing `subject` to `task`, at the top so it wins.
    pub(crate) fn add_rule(&mut self, subject: &str, task: &str, cx: &mut Context<Self>) {
        let rule = pabrica_timesheet::EventRule {
            matcher: MatchRule::Contains(subject.trim().to_lowercase()),
            task: Some(task.to_owned()),
            ignore: false,
        };
        let added = self.edit_config(cx, |file| {
            file.events.insert(0, rule);
            Ok(())
        });
        if added.is_some() {
            self.note = Some(format!(
                "Added a rule: events containing \"{}\" go to {}.",
                subject.trim(),
                self.task_name(task)
            ));
        }
    }

    /// Changes the rules file; `None`, with the error shown, if it cannot.
    fn edit_config<T>(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut ConfigFile) -> Result<T, String>,
    ) -> Option<(T, files::Edited)> {
        cx.notify();
        match files::edit_config(&self.dir, edit) {
            Ok((out, edited)) => {
                self.config = Some(edited.config.clone());
                self.error = None;
                Some((out, edited))
            }
            Err(e) => {
                self.error = Some(e);
                None
            }
        }
    }

    /// Why task `id` has to stay: a day of the shown week is marked with it.
    fn day_using(&self, id: &str) -> Option<String> {
        let (day, _) = (self.week.day_types.iter())
            .find(|(d, t)| *t == id && monday_of(**d) == self.monday)?;
        Some(format!(
            "{} is marked as {}. Set that day to normal first.",
            day.strftime("%a %-d %b"),
            self.task_name(id)
        ))
    }

    /// Whether the page's task `id` is ignored; an ignored name with no task is its own id.
    fn is_ignored(&self, id: &str) -> bool {
        self.config
            .as_ref()
            .is_some_and(|c| c.file.ignores(&self.task_name(id)))
    }

    /// Ignores a task, or takes it back into use.
    pub(crate) fn toggle_ignored(&mut self, id: &str, cx: &mut Context<Self>) {
        let (name, in_use) = (self.task_name(id), self.day_using(id));
        let toggled = self.edit_config(cx, |file| match in_use {
            Some(why) if !file.ignores(&name) => Err(why),
            _ => Ok(file.toggle_ignored(&name)),
        });
        if let Some((now, _)) = toggled {
            self.note = Some(if now {
                format!(
                    "Ignoring {name}: no rule gives it events and a fill leaves its line alone."
                )
            } else {
                format!("Using {name} again.")
            });
        }
    }

    /// Moves the picked matrix task one place; it stays picked.
    pub(crate) fn move_task(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some((task, _)) = self.cell.clone() else {
            return;
        };
        if !self.is_ignored(&task) {
            self.edit_config(cx, |file| Ok(file.move_task(&task, down)));
        }
    }

    /// `x`: leaves the picked event out, or ignores the picked task; again puts it back.
    pub(crate) fn leave_out(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.selected.clone() {
            let mut o = self.current_override(&key);
            o.skip = !o.skip;
            self.set_override(&key, o, cx);
        } else if let Some((task, _)) = self.cell.clone() {
            self.toggle_ignored(&task, cx);
        }
    }

    fn task_name(&self, id: &str) -> String {
        self.config
            .as_ref()
            .and_then(|c| c.task(id))
            .map_or_else(|| id.to_owned(), |t| t.name.clone())
    }

    pub(crate) fn create_config(&mut self, cx: &mut Context<Self>) {
        match create_config(&self.dir) {
            Ok(c) => {
                self.config = Some(c);
                self.config_error = None;
                self.note = Some(format!("Made {}.", config_path(&self.dir).display()));
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    /// Runs a job's script in its web tab, opening the tab first when there is none.
    fn start(&mut self, job: Job, make: impl FnOnce(&str) -> String, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        self.error = None;
        let Some(pane) = bridge::find(job.site(), cx) else {
            crate::webview::open_here(job.url(), cx);
            self.note = Some(format!(
                "Opened {} in a web tab. Sign in there if it asks, come back here (Alt+W), then press the button again.",
                job.app()
            ));
            return cx.notify();
        };
        let url = pane.read(cx).url().to_owned();
        if !bridge::on_site(&url, job.site()) {
            self.note = None;
            self.error = Some(format!(
                "The {} tab is on {}. Finish signing in there, then press the button again.",
                job.app(),
                crate::webview::host_of(&url).unwrap_or(url)
            ));
            return cx.notify();
        }
        let Some((id, rx)) = bridge::run(&pane, job.site(), make, cx) else {
            self.error = Some(format!(
                "The {} tab is still opening. Try again in a moment.",
                job.app()
            ));
            return cx.notify();
        };
        crate::telemetry::ui(
            cx,
            "timesheet.script",
            Some(url),
            serde_json::json!({ "job": format!("{job:?}") }),
        );
        let task = cx.spawn(async move |this, cx| {
            let timeout = cx.background_executor().timer(job.timeout());
            let messages = async {
                while let Ok(body) = rx.recv_async().await {
                    let Some(event) = script::parse_event(&body) else {
                        continue;
                    };
                    let done = matches!(event, ScriptEvent::Done(_));
                    if this
                        .update(cx, |this, cx| this.on_event(job, event, cx))
                        .is_err()
                        || done
                    {
                        return true;
                    }
                }
                false
            };
            let finished = first(messages, timeout).await;
            let _ = this.update(cx, |this, cx| {
                if !finished && this.running.as_ref().is_some_and(|r| r.job == job) {
                    if let Some(r) = this.running.take() {
                        bridge::forget(&r.id, cx);
                    }
                    this.error = Some(format!(
                        "No answer from {} after {}s. Check its tab is signed in, then try again.",
                        job.app(),
                        job.timeout().as_secs()
                    ));
                    cx.notify();
                }
            });
        });
        self.note = None;
        self.running = Some(Running {
            job,
            id,
            progress: format!("Asking {}...", job.app()),
            _task: task,
        });
        cx.notify();
    }

    fn on_event(&mut self, job: Job, event: ScriptEvent, cx: &mut Context<Self>) {
        match event {
            ScriptEvent::Progress(p) => {
                if let Some(r) = &mut self.running {
                    r.progress = p;
                }
            }
            ScriptEvent::Done(result) => {
                self.running = None;
                match result {
                    Ok(v) => self.finish(job, &v, cx),
                    Err(e) => self.error = Some(format!("{}: {e}", job.app())),
                }
            }
        }
        cx.notify();
    }

    /// A script's result, by job.
    pub(crate) fn finish(&mut self, job: Job, result: &Value, cx: &mut Context<Self>) {
        match job {
            Job::Outlook => self.took_outlook(result),
            Job::Sync => self.took_sync(result, cx),
            Job::FillRead => self.took_fill_read(result, cx),
            Job::Fill => {
                let o = script::parse_fill(result);
                let mut note = format!(
                    "Saved {} cells on OnePlan (after clearing {}), and ticked {} rows. Check the timesheet there and submit it yourself.",
                    o.filled, o.cleared, o.ticked
                );
                if let Some(w) = o.tick_warning {
                    note.push(' ');
                    note.push_str(&w);
                }
                self.note = Some(note);
                if let Some(p) = bridge::find(oneplan::is_oneplan_host, cx) {
                    let url = p.read(cx).url().to_owned();
                    crate::webview::open_here(&url, cx);
                }
            }
        }
    }

    pub(crate) fn took_outlook(&mut self, result: &Value) {
        match outlook::parse_read(result) {
            Ok((items, via)) => {
                let (json, all_day) = outlook::to_events_json(&items);
                self.week.events_json = Some(json);
                self.week.read_at = Some(Zoned::now().timestamp().to_string());
                self.week.read_via = Some(via.clone());
                self.week.all_day = all_day;
                let n = self.rows().len();
                self.note = Some(format!("Read {n} events from Outlook ({via})."));
                self.save_week();
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn took_sync(&mut self, result: &Value, cx: &mut Context<Self>) {
        let week = match oneplan::parse_week(result) {
            Ok(w) => w,
            Err(e) => return self.error = Some(e),
        };
        let Some(c) = &self.config else { return };
        let lines = oneplan::current_period(&week.initial.periods)
            .and_then(|p| week.lines.get(&p.period_id))
            .or_else(|| week.lines.values().next());
        let Some(lines) = lines else {
            return self.error = Some("OnePlan returned no current timesheet period.".into());
        };
        let (tasks, excluded) = oneplan::lines_to_tasks(&lines.data, today(Some(c)));
        if tasks.is_empty() {
            return self.error = Some("OnePlan returned no current tasks for this period.".into());
        }
        let merged = self.edit_config(cx, |file| {
            let ignored = tasks.iter().filter(|t| file.ignores(&t.name)).count();
            Ok((oneplan::merge_tasks(file, &tasks), ignored))
        });
        let Some(((mut r, ignored), _)) = merged else {
            return;
        };
        r.excluded = excluded;
        let mut note = format!("Synced {} OnePlan tasks.", tasks.len() - ignored);
        if ignored > 0 {
            note.push_str(&format!(" Skipped {ignored} ignored."));
        }
        if !r.added.is_empty() {
            note.push_str(&format!(" Added: {}.", r.added.join(", ")));
        }
        if !r.excluded.is_empty() {
            let past: Vec<String> = r
                .excluded
                .iter()
                .map(|(n, d)| format!("{n} (due {d})"))
                .collect();
            note.push_str(&format!(" Left out as past due: {}.", past.join(", ")));
        }
        self.note = Some(note);
        self.oneplan = Some(week);
        self.sync = Some(r);
    }

    /// The hours to fill, by OnePlan line name then date.
    fn hours_to_fill(
        &self,
    ) -> Result<std::collections::BTreeMap<String, std::collections::BTreeMap<Date, f64>>, String>
    {
        let s = self.summary().ok_or("No rules file yet.")??;
        Ok(pabrica_timesheet::hours_by_name(&s))
    }

    fn took_fill_read(&mut self, result: &Value, cx: &mut Context<Self>) {
        let week = match oneplan::parse_week(result) {
            Ok(w) => w,
            Err(e) => return self.error = Some(e),
        };
        let today = today(self.config.as_ref());
        let plan = self.hours_to_fill().and_then(|h| {
            let ignored = |name: &str| (self.config.iter()).any(|c| c.file.ignores(name));
            oneplan::plan_fill(&week, self.monday, &h, today, ignored)
        });
        self.oneplan = Some(week);
        let plan = match plan {
            Ok(p) => p,
            Err(e) => return self.error = Some(e),
        };
        let mut warn = Vec::new();
        if !plan.missing.is_empty() {
            warn.push(format!("No OnePlan line for: {}.", plan.missing.join(", ")));
        }
        if !plan.skipped.is_empty() {
            let d: Vec<String> = plan.skipped.iter().map(Date::to_string).collect();
            warn.push(format!("No OnePlan period covers {}.", d.join(", ")));
        }
        let js = script::oneplan_fill(&plan);
        self.start(Job::Fill, |id| script::wrap(id, &js), cx);
        if !warn.is_empty() {
            self.error = Some(warn.join(" "));
        }
    }

    pub(crate) fn read_outlook(&mut self, cx: &mut Context<Self>) {
        let Some(c) = &self.config else { return };
        let (a, b) = outlook::week_range(self.monday, &c.timezone);
        let js = script::outlook_read(a, b);
        self.start(Job::Outlook, |id| script::wrap(id, &js), cx);
    }

    fn read_oneplan(&mut self, job: Job, cx: &mut Context<Self>) {
        let js = script::oneplan_read(&oneplan::full_week(self.monday));
        self.start(job, |id| script::wrap(id, &js), cx);
    }

    pub(crate) fn remove_task(&mut self, id: &str, cx: &mut Context<Self>) {
        let in_use = self.day_using(id);
        let removed = self.edit_config(cx, |file| match in_use {
            Some(why) => Err(why),
            None => Ok(oneplan::remove_task(file, id, None)),
        });
        let Some((dropped, edited)) = removed else {
            return;
        };
        let this = cx.entity().downgrade();
        crate::undo::push(
            format!("Removed task {} and its rules", crate::undo::quoted(id)),
            move |cx| {
                let _ = this.update(cx, |this, cx| {
                    match files::undo_edit(&this.dir, &edited) {
                        Ok(c) => this.config = Some(c),
                        Err(e) => this.error = Some(e),
                    }
                    cx.notify();
                });
            },
            cx,
        );
        if let Some(s) = &mut self.sync {
            s.removable.retain(|(t, _, _)| t != id);
        }
        self.note = Some(format!("Removed {id} and {dropped} rules for it."));
    }
}

/// Whichever finishes first: the message loop (its answer) or the timer (false).
async fn first(
    a: impl std::future::Future<Output = bool>,
    b: impl std::future::Future<Output = ()>,
) -> bool {
    use std::task::Poll;
    let (mut a, mut b) = (std::pin::pin!(a), std::pin::pin!(b));
    std::future::poll_fn(|cx| {
        if let Poll::Ready(v) = a.as_mut().poll(cx) {
            return Poll::Ready(v);
        }
        if b.as_mut().poll(cx).is_ready() {
            return Poll::Ready(false);
        }
        Poll::Pending
    })
    .await
}

// ---- Rendering ----

fn match_label(m: &Match, page: &TimesheetPage) -> (String, Kind) {
    match m {
        Match::Task { task, .. } => (page.task_name(task), Kind::Matched),
        Match::Ignore { .. } => ("Left out".to_owned(), Kind::Ignored),
        Match::Unmatched => ("No rule: pick a task".to_owned(), Kind::Unmatched),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Matched,
    Ignored,
    Unmatched,
}

fn time_of(t: pabrica_timesheet::jiff::Timestamp, c: &Config) -> String {
    let z = t.to_zoned(c.timezone.clone());
    format!("{:02}:{:02}", z.hour(), z.minute())
}

impl TimesheetPage {
    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let busy = self.running.is_some();
        let has_config = self.config.is_some();
        let label = format!("Week of {}", long_date(self.monday));
        h_flex()
            .px_3()
            .py_2()
            .gap_2()
            .items_center()
            .flex_wrap()
            .border_b_1()
            .border_color(theme.border)
            .child(
                Button::new("ts-prev")
                    .label("<")
                    .tooltip("Week before ([)")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| this.go_week(add_days(this.monday, -7), cx))),
            )
            .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(label))
            .child(
                Button::new("ts-next")
                    .label(">")
                    .tooltip("Week after (])")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| this.go_week(add_days(this.monday, 7), cx))),
            )
            .child(
                Button::new("ts-this")
                    .label("This week")
                    .child(crate::keymap::key_hint("0"))
                    .tooltip("Back to this week")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let t = today(this.config.as_ref());
                        this.go_week(t, cx)
                    })),
            )
            .child(div().w(px(12.0)))
            .child(
                Button::new("ts-outlook")
                    .label("Read this week from Outlook")
                    .child(crate::keymap::key_hint("O"))
                    .tooltip("Reads your calendar in the signed-in Outlook web tab. Opens the tab first if there is none.")
                    .outline()
                    .small()
                    .disabled(busy || !has_config)
                    .on_click(cx.listener(|this, _, _, cx| this.read_outlook(cx))),
            )
            .child(
                Button::new("ts-sync")
                    .label("Sync tasks from OnePlan")
                    .child(crate::keymap::key_hint("Shift+S"))
                    .tooltip("Adds OnePlan's timesheet lines to the rules file, in OnePlan's order until you move one.")
                    .ghost()
                    .small()
                    .disabled(busy || !has_config)
                    .on_click(cx.listener(|this, _, _, cx| this.sync_tasks(cx))),
            )
            .child(
                Button::new("ts-fill")
                    .label("Fill OnePlan")
                    .child(crate::keymap::key_hint("Shift+F"))
                    .tooltip("Saves the hours below into OnePlan's timesheet. You submit it yourself.")
                    .outline()
                    .small()
                    .disabled(busy || !has_config)
                    .on_click(cx.listener(|this, _, _, cx| this.ask_fill(cx))),
            )
            .child(
                Button::new("ts-open-outlook")
                    .label("Outlook")
                    .child(crate::keymap::key_hint("Shift+O"))
                    .tooltip("Open Outlook's calendar in a web tab")
                    .ghost()
                    .xsmall()
                    .on_click(|_, _, cx| crate::webview::open_here(outlook::OUTLOOK_URL, cx)),
            )
            .child(
                Button::new("ts-open-oneplan")
                    .label("OnePlan")
                    .child(crate::keymap::key_hint("P"))
                    .tooltip("Open OnePlan in a web tab")
                    .ghost()
                    .xsmall()
                    .on_click(|_, _, cx| crate::webview::open_here(oneplan::ONEPLAN_URL, cx)),
            )
    }

    fn status(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let mut col = v_flex().px_3().gap_1().text_xs();
        if let Some(r) = &self.running {
            col = col.child(div().text_color(theme.muted_foreground).child(format!(
                "{}: {}",
                r.job.app(),
                r.progress
            )));
        }
        if let Some(e) = &self.error {
            col = col.child(div().text_color(theme.danger).child(e.clone()));
        }
        if let Some(n) = &self.note {
            col = col.child(div().text_color(theme.muted_foreground).child(n.clone()));
        }
        if self.confirm_fill {
            col = col.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().text_color(theme.warning).child(
                        "This clears Monday to Sunday on OnePlan, then saves the hours below. Nothing is submitted.",
                    ))
                    .child(
                        Button::new("ts-fill-yes")
                            .label("Fill")
                            .child(crate::keymap::key_hint("Y"))
                            .tooltip("Fill OnePlan now")
                            .primary()
                            .xsmall()
                            .on_click(cx.listener(|this, _, _, cx| this.fill(cx))),
                    )
                    .child(
                        Button::new("ts-fill-no")
                            .label("Cancel")
                            .child(crate::keymap::key_hint("Esc"))
                            .tooltip("Leave OnePlan as it is")
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_fill = false;
                                cx.notify();
                            })),
                    ),
            );
        }
        if let Some(s) = &self.sync {
            for (i, (id, name, rules)) in s.removable.iter().enumerate() {
                let id2 = id.clone();
                col = col.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(format!(
                            "{name} is no longer on OnePlan ({rules} rules point at it)."
                        ))
                        .child(
                            Button::new(("ts-remove", i))
                                .label("Remove it and its rules")
                                .ghost()
                                .xsmall()
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.remove_task(&id2, cx)),
                                ),
                        ),
                );
            }
        }
        if !self.week.all_day.is_empty() {
            col = col.child(div().text_color(theme.muted_foreground).child(format!(
                "All-day events left out: {}. Mark a holiday or leave day on its column instead.",
                self.week.all_day.join(", ")
            )));
        }
        col
    }

    fn no_config(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let mut col = v_flex().p_4().gap_3().text_sm().child(format!(
            "The Timesheet page needs a rules file at {}.",
            config_path(&self.dir).display()
        ));
        if let Some(e) = &self.config_error {
            col = col.child(div().text_color(theme.danger).child(e.clone()));
        }
        col.child(
            h_flex().child(
                Button::new("ts-new")
                    .label("Start a new rules file")
                    .child(crate::keymap::key_hint("N"))
                    .primary()
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| this.create_config(cx))),
            ),
        )
    }

    /// The day's whole-day pick, as a menu on the column head.
    fn day_menu(&self, date: Date, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let me = cx.entity().downgrade();
        let current = self.week.day_types.get(&date).cloned();
        let choices: Vec<(Option<String>, String)> =
            std::iter::once((None, "Normal day".to_owned()))
                .chain(
                    self.config
                        .iter()
                        .flat_map(|c| c.whole_day_tasks.iter())
                        .map(|t| (Some(t.clone()), self.task_name(t))),
                )
                .collect();
        let label = current
            .as_ref()
            .map_or("Normal day".to_owned(), |t| self.task_name(t));
        Button::new(SharedString::from(format!("ts-day-{date}")))
            .label(label)
            .when(self.cursor_day() == Some(date), |b| {
                b.child(crate::keymap::key_hint("D"))
            })
            .tooltip("A normal day, or one task all day")
            .ghost()
            .xsmall()
            .dropdown_menu(move |mut menu, _, _| {
                for (task, name) in choices.clone() {
                    let me = me.clone();
                    let checked = task == current;
                    menu = menu.item(PopupMenuItem::new(name).checked(checked).on_click(
                        move |_, _, cx| {
                            let task = task.clone();
                            let _ = me.update(cx, |this, cx| this.set_day_type(date, task, cx));
                        },
                    ));
                }
                menu
            })
    }

    fn grid(
        &self,
        rows: &[Row],
        summary: Option<&Summary>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let Some(c) = self.config.clone() else {
            return h_flex();
        };
        let mut grid = h_flex().w_full().items_start().gap_1().px_3();
        for i in 0..5 {
            let date = add_days(self.monday, i);
            let day = summary.and_then(|s| s.days.iter().find(|d| d.date == date));
            let total = day.map_or(String::new(), |d| format_hours(d.total_hours));
            let mut col = v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .p_1()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(format!("{} {}", day.map_or("", |d| d.label), date.day())),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(total),
                        ),
                )
                .child(self.day_menu(date, cx));
            for (j, r) in rows.iter().filter(|r| r.event.date == date).enumerate() {
                let (label, kind) = match_label(&r.matched, self);
                let color = match kind {
                    Kind::Matched => theme.foreground,
                    Kind::Ignored => theme.muted_foreground,
                    Kind::Unmatched => theme.warning,
                };
                let selected = self.selected.as_deref() == Some(r.key.as_str());
                let key = r.key.clone();
                let hours = format_hours(r.event.hours());
                col =
                    col.child(
                        v_flex()
                            .id(SharedString::from(format!("ts-ev-{i}-{j}")))
                            .p_1()
                            .rounded_sm()
                            .border_1()
                            .border_color(if selected { theme.ring } else { theme.border })
                            .bg(if selected {
                                theme.accent
                            } else {
                                theme.background
                            })
                            .cursor_pointer()
                            .relative()
                            .children(selected.then(|| self.reveal_mark()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let pick = (this.selected.as_deref() != Some(key.as_str()))
                                    .then(|| key.clone());
                                this.select_event(pick, window, cx)
                            }))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                format!(
                                    "{}-{} {hours}",
                                    time_of(r.event.start, &c),
                                    time_of(r.event.end, &c)
                                ),
                            ))
                            .child(div().text_xs().line_clamp(2).child(r.event.subject.clone()))
                            .child(div().text_xs().text_color(color).child(if r.overridden {
                                format!("{label} (yours)")
                            } else {
                                label
                            })),
                    );
            }
            grid = grid.child(col);
        }
        grid
    }

    /// The editor under the grid for the picked event or matrix cell.
    fn editor(&self, rows: &[Row], cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let theme = cx.theme().clone();
        let c = self.config.clone()?;
        let mut bar = h_flex()
            .px_3()
            .py_2()
            .gap_2()
            .items_center()
            .flex_wrap()
            .text_sm()
            .border_t_1()
            .border_b_1()
            .border_color(theme.border);
        if let Some(key) = &self.selected {
            let r = rows.iter().find(|r| &r.key == key)?.clone();
            let o = self.current_override(key);
            let me = cx.entity().downgrade();
            let (rule, _) = match_label(&r.rule, self);
            let tasks: Vec<(String, String)> = c
                .active_tasks()
                .map(|(id, t)| (id.clone(), t.name.clone()))
                .collect();
            let picked = o.task.clone();
            let skip = o.skip;
            let k = key.clone();
            let task_menu = Button::new("ts-task")
                .label(if o.skip {
                    "Left out".to_owned()
                } else {
                    o.task
                        .as_deref()
                        .map_or("Use the rule".to_owned(), |t| self.task_name(t))
                })
                .child(crate::keymap::key_hint("T"))
                .tooltip("Give the event to a task")
                .outline()
                .small()
                .dropdown_menu(move |mut menu, _, _| {
                    let pick = |task: Option<String>, skip: bool| {
                        let me = me.clone();
                        let k = k.clone();
                        move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                            let _ = me.update(cx, |this, cx| {
                                let mut o = this.current_override(&k);
                                o.task = task.clone();
                                o.skip = skip;
                                this.set_override(&k, o, cx);
                            });
                        }
                    };
                    menu = menu.item(
                        PopupMenuItem::new("Use the rule")
                            .checked(picked.is_none() && !skip)
                            .on_click(pick(None, false)),
                    );
                    menu = menu.item(
                        PopupMenuItem::new("Leave it out")
                            .checked(skip)
                            .on_click(pick(None, true)),
                    );
                    menu = menu.separator();
                    for (id, name) in tasks.clone() {
                        let checked = !skip && picked.as_deref() == Some(id.as_str());
                        menu = menu.item(
                            PopupMenuItem::new(name)
                                .checked(checked)
                                .on_click(pick(Some(id), false)),
                        );
                    }
                    menu
                });
            bar = bar
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(r.event.subject.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("Rule says: {rule}")),
                )
                .child(task_menu)
                .child(div().w(px(180.0)).child(Input::new(&self.hours).small()))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Enter sets the hours; 0 puts the event's own back"),
                )
                .child(
                    Button::new("ts-skip")
                        .label(if skip {
                            "Count it again"
                        } else {
                            "Leave it out"
                        })
                        .child(crate::keymap::key_hint("X"))
                        .tooltip("Leave the event out of the timesheet, or put it back")
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(|this, _, _, cx| this.leave_out(cx))),
                );
            if let Some((subject, t)) = self.rule_offer() {
                bar = bar.child(
                    Button::new("ts-rule")
                        .label(format!(
                            "Always: events containing \"{}\"",
                            subject.to_lowercase()
                        ))
                        .child(crate::keymap::key_hint("A"))
                        .tooltip("Add a rule for events like this one")
                        .ghost()
                        .xsmall()
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.add_rule(&subject, &t, cx)),
                        ),
                );
            }
            if !o.is_empty() {
                let k = key.clone();
                bar = bar.child(
                    Button::new("ts-reset")
                        .label("Undo my changes")
                        .child(crate::keymap::key_hint("U"))
                        .tooltip("Back to what the rules say")
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_override(&k, EventOverride::default(), cx)
                        })),
                );
            }
            return Some(bar.children(self.picker(cx)));
        }
        let (task, date) = self.cell.clone()?;
        let ignored = self.is_ignored(&task);
        let title = if ignored {
            format!(
                "{} is ignored: events, rules and the fill skip it",
                self.task_name(&task)
            )
        } else {
            format!(
                "Manual hours for {} on {}",
                self.task_name(&task),
                long_date(date)
            )
        };
        // The day filler and the holiday task are always needed.
        let reserved = task == c.residual_task || task == c.holiday_task;
        Some(
            bar.child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
                .when(!ignored, |bar| {
                    bar.child(div().w(px(180.0)).child(Input::new(&self.hours).small()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Enter adds them on top of the events; 0 clears them"),
                        )
                })
                .when(!ignored, |bar| {
                    bar.child(
                        Button::new("ts-up")
                            .label("Move up")
                            .child(crate::keymap::key_hint("Alt+K"))
                            .tooltip("Move the task up the list; a sync keeps your order")
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(|this, _, _, cx| this.move_task(false, cx))),
                    )
                    .child(
                        Button::new("ts-down")
                            .label("Move down")
                            .child(crate::keymap::key_hint("Alt+J"))
                            .tooltip("Move the task down the list; a sync keeps your order")
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(|this, _, _, cx| this.move_task(true, cx))),
                    )
                })
                .when(!reserved, |bar| {
                    bar.child(
                        Button::new("ts-ignore")
                            .label(if ignored {
                                "Use it again"
                            } else {
                                "Ignore this task"
                            })
                            .child(crate::keymap::key_hint("X"))
                            .tooltip(if ignored {
                                "Match and fill this task again"
                            } else {
                                "No rule gives it events, and a fill leaves its OnePlan line alone"
                            })
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(|this, _, _, cx| this.leave_out(cx))),
                    )
                }),
        )
    }

    /// An unseen layer over the cursor that scrolls it into view when a key moved it.
    fn reveal_mark(&self) -> impl IntoElement + use<> {
        let (reveal, scroll) = (self.reveal.clone(), self.scroll.clone());
        gpui::canvas(
            move |item, window, _| {
                if !reveal.take() {
                    return;
                }
                let view = scroll.bounds();
                let by = if item.bottom() > view.bottom() {
                    view.bottom() - item.bottom()
                } else {
                    (view.top() - item.top()).max(px(0.0))
                };
                if by != px(0.0) {
                    let at = scroll.offset();
                    scroll.set_offset(gpui::point(at.x, at.y + by));
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }

    /// The task list `t` opens under the picked event.
    fn picker(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let at = self.picking?;
        let mut list = v_flex().w_full().gap_0p5().child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child("1-9 picks · j k move · Enter picks · Esc cancels"),
        );
        for (i, (_, name)) in self.task_choices().into_iter().enumerate() {
            let number = if i < 9 {
                (i + 1).to_string()
            } else {
                String::new()
            };
            list = list.child(
                h_flex()
                    .id(("ts-pick", i))
                    .gap_2()
                    .px_2()
                    .rounded_sm()
                    .cursor_pointer()
                    .map(|d| crate::theme::keyboard_cursor(d, i == at, true, cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_task(i, cx)))
                    .child(div().w(px(12.0)).child(number))
                    .child(name),
            );
        }
        Some(list)
    }

    /// The ignored tasks as (id, name), as the matrix lists them under its total.
    fn ignored_tasks(&self) -> Vec<(String, String)> {
        let Some(c) = &self.config else {
            return Vec::new();
        };
        let id_of = |name: &str| {
            let same = |t: &str| t.trim().eq_ignore_ascii_case(name.trim());
            (c.file.tasks.iter())
                .find(|(_, t)| same(&t.name))
                .map_or_else(|| name.to_owned(), |(id, _)| id.clone())
        };
        (c.file.ignore_tasks.iter())
            .map(|n| (id_of(n), n.clone()))
            .collect()
    }

    /// A task's name on the matrix; a click picks the task.
    fn task_label(
        &self,
        i: usize,
        id: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let picked = self.cell.as_ref().is_some_and(|(t, _)| t == id);
        let (bg, hover) = (theme.accent, theme.muted);
        let task = id.to_owned();
        div()
            .id(("ts-task-name", i))
            .flex_1()
            .min_w_0()
            .truncate()
            .rounded_sm()
            .cursor_pointer()
            .when(picked, |d| d.bg(bg))
            .hover(move |d| d.bg(hover))
            .on_click(cx.listener(move |this, _, window, cx| {
                let date = this.cell.as_ref().map_or(this.monday, |(_, d)| *d);
                this.select_cell(task.clone(), date, window, cx)
            }))
            .child(name.to_owned())
    }

    fn matrix(&self, s: &Summary, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let cell = |text: String| div().w(px(64.0)).flex_none().text_right().child(text);
        let mut head = h_flex()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(div().flex_1().min_w_0().child("Task"));
        for d in &s.days {
            head = head.child(cell(format!("{} {}", d.label, d.date.day())));
        }
        let mut table = v_flex()
            .px_3()
            .py_2()
            .gap_0p5()
            .text_sm()
            .child(head.child(cell("Total".into())));
        for (i, row) in s.matrix.iter().enumerate() {
            let mut line = h_flex().child(self.task_label(i, &row.task, &row.task_name, cx));
            for (j, d) in s.days.iter().enumerate() {
                let h = row.hours.get(&d.date).copied().unwrap_or(0.0);
                let manual = self
                    .week
                    .manual
                    .get(&row.task)
                    .is_some_and(|m| m.contains_key(&d.date));
                let picked = self.cell.as_ref() == Some(&(row.task.clone(), d.date));
                let (task, date) = (row.task.clone(), d.date);
                line = line.child(
                    div()
                        .id(SharedString::from(format!("ts-cell-{i}-{j}")))
                        .w(px(64.0))
                        .flex_none()
                        .text_right()
                        .rounded_sm()
                        .cursor_pointer()
                        .relative()
                        .children(picked.then(|| self.reveal_mark()))
                        .when(picked, |d| d.bg(theme.accent))
                        .when(manual, |d| d.text_color(theme.info))
                        .hover(|d| d.bg(theme.muted))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.select_cell(task.clone(), date, window, cx)
                        }))
                        .child(if h > 0.0 {
                            format_hours(h)
                        } else {
                            "·".to_owned()
                        }),
                );
            }
            table = table.child(line.child(cell(format_hours(row.total_hours))));
        }
        let mut foot = h_flex()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .border_t_1()
            .border_color(theme.border)
            .child(div().flex_1().child("Total"));
        for d in &s.days {
            foot = foot.child(cell(format_hours(d.total_hours)));
        }
        table = table.child(foot.child(cell(format_hours(s.total_hours))));
        let ignored = self.ignored_tasks();
        if !ignored.is_empty() {
            table = table.child(
                div()
                    .pt_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Ignored"),
            );
        }
        for (i, (id, name)) in ignored.iter().enumerate() {
            table = table.child(
                h_flex()
                    .text_color(theme.muted_foreground)
                    .child(self.task_label(s.matrix.len() + i, id, name, cx)),
            );
        }
        for w in &s.warnings {
            table = table.child(div().text_xs().text_color(theme.warning).child(w.clone()));
        }
        table
    }
}

impl Render for TimesheetPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let toolbar = self.toolbar(cx);
        let status = self.status(cx);
        let mut page = v_flex()
            .size_full()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .map(|el| keys::on_keys(el, cx))
            .child(toolbar)
            .child(status);
        if self.config.is_none() {
            return page.child(self.no_config(cx));
        }
        let rows = self.rows();
        let summary = self.summary();
        let s = match &summary {
            Some(Ok(s)) => Some(s),
            Some(Err(e)) => {
                page = page.child(
                    div()
                        .px_3()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(e.clone()),
                );
                None
            }
            None => None,
        };
        let read = match (&self.week.read_at, &self.week.read_via, &self.config) {
            (Some(at), Some(via), Some(c)) => {
                let at = at
                    .parse::<pabrica_timesheet::jiff::Timestamp>()
                    .map(|t| {
                        t.to_zoned(c.timezone.clone())
                            .strftime("%a %-d %b %H:%M")
                            .to_string()
                    })
                    .unwrap_or_else(|_| at.clone());
                format!("{} events, read {at} through Outlook's {via}.", rows.len())
            }
            _ => "Not read yet. Press Read this week from Outlook.".to_owned(),
        };
        let grid = self.grid(&rows, s, cx);
        let editor = self.editor(&rows, cx);
        let matrix = s.map(|s| self.matrix(s, cx));
        page.child(
            v_flex()
                .id("ts-body")
                .track_scroll(&self.scroll)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .gap_2()
                .pt_2()
                .child(
                    div()
                        .px_3()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(read),
                )
                .child(grid)
                .children(editor)
                .children(matrix),
        )
    }
}

#[cfg(test)]
mod tests;
