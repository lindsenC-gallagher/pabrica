//! A row of a form that is longer than its box. When Tab gets to a control in it, the box scrolls
//! until the row shows. The kit has nothing for this.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    App, Div, ElementId, FocusHandle, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, RenderOnce, ScrollHandle, Styled as _, Window, canvas,
    prelude::FluentBuilder as _,
};

use crate::reading_cursor::bring_into_view;

#[derive(IntoElement)]
pub(crate) struct TabRow {
    id: ElementId,
    el: Div,
    scroll: ScrollHandle,
    home: FocusHandle,
}

/// `el` in the box that `scroll` scrolls. A click beside its controls gives the keys to `home`.
pub(crate) fn tab_row(
    id: impl Into<ElementId>,
    el: Div,
    scroll: &ScrollHandle,
    home: &FocusHandle,
) -> TabRow {
    TabRow {
        id: id.into(),
        el,
        scroll: scroll.clone(),
        home: home.clone(),
    }
}

impl RenderOnce for TabRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        type Last = Rc<RefCell<Option<FocusHandle>>>;
        let state =
            window.use_keyed_state(self.id, cx, |_, cx| (cx.focus_handle(), Last::default()));
        let (row, last) = state.read(cx).clone();
        let (inside, scroll, home) = (row.clone(), self.scroll, self.home);
        let here = row.contains_focused(window, cx);
        let see = canvas(
            move |b, window, cx| {
                let now = window
                    .focused(cx)
                    .filter(|_| inside.contains_focused(window, cx));
                // Once per control, so the keys that scroll can move it out of view again.
                if *last.borrow() == now {
                    return;
                }
                let moved = now.is_some() && window.last_input_was_keyboard();
                *last.borrow_mut() = now;
                if moved && !bring_into_view(&scroll, b) {
                    // This frame still has the old place.
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        );
        self.el
            .relative()
            .track_focus(&row)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                // A control under the mouse has taken the focus by now.
                if !window.default_prevented() {
                    window.focus(&home, cx);
                    window.prevent_default();
                }
            })
            .when(here, |d| d.debug_selector(|| "tab-row".into()))
            .child(see.absolute().inset_0())
    }
}

/// Presses `key` `n` times. Each row that gets the keys must show in `scroll`. Gives how many
/// times one did, and how far it scrolled at most.
#[cfg(test)]
pub(crate) fn walk(
    key: &str,
    n: usize,
    scroll: &ScrollHandle,
    cx: &mut gpui::VisualTestContext,
) -> (usize, gpui::Pixels) {
    let (mut rows, mut far) = (0, gpui::px(0.));
    for i in 0..n {
        cx.simulate_keystrokes(key);
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        if let Some(b) = cx.debug_bounds("tab-row") {
            let shown = crate::reading_cursor::in_view(scroll, b);
            assert!(shown, "{key} {i}: {b:?} in {:?}", scroll.bounds());
            rows += 1;
        }
        far = far.max(-scroll.offset().y);
    }
    (rows, far)
}

/// What `pick` copies once the menu key has opened a right-click menu, or the picker that stands in
/// for one. In vim style `g m` must do the same as Shift+F10.
#[cfg(test)]
pub(crate) fn menu_copies(pick: &str, cx: &mut gpui::VisualTestContext) -> Option<String> {
    let copied = menu_copies_by("shift-f10", pick, cx);
    if cx.update(|_, cx| cx.global::<crate::keymap::ActiveKeys>().vim()) {
        assert_eq!(menu_copies_by("g m", pick, cx), copied, "g m");
    }
    copied
}

#[cfg(test)]
fn menu_copies_by(key: &str, pick: &str, cx: &mut gpui::VisualTestContext) -> Option<String> {
    let press = |key: &str, cx: &mut gpui::VisualTestContext| {
        cx.simulate_keystrokes(key);
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
    };
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let had = cx.update(|window, cx| window.focused(cx));
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("none".into()));
    press(key, cx);
    let stack = cx.update(|window, _| window.context_stack());
    if !stack
        .iter()
        .any(|c| c.contains("PopupMenu") || c.contains("LinkPicker"))
    {
        return None;
    }
    pick.split(' ').for_each(|k| press(k, cx));
    let has = cx.update(|window, cx| window.focused(cx));
    assert_eq!(has, had, "{key}: the keys go back");
    cx.read_from_clipboard().and_then(|c| c.text())
}
