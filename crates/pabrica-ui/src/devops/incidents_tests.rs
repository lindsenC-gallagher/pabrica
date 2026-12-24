//! A made-up PagerDuty: the list is in the test, and nothing calls the live one.

use std::sync::{Arc, Mutex};

use gpui::{AppContext as _, Entity, VisualTestContext, px, size};
use pabrica_core::{EngineError, EngineHandle, ErrorCode, IncidentService, IncidentUrgency, Reply};

use super::*;
use crate::keymap::KeymapStyle;
use IncidentStatus::{Acknowledged, Resolved, Triggered};

#[derive(Default)]
struct Desk {
    list: Vec<Incident>,
    sent: Vec<(String, IncidentStatus)>,
    /// The next change fails with this.
    fails: Option<String>,
    /// While true, a change gets no answer.
    waits: bool,
}

type Pager = Arc<Mutex<Desk>>;

fn incident(n: u64) -> Incident {
    Incident {
        id: format!("Q{n}"),
        number: n,
        title: format!("queue {n} is not reachable"),
        status: Triggered,
        urgency: IncidentUrgency::High,
        service: IncidentService {
            id: "S1".into(),
            name: "alarms".into(),
        },
        url: String::new(),
        created_at: chrono::Utc::now(),
        assignees: Vec::new(),
    }
}

/// Answers as the engine does: its list has a change before the reply. That side is tested in
/// `pagerduty_engine.rs`.
fn engine(pager: Pager) -> EngineHandle {
    let (handle, inbox) = EngineHandle::channel();
    std::thread::spawn(move || {
        while let Ok(env) = inbox.requests.recv() {
            let mut p = pager.lock().unwrap();
            let reply = match env.command {
                Command::IncidentList => Ok(Reply::Incidents(p.list.clone())),
                Command::IncidentSetStatus { id, status } => {
                    p.sent.push((id.clone(), status));
                    if let Some(text) = p.fails.take() {
                        drop(p);
                        let _ = env
                            .reply
                            .send(Err(EngineError::new(ErrorCode::Remote, text)));
                        continue;
                    }
                    if p.waits {
                        drop(p);
                        let pager = pager.clone();
                        std::thread::spawn(move || {
                            while pager.lock().unwrap().waits {
                                std::thread::sleep(std::time::Duration::from_millis(2));
                            }
                            pager.lock().unwrap().list.retain(|i| i.id != id);
                            let _ = env.reply.send(Ok(Reply::Ok));
                        });
                        continue;
                    }
                    p.list.retain(|i| i.id != id || status != Resolved);
                    for i in p.list.iter_mut().filter(|i| i.id == id) {
                        i.status = status;
                    }
                    Ok(Reply::Ok)
                }
                _ => Err(EngineError::new(ErrorCode::NotFound, "not in this test")),
            };
            let _ = env.reply.send(reply);
        }
    });
    handle
}

