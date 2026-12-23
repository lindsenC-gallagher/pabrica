//! Sessions taken over before a restart come back: the newest in the detail pane, a tab each for
//! the others, and Claude starts in a tab only when it is shown.

use pabrica_core::{SessionState, TaskId, fixtures::FakeState};

use super::keyboard_tests::{big_stack, open_with, settle};
use super::*;

#[test]
fn every_taken_over_session_comes_back_and_starts_when_shown() {
    big_stack(|| {
        let mut state = FakeState::sample();
        let held: Vec<TaskId> = (state.sessions.iter_mut().take(3))
            .enumerate()
            .map(|(i, s)| {
                s.state = SessionState::Interactive;
                s.updated_at -= chrono::Duration::minutes(i as i64);
                s.task_id.clone().unwrap()
            })
            .collect();
        let title = |id: &TaskId| {
            let t = state.tasks.iter().find(|t| t.id == *id).unwrap();
            let r = state.rows.iter().find(|r| r.id == t.row_id).unwrap();
            format!("{} {} · {}", t.short_ref(), t.title, r.title)
        };
        let titles = [title(&held[1]), title(&held[2])];
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, state);
        ws.update_in(cx, |w, window, cx| {
            w.restore_window(Default::default(), window, cx)
        });
        settle(cx);
        let tabs = |w: &Workspace, cx: &gpui::App| -> Vec<(String, bool)> {
            (w.tabs.iter())
                .filter_map(|t| match t {
                    Tab::Session { pane, .. } => {
                        let p = pane.read(cx);
                        Some((tabs::session_title(p), p.terminal().is_some()))
                    }
                    _ => None,
                })
                .collect()
        };
        ws.read_with(cx, |w, cx| {
            let pane = w.board.read(cx).detail_pane().expect("the newest one");
            let pane = pane.read(cx);
            assert_eq!(pane.target(), &DetailTarget::Task(held[0].clone()));
            assert!(pane.terminal().is_some());
            let want = titles.clone().map(|t| (t, false));
            assert_eq!(tabs(w, cx), want, "no Claude yet");
            assert_eq!(w.active_tab, None, "the board is still in front");
        });

        ws.update(cx, |w, cx| w.switch_tab(Some(1), cx));
        settle(cx);
        let started = ws.read_with(cx, |w, cx| tabs(w, cx).into_iter().map(|t| t.1));
        assert_eq!(started.collect::<Vec<_>>(), [false, true]);
        let keys = cx.update(|window, cx| {
            let Some(Tab::Session { pane, .. }) = ws.read(cx).tabs.get(1) else {
                panic!("no session tab");
            };
            let focus = pane.read(cx).terminal().unwrap().focus_handle(cx);
            focus.is_focused(window)
        });
        assert!(keys, "the terminal has the keys");

        // Ctrl+Tab goes on to the app, and the hidden terminal gets none of the typing.
        cx.simulate_keystrokes("ctrl-tab");
        settle(cx);
        ws.read_with(cx, |w, _| assert_eq!(w.active_tab, None));
        let board = cx.update(|window, cx| {
            let board = ws.read(cx).board.focus_handle(cx);
            board.contains_focused(window, cx)
        });
        assert!(board, "the board has the keys");

        // Handed back, the tab does not take the session over again when it is next shown.
        ws.update(cx, |w, cx| {
            if let Some(Tab::Session { pane, .. }) = w.tabs.get(1) {
                pane.update(cx, |p, cx| p.hand_back(cx));
            }
            w.switch_tab(None, cx);
        });
        settle(cx);
        ws.update(cx, |w, cx| w.switch_tab(Some(1), cx));
        settle(cx);
        ws.read_with(cx, |w, cx| assert!(tabs(w, cx).iter().all(|t| !t.1)));

        ws.update(cx, |w, cx| w.close_tab(1, cx));
        settle(cx);
        ws.read_with(cx, |w, cx| assert_eq!(tabs(w, cx).len(), 1));
    });
}
