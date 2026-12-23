//! Side panels (U4, U11): the detail pane is pinned beside the page or floats over it; the
//! sidebar is always docked and expands or collapses to an icon rail. Drag either's inner
//! edge to resize it. The layout is saved in config `ui.sidebar` / `ui.detail`.

use std::time::Duration;

use gpui::{
    App, AppContext, Context, DragMoveEvent, Global, InteractiveElement, IntoElement, Render,
    Stateful, StatefulInteractiveElement, Styled, Task, Window, div, px,
};
use gpui_component::ActiveTheme;
use pabrica_core::{Command, EngineHandle};
use serde_json::{Value, json};

/// Which side panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Sidebar,
    Detail,
}

impl Side {
    pub fn default_width(self) -> f32 {
        match self {
            Side::Sidebar => 252.0,
            Side::Detail => 520.0,
        }
    }

    /// Smallest and largest width in a window `window_w` wide.
    pub fn range(self, window_w: f32) -> (f32, f32) {
        match self {
            Side::Sidebar => (180.0, 480.0),
            Side::Detail => (DETAIL_MIN, (window_w * 3.0 / 5.0).max(DETAIL_MIN)),
        }
    }

    pub fn clamp(self, w: f32, window_w: f32) -> f32 {
        let (min, max) = self.range(window_w);
        w.clamp(min, max)
    }

    fn key(self) -> &'static str {
        match self {
            Side::Sidebar => "sidebar",
            Side::Detail => "detail",
        }
    }
}

pub const DETAIL_MIN: f32 = 320.0;
/// Width of the grab strip on a panel's inner edge.
pub const EDGE_W: f32 = 6.0;

/// One panel's layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Panel {
    /// The detail pane only: the sidebar is always docked.
    pub pinned: bool,
    /// The sidebar only: shown as an icon rail.
    pub collapsed: bool,
    /// The detail pane only: chat, feed and detail draw as a big modal over the window.
    pub modal: bool,
    pub width: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Panels {
    pub sidebar: Panel,
    pub detail: Panel,
    /// The notifications panel docks beside the page, or floats over it.
    pub feed_pinned: bool,
    /// The sidebar's Agents section height; `None` fits its content.
    pub agents_height: Option<f32>,
}

impl Default for Panels {
    fn default() -> Self {
        let p = |side: Side| Panel {
            pinned: true,
            collapsed: false,
            modal: false,
            width: side.default_width(),
        };
        Self {
            sidebar: p(Side::Sidebar),
            detail: p(Side::Detail),
            feed_pinned: true,
            agents_height: None,
        }
    }
}

impl Panels {
    pub fn get(&self, side: Side) -> Panel {
        match side {
            Side::Sidebar => self.sidebar,
            Side::Detail => self.detail,
        }
    }

    fn get_mut(&mut self, side: Side) -> &mut Panel {
        match side {
            Side::Sidebar => &mut self.sidebar,
            Side::Detail => &mut self.detail,
        }
    }

    /// The width `side` draws at in a window `window_w` wide.
    pub fn width(&self, side: Side, window_w: f32) -> f32 {
        side.clamp(self.get(side).width, window_w)
    }

    pub fn toggle_pin(&mut self, side: Side) {
        let p = self.get_mut(side);
        p.pinned = !p.pinned;
    }

    /// The detail pane goes modal, or back to pinned or floating as it was.
    pub fn toggle_modal(&mut self) {
        self.detail.modal = !self.detail.modal;
    }

    pub fn resize(&mut self, side: Side, w: f32, window_w: f32) {
        self.get_mut(side).width = side.clamp(w, window_w);
    }

    pub fn reset(&mut self, side: Side) {
        self.get_mut(side).width = side.default_width();
    }

