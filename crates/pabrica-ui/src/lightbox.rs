//! Full-window diagram viewer: mouse wheel or pinch zooms at the pointer, drag pans.
//! Esc, the close button or a click on the backdrop closes it (the dialog layer does that).

use std::sync::Arc;

use gpui::{
    App, AppContext, Bounds, Context, Entity, FocusHandle, Global, Image, InteractiveElement,
    IntoElement, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement,
    PinchEvent, Pixels, Point, Render, ScrollEvent, Styled, Window, canvas, div, img, point, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Sizable, WindowExt, h_flex};

gpui::actions!(
    lightbox,
    [ZoomIn, ZoomOut, Fit, PanLeft, PanRight, PanUp, PanDown]
);

/// How far one pan key moves the diagram.
const PAN_STEP: f32 = 60.0;

const CONTEXT: &str = "Lightbox";

struct KeysBound;
impl Global for KeysBound {}

const MIN_ZOOM: f32 = 0.1;
const MAX_ZOOM: f32 = 12.0;

/// The diagram's own size from the SVG's `width`/`height`, else its `viewBox`.
pub fn svg_size(svg: &str) -> Option<(f32, f32)> {
    let tag = &svg[svg.find("<svg")?..];
    let tag = &tag[..tag.find('>')?];
    let attr = |name: &str| {
        let start = tag.find(&format!(" {name}=\""))? + name.len() + 3;
        let rest = &tag[start..];
        Some(rest[..rest.find('"')?].to_owned())
    };
    let num = |s: String| s.trim_end_matches("px").parse::<f32>().ok();
    if let (Some(w), Some(h)) = (attr("width").and_then(num), attr("height").and_then(num)) {
        return Some((w, h));
    }
    let vb: Vec<f32> = attr("viewBox")?
        .split([' ', ','])
        .filter_map(|p| p.parse().ok())
        .collect();
    (vb.len() == 4).then(|| (vb[2], vb[3]))
}

/// The zoom that fits `size` inside `area`, never above 2x.
pub fn fit_zoom(size: (f32, f32), area: (f32, f32)) -> f32 {
    let z = (area.0 / size.0.max(1.0)).min(area.1 / size.1.max(1.0));
    z.clamp(MIN_ZOOM, 2.0)
}

/// The new offset that keeps the point under `at` still while zoom goes from `from` to `to`.
pub fn zoom_about(offset: (f32, f32), at: (f32, f32), from: f32, to: f32) -> (f32, f32) {
    let k = to / from;
    (at.0 - (at.0 - offset.0) * k, at.1 - (at.1 - offset.1) * k)
}

pub struct Lightbox {
    image: Arc<Image>,
    size: (f32, f32),
    zoom: f32,
    offset: Point<Pixels>,
    drag: Option<Point<Pixels>>,
    bounds: Bounds<Pixels>,
    fitted: bool,
    focus: FocusHandle,
}

/// The keys, once. At the start of the app, so the key sheet and the search for a key have them.
pub(crate) fn bind(cx: &mut App) {
    if cx.has_global::<KeysBound>() {
        return;
    }
    cx.set_global(KeysBound);
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("=", ZoomIn, c),
        KeyBinding::new("+", ZoomIn, c),
        KeyBinding::new("shift-=", ZoomIn, c),
        KeyBinding::new("-", ZoomOut, c),
        KeyBinding::new("0", Fit, c),
        KeyBinding::new("f", Fit, c),
        KeyBinding::new("h", PanLeft, c),
        KeyBinding::new("left", PanLeft, c),
        KeyBinding::new("l", PanRight, c),
        KeyBinding::new("right", PanRight, c),
        KeyBinding::new("k", PanUp, c),
        KeyBinding::new("up", PanUp, c),
        KeyBinding::new("j", PanDown, c),
        KeyBinding::new("down", PanDown, c),
    ]);
}

impl Lightbox {
    fn new(image: Arc<Image>, svg: &str, cx: &mut Context<Self>) -> Self {
        bind(cx);
        Self {
            focus: cx.focus_handle(),
            image,
            size: svg_size(svg).unwrap_or((800.0, 600.0)),
            zoom: 1.0,
            offset: point(px(0.0), px(0.0)),
            drag: None,
            bounds: Bounds::default(),
            fitted: false,
        }
    }

