//! The tab strips of the shell, Files and Logs: the kit's `TabBar`, with one behaviour for all.

use std::cell::Cell;

use gpui::{
    App, Div, ElementId, InteractiveElement, ParentElement, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::tab::{Tab, TabBar};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Sizable, Size};

/// How far a strip is scrolled, and what it last scrolled to.
#[derive(Default)]
pub(crate) struct Strip {
    scroll: ScrollHandle,
    seen: Cell<(Option<usize>, usize, usize, gpui::Pixels)>,
    /// How long the titles of the tabs made for this draw are.
    chars: Cell<usize>,
}

impl Strip {
    /// `on_move(from, to)` runs when a tab is dragged to another place.
    pub(crate) fn render(
        &self,
        id: impl Into<ElementId>,
        size: Size,
        tabs: Vec<Tab>,
        active: Option<usize>,
        on_move: impl Fn(usize, usize, &mut Window, &mut App) + 'static,
    ) -> Div {
        // A title that loads late, or a narrower window, can push the open tab out of view.
        let width = self.scroll.bounds().size.width;
        let now = (active, tabs.len(), self.chars.take(), width);
        if self.seen.replace(now) != now
            && let Some(i) = active
        {
            self.scroll.scroll_to_item(i);
        }
        let bar = TabBar::new(id)
            .with_size(size)
            .max_width(px(220.0))
            .track_scroll(&self.scroll)
            .bg(gpui::transparent_black())
            .on_reorder(on_move)
            .selected_index(active.unwrap_or(usize::MAX))
            .children(tabs);
        div()
            .flex_none()
            .w_full()
            // The kit gives a pressed tab the keys. They belong to the page.
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .child(bar)
    }

    /// A tab with a title and an x. `tip` shows on hover, under the whole title.
    pub(crate) fn tab(
        &self,
        title: impl Into<SharedString>,
        tip: impl Into<SharedString>,
        x: Button,
    ) -> Tab {
        let title = title.into();
        self.chars.set(self.chars.get() + title.chars().count());
        tab(title, tip, x)
    }

    #[cfg(test)]
    pub(crate) fn view(&self) -> gpui::Bounds<gpui::Pixels> {
        self.scroll.bounds()
    }
}

fn tab(title: impl Into<SharedString>, tip: impl Into<SharedString>, x: Button) -> Tab {
    let (title, tip) = (title.into(), tip.into());
    let shown = title.clone();
    Tab::new()
        .label(title)
        .pr_1()
        .cursor_pointer()
        .tooltip(move |window, cx| {
            let (shown, tip) = (shown.clone(), tip.clone());
            Tooltip::element(move |_, _| div().child(shown.clone()).child(tip.clone()))
                .build(window, cx)
        })
        // Its key closes the tab: the Tab key need not stop at each x.
        .suffix(x.ghost().xsmall().tab_stop(false))
}

/// Where the tab at `at` is once the one at `from` has gone to `to`.
pub(crate) fn moved(at: usize, from: usize, to: usize) -> usize {
    match at {
        a if a == from => to,
        a if from < a && a <= to => a - 1,
        a if to <= a && a < from => a + 1,
        a => a,
    }
}

/// Moves the tab at `from` to `to`; false when there is nothing to move.
pub(crate) fn shift<T>(tabs: &mut Vec<T>, from: usize, to: usize) -> bool {
    if from == to || from >= tabs.len() || to >= tabs.len() {
        return false;
    }
    let t = tabs.remove(from);
    tabs.insert(to, t);
    true
}

/// Drags the tab drawn as `from` onto the far or near half of the one drawn as `to`.
#[cfg(test)]
pub(crate) fn drag(
    from: &'static str,
    to: &'static str,
    far: bool,
    cx: &mut gpui::VisualTestContext,
) {
    let left = gpui::MouseButton::Left;
    let at = |id, cx: &mut gpui::VisualTestContext| cx.debug_bounds(id).expect(id);
    let start = at(from, cx).center();
    cx.simulate_mouse_down(start, left, Default::default());
    let near = start + gpui::point(px(8.0), px(0.0));
    cx.simulate_mouse_move(near, left, Default::default());
    let b = at(to, cx);
    let x = if far {
        b.right() - px(4.0)
    } else {
        b.left() + px(4.0)
    };
    let end = gpui::point(x, b.center().y);
    for _ in 0..2 {
        cx.simulate_mouse_move(end, left, Default::default());
        cx.run_until_parked();
    }
    cx.simulate_mouse_up(end, left, Default::default());
    cx.run_until_parked();
}

