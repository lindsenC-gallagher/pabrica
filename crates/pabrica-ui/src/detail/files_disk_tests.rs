//! What the Files tab does when something else changes the open file.

use gpui::VisualTestContext;

use super::*;

pub(super) struct Tab {
    pub files: Entity<FilesView>,
    dir: tempfile::TempDir,
}

impl Tab {
    fn text(&self, cx: &mut VisualTestContext) -> String {
        self.files.read_with(cx, |f, cx| {
            f.editor.as_ref().unwrap().read(cx).value().to_string()
        })
    }

    fn open(&self, name: &str, cx: &mut VisualTestContext) {
        let path = self.dir.path().join(name);
        self.files
            .update_in(cx, |f, w, cx| f.open_at(path, None, w, cx));
        settle(self, cx);
    }

    /// Types `text` at the start of the open file.
    fn type_at_start(&self, text: &str, cx: &mut VisualTestContext) {
        let editor = self.files.read_with(cx, |f, _| f.editor.clone()).unwrap();
        editor.update_in(cx, |e, w, cx| {
            e.set_selected_range(0..0, cx);
            e.replace(text.to_owned(), w, cx);
        });
        settle(self, cx);
    }

    fn save(&self, cx: &mut VisualTestContext) {
        self.files
            .update_in(cx, |f, w, cx| f.save(&SaveFile, w, cx));
        settle(self, cx);
    }

    /// What the watcher does when it sees a change.
    fn check(&self, cx: &mut VisualTestContext) {
        self.files.update_in(cx, |f, w, cx| f.check_disk(w, cx));
        settle(self, cx);
    }

    /// Closes the question and does what its button does.
    fn choose(
        &self,
        cx: &mut VisualTestContext,
        then: impl FnOnce(&mut FilesView, u64, &mut Window, &mut Context<FilesView>),
    ) {
        self.files.update_in(cx, |f, w, cx| {
            w.close_all_dialogs(cx);
            then(f, f.loads, w, cx);
        });
        settle(self, cx);
    }

    fn dirty(&self, cx: &mut VisualTestContext) -> bool {
        self.files.read_with(cx, |f, _| f.dirty)
    }

    fn note(&self, cx: &mut VisualTestContext) -> String {
        self.files.read_with(cx, |f, _| {
            f.disk_note.clone().or(f.note.clone()).unwrap_or_default()
        })
    }

    fn disk(&self) -> Vec<u8> {
        std::fs::read(self.dir.path().join("a.txt")).unwrap()
    }

    fn put(&self, bytes: impl AsRef<[u8]>) {
        std::fs::write(self.dir.path().join("a.txt"), bytes).unwrap();
    }
}

pub(super) fn settle(tab: &Tab, cx: &mut VisualTestContext) {
    let engine = tab.files.read_with(cx, |f, _| f.engine.clone());
    for _ in 0..8 {
        cx.run_until_parked();
        engine.call_blocking(Command::AgentList).unwrap();
        cx.run_until_parked();
    }
}

fn unsaved(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|_, cx| crate::unsaved::names(cx))
}

fn asks(cx: &mut VisualTestContext) -> bool {
    cx.update(|w, cx| w.has_active_dialog(cx))
}

/// Runs `body` on a Files tab with `a.txt` (holding `text`) open and `b.txt` beside it.
pub(super) fn with_tab(
    text: &'static [u8],
    body: impl FnOnce(Tab, &mut VisualTestContext) + Send + 'static,
) {
    let run = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let mut app = gpui::TestAppContext::single();
            let state = pabrica_core::fixtures::FakeState::sample();
            let id = state.rows[0].id.clone();
            let engine = pabrica_core::fixtures::FakeEngine::start_with(state);
            app.update(|cx| {
                gpui_component::init(cx);
                crate::keymap::bind(cx);
            });
            let mut view = None;
            let (_, cx) = app.add_window_view(|w, cx| {
                let v = cx.new(|cx| FilesView::new(engine, id, cx));
                view = Some(v.clone());
                gpui_component::Root::new(v, w, cx)
            });
            let tab = Tab {
                files: view.unwrap(),
                dir: tempfile::tempdir().unwrap(),
            };
            settle(&tab, cx);
            tab.put(text);
            std::fs::write(tab.dir.path().join("b.txt"), "b\n").unwrap();
            let root = tab.dir.path().to_path_buf();
            tab.files.update(cx, |f, _| f.root = Some(root));
            tab.open("a.txt", cx);
            body(tab, cx);
        })
        .unwrap();
    run.join().unwrap();
}

#[test]
fn a_save_over_a_change_on_disk_writes_nothing_until_i_choose() {
    with_tab(b"one\n", |tab, cx| {
        tab.type_at_start("mine\n", cx);
        tab.put("theirs\n");
        tab.save(cx);
        assert_eq!(tab.disk(), b"theirs\n", "nothing is written");
        assert!(asks(cx));
        tab.choose(cx, |f, loads, w, cx| f.keep_theirs(loads, None, w, cx));
        assert_eq!(tab.text(cx), "theirs\n");
        assert!(!tab.dirty(cx));

        tab.type_at_start("mine\n", cx);
        tab.put("second\n");
        tab.save(cx);
        assert!(asks(cx));
        // It changed again while the question was up: that one is asked about too.
        tab.put("third\n");
        tab.choose(cx, |f, loads, w, cx| {
            f.save_over(loads, Some(b"second\n".to_vec()), None, w, cx)
        });
        assert_eq!(tab.disk(), b"third\n");
        assert!(asks(cx));
        tab.choose(cx, |f, loads, w, cx| {
            f.save_over(loads, Some(b"third\n".to_vec()), None, w, cx)
        });
        assert_eq!(tab.disk(), b"mine\ntheirs\n");
        assert!(!asks(cx) && !tab.dirty(cx));
        // My own save is not taken for someone else's.
        tab.check(cx);
        tab.type_at_start("more\n", cx);
        tab.save(cx);
        assert_eq!(tab.disk(), b"more\nmine\ntheirs\n");
        assert!(!asks(cx));
    });
}

#[test]
fn a_change_on_disk_is_read_again_and_undo_does_not_write_over_it() {
    with_tab(b"one\ntwo\n", |tab, cx| {
        let editor = tab.files.read_with(cx, |f, _| f.editor.clone()).unwrap();
        editor.update_in(cx, |e, w, cx| {
            e.focus(w, cx);
            e.set_cursor_position(lt::Position::new(1, 2), w, cx);
        });
        tab.put("one\ntwo\nthree\n");
        tab.check(cx);
        assert_eq!(tab.text(cx), "one\ntwo\nthree\n");
        assert!(!tab.dirty(cx) && !asks(cx));
        assert!(tab.note(cx).contains("read again"));
        let at = editor.read_with(cx, |e, _| e.cursor_position());
        assert_eq!((at.line, at.character), (1, 2), "the cursor is kept");

        cx.simulate_keystrokes("ctrl-z");
        settle(&tab, cx);
        assert_eq!(tab.text(cx), "one\ntwo\n", "undo is kept");
        assert!(tab.dirty(cx));
        tab.save(cx);
        assert_eq!(tab.disk(), b"one\ntwo\nthree\n", "undo then save asks");
        assert!(asks(cx));
        tab.choose(cx, |f, loads, w, cx| {
            f.save_over(loads, Some(b"one\ntwo\nthree\n".to_vec()), None, w, cx)
        });
        assert_eq!(tab.disk(), b"one\ntwo\n");
        assert!(!asks(cx));

        // Saving with no edits of mine takes the change instead of asking.
        tab.put("theirs\n");
        tab.save(cx);
        assert_eq!(
            (tab.disk(), tab.text(cx)),
            (b"theirs\n".to_vec(), "theirs\n".into())
        );
        assert!(!asks(cx));
    });
}

#[test]
fn undo_and_more_typing_still_asks_also_after_the_tab_closed() {
    with_tab(b"one\n", |tab, cx| {
        let editor = tab.files.read_with(cx, |f, _| f.editor.clone()).unwrap();
        editor.update_in(cx, |e, w, cx| e.focus(w, cx));
        tab.put("one\ntheirs\n");
        tab.check(cx);
        cx.simulate_keystrokes("ctrl-z");
        tab.type_at_start("x", cx);
        assert_eq!(tab.text(cx), "xone\n");
        tab.save(cx);
        assert_eq!(tab.disk(), b"one\ntheirs\n");
        assert!(asks(cx));
        tab.choose(cx, |_, _, _, _| {});
        tab.files.update_in(cx, |f, w, cx| f.close_tab(0, w, cx));
        settle(&tab, cx);
        // Save all, on the way out.
        cx.update(|_, cx| drafts(cx).update(cx, |d, cx| d.save(cx)));
        settle(&tab, cx);
        assert_eq!(tab.disk(), b"one\ntheirs\n");
        tab.open("a.txt", cx);
        tab.save(cx);
        assert_eq!(tab.disk(), b"one\ntheirs\n");
        assert!(asks(cx));
        // My choice is not asked about twice.
        tab.choose(cx, |f, loads, w, cx| {
            f.save_over(loads, Some(b"one\ntheirs\n".to_vec()), None, w, cx)
        });
        assert_eq!(tab.disk(), b"xone\n");
        tab.type_at_start("y", cx);
        tab.save(cx);
        assert_eq!(tab.disk(), b"yxone\n");
        assert!(!asks(cx));
    });
}

