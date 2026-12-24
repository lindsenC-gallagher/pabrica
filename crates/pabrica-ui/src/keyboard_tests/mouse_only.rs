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
            assert_eq!(labels, ["Check: build", "Spec: docs/specs/doors.md"]);
            cx.simulate_keystrokes("g x 2");
            draw(cx);
            assert_eq!(pane.read_with(cx, |p, _| p.spec_open()), Some(0));
            cx.simulate_keystrokes("g x 2");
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
