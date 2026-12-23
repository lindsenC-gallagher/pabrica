//! Unsaved text whose folder is gone is read, copied and deleted without quitting.

use gpui::VisualTestContext;
use pabrica_core::fixtures::FakeState;

use super::answers::{STYLES, dialog_open};
use super::{big_stack, open_with, settle};
use crate::detail::files::keep_for_test;
use crate::keymap;

#[test]
fn text_whose_folder_is_gone_is_read_copied_and_deleted_without_quitting() {
    big_stack(|| {
        for style in STYLES {
            let state = FakeState::sample();
            let row = state.rows[0].id.clone();
            let mut app = gpui::TestAppContext::single();
            let (_, cx) = open_with(&mut app, state);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let bar = |cx: &mut VisualTestContext| {
                settle(cx);
                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.debug_bounds("stray-bar").is_some()
            };
            let press = |keys: &str, cx: &mut VisualTestContext| {
                cx.simulate_keystrokes(keys);
                settle(cx);
                cx.update(|window, cx| window.draw(cx).clear(cx));
                settle(cx);
            };
            let copied = |cx: &mut VisualTestContext| {
                cx.read_from_clipboard().and_then(|c| c.text()).unwrap()
            };
            let names = |cx: &mut VisualTestContext| cx.update(|_, cx| crate::unsaved::names(cx));
            let keys = match style {
                keymap::KeymapStyle::Vim => "space U",
                _ => "ctrl-alt-u",
            };
            // The folder is there, so this one can still be saved.
            let here = tempfile::tempdir().unwrap();
            let there = here.path().join("sub");
            std::fs::create_dir(&there).unwrap();
            cx.update(|_, cx| keep_for_test(&here.path().join("kept.txt"), &row, "kept", cx));
            assert!(!bar(cx));
            press(keys, cx);
            assert!(!dialog_open(cx), "{style:?}: nothing to show");

            for name in ["a.txt", "b.txt"] {
                let text = format!("text of {name}\nline two\n");
                cx.update(|_, cx| keep_for_test(&there.join(name), &row, &text, cx));
            }
            assert!(!bar(cx));
            std::fs::remove_dir(&there).unwrap();
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(11));
            assert!(bar(cx), "{style:?}: the bar says so by itself");

            press(keys, cx);
            assert!(dialog_open(cx), "{style:?}");
            assert!(!bar(cx), "it was looked at");
            press("j c", cx);
            assert_eq!(copied(cx), "text of a.txt\nline two\n");
            press("n c", cx);
            assert_eq!(copied(cx), "text of b.txt\nline two\n");
            // Typing changes nothing, and Esc in the question keeps the text.
            press("x d escape", cx);
            assert_eq!(names(cx).len(), 3);
            press("c", cx);
            assert_eq!(copied(cx), "text of b.txt\nline two\n");
            press("d alt-d", cx);
            assert_eq!(names(cx).len(), 2, "only the one on screen went");
            assert!(dialog_open(cx));
            press("c", cx);
            assert_eq!(copied(cx), "text of a.txt\nline two\n");
            press("escape", cx);
            assert!(!dialog_open(cx) && names(cx).len() == 2);
            press(keys, cx);
            press("d alt-d", cx);
            assert!(!dialog_open(cx), "{style:?}: none left");
            assert_eq!(names(cx).len(), 1, "the one with a folder is kept");
        }
    });
}
