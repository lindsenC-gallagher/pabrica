//! What only the mouse could do: PR checks, spec files, the screenshots of a check, and the
//! sections of the sidebar.

use gpui::Focusable as _;
use pabrica_core::fixtures::FakeState;
use pabrica_core::{Artifact, ArtifactKind, CheckRollup, CheckRun};

use super::answers::STYLES;
use super::{big_stack, open, open_detail, settle};
use crate::{keymap, panel};

fn draw(cx: &mut gpui::VisualTestContext) {
    settle(cx);
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

#[test]
fn g_x_opens_a_check_and_a_spec_of_a_pr() {
    big_stack(|| {
        for style in STYLES {
            let snapshot = FakeState::sample().prs[0].clone();
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            open_detail(&ws, pabrica_core::EntityRef::Pr(snapshot.pr.clone()), cx);
            let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
            pane.update(cx, |p, cx| {
                let d = pabrica_core::PrDetail {
                    checks_cut: false,
                    snapshot: snapshot.clone(),
                    author: "sam".into(),
                    body_md: "No links.".into(),
                    checks: vec![CheckRun {
                        name: "build".into(),
                        state: CheckRollup::Failure,
                        url: Some("https://ci.example/build".into()),
                        summary: None,
                    }],
                    threads: vec![],
                    comments: vec![],
                    labels: vec![],
                    from_cache: false,
                    fetched_at: None,
                    size: None,
                    team_reviewers: None,
                };
                p.show_pr(d, cx);
                let spec = pabrica_core::ghplus::DiffFile {
                    path: "docs/specs/doors.md".into(),
                    text: "+One line".into(),
                    added: 1,
                    removed: 0,
                };
                p.set_files(vec![spec], cx);
            });
            draw(cx);
            let labels = pane.update(cx, |p, cx| {
                let items = p.pickable(cx);
                items.into_iter().map(|i| i.label).collect::<Vec<_>>()
            });
            let want = [
                "Branch on GitHub",
                "Check: build",
                "Spec: docs/specs/doors.md",
            ];
            assert_eq!(labels, want);
            cx.simulate_keystrokes("g x 3");
            draw(cx);
            assert_eq!(pane.read_with(cx, |p, _| p.spec_open()), Some(0));
            cx.simulate_keystrokes("g x 3");
            draw(cx);
            assert_eq!(pane.read_with(cx, |p, _| p.spec_open()), None);
        }
    });
}

#[test]
fn g_x_lists_the_screenshots_of_a_check() {
    big_stack(|| {
        let mut state = FakeState::sample();
        let row = state.rows[0].id.clone();
        state.artifacts.push(Artifact {
            id: pabrica_core::ArtifactId::new(),
            row_id: row.clone(),
            task_id: None,
            kind: ArtifactKind::Verdict,
            title: "Cloud".into(),
            content_md: "```json\n{\"environment\":\"Cloud\",\"viewport\":\"Phone\",\"verdict\":\"pass\"}\n```".into(),
            path: Some("cloud.png".into()),
            created_at: chrono::Utc::now(),
        });
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = super::open_with(&mut app, state);
        open_detail(&ws, pabrica_core::EntityRef::Row(row), cx);
        let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
        let items = pane.update(cx, |p, cx| p.pickable(cx));
        assert!(items.iter().any(|i| i.label == "Screenshot: Cloud, Phone"));
    });
}

#[test]
fn the_sidebar_folds_a_section_and_sizes_agents_by_key() {
    big_stack(|| {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let sidebar = ws.read_with(cx, |w, _| w.sidebar.clone());
            let focus = cx.update(|_, cx| sidebar.focus_handle(cx));
            cx.update(|window, cx| window.focus(&focus, cx));
            draw(cx);
            for (keys, fold) in [("z p", "pinned"), ("z r", "recent"), ("z a", "agents")] {
                let folded = |cx: &mut gpui::VisualTestContext| {
                    draw(cx);
                    sidebar.read_with(cx, |s, _| s.is_folded(fold))
                };
                assert!(!folded(cx), "{fold}");
                cx.simulate_keystrokes(keys);
                assert!(folded(cx), "{keys} folds {fold} in {style:?}");
                cx.simulate_keystrokes(keys);
                assert!(!folded(cx), "{keys} unfolds {fold} in {style:?}");
                assert!(cx.update(|window, _| focus.is_focused(window)));
            }
            let height = |cx: &mut gpui::VisualTestContext| {
                draw(cx);
                cx.update(|_, cx| panel::panels(cx).agents_height)
            };
            assert_eq!(height(cx), None);
            cx.simulate_keystrokes("alt-shift-up");
            let one = height(cx).expect("a height of its own");
            cx.simulate_keystrokes("alt-shift-up");
            assert_eq!(height(cx), Some(one + panel::RESIZE_STEP), "{style:?}");
            cx.simulate_keystrokes("alt-shift-down");
            assert_eq!(height(cx), Some(one), "{style:?}");
            cx.simulate_keystrokes("=");
            assert_eq!(height(cx), None, "{style:?}");
        }
    });
}

