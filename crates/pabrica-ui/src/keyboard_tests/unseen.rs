//! A key that decides something acts only on what is on screen, by its id.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{Entity, Focusable as _, VisualTestContext};
use pabrica_core::fixtures::FakeState;
use pabrica_core::{
    AgentEventRecord, Command, EngineHandle, EntityRef, Reply, Route, TaskId, TaskKind, TaskStatus,
    TranscriptEvent,
};

use super::answers::{STYLES, dialog_open, tapped};
use super::{Workspace, big_stack, open_detail, open_on, open_with, settle};
use crate::board::nav::Sel;
use crate::detail::{DetailPane, DetailTarget};
use crate::keymap;

type Seen = Arc<Mutex<Vec<String>>>;

/// `test` in both key styles, on the pane of task `id`.
fn on_task(
    state: impl Fn() -> (FakeState, TaskId) + Send + 'static,
    test: impl Fn(&Entity<Workspace>, &Entity<DetailPane>, &Seen, &mut VisualTestContext)
    + Send
    + 'static,
) {
    big_stack(move || {
        for style in STYLES {
            let (state, id) = state();
            let (engine, seen) = tapped(state);
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_on(&mut app, engine);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            open_detail(&ws, EntityRef::Task(id), cx);
            settle(cx);
            let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
            test(&ws, &pane, &seen, cx);
        }
    });
}

fn press(key: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(key);
    settle(cx);
}

fn sent(seen: &Seen, method: &str) -> usize {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|c| c.contains(method))
        .count()
}

fn a_session() -> (FakeState, TaskId) {
    let s = FakeState::sample();
    let t = s
        .tasks
        .iter()
        .find(|t| t.session.is_some())
        .unwrap()
        .id
        .clone();
    (s, t)
}

/// A request to run each command, as the session's transcript.
fn asks(commands: &[&str]) -> Vec<AgentEventRecord> {
    let ask = |(i, command): (usize, &&str)| AgentEventRecord {
        seq: i as u64,
        at: chrono::Utc::now(),
        event: TranscriptEvent::PermissionRequest {
            request_id: format!("ask {command}"),
            tool: "Bash".into(),
            input: serde_json::json!({ "command": command }),
        },
    };
    commands.iter().enumerate().map(ask).collect()
}

/// The fake engine has no transcripts, so this adds one.
fn hearing(engine: EngineHandle, heard: Arc<Mutex<Vec<AgentEventRecord>>>) -> EngineHandle {
    let (handle, inbox) = EngineHandle::channel();
    std::thread::spawn(move || {
        while let Ok(e) = inbox.requests.recv() {
            let _ = e.reply.send(match e.command {
                Command::SessionTranscript { .. } => {
                    Ok(Reply::Transcript(heard.lock().unwrap().clone()))
                }
                c => engine.call_blocking(c),
            });
        }
    });
    handle
}

