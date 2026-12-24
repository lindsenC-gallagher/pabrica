//! UI font size (U7): `appearance.font_size` in config, changed in Settings or with
//! Ctrl+= / Ctrl+- / Ctrl+Shift+0. Every rem-based size in the kit scales with it.
//! Also holds `appearance.font_family`, applied with the size, and `ui.editor.zoom`: how much
//! bigger or smaller the editors' text is (Ctrl+Alt+= / Ctrl+Alt+- / Ctrl+Alt+0, Ctrl+wheel).

use std::time::Duration;

use gpui::{
    App, DispatchPhase, Global, HitboxBehavior, IntoElement, ScrollDelta, ScrollEvent, Styled as _,
    Task, Window, canvas, px,
};
use gpui_component::Theme as KitTheme;
use pabrica_core::{Command, EngineHandle};
use serde_json::{Value, json};

pub const DEFAULT: f32 = 16.0;
pub const MIN: f32 = 12.0;
pub const MAX: f32 = 24.0;
/// The editors' own range, wider than the app's.
const EDITOR_MIN: f32 = 8.0;
const EDITOR_MAX: f32 = 32.0;

#[derive(Default)]
struct Store {
    size: Option<f32>,
    /// Pixels on top of what `size` gives the editors.
    editor: i8,
    /// Part of a wheel notch not used yet, from a smooth wheel or a touchpad.
    wheel: f32,
    family: Option<String>,
    /// Set once the config has loaded; nothing is saved before that.
    engine: Option<EngineHandle>,
    save: Option<Task<()>>,
}

impl Global for Store {}

/// The size in force; [`DEFAULT`] until the config has loaded.
pub fn size(cx: &App) -> f32 {
    cx.try_global::<Store>()
        .and_then(|s| s.size)
        .unwrap_or(DEFAULT)
}

/// `appearance.font_size` from a `config.get` reply, kept in range.
pub fn from_config(config: &Value) -> f32 {
    config
        .pointer("/appearance/font_size")
        .and_then(Value::as_f64)
        .map_or(DEFAULT, |v| clamp(v as f32))
}

/// `appearance.font_family` from a `config.get` reply; blank means the default.
pub fn family_from_config(config: &Value) -> String {
    config
        .pointer("/appearance/font_family")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .unwrap_or(pabrica_config::DEFAULT_FONT_FAMILY)
        .to_owned()
}

pub fn clamp(size: f32) -> f32 {
    size.round().clamp(MIN, MAX)
}

/// The size one zoom step from `size`: `+1`, `-1`, or `0` to reset.
pub fn stepped(size: f32, step: i8) -> f32 {
    match step {
        0 => DEFAULT,
        s => clamp(size + f32::from(s)),
    }
}

/// Puts the size in force onto the kit theme; call after a theme is applied.
pub fn apply(cx: &mut App) {
    let size = size(cx);
    let code = editor_size(cx);
    let family = cx
        .try_global::<Store>()
        .and_then(|s| s.family.clone())
        .filter(|f| cx.text_system().all_font_names().iter().any(|n| n == f));
    KitTheme::update(cx, |t| {
        if let Some(family) = family {
            t.font_family = family.into();
        }
        t.font_size = px(size);
        t.mono_font_size = px(code);
    });
}

/// The editors' text size for the app's `size`. The kit pairs 13 px code with 16 px text.
fn editor_px(size: f32, zoom: i8) -> f32 {
    ((size * 13.0 / 16.0).round() + f32::from(zoom)).clamp(EDITOR_MIN, EDITOR_MAX)
}

/// The editors' text size in force.
pub fn editor_size(cx: &App) -> f32 {
    let zoom = cx.try_global::<Store>().map_or(0, |s| s.editor);
    editor_px(size(cx), zoom)
}

/// `ui.editor.zoom` from a `config.get` reply.
pub fn editor_from_config(config: &Value) -> i8 {
    let zoom = config.pointer("/ui/editor/zoom").and_then(Value::as_i64);
    zoom.map_or(0, |z| z.clamp(-24, 24) as i8)
}

/// One step of the editors' text: `+1`, `-1`, or `0` to reset.
pub fn step_editor(step: i8, window: &mut Window, cx: &mut App) {
    let app = size(cx);
    let store = cx.default_global::<Store>();
    let zoom = match step {
        0 => 0,
        s => store.editor + s,
    };
    // At an end of the range the number stops too, so the way back starts at once.
    let base = (app * 13.0 / 16.0).round();
    store.editor = (editor_px(app, zoom) - base) as i8;
    apply(cx);
    window.refresh();
    save(cx);
}

