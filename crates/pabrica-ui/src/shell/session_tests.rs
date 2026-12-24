//! Sessions taken over before a restart come back: the newest in the detail pane, a tab each for
//! the others, and Claude starts in a tab only when it is shown.

use pabrica_core::{Reply, SessionState, TaskId, fixtures::FakeState};

use super::keyboard_tests::{big_stack, open_with, settle, settle_until};
use super::*;
use crate::keymap::KeymapStyle;

/// Runs `f` once in vim style and once in the default one.
fn in_styles(f: impl Fn(KeymapStyle) + Send + 'static) {
    big_stack(move || {
        [KeymapStyle::Vim, KeymapStyle::Default]
            .into_iter()
            .for_each(f)
    })
}

fn use_style(style: KeymapStyle, cx: &mut gpui::VisualTestContext) {
    cx.update(|_, cx| crate::keymap::apply(&Default::default(), style, cx));
}

#[test]
fn every_taken_over_session_comes_back_and_starts_when_shown() {
    in_styles(|style| {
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
        use_style(style, cx);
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
        settle_until(cx, |cx| {
            state_of(&ws, &held[1].id, cx) != SessionState::Interactive
        });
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

#[test]
fn a_shell_in_place_of_my_claude_asks_first_and_hand_back_never_takes_the_shell() {
    in_styles(|style| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx, _, session) = mine_on_board(&mut app);
        use_style(style, cx);
        let pane = board_pane(&ws, cx);
        let focus = pane.read_with(cx, |p, cx| p.focus_handle(cx));
        cx.update(|w, cx| w.focus(&focus, cx));
        let is_shell = |cx: &mut gpui::VisualTestContext| {
            pane.read_with(cx, |p, _| p.shell() && p.terminal().is_some())
        };
        cx.simulate_keystrokes("ctrl-t");
        settle(cx);
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(!is_shell(cx));
        assert_eq!(state_of(&ws, &session, cx), SessionState::Interactive);
        cx.simulate_keystrokes("ctrl-t");
        settle(cx);
        cx.simulate_keystrokes("alt-y");
        settle(cx);
        assert!(is_shell(cx));
        assert_eq!(state_of(&ws, &session, cx), SessionState::Interrupted);

        // I take the session again elsewhere: Hand back sends it back and leaves my shell.
        call(&ws, in_terminal(&session), cx);
        pane.update(cx, |p, cx| p.reload_now(cx));
        settle(cx);
        pane.update(cx, |p, cx| p.hand_back(cx));
        settle(cx);
        assert!(is_shell(cx));
        assert_eq!(state_of(&ws, &session, cx), SessionState::Interrupted);
    });
}

#[test]
fn a_card_that_waits_for_my_session_says_so_and_hands_it_back_by_button_or_key() {
    in_styles(|style| {
        for by_key in [false, true] {
            let mut app = gpui::TestAppContext::single();
            let mut state = FakeState::sample();
            // One row: a done task whose session I still have, and one that could start.
            let mut own = state.sessions[0].clone();
            own.state = SessionState::Interactive;
            let done = own.task_id.clone().unwrap();
            let row = state
                .tasks
                .iter()
                .find(|t| t.id == done)
                .unwrap()
                .row_id
                .clone();
            state.sessions = vec![own.clone()];
            let mut next = None;
            for t in state.tasks.iter_mut().filter(|t| t.row_id == row) {
                t.block = None;
                t.depends_on.clear();
                t.status = pabrica_core::TaskStatus::Closed;
                if t.id == done {
                    t.session = Some(own.id.clone());
                } else if next.is_none() && !t.kind.runs_remotely() {
                    t.status = pabrica_core::TaskStatus::Waiting;
                    t.assignee = None;
                    next = Some(t.id.clone());
                }
            }
            let next = next.expect("a next task");
            let (ws, cx) = open_with(&mut app, state);
            use_style(style, cx);
            settle(cx);
            let board = ws.read_with(cx, |w, _| w.board.clone());
            let button: &'static str = format!("back-{}", next.0).leak();
            let at = cx.debug_bounds(button).expect("Hand back on the card");
            if by_key {
                board.update(cx, |b, cx| b.show_task(next.clone(), cx));
                let focus = board.read_with(cx, |b, cx| b.focus_handle(cx));
                cx.update(|w, cx| w.focus(&focus, cx));
                settle(cx);
                let card: &'static str = format!("card-{}", next.0).leak();
                let card = cx.debug_bounds(card).unwrap();
                let key = cx.debug_bounds("back-key").expect("the key on the card");
                assert!(key.right() <= card.right(), "{key:?} {card:?}");
                cx.simulate_keystrokes("ctrl-shift-h");
            } else {
                cx.simulate_click(at.center(), gpui::Modifiers::default());
            }
            settle_until(cx, |cx| {
                state_of(&ws, &own.id, cx) != SessionState::Interactive
            });
            assert_ne!(state_of(&ws, &own.id, cx), SessionState::Interactive);
        }
    });
}

#[test]
fn a_yes_to_the_shell_never_closes_the_claude_of_another_task() {
    in_styles(|style| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx, held) = restart(&mut app);
        use_style(style, cx);
        let pane = board_pane(&ws, cx);
        let focus = pane.read_with(cx, |p, cx| p.focus_handle(cx));
        cx.update(|w, cx| w.focus(&focus, cx));
        cx.simulate_keystrokes("ctrl-t");
        settle(cx);
        let other = held[1].clone();
        let task = DetailTarget::Task(other.task_id.clone().unwrap());
        pane.update(cx, |p, cx| p.open(task, cx));
        settle(cx);
        pane.update_in(cx, |p, w, cx| p.take_over(w, cx));
        settle(cx);
        cx.simulate_keystrokes("alt-y");
        settle(cx);
        assert_eq!(state_of(&ws, &other.id, cx), SessionState::Interactive);
    });
}

