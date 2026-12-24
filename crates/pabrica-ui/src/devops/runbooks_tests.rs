//! Runbooks from a folder of the test, on a made-up PagerDuty.

use std::sync::{Arc, Mutex};

use gpui::{AppContext as _, Entity, VisualTestContext, px, size};
use pabrica_core::devops::PodList;
use pabrica_core::{Command, EngineError, EngineHandle, ErrorCode, Reply};

use super::*;
use crate::devops::DevopsEvent;
use crate::keymap::KeymapStyle;

type Seen = Arc<Mutex<Vec<Command>>>;

const BOOK_MD: &str = "---\ntitle: Queue is stuck\nmatch:\n  - service: alarms\n    title: queue\nenvironment: dev\nrange: 6h\nrun: open\n---\nRestart **nothing** yet.\n\n```prometheus\ntitle: Depth\nquery: up\n```\n\n```logs\nfilter: timeout\n```\n\n```pods\nnamespace: doors\n```\n";
const PARTS: &str = "---\ntitle: Parts\nmatch: [{ service: alarms }]\nenvironment: dev\nrange: 6h\nrun: open\n---\nSee [the wiki](https://example.com/wiki).\n\n```diagram\nflow: |\n  api[Doors API] --> worker\n  worker --> db[(Database)]\n  api --> mq\n  mq --> other\nchecks:\n  api: { pods: doors-api, namespace: doors }\n  worker: { pods: worker, namespace: doors }\n  db: { prometheus: up, red_below: 1 }\n  mq: { alarm: Alarms }\n```\n";
const OTHER: &str =
    "---\ntitle: Any alarm\nmatch: [{ service: alarms }]\nenvironment: dev\n---\nCall someone.\n";

fn incident(id: &str, title: &str, service: &str) -> Incident {
    serde_json::from_value(serde_json::json!({
        "id": id, "title": title, "status": "triggered", "urgency": "high",
        "service": { "id": "S", "name": service }, "url": "",
        "created_at": "2026-12-24T00:00:00Z"
    }))
    .unwrap()
}

fn pod(name: &str, status: &str) -> pabrica_core::Pod {
    serde_json::from_value(serde_json::json!({
        "context": "dev", "namespace": "doors", "name": name, "ready": "1/1",
        "status": status, "restarts": 0
    }))
    .unwrap()
}

fn engine(seen: Seen) -> EngineHandle {
    let (handle, inbox) = EngineHandle::channel();
    std::thread::spawn(move || {
        while let Ok(env) = inbox.requests.recv() {
            seen.lock().unwrap().push(env.command.clone());
            let _ = env.reply.send(match env.command {
                Command::IncidentList => Ok(Reply::Incidents(vec![
                    incident("Q1", "queue 1 is stuck", "alarms"),
                    incident("Q2", "disk is full", "files"),
                ])),
                Command::MetricsQuery(_) => Ok(Reply::Metrics(Vec::new())),
                Command::DevopsPods { .. } => Ok(Reply::Pods(Box::new(PodList {
                    pods: [("doors-api-1", "Running"), ("worker-1", "CrashLoopBackOff")]
                        .map(|(name, status)| pod(name, status))
                        .into(),
                    errors: Vec::new(),
                }))),
                Command::DevopsLogsQuery(_) => Ok(Reply::Logs(Box::default())),
                Command::DevopsCanary { .. } => Ok(Reply::CanaryRuns(Vec::new())),
                Command::ChatCreate => Ok(Reply::Created { id: "c1".into() }),
                Command::ChatSend { chat, .. } => {
                    let message = pabrica_core::MessageId::from("m1");
                    for delta in [
                        pabrica_core::ChatDeltaKind::Text {
                            message: message.clone(),
                            text: "The queue is full.".into(),
                        },
                        pabrica_core::ChatDeltaKind::Done { message },
                    ] {
                        inbox.bus.publish(pabrica_core::Event::ChatDelta {
                            chat: chat.clone(),
                            delta,
                        });
                    }
                    Ok(Reply::Ok)
                }
                _ => Err(EngineError::new(ErrorCode::NotFound, "not in this test")),
            });
        }
    });
    handle
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        cx.run_until_parked();
    }
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn press(keys: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(keys);
    settle(cx);
}