#[test]
fn y_allows_only_the_command_on_screen() {
    big_stack(|| {
        for style in STYLES {
            let (state, id) = a_session();
            let (engine, seen) = tapped(state);
            let heard = Arc::new(Mutex::new(asks(&["first"])));
            let handle = hearing(engine, heard.clone());
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_on(&mut app, handle);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let allowed = || sent(&seen, "session.permission");
            let wait = |cx: &mut VisualTestContext| {
                cx.executor().advance_clock(Duration::from_secs(2));
                settle(cx);
            };
            // From Terminal, the first press only shows it: with the keys in the board, and then
            // in the pane.
            let board = ws.read_with(cx, |w, _| w.board.clone());
            let on_board = cx.update(|_, cx| board.focus_handle(cx));
            board.update(cx, |b, cx| {
                b.select_entity(&EntityRef::Task(id.clone()), cx)
            });
            cx.update(|window, cx| window.focus(&on_board, cx));
            press("enter", cx);
            let pane = board.read_with(cx, |b, _| b.detail_pane().expect("the pane opens"));
            let in_pane = cx.update(|_, cx| pane.focus_handle(cx));
            wait(cx);
            for keys in [on_board, in_pane] {
                assert_eq!(
                    pane.read_with(cx, |p, _| p.on_tab()),
                    0,
                    "it opens on Overview"
                );
                pane.update(cx, |p, cx| p.set_tab(2, cx));
                cx.update(|window, cx| window.focus(&keys, cx));
                settle(cx);
                press("y", cx);
                assert_eq!(allowed(), 0, "{style:?}");
                assert_eq!(pane.read_with(cx, |p, _| p.on_tab()), 0, "{style:?}");
                assert!(cx.debug_bounds("permission-buttons").is_some(), "{style:?}");
            }
            wait(cx);
            // A newer one came just before the press, not drawn yet and then just drawn.
            *heard.lock().unwrap() = asks(&["first", "second"]);
            pane.update(cx, |p, cx| p.hears(asks(&["first", "second"]), cx));
            press("y", cx);
            press("y", cx);
            assert_eq!(allowed(), 0, "{style:?}: a request nobody read");
            wait(cx);
            press("y", cx);
            assert_eq!(allowed(), 1, "{style:?}");
            assert_eq!(sent(&seen, "ask second"), 1);
            assert_eq!(sent(&seen, "ask first"), 0);
        }
    });
}

fn long_ask() -> Vec<AgentEventRecord> {
    let mut all = asks(&["one"]);
    if let TranscriptEvent::PermissionRequest { input, .. } = &mut all[0].event {
        let command = (0..80).map(|i| format!("line {i}")).collect::<Vec<_>>();
        *input = serde_json::json!({ "command": command.join("\n"), "timeout": 600000 });
    }
    all
}

#[test]
fn y_allows_a_long_command_only_after_all_of_it_was_on_screen() {
    on_task(a_session, |_, pane, seen, cx| {
        let allowed = || sent(seen, "session.permission");
        let shows = |cx: &mut VisualTestContext| pane.read_with(cx, |p, _| p.edges_in_view());
        let wait = |cx: &mut VisualTestContext| {
            cx.executor().advance_clock(Duration::from_secs(2));
        };
        cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(600.)));
        pane.update(cx, |p, cx| {
            p.set_tab(2, cx);
            p.hears(long_ask(), cx);
        });
        settle(cx);
        press("y", cx);
        assert_eq!(shows(cx), (true, false), "the start first");
        // A jump to the end leaves the middle unread, so `y` goes back to it.
        pane.update(cx, |p, cx| p.scroll_by(gpui::px(9000.), cx));
        settle(cx);
        assert_eq!(shows(cx), (false, true));
        wait(cx);
        press("y", cx);
        assert_eq!((shows(cx), allowed()), ((false, false), 0), "the middle");
        for _ in 0..9 {
            if shows(cx).1 {
                break;
            }
            wait(cx);
            press("y", cx);
        }
        assert_eq!((shows(cx), allowed()), ((false, true), 0), "then the end");
        // Nothing but the scroll drew it again, and the time counts from there.
        wait(cx);
        press("y", cx);
        assert_eq!(allowed(), 1);
    });
}

#[test]
fn a_request_behind_another_page_is_not_being_read() {
    big_stack(|| {
        for style in STYLES {
            let (state, id) = a_session();
            let (engine, seen) = tapped(state);
            let engine = hearing(engine, Arc::new(Mutex::new(asks(&["one"]))));
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_on(&mut app, engine);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let board = ws.read_with(cx, |w, _| w.board.clone());
            board.update(cx, |b, cx| b.select_entity(&EntityRef::Task(id), cx));
            let on_board = cx.update(|_, cx| board.focus_handle(cx));
            cx.update(|window, cx| window.focus(&on_board, cx));
            press("enter", cx);
            assert!(cx.debug_bounds("permission-buttons").is_some(), "{style:?}");
            for route in [Route::Todo, Route::Board] {
                cx.executor().advance_clock(Duration::from_secs(5));
                ws.update_in(cx, |w, window, cx| w.go(route, window, cx));
                settle(cx);
            }
            let pane = board.read_with(cx, |b, _| b.detail_pane().expect("still open"));
            let y = |cx: &mut VisualTestContext| {
                pane.update(cx, |p, cx| p.answer_permission_by_key(true, cx));
                settle(cx);
                sent(&seen, "session.permission")
            };
            assert_eq!(y(cx), 0, "{style:?}: it only just came back");
            cx.executor().advance_clock(Duration::from_secs(2));
            assert_eq!(y(cx), 1, "{style:?}");
        }
    });
}