/// `n` incidents in a window that shows about six, in each key style.
fn on_call(
    n: u64,
    f: impl Fn(&Entity<DevopsPage>, &Pager, &mut VisualTestContext) + Send + 'static,
) {
    let run = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            for style in [KeymapStyle::Vim, KeymapStyle::Default] {
                let pager = Pager::default();
                pager.lock().unwrap().list = (1..=n).map(incident).collect();
                let mut app = gpui::TestAppContext::single();
                app.update(|cx| {
                    gpui_component::init(cx);
                    crate::keymap::bind(cx);
                    crate::keymap::apply(&Default::default(), style, cx);
                });
                let mut page = None;
                let (_, cx) = app.add_window_view(|window, cx| {
                    let p = cx.new(|cx| DevopsPage::new(engine(pager.clone()), window, cx));
                    page = Some(p.clone());
                    gpui_component::Root::new(p, window, cx)
                });
                let page = page.unwrap();
                cx.simulate_resize(size(px(1000.), px(300.)));
                page.update_in(cx, |p, window, cx| {
                    p.loaded = true;
                    p.view = DevopsView::Pagerduty;
                    window.focus(&p.focus, cx);
                });
                load(&page, cx);
                f(&page, &pager, cx);
            }
        })
        .unwrap();
    run.join().unwrap();
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..20 {
        cx.run_until_parked();
        // The engine is another thread.
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// The engine answers on its own thread, so a busy PC needs more than `settle` waits.
fn until(what: &str, cx: &mut VisualTestContext, is: impl Fn(&mut VisualTestContext) -> bool) {
    let start = std::time::Instant::now();
    while !is(cx) {
        assert!(start.elapsed().as_secs() < 30, "{what}");
        settle(cx);
    }
}

fn load(page: &Entity<DevopsPage>, cx: &mut VisualTestContext) {
    page.update(cx, |p, cx| p.load_incidents(cx));
    settle(cx);
    until("the list is read", cx, |cx| {
        page.read_with(cx, |p, _| !p.incidents_busy)
    });
}

fn press(keys: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(keys);
    settle(cx);
}

fn asks(cx: &mut VisualTestContext) -> bool {
    cx.update(|w, cx| w.has_active_dialog(cx))
}

fn sent(pager: &Pager) -> Vec<(String, IncidentStatus)> {
    pager.lock().unwrap().sent.clone()
}

#[test]
fn a_second_resolve_key_does_not_take_the_next_incident() {
    on_call(3, |page, pager, cx| {
        press("alt-down alt-down", cx);
        press("ctrl-shift-r", cx);
        assert!(asks(cx), "Resolve asks first");
        press("enter ctrl-shift-r", cx);
        assert_eq!(sent(pager), [], "only Alt answers");
        press("alt-r", cx);
        assert_eq!(sent(pager), [("Q2".to_owned(), Resolved)]);
        page.read_with(cx, |p, _| assert_eq!(p.pd.id, None));
        press("ctrl-shift-r", cx);
        assert!(!asks(cx), "nothing is selected now");
        press("ctrl-shift-a", cx);
        assert_eq!(sent(pager).len(), 1);
    });
}

#[test]
fn a_list_that_loads_again_keeps_the_same_incident_under_the_keys() {
    on_call(3, |page, pager, cx| {
        press("alt-down alt-down", cx);
        // Another one comes in above, and the first is resolved by someone else.
        pager.lock().unwrap().list.insert(0, incident(9));
        load(page, cx);
        press("ctrl-shift-a", cx);
        assert_eq!(sent(pager), [("Q2".to_owned(), Acknowledged)]);
        press("ctrl-shift-a", cx);
        assert_eq!(sent(pager).len(), 1, "it is acknowledged already");
        pager.lock().unwrap().list.retain(|i| i.id != "Q2");
        load(page, cx);
        press("ctrl-shift-a", cx);
        press("ctrl-shift-r", cx);
        assert!(!asks(cx), "the selected one is gone");
        assert_eq!(sent(pager).len(), 1);
    });
}

#[test]
fn an_incident_that_is_out_of_view_or_has_changed_is_shown_before_a_key_acts() {
    on_call(30, |page, pager, cx| {
        for _ in 0..20 {
            press("alt-down", cx);
        }
        let shown = |cx: &mut VisualTestContext| {
            page.read_with(cx, |p, _| {
                let id = p.pd.id.as_ref().unwrap();
                p.pd.at
                    .get(id)
                    .is_some_and(|(_, b)| crate::reading_cursor::in_view(&p.pd.scroll, *b))
            })
        };
        assert!(shown(cx), "the list follows the keys");
        page.update(cx, |p, cx| {
            p.pd.scroll.set_offset(Default::default());
            cx.notify();
        });
        settle(cx);
        assert!(!shown(cx));
        press("ctrl-shift-r", cx);
        assert!(!asks(cx), "the first press only shows it");
        assert!(shown(cx));
        press("ctrl-shift-a", cx);
        assert_eq!(sent(pager), [("Q20".to_owned(), Acknowledged)]);

        // The status that was drawn is not the one it has.
        page.update(cx, |p, _| {
            let drawn = p.pd.at.get_mut("Q20").unwrap();
            drawn.0 = Triggered;
        });
        cx.simulate_keystrokes("ctrl-shift-r");
        assert!(!asks(cx), "it changed since it was drawn");
        settle(cx);
        press("ctrl-shift-r", cx);
        assert!(asks(cx));
    });
}

#[test]
fn an_answer_that_comes_after_the_incident_closed_sends_nothing() {
    on_call(2, |page, pager, cx| {
        press("alt-down", cx);
        press("ctrl-shift-r", cx);
        assert!(asks(cx));
        pager.lock().unwrap().list.remove(0);
        load(page, cx);
        press("alt-r", cx);
        assert!(!asks(cx));
        assert_eq!(sent(pager), []);
        let said = page.read_with(cx, |p, _| p.error.clone());
        let text = "It is no longer in this list. Nothing was sent.";
        assert_eq!(said.as_deref(), Some(text));
    });
}

fn picked(page: &Entity<DevopsPage>, cx: &mut VisualTestContext) -> Option<String> {
    page.read_with(cx, |p, _| p.pd.id.clone())
}

#[test]
fn j_k_and_the_arrows_move_the_incident_cursor() {
    on_call(3, |page, _, cx| {
        for (down, up) in [("j", "k"), ("down", "up"), ("alt-down", "alt-up")] {
            for first in [down, up] {
                page.update(cx, |p, _| p.pd.id = None);
                press(first, cx);
                assert_eq!(picked(page, cx).as_deref(), Some("Q1"), "{first}");
            }
            press(down, cx);
            press(down, cx);
            press(down, cx);
            assert_eq!(picked(page, cx).as_deref(), Some("Q3"), "{down}");
            press(up, cx);
            assert_eq!(picked(page, cx).as_deref(), Some("Q2"), "{up}");
        }
        page.update(cx, |p, _| p.pd.id = None);
        press("shift-g", cx);
        assert_eq!(picked(page, cx).as_deref(), Some("Q3"));
        press("g g", cx);
        assert_eq!(picked(page, cx).as_deref(), Some("Q1"));
    });
}

#[test]
fn a_refusal_keeps_the_selection_and_the_next_success_clears_the_error() {
    on_call(2, |page, pager, cx| {
        let said = |cx: &mut VisualTestContext| page.read_with(cx, |p, _| p.error.clone());
        press("j", cx);
        for text in ["PagerDuty refused the token", "it may still have done this"] {
            pager.lock().unwrap().fails = Some(text.into());
            press("ctrl-shift-r", cx);
            press("alt-r", cx);
            assert_eq!(said(cx).as_deref(), Some(text));
            assert_eq!(picked(page, cx).as_deref(), Some("Q1"), "{text}");
        }
        press("ctrl-shift-a", cx);
        assert_eq!(said(cx), None);
        assert_eq!(picked(page, cx).as_deref(), Some("Q1"));
    });
}

#[test]
fn the_selection_is_kept_until_the_answer_and_a_second_press_sends_nothing() {
    on_call(2, |page, pager, cx| {
        press("j", cx);
        pager.lock().unwrap().waits = true;
        press("ctrl-shift-r", cx);
        press("alt-r", cx);
        until("it is sent", cx, |_| !sent(pager).is_empty());
        assert_eq!(picked(page, cx).as_deref(), Some("Q1"));
        press("ctrl-shift-a", cx);
        pager.lock().unwrap().waits = false;
        until("the answer clears the selection", cx, |cx| {
            picked(page, cx).is_none()
        });
        assert_eq!(sent(pager), [("Q1".to_owned(), Resolved)]);
    });
}

#[test]
fn a_click_on_a_button_is_for_the_incident_it_was_pressed_on() {
    on_call(2, |page, pager, cx| {
        press("j", cx);
        let at = cx.debug_bounds("pd-steps Q1").unwrap();
        let ack = gpui::point(at.left() + px(20.), at.center().y);
        cx.simulate_mouse_down(ack, gpui::MouseButton::Left, Default::default());
        // Another incident comes in under the mouse before the button is up.
        pager.lock().unwrap().list.insert(0, incident(9));
        pager.lock().unwrap().list.remove(1);
        load(page, cx);
        cx.simulate_mouse_up(ack, gpui::MouseButton::Left, Default::default());
        settle(cx);
        assert_eq!(sent(pager), [], "no click on another one");
    });
}

#[test]
fn delete_dashboard_asks_first() {
    on_call(0, |page, _, cx| {
        page.update(cx, |p, cx| {
            p.view = DevopsView::Dashboards;
            // Without a file, so nothing on disk is touched.
            let name = "Alarms".to_owned();
            p.cfg.dashboards = vec![pabrica_config::Dashboard {
                name,
                ..Default::default()
            }];
            p.log_paths.clear();
            p.last_dashboard = Some(0);
            cx.notify();
        });
        settle(cx);
        let left = |cx: &mut VisualTestContext| page.read_with(cx, |p, _| p.cfg.dashboards.len());
        press("ctrl-shift-delete", cx);
        assert!(asks(cx));
        press("escape", cx);
        assert_eq!(left(cx), 1);
        press("ctrl-shift-delete", cx);
        press("alt-d", cx);
        assert_eq!(left(cx), 0);
    });
}

#[test]
fn the_menu_key_opens_the_menu_of_the_selected_incident() {
    on_call(3, |page, _, cx| {
        press("alt-down alt-down", cx);
        let title = page.read_with(cx, |p, _| p.incident("Q2").unwrap().title.clone());
        let copied = crate::tab_scroll::menu_copies("shift-f10", "j enter", cx);
        assert_eq!(copied, Some(title));
    });
}
