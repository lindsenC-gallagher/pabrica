//! What I keep correcting, checked on every page: when it fetches, menus with boxes, model pickers.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{VisualTestContext, px, size};
use pabrica_core::fixtures::{FakeEngine, FakeState};
use pabrica_core::{Command, DevopsView, EngineHandle, Event, Reply, Route};
use serde_json::{Value, json};

use super::answers::STYLES;
use super::{big_stack, open_on, press, settle};
use crate::keymap;
use crate::settings::OPERATION_MODELS;

/// The sample engine with a config it can change, and the text of every command sent to it.
fn with_config(patch: Value) -> (EngineHandle, Arc<Mutex<Vec<String>>>) {
    let mut config = serde_json::to_value(pabrica_config::Config::default()).unwrap();
    pabrica_config::merge_patch(&mut config, &patch);
    let fake = FakeEngine::start_with(FakeState::sample());
    let (handle, inbox) = EngineHandle::channel();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        while let Ok(env) = inbox.requests.recv() {
            log.lock()
                .unwrap()
                .push(serde_json::to_string(&env.command).unwrap());
            let _ = env.reply.send(match env.command {
                Command::ConfigGet => Ok(Reply::Config(config.clone())),
                Command::ConfigPatch { patch } => {
                    pabrica_config::merge_patch(&mut config, &patch);
                    inbox.bus.publish(Event::ConfigChanged);
                    Ok(Reply::Ok)
                }
                other => fake.call_blocking(other),
            });
        }
    });
    (handle, seen)
}

/// Reads that cost a call outside, so only the page that shows them may ask.
const FETCHES: [&str; 12] = [
    "devops.pods",
    "devops.resources",
    "devops.pod_logs",
    "devops.pod",
    "devops.logs",
    "devops.log_groups",
    "devops.trace",
    "devops.aws",
    "devops.canary",
    "metrics.query",
    "logs.s3_list",
    "logs.s3_read",
];

#[test]
fn nothing_is_fetched_for_a_page_that_is_not_open() {
    big_stack(|| {
        // Always due again, so only the page on screen decides.
        let (engine, seen) = with_config(json!({ "devops": { "refresh_secs": 1 } }));
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_on(&mut app, engine);
        let fetched = |cx: &mut VisualTestContext| {
            for _ in 0..4 {
                cx.executor().advance_clock(Duration::from_secs(1));
                settle(cx);
            }
            let mut sent = seen.lock().unwrap();
            let mut out: Vec<&str> = Vec::new();
            for line in sent.drain(..) {
                out.extend(
                    FETCHES
                        .iter()
                        .filter(|f| line.contains(&format!("\"{f}\""))),
                );
            }
            out
        };
        let none: Vec<&str> = Vec::new();
        assert_eq!(fetched(cx), none, "at start, on the board");
        let mut pages = 0;
        for view in [
            DevopsView::Dashboards,
            DevopsView::Logs,
            DevopsView::Aws,
            DevopsView::Kubernetes,
            DevopsView::Pagerduty,
        ] {
            ws.update_in(cx, |w, window, cx| {
                w.go(Route::Devops(Some(view)), window, cx)
            });
            pages += usize::from(!fetched(cx).is_empty());
            for route in [Route::Board, Route::Todo, Route::Settings(None)] {
                ws.update_in(cx, |w, window, cx| w.go(route.clone(), window, cx));
                settle(cx);
                seen.lock().unwrap().clear();
                std::thread::sleep(Duration::from_millis(1100));
                assert_eq!(fetched(cx), none, "{view:?} left for {route:?}");
            }
        }
        assert!(pages > 0, "a page on screen does fetch");
    });
}

/// Picks each choice of the menu behind `button` by key, and gives what `read` says after each.
fn walk_menu(
    button: &'static str,
    choices: usize,
    cx: &mut VisualTestContext,
    read: impl Fn(&mut VisualTestContext) -> String,
) -> Vec<String> {
    let mut out = Vec::new();
    for i in 0..choices {
        let at = cx
            .debug_bounds(button)
            .unwrap_or_else(|| panic!("no {button}"));
        cx.simulate_click(at.center(), Default::default());
        settle(cx);
        for _ in 0..=i {
            press(cx, "down");
        }
        press(cx, "enter");
        cx.executor().advance_clock(Duration::from_millis(200));
        settle(cx);
        out.push(read(cx));
    }
    out
}