#[test]
fn a_file_is_unsaved_until_its_write_succeeds() {
    with_tab(b"one\n", |tab, cx| {
        tab.type_at_start("mine\n", cx);
        let path = tab.dir.path().join("a.txt");
        let lock = |on: bool| {
            let mut p = std::fs::metadata(&path).unwrap().permissions();
            p.set_readonly(on);
            std::fs::set_permissions(&path, p).unwrap();
        };
        lock(true);
        tab.files.update_in(cx, |f, w, cx| {
            f.save(&SaveFile, w, cx);
            assert_eq!(f.unsaved_name().len(), 1, "while it writes");
        });
        settle(&tab, cx);
        assert_eq!(cx.update(|_, cx| crate::unsaved::names(cx)).len(), 1);
        assert!(tab.note(cx).contains("Could not save"));
        lock(false);
        tab.save(cx);
        assert_eq!(tab.disk(), b"mine\none\n");
        assert!(cx.update(|_, cx| crate::unsaved::names(cx)).is_empty());
    });
}

#[test]
fn my_text_can_replace_a_file_that_is_not_utf_8_any_more() {
    with_tab(b"one\n", |tab, cx| {
        for theirs in [&b"\xFF\xFEo\0n\0"[..], b"caf\xE9\n"] {
            tab.type_at_start("mine\n", cx);
            let mine = tab.text(cx);
            tab.put(theirs);
            tab.save(cx);
            assert!(asks(cx));
            tab.choose(cx, |f, loads, w, cx| {
                f.save_over(loads, Some(theirs.to_vec()), None, w, cx)
            });
            assert_eq!(tab.disk(), mine.as_bytes());
            assert!(!tab.dirty(cx));
        }
    });
}

#[test]
fn closing_the_tab_or_the_row_while_a_save_writes_leaves_no_draft() {
    for row in [false, true] {
        with_tab(b"one\n", move |tab, cx| {
            tab.type_at_start("mine\n", cx);
            tab.files.update_in(cx, |f, w, cx| {
                f.save(&SaveFile, w, cx);
                match row {
                    // What the row detail does as it lets go of the tab.
                    true => f.keep_draft(cx),
                    false => f.close_tab(0, w, cx),
                }
            });
            assert_eq!(unsaved(cx).len(), 1, "not written yet");
            settle(&tab, cx);
            assert_eq!(tab.disk(), b"mine\none\n");
            assert!(unsaved(cx).is_empty(), "{:?}", unsaved(cx));
        });
    }
}

/// Row `n` of the sample board on the same folder, with `a.txt` open.
fn other_row(tab: &Tab, n: usize, cx: &mut VisualTestContext) -> Tab {
    let (engine, root) = tab
        .files
        .read_with(cx, |f, _| (f.engine.clone(), f.root.clone()));
    let row = pabrica_core::fixtures::FakeState::sample().rows[n]
        .id
        .clone();
    let files = cx.update(|_, cx| cx.new(|cx| FilesView::new(engine, row, cx)));
    let other = Tab {
        files,
        dir: tempfile::tempdir().unwrap(),
    };
    settle(&other, cx);
    other.files.update(cx, |f, _| f.root = root);
    reopen(tab, &other, cx);
    other
}

fn reopen(folder: &Tab, tab: &Tab, cx: &mut VisualTestContext) {
    let path = folder.dir.path().join("a.txt");
    tab.files
        .update_in(cx, |f, w, cx| f.open_at(path, None, w, cx));
    settle(tab, cx);
}

fn close(tab: &Tab, cx: &mut VisualTestContext) {
    tab.files.update_in(cx, |f, w, cx| f.close_tab(0, w, cx));
    settle(tab, cx);
}

/// The keymap styles, with the editor in each vim mode.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Keys {
    Default,
    VimNormal,
    VimInsert,
}
const KEYS: [Keys; 3] = [Keys::Default, Keys::VimNormal, Keys::VimInsert];

impl Keys {
    /// The editor has the keys, with the cursor at the start.
    fn on(self, tab: &Tab, cx: &mut VisualTestContext) {
        use crate::keymap::{self, KeymapStyle};
        let style = match self {
            Keys::Default => KeymapStyle::Default,
            _ => KeymapStyle::Vim,
        };
        cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
        if self != Keys::Default {
            tab.files.update(cx, |f, cx| f.start_vim(cx));
        }
        edit_at(tab, 0, cx);
        if self == Keys::VimInsert {
            press("i", tab, cx);
        }
    }
}

fn press(keys: &str, tab: &Tab, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(keys);
    settle(tab, cx);
    cx.update(|w, cx| w.draw(cx).clear(cx));
}

#[test]
fn each_row_on_one_folder_gets_its_own_unsaved_text_back() {
    with_tab(b"one\n", |tab, cx| {
        let other = other_row(&tab, 1, cx);
        tab.type_at_start("A\n", cx);
        other.type_at_start("B\n", cx);
        let check = |cx: &mut VisualTestContext| {
            let names = unsaved(cx);
            assert_eq!(names.len(), 2, "{names:?}");
            for t in [&tab, &other] {
                let label = t.files.read_with(cx, |f, _| f.label.clone());
                assert!(label.starts_with('R') && label.contains(' '), "{label}");
                let mine = format!("/a.txt in {label}");
                assert!(names.iter().any(|n| n.ends_with(&mine)), "{names:?}");
            }
        };
        check(cx);
        close(&tab, cx);
        close(&other, cx);
        check(cx);
        // A third row has no edits of its own.
        let third = other_row(&tab, 2, cx);
        assert_eq!(third.text(cx), "one\n");
        reopen(&tab, &tab, cx);
        reopen(&tab, &other, cx);
        assert_eq!(tab.text(cx), "A\none\n");
        assert_eq!(other.text(cx), "B\none\n");
        assert_eq!(unsaved(cx).len(), 2);
    });
}

#[test]
fn a_save_in_one_row_never_drops_the_text_of_another() {
    with_tab(b"one\n", |tab, cx| {
        let other = other_row(&tab, 1, cx);
        tab.type_at_start("A\n", cx);
        other.type_at_start("B\n", cx);
        tab.save(cx);
        // Both are open.
        other.check(cx);
        assert!(other.note(cx).contains("changed on disk"));
        assert_eq!(other.text(cx), "B\none\n");
        // The other one is closed.
        close(&other, cx);
        tab.type_at_start("A2\n", cx);
        tab.save(cx);
        reopen(&tab, &other, cx);
        assert_eq!(other.text(cx), "B\none\n");
        assert!(other.note(cx).contains("changed on disk"));
        other.save(cx);
        assert!(asks(cx));
        assert_eq!(tab.disk(), b"A2\nA\none\n");
        other.choose(cx, |_, _, _, _| {});

        // Save all with both closed: one is written, and the other one says why it is not.
        tab.put("one\n");
        other.choose(cx, |f, loads, w, cx| f.keep_theirs(loads, None, w, cx));
        tab.check(cx);
        tab.type_at_start("A\n", cx);
        other.type_at_start("B\n", cx);
        close(&tab, cx);
        close(&other, cx);
        cx.update(|_, cx| drafts(cx).update(cx, |d, cx| d.save(cx)));
        settle(&tab, cx);
        let (disk, names) = (tab.disk(), unsaved(cx));
        assert!(disk == b"A\none\n" || disk == b"B\none\n");
        assert_eq!(names.len(), 1, "{names:?}");
        assert!(names[0].contains("changed on disk"), "{names:?}");
    });
}

#[cfg(windows)]
#[test]
fn a_save_waits_for_a_program_that_lets_nobody_read_the_file() {
    use std::os::windows::fs::OpenOptionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    std::fs::write(&path, "one").unwrap();
    let base = Base::new(b"one".to_vec());
    let lock = || {
        let mut o = std::fs::OpenOptions::new();
        o.read(true).share_mode(0).open(&path).unwrap()
    };
    let save = || files_disk::save_file(&path, "mine", &base, false);
    let held = lock();
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(100));
            drop(held);
        });
        assert_eq!(save(), Ok(files_disk::Saved::Done));
    });
    std::fs::write(&path, "one").unwrap();
    let held = lock();
    // Locked is not changed: no question.
    save().unwrap_err();
    drop(held);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "one");
}

#[test]
fn two_saves_at_once_never_write_over_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    for _ in 0..50 {
        std::fs::write(&path, "one").unwrap();
        let base = Base::new(b"one".to_vec());
        let start = std::sync::Barrier::new(2);
        let save = |text: &str| {
            start.wait();
            files_disk::save_file(&path, text, &base, false).unwrap()
        };
        let (a, b) = std::thread::scope(|s| {
            let (a, b) = (s.spawn(|| save("a")), s.spawn(|| save("b")));
            (a.join().unwrap(), b.join().unwrap())
        });
        let done = [&a, &b].map(|s| *s == files_disk::Saved::Done);
        assert!(done[0] != done[1], "{a:?} {b:?}");
        let won = if done[0] { "a" } else { "b" };
        assert_eq!(std::fs::read_to_string(&path).unwrap(), won);
    }
}

