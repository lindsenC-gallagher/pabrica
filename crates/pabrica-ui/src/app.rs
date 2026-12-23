//! App start-up: window, theme, keymap. Owned by stream S10.

use gpui::{
    App, AppContext, Bounds, TaskExt, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use gpui_component::Root;
use pabrica_core::{Appearance, EngineHandle};

use crate::{keymap, shell::Workspace, theme};

/// "pabrica (demo)" in the `--demo` profile, so it can't be mistaken for the real app.
static COMMIT: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// The git commit the binary was built from, for the window title; `main` passes its build script's.
pub fn set_commit(sha: &'static str) {
    let _ = COMMIT.set(sha);
}

static VERSION: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// The version for the window title, with the commits since the last bump in the patch (`build.rs`).
pub fn set_version(v: &'static str) {
    let _ = VERSION.set(v);
}

/// The version `main` set, else the crate's own.
pub fn version() -> &'static str {
    VERSION.get().copied().unwrap_or(env!("CARGO_PKG_VERSION"))
}

/// `pabrica 0.1.0 (348ce23) · debug · built 20 Dec 18:02`, so the build running is plain to see.
pub fn window_title() -> String {
    let name = if pabrica_config::profile().is_demo() {
        "pabrica (demo)"
    } else {
        "pabrica"
    };
    let commit = COMMIT
        .get()
        .filter(|s| !s.is_empty())
        .map(|s| format!(" ({s})"))
        .unwrap_or_default();
    let kind = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    // The exe's own write time is when it was linked: no build script to rerun on every build.
    let built = std::env::current_exe()
        .and_then(std::fs::metadata)
        .and_then(|m| m.modified())
        .map(|t| {
            let t: chrono::DateTime<chrono::Local> = t.into();
            format!(" · built {}", t.format("%-d %b %H:%M"))
        })
        .unwrap_or_default();
    let version = version();
    format!("{name} {version}{commit} · {kind}{built}")
}

#[path = "demo_window.rs"]
mod demo_window;

/// Opens the main window and blocks until the app quits.
/// `transfer` does Settings' export and import; without it they are off.
pub fn run(engine: EngineHandle, transfer: Option<std::sync::Arc<pabrica_transfer::Transfer>>) {
    gpui_platform::application()
        .with_assets(crate::assets::Assets)
        .run(move |cx: &mut App| {
            gpui_component::init(cx);
            crate::webview::cover::init(cx);
            // Paint the built-in theme at once; the engine's active theme follows when it answers.
            theme::apply_theme(&theme::builtin(Appearance::Dark), cx);
            keymap::bind(cx);
            if let Some(t) = transfer {
                cx.set_global(crate::settings::Transfers(t));
            }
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
                    // Closing the board ends the app, so the demo controls window closes with it.
                    let main = window.window_handle().window_id();
                    cx.on_window_closed(move |cx, id| {
                        if id == main {
                            cx.quit();
                        }
                    })
                    .detach();
                    crate::unsaved::guard(window, cx);
                    crate::detail::files::start_drafts(engine.clone(), cx);
                    let workspace = cx.new(|cx| Workspace::new(engine, window, cx));
                    let lost = pabrica_config::Paths::cache_dir_from_system().join("unsaved.bin");
                    crate::recovery::start(lost, window, cx);
                    cx.new(|cx| Root::new(workspace, window, cx))
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

#[cfg(test)]
mod title_tests {
    #[test]
    fn the_title_names_the_version_commit_kind_and_build_time() {
        super::set_commit("abc1234");
        super::set_version("0.1.471");
        let t = super::window_title();
        assert!(t.starts_with("pabrica 0.1.471 (abc1234) · debug"), "{t}");
        assert!(t.contains(" · built "), "{t}");
    }
}
