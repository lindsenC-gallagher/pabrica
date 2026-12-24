//! The app driven by keys alone, in vim style: every place must be reachable and leavable.

use gpui::{AppContext as _, Entity, Focusable as _, VisualTestContext};
use gpui_component::WindowExt as _;
use pabrica_core::fixtures::{FakeEngine, FakeState};

use super::Workspace;
use crate::keymap::{self, KeymapStyle};

#[path = "keyboard_tests/keys_back.rs"]
mod keys_back;
#[path = "keyboard_tests/leader_menu.rs"]
mod leader_menu;
#[path = "keyboard_tests/merge.rs"]
mod merge;

#[path = "keyboard_tests/answers.rs"]
mod answers;
#[path = "keyboard_tests/buttons.rs"]
mod buttons;
#[path = "keyboard_tests/clicks.rs"]
mod clicks;
#[path = "keyboard_tests/cursor.rs"]
mod cursor;
#[path = "keyboard_tests/every_page.rs"]
mod every_page;
#[path = "keyboard_tests/findings.rs"]
mod findings;
#[path = "keyboard_tests/forms.rs"]
mod forms;
#[path = "keyboard_tests/item_menu.rs"]
mod item_menu;
#[path = "keyboard_tests/mouse_only.rs"]
mod mouse_only;
#[path = "keyboard_tests/notes.rs"]
mod notes;
#[path = "keyboard_tests/pages_fit.rs"]
mod pages_fit;
#[path = "keyboard_tests/running.rs"]
mod running;
#[path = "keyboard_tests/safe_keys.rs"]
mod safe_keys;
#[path = "keyboard_tests/shared.rs"]
mod shared;
#[path = "keyboard_tests/stray.rs"]
mod stray;
#[path = "keyboard_tests/typed.rs"]
mod typed;
#[path = "keyboard_tests/unseen.rs"]
mod unseen;
#[path = "keyboard_tests/vim_cursor.rs"]
mod vim_cursor;
#[path = "keyboard_tests/walk.rs"]
mod walk;
#[path = "keyboard_tests/wi_draft.rs"]
mod wi_draft;

/// The fake engine behind the window, for [`settle`].
struct TestEngine(pabrica_core::EngineHandle);

impl gpui::Global for TestEngine {}

/// A whole window on the sample state, with the vim keymap in force.
pub(super) fn open(app: &mut gpui::TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    open_with(app, FakeState::sample())
}

/// [`open`] on `state`.
pub(super) fn open_with(
    app: &mut gpui::TestAppContext,
    state: FakeState,
) -> (Entity<Workspace>, &mut VisualTestContext) {
    open_on(app, FakeEngine::start_with(state))
}

/// Send back, Reject and Dismiss: `b` is a word back in vim style.
pub(super) fn back_key(cx: &mut VisualTestContext) -> &'static str {
    match cx.update(|_, cx| keymap::ActiveKeys::get(cx).vim()) {
        true => "shift-b",
        false => "b",
    }
}

fn open_on(
    app: &mut gpui::TestAppContext,
    engine: pabrica_core::EngineHandle,
) -> (Entity<Workspace>, &mut VisualTestContext) {
    app.update(|cx| {
        gpui_component::init(cx);
        keymap::bind(cx);
        cx.set_global(TestEngine(engine.clone()));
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
pub(super) fn big_stack(f: impl FnOnce() + Send + 'static) {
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

/// Enter and Space work the control with the keys, and never the button that opened the popover.
#[test]
fn space_ticks_a_box_in_a_popover_and_leaves_it_open_once_the_config_is_loaded() {
    big_stack(|| {
        for style in [KeymapStyle::Default, KeymapStyle::Vim] {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            // A second time, as a settings change does.
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let sidebar = ws.read_with(cx, |w, _| w.sidebar.clone());
            let ticked =
                |cx: &mut VisualTestContext| sidebar.read_with(cx, |s, _| s.token_ticked());
            let button = cx.debug_bounds("token-menu").expect("the button").center();
            cx.simulate_click(button, Default::default());
            settle(cx);
            // The first box pauses the queue, which asks about running agents.
            cx.simulate_keystrokes("tab tab");
            // The second key only reaches the box if the first left the popover open.
            for key in ["space", "enter", "space"] {
                let before = ticked(cx);
                press(cx, key);
                assert_ne!(ticked(cx), before, "{key} ticks the box in {style:?}");
            }
            cx.simulate_keystrokes("shift-tab");
            press(cx, "space");
            settle(cx);
            assert!(!ticked(cx)[0], "the queue is paused in {style:?}");
            let asks = cx.debug_bounds("agents-at-work");
            assert!(asks.is_some(), "it asks in {style:?}");
        }
    });
}

/// Every popover rests on these, so loading the config must keep what the library bound.
#[test]
fn loading_the_config_keeps_every_key_the_library_turned_off() {
    let app = gpui::TestAppContext::single();
    let off = |cx: &mut gpui::App| {
        let keys = cx.key_bindings();
        let keys = keys.borrow();
        let off = keys
            .bindings()
            .filter(|b| b.action().as_any().is::<gpui::NoAction>());
        off.map(|b| format!("{:?} {:?}", b.keystrokes(), b.predicate()))
            .collect::<Vec<_>>()
    };
    app.update(|cx| {
        gpui_component::init(cx);
        let library = off(cx);
        assert!(!library.is_empty());
        keymap::bind(cx);
        let all = off(cx).len();
        for style in [KeymapStyle::Vim, KeymapStyle::Default] {
            keymap::apply(&Default::default(), style, cx);
            let now = off(cx);
            assert!(library.iter().all(|b| now.contains(b)), "{style:?}");
            assert_eq!(now.len(), all, "none is added twice");
        }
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
        // l enters the body: the style picker, then j to the vim-editor choice.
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
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("down down enter");
        settle(cx);
        let sent = settings.read_with(cx, |s, _| s.error_paths());
        assert!(
            sent.contains(&"ui.editor.vim".to_owned()),
            "Enter opens the menu and picks On: {sent:?}"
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

#[test]
fn settings_l_stays_on_a_one_control_row_and_h_goes_back_to_the_list() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let settings = ws.read_with(cx, |w, _| w.settings.clone());
        let page = cx.update(|_, cx| settings.focus_handle(cx));
        cx.simulate_keystrokes("space s / k e y b escape l");
        let first = focused(cx);
        cx.simulate_keystrokes("l");
        assert_eq!(focused(cx), first, "the style row has one control");
        cx.simulate_keystrokes("j");
        assert_ne!(focused(cx), first, "j goes down a row");
        cx.simulate_keystrokes("k");
        assert_eq!(focused(cx), first, "k comes back");
        cx.simulate_keystrokes("h");
        assert_eq!(focused(cx), Some(page), "h off the row goes to the list");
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
        // The first leaves the box.
        cx.simulate_keystrokes("escape escape");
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
        let mut state = FakeState::sample();
        state.tasks[0].status = pabrica_core::TaskStatus::Blocked;
        let id = state.tasks[0].id.clone();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, state);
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
        cx.simulate_keystrokes("i");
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
fn i_edits_the_row_title_and_esc_drops_the_edit() {
    big_stack(|| {
        let state = FakeState::sample();
        let id = state.rows[0].id.clone();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let pane = open_detail(&ws, pabrica_core::EntityRef::Row(id), cx);
        cx.simulate_keystrokes("i");
        assert_ne!(focused(cx), Some(pane.clone()), "i is in the title box");
        cx.simulate_keystrokes("escape");
        assert_eq!(focused(cx), Some(pane), "Esc goes back to the pane");
    });
}

/// Waits until the fake engine, on its own thread, has answered all it was asked. It answers in
/// order, so one more reply means every earlier one is in. A round per call an answer leads to.
pub(super) fn settle(cx: &mut VisualTestContext) {
    let engine = cx.read_global(|e: &TestEngine, _| e.0.clone());
    for _ in 0..20 {
        cx.run_until_parked();
        engine
            .call_blocking(pabrica_core::Command::AgentList)
            .unwrap();
    }
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// Settles until `done` holds or 60 s pass, for work on threads other than the engine's.
pub(super) fn settle_until(
    cx: &mut VisualTestContext,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    settle(cx);
    while !done(cx) && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(20));
        cx.run_until_parked();
    }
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
        let script = crate::webview::keys::script(&Default::default(), true);
        assert!(script.contains("Backslash") && script.contains("kind: 'release'"));
        assert_eq!(
            crate::webview::PageMessage::parse(r#"{"kind":"release"}"#),
            Some(crate::webview::PageMessage::Release)
        );
        // `i` off a web tab is not taken: the board keeps the keys.
        let before = focused(cx);
        cx.simulate_keystrokes("i");
        assert_eq!(focused(cx), before);
        let shown = ws.read_with(cx, |w, cx| w.shown_web(cx).is_none());
        assert!(shown, "no web tab took over");
    });
}

#[test]
fn ctrl_k_moves_panes_on_the_board_and_row_info_has_its_own_keys() {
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
        cx.simulate_keystrokes("space m i");
        assert!(dialog(cx), "Space m i shows the row info");
        cx.update(|w, cx| w.close_dialog(cx));
        cx.update(|window, cx| window.focus(&board, cx));
        cx.simulate_keystrokes("shift-k");
        assert!(dialog(cx), "Shift+K shows the row info in vim style too");
        cx.update(|w, cx| w.close_dialog(cx));
        cx.update(|window, cx| window.focus(&board, cx));
        cx.simulate_keystrokes("ctrl-k");
        assert_ne!(focused(cx), Some(board), "Ctrl+K left the board");
    });
}

#[test]
fn a_switched_off_page_does_not_open() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let sidebar = ws.read_with(cx, |w, _| w.sidebar.clone());
        sidebar.update(cx, |s, _| s.off = vec![pabrica_core::Page::Devops]);
        cx.dispatch_action(crate::keymap::ShowDevops);
        assert_eq!(ws.read_with(cx, |w, _| w.page), pabrica_core::Page::Board);
        sidebar.update(cx, |s, _| s.off.clear());
        cx.dispatch_action(crate::keymap::ShowDevops);
        assert_eq!(ws.read_with(cx, |w, _| w.page), pabrica_core::Page::Devops);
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
fn space_f_filters_by_on_the_board_and_f_slash_reaches_settings_text_box() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let view = ws.read_with(cx, |w, _| w.board.clone());
        cx.simulate_keystrokes("space f p");
        assert!(view.read_with(cx, |b, _| b.filter().has_pr), "f p: Has PR");
        cx.simulate_keystrokes("space f 0");
        assert!(
            view.read_with(cx, |b, _| b.filter().is_empty()),
            "f 0 clears"
        );
        // From the sidebar, the entry still goes to its page.
        cx.simulate_keystrokes("space s space 0 space f /");
        let settings = ws.read_with(cx, |w, _| w.settings.clone());
        let page = cx.update(|_, cx| settings.focus_handle(cx));
        let inside = cx.update(|w, cx| page.contains_focused(w, cx));
        assert!(
            inside && focused(cx) != Some(page.clone()),
            "f / is in the box"
        );
        cx.simulate_keystrokes("escape");
        assert_eq!(focused(cx), Some(page), "Esc leaves the box");
    });
}

#[test]
fn esc_in_history_s_filter_keeps_the_text_and_esc_again_clears_it() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        cx.dispatch_action(crate::keymap::ShowHistory);
        let view = ws.read_with(cx, |w, _| w.history.clone());
        let list = cx.update(|_, cx| view.focus_handle(cx));
        cx.update(|window, cx| window.focus(&list, cx));
        cx.simulate_keystrokes("/ z q escape");
        assert_eq!(focused(cx), Some(list), "Esc gives the keys back");
        let text =
            |cx: &mut VisualTestContext| view.read_with(cx, |h, cx| h.filter.read(cx).value());
        assert_eq!(text(cx).as_ref(), "zq", "the text stays");
        cx.simulate_keystrokes("escape");
        assert_eq!(text(cx).as_ref(), "", "Esc on the list clears it");
    });
}