#[test]
fn the_save_keys_ask_about_another_rows_save_in_every_mode() {
    let all = KEYS.map(|mode| (mode, "ctrl-s"));
    for (mode, keys) in all.into_iter().chain([(Keys::VimNormal, ": w enter")]) {
        with_tab(b"one\n", move |tab, cx| {
            // Its unsaved text comes back from a closed tab first.
            tab.type_at_start("A\n", cx);
            close(&tab, cx);
            reopen(&tab, &tab, cx);
            let other = other_row(&tab, 1, cx);
            other.type_at_start("B\n", cx);
            other.save(cx);
            mode.on(&tab, cx);
            press(keys, &tab, cx);
            assert!(asks(cx), "{mode:?} {keys}");
            let label = tab.files.read_with(cx, |f, _| f.label.clone());
            let said = format!("a.txt in {label} changed on disk");
            assert!(tab.note(cx).starts_with(&said), "{}", tab.note(cx));
            press("escape", &tab, cx);
            assert!(!asks(cx) && tab.dirty(cx), "{mode:?} {keys}");
            assert_eq!(tab.disk(), b"B\none\n");
            press(keys, &tab, cx);
            press("alt-o", &tab, cx);
            assert_eq!(tab.disk(), b"A\none\n", "{mode:?} {keys}");
            assert!(!tab.dirty(cx));
        });
    }
}

#[test]
fn undo_after_a_reload_asks_before_it_drops_the_change_in_every_mode() {
    for mode in KEYS {
        with_tab(b"one\n", move |tab, cx| {
            mode.on(&tab, cx);
            tab.put("theirs\n");
            tab.check(cx);
            assert_eq!(tab.text(cx), "theirs\n");
            let undo = match mode {
                Keys::VimNormal => "u",
                _ => "ctrl-z",
            };
            press(undo, &tab, cx);
            assert_eq!(tab.text(cx), "one\n", "{mode:?}");
            press("ctrl-s", &tab, cx);
            assert!(asks(cx), "{mode:?}");
            press("escape", &tab, cx);
            assert_eq!(tab.disk(), b"theirs\n");
        });
    }
}

/// Another row's unsaved text of `a.txt`, "B" on top, and then the row is closed.
fn closed_row(tab: &Tab, cx: &mut VisualTestContext) -> (EngineHandle, RowId, String) {
    let other = other_row(tab, 1, cx);
    other.type_at_start("B\n", cx);
    close(&other, cx);
    let (engine, id, label) = other.files.read_with(cx, |f, _| {
        (f.engine.clone(), f.row.clone(), f.label.clone())
    });
    engine
        .call_blocking(Command::RowClose { id: id.clone() })
        .unwrap();
    settle(tab, cx);
    (engine, id, label)
}

fn offered(tab: &Tab, cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|w, cx| w.draw(cx).clear(cx));
    let from = tab.files.read_with(cx, |f, cx| f.offer(cx)).map(|o| o.1);
    let bar = cx.debug_bounds("files-unsaved-use").is_some();
    assert_eq!(bar, from.is_some());
    from
}

#[test]
fn the_text_of_a_closed_row_is_only_offered_in_every_mode() {
    for mode in KEYS {
        with_tab(b"one\n", move |tab, cx| {
            let (engine, id, label) = closed_row(&tab, cx);
            mode.on(&tab, cx);
            // The tab was open before the row closed, and shows the disk.
            assert_eq!(offered(&tab, cx).as_ref(), Some(&label), "{mode:?}");
            assert_eq!(tab.text(cx), "one\n");
            assert!(!tab.dirty(cx));
            // Open again, the row gets its own text back.
            let row = |open: bool| match open {
                true => Command::RowReopen { id: id.clone() },
                false => Command::RowClose { id: id.clone() },
            };
            engine.call_blocking(row(true)).unwrap();
            settle(&tab, cx);
            assert_eq!(offered(&tab, cx), None);
            press("alt-u", &tab, cx);
            assert_eq!(tab.text(cx), "one\n", "{mode:?}");
            engine.call_blocking(row(false)).unwrap();
            settle(&tab, cx);

            // Leave it: still kept.
            press("alt-shift-u", &tab, cx);
            assert_eq!(offered(&tab, cx), None);
            assert_eq!(unsaved(cx).len(), 1);
            tab.files.update(cx, |f, _| f.left.clear());

            // Use it: unsaved, and a save asks when this row's file is another one.
            tab.put("mine\n");
            tab.check(cx);
            press("alt-u", &tab, cx);
            assert_eq!(offered(&tab, cx), None);
            assert_eq!(tab.text(cx), "B\none\n", "{mode:?}");
            assert!(tab.dirty(cx));
            press("ctrl-s", &tab, cx);
            assert!(asks(cx), "{mode:?}");
            press("escape", &tab, cx);
            assert_eq!(tab.disk(), b"mine\n");
        });
    }
}

#[test]
fn use_it_never_takes_the_place_of_my_own_edits() {
    for mode in KEYS {
        with_tab(b"one\n", move |tab, cx| {
            tab.type_at_start("A\n", cx);
            let (_, _, label) = closed_row(&tab, cx);
            tab.put("theirs\n");
            tab.check(cx);
            mode.on(&tab, cx);
            press("alt-u", &tab, cx);
            assert_eq!(tab.text(cx), "A\none\n", "{mode:?}");
            assert_eq!(offered(&tab, cx).as_ref(), Some(&label), "still offered");
            press("ctrl-s", &tab, cx);
            assert!(asks(cx), "{mode:?}: the base is still that of my edits");
            assert_eq!(tab.disk(), b"theirs\n");
        });
    }
}

fn undo(mode: Keys) -> &'static str {
    match mode {
        Keys::VimNormal => "u",
        _ => "ctrl-z",
    }
}

/// Use it, and back to the mode under test: a text that opens starts vim in normal mode.
fn use_it(mode: Keys, tab: &Tab, cx: &mut VisualTestContext) {
    press("alt-u", tab, cx);
    if mode == Keys::VimInsert {
        press("i", tab, cx);
    }
}

/// The bar's words while the text of a closed row is in the editor.
fn used(tab: &Tab, cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|w, cx| w.draw(cx).clear(cx));
    let from = tab.files.read_with(cx, |f, cx| f.using(cx)).map(|u| u.1);
    let bar = cx.debug_bounds("files-unsaved-back").is_some();
    assert_eq!(bar, from.is_some());
    from
}

#[test]
fn undo_does_not_go_back_across_use_it_and_put_it_back_keeps_my_edits() {
    for mode in KEYS {
        with_tab(b"one\n", move |tab, cx| {
            let (_, _, label) = closed_row(&tab, cx);
            tab.put("two\n");
            tab.check(cx);
            mode.on(&tab, cx);
            use_it(mode, &tab, cx);
            assert_eq!(used(&tab, cx).as_ref(), Some(&label), "{mode:?}");
            for _ in 0..3 {
                press(undo(mode), &tab, cx);
                assert_eq!(tab.text(cx), "B\none\n", "{mode:?}");
            }
            tab.type_at_start("C\n", cx);
            press("alt-u", &tab, cx);
            assert_eq!(tab.text(cx), "two\n", "{mode:?}: the file on disk");
            assert!(!tab.dirty(cx) && used(&tab, cx).is_none());
            assert_eq!(offered(&tab, cx).as_ref(), Some(&label), "{mode:?}");
            press(undo(mode), &tab, cx);
            assert_eq!(tab.text(cx), "two\n", "{mode:?}");

            // Again, with my edit. A save asks, as the file here is another one.
            press("alt-u", &tab, cx);
            assert_eq!(tab.text(cx), "C\nB\none\n", "{mode:?}");
            press("ctrl-s", &tab, cx);
            assert!(asks(cx), "{mode:?}");
            assert_eq!(unsaved(cx).len(), 1);
            press("alt-o", &tab, cx);
            assert_eq!(tab.disk(), b"C\nB\none\n", "{mode:?}");
            assert_eq!((used(&tab, cx), offered(&tab, cx)), (None, None));
            assert!(unsaved(cx).is_empty(), "{mode:?}");
        });
    }
}

/// The reviewer's five steps: Use it, save, use the file on disk, Undo twice, save.
#[test]
fn undo_after_the_file_on_disk_won_never_saves_over_it_unasked() {
    for mode in KEYS {
        with_tab(b"one\n", move |tab, cx| {
            let (_, _, label) = closed_row(&tab, cx);
            tab.put("two\n");
            tab.check(cx);
            mode.on(&tab, cx);
            use_it(mode, &tab, cx);
            press("ctrl-s", &tab, cx);
            assert!(asks(cx), "{mode:?}");
            press("alt-d", &tab, cx);
            assert_eq!(tab.text(cx), "two\n", "{mode:?}");
            assert_eq!(offered(&tab, cx).as_ref(), Some(&label), "{mode:?}");
            press(undo(mode), &tab, cx);
            press(undo(mode), &tab, cx);
            assert_eq!(tab.text(cx), "B\none\n", "{mode:?}");
            press("ctrl-s", &tab, cx);
            assert!(asks(cx), "{mode:?}: the old text is back");
            assert_eq!(tab.disk(), b"two\n", "{mode:?}");
        });
    }
}