/// The board with its first taken-over session open in the pane, and that session.
fn mine_on_board(
    app: &mut gpui::TestAppContext,
) -> (
    Entity<Workspace>,
    &mut gpui::VisualTestContext,
    TaskId,
    pabrica_core::SessionId,
) {
    let (ws, cx, held) = restart(app);
    (ws, cx, held[0].task_id.clone().unwrap(), held[0].id.clone())
}

fn board_pane(ws: &Entity<Workspace>, cx: &mut gpui::VisualTestContext) -> Entity<DetailPane> {
    let board = ws.read_with(cx, |w, _| w.board.clone());
    board.read_with(cx, |b, _| b.detail_pane().expect("the pane"))
}

#[test]
fn moving_or_closing_a_task_i_have_asks_first_and_then_says_what_happened() {
    in_styles(|style| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx, task, session) = mine_on_board(&mut app);
        use_style(style, cx);
        let board = ws.read_with(cx, |w, _| w.board.clone());
        let to = crate::board::nav::Column::Waiting;
        let drop = |cx: &mut gpui::VisualTestContext| {
            board.update_in(cx, |b, w, cx| b.drop_on_column(task.clone(), to, w, cx));
            settle(cx);
        };
        drop(cx);
        assert_eq!(state_of(&ws, &session, cx), SessionState::Interactive);
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert_eq!(state_of(&ws, &session, cx), SessionState::Interactive);
        drop(cx);
        cx.simulate_keystrokes("alt-y");
        settle(cx);
        assert_eq!(state_of(&ws, &session, cx), SessionState::Ended);
        board_pane(&ws, cx).read_with(cx, |p, _| {
            assert!(p.terminal().is_none());
            let said = p.messages().0.unwrap_or_default();
            assert!(said.contains("moved to Waiting"), "{said}");
        });

        // On the board, `c` on its card asks too.
        let mut app = gpui::TestAppContext::single();
        let (ws, cx, task, session) = mine_on_board(&mut app);
        use_style(style, cx);
        let board = ws.read_with(cx, |w, _| w.board.clone());
        let focus = board.update(cx, |b, cx| {
            b.show_task(task, cx);
            b.focus_handle(cx)
        });
        cx.update(|w, cx| w.focus(&focus, cx));
        settle(cx);
        cx.simulate_keystrokes("c");
        settle(cx);
        assert_eq!(state_of(&ws, &session, cx), SessionState::Interactive);
        cx.simulate_keystrokes("alt-y");
        settle(cx);
        assert_eq!(state_of(&ws, &session, cx), SessionState::Ended);

        // And in the pane.
        let mut app = gpui::TestAppContext::single();
        let (ws, cx, _, session) = mine_on_board(&mut app);
        use_style(style, cx);
        let pane = board_pane(&ws, cx);
        let focus = pane.read_with(cx, |p, cx| p.focus_handle(cx));
        cx.update(|w, cx| w.focus(&focus, cx));
        cx.simulate_keystrokes("c");
        settle(cx);
        assert_eq!(state_of(&ws, &session, cx), SessionState::Interactive);
        cx.simulate_keystrokes("alt-y");
        settle(cx);
        assert_eq!(state_of(&ws, &session, cx), SessionState::Ended);
    });
}

