use std::cell::RefCell;

use super::*;
use gpui::{
    AppContext as _, Context, Keystroke, Render, TestAppContext, VisualTestContext, actions, div,
};

actions!(ask_tests, [Elsewhere]);

struct Page;

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

type Said = Rc<RefCell<Vec<&'static str>>>;

fn window(app: &mut TestAppContext) -> &mut VisualTestContext {
    app.update(gpui_component::init);
    let (_, cx) = app.add_window_view(|window, cx| {
        let page = cx.new(|_| Page);
        gpui_component::Root::new(page, window, cx)
    });
    cx
}

fn is_open(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| window.has_active_dialog(cx))
}

/// Drop is Alt+D and says `what`, save is Alt+S; both close it.
fn ask(what: &'static str, said: &Said, window: &mut Window, cx: &mut App) {
    let said = said.clone();
    window.open_alert_dialog(cx, move |alert, _, _| {
        let say = |what: &'static str| {
            let said = said.clone();
            move |window: &mut Window, cx: &mut App| {
                said.borrow_mut().push(what);
                window.close_dialog(cx);
            }
        };
        let buttons = vec![
            Answer::cancel("a-cancel"),
            Answer::new("a-drop", "Drop", 'd', say(what)).danger(),
            Answer::new("a-save", "Save", 's', say("save")).primary(),
        ];
        answers(alert.title("Sure?"), buttons)
    });
}

fn press(keys: &'static str, is_held: bool, cx: &mut VisualTestContext) {
    let keystroke = Keystroke::parse(keys).unwrap();
    cx.simulate_event(KeyDownEvent {
        keystroke,
        is_held,
        prefer_character_input: false,
    });
    cx.run_until_parked();
}

#[test]
fn a_question_takes_only_alt_and_a_letter_or_esc() {
    let mut app = TestAppContext::single();
    let cx = window(&mut app);
    let elsewhere = Rc::new(RefCell::new(0));
    let count = elsewhere.clone();
    cx.update(|_, cx| {
        // As the app has it: Alt+D goes to DevOps.
        cx.bind_keys([KeyBinding::new("alt-d", Elsewhere, None)]);
        cx.bind_keys(quiet_keys());
        cx.on_action(move |_: &Elsewhere, _| *count.borrow_mut() += 1);
    });
    let said = Said::default();
    let plain = ALT.map(|k| (&k[4..], None, true)).into_iter();
    let rest = [
        ("alt-d", Some("drop"), false),
        ("alt-s", Some("save"), false),
        ("alt-x", None, true),
        ("shift-d", None, true),
        ("ctrl-alt-d", None, true),
        ("enter", None, true),
        ("space", None, true),
        ("escape", None, false),
    ];
    for (keys, want, open) in plain.chain(rest) {
        cx.update(|window, cx| ask("drop", &said, window, cx));
        cx.run_until_parked();
        for id in ["a-cancel", "a-drop", "a-save"] {
            assert!(cx.debug_bounds(id).is_some(), "{id}");
        }
        cx.simulate_keystrokes(keys);
        let got: Vec<_> = said.borrow_mut().drain(..).collect();
        assert_eq!(got, want.into_iter().collect::<Vec<_>>(), "{keys}");
        assert_eq!(is_open(cx), open, "{keys}");
        cx.update(|window, cx| window.close_all_dialogs(cx));
        cx.run_until_parked();
    }
    assert_eq!(*elsewhere.borrow(), 0, "Alt+D left the question");
    cx.simulate_keystrokes("alt-d");
    assert_eq!(*elsewhere.borrow(), 1, "it works again after it");
}

/// The next question can be under the first, or take its place in the same moment.
#[test]
fn a_held_key_answers_nothing_and_the_next_question_needs_its_own_press() {
    let mut app = TestAppContext::single();
    let cx = window(&mut app);
    let said = Said::default();
    let got = || said.borrow().clone();
    // Both in the same moment.
    cx.update(|window, cx| {
        ask("second", &said, window, cx);
        ask("first", &said, window, cx);
    });
    cx.run_until_parked();
    press("alt-d", true, cx);
    assert!(got().is_empty(), "held since before it opened");
    press("alt-d", false, cx);
    assert_eq!(got(), ["first"]);
    press("alt-d", true, cx);
    assert_eq!(got(), ["first"], "still held from the first");
    assert!(is_open(cx));
    press("alt-d", false, cx);
    assert_eq!(got(), ["first", "second"]);
    assert!(!is_open(cx));

    said.borrow_mut().clear();
    cx.update(|window, cx| ask("old", &said, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.close_dialog(cx);
        ask("new", &said, window, cx);
    });
    cx.run_until_parked();
    press("alt-d", true, cx);
    assert!(got().is_empty());
    press("alt-d", false, cx);
    assert_eq!(got(), ["new"]);
}

#[test]
fn one_act_runs_once_on_alt_and_its_letter() {
    let mut app = TestAppContext::single();
    let cx = window(&mut app);
    for (keys, times, open) in [
        ("enter", 0, true),
        ("alt-r", 1, false),
        ("escape", 0, false),
    ] {
        let ran = Rc::new(RefCell::new(0));
        let count = ran.clone();
        cx.update(|window, cx| {
            window.open_alert_dialog(cx, move |alert, _, _| {
                let count = count.clone();
                one_act(alert, "Replace", 'r', "Keep", move |_, _| {
                    *count.borrow_mut() += 1
                })
            })
        });
        cx.run_until_parked();
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        assert_eq!((*ran.borrow(), is_open(cx)), (times, open), "{keys}");
        cx.update(|window, cx| window.close_all_dialogs(cx));
        cx.run_until_parked();
    }
}

