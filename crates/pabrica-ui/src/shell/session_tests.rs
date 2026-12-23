//! Sessions taken over before a restart come back: the newest in the detail pane, a tab each for
//! the others, and Claude starts in a tab only when it is shown.

use pabrica_core::{Reply, SessionState, TaskId, fixtures::FakeState};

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

/// Three taken-over sessions as a restart finds them: the newest in the pane, two in tabs.
fn restart(
    app: &mut gpui::TestAppContext,
) -> (
    Entity<Workspace>,
    &mut gpui::VisualTestContext,
    Vec<pabrica_core::Session>,
) {
    let mut state = FakeState::sample();
    for (i, s) in state.sessions.iter_mut().take(3).enumerate() {
        s.state = SessionState::Interactive;
        s.updated_at -= chrono::Duration::minutes(i as i64);
        let task = s.task_id.clone().unwrap();
        let t = state.tasks.iter_mut().find(|t| t.id == task).unwrap();
        t.session = Some(s.id.clone());
    }
    let held = state.sessions[..3].to_vec();
    let (ws, cx) = open_with(app, state);
    ws.update_in(cx, |w, window, cx| {
        w.restore_window(Default::default(), window, cx)
    });
    settle(cx);
    (ws, cx, held)
}

fn show_tab(ws: &Entity<Workspace>, i: Option<usize>, cx: &mut gpui::VisualTestContext) {
    ws.update(cx, |w, cx| w.switch_tab(i, cx));
    settle(cx);
}

fn pane_of(
    ws: &Entity<Workspace>,
    i: usize,
    cx: &mut gpui::VisualTestContext,
) -> Entity<DetailPane> {
    ws.read_with(cx, |w, _| match &w.tabs[i] {
        Tab::Session { pane, .. } => pane.clone(),
        _ => panic!("no session tab"),
    })
}

fn call(ws: &Entity<Workspace>, cmd: Command, cx: &mut gpui::VisualTestContext) -> Reply {
    let engine = ws.read_with(cx, |w, _| w.engine.clone());
    engine.call_blocking(cmd).unwrap()
}

fn state_of(
    ws: &Entity<Workspace>,
    id: &pabrica_core::SessionId,
    cx: &mut gpui::VisualTestContext,
) -> SessionState {
    let Reply::Sessions(all) = call(ws, Command::SessionList { task: None }, cx) else {
        panic!("no sessions");
    };
    all.iter().find(|s| s.id == *id).unwrap().state
}

fn in_terminal(id: &pabrica_core::SessionId) -> Command {
    Command::TerminalOpen {
        target: pabrica_core::TerminalTarget::Session { id: id.clone() },
        size: pabrica_core::PtySize { rows: 24, cols: 80 },
    }
}

#[test]
fn a_tab_never_takes_a_session_that_is_no_longer_mine() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx, held) = restart(&mut app);
        // One goes back to its agent, the other task is closed, before I look at either tab.
        let Reply::Terminal { id } = call(&ws, in_terminal(&held[1].id), cx) else {
            panic!("no terminal");
        };
        call(&ws, Command::TerminalClose { id }, cx);
        let close = Command::TaskClose {
            id: held[2].task_id.clone().unwrap(),
            resolution: pabrica_core::Resolution::Done,
            note: None,
        };
        call(&ws, close, cx);
        for (i, why) in [(0, "handed back"), (1, "closed")] {
            show_tab(&ws, Some(i), cx);
            pane_of(&ws, i, cx).read_with(cx, |p, _| {
                assert!(p.terminal().is_none(), "{why}");
                let said = p.messages().0.unwrap_or_default();
                assert!(said.contains(why), "{said}");
            });
        }
        assert_eq!(state_of(&ws, &held[1].id, cx), SessionState::Interrupted);
    });
}

#[test]
fn a_terminal_that_fails_can_be_tried_again() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx, held) = restart(&mut app);
        let Reply::Terminal { id } = call(&ws, in_terminal(&held[1].id), cx) else {
            panic!("no terminal");
        };
        show_tab(&ws, Some(0), cx);
        let pane = pane_of(&ws, 0, cx);
        pane.read_with(cx, |p, _| {
            assert!(p.terminal().is_none());
            let said = p.messages().1.unwrap_or_default();
            assert!(said.contains("already open"), "{said}");
        });
        call(&ws, Command::TerminalClose { id }, cx);
        pane.update_in(cx, |p, window, cx| {
            p.take_over_session(held[1].id.clone(), window, cx)
        });
        settle(cx);
        pane.read_with(cx, |p, _| {
            assert!(p.terminal().is_some());
            assert_eq!(p.messages(), (None, None));
        });
    });
}

#[test]
fn a_link_in_a_session_tab_opens_beside_the_board_and_the_session_goes_on() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx, held) = restart(&mut app);
        show_tab(&ws, Some(0), cx);
        let pane = pane_of(&ws, 0, cx);
        let mine = DetailTarget::Task(held[1].task_id.clone().unwrap());
        let link = DetailTarget::Row(FakeState::sample().rows[0].id.clone());
        pane.update(cx, |p, cx| p.open(link.clone(), cx));
        settle(cx);
        pane.read_with(cx, |p, _| {
            assert_eq!(p.target(), &mine);
            assert!(p.terminal().is_some());
        });
        ws.read_with(cx, |w, cx| {
            assert_eq!(w.active_tab, None);
            let shown = w.detail.as_ref().map(|(p, _)| p.read(cx).target().clone());
            assert_eq!(shown, Some(link));
        });
        assert_eq!(state_of(&ws, &held[1].id, cx), SessionState::Interactive);
    });
}

#[test]
fn closing_a_session_tab_hands_back_and_keeps_a_half_typed_reply() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx, held) = restart(&mut app);
        show_tab(&ws, Some(0), cx);
        pane_of(&ws, 0, cx).update_in(cx, |p, window, cx| p.focus_reply(window, cx));
        cx.simulate_input("half a reply");
        ws.update(cx, |w, cx| w.close_tab(0, cx));
        settle(cx);
        assert_eq!(state_of(&ws, &held[1].id, cx), SessionState::Interrupted);
        let task = EntityRef::Task(held[1].task_id.clone().unwrap());
        ws.update_in(cx, |w, window, cx| w.go(Route::Entity(task), window, cx));
        settle(cx);
        ws.read_with(cx, |w, cx| {
            let pane = w.detail.as_ref().unwrap().0.read(cx);
            assert_eq!(pane.typed_reply(cx), "half a reply");
        });
    });
}

#[test]
fn a_quit_keeps_every_session_mine() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx, held) = restart(&mut app);
        show_tab(&ws, Some(0), cx);
        let engine = ws.read_with(cx, |w, _| w.engine.clone());
        drop(ws);
        cx.update(crate::unsaved::guard);
        assert!(
            !cx.simulate_close(),
            "the quit closes it, once the engine knows"
        );
        // Not on `cx`: quit frees it.
        app.quit();
        app.run_until_parked();
        let Ok(Reply::Sessions(all)) = engine.call_blocking(Command::SessionList { task: None })
        else {
            panic!("no sessions");
        };
        for h in &held {
            let s = all.iter().find(|s| s.id == h.id).unwrap();
            assert_eq!(s.state, SessionState::Interactive);
        }
    });
}
