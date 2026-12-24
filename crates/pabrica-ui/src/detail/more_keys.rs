//! Keys for the pane's less common buttons: the `m` chords on a PR, and lists picked by key.

use std::rc::Rc;

use gpui::{Context, Div, Focusable as _, InteractiveElement as _, Stateful, Window};
use gpui_component::WindowExt as _;
use pabrica_core::ghplus::PrSkillKind;
use pabrica_core::{BlockReason, Command, EntityRef, TaskKind, TaskStatus, WorkItemRef};

use super::{
    DetailPane, DetailTarget, ROW_TAB_TERMINAL, TASK_TAB_TERMINAL, checks, remote, snooze, views,
};
use crate::keymap::detail as k;
use crate::link_picker::{Item, open_titled};

type Act = Rc<dyn Fn(&mut DetailPane, &mut Context<DetailPane>)>;

pub(super) fn bind(pane: Stateful<Div>, cx: &mut Context<DetailPane>) -> Stateful<Div> {
    pane.on_action(cx.listener(|p, _: &k::CloseRow, w, cx| p.close_row(w, cx)))
        .on_action(cx.listener(|p, _: &k::Assign, w, cx| p.pick_agent(w, cx)))
        .on_action(cx.listener(|p, _: &k::TakeOver, w, cx| {
            let tab = match p.target {
                DetailTarget::Row(_) => ROW_TAB_TERMINAL,
                _ => TASK_TAB_TERMINAL,
            };
            match p.terminal() {
                Some(_) if p.tab == tab => p.leave_terminal(w, cx),
                Some(t) if matches!(p.target, DetailTarget::Row(_)) => {
                    w.focus(&t.focus_handle(cx), cx);
                    p.set_tab(tab, cx);
                }
                _ => p.take_over(w, cx),
            }
        }))
        .on_action(cx.listener(|p, _: &k::NotYet, w, cx| p.pick_snooze(w, cx)))
        .on_action(cx.listener(|p, _: &k::WaitsOn, w, cx| p.pick_dep(w, cx)))
        .on_action(cx.listener(|p, _: &k::DropText, w, cx| p.drop_text(w, cx)))
        .on_action(cx.listener(|p, _: &k::AcceptDecision, _, cx| {
            if let Some(id) = p.first_decision()
                && p.decision_shown(&id, cx)
            {
                p.accept(id, cx)
            }
        }))
        .on_action(cx.listener(|p, _: &k::CheckDescription, w, cx| {
            let body = p.pr.as_ref().map(|d| d.body_md.as_str());
            if body.is_some_and(|b| !pabrica_core::description_opted_out(b)) {
                p.ask_about_pr(checks::DESCRIPTION_PROMPT, w, cx)
            }
        }))
        .on_action(cx.listener(|p, _: &k::CheckWorkItem, w, cx| {
            if let Some(wi) = p.linked_work_item() {
                p.ask_about_pr(&checks::work_item_prompt(&wi), w, cx)
            }
        }))
        .on_action(cx.listener(|p, _: &k::Summarise, _, cx| p.run_skill(PrSkillKind::Summary, cx)))
        .on_action(cx.listener(|p, _: &k::Review, _, cx| p.run_skill(PrSkillKind::Review, cx)))
        .on_action(cx.listener(|p, _: &k::SummaryPage, _, cx| p.open_summary_page(cx)))
        .on_action(cx.listener(|p, _: &k::ResolvedThreads, _, cx| {
            p.show_resolved_threads = !p.show_resolved_threads;
            cx.notify();
        }))
        .on_action(cx.listener(|p, _: &k::Translations, _, cx| {
            p.ghplus.show_translations = !p.ghplus.show_translations;
            cx.notify();
        }))
        .on_action(cx.listener(|p, _: &k::DraftComment, w, cx| p.draft_comment(w, cx)))
        .on_action(
            cx.listener(|p, _: &k::PickFinding, _, cx| match p.finding_at_cursor() {
                Some(i) => p.tick_finding(i, cx),
                None => p.say_no_findings(cx),
            }),
        )
        .on_action(cx.listener(|p, _: &k::DraftReply, w, cx| p.draft_reply(w, cx)))
        .on_action(cx.listener(|p, _: &k::ToggleYolo, _, cx| {
            // Only where its chip shows.
            if matches!(p.target, DetailTarget::Row(_)) {
                p.toggle_yolo(cx)
            }
        }))
        .on_action(cx.listener(|p, _: &k::DropNote, _, cx| {
            let waits = p.task.as_ref().is_some_and(|t| t.note_waits.is_some());
            let say = "Read the note, then press the key again";
            if waits && p.seen(views::NOTE_WAITS, Some(0), say, cx) {
                p.drop_note(cx)
            }
        }))
}

