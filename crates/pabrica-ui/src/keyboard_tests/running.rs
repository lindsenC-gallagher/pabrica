//! A hold or a pause while agents work: the question that names them, by key and by click.

use gpui::{Entity, Focusable as _, VisualTestContext};
use pabrica_core::fixtures::FakeState;
use pabrica_core::{
    Command, EntityRef, Reply, RowId, RowPatch, SessionId, SessionState, TaskId, TaskStatus,
};

use super::answers::{STYLES, dialog_open};
use super::{TestEngine, Workspace, big_stack, open_with, settle, settle_question, settle_until};
use crate::keymap;

/// The sample with an agent at work on each task in progress.
fn at_work() -> (FakeState, Vec<(TaskId, SessionId, RowId)>) {
    let mut s = FakeState::sample();
    let first = s.sessions[0].clone();
    let mut all = Vec::new();
    for t in &mut s.tasks {
        if t.status != TaskStatus::InProgress || t.is_assigned_to_me() {
            continue;
        }
        let id = SessionId::from(format!("ses_{}", t.id).as_str());
        t.session = Some(id.clone());
        all.push((t.id.clone(), id.clone(), t.row_id.clone()));
        s.sessions.push(pabrica_core::Session {
            id,
            task_id: Some(t.id.clone()),
            state: SessionState::Running,
            ..first.clone()
        });
    }
    assert!(all.len() > 1, "several agents work in the sample");
    (s, all)
}

type Work = Vec<(TaskId, SessionId, RowId)>;

fn each_style(
    test: impl Fn(&Entity<Workspace>, &Work, &str, &mut VisualTestContext) + Send + 'static,
) {
    big_stack(move || {
        for style in STYLES {
            let (state, work) = at_work();
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, state);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            settle(cx);
            test(&ws, &work, &format!("{style:?}"), cx);
        }
    });
}

fn call(c: Command, cx: &mut VisualTestContext) -> Reply {
    let engine = cx.read_global(|e: &TestEngine, _| e.0.clone());
    let reply = engine.call_blocking(c).unwrap();
    settle(cx);
    reply
}

fn states(cx: &mut VisualTestContext, work: &Work) -> Vec<SessionState> {
    let Reply::Sessions(all) = call(Command::SessionList { task: None }, cx) else {
        panic!("no sessions");
    };
    let of = |id: &SessionId| all.iter().find(|s| &s.id == id).unwrap().state;
    work.iter().map(|w| of(&w.1)).collect()
}

fn status(cx: &mut VisualTestContext, id: &TaskId) -> TaskStatus {
    let Reply::Task(t) = call(Command::TaskGet { id: id.clone() }, cx) else {
        panic!("no task");
    };
    t.view.task.status
}

fn hold(on: bool, row: &RowId, cx: &mut VisualTestContext) {
    let patch = RowPatch {
        hold: Some(on),
        ..Default::default()
    };
    let id = row.clone();
    call(Command::RowUpdate { id, patch }, cx);
}

/// The hold key of the style on the board, with the row under the cursor.
fn hold_by_key(ws: &Entity<Workspace>, row: &RowId, style: &str, cx: &mut VisualTestContext) {
    let board = ws.read_with(cx, |w, _| w.board.clone());
    board.update_in(cx, |b, window, cx| {
        b.select_entity(&EntityRef::Row(row.clone()), cx);
        window.focus(&b.focus_handle(cx), cx);
    });
    settle(cx);
    let vim = style == "Vim";
    cx.simulate_keystrokes(if vim { "space m h" } else { "shift-h" });
    settle(cx);
    settle_question(cx);
}

fn pause_by_key(style: &str, cx: &mut VisualTestContext) {
    let vim = style == "Vim";
    cx.simulate_keystrokes(if vim { "space q" } else { "ctrl-shift-p" });
    settle(cx);
    settle_question(cx);
}

fn paused(cx: &mut VisualTestContext) -> bool {
    matches!(call(Command::OrchestratorStatus, cx), Reply::Orchestrator(o) if o.paused)
}

#[test]
fn a_hold_asks_about_the_agent_on_the_row_and_stops_it_only_by_alt_s() {
    each_style(|ws, work, style, cx| {
        let (task, _, row) = &work[0];
        let mine: Work = work.iter().filter(|w| &w.2 == row).cloned().collect();
        hold_by_key(ws, row, style, cx);
        assert!(dialog_open(cx), "{style}: it asks");
        // The hold is there before I answer.
        let Reply::Row(r) = call(Command::RowGet { id: row.clone() }, cx) else {
            panic!("no row");
        };
        assert!(r.view.row.hold, "{style}");
        assert!(cx.debug_bounds("agents-at-work").is_some(), "{style}");
        cx.simulate_keystrokes("s enter y");
        settle(cx);
        assert!(dialog_open(cx), "{style}: no plain key answers it");
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(!dialog_open(cx), "{style}: Esc lets it finish");
        assert!(
            states(cx, &mine)
                .iter()
                .all(|s| *s == SessionState::Running)
        );
        assert_eq!(status(cx, task), TaskStatus::InProgress);

        // The key again releases it, with nothing to ask.
        hold_by_key(ws, row, style, cx);
        assert!(!dialog_open(cx), "{style}: a release asks nothing");
        hold_by_key(ws, row, style, cx);
        assert!(dialog_open(cx), "{style}");
        cx.simulate_keystrokes("alt-s");
        settle(cx);
        assert!(!dialog_open(cx), "{style}");
        let ended = states(cx, &mine);
        assert!(
            ended.iter().all(|s| *s == SessionState::Interrupted),
            "{style}: {ended:?}"
        );
        assert_eq!(status(cx, task), TaskStatus::Waiting, "{style}");
        let others: Work = work.iter().filter(|w| &w.2 != row).cloned().collect();
        let left = states(cx, &others);
        assert!(
            left.iter().all(|s| *s == SessionState::Running),
            "{style}: other rows"
        );

        // Nobody works there now, so the next hold asks nothing.
        hold(false, row, cx);
        hold_by_key(ws, row, style, cx);
        assert!(!dialog_open(cx), "{style}: nobody works");
    });
}

