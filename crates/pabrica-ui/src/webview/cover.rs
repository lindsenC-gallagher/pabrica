//! Popups over a web page. The native view always draws over GPUI, so wherever a popup lies over
//! the page, the page gets a hole that the popup shows through. The page itself never hides,
//! reloads or loses focus for one.

use std::collections::HashSet;
use std::time::Duration;

use gpui::{
    AnyElement, AnyView, App, AppContext as _, Bounds, EntityId, Global, IntoElement,
    ParentElement, Pixels, Point, Styled, Window, WindowId, canvas, div, point, px, size,
};
use gpui_base::{TooltipOverlay, TooltipTransition};
use gpui_component::animation::{EffectTransition, ease_in_out_cubic, ease_out_cubic};
use gpui_component::tooltip::Tooltip;

/// Where popups that let the mouse through were drawn, this frame, by window.
#[derive(Default)]
struct Drawn(Vec<(WindowId, Bounds<Pixels>)>);

impl Global for Drawn {}

/// The tooltips `wrap` made, which must not be wrapped again.
#[derive(Default)]
struct Wrapped(HashSet<EntityId>);

impl Global for Wrapped {}

/// Makes every tooltip in the app say where it is drawn, so no call site has to.
pub fn init(cx: &mut App) {
    // Tooltips of gpui-component's buttons and inputs: one overlay per window draws them all.
    cx.observe_new::<TooltipOverlay>(|overlay, _, _| {
        *overlay = std::mem::take(overlay).render_with(managed_tooltip);
    })
    .detach();
    // Tooltips of gpui's own `.tooltip()`: built once, before their first frame.
    cx.observe_new::<Tooltip>(|tip, _, cx| {
        let id = cx.entity_id();
        if cx.default_global::<Wrapped>().0.remove(&id) {
            return;
        }
        let inner = std::mem::replace(tip, Tooltip::new(""));
        let inner = cx.new(|_| inner);
        cx.default_global::<Wrapped>().0.insert(inner.entity_id());
        *tip = Tooltip::element(move |_, _| marked_tooltip(inner.clone().into()))
            .m_0()
            .p_0()
            .border_0()
            .bg(gpui::transparent_black())
            .shadow_none();
    })
    .detach();
}

/// The tooltip with a mark on its box, inside the margin gpui-component gives it. `flex` keeps
/// that margin inside this div; in a block it would collapse out of it.
fn marked_tooltip(view: AnyView) -> gpui::Div {
    div().relative().flex().child(view).child(mark().inset_3())
}

/// gpui-component's own tooltip motion, which `render_with` replaces.
fn managed_tooltip(
    view: AnyView,
    transition: TooltipTransition,
    _: &mut Window,
    _: &mut App,
) -> AnyElement {
    let tip = marked_tooltip(view);
    match transition {
        TooltipTransition::Enter { epoch } => EffectTransition::new(Duration::from_millis(150))
            .ease(ease_out_cubic)
            .slide_y(px(4.0), px(0.0))
            .fade(0.0, 1.0)
            .apply(tip, ("tooltip-enter", epoch))
            .into_any_element(),
        TooltipTransition::Switch {
            epoch,
            previous,
            current,
        } if (current.origin.y - previous.origin.y).abs() < px(10.0) => {
            EffectTransition::new(Duration::from_millis(200))
                .ease(ease_in_out_cubic)
                .slide_x(previous.center().x - current.center().x, px(0.0))
                .apply(tip, ("tooltip-slide", epoch))
                .into_any_element()
        }
        TooltipTransition::Switch { .. } => tip.into_any_element(),
    }
}

