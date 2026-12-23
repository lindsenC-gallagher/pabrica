//! The buttons of a question: each shows its key, and the key works from anywhere in the dialog.

use std::rc::Rc;

use gpui::{
    App, InteractiveElement as _, IntoElement, KeyDownEvent, Keystroke, ParentElement as _,
    RenderOnce, SharedString, Styled as _, Window,
};
use gpui_component::WindowExt as _;
use gpui_component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_component::dialog::AlertDialog;
use gpui_component::h_flex;

type Run = Rc<dyn Fn(&mut Window, &mut App)>;

/// One button: its id, text, key (`y`, `alt-y`) and what it does.
#[derive(Clone)]
pub struct Answer {
    id: SharedString,
    label: SharedString,
    key: &'static str,
    variant: ButtonVariant,
    run: Run,
}

impl Answer {
    pub fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        key: &'static str,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            key,
            variant: ButtonVariant::default(),
            run: Rc::new(run),
        }
    }

    /// Closes the question and does nothing else.
    pub fn cancel(id: impl Into<SharedString>) -> Self {
        Self::new(id, "Cancel", "escape", |window, cx| window.close_dialog(cx))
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

/// A question with one act: Enter does it, Esc closes.
pub fn enter_or_esc(
    alert: AlertDialog,
    yes: &'static str,
    no: &'static str,
    run: impl Fn(&mut Window, &mut App) + 'static,
) -> AlertDialog {
    let (run, click) = {
        let run = Rc::new(run);
        (run.clone(), run)
    };
    let mut keep = Answer::cancel("cancel");
    keep.label = no.into();
    let act = Answer::new("ok", yes, "enter", move |window, cx| {
        click(window, cx);
        window.close_dialog(cx);
    });
    alert
        .footer(Answers(vec![keep, act.danger()]))
        .on_ok(move |_, window, cx| {
            run(window, cx);
            true
        })
}

/// The footer of a question dialog.
#[derive(IntoElement)]
pub struct Answers(pub Vec<Answer>);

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
        let keys: Vec<_> = self.0.iter().map(|a| (a.key, a.run.clone())).collect();
        // They wrap, so a large font or a small window never pushes one out.
        h_flex()
            .track_focus(&focus)
            .w_full()
            .flex_wrap()
            .gap_2()
            .justify_end()
            .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                // Enter and Esc are the dialog's own keys.
                let hit = keys.iter().find(|(key, _)| {
                    !matches!(*key, "enter" | "escape") && pressed(key, &ev.keystroke)
                });
                if let Some((_, run)) = hit {
                    cx.stop_propagation();
                    run(window, cx);
                }
            })
            .children(self.0.into_iter().map(|a| {
                let (id, run) = (a.id, a.run);
                Button::new(id.clone())
                    .debug_selector(move || id.to_string())
                    .label(a.label)
                    .with_variant(a.variant)
                    .child(crate::keymap::key_hint(&shown(a.key)))
                    .on_click(move |_, window, cx| run(window, cx))
            }))
    }
}

fn pressed(key: &'static str, k: &Keystroke) -> bool {
    Keystroke::parse(key).is_ok_and(|want| want.key == k.key && want.modifiers == k.modifiers)
}

/// A lone letter in capitals, as the detail pane's buttons show theirs.
fn shown(key: &str) -> String {
    let s = crate::keymap::display_keys(key);
    if s.len() == 1 { s.to_uppercase() } else { s }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use gpui::{AppContext as _, Context, Render, TestAppContext, VisualTestContext, div};

    struct Page;

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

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

    #[test]
    fn a_question_takes_only_the_keys_it_shows() {
        let mut app = TestAppContext::single();
        let cx = window(&mut app);
        let said = Rc::new(RefCell::new(Vec::new()));
        for (keys, want, open) in [
            ("y", Some("drop"), true),
            ("alt-s", Some("save"), true),
            ("s", None, true),
            ("shift-y", None, true),
            ("escape", None, false),
        ] {
            let answers = {
                let say = |what: &'static str| {
                    let said = said.clone();
                    move |_: &mut Window, _: &mut App| said.borrow_mut().push(what)
                };
                vec![
                    Answer::cancel("a-cancel"),
                    Answer::new("a-drop", "Drop", "y", say("drop")).danger(),
                    Answer::new("a-save", "Save", "alt-s", say("save")).primary(),
                ]
            };
            cx.update(|window, cx| {
                window.open_alert_dialog(cx, move |alert, _, _| {
                    alert.title("Sure?").footer(Answers(answers.clone()))
                })
            });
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
    }

    #[test]
    fn enter_does_the_one_act_once_and_esc_does_not() {
        let mut app = TestAppContext::single();
        let cx = window(&mut app);
        for (keys, times) in [("enter", 1), ("escape", 0)] {
            let ran = Rc::new(RefCell::new(0));
            let count = ran.clone();
            cx.update(|window, cx| {
                window.open_alert_dialog(cx, move |alert, _, _| {
                    let count = count.clone();
                    enter_or_esc(alert, "Delete", "Keep", move |_, _| {
                        *count.borrow_mut() += 1
                    })
                })
            });
            cx.run_until_parked();
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
            assert_eq!(*ran.borrow(), times, "{keys}");
            assert!(!is_open(cx), "{keys}");
        }
    }
}