#[test]
fn a_terminal_whose_claude_ended_goes_away_once_its_session_went_back() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx, _, session) = mine_on_board(&mut app);
        let pane = board_pane(&ws, cx);
        pane.update(cx, |p, cx| {
            let term = p.terminal().expect("a terminal").clone();
            let e = crate::terminal::TerminalEvent::Exited { code: Some(0) };
            term.update(cx, |_, cx| cx.emit(e));
        });
        settle(cx);
        pane.read_with(cx, |p, _| {
            assert!(p.terminal().is_some());
            let said = p.messages().0.unwrap_or_default();
            assert!(said.contains("in 15 seconds"), "{said}");
        });
        call(&ws, Command::SessionHandBack { id: session }, cx);
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(17));
        settle(cx);
        pane.read_with(cx, |p, _| {
            assert!(p.terminal().is_none());
            let said = p.messages().0.unwrap_or_default();
            assert!(said.contains("went back to an agent"), "{said}");
        });
    });
}

#[test]
fn a_reply_to_a_session_i_have_is_refused_and_its_text_is_kept() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx, ..) = mine_on_board(&mut app);
        let pane = board_pane(&ws, cx);
        pane.update_in(cx, |p, window, cx| {
            p.type_reply("Use the second one", window, cx);
            p.reply_now(window, cx);
        });
        settle(cx);
        pane.read_with(cx, |p, cx| {
            assert_eq!(p.typed_reply(cx), "Use the second one");
            let said = p.messages().1.unwrap_or_default();
            assert_eq!(said, "You have this session. Hand it back first.");
        });
    });
}

#[test]
fn a_restored_session_that_does_not_open_is_still_mine_with_keys_to_try_again_or_hand_back() {
    in_styles(|style| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx, _, session) = mine_on_board(&mut app);
        use_style(style, cx);
        let pane = board_pane(&ws, cx);
        let term = pane.read_with(cx, |p, cx| p.terminal().unwrap().focus_handle(cx));
        assert!(cx.update(|w, _| term.is_focused(w)), "it has the keys");
        let fail = |cx: &mut gpui::VisualTestContext| {
            pane.update(cx, |p, cx| {
                let term = p.terminal().expect("a terminal").clone();
                let e = crate::terminal::TerminalEvent::Failed("Docker is not running".into());
                term.update(cx, |_, cx| cx.emit(e));
            });
            settle(cx);
        };
        fail(cx);
        // The view that failed never had the session, so give it back its state.
        ws.read_with(cx, |w, _| w.engine.clone())
            .call_blocking(in_terminal(&session))
            .unwrap();
        settle(cx);
        pane.update(cx, |p, cx| p.reload_now(cx));
        settle(cx);
        pane.read_with(cx, |p, _| {
            assert_eq!(p.messages().1.as_deref(), Some("Docker is not running"));
            assert!(p.mine());
        });
        assert!(cx.debug_bounds("hand-back-closed").is_some());
        cx.simulate_keystrokes("ctrl-shift-h");
        settle_until(cx, |cx| {
            state_of(&ws, &session, cx) != SessionState::Interactive
        });
        assert_eq!(state_of(&ws, &session, cx), SessionState::Interrupted);
    });
}

/// Where my Claude `session` is open: the terminal, and whether it is in a tab.
fn open_claude(
    ws: &Entity<Workspace>,
    session: &pabrica_core::SessionId,
    cx: &mut gpui::VisualTestContext,
) -> Vec<(gpui::EntityId, bool)> {
    ws.read_with(cx, |w, cx| {
        let tabs = w.tabs.iter().filter_map(|t| match t {
            Tab::Session { pane, .. } => Some((pane, true)),
            _ => None,
        });
        let board = w.board.read(cx).detail_pane();
        let here = board.iter().chain(w.detail.iter().map(|d| &d.0));
        tabs.chain(here.map(|p| (p, false)))
            .filter(|(p, _)| p.read(cx).claude(cx).as_ref() == Some(session))
            .map(|(p, tab)| (p.read(cx).terminal().unwrap().entity_id(), tab))
            .collect()
    })
}

