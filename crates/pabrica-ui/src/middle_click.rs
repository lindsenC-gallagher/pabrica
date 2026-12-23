//! A middle click on a tab closes it, as its x does.

use gpui::{App, ClickEvent, Window};

/// For `on_aux_click`: runs `f` when the middle button goes down and up on the same element.
pub(crate) fn middle_click(
    f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |ev, window, cx| {
        if ev.is_middle_click() {
            cx.stop_propagation();
            f(ev, window, cx);
        }
    }
}

/// Middle-clicks at `at`, or presses there and lets go at `up`.
#[cfg(test)]
pub(crate) fn simulate(
    at: gpui::Point<gpui::Pixels>,
    up: Option<gpui::Point<gpui::Pixels>>,
    cx: &mut gpui::VisualTestContext,
) {
    let (button, none) = (gpui::MouseButton::Middle, gpui::Modifiers::default());
    cx.simulate_mouse_move(at, None, none);
    cx.simulate_mouse_down(at, button, none);
    if let Some(up) = up {
        cx.simulate_mouse_move(up, Some(button), none);
    }
    cx.simulate_mouse_up(up.unwrap_or(at), button, none);
    cx.run_until_parked();
}