#[test]
fn g_x_on_a_row_opens_one_of_its_tasks_and_lists_its_branch() {
    big_stack(|| {
        for style in STYLES {
            let state = FakeState::sample();
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let task = state.tasks[0].clone();
            open_detail(&ws, pabrica_core::EntityRef::Row(task.row_id.clone()), cx);
            let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
            let items = pane.update(cx, |p, cx| p.pickable(cx));
            let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
            let at = labels
                .iter()
                .position(|l| *l == format!("Task: {}", task.title));
            let at = at.unwrap_or_else(|| panic!("no task in {labels:?}"));
            cx.simulate_keystrokes("g x");
            draw(cx);
            for _ in 0..at {
                cx.simulate_keystrokes("j");
            }
            cx.simulate_keystrokes("enter");
            draw(cx);
            let target = pane.read_with(cx, |p, _| p.target().clone());
            assert_eq!(target, crate::detail::DetailTarget::Task(task.id));
        }
    });
}

#[test]
fn the_date_read_from_a_new_todo_is_dropped_by_key() {
    big_stack(|| {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            ws.update_in(cx, |w, window, cx| {
                w.go(pabrica_core::Route::Todo, window, cx)
            });
            draw(cx);
            let todo = ws.read_with(cx, |w, _| w.todo.clone());
            cx.simulate_keystrokes("n");
            draw(cx);
            cx.simulate_input("call tomorrow");
            draw(cx);
            assert!(!todo.read_with(cx, |t, _| t.date_dropped()));
            cx.simulate_keystrokes("alt-x");
            draw(cx);
            assert!(todo.read_with(cx, |t, _| t.date_dropped()));
        }
    });
}

#[test]
fn o_in_the_usage_section_opens_a_row() {
    big_stack(|| {
        for style in STYLES {
            let row = FakeState::sample().rows[0].clone();
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let to = pabrica_core::Route::Settings(Some("usage".into()));
            ws.update_in(cx, |w, window, cx| w.go(to, window, cx));
            draw(cx);
            let settings = ws.read_with(cx, |w, _| w.settings.clone());
            settings.update(cx, |p, cx| {
                p.usage = Some(pabrica_core::UsageSummary {
                    range: Default::default(),
                    totals: Default::default(),
                    by_model: vec![],
                    by_operation: vec![],
                    by_row: vec![pabrica_core::UsageGroup {
                        key: row.id.0.clone(),
                        label: "R1".into(),
                        totals: Default::default(),
                    }],
                    by_day: vec![],
                });
                cx.notify();
            });
            draw(cx);
            cx.simulate_keystrokes("o");
            draw(cx);
            cx.simulate_keystrokes("enter");
            draw(cx);
            let pane = ws.read_with(cx, |w, _| w.detail.as_ref().map(|d| d.0.clone()));
            let target = pane
                .expect("a pane")
                .read_with(cx, |p, _| p.target().clone());
            assert_eq!(target, crate::detail::DetailTarget::Row(row.id));
        }
    });
}
