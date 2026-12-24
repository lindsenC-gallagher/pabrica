//! What I typed or started on one task, after I open another one or close the pane.

use pabrica_core::fixtures::{FakeEngine, FakeState};
use pabrica_core::{BlockReason, PrSnapshot, QuestionItem};

use gpui_component::WindowExt as _;

use super::typed::{MY_NOTE, MY_REPLY};
use super::*;

thread_local! {
    /// Every failure shown as a message in the window.
    pub static SAID: std::cell::RefCell<Vec<String>> = Default::default();
}

fn said() -> Vec<String> {
    SAID.with(|s| s.borrow_mut().drain(..).collect())
}

fn settle(engine: &EngineHandle, cx: &mut gpui::VisualTestContext) {
    for _ in 0..10 {
        cx.run_until_parked();
        engine.call_blocking(Command::AgentList).unwrap();
    }
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// Runs `test` on a pane that shows `target`, in a window.
fn on_pane(
    state: FakeState,
    target: DetailTarget,
    test: impl FnOnce(&EngineHandle, Entity<DetailPane>, &mut gpui::VisualTestContext) + Send + 'static,
) {
    let run = std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let engine = FakeEngine::start_with(state);
            let mut app = gpui::TestAppContext::single();
            app.update(gpui_component::init);
            let mut pane = None;
            let (_, cx) = app.add_window_view(|window, cx| {
                let p = cx.new(|cx| DetailPane::new(engine.clone(), target, cx));
                pane = Some(p.clone());
                gpui_component::Root::new(p, window, cx)
            });
            settle(&engine, cx);
            test(&engine, pane.unwrap(), cx);
        })
        .unwrap();
    run.join().unwrap();
}

fn tasks(state: &FakeState) -> (DetailTarget, DetailTarget) {
    let task = |i: usize| DetailTarget::Task(state.tasks[i].id.clone());
    (task(0), task(1))
}

fn detail_of(snap: &PrSnapshot) -> PrDetail {
    let d = serde_json::json!({ "snapshot": snap, "author": "", "body_md": "", "checks": [],
        "threads": [], "comments": [] });
    serde_json::from_value(d).unwrap()
}

#[test]
fn half_typed_text_belongs_to_the_task_it_was_typed_on() {
    let mut state = FakeState::sample();
    let ask = |n: &str| QuestionItem {
        question: format!("Question {n}?"),
        recommended: None,
    };
    state.tasks[0].block = Some(BlockReason::Question {
        text: "Two things".into(),
        questions: vec![ask("one"), ask("two")],
    });
    let (a, b) = tasks(&state);
    on_pane(state, a.clone(), move |engine, pane, cx| {
        pane.update_in(cx, |p, window, cx| {
            p.type_reply("for the first", window, cx);
            let answer = p.answers.boxes[0].clone();
            answer.update(cx, |i, cx| i.set_value("answer", window, cx));
            p.edit_description(window, cx);
            let description = p.desc_edit.clone().unwrap();
            description.update(cx, |i, cx| i.set_value("description", window, cx));
            p.start_reject("dec_1".into(), window, cx);
            let note = p.signoff.note.clone().unwrap();
            note.update(cx, |i, cx| i.set_value("note", window, cx));
        });
        settle(engine, cx);
        pane.update(cx, |p, cx| p.open(b.clone(), cx));
        settle(engine, cx);
        pane.read_with(cx, |p, cx| {
            assert_eq!(p.typed_reply(cx), "");
            assert!(p.answers.boxes.is_empty() && p.desc_edit.is_none());
            assert!(p.signoff.note.is_none() && p.signoff.rejecting.is_none());
        });
        let unsaved = cx.update(|_, cx| crate::unsaved::names(cx));
        for what in [
            "a reply to the agent",
            "an answer to the agent",
            "a description",
            "a sign-off note",
        ] {
            assert!(
                unsaved.iter().any(|n| n.starts_with(what)),
                "{what}: {unsaved:?}"
            );
        }

        pane.update_in(cx, |p, window, cx| {
            p.type_reply("for the second", window, cx)
        });
        pane.update(cx, |p, cx| p.open(a.clone(), cx));
        settle(engine, cx);
        pane.read_with(cx, |p, cx| {
            assert_eq!(p.typed_reply(cx), "for the first");
            assert_eq!(p.answers.boxes[0].read(cx).value(), "answer");
            let description = p.desc_edit.as_ref().unwrap();
            assert_eq!(description.read(cx).value(), "description");
            assert_eq!(p.signoff.note.as_ref().unwrap().read(cx).value(), "note");
            assert_eq!(p.signoff.rejecting, Some("dec_1".into()));
        });
        pane.update(cx, |p, cx| p.open(b.clone(), cx));
        settle(engine, cx);
        pane.read_with(cx, |p, cx| assert_eq!(p.typed_reply(cx), "for the second"));
    });
}