/// Whether the tab drawn as `id` is all in view.
#[cfg(test)]
pub(crate) fn in_view(
    id: String,
    strip: gpui::Bounds<gpui::Pixels>,
    cx: &mut gpui::VisualTestContext,
) -> bool {
    cx.update(|w, cx| w.draw(cx).clear(cx));
    let b = cx.debug_bounds(id.clone().leak()).expect("a tab");
    // Rounding to whole pixels.
    b.left() >= strip.left() - px(1.0) && b.right() <= strip.right() + px(1.0)
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, Context, IntoElement, Render};

    use super::*;

    /// The pod pane's header and the app strip, which it can be dropped on.
    struct Page {
        strip: Strip,
        dropped: bool,
    }

    /// Twelve tabs with the last one open.
    struct Many {
        strip: Strip,
        last: &'static str,
    }

    impl Render for Many {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let tabs = (0..12usize).map(|i| {
                let title = if i == 11 {
                    self.last
                } else {
                    "a tab of some length"
                };
                (self.strip)
                    .tab(title, "", Button::new(("x", i)))
                    .debug_selector(move || format!("tab-{i}"))
            });
            let tabs = tabs.collect();
            let strip = (self.strip).render("strip", Size::Medium, tabs, Some(11), |_, _, _, _| {});
            div().size_full().child(strip)
        }
    }

    #[test]
    fn the_open_tab_is_in_view_when_its_title_loads_late_or_the_window_shrinks() {
        let mut app = gpui::TestAppContext::single();
        app.update(gpui_component::init);
        let (page, cx) = app.add_window_view(|_, _| Many {
            strip: Strip::default(),
            last: "Task",
        });
        let shown = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            let view = page.read_with(cx, |p, _| p.strip.view());
            in_view("tab-11".into(), view, cx)
        };
        cx.simulate_resize(gpui::size(px(900.0), px(400.0)));
        assert!(shown(cx));
        page.update(cx, |p, cx| {
            p.last = "T9 Fix the login after a token refresh";
            cx.notify();
        });
        assert!(shown(cx), "a longer title");
        cx.simulate_resize(gpui::size(px(500.0), px(400.0)));
        assert!(shown(cx), "a narrower window");
    }

    struct Pod;

    impl Render for Pod {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let tabs = (0..2usize).map(|i| {
                tab(format!("tab {i}"), "", Button::new(("x", i)))
                    .debug_selector(move || format!("tab-{i}"))
            });
            let header = div()
                .id("header")
                .debug_selector(|| "header".into())
                .size_10()
                .on_drag(Pod, |_, _, _, cx| cx.new(|_| Pod));
            let strip = (self.strip)
                .render(
                    "strip",
                    Size::Medium,
                    tabs.collect(),
                    Some(0),
                    |_, _, _, _| panic!("a pod is no tab"),
                )
                .on_drop(cx.listener(|p, _: &Pod, _, _| p.dropped = true));
            div().size_full().child(strip).child(header)
        }
    }

    #[test]
    fn a_pod_dropped_on_a_tab_lands_on_the_strip() {
        let mut app = gpui::TestAppContext::single();
        app.update(gpui_component::init);
        let (page, cx) = app.add_window_view(|_, _| Page {
            strip: Strip::default(),
            dropped: false,
        });
        drag("header", "tab-1", false, cx);
        assert!(page.read_with(cx, |p, _| p.dropped));
    }

    #[test]
    fn the_index_of_every_tab_follows_a_move() {
        for (from, to) in [(0, 3), (3, 0), (1, 2), (2, 1), (2, 2)] {
            let mut tabs = vec![0, 1, 2, 3];
            shift(&mut tabs, from, to);
            for at in 0..4 {
                assert_eq!(tabs[moved(at, from, to)], at, "{from} to {to}");
            }
        }
        assert!(!shift(&mut vec![1, 2], 0, 2), "past the end");
    }
}
