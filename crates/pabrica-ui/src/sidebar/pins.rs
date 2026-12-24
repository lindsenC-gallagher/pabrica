//! Pinned pages: icons, drag to reorder.

use gpui::{Context, IntoElement, ParentElement, Render, SharedString, Styled, Window, div};

use gpui_component::ActiveTheme;
use pabrica_core::{Command, Page};

use super::*;

/// The image a pin shows: its own icon, else `/favicon.ico` on its site.
pub(super) fn pin_icon_url(pin: &pabrica_config::PinConfig) -> String {
    if let Some(icon) = pin.icon.as_ref().filter(|i| !i.trim().is_empty()) {
        return icon.clone();
    }
    match pin.url.find("://").map(|i| i + 3) {
        Some(start) => {
            let end = pin.url[start..]
                .find('/')
                .map_or(pin.url.len(), |e| start + e);
            format!("{}/favicon.ico", &pin.url[..end])
        }
        None => String::new(),
    }
}

/// A pinned page being dragged: its index and title.
#[derive(Clone)]
pub(super) struct DragPin(pub(super) usize, pub(super) SharedString);

/// What follows the pointer while a pin or a todo is dragged.
pub(crate) struct PinGhost(pub(crate) SharedString);

impl Render for PinGhost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(theme.sidebar_accent)
            .text_color(theme.sidebar_accent_foreground)
            .text_sm()
            .shadow_md()
            .relative()
            .child(self.0.clone())
            .child(crate::webview::cover::mark())
    }
}

/// `list` with the item at `from` moved to `to`; out of range leaves it as it was.
pub fn moved<T: Clone>(list: &[T], from: usize, to: usize) -> Vec<T> {
    let mut out = list.to_vec();
    if from < out.len() && to < out.len() {
        let item = out.remove(from);
        out.insert(to, item);
    }
    out
}

impl Sidebar {
    /// Drops pin `from` on pin `to`'s place and saves the new order to `ui.pins`.
    #[cfg(test)]
    pub(crate) fn pin_titles(&self) -> Vec<String> {
        self.pins.iter().map(|p| p.title.clone()).collect()
    }

    #[cfg(test)]
    pub(crate) fn pin_for_test(&mut self, titles: &[&str], cx: &mut Context<Self>) {
        let pin = |t: &&str| serde_json::json!({ "title": t, "url": format!("https://{t}.local") });
        let pins: Vec<_> = titles.iter().map(pin).collect();
        self.set_pins(&serde_json::json!({ "ui": { "pins": pins } }), cx);
        cx.notify();
    }

    /// Where the pins and the recent items show.
    #[cfg(test)]
    pub(crate) fn recent_view(&self) -> gpui::Bounds<gpui::Pixels> {
        self.recent_scroll.bounds()
    }

    /// Alt+K / Alt+J: moves the pin under the cursor up or down, as dragging it does.
    pub(super) fn move_pin_by(&mut self, by: isize, cx: &mut Context<Self>) {
        let shown = self.shown_pins().len();
        let Some(from) = self
            .cursor
            .checked_sub(Page::ALL.len())
            .filter(|p| *p < shown)
        else {
            return;
        };
        let to = from.saturating_add_signed(by).min(shown - 1);
        self.move_pin(from, to, cx);
    }

    pub(super) fn move_pin(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from == to {
            return;
        }
        self.pins = moved(&self.pins, from, to);
        self.cursor = Page::ALL.len() + to;
        cx.notify();
        let patch = serde_json::json!({ "ui": { "pins": self.pins } });
        let engine = self.engine.clone();
        cx.spawn(async move |_, _| {
            let _ = engine.call(Command::ConfigPatch { patch }).await;
        })
        .detach();
    }

    /// Takes `ui.pins` from config and starts loading any icon not seen yet.
    pub(super) fn set_pins(&mut self, config: &serde_json::Value, cx: &mut Context<Self>) {
        self.pins = config
            .pointer("/ui/pins")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        for pin in self.pins.clone() {
            let url = pin_icon_url(&pin);
            if url.is_empty() || self.favicons.contains_key(&url) {
                continue;
            }
            self.favicons.insert(url.clone(), None);
            let engine = self.engine.clone();
            cx.spawn(async move |this, cx| {
                let image = crate::webview::fetch_icon(engine, url.clone())
                    .await
                    .map(|(format, b)| std::sync::Arc::new(gpui::Image::from_bytes(format, b)));
                let _ = this.update(cx, |s, cx| {
                    s.favicons.insert(url, image);
                    cx.notify();
                });
            })
            .detach();
        }
    }
}

#[cfg(test)]
mod pin_tests {
    use super::*;

    #[test]
    pub(super) fn dragging_a_pin_moves_it_to_the_place_it_is_dropped_on() {
        let pins = ["a", "b", "c", "d"];
        assert_eq!(
            moved(&pins, 0, 2),
            ["b", "c", "a", "d"],
            "down: lands after c"
        );
        assert_eq!(
            moved(&pins, 3, 1),
            ["a", "d", "b", "c"],
            "up: lands before b"
        );
        assert_eq!(moved(&pins, 1, 3), ["a", "c", "d", "b"], "to the end");
        assert_eq!(moved(&pins, 1, 9), pins, "out of range: unchanged");
    }

    #[test]
    pub(super) fn a_pin_uses_its_own_icon_or_its_site_favicon() {
        let pin = |url: &str, icon: Option<&str>| pabrica_config::PinConfig {
            title: "x".into(),
            url: url.into(),
            icon: icon.map(Into::into),
        };
        assert_eq!(
            pin_icon_url(&pin("https://loop.cloud.microsoft/p/abc", None)),
            "https://loop.cloud.microsoft/favicon.ico"
        );
        assert_eq!(
            pin_icon_url(&pin("https://example.com", None)),
            "https://example.com/favicon.ico"
        );
        assert_eq!(
            pin_icon_url(&pin("https://example.com/a", Some("https://cdn/i.png"))),
            "https://cdn/i.png"
        );
        assert_eq!(
            pin_icon_url(&pin("https://example.com/a", Some(" "))),
            "https://example.com/favicon.ico"
        );
    }
}