/// The PagerDuty view with `files` as the runbooks, in both key styles and window sizes.
fn on_books(
    files: &'static [(&'static str, &'static str)],
    check: impl Fn(&Entity<DevopsPage>, &Seen, &mut VisualTestContext) + Send + 'static,
) {
    let run = move || {
        for (style, w) in [(KeymapStyle::Vim, 1100.), (KeymapStyle::Default, 1400.)] {
            let dir = tempfile::tempdir().unwrap();
            for (name, text) in files {
                std::fs::write(dir.path().join(name), text).unwrap();
            }
            let seen = Seen::default();
            let mut app = gpui::TestAppContext::single();
            app.update(|cx| {
                gpui_component::init(cx);
                crate::keymap::bind(cx);
                crate::keymap::apply(&Default::default(), style, cx);
            });
            let mut page = None;
            let (_, cx) = app.add_window_view(|window, cx| {
                let p = cx.new(|cx| DevopsPage::new(engine(seen.clone()), window, cx));
                page = Some(p.clone());
                gpui_component::Root::new(p, window, cx)
            });
            let page = page.unwrap();
            cx.simulate_resize(size(px(w), px(600.)));
            page.update_in(cx, |p, window, cx| {
                p.books.dir = dir.path().to_owned();
                p.set_runbooks(true, false, cx);
                p.loaded = true;
                p.set_view(Some(DevopsView::Pagerduty), cx);
                p.load_incidents(cx);
                window.focus(&p.focus, cx);
            });
            settle(cx);
            settle(cx);
            seen.lock().unwrap().clear();
            check(&page, &seen, cx);
        }
    };
    let run = std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(run);
    run.unwrap().join().unwrap();
}

/// The kinds of reads a diagram asked for.
fn cells_of(seen: &Seen) -> Vec<&'static str> {
    let sent = std::mem::take(&mut *seen.lock().unwrap());
    let mut out: Vec<&str> = (sent.iter())
        .filter_map(|c| match c {
            Command::MetricsQuery(q) => {
                assert_eq!((q.env.as_str(), q.range_secs), ("dev", 0));
                Some("query")
            }
            Command::DevopsPods { filter } => {
                assert_eq!(filter.env.as_deref(), Some("dev"));
                assert_eq!(filter.namespace.as_deref(), Some("doors"));
                Some("pods")
            }
            Command::IncidentList | Command::ConfigGet | Command::SecretStatus { .. } => None,
            other => panic!("a runbook only reads: {other:?}"),
        })
        .collect();
    out.sort();
    out
}

/// What its cells asked for, and nothing else but reads.
fn cells(seen: &Seen) -> Vec<&'static str> {
    let sent = std::mem::take(&mut *seen.lock().unwrap());
    let mut out: Vec<&str> = (sent.iter())
        .filter_map(|c| match c {
            Command::MetricsQuery(q) => {
                assert_eq!((q.env.as_str(), q.range_secs), ("dev", 6 * 3_600));
                Some("chart")
            }
            Command::DevopsLogsQuery(q) => {
                assert_eq!(
                    (q.sources.as_slice(), q.minutes),
                    (&["dev".into()][..], 360)
                );
                Some("logs")
            }
            Command::DevopsPods { filter } => {
                assert_eq!(filter.env.as_deref(), Some("dev"));
                assert_eq!(filter.namespace.as_deref(), Some("doors"));
                Some("pods")
            }
            Command::IncidentList | Command::ConfigGet | Command::SecretStatus { .. } => None,
            other => panic!("a runbook only reads: {other:?}"),
        })
        .collect();
    out.sort();
    out
}

fn shown(page: &Entity<DevopsPage>, cx: &mut VisualTestContext) -> Option<String> {
    page.read_with(cx, |p, _| {
        let open = p.books.open.as_ref()?;
        Some(
            p.books
                .get(&open.path)
                .map_or_else(|e| e, |b| b.title.clone()),
        )
    })
}

