//! In vim style the cursor of a pane you read is a block over one character, which stays readable.

use gpui::{Bounds, Entity, Focusable as _, Hsla, Pixels, VisualTestContext};
use gpui_component::WindowExt as _;
use pabrica_core::fixtures::FakeState;
use pabrica_core::{EntityRef, TaskKind};

use super::answers::STYLES;
use super::{big_stack, open, open_detail, open_with, settle};
use crate::detail::DetailPane;
use crate::detail::caret::{TextCursor, block_colors};
use crate::keymap::{self, KeymapStyle};

/// What is painted in the block's colour at the cursor, as (box, letter under it).
#[track_caller]
fn block(
    read: impl Fn(&mut VisualTestContext, &dyn Fn(&TextCursor, &gpui::App) -> Found) -> Found,
    cx: &mut VisualTestContext,
) -> (Bounds<Pixels>, String) {
    let from = std::panic::Location::caller();
    settle(cx);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let seen = std::cell::RefCell::new(String::new());
    let found = read(cx, &|c, cx| {
        *seen.borrow_mut() = format!("{:?} {:?}", c.at, c.bounds(cx));
        let at = c.at.as_ref()?;
        Some((c.bounds(cx)?, c.letter(cx)?, at.doc.to_string()))
    });
    let (at, letter, _) =
        found.unwrap_or_else(|| panic!("no cursor on a text, from {}: {:?}", from, seen.borrow()));
    let (painted, back): (Vec<_>, Hsla) = cx.update(|window, cx| {
        let quads = window.painted_quads().into_iter();
        (quads.collect(), block_colors(true, cx).0)
    });
    let scale = cx.update(|window, _| window.scale_factor());
    let on_it = painted.iter().filter(|q| {
        let b = q.bounds;
        let near =
            |a: gpui::ScaledPixels, b: Pixels| (a.as_f32() / scale - f32::from(b)).abs() < 2.;
        near(b.origin.x, at.left())
            && near(b.origin.y, at.top())
            && (near(b.size.width, at.size.width)
                // Markdown says where a letter starts, with no width.
                || at.size.width == gpui::px(0.) && b.size.width.as_f32() < 40.)
    });
    let on_it: Vec<_> = on_it.filter_map(|q| q.background.as_solid()).collect();
    assert!(on_it.contains(&back), "no block at {at:?}: {on_it:?}");
    (at, letter)
}

type Found = Option<(Bounds<Pixels>, String, String)>;
/// Runs a check on the cursor of a pane.
type Read = Box<dyn Fn(&mut VisualTestContext, &dyn Fn(&TextCursor, &gpui::App) -> Found) -> Found>;

fn in_pane(pane: &Entity<DetailPane>) -> Read {
    let pane = pane.clone();
    Box::new(move |cx, see| pane.read_with(cx, |p, cx| see(p.chars(), cx)))
}

fn detail(
    state: FakeState,
    e: EntityRef,
    style: KeymapStyle,
    test: impl FnOnce(Entity<DetailPane>, &mut VisualTestContext),
) {
    let mut app = gpui::TestAppContext::single();
    let (ws, cx) = open_with(&mut app, state);
    cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
    open_detail(&ws, e, cx);
    let pane = ws.read_with(cx, |w, _| w.detail.as_ref().unwrap().0.clone());
    test(pane, cx);
}

#[test]
fn the_detail_panes_cursor_is_a_block_on_one_letter_in_vim_style() {
    big_stack(|| {
        for style in STYLES {
            let state = FakeState::sample();
            let task = state
                .tasks
                .iter()
                .find(|t| t.kind == TaskKind::Plan)
                .unwrap();
            let status = task.status.label().to_owned();
            let e = EntityRef::Task(task.id.clone());
            detail(state, e, style, |pane, cx| {
                if style == KeymapStyle::Default {
                    let (_, letter) = cx.update(|_, cx| block_colors(true, cx));
                    assert_eq!(letter, None, "the default style keeps its faint block");
                    let at = pane.read_with(cx, |p, _| p.caret());
                    assert!(at.is_none_or(|(c, _)| !c.doc.starts_with("words:")));
                    return;
                }
                let read = in_pane(&pane);
                let (start, letter) = block(&read, cx);
                assert_eq!(letter, status[..1], "it starts on the first chip");
                assert!(
                    start.size.width < gpui::px(20.),
                    "one letter wide: {start:?}"
                );
                cx.simulate_keystrokes("l");
                let (next, letter) = block(&read, cx);
                assert_eq!(letter, status[1..2]);
                assert!(next.left() > start.left() && next.top() == start.top());
                cx.simulate_keystrokes("h");
                assert_eq!(block(&read, cx).0, start, "h comes back");
                cx.simulate_keystrokes("e");
                let (_, letter) = block(&read, cx);
                let word = status.split(' ').next().unwrap();
                assert_eq!(
                    letter,
                    word[word.len() - 1..],
                    "e goes to the end of the word"
                );
                cx.simulate_keystrokes("b");
                assert_eq!(block(&read, cx).0, start, "b goes to the start of the word");
                cx.simulate_keystrokes("$");
                let (end, _) = block(&read, cx);
                assert!(
                    end.left() > next.left(),
                    "$ goes on to the last chip of the line"
                );
                assert!((end.top() - start.top()).abs() < gpui::px(2.));
                cx.simulate_keystrokes("0");
                assert_eq!(block(&read, cx).0, start);
                cx.simulate_keystrokes("l l j");
                let (below, _) = block(&read, cx);
                assert!(below.top() > start.top(), "j goes to the line below");
                cx.simulate_keystrokes("k");
                let (back, _) = block(&read, cx);
                assert_eq!(back.top(), start.top());
                assert!(
                    (back.left() - next.left()).abs() < gpui::px(12.),
                    "k keeps the column"
                );
            });
        }
    });
}