#[test]
fn the_pod_pane_moves_to_a_tab_and_docks_again_when_it_closes() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let devops = ws.read_with(cx, |w, _| w.devops.clone());
        devops.update(cx, |d, cx| {
            d.pod_in_tab = true;
            cx.emit(crate::devops::DevopsEvent::PodTab);
        });
        cx.run_until_parked();
        let pod_tab = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |w, _| {
                w.tabs.iter().position(|t| matches!(t, super::Tab::Pod(_)))
            })
        };
        let i = pod_tab(cx).expect("a pod tab");
        assert_eq!(
            ws.read_with(cx, |w, _| w.active_tab),
            Some(i),
            "and it shows"
        );
        ws.update(cx, |w, cx| w.close_tab(i, cx));
        assert!(pod_tab(cx).is_none());
        assert!(!devops.read_with(cx, |d, _| d.pod_in_tab), "docked again");
    });
}

#[test]
fn space_x_closes_the_app_tab() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let devops = ws.read_with(cx, |w, _| w.devops.clone());
        devops.update(cx, |d, cx| {
            d.pod_in_tab = true;
            cx.emit(crate::devops::DevopsEvent::PodTab);
        });
        cx.run_until_parked();
        assert_eq!(ws.read_with(cx, |w, _| w.tabs.len()), 1);
        // The pod pane focuses its filter box, where Space types; take the keys out of it first.
        cx.update(|window, cx| {
            let side = ws.read(cx).sidebar.focus_handle(cx);
            window.focus(&side, cx);
        });
        cx.simulate_keystrokes("space x");
        assert!(
            ws.read_with(cx, |w, _| w.tabs.is_empty()),
            "Space x closed it"
        );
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

/// The sample state with 30 more notifications; the oldest has a button that dismisses it.
fn many_notifications() -> FakeState {
    let mut state = FakeState::sample();
    let first = state.notifications[0].clone();
    for i in 0..30 {
        let mut n = first.clone();
        n.id = pabrica_core::NotificationId::from(format!("ntf_{i}"));
        n.title = format!("note {i}");
        n.created_at = first.created_at - chrono::Duration::minutes(i + 1);
        n.dedupe_key = format!("k{i}");
        if i == 29 {
            n.actions = vec![pabrica_core::NotificationAction {
                label: "Done".into(),
                command: pabrica_core::Command::NotificationDismiss { id: n.id.clone() },
            }];
        }
        state.notifications.push(n);
    }
    state
}

#[test]
fn the_feed_scrolls_to_its_cursor_jumps_runs_buttons_by_number_and_esc_leaves_the_filter() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, many_notifications());
        let feed = ws.read_with(cx, |w, _| w.feed.clone());
        let list = cx.update(|_, cx| feed.focus_handle(cx));
        cx.simulate_keystrokes("space n n");
        settle(cx);
        assert_eq!(feed.read_with(cx, |f, _| f.items.len()), 31);
        cx.simulate_keystrokes("shift-g");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(
            feed.read_with(cx, |f, _| f.cursor),
            30,
            "G goes to the last"
        );
        let y = feed.read_with(cx, |f, _| f.scroll.offset().y);
        assert!(y < gpui::px(0.), "the list follows the cursor: {y:?}");
        cx.simulate_keystrokes("g g");
        assert_eq!(
            feed.read_with(cx, |f, _| f.cursor),
            0,
            "gg goes to the first"
        );
        cx.simulate_keystrokes("ctrl-d");
        assert_eq!(
            feed.read_with(cx, |f, _| f.cursor),
            10,
            "Ctrl+D goes ten down"
        );
        cx.simulate_keystrokes("ctrl-u");
        assert_eq!(feed.read_with(cx, |f, _| f.cursor), 0, "Ctrl+U goes ten up");
        // The last one's buttons: 1 is Open, 2 is its own Done.
        cx.simulate_keystrokes("shift-g 2");
        settle(cx);
        assert_eq!(feed.read_with(cx, |f, _| f.items.len()), 30, "2 ran Done");
        // Esc leaves the filter box first, then closes the feed.
        cx.simulate_keystrokes("/ n o t e");
        assert_ne!(focused(cx), Some(list.clone()), "/ is in the filter");
        cx.simulate_keystrokes("escape");
        assert_eq!(focused(cx), Some(list), "Esc leaves the filter box");
        assert!(ws.read_with(cx, |w, _| w.feed_open), "the feed stays open");
        cx.simulate_keystrokes("escape");
        assert!(!ws.read_with(cx, |w, _| w.feed_open), "Esc again closes it");
    });
}

#[test]
fn brackets_step_the_feed_tabs_and_s_asks_how_long_to_snooze() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, many_notifications());
        let feed = ws.read_with(cx, |w, _| w.feed.clone());
        cx.simulate_keystrokes("space n n");
        settle(cx);
        let group = |cx: &mut VisualTestContext| feed.read_with(cx, |f, _| f.group);
        assert_eq!(group(cx), None);
        cx.simulate_keystrokes("]");
        assert_eq!(group(cx), Some(pabrica_core::NotifyGroup::ALL[0]));
        cx.simulate_keystrokes("[ [");
        assert_eq!(
            group(cx),
            pabrica_core::NotifyGroup::ALL.last().copied(),
            "wraps"
        );
        cx.simulate_keystrokes("]");
        settle(cx);
        let before = feed.read_with(cx, |f, _| f.items.len());
        cx.simulate_keystrokes("s");
        assert!(
            cx.update(|w, cx| w.has_active_dialog(cx)),
            "s opens the picker"
        );
        assert_eq!(feed.read_with(cx, |f, _| f.items.len()), before, "not yet");
        cx.simulate_keystrokes("2");
        settle(cx);
        assert!(
            !cx.update(|w, cx| w.has_active_dialog(cx)),
            "2 picks 1 hour"
        );
        assert_eq!(feed.read_with(cx, |f, _| f.items.len()), before - 1);
        // With the feed focused, the leader's `m` is the feed's menu, not the board's.
        let list = cx.update(|_, cx| feed.focus_handle(cx));
        assert_eq!(
            focused(cx),
            Some(list),
            "the feed has the keys after the picker"
        );
        let first = |cx: &mut VisualTestContext| feed.read_with(cx, |f, _| f.items[0].id.clone());
        let gone = first(cx);
        cx.simulate_keystrokes("space m");
        assert_eq!(
            ws.read_with(cx, |w, _| w.leader.map(|l| l.0)),
            Some("Notifications")
        );
        cx.simulate_keystrokes("x");
        settle(cx);
        assert!(
            feed.read_with(cx, |f, _| f.items.iter().all(|n| n.id != gone)),
            "space m x dismisses"
        );
    });
}

#[test]
fn the_sidebar_jumps_steps_the_board_kind_and_reaches_the_agents() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let sidebar = ws.read_with(cx, |w, _| w.sidebar.clone());
        let board = ws.read_with(cx, |w, _| w.board.clone());
        cx.simulate_keystrokes("space 0");
        settle(cx);
        let cursor = |cx: &mut VisualTestContext| sidebar.read_with(cx, |s, _| s.cursor);
        cx.simulate_keystrokes("shift-g");
        let len = sidebar.read_with(cx, |s, _| s.len());
        assert_eq!(cursor(cx), len - 1, "G goes to the last line");
        let agents = sidebar.read_with(cx, |s, _| s.agent_tasks());
        assert!(!agents.is_empty(), "the sample has a working agent");
        cx.simulate_keystrokes("enter");
        settle(cx);
        let picked = board.read_with(cx, |b, _| b.selected_task());
        assert_eq!(
            picked.as_ref(),
            agents.last(),
            "Enter on an agent line shows its task"
        );
        cx.simulate_keystrokes("space 0");
        cx.simulate_keystrokes("g g");
        assert_eq!(cursor(cx), 0, "gg goes to the first");
        // The first line is Board: l shows the next row kind, h the one before.
        assert_eq!(pabrica_core::Page::ALL[0], pabrica_core::Page::Board);
        cx.simulate_keystrokes("l");
        settle(cx);
        let kind = board.read_with(cx, |b, _| b.kind());
        assert!(kind.is_some(), "l picked a row kind");
        cx.simulate_keystrokes("h");
        settle(cx);
        assert_eq!(
            board.read_with(cx, |b, _| b.kind()),
            None,
            "h goes back to all"
        );
    });
}

#[test]
fn todo_and_the_palette_jump_with_gg_g_and_half_pages() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let todo = ws.read_with(cx, |w, _| w.todo.clone());
        cx.simulate_keystrokes("space t");
        settle(cx);
        let sel = |cx: &mut VisualTestContext| todo.read_with(cx, |t, _| t.sel.clone());
        cx.simulate_keystrokes("j shift-g");
        let last = sel(cx);
        cx.simulate_keystrokes("g g");
        let first = sel(cx);
        assert!(first.is_some() && first != last, "gg and G reach both ends");
        cx.simulate_keystrokes("ctrl-d");
        assert_eq!(sel(cx), last, "Ctrl+D stops at the end of a short list");
        let palette = ws.read_with(cx, |w, _| w.palette.clone());
        cx.simulate_keystrokes("space / escape");
        settle(cx);
        let at = |cx: &mut VisualTestContext| {
            palette.read_with(cx, |p, cx| p.state.read(cx).selected_index())
        };
        cx.simulate_keystrokes("shift-g");
        let end = at(cx);
        cx.simulate_keystrokes("g g");
        let start = at(cx);
        assert!(start.is_some() && start != end, "{start:?} {end:?}");
    });
}

#[test]
fn todo_chips_and_title_are_reached_by_key() {
    big_stack(|| {
        use pabrica_core::{EntityRef, TodoId};
        let mut state = FakeState::sample();
        let kpis = TodoId::from("todo_kpis");
        let flights = TodoId::from("todo_flights");
        let t = state.todos.iter_mut().find(|t| t.id == kpis).unwrap();
        t.links = vec![
            EntityRef::Url("https://example.com".into()),
            EntityRef::Todo(flights.clone()),
        ];
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, state);
        let todo = ws.read_with(cx, |w, _| w.todo.clone());
        cx.simulate_keystrokes("space t");
        settle(cx);
        todo.update(cx, |t, _| t.sel = Some(kpis.clone()));
        let list = cx.update(|_, cx| todo.focus_handle(cx));
        // c: the chips get the keys; l l reaches the reminder and x removes it.
        cx.simulate_keystrokes("c");
        let chips = |cx: &mut VisualTestContext| todo.read_with(cx, |t, _| t.editor_chips());
        assert_eq!(chips(cx).len(), 5, "due, + reminder, a reminder, two links");
        cx.simulate_keystrokes("l l x");
        settle(cx);
        // The page refetches 100 ms after the change event.
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(200));
        settle(cx);
        assert_eq!(chips(cx).len(), 4, "x removed the reminder");
        // From + Reminder, l l is the second link: Enter opens it, here a todo.
        cx.simulate_keystrokes("l l enter");
        settle(cx);
        let open = todo.read_with(cx, |t, _| t.editor.as_ref().map(|e| e.id.clone()));
        assert_eq!(open, Some(flights), "Enter opened the second link");
        // The title: Ctrl+Shift+T from the body, Enter back to the body.
        let (title, body) = todo.read_with(cx, |t, cx| {
            let e = t.editor.as_ref().unwrap();
            (e.title.focus_handle(cx), e.body.focus_handle(cx))
        });
        cx.update(|w, cx| w.focus(&body, cx));
        cx.simulate_keystrokes("ctrl-shift-t");
        assert_eq!(focused(cx), Some(title), "Ctrl+Shift+T reaches the title");
        cx.simulate_keystrokes("enter");
        assert_eq!(
            focused(cx),
            Some(body),
            "Enter in the title goes to the body"
        );
        cx.simulate_keystrokes("escape");
        assert_eq!(focused(cx), Some(list), "Esc closes the editor");
    });
}