/// Goes over an editor: Ctrl+wheel changes the text size there and does not scroll.
pub fn on_wheel() -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        |_, hitbox, window, _| {
            window.on_mouse_event(move |ev: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture
                    || !ev.modifiers.control
                    || !hitbox.should_handle_scroll(window)
                {
                    return;
                }
                cx.stop_propagation();
                let lines = match ev.delta {
                    ScrollDelta::Lines(p) => p.y,
                    ScrollDelta::Pixels(p) => f32::from(p.y) / 20.0,
                };
                let store = cx.default_global::<Store>();
                store.wheel += lines;
                // One step a notch, however many lines Windows gives it.
                if store.wheel.abs() >= 1.0 {
                    let step = store.wheel.signum() as i8;
                    store.wheel = 0.0;
                    step_editor(step, window, cx);
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Sets the size read from the config, and the engine that saves changes from now on.
/// Called at start and after each config change, so a Settings edit applies at once.
pub fn init(engine: EngineHandle, config: &Value, window: &mut Window, cx: &mut App) {
    let store = cx.default_global::<Store>();
    store.family = Some(family_from_config(config));
    // A zoom still waiting to be saved wins over the file.
    if store.save.is_none() || store.size.is_none() {
        store.size = Some(from_config(config));
        store.editor = editor_from_config(config);
    }
    store.engine = Some(engine);
    apply(cx);
    window.refresh();
}

/// Changes the size, repaints, and saves it 500 ms after the last change.
pub fn set(size: f32, window: &mut Window, cx: &mut App) {
    cx.default_global::<Store>().size = Some(clamp(size));
    apply(cx);
    window.refresh();
    save(cx);
}

fn save(cx: &mut App) {
    let Some(engine) = cx.global::<Store>().engine.clone() else {
        return;
    };
    let task = cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(500))
            .await;
        let patch = cx.update(|cx| {
            json!({
                "appearance": { "font_size": size(cx) },
                "ui": { "editor": { "zoom": cx.global::<Store>().editor } },
            })
        });
        let _ = engine.call(Command::ConfigPatch { patch }).await;
        cx.update(|cx| cx.global_mut::<Store>().save = None);
    });
    cx.global_mut::<Store>().save = Some(task);
}

/// One zoom step: `+1`, `-1`, or `0` to reset.
pub fn step(step: i8, window: &mut Window, cx: &mut App) {
    set(stepped(size(cx), step), window, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_stay_in_range_and_reset_to_the_default() {
        assert_eq!(stepped(16.0, 1), 17.0);
        assert_eq!(stepped(16.0, -1), 15.0);
        assert_eq!(stepped(MAX, 1), MAX);
        assert_eq!(stepped(MIN, -1), MIN);
        assert_eq!(stepped(20.0, 0), DEFAULT);
    }

    #[test]
    fn the_editors_text_follows_the_apps_and_stays_in_its_own_range() {
        assert_eq!(editor_px(16.0, 0), 13.0);
        assert_eq!(editor_px(16.0, 5), 18.0);
        assert_eq!(editor_px(24.0, 5), 25.0);
        assert_eq!(editor_px(16.0, -20), EDITOR_MIN);
        assert_eq!(editor_px(16.0, 24), EDITOR_MAX);
        let of = |z: i64| editor_from_config(&json!({ "ui": { "editor": { "zoom": z } } }));
        assert_eq!((of(3), of(-2), of(900)), (3, -2, 24));
        assert_eq!(editor_from_config(&json!({})), 0);
    }

    #[test]
    fn config_size_is_read_and_clamped() {
        assert_eq!(from_config(&json!({})), DEFAULT);
        assert_eq!(
            from_config(&json!({ "appearance": { "font_size": 18 } })),
            18.0
        );
        assert_eq!(
            from_config(&json!({ "appearance": { "font_size": 40 } })),
            MAX
        );
        assert_eq!(
            from_config(&json!({ "appearance": { "font_size": 9.6 } })),
            MIN
        );
    }

    #[test]
    fn font_family_defaults_to_jetbrains_mono() {
        assert_eq!(family_from_config(&json!({})), "JetBrains Mono");
        let c = json!({ "appearance": { "font_family": " Inter " } });
        assert_eq!(family_from_config(&c), "Inter");
    }
}