impl DetailPane {
    /// Close shell or Hand back, over the terminal. Asks before something in it is lost.
    pub(super) fn leave_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shell() {
            let after = |p: &mut Self, w: &mut Window, cx: &mut Context<Self>| {
                p.close_shell(cx);
                w.focus(&p.focus, cx);
            };
            // One that ended has nothing in it to lose.
            return match self.terminal().is_some_and(|t| t.read(cx).ended()) {
                true => after(self, window, cx),
                false => self.ask_close_shell(after, window, cx),
            };
        }
        let back = |p: &mut Self, w: &mut Window, cx: &mut Context<Self>| {
            p.hand_back(cx);
            w.focus(&p.focus, cx);
        };
        let Some(why) = self.terminal().and_then(|t| t.read(cx).would_lose(cx)) else {
            return back(self, window, cx);
        };
        self.ask_terminal(
            "Hand back your session?",
            why,
            "Hand back",
            back,
            window,
            cx,
        );
    }

    /// Something may still run in the shell, such as a build.
    pub(super) fn ask_close_shell(
        &self,
        then: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + Copy + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let why = "What runs in it stops.";
        self.ask_terminal("Close the shell?", why, "Close shell", then, window, cx);
    }

    /// The answer is about the terminal that is open now, and no later one.
    fn ask_terminal(
        &self,
        title: &'static str,
        why: &'static str,
        yes: &'static str,
        then: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + Copy + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (me, asked) = (
            cx.entity().downgrade(),
            self.terminal().map(|t| t.entity_id()),
        );
        window.open_alert_dialog(cx, move |alert, _, _| {
            let me = me.clone();
            let alert = alert.title(title).description(why);
            crate::ask::one_act(alert, yes, 'y', "Keep it", move |w, cx| {
                let _ = me.update(cx, |p, cx| {
                    if p.terminal().map(|t| t.entity_id()) == asked {
                        then(p, w, cx)
                    }
                });
            })
        });
    }

    fn pick(
        &self,
        title: &'static str,
        picks: Vec<(String, Act)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if picks.is_empty() {
            return;
        }
        let me = cx.entity().downgrade();
        let items = picks.into_iter().map(|(label, act)| {
            let me = me.clone();
            Item {
                label,
                does: Rc::new(move |window, cx| {
                    let _ = me.update(cx, |p, cx| {
                        window.focus(&p.focus, cx);
                        act(p, cx)
                    });
                }),
            }
        });
        open_titled(title, items.collect(), false, window, cx);
    }

    /// Who runs the task, or the row's tasks.
    fn pick_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut picks: Vec<(String, Act)> = Vec::new();
        match (&self.target, &self.task, &self.row) {
            (DetailTarget::Task(_), Some(t), _) if t.view.task.is_open() => {
                for (name, who) in views::assign_choices(&t.roster, t.view.task.kind) {
                    picks.push((name, Rc::new(move |p, cx| p.assign(who.clone(), cx))));
                }
            }
            (DetailTarget::Row(_), _, Some(r)) if r.view.row.is_open() => {
                for (name, who) in views::row_agent_choices(&r.roster) {
                    picks.push((name, Rc::new(move |p, cx| p.set_row_agent(who.clone(), cx))));
                }
            }
            _ => {}
        }
        let title = "Which agent?  (j k move · Enter picks · 1-9 picks · Esc closes)";
        self.pick(title, picks, window, cx);
    }

    fn pick_snooze(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.task.as_ref().map(|t| &t.view.task);
        if !task.is_some_and(|t| t.kind == TaskKind::Merge && t.is_open()) {
            return;
        }
        let picks = snooze::Snooze::ALL.into_iter().map(|s| {
            let act: Act = Rc::new(move |p, cx| p.snooze(s, cx));
            (s.label().to_string(), act)
        });
        let title = "Snooze the merge until?  (j k move · Enter picks · 1-9 picks · Esc closes)";
        self.pick(title, picks.collect(), window, cx);
    }

    fn pick_dep(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let deps = self.task.as_ref().map(|t| views::waits_on(&t.deps));
        let picks = deps.into_iter().flatten().map(|(id, line)| {
            let act: Act = Rc::new(move |p, cx| p.open(DetailTarget::Task(id.clone()), cx));
            (line, act)
        });
        let title = "This task waits on  (j k move · Enter opens · 1-9 opens · Esc closes)";
        self.pick(title, picks.collect(), window, cx);
    }

    /// Cancel: throws away the text of the box being typed in.
    fn drop_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if (self.desc_edit.iter()).any(|i| i.focus_handle(cx).is_focused(window)) {
            return self.cancel_description(window, cx);
        }
        if (self.signoff.note.iter()).any(|i| i.focus_handle(cx).is_focused(window)) {
            self.signoff.rejecting = None;
            self.signoff.note = None;
        } else if (self.thread_reply.iter()).any(|r| r.input.focus_handle(cx).is_focused(window)) {
            self.thread_reply = None;
        } else {
            return cx.propagate();
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// The first decision on a Signoff that waits for me: the one the keys act on.
    pub(super) fn first_decision(&self) -> Option<pabrica_core::DecisionId> {
        let task = &self.task.as_ref()?.view.task;
        if task.kind != TaskKind::Signoff || task.status == TaskStatus::Closed {
            return None;
        }
        self.signoff
            .mine()
            .into_iter()
            .find(|d| d.awaits_signoff())
            .map(|d| d.id.clone())
    }

    /// The work item of the row, or the one the PR names with `AB#`.
    pub(super) fn linked_work_item(&self) -> Option<WorkItemRef> {
        let row = self.row.as_ref();
        row.and_then(|r| r.view.row.work_item.clone()).or_else(|| {
            let (provider, project) = self.ado.clone()?;
            let d = self.pr.as_ref()?;
            let s = &d.snapshot;
            let id = *checks::ab_ids(&s.title, &s.head_branch, &d.body_md).first()?;
            Some(WorkItemRef {
                provider: provider.into(),
                project,
                id,
            })
        })
    }

    fn ask_about_pr(&self, prompt: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(s) = &self.pr_snap {
            remote::ask(
                &EntityRef::Pr(s.pr.clone()),
                Some(prompt),
                "key",
                window,
                cx,
            );
        }
    }

    fn say_no_findings(&mut self, cx: &mut Context<Self>) {
        if self.pr_snap.is_some() {
            self.error = Some("This PR has no review findings. A Claude review finds them.".into());
            cx.notify();
        }
    }

    /// The last finding that starts above the cursor, or else the first one.
    fn finding_at_cursor(&self) -> Option<usize> {
        let count = self.ghplus.findings.as_ref()?.items.len();
        let origin = self.body_scroll.bounds().origin.y + self.body_scroll.offset().y;
        let at = (self.ghplus.finding_at.iter())
            .filter(|(i, b)| **i < count && f32::from(b.origin.y - origin) <= self.cursor.y + 1.)
            .map(|(i, _)| *i)
            .next_back();
        at.or((count > 0).then_some(0))
    }

    pub(crate) fn ticked_findings(&self) -> Vec<&pabrica_core::ghplus::Finding> {
        let all = self.ghplus.findings.iter().flat_map(|f| &f.items);
        (all.enumerate())
            .filter(|(i, _)| self.ghplus.picked.contains(i))
            .map(|(_, f)| f)
            .collect()
    }

    /// Review findings with these titles, as a review task leaves them.
    #[cfg(test)]
    pub(crate) fn findings_for_test(&mut self, titles: &[&str]) {
        let items: Vec<_> = (titles.iter())
            .map(|t| serde_json::json!({ "severity": "High", "title": t, "location": "a.rs:3" }))
            .collect();
        self.ghplus.findings = serde_json::from_value(serde_json::json!({
            "row": "r", "task": "t", "at": "2026-12-23T00:00:00Z", "items": items,
        }))
        .ok();
    }

    pub(super) fn tick_finding(&mut self, i: usize, cx: &mut Context<Self>) {
        let picked = &mut self.ghplus.picked;
        if !picked.remove(&i) {
            picked.insert(i);
        }
        cx.notify();
    }

    /// A comment draft for each finding I ticked. With none ticked, one finding from a list.
    pub(super) fn draft_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &self.pr_snap else { return };
        let pr = EntityRef::Pr(s.pr.clone());
        let ticked = self.ticked_findings();
        if !ticked.is_empty() {
            let prompt = pabrica_core::ghplus::comments_prompt(&ticked);
            self.ghplus.picked.clear();
            cx.notify();
            return remote::ask(&pr, Some(&prompt), "key", window, cx);
        }
        let found = self.ghplus.findings.iter().flat_map(|f| &f.items);
        let items = found.map(|it| {
            let (pr, prompt) = (pr.clone(), it.comment_prompt());
            Item {
                label: it.title.clone(),
                does: Rc::new(move |w, cx| remote::ask(&pr, Some(&prompt), "key", w, cx)),
            }
        });
        let items: Vec<Item> = items.collect();
        match items.as_slice() {
            [] => self.say_no_findings(cx),
            [one] => (one.does.clone())(window, cx),
            _ => {
                let title =
                    "Draft a comment for  (j k move · Enter picks · 1-9 picks · Esc closes)";
                open_titled(title, items, false, window, cx)
            }
        }
    }

    /// A reply draft for the open thread the cursor is on, or else the first one.
    fn draft_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let marks = self.thread_ys();
        let on = (marks.iter().rev()).find(|(_, y)| *y <= self.cursor.y + 1.);
        let at = on.or(marks.first()).map(|(i, _)| *i);
        let threads = self.pr.as_ref().map(|d| &d.threads);
        if let Some(t) = at.and_then(|i| threads?.get(i)) {
            self.ask_about_pr(&remote::reply_prompt(t), window, cx);
        }
    }

    /// `a` and `b` while my reply waits to be posted: post it, or throw it away. False when none does.
    pub(super) fn decide_reply(&mut self, yes: bool, cx: &mut Context<Self>) -> bool {
        let Some(r) = self.thread_reply.as_ref().filter(|r| r.draft.is_some()) else {
            return false;
        };
        if r.sending || !self.draft_shown(cx) {
            return true;
        }
        match yes {
            true => self.send_thread_reply(cx),
            false => self.discard_thread_reply(cx),
        }
        true
    }

    pub(super) fn drop_note(&mut self, cx: &mut Context<Self>) {
        let Some(t) = &self.task else { return };
        let id = t.view.task.id.clone();
        self.run(vec![Command::TaskDropNote { id }], "Note dropped", cx);
    }

    /// A finished agent task, done again from the start. False when this is not one.
    pub(super) fn run_again(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(t) = &self.task else { return false };
        let task = &t.view.task;
        let failed = matches!(task.block, Some(BlockReason::AgentFailed { .. }));
        if task.is_open() || failed || !views::can_run_again(task.kind) {
            return false;
        }
        let cmd = Command::TaskReopen {
            id: task.id.clone(),
            note: Some(views::RUN_AGAIN_NOTE.into()),
        };
        self.run(vec![cmd], "Running again", cx);
        true
    }
}
