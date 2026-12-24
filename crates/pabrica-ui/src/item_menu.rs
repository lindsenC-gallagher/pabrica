//! Shift+F10, and `g m` in vim style, open the right-click menu of the selected item. The library
//! opens the menu of what has the focus, and in a list the list has it, not the item.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use gpui::{App, Context, EntityId, FocusHandle, Global, InteractiveElement, IntoElement, Styled};
use gpui_component::menu::ShowContextMenu;

/// By view.
#[derive(Default)]
struct Items(RefCell<HashMap<EntityId, FocusHandle>>);
impl Global for Items {}

pub fn init(cx: &mut App) {
    cx.set_global(Items::default());
}

fn handle(id: EntityId, cx: &App) -> FocusHandle {
    match cx.try_global::<Items>() {
        Some(items) => {
            let mut items = items.0.borrow_mut();
            items.entry(id).or_insert_with(|| cx.focus_handle()).clone()
        }
        None => cx.focus_handle(),
    }
}

/// Goes in the selected item of `V`, inside the element with the `context_menu`.
pub fn here<V: 'static>(cx: &Context<V>) -> impl IntoElement + use<V> {
    let handle = handle(cx.entity_id(), cx);
    // No size, so no click lands on it and takes the focus from the list.
    gpui::div().absolute().size_0().track_focus(&handle)
}

/// Goes on the element of `V` that has the keys.
pub fn on_key<V: 'static, E: InteractiveElement>(el: E, cx: &Context<V>) -> E {
    let handle = handle(cx.entity_id(), cx);
    let busy = Cell::new(false);
    el.on_action(move |_: &ShowContextMenu, window, cx| {
        // It comes back here when the item has no menu.
        if !busy.replace(true) {
            handle.dispatch_action(&ShowContextMenu, window, cx);
        }
        busy.set(false);
    })
}
