//! App start-up: window, theme, keymap. Owned by stream S10.

use gpui::{
    App, AppContext, Bounds, TaskExt, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use gpui_component::Root;
use pabrica_core::{Appearance, EngineHandle};

use crate::{keymap, shell::Workspace, theme};

/// "pabrica (demo)" in the `--demo` profile, so it can't be mistaken for the real app.
pub fn window_title() -> &'static str {
    if pabrica_config::profile().is_demo() {
        "pabrica (demo)"
    } else {
        "pabrica"
    }
}

#[path = "demo_window.rs"]
mod demo_window;

/// Opens the main window and blocks until the app quits.
pub fn run(engine: EngineHandle) {
    gpui_platform::application()
        .with_assets(crate::assets::Assets)
        .run(move |cx: &mut App| {
            gpui_component::init(cx);
            // Paint the built-in theme at once; the engine's active theme follows when it answers.
            theme::apply_theme(&theme::builtin(Appearance::Dark), cx);
            keymap::bind(cx);
            crate::telemetry::init(engine.clone(), cx);
            demo_window::init(engine.clone(), cx);
            let bounds = Bounds::centered(None, size(px(1400.0), px(860.0)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    // Sidebar, the board's minimum and a detail pane's minimum: nothing overflows.
                    window_min_size: Some(size(px(1100.0), px(600.0))),
                    titlebar: Some(TitlebarOptions {
                        title: Some(window_title().into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                move |window, cx| {
                    let workspace = cx.new(|cx| Workspace::new(engine, window, cx));
                    cx.new(|cx| Root::new(workspace, window, cx))
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
