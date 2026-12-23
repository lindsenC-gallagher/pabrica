//! The buttons of a question: each shows its key, and the key works from anywhere in the dialog.
//!
//! A question can open while I type, so only a cancel has a plain key (Esc). Every other answer
//! takes Alt and a letter, pressed afresh, and Enter answers nothing. A question that comes up by
//! itself, or when the one above it closes, takes no answer for half a second: the key was
//! meant for the one before.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    App, InteractiveElement as _, IntoElement, KeyBinding, KeyBindingContextPredicate,
    KeyDownEvent, Modifiers, NoAction, ParentElement as _, RenderOnce, SharedString, Styled as _,
    Window,
};
use gpui_component::WindowExt as _;
use gpui_component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_component::dialog::AlertDialog;
use gpui_component::h_flex;

type Run = Rc<dyn Fn(&mut Window, &mut App)>;

const SETTLE: Duration = Duration::from_millis(500);

/// A question on top since `since` takes no answer yet.
pub fn too_early(since: Instant, cx: &App) -> bool {
    cx.background_executor().now().duration_since(since) < SETTLE
}

/// The only two kinds of key an answer can have.
#[derive(Clone, Copy, PartialEq)]
enum Key {
    Esc,
    Alt(char),
}

/// One button: its id, text, key and what it does.
#[derive(Clone)]
pub struct Answer {
    id: SharedString,
    label: SharedString,
    key: Key,
    variant: ButtonVariant,
    run: Run,
}

impl Answer {
    /// Answered by Alt and `letter`.
    pub fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        letter: char,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self::with(id.into(), label.into(), Key::Alt(letter), run)
    }

    /// Answered by Esc, so it must change nothing.
    pub fn no(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self::with(id.into(), label.into(), Key::Esc, run)
    }

    fn with(
        id: SharedString,
        label: SharedString,
        key: Key,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id,
            label,
            key,
            variant: ButtonVariant::default(),
            run: Rc::new(run),
        }
    }

    /// Closes the question and does nothing else.
    pub fn cancel(id: impl Into<SharedString>) -> Self {
        Self::no(id, "Cancel", |window, cx| window.close_dialog(cx))
    }

    pub fn primary(mut self) -> Self {
        self.variant = ButtonVariant::Primary;
        self
    }

    pub fn danger(mut self) -> Self {
        self.variant = ButtonVariant::Danger;
        self
    }
}

/// Puts the answers in `alert`. Enter does nothing: it may be meant for what I was typing.
pub fn answers(alert: AlertDialog, buttons: Vec<Answer>) -> AlertDialog {
    answers_from(alert, buttons, None)
}

/// The same, for a question that came up by itself at `opened`.
pub fn answers_from(
    alert: AlertDialog,
    buttons: Vec<Answer>,
    opened: Option<Instant>,
) -> AlertDialog {
    alert
        .footer(Answers(buttons, opened))
        .on_ok(|_, _, _| false)
}

/// A question with one act, on Alt and `letter`. Esc closes it.
pub fn one_act(
    alert: AlertDialog,
    yes: &'static str,
    letter: char,
    no: &'static str,
    run: impl Fn(&mut Window, &mut App) + 'static,
) -> AlertDialog {
    let act = Answer::new("ok", yes, letter, move |window, cx| {
        window.close_dialog(cx);
        run(window, cx);
    });
    let keep = Answer::no("cancel", no, |window, cx| window.close_dialog(cx));
    answers(alert, vec![keep, act.danger()])
}

/// Asks before an act that closes the Claude session I have; `asked` is from `nav::closes_mine`.
pub fn closes_mine(
    asked: (String, String),
    window: &mut Window,
    cx: &mut App,
    run: impl Fn(&mut Window, &mut App) + 'static,
) {
    let run = Rc::new(run);
    window.open_alert_dialog(cx, move |alert, _, _| {
        let run = run.clone();
        let alert = alert.title(asked.0.clone()).description(asked.1.clone());
        one_act(alert, "Close it", 'y', "Cancel", move |w, cx| run(w, cx))
    });
}

