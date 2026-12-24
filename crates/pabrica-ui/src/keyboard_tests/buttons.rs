//! Every button shows a key, on every page, pane and dialog, in both key styles.

use std::collections::BTreeMap;

use gpui::{Entity, Focusable as _, VisualTestContext};
use gpui_component::WindowExt as _;
use pabrica_core::fixtures::FakeState;
use pabrica_core::{DevopsView, EntityRef, Route};

use super::{Workspace, big_stack, open_detail, open_with, settle};
use crate::keymap::{self, KeymapStyle};

/// A button on screen: its text, its tooltip and the key chips on it.
#[derive(Debug, Clone)]
struct Seen {
    label: String,
    tip: String,
    keys: Vec<String>,
    /// What it shows is a key that something with the focus answers.
    works: bool,
}

impl Seen {
    /// The key it shows: on a chip, or in its text or tooltip as `Close  Esc` or `Open (Ctrl+O)`.
    fn key(&self) -> Option<String> {
        let texts = [&self.label, &self.tip];
        let written = texts.into_iter().flat_map(|t| t.lines()).find_map(|line| {
            let tail = line.rsplit_once("  ").map(|(_, k)| k);
            let brackets = line
                .split(" (")
                .skip(1)
                .filter_map(|s| Some(s.split_once(')')?.0));
            tail.into_iter().chain(brackets).find(|k| is_keys(k))
        });
        (self.keys.first().cloned()).or_else(|| written.map(str::to_owned))
    }

    /// A button with words on it shows the key there; an icon may leave it to its tooltip.
    fn shows_key(&self) -> bool {
        let icon = self.label.chars().count() <= 2 || self.tip.is_empty();
        let on_it = Seen {
            tip: String::new(),
            ..self.clone()
        };
        if icon {
            self.key().is_some()
        } else {
            on_it.key().is_some()
        }
    }
}

/// `Ctrl+Shift+F`, `Space n m`, `Esc` or `d on the picked day`: starts with a key.
fn is_keys(text: &str) -> bool {
    let first = text.split([' ', ',']).next().unwrap_or("");
    let named = ["Space", "Enter", "Esc", "Tab", "Del"];
    first.chars().count() == 1
        || named.contains(&first)
        || first
            .split('+')
            .next()
            .is_some_and(|m| ["Ctrl", "Alt", "Shift"].contains(&m))
        || first
            .strip_prefix('F')
            .is_some_and(|n| n.parse::<u8>().is_ok())
}

/// `Name("feed-Prs")` as `feed-Prs`, `NamedInteger("chip", 0)` as `chip-0`.
fn element_id(node: &serde_json::Value) -> String {
    let id = node["element_id"].as_str().unwrap_or("");
    let mut parts = id.split('"');
    let kind = parts.next().unwrap_or("");
    let name = parts.next().unwrap_or(id);
    let n = parts.next().unwrap_or("").trim_matches([',', ' ', ')']);
    match kind {
        "NamedInteger(" => format!("{name}-{n}"),
        _ => name.to_owned(),
    }
}

/// `Ctrl+Shift+T`, `M A` or `Alt+E, Alt+R` is bound to an action that what has the focus handles.
fn answered(shown: &str, cx: &mut VisualTestContext) -> bool {
    let first = shown.split(", ").next().unwrap_or(shown);
    let first = first.split_once(" or ").map_or(first, |(k, _)| k);
    // A strip: `[ previous tab, ] next tab`.
    let first = first.split_once(" previous").map_or(first, |(k, _)| k);
    let first = first.to_lowercase().replace("esc", "escape");
    // `parse` wants a static text.
    let keys: Vec<_> = (first.split(' '))
        .map(|k| {
            if k.len() > 1 {
                k.replace('+', "-")
            } else {
                k.into()
            }
        })
        .map_while(|k: String| gpui::Keystroke::parse(k.leak()).ok())
        .collect();
    cx.update(|window, cx| {
        // A terminal takes every other key.
        let typing = window
            .context_stack()
            .iter()
            .any(|c| c.contains("Terminal"));
        if typing && !(keys.first()).is_some_and(|k| crate::terminal::for_app(k, window, cx)) {
            return false;
        }
        let bindings = cx.key_bindings().borrow().all_bindings_for_input(&keys);
        { bindings }
            .iter()
            .any(|b| window.is_action_available(b.action(), cx))
    })
}

