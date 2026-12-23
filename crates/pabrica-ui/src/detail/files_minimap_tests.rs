use super::files_disk_tests::{Tab, settle, with_tab};
use super::*;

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
