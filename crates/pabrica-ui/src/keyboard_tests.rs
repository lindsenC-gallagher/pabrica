//! The app driven by keys alone, in vim style: every place must be reachable and leavable.

use gpui::{AppContext as _, Entity, Focusable as _, VisualTestContext};
use gpui_component::WindowExt as _;
use pabrica_core::fixtures::{FakeEngine, FakeState};

use super::Workspace;
use crate::keymap::{self, KeymapStyle};

/// A whole window on the sample state, with the vim keymap in force.
fn open(app: &mut gpui::TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let engine = FakeEngine::start_with(FakeState::sample());
    app.update(|cx| {
        gpui_component::init(cx);
        keymap::bind(cx);
    });
    let mut ws = None;
    let (_, cx) = app.add_window_view(|window, cx| {
        let w = cx.new(|cx| Workspace::new(engine, window, cx));
        ws = Some(w.clone());
        gpui_component::Root::new(w, window, cx)
    });
    cx.update(|_, cx| {
        keymap::apply(&Default::default(), KeymapStyle::Vim, cx);
    });
    settle(cx);
    (ws.unwrap(), cx)
}

/// Runs `f` on a thread with a big stack: a whole window overflows the default in debug.
fn big_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn space_s_puts_keys_on_the_settings_page() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        cx.simulate_keystrokes("space s");
        let focused = cx.update(|window, cx| {
            ws.read(cx)
                .settings
                .focus_handle(cx)
                .contains_focused(window, cx)
        });
        assert!(focused, "Settings has no focus after space s");
    });
}

/// What has focus, by its handle's id.
fn focused(cx: &mut VisualTestContext) -> Option<gpui::FocusHandle> {
    cx.update(|window, cx| window.focused(cx))
}

#[test]
fn settings_controls_are_reached_worked_and_left_by_key() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let settings = ws.read_with(cx, |w, _| w.settings.clone());
        let page = cx.update(|_, cx| settings.focus_handle(cx));
        cx.simulate_keystrokes("space s / k e y b");
        assert_ne!(focused(cx), Some(page.clone()), "/ focuses the filter");
        cx.simulate_keystrokes("escape");
        assert_eq!(focused(cx), Some(page.clone()), "Esc leaves the filter");
        assert_eq!(settings.read_with(cx, |s, _| s.section_slug()), "keyboard");
        // l enters the body: the style picker, then j to the vim-editor switch.
        cx.simulate_keystrokes("l");
        let first = focused(cx);
        assert_ne!(
            first.clone(),
            Some(page.clone()),
            "l reaches the first control"
        );
        cx.simulate_keystrokes("j");
        assert_ne!(focused(cx), first.clone(), "j moves to the next control");
        press(cx, "enter");
        let sent = settings.read_with(cx, |s, _| s.error_paths());
        assert!(
            sent.contains(&"ui.editor.vim".to_owned()),
            "Enter flips the switch: {sent:?}"
        );
        cx.simulate_keystrokes("k");
        assert_eq!(focused(cx), first.clone(), "k moves back");
        cx.simulate_keystrokes("tab tab");
        assert_ne!(focused(cx), first, "Tab moves on too");
        // Far down the shortcut list, the body has scrolled to keep the control in view.
        for _ in 0..40 {
            cx.simulate_keystrokes("j");
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        let y = settings.read_with(cx, |s, _| s.scroll_y());
        assert!(y < 0., "the body follows focus: {y}");
        cx.simulate_keystrokes("escape");
        assert_eq!(
            focused(cx),
            Some(page.clone()),
            "Esc goes back to the section list"
        );
        assert_eq!(settings.read_with(cx, |s, _| s.section_slug()), "keyboard");
    });
}