/// The buttons drawn now, by element id.
fn buttons(cx: &mut VisualTestContext) -> Vec<(String, Seen)> {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let json = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .unwrap();
    let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
    let nodes = tree["nodes"].as_object().unwrap();
    let text = |n: &serde_json::Value, k: &str| n["aria"][k].as_str().unwrap_or("").to_owned();
    let mut out = Vec::new();
    for n in nodes.values() {
        if text(n, "role") != "Button" {
            continue;
        }
        let mut keys = Vec::new();
        let mut todo = vec![n];
        while let Some(at) = todo.pop() {
            for c in at["children"].as_array().into_iter().flatten() {
                let c = &nodes[c.as_str().unwrap()];
                if element_id(c).starts_with("key-") {
                    keys.push(text(c, "label"));
                }
                todo.push(c);
            }
        }
        let seen = Seen {
            label: text(n, "label"),
            tip: text(n, "description"),
            keys,
            works: false,
        };
        let works = seen.key().is_some_and(|k| answered(&k, cx));
        let seen = Seen { works, ..seen };
        out.push((element_id(n), seen));
    }
    out
}

/// Each button once: without its key when it was ever drawn so, and whether it ever showed one.
#[derive(Default)]
struct Found(BTreeMap<String, (Seen, String, bool)>);

impl Found {
    fn add(&mut self, id: String, b: Seen, at: &str) {
        let (keyed, works) = (b.shows_key(), b.works);
        let e = (self.0.entry(id)).or_insert_with(|| (b.clone(), at.to_owned(), keyed));
        if !keyed && e.0.shows_key() {
            (e.0, e.1) = (b, at.to_owned());
        }
        e.2 |= keyed;
        e.0.works |= works;
    }
}

/// Never my own folder: the week shows only with a rules file, which a build machine lacks.
pub(super) fn own_rules(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.yml"), RULES).unwrap();
    let timesheet = ws.read_with(cx, |w, _| w.timesheet.clone());
    timesheet.update(cx, |p, cx| {
        p.dir = dir.path().to_path_buf();
        p.reload(cx);
    });
    dir
}

const RULES: &str = "version: 1
timezone: Pacific/Auckland
tasks:
  labour: { name: Labour, residual_fill: true }
  holiday: { name: Holiday, is_public_holiday: true }
";