#[test]
fn the_key_opens_the_runbook_of_the_incident_and_esc_goes_back() {
    on_books(&[("a.md", OTHER), ("b.md", BOOK_MD)], |page, seen, cx| {
        assert!(cx.debug_bounds("pd-runbook").is_some(), "the button");
        assert!(cells(seen).is_empty(), "nothing runs before it is open");
        press("alt-v", cx);
        assert_eq!(shown(page, cx), None, "no incident is selected");

        press("alt-down alt-v", cx);
        assert_eq!(shown(page, cx).as_deref(), Some("Queue is stuck"));
        assert!(cx.debug_bounds("runbook").is_some());
        assert_eq!(cells(seen), ["chart", "logs", "pods"]);
        press("f5", cx);
        assert_eq!(cells(seen), ["chart", "logs", "pods"], "F5 runs them again");

        // The keys of the list do not act on what is not on screen.
        press("ctrl-shift-a", cx);
        press("ctrl-shift-r", cx);
        press("alt-down", cx);
        assert!(cells(seen).is_empty());

        press("ctrl-pagedown", cx);
        assert_eq!(shown(page, cx).as_deref(), Some("Any alarm"));
        press("ctrl-pageup", cx);
        assert_eq!(shown(page, cx).as_deref(), Some("Queue is stuck"));

        press("escape", cx);
        assert_eq!(shown(page, cx), None);
        assert!(cx.debug_bounds("runbook").is_none());
        page.read_with(cx, |p, _| {
            assert_eq!(p.pd.id.as_deref(), Some("Q1"), "back on its incident");
            assert!(p.panels.is_empty() && p.metrics_data.is_empty());
        });
        press("alt-down alt-v", cx);
        assert_eq!(shown(page, cx), None, "none is for the second incident");
    });
}

#[test]
fn a_diagram_colours_each_part_by_its_check_and_no_check_is_never_green() {
    on_books(&[("p.md", PARTS)], |page, seen, cx| {
        press("alt-down alt-v", cx);
        assert_eq!(
            cells_of(seen),
            ["pods", "query"],
            "one read of the namespace"
        );
        assert!(cx.debug_bounds("runbook-diagram").is_some());
        page.read_with(cx, |p, cx| {
            let theme = cx.theme();
            let open = p.books.open.as_ref().unwrap();
            let book = p.books.get(&open.path).unwrap();
            let Some(Cell::Diagram(d)) = book.cells.get(1) else {
                panic!("{:?}", book.cells)
            };
            let source = p.coloured(1, d, theme);
            for (id, want) in [
                ("api", Health::Good),
                ("worker", Health::Bad),
                // The query has no data.
                ("db", Health::Unknown),
                ("mq", Health::Bad),
                ("other", Health::Unknown),
            ] {
                let fill = gpui_component::Colorize::to_hex(&want.colours(theme).0);
                let line = format!("style {id} fill:{fill},");
                assert!(source.contains(&line), "{line} in {source}");
            }
            use crate::markdown::MermaidRenderer as _;
            let svg = crate::markdown::InApp.render_svg(&source, true).unwrap();
            let red = gpui_component::Colorize::to_hex(&Health::Bad.colours(theme).0);
            assert!(svg.contains(&red), "the drawing has the colours");
        });
        press("g x", cx);
        cx.update(|window, cx| {
            use gpui_component::WindowExt as _;
            assert!(window.has_active_dialog(cx), "the picker has its links");
        });
    });
}

#[test]
fn j_and_k_scroll_a_long_runbook() {
    on_books(&[("b.md", BOOK_MD)], |page, _, cx| {
        cx.simulate_resize(size(px(1100.), px(200.)));
        press("alt-down alt-v", cx);
        let y = |cx: &mut VisualTestContext| {
            page.read_with(cx, |p, _| p.books.open.as_ref().unwrap().scroll.offset().y)
        };
        for _ in 0..60 {
            press("j", cx);
        }
        let end = page.read_with(cx, |p, _| {
            -p.books.open.as_ref().unwrap().scroll.max_offset().y
        });
        assert!(end < px(-100.), "{end:?}");
        assert_eq!(y(cx), end, "j goes on past the last text");
        for _ in 0..60 {
            press("k", cx);
        }
        assert_eq!(y(cx), px(0.));
        for _ in 0..12 {
            press("ctrl-d", cx);
        }
        assert_eq!(y(cx), end);
        press("g g", cx);
        assert_eq!(y(cx), px(0.));
    });
}

#[test]
fn a_broken_file_shows_its_error_in_the_list_and_in_place_of_the_page() {
    on_books(
        &[("b.md", BOOK_MD), ("x.md", "no head")],
        |page, seen, cx| {
            page.read_with(cx, |p, _| {
                assert_eq!(p.broken_runbooks().len(), 1);
                assert!(p.books.bad[0].1.starts_with("x.md: "));
            });
            press("alt-down alt-v", cx);
            cells(seen);
            // It breaks while it is open.
            let file = page.read_with(cx, |p, _| p.books.dir.join("b.md"));
            std::fs::write(file, "---\ntitle: a\n").unwrap();
            press("f5", cx);
            assert!(shown(page, cx).unwrap().starts_with("b.md: "));
            assert!(cells(seen).is_empty());
        },
    );
}