    /// Centres the diagram at the zoom that fits the viewer.
    fn fit(&mut self) {
        let area = (
            f32::from(self.bounds.size.width),
            f32::from(self.bounds.size.height),
        );
        self.zoom = fit_zoom(self.size, (area.0 - 32.0, area.1 - 32.0));
        self.offset = point(
            px((area.0 - self.size.0 * self.zoom) / 2.0),
            px((area.1 - self.size.1 * self.zoom) / 2.0),
        );
    }

    fn zoom_at(&mut self, to: f32, window_pos: Point<Pixels>) {
        let to = to.clamp(MIN_ZOOM, MAX_ZOOM);
        let at = window_pos - self.bounds.origin;
        let (x, y) = zoom_about(
            (f32::from(self.offset.x), f32::from(self.offset.y)),
            (f32::from(at.x), f32::from(at.y)),
            self.zoom,
            to,
        );
        self.offset = point(px(x), px(y));
        self.zoom = to;
    }

    fn pan(&mut self, dx: f32, dy: f32, cx: &mut Context<Self>) {
        self.offset += point(px(dx), px(dy));
        cx.notify();
    }

    fn step(&mut self, factor: f32, cx: &mut Context<Self>) {
        let centre = self.bounds.center();
        self.zoom_at(self.zoom * factor, centre);
        cx.notify();
    }
}

/// Opens the diagram in a dialog that fills the window.
pub fn open(image: Arc<Image>, svg: &str, window: &mut Window, cx: &mut App) {
    let view: Entity<Lightbox> = cx.new(|cx| Lightbox::new(image, svg, cx));
    let focus = view.read(cx).focus.clone();
    window.open_dialog(cx, move |dialog, window, _| {
        let size = window.viewport_size();
        dialog
            .w(size.width - px(48.0))
            .margin_top(px(24.0))
            .p_2()
            .child(div().h(size.height - px(96.0)).w_full().child(view.clone()))
    });
    window.focus(&focus, cx);
}

impl Render for Lightbox {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let this = cx.entity();
        let (w, h) = (self.size.0 * self.zoom, self.size.1 * self.zoom);
        div()
            .id("lightbox")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|lb, _: &ZoomIn, _, cx| lb.step(1.25, cx)))
            .on_action(cx.listener(|lb, _: &ZoomOut, _, cx| lb.step(1.0 / 1.25, cx)))
            // A pan key moves the view over the diagram, as dragging the other way does.
            .on_action(cx.listener(|lb, _: &PanLeft, _, cx| lb.pan(PAN_STEP, 0.0, cx)))
            .on_action(cx.listener(|lb, _: &PanRight, _, cx| lb.pan(-PAN_STEP, 0.0, cx)))
            .on_action(cx.listener(|lb, _: &PanUp, _, cx| lb.pan(0.0, PAN_STEP, cx)))
            .on_action(cx.listener(|lb, _: &PanDown, _, cx| lb.pan(0.0, -PAN_STEP, cx)))
            .on_action(cx.listener(|lb, _: &Fit, _, cx| {
                lb.fit();
                cx.notify();
            }))
            .size_full()
            .relative()
            .overflow_hidden()
            .rounded_md()
            .bg(theme.background)
            .cursor_grab()
            .child(
                canvas(
                    move |bounds, _, cx| {
                        this.update(cx, |lb, cx| {
                            if lb.bounds != bounds {
                                lb.bounds = bounds;
                                if !lb.fitted {
                                    lb.fitted = true;
                                    lb.fit();
                                }
                                cx.notify();
                            }
                        })
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .on_scroll(cx.listener(|lb, ev: &ScrollEvent, _, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(20.0)).y);
                lb.zoom_at(lb.zoom * (1.0 + dy / 400.0).clamp(0.5, 2.0), ev.position);
                cx.notify();
            }))
            .on_pinch(cx.listener(|lb, ev: &PinchEvent, _, cx| {
                lb.zoom_at(lb.zoom * (1.0 + ev.delta), ev.position);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|lb, ev: &MouseDownEvent, _, _| lb.drag = Some(ev.position)),
            )
            .on_mouse_move(cx.listener(|lb, ev: &MouseMoveEvent, _, cx| {
                match (lb.drag, ev.dragging()) {
                    (Some(last), true) => {
                        lb.offset += ev.position - last;
                        lb.drag = Some(ev.position);
                        cx.notify();
                    }
                    _ => lb.drag = None,
                }
            }))
            .child(
                img(self.image.clone())
                    .absolute()
                    .left(self.offset.x)
                    .top(self.offset.y)
                    .w(px(w))
                    .h(px(h)),
            )
            .child(
                h_flex()
                    .absolute()
                    .bottom_2()
                    .right_2()
                    .gap_1()
                    .items_center()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(theme.secondary)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Wheel or + − zooms · drag or hjkl pans · 0 fits · Esc closes")
                    .child(format!("{:.0}%", self.zoom * 100.0))
                    .child(
                        Button::new("lb-out")
                            .label("−")
                            .xsmall()
                            .ghost()
                            .tooltip("Zoom out (-)")
                            .on_click(cx.listener(|lb, _, _, cx| lb.step(1.0 / 1.25, cx))),
                    )
                    .child(
                        Button::new("lb-in")
                            .label("+")
                            .xsmall()
                            .ghost()
                            .tooltip("Zoom in (+)")
                            .on_click(cx.listener(|lb, _, _, cx| lb.step(1.25, cx))),
                    )
                    .child(
                        Button::new("lb-fit")
                            .label("Fit")
                            .xsmall()
                            .ghost()
                            .child(crate::keymap::key_hint("0"))
                            .on_click(cx.listener(|lb, _, _, cx| {
                                lb.fit();
                                cx.notify();
                            })),
                    ),
            )
    }
}