/// Promotes a todo, adds a task to the new row if `work`, presses `u`: the row's state, and if the todo still links to it.
fn undo_a_promote(work: bool) -> (pabrica_core::RowState, bool) {
    use pabrica_core::{Command, EntityRef, Reply, TodoId};
    let mut app = gpui::TestAppContext::single();
    let (ws, cx) = open(&mut app);
    let (todo, engine) = ws.read_with(cx, |w, _| (w.todo.clone(), w.engine.clone()));
    let id = TodoId::from("todo_kpis");
    cx.simulate_keystrokes("space t");
    settle(cx);
    todo.update(cx, |t, _| t.sel = Some(id.clone()));
    cx.simulate_keystrokes("p");
    settle(cx);
    // The page refetches 100 ms after the change event.
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    settle(cx);
    let links = || {
        let list = Command::TodoList {
            filter: Default::default(),
        };
        let Ok(Reply::Todos(all)) = engine.call_blocking(list) else {
            panic!("no todos");
        };
        let found = all.into_iter().find(|t| t.todo.id == id);
        found.unwrap().todo.links
    };
    let Some(EntityRef::Row(row)) = links().pop() else {
        panic!("p linked no row");
    };
    let get = || match engine.call_blocking(Command::RowGet { id: row.clone() }) {
        Ok(Reply::Row(d)) => d,
        other => panic!("{other:?}"),
    };
    if work {
        let task = pabrica_core::NewTask::manual(row.clone(), "Ask Sam");
        engine.call_blocking(Command::TaskCreate(task)).unwrap();
    }
    cx.simulate_keystrokes("space b space t");
    settle(cx);
    cx.simulate_keystrokes("u");
    settle(cx);
    let linked = links().contains(&EntityRef::Row(row.clone()));
    (get().view.row.state, linked)
}

#[test]
fn u_undoes_a_promote_until_the_new_row_has_a_task() {
    big_stack(|| {
        use pabrica_core::RowState;
        assert_eq!(undo_a_promote(false), (RowState::Closed, false));
        assert_eq!(
            undo_a_promote(true),
            (RowState::Open, true),
            "the task is kept"
        );
    });
}

#[test]
fn g_x_picks_a_work_item_link_and_z_o_unfolds_bot_comments() {
    big_stack(|| {
        use pabrica_core::fixtures::sample::work_item;
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let pane = open_detail(&ws, pabrica_core::EntityRef::WorkItem(work_item(1234)), cx);
        let view = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(300));
        settle(cx);
        view.update(cx, |p, _| {
            let wi = p.wi.as_mut().expect("the work item loaded");
            let mut bot = wi.comments[0].clone();
            bot.id = "bot-1".into();
            bot.is_bot = true;
            wi.comments.push(bot);
        });
        cx.simulate_keystrokes("z o");
        assert!(
            view.read_with(cx, |p, _| p.open_bot_comments.contains("bot-1")),
            "z o unfolds"
        );
        cx.simulate_keystrokes("z c");
        assert!(
            view.read_with(cx, |p, _| p.open_bot_comments.is_empty()),
            "z c folds"
        );
        let dialog = |cx: &mut VisualTestContext| cx.update(|w, cx| w.has_active_dialog(cx));
        cx.simulate_keystrokes("g x");
        assert!(dialog(cx), "g x lists the links");
        assert_ne!(focused(cx), Some(pane), "the list has the keys");
        // The first line is the Parent link: 1 opens it in this pane.
        cx.simulate_keystrokes("1");
        settle(cx);
        assert!(!dialog(cx), "picking closes the list");
        let target = view.read_with(cx, |p, _| p.target().clone());
        assert_eq!(
            target,
            crate::detail::DetailTarget::WorkItem(work_item(1200))
        );
    });
}

#[test]
fn g_x_on_a_todo_opens_its_diagram_in_the_lightbox_which_esc_closes() {
    big_stack(|| {
        let mut state = FakeState::sample();
        let kpis = pabrica_core::TodoId::from("todo_kpis");
        let t = state.todos.iter_mut().find(|t| t.id == kpis).unwrap();
        t.body_md = "```mermaid\ngraph TD; A-->B\n```".into();
        t.links = vec![];
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, state);
        let todo = ws.read_with(cx, |w, _| w.todo.clone());
        cx.simulate_keystrokes("space t");
        settle(cx);
        todo.update(cx, |t, _| t.sel = Some(kpis.clone()));
        let list = cx.update(|_, cx| todo.focus_handle(cx));
        let dialog = |cx: &mut VisualTestContext| cx.update(|w, cx| w.has_active_dialog(cx));
        cx.simulate_keystrokes("g x");
        assert!(dialog(cx), "g x lists the diagram");
        cx.simulate_keystrokes("enter");
        settle(cx);
        assert!(dialog(cx), "Enter opened the lightbox");
        let lightbox = focused(cx);
        assert_ne!(lightbox, Some(list.clone()), "the lightbox has the keys");
        cx.simulate_keystrokes("l j - escape");
        settle(cx);
        assert!(!dialog(cx), "Esc closes the lightbox");
    });
}

#[test]
fn g_x_in_the_chat_transcript_lists_its_links() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let chat = ws.read_with(cx, |w, _| w.chat_panel.clone());
        cx.simulate_keystrokes("space a");
        settle(cx);
        chat.update(cx, |c, _| {
            let id = pabrica_core::ChatId::from("chat_1");
            c.convo.push_user(&id, "see https://example.com/a", None);
            c.convo.busy = false;
        });
        cx.simulate_keystrokes("escape g x");
        assert!(
            cx.update(|w, cx| w.has_active_dialog(cx)),
            "g x lists the transcript's links"
        );
    });
}

#[test]
fn the_chat_cursor_steps_buttons_box_then_messages_and_enter_types_in_the_box() {
    big_stack(|| {
        use crate::chat::Stop;
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let chat = ws.read_with(cx, |w, _| w.chat_panel.clone());
        cx.simulate_keystrokes("space a");
        settle(cx);
        chat.update(cx, |c, _| {
            let id = pabrica_core::ChatId::from("chat_1");
            c.convo.push_user(&id, "see https://example.com/a", None);
            c.convo.busy = false;
        });
        cx.simulate_keystrokes("escape");
        let at = |cx: &mut VisualTestContext| chat.read_with(cx, |c, _| c.at());
        cx.simulate_keystrokes("g g");
        assert_eq!(at(cx), Some(Stop::Chats), "the header buttons come first");
        cx.simulate_keystrokes("j j j j");
        assert_eq!(at(cx), Some(Stop::Input));
        cx.simulate_keystrokes("j");
        assert_eq!(at(cx), Some(Stop::Message(0)), "then each message");
        cx.simulate_keystrokes("j");
        assert_eq!(at(cx), Some(Stop::Link(0, "https://example.com/a".into())));
        cx.simulate_keystrokes("k k enter");
        let input = chat.read_with(cx, |c, cx| c.input.read(cx).focus_handle(cx));
        assert_eq!(focused(cx), Some(input), "Enter on the box types in it");
    });
}

#[test]
fn ctrl_enter_on_a_chat_link_opens_the_system_browser() {
    big_stack(|| {
        use crate::chat::Stop;
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let chat = ws.read_with(cx, |w, _| w.chat_panel.clone());
        cx.simulate_keystrokes("space a");
        settle(cx);
        chat.update(cx, |c, _| {
            let id = pabrica_core::ChatId::from("chat_1");
            c.convo.push_user(&id, "see https://example.com/a", None);
            c.convo.busy = false;
        });
        cx.simulate_keystrokes("escape g g j j j j j j");
        let at = chat.read_with(cx, |c, _| c.at());
        assert_eq!(at, Some(Stop::Link(0, "https://example.com/a".into())));
        cx.simulate_keystrokes("ctrl-enter");
        settle(cx);
        assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/a"));
    });
}

/// The task's status as the engine has it.
fn task_status(
    ws: &Entity<Workspace>,
    id: &pabrica_core::TaskId,
    cx: &mut VisualTestContext,
) -> pabrica_core::TaskStatus {
    let engine = ws.read_with(cx, |w, _| w.engine.clone());
    let Ok(pabrica_core::Reply::Task(t)) =
        engine.call_blocking(pabrica_core::Command::TaskGet { id: id.clone() })
    else {
        panic!("no task");
    };
    t.view.task.status
}

#[test]
fn a_approves_a_review_shift_c_reopens_and_shift_m_asks_once_to_merge() {
    big_stack(|| {
        use pabrica_core::{TaskKind, TaskStatus};
        let mut state = FakeState::sample();
        let find = |s: &FakeState, k: TaskKind, st: TaskStatus| {
            s.tasks
                .iter()
                .find(|t| t.kind == k && t.status == st)
                .unwrap()
                .id
                .clone()
        };
        let review = find(&state, TaskKind::HumanReview, TaskStatus::Waiting);
        let closed = find(&state, TaskKind::Research, TaskStatus::Closed);
        let merge = find(&state, TaskKind::HumanReview, TaskStatus::Waiting);
        let merge = state
            .tasks
            .iter_mut()
            .filter(|t| t.kind == TaskKind::HumanReview)
            .nth(1)
            .map_or(merge, |t| {
                t.kind = TaskKind::Merge;
                t.id.clone()
            });
        let row = (state.tasks.iter().find(|t| t.id == merge).unwrap())
            .row_id
            .clone();
        let pr = state.rows.iter().find_map(|r| r.pr.clone());
        (state.rows.iter_mut().find(|r| r.id == row).unwrap()).pr = pr;
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, state);
        open_detail(&ws, pabrica_core::EntityRef::Task(review.clone()), cx);
        cx.simulate_keystrokes("a");
        settle(cx);
        assert_eq!(
            task_status(&ws, &review, cx),
            TaskStatus::Closed,
            "a approved it"
        );
        open_detail(&ws, pabrica_core::EntityRef::Task(closed.clone()), cx);
        cx.simulate_keystrokes("shift-c");
        settle(cx);
        assert_ne!(
            task_status(&ws, &closed, cx),
            TaskStatus::Closed,
            "Shift+C reopened it"
        );
        open_detail(&ws, pabrica_core::EntityRef::Task(merge), cx);
        let dialog = |cx: &mut VisualTestContext| cx.update(|w, cx| w.has_active_dialog(cx));
        let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
        let (engine, inbox) = pabrica_core::EngineHandle::channel();
        pane.update(cx, |p, _| p.engine = engine.clone());
        ws.update(cx, |w, _| w.engine = engine);
        let mut asked = Vec::new();
        let mut merges = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            let mut sent = Vec::new();
            for e in inbox.requests.drain() {
                match e.command {
                    pabrica_core::Command::PrMerge { .. } => {
                        sent.push("merge".to_owned());
                        // Kept, as the engine keeps it, so the merge still waits.
                        asked.push(e.reply);
                    }
                    pabrica_core::Command::AppConfirm { allow, .. } => {
                        sent.push(format!("confirm {allow}"));
                    }
                    _ => {}
                }
            }
            sent
        };
        cx.simulate_keystrokes("shift-m shift-m");
        assert_eq!(merges(cx), ["merge"], "two presses, one merge");
        assert!(!dialog(cx), "the pane asks nothing itself");
        // The engine's answer to it: the one question.
        ws.update_in(cx, |w, window, cx| {
            let text = super::panels::confirm_text("Merge \"Fix login\"?", "pr.merge", true);
            w.confirm("c1".into(), text, false, window, cx);
        });
        settle_question(cx);
        assert!(dialog(cx));
        cx.simulate_keystrokes("enter");
        assert!(dialog(cx), "a stray Enter does not merge");
        assert!(merges(cx).is_empty());
        let at = cx.debug_bounds("confirm-Merge").expect("Merge").center();
        cx.simulate_click(at, Default::default());
        assert_eq!(merges(cx), ["confirm true"]);
        assert!(!dialog(cx), "one question only");
        assert_eq!(asked.len(), 1);
        // Once the engine has answered, for example with a refusal, it can be asked again.
        asked.clear();
        cx.run_until_parked();
        cx.simulate_keystrokes("shift-m");
        cx.run_until_parked();
        let again = (inbox.requests.drain())
            .filter(|e| matches!(e.command, pabrica_core::Command::PrMerge { .. }))
            .count();
        assert_eq!(again, 1);
    });
}