#[test]
fn a_reply_on_a_review_thread_waits_on_its_own_pr() {
    let state = FakeState::sample();
    let prs = [state.prs[0].clone(), state.prs[1].clone()];
    let pr = |i: usize| DetailTarget::Pr(prs[i].pr.clone());
    let (a, b, snap) = (pr(0), pr(1), prs[0].clone());
    on_pane(state, a.clone(), move |engine, pane, cx| {
        let write = |p: &mut DetailPane, window: &mut Window, cx: &mut Context<DetailPane>| {
            p.pr = Some(detail_of(&snap));
            p.open_thread_reply("T1".into(), window, cx);
            p.thread_reply.as_mut().unwrap().draft = Some("Done.".into());
        };
        pane.update_in(cx, |p, window, cx| {
            write(p, window, cx);
            p.send_thread_reply(cx);
            p.open(b.clone(), cx);
            assert!(p.thread_reply.is_none());
        });
        settle(engine, cx);
        // It could not be sent, so it is still there and can be sent again.
        assert_eq!(said().len(), 1);
        pane.update(cx, |p, cx| p.open(a.clone(), cx));
        settle(engine, cx);
        pane.read_with(cx, |p, _| {
            let r = p.thread_reply.as_ref().expect("my text is still there");
            assert_eq!(r.draft.as_deref(), Some("Done."));
            assert!(r.error.is_some() && !r.sending);
        });
    });
}

#[test]
fn review_and_summarise_act_on_the_pr_shown() {
    let state = FakeState::sample();
    let prs = [state.prs[0].clone(), state.prs[1].clone()];
    let pr = |i: usize| DetailTarget::Pr(prs[i].pr.clone());
    let (a, b) = (pr(0), pr(1));
    on_pane(state, a, move |engine, pane, cx| {
        pane.update(cx, |p, cx| {
            p.pr = Some(detail_of(&prs[0]));
            p.load_ghplus(prs[0].pr.clone(), cx);
        });
        settle(engine, cx);
        // The second PR is in, and its diff is not.
        pane.update(cx, |p, cx| {
            p.open(b.clone(), cx);
            assert_eq!(p.shown_pr(), None);
            p.pr = Some(detail_of(&prs[1]));
            assert_eq!(p.shown_pr().as_ref(), Some(&prs[1].pr));
        });
    });
}

/// Something that fails, with text of mine in it.
fn bad_reply() -> Command {
    Command::TaskReply {
        id: "no_such_task".into(),
        text: "use the blue door".into(),
    }
}

#[test]
fn a_failure_after_the_pane_closed_is_shown_with_what_i_typed() {
    let state = FakeState::sample();
    let title = state.tasks[0].title.clone();
    let (a, b) = tasks(&state);
    on_pane(state, b, move |engine, _shown, cx| {
        let closed = cx.update(|_, cx| cx.new(|cx| DetailPane::new(engine.clone(), a, cx)));
        settle(engine, cx);
        closed.update(cx, |p, cx| p.run(vec![bad_reply()], "Reply sent", cx));
        drop(closed);
        settle(engine, cx);
        let said = said();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].starts_with(&title), "{said:?}");
        assert!(said[0].contains("use the blue door"), "{said:?}");
        let shown = cx.update(|window, cx| {
            use gpui_component::WindowExt as _;
            window.notifications(cx).len()
        });
        assert_eq!(shown, 1);
    });
}