fn sources(dir: &std::path::Path, out: &mut Vec<(String, String)>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let path = e.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|x| x == "rs") {
            let name = path.to_string_lossy().replace('\\', "/");
            if !name.ends_with("tests.rs") && !name.contains("_tests/") {
                let text = std::fs::read_to_string(&path).unwrap();
                let code = text.split("\nmod tests {").next().unwrap_or_default();
                out.push((name, code.to_owned()));
            }
        }
    }
}

/// The forms that ask in a dialog of their own, and the plain keys that change nothing there.
const FORMS: [(&str, &[&str]); 2] = [
    ("settings/transfer.rs", &["f", "s"]),
    ("settings/import.rs", &["f", "j", "down", "k", "up"]),
];

/// `Answer` can only take Esc or Alt and a letter, so this checks that every question in the app
/// uses it, adds no Enter of its own, and gives Esc to nothing but the harmless answers here.
#[test]
fn no_question_has_a_plain_key_or_enter_for_a_risky_answer() {
    // Added a question? Run this test, and list its Esc answer here only if that changes nothing.
    // `name` is Cancel on my own merge question.
    const ESC: [&str; 5] = [
        "\"quit-cancel\"",
        "\"recover-later\"",
        "\"recover-copy-later\"",
        "\"agents-finish\"",
        "name",
    ];
    let mut all = Vec::new();
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    sources(&src, &mut all);
    let mut questions = 0;
    for (file, code) in all.iter().filter(|(f, _)| !f.ends_with("/ask.rs")) {
        for (at, _) in code.match_indices("open_alert_dialog(") {
            questions += 1;
            let rest = &code[at..];
            // To the end of the function it is in.
            let ends = ["\n    }\n", "\n}\n"].map(|e| rest.find(e).unwrap_or(rest.len()));
            let body = &rest[..ends[0].min(ends[1])];
            assert!(
                ["ask::answers(", "ask::answers_from(", "ask::one_act("]
                    .iter()
                    .any(|a| body.contains(a)),
                "{file}: a question without ask.rs\n{body}"
            );
            for own in [".on_ok(", ".footer(", ".on_key_down(", ".ok_text("] {
                assert!(!body.contains(own), "{file}: {own} on a question\n{body}");
            }
        }
        for (at, call) in code.match_indices("Answer::no(") {
            let id = code[at + call.len()..]
                .split(',')
                .next()
                .unwrap_or_default();
            assert!(ESC.contains(&id.trim()), "{file}: Esc answers {id}");
        }
    }
    for (file, harmless) in FORMS {
        let (_, code) = (all.iter()).find(|(f, _)| f.ends_with(file)).expect(file);
        assert!(code.contains("crate::ask::alt(ev)") && code.contains("crate::ask::CONTEXT"));
        let plain = code.split("match letter(ev) {").nth(1).expect(file);
        let plain = plain.split("_ => return").next().unwrap_or_default();
        let keys = plain.split('"').skip(1).step_by(2);
        for k in keys {
            assert!(harmless.contains(&k), "{file}: a plain {k}");
        }
    }
    for (file, code) in &all {
        let known = FORMS.iter().any(|(f, _)| file.ends_with(f));
        assert!(
            known || !code.contains("match letter("),
            "{file}: not in FORMS"
        );
    }
    assert!(questions >= 13, "only {questions} found");
}

#[test]
fn the_text_of_a_question_has_the_block_cursor_in_vim_style_only() {
    use crate::keymap::KeymapStyle;
    for style in [KeymapStyle::Vim, KeymapStyle::Default] {
        let mut app = TestAppContext::single();
        let cx = window(&mut app);
        let text = Text::default();
        let shown = text.clone();
        cx.update(|window, cx| {
            crate::keymap::bind(cx);
            crate::keymap::apply(&Default::default(), style, cx);
            let opened = cx.background_executor().now();
            window.open_alert_dialog(cx, move |alert, _, cx| {
                let lines =
                    || (0..40).map(|i| crate::detail::caret::words(format!("line {i} ends")));
                let body = long_text(&shown, px(100.), cx, |_| v_flex().children(lines()));
                let alert = alert.title("Sure?").description(body);
                answers_from(alert, vec![Answer::cancel("a-cancel")], opened, &shown)
            });
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        let press = |keys: &str, cx: &mut VisualTestContext| {
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
            text.chars.borrow().at.clone()
        };
        if style == KeymapStyle::Default {
            assert_eq!(press("j w", cx), None);
            assert!(text.scroll.offset().y < px(0.), "j scrolls as before");
            continue;
        }
        let at = press("j w e", cx).unwrap();
        assert!(at.doc.ends_with("line 1 ends"), "{at:?}");
        assert_eq!(at.at, 10, "the last letter of the third word");
        assert_eq!(text.scroll.offset().y, px(0.));
        let at = press("shift-g", cx).unwrap();
        assert!(at.doc.ends_with("line 39 ends"), "{at:?}");
        assert!(
            text.scroll.offset().y < px(0.),
            "the text follows the cursor"
        );
        assert!(is_open(cx), "the keys answer nothing");
    }
}