/// A key down and up: buttons and switches click on the release, as on a real keyboard.
fn press(cx: &mut VisualTestContext, key: &'static str) {
    let keystroke = gpui::Keystroke::parse(key).ok().unwrap();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_event(gpui::KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
    settle(cx);
}

#[test]
fn esc_from_the_new_row_dialog_gives_the_keys_back_to_the_board() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let board = cx.update(|_, cx| ws.read(cx).board.focus_handle(cx));
        cx.simulate_keystrokes("space N");
        assert_ne!(focused(cx), Some(board.clone()), "the dialog has the keys");
        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        assert_eq!(
            focused(cx),
            Some(board),
            "Esc hands the keys back to the board"
        );
    });
}

/// Opens `e` in the shell's detail pane, as search does, and returns the pane's handle.
fn open_detail(
    ws: &Entity<Workspace>,
    e: pabrica_core::EntityRef,
    cx: &mut VisualTestContext,
) -> gpui::FocusHandle {
    let palette = ws.read_with(cx, |w, _| w.palette.clone());
    palette.update(cx, |_, cx| {
        cx.emit(crate::palette::PaletteEvent::Go(
            pabrica_core::Route::Entity(e),
        ))
    });
    settle(cx);
    let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
    let pane = cx.update(|_, cx| pane.focus_handle(cx));
    assert_eq!(
        focused(cx),
        Some(pane.clone()),
        "the opened pane has the keys"
    );
    pane
}

#[test]
fn esc_leaves_the_reply_box_and_the_description_editor_for_the_pane() {
    big_stack(|| {
        let state = FakeState::sample();
        let id = state.tasks[0].id.clone();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let engine = ws.read_with(cx, |w, _| w.engine.clone());
        let pane = open_detail(&ws, pabrica_core::EntityRef::Task(id.clone()), cx);
        assert_eq!(focused(cx), Some(pane.clone()));
        cx.simulate_keystrokes("shift-r h i");
        assert_ne!(
            focused(cx),
            Some(pane.clone()),
            "Shift+R is in the reply box"
        );
        cx.simulate_keystrokes("escape");
        assert_eq!(focused(cx), Some(pane.clone()), "Esc leaves the reply box");
        // e edits the description; Esc saves it, as Todo's editor does.
        cx.simulate_keystrokes("e");
        assert_ne!(focused(cx), Some(pane.clone()), "e is in the description");
        cx.simulate_keystrokes("q z q escape");
        assert_eq!(
            focused(cx),
            Some(pane.clone()),
            "Esc leaves the description"
        );
        settle(cx);
        let Ok(pabrica_core::Reply::Task(t)) =
            engine.call_blocking(pabrica_core::Command::TaskGet { id })
        else {
            panic!("no task");
        };
        assert!(
            t.view.task.body_md.contains("qzq"),
            "{}",
            t.view.task.body_md
        );
    });
}

#[test]
fn e_edits_the_row_title_and_esc_drops_the_edit() {
    big_stack(|| {
        let state = FakeState::sample();
        let id = state.rows[0].id.clone();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let pane = open_detail(&ws, pabrica_core::EntityRef::Row(id), cx);
        cx.simulate_keystrokes("e");
        assert_ne!(focused(cx), Some(pane.clone()), "e is in the title box");
        cx.simulate_keystrokes("escape");
        assert_eq!(focused(cx), Some(pane), "Esc goes back to the pane");
    });
}

/// Lets the fake engine's thread answer: it replies off the test executor.
fn settle(cx: &mut VisualTestContext) {
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(10));
        cx.run_until_parked();
    }
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

