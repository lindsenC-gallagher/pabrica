//! A vim-style reading cursor for scrolled text panes: a highlighted line that `j` / `k` move,
//! with the view following it, so you always see where you are.

use gpui::{IntoElement, ParentElement, Pixels, ScrollHandle, Styled, div, point, px};
use gpui_component::ActiveTheme;

/// Where the cursor goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Move {
    /// By this many lines; negative is up.
    Lines(f32),
    /// By this many half views; negative is up.
    HalfPages(f32),
    Top,
    Bottom,
}

/// The cursor's new top and the view's new top, both in content pixels, for one move.
/// A cursor scrolled out of view starts from the view's edge, as in vim.
pub fn step(y: f32, m: Move, line: f32, view_top: f32, view_h: f32, content_h: f32) -> (f32, f32) {
    let last = (content_h - line).max(0.0);
    let y = y.clamp(view_top, (view_top + view_h - line).max(view_top));
    let y = match m {
        Move::Lines(n) => y + n * line,
        Move::HalfPages(n) => y + n * (view_h / 2.0).max(line),
        Move::Top => 0.0,
        Move::Bottom => last,
    }
    .clamp(0.0, last);
    let max_top = (content_h - view_h).max(0.0);
    let top = if y < view_top {
        y
    } else if y + line > view_top + view_h {
        y + line - view_h
    } else {
        view_top
    };
    (y, top.clamp(0.0, max_top))
}

/// The cursor's place in one scrolled pane.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReadingCursor {
    /// Top of the cursor line, in content pixels.
    pub y: f32,
}

impl ReadingCursor {
    /// Moves the cursor by `m` and scrolls `handle` so the cursor stays in view.
    pub fn go(&mut self, m: Move, line: Pixels, handle: &ScrollHandle) {
        let view_h = f32::from(handle.bounds().size.height);
        let view_top = -f32::from(handle.offset().y);
        let content_h = view_h + f32::from(handle.max_offset().y);
        let (y, top) = step(self.y, m, f32::from(line), view_top, view_h, content_h);
        self.y = y;
        let x = handle.offset().x;
        handle.set_offset(point(x, px(-top)));
    }

    /// The highlighted line, drawn over the content of a `relative` container.
    pub fn band(&self, line: Pixels, cx: &gpui::App) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(self.y))
            .h(line)
            .bg(theme.primary.opacity(0.12))
            .border_l_2()
            .border_color(theme.primary)
            .child(div())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const L: f32 = 20.0;

    #[test]
    fn j_moves_a_line_and_the_view_follows_at_the_bottom_edge() {
        // View of 100 px over 1000 px of content, cursor on its last visible line.
        assert_eq!(
            step(0.0, Move::Lines(1.0), L, 0.0, 100.0, 1000.0),
            (20.0, 0.0)
        );
        assert_eq!(
            step(80.0, Move::Lines(1.0), L, 0.0, 100.0, 1000.0),
            (100.0, 20.0)
        );
        assert_eq!(
            step(100.0, Move::Lines(-1.0), L, 20.0, 100.0, 1000.0),
            (80.0, 20.0)
        );
        assert_eq!(
            step(20.0, Move::Lines(-1.0), L, 20.0, 100.0, 1000.0),
            (0.0, 0.0)
        );
    }

    #[test]
    fn the_ends_and_half_pages_stay_inside_the_content() {
        assert_eq!(step(500.0, Move::Top, L, 450.0, 100.0, 1000.0), (0.0, 0.0));
        assert_eq!(
            step(0.0, Move::Bottom, L, 0.0, 100.0, 1000.0),
            (980.0, 900.0)
        );
        assert_eq!(
            step(0.0, Move::HalfPages(1.0), L, 0.0, 100.0, 1000.0),
            (50.0, 0.0)
        );
        assert_eq!(
            step(980.0, Move::Lines(3.0), L, 900.0, 100.0, 1000.0),
            (980.0, 900.0)
        );
    }

    #[test]
    fn a_cursor_scrolled_out_of_view_starts_from_the_views_edge() {
        // The mouse scrolled to 600; the cursor was left at 0.
        assert_eq!(
            step(0.0, Move::Lines(1.0), L, 600.0, 100.0, 1000.0),
            (620.0, 600.0)
        );
    }
}