#[test]
fn a_send_back_that_fails_after_i_left_names_its_own_task() {
    let mut state = FakeState::sample();
    let row = state.tasks[0].row_id.clone();
    state
        .tasks
        .retain(|t| t.row_id != row || !matches!(t.kind, TaskKind::Develop | TaskKind::Fix));
    let first = state.tasks.iter().find(|t| t.row_id == row).unwrap();
    let (a, title) = (DetailTarget::Task(first.id.clone()), first.title.clone());
    let other = state.tasks.iter().find(|t| t.title != title).unwrap();
    let b = DetailTarget::Task(other.id.clone());
    on_pane(state, a, move |engine, pane, cx| {
        pane.update(cx, |p, cx| {
            p.send_back(cx);
            p.open(b, cx);
        });
        settle(engine, cx);
        let said = said();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].starts_with(&title), "{said:?}");
        pane.read_with(cx, |p, _| assert_eq!(p.error, None));
    });
}

#[test]
fn a_review_that_fails_after_i_left_is_said() {
    let state = FakeState::sample();
    let prs = [state.prs[0].clone(), state.prs[1].clone()];
    let pr = |i: usize| DetailTarget::Pr(prs[i].pr.clone());
    let (a, b) = (pr(0), pr(1));
    on_pane(state, a, move |engine, pane, cx| {
        pane.update(cx, |p, cx| {
            p.pr = Some(detail_of(&prs[0]));
            p.load_ghplus(prs[0].pr.clone(), cx);
        });
        settle(engine, cx);
        pane.update(cx, |p, cx| {
            p.run_skill(pabrica_core::ghplus::PrSkillKind::Review, cx);
            p.open_summary_page(cx);
            p.open(b, cx);
        });
        settle(engine, cx);
        // The fake engine knows neither.
        assert_eq!(said().len(), 2);
    });
}

#[test]
fn a_load_that_works_again_clears_the_error_of_a_load() {
    let state = FakeState::sample();
    let (a, _) = tasks(&state);
    on_pane(state, a.clone(), move |engine, pane, cx| {
        pane.update(cx, |p, cx| p.run(vec![bad_reply()], "Reply sent", cx));
        settle(engine, cx);
        pane.update(cx, |p, cx| {
            assert!(p.error.is_some(), "the action failed");
            p.target = DetailTarget::Task("no_such_task".into());
            p.load(cx);
        });
        settle(engine, cx);
        pane.update(cx, |p, cx| {
            assert!(p.error.is_some(), "the load failed");
            p.target = a;
            p.load(cx);
        });
        settle(engine, cx);
        pane.read_with(cx, |p, _| assert_eq!(p.error, None));
    });
}

#[test]
fn a_work_item_that_fails_says_so_on_a_row_whose_pr_loaded() {
    let mut state = FakeState::sample();
    let i = (state.rows.iter())
        .position(|r| r.pr.is_some() && r.work_item.is_some())
        .expect("a row with both");
    let row = DetailTarget::Row(state.rows[i].id.clone());
    state.work_items.clear();
    let snap = state.prs[0].clone();
    on_pane(state, row, move |engine, pane, cx| {
        pane.update(cx, |p, cx| {
            p.pr = Some(detail_of(&snap));
            p.set_tab(ROW_TAB_WI, cx);
        });
        settle(engine, cx);
        pane.read_with(cx, |p, _| assert!(p.remote_note.is_some()));
    });
}

/// A note goes out once: the next approval must not send it again.
#[test]
fn a_note_is_taken_out_of_the_box_as_it_goes() {
    type Act = fn(&mut DetailPane, &mut Context<DetailPane>);
    let acts: [Act; 3] = [
        |p, cx| p.triage(true, cx),
        |p, cx| p.retry(false, cx),
        |p, cx| p.send_back(cx),
    ];
    let mut state = FakeState::sample();
    state.tasks[0].status = TaskStatus::Blocked;
    state.tasks[0].block = Some(BlockReason::AgentFailed {
        error: "stopped".into(),
    });
    let (a, _) = tasks(&state);
    on_pane(state, a, move |engine, pane, cx| {
        for (i, act) in acts.into_iter().enumerate() {
            pane.update_in(cx, |p, window, cx| {
                p.type_reply("do not use the blue door", window, cx);
                cx.notify();
            });
            settle(engine, cx);
            pane.update(cx, |p, cx| {
                let t = p.task.as_mut().unwrap();
                t.view.task.id = "no_such_task".into();
                t.row.id = "no_such_row".into();
                act(p, cx);
            });
            settle(engine, cx);
            pane.update(cx, |p, cx| {
                // The first press only scrolled to the note.
                if !p.typed_reply(cx).is_empty() {
                    act(p, cx);
                }
            });
            settle(engine, cx);
            pane.read_with(cx, |p, cx| {
                assert_eq!(p.typed_reply(cx), "", "{i}");
                let e = p.error.clone().unwrap_or_default();
                assert!(e.contains("do not use the blue door"), "{i}: {e}");
            });
        }
    });
}