    /// Reads `ui.sidebar` and `ui.detail` from a `config.get` reply; defaults fill the gaps.
    pub fn from_config(config: &Value) -> Self {
        let mut out = Self::default();
        for side in [Side::Sidebar, Side::Detail] {
            let Some(v) = config.pointer(&format!("/ui/{}", side.key())) else {
                continue;
            };
            let p = out.get_mut(side);
            if let Some(b) = v.get("pinned").and_then(Value::as_bool) {
                p.pinned = b;
            }
            if let Some(b) = v.get("modal").and_then(Value::as_bool) {
                p.modal = b;
            }
            if let Some(b) = v.get("collapsed").and_then(Value::as_bool) {
                p.collapsed = b;
            }
            if let Some(w) = v.get("width").and_then(Value::as_f64) {
                let (min, _) = side.range(f32::MAX);
                p.width = (w as f32).max(min);
            }
        }
        if let Some(b) = config.pointer("/ui/feed/pinned").and_then(Value::as_bool) {
            out.feed_pinned = b;
        }
        out.agents_height = config
            .pointer("/ui/sidebar/agents_height")
            .and_then(Value::as_f64)
            .map(|h| (h as f32).max(AGENTS_MIN));
        out
    }

    /// The `config.patch` that saves both panels.
    pub fn patch(&self) -> Value {
        let (s, d) = (self.sidebar, self.detail);
        json!({ "ui": {
            "sidebar": { "collapsed": s.collapsed, "width": s.width.round(), "agents_height": self.agents_height.map(f32::round) },
            "detail": { "pinned": d.pinned, "modal": d.modal, "width": d.width.round() },
            "feed": { "pinned": self.feed_pinned },
        } })
    }
}

/// The live layout, shared by the shell, sidebar, board and detail panes.
#[derive(Default)]
struct Store {
    panels: Panels,
    /// Set by [`init`] once the config has loaded; until then nothing is saved, so the default
    /// layout never overwrites mine (review 3, finding 11).
    engine: Option<EngineHandle>,
    save: Option<Task<()>>,
}

impl Store {
    /// The engine and the patch to save, once the config has loaded.
    fn save_patch(&self) -> Option<(EngineHandle, Value)> {
        Some((self.engine.clone()?, self.panels.patch()))
    }
}

impl Global for Store {}

/// The current layout; defaults before [`init`].
pub fn panels(cx: &App) -> Panels {
    cx.try_global::<Store>()
        .map(|s| s.panels)
        .unwrap_or_default()
}

/// How much bigger than the default the text is. The sidebar's saved width is at the default
/// size and grows with the text, so its labels still fit after a zoom.
pub fn text_scale(cx: &App) -> f32 {
    crate::zoom::size(cx) / crate::zoom::DEFAULT
}

/// Sets the layout loaded from the config, and the engine that saves changes from now on.
pub fn init(engine: EngineHandle, panels: Panels, cx: &mut App) {
    cx.set_global(Store {
        panels,
        engine: Some(engine),
        save: None,
    });
}

/// Changes the layout and saves it 500 ms after the last change, so a drag writes once.
pub fn update(cx: &mut App, f: impl FnOnce(&mut Panels)) {
    if !cx.has_global::<Store>() {
        cx.set_global(Store::default());
    }
    let store = cx.global_mut::<Store>();
    f(&mut store.panels);
    let Some((engine, patch)) = store.save_patch() else {
        return;
    };
    let task = cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(500))
            .await;
        let _ = engine.call(Command::ConfigPatch { patch }).await;
    });
    cx.global_mut::<Store>().save = Some(task);
}

/// Pins a floating panel or floats a pinned one, and redraws.
pub fn toggle_pin(side: Side, window: &mut Window, cx: &mut App) {
    update(cx, |p| p.toggle_pin(side));
    window.refresh();
}

/// Pins the floating notifications panel or floats the pinned one, and redraws.
pub fn toggle_feed_pin(window: &mut Window, cx: &mut App) {
    update(cx, |p| p.feed_pinned = !p.feed_pinned);
    window.refresh();
}

/// Collapses the sidebar to an icon rail, or expands it, and redraws.
pub fn set_sidebar_collapsed(collapsed: bool, window: &mut Window, cx: &mut App) {
    update(cx, |p| p.sidebar.collapsed = collapsed);
    window.refresh();
}

/// The header button that pins or floats `side`.
pub fn pin_button(side: Side, cx: &App) -> gpui_component::button::Button {
    let pinned = panels(cx).get(side).pinned;
    let action: &dyn gpui::Action = match side {
        // The sidebar has no pin: it is always docked (U11).
        Side::Sidebar => &crate::keymap::ToggleSidebar,
        Side::Detail => &crate::keymap::TogglePinDetail,
    };
    let id = match side {
        Side::Sidebar => "sidebar-pin",
        Side::Detail => "detail-pin",
    };
    pin_icon(id, pinned, action, cx).on_click(move |_, window, cx| toggle_pin(side, window, cx))
}