/// The API client's confirm has three buttons and can name many settings: all stay in the dialog.
#[test]
fn every_confirm_button_is_inside_the_dialog_at_any_size() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let long = format!(
            "{}: not set -> {}\n",
            "long.setting.name".repeat(9),
            "x".repeat(99)
        );
        let ask = format!(
            "An API client wants to {}\n{}",
            "change ".repeat(30),
            long.repeat(40)
        );
        for (w, h) in [(1100., 700.), (640., 420.), (2560., 1400.)] {
            for font in [12., 16., 28.] {
                cx.simulate_resize(gpui::size(gpui::px(w), gpui::px(h)));
                // Root sets the rem from the theme on every draw.
                cx.update(|_, cx| gpui_component::Theme::global_mut(cx).font_size = gpui::px(font));
                ws.update_in(cx, |ws, window, cx| {
                    let text = super::panels::confirm_text(&ask, "config.patch", false);
                    ws.confirm("c1".into(), text, true, window, cx);
                });
                cx.run_until_parked();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let dialog = cx.debug_bounds("dialog-0").expect("dialog drawn");
                for b in ["Deny", "Allow for 10 minutes", "Allow once"] {
                    let name: &'static str = format!("confirm-{b}").leak();
                    let at = cx.debug_bounds(name).expect(name);
                    assert!(
                        at.left() >= dialog.left()
                            && at.right() <= dialog.right()
                            && at.top() >= dialog.top()
                            && at.bottom() <= dialog.bottom(),
                        "{b} {at:?} outside {dialog:?} at {w}x{h}, font {font}"
                    );
                }
                cx.update(|window, cx| window.close_dialog(cx));
                cx.run_until_parked();
            }
        }
    });
}

/// Waits until a question that came up by itself takes answers.
fn settle_question(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    let half = std::time::Duration::from_millis(500);
    cx.executor().advance_clock(half);
    cx.run_until_parked();
    // It slides in, so its buttons are elsewhere until it is drawn again.
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// Every answer sent for a confirm: Merge and Cancel, Esc, and Enter off the buttons.
#[test]
fn my_merge_question_is_answered_by_its_buttons_and_esc_but_not_a_stray_enter() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let (engine, inbox) = pabrica_core::EngineHandle::channel();
        let ask = |mine: bool, cx: &mut VisualTestContext| {
            let engine = engine.clone();
            ws.update_in(cx, |w, window, cx| {
                w.engine = engine;
                let text = super::panels::confirm_text("Merge \"Fix login\"?", "pr.merge", mine);
                w.confirm("c1".into(), text, !mine, window, cx);
            });
            settle_question(cx);
        };
        let answers = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            inbox
                .requests
                .drain()
                .filter_map(|e| match e.command {
                    pabrica_core::Command::AppConfirm { allow, .. } => Some(allow),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let open = |cx: &mut VisualTestContext| cx.update(|w, cx| w.has_active_dialog(cx));
        for (button, allow) in [("confirm-Merge", true), ("confirm-Cancel", false)] {
            ask(true, cx);
            let at = cx.debug_bounds(button).expect(button).center();
            cx.simulate_click(at, Default::default());
            assert_eq!(answers(cx), [allow], "{button}");
        }
        ask(true, cx);
        cx.simulate_keystrokes("enter");
        assert!(open(cx), "Enter leaves the question open");
        assert_eq!(answers(cx), [] as [bool; 0]);
        cx.simulate_keystrokes("escape");
        assert!(!open(cx));
        assert_eq!(answers(cx), [false], "Esc cancels the merge");
        ask(false, cx);
        assert!(cx.debug_bounds("confirm-Allow once").is_some());
        cx.simulate_keystrokes("escape");
        assert_eq!(answers(cx), [] as [bool; 0], "closed, not answered");
        // It can open while I type, so a plain letter never answers it. Alt+T is also Todo.
        for (mine, keys, want) in [
            (true, "y", vec![]),
            (true, "alt-y", vec![true]),
            (false, "y", vec![]),
            (false, "alt-y", vec![true]),
            (false, "alt-n", vec![false]),
            (false, "alt-t", vec![true]),
        ] {
            ask(mine, cx);
            cx.simulate_keystrokes(keys);
            assert_eq!(answers(cx), want, "mine: {mine}, {keys}");
            assert_eq!(open(cx), want.is_empty(), "mine: {mine}, {keys}");
            cx.update(|window, cx| window.close_all_dialogs(cx));
            cx.run_until_parked();
        }
    });
}

#[test]
fn m_and_alt_e_pick_the_chat_model_and_effort() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let chat = ws.read_with(cx, |w, _| w.chat_panel.clone());
        cx.simulate_keystrokes("space a");
        settle(cx);
        cx.simulate_keystrokes("escape");
        let before = chat.read_with(cx, |c, _| (c.model.clone(), c.effort.clone()));
        cx.simulate_keystrokes("m alt-e");
        let after = chat.read_with(cx, |c, _| (c.model.clone(), c.effort.clone()));
        assert_ne!(before.0, after.0, "m picked the next model");
        assert_ne!(before.1, after.1, "Alt+E picked the next effort");
    });
}

/// `a` reassigns on the board and approves in the pane: neither may do the other's job.
#[test]
fn a_on_the_board_reassigns_a_plan_and_never_approves_it() {
    big_stack(|| {
        use pabrica_core::{BlockReason, Command, Reply, TaskKind, TaskStatus};
        let mut state = FakeState::sample();
        let t = (state.tasks.iter_mut())
            .find(|t| t.kind == TaskKind::HumanReview && t.status == TaskStatus::Waiting)
            .unwrap();
        t.kind = TaskKind::Plan;
        t.status = TaskStatus::Blocked;
        t.block = Some(BlockReason::PlanReview);
        t.assignee = Some(pabrica_core::AgentId::me());
        let plan = t.id.clone();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, state);
        // The pane shows the plan while the board has the keys.
        open_detail(&ws, pabrica_core::EntityRef::Task(plan.clone()), cx);
        let board = ws.read_with(cx, |w, _| w.board.clone());
        let focus = cx.update(|_, cx| board.focus_handle(cx));
        cx.update(|w, cx| w.focus(&focus, cx));
        let task = |cx: &mut VisualTestContext| {
            let engine = ws.read_with(cx, |w, _| w.engine.clone());
            let Ok(Reply::Task(t)) = engine.call_blocking(Command::TaskGet { id: plan.clone() })
            else {
                panic!("no task");
            };
            t.view.task
        };
        cx.simulate_keystrokes("a");
        settle_until(cx, |cx| !task(cx).is_assigned_to_me());
        let t = task(cx);
        assert!(!t.is_assigned_to_me(), "a reassigned it");
        assert_eq!(
            (t.status, t.block),
            (TaskStatus::Blocked, Some(BlockReason::PlanReview)),
            "the plan still waits for me"
        );
    });
}

#[test]
fn on_a_signoff_shift_b_starts_rejecting_the_first_waiting_decision() {
    big_stack(|| {
        use pabrica_core::TaskKind;
        let mut state = FakeState::sample();
        state.decisions[0].yolo.on_behalf_of_user = true;
        let row = state.decisions[0].row_id.clone();
        let t = state
            .tasks
            .iter_mut()
            .find(|t| t.row_id == row && t.kind == TaskKind::HumanReview)
            .unwrap();
        t.kind = TaskKind::Signoff;
        let id = t.id.clone();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, state);
        let pane = open_detail(&ws, pabrica_core::EntityRef::Task(id), cx);
        settle(cx);
        cx.simulate_keystrokes("shift-b");
        assert_ne!(focused(cx), Some(pane), "Shift+B opened the reject note");
    });
}

#[test]
fn alt_shift_arrows_resize_the_focused_panel_and_alt_j_k_move_a_pin() {
    big_stack(|| {
        use crate::panel::{self, Side};
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let sidebar = ws.read_with(cx, |w, _| w.sidebar.clone());
        let pin = |t: &str| pabrica_config::PinConfig {
            title: t.into(),
            url: format!("https://{t}.example.com"),
            icon: None,
        };
        sidebar.update(cx, |s, _| s.pins = vec![pin("a"), pin("b")]);
        let width =
            |side, cx: &mut VisualTestContext| cx.update(|_, cx| panel::panels(cx).get(side).width);
        cx.simulate_keystrokes("space 0");
        let before = width(Side::Sidebar, cx);
        cx.simulate_keystrokes("alt-shift-right");
        assert_eq!(
            width(Side::Sidebar, cx),
            before + panel::RESIZE_STEP,
            "widened"
        );
        cx.simulate_keystrokes("alt-shift-left alt-shift-left");
        assert_eq!(
            width(Side::Sidebar, cx),
            before - panel::RESIZE_STEP,
            "narrowed"
        );
        // The first pin sits right after the pages: Alt+J moves it below the second.
        let first = pabrica_core::Page::ALL.len();
        sidebar.update(cx, |s, _| s.cursor = first);
        cx.simulate_keystrokes("alt-j");
        let titles = sidebar.read_with(cx, |s, _| {
            s.pins.iter().map(|p| p.title.clone()).collect::<Vec<_>>()
        });
        assert_eq!(titles, ["b", "a"], "Alt+J moved the pin down");
        assert_eq!(
            sidebar.read_with(cx, |s, _| s.cursor),
            first + 1,
            "the cursor goes with it"
        );
        cx.simulate_keystrokes("alt-k");
        let titles = sidebar.read_with(cx, |s, _| {
            s.pins.iter().map(|p| p.title.clone()).collect::<Vec<_>>()
        });
        assert_eq!(titles, ["a", "b"], "Alt+K moved it back up");
        // With the detail pane focused, the keys resize it instead.
        let id = FakeState::sample().tasks[0].id.clone();
        open_detail(&ws, pabrica_core::EntityRef::Task(id), cx);
        let detail = width(Side::Detail, cx);
        cx.simulate_keystrokes("alt-shift-left");
        assert_eq!(
            width(Side::Detail, cx),
            detail - panel::RESIZE_STEP,
            "the pane narrowed"
        );
    });
}

/// The board is drawn again some time after a move, so a second press must not count from the old one.
#[test]
fn quick_presses_each_move_the_task_or_the_row() {
    big_stack(|| {
        use pabrica_core::{BoardFilter, Command, EntityRef, Reply};
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let (engine, board) = ws.read_with(cx, |w, _| (w.engine.clone(), w.board.clone()));
        let rows = || {
            let filter = BoardFilter::default();
            let Ok(Reply::Board(b)) = engine.call_blocking(Command::BoardGet { filter }) else {
                panic!("no board");
            };
            b.rows.into_iter().filter(|r| r.row.is_open())
        };
        let focus = cx.update(|_, cx| board.focus_handle(cx));
        cx.update(|w, cx| w.focus(&focus, cx));

        let row = rows().find(|r| r.tasks.len() > 2).unwrap();
        let task = row.tasks[0].task.id.clone();
        board.update(cx, |b, cx| {
            b.select_entity(&EntityRef::Task(task.clone()), cx)
        });
        cx.simulate_keystrokes("alt-shift-j alt-shift-j");
        settle(cx);
        let row = rows().find(|r| r.row.id == row.row.id).unwrap();
        let at = row.tasks.iter().position(|t| t.task.id == task);
        assert_eq!(at, Some(2), "two presses move the task two places");

        let first = rows().next().unwrap().row.id;
        board.update(cx, |b, cx| {
            b.select_entity(&EntityRef::Row(first.clone()), cx)
        });
        cx.simulate_keystrokes("alt-j alt-j");
        settle(cx);
        let at = rows().position(|r| r.row.id == first);
        assert_eq!(at, Some(2), "two presses move the row two places");
    });
}

