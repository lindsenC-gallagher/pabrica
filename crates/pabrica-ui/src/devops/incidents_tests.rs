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

/// Answers `incident.list` and `incident.set_status`, and drops what is resolved, as PagerDuty does.
fn engine(pager: Pager) -> EngineHandle {
    let (handle, inbox) = EngineHandle::channel();
    std::thread::spawn(move || {
        while let Ok(env) = inbox.requests.recv() {
            let mut p = pager.lock().unwrap();
            let reply = match env.command {
                Command::IncidentList => Ok(Reply::Incidents(p.list.clone())),
                Command::IncidentSetStatus { id, status } => {
                    p.sent.push((id.clone(), status));
                    p.list.retain(|i| i.id != id || status != Resolved);
                    for i in p.list.iter_mut().filter(|i| i.id == id) {
                        i.status = status;
                    }
                    Ok(Reply::Incidents(p.list.clone()))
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

fn load(page: &Entity<DevopsPage>, cx: &mut VisualTestContext) {
    page.update(cx, |p, cx| p.load_incidents(cx));
    settle(cx);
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