#[test]
fn every_model_picker_offers_all_models_and_every_effort() {
    big_stack(|| {
        for style in STYLES {
            let (engine, _) = with_config(json!({}));
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_on(&mut app, engine.clone());
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            // Tall, so every line of the section is on screen.
            cx.simulate_resize(size(px(1400.), px(9000.)));
            let config = |path: &'static str| {
                let engine = engine.clone();
                move |_: &mut VisualTestContext| {
                    let got = engine.call_blocking(Command::ConfigGet).unwrap();
                    let Reply::Config(value) = got else {
                        panic!("no config");
                    };
                    let v = value.pointer(path).cloned().unwrap_or_default();
                    v.as_str().unwrap_or("default").to_owned()
                }
            };
            let models = |mut got: Vec<String>, who: &str| {
                // The role's own model removes the override, so it comes back as "default".
                got.sort();
                let mut all = OPERATION_MODELS.map(str::to_owned).to_vec();
                all.sort();
                let same = got.iter().filter(|m| all.contains(m)).count();
                assert!(
                    same + usize::from(got.contains(&"default".into())) == 4,
                    "{who}: {got:?}"
                );
            };
            let efforts = ["default", "low", "medium", "high", "xhigh", "max"];

            let to = Route::Settings(Some("pipeline".into()));
            ws.update_in(cx, |w, window, cx| w.go(to, window, cx));
            settle(cx);
            let got = walk_menu(
                "pick-agents.models.develop",
                4,
                cx,
                config("/agents/models/develop"),
            );
            models(got, "Develop");
            let got = walk_menu(
                "pick-agents.effort.develop",
                6,
                cx,
                config("/agents/effort/develop"),
            );
            assert_eq!(got, efforts, "Develop");
            let got = walk_menu(
                "op-model-agents.chat_model",
                4,
                cx,
                config("/agents/chat_model"),
            );
            models(got, "Ask Claude in Settings");
            let got = walk_menu(
                "pick-agents.chat_effort",
                6,
                cx,
                config("/agents/chat_effort"),
            );
            assert_eq!(got, efforts, "Ask Claude in Settings");

            ws.update_in(cx, |w, window, cx| {
                w.run_action(&keymap::AskClaude, window, cx)
            });
            settle(cx);
            let chat = ws.read_with(cx, |w, _| w.chat_panel.clone());
            let model = |cx: &mut VisualTestContext| chat.read_with(cx, |c, _| c.model.clone());
            models(walk_menu("chat-model", 4, cx, model), "Ask Claude");
            let effort = |cx: &mut VisualTestContext| {
                let e = chat.read_with(cx, |c, _| c.effort.clone());
                e.unwrap_or_else(|| "default".into())
            };
            let mut got = walk_menu("chat-effort", 6, cx, effort);
            // The menu starts at the level in use, so only the order can differ.
            let mut all = efforts;
            got.sort();
            all.sort();
            assert_eq!(got, all, "Ask Claude");
        }
    });
}

#[test]
fn the_menu_with_a_sites_keys_is_still_open_after_a_tick() {
    big_stack(|| {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (engine, _) = with_config(json!({}));
            let (ws, cx) = open_on(&mut app, engine);
            cx.update(|_, cx| cx.set_global(crate::webview::KeepTabs));
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let url = "https://github.com/acme/app/pull/482";
            ws.update_in(cx, |w, window, cx| w.open_web(url.into(), window, cx));
            settle(cx);
            let ticked = |cx: &mut VisualTestContext| {
                cx.executor().advance_clock(Duration::from_millis(200));
                settle(cx);
                cx.update(|_, cx| {
                    let keys = crate::webview::policy(cx).keys;
                    crate::webview::keys::active_keys(&keys, "github.com").len()
                })
            };
            let button = cx.debug_bounds("web-keys").expect("the button").center();
            cx.simulate_click(button, Default::default());
            settle(cx);
            // The site's own box, then the first key's.
            press(cx, "tab");
            press(cx, "tab");
            let all = ticked(cx);
            for (key, want) in [("space", all - 1), ("enter", all), ("space", all - 1)] {
                press(cx, key);
                assert_eq!(ticked(cx), want, "{key} in {style:?}");
            }
        }
    });
}

#[test]
fn the_runbooks_switch_reaches_the_page_at_once() {
    big_stack(|| {
        let (engine, _) = with_config(json!({}));
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_on(&mut app, engine.clone());
        let on = |cx: &mut VisualTestContext| {
            cx.executor().advance_clock(Duration::from_millis(200));
            settle(cx);
            ws.read_with(cx, |w, cx| w.devops.read(cx).runbooks_on())
        };
        assert!(!on(cx), "off until I turn it on");
        for want in [true, false] {
            let patch = json!({ "features": { "runbooks": want } });
            engine
                .call_blocking(Command::ConfigPatch { patch })
                .unwrap();
            assert_eq!(on(cx), want);
        }
    });
}