#[test]
fn accepting_a_decision_ends_the_rejection_i_was_writing() {
    let state = FakeState::sample();
    let (a, _) = tasks(&state);
    on_pane(state, a, |_, pane, cx| {
        pane.update_in(cx, |p, window, cx| {
            p.start_reject("dec_1".into(), window, cx);
            p.accept("dec_2".into(), cx);
            assert_eq!(p.signoff.rejecting, Some("dec_1".into()));
            p.accept("dec_1".into(), cx);
            assert!(p.signoff.rejecting.is_none() && p.signoff.note.is_none());
        });
    });
}

/// Text that moved to another pane is sent from there with Ctrl+Enter, once.
#[test]
fn ctrl_enter_sends_text_that_came_from_another_pane() {
    let mut state = FakeState::sample();
    state.tasks[0].status = TaskStatus::Blocked;
    let (a, b) = tasks(&state);
    on_pane(state, a.clone(), move |engine, pane, cx| {
        let first = cx.update(|_, cx| cx.new(|cx| DetailPane::new(engine.clone(), a.clone(), cx)));
        settle(engine, cx);
        first.update_in(cx, |p, window, cx| p.type_reply("typed", window, cx));
        pane.update(cx, |p, cx| p.open(b, cx));
        settle(engine, cx);
        pane.update(cx, |p, cx| p.open(a, cx));
        settle(engine, cx);
        assert_eq!(first.read_with(cx, |p, cx| p.typed_reply(cx)), "");
        let input = pane.read_with(cx, |p, cx| {
            assert_eq!(p.typed_reply(cx), "typed");
            p.reply.clone().unwrap()
        });
        input.update(cx, |_, cx| {
            cx.emit(InputEvent::PressEnter {
                secondary: true,
                shift: false,
            })
        });
        settle(engine, cx);
        pane.read_with(cx, |p, cx| {
            assert_eq!(p.typed_reply(cx), "");
            assert_eq!(p.error, None);
            assert_eq!(p.status.as_deref(), Some("Reply sent"));
        });
    });
}

/// A task whose agent wrote a reply for a reviewer's thread, which waits for me to post it.
fn reply_waits() -> (FakeState, DetailTarget) {
    let mut state = FakeState::sample();
    let t = &mut state.tasks[0];
    (t.kind, t.status) = (TaskKind::AddressComment, TaskStatus::Blocked);
    t.block = Some(BlockReason::ReplyDraft);
    let a = serde_json::json!({ "id": "art_reply", "row_id": t.row_id, "task_id": t.id,
        "kind": "summary", "title": "Reply", "content_md": "Dropped the second redirect.",
        "created_at": "2026-12-23T00:00:00Z" });
    let id = t.id.clone();
    state.artifacts.retain(|x| x.task_id.as_ref() != Some(&id));
    state.artifacts.push(serde_json::from_value(a).unwrap());
    (state, DetailTarget::Task(id))
}

#[test]
fn post_reply_posts_the_draft_and_never_my_note_to_the_agent() {
    let (state, target) = reply_waits();
    on_pane(state, target, |engine, pane, cx| {
        pane.update_in(cx, |p, window, cx| {
            p.type_reply("check the blue door", window, cx);
            // The reply is not on this tab, so the key shows it first.
            p.set_tab(TASK_TAB_SESSION, cx);
            p.decide(true, window, cx);
            assert_eq!(p.tab, 0);
        });
        settle(engine, cx);
        pane.update_in(cx, |p, window, cx| {
            assert_eq!(p.error, None, "nothing was sent");
            p.task.as_mut().unwrap().view.task.id = "no_such_task".into();
            p.decide(true, window, cx);
        });
        settle(engine, cx);
        pane.read_with(cx, |p, cx| {
            let e = p.error.clone().unwrap();
            assert!(e.ends_with("Dropped the second redirect."), "{e}");
            assert_eq!(p.typed_reply(cx), "check the blue door");
        });
    });
}

