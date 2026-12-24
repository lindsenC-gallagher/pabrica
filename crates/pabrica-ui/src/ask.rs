//! The buttons of a question: each shows its key, and the key works from anywhere in the dialog.
//!
//! A question can open while I type, so only a cancel has a plain key (Esc). Every other answer
//! takes Alt and a letter, pressed afresh, and Enter answers nothing. A question that comes up by
//! itself, or when the one above it closes, takes no answer for half a second: the key was
//! meant for the one before.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, InteractiveElement as _, IntoElement, KeyBinding, KeyBindingContextPredicate,
    KeyDownEvent, Modifiers, NoAction, ParentElement as _, Pixels, RenderOnce, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use gpui_component::WindowExt as _;
use gpui_component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_component::dialog::AlertDialog;
use gpui_component::scroll::{Scrollbar, ScrollbarMode};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};

use crate::detail::caret::{TextCursor, on_motions};
use crate::reading_cursor::{self, Move};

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

/// The text of a question: how far it is scrolled, and the character cursor in vim style.
#[derive(Clone, Default)]
pub struct Text {
    scroll: ScrollHandle,
    pub(crate) chars: Rc<RefCell<TextCursor>>,
}

impl Text {
    fn go(&self, by: Move, window: &mut Window, cx: &App) {
        let line = window.line_height();
        if !(self.chars.borrow_mut()).read(by, line, &self.scroll, cx) {
            scroll_text(&self.scroll, by, window);
        }
        window.refresh();
    }
}

/// Puts the answers in `alert`. Enter does nothing: it may be meant for what I was typing.
pub fn answers(alert: AlertDialog, buttons: Vec<Answer>) -> AlertDialog {
    alert
        .footer(Answers(buttons, None, None))
        .on_ok(|_, _, _| false)
}

/// The same, for a question that came up by itself at `opened`, with a text the keys scroll.
pub fn answers_from(
    alert: AlertDialog,
    buttons: Vec<Answer>,
    opened: Instant,
    text: &Text,
) -> AlertDialog {
    alert
        .footer(Answers(buttons, Some(opened), Some(text.clone())))
        .on_ok(|_, _, _| false)
}

/// A text of up to `max` high that scrolls, with a line under it that says when there is more.
/// `draw` makes the text, with `caret::words` for what the character cursor goes over.
pub fn long_text<T: IntoElement>(
    text: &Text,
    max: Pixels,
    cx: &mut App,
    draw: impl FnOnce(&mut App) -> T,
) -> AnyElement {
    text.chars.borrow().begin(cx);
    let drawn = draw(cx);
    text.chars.borrow_mut().end(true, cx);
    let scroll = &text.scroll;
    v_flex()
        .gap_1()
        .child(
            div()
                .relative()
                .child(
                    div()
                        .id("question-text")
                        .max_h(max)
                        .overflow_y_scroll()
                        .track_scroll(scroll)
                        .pr(px(crate::hover_scroll::GUTTER * 2.))
                        .child(drawn),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .child(Scrollbar::vertical(scroll).mode(ScrollbarMode::Always)),
                ),
        )
        .child(MoreBelow(scroll.clone()))
        .into_any_element()
}

/// Says that the text goes on, and with which keys to read it. Empty for a text that fits.
#[derive(IntoElement)]
struct MoreBelow(ScrollHandle);

impl RenderOnce for MoreBelow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // How far the text scrolls is known once it is laid out, which is after this.
        let far = window.use_keyed_state("text-height", cx, |_, _| px(0.));
        let (scroll, seen) = (self.0.clone(), far.clone());
        let look = gpui::canvas(
            move |_, window, cx| {
                let now = scroll.max_offset().y;
                if *seen.read(cx) != now {
                    seen.update(cx, |far, _| *far = now);
                    window.defer(cx, |window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        );
        let far = *far.read(cx);
        let more = self.0.offset().y > px(1.) - far;
        let (id, says) = match more {
            true => ("more-below", "More below."),
            false => ("text-end", "End of the text."),
        };
        div()
            .child(look.absolute().size_0())
            .when(far > px(0.), |d| {
                d.child(
                    h_flex()
                        .debug_selector(move || id.into())
                        .flex_wrap()
                        .gap_2()
                        .text_xs()
                        .when(!more, |d| d.text_color(cx.theme().muted_foreground))
                        .child(says)
                        .child(crate::keymap::key_hint("J / K"))
                        .child(crate::keymap::key_hint("PageDown / PageUp"))
                        .child("scroll"),
                )
            })
    }
}

fn scroll_text(to: &ScrollHandle, by: Move, window: &mut Window) {
    let (view, max) = (to.bounds().size.height, to.max_offset().y);
    let mut at = to.offset();
    at.y = match by {
        Move::Lines(n) => at.y - window.line_height() * n * 2.,
        Move::HalfPages(n) => at.y - view * 0.45 * n,
        Move::Top | Move::To(_) => px(0.),
        Move::Bottom => -max,
    }
    .clamp(-max, px(0.));
    to.set_offset(at);
    window.refresh();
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

/// The keys that scroll the text of a question. They answer nothing, so they need no Alt.
pub fn text_keys() -> impl Iterator<Item = KeyBinding> {
    let c = "QuestionText";
    (reading_cursor::bindings(c).into_iter()).chain(reading_cursor::page_bindings(c))
}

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
struct Answers(Vec<Answer>, Option<Instant>, Option<Text>);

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
        let context = match self.2 {
            Some(_) => "Question QuestionText",
            None => CONTEXT,
        };
        h_flex()
            .key_context(context)
            .track_focus(&focus)
            .when_some(self.2, |el, text| {
                let motion = text.clone();
                let el = on_motions(el, move |m, window, cx| {
                    (motion.chars.borrow_mut()).go(m, &motion.scroll, cx);
                    window.refresh();
                });
                let go = move |by| {
                    let text = text.clone();
                    move |window: &mut Window, cx: &mut App| text.go(by, window, cx)
                };
                let (down, up) = (go(Move::Lines(1.)), go(Move::Lines(-1.)));
                let (half, back) = (go(Move::HalfPages(1.)), go(Move::HalfPages(-1.)));
                let (page, page_up) = (go(Move::HalfPages(2.)), go(Move::HalfPages(-2.)));
                let (top, end) = (go(Move::Top), go(Move::Bottom));
                el.on_action(move |_: &reading_cursor::Down, w, cx| down(w, cx))
                    .on_action(move |_: &reading_cursor::Up, w, cx| up(w, cx))
                    .on_action(move |_: &reading_cursor::HalfPageDown, w, cx| half(w, cx))
                    .on_action(move |_: &reading_cursor::HalfPageUp, w, cx| back(w, cx))
                    .on_action(move |_: &reading_cursor::PageDown, w, cx| page(w, cx))
                    .on_action(move |_: &reading_cursor::PageUp, w, cx| page_up(w, cx))
                    .on_action(move |_: &reading_cursor::Top, w, cx| top(w, cx))
                    .on_action(move |_: &reading_cursor::Bottom, w, cx| end(w, cx))
            })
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
