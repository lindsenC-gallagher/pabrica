//! A note I type for the agent is sent to one, or keeps its box. The box has no modes of its own:
//! in it every key is text, and Esc leaves it for the keys of the pane.

use std::sync::{Arc, Mutex};

use pabrica_core::fixtures::FakeState;
use pabrica_core::{
    AgentId, BlockReason, Command, EngineHandle, EntityRef, TaskId, TaskKind, TaskStatus,
};

use super::answers::STYLES;
use super::*;

struct Shown {
    ws: Entity<Workspace>,
    pane: Entity<crate::detail::DetailPane>,
    engine: EngineHandle,
    sent: Arc<Mutex<Vec<Command>>>,
}

impl Shown {
    /// Presses `keys`, then lets all they started finish.
    fn keys(&self, keys: &str, cx: &mut VisualTestContext) {
        cx.simulate_keystrokes(keys);
        for _ in 0..10 {
            cx.run_until_parked();
            self.engine.call_blocking(Command::AgentList).unwrap();
        }
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    /// What the pane sent that changes something.
    fn sent(&self) -> Vec<Command> {
        let mut all = std::mem::take(&mut *self.sent.lock().unwrap());
        all.retain(|c| {
            use Command::*;
            matches!(
                c,
                TaskReply { .. } | TaskReopen { .. } | TaskClose { .. } | PrMarkReady { .. }
            )
        });
        all
    }

    fn typed(&self, cx: &mut VisualTestContext) -> String {
        self.pane.read_with(cx, |p, cx| p.typed_reply(cx))
    }
}

/// The sample's Human review as `kind`, blocked on me, in the pane of a whole window.
fn on_task(
    kind: TaskKind,
    change: impl Fn(&mut FakeState, &TaskId) + Send + 'static,
    test: impl Fn(&str, Shown, TaskId, &mut VisualTestContext) + Send + 'static,
) {
    big_stack(move || {
        for style in STYLES {
            let mut state = FakeState::sample();
            let t = (state.tasks.iter_mut())
                .find(|t| t.kind == TaskKind::HumanReview && t.status == TaskStatus::Waiting)
                .unwrap();
            (t.kind, t.status, t.assignee) = (kind, TaskStatus::Blocked, Some(AgentId::me()));
            t.block = Some(BlockReason::HumanReview);
            let id = t.id.clone();
            change(&mut state, &id);
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, state);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            // The commands on their way to the fake engine are kept.
            let real = ws.read_with(cx, |w, _| w.engine.clone());
            let (engine, inbox) = EngineHandle::channel();
            let sent = Arc::new(Mutex::new(Vec::new()));
            let kept = sent.clone();
            std::thread::spawn(move || {
                for e in inbox.requests.iter() {
                    kept.lock().unwrap().push(e.command.clone());
                    // The fake engine has no PRs to mark.
                    let done = match e.command {
                        Command::PrMarkReady { .. } => Ok(pabrica_core::Reply::Ok),
                        c => real.call_blocking(c),
                    };
                    let _ = e.reply.send(done);
                }
            });
            open_detail(&ws, EntityRef::Task(id.clone()), cx);
            let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
            pane.update(cx, |p, _| p.engine = engine.clone());
            let shown = Shown {
                ws,
                pane,
                engine,
                sent,
            };
            test(&format!("{style:?}"), shown, id, cx);
        }
    });
}

fn step(state: &FakeState, id: &TaskId) -> Option<TaskId> {
    let row = &state.tasks.iter().find(|t| &t.id == id).unwrap().row_id;
    let of = |k: TaskKind| matches!(k, TaskKind::Develop | TaskKind::Fix);
    let step = state
        .tasks
        .iter()
        .rev()
        .find(|t| &t.row_id == row && of(t.kind));
    step.map(|t| t.id.clone())
}

fn close_step(state: &mut FakeState, id: &TaskId) {
    let step = step(state, id).unwrap();
    let t = state.tasks.iter_mut().find(|t| t.id == step).unwrap();
    (t.status, t.block) = (TaskStatus::Closed, None);
}

fn sent_back(sent: &[Command]) -> Option<&str> {
    match sent {
        [Command::TaskReopen { note, .. }] => note.as_deref(),
        _ => None,
    }
}

#[test]
fn a_note_on_a_human_review_goes_with_send_back() {
    on_task(TaskKind::HumanReview, close_step, |style, s, _, cx| {
        // Sent from the box.
        s.keys("shift-r b a d shift-b", cx);
        assert_eq!(s.typed(cx), "badB", "{style}: in the box the keys are text");
        s.keys("ctrl-enter", cx);
        let sent = s.sent();
        assert_eq!(sent_back(&sent), Some("badB"), "{style}: {sent:?}");
        assert_eq!(s.typed(cx), "", "{style}");
        let said = s.pane.read_with(cx, |p, _| p.status_text());
        assert_eq!(said.as_deref(), Some("Sent back"), "{style}");
    });
}