#[test]
fn dismiss_leaves_my_note_in_its_box() {
    let mut state = FakeState::sample();
    let t = &mut state.tasks[0];
    (t.kind, t.status) = (TaskKind::TriageComment, TaskStatus::Blocked);
    let (a, _) = tasks(&state);
    on_pane(state, a, |engine, pane, cx| {
        for (fix, left) in [(false, "note"), (true, "")] {
            pane.update_in(cx, |p, window, cx| {
                p.type_reply("note", window, cx);
                cx.notify();
            });
            settle(engine, cx);
            pane.update(cx, |p, cx| {
                p.task.as_mut().unwrap().view.task.id = "no_such_task".into();
                p.triage(fix, cx);
            });
            settle(engine, cx);
            pane.read_with(cx, |p, cx| assert_eq!(p.typed_reply(cx), left));
        }
    });
}

/// Fix it sends the note, so the key goes to its box and letters press no button.
#[test]
fn shift_r_on_a_comment_that_waits_for_fix_it_goes_to_the_note() {
    let mut state = FakeState::sample();
    let t = &mut state.tasks[0];
    (t.kind, t.status, t.block) = (TaskKind::TriageComment, TaskStatus::Blocked, None);
    let (a, _) = tasks(&state);
    on_pane(state, a, |engine, pane, cx| {
        pane.update_in(cx, |p, window, cx| {
            p.set_tab(TASK_TAB_SESSION, cx);
            p.focus_reply(window, cx);
        });
        settle(engine, cx);
        cx.simulate_input("fix d y");
        settle(engine, cx);
        pane.read_with(cx, |p, cx| {
            assert_eq!((p.tab, p.typed_reply(cx).as_str()), (0, "fix d y"));
            assert_eq!(p.error, None);
        });
    });
}

#[test]
fn a_pane_that_comes_back_to_the_front_has_the_text_again() {
    let state = FakeState::sample();
    let (a, _) = tasks(&state);
    on_pane(state, a.clone(), move |engine, pane, cx| {
        pane.update_in(cx, |p, window, cx| p.type_reply("typed", window, cx));
        let tab = cx.update(|_, cx| cx.new(|cx| DetailPane::new(engine.clone(), a, cx)));
        settle(engine, cx);
        tab.read_with(cx, |p, cx| assert_eq!(p.typed_reply(cx), "typed"));
        // The window draws twice without the first pane, then with it.
        cx.update(|_, cx| {
            all_away(cx);
            all_away(cx);
        });
        pane.update(cx, |_, cx| cx.notify());
        settle(engine, cx);
        pane.read_with(cx, |p, cx| assert_eq!(p.typed_reply(cx), "typed"));
    });
}

/// A key posts what I can read: with another tab in front, the first press only opens the PR tab.
#[test]
fn a_reply_that_is_not_on_screen_is_shown_before_a_key_posts_or_drops_it() {
    for yes in [true, false] {
        let state = FakeState::sample();
        let mut detail = detail_of(&state.prs[0]);
        let thread = |i: usize| {
            serde_json::json!({ "id": format!("T{i}"), "resolved": false, "comments": [{
                "id": "c", "author": "ann", "is_bot": false, "body_md": "Line.\n\n".repeat(20),
                "created_at": "2026-12-23T00:00:00Z" }] })
        };
        let threads = (1..6).map(|i| serde_json::from_value(thread(i)).unwrap());
        detail.threads = threads.collect();
        let row = DetailTarget::Row("row_feature".into());
        on_pane(state, row, move |engine, pane, cx| {
            pane.update_in(cx, |p, window, cx| {
                p.pr = Some(detail);
                p.open_thread_reply("T5".into(), window, cx);
                p.thread_reply.as_mut().unwrap().draft = Some("Done.".into());
                p.decide(yes, window, cx);
                assert_eq!(p.tab, ROW_TAB_PR);
            });
            settle(engine, cx);
            settle(engine, cx);
            pane.update_in(cx, |p, window, cx| {
                let r = p
                    .thread_reply
                    .as_ref()
                    .expect("the first press drops nothing");
                assert!(
                    !r.sending && r.error.is_none(),
                    "the first press posts nothing"
                );
                p.decide(yes, window, cx);
                let r = p.thread_reply.as_ref();
                assert_eq!(r.map(|r| r.sending), yes.then_some(true));
            });
        });
    }
}

/// The text in the reply's own box, and what became of the last command.
fn in_box(p: &DetailPane, cx: &gpui::App) -> String {
    p.post.as_ref().unwrap().input.read(cx).value().to_string()
}