#[test]
fn a_request_that_left_the_screen_must_be_read_again() {
    on_task(a_session, |_, pane, seen, cx| {
        let allowed = || sent(seen, "session.permission");
        pane.update(cx, |p, cx| p.hears(asks(&["one"]), cx));
        settle(cx);
        cx.executor().advance_clock(Duration::from_secs(2));
        for tab in [2, 0] {
            pane.update(cx, |p, cx| p.set_tab(tab, cx));
            settle(cx);
        }
        press("y", cx);
        assert_eq!(allowed(), 0, "it only just came back");
        cx.executor().advance_clock(Duration::from_secs(2));
        press("y", cx);
        assert_eq!(allowed(), 1);
    });
}

#[test]
fn a_signoff_whose_decisions_did_not_load_cannot_be_approved() {
    big_stack(|| {
        for style in STYLES {
            let (state, id) = signoff(2);
            let (engine, seen) = tapped(state);
            let fails = Arc::new(Mutex::new(true));
            let (handle, inbox) = EngineHandle::channel();
            let failing = fails.clone();
            std::thread::spawn(move || {
                while let Ok(e) = inbox.requests.recv() {
                    let fail = *failing.lock().unwrap();
                    let _ = e.reply.send(match e.command {
                        Command::DecisionList { .. } if fail => {
                            Err(pabrica_core::EngineError::not_found("the store is busy"))
                        }
                        c => engine.call_blocking(c),
                    });
                }
            });
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_on(&mut app, handle);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            open_detail(&ws, EntityRef::Task(id), cx);
            settle(cx);
            assert!(cx.debug_bounds("signoff-unknown").is_some(), "{style:?}");
            for _ in 0..3 {
                press("a", cx);
                press("alt-a", cx);
            }
            press("c", cx);
            assert_eq!(sent(&seen, "task.close"), 0, "{style:?}");
            *fails.lock().unwrap() = false;
            press("r", cx);
            settle(cx);
            assert!(cx.debug_bounds("signoff-unknown").is_none(), "{style:?}");
        }
    });
}

fn review() -> (FakeState, TaskId) {
    let s = FakeState::sample();
    let t = (s.tasks.iter())
        .find(|t| t.kind == TaskKind::HumanReview && t.status == TaskStatus::Waiting)
        .unwrap();
    let id = t.id.clone();
    (s, id)
}

#[test]
fn a_and_b_press_the_buttons_of_a_review_only_when_they_show() {
    on_task(review, |_, pane, seen, cx| {
        let done = || sent(seen, "task.close") + sent(seen, "task.reopen");
        let back = super::back_key(cx);
        for key in ["a", back] {
            pane.update(cx, |p, cx| p.set_tab(1, cx));
            settle(cx);
            press(key, cx);
            assert_eq!(done(), 0, "{key}");
            assert_eq!(pane.read_with(cx, |p, _| p.on_tab()), 0, "{key}");
        }
        press("a", cx);
        assert_eq!(done(), 1);
    });
}

fn signoff(n: usize) -> (FakeState, TaskId) {
    let mut s = FakeState::sample();
    let mut first = s.decisions[0].clone();
    first.yolo.on_behalf_of_user = true;
    first.yolo.review = None;
    let row = first.row_id.clone();
    let made = (0..n).map(|i| {
        let mut d = first.clone();
        d.id = format!("dec_{i}").into();
        d
    });
    s.decisions = made.collect();
    let t = (s.tasks.iter_mut())
        .find(|t| t.row_id == row && t.kind == TaskKind::HumanReview)
        .unwrap();
    t.kind = TaskKind::Signoff;
    let id = t.id.clone();
    (s, id)
}

