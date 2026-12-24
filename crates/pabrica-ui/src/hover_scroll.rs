//! A vertical scroll area whose thin scrollbar sits in its own gutter and shows only while the
//! pointer is over the area, so it never covers a row.

use gpui::{
    InteractiveElement, IntoElement, ParentElement, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, UniformList, UniformListScrollHandle, div, px,
};
use gpui_component::scroll::{Scrollbar, ScrollbarHandle, ScrollbarMode};

/// Width kept free on the right for the scrollbar.
pub const GUTTER: f32 = 8.0;

/// `content` in a scroll area that fills its parent's free height. `id` must be unique.
pub fn hover_scroll(
    id: &'static str,
    handle: &ScrollHandle,
    content: impl IntoElement,
) -> gpui::Div {
    hover_scroll_list(id, handle, div().child(content))
}

/// [`hover_scroll`] that scrolls `list` itself, so `handle.scroll_to_item(i)` finds its child `i`.
pub fn hover_scroll_list(id: &'static str, handle: &ScrollHandle, list: gpui::Div) -> gpui::Div {
    let list = (list.id(id).size_full().overflow_y_scroll())
        .track_scroll(handle)
        .pr(px(GUTTER));
    area(id, handle, list)
}

/// [`hover_scroll_list`] for a list that builds only the rows in view.
pub fn hover_scroll_rows(
    id: &'static str,
    handle: &UniformListScrollHandle,
    list: UniformList,
) -> gpui::Div {
    area(
        id,
        handle,
        list.size_full().track_scroll(handle).pr(px(GUTTER)),
    )
}

fn area(
    id: &'static str,
    handle: &(impl ScrollbarHandle + Clone),
    list: impl IntoElement,
) -> gpui::Div {
    let group = SharedString::from(id);
    div()
        .relative()
        .flex_1()
        // Fills a plain parent too; in a flex column the basis wins.
        .h_full()
        .min_h(px(0.0))
        .group(group.clone())
        .child(list)
        .child(
            div()
                .absolute()
                .inset_0()
                .opacity(0.0)
                .group_hover(group, |s| s.opacity(1.0))
                .child(
                    Scrollbar::vertical(handle)
                        .id(SharedString::from(format!("{id}-bar")))
                        .mode(ScrollbarMode::Always)
                        .styles(|s| {
                            s.track(|t| {
                                t.width(px(GUTTER))
                                    .bg(gpui::transparent_black())
                                    .border_color(gpui::transparent_black())
                            })
                            .thumb(|t| t.width(px(4.0)).inset(px(2.0)).radius(px(2.0)))
                            .thumb_hover(|t| t.width(px(6.0)).inset(px(1.0)).radius(px(3.0)))
                            .thumb_active(|t| t.width(px(6.0)).inset(px(1.0)).radius(px(3.0)))
                        }),
                ),
        )
}

/// [`hover_scroll`] that keeps its own scroll position, for places with no handle to hand.
#[derive(gpui::IntoElement)]
pub struct HoverScroll {
    id: &'static str,
    content: gpui::AnyElement,
}

impl HoverScroll {
    pub fn new(id: &'static str, content: impl IntoElement) -> Self {
        Self {
            id,
            content: content.into_any_element(),
        }
    }
}

impl gpui::RenderOnce for HoverScroll {
    fn render(self, window: &mut gpui::Window, cx: &mut gpui::App) -> impl IntoElement {
        let handle = window
            .use_keyed_state(
                SharedString::from(format!("{}-handle", self.id)),
                cx,
                |_, _| ScrollHandle::new(),
            )
            .read(cx)
            .clone();
        hover_scroll(self.id, &handle, self.content)
    }
}