#[test]
fn b_after_esc_sends_the_note_back_once() {
    on_task(TaskKind::HumanReview, close_step, |style, s, _, cx| {
        s.keys("shift-r b a d escape", cx);
        // Each earlier press says why it waits: I had just left a box, then the text was off screen.
        let mut sent = Vec::new();
        for _ in 0..3 {
            assert!(sent.is_empty());
            s.keys("b", cx);
            sent = s.sent();
            if !sent.is_empty() {
                break;
            }
            assert_eq!(s.typed(cx), "bad", "{style}: the note is kept");
        }
        assert_eq!(sent_back(&sent), Some("bad"), "{style}: {sent:?}");
        assert_eq!(s.typed(cx), "", "{style}");
    });
}

#[test]
fn a_human_review_with_nothing_to_send_back_to_takes_no_note() {
    let drop_steps = |state: &mut FakeState, id: &TaskId| {
        while let Some(step) = step(state, id) {
            state.tasks.retain(|t| t.id != step);
        }
    };
    on_task(TaskKind::HumanReview, drop_steps, |style, s, _, cx| {
        s.keys("shift-r", cx);
        assert!(focused(cx).is_some());
        let said = s.pane.read_with(cx, |p, _| p.status_text()).unwrap();
        assert!(said.contains("no Develop or Fix"), "{style}: {said}");
        s.keys("d ctrl-enter", cx);
        assert_eq!(s.typed(cx), "", "{style}: no box has the keys");
        assert!(s.sent().is_empty(), "{style}");
    });
}

#[test]
fn shift_r_on_a_task_no_agent_works_on_asks_claude_about_its_pr() {
    let with_pr = |state: &mut FakeState, id: &TaskId| {
        let row = state
            .tasks
            .iter()
            .find(|t| &t.id == id)
            .unwrap()
            .row_id
            .clone();
        let pr = state.rows.iter().find_map(|r| r.pr.clone());
        (state.rows.iter_mut().find(|r| r.id == row).unwrap()).pr = pr;
    };
    for kind in [TaskKind::ReReview, TaskKind::Mention, TaskKind::Merge] {
        on_task(kind, with_pr, move |style, s, _, cx| {
            // Typed while an agent still worked on it: it is refused and kept.
            s.pane.update_in(cx, |p, window, cx| {
                p.type_reply("look at the door", window, cx);
                p.reply_now(window, cx);
            });
            s.keys("", cx);
            assert!(s.sent().is_empty(), "{style} {kind:?}");
            assert_eq!(s.typed(cx), "look at the door", "{style} {kind:?}");
            assert!(!s.ws.read_with(cx, |w, _| w.chat_open));
            cx.update(|window, cx| window.focus(&s.pane.focus_handle(cx), cx));
            s.keys("shift-r", cx);
            let (open, about) = s.ws.read_with(cx, |w, cx| {
                (w.chat_open, w.chat_panel.read(cx).about().cloned())
            });
            assert!(open, "{style} {kind:?}");
            assert!(matches!(about, Some(EntityRef::Pr(_))), "{style} {about:?}");
        });
    }
}

#[test]
fn a_follow_up_on_a_finished_review_is_a_reply_to_its_agent() {
    let ran = |state: &mut FakeState, id: &TaskId| {
        let session = state.sessions[0].id.clone();
        let t = state.tasks.iter_mut().find(|t| &t.id == id).unwrap();
        t.session = Some(session);
    };
    on_task(TaskKind::CodeReview, ran, |style, s, id, cx| {
        s.keys("shift-r w h y ctrl-enter", cx);
        let want = Command::TaskReply {
            id: id.clone(),
            text: "why".into(),
        };
        assert_eq!(s.sent(), [want], "{style}");
        assert_eq!(s.typed(cx), "", "{style}");
        assert_eq!(task_status(&s.ws, &id, cx), TaskStatus::Waiting, "{style}");
    });
}

