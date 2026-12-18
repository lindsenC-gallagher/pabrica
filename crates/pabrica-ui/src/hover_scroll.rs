//! A vertical scroll area whose thin scrollbar sits in its own gutter and shows only while the
//! pointer is over the area, so it never covers a row.

use gpui::{
    InteractiveElement, IntoElement, ParentElement, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use gpui_component::scroll::{Scrollbar, ScrollbarMode};

/// Width kept free on the right for the scrollbar.
pub const GUTTER: f32 = 8.0;

/// `content` in a scroll area that fills its parent's free height. `id` must be unique.
pub fn hover_scroll(
    id: &'static str,
    handle: &ScrollHandle,
    content: impl IntoElement,
) -> gpui::Div {
    let group = SharedString::from(id);
    div()
        .relative()
        .flex_1()
        .min_h(px(0.0))
        .group(group.clone())
        .child(
            div()
                .id(id)
                .size_full()
                .overflow_y_scroll()
                .track_scroll(handle)
                .pr(px(GUTTER))
                .child(content),
        )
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
                            s.track(|t| t.width(px(GUTTER)))
                                .thumb(|t| t.width(px(4.0)).inset(px(2.0)).radius(px(2.0)))
                                .thumb_hover(|t| t.width(px(6.0)).inset(px(1.0)).radius(px(3.0)))
                                .thumb_active(|t| t.width(px(6.0)).inset(px(1.0)).radius(px(3.0)))
                        }),
                ),
        )
}
