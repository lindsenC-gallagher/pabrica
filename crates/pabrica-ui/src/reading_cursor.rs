//! A vim-style reading cursor for scrolled text panes: a highlighted line that `j` / `k` move,
//! with the view following it, so you always see where you are. Also the `}` / `{` section
//! jumps every pane with headed sections shares.

use gpui::{
    Context, InteractiveElement, IntoElement, KeyBinding, ParentElement, Pixels, ScrollHandle,
    Styled, Window, div, point, px,
};

gpui::actions!(
    cursor,
    [
        Down,
        Up,
        HalfPageDown,
        HalfPageUp,
        PageDown,
        PageUp,
        Top,
        Bottom,
        NextSection,
        PrevSection
    ]
);

/// Tells `V` where the `relative` element it is in was drawn.
pub fn mark<V: 'static, F: Fn(&mut V, gpui::Bounds<Pixels>) + 'static>(
    cx: &Context<V>,
    set: F,
) -> impl IntoElement + use<V, F> {
    let view = cx.entity().downgrade();
    gpui::canvas(
        move |b, _, cx| {
            let _ = view.update(cx, |v, _| set(v, b));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

/// Whether `b`, as last drawn, shows in `scroll`. Of one that is too tall, the end must show.
pub fn in_view(scroll: &ScrollHandle, b: gpui::Bounds<Pixels>) -> bool {
    let (view, slack) = (scroll.bounds(), px(1.));
    if b.size.height > view.size.height {
        b.bottom() <= view.bottom() + slack && b.bottom() >= view.center().y
    } else {
        b.top() >= view.top() - slack && b.bottom() <= view.bottom() + slack
    }
}

/// [`in_view`]. If it is not, it scrolls there.
pub fn bring_into_view(scroll: &ScrollHandle, b: gpui::Bounds<Pixels>) -> bool {
    let shown = in_view(scroll, b);
    if !shown {
        let view = scroll.bounds();
        let tall = b.size.height > view.size.height;
        let up = !tall && b.top() < view.top();
        let by = if up {
            view.top() - b.top()
        } else {
            view.bottom() - b.bottom()
        };
        scroll.set_offset(scroll.offset() + point(px(0.), by));
    }
    shown
}

/// Ctrl+F and Ctrl+B, and PageDown and PageUp, for a pane that does not use them for anything else.
pub fn page_bindings(context: &'static str) -> Vec<KeyBinding> {
    let c = Some(context);
    vec![
        KeyBinding::new("ctrl-f", PageDown, c),
        KeyBinding::new("ctrl-b", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("pageup", PageUp, c),
    ]
}

/// The cursor keys for a pane with key context `context`; the task pane lists them in the keymap.
pub fn bindings(context: &'static str) -> Vec<KeyBinding> {
    let c = Some(context);
    vec![
        KeyBinding::new("j", Down, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("k", Up, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("ctrl-d", HalfPageDown, c),
        KeyBinding::new("ctrl-u", HalfPageUp, c),
        KeyBinding::new("d", HalfPageDown, c),
        KeyBinding::new("u", HalfPageUp, c),
        KeyBinding::new("g g", Top, c),
        KeyBinding::new("shift-g", Bottom, c),
    ]
}

/// `el` with the cursor actions sent to `go`.
pub fn on_moves<V: 'static, E: InteractiveElement>(
    el: E,
    cx: &mut Context<V>,
    go: fn(&mut V, Move, &mut Window, &mut Context<V>),
) -> E {
    el.on_action(cx.listener(move |v, _: &Down, w, cx| go(v, Move::Lines(1.0), w, cx)))
        .on_action(cx.listener(move |v, _: &Up, w, cx| go(v, Move::Lines(-1.0), w, cx)))
        .on_action(
            cx.listener(move |v, _: &HalfPageDown, w, cx| go(v, Move::HalfPages(1.0), w, cx)),
        )
        .on_action(cx.listener(move |v, _: &HalfPageUp, w, cx| go(v, Move::HalfPages(-1.0), w, cx)))
        .on_action(cx.listener(move |v, _: &PageDown, w, cx| go(v, Move::HalfPages(2.0), w, cx)))
        .on_action(cx.listener(move |v, _: &PageUp, w, cx| go(v, Move::HalfPages(-2.0), w, cx)))
        .on_action(cx.listener(move |v, _: &Top, w, cx| go(v, Move::Top, w, cx)))
        .on_action(cx.listener(move |v, _: &Bottom, w, cx| go(v, Move::Bottom, w, cx)))
}

/// `el` with `}` and `{` sent to `go`, with true for the next section.
pub fn on_sections<V: 'static, E: InteractiveElement>(
    el: E,
    cx: &mut Context<V>,
    go: fn(&mut V, bool, &mut Window, &mut Context<V>),
) -> E {
    el.on_action(cx.listener(move |v, _: &NextSection, w, cx| go(v, true, w, cx)))
        .on_action(cx.listener(move |v, _: &PrevSection, w, cx| go(v, false, w, cx)))
}

/// Where `}` (forward) or `{` lands from `at`, given where each section starts: the next start,
/// or the start of the section `at` is in, else the one before, as vim's paragraph keys do.
pub fn section_jump<T: PartialOrd + Copy>(starts: &[T], at: T, forward: bool) -> Option<T> {
    let pick = |a: T, b: T| if (b < a) == forward { b } else { a };
    starts
        .iter()
        .copied()
        .filter(|s| if forward { *s > at } else { *s < at })
        .reduce(pick)
}

/// Where the cursor goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Move {
    /// By this many lines; negative is up.
    Lines(f32),
    /// By this many half views; negative is up.
    HalfPages(f32),
    Top,
    Bottom,
    /// To this content y, shown at the top of the view: a section heading.
    To(f32),
}

/// The cursor's new top and the view's new top, both in content pixels, for one move.
/// A cursor scrolled out of view starts from the view's edge, as in vim.
pub fn step(y: f32, m: Move, line: f32, view_top: f32, view_h: f32, content_h: f32) -> (f32, f32) {
    let last = (content_h - line).max(0.0);
    let max_top = (content_h - view_h).max(0.0);
    if let Move::To(to) = m {
        let to = to.clamp(0.0, last);
        return (to, to.clamp(0.0, max_top));
    }
    let y = y.clamp(view_top, (view_top + view_h - line).max(view_top));
    let y = match m {
        Move::Lines(n) => y + n * line,
        Move::HalfPages(n) => y + n * (view_h / 2.0).max(line),
        Move::Top | Move::To(_) => 0.0,
        Move::Bottom => last,
    }
    .clamp(0.0, last);
    let top = if y < view_top {
        y
    } else if y + line > view_top + view_h {
        y + line - view_h
    } else {
        view_top
    };
    (y, top.clamp(0.0, max_top))
}

/// The cursor's place in one scrolled pane. It shows from the start, on the first line.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReadingCursor {
    /// Top of the cursor line, in content pixels.
    pub y: f32,
    /// A key moved it. Until then a pane that starts with chips draws none over them.
    pub moved: bool,
}

impl ReadingCursor {
    /// Moves the cursor by `m` and scrolls `handle` so the cursor stays in view.
    pub fn go(&mut self, m: Move, line: Pixels, handle: &ScrollHandle) {
        let view_h = f32::from(handle.bounds().size.height);
        let view_top = -f32::from(handle.offset().y);
        let content_h = view_h + f32::from(handle.max_offset().y);
        let (y, top) = step(self.y, m, f32::from(line), view_top, view_h, content_h);
        self.y = y;
        self.moved = true;
        let x = handle.offset().x;
        handle.set_offset(point(x, px(-top)));
    }

    /// The highlighted line, drawn over the content of a `relative` container; dimmed in a pane
    /// without the keys.
    pub fn band(&self, line: Pixels, focused: bool, cx: &gpui::App) -> impl IntoElement {
        let (fill, edge) = crate::theme::cursor_colors(focused, cx);
        div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(self.y))
            .h(line)
            .bg(fill)
            .border_l_2()
            .border_color(edge)
            .child(div())
    }
}

/// [`ReadingCursor::band`] over the whole of a `relative` row, for a list that has a row per line.
pub fn row_band(focused: bool, cx: &gpui::App) -> impl IntoElement + use<> {
    let (fill, edge) = crate::theme::cursor_colors(focused, cx);
    div()
        .absolute()
        .inset_0()
        .bg(fill)
        .border_l_2()
        .border_color(edge)
}

#[cfg(test)]
mod tests {
    use super::*;

    const L: f32 = 20.0;

    #[test]
    fn section_keys_go_to_the_next_start_or_back_to_this_sections_start() {
        let starts = [0, 4, 9];
        assert_eq!(section_jump(&starts, 2, true), Some(4));
        assert_eq!(section_jump(&starts, 9, true), None);
        assert_eq!(
            section_jump(&starts, 6, false),
            Some(4),
            "mid-section: its start"
        );
        assert_eq!(
            section_jump(&starts, 4, false),
            Some(0),
            "at a start: the one before"
        );
        assert_eq!(
            section_jump(&[120.0, 40.0], 0.0, true),
            Some(40.0),
            "any order"
        );
    }

    #[test]
    fn a_section_move_puts_its_heading_at_the_top_of_the_view() {
        assert_eq!(
            step(0.0, Move::To(400.0), L, 0.0, 100.0, 1000.0),
            (400.0, 400.0)
        );
        // Near the end the view stops at the bottom of the content.
        assert_eq!(
            step(0.0, Move::To(950.0), L, 0.0, 100.0, 1000.0),
            (950.0, 900.0)
        );
    }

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