#[test]
fn approve_names_only_what_happens() {
    for pr in [false, true] {
        let set = move |state: &mut FakeState, id: &TaskId| {
            let row = state
                .tasks
                .iter()
                .find(|t| &t.id == id)
                .unwrap()
                .row_id
                .clone();
            let some = state.rows.iter().find_map(|r| r.pr.clone());
            let row = state.rows.iter_mut().find(|r| r.id == row).unwrap();
            row.pr = some.filter(|_| pr);
        };
        on_task(TaskKind::HumanReview, set, move |style, s, _, cx| {
            s.keys("a", cx);
            let marks = s
                .sent()
                .iter()
                .any(|c| matches!(c, Command::PrMarkReady { .. }));
            assert_eq!(marks, pr, "{style}");
            let said = s.pane.read_with(cx, |p, _| p.status_text()).unwrap();
            assert_eq!(said.contains("ready for review"), pr, "{style}: {said}");
        });
    }
}

fn close_review(state: &mut FakeState, id: &TaskId) {
    let session = state.sessions[0].id.clone();
    let t = state.tasks.iter_mut().find(|t| &t.id == id).unwrap();
    (t.session, t.status, t.block) = (Some(session), TaskStatus::Closed, None);
    t.resolution = Some(pabrica_core::Resolution::Done);
}

#[test]
fn a_closed_review_takes_a_follow_up_while_its_row_is_open() {
    for kind in [TaskKind::PrSummary, TaskKind::CodeReview] {
        on_task(kind, close_review, move |style, s, id, cx| {
            s.keys("shift-r w h y ctrl-enter", cx);
            let want = Command::TaskReply {
                id: id.clone(),
                text: "why".into(),
            };
            assert_eq!(s.sent(), [want], "{style} {kind:?}");
            assert_eq!(task_status(&s.ws, &id, cx), TaskStatus::Waiting, "{style}");
        });
    }
    let row_too = |state: &mut FakeState, id: &TaskId| {
        close_review(state, id);
        let row = (state.tasks.iter().find(|t| &t.id == id))
            .unwrap()
            .row_id
            .clone();
        let row = state.rows.iter_mut().find(|r| r.id == row).unwrap();
        row.state = pabrica_core::RowState::Closed;
    };
    on_task(TaskKind::CodeReview, row_too, |style, s, _, cx| {
        no_box(style, &s, "row is closed", cx);
    });
}

/// `Shift+R` opens no box and says why.
fn no_box(style: &str, s: &Shown, why: &str, cx: &mut VisualTestContext) {
    s.keys("shift-r", cx);
    let said = s.pane.read_with(cx, |p, _| p.status_text());
    let said = said.unwrap_or_default();
    assert!(said.contains(why), "{style}: {said}");
    s.keys("d ctrl-enter", cx);
    assert_eq!(s.typed(cx), "", "{style}: no box has the keys");
    assert!(s.sent().is_empty(), "{style}");
}

#[test]
fn an_answered_mention_and_a_verify_with_nowhere_to_run_have_no_box() {
    let answered = |state: &mut FakeState, id: &TaskId| {
        let t = state.tasks.iter_mut().find(|t| &t.id == id).unwrap();
        (t.status, t.block) = (TaskStatus::Answered, None);
    };
    on_task(TaskKind::ClaudeMention, answered, |style, s, _, cx| {
        no_box(style, &s, "No agent works on this task", cx);
    });
    let no_envs = |state: &mut FakeState, id: &TaskId| {
        let t = state.tasks.iter_mut().find(|t| &t.id == id).unwrap();
        t.block = Some(BlockReason::Question {
            text: pabrica_core::NO_ENVIRONMENTS.into(),
            questions: vec![],
        });
        t.assignee = None;
    };
    on_task(TaskKind::VerifyMatrix, no_envs, |style, s, _, cx| {
        no_box(style, &s, "Add the test environments", cx);
    });
}

#[test]
fn approving_a_work_item_draft_names_the_one_on_screen() {
    let drafts = |state: &mut FakeState, id: &TaskId| {
        let t = state.tasks.iter_mut().find(|t| &t.id == id).unwrap();
        t.block = Some(BlockReason::WorkItemDraft);
        let mut a = state.artifacts[0].clone();
        (a.row_id, a.task_id) = (t.row_id.clone(), Some(id.clone()));
        a.kind = pabrica_core::ArtifactKind::WorkItemDraft;
        for (n, name) in ["art_new", "art_old"].into_iter().enumerate() {
            a.id = name.into();
            a.created_at -= chrono::Duration::hours(n as i64);
            state.artifacts.push(a.clone());
        }
    };
    on_task(TaskKind::FillTfs, drafts, |style, s, _, cx| {
        s.keys("a", cx);
        s.keys("a", cx);
        let all = std::mem::take(&mut *s.sent.lock().unwrap());
        let named = all.iter().find_map(|c| match c {
            Command::TaskTriage {
                fix: true, note, ..
            } => Some(note.clone()),
            _ => None,
        });
        assert_eq!(named, Some(Some("art_new".into())), "{style}");
    });
}
