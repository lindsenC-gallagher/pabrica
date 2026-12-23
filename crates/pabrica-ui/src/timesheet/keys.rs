//! The Timesheet page by key. The picked event or matrix cell is the cursor: up and down go
//! through a day's events, then the hours matrix below them; left and right change the day.

use gpui::{App, Context, KeyBinding as K, Window};
use pabrica_timesheet::jiff::civil::Date;

use super::{Job, TimesheetPage, add_days, oneplan, outlook, today};

gpui::actions!(
    timesheet,
    [
        PrevDay,
        NextDay,
        ItemUp,
        ItemDown,
        EditHours,
        LeaveHours,
        PickTask,
        AlwaysThisTask,
        UndoMyChanges,
        LeaveOut,
        NextDayType,
        MoveTaskUp,
        MoveTaskDown,
        WeekBefore,
        WeekAfter,
        ThisWeek,
        ReadOutlook,
        SyncTasks,
        FillOneplan,
        ConfirmFill,
        OpenOutlook,
        OpenOneplan,
        NewRules,
        Cancel
    ]
);

pub const CONTEXT: &str = "TimesheetPage";

struct Bound;
impl gpui::Global for Bound {}

pub(super) fn bind(cx: &mut App) {
    if cx.has_global::<Bound>() {
        return;
    }
    cx.set_global(Bound);
    let c = Some("TimesheetPage && !Input");
    cx.bind_keys([
        K::new("h", PrevDay, c),
        K::new("left", PrevDay, c),
        K::new("l", NextDay, c),
        K::new("right", NextDay, c),
        K::new("k", ItemUp, c),
        K::new("up", ItemUp, c),
        K::new("j", ItemDown, c),
        K::new("down", ItemDown, c),
        K::new("enter", EditHours, c),
        K::new("escape", LeaveHours, Some("TimesheetPage > Input")),
        K::new("t", PickTask, c),
        K::new("a", AlwaysThisTask, c),
        K::new("u", UndoMyChanges, c),
        K::new("x", LeaveOut, c),
        K::new("d", NextDayType, c),
        K::new("alt-k", MoveTaskUp, c),
        K::new("alt-up", MoveTaskUp, c),
        K::new("alt-j", MoveTaskDown, c),
        K::new("alt-down", MoveTaskDown, c),
        K::new("[", WeekBefore, c),
        K::new("]", WeekAfter, c),
        K::new("0", ThisWeek, c),
        K::new("o", ReadOutlook, c),
        K::new("shift-s", SyncTasks, c),
        K::new("shift-f", FillOneplan, c),
        K::new("y", ConfirmFill, c),
        K::new("shift-o", OpenOutlook, c),
        K::new("p", OpenOneplan, c),
        K::new("n", NewRules, c),
        K::new("escape", Cancel, c),
    ]);
}