#[test]
fn closing_the_tab_or_opening_another_file_puts_the_text_back() {
    for mode in KEYS {
        for closes in [true, false] {
            with_tab(b"one\n", move |tab, cx| {
                let (_, _, label) = closed_row(&tab, cx);
                mode.on(&tab, cx);
                press("alt-u", &tab, cx);
                tab.type_at_start("C\n", cx);
                let kept =
                    |cx: &mut VisualTestContext| cx.update(|_, cx| drafts(cx).read(cx).lost());
                assert_eq!(kept(cx).len(), 1, "a crash finds it");
                assert_eq!(kept(cx)[0].text, "C\nB\none\n");
                match closes {
                    true => close(&tab, cx),
                    false => tab.open("b.txt", cx),
                }
                assert!(!asks(cx), "{mode:?}: nothing is lost, so no question");
                assert_eq!(unsaved(cx).len(), 1);
                tab.open("a.txt", cx);
                assert_eq!(tab.text(cx), "one\n");
                assert_eq!(offered(&tab, cx).as_ref(), Some(&label), "{mode:?}");
                assert_eq!(kept(cx)[0].text, "C\nB\none\n");
            });
        }
    }
}

/// An overwrite that fails leaves this row's base as it was, so the next save asks again.
#[test]
fn an_overwrite_that_fails_asks_again() {
    with_tab(b"one\n", |tab, cx| {
        tab.type_at_start("A\n", cx);
        tab.put("theirs\n");
        tab.save(cx);
        assert!(asks(cx));
        let path = tab.dir.path().join("a.txt");
        let locked = |on: bool| {
            let mut p = std::fs::metadata(&path).unwrap().permissions();
            p.set_readonly(on);
            std::fs::set_permissions(&path, p).unwrap();
        };
        locked(true);
        press("alt-o", &tab, cx);
        locked(false);
        assert_eq!(tab.disk(), b"theirs\n");
        assert!(tab.dirty(cx) && !asks(cx));
        tab.save(cx);
        assert!(asks(cx), "it is still not the file I started from");
        assert_eq!(tab.disk(), b"theirs\n");
    });
}

#[test]
fn delete_drops_the_text_of_a_closed_row_in_every_mode() {
    for mode in KEYS {
        with_tab(b"one\n", move |tab, cx| {
            closed_row(&tab, cx);
            mode.on(&tab, cx);
            press("alt-shift-d", &tab, cx);
            assert!(asks(cx) && unsaved(cx).len() == 1, "{mode:?}");
            press("enter", &tab, cx);
            press("escape", &tab, cx);
            assert!(offered(&tab, cx).is_some(), "{mode:?}");
            press("alt-shift-d", &tab, cx);
            press("alt-d", &tab, cx);
            assert_eq!(offered(&tab, cx), None);
            assert!(unsaved(cx).is_empty(), "{mode:?}");
            assert_eq!(tab.text(cx), "one\n");
        });
    }
}

#[test]
fn text_from_an_earlier_version_is_only_offered() {
    with_tab(b"one\n", |tab, cx| {
        let old = crate::recovery::Lost {
            kind: "file".into(),
            name: tab.dir.path().join("a.txt").to_string_lossy().into_owned(),
            text: "old\n".into(),
            base: Some("one\n".into()),
        };
        cx.update(|_, cx| drafts(cx).update(cx, |d, cx| d.take_back(old, cx)));
        settle(&tab, cx);
        assert_eq!(offered(&tab, cx).as_deref(), Some("an earlier version"));
        assert_eq!(tab.text(cx), "one\n");
        cx.update(|_, cx| drafts(cx).update(cx, |d, cx| d.save(cx)));
        settle(&tab, cx);
        assert_eq!(tab.disk(), b"one\n", "nor does Save all write it");
        Keys::Default.on(&tab, cx);
        press("alt-u", &tab, cx);
        assert_eq!(tab.text(cx), "old\n");
    });
}

#[test]
fn the_quit_question_copies_or_deletes_text_that_nothing_may_save() {
    for (mode, key) in KEYS.into_iter().flat_map(|m| [(m, "alt-c"), (m, "alt-d")]) {
        with_tab(b"one\n", move |tab, cx| {
            let (_, _, label) = closed_row(&tab, cx);
            mode.on(&tab, cx);
            tab.type_at_start("A\n", cx);
            let left = Rc::new(std::cell::Cell::new(false));
            let go = left.clone();
            cx.update(|w, cx| {
                crate::unsaved::guard(w, cx);
                crate::unsaved::leave(cx, move |_| go.set(true));
            });
            settle(&tab, cx);
            assert!(asks(cx));
            press(key, &tab, cx);
            let copied = cx.read_from_clipboard().and_then(|c| c.text());
            match key {
                "alt-c" => {
                    let copied = copied.unwrap();
                    assert!(
                        copied.contains(&format!("a.txt in {label}:\nB\none\n")),
                        "{copied}"
                    );
                }
                _ => assert_eq!(copied, None),
            }
            // My own edits are asked about next, and can be saved.
            assert!(asks(cx) && !left.get(), "{mode:?} {key}");
            let kept = usize::from(key == "alt-c");
            assert_eq!(
                unsaved(cx).len(),
                1 + kept,
                "copied text waits for the quit"
            );
            if key == "alt-c" {
                press("escape", &tab, cx);
                assert_eq!(unsaved(cx).len(), 2, "{mode:?}: Cancel keeps it");
                let go = left.clone();
                cx.update(|_, cx| crate::unsaved::leave(cx, move |_| go.set(true)));
                settle(&tab, cx);
                press("alt-c", &tab, cx);
            }
            press("alt-s", &tab, cx);
            cx.executor().advance_clock(Duration::from_secs(1));
            settle(&tab, cx);
            assert!(left.get(), "{mode:?} {key}");
            // A restart can fail, so copied text is there until the app has quit.
            assert_eq!(unsaved(cx).len(), kept, "{mode:?} {key}");
            assert_eq!(crate::recovery::at_quit(cx), 0, "{mode:?} {key}");
            cx.update(|_, cx| crate::recovery::keep_again(cx));
            assert_eq!(crate::recovery::at_quit(cx), kept, "{mode:?} {key}");
            assert_eq!(tab.disk(), b"A\none\n");
        });
    }
}

#[test]
fn save_all_leaves_text_whose_folder_is_gone() {
    with_tab(b"one\n", |tab, cx| {
        let sub = tab.dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("c.txt"), "one\n").unwrap();
        tab.open("sub/c.txt", cx);
        tab.type_at_start("A\n", cx);
        close(&tab, cx);
        std::fs::remove_dir_all(&sub).unwrap();
        cx.update(|_, cx| drafts(cx).update(cx, |d, cx| d.save(cx)));
        settle(&tab, cx);
        assert!(!sub.exists() && unsaved(cx).len() == 1);
    });
}

#[test]
fn the_recovery_file_keeps_one_text_for_each_row() {
    let app = gpui::TestAppContext::single();
    app.update(|cx| {
        let path = Path::new("dir/a.txt");
        let draft = |text: &str, label: &str| Draft {
            text: text.into(),
            base: Base::new(b"old".to_vec()),
            refused: None,
            label: label.into(),
            used_by: None,
        };
        let (a, b) = (RowId("row_a".into()), RowId("row_b".into()));
        let d = drafts(cx);
        d.update(cx, |d, cx| {
            d.put(path, &a, draft("A", "R1 First"), cx);
            d.put(path, &b, draft("B", "R2 Second"), cx);
            let lost = d.lost();
            let shown: Vec<_> = lost.iter().map(crate::recovery::shown).collect();
            assert_eq!(shown, ["dir/a.txt in R1 First", "dir/a.txt in R2 Second"]);
            assert_eq!(d.take(path, &a, cx).unwrap().text, "A");
            assert_eq!(d.take(path, &b, cx).unwrap().text, "B");
            // The next start.
            for l in &lost {
                assert!(d.take_back(l.clone(), cx) && !d.take_back(l.clone(), cx));
            }
            assert_eq!(d.lost(), lost);
            let back = d.take(path, &b, cx).unwrap();
            assert_eq!((&*back.text, &*back.label), ("B", "R2 Second"));
            assert!(!back.base.differs("old"));
        });
    });
}

#[test]
fn a_draft_from_another_row_on_the_same_folder_still_asks() {
    with_tab(b"one\n", |tab, cx| {
        let other = other_row(&tab, 1, cx);
        other.type_at_start("X\n", cx);
        close(&other, cx);

        tab.type_at_start("Y\n", cx);
        tab.save(cx);
        assert_eq!(tab.disk(), b"Y\none\n");
        cx.update(|_, cx| drafts(cx).update(cx, |d, cx| d.save(cx)));
        settle(&tab, cx);
        assert_eq!(tab.disk(), b"Y\none\n", "the other row's save is kept");
        assert!(
            unsaved(cx)[0].contains("changed on disk"),
            "{:?}",
            unsaved(cx)
        );
    });
}

#[test]
fn save_all_waits_for_which_version_to_keep() {
    with_tab(b"one\n", |tab, cx| {
        tab.type_at_start("mine\n", cx);
        tab.put("theirs\n");
        let left = Rc::new(std::cell::Cell::new(false));
        let go = left.clone();
        cx.update(|w, cx| crate::unsaved::save_all(Rc::new(move |_| go.set(true)), w, cx));
        settle(&tab, cx);
        cx.executor().advance_clock(Duration::from_secs(5));
        settle(&tab, cx);
        assert!(asks(cx) && !left.get());
        assert!(
            !cx.update(|_, cx| crate::unsaved::asking(cx)),
            "no quit question over the one about the file"
        );
        assert_eq!(tab.disk(), b"theirs\n");
    });
}