/// The key context of a question, for a form that asks one in its own dialog.
pub const CONTEXT: &str = "Question";
const ALT: [&str; 26] = [
    "alt-a", "alt-b", "alt-c", "alt-d", "alt-e", "alt-f", "alt-g", "alt-h", "alt-i", "alt-j",
    "alt-k", "alt-l", "alt-m", "alt-n", "alt-o", "alt-p", "alt-q", "alt-r", "alt-s", "alt-t",
    "alt-u", "alt-v", "alt-w", "alt-x", "alt-y", "alt-z",
];

/// Turns off the app's Alt keys while a question has the keys: Alt+D would open DevOps before the
/// answer heard it. Must be bound last, as the later of two bindings wins.
pub fn quiet_keys() -> impl Iterator<Item = KeyBinding> {
    ALT.into_iter()
        .map(|k| KeyBinding::new(k, NoAction {}, Some(CONTEXT)))
}

/// Only these: the library's popovers turn off Enter and Space the same way.
pub fn is_quiet_key(b: &KeyBinding) -> bool {
    let ours = KeyBindingContextPredicate::Identifier(CONTEXT.into());
    b.action().as_any().is::<NoAction>() && b.predicate().is_some_and(|p| *p == ours)
}

/// The key pressed with Alt alone. A key held since before the question opened is not an answer.
pub fn alt(ev: &KeyDownEvent) -> Option<&str> {
    let fresh = !ev.is_held && ev.keystroke.modifiers == Modifiers::alt();
    fresh.then_some(ev.keystroke.key.as_str())
}

/// The footer of a question dialog.
#[derive(IntoElement)]
struct Answers(Vec<Answer>, Option<Instant>);

/// If the question has the keys, and since when, if another one had them before.
#[derive(Default)]
struct Top {
    now: bool,
    before: bool,
    since: Option<Instant>,
}

impl RenderOnce for Answers {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // The dialog focuses itself as it opens; its keys only reach the buttons from inside them.
        let focus = window.use_keyed_state("answers", cx, |window, cx| {
            let focus = cx.focus_handle();
            let to = focus.clone();
            window.defer(cx, move |window, cx| window.focus(&to, cx));
            focus
        });
        let focus = focus.read(cx).clone();
        // The question above this one closed, or I clicked on the text: the dialog has the keys.
        if focus.within_focused(window, cx) && !focus.contains_focused(window, cx) {
            let to = focus.clone();
            window.defer(cx, move |window, cx| window.focus(&to, cx));
        }
        let top = window.use_keyed_state("on-top", cx, |_, _| Top::default());
        let has_keys = focus.contains_focused(window, cx);
        let clock = cx.background_executor().now();
        top.update(cx, |t, _| {
            if has_keys && !t.now && t.before {
                t.since = Some(clock);
            }
            t.now = has_keys;
            t.before |= has_keys;
        });
        let opened = self.1;
        let early = Rc::new(move |cx: &App| {
            let since = [opened, top.read(cx).since];
            since.into_iter().flatten().any(|at| too_early(at, cx))
        });
        let on_key = early.clone();
        let keys: Vec<_> = self.0.iter().map(|a| (a.key, a.run.clone())).collect();
        // They wrap, so a large font or a small window never pushes one out.
        h_flex()
            .key_context(CONTEXT)
            .track_focus(&focus)
            .w_full()
            .flex_wrap()
            .gap_2()
            .justify_end()
            .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                let Some(letter) = alt(ev) else {
                    return;
                };
                let hit = (keys.iter())
                    .find(|(key, _)| matches!(key, Key::Alt(c) if letter == c.to_string()));
                if let Some((_, run)) = hit {
                    cx.stop_propagation();
                    if !on_key(cx) {
                        run(window, cx);
                    }
                }
            })
            .children(self.0.into_iter().map(|a| {
                let (id, run, early) = (a.id, a.run, early.clone());
                Button::new(id.clone())
                    .debug_selector(move || id.to_string())
                    .label(a.label)
                    .with_variant(a.variant)
                    .child(crate::keymap::key_hint(&shown(a.key)))
                    .on_click(move |_, window, cx| {
                        if !early(cx) {
                            run(window, cx)
                        }
                    })
            }))
    }
}

fn shown(key: Key) -> String {
    match key {
        Key::Esc => "Esc".to_owned(),
        Key::Alt(c) => format!("Alt+{}", c.to_ascii_uppercase()),
    }
}

#[cfg(test)]
#[path = "ask_tests.rs"]
mod tests;
