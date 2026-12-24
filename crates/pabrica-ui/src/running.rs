//! After a hold or a pause: asks if the agents that still work should stop. It names them, and
//! goes away when the last one ends or the hold does.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{App, InteractiveElement as _, ParentElement as _, Styled as _, Window, div, px};
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme as _, WindowExt as _, v_flex};
use pabrica_core::{
    BoardFilter, Command, EngineHandle, Reply, RowId, SessionId, TaskStatus, Topic, Topics,
};

use crate::ask::{self, Answer};
use crate::board::nav;
use crate::detail::caret::words;

/// An agent at work on what is on hold.
#[derive(Clone, PartialEq)]
struct Work {
    session: SessionId,
    agent: String,
    task: String,
    row: String,
}

/// The agents at work on `row`, or on any row for the queue. None once it is not on hold.
async fn working(engine: &EngineHandle, row: Option<&RowId>) -> Vec<Work> {
    if row.is_none() {
        let queue = engine.call(Command::OrchestratorStatus).await;
        if !matches!(queue, Ok(Reply::Orchestrator(q)) if q.paused) {
            return Vec::new();
        }
    }
    let filter = BoardFilter::default();
    let Ok(Reply::Board(board)) = engine.call(Command::BoardGet { filter }).await else {
        return Vec::new();
    };
    let rows = (board.rows.iter()).filter(|r| row.is_none_or(|id| &r.row.id == id && r.row.hold));
    rows.flat_map(|r| r.tasks.iter().map(move |t| (r, t)))
        .filter(|(_, t)| t.task.status == TaskStatus::InProgress && nav::agent_working(t))
        .filter_map(|(r, t)| {
            Some(Work {
                session: t.session.as_ref()?.id.clone(),
                agent: t.assignee_name.clone().unwrap_or("An agent".into()),
                task: format!("{} {}", t.task.short_ref(), t.task.title),
                row: r.row.title.clone(),
            })
        })
        .collect()
}

/// `row` is on hold now, or the whole queue is paused: one question for all agents at work on it.
pub(crate) fn ask(engine: EngineHandle, row: Option<RowId>, window: &mut Window, cx: &mut App) {
    let task =
        window.spawn(cx, async move |cx| {
            let events = engine.subscribe(Topics::of(&[
                Topic::Board,
                Topic::Sessions,
                Topic::Orchestrator,
            ]));
            let work = Rc::new(RefCell::new(working(&engine, row.as_ref()).await));
            if work.borrow().is_empty() {
                return;
            }
            let held = if row.is_some() { "hold" } else { "pause" };
            let answered = Rc::new(Cell::new(false));
            let (shown, done, to) = (work.clone(), answered.clone(), engine.clone());
            let Ok(dialog) = cx.update(|window, cx| {
                let opened = cx.background_executor().now();
                let shown_text = ask::Text::default();
                window.open_alert_dialog(cx, move |alert, window, cx| {
                let work = shown.borrow().clone();
                let one = work.len() == 1;
                let (stop, wait) = match one {
                    true => ("Stop the agent", "Let it finish"),
                    false => ("Stop the agents", "Let them finish"),
                };
                let muted = cx.theme().muted_foreground;

                let how = match one {
                    true => "Stopping gives it up to two minutes to leave its work in order. It",
                    false => {
                        "Stopping gives them up to two minutes to leave their work in order. Each"
                    }
                };
                let how = format!("{how} goes on in the same conversation after the {}.", held);
                let max = window.viewport_size().height * 0.4;
                let text = ask::long_text(&shown_text, max, cx, |_| {
                    let lines = work.iter().map(|w| {
                        v_flex()
                            .child(words(format!("{} works on {}", w.agent, w.task)))
                            .child(div().text_sm().text_color(muted).child(words(w.row.clone())))
                    });
                    v_flex()
                        .debug_selector(|| "agents-at-work".into())
                        .gap_3()
                        .children(lines)
                        .child(words(how))
                });
                let (left, stopped) = (done.clone(), done.clone());
                let engine = to.clone();
                let buttons = vec![
                    Answer::no("agents-finish", wait, move |window, cx| {
                        left.set(true);
                        window.close_dialog(cx)
                    }),
                    Answer::new("agents-stop", stop, 's', move |window, cx| {
                        stopped.set(true);
                        let ids = work.iter().map(|w| w.session.clone()).collect();
                        let engine = engine.clone();
                        let stop = window.spawn(cx, async move |cx| {
                            let ended = engine.call(Command::SessionStop { ids }).await;
                            if let Err(e) = ended {
                                let why = format!("Could not stop every agent: {e}");
                                let said = Notification::error(why).autohide(false);
                                let _ = cx.update(|w, cx| w.push_notification(said, cx));
                            }
                        });
                        stop.detach();
                        window.close_dialog(cx);
                    })
                    .danger(),
                ];
                let on_cancel = done.clone();
                let alert = alert
                    .title(match one {
                        true => "An agent still works on this".to_owned(),
                        false => format!("{} agents still work", shown.borrow().len()),
                    })
                    .width(px(560.))
                    .description(text)
                    .on_cancel(move |_, _, cx| {
                        let ok = !ask::too_early(opened, cx);
                        on_cancel.set(ok);
                        ok
                    });
                ask::answers_from(alert, buttons, opened, &shown_text)
            })
            }) else {
                return;
            };
            while !answered.get() && events.recv_async().await.is_ok() {
                while events.try_recv().is_ok() {}
                let now = working(&engine, row.as_ref()).await;
                if now == *work.borrow() {
                    continue;
                }
                let gone = now.is_empty();
                *work.borrow_mut() = now;
                let shown = cx.update(|window, cx| match gone {
                    true => window.close_dialog_by_id(dialog, cx),
                    false => window.refresh(),
                });
                if gone || shown.is_err() {
                    return;
                }
            }
        });
    task.detach();
}