#[test]
fn alt_shift_j_moves_the_selected_task_down_its_row() {
    big_stack(|| {
        let state = FakeState::sample();
        let row = state.rows[0].id.clone();
        let mut tasks: Vec<_> = state.tasks.iter().filter(|t| t.row_id == row).collect();
        tasks.sort_by_key(|t| t.order);
        let first = tasks[0].id.clone();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let board = ws.read_with(cx, |w, _| w.board.clone());
        board.update(cx, |b, cx| {
            b.select_entity(&pabrica_core::EntityRef::Task(first.clone()), cx)
        });
        let focus = cx.update(|_, cx| board.focus_handle(cx));
        cx.update(|w, cx| w.focus(&focus, cx));
        let order = |cx: &mut VisualTestContext| {
            let engine = ws.read_with(cx, |w, _| w.engine.clone());
            let Ok(pabrica_core::Reply::Task(t)) =
                engine.call_blocking(pabrica_core::Command::TaskGet { id: first.clone() })
            else {
                panic!("no task");
            };
            t.view.task.order
        };
        let before = order(cx);
        cx.simulate_keystrokes("alt-shift-j");
        settle_until(cx, |cx| order(cx) > before);
        assert!(order(cx) > before, "Alt+Shift+J moved it down");
    });
}

#[test]
fn the_key_sheet_lists_every_page_and_scrolls_by_key() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (_ws, cx) = open(&mut app);
        let board = cx.update(|_, cx| crate::key_sheet::page_lines(&["Board"], cx));
        assert!(
            board
                .iter()
                .any(|(h, k)| h == "Move row up" && k.contains("Alt+K")),
            "{board:?}"
        );
        let todo = cx.update(|_, cx| crate::key_sheet::page_lines(&["TodoList"], cx));
        assert!(todo.iter().any(|(h, _)| h == "Pick link"), "{todo:?}");
        cx.simulate_keystrokes("?");
        assert!(
            cx.update(|w, cx| w.has_active_dialog(cx)),
            "? opens the sheet"
        );
        cx.simulate_keystrokes("escape");
        let sheet = cx.update(crate::key_sheet::open);
        cx.update(|w, cx| w.draw(cx).clear(cx));
        let y =
            |cx: &mut VisualTestContext| sheet.read_with(cx, |s, _| f32::from(s.scroll.offset().y));
        cx.simulate_keystrokes("j j ctrl-d");
        cx.update(|w, cx| w.draw(cx).clear(cx));
        let down = y(cx);
        assert!(down < 0.0, "j and Ctrl+D scroll it: {down}");
        cx.simulate_keystrokes("g g");
        assert_eq!(y(cx), 0.0, "gg goes back to the top");
        cx.simulate_keystrokes("}");
        cx.update(|w, cx| w.draw(cx).clear(cx));
        assert!(y(cx) < 0.0, "}} brings the next row of columns up");
        cx.simulate_keystrokes("{");
        assert_eq!(y(cx), 0.0, "{{ goes back");
        cx.simulate_keystrokes("escape");
        assert!(!cx.update(|w, cx| w.has_active_dialog(cx)), "Esc closes it");
    });
}

#[test]
fn the_cursor_shows_full_in_the_pane_with_the_keys_and_dimmed_in_the_one_left() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let view = ws.read_with(cx, |w, _| w.board.clone());
        let board = cx.update(|_, cx| view.focus_handle(cx));
        cx.update(|window, cx| window.focus(&board, cx));
        settle(cx);
        assert!(view.read_with(cx, |b, _| b.keyed), "full on the board");
        cx.simulate_keystrokes("ctrl-h");
        settle(cx);
        assert_ne!(focused(cx), Some(board), "Ctrl+H went to the sidebar");
        assert!(!view.read_with(cx, |b, _| b.keyed), "dimmed once it left");
        let (full, dim) = cx.update(|_, cx| {
            (
                crate::theme::cursor_colors(true, cx),
                crate::theme::cursor_colors(false, cx),
            )
        });
        assert!(dim.0.a < full.0.a && dim.1.a < full.1.a, "{full:?} {dim:?}");
    });
}

#[test]
fn braces_jump_between_the_detail_panes_sections() {
    big_stack(|| {
        let state = FakeState::sample();
        let id = state.rows[0].id.clone();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        open_detail(&ws, pabrica_core::EntityRef::Row(id), cx);
        let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
        let y = |cx: &mut VisualTestContext| pane.read_with(cx, |p, _| p.cursor_y());
        assert_eq!(y(cx), 0.0, "the cursor shows on the first line at once");
        cx.simulate_keystrokes("}");
        settle(cx);
        let first = y(cx);
        assert!(first > 0.0, "}} goes to the first heading: {first}");
        cx.simulate_keystrokes("j j");
        let below = y(cx);
        cx.simulate_keystrokes("{");
        assert!(below > first, "{below} {first}");
        assert_eq!(y(cx), first, "{{ goes back to this section's heading");
        cx.simulate_keystrokes("{");
        assert_eq!(y(cx), first, "nothing before the first heading");
    });
}

#[test]
fn n_and_p_step_between_open_review_threads() {
    big_stack(|| {
        let state = FakeState::sample();
        let snapshot = state.prs[0].clone();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        open_detail(&ws, pabrica_core::EntityRef::Pr(snapshot.pr.clone()), cx);
        let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
        let comment = |body: &str| pabrica_core::Comment {
            id: String::new(),
            author: "sam".into(),
            is_bot: false,
            body_md: body.into(),
            created_at: chrono::Utc::now(),
            url: None,
        };
        let thread = |line: u32, resolved: bool| pabrica_core::ReviewThreadView {
            id: format!("t{line}"),
            path: Some("src/door.rs".into()),
            line: Some(line),
            resolved,
            comments: vec![comment(&"A long review note. ".repeat(30))],
        };
        let detail = pabrica_core::PrDetail {
            checks_cut: false,
            snapshot,
            author: "sam".into(),
            body_md: "The change.".into(),
            checks: vec![],
            threads: vec![thread(30, false), thread(5, true), thread(10, false)],
            comments: vec![],
            labels: vec![],
            from_cache: false,
            fetched_at: None,
            size: None,
            team_reviewers: None,
        };
        pane.update(cx, |p, cx| p.show_pr(detail, cx));
        settle(cx);
        let marks = pane.read_with(cx, |p, _| p.open_thread_ys());
        let ids: Vec<usize> = marks.iter().map(|(i, _)| *i).collect();
        assert_eq!(ids, vec![2, 0], "open threads only, in line order");
        let y = |cx: &mut VisualTestContext| pane.read_with(cx, |p, _| p.cursor_y());
        cx.simulate_keystrokes("n");
        settle(cx);
        let first = y(cx);
        assert!(first > 0.0, "n goes to the first open thread: {first}");
        cx.simulate_keystrokes("n");
        settle(cx);
        let second = y(cx);
        assert!(second > first, "n again goes to the next: {second}");
        cx.simulate_keystrokes("p");
        settle(cx);
        assert_eq!(y(cx), first, "p goes back to the one before");
    });
}

#[test]
fn enter_on_a_row_moves_the_keys_into_its_pane() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let view = ws.read_with(cx, |w, _| w.board.clone());
        let board = cx.update(|_, cx| view.focus_handle(cx));
        cx.update(|window, cx| window.focus(&board, cx));
        settle(cx);
        cx.simulate_keystrokes("enter");
        settle(cx);
        let pane = view
            .read_with(cx, |b, _| b.detail_pane())
            .expect("Enter opened the row");
        let pane = cx.update(|_, cx| pane.focus_handle(cx));
        assert_eq!(focused(cx), Some(pane), "the pane has the keys");
    });
}

#[test]
fn the_character_cursor_moves_over_the_text_and_v_y_copy_it() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let id = pabrica_core::RowId::from("row_feature");
        open_detail(&ws, pabrica_core::EntityRef::Row(id), cx);
        let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
        let caret = |cx: &mut VisualTestContext| pane.read_with(cx, |p, _| p.caret());
        // Down from the chips to the description.
        for _ in 0..20 {
            if caret(cx).unwrap().0.doc == "row-body" {
                break;
            }
            cx.simulate_keystrokes("j 0");
            settle(cx);
        }
        let (start, _) = caret(cx).unwrap();
        assert_eq!((start.doc.as_ref(), start.at), ("row-body", 0));
        cx.simulate_keystrokes("l l");
        assert_eq!(caret(cx).unwrap().0.at, 2, "l moves a character");
        cx.simulate_keystrokes("h");
        assert_eq!(caret(cx).unwrap().0.at, 1, "h moves back");
        cx.simulate_keystrokes("0 w");
        settle(cx);
        assert_eq!(caret(cx).unwrap().0.at, 4, "w goes to the next word");
        cx.simulate_keystrokes("v w h h");
        assert!(caret(cx).unwrap().1, "v selects");
        cx.simulate_keystrokes("y");
        let copied = cx.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(copied.as_deref(), Some("operators"));
        assert!(!caret(cx).unwrap().1, "y ends the selection");
        cx.simulate_keystrokes("shift-v y");
        let line = cx
            .read_from_clipboard()
            .and_then(|c| c.text())
            .unwrap_or_default();
        assert!(
            line.starts_with("Let operators edit"),
            "V copies the line: {line}"
        );
    });
}

#[test]
fn d_u_and_ctrl_f_b_page_the_detail_pane() {
    big_stack(|| {
        let state = FakeState::sample();
        let id = state.rows[0].id.clone();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        open_detail(&ws, pabrica_core::EntityRef::Row(id), cx);
        let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
        let y = |cx: &mut VisualTestContext| pane.read_with(cx, |p, _| p.cursor_y());
        cx.simulate_keystrokes("d");
        let half = y(cx);
        assert!(half > 0.0, "d goes half a page down: {half}");
        cx.simulate_keystrokes("u");
        assert_eq!(y(cx), 0.0, "u comes back up");
        cx.simulate_keystrokes("ctrl-f");
        assert!(y(cx) > half, "Ctrl+F goes a whole page: {}", y(cx));
        cx.simulate_keystrokes("ctrl-b");
        assert_eq!(y(cx), 0.0, "Ctrl+B comes back up");
        cx.simulate_keystrokes("pagedown");
        assert!(y(cx) > half, "PageDown goes a whole page: {}", y(cx));
        cx.simulate_keystrokes("pageup");
        assert_eq!(y(cx), 0.0, "PageUp comes back up");
    });
}

#[test]
fn braces_jump_between_settings_groups() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let settings = ws.read_with(cx, |w, _| w.settings.clone());
        cx.simulate_keystrokes("space s");
        settings.update(cx, |s, cx| s.show_section(Some("agents"), cx));
        settle(cx);
        cx.simulate_keystrokes("l");
        let first = focused(cx);
        cx.simulate_keystrokes("}");
        settle(cx);
        let sessions = focused(cx);
        assert_ne!(sessions, first, "}} goes to the Sessions group");
        cx.simulate_keystrokes("j");
        assert_ne!(focused(cx), sessions, "j moves on inside it");
        cx.simulate_keystrokes("{");
        assert_eq!(
            focused(cx),
            sessions,
            "{{ goes back to the group's first control"
        );
        cx.simulate_keystrokes("{");
        assert_eq!(focused(cx), first, "{{ again goes to the group before");
    });
}

