//! Unsaved text whose folder is gone is read, copied and deleted without quitting.

use gpui::{AppContext as _, VisualTestContext};
use pabrica_core::fixtures::FakeState;
use pabrica_core::{Command, Reply};

use super::answers::{STYLES, dialog_open};
use super::{big_stack, open_with, settle};
use crate::detail::files::{FilesView, keep_for_test};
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
            press("x delete escape", cx);
            assert_eq!(names(cx).len(), 3);
            press("c", cx);
            assert_eq!(copied(cx), "text of b.txt\nline two\n");
            press("d alt-d", cx);
            assert_eq!(names(cx).len(), 3, "d is half a page down, as elsewhere");
            press("delete alt-d", cx);
            assert_eq!(names(cx).len(), 2, "only the one on screen went");
            assert!(dialog_open(cx));
            press("c", cx);
            assert_eq!(copied(cx), "text of a.txt\nline two\n");
            press("escape", cx);
            assert!(!dialog_open(cx) && names(cx).len() == 2);
            press(keys, cx);
            press("delete alt-d", cx);
            assert!(!dialog_open(cx), "{style:?}: none left");
            assert_eq!(names(cx).len(), 1, "the one with a folder is kept");
        }
    });
}

#[test]
fn half_a_page_in_unsaved_text_is_half_of_what_shows() {
    big_stack(|| {
        for style in STYLES {
            let state = FakeState::sample();
            let row = state.rows[0].id.clone();
            let mut app = gpui::TestAppContext::single();
            let (_, cx) = open_with(&mut app, state);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let text: String = (0..300).map(|i| format!("line {i}\n")).collect();
            let gone = std::path::Path::new("gone-for-a-test/a.txt");
            cx.update(|_, cx| keep_for_test(gone, &row, &text, cx));
            cx.dispatch_action(keymap::ShowUnsaved);
            settle(cx);

            let mut line = |keys: &str| {
                cx.simulate_keystrokes(keys);
                settle(cx);
                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.update(|_, cx| crate::stray::line_and_page(cx))
            };
            let (top, page) = line("g g");
            assert_eq!(top, 0);
            for (down, up) in [("d", "u"), ("ctrl-d", "ctrl-u")] {
                let (at, _) = line(down);
                assert!(
                    at.abs_diff(page / 2) <= 1,
                    "{style:?}: {down} {at} of {page}"
                );
                assert_eq!(line(up).0, 0, "{style:?}: {up}");
            }
            assert!(line("ctrl-f").0.abs_diff(page) <= 1, "{style:?}");
            assert_eq!(line("ctrl-b").0, 0, "{style:?}");
            assert_eq!(line("shift-g").0, 300, "{style:?}");
        }
    });
}

/// The engine keeps a folder with one of these files, so it has to hear of each of them.
#[test]
fn the_engine_hears_of_every_file_with_unsaved_text() {
    big_stack(|| {
        let mut state = FakeState::sample();
        let row = state.rows[0].id.clone();
        state.rows.truncate(1);
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, state);
        let told = |cx: &mut VisualTestContext| {
            settle(cx);
            let engine = ws.read_with(cx, |w, _| w.engine.clone());
            match engine.call_blocking(Command::AppScreen).unwrap() {
                Reply::Screen(s) => s.unsaved_files,
                other => panic!("{other:?}"),
            }
        };
        let dir = tempfile::tempdir().unwrap();
        let file = |n: &str| dir.path().join(n);
        assert!(told(cx).is_empty());
        // From a Files tab that closed, also when the text cannot be saved any more.
        cx.update(|_, cx| keep_for_test(&file("a.txt"), &row, "a", cx));
        cx.update(|_, cx| keep_for_test(&file("gone/b.txt"), &row, "b", cx));
        assert_eq!(told(cx), [file("a.txt"), file("gone/b.txt")]);
        // Open in a Files tab.
        std::fs::write(file("c.txt"), "c\n").unwrap();
        let engine = ws.read_with(cx, |w, _| w.engine.clone());
        let files = cx.update(|_, cx| cx.new(|cx| FilesView::new(engine, row, cx)));
        settle(cx);
        files.update_in(cx, |f, w, cx| f.open_for_test(dir.path(), "c.txt", w, cx));
        settle(cx);
        assert_eq!(told(cx).len(), 2, "nothing typed in it yet");
        files.update_in(cx, |f, w, cx| f.type_for_test("x", w, cx));
        assert_eq!(told(cx).last(), Some(&file("gone/b.txt")));
        assert!(told(cx).contains(&file("c.txt")));
    });
}