/// The notifications panel's pin button.
pub fn feed_pin_button(cx: &App) -> gpui_component::button::Button {
    let pinned = panels(cx).feed_pinned;
    pin_icon("feed-pin", pinned, &crate::keymap::TogglePinFeed, cx)
        .on_click(|_, window, cx| toggle_feed_pin(window, cx))
}

fn pin_icon(
    id: &'static str,
    pinned: bool,
    action: &dyn gpui::Action,
    cx: &App,
) -> gpui_component::button::Button {
    use gpui_component::Sizable;
    use gpui_component::button::{Button, ButtonVariants};
    let keys = crate::keymap::ActiveKeys::get(cx)
        .label(action)
        .unwrap_or_default();
    let (icon, tip) = pin_look(pinned);
    Button::new(id)
        .icon(icon)
        .ghost()
        // The same small size as the header's other icon buttons.
        .small()
        .tooltip(format!("{tip}  {keys}"))
}

/// Makes the right-side panels a big modal, or puts them back, and redraws.
pub fn toggle_modal(window: &mut Window, cx: &mut App) {
    update(cx, |p| p.toggle_modal());
    window.refresh();
}

/// The header button beside the pin that makes the right-side panels a big modal and back.
pub fn modal_button(id: &'static str, cx: &App) -> gpui_component::button::Button {
    use gpui_component::Sizable;
    use gpui_component::button::{Button, ButtonVariants};
    use gpui_kit_assets::IconName;
    let keys = crate::keymap::ActiveKeys::get(cx)
        .label(&crate::keymap::ToggleModalDetail)
        .unwrap_or_default();
    let (icon, tip) = if panels(cx).detail.modal {
        (IconName::Minimize2, "Back to the side")
    } else {
        (IconName::Maximize2, "Big view")
    };
    Button::new(id)
        .icon(icon)
        .ghost()
        .small()
        .tooltip(format!("{tip}  {keys}"))
        .on_click(|_, window, cx| toggle_modal(window, cx))
}

/// Margin between the window's edge and a modal panel.
pub const MODAL_MARGIN: f32 = 24.0;

/// `content` over the whole window with a margin, the page dimmed behind; a click on the
/// dimmed margin leaves the modal.
pub fn modal_frame(content: impl IntoElement, cx: &App) -> gpui::Div {
    use gpui::ParentElement as _;
    let theme = cx.theme();
    div()
        .absolute()
        .inset_0()
        .p(px(MODAL_MARGIN))
        .bg(gpui::black().opacity(0.45))
        .occlude()
        .on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
            toggle_modal(window, cx)
        })
        .child(
            div()
                .size_full()
                .flex()
                .overflow_hidden()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .shadow_lg()
                // Clicks inside stay inside, so only the margin closes it.
                .occlude()
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .relative()
                .child(crate::toast::keep_clear())
                .child(content),
        )
}

/// The pin button's icon and tooltip: a pinned panel offers to unpin.
fn pin_look(pinned: bool) -> (gpui_kit_assets::IconName, &'static str) {
    use gpui_kit_assets::IconName;
    if pinned {
        (IconName::PinOff, "Unpin")
    } else {
        (IconName::Pin, "Pin")
    }
}

/// What a resize drag carries; draws nothing.
#[derive(Clone)]
struct Resize(Side);

impl Render for Resize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// The grab strip on a panel's inner edge: drag to resize, double-click to reset.
pub fn handle(side: Side, cx: &App) -> Stateful<gpui::Div> {
    let hover = cx.theme().primary.opacity(0.5);
    let id = match side {
        Side::Sidebar => "sidebar-resize",
        Side::Detail => "detail-resize",
    };
    let strip = div()
        .id(id)
        .debug_selector(|| id.into())
        .absolute()
        .top_0()
        .bottom_0()
        .w(px(EDGE_W))
        .cursor_col_resize()
        .hover(move |s| s.bg(hover))
        .on_drag(Resize(side), |d, _, _, cx| {
            cx.stop_propagation();
            cx.new(|_| d.clone())
        })
        .on_click(move |e, window, cx| {
            if e.click_count() == 2 {
                update(cx, |p| p.reset(side));
                window.refresh();
            }
        });
    match side {
        Side::Sidebar => strip.right(px(-EDGE_W / 2.0)),
        Side::Detail => strip.left(px(-EDGE_W / 2.0)),
    }
}