#[test]
fn save_all_says_why_a_closed_file_is_still_unsaved() {
    with_tab(b"one\n", |tab, cx| {
        tab.type_at_start("mine\n", cx);
        tab.files.update_in(cx, |f, w, cx| f.close_tab(0, w, cx));
        tab.put("theirs\n");
        cx.update(|_, cx| drafts(cx).update(cx, |d, cx| d.save(cx)));
        settle(&tab, cx);
        let names = unsaved(cx);
        assert!(
            names[0].contains("/a.txt in R")
                && names[0].ends_with(" (changed on disk: open it to choose)"),
            "{names:?}"
        );
    });
}

#[test]
fn a_save_keeps_the_files_links_and_leaves_no_temp_file() {
    with_tab(b"one\n", |tab, cx| {
        let (path, other) = (tab.dir.path().join("a.txt"), tab.dir.path().join("c.txt"));
        std::fs::hard_link(&path, &other).unwrap();
        tab.type_at_start("mine\n", cx);
        tab.save(cx);
        assert_eq!(std::fs::read(&other).unwrap(), b"mine\none\n");
        std::fs::remove_file(&other).unwrap();
        // One name: replaced whole, with no temp file left behind.
        tab.type_at_start("2\n", cx);
        tab.save(cx);
        assert_eq!(tab.disk(), b"2\nmine\none\n");
        assert_eq!(std::fs::read_dir(tab.dir.path()).unwrap().count(), 2);
    });
}

#[cfg(windows)]
#[test]
fn a_save_says_when_another_program_has_the_file_locked() {
    use std::os::windows::fs::OpenOptionsExt as _;
    with_tab(b"one\n", |tab, cx| {
        tab.type_at_start("mine\n", cx);
        let path = tab.dir.path().join("a.txt");
        // Others may read it, and nothing else.
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        tab.save(cx);
        assert_eq!(tab.disk(), b"one\n");
        assert!(tab.note(cx).contains("Could not save"), "{}", tab.note(cx));
        assert_eq!(unsaved(cx).len(), 1);
        assert_eq!(std::fs::read_dir(tab.dir.path()).unwrap().count(), 2);
        drop(lock);
        tab.save(cx);
        assert_eq!(tab.disk(), b"mine\none\n");
        assert!(unsaved(cx).is_empty());
    });
}

#[test]
fn a_file_that_grew_past_the_size_limit_saves_again() {
    with_tab(b"one\n", |tab, cx| {
        tab.type_at_start(&"x".repeat(MAX_BYTES as usize), cx);
        tab.save(cx);
        tab.type_at_start("y", cx);
        tab.save(cx);
        assert!(!tab.dirty(cx), "{}", tab.note(cx));
        assert_eq!(tab.disk()[..2], *b"yx");
        tab.check(cx);
        assert_eq!(tab.note(cx), "");
    });
}

#[test]
fn a_deleted_file_is_made_again_only_when_told_to() {
    with_tab(b"one\n", |tab, cx| {
        let path = tab.dir.path().join("a.txt");
        tab.type_at_start("mine\n", cx);
        std::fs::remove_file(&path).unwrap();
        tab.check(cx);
        assert!(tab.note(cx).contains("deleted on disk. Your unsaved edits"));
        tab.save(cx);
        assert!(!path.exists() && asks(cx));
        tab.choose(cx, |f, loads, w, cx| f.save_over(loads, None, None, w, cx));
        assert_eq!(tab.disk(), b"mine\none\n");

        // With nothing unsaved too.
        std::fs::remove_file(&path).unwrap();
        tab.check(cx);
        assert_eq!(tab.text(cx), "mine\none\n");
        tab.save(cx);
        assert!(!path.exists() && asks(cx));
    });
}

#[test]
fn a_load_and_save_changes_only_the_bytes_i_edited() {
    with_tab(b"\xEF\xBB\xBFone\r\ntwo\nthree", |tab, cx| {
        let editor = tab.files.read_with(cx, |f, _| f.editor.clone()).unwrap();
        editor.update_in(cx, |e, w, cx| {
            let end = e.text().len();
            e.set_selected_range(end..end, cx);
            e.replace("!", w, cx);
        });
        settle(&tab, cx);
        tab.save(cx);
        assert_eq!(tab.disk(), b"\xEF\xBB\xBFone\r\ntwo\nthree!");
        // Only the line endings changed on disk: that counts as a change.
        tab.type_at_start("x", cx);
        tab.put(b"\xEF\xBB\xBFone\ntwo\nthree!");
        tab.save(cx);
        assert!(asks(cx));
    });
    // Latin-1: the editor cannot show it as it is, so it is read only.
    with_tab(b"caf\xE9\n", |tab, cx| {
        assert!(tab.files.read_with(cx, |f, _| f.read_only()));
        assert!(!tab.dirty(cx));
        tab.type_at_start("x", cx);
        tab.save(cx);
        assert_eq!(tab.disk(), b"caf\xE9\n");
    });
}

#[test]
fn leaving_a_file_asks_too_and_a_draft_remembers_what_it_started_from() {
    with_tab(b"one\n", |tab, cx| {
        let b = tab.dir.path().join("b.txt");
        tab.type_at_start("mine\n", cx);
        tab.put("theirs\n");
        // Save, in the question asked when another file opens.
        let next = Some(Then::Open(b.clone(), None));
        tab.files
            .update_in(cx, |f, w, cx| f.write(next.clone(), w, cx));
        settle(&tab, cx);
        assert_eq!(tab.disk(), b"theirs\n");
        assert!(asks(cx), "asked before leaving");
        assert_eq!(tab.text(cx), "mine\none\n");
        tab.choose(cx, |_, _, _, _| {});

        // The tab closes and the file opens again: still my edits, still asked.
        tab.files.update_in(cx, |f, w, cx| f.close_tab(0, w, cx));
        settle(&tab, cx);
        tab.open("a.txt", cx);
        assert_eq!(tab.text(cx), "mine\none\n");
        assert!(tab.dirty(cx));
        assert!(tab.note(cx).contains("changed on disk"));
        tab.save(cx);
        assert_eq!(tab.disk(), b"theirs\n");
        assert!(asks(cx));
        tab.choose(cx, |f, loads, w, cx| {
            f.save_over(loads, Some(b"theirs\n".to_vec()), next, w, cx)
        });
        assert_eq!(tab.disk(), b"mine\none\n");
        assert_eq!(tab.files.read_with(cx, |f, _| f.selected.clone()), Some(b));
    });
}

#[test]
fn colon_q_and_its_key_close_the_file_and_ask_about_unsaved_text() {
    let ask = |mode: Keys| match mode {
        Keys::VimNormal => ": q enter",
        _ => "ctrl-f4",
    };
    let open = |tab: &Tab, cx: &mut VisualTestContext| {
        tab.files.read_with(cx, |f, _| {
            let name = |t: &FileTab| t.path.file_name().unwrap().to_owned();
            f.tabs.iter().map(name).collect::<Vec<_>>()
        })
    };
    for mode in KEYS {
        with_tab(b"one\n", move |tab, cx| {
            tab.files.update(cx, |f, _| f.tabs[0].preview = false);
            tab.open("b.txt", cx);
            mode.on(&tab, cx);
            // Nothing unsaved: the file before it takes the keys.
            press(ask(mode), &tab, cx);
            assert_eq!(open(&tab, cx), ["a.txt"], "{mode:?}");
            assert!(!asks(cx) && cx.update(|w, cx| tab.files.read(cx).editor_keyed(w, cx)));

            tab.type_at_start("mine\n", cx);
            press(ask(mode), &tab, cx);
            assert!(asks(cx), "{mode:?}");
            press("escape", &tab, cx);
            assert_eq!(tab.text(cx), "mine\none\n", "Esc keeps the file open");
            press(ask(mode), &tab, cx);
            press("alt-d", &tab, cx);
            assert!(open(&tab, cx).is_empty() && unsaved(cx).is_empty());
            assert_eq!(tab.disk(), b"one\n");
            let tree = |w: &mut Window, cx: &mut App| tab.files.read(cx).tree_focus.is_focused(w);
            assert!(cx.update(tree), "the tree takes the keys");

            tab.open("a.txt", cx);
            mode.on(&tab, cx);
            tab.type_at_start("mine\n", cx);
            press(ask(mode), &tab, cx);
            press("alt-s", &tab, cx);
            assert!(open(&tab, cx).is_empty() && !asks(cx));
            assert_eq!(tab.disk(), b"mine\none\n", "saved, then closed");
        });
    }
}

