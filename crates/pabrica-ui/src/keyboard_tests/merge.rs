//! The merge key and its question, on a Merge task whose PR lost its approval.

use pabrica_core::{Command, EntityRef, TaskKind, TaskStatus};

use super::*;

#[test]
fn a_merge_task_without_an_approval_says_why_and_its_question_needs_alt_y() {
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
                ws.update_in(cx, |w, window, cx| {
                    let ask = "Merge \"Fix login\" with no approval?";
                    let text = super::super::panels::confirm_text(ask, "pr.merge", true);
                    assert_eq!(text.head, ask);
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
    });
}