/// My Claude in the board's pane, with the keys in it and text typed that I have not sent.
fn typing_to_claude(
    app: &mut gpui::TestAppContext,
    style: KeymapStyle,
) -> (
    Entity<Workspace>,
    &mut gpui::VisualTestContext,
    TaskId,
    pabrica_core::SessionId,
) {
    let (ws, cx, task, session) = mine_on_board(app);
    use_style(style, cx);
    let term = board_pane(&ws, cx).read_with(cx, |p, _| p.terminal().unwrap().clone());
    let keys = term.read_with(cx, |t, cx| t.focus_handle(cx));
    cx.update(|w, cx| w.focus(&keys, cx));
    settle(cx);
    cx.simulate_input("half a thought");
    settle(cx);
    assert_typed(&term, cx);
    (ws, cx, task, session)
}

fn assert_typed(term: &Entity<crate::terminal::TerminalView>, cx: &mut gpui::VisualTestContext) {
    let lost = term.read_with(cx, |t, cx| t.would_lose(cx));
    assert!(lost.is_some_and(|why| why.contains("typed text")));
}

/// A task that is not mine.
fn another_task(ws: &Entity<Workspace>, cx: &mut gpui::VisualTestContext) -> TaskId {
    ws.read_with(cx, |w, cx| {
        let board = w.board.read(cx);
        board.first_not_mine().expect("a task that is not mine")
    })
}

#[test]
fn another_card_leaves_my_claude_in_a_tab_and_coming_back_goes_to_it() {
    use crate::board::nav::Sel;
    in_styles(|style| {
        for way in ["click", "keys", "link"] {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx, task, session) = typing_to_claude(&mut app, style);
            let before = open_claude(&ws, &session, cx);
            let term = board_pane(&ws, cx).read_with(cx, |p, _| p.terminal().unwrap().clone());
            let tabs = ws.read_with(cx, |w, _| w.tabs.len());
            let told = cx.update(|window, cx| window.notifications(cx).len());
            let (board, other) = (
                ws.read_with(cx, |w, _| w.board.clone()),
                another_task(&ws, cx),
            );
            match way {
                "click" => board.update(cx, |b, cx| b.click(Sel::Task(other.clone()), cx)),
                "link" => board_pane(&ws, cx)
                    .update(cx, |p, cx| p.open(DetailTarget::Task(other.clone()), cx)),
                _ => {
                    let focus = board.read_with(cx, |b, cx| b.focus_handle(cx));
                    cx.update(|w, cx| w.focus(&focus, cx));
                    settle(cx);
                    cx.simulate_keystrokes(match style {
                        KeymapStyle::Vim => "j",
                        KeymapStyle::Default => "down",
                    });
                }
            }
            settle(cx);
            let now = open_claude(&ws, &session, cx);
            assert_eq!(
                now,
                [(before[0].0, true)],
                "{way}: the same terminal, in a tab"
            );
            assert_typed(&term, cx);
            assert_eq!(state_of(&ws, &session, cx), SessionState::Interactive);
            let mine = DetailTarget::Task(task.clone());
            board_pane(&ws, cx).read_with(cx, |p, cx| {
                assert_ne!(p.target(), &mine, "{way}");
                assert!(p.claude(cx).is_none());
            });
            ws.read_with(cx, |w, _| {
                assert_eq!(w.tabs.len(), tabs + 1, "{way}");
                assert_eq!(w.active_tab, None, "the board is still in front");
            });
            let say = cx.update(|window, cx| window.notifications(cx).len());
            assert_eq!(say, told + 1, "{way}: I am told");

            // Back to the card: by a click, or by Enter on it.
            if way == "click" {
                board.update(cx, |b, cx| b.click(Sel::Task(task.clone()), cx));
            } else {
                board.update(cx, |b, cx| b.select(Sel::Task(task.clone()), cx));
                let focus = board.read_with(cx, |b, cx| b.focus_handle(cx));
                cx.update(|w, cx| w.focus(&focus, cx));
                settle(cx);
                assert_eq!(open_claude(&ws, &session, cx).len(), 1);
                cx.simulate_keystrokes("enter");
            }
            settle(cx);
            assert_eq!(open_claude(&ws, &session, cx), now, "{way}: no second one");
            let keys = term.read_with(cx, |t, cx| t.focus_handle(cx));
            assert!(
                cx.update(|w, _| keys.is_focused(w)),
                "{way}: it has the keys"
            );
            assert_typed(&term, cx);

            // Closing the tab hands it back, once nothing else has the terminal.
            drop(term);
            ws.update(cx, |w, cx| w.close_tab(w.active_tab.unwrap(), cx));
            settle_until(cx, |cx| {
                state_of(&ws, &session, cx) != SessionState::Interactive
            });
            assert_eq!(state_of(&ws, &session, cx), SessionState::Interrupted);
        }
    });
}