/// Adds the page's action handlers.
pub(super) fn on_keys<E: gpui::InteractiveElement>(el: E, cx: &mut Context<TimesheetPage>) -> E {
    el.on_action(cx.listener(|p, _: &PrevDay, w, cx| p.step_day(-1, w, cx)))
        .on_action(cx.listener(|p, _: &NextDay, w, cx| p.step_day(1, w, cx)))
        .on_action(cx.listener(|p, _: &NewRules, _, cx| {
            if p.config.is_none() {
                p.create_config(cx);
            }
        }))
        .on_action(cx.listener(|p, _: &ItemUp, w, cx| p.step_item(false, w, cx)))
        .on_action(cx.listener(|p, _: &ItemDown, w, cx| p.step_item(true, w, cx)))
        .on_action(cx.listener(|p, _: &EditHours, w, cx| p.enter(w, cx)))
        .on_action(cx.listener(|p, _: &LeaveHours, w, cx| w.focus(&p.focus, cx)))
        .on_action(cx.listener(|p, _: &PickTask, _, cx| {
            p.picking = p.selected.is_some().then_some(0);
            cx.notify();
        }))
        .on_action(cx.listener(|p, _: &AlwaysThisTask, _, cx| p.always_this_task(cx)))
        .on_action(cx.listener(|p, _: &UndoMyChanges, _, cx| {
            if let Some(key) = p.selected.clone() {
                p.set_override(&key, Default::default(), cx);
            }
        }))
        .on_action(cx.listener(|p, _: &LeaveOut, _, cx| p.leave_out(cx)))
        .on_action(cx.listener(|p, _: &NextDayType, _, cx| p.next_day_type(cx)))
        .on_action(cx.listener(|p, _: &MoveTaskUp, _, cx| p.move_task(false, cx)))
        .on_action(cx.listener(|p, _: &MoveTaskDown, _, cx| p.move_task(true, cx)))
        .on_action(cx.listener(|p, _: &WeekBefore, _, cx| p.go_week(add_days(p.monday, -7), cx)))
        .on_action(cx.listener(|p, _: &WeekAfter, _, cx| p.go_week(add_days(p.monday, 7), cx)))
        .on_action(cx.listener(|p, _: &ThisWeek, _, cx| p.go_week(today(p.config.as_ref()), cx)))
        .on_action(cx.listener(|p, _: &ReadOutlook, _, cx| p.read_outlook(cx)))
        .on_action(cx.listener(|p, _: &SyncTasks, _, cx| p.sync_tasks(cx)))
        .on_action(cx.listener(|p, _: &FillOneplan, _, cx| p.ask_fill(cx)))
        .on_action(cx.listener(|p, _: &ConfirmFill, _, cx| {
            if p.confirm_fill {
                p.fill(cx);
            }
        }))
        .on_action(|_: &OpenOutlook, _, cx| crate::webview::open_here(outlook::OUTLOOK_URL, cx))
        .on_action(|_: &OpenOneplan, _, cx| crate::webview::open_here(oneplan::ONEPLAN_URL, cx))
        .on_action(cx.listener(|p, _: &Cancel, _, cx| {
            let left = p.picking.take().is_some()
                || std::mem::take(&mut p.confirm_fill)
                || p.selected.take().is_some()
                || p.cell.take().is_some();
            if left {
                cx.notify();
            } else {
                // Nothing to leave here: the shell closes its open panel.
                cx.propagate();
            }
        }))
        .on_key_down(cx.listener(|p, ev: &gpui::KeyDownEvent, _, cx| {
            let digit = ev.keystroke.key.parse::<usize>().ok().filter(|d| *d > 0);
            if let Some(d) = digit
                && p.picking.is_some()
                && !ev.keystroke.modifiers.modified()
            {
                p.pick_task(d - 1, cx);
                cx.stop_propagation();
            }
        }))
}

impl TimesheetPage {
    /// The week's events as (day, key), in the grid's reading order.
    fn event_keys(&self) -> Vec<(Date, String)> {
        let mut rows: Vec<(Date, String)> = (self.rows().into_iter())
            .map(|r| (r.event.date, r.key))
            .filter(|(d, _)| (0..5).any(|i| add_days(self.monday, i) == *d))
            .collect();
        rows.sort_by_key(|(d, _)| *d);
        rows
    }

    /// The matrix's tasks top to bottom, the ignored ones last.
    fn matrix_tasks(&self) -> Vec<String> {
        let used = self.config.iter().flat_map(|c| c.active_tasks());
        used.map(|(id, _)| id.clone())
            .chain(self.ignored_tasks().into_iter().map(|(id, _)| id))
            .collect()
    }

    /// The day the cursor is on.
    pub(super) fn cursor_day(&self) -> Option<Date> {
        match (&self.selected, &self.cell) {
            (Some(key), _) => (self.event_keys().into_iter())
                .find(|(_, k)| k == key)
                .map(|(d, _)| d),
            (None, Some((_, d))) => Some(*d),
            _ => None,
        }
    }