/// The smallest window the app allows, with the row's pane open beside the board.
fn smallest_with_a_row_open(
    f: impl FnOnce(&Entity<Workspace>, &mut VisualTestContext) + Send + 'static,
) {
    big_stack(|| {
        let mut state = FakeState::sample();
        let id = pabrica_core::RowId::from("row_feature");
        let pr = state.rows.iter().find(|r| r.id == id).unwrap().pr.clone();
        for p in state.prs.iter_mut().filter(|p| Some(&p.pr) == pr.as_ref()) {
            p.mergeable = pabrica_core::Mergeable::Behind;
            p.checks = pabrica_core::CheckRollup::Success;
        }
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, state);
        cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(700.)));
        open_detail(&ws, pabrica_core::EntityRef::Row(id), cx);
        f(&ws, cx);
    });
}

#[test]
fn the_detail_panes_buttons_show_in_the_smallest_window() {
    smallest_with_a_row_open(|_, cx| {
        let head = cx.debug_bounds("detail-header").expect("header drawn");
        let icons = cx.debug_bounds("detail-icons").expect("icons drawn");
        assert!(icons.right() <= head.right(), "{icons:?} in {head:?}");
        let name = cx.debug_bounds("detail-ref").expect("Row R1 drawn");
        let yolo = cx.debug_bounds("detail-yolo-chip").expect("YOLO drawn");
        assert!(
            yolo.left() >= name.right() || yolo.top() >= name.bottom(),
            "YOLO {yolo:?} over {name:?}"
        );
    });
}

#[test]
fn toasts_keep_clear_of_the_open_pane_and_chat() {
    smallest_with_a_row_open(|ws, cx| {
        let toasts = ws.read_with(cx, |w, _| w.toasts.clone());
        let push = |id: &str, cx: &mut VisualTestContext| {
            let mut n = many_notifications().notifications.remove(0);
            (n.id, n.level) = (id.into(), pabrica_core::Level::Action);
            toasts.update(cx, |t, cx| t.push(n, cx));
            settle(cx);
        };
        let at = |name: &'static str, cx: &mut VisualTestContext| {
            cx.debug_bounds(name).unwrap_or_else(|| panic!("no {name}"))
        };
        push("a", cx);
        let (one, pane) = (at("toasts", cx), at("detail-header", cx));
        assert!(one.right() <= pane.left(), "{one:?} over {pane:?}");
        for id in ["b", "c", "d"] {
            push(id, cx);
        }
        let four = at("toast-line", cx);
        assert!(four.top() >= pane.bottom(), "{four:?} over {pane:?}");
        assert!(four.top() >= gpui::px(700. - 36.), "over cards: {four:?}");
        let keys = at("footer-keys", cx);
        assert!(keys.right() <= four.left(), "{four:?} over {keys:?}");
        // The big view leaves no room beside it: the line sits on the status bar.
        cx.update(crate::panel::toggle_modal);
        settle(cx);
        let big = at("toast-line", cx);
        assert!(
            big.top() >= gpui::px(700. - crate::panel::MODAL_MARGIN),
            "{big:?}"
        );
        cx.update(crate::panel::toggle_modal);
        cx.simulate_keystrokes("space a");
        settle(cx);
        let (line, chat) = (at("toast-line", cx), at("side-panel", cx));
        assert!(
            line.right() <= chat.left() || line.top() >= chat.bottom(),
            "{line:?} over {chat:?}"
        );
        cx.simulate_click(line.center(), gpui::Modifiers::none());
        settle(cx);
        assert!(
            ws.read_with(cx, |w, _| w.feed_open),
            "a click opens the feed"
        );
    });
}

/// Opens the feed on Mentions and pushes two waiting toasts, which fold into one line.
fn feed_on_mentions_with_two_toasts(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    ws.update_in(cx, |w, window, cx| {
        w.open_feed(Some(pabrica_core::NotifyGroup::Mentions), window, cx)
    });
    settle(cx);
    let toasts = ws.read_with(cx, |w, _| w.toasts.clone());
    for id in ["a", "b"] {
        let mut n = many_notifications().notifications.remove(0);
        (n.id, n.level) = (id.into(), pabrica_core::Level::Action);
        toasts.update(cx, |t, cx| t.push(n, cx));
    }
    settle(cx);
}

#[test]
fn a_click_on_the_folded_toasts_shows_every_notification() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        feed_on_mentions_with_two_toasts(&ws, cx);
        cx.simulate_keystrokes("/ z z z escape");
        settle(cx);
        let line = cx.debug_bounds("toast-line").expect("folded");
        cx.simulate_click(line.center(), gpui::Modifiers::none());
        settle(cx);
        ws.read_with(cx, |w, cx| {
            assert!(w.feed_open);
            assert_eq!(w.feed.read(cx).group, None, "all groups");
            assert!(!w.feed.read(cx).items.is_empty(), "the filter is cleared");
        });
    });
}

#[test]
fn a_press_on_a_toast_keeps_a_floating_feed_open_and_x_hides_one_toast() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        cx.update(crate::panel::toggle_feed_pin);
        feed_on_mentions_with_two_toasts(&ws, cx);
        let x = cx.debug_bounds("toast-line-close").expect("folded");
        cx.simulate_click(x.center(), gpui::Modifiers::none());
        settle(cx);
        assert!(ws.read_with(cx, |w, _| w.feed_open), "the feed stays");
        assert!(
            cx.debug_bounds("toast-card").is_some(),
            "the next takes its place"
        );
    });
}

/// Every button on a board card ends inside its card, with and without a pane beside the board.
#[test]
fn a_cards_buttons_stay_inside_it() {
    big_stack(|| {
        let row = pabrica_core::RowId::from("row_feature");
        let mut seen = std::collections::BTreeSet::new();
        for paused in [true, false] {
            let mut state = FakeState::sample();
            state.paused = paused;
            for a in &mut state.agents {
                a.name = "Release notes and documentation writer".into();
            }
            let agent = state
                .agents
                .iter()
                .find(|a| !a.is_human())
                .unwrap()
                .id
                .clone();
            let mut waiting = 0;
            for t in state.tasks.iter_mut().filter(|t| t.row_id == row) {
                match t.status {
                    pabrica_core::TaskStatus::Waiting => {
                        t.depends_on.clear();
                        waiting += 1;
                        if waiting == 1 {
                            t.assignee = Some(agent.clone());
                        }
                    }
                    pabrica_core::TaskStatus::Blocked => {
                        t.block = Some(pabrica_core::BlockReason::AgentFailed {
                            error: "exit 1".into(),
                        })
                    }
                    _ => {}
                }
            }
            let ids: Vec<_> = (state.tasks.iter().filter(|t| t.row_id == row))
                .map(|t| t.id.clone())
                .collect();
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, state);
            for (w, pane) in [(1100., false), (1600., false), (1600., true), (1100., true)] {
                cx.simulate_resize(gpui::size(gpui::px(w), gpui::px(950.)));
                if pane {
                    open_detail(&ws, pabrica_core::EntityRef::Row(row.clone()), cx);
                }
                settle(cx);
                for id in &ids {
                    let Some(card) = cx.debug_bounds(format!("card-{}", id.0).leak()) else {
                        continue;
                    };
                    for what in ["assign", "retry", "resume", "waits"] {
                        let Some(b) = cx.debug_bounds(format!("{what}-{}", id.0).leak()) else {
                            continue;
                        };
                        seen.insert(what);
                        assert!(
                            b.left() >= card.left() && b.right() <= card.right(),
                            "{what} on {} at {w} px, pane {pane}: {b:?} in {card:?}",
                            id.0
                        );
                    }
                }
                let card = cx.debug_bounds("row-card-0").expect("row card drawn");
                if let Some(b) = cx.debug_bounds("update-branch-0") {
                    assert!(b.right() <= card.right(), "{b:?} in {card:?}");
                }
            }
        }
        assert_eq!(seen.len(), 4, "every button was drawn: {seen:?}");
    });
}

/// The chat is about one PR while another is on screen: each card names the chat's own.
#[test]
fn a_card_names_where_it_posts_not_what_is_on_screen() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let pr = |repo: &str, number| {
            pabrica_core::EntityRef::Pr(pabrica_core::PrRef {
                provider: "github:github.com".into(),
                repo: repo.into(),
                number,
            })
        };
        let item = pabrica_core::EntityRef::WorkItem(pabrica_core::WorkItemRef {
            provider: "ado:tfs".into(),
            project: "Doors".into(),
            id: 1234,
        });
        cx.simulate_keystrokes("space a");
        settle(cx);
        let actions = [
            serde_json::json!({ "kind": "reply", "body": "Fixed." }),
            serde_json::json!({ "kind": "reply", "thread_id": "T1", "body": "Fixed." }),
            serde_json::json!({ "kind": "resolve", "thread_id": "T1", "body": "" }),
            serde_json::json!({ "kind": "description", "body": "New." }),
        ];
        let subjects = [
            (pr("acme/cc-workspaces", 490), "Posts to cc-workspaces#490"),
            (item, "Posts to AB#1234"),
        ];
        for (subject, line) in subjects {
            for action in &actions {
                let detail = serde_json::json!({
                    "chat": {
                        "id": "c1", "title": "t", "session": "s",
                        "updated_at": "2026-12-23T00:00:00Z", "subject": subject,
                    },
                    "messages": [{
                        "id": "m1", "chat": "c1", "role": "assistant", "text_md": "Draft.",
                        "at": "2026-12-23T00:00:00Z",
                        "proposals": [{ "id": "p1", "action": action, "state": "proposed" }],
                    }],
                });
                let screen = serde_json::json!({
                    "page": "prs", "focus": pr("acme/doors", 42), "focus_label": "PR #42 acme/doors",
                });
                ws.update(cx, |w, cx| {
                    w.chat_panel.update(cx, |c, cx| {
                        c.convo.load(serde_json::from_value(detail).unwrap());
                        c.set_context(serde_json::from_value(screen).unwrap(), cx);
                        cx.notify();
                    })
                });
                settle(cx);
                let to = cx
                    .debug_bounds(line)
                    .unwrap_or_else(|| panic!("no {line:?}: {action}"));
                let post = cx.debug_bounds("card-post").expect("the Post button");
                assert!(to.bottom() <= post.top(), "{to:?} above {post:?}");
                assert!(cx.debug_bounds("Posts to doors#42").is_none());
            }
        }
    });
}

#[test]
fn a_pinned_feed_docks_and_a_floating_one_closes_on_a_click_outside() {
    smallest_with_a_row_open(|ws, cx| {
        let open = |cx: &mut VisualTestContext| ws.read_with(cx, |w, _| w.feed_open);
        let at = |name: &'static str, cx: &mut VisualTestContext| {
            cx.debug_bounds(name).unwrap_or_else(|| panic!("no {name}"))
        };
        cx.simulate_keystrokes("space n n");
        settle(cx);
        let (panel, icons) = (at("side-panel", cx), at("feed-icons", cx));
        let page = gpui::px(crate::shell::PAGE_MIN_W);
        let sidebar = gpui::px(ws.read_with(cx, |w, cx| w.sidebar.read(cx).width(cx)));
        assert!(panel.left() >= sidebar + page, "the page keeps its width");
        assert!(panel.right() <= gpui::px(1100.), "{panel:?}");
        assert!(icons.right() <= panel.right(), "{icons:?} in {panel:?}");
        let outside = gpui::point(sidebar + gpui::px(4.), gpui::px(60.));
        cx.simulate_click(outside, gpui::Modifiers::none());
        settle(cx);
        assert!(open(cx), "a pinned feed stays on a click outside");
        cx.simulate_keystrokes("space n P");
        settle(cx);
        assert!(at("side-panel", cx).left() < sidebar + page, "floats over");
        cx.simulate_click(outside, gpui::Modifiers::none());
        settle(cx);
        assert!(!open(cx), "a floating feed closes on a click outside");
        cx.simulate_keystrokes("space n n");
        settle(cx);
        cx.simulate_keystrokes("space a");
        settle(cx);
        assert!(!open(cx), "one right-hand panel at a time (U8)");
    });
}