/// Resizes `side` while its handle is dragged; put it on the panel's outer element.
pub fn on_resize<E: InteractiveElement>(el: E, side: Side) -> E {
    el.on_drag_move(move |e: &DragMoveEvent<Resize>, window, cx| {
        if e.dragged_item().downcast_ref::<Resize>().map(|r| r.0) != Some(side) {
            return;
        }
        let x = f32::from(e.event.position.x);
        let w = match side {
            Side::Sidebar => (x - f32::from(e.bounds.left())) / text_scale(cx),
            Side::Detail => f32::from(e.bounds.right()) - x,
        };
        let window_w = f32::from(window.viewport_size().width);
        update(cx, |p| p.resize(side, w, window_w));
        window.refresh();
    })
}

/// The Agents section never gets shorter than this, nor leaves Recent less than [`RECENT_MIN`].
pub const AGENTS_MIN: f32 = 150.0;
pub const RECENT_MIN: f32 = 160.0;

/// The Agents height for a divider dragged `from_bottom` px above a sidebar `sidebar_h` tall.
pub fn agents_height(from_bottom: f32, sidebar_h: f32) -> f32 {
    from_bottom.clamp(AGENTS_MIN, (sidebar_h - RECENT_MIN).max(AGENTS_MIN))
}

/// What dragging the divider above Agents carries; draws nothing.
#[derive(Clone)]
struct ResizeAgents;

