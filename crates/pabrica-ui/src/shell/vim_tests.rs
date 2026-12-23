//! Vim keys that the demo steps cannot press: chords on the board, panes and web tabs.

use gpui::VisualTestContext;
use pabrica_core::{BoardFilter, Command, Reply, RowId};

use super::keyboard_tests::{big_stack, open, settle};
use super::*;
use crate::keymap::KeymapStyle;

/// Runs `f` on the sample board, which has the keys, in each key style.
fn on_board(f: impl Fn(&Entity<Workspace>, &mut VisualTestContext, bool) + Send + 'static) {
    big_stack(move || {
        for style in [KeymapStyle::Vim, KeymapStyle::Default] {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| crate::keymap::apply(&Default::default(), style, cx));
            ws.update_in(cx, |w, window, cx| w.focus_page(window, cx));
            settle(cx);
            f(&ws, cx, style == KeymapStyle::Vim);
        }
    });
}

fn pick(ws: &Entity<Workspace>, id: &RowId, cx: &mut VisualTestContext) {
    let board = ws.read_with(cx, |w, _| w.board.clone());
    board.update(cx, |b, cx| b.select_entity(&EntityRef::Row(id.clone()), cx));
    settle(cx);
}

fn open_rows(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<RowId> {
    let engine = ws.read_with(cx, |w, _| w.engine.clone());
    let filter = BoardFilter::default();
    let Ok(Reply::Board(b)) = engine.call_blocking(Command::BoardGet { filter }) else {
        panic!("no board");
    };
    let open = b.rows.into_iter().filter(|r| r.row.is_open());
    open.map(|r| r.row.id).collect()
}

fn asks(cx: &mut VisualTestContext) -> bool {
    cx.update(|w, cx| w.has_active_dialog(cx))
}

#[test]
fn d_d_asks_before_it_closes_the_row_and_one_d_does_nothing() {
    on_board(|ws, cx, vim| {
        let before = open_rows(ws, cx);
        pick(ws, &before[0], cx);
        cx.simulate_keystrokes("d escape");
        settle(cx);
        assert!(!asks(cx), "one d");
        let ways: &[&str] = if vim { &["d d", "space w d"] } else { &["d d"] };
        for keys in ways {
            ws.update_in(cx, |w, window, cx| w.focus_page(window, cx));
            pick(ws, &before[0], cx);
            cx.simulate_keystrokes(keys);
            settle(cx);
            assert!(asks(cx), "{keys} asks");
            assert_eq!(open_rows(ws, cx), before, "{keys} closed it unasked");
            cx.simulate_keystrokes("escape");
            settle(cx);
            assert!(!asks(cx), "Esc after {keys}");
            assert_eq!(open_rows(ws, cx), before);
        }
    });
}

#[test]
fn space_w_moves_the_row_and_opens_the_new_row_form() {
    on_board(|ws, cx, vim| {
        if !vim {
            return;
        }
        let before = open_rows(ws, cx);
        pick(ws, &before[0], cx);
        cx.simulate_keystrokes("space w j");
        settle(cx);
        let down = open_rows(ws, cx);
        assert_eq!(down[1], before[0], "Space w j moves it down");
        cx.simulate_keystrokes("space w k");
        settle(cx);
        assert_eq!(open_rows(ws, cx), before, "Space w k moves it back");
        cx.simulate_keystrokes("space w n");
        settle(cx);
        assert!(asks(cx), "Space w n opens the form");
    });
}

/// On the board `g` is the graveyard, so there is no jump to the first or last row.
#[test]
fn g_g_on_the_board_leaves_the_graveyard_as_it_was_and_shift_g_moves_nothing() {
    on_board(|ws, cx, _| {
        let board = ws.read_with(cx, |w, _| w.board.clone());
        let rows = open_rows(ws, cx);
        pick(ws, &rows[0], cx);
        let shown = |cx: &mut VisualTestContext| board.read_with(cx, |b, _| b.graveyard_shown());
        let before = shown(cx);
        cx.simulate_keystrokes("g");
        settle(cx);
        assert_ne!(shown(cx), before);
        cx.simulate_keystrokes("g");
        settle(cx);
        assert_eq!(shown(cx), before);
        cx.simulate_keystrokes("shift-g");
        settle(cx);
        assert_eq!(shown(cx), before);
        let on = board.read_with(cx, |b, _| b.selected_row());
        assert_eq!(on.as_ref(), Some(&rows[0]));
    });
}

#[test]
fn ctrl_j_and_ctrl_k_go_round_the_panes_in_vim_style() {
    on_board(|ws, cx, vim| {
        if !vim {
            return;
        }
        let rows = open_rows(ws, cx);
        pick(ws, &rows[0], cx);
        cx.simulate_keystrokes("enter");
        settle(cx);
        ws.update_in(cx, |w, window, cx| w.focus_pane(Pane::Page, window, cx));
        settle(cx);
        let mut go = |keys: &'static str| {
            cx.simulate_keystrokes(keys);
            settle(cx);
            ws.update_in(cx, |w, window, cx| w.current_pane(window, cx))
        };
        let round = ["ctrl-j", "ctrl-j", "ctrl-j"].map(&mut go);
        assert_eq!(round, [Pane::Right, Pane::Sidebar, Pane::Page]);
        let back = ["ctrl-k", "ctrl-k", "ctrl-k"].map(&mut go);
        assert_eq!(back, [Pane::Sidebar, Pane::Right, Pane::Page]);
    });
}

#[test]
fn i_gives_a_web_tab_the_keys_and_its_release_gives_them_back() {
    use crate::webview::{KeepTabs, PAGE_HAS_KEYS, PageMessage};
    on_board(|ws, cx, vim| {
        cx.update(|_, cx| cx.set_global(KeepTabs));
        let url = "https://example.com/";
        ws.update_in(cx, |w, window, cx| w.open_web(url.into(), window, cx));
        settle(cx);
        PAGE_HAS_KEYS.set(false);
        cx.simulate_keystrokes("i");
        settle(cx);
        assert_eq!(PAGE_HAS_KEYS.get(), vim, "i is a vim key");
        // Ctrl+\\ Ctrl+N is read by the page's own script, which sends this.
        let pane = ws.read_with(cx, |w, cx| w.shown_web(cx)).unwrap();
        pane.update(cx, |p, cx| p.on_page(PageMessage::Release, cx));
        settle(cx);
        assert!(!PAGE_HAS_KEYS.get());
        if vim {
            cx.simulate_keystrokes("space b");
            settle(cx);
            let tab = ws.read_with(cx, |w, _| w.active_tab);
            assert_eq!(
                tab, None,
                "the app has the keys again: Space b shows the board"
            );
        }
    });
}
