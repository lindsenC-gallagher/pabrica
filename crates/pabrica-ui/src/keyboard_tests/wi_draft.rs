//! The buttons and keys of a work item draft that waits for me.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{Entity, VisualTestContext};
use pabrica_core::fixtures::FakeState;
use pabrica_core::{Artifact, ArtifactKind, BlockReason, EntityRef, TaskId, TaskKind, TaskStatus};

use super::answers::{STYLES, tapped};
use super::{big_stack, open_detail, open_on, settle};
use crate::detail::DetailPane;
use crate::keymap;

fn draft(id: &str, task: &TaskId, s: &FakeState, steps: &str, later: i64) -> Artifact {
    let body = serde_json::json!({ "fields": { "Microsoft.VSTS.TCM.ReproSteps": steps } });
    Artifact {
        id: id.into(),
        row_id: s.rows[0].id.clone(),
        task_id: Some(task.clone()),
        kind: ArtifactKind::WorkItemDraft,
        title: "Work item changes".into(),
        content_md: format!("```json\n{body}\n```"),
        path: None,
        created_at: s.tasks[0].created_at + chrono::Duration::hours(later),
    }
}

fn on_draft(
    steps: &'static str,
    test: impl Fn(&Entity<DetailPane>, &Arc<Mutex<Vec<String>>>, &TaskId, &mut VisualTestContext)
    + Send
    + 'static,
) {
    big_stack(move || {
        for style in STYLES {
            let mut s = FakeState::sample();
            let t = (s.tasks.iter_mut())
                .find(|t| t.kind == TaskKind::HumanReview && t.status == TaskStatus::Waiting)
                .unwrap();
            (t.kind, t.status) = (TaskKind::FillTfs, TaskStatus::Blocked);
            t.block = Some(BlockReason::WorkItemDraft);
            let id = t.id.clone();
            let two = [("old", 1), ("new", 2)].map(|(n, at)| draft(n, &id, &s, steps, at));
            s.artifacts.extend(two);
            let (engine, seen) = tapped(s);
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_on(&mut app, engine);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            open_detail(&ws, EntityRef::Task(id.clone()), cx);
            settle(cx);
            let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
            test(&pane, &seen, &id, cx);
        }
    });
}

fn press(key: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(key);
    settle(cx);
}

fn wait(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_secs(2));
    settle(cx);
}

fn triaged(seen: &Arc<Mutex<Vec<String>>>) -> Vec<serde_json::Value> {
    let seen = seen.lock().unwrap();
    let all = seen
        .iter()
        .map(|c| serde_json::from_str::<serde_json::Value>(c).unwrap());
    all.filter(|c| c["method"] == "task.triage")
        .map(|c| c["params"].clone())
        .collect()
}

#[test]
fn a_writes_the_draft_on_screen_by_its_id_once_it_was_read() {
    on_draft("Open the door", |pane, seen, id, cx| {
        pane.update(cx, |p, cx| p.set_tab(1, cx));
        settle(cx);
        press("a", cx);
        press("a", cx);
        assert!(triaged(seen).is_empty(), "nobody has read it");
        assert_eq!(pane.read_with(cx, |p, _| p.on_tab()), 0);
        wait(cx);
        press("a", cx);
        let sent = serde_json::json!({ "id": id, "fix": true, "note": "new" });
        assert_eq!(triaged(seen), [sent]);
    });
}

#[test]
fn a_long_draft_is_written_only_after_all_of_it_was_on_screen() {
    let steps: &'static str = "A line.\n".repeat(90).leak();
    on_draft(steps, |_, seen, _, cx| {
        cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(600.)));
        wait(cx);
        press("a", cx);
        wait(cx);
        press("a", cx);
        assert!(triaged(seen).is_empty(), "the end was not on screen");
        for _ in 0..12 {
            wait(cx);
            press("a", cx);
        }
        assert_eq!(triaged(seen).len(), 1);
    });
}

#[test]
fn b_asks_for_a_note_and_sends_the_draft_back_with_it() {
    on_draft("Open the door", |_, seen, id, cx| {
        wait(cx);
        let back = super::back_key(cx);
        press(back, cx);
        assert!(triaged(seen).is_empty(), "an empty note would discard it");
        cx.simulate_input("Shorter");
        press("escape", cx);
        // The first press after a text box sends nothing.
        for _ in 0..3 {
            press(back, cx);
        }
        let sent = serde_json::json!({ "id": id, "fix": false, "note": "Shorter" });
        assert_eq!(triaged(seen), [sent]);
    });
}

#[test]
fn c_discards_the_draft() {
    on_draft("Open the door", |_, seen, id, cx| {
        press("c", cx);
        let sent = serde_json::json!({ "id": id, "fix": false, "note": null });
        assert_eq!(triaged(seen), [sent]);
    });
}