/// Debug builds: `PABRICA_UI_DEMO=lightbox:<mermaid>` opens a diagram for screenshots.
#[cfg(all(debug_assertions, feature = "demo"))]
pub fn demo(src: &str, window: &mut Window, cx: &mut App) {
    let dark = cx.theme().is_dark();
    if let Ok(svg) = crate::markdown::default_renderer().render_svg(src, dark) {
        let image = Arc::new(Image::from_bytes(
            gpui::ImageFormat::Svg,
            svg.clone().into_bytes(),
        ));
        open(image, &svg, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// hjkl pan the diagram and - zooms out, so the lightbox works without a mouse.
    #[gpui::test]
    fn keys_pan_and_zoom(cx: &mut gpui::TestAppContext) {
        let svg = r#"<svg width="100" height="100"></svg>"#;
        cx.update(gpui_component::init);
        let image = Arc::new(Image::from_bytes(
            gpui::ImageFormat::Svg,
            svg.as_bytes().to_vec(),
        ));
        let (lb, cx) = cx.add_window_view(|_, cx| Lightbox::new(image, svg, cx));
        let focus = lb.read_with(cx, |l, _| l.focus.clone());
        cx.update(|w, cx| w.focus(&focus, cx));
        let at = |cx: &mut gpui::VisualTestContext| lb.read_with(cx, |l, _| (l.offset, l.zoom));
        let (start, zoom) = at(cx);
        cx.simulate_keystrokes("l j");
        let (moved, _) = at(cx);
        assert_eq!(moved - start, point(px(-PAN_STEP), px(-PAN_STEP)));
        cx.simulate_keystrokes("h k -");
        let (back, smaller) = at(cx);
        assert!(smaller < zoom, "- zooms out");
        assert_ne!(back, moved);
    }

    #[test]
    fn svg_size_reads_width_height_or_view_box() {
        let s = r#"<?xml?><svg xmlns="x" width="320" height="200px"><g/></svg>"#;
        assert_eq!(svg_size(s), Some((320.0, 200.0)));
        let s = r#"<svg viewBox="0 0 640 480" width="100%"></svg>"#;
        assert_eq!(svg_size(s), Some((640.0, 480.0)));
        assert_eq!(svg_size("<p>no svg</p>"), None);
    }

    #[test]
    fn zoom_fits_and_keeps_the_pointer_still() {
        assert_eq!(fit_zoom((1000.0, 500.0), (500.0, 500.0)), 0.5);
        assert_eq!(fit_zoom((10.0, 10.0), (500.0, 500.0)), 2.0);
        // The diagram point under the pointer stays under it.
        let (off, at) = ((10.0, 20.0), (110.0, 70.0));
        let (x, y) = zoom_about(off, at, 1.0, 2.0);
        let before = ((at.0 - off.0) / 1.0, (at.1 - off.1) / 1.0);
        let after = ((at.0 - x) / 2.0, (at.1 - y) / 2.0);
        assert_eq!(before, after);
    }

    #[test]
    fn the_in_app_renderer_gives_a_size() {
        let svg = crate::markdown::default_renderer()
            .render_svg("flowchart LR; A-->B", true)
            .unwrap();
        let (w, h) = svg_size(&svg).unwrap();
        assert!(w > 0.0 && h > 0.0);
    }
}