#[test]
fn a_board_cards_merge_line_fits_the_narrowest_card() {
    smallest_with_a_row_open(|_, cx| {
        let card = cx.debug_bounds("row-card-0").expect("card drawn");
        for part in ["merge-text-0", "update-branch-0"] {
            let b = cx.debug_bounds(part).unwrap_or_else(|| panic!("no {part}"));
            assert!(b.right() <= card.right(), "{part} {b:?} in {card:?}");
        }
    });
}

#[test]
fn the_row_title_takes_the_detail_panes_full_width() {
    big_stack(|| {
        let state = FakeState::sample();
        let id = state.rows[0].id.clone();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        open_detail(&ws, pabrica_core::EntityRef::Row(id), cx);
        let head = cx.debug_bounds("detail-header").expect("header drawn");
        let title = cx.debug_bounds("detail-title-line").expect("title drawn");
        assert!(
            title.origin.y > head.origin.y,
            "the title sits under the buttons"
        );
        assert!(
            title.size.width > head.size.width * 0.8,
            "title {title:?} in header {head:?}"
        );
    });
}

#[test]
fn a_files_tab_in_front_is_what_app_screen_reports_and_no_page_is_lit() {
    big_stack(|| {
        let state = FakeState::sample();
        let row = state.rows[0].id.clone();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        ws.update_in(cx, |w, window, cx| {
            w.open_files(row.clone(), "Door schedule editor".into(), window, cx)
        });
        settle(cx);
        let engine = ws.read_with(cx, |w, _| w.engine.clone());
        let Ok(pabrica_core::Reply::Screen(s)) =
            engine.call_blocking(pabrica_core::Command::AppScreen)
        else {
            panic!("no screen");
        };
        assert_eq!(s.tab.as_deref(), Some("Files tab: Door schedule editor"));
        assert_eq!(s.focus, Some(pabrica_core::EntityRef::Row(row)));
        let sidebar = ws.read_with(cx, |w, _| w.sidebar.clone());
        assert!(sidebar.read_with(cx, |s, _| s.tab_front), "no page is lit");
        ws.update(cx, |w, cx| w.switch_tab(None, cx));
        settle(cx);
        assert!(
            !sidebar.read_with(cx, |s, _| s.tab_front),
            "the page is lit again"
        );
    });
}

#[test]
fn a_devops_show_action_from_another_page_opens_the_view_it_names() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        for (name, view) in [
            (
                "devops::ShowDashboards",
                pabrica_core::DevopsView::Dashboards,
            ),
            ("devops::ShowPagerduty", pabrica_core::DevopsView::Pagerduty),
        ] {
            ws.update_in(cx, |w, window, cx| {
                w.go(pabrica_core::Route::Logs, window, cx);
                w.run_named(name, window, cx);
            });
            settle(cx);
            let (page, shown) = ws.read_with(cx, |w, cx| (w.page, w.devops.read(cx).view()));
            assert_eq!((page, shown), (pabrica_core::Page::Devops, view), "{name}");
        }
        assert_eq!(super::actions::devops_view_of("devops::ShowNothing"), None);
    });
}

#[test]
fn devops_show_pod_from_the_api_opens_the_pods_log_pane() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let engine = ws.read_with(cx, |w, _| w.engine.clone());
        let show = pabrica_core::Command::DevopsShowPod {
            context: "dev".into(),
            namespace: "doors".into(),
            name: "doors-api-1".into(),
        };
        engine.call_blocking(show).unwrap();
        let key = ("dev".into(), "doors".into(), "doors-api-1".into());
        settle_until(cx, |cx| {
            ws.read_with(cx, |w, cx| w.devops.read(cx).open_pod_key()) == Some(key.clone())
        });
        let (page, view, pod) = ws.read_with(cx, |w, cx| {
            let d = w.devops.read(cx);
            (w.page, d.view(), d.open_pod_key())
        });
        assert_eq!(page, pabrica_core::Page::Devops);
        assert_eq!(view, pabrica_core::DevopsView::Kubernetes);
        assert_eq!(pod, Some(key));
    });
}

#[test]
fn the_timesheet_page_has_the_keys_and_vim_style_leaves_it_d_and_u() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let page = ws.read_with(cx, |w, _| w.timesheet.clone());
        // A folder of its own: the page saves what the keys change.
        let d = tempfile::tempdir().unwrap();
        page.update(cx, |p, cx| {
            p.dir = d.path().to_path_buf();
            p.create_config(cx);
        });
        cx.simulate_keystrokes("space T");
        let focus = cx.update(|_, cx| page.focus_handle(cx));
        assert_eq!(focused(cx), Some(focus), "the page has the keys");
        cx.simulate_keystrokes("j d");
        let days = |cx: &mut VisualTestContext| page.read_with(cx, |p, _| p.week.day_types.len());
        assert_eq!(
            days(cx),
            1,
            "d marks the day, and is not the web tab's half page"
        );
        cx.simulate_keystrokes("space m d space m d space m d");
        assert_eq!(days(cx), 0, "the leader menu has the same keys");
    });
}

#[test]
fn a_page_change_from_the_api_closes_the_palette() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        ws.update_in(cx, |w, window, cx| w.open_palette(window, cx));
        settle(cx);
        assert!(
            cx.update(|w, cx| w.has_active_dialog(cx)),
            "the palette is open"
        );
        let engine = ws.read_with(cx, |w, _| w.engine.clone());
        let to_todo = pabrica_core::Command::AppNavigate {
            route: pabrica_core::Route::Todo,
        };
        engine.call_blocking(to_todo).unwrap();
        settle_until(cx, |cx| {
            ws.read_with(cx, |w, _| w.page) == pabrica_core::Page::Todo
        });
        assert!(!cx.update(|w, cx| w.has_active_dialog(cx)), "it closed");
    });
}

#[test]
fn web_tabs_scroll_by_ctrl_keys_in_vim_style() {
    use super::actions::web_scroll;
    assert_eq!(web_scroll(&keymap::WebPageDown), Some(0.9));
    assert_eq!(web_scroll(&keymap::WebPageUp), Some(-0.9));
    assert_eq!(web_scroll(&keymap::WebHalfDown), Some(0.5));
    assert_eq!(web_scroll(&keymap::WebHalfUp), Some(-0.5));
    assert_eq!(web_scroll(&keymap::GoBack), None);
    assert!(crate::webview::keys::scroll_script(0.5).contains("scroll(0.5)"));
    // With the keys in the page, its own script scrolls on the same keys.
    let js = crate::webview::keys::script(&Default::default(), true);
    for k in ["d", "u", "ctrl-f", "ctrl-b"] {
        assert!(js.contains(&format!("case '{k}'")), "{k}");
    }
}

#[test]
fn devops_logs_stays_on_devops() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        cx.simulate_keystrokes("space d");
        settle(cx);
        cx.simulate_keystrokes("ctrl-2");
        settle(cx);
        ws.read_with(cx, |w, cx| {
            assert_eq!(w.page, pabrica_core::Page::Devops);
            assert_eq!(w.devops.read(cx).view(), pabrica_core::DevopsView::Logs);
        });
    });
}

#[test]
fn a_shell_on_a_pr_review_row_fills_the_rows_terminal_tab() {
    big_stack(|| {
        let mut state = FakeState::sample();
        state.rows[0].kind = pabrica_core::RowKind::PrReview;
        let row = state.rows[0].id.clone();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, state);
        ws.update_in(cx, |w, window, cx| {
            let to = pabrica_core::Route::Entity(pabrica_core::EntityRef::Row(row));
            w.go(to, window, cx)
        });
        settle(cx);
        cx.simulate_keystrokes("ctrl-t");
        settle(cx);
        let b = cx.debug_bounds("detail-terminal").expect("the terminal");
        assert!(b.size.height > gpui::px(200.), "{b:?}");

        // One that fails says why and leaves the button that tries again.
        let pane = ws.read_with(cx, |w, _| w.detail.as_ref().expect("its pane").0.clone());
        pane.update(cx, |p, cx| {
            let term = p.terminal().expect("a shell").clone();
            let e = crate::terminal::TerminalEvent::Failed("No free clone".into());
            term.update(cx, |_, cx| cx.emit(e));
        });
        settle(cx);
        pane.read_with(cx, |p, _| {
            assert_eq!(p.messages().1.as_deref(), Some("No free clone"));
            assert!(p.terminal().is_none());
        });
        cx.simulate_keystrokes("ctrl-t");
        settle(cx);
        pane.read_with(cx, |p, _| assert!(p.terminal().is_some(), "tried again"));
    });
}

#[test]
fn a_card_held_up_by_its_row_names_the_task_and_w_opens_it() {
    big_stack(|| {
        let mut state = FakeState::sample();
        let row = state.rows[0].id.clone();
        let find = |s: &FakeState, status| {
            let t = (s.tasks.iter()).find(|t| t.row_id == row && t.status == status);
            t.unwrap().id.clone()
        };
        let asks = find(&state, pabrica_core::TaskStatus::Blocked);
        let held = find(&state, pabrica_core::TaskStatus::Waiting);
        (state.tasks.iter_mut().find(|t| t.id == held).unwrap())
            .depends_on
            .clear();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, state);
        settle(cx);
        assert!(
            cx.debug_bounds(format!("waits-{}", held.0).leak())
                .is_some(),
            "the card says so"
        );
        let board = ws.read_with(cx, |w, _| w.board.clone());
        board.update(cx, |b, cx| {
            b.select_entity(&pabrica_core::EntityRef::Task(held), cx)
        });
        let focus = cx.update(|_, cx| board.focus_handle(cx));
        cx.update(|w, cx| w.focus(&focus, cx));
        cx.simulate_keystrokes("w");
        settle(cx);
        board.read_with(cx, |b, _| {
            assert_eq!(
                b.selected_task(),
                Some(asks),
                "the one that asks me, not the running one"
            );
            assert!(b.has_detail(), "and its pane is open");
        });
    });
}

#[test]
fn a_todo_link_to_a_row_shows_its_short_ref() {
    big_stack(|| {
        let state = FakeState::sample();
        let personal = pabrica_core::RowId::from("row_personal");
        let row = state.rows.iter().find(|r| r.id == personal).unwrap();
        let short = row.short_ref();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, state);
        settle(cx);
        ws.read_with(cx, |w, cx| {
            let refs = &w.todo.read(cx).refs;
            assert_eq!(
                refs.get(&pabrica_core::EntityRef::Row(personal)),
                Some(&short)
            );
        });
    });
}

#[test]
fn log_empty_states_wrap_inside_a_narrow_window() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (_ws, cx) = open(&mut app);
        cx.simulate_resize(gpui::size(gpui::px(800.), gpui::px(800.)));
        for (keys, name) in [
            (["alt-b", "space l"], "logs-empty"),
            (["space d", "ctrl-2"], "devops-logs-empty"),
        ] {
            for k in keys {
                cx.simulate_keystrokes(k);
                settle(cx);
            }
            let b = cx
                .debug_bounds(name)
                .unwrap_or_else(|| panic!("{name} is not drawn"));
            assert!(
                b.right() <= gpui::px(800.),
                "{name} ends at {:?}",
                b.right()
            );
        }
    });
}

