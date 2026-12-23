use super::files_disk_tests::{Tab, settle, with_tab};
use super::*;
use gpui::MouseButton;

/// Draws the window, twice, as the strip needs the size of the frame before.
fn draw(tab: &Tab, cx: &mut gpui::VisualTestContext) {
    for _ in 0..3 {
        cx.update(|w, cx| w.draw(cx).clear(cx));
        settle(tab, cx);
    }
}

#[test]
fn the_minimap_scrolls_to_a_click_and_makes_way_in_a_narrow_pane() {
    let text: &'static str = Box::leak("let a = 1;\n".repeat(400).into_boxed_str());
    with_tab(text.as_bytes(), |tab, cx| {
        cx.simulate_resize(gpui::size(px(1200.0), px(600.0)));
        draw(&tab, cx);
        let map = cx.debug_bounds("files-minimap").expect("drawn");
        let editor = tab.files.read_with(cx, |f, _| f.editor.clone()).unwrap();
        let top = |cx: &mut gpui::VisualTestContext| {
            editor.read_with(cx, |e, _| e.visible_row_range().unwrap().start)
        };
        assert_eq!(top(cx), 0);
        cx.simulate_click(map.center(), gpui::Modifiers::none());
        draw(&tab, cx);
        let at = top(cx);
        assert!((150..=200).contains(&at), "the middle of 400 lines: {at}");
        assert_eq!(editor.read_with(cx, |e, _| e.cursor()), 0);

        tab.files.update(cx, |f, cx| f.toggle_minimap(cx));
        draw(&tab, cx);
        assert!(cx.debug_bounds("files-minimap").is_none(), "Alt+M hides it");
        tab.files.update(cx, |f, cx| f.toggle_minimap(cx));
        cx.simulate_resize(gpui::size(px(600.0), px(600.0)));
        draw(&tab, cx);
        assert!(cx.debug_bounds("files-minimap").is_none(), "no room");
    });
}

/// Runs `body` with `text` open in a wide window, and the first line on screen.
fn with_map(
    text: String,
    body: impl FnOnce(&Tab, Entity<EditorState>, &mut gpui::VisualTestContext) + Send + 'static,
) {
    let text: &'static str = Box::leak(text.into_boxed_str());
    with_tab(text.as_bytes(), |tab, cx| {
        cx.simulate_resize(gpui::size(px(1200.0), px(600.0)));
        draw(&tab, cx);
        let editor = tab.files.read_with(cx, |f, _| f.editor.clone()).unwrap();
        body(&tab, editor, cx);
    });
}

fn top_line(editor: &Entity<EditorState>, cx: &mut gpui::VisualTestContext) -> usize {
    editor.read_with(cx, |e, _| files_minimap::on_screen(e).unwrap().0)
}

#[test]
fn a_text_selection_dragged_over_the_minimap_does_not_scroll() {
    with_map("let a = 1;\n".repeat(400), |tab, editor, cx| {
        let map = cx.debug_bounds("files-minimap").unwrap();
        let none = gpui::Modifiers::none();
        let code = gpui::point(map.left() - px(200.0), map.top() + px(40.0));
        cx.simulate_mouse_down(code, MouseButton::Left, none);
        cx.simulate_mouse_move(map.center(), MouseButton::Left, none);
        draw(tab, cx);
        assert_eq!(top_line(&editor, cx), 0);
        cx.simulate_mouse_up(map.center(), MouseButton::Left, none);
        // Let go outside the strip: the next drag over it is not the strip's either.
        cx.simulate_mouse_down(
            gpui::point(map.center().x, map.top() + px(1.0)),
            MouseButton::Left,
            none,
        );
        cx.simulate_mouse_up(code, MouseButton::Left, none);
        cx.simulate_mouse_down(code, MouseButton::Left, none);
        cx.simulate_mouse_move(map.center(), MouseButton::Left, none);
        draw(tab, cx);
        assert_eq!(top_line(&editor, cx), 0);
        cx.simulate_mouse_up(map.center(), MouseButton::Left, none);
        // One that starts on the strip scrolls.
        cx.simulate_mouse_down(map.center(), MouseButton::Left, none);
        cx.simulate_mouse_move(
            gpui::point(map.center().x, map.bottom() - px(2.0)),
            MouseButton::Left,
            none,
        );
        draw(tab, cx);
        assert!(top_line(&editor, cx) > 300);
    });
}

#[test]
fn a_click_on_the_minimap_finds_its_line_in_a_wrapped_or_folded_file() {
    /// Clicks where line 300 of 400 is drawn, and checks it is in the middle of the code.
    fn click(tab: &Tab, editor: &Entity<EditorState>, cx: &mut gpui::VisualTestContext) {
        draw(tab, cx);
        let map = cx.debug_bounds("files-minimap").unwrap();
        let at = gpui::point(map.center().x, map.top() + map.size.height * 0.75);
        cx.simulate_click(at, gpui::Modifiers::none());
        draw(tab, cx);
        editor.read_with(cx, |e, _| {
            let row = e.row_bounds(300).expect("on screen").center().y;
            let off = (row - e.input_bounds().center().y).abs();
            assert!(off < px(40.0), "{off} from the middle");
            // The box on the strip is over the same lines.
            let (from, to) = files_minimap::on_screen(e).unwrap();
            assert!((270..300).contains(&from) && (301..=330).contains(&to));
        });
    }
    let long = format!("{}\n", "word ".repeat(200)).repeat(100);
    with_map(long + &"let a = 1;\n".repeat(300), |tab, editor, cx| {
        tab.files.update_in(cx, |f, w, cx| f.toggle_wrap(w, cx));
        click(tab, &editor, cx);
    });
    let block = format!("a:\n{}", "  b: 1\n".repeat(199));
    with_map(block + &"c: 1\n".repeat(201), |tab, editor, cx| {
        editor.update(cx, |e, cx| {
            e.apply_highlighter_fold_candidates(
                vec![gpui_component::input::FoldRange::new(0, 199)],
                cx,
            );
            assert!(e.set_folded(0, true, cx));
        });
        click(tab, &editor, cx);
    });
}

#[test]
fn the_wheel_over_the_minimap_scrolls_the_code() {
    with_map("let a = 1;\n".repeat(400), |tab, editor, cx| {
        let map = cx.debug_bounds("files-minimap").unwrap();
        let wheel = |by: f32, cx: &mut gpui::VisualTestContext| {
            cx.simulate_event(gpui::ScrollEvent {
                position: map.center(),
                delta: gpui::ScrollDelta::Lines(gpui::point(0.0, by)),
                ..Default::default()
            });
            draw(tab, cx);
            top_line(&editor, cx)
        };
        let down = wheel(-10.0, cx);
        assert!((8..=11).contains(&down), "{down}");
        assert_eq!(wheel(50.0, cx), 0, "not past the start");
    });
}

#[test]
fn the_minimap_is_there_from_the_first_frame_of_the_next_file() {
    with_map("let a = 1;\n".repeat(400), |tab, _, cx| {
        cx.update(|w, cx| {
            tab.files.update(cx, |f, cx| {
                f.show(Path::new("b.txt"), "b\n".into(), None, w, cx);
                cx.notify();
            });
            w.draw(cx).clear(cx);
        });
        let map = cx.debug_bounds("files-minimap");
        assert!(map.is_some(), "the code would move sideways");
    });
}