#[test]
fn a_on_a_signoff_with_many_decisions_asks_and_counts_the_unread() {
    on_task(
        || signoff(30),
        |_, _, seen, cx| {
            press("a", cx);
            if !dialog_open(cx) {
                press("a", cx);
            }
            assert!(dialog_open(cx) && sent(seen, "task.close") == 0);
            cx.simulate_accessibility_activation();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let text = cx.update(|w, _| w.debug_a11y_tree_json()).unwrap();
            assert!(text.contains("Approve all 30 decisions?"));
            assert!(text.contains("You have not seen 2"), "it counts the unread");
            press("a", cx);
            assert_eq!(sent(seen, "task.close"), 0, "a plain letter is no answer");
            press("alt-a", cx);
            assert_eq!(sent(seen, "task.close"), 1);
        },
    );
}

#[test]
fn a_on_a_signoff_with_one_decision_shows_it_first() {
    on_task(
        || signoff(1),
        |_, pane, seen, cx| {
            pane.update(cx, |p, cx| p.set_tab(1, cx));
            settle(cx);
            press("a", cx);
            assert_eq!(sent(seen, "task.close"), 0);
            press("a", cx);
            assert_eq!(sent(seen, "task.close"), 1);
        },
    );
}

/// Closing it accepts what waits, so `c` leaves that to Approve, in the pane and on the board.
#[test]
fn c_never_closes_a_signoff_with_decisions_that_wait() {
    on_task(
        || signoff(1),
        |ws, pane, seen, cx| {
            press("c", cx);
            assert_eq!(sent(seen, "task.close"), 0);
            let said = pane.read_with(cx, |p, _| p.messages().0.unwrap_or_default());
            assert!(said.contains("Decisions wait"), "{said}");

            let id = pane.read_with(cx, |p, _| p.task_and_row().unwrap().0.id.clone());
            ws.update_in(cx, |w, window, cx| w.go(Route::Board, window, cx));
            settle(cx);
            let board = ws.read_with(cx, |w, _| w.board.clone());
            board.update_in(cx, |b, window, cx| {
                b.select(Sel::Task(id.clone()), cx);
                window.focus(&b.focus_handle(cx), cx);
            });
            settle(cx);
            press("c", cx);
            settle(cx);
            assert_eq!(sent(seen, "task.close"), 0);
            let open = board
                .read_with(cx, |b, _| b.detail_pane())
                .expect("it opens");
            assert_eq!(
                open.read_with(cx, |p, _| p.target().clone()),
                DetailTarget::Task(id)
            );
        },
    );
}

#[test]
fn b_on_a_signoff_shows_the_box_and_keeps_the_note_in_it() {
    on_task(
        || signoff(2),
        |_, pane, _, cx| {
            let text = |cx: &mut VisualTestContext| pane.read_with(cx, |p, cx| p.reject_note(cx));
            pane.update(cx, |p, cx| p.set_tab(1, cx));
            settle(cx);
            let back = super::back_key(cx);
            press(back, cx);
            assert_eq!(text(cx), None, "no box that I cannot see");
            press(back, cx);
            cx.simulate_input("too risky");
            // Out of the box, as a click on the pane does.
            cx.update(|window, cx| window.focus(&pane.focus_handle(cx), cx));
            settle(cx);
            press(back, cx);
            assert_eq!(text(cx).as_deref(), Some("too risky"));
            cx.simulate_input(".");
            assert_eq!(
                text(cx).as_deref(),
                Some("too risky."),
                "the box has the keys"
            );
        },
    );
}

