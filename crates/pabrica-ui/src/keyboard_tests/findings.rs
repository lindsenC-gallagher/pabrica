//! I pick which review findings become comments, by key.

use pabrica_core::EntityRef;
use pabrica_core::fixtures::FakeState;

use super::answers::STYLES;
use super::*;

#[test]
fn m_x_ticks_findings_and_m_c_drafts_a_comment_for_the_ticked_ones_only() {
    big_stack(|| {
        for style in STYLES {
            let state = FakeState::sample();
            let snapshot = state.prs[0].clone();
            let pr = snapshot.pr.clone();
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, state);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            open_detail(&ws, EntityRef::Pr(pr), cx);
            settle(cx);
            let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
            let detail = pabrica_core::PrDetail {
                checks_cut: false,
                snapshot,
                author: "sam".into(),
                body_md: "The change.".into(),
                checks: vec![],
                threads: vec![],
                comments: vec![],
                labels: vec![],
                from_cache: false,
                fetched_at: None,
                size: None,
                team_reviewers: None,
            };
            pane.update(cx, |p, cx| {
                p.show_pr(detail, cx);
                p.findings_for_test(&["One", "Two", "Three"]);
                cx.notify();
            });
            settle(cx);
            let ticked = |cx: &mut VisualTestContext| {
                pane.read_with(cx, |p, _| {
                    let t = p.ticked_findings().into_iter();
                    t.map(|f| f.title.clone()).collect::<Vec<_>>()
                })
            };
            cx.simulate_keystrokes("g g m x");
            settle(cx);
            assert_eq!(ticked(cx), ["One"], "{style:?}");
            cx.simulate_keystrokes("shift-g m x");
            settle(cx);
            assert_eq!(ticked(cx), ["One", "Three"], "{style:?}");
            cx.simulate_keystrokes("m x");
            settle(cx);
            assert_eq!(ticked(cx), ["One"], "{style:?}: m x again unticks");
            assert!(!ws.read_with(cx, |w, _| w.chat_open), "{style:?}");
            cx.simulate_keystrokes("m c");
            settle(cx);
            assert!(ws.read_with(cx, |w, _| w.chat_open), "{style:?}: it asks");
            assert!(ticked(cx).is_empty(), "{style:?}: the ticks are used up");
        }
    });
}
