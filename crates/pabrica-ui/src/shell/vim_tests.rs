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
        let ways: &[&str] = if vim { &["d d", "space m d"] } else { &["d d"] };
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
fn space_m_moves_the_row_and_opens_the_new_row_form() {
    on_board(|ws, cx, vim| {
        if !vim {
            return;
        }
        let before = open_rows(ws, cx);
        pick(ws, &before[0], cx);
        cx.simulate_keystrokes("space m j");
        settle(cx);
        let down = open_rows(ws, cx);
        assert_eq!(down[1], before[0], "Space m j moves it down");
        cx.simulate_keystrokes("space m k");
        settle(cx);
        assert_eq!(open_rows(ws, cx), before, "Space m k moves it back");
        cx.simulate_keystrokes("space m n");
        settle(cx);
        assert!(asks(cx), "Space m n opens the form");
    });
}

/// Vim style has `g g` and `G` for the first and last row, as every list does. The graveyard is
/// `Space m g` there, and `g` in the default style.
#[test]
fn g_g_and_shift_g_go_to_the_first_and_last_row_in_vim_style() {
    on_board(|ws, cx, vim| {
        let board = ws.read_with(cx, |w, _| w.board.clone());
        let rows = open_rows(ws, cx);
        let shown = |cx: &mut VisualTestContext| board.read_with(cx, |b, _| b.graveyard_shown());
        let on = |cx: &mut VisualTestContext| board.read_with(cx, |b, _| b.selected_row());
        pick(ws, &rows[1], cx);
        let before = shown(cx);
        let mut press = |keys: &str| {
            cx.simulate_keystrokes(keys);
            settle(cx);
            (on(cx), shown(cx) != before)
        };
        let row = |i: usize| Some(rows[i].clone());
        let last = rows.len() - 1;
        if vim {
            assert_eq!(press("shift-g"), (row(last), false));
            assert_eq!(press("g g"), (row(0), false));
            assert_eq!(press("space m g"), (row(0), true));
        } else {
            assert_eq!(press("g"), (row(1), true));
            assert_eq!(press("g"), (row(1), false));
            assert_eq!(press("shift-g"), (row(1), false));
        }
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
fn a_collapsed_sidebar_opens_while_it_has_the_keys_and_collapses_after() {
    on_board(|ws, cx, vim| {
        if !vim {
            return;
        }
        let collapsed = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|_, cx| panel::panels(cx).sidebar.collapsed)
        };
        cx.update(|window, cx| panel::set_sidebar_collapsed(true, window, cx));
        for back in ["ctrl-k", "ctrl-l"] {
            cx.simulate_keystrokes("ctrl-j");
            settle(cx);
            assert!(!collapsed(cx), "it opens to be read");
            cx.simulate_keystrokes(back);
            settle(cx);
            assert!(collapsed(cx), "{back} collapses it again");
        }
        // Opened on purpose, it is still open when the keys leave.
        cx.simulate_keystrokes("space e");
        settle(cx);
        cx.simulate_keystrokes("ctrl-k");
        settle(cx);
        assert!(!collapsed(cx));
        assert_eq!(
            ws.update_in(cx, |w, window, cx| w.current_pane(window, cx)),
            Pane::Page
        );
    });
}

#[test]
fn space_in_a_web_page_opens_the_menu_beside_the_page_and_the_keys_go_back() {
    use crate::webview::{KeepTabs, PAGE_HAS_KEYS, PageMessage};
    on_board(|ws, cx, vim| {
        if !vim {
            return;
        }
        cx.update(|_, cx| cx.set_global(KeepTabs));
        let url = "https://example.com/";
        ws.update_in(cx, |w, window, cx| w.open_web(url.into(), window, cx));
        settle(cx);
        let pane = ws.read_with(cx, |w, cx| w.shown_web(cx)).unwrap();
        // What the page's script sends when Space is pressed in it.
        let space = |cx: &mut VisualTestContext| {
            PAGE_HAS_KEYS.set(true);
            pane.update(cx, |p, cx| p.on_page(PageMessage::Leader, cx));
            settle(cx);
            assert!(ws.read_with(cx, |w, _| w.leader.is_some()));
            assert!(!PAGE_HAS_KEYS.get(), "the menu reads the next key");
        };
        space(cx);
        let shown = pane.read_with(cx, |p, _| p.is_shown());
        assert_eq!(
            shown,
            crate::webview::cover::CUTS,
            "the page is still there"
        );
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(PAGE_HAS_KEYS.get(), "Esc gives the keys back");
        space(cx);
        cx.simulate_keystrokes("w >");
        settle(cx);
        assert!(PAGE_HAS_KEYS.get(), "so does a key that moves nothing");
        space(cx);
        cx.simulate_keystrokes("w h");
        settle(cx);
        assert!(!PAGE_HAS_KEYS.get());
        let pane_now = |cx: &mut VisualTestContext| {
            ws.update_in(cx, |w, window, cx| w.current_pane(window, cx))
        };
        assert_eq!(pane_now(cx), Pane::Sidebar, "Space w h leaves the page");
        cx.simulate_keystrokes("ctrl-l");
        settle(cx);
        assert_eq!(pane_now(cx), Pane::Page);
        assert!(PAGE_HAS_KEYS.get(), "and Ctrl+L goes back into it");
        space(cx);
        cx.simulate_keystrokes("r");
        settle(cx);
        assert_eq!(ws.read_with(cx, |w, _| w.page), Page::Rest, "Space r");
        assert!(!PAGE_HAS_KEYS.get());
        cx.simulate_keystrokes("ctrl-h space p");
        settle(cx);
        assert_eq!(ws.read_with(cx, |w, _| w.page), Page::Prs, "Space p");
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