#[test]
fn colon_q_bang_drops_wq_saves_and_an_unknown_command_says_so() {
    with_tab(b"one\n", |tab, cx| {
        Keys::VimNormal.on(&tab, cx);
        press(": f o o enter", &tab, cx);
        assert!(tab.note(cx).contains("There is no :foo here"));
        press("x : w q enter", &tab, cx);
        assert_eq!(tab.disk(), b"ne\n");
        assert!(tab.files.read_with(cx, |f, _| f.tabs.is_empty()));
        tab.open("a.txt", cx);
        Keys::VimNormal.on(&tab, cx);
        press("x : q ! enter", &tab, cx);
        assert_eq!(tab.disk(), b"ne\n");
        assert!(tab.files.read_with(cx, |f, _| f.tabs.is_empty()));
        assert!(!asks(cx) && unsaved(cx).is_empty());
    });
}

#[test]
fn the_files_toolbar_shows_its_keys_and_they_work() {
    for mode in KEYS {
        with_tab(b"one\n", move |tab, cx| {
            mode.on(&tab, cx);
            let on = |cx: &mut VisualTestContext| {
                let f = |f: &FilesView, _: &App| (f.outline, f.wrap, f.minimap_on, f.problems);
                tab.files.read_with(cx, f)
            };
            let was = on(cx);
            cx.simulate_accessibility_activation();
            cx.update(|w, cx| w.draw(cx).clear(cx));
            for (id, keys) in [
                ("files-outline", OUTLINE_KEYS),
                ("files-wrap", WRAP_KEYS),
                ("files-map", MINIMAP_KEYS),
            ] {
                assert!(cx.debug_bounds(id).is_some(), "{id}");
                let shown = crate::keymap::display_keys(keys);
                let tree = cx
                    .update(|w, _| w.debug_a11y_tree_json())
                    .unwrap_or_default();
                assert!(tree.contains(&shown), "{shown} is not on {id}");
                press(keys, &tab, cx);
            }
            press(PROBLEMS_KEYS, &tab, cx);
            assert_eq!(on(cx), (!was.0, !was.1, !was.2, !was.3), "{mode:?}");
            assert_eq!(tab.text(cx), "one\n");
            // At the smallest window every button is in view.
            cx.simulate_resize(gpui::size(px(620.0), px(500.0)));
            settle(&tab, cx);
            cx.update(|w, cx| w.draw(cx).clear(cx));
            for id in ["files-outline", "files-wrap", "files-map"] {
                let b = cx.debug_bounds(id).unwrap();
                assert!(
                    b.right() <= px(620.0) && b.left() >= px(260.0),
                    "{id} {b:?}"
                );
            }
        });
    }
}

#[test]
fn a_click_on_a_files_button_works_and_leaves_the_keys_in_the_text() {
    for mode in KEYS {
        with_tab(b"one\n", move |tab, cx| {
            tab.files.update(cx, |f, _| f.tabs[0].preview = false);
            tab.open("b.txt", cx);
            tab.files.update(cx, |f, cx| {
                f.refs = Some(Refs::Found(vec![]));
                cx.notify();
            });
            mode.on(&tab, cx);
            settle(&tab, cx);
            let click = |id: &'static str, cx: &mut VisualTestContext| {
                cx.update(|w, cx| w.draw(cx).clear(cx));
                let had = cx.update(|w, cx| w.focused(cx));
                let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}"));
                cx.simulate_click(at.center(), gpui::Modifiers::default());
                settle(&tab, cx);
                assert_eq!(cx.update(|w, cx| w.focused(cx)), had, "{id} {mode:?}");
            };
            let on = |cx: &mut VisualTestContext| {
                let f = |f: &FilesView, _: &App| (f.outline, f.wrap, f.minimap_on);
                tab.files.read_with(cx, f)
            };
            let was = on(cx);
            for id in ["files-outline", "files-wrap", "files-map"] {
                click(id, cx);
            }
            assert_eq!(on(cx), (!was.0, !was.1, !was.2), "{mode:?}");
            click("refs-close", cx);
            assert!(tab.files.read_with(cx, |f, _| f.refs.is_none()));
            tab.files.update(cx, |f, cx| {
                f.refs = Some(Refs::Loading);
                f.problems = true;
                cx.notify();
            });
            press(REFS_KEYS, &tab, cx);
            assert!(tab.files.read_with(cx, |f, _| f.refs.is_none()), "{mode:?}");
            click("problems-close", cx);
            assert!(!tab.files.read_with(cx, |f, _| f.problems));
            let left = |cx: &mut VisualTestContext| tab.files.read_with(cx, |f, _| f.tabs.len());
            let had = left(cx);
            // The file that is not open: the open one keeps the keys.
            click("file-tab-x-0", cx);
            assert_eq!(left(cx), had - 1);
        });
    }
}

#[test]
fn the_strip_of_files_shows_the_open_one_and_moves_tabs_by_drag_and_key() {
    for mode in KEYS {
        with_tab(b"one\n", move |tab, cx| {
            cx.simulate_resize(gpui::size(px(700.0), px(500.0)));
            for i in 0..12 {
                std::fs::write(tab.dir.path().join(format!("file-{i:02}.txt")), "x\n").unwrap();
                tab.open(&format!("file-{i:02}.txt"), cx);
                tab.files
                    .update(cx, |f, _| f.tabs.last_mut().unwrap().preview = false);
            }
            mode.on(&tab, cx);
            settle(&tab, cx);
            let names = |cx: &mut VisualTestContext| -> Vec<String> {
                let name = |t: &FileTab| t.path.file_stem().unwrap().to_string_lossy().into_owned();
                (tab.files).read_with(cx, |f, _| f.tabs.iter().map(name).collect())
            };
            let seen = |i: usize, cx: &mut VisualTestContext| {
                let strip = tab.files.read_with(cx, |f, _| f.strip.view());
                crate::tab_strip::in_view(format!("file-tab-{i}"), strip, cx)
            };
            let in_text = |cx: &mut VisualTestContext| {
                let e = tab.files.read_with(cx, |f, _| f.editor.clone()).unwrap();
                cx.update(|w, cx| e.focus_handle(cx).is_focused(w))
            };
            let last = names(cx).len() - 1;
            let first = last - 11;
            assert!(seen(last, cx) && !seen(first, cx), "{mode:?}");
            press("ctrl-pagedown", &tab, cx);
            assert!(seen(0, cx) && in_text(cx), "{mode:?}");
            let tree = tab.files.read_with(cx, |f, _| f.tree_focus.clone());
            for id in ["file-tab-1", "file-tab-0", "file-tab-0"] {
                for from_tree in [false, true] {
                    if from_tree {
                        cx.update(|w, cx| w.focus(&tree, cx));
                    }
                    cx.update(|w, cx| w.draw(cx).clear(cx));
                    let at = cx.debug_bounds(id).unwrap().center();
                    cx.simulate_click(at, gpui::Modifiers::default());
                    settle(&tab, cx);
                    assert!(in_text(cx), "{id} {mode:?}");
                }
            }
            let was = names(cx);
            crate::tab_strip::drag("file-tab-0", "file-tab-1", true, cx);
            assert_eq!(names(cx)[..2], [was[1].clone(), was[0].clone()], "{mode:?}");
            press("ctrl-shift-pageup", &tab, cx);
            assert_eq!(names(cx), was, "{mode:?}");
            press("ctrl-shift-pageup ctrl-shift-pagedown", &tab, cx);
            assert_eq!(names(cx)[1], was[0], "{mode:?}");
        });
    }
}

#[test]
fn a_tree_of_5000_rows_builds_the_rows_in_view_and_keeps_the_cursor_there() {
    use crate::keymap::KeymapStyle;
    for style in [KeymapStyle::Vim, KeymapStyle::Default] {
        with_tab(b"one\n", move |tab, cx| {
            cx.update(|_, cx| crate::keymap::apply(&Default::default(), style, cx));
            let rows = |skip: usize| -> Vec<TreeRow> {
                (skip..5000)
                    .map(|i| TreeRow {
                        depth: 0,
                        path: format!("f{i:04}.txt").into(),
                        dir: false,
                        ignored: false,
                    })
                    .collect()
            };
            tab.files.update_in(cx, |f, w, cx| {
                f.set_tree(rows(0));
                w.focus(&f.tree_focus, cx);
                cx.notify();
            });
            let cursor = |cx: &mut VisualTestContext| {
                cx.run_until_parked();
                cx.update(|w, cx| w.draw(cx).clear(cx));
                let at = tab.files.read_with(cx, |f, _| f.tree_cursor);
                let view = tab
                    .files
                    .read_with(cx, |f, _| f.tree_scroll.0.borrow().base_handle.bounds());
                let id: &'static str = format!("file-row-{at}").leak();
                let row = cx
                    .debug_bounds(id)
                    .unwrap_or_else(|| panic!("{id} is not built"));
                assert!(
                    row.top() >= view.top() && row.bottom() <= view.bottom(),
                    "{at} is out of view: {row:?} in {view:?}"
                );
                at
            };
            assert_eq!(cursor(cx), 0);
            assert!(
                cx.debug_bounds("file-row-200").is_none(),
                "built out of view"
            );
            for _ in 0..60 {
                cx.simulate_keystrokes("j");
            }
            assert_eq!(cursor(cx), 60);
            cx.simulate_keystrokes("ctrl-d down k");
            assert_eq!(cursor(cx), 70);
            cx.simulate_keystrokes("shift-g");
            assert_eq!(cursor(cx), 4999, "{style:?}");
            cx.simulate_keystrokes("k ctrl-u");
            assert_eq!(cursor(cx), 4988);
            // Rows above it go: the cursor is on the same file.
            tab.files.update(cx, |f, cx| {
                f.set_tree(rows(4000));
                cx.notify();
            });
            assert_eq!(cursor(cx), 988);
            cx.simulate_keystrokes("g g");
            assert_eq!(cursor(cx), 0, "{style:?}");
            // The two files of the folder itself.
            tab.files.update(cx, |f, cx| f.rebuild_tree(cx));
            settle(&tab, cx);
            assert_eq!(cursor(cx), 0);
            let at = cx.debug_bounds("file-row-1").unwrap().center();
            cx.simulate_click(at, gpui::Modifiers::default());
            settle(&tab, cx);
            assert_eq!(cursor(cx), 1, "a click takes the cursor along");
        });
    }
}