fn walk(style: KeymapStyle) -> Found {
    let mut found = Found::default();
    let state = FakeState::sample();
    let mut app = gpui::TestAppContext::single();
    let (ws, cx) = open_with(&mut app, state.clone());
    cx.update(|_, cx| {
        keymap::apply(&Default::default(), style, cx);
    });
    cx.simulate_accessibility_activation();
    cx.simulate_resize(gpui::size(gpui::px(2400.), gpui::px(1600.)));
    let mut look = |at: &str, cx: &mut VisualTestContext| {
        settle(cx);
        for (id, b) in buttons(cx) {
            found.add(id, b, at);
        }
    };
    // Never my own folder: the week shows only with a rules file, which a build machine lacks.
    let dir = tempfile::tempdir().unwrap();
    let timesheet = ws.read_with(cx, |w, _| w.timesheet.clone());
    timesheet.update(cx, |p, cx| {
        p.dir = dir.path().to_path_buf();
        p.reload(cx);
    });
    ws.update_in(cx, |w, window, cx| w.go(Route::Timesheet, window, cx));
    look("Timesheet, with no rules", cx);
    std::fs::write(dir.path().join("config.yml"), RULES).unwrap();
    timesheet.update(cx, |p, cx| p.reload(cx));
    let go = |ws: &Entity<Workspace>, r: Route, cx: &mut VisualTestContext| {
        ws.update_in(cx, |w, window, cx| w.go(r, window, cx));
        settle(cx);
    };
    for r in [
        Route::Board,
        Route::Todo,
        Route::History,
        Route::Rest,
        Route::Logs,
        Route::Timesheet,
        Route::Prs,
    ] {
        go(&ws, r.clone(), cx);
        look(&format!("{r:?}"), cx);
        cx.simulate_keystrokes("j enter");
        look(&format!("{r:?}, enter"), cx);
    }
    for v in [
        DevopsView::Dashboards,
        DevopsView::Logs,
        DevopsView::Aws,
        DevopsView::Kubernetes,
        DevopsView::Pagerduty,
    ] {
        go(&ws, Route::Devops(Some(v)), cx);
        look(&format!("Devops {v:?}"), cx);
    }
    for s in crate::settings::Section::ALL {
        go(&ws, Route::Settings(Some(s.slug().into())), cx);
        look(&format!("Settings {}", s.slug()), cx);
    }
    go(&ws, Route::Board, cx);
    // With the keys on a card.
    let board = ws.read_with(cx, |w, _| w.board.clone());
    cx.update(|window, cx| window.focus(&board.focus_handle(cx), cx));
    cx.simulate_keystrokes("j k l");
    look("a card", cx);
    let rows = state.rows.iter().map(|r| EntityRef::Row(r.id.clone()));
    let tasks = state.tasks.iter().map(|t| EntityRef::Task(t.id.clone()));
    for e in rows.chain(tasks) {
        open_detail(&ws, e.clone(), cx);
        for i in 0..8 {
            look(&format!("{e:?} tab {i}"), cx);
            cx.simulate_keystrokes("]");
        }
    }
    // A shell and a session, with the keys in the terminal.
    open_detail(&ws, EntityRef::Row("row_feature".into()), cx);
    let pane =
        |cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
    pane(cx).update_in(cx, |p, window, cx| p.open_shell(window, cx));
    look("a shell", cx);
    pane(cx).update(cx, |p, cx| p.close_shell(cx));
    let task = state.tasks.iter().find(|t| t.session.is_some()).unwrap();
    open_detail(&ws, EntityRef::Task(task.id.clone()), cx);
    cx.simulate_keystrokes("ctrl-shift-t");
    look("a session in a terminal", cx);
    pane(cx).update(cx, |p, cx| p.hand_back(cx));
    settle(cx);
    cx.simulate_keystrokes("escape escape");
    let engine = ws.read_with(cx, |w, _| w.engine.clone());
    dialogs(&ws, &state, &mut look, cx);
    // Toasts, the feed and an undo.
    let note = pabrica_core::Command::Notify {
        title: "Ping".into(),
        body: "b".into(),
        target: None,
    };
    engine.call_blocking(note).unwrap();
    cx.update(|_, cx| crate::undo::push("Deleted x", |_| {}, cx));
    look("a toast", cx);
    cx.dispatch_action(keymap::OpenFeed);
    look("the feed", cx);
    cx.simulate_keystrokes("j");
    look("the feed, on an item", cx);
    chat(&ws, &mut look, cx);
    let term = |w: &mut Workspace, window: &mut gpui::Window, cx: &mut gpui::Context<Workspace>| {
        w.open_web("https://github.com/acme/app/pull/482".into(), window, cx)
    };
    ws.update_in(cx, term);
    look("a web tab", cx);
    let item = EntityRef::WorkItem(pabrica_core::fixtures::sample::work_item(1234));
    ws.update_in(cx, |w, window, cx| w.open_preview(item, window, cx));
    look("a preview tab", cx);
    found
}

type Look<'a> = &'a mut dyn FnMut(&str, &mut VisualTestContext);