impl Render for ResizeAgents {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// The divider above the sidebar's Agents: drag to resize, double-click to fit its content.
pub fn agents_divider(cx: &App) -> Stateful<gpui::Div> {
    let hover = cx.theme().primary.opacity(0.5);
    div()
        .id("sidebar-agents-resize")
        .debug_selector(|| "sidebar-agents-resize".into())
        .absolute()
        .left_0()
        .right_0()
        .top(px(-EDGE_W / 2.0))
        .h(px(EDGE_W))
        .cursor_row_resize()
        .hover(move |s| s.bg(hover))
        .on_drag(ResizeAgents, |d, _, _, cx| {
            cx.stop_propagation();
            cx.new(|_| d.clone())
        })
        .on_click(|e, window, cx| {
            if e.click_count() == 2 {
                update(cx, |p| p.agents_height = None);
                window.refresh();
            }
        })
}

/// Resizes the Agents section while its divider is dragged; put it on the sidebar.
pub fn on_resize_agents<E: InteractiveElement>(el: E, bottom_pad: f32) -> E {
    el.on_drag_move(move |e: &DragMoveEvent<ResizeAgents>, window, cx| {
        if e.dragged_item().downcast_ref::<ResizeAgents>().is_none() {
            return;
        }
        let from_bottom = f32::from(e.bounds.bottom() - e.event.position.y) - bottom_pad;
        let h = agents_height(from_bottom, f32::from(e.bounds.size.height));
        update(cx, |p| p.agents_height = Some(h));
        window.refresh();
    })
}

/// How far one widen or narrow key moves a panel's edge.
pub const RESIZE_STEP: f32 = 40.0;

/// Widens `side` by `by` px (narrows for a negative `by`), as dragging its edge does.
pub fn resize_by(side: Side, by: f32, window: &mut Window, cx: &mut App) {
    let window_w = f32::from(window.viewport_size().width);
    update(cx, |p| {
        let w = p.width(side, window_w) + by;
        p.resize(side, w, window_w)
    });
    window.refresh();
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agents_divider_keeps_both_sections_usable() {
        assert_eq!(agents_height(300.0, 900.0), 300.0);
        assert_eq!(agents_height(10.0, 900.0), AGENTS_MIN);
        assert_eq!(agents_height(850.0, 900.0), 900.0 - RECENT_MIN);
        let cfg = serde_json::json!({ "ui": { "sidebar": { "agents_height": 240.0 } } });
        let p = Panels::from_config(&cfg);
        assert_eq!(p.agents_height, Some(240.0));
        assert_eq!(p.patch()["ui"]["sidebar"]["agents_height"], 240.0);
        assert!(Panels::default().patch()["ui"]["sidebar"]["agents_height"].is_null());
    }

    #[test]
    fn widths_clamp_to_each_panels_range() {
        let mut p = Panels::default();
        p.resize(Side::Sidebar, 90.0, 1600.0);
        assert_eq!(p.sidebar.width, 180.0);
        p.resize(Side::Sidebar, 900.0, 1600.0);
        assert_eq!(p.sidebar.width, 480.0);
        p.resize(Side::Detail, 100.0, 1600.0);
        assert_eq!(p.detail.width, DETAIL_MIN);
        // The detail pane may take at most 60% of the window.
        p.resize(Side::Detail, 2000.0, 1600.0);
        assert_eq!(p.detail.width, 960.0);
        // A saved width wider than a smaller window allows draws at that window's limit.
        assert_eq!(p.width(Side::Detail, 1100.0), 660.0);
        p.reset(Side::Detail);
        assert_eq!(p.detail.width, 520.0);
    }

    #[test]
    fn layout_is_not_saved_before_the_config_has_loaded() {
        let mut s = Store::default();
        s.panels.toggle_pin(Side::Detail);
        assert!(s.save_patch().is_none());
        s.engine = Some(EngineHandle::channel().0);
        let (_, patch) = s.save_patch().unwrap();
        assert_eq!(patch["ui"]["detail"]["pinned"], false);
    }

    #[test]
    fn pin_button_offers_the_opposite_of_the_current_mode() {
        use gpui_kit_assets::IconName;
        assert!(matches!(pin_look(true), (IconName::PinOff, "Unpin")));
        assert!(matches!(pin_look(false), (IconName::Pin, "Pin")));
    }

    #[test]
    fn the_feeds_pin_is_saved_and_read_back() {
        let mut p = Panels::from_config(&json!({}));
        assert!(p.feed_pinned, "pinned until you float it");
        p.feed_pinned = false;
        assert!(!Panels::from_config(&p.patch()).feed_pinned);
        assert!(p.detail.pinned, "the detail pane keeps its own");
    }

    #[test]
    fn pinning_toggles_one_panel() {
        let mut p = Panels::default();
        assert!(p.sidebar.pinned && p.detail.pinned);
        p.toggle_pin(Side::Detail);
        assert!(!p.detail.pinned);
        assert!(p.sidebar.pinned);
        p.toggle_pin(Side::Detail);
        assert!(p.detail.pinned);
    }

    #[test]
    fn the_big_view_keeps_the_pin_to_go_back_to_and_is_saved() {
        let mut p = Panels::default();
        p.toggle_pin(Side::Detail);
        p.toggle_modal();
        assert!(p.detail.modal && !p.detail.pinned);
        let back = Panels::from_config(&p.patch());
        assert!(back.detail.modal);
        p.toggle_modal();
        assert!(
            !p.detail.modal && !p.detail.pinned,
            "back to floating, as it was"
        );
    }

    #[test]
    fn layout_round_trips_through_config() {
        let mut p = Panels::default();
        p.sidebar.collapsed = true;
        p.resize(Side::Sidebar, 300.4, 1600.0);
        p.resize(Side::Detail, 700.0, 1600.0);
        let config = p.patch();
        assert_eq!(
            config["ui"]["sidebar"],
            json!({ "collapsed": true, "width": 300.0, "agents_height": null })
        );
        let back = Panels::from_config(&config);
        assert!(back.sidebar.collapsed);
        assert_eq!(back.sidebar.width, 300.0);
        assert_eq!(back.detail.width, 700.0);
        assert_eq!(Panels::from_config(&json!({})), Panels::default());
        // A hand-edited width below the minimum is raised to it.
        let tiny = json!({ "ui": { "detail": { "width": 10 } } });
        assert_eq!(Panels::from_config(&tiny).detail.width, DETAIL_MIN);
    }
}
