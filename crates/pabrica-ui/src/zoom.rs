//! UI font size (U7): `appearance.font_size` in config, changed in Settings or with
//! Ctrl+= / Ctrl+- / Ctrl+Shift+0. Every rem-based size in the kit scales with it.
//! Also holds `appearance.font_family`, applied with the size.

use std::time::Duration;

use gpui::{App, Global, Task, Window, px};
use gpui_component::Theme as KitTheme;
use pabrica_core::{Command, EngineHandle};
use serde_json::{Value, json};

pub const DEFAULT: f32 = 16.0;
pub const MIN: f32 = 12.0;
pub const MAX: f32 = 24.0;

#[derive(Default)]
struct Store {
    size: Option<f32>,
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
    let family = cx
        .try_global::<Store>()
        .and_then(|s| s.family.clone())
        .filter(|f| cx.text_system().all_font_names().iter().any(|n| n == f));
    KitTheme::update(cx, |t| {
        if let Some(family) = family {
            t.font_family = family.into();
        }
        t.font_size = px(size);
        // The kit pairs 13 px code with 16 px text; keep that ratio.
        t.mono_font_size = px((size * 13.0 / 16.0).round());
    });
}

/// Sets the size read from the config, and the engine that saves changes from now on.
/// Called at start and after each config change, so a Settings edit applies at once.
pub fn init(engine: EngineHandle, size: f32, family: String, window: &mut Window, cx: &mut App) {
    if !cx.has_global::<Store>() {
        cx.set_global(Store::default());
    }
    let store = cx.global_mut::<Store>();
    store.family = Some(family);
    // A zoom still waiting to be saved wins over the file.
    if store.save.is_none() || store.size.is_none() {
        store.size = Some(size);
    }
    store.engine = Some(engine);
    apply(cx);
    window.refresh();
}

/// Changes the size, repaints, and saves it 500 ms after the last change.
pub fn set(size: f32, window: &mut Window, cx: &mut App) {
    if !cx.has_global::<Store>() {
        cx.set_global(Store::default());
    }
    let size = clamp(size);
    let store = cx.global_mut::<Store>();
    store.size = Some(size);
    let engine = store.engine.clone();
    apply(cx);
    window.refresh();
    let Some(engine) = engine else {
        return;
    };
    let task = cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(500))
            .await;
        let patch = json!({ "appearance": { "font_size": size } });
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
