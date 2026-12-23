//! Copying text the mouse cannot select: right-click Copy entries and a copy button that
//! shows while the pointer is over its line.

use gpui::{
    ClipboardItem, ElementId, InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
    div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::{IconName, Sizable};

/// Right-click Copy entries, `(label, text)`: each puts its text on the clipboard.
pub fn menu(mut menu: PopupMenu, items: &[(&'static str, String)]) -> PopupMenu {
    for (label, text) in items {
        let text = text.clone();
        menu = menu.item(PopupMenuItem::new(*label).on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
        }));
    }
    menu
}

/// A copy button for `text`, hidden until the pointer is over the element in `group`.
pub fn hover_button(
    id: impl Into<ElementId>,
    group: impl Into<SharedString>,
    text: String,
) -> impl IntoElement {
    div()
        .flex_none()
        .invisible()
        .group_hover(group, |s| s.visible())
        .child(
            Button::new(id)
                .icon(IconName::Copy)
                .ghost()
                .xsmall()
                .tooltip("Copy  Y")
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                }),
        )
}