#[test]
fn i_edits_and_shift_b_sends_back_in_vim_style_and_the_chips_say_so() {
    big_stack(|| {
        for style in STYLES {
            let state = FakeState::sample();
            let e = EntityRef::Row(state.rows[0].id.clone());
            detail(state, e, style, |_, cx| {
                let vim = style == KeymapStyle::Vim;
                let label = |a: &dyn gpui::Action, cx: &mut VisualTestContext| {
                    cx.update(|_, cx| crate::detail::key_of(a, cx))
                };
                let edit = label(&keymap::detail::Edit, cx);
                assert_eq!(edit, if vim { "I" } else { "E" });
                let back = label(&keymap::detail::SendBack, cx);
                assert_eq!(back, if vim { "Shift+B" } else { "B" });
                cx.simulate_keystrokes(if vim { "i" } else { "e" });
                settle(cx);
                let typing = cx.update(|window, cx| window.has_focused_input(cx));
                assert!(typing, "{style:?}: the title box is open");
            });
        }
    });
}

#[test]
fn the_key_sheet_has_the_block_too() {
    big_stack(|| {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (_, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            let sheet = cx.update(crate::key_sheet::open);
            settle(cx);
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(1));
            let read = |cx: &mut VisualTestContext,
                        see: &dyn Fn(&TextCursor, &gpui::App) -> Found| {
                sheet.read_with(cx, |s, cx| see(&s.chars, cx))
            };
            let y = |cx: &mut VisualTestContext| sheet.read_with(cx, |s, _| s.scroll.offset().y);
            if style == KeymapStyle::Default {
                settle(cx);
                assert!(sheet.read_with(cx, |s, _| s.chars.at.is_none()));
                cx.simulate_keystrokes("j");
                assert!(y(cx) < gpui::px(0.), "j scrolls as before");
                continue;
            }
            let (start, _) = block(read, cx);
            cx.simulate_keystrokes("j w");
            let (at, _) = block(read, cx);
            assert!(at.top() > start.top());
            assert_eq!(y(cx), gpui::px(0.), "j moves the cursor, not the page");
            cx.simulate_keystrokes("shift-g");
            settle(cx);
            block(read, cx);
            assert!(y(cx) < gpui::px(0.), "G goes to the end");
            cx.simulate_keystrokes("g g");
            settle(cx);
            assert_eq!(block(read, cx).0.top(), start.top());
        }
    });
}

#[test]
fn ask_claude_scrolls_from_its_last_line_as_soon_as_i_leave_the_box() {
    big_stack(|| {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            cx.dispatch_action(keymap::NewChat);
            settle(cx);
            let chat = ws.read_with(cx, |w, _| w.chat_panel.clone());
            let messages: Vec<_> = (0..12)
                .map(|i| {
                    serde_json::json!({ "id": format!("m{i}"), "chat": "c1", "role": "assistant",
                        "text_md": "A line.\n\n".repeat(20), "at": "2026-12-24T00:00:00Z" })
                })
                .collect();
            let detail = serde_json::json!({
                "chat": { "id": "c1", "title": "t", "session": "s",
                    "updated_at": "2026-12-24T00:00:00Z" },
                "messages": messages,
            });
            chat.update(cx, |c, cx| {
                c.convo.load(serde_json::from_value(detail).unwrap());
                c.scroll.scroll_to_bottom();
                cx.notify();
            });
            settle(cx);
            let y = |cx: &mut VisualTestContext| {
                chat.read_with(cx, |c, _| c.scroll.offset().y.as_f32())
            };
            let bottom = y(cx);
            assert!(bottom < -500., "{bottom}");
            match style {
                KeymapStyle::Vim => cx.simulate_keystrokes("escape"),
                // Esc closes the panel in this style, so Tab is the way out of the box.
                KeymapStyle::Default => {
                    cx.update(|window, cx| window.focus(&chat.focus_handle(cx), cx))
                }
            }
            settle(cx);
            assert!((y(cx) - bottom).abs() < 60., "the view does not jump");
            cx.simulate_keystrokes("k k k k k k k k k k k k k k k k k k k k k k k k k k k k k k");
            settle(cx);
            let up = y(cx);
            assert!(up > bottom + 100., "k scrolls up: {bottom} to {up}");
            cx.simulate_keystrokes("j j j j j j j j j j j j j j j j j j j j j j j j j j j j j j");
            settle(cx);
            assert!(y(cx) < up - 100., "j scrolls down");
        }
    });
}