/// Each question and form, opened over the board.
fn dialogs(ws: &Entity<Workspace>, state: &FakeState, look: Look, cx: &mut VisualTestContext) {
    let shut = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.close_all_dialogs(cx));
        cx.run_until_parked();
    };
    let board = ws.read_with(cx, |w, _| w.board.clone());
    let row = |id: &str| EntityRef::Row(id.into());
    ws.update_in(cx, |w, window, cx| w.go(Route::Board, window, cx));
    settle(cx);
    board.update(cx, |b, cx| b.select_entity(&row("row_feature"), cx));
    for keys in ["n", "t", "d d", "?", "ctrl-k"] {
        cx.update(|window, cx| window.focus(&board.focus_handle(cx), cx));
        cx.simulate_keystrokes(keys);
        look(&format!("Board, {keys}"), cx);
        shut(cx);
    }
    for mine in [true, false] {
        ws.update_in(cx, |w, window, cx| {
            let text = super::super::panels::confirm_text("Merge?", "pr.merge", mine);
            w.confirm("c1".into(), text, !mine, window, cx);
        });
        look(&format!("a question, mine: {mine}"), cx);
        shut(cx);
    }
    for (section, keys) in [("data", "e"), ("data", "i")] {
        ws.update_in(cx, |w, window, cx| {
            w.go(Route::Settings(Some(section.into())), window, cx)
        });
        settle(cx);
        cx.simulate_keystrokes(keys);
        look(&format!("Settings {section}, {keys}"), cx);
        shut(cx);
    }
    let src = "graph LR; a-->b";
    cx.update(|window, cx| crate::lightbox::demo(src, window, cx));
    look("the lightbox", cx);
    shut(cx);
    let _ = state;
}

/// Ask Claude with a draft card, a permission request and an empty chat.
fn chat(ws: &Entity<Workspace>, look: Look, cx: &mut VisualTestContext) {
    ws.update_in(cx, |w, window, cx| w.go(Route::Board, window, cx));
    cx.dispatch_action(keymap::NewChat);
    look("a new chat", cx);
    let pr = EntityRef::Pr(pabrica_core::fixtures::sample::pr(42));
    let detail = serde_json::json!({
        "chat": { "id": "c1", "title": "t", "session": "s",
            "updated_at": "2026-12-23T00:00:00Z", "subject": pr },
        "messages": [{
            "id": "m1", "chat": "c1", "role": "assistant", "text_md": "Draft.",
            "at": "2026-12-23T00:00:00Z",
            "proposals": [{ "id": "p1", "action": { "kind": "reply", "body": "Fixed." }, "state": "proposed" }],
            "tool_calls": [{ "call_id": "t1", "method": "pr.merge", "params": {}, "state": "awaiting_confirm" }],
        }],
    });
    ws.update(cx, |w, cx| {
        w.chat_panel.update(cx, |c, cx| {
            c.convo.load(serde_json::from_value(detail).unwrap());
            cx.notify();
        })
    });
    look("a chat with a draft", cx);
}

/// A button in the code: where it is, the fixed start of its id, and whether a key is near it.
struct Written {
    at: String,
    id: String,
    keyed: bool,
}

/// Each `Button::new`, test code left out.
fn written() -> Vec<Written> {
    fn files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            match e.path() {
                p if p.is_dir() => files(&p, out),
                p => out.push(p),
            }
        }
    }
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut all = Vec::new();
    files(&src, &mut all);
    let mut out = Vec::new();
    for p in all {
        let name = p.strip_prefix(&src).unwrap().display().to_string();
        let name = name.replace('\\', "/");
        if name.contains("test") || name == "demo_window.rs" || !name.ends_with(".rs") {
            continue;
        }
        let text = std::fs::read_to_string(&p).unwrap().replace("\r\n", "\n");
        let code = text.split("#[cfg(test)]\nmod").next().unwrap();
        for (at, _) in code.match_indices("Button::new(") {
            let line = code[..at].matches('\n').count() + 1;
            let button = whole(&code[at..]);
            let id = button.split(['"', '{']).nth(1).unwrap_or("").to_owned();
            out.push(Written {
                at: format!("{name}:{line}"),
                id,
                keyed: names_a_key(button),
            });
        }
    }
    out
}

/// The button and every call on it, up to the end of the expression.
fn whole(code: &str) -> &str {
    let mut depth = 0;
    for (i, c) in code.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' if depth == 0 => return &code[..i],
            ')' | ']' | '}' => depth -= 1,
            ';' | ',' if depth == 0 => return &code[..i],
            _ => {}
        }
    }
    code
}