#[test]
fn vim_w_asks_as_well() {
    for keys in [": w enter", ": w q enter"] {
        with_tab(b"one\n", move |tab, cx| {
            tab.files.update(cx, |f, cx| f.start_vim(cx));
            let editor = tab.files.read_with(cx, |f, _| f.editor.clone()).unwrap();
            editor.update_in(cx, |e, w, cx| e.focus(w, cx));
            cx.simulate_keystrokes("x");
            settle(&tab, cx);
            tab.put("theirs\n");
            cx.simulate_keystrokes(keys);
            settle(&tab, cx);
            assert_eq!(tab.disk(), b"theirs\n");
            assert!(asks(cx));
        });
    }
}

#[test]
fn two_saves_at_once_do_not_ask_about_each_other() {
    with_tab(b"one\n", |tab, cx| {
        tab.type_at_start("1\n", cx);
        let editor = tab.files.read_with(cx, |f, _| f.editor.clone()).unwrap();
        tab.files.update_in(cx, |f, w, cx| f.save(&SaveFile, w, cx));
        editor.update_in(cx, |e, w, cx| e.replace("2\n", w, cx));
        tab.save(cx);
        assert_eq!(tab.disk(), b"1\n2\none\n");
        assert!(!asks(cx) && !tab.dirty(cx));
    });
}

#[test]
fn the_watcher_notices_a_change_and_does_not_keep_the_folder() {
    with_tab(b"one\n", |tab, cx| {
        let wait = |want: &str, cx: &mut VisualTestContext| {
            for _ in 0..100 {
                settle(&tab, cx);
                if tab.text(cx) == want || tab.note(cx).contains(want) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            panic!("{want:?} not seen: {:?} {:?}", tab.text(cx), tab.note(cx));
        };
        tab.put("theirs\n");
        wait("theirs\n", cx);
        std::fs::remove_dir_all(tab.dir.path()).unwrap();
        assert!(!tab.dir.path().exists());
        wait("deleted on disk", cx);
    });
}

#[test]
fn the_language_server_gets_the_text_read_again() {
    with_tab(b"one\n", |tab, cx| {
        let (engine, inbox) = EngineHandle::channel();
        let path = tab.dir.path().join("a.txt");
        tab.files.update(cx, |f, _| {
            f.doc = Some(lsp::file_uri(&path).unwrap());
            let client = LspClient::new(engine, f.row.clone(), path, "tsgo".into());
            f.lsp = LspState::Ready(Arc::new(client));
        });
        tab.put("theirs\n");
        tab.check(cx);
        let sent = inbox.requests.try_iter().find_map(|r| match r.command {
            Command::LspChange { version, text, .. } => Some((version, text)),
            _ => None,
        });
        assert_eq!(sent, Some((2, "theirs\n".into())));
    });
}

#[test]
fn quitting_hears_of_unsaved_files_and_drafts_and_can_save_them() {
    with_tab(b"one\n", |tab, cx| {
        let names = |cx: &mut VisualTestContext| cx.update(|_, cx| crate::unsaved::names(cx));
        assert!(names(cx).is_empty());
        tab.type_at_start("mine\n", cx);
        assert_eq!(names(cx).len(), 1);
        assert!(names(cx)[0].contains("/a.txt in R"), "{:?}", names(cx));
        // Kept as a draft, with no file open.
        tab.files.update_in(cx, |f, w, cx| f.close_tab(0, w, cx));
        settle(&tab, cx);
        assert_eq!(names(cx).len(), 1);
        let save = |tab: &Tab, cx: &mut VisualTestContext| {
            cx.update(|_, cx| drafts(cx).update(cx, |d, cx| d.save(cx)));
            settle(tab, cx);
        };
        tab.put("theirs\n");
        save(&tab, cx);
        assert_eq!(tab.disk(), b"theirs\n", "not over another change");
        assert_eq!(names(cx).len(), 1, "so it is still unsaved");
        tab.put("one\n");
        save(&tab, cx);
        assert_eq!(tab.disk(), b"mine\none\n");
        assert!(names(cx).is_empty());
    });
}

#[test]
fn a_draft_comes_back_from_the_recovery_file() {
    let app = gpui::TestAppContext::single();
    app.update(|cx| {
        let d = drafts(cx);
        let old = crate::recovery::Lost {
            kind: "file".into(),
            name: "a.rs".into(),
            text: "mine".into(),
            base: Some("old".into()),
        };
        d.update(cx, |d, cx| {
            assert!(d.take_back(old.clone(), cx) && !d.take_back(old.clone(), cx));
            assert_eq!(d.lost(), [old]);
            // An older pabrica did not say which row it is from, so no row has it as its own.
            let row = RowId("row_a".into());
            assert!(d.take(Path::new("a.rs"), &row, cx).is_none());
            let draft = d.take_key(&(PathBuf::from("a.rs"), None), cx).unwrap();
            // It knows what it started from, so a save asks about another change.
            assert!(!draft.base.differs("old") && draft.base.differs("mine"));
        });
    });
}

/// The editor has the keys, and the cursor is at `at`.
fn edit_at(tab: &Tab, at: usize, cx: &mut VisualTestContext) {
    let editor = tab.files.read_with(cx, |f, _| f.editor.clone()).unwrap();
    editor.update_in(cx, |e, w, cx| {
        e.focus(w, cx);
        e.set_selected_range(at..at, cx);
    });
    cx.update(|w, cx| w.draw(cx).clear(cx));
}

fn cursor(tab: &Tab, cx: &mut VisualTestContext) -> usize {
    tab.files
        .read_with(cx, |f, cx| f.editor.as_ref().unwrap().read(cx).cursor())
}

fn copy(text: &str, cx: &mut VisualTestContext) {
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.into()));
}