#[test]
fn the_rest_editor_is_left_with_the_pane_keys_in_any_mode() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.http"), "### A\nGET https://a\n").unwrap();
        let rest = ws.read_with(cx, |w, _| w.rest.clone());
        ws.update_in(cx, |w, window, cx| {
            w.go(pabrica_core::Route::Rest, window, cx)
        });
        settle(cx);
        rest.update_in(cx, |r, window, cx| {
            r.dir = d.path().to_path_buf();
            r.reload(window, cx);
        });
        let list = rest.read_with(cx, |r, _| r.list_focus.clone());
        for vim in [true, false] {
            rest.update(cx, |r, cx| r.set_vim(vim, cx));
            rest.update_in(cx, |r, window, cx| r.focus_editor(window, cx));
            settle(cx);
            let editor = cx.update(|_, cx| rest.focus_handle(cx));
            // Insert mode, or plain typing with the editor's vim keys off.
            cx.simulate_keystrokes("i ctrl-h");
            assert_eq!(
                focused(cx),
                Some(list.clone()),
                "Ctrl+H: the list (vim {vim})"
            );
            cx.simulate_keystrokes("ctrl-l");
            assert_eq!(
                focused(cx),
                Some(editor.clone()),
                "Ctrl+L: back to the editor"
            );
            cx.simulate_keystrokes("ctrl-k");
            assert_eq!(focused(cx), Some(list.clone()), "Ctrl+K: the pane before");
            cx.simulate_keystrokes("ctrl-j");
            assert_eq!(focused(cx), Some(editor.clone()), "Ctrl+J: the next pane");
            cx.simulate_keystrokes("ctrl-h ctrl-h");
            let sidebar = ws.read_with(cx, |w, _| w.sidebar.clone());
            assert!(
                cx.update(|w, cx| sidebar.focus_handle(cx).contains_focused(w, cx)),
                "Ctrl+H on the list: the sidebar"
            );
        }
        // A palette action goes to the pane last used: the list, on a file, so nothing is sent.
        rest.update(cx, |r, _| r.cursor = 0);
        ws.update_in(cx, |w, window, cx| {
            w.focus_page(window, cx);
            w.run_named("rest::Send", window, cx);
        });
        settle(cx);
        assert_eq!(focused(cx), Some(list.clone()));
        rest.read_with(cx, |r, _| assert!(!r.busy && r.response.is_none()));
        // The list is no text box, so the leader opens there.
        cx.update(|window, cx| window.focus(&list, cx));
        cx.simulate_keystrokes("space");
        assert!(ws.read_with(cx, |w, _| w.leader.is_some()));
    });
}

#[test]
fn a_middle_click_closes_any_app_tab_but_the_first() {
    use crate::middle_click::simulate;
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let rows = FakeState::sample().rows;
        ws.update_in(cx, |w, window, cx| {
            for (row, title) in [(&rows[0], "one"), (&rows[1], "two")] {
                w.open_files(row.id.clone(), title.into(), window, cx);
            }
            w.devops.update(cx, |d, _| d.pod_in_tab = true);
            w.open_pod_tab(cx);
            w.switch_tab(Some(1), cx);
        });
        settle(cx);
        let at = |cx: &mut VisualTestContext, name: &'static str| {
            cx.debug_bounds(name).expect(name).center()
        };
        let state = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |w, _| (w.tabs.len(), w.active_tab, w.term_active))
        };
        let (first, second) = (at(cx, "tab-web-0"), at(cx, "tab-web-1"));
        simulate(first, Some(second), cx);
        assert_eq!(state(cx), (3, Some(1), false), "let go over another tab");
        let app_tab = at(cx, "tab-app");
        simulate(app_tab, None, cx);
        assert_eq!(state(cx), (3, Some(1), false), "the first tab ignores it");

        simulate(first, None, cx);
        assert_eq!(state(cx), (2, Some(0), false), "the tab on show is kept");
        let x = cx.debug_bounds("tab-web-1").expect("the pod tab");
        let x = gpui::point(x.right() - gpui::px(20.), x.center().y);
        simulate(x, None, cx);
        assert_eq!(state(cx), (1, Some(0), false), "on the x too");
        ws.read_with(cx, |w, cx| {
            assert!(!w.devops.read(cx).pod_in_tab, "docked again, as its x does");
        });

        let row = pabrica_core::EntityRef::Row(rows[0].id.clone());
        ws.update_in(cx, |w, window, cx| w.open_preview(row, window, cx));
        settle(cx);
        let preview = at(cx, "tab-preview");
        simulate(preview, None, cx);
        assert!(ws.read_with(cx, |w, _| w.preview.is_none()));

        ws.update_in(cx, |w, window, cx| w.open_sign_in("dev", None, window, cx));
        settle(cx);
        let term = at(cx, "tab-term");
        simulate(term, None, cx);
        assert!(ws.read_with(cx, |w, _| w.term.is_none() && !w.term_active));
    });
}

#[test]
fn the_app_tabs_move_by_drag_and_key_and_a_click_gives_the_page_the_keys() {
    use crate::tab_strip::{drag, in_view};
    big_stack(|| {
        for style in [KeymapStyle::Vim, KeymapStyle::Default] {
            let mut app = gpui::TestAppContext::single();
            let mut state = FakeState::sample();
            let row = state.rows[0].clone();
            let ids: Vec<pabrica_core::RowId> =
                (0..9).map(|i| format!("row_{i}").as_str().into()).collect();
            for id in &ids {
                let mut r = row.clone();
                r.id = id.clone();
                state.rows.push(r);
            }
            let (ws, cx) = open_with(&mut app, state);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(600.)));
            ws.update_in(cx, |w, window, cx| {
                for (i, id) in ids.into_iter().enumerate() {
                    w.open_files(id, format!("a title that is long {i}"), window, cx);
                }
            });
            settle(cx);
            let names = |cx: &mut VisualTestContext| -> String {
                ws.read_with(cx, |w, _| {
                    let end = |t: &super::Tab| match t {
                        super::Tab::Files { title, .. } => title.chars().last(),
                        _ => None,
                    };
                    w.tabs.iter().filter_map(end).collect()
                })
            };
            let seen = |id: &str, cx: &mut VisualTestContext| {
                let strip = ws.read_with(cx, |w, _| w.strip.view());
                in_view(id.into(), strip, cx)
            };
            let page = |cx: &mut VisualTestContext| {
                settle(cx);
                ws.read_with(cx, |w, cx| match w.active_tab.and_then(|i| w.tabs.get(i)) {
                    Some(super::Tab::Files { view, .. }) => view.read(cx).tree_focus.clone(),
                    _ => w.page_focus(cx),
                })
            };
            let page = |cx: &mut VisualTestContext| {
                let f = page(cx);
                cx.update(|w, _| f.is_focused(w))
            };
            assert!(seen("tab-web-8", cx) && !seen("tab-app", cx), "{style:?}");
            cx.simulate_keystrokes("ctrl-tab");
            assert!(page(cx) && seen("tab-app", cx), "{style:?}");
            let click = |id: &'static str, cx: &mut VisualTestContext| {
                let at = cx.debug_bounds(id).unwrap().center();
                cx.simulate_click(at, gpui::Modifiers::default());
                assert!(page(cx), "{id} {style:?}");
                ws.read_with(cx, |w, _| w.active_tab)
            };
            assert_eq!(click("tab-web-0", cx), Some(0));
            assert_eq!(click("tab-app", cx), None);
            assert_eq!(click("tab-web-1", cx), Some(1));

            drag("tab-web-1", "tab-web-0", false, cx);
            assert_eq!(names(cx), "102345678", "{style:?}");
            drag("tab-web-1", "tab-app", false, cx);
            assert_eq!(names(cx), "012345678", "the app is still first");
            drag("tab-app", "tab-web-1", true, cx);
            assert_eq!(names(cx), "012345678", "the app does not move");
            assert_eq!(ws.read_with(cx, |w, _| w.active_tab), Some(1));
            cx.simulate_keystrokes("ctrl-alt-pagedown");
            assert_eq!(names(cx), "021345678", "{style:?}");
            cx.simulate_keystrokes("ctrl-alt-pageup ctrl-alt-pageup ctrl-alt-pageup");
            assert_eq!(names(cx), "102345678", "{style:?}");
            assert!(page(cx));

            // A temporary tab is at the right end.
            ws.update(cx, |w, cx| {
                while w.tabs.len() > 1 {
                    w.close_tab(1, cx)
                }
            });
            let e = pabrica_core::EntityRef::Row(row.id);
            ws.update_in(cx, |w, window, cx| w.open_preview(e, window, cx));
            settle(cx);
            let strip = ws.read_with(cx, |w, _| w.strip.view());
            let b = cx.debug_bounds("tab-preview").unwrap();
            assert!(
                (strip.right() - b.right()).abs() < gpui::px(16.),
                "{b:?} {strip:?}"
            );
        }
    });
}

/// Space opens the leader menu from the editor's normal mode, and the menu gets the next key.
#[test]
fn the_leader_and_the_tab_keys_work_from_the_files_editor_in_normal_mode() {
    big_stack(|| {
        let state = FakeState::sample();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "one two\n").unwrap();
        let id = state.rows[0].id.clone();
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open_with(&mut app, state);
        open_detail(&ws, pabrica_core::EntityRef::Row(id), cx);
        cx.simulate_keystrokes("f");
        settle(cx);
        let tabs =
            |cx: &mut VisualTestContext| ws.read_with(cx, |w, _| (w.tabs.len(), w.active_tab));
        assert_eq!(tabs(cx), (1, Some(0)));
        let files = ws.read_with(cx, |w, _| match &w.tabs[0] {
            super::Tab::Files { view, .. } => view.clone(),
            _ => panic!("no Files tab"),
        });
        files.update_in(cx, |f, window, cx| {
            f.open_for_test(dir.path(), "a.txt", window, cx)
        });
        settle(cx);
        files.update_in(cx, |f, window, cx| f.focus_for_test(window, cx));
        settle(cx);
        cx.simulate_keystrokes("i space escape");
        settle(cx);
        let text = |cx: &mut VisualTestContext| files.read_with(cx, |f, cx| f.text_for_test(cx));
        assert_eq!(text(cx), " one two\n", "insert mode types it");
        assert!(ws.read_with(cx, |w, _| w.leader.is_none()));
        cx.simulate_keystrokes("shift-h");
        settle(cx);
        assert_eq!(tabs(cx).1, None, "Shift+H goes to the tab before");

        cx.simulate_keystrokes("shift-l");
        settle(cx);
        assert_eq!(tabs(cx).1, Some(0));
        let tree = files.read_with(cx, |f, _| f.tree_focus.clone());
        assert_eq!(focused(cx), Some(tree), "the tab gets the keys");
        files.update_in(cx, |f, window, cx| f.focus_for_test(window, cx));
        cx.simulate_keystrokes("space");
        settle(cx);
        assert!(
            ws.read_with(cx, |w, _| w.leader.is_some()),
            "the leader menu"
        );
        cx.simulate_keystrokes("x");
        settle(cx);
        assert_eq!(text(cx), " one two\n", "x went to the menu");
        assert_eq!(tabs(cx), (0, None), "Space X closes the tab");
    });
}

#[test]
fn the_agent_of_a_task_is_picked_from_a_list_by_key() {
    big_stack(|| {
        use pabrica_core::{Command, Reply, TaskKind, TaskStatus};
        for style in [KeymapStyle::Vim, KeymapStyle::Default] {
            let mut state = FakeState::sample();
            let t = (state.tasks.iter_mut())
                .find(|t| t.kind == TaskKind::HumanReview && t.status == TaskStatus::Waiting)
                .unwrap();
            t.kind = TaskKind::Plan;
            t.status = TaskStatus::Blocked;
            t.block = Some(pabrica_core::BlockReason::PlanReview);
            t.assignee = Some(pabrica_core::AgentId::me());
            let id = t.id.clone();
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open_with(&mut app, state);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            open_detail(&ws, pabrica_core::EntityRef::Task(id.clone()), cx);
            cx.dispatch_action(keymap::detail::Assign);
            let dialog = |cx: &mut VisualTestContext| cx.update(|w, cx| w.has_active_dialog(cx));
            assert!(dialog(cx), "{style:?}");
            let mine = |cx: &mut VisualTestContext| {
                let engine = ws.read_with(cx, |w, _| w.engine.clone());
                let Ok(Reply::Task(t)) = engine.call_blocking(Command::TaskGet { id: id.clone() })
                else {
                    panic!("no task");
                };
                t.view.task.is_assigned_to_me()
            };
            cx.simulate_keystrokes("1");
            assert!(!dialog(cx), "{style:?}");
            settle_until(cx, |cx| !mine(cx));
            assert!(!mine(cx), "{style:?}");
        }
    });
}