/// The code puts a key on the button: a chip, or in a text of it.
fn names_a_key(button: &str) -> bool {
    let button = button.split(".dropdown_menu(").next().unwrap();
    let chip = ["key_hint(", "hint(", "chip(", "keys", "_tip("];
    let text = |t: &str| {
        let brackets = t.split(" (").skip(1).filter_map(|s| s.split_once(')'));
        t.rsplit_once("  ").is_some_and(|(_, k)| is_keys(k)) || { brackets }
            .any(|(k, _)| is_keys(k))
    };
    chip.iter().any(|c| button.contains(c)) || button.split('"').skip(1).step_by(2).any(text)
}

/// One of a list of the same buttons, or a box of a form.
const TAB: &str = "a part of a form or list: Tab, then Enter";

/// Buttons whose id is not in the code, by file, and why.
const NO_KEY_IN: &[(&str, &str)] = &[
    ("settings/", "the page says so: J K, L or Tab, and Enter"),
    ("devops/manage.rs", TAB),
    (
        "webview/pane.rs",
        "one maker for the toolbar, whose tooltip has the key in force",
    ),
    (
        "logs/cloud.rs",
        "makers for the source strip and the list of times, by Tab",
    ),
    ("markdown.rs", "the list of links and diagrams has it: G X"),
];

/// Buttons with no key of their own, by the start of the id, and why.
const NO_KEY: &[(&str, &str)] = &[
    ("detail-tab-", "a strip of tabs: [ and ], in each tooltip"),
    ("feed-tab-", "a strip of tabs: [ and ], in each tooltip"),
    (
        "devops-kind-",
        "a strip of tabs: its keys are on a chip at its end",
    ),
    (
        "devops-metrics-",
        "a strip of tabs: its keys are on a chip at its end",
    ),
    ("nr-start", TAB),
    ("nr-repo", TAB),
    ("nt-who", TAB),
    ("devops-env-", "a strip: Alt+E is on a chip at its end"),
    ("devops-region-", "a strip: Alt+R is on a chip at its end"),
    (
        "devops-dash-",
        "a strip of tabs: its keys are on a chip at its end",
    ),
    (
        "devops-book-tab",
        "a strip of tabs: its keys are on a chip at its end",
    ),
    ("rest-env", "a strip: its key is on a chip before it"),
    ("logs-env", "a strip: Alt+E is on a chip at its end"),
    ("logs-src-", "a strip: Alt+N is on a chip at its end"),
    ("logs-mode-", "a strip: Alt+M is on a chip at its end"),
    ("web-back", "its tooltip has the key in force"),
    ("web-forward", "its tooltip has the key in force"),
    ("logs-rule-", TAB),
    ("logs-presets", TAB),
    ("logs-recount", TAB),
    ("logs-cluster-", TAB),
    ("logs-s3-place", TAB),
    ("logs-s3-save", TAB),
    ("rest-secret", TAB),
    ("ts-remove", TAB),
    ("voice-download", TAB),
    ("devops-group-", TAB),
    ("devops-panel-x-", TAB),
    ("close", "drawn by the library on a dialog: Esc"),
    (
        "icon-sort-",
        "drawn by the library on a table heading (later.md)",
    ),
];

/// The page says how to reach every control on it: J K, L or Tab, and Enter.
const NO_KEY_ON: &str = "Settings ";

/// Buttons whose key goes to a listener of their own, which the walk cannot see, and its test.
const LISTENED: &[(&str, &str)] = &[
    ("confirm-", "ask_tests"),
    ("row-close-ok", "ask_tests"),
    ("export-", "settings/transfer_tests"),
    ("import-", "settings/transfer_tests"),
    ("config-import", "settings/transfer_tests"),
    ("nr-kind-", "the_new_row_form_takes_alt_and_a_number"),
    (
        "chat-suggest-",
        "a_number_asks_a_suggestion_in_an_empty_chat",
    ),
    (
        "feed-act-",
        "the_feed_scrolls_to_its_cursor_jumps_runs_buttons_by_number",
    ),
    ("send-reply", "Ctrl+Enter in the box itself"),
];