#[test]
fn a_new_chat_is_not_replaced_by_the_last_one() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        let chat = ws.read_with(cx, |w, _| w.chat_panel.clone());
        let empty = |cx: &mut VisualTestContext| {
            chat.read_with(cx, |c, _| c.is_new() && c.convo.chat.is_none())
        };
        cx.dispatch_action(keymap::NewChat);
        settle(cx);
        assert!(empty(cx));
        // As after a restart, when the last chat loads late.
        chat.update(cx, |c, cx| c.load_latest(cx));
        settle(cx);
        assert!(empty(cx));
        ws.update_in(cx, |w, window, cx| {
            w.close_chat(window, cx);
            w.open_chat(window, cx);
        });
        settle(cx);
        assert!(empty(cx), "still the new one");
    });
}

#[test]
fn ask_claude_reads_its_messages_letter_by_letter_in_vim_style() {
    big_stack(|| {
        use crate::chat::Stop;
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            cx.dispatch_action(keymap::NewChat);
            settle(cx);
            let chat = ws.read_with(cx, |w, _| w.chat_panel.clone());
            let message = |id: &str, role: &str, text: &str| {
                serde_json::json!({ "id": id, "chat": "c1", "role": role, "text_md": text,
                    "at": "2026-12-23T00:00:00Z" })
            };
            let detail = serde_json::json!({
                "chat": { "id": "c1", "title": "t", "session": "s",
                    "updated_at": "2026-12-23T00:00:00Z" },
                "messages": [message("m0", "user", "What now?"),
                    message("m1", "assistant", "First line.\n\nSecond line.")],
            });
            chat.update(cx, |c, cx| {
                c.convo.load(serde_json::from_value(detail).unwrap());
                cx.notify();
            });
            cx.update(|window, cx| window.focus(&chat.focus_handle(cx), cx));
            settle(cx);
            cx.simulate_keystrokes("g g j j j j");
            settle(cx);
            let at = |cx: &mut VisualTestContext| chat.read_with(cx, |c, _| c.at());
            assert_eq!(at(cx), Some(Stop::Input));
            cx.simulate_keystrokes("j");
            assert_eq!(at(cx), Some(Stop::Message(0)));
            if style == KeymapStyle::Default {
                cx.simulate_keystrokes("j");
                assert_eq!(at(cx), Some(Stop::Message(1)), "by message, as before");
                assert!(chat.read_with(cx, |c, _| c.chars.at.is_none()));
                continue;
            }
            let read = |cx: &mut VisualTestContext,
                        see: &dyn Fn(&TextCursor, &gpui::App) -> Found| {
                chat.read_with(cx, |c, cx| see(&c.chars, cx))
            };
            assert_eq!(block(read, cx).1, "W");
            cx.simulate_keystrokes("w e");
            assert_eq!(block(read, cx).1, "w", "the end of `now`");
            cx.simulate_keystrokes("j 0");
            assert_eq!(
                at(cx),
                Some(Stop::Message(1)),
                "j goes on in the next message"
            );
            assert_eq!(block(read, cx).1, "F");
            cx.simulate_keystrokes("j");
            assert_eq!(block(read, cx).1, "S", "and to its next line");
            cx.simulate_keystrokes("$ b");
            assert_eq!(block(read, cx).1, "l");
            cx.simulate_keystrokes("0 k k");
            assert_eq!(at(cx), Some(Stop::Message(0)));
            cx.simulate_keystrokes("k");
            assert_eq!(at(cx), Some(Stop::Input), "k at the top goes to the box");
            settle(cx);
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let blocks = cx.update(|window, cx| {
                let colors = [true, false].map(|on| block_colors(on, cx).0);
                (window.painted_quads().into_iter())
                    .filter(|q| colors.iter().any(|c| q.background == (*c).into()))
                    .filter(|q| q.bounds.size.width.as_f32() < 60.)
                    .count()
            });
            assert_eq!(blocks, 0, "no second cursor in the text");
        }
    });
}