fn edit_post(p: &mut DetailPane, text: &str, window: &mut Window, cx: &mut Context<DetailPane>) {
    let input = p.post.as_ref().unwrap().input.clone();
    input.update(cx, |i, cx| i.set_value(text.to_owned(), window, cx));
    cx.notify();
}

/// The agent's draft becomes `text`, as after a reload.
fn new_draft(p: &mut DetailPane, text: &str, cx: &mut Context<DetailPane>) {
    let all = p.task.as_mut().unwrap().artifacts.iter_mut();
    for a in all.filter(|a| a.kind == pabrica_core::ArtifactKind::Summary) {
        a.content_md = text.into();
    }
    cx.notify();
}

/// Commands on this task fail, with the text that was sent in the error.
fn refuse(p: &mut DetailPane) {
    p.task.as_mut().unwrap().view.task.id = "no_such_task".into();
}

#[test]
fn a_reply_scrolled_out_of_view_is_shown_before_a_key_posts_it() {
    let (mut state, target) = reply_waits();
    state.tasks[0].body_md = "Line.\n\n".repeat(200);
    on_pane(state, target, |engine, pane, cx| {
        pane.update_in(cx, |p, window, cx| {
            refuse(p);
            let (view, at) = (p.body_scroll.bounds(), p.drawn_at(MY_REPLY).unwrap());
            let away = match at.top() < view.center().y {
                true => -p.body_scroll.max_offset().y,
                false => gpui::px(0.),
            };
            p.body_scroll.set_offset(gpui::point(gpui::px(0.), away));
            window.refresh();
            cx.notify();
        });
        settle(engine, cx);
        pane.update_in(cx, |p, window, cx| p.decide(true, window, cx));
        settle(engine, cx);
        pane.update_in(cx, |p, window, cx| {
            assert_eq!(p.error, None, "nothing is sent while I cannot see it");
            let (view, at) = (p.body_scroll.bounds(), p.drawn_at(MY_REPLY).unwrap());
            assert!(at.top() >= view.top() && at.bottom() <= view.bottom() + gpui::px(1.));
            p.decide(true, window, cx);
        });
        settle(engine, cx);
        pane.read_with(cx, |p, _| {
            assert!(p.error.is_some(), "the second press sends it")
        });
    });
}

#[test]
fn a_swapped_draft_says_so_and_the_first_key_after_it_does_nothing() {
    for yes in [true, false] {
        let (state, target) = reply_waits();
        on_pane(state, target, move |engine, pane, cx| {
            pane.update(cx, |p, cx| {
                refuse(p);
                new_draft(p, "Another text.", cx);
            });
            settle(engine, cx);
            pane.update_in(cx, |p, window, cx| {
                assert_eq!(in_box(p, cx), "Another text.");
                assert!(
                    p.post.as_ref().unwrap().changed,
                    "the pane says that it changed"
                );
                p.decide(yes, window, cx);
            });
            settle(engine, cx);
            pane.update_in(cx, |p, window, cx| {
                assert_eq!(p.error, None, "{yes}: the key was meant for the old draft");
                p.decide(yes, window, cx);
            });
            settle(engine, cx);
            pane.read_with(cx, |p, _| assert!(p.error.is_some(), "{yes}"));
        });
    }
}

#[test]
fn a_newer_draft_never_replaces_my_text_and_the_pane_says_it_exists() {
    let (state, target) = reply_waits();
    on_pane(state, target, |engine, pane, cx| {
        pane.update_in(cx, |p, window, cx| edit_post(p, "Mine.", window, cx));
        settle(engine, cx);
        pane.update(cx, |p, cx| {
            assert!(!p.post.as_ref().unwrap().newer);
            new_draft(p, "Another text.", cx);
        });
        settle(engine, cx);
        pane.update(cx, |p, cx| {
            assert_eq!(in_box(p, cx), "Mine.");
            assert!(p.post.as_ref().unwrap().newer);
            // What I sent comes back as the draft: it is not a change.
            new_draft(p, "Mine.", cx);
        });
        settle(engine, cx);
        pane.read_with(cx, |p, cx| {
            let post = p.post.as_ref().unwrap();
            assert!(!post.newer && !post.changed && !post.edited(cx));
        });
    });
}