/// Notes its place as a popup over the page. For popups that let the mouse through, such as
/// tooltips and toasts; `holes` finds the others by itself. The parent must be `relative`.
pub fn mark() -> impl IntoElement + Styled {
    canvas(
        |bounds, window, cx| {
            let id = window.window_handle().window_id();
            cx.default_global::<Drawn>().0.push((id, bounds));
            // Deferred twice: gone only after a page in this frame, deferred once, has read it.
            window.defer(cx, |window, cx| {
                window.defer(cx, |w, cx| start_frame(w, cx))
            });
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

/// Forgets this window's marks. The page is laid out before the popups over it.
pub fn start_frame(window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    cx.default_global::<Drawn>().0.retain(|(w, _)| *w != id);
}

/// The parts of `page` that popups cover in the frame just drawn. `covered` says whether
/// something at a point takes the mouse from the page, as menus and popovers do.
pub fn holes(
    page: Bounds<Pixels>,
    window: &Window,
    cx: &App,
    covered: impl Fn(Point<Pixels>) -> bool,
) -> Vec<Bounds<Pixels>> {
    let id = window.window_handle().window_id();
    let mut out: Vec<_> = (cx.try_global::<Drawn>().into_iter())
        .flat_map(|d| &d.0)
        .filter(|(w, _)| *w == id)
        .map(|(_, b)| b.intersect(&page))
        .filter(|b| !b.is_empty())
        .collect();
    out.extend(covered_rects(page, covered));
    out
}

/// The rectangles of `page` where `covered` holds: a coarse look first, then each row of the part
/// it hit. Every popup is larger than the coarse grid's cell.
fn covered_rects(
    page: Bounds<Pixels>,
    covered: impl Fn(Point<Pixels>) -> bool,
) -> Vec<Bounds<Pixels>> {
    const CELL: (f32, f32) = (48.0, 24.0);
    const ROW: f32 = 1.0;
    const STEP: f32 = 16.0;
    let (left, top) = (f32::from(page.left()), f32::from(page.top()));
    let (right, bottom) = (f32::from(page.right()), f32::from(page.bottom()));
    let hit = |x: f32, y: f32| covered(point(px(x), px(y)));
    let steps = |from: f32, to: f32, by: f32| {
        (0..)
            .map(move |i| from + i as f32 * by)
            .take_while(move |v| *v < to)
    };

    let mut found: Option<(f32, f32, f32, f32)> = None;
    for y in steps(top + 1.0, bottom, CELL.1) {
        for x in steps(left + 1.0, right, CELL.0) {
            if hit(x, y) {
                let (l, t, r, b) = found.unwrap_or((x, y, x, y));
                found = Some((l.min(x), t.min(y), r.max(x), b.max(y)));
            }
        }
    }
    let Some((l, t, r, b)) = found else {
        return Vec::new();
    };
    let (l, r) = ((l - CELL.0).max(left), (r + CELL.0).min(right));
    let (t, b) = ((t - CELL.1).max(top), (b + CELL.1).min(bottom));

    // The edge between a covered and a clear point, to the nearest pixel.
    let edge = |mut inside: f32, mut outside: f32, y: f32| {
        while (outside - inside).abs() > 0.25 {
            let mid = (inside + outside) / 2.0;
            if hit(mid, y) {
                inside = mid;
            } else {
                outside = mid;
            }
        }
        inside.round()
    };
    let mut out: Vec<Bounds<Pixels>> = Vec::new();
    for y in steps(t, b, ROW) {
        let mid = y + ROW / 2.0;
        let mut runs: Vec<(f32, f32)> = Vec::new();
        let mut start = None;
        let mut last = l;
        for x in steps(l, r, STEP).chain([r - 0.5]) {
            match (hit(x, mid), start) {
                (true, None) => start = Some(if x == l { l } else { edge(x, last, mid) }),
                (false, Some(s)) => {
                    runs.push((s, edge(last, x, mid)));
                    start = None;
                }
                _ => {}
            }
            last = x;
        }
        runs.extend(start.map(|s| (s, r)));
        for (s, e) in runs {
            // The same run as the row above makes that rectangle taller.
            let above = out.iter_mut().find(|o| {
                o.left() == px(s) && o.right() == px(e) && (o.bottom() - px(y)).abs() < px(0.1)
            });
            match above {
                Some(o) => o.size.height += px(ROW),
                None => out.push(Bounds::new(point(px(s), px(y)), size(px(e - s), px(ROW)))),
            }
        }
    }
    out
}

/// Whether this platform can cut holes in the page. Elsewhere the page hides under a menu.
pub const CUTS: bool = cfg!(target_os = "windows");

/// Cuts `holes` out of the native view over `page`; none shows all of it again.
#[cfg(target_os = "windows")]
pub fn cut(view: &wry::WebView, page: Bounds<Pixels>, holes: &[Bounds<Pixels>], scale: f32) {
    use windows_sys::Win32::Graphics::Gdi::{
        CombineRgn, CreateRectRgn, DeleteObject, RGN_DIFF, SetWindowRgn,
    };
    use wry::WebViewExtWindows as _;
    let device = |v: Pixels| (f32::from(v) * scale).round() as i32;
    let hwnd = view.hwnd().0;
    // SAFETY: plain GDI calls on a live window; SetWindowRgn takes over the region it is given.
    unsafe {
        if holes.is_empty() {
            SetWindowRgn(hwnd, std::ptr::null_mut(), 1);
            return;
        }
        // Larger than any window, so a resize needs no new region.
        let region = CreateRectRgn(0, 0, 32_000, 32_000);
        for h in holes {
            let hole = CreateRectRgn(
                device(h.left() - page.left()),
                device(h.top() - page.top()),
                device(h.right() - page.left()),
                device(h.bottom() - page.top()),
            );
            CombineRgn(region, region, hole, RGN_DIFF);
            DeleteObject(hole);
        }
        if SetWindowRgn(hwnd, region, 1) == 0 {
            DeleteObject(region);
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn cut(_: &wry::WebView, _: Bounds<Pixels>, _: &[Bounds<Pixels>], _: f32) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn a_menu_is_found_to_the_pixel_and_a_clear_page_has_no_holes() {
        let page = b(240.0, 90.0, 1200.0, 800.0);
        assert!(covered_rects(page, |_| false).is_empty());
        let menu = b(400.0, 60.0, 180.0, 230.0);
        assert_eq!(
            covered_rects(page, |p| menu.contains(&p)),
            [b(400.0, 90.0, 180.0, 200.0)]
        );
        // Wholly inside the page, touching no edge.
        let toast = b(1001.0, 700.0, 380.0, 60.0);
        assert_eq!(covered_rects(page, |p| toast.contains(&p)), [toast]);
    }

    #[test]
    fn a_menu_and_its_submenu_leave_the_page_between_them_alone() {
        let page = b(0.0, 0.0, 1000.0, 600.0);
        let (menu, sub) = (b(100.0, 100.0, 200.0, 200.0), b(300.0, 200.0, 150.0, 200.0));
        let rects = covered_rects(page, |p| menu.contains(&p) || sub.contains(&p));
        let inside = |x: f32, y: f32| rects.iter().any(|r| r.contains(&point(px(x), px(y))));
        assert!(inside(150.0, 150.0) && inside(400.0, 350.0) && inside(299.0, 250.0));
        assert!(!inside(400.0, 150.0) && !inside(150.0, 350.0));
    }

    /// A window with no web page has nothing to read the marks, so they must go by themselves.
    #[gpui::test]
    fn marks_do_not_pile_up_without_a_page(app: &mut gpui::TestAppContext) {
        struct Toast;
        impl gpui::Render for Toast {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div().relative().size(px(50.0)).child(mark())
            }
        }
        let (_, cx) = app.add_window_view(|_, _| Toast);
        for _ in 0..3 {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
                assert!(!cx.global::<Drawn>().0.is_empty(), "the frame marked it");
            });
        }
        assert_eq!(cx.read_global(|d: &Drawn, _| d.0.len()), 0);
    }

    /// A tooltip of either kind and a menu each cut the page where they are drawn, and only there;
    /// the page gets its area back when they go.
    #[gpui::test]
    fn popups_over_the_page_cut_holes_in_it(app: &mut gpui::TestAppContext) {
        use gpui::{
            AppContext as _, InteractiveElement as _, ParentElement as _,
            StatefulInteractiveElement as _, Styled as _, div, point, px,
        };
        use gpui_component::{button::Button, tooltip::Tooltip};

        struct Page(gpui::Entity<super::super::WebPane>, bool);
        impl gpui::Render for Page {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                let native = div()
                    .id("native")
                    .h(px(30.0))
                    .child("native")
                    .tooltip(|w, cx| Tooltip::new("A native tooltip").build(w, cx));
                let menu = self.1.then(|| {
                    gpui::deferred(
                        div()
                            .absolute()
                            .left(px(120.0))
                            .top(px(80.0))
                            .w(px(200.0))
                            .h(px(150.0))
                            .occlude(),
                    )
                });
                div()
                    .size_full()
                    .flex()
                    .child(
                        div()
                            .w(px(80.0))
                            .flex_none()
                            .pt(px(100.0))
                            .child(native)
                            .child(
                                Button::new("managed")
                                    .label("Go")
                                    .tooltip("A long managed tooltip"),
                            ),
                    )
                    .child(div().flex_1().min_w_0().h_full().child(self.0.clone()))
                    .children(menu)
            }
        }

        app.update(gpui_component::init);
        app.update(init);
        let mut page = None;
        let (_, cx) = app.add_window_view(|window, cx| {
            let pane =
                cx.new(|cx| super::super::WebPane::new("https://example.com/a".into(), window, cx));
            let p = cx.new(|_| Page(pane, false));
            page = Some(p.clone());
            gpui_component::Root::new(p, window, cx)
        });
        let page = page.unwrap();
        cx.update(|window, _| window.activate_window());
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx)
            });
            cx.run_until_parked();
        };
        let holes = |cx: &mut gpui::VisualTestContext| {
            draw(cx);
            page.read_with(cx, |p, cx| p.0.read(cx).holes())
        };
        let hover = |cx: &mut gpui::VisualTestContext, x: f32, y: f32| {
            cx.simulate_mouse_move(point(px(x), px(y)), None, gpui::Modifiers::none());
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_secs(1));
            draw(cx);
        };
        assert_eq!(holes(cx), []);

        hover(cx, 70.0, 110.0);
        let native = holes(cx);
        assert_eq!(native.len(), 1, "{native:?}");
        assert_eq!(native[0].left(), px(83.0), "its own margin stays page");
        assert!(native[0].size.width > px(50.0) && native[0].size.height < px(40.0));

        hover(cx, 40.0, 140.0);
        let managed = holes(cx);
        assert_eq!(managed.len(), 1, "{managed:?}");
        assert!(
            managed[0] != native[0] && managed[0].size.height < px(40.0),
            "{managed:?} {native:?}"
        );

        hover(cx, 40.0, 300.0);
        assert_eq!(holes(cx), []);

        page.update(cx, |p, _| p.1 = true);
        let menu = holes(cx);
        assert_eq!(menu.len(), 1, "{menu:?}");
        assert_eq!((menu[0].left(), menu[0].right()), (px(120.0), px(320.0)));
        page.update(cx, |p, _| p.1 = false);
        assert_eq!(holes(cx), []);
    }
}