#[test]
fn with_the_switch_off_nothing_shows() {
    on_books(
        &[("b.md", BOOK_MD), ("x.md", "no head")],
        |page, seen, cx| {
            press("alt-down alt-v", cx);
            page.update(cx, |p, cx| p.set_runbooks(false, false, cx));
            settle(cx);
            assert_eq!(shown(page, cx), None, "an open one closes");
            assert!(cx.debug_bounds("pd-runbook").is_none());
            page.read_with(cx, |p, _| assert!(p.broken_runbooks().is_empty()));
            cells(seen);
            press("alt-v", cx);
            assert_eq!(shown(page, cx), None);
            assert!(cells(seen).is_empty());
        },
    );
}

/// When its first cell was read, and the reason the key gave.
fn said(page: &Entity<DevopsPage>, cx: &mut VisualTestContext) -> (Option<String>, Option<String>) {
    page.read_with(cx, |p, _| (p.read_at(1), p.error.clone()))
}

#[test]
fn a_runbook_says_when_its_checks_were_read() {
    on_books(&[("p.md", PARTS)], |page, _, cx| {
        press("alt-down alt-v", cx);
        let old = chrono::Utc::now() - chrono::Duration::hours(3);
        page.update(cx, |p, _| p.books.ran.get_mut(&1).unwrap().1 = old);
        let was = said(page, cx).0;
        let clock = old.with_timezone(&chrono::Local).format("%H:%M");
        assert_eq!(was, Some(format!("Read at {clock}")));
        press("f5", cx);
        assert_ne!(said(page, cx).0, was, "F5 reads them again");
    });
}

#[test]
fn the_key_says_why_the_runbook_of_a_gone_incident_does_not_open() {
    on_books(&[("b.md", BOOK_MD)], |page, _, cx| {
        press("alt-down", cx);
        page.update(cx, |p, _| p.incidents = Some(Ok(Vec::new())));
        press("alt-v", cx);
        assert_eq!(shown(page, cx), None);
        let why = said(page, cx).1.unwrap();
        assert!(why.contains("no longer in this list"), "{why}");
    });
}

#[test]
fn the_menu_key_lists_the_rows_of_a_runbook() {
    on_books(&[("b.md", BOOK_MD)], |_, _, cx| {
        press("alt-down alt-v", cx);
        let copied = crate::tab_scroll::menu_copies("j enter enter", cx);
        assert_eq!(copied.as_deref(), Some("worker-1"));
    });
}