#[test]
fn discard_asks_first_when_i_edited_the_reply() {
    let (state, target) = reply_waits();
    on_pane(state, target, |engine, pane, cx| {
        pane.update_in(cx, |p, window, cx| {
            refuse(p);
            edit_post(p, "Mine.", window, cx);
            p.decide(false, window, cx);
        });
        settle(engine, cx);
        cx.update(|window, cx| assert!(window.has_active_dialog(cx), "a question is open"));
        pane.read_with(cx, |p, cx| {
            assert_eq!(p.error, None);
            assert_eq!(in_box(p, cx), "Mine.");
        });
        cx.simulate_keystrokes("alt-d");
        settle(engine, cx);
        cx.update(|window, cx| assert!(!window.has_active_dialog(cx)));
        pane.read_with(cx, |p, _| assert!(p.error.is_some(), "Discard was sent"));
    });
}

/// "Posted" is the host's answer. Until then no key sends the reply again.
#[test]
fn a_reply_on_its_way_is_not_called_posted_and_cannot_be_sent_again() {
    let (mut state, target) = reply_waits();
    state.tasks[0].reply = Some(pabrica_core::ReplyPost::Posting);
    on_pane(state, target, |engine, pane, cx| {
        pane.update_in(cx, |p, window, cx| {
            refuse(p);
            p.decide(true, window, cx);
            p.decide(false, window, cx);
        });
        settle(engine, cx);
        pane.read_with(cx, |p, _| assert_eq!((&p.error, &p.status), (&None, &None)));
    });
    let (state, target) = reply_waits();
    on_pane(state, target, |engine, pane, cx| {
        pane.update_in(cx, |p, window, cx| p.decide(true, window, cx));
        settle(engine, cx);
        pane.read_with(cx, |p, _| {
            assert_eq!(p.error, None);
            let said = p.status.clone().unwrap_or_default().to_string();
            assert!(!said.contains("posted"), "{said}");
        });
    });
}

/// Shift+R is for the agent and `e` for the reply, from the pane and from the board or palette.
#[test]
fn shift_r_never_types_in_the_reply_that_is_posted() {
    let (state, target) = reply_waits();
    on_pane(state, target, |engine, pane, cx| {
        let draft = pane.read_with(cx, in_box);
        pane.update_in(cx, |p, window, cx| {
            p.set_tab(TASK_TAB_SESSION, cx);
            p.focus_reply(window, cx);
        });
        settle(engine, cx);
        cx.simulate_input("check the blue door");
        settle(engine, cx);
        pane.update_in(cx, |p, window, cx| {
            assert_eq!(p.tab, 0);
            assert_eq!(in_box(p, cx), draft);
            assert_eq!(p.typed_reply(cx), "check the blue door");
            assert!(p.drawn_at(MY_NOTE).is_some(), "its box is on screen");
            // `e` goes to the end of the reply.
            p.edit(window, cx);
        });
        settle(engine, cx);
        cx.simulate_input(" Thanks.");
        settle(engine, cx);
        pane.update_in(cx, |p, window, cx| {
            assert_eq!(in_box(p, cx), format!("{draft} Thanks."));
            refuse(p);
            p.decide(true, window, cx);
            let said = p.status.clone().unwrap_or_default();
            assert!(said.contains("You changed this reply"), "{said}");
        });
        settle(engine, cx);
        pane.update_in(cx, |p, window, cx| {
            assert_eq!(p.error, None, "the first press only tells");
            p.decide(true, window, cx);
        });
        settle(engine, cx);
        pane.read_with(cx, |p, cx| {
            assert!(p.error.is_some(), "the second one posts");
            assert_eq!(p.typed_reply(cx), "check the blue door");
        });
    });
}

#[test]
fn a_note_goes_to_the_agent_while_a_reply_waits_and_not_while_it_is_posted() {
    for posting in [false, true] {
        let (mut state, target) = reply_waits();
        if posting {
            state.tasks[0].reply = Some(pabrica_core::ReplyPost::Posting);
        }
        on_pane(state, target, move |engine, pane, cx| {
            pane.update_in(cx, |p, window, cx| {
                p.focus_reply(window, cx);
                let moved = p.post.as_ref().unwrap().note;
                assert_eq!(moved, !posting);
                p.type_reply("check the blue door", window, cx);
                p.send_reply(window, cx);
            });
            settle(engine, cx);
            pane.read_with(cx, |p, cx| {
                let left = p.typed_reply(cx);
                assert_eq!(left.is_empty(), !posting, "{left}");
                let e = p.error.clone().unwrap_or_default();
                assert_eq!(e.contains("not sent"), posting, "{e}");
            });
        });
    }
}