/// Buttons that show their key only on the row at the cursor: one of them must.
const ON_THE_CURSOR: &[&str] = &["assign-", "ts-day-"];

#[test]
fn every_button_shows_a_key() {
    big_stack(|| {
        let mut wrong = Vec::new();
        for style in [KeymapStyle::Vim, KeymapStyle::Default] {
            let found = walk(style).0;
            // What the walk does not open has to name its key in the code.
            for w in written() {
                let seen = found
                    .keys()
                    .any(|f| !w.id.is_empty() && f.starts_with(&w.id));
                let known = NO_KEY
                    .iter()
                    .any(|(p, _)| w.id.starts_with(p.trim_end_matches('-')))
                    || NO_KEY_IN.iter().any(|(p, _)| w.at.starts_with(p));
                if !(seen || known || w.keyed) {
                    wrong.push(format!("{style:?}: {} at {} names no key", w.id, w.at));
                }
            }
            for p in ON_THE_CURSOR {
                let ever = found.iter().any(|(id, f)| id.starts_with(p) && f.2);
                if !ever {
                    wrong.push(format!("{style:?}: no {p} shows its key at the cursor"));
                }
            }
            for (id, (b, at, _)) in &found {
                // The leader is a menu, which its own tests cover.
                let leader = b.key().is_some_and(|k| k.starts_with("Space "));
                if b.key().is_some() && !b.works && !leader {
                    let heard = LISTENED.iter().any(|(p, _)| id.starts_with(p));
                    if !heard {
                        let key = b.key().unwrap_or_default();
                        wrong.push(format!("{style:?}: nothing answers {key} for {id} on {at}"));
                    }
                }
                let picked = ON_THE_CURSOR.iter().any(|p| id.starts_with(p));
                let known =
                    at.starts_with(NO_KEY_ON) || NO_KEY.iter().any(|(p, _)| id.starts_with(p));
                if !(b.shows_key() || known || picked) {
                    wrong.push(format!(
                        "{style:?}: {id} \"{}\" ({}) on {at}",
                        b.label, b.tip
                    ));
                }
            }
        }
        println!("no key: {NO_KEY_ON}: J K, L or Tab, and Enter, as the page says");
        for (id, why) in NO_KEY.iter().chain(NO_KEY_IN) {
            println!("no key: {id}: {why}");
        }
        assert!(
            wrong.is_empty(),
            "buttons with no key:\n{}",
            wrong.join("\n")
        );
    });
}

/// The id of the element with the keys.
pub(super) fn focused(cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let json = cx.update(|window, _| window.debug_a11y_tree_json())?;
    let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
    Some(element_id(&tree["nodes"][tree["gpui_focus"].as_str()?]))
}

/// Lists and forms rest on Tab, so it must get to their buttons.
#[test]
fn tab_gets_to_the_buttons_of_a_form() {
    big_stack(|| {
        for style in [KeymapStyle::Vim, KeymapStyle::Default] {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, FakeState::sample());
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            cx.simulate_resize(gpui::size(gpui::px(2400.), gpui::px(1600.)));
            ws.update_in(cx, |w, window, cx| w.go(Route::Logs, window, cx));
            settle(cx);
            cx.simulate_keystrokes("alt-c");
            settle(cx);
            let logs = ws.read_with(cx, |w, _| w.logs.clone());
            let mode = |cx: &mut VisualTestContext| logs.read_with(cx, |l, _| l.cloud_mode());
            let before = mode(cx);
            cx.simulate_keystrokes("alt-m");
            assert_ne!(mode(cx), before, "Alt+M in {style:?}");
            // Nothing is pressed on the way: some buttons save a setting.
            cx.simulate_accessibility_activation();
            let mut seen = Vec::new();
            for _ in 0..80 {
                cx.simulate_keystrokes("tab");
                seen.extend(focused(cx));
            }
            for id in ["logs-mode-filter", "logs-mode-insights"] {
                assert!(seen.iter().any(|s| s == id), "{id} in {style:?}: {seen:?}");
            }
        }
    });
}