#[test]
fn a_runbook_is_read_with_the_character_cursor_in_vim_style() {
    on_books(&[("b.md", BOOK_MD)], |page, _, cx| {
        press("alt-down alt-v", cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let letter = |cx: &mut VisualTestContext| {
            page.read_with(cx, |p, cx| p.books.open.as_ref().unwrap().chars.letter(cx))
        };
        if !cx.update(|_, cx| crate::keymap::ActiveKeys::get(cx).vim()) {
            assert_eq!(letter(cx), None, "the default style only scrolls");
            return;
        }
        assert_eq!(letter(cx).as_deref(), Some("Q"), "Queue is stuck");
        press("l", cx);
        assert_eq!(letter(cx).as_deref(), Some("u"));
        press("w", cx);
        assert_eq!(letter(cx).as_deref(), Some("i"));
        press("$", cx);
        assert_eq!(letter(cx).as_deref(), Some("k"));
        press("0 j j", cx);
        assert_eq!(letter(cx).as_deref(), Some("R"), "Restart nothing yet.");
        press("g g", cx);
        assert_eq!(letter(cx).as_deref(), Some("Q"));
    });
}

const CLICK: &str = "---\ntitle: By hand\nmatch: [{ service: alarms }]\nenvironment: dev\nrange: 6h\n---\nRead this first.\n\n```logs\nfilter: timeout\n```\n\n```pods\nnamespace: doors\n```\n\n```canary\nname: queue\n```\n\n```ask\nWhy is it stuck?\n```\n";

#[test]
fn a_cell_waits_for_its_key_and_claude_gets_what_was_read() {
    on_books(&[("c.md", CLICK)], |page, seen, cx| {
        press("alt-down alt-v", cx);
        assert_eq!(shown(page, cx).as_deref(), Some("By hand"));
        assert!(cells(seen).is_empty(), "opening it reads nothing");
        let at = |cx: &mut VisualTestContext| {
            page.read_with(cx, |p, _| p.books.open.as_ref().unwrap().at)
        };
        press("ctrl-enter", cx);
        assert_eq!(cells(seen), ["logs"], "only the first cell");
        press("shift-enter", cx);
        assert_eq!(
            (cells(seen), at(cx)),
            (vec!["logs"], 2),
            "and on to the next"
        );
        press("enter", cx);
        assert_eq!(cells(seen), ["pods"]);
        press("alt-down enter", cx);
        assert!(matches!(
            &seen.lock().unwrap()[..],
            [Command::DevopsCanary { env, name }] if env == "dev" && name == "queue"
        ));
        seen.lock().unwrap().clear();

        // Enter goes into the box. Esc leaves it, and the runbook is still there.
        let typing =
            |cx: &mut VisualTestContext| page.update_in(cx, |p, window, cx| p.asking(window, cx));
        press("alt-down enter", cx);
        assert!(typing(cx));
        press("escape", cx);
        assert!(!typing(cx) && shown(page, cx).is_some());
        press("enter ctrl-enter", cx);
        settle(cx);
        let sent = seen.lock().unwrap().clone();
        let [
            Command::ChatCreate,
            Command::ChatSend {
                text,
                context: Some(c),
                ..
            },
        ] = &sent[..]
        else {
            panic!("{sent:?}")
        };
        assert_eq!(text, "Why is it stuck?");
        assert!(c.summary.contains("By hand") && c.summary.contains("queue 1 is stuck"));
        let detail = c.detail.as_ref().unwrap().to_string();
        assert!(
            detail.contains("doors/worker-1 CrashLoopBackOff"),
            "{detail}"
        );
        page.read_with(cx, |p, _| {
            let ask = &p.books.asks[&4];
            let last = ask.convo.messages.last().unwrap();
            assert_eq!(
                (last.text_md.as_str(), ask.convo.busy),
                ("The queue is full.", false)
            );
        });
        seen.lock().unwrap().clear();
        press("escape f5", cx);
        let again = seen.lock().unwrap().clone();
        assert!(
            !again.iter().any(|c| matches!(c, Command::ChatSend { .. })),
            "F5 asks nothing"
        );
        // While Claude answers, the next question is kept in its box and not sent.
        let input = page.update_in(cx, |p, window, cx| {
            let ask = p.books.asks.get_mut(&4).unwrap();
            ask.convo.busy = true;
            let input = ask.input.clone();
            input.update(cx, |s, cx| {
                s.set_value("And now?", window, cx);
                s.focus(window, cx);
            });
            input
        });
        settle(cx);
        seen.lock().unwrap().clear();
        press("ctrl-enter", cx);
        let text = |cx: &mut VisualTestContext| input.read_with(cx, |s, _| s.value().to_string());
        assert_eq!(text(cx), "And now?");
        let sent = |seen: &Seen| {
            let all = seen.lock().unwrap();
            all.iter().any(|c| matches!(c, Command::ChatSend { .. }))
        };
        assert!(!sent(seen));
        page.update(cx, |p, _| {
            p.books.asks.get_mut(&4).unwrap().convo.busy = false
        });
        press("ctrl-enter", cx);
        assert_eq!((text(cx).as_str(), sent(seen)), ("", true));
    });
}

#[test]
fn a_new_incident_offers_its_runbook_only_when_i_want_that() {
    on_books(&[("b.md", BOOK_MD)], |page, _, cx| {
        let heard: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = heard.clone();
        let sub = cx.update(|_, cx| {
            cx.subscribe(page, move |_, ev: &DevopsEvent, _| {
                if let DevopsEvent::Runbook(id) = ev {
                    log.lock().unwrap().push(id.clone());
                }
            })
        });
        for (auto, id, want) in [(false, "Q1", 0), (true, "Q2", 0), (true, "Q1", 1)] {
            page.update(cx, |p, cx| {
                p.set_runbooks(true, auto, cx);
                p.offer_runbook(id.into(), cx);
            });
            settle(cx);
            assert_eq!(heard.lock().unwrap().len(), want, "{auto} {id}");
        }
        drop(sub);
    });
}