/// The keys as I press them, in both styles. Esc is vim's way to normal mode, where `a` means
/// append, so the first A after a box never posts.
#[test]
fn keys_after_a_text_box_never_post_by_accident() {
    use crate::keymap::KeymapStyle;
    for style in [KeymapStyle::Vim, KeymapStyle::Default] {
        let vim = style == KeymapStyle::Vim;
        let (edit, back) = if vim { ("i", "shift-b") } else { ("e", "b") };
        for note in [false, true] {
            let (state, target) = reply_waits();
            on_pane(state, target, move |engine, pane, cx| {
                cx.update(|_, cx| {
                    crate::keymap::bind(cx);
                    crate::keymap::apply(&Default::default(), style, cx);
                });
                let keys = |keys: &str, cx: &mut gpui::VisualTestContext| {
                    cx.simulate_keystrokes(keys);
                    settle(engine, cx);
                };
                let draft = pane.read_with(cx, in_box);
                pane.update_in(cx, |p, window, cx| window.focus(&p.focus, cx));
                keys(if note { "shift-r" } else { edit }, cx);
                // In a box the letters are text.
                keys("a b shift-r", cx);
                pane.update_in(cx, |p, _, cx| {
                    let (reply, sent) = match note {
                        true => (draft.clone(), "abR"),
                        false => (format!("{draft}abR"), ""),
                    };
                    assert_eq!(in_box(p, cx), reply, "{style:?}");
                    assert_eq!(p.typed_reply(cx), sent, "{style:?}");
                    // Back to the draft, so that only Esc protects it.
                    let input = p.post.as_ref().unwrap().input.clone();
                    let draft = draft.clone();
                    cx.defer(move |cx| {
                        let w = cx.windows()[0];
                        let _ = w.update(cx, |_, w, cx| {
                            input.update(cx, |i, cx| i.set_value(draft, w, cx))
                        });
                    });
                    refuse(p);
                });
                keys("escape", cx);
                for key in ["a", back] {
                    keys(key, cx);
                    pane.update(cx, |p, _| {
                        assert_eq!(p.error, None, "{style:?}: {key} sent nothing");
                        let said = p.status.clone().unwrap_or_default();
                        assert!(said.contains("left a text box"), "{style:?}: {said}");
                    });
                    keys(if note { "shift-r" } else { edit }, cx);
                    keys("escape", cx);
                }
                keys("a", cx);
                keys("a", cx);
                pane.read_with(cx, |p, _| assert!(p.error.is_some(), "{style:?}: A posts"));
            });
        }
    }
}

/// Ctrl+Enter sends the box that it is pressed in, and Esc keeps what I typed.
#[test]
fn ctrl_enter_sends_only_the_box_it_is_pressed_in() {
    use crate::keymap::KeymapStyle;
    for style in [KeymapStyle::Vim, KeymapStyle::Default] {
        let (state, target) = reply_waits();
        on_pane(state, target, move |engine, pane, cx| {
            cx.update(|_, cx| {
                crate::keymap::bind(cx);
                crate::keymap::apply(&Default::default(), style, cx);
            });
            let keys = |keys: &str, cx: &mut gpui::VisualTestContext| {
                cx.simulate_keystrokes(keys);
                settle(engine, cx);
            };
            let draft = pane.read_with(cx, in_box);
            pane.update_in(cx, |p, window, cx| window.focus(&p.focus, cx));
            keys("shift-r x escape", cx);
            pane.read_with(cx, |p, cx| assert_eq!(p.typed_reply(cx), "x", "{style:?}"));
            keys("shift-r ctrl-enter", cx);
            pane.read_with(cx, |p, cx| {
                assert_eq!(p.error, None, "{style:?}");
                assert_eq!(
                    p.typed_reply(cx),
                    "",
                    "{style:?}: the note went to the agent"
                );
                let post = p
                    .post
                    .as_ref()
                    .map(|p| p.input.read(cx).value().to_string());
                assert!(post.is_none_or(|t| t == draft), "{style:?}");
                assert_ne!(
                    p.task.as_ref().unwrap().view.task.reply,
                    Some(pabrica_core::ReplyPost::Posted),
                    "{style:?}: nothing was posted"
                );
            });
        });
    }
}