/// On the Session tab its button opens the terminal, so the key does too.
#[test]
fn ctrl_shift_t_closes_nothing_from_another_tab() {
    on_task(a_session, |_, pane, seen, cx| {
        press("ctrl-shift-t", cx);
        let open = |cx: &mut VisualTestContext| pane.read_with(cx, |p, _| p.terminal().is_some());
        assert!(open(cx));
        pane.update(cx, |p, cx| p.set_tab(1, cx));
        cx.update(|window, cx| window.focus(&pane.focus_handle(cx), cx));
        settle(cx);
        press("ctrl-shift-t", cx);
        assert!(open(cx) && !dialog_open(cx));
        assert_eq!(pane.read_with(cx, |p, _| p.on_tab()), 2);
        // Text I typed and did not send: it asks. Sent, it does not.
        cx.simulate_input("half a thought");
        press("ctrl-shift-t", cx);
        assert!(open(cx) && dialog_open(cx));
        press("escape", cx);
        assert!(open(cx));
        press("enter", cx);
        cx.executor().advance_clock(Duration::from_secs(2));
        press("ctrl-shift-t", cx);
        assert!(!open(cx), "nothing to lose");
        assert_eq!(sent(seen, "session.permission"), 0);
    });
}

/// The answer is about the shell it was asked for.
#[test]
fn the_shell_question_closes_no_later_terminal() {
    on_task(a_session, |_, pane, _, cx| {
        pane.update_in(cx, |p, window, cx| p.open_shell(window, cx));
        settle(cx);
        press("ctrl-shift-t", cx);
        assert!(dialog_open(cx));
        pane.update_in(cx, |p, window, cx| {
            let asking = window.focused(cx).unwrap();
            p.close_shell(cx);
            p.open_shell(window, cx);
            window.focus(&asking, cx);
        });
        settle(cx);
        press("alt-y", cx);
        assert!(!dialog_open(cx));
        assert!(pane.read_with(cx, |p, _| p.terminal().is_some()));
    });
}

#[test]
fn ctrl_e_from_the_title_box_saves_the_title() {
    big_stack(|| {
        for style in STYLES {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("mine.yaml");
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, FakeState::sample());
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            cx.dispatch_action(keymap::ShowDevops);
            settle(cx);
            let page = ws.read_with(cx, |w, _| w.devops.clone());
            page.update_in(cx, |p, window, cx| {
                let title = p.list_in_memory(file.clone(), window, cx);
                window.focus(&title, cx);
            });
            settle(cx);
            press("ctrl-e", cx);
            let saved = std::fs::read_to_string(&file).unwrap_or_default();
            assert!(saved.contains("Mine"), "{style:?}: {saved}");
        }
    });
}

#[test]
fn shift_r_on_a_drafted_reply_brings_the_note_box_into_view() {
    let drafted = || {
        let (mut s, id) = review();
        let t = s.tasks.iter_mut().find(|t| t.id == id).unwrap();
        (t.kind, t.status) = (TaskKind::AddressComment, TaskStatus::Blocked);
        t.block = Some(pabrica_core::BlockReason::ReplyDraft);
        t.body_md = "A line.\n\n".repeat(40);
        (s, id)
    };
    on_task(drafted, |_, pane, _, cx| {
        cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(600.)));
        settle(cx);
        press("shift-r", cx);
        settle(cx);
        assert!(pane.read_with(cx, |p, _| p.note_in_view()));
    });
}

#[test]
fn enter_replies_to_the_review_thread_at_the_cursor() {
    big_stack(|| {
        for style in STYLES {
            let state = FakeState::sample();
            let thread = |i: usize| {
                serde_json::json!({ "id": format!("T{i}"), "resolved": false, "comments": [{
                    "id": "c", "author": "ann", "is_bot": false,
                    "body_md": "Line.\n\n".repeat(20), "created_at": "2026-12-23T00:00:00Z" }] })
            };
            let detail = serde_json::json!({ "snapshot": state.prs[0], "author": "", "body_md": "",
                "checks": [], "comments": [], "threads": [thread(1), thread(2), thread(3)] });
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, state);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            open_detail(&ws, EntityRef::Row("row_feature".into()), cx);
            let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
            pane.update(cx, |p, cx| {
                p.show_threads(serde_json::from_value(detail).unwrap(), cx)
            });
            settle(cx);
            for key in ["n", "n", "enter"] {
                press(key, cx);
                settle(cx);
            }
            let to = |cx: &mut VisualTestContext| {
                pane.read_with(cx, |p, _| p.replies_to().map(str::to_owned))
            };
            assert_eq!(to(cx).as_deref(), Some("T2"), "{style:?}");
            // With text in it, another thread's Reply goes back to it.
            cx.simulate_input("half a line");
            for key in ["escape", "n", "enter"] {
                press(key, cx);
                settle(cx);
            }
            assert_eq!(to(cx).as_deref(), Some("T2"), "{style:?}");
            let text = pane.read_with(cx, |p, cx| p.typed_thread_reply(cx));
            assert_eq!(text.as_deref(), Some("half a line"), "{style:?}");
        }
    });
}