    /// Puts the cursor on the week's first event, else the matrix's first cell.
    fn first_item(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, key)) = self.event_keys().into_iter().next() {
            self.select_event(Some(key), window, cx);
        } else if let Some(task) = self.matrix_tasks().into_iter().next() {
            self.select_cell(task, self.monday, window, cx);
        }
    }

    fn step_item(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(at) = self.picking {
            let last = self.task_choices().len().saturating_sub(1);
            self.picking = Some(if down {
                (at + 1).min(last)
            } else {
                at.saturating_sub(1)
            });
            return cx.notify();
        }
        self.reveal.set(true);
        let Some(day) = self.cursor_day() else {
            return self.first_item(window, cx);
        };
        let step = |at: usize| {
            if down {
                Some(at + 1)
            } else {
                at.checked_sub(1)
            }
        };
        let events: Vec<String> = (self.event_keys().into_iter())
            .filter(|(d, _)| *d == day)
            .map(|(_, k)| k)
            .collect();
        let tasks = self.matrix_tasks();
        if let Some(key) = &self.selected {
            let at = events.iter().position(|k| k == key).unwrap_or(0);
            match step(at).map(|i| events.get(i).cloned()) {
                Some(Some(k)) => self.select_event(Some(k), window, cx),
                // Past the day's last event: on to the matrix.
                Some(None) if !tasks.is_empty() => {
                    self.select_cell(tasks[0].clone(), day, window, cx)
                }
                _ => {}
            }
        } else if let Some((task, _)) = &self.cell {
            let at = tasks.iter().position(|t| t == task).unwrap_or(0);
            match step(at).map(|i| tasks.get(i).cloned()) {
                Some(Some(t)) => self.select_cell(t, day, window, cx),
                None if !events.is_empty() => self.select_event(events.last().cloned(), window, cx),
                _ => {}
            }
        }
    }

    fn step_day(&mut self, by: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.picking.is_some() {
            return;
        }
        self.reveal.set(true);
        let Some(day) = self.cursor_day() else {
            return self.first_item(window, cx);
        };
        if let Some((task, _)) = self.cell.clone() {
            let to = add_days(day, by);
            if to >= self.monday && to <= add_days(self.monday, 4) {
                self.select_cell(task, to, window, cx);
            }
            return;
        }
        // The same place in the next day that has events, or that day's last.
        let all = self.event_keys();
        let on = |d: Date| all.iter().filter(move |(x, _)| *x == d);
        let at = on(day)
            .position(|(_, k)| Some(k) == self.selected.as_ref())
            .unwrap_or(0);
        let to = (1..5)
            .map(|n| add_days(day, by * n))
            .find(|d| on(*d).next().is_some());
        if let Some(to) = to {
            let key = on(to).take(at + 1).last().map(|(_, k)| k.clone());
            self.select_event(key, window, cx);
        }
    }

    /// Enter: takes the picker's choice, else puts the keys in the hours box.
    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(at) = self.picking {
            return self.pick_task(at, cx);
        }
        let shown = match (&self.selected, &self.cell) {
            (Some(_), _) => true,
            (None, Some((task, _))) => !self.is_ignored(task),
            _ => false,
        };
        if shown {
            self.hours.update(cx, |s, cx| s.focus(window, cx));
        }
    }

    /// What `t` lists: the rule's own pick, then every task in use.
    pub(super) fn task_choices(&self) -> Vec<(Option<String>, String)> {
        std::iter::once((None, "Use the rule".to_owned()))
            .chain(
                (self.config.iter().flat_map(|c| c.active_tasks()))
                    .map(|(id, t)| (Some(id.clone()), t.name.clone())),
            )
            .collect()
    }

    pub(super) fn pick_task(&mut self, at: usize, cx: &mut Context<Self>) {
        let (Some((task, _)), Some(key)) = (
            self.task_choices().into_iter().nth(at),
            self.selected.clone(),
        ) else {
            return;
        };
        self.picking = None;
        let mut o = self.current_override(&key);
        o.task = task;
        o.skip = false;
        self.set_override(&key, o, cx);
    }

    /// The rule `a` would add: the picked event's subject and the task you gave it, when no
    /// rule matches it yet.
    pub(super) fn rule_offer(&self) -> Option<(String, String)> {
        let key = self.selected.as_ref()?;
        let row = self.rows().into_iter().find(|r| &r.key == key)?;
        let o = self.week.overrides.get(key).filter(|o| !o.skip)?;
        let unmatched = row.rule == pabrica_timesheet::Match::Unmatched;
        unmatched.then_some((row.event.subject, o.task.clone()?))
    }

    fn always_this_task(&mut self, cx: &mut Context<Self>) {
        if let Some((subject, task)) = self.rule_offer() {
            self.add_rule(&subject, &task, cx);
        }
    }

    /// `d`: the cursor's day steps through normal, the holiday task and the whole-day tasks.
    fn next_day_type(&mut self, cx: &mut Context<Self>) {
        let (Some(day), Some(c)) = (self.cursor_day(), &self.config) else {
            return;
        };
        let next = match self.week.day_types.get(&day) {
            None => c.whole_day_tasks.first(),
            Some(t) => (c.whole_day_tasks.iter()).skip_while(|x| *x != t).nth(1),
        }
        .cloned();
        self.set_day_type(day, next, cx);
    }

    /// Whether a script may start: rules are there and none is running.
    fn ready(&self) -> bool {
        self.config.is_some() && self.running.is_none()
    }

    pub(super) fn sync_tasks(&mut self, cx: &mut Context<Self>) {
        if self.ready() {
            self.read_oneplan(Job::Sync, cx);
        }
    }

    pub(super) fn ask_fill(&mut self, cx: &mut Context<Self>) {
        if self.ready() {
            self.confirm_fill = true;
            cx.notify();
        }
    }

    pub(super) fn fill(&mut self, cx: &mut Context<Self>) {
        self.confirm_fill = false;
        self.read_oneplan(Job::FillRead, cx);
    }
}
