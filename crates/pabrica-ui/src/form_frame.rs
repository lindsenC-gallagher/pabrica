//! A form in a dialog: its buttons always show, and the fields scroll above them in a low window.

use gpui::{
    AnyElement, App, Div, Entity, InteractiveElement as _, IntoElement, KeyBinding,
    KeyBindingContextPredicate, ParentElement as _, Styled as _, Window, div, px,
};
use gpui_component::input::{Input, InputState};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};

/// What a dialog leaves free above and below it, with its border.
const AROUND: f32 = 36.0;

const CONTEXT: &str = "FormDialog";

/// In a form, Tab goes on to the next field from a box of many lines too, where the library types
/// a tab and holds you there.
pub fn tab_keys(cx: &App) -> Vec<KeyBinding> {
    let inside = KeyBindingContextPredicate::parse(&format!("{CONTEXT} > Input"));
    let Ok(inside) = inside.map(std::rc::Rc::new) else {
        return Vec::new();
    };
    let keys = [("tab", "root::Tab"), ("shift-tab", "root::TabPrev")].into_iter();
    keys.filter_map(|(key, name)| {
        let action = cx.build_action(name, None).ok()?;
        KeyBinding::load(key, action, Some(inside.clone()), false, None, cx).ok()
    })
    .collect()
}

/// A small box with its name inside, as the placeholder goes once the box is filled.
pub fn named_box(name: &'static str, state: &Entity<InputState>, cx: &App) -> Input {
    let label = div()
        .debug_selector(move || format!("name-{name}"))
        .flex_none()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(name);
    Input::new(state).small().aria_label(name).prefix(label)
}

pub fn form_frame(
    fields: impl IntoElement,
    error: Option<&str>,
    buttons: Vec<AnyElement>,
    window: &Window,
    cx: &App,
) -> Div {
    let error = error.map(|e| {
        let e = div().text_sm().child(e.to_owned());
        e.px_4().pt_2().text_color(cx.theme().danger)
    });
    v_flex()
        .key_context(CONTEXT)
        .w_full()
        .max_h(window.viewport_size().height - px(AROUND))
        .child(div().min_h_0().overflow_y_scrollbar().child(fields))
        .children(error)
        .child(
            h_flex()
                .debug_selector(|| "form-buttons".into())
                .flex_none()
                .gap_2()
                .justify_end()
                .px_4()
                .py_3()
                .children(buttons),
        )
}