/// Every letter on each kind of task that waits for my word. Left out are `a` and `b` in the pane,
/// which are on the buttons that name the act.
#[test]
fn no_plain_letter_approves_merges_posts_or_marks_ready() {
    use pabrica_core::{AgentId, BlockReason};
    let kinds = [
        (TaskKind::HumanReview, Some(BlockReason::HumanReview), true),
        (TaskKind::Signoff, Some(BlockReason::HumanReview), true),
        (TaskKind::Plan, Some(BlockReason::PlanReview), true),
        (
            TaskKind::TriageComment,
            Some(BlockReason::ReplyDraft),
            false,
        ),
        (TaskKind::FillTfs, Some(BlockReason::WorkItemDraft), false),
        (TaskKind::Merge, None, false),
        (TaskKind::MarkReady, None, false),
    ];
    big_stack(move || {
        for style in STYLES {
            for (kind, block, closing_is_a_yes) in &kinds {
                // A Signoff with nothing left to decide.
                let (mut state, id) = signoff(0);
                let t = state.tasks.iter_mut().find(|t| t.id == id).unwrap();
                (t.kind, t.block, t.assignee) = (*kind, block.clone(), Some(AgentId::me()));
                t.status = match block {
                    Some(_) => TaskStatus::Blocked,
                    None => TaskStatus::Waiting,
                };
                let row = t.row_id.clone();
                let pr = state.rows.iter().find_map(|r| r.pr.clone());
                state.rows.iter_mut().find(|r| r.id == row).unwrap().pr = pr;
                let (engine, seen) = tapped(state);
                let mut app = gpui::TestAppContext::single();
                let (ws, cx) = open_on(&mut app, engine);
                cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
                let mut never = vec!["pr.merge", "pr.mark_ready", "plan.approve", "task.triage"];
                never.extend(["pr.reply", "task.reply", "decision.review"]);
                if *closing_is_a_yes {
                    never.push("task.close");
                }
                // Last the keys that change the task, so the others meet it as it was.
                let last = ['a', 's', 'c'];
                let letters = ('a'..='z').filter(|k| !last.contains(k)).chain(last);
                let letters: Vec<char> = letters.collect();
                for in_pane in [false, true] {
                    for key in &letters {
                        let named = in_pane && ['a', 'b'].contains(key);
                        // Closing one of the others is no yes, and the pane still needs it open.
                        if named || (*key == 'c' && !in_pane && !closing_is_a_yes) {
                            continue;
                        }
                        ws.update_in(cx, |w, window, cx| w.go(Route::Board, window, cx));
                        if in_pane {
                            open_detail(&ws, EntityRef::Task(id.clone()), cx);
                        } else {
                            let board = ws.read_with(cx, |w, _| w.board.clone());
                            board.update_in(cx, |b, window, cx| {
                                b.select(Sel::Task(id.clone()), cx);
                                window.focus(&b.focus_handle(cx), cx);
                            });
                        }
                        cx.simulate_keystrokes(&key.to_string());
                        press("escape", cx);
                        for m in &never {
                            let n = sent(&seen, m);
                            assert_eq!(n, 0, "{key} sent {m} on {kind:?}, {in_pane}, {style:?}");
                        }
                    }
                }
                let closed = sent(&seen, "task.close") > 0;
                assert_eq!(closed, !closing_is_a_yes, "{kind:?}: the keys get there");
            }
        }
    });
}
