//! The merge key and its question, on a Merge task whose PR lost its approval.

use pabrica_core::{Command, EntityRef, TaskKind, TaskStatus};

use super::*;

#[test]
fn a_merge_task_without_an_approval_says_why_and_every_merge_question_needs_alt_y() {
    big_stack(|| {
        for style in [KeymapStyle::Vim, KeymapStyle::Default] {
            let mut state = FakeState::sample();
            let t = (state.tasks.iter_mut())
                .find(|t| t.kind == TaskKind::HumanReview)
                .unwrap();
            t.kind = TaskKind::Merge;
            t.status = TaskStatus::Waiting;
            t.block = None;
            t.waits = Some("Waiting for approval. The last one no longer counts.".into());
            let (id, row) = (t.id.clone(), t.row_id.clone());
            let pr = state.rows.iter().find_map(|r| r.pr.clone());
            (state.rows.iter_mut().find(|r| r.id == row).unwrap()).pr = pr;
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, state);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            cx.simulate_resize(gpui::size(gpui::px(2400.), gpui::px(1600.)));
            settle(cx);
            let card: &'static str = format!("why-{id}").leak();
            assert!(cx.debug_bounds(card).is_some(), "{style:?}: on the card");

            open_detail(&ws, EntityRef::Task(id), cx);
            assert!(cx.debug_bounds("task-why").is_some(), "{style:?}: in it");
            let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
            let (engine, inbox) = pabrica_core::EngineHandle::channel();
            pane.update(cx, |p, _| p.engine = engine.clone());
            ws.update(cx, |w, _| w.engine = engine);
            // Replies are kept, as the engine keeps them while it asks.
            let mut kept = Vec::new();
            let mut sent = |cx: &mut VisualTestContext| {
                cx.run_until_parked();
                let mut out = Vec::new();
                for e in inbox.requests.drain() {
                    match e.command {
                        Command::PrMerge { .. } => out.push("merge".to_owned()),
                        Command::AppConfirm { allow, .. } => out.push(format!("confirm {allow}")),
                        _ => continue,
                    }
                    kept.push(e.reply);
                }
                out
            };
            cx.simulate_keystrokes("shift-m");
            assert_eq!(sent(cx), ["merge"], "{style:?}");
            for (keys, want) in [("alt-y", "confirm true"), ("escape", "confirm false")] {
                for ask in [
                    "Merge \"Fix login\" with no approval?",
                    "Merge \"Fix login\"?\nlint-docs failed, not required",
                    "Merge \"Fix login\"?\nbuild failed, and pabrica cannot tell if it is required",
                ] {
                    ws.update_in(cx, |w, window, cx| {
                        let text = super::super::panels::confirm_text(ask, "pr.merge", true);
                        assert!(ask.starts_with(&text.head) && ask.ends_with(&text.body));
                        w.confirm("c1".into(), text, false, window, cx);
                    });
                    cx.run_until_parked();
                    cx.simulate_keystrokes("enter y shift-m");
                    assert!(sent(cx).is_empty(), "{style:?}: a stray key merged");
                    cx.simulate_keystrokes(keys);
                    assert_eq!(sent(cx), [want], "{style:?}: {keys}");
                    assert!(!cx.update(|w, cx| w.has_active_dialog(cx)));
                }
            }
        }
    });
}

/// The engine ends a question, for example because the PR was merged on GitHub.
#[test]
fn a_question_that_needs_no_answer_closes_and_says_why() {
    big_stack(|| {
        for style in [KeymapStyle::Vim, KeymapStyle::Default] {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, FakeState::sample());
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            settle(cx);
            let ask = |id: &str, cx: &mut VisualTestContext| {
                ws.update_in(cx, |w, window, cx| {
                    let text = super::super::panels::confirm_text("Merge?", "pr.merge", true);
                    w.confirm(id.into(), text, false, window, cx);
                });
                cx.run_until_parked();
            };
            let end = |id: &str, cx: &mut VisualTestContext| {
                let (id, why) = (id.into(), "This PR was already merged.".into());
                ws.update_in(cx, |w, window, cx| {
                    w.on_event(pabrica_core::Event::ConfirmEnded { id, why }, window, cx)
                });
                cx.run_until_parked();
                cx.update(|w, cx| (w.has_active_dialog(cx), w.notifications(cx).len()))
            };
            ask("c1", cx);
            ask("c2", cx);
            assert_eq!(end("other", cx), (true, 0), "{style:?}");
            assert_eq!(end("c1", cx), (true, 1), "{style:?}: c2 is still asked");
            assert_eq!(end("c2", cx), (false, 2), "{style:?}");
            // One I answered already is not news.
            assert_eq!(end("c2", cx), (false, 2), "{style:?}");
            ask("c3", cx);
            cx.simulate_keystrokes("escape");
            assert_eq!(end("c3", cx), (false, 2), "{style:?}: answered with Esc");
        }
    });
}

#[test]
fn a_merge_that_is_not_ready_shows_why_and_no_button() {
    big_stack(|| {
        let mut state = FakeState::sample();
        let t = (state.tasks.iter_mut())
            .find(|t| t.kind == TaskKind::HumanReview)
            .unwrap();
        t.kind = TaskKind::Merge;
        (t.status, t.block, t.waits) = (TaskStatus::Waiting, None, None);
        let id = t.id.clone();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, state);
        cx.simulate_resize(gpui::size(gpui::px(2400.), gpui::px(1600.)));
        open_detail(&ws, EntityRef::Task(id), cx);
        assert!(cx.debug_bounds("merge-button").is_some());
        assert!(cx.debug_bounds("merge-waits").is_none());
        let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
        pane.update(cx, |p, cx| {
            p.set_merge_waits("This PR is not ready to merge: it is a draft.", cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("merge-button").is_none());
        assert!(cx.debug_bounds("merge-waits").is_some());
    });
}