#[test]
fn a_stop_that_fails_says_so() {
    use gpui_component::WindowExt as _;
    each_style(|_, work, style, cx| {
        let row = work[0].2.clone();
        hold(true, &row, cx);
        // The engine answers all but the stop.
        let (engine, inbox) = pabrica_core::EngineHandle::channel();
        let to = cx.read_global(|e: &TestEngine, _| e.0.clone());
        std::thread::spawn(move || {
            for e in inbox.requests.iter() {
                let _ = e.reply.send(match e.command {
                    Command::SessionStop { .. } => {
                        Err(pabrica_core::EngineError::not_found("session ses_x"))
                    }
                    c => to.call_blocking(c),
                });
            }
        });
        cx.update(|window, cx| crate::running::ask(engine, Some(row), window, cx));
        // The answers come through a second thread, which `settle` does not wait for.
        settle_until(cx, dialog_open);
        settle_question(cx);
        assert!(dialog_open(cx), "{style}");
        let said = |cx: &mut VisualTestContext| cx.update(|w, cx| w.notifications(cx).len());
        let before = said(cx);
        cx.simulate_keystrokes("alt-s");
        settle_until(cx, |cx| said(cx) > before);
        assert!(!dialog_open(cx), "{style}");
        assert_eq!(said(cx), before + 1, "{style}: the error shows");
    });
}

#[test]
fn a_pause_asks_once_for_all_agents_and_stops_them_all() {
    each_style(|_, work, style, cx| {
        pause_by_key(style, cx);
        assert!(paused(cx) && dialog_open(cx), "{style}");
        cx.simulate_keystrokes("alt-s");
        settle(cx);
        assert!(!dialog_open(cx), "{style}: one question for all");
        let ended = states(cx, work);
        assert!(
            ended.iter().all(|s| *s == SessionState::Interrupted),
            "{style}: {ended:?}"
        );
        pause_by_key(style, cx);
        assert!(!paused(cx) && !dialog_open(cx), "{style}: resumed");
    });
}

#[test]
fn the_question_goes_away_when_the_agents_end_or_the_hold_does() {
    each_style(|ws, work, style, cx| {
        let row = &work[0].2;
        hold_by_key(ws, row, style, cx);
        assert!(dialog_open(cx), "{style}");
        for (id, ..) in work.iter().filter(|w| &w.2 == row) {
            assert!(dialog_open(cx), "{style}: one still works");
            let done = Command::TaskClose {
                id: id.clone(),
                resolution: pabrica_core::Resolution::Done,
                note: None,
            };
            call(done, cx);
        }
        assert!(!dialog_open(cx), "{style}: they ended");

        let other = &work.iter().find(|w| &w.2 != row).unwrap().2;
        hold_by_key(ws, other, style, cx);
        assert!(dialog_open(cx), "{style}");
        hold(false, other, cx);
        assert!(!dialog_open(cx), "{style}: released elsewhere");

        pause_by_key(style, cx);
        assert!(dialog_open(cx), "{style}");
        call(Command::OrchestratorResume, cx);
        assert!(!dialog_open(cx), "{style}: resumed elsewhere");
    });
}

#[test]
fn a_hold_or_a_pause_by_a_client_asks_nothing() {
    each_style(|_, work, style, cx| {
        hold(true, &work[0].2, cx);
        call(Command::OrchestratorPause, cx);
        assert!(!dialog_open(cx), "{style}");
        let states = states(cx, work);
        assert!(
            states.iter().all(|s| *s == SessionState::Running),
            "{style}"
        );
    });
}

/// The other ways in: the row's chip and the button of the sidebar.
#[test]
fn the_buttons_for_hold_and_pause_ask_too() {
    each_style(|ws, work, style, cx| {
        let row = &work[0].2;
        let board = ws.read_with(cx, |w, _| w.board.clone());
        board.update_in(cx, |b, window, cx| {
            b.toggle_hold(Some(row.clone()), window, cx)
        });
        settle(cx);
        settle_question(cx);
        assert!(dialog_open(cx), "{style}: the chip");
        cx.simulate_keystrokes("escape");
        settle(cx);
        let side = ws.read_with(cx, |w, _| w.sidebar.clone());
        side.update_in(cx, |s, window, cx| s.toggle_queue(window, cx));
        settle(cx);
        settle_question(cx);
        assert!(dialog_open(cx), "{style}: the button");
    });
}