#[test]
fn a_web_page_is_reached_by_i_and_left_by_ctrl_backslash_ctrl_n() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let keys = cx.update(|window, _| {
            window
                .bindings_for_action(&keymap::FocusWebPage)
                .iter()
                .map(|b| format!("{:?}", b.keystrokes()))
                .collect::<Vec<_>>()
        });
        assert!(keys.iter().any(|k| k.contains("\"i\"")), "{keys:?}");
        // The page's own script reads the release keys and says so over ipc.
        let script = crate::webview::keys::script(&Default::default());
        assert!(script.contains("Backslash") && script.contains("kind: 'release'"));
        assert_eq!(
            crate::webview::PageMessage::parse(r#"{"kind":"release"}"#),
            Some(crate::webview::PageMessage::Release)
        );
        // `i` off a web tab is not taken: the board keeps the keys.
        let before = focused(cx);
        cx.simulate_keystrokes("i");
        assert_eq!(focused(cx), before);
        let shown = ws.read_with(cx, |w, _| w.shown_web().is_none());
        assert!(shown, "no web tab took over");
    });
}

#[test]
fn shift_k_moves_panes_on_the_board_and_row_info_has_its_own_keys() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let board = cx.update(|_, cx| ws.read(cx).board.focus_handle(cx));
        cx.update(|window, cx| window.focus(&board, cx));
        cx.simulate_keystrokes("j");
        let dialog = |cx: &mut VisualTestContext| cx.update(|w, cx| w.has_active_dialog(cx));
        cx.simulate_keystrokes("shift-i");
        assert!(dialog(cx), "Shift+I shows the row info");
        cx.update(|w, cx| w.close_dialog(cx));
        cx.update(|window, cx| window.focus(&board, cx));
        cx.simulate_keystrokes("space w i");
        assert!(dialog(cx), "Space w i shows the row info");
        cx.update(|w, cx| w.close_dialog(cx));
        cx.update(|window, cx| window.focus(&board, cx));
        cx.simulate_keystrokes("shift-k");
        assert!(!dialog(cx), "Shift+K is pane movement in vim style");
        assert_ne!(focused(cx), Some(board), "Shift+K left the board");
    });
}

#[test]
fn slash_filters_the_board_and_esc_leaves_the_box_with_the_text_kept() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let view = ws.read_with(cx, |w, _| w.board.clone());
        let board = cx.update(|_, cx| view.focus_handle(cx));
        cx.update(|window, cx| window.focus(&board, cx));
        cx.simulate_keystrokes("/");
        assert_ne!(focused(cx), Some(board.clone()), "/ is in the filter box");
        cx.simulate_keystrokes("z q x");
        cx.simulate_keystrokes("escape");
        assert_eq!(focused(cx), Some(board), "Esc gives the keys back");
        let text = view.read_with(cx, |b, _| b.filter().text.clone());
        assert_eq!(text.as_deref(), Some("zqx"), "the text stays");
    });
}

#[test]
fn opening_an_item_from_search_gives_its_pane_the_keys() {
    big_stack(|| {
        let id = FakeState::sample().tasks[0].id.clone();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        // `open_detail` asserts the pane has the keys without a Shift+L.
        let pane = open_detail(&ws, pabrica_core::EntityRef::Task(id), cx);
        cx.simulate_keystrokes("j");
        assert_eq!(focused(cx), Some(pane), "j moves in the pane");
    });
}

#[test]
fn ctrl_b_and_ctrl_f_go_back_and_forward_and_ctrl_q_stays_in_vim_style() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let page = |cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.page);
        cx.simulate_keystrokes("space t");
        assert_eq!(page(cx), pabrica_core::Page::Todo);
        cx.simulate_keystrokes("ctrl-b");
        assert_eq!(page(cx), pabrica_core::Page::Board, "Ctrl+B goes back");
        cx.simulate_keystrokes("ctrl-f");
        assert_eq!(page(cx), pabrica_core::Page::Todo, "Ctrl+F goes forward");
        let quit = cx.update(|window, _| {
            window
                .bindings_for_action(&keymap::Quit)
                .iter()
                .map(|b| format!("{:?}", b.keystrokes()))
                .collect::<Vec<_>>()
        });
        assert!(
            quit.iter()
                .any(|k| k.contains("control: true") && k.contains("key: \"q\"")),
            "{quit:?}"
        );
    });
}
