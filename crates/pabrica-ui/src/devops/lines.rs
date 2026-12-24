//! The cursor of the Logs results, whose lines wrap to any height.

use gpui::{Pixels, ScrollHandle, point, px};

use crate::reading_cursor::Move;

/// Each line's top and bottom in the content, as last drawn.
type Row = (Pixels, Pixels);

/// The line the cursor is on after `m`, and the top of the view. A line taller than the view is
/// read to its end before the cursor goes on. One out of view starts from the view's edge.
fn go(
    m: Move,
    at: usize,
    rows: &[Row],
    (top, height): (Pixels, Pixels),
    row: Pixels,
) -> (usize, Pixels) {
    let last = rows.len() - 1;
    let end = top + height;
    let tall = |i: usize| rows[i].1 - rows[i].0 > height + px(1.);
    let mut at = at.min(last);
    if rows[at].1 <= top || rows[at].0 >= end {
        let seen = |r: &Row| r.1 > top && r.0 < end;
        let edge = match rows[at].1 <= top {
            true => rows.iter().position(seen),
            false => rows.iter().rposition(seen),
        };
        at = edge.unwrap_or(at);
    }
    let (down, part) = match m {
        Move::Lines(n) => (n > 0., row * n.abs()),
        Move::HalfPages(n) => (n > 0., height * 0.5 * n.abs()),
        Move::Top | Move::To(_) => return (0, px(0.)),
        Move::Bottom => (true, px(0.)),
    };
    if tall(at) && m != Move::Bottom {
        let rest = if down {
            rows[at].1 - end
        } else {
            top - rows[at].0
        };
        if rest > px(1.) {
            let by = part.min(rest);
            return (at, if down { top + by } else { top - by });
        }
    }
    let to = match m {
        Move::Lines(n) => at.saturating_add_signed(n as isize).min(last),
        Move::HalfPages(_) if down => {
            let y = rows[at].0 + part;
            let to = rows.iter().rposition(|r| r.0 <= y).unwrap_or(last);
            to.max((at + 1).min(last))
        }
        Move::HalfPages(_) => {
            let y = rows[at].0 - part;
            let to = rows.iter().position(|r| r.1 > y).unwrap_or(0);
            to.min(at.saturating_sub(1))
        }
        _ => last,
    };
    // A tall one on the way is not jumped over.
    let to = match (m, down) {
        (Move::Bottom, _) => to,
        (_, true) => (at + 1..=to).find(|&i| tall(i)).unwrap_or(to),
        (_, false) => (to..at).rev().find(|&i| tall(i)).unwrap_or(to),
    };
    let (first, bottom) = rows[to];
    let top = if tall(to) {
        match down && m != Move::Bottom {
            true => first,
            false => bottom - height,
        }
    } else if first < top {
        first
    } else {
        top.max(bottom - height)
    };
    (to, top)
}

/// Moves the cursor over the `n` lines that start at the child `first` of `scroll`.
pub(super) fn step(
    m: Move,
    at: usize,
    (first, n): (usize, usize),
    scroll: &ScrollHandle,
    row: Pixels,
) -> usize {
    let view = scroll.bounds();
    let place = |i| {
        let b = scroll.bounds_for_item(first + i)?;
        Some((b.top() - view.top(), b.bottom() - view.top()))
    };
    let rows: Vec<Row> = (0..n).map_while(place).collect();
    if rows.is_empty() {
        return at;
    }
    let old = scroll.offset();
    let (to, top) = go(m, at, &rows, (-old.y, view.size.height), row);
    // What is above the lines and below them shows with the first and the last.
    let top = match to {
        0 if !matches!(m, Move::Lines(n) | Move::HalfPages(n) if n > 0.) && top <= rows[0].0 => {
            px(0.)
        }
        _ if m == Move::Bottom => scroll.max_offset().y,
        _ => top,
    };
    scroll.set_offset(point(old.x, -top));
    to
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines of these heights, one under the other.
    fn rows(heights: &[f32]) -> Vec<Row> {
        let mut y = 0.;
        let mut one = |h: &f32| {
            y += h;
            (px(y - h), px(y))
        };
        heights.iter().map(&mut one).collect()
    }

    #[test]
    fn a_tall_line_is_read_to_its_end_both_ways() {
        let rows = rows(&[20., 20., 250., 20., 20.]);
        for (m, back) in [
            (Move::Lines(1.), Move::Lines(-1.)),
            (Move::HalfPages(1.), Move::HalfPages(-1.)),
        ] {
            let (mut at, mut top) = (0, px(0.));
            for (m, end) in [(m, 4), (back, 0)] {
                let mut seen = Vec::new();
                for _ in 0..60 {
                    (at, top) = go(m, at, &rows, (top, px(100.)), px(20.));
                    if at == 2 {
                        seen.push(top);
                    }
                }
                assert_eq!(at, end, "{m:?}");
                let (lo, hi) = (seen.iter().min().unwrap(), seen.iter().max().unwrap());
                assert!(*lo <= px(40.) && *hi >= px(190.), "{m:?}: {seen:?}");
                let jump = |w: &[Pixels]| (w[1] - w[0]).abs() <= px(100.);
                assert!(seen.windows(2).all(jump), "{m:?}: {seen:?}");
            }
        }
    }

    #[test]
    fn half_a_page_and_the_ends_go_by_height() {
        let rows = rows(&[20.; 50]);
        let view = (px(0.), px(200.));
        assert_eq!(
            go(Move::HalfPages(1.), 0, &rows, view, px(20.)),
            (5, px(0.))
        );
        assert_eq!(go(Move::Bottom, 0, &rows, view, px(20.)), (49, px(800.)));
        assert_eq!(
            go(Move::Top, 49, &rows, (px(800.), px(200.)), px(20.)),
            (0, px(0.))
        );
        // The wheel left the cursor above the view.
        assert_eq!(
            go(Move::Lines(1.), 0, &rows, (px(400.), px(200.)), px(20.)).0,
            21
        );
    }
}