#[test]
fn closing_or_covering_the_pane_leaves_my_claude_in_a_tab() {
    in_styles(|style| {
        for way in ["same card", "chat", "search"] {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx, task, session) = typing_to_claude(&mut app, style);
            let before = open_claude(&ws, &session, cx);
            let row = FakeState::sample().rows[0].id.clone();
            ws.update_in(cx, |w, window, cx| match way {
                "same card" => w.board.update(cx, |b, cx| {
                    b.click(crate::board::nav::Sel::Task(task.clone()), cx)
                }),
                "chat" => w.open_chat(window, cx),
                _ => w.go(Route::Entity(EntityRef::Row(row)), window, cx),
            });
            settle(cx);
            let now = open_claude(&ws, &session, cx);
            assert_eq!(now, [(before[0].0, true)], "{way}");
            assert_eq!(state_of(&ws, &session, cx), SessionState::Interactive);
            // A notification or the search leads to the tab, and Hand back there works by key.
            ws.update_in(cx, |w, window, cx| {
                w.go(Route::Entity(EntityRef::Task(task.clone())), window, cx)
            });
            settle(cx);
            assert_eq!(open_claude(&ws, &session, cx), now, "{way}");
            assert!(ws.read_with(cx, |w, _| w.active_tab.is_some()));
            cx.simulate_keystrokes("ctrl-shift-t");
            settle(cx);
            assert_eq!(state_of(&ws, &session, cx), SessionState::Interactive);
            cx.simulate_keystrokes("alt-y");
            settle(cx);
            assert_eq!(
                state_of(&ws, &session, cx),
                SessionState::Interrupted,
                "{way}"
            );
        }
    });
}

#[test]
fn a_pane_on_a_task_whose_session_has_a_tab_leads_there_by_its_key() {
    in_styles(|style| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx, held) = restart(&mut app);
        use_style(style, cx);
        let board = ws.read_with(cx, |w, _| w.board.clone());
        // j and k only pass over the card, so the pane shows the task and no tab comes forward.
        let task = held[1].task_id.clone().unwrap();
        board.update(cx, |b, cx| b.select(crate::board::nav::Sel::Task(task), cx));
        settle(cx);
        ws.read_with(cx, |w, _| assert_eq!(w.active_tab, None));
        let pane = board_pane(&ws, cx);
        let focus = pane.read_with(cx, |p, cx| p.focus_handle(cx));
        cx.update(|w, cx| w.focus(&focus, cx));
        cx.simulate_keystrokes("ctrl-shift-t");
        settle(cx);
        assert_eq!(open_claude(&ws, &held[1].id, cx).len(), 1);
        ws.read_with(cx, |w, _| assert!(w.active_tab.is_some()));
        assert!(pane.read_with(cx, |p, _| p.terminal().is_none()));
    });
}

/// The hidden tab must not keep the keys, or no key works after a restart.
#[test]
fn after_a_restart_the_tab_in_front_has_the_keys() {
    let run = || {
        for front in [Some(0), Some(1), None] {
            let mut app = gpui::TestAppContext::single();
            let state = FakeState::sample();
            let tab = |i: usize| window_state::SavedTab::Files {
                row: state.rows[i].id.clone(),
                title: format!("tab {i}"),
            };
            let saved = window_state::WindowState {
                tabs: vec![tab(0), tab(1)],
                active_tab: front,
                ..Default::default()
            };
            let (ws, cx) = open_with(&mut app, state);
            use_style(KeymapStyle::Vim, cx);
            // Checked before a draw: here a draw takes lost keys back, and at a start none does.
            ws.update_in(cx, |w, window, cx| {
                w.restore_window(saved, window, cx);
                let after = window.focused(cx);
                w.focus_page(window, cx);
                assert_eq!(after, window.focused(cx), "{front:?}");
            });
            settle(cx);
            settle(cx);
            let shown = ws.update_in(cx, |w, window, cx| w.focus.contains_focused(window, cx));
            assert!(shown, "{front:?}: what has the keys is on screen");
            cx.simulate_keystrokes("space");
            settle(cx);
            ws.read_with(cx, |w, _| {
                assert_eq!(w.active_tab, front);
                assert!(w.leader.is_some(), "{front:?}: Space opens its menu");
            });
        }
    };
    let run = std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(run);
    run.unwrap().join().unwrap();
}