#[test]
fn enter_and_paste_use_the_files_own_line_ending() {
    with_tab(b"one\r\n  two\r\n", |tab, cx| {
        edit_at(&tab, 10, cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(tab.text(cx), "one\r\n  two\r\n  \r\n");
        assert_eq!(cursor(&tab, cx), 14, "after the indent");
        // One undo takes it back, as before.
        cx.simulate_keystrokes("ctrl-z");
        assert_eq!(tab.text(cx), "one\r\n  two\r\n");
        assert_eq!(cursor(&tab, cx), 10);
        cx.simulate_keystrokes("ctrl-y");
        assert_eq!(tab.text(cx), "one\r\n  two\r\n  \r\n");
        cx.simulate_keystrokes("ctrl-z");
        copy("x\ny\n", cx);
        edit_at(&tab, 5, cx);
        cx.simulate_keystrokes("ctrl-v");
        assert_eq!(tab.text(cx), "one\r\nx\r\ny\r\n  two\r\n");
        assert_eq!(cursor(&tab, cx), 11);
        // Over everything: the file still has its own ending.
        cx.simulate_keystrokes("ctrl-a ctrl-v");
        assert_eq!(tab.text(cx), "x\r\ny\r\n");
        tab.save(cx);
        assert_eq!(tab.disk(), b"x\r\ny\r\n");
    });
    with_tab(b"one\ntwo\n", |tab, cx| {
        copy("x\r\ny\r\n", cx);
        edit_at(&tab, 4, cx);
        cx.simulate_keystrokes("ctrl-v enter");
        assert_eq!(tab.text(cx), "one\nx\ny\n\ntwo\n");
        assert_eq!(cursor(&tab, cx), 9);
    });
    // Two cursors.
    with_tab(b"a\r\nb\r\n", |tab, cx| {
        edit_at(&tab, 0, cx);
        let editor = tab.files.read_with(cx, |f, _| f.editor.clone()).unwrap();
        editor.update(cx, |e, cx| {
            e.set_selections(vec![(1..1, false), (4..4, false)], cx)
        });
        cx.simulate_keystrokes("enter x");
        assert_eq!(tab.text(cx), "a\r\nx\r\nb\r\nx\r\n");
    });
}

#[test]
fn a_mixed_file_keeps_every_other_line_ending() {
    const MIXED: &str = "a\r\nb\nc\r\nd\r\n";
    with_tab(MIXED.as_bytes(), |tab, cx| {
        edit_at(&tab, 6, cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(tab.text(cx), "a\r\nb\nc\r\n\r\nd\r\n");
        cx.simulate_keystrokes("ctrl-z");
        assert_eq!(tab.text(cx), MIXED);
        // Undo brings the odd line back as it was.
        let editor = tab.files.read_with(cx, |f, _| f.editor.clone()).unwrap();
        editor.update(cx, |e, cx| e.set_selected_range(3..5, cx));
        cx.simulate_keystrokes("delete");
        assert_eq!(tab.text(cx), "a\r\nc\r\nd\r\n");
        cx.simulate_keystrokes("ctrl-z");
        assert_eq!(tab.text(cx), MIXED);
        tab.save(cx);
        // So does a change by another program.
        tab.put("z\r\nb\nc\r\nd\r\n");
        tab.check(cx);
        assert_eq!(tab.text(cx), "z\r\nb\nc\r\nd\r\n");
        edit_at(&tab, 1, cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(tab.text(cx), "z\r\n\r\nb\nc\r\nd\r\n");
    });
}

/// The whole text becomes `new` in one edit, as a formatter does it.
fn rewrite(tab: &Tab, new: &str, cx: &mut VisualTestContext) {
    let editor = tab.files.read_with(cx, |f, _| f.editor.clone()).unwrap();
    cx.update(|window, cx| {
        editor.update(cx, |e, cx| {
            e.set_selected_range(0..e.text().len(), cx);
            e.replace(new.to_owned(), window, cx);
        })
    });
    cx.run_until_parked();
}

#[test]
fn replace_all_keeps_the_line_endings_of_a_mixed_file() {
    const MIXED: &str = "foo\r\nb\nc\r\nfoo\r\nfoo\nfoo\r\n";
    with_tab(MIXED.as_bytes(), |tab, cx| {
        edit_at(&tab, 0, cx);
        let editor = tab.files.read_with(cx, |f, _| f.editor.clone()).unwrap();
        for (with, want) in [
            ("bar", "bar\r\nb\nc\r\nbar\r\nbar\nbar\r\n"),
            // Only the line break that came with the new text is new.
            ("x\ny", "x\r\ny\r\nb\nc\r\nx\r\ny\r\nx\r\ny\nx\r\ny\r\n"),
        ] {
            cx.update(|window, cx| {
                editor.update(cx, |e, cx| {
                    e.set_search_query("foo", false, cx);
                    assert_eq!(e.replace_all_search_matches(with, window, cx), 4);
                })
            });
            cx.run_until_parked();
            assert_eq!(tab.text(cx), want);
            cx.simulate_keystrokes("ctrl-z");
            assert_eq!(tab.text(cx), MIXED, "one undo");
        }
    });
}

#[test]
fn a_rewrite_of_the_whole_text_keeps_the_line_endings_it_can() {
    const MIXED: &str = "a\r\nb\nc\r\nd\ne\r\n";
    with_tab(MIXED.as_bytes(), |tab, cx| {
        edit_at(&tab, 0, cx);
        for (new, want) in [
            // As many lines, a line more, a line less, and one moved.
            (
                "  a\n  b\n  c\n  d\n  e\n",
                "  a\r\n  b\n  c\r\n  d\n  e\r\n",
            ),
            ("a\nb\nnew\n c\nd\ne\n", "a\r\nb\nnew\r\n c\r\nd\ne\r\n"),
            ("a\nc\nd\ne\n", "a\r\nc\r\nd\ne\r\n"),
            ("new\na\nb\nc\nd\n", "new\r\na\r\nb\nc\r\nd\n"),
        ] {
            rewrite(&tab, new, cx);
            assert_eq!(tab.text(cx), want);
            cx.simulate_keystrokes("ctrl-z");
            assert_eq!(tab.text(cx), MIXED, "one undo");
        }
    });
    // The last line break is shared with the old text, and still a Windows one.
    with_tab(b"x\r\ny\r\n", |tab, cx| {
        copy("x\nz\n", cx);
        edit_at(&tab, 0, cx);
        cx.simulate_keystrokes("ctrl-a ctrl-v");
        assert_eq!(tab.text(cx), "x\r\nz\r\n");
        assert_eq!(cursor(&tab, cx), 6);
    });
}

#[test]
fn visual_mode_deletes_letters_and_lines_and_esc_drops_the_selection() {
    with_tab(b"one two\nthree\nfour\n", |tab, cx| {
        Keys::VimNormal.on(&tab, cx);
        press("v l l d", &tab, cx);
        assert_eq!(tab.text(cx), " two\nthree\nfour\n");
        press("j shift-v d", &tab, cx);
        assert_eq!(tab.text(cx), " two\nfour\n");
        press("v l escape x", &tab, cx);
        let after = tab.text(cx);
        assert_eq!(
            after.len(),
            " two\nfour\n".len() - 1,
            "one letter: {after:?}"
        );
    });
    // Without vim the same letters are text.
    with_tab(b"one\n", |tab, cx| {
        Keys::Default.on(&tab, cx);
        cx.simulate_input("vd");
        settle(&tab, cx);
        assert_eq!(tab.text(cx), "vdone\n");
    });
}

#[test]
fn indenting_lines_keeps_their_line_endings() {
    const MIXED: &str = "a\r\nb\nc\r\nd\r\n";
    with_tab(MIXED.as_bytes(), |tab, cx| {
        edit_at(&tab, 0, cx);
        let editor = tab.files.read_with(cx, |f, _| f.editor.clone()).unwrap();
        editor.update(cx, |e, cx| e.set_selected_range(0..6, cx));
        cx.simulate_keystrokes("tab");
        let text = tab.text(cx);
        assert_ne!(text, MIXED);
        assert_eq!(text.replace([' ', '\t'], ""), MIXED);
        cx.simulate_keystrokes("ctrl-z");
        assert_eq!(tab.text(cx), MIXED);
    });
}

#[test]
fn ctrl_w_picks_a_pane_or_closes_the_file_and_deletes_a_word_in_insert_mode() {
    with_tab(b"one two\n", |tab, cx| {
        Keys::VimNormal.on(&tab, cx);
        let in_tree = |cx: &mut VisualTestContext| {
            cx.update(|w, cx| tab.files.read(cx).tree_focus.is_focused(w))
        };
        for keys in ["ctrl-w h", "ctrl-w ctrl-h", "v ctrl-w h"] {
            edit_at(&tab, 0, cx);
            press(keys, &tab, cx);
            assert!(in_tree(cx), "{keys}");
        }
        edit_at(&tab, 0, cx);
        // Esc and a key with no pane cancel, and do nothing else.
        press("escape ctrl-w escape ctrl-w x ctrl-w ctrl-o", &tab, cx);
        assert!(!in_tree(cx) && !tab.dirty(cx));
        press("x u", &tab, cx);
        assert_eq!(tab.text(cx), "one two\n", "vim goes on as before");

        press("w i ctrl-w", &tab, cx);
        assert_eq!(tab.text(cx), "two\n");
        cx.simulate_input("ab");
        press("ctrl-h", &tab, cx);
        assert_eq!(tab.text(cx), "atwo\n");
        assert!(!in_tree(cx));

        press("escape ctrl-w q", &tab, cx);
        assert!(asks(cx), "unsaved text is asked about");
        press("alt-d", &tab, cx);
        assert!(tab.files.read_with(cx, |f, _| f.tabs.is_empty()));
    });
}

#[test]
fn ctrl_h_and_ctrl_l_move_between_the_editor_and_the_tree_outside_insert_mode() {
    for mode in KEYS {
        with_tab(b"one\n", move |tab, cx| {
            mode.on(&tab, cx);
            let in_tree = |cx: &mut VisualTestContext| {
                cx.update(|w, cx| tab.files.read(cx).tree_focus.is_focused(w))
            };
            press("ctrl-h", &tab, cx);
            assert_eq!(in_tree(cx), mode == Keys::VimNormal, "{mode:?}");
            if mode == Keys::VimNormal {
                press("ctrl-l", &tab, cx);
                assert!(cx.update(|w, cx| tab.files.read(cx).editor_keyed(w, cx)));
            }
            assert_eq!(tab.text(cx), "one\n");
        });
    }
}

#[test]
fn a_changed_file_and_a_reference_are_picked_by_key() {
    for mode in KEYS {
        with_tab(b"one\n", move |tab, cx| {
            let b = tab.dir.path().join("b.txt");
            std::fs::write(&b, "two\n").unwrap();
            tab.files.update(cx, |f, cx| {
                f.changes.files.clear();
                f.changes.files.insert(
                    "b.txt".into(),
                    diff::Changed {
                        rel: "b.txt".into(),
                        old_rel: None,
                        status: diff::Status::Modified,
                    },
                );
                cx.notify();
            });
            mode.on(&tab, cx);
            press("ctrl-alt-g", &tab, cx);
            assert!(asks(cx), "{mode:?}: the changed files");
            press("enter", &tab, cx);
            let open = |cx: &mut VisualTestContext| {
                let at = tab.files.read_with(cx, |f, _| f.selected.clone().unwrap());
                at.file_name().unwrap().to_string_lossy().into_owned()
            };
            assert_eq!(open(cx), "b.txt", "{mode:?}");
            tab.files.update(cx, |f, cx| {
                f.refs = Some(Refs::Found(vec![RefHit {
                    path: tab.dir.path().join("a.txt"),
                    at: Default::default(),
                    line: "one".into(),
                }]));
                cx.notify();
            });
            press("alt-shift-r", &tab, cx);
            assert!(asks(cx), "{mode:?}: the references");
            press("enter", &tab, cx);
            assert_eq!(open(cx), "a.txt", "{mode:?}");
        });
    }
}
