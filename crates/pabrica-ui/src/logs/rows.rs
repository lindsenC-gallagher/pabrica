//! A list beside the log with a cursor: the side panels, the log groups and the S3 folder. `j`
//! and `k` move, `Enter` and `Space` do what a click on the row does. The rows are not of the
//! kit's `List`: each panel has text, boxes and buttons between them.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    Context, Div, FocusHandle, InteractiveElement, ParentElement, ScrollHandle, Stateful,
    StatefulInteractiveElement, Styled, Window, canvas, point, prelude::*, px,
};

use super::{Bottom, Top};
use super::{LineDown, LineUp, LogsPage, OpenLine, PageDown, PageUp, TickRow};
use crate::keymap::HALF_PAGE;
use crate::reading_cursor::{bring_into_view, row_band};

/// What a row does.
pub(super) type Does = Rc<dyn Fn(&mut LogsPage, &mut Window, &mut Context<LogsPage>)>;
/// The list on the page that a row is in.
pub(super) type Which = fn(&mut LogsPage) -> &mut Rows;

pub(super) struct Rows {
    pub focus: FocusHandle,
    pub scroll: ScrollHandle,
    pub at: usize,
    /// The next draw scrolls to the cursor.
    reveal: Rc<Cell<bool>>,
    /// What each row drawn last does, and whether `Enter` then goes on to the log.
    does: Vec<(Does, bool)>,
    which: Which,
}

/// The rows of one draw.
pub(super) struct Draw {
    at: usize,
    keyed: bool,
    scroll: ScrollHandle,
    reveal: Rc<Cell<bool>>,
    does: Vec<(Does, bool)>,
    which: Which,
}

impl Rows {
    pub fn new(which: Which, cx: &mut Context<LogsPage>) -> Self {
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            at: 0,
            reveal: Rc::default(),
            does: Vec::new(),
            which,
        }
    }

    pub fn draw(&self, window: &Window) -> Draw {
        Draw {
            at: self.at,
            keyed: self.focus.is_focused(window),
            scroll: self.scroll.clone(),
            reveal: self.reveal.clone(),
            does: Vec::new(),
            which: self.which,
        }
    }

    pub fn drawn(&mut self, d: Draw) {
        self.does = d.does;
    }

    pub fn go(&mut self, to: usize) {
        self.at = to;
        self.reveal.set(true);
    }

    fn step(&mut self, by: isize) {
        let last = self.does.len().saturating_sub(1);
        self.go(self.at.min(last).saturating_add_signed(by).min(last));
        if self.at == 0 && by < 0 || self.does.is_empty() {
            // What is above the first row shows with it. A panel with no rows only scrolls.
            let y = match self.does.is_empty() {
                true => self.scroll.offset().y - px(20.) * by.clamp(-1_000, 1_000) as f32,
                false => px(0.),
            };
            let y = y.max(-self.scroll.max_offset().y).min(px(0.));
            self.scroll.set_offset(point(px(0.), y));
        }
    }
}

impl Draw {
    pub fn is_empty(&self) -> bool {
        self.does.is_empty()
    }

    /// `el` as the next row, with the cursor on it when it is there. `goes`: `Enter` leaves the
    /// list for the log.
    pub fn row(
        &mut self,
        el: Stateful<Div>,
        goes: bool,
        does: Does,
        cx: &Context<LogsPage>,
    ) -> Stateful<Div> {
        let (ix, which) = (self.does.len(), self.which);
        self.does.push((does.clone(), goes));
        el.relative()
            .on_click(cx.listener(move |this, _, window, cx| {
                which(this).at = ix;
                does(this, window, cx);
            }))
            .when(ix == self.at, |d| {
                let (scroll, reveal) = (self.scroll.clone(), self.reveal.clone());
                let see = canvas(
                    move |b, window, _| {
                        if reveal.take() && !bring_into_view(&scroll, b) {
                            // This frame still has the old place.
                            window.request_animation_frame();
                        }
                    },
                    |_, _, _, _| {},
                );
                d.child(row_band(self.keyed, cx))
                    .child(see.absolute().size_full())
            })
    }
}

/// The keys of the list on `el`, which has its rows and scrolls.
pub(super) fn keys(
    el: Stateful<Div>,
    which: Which,
    r: &Rows,
    cx: &mut Context<LogsPage>,
) -> Stateful<Div> {
    let step = |by: isize| {
        move |this: &mut LogsPage, cx: &mut Context<LogsPage>| {
            which(this).step(by);
            cx.notify();
        }
    };
    let page = HALF_PAGE as isize * 2;
    let (down, up, page_down, page_up) = (step(1), step(-1), step(page), step(-page));
    let (top, bottom) = (step(isize::MIN / 2), step(isize::MAX / 2));
    let run =
        move |this: &mut LogsPage, leave: bool, w: &mut Window, cx: &mut Context<LogsPage>| {
            let r = which(this);
            // A button that has the keys keeps its Enter and its Space.
            if !r.focus.is_focused(w) {
                return cx.propagate();
            }
            let Some((does, goes)) = r.does.get(r.at).cloned() else {
                return;
            };
            does(this, w, cx);
            if leave && goes {
                w.focus(&this.focus, cx);
            }
            cx.notify();
        };
    use crate::keymap::{HalfPageDown, HalfPageUp, SelectFirst, SelectLast};
    let half = HALF_PAGE as isize;
    let (half_down, half_up) = (step(half), step(-half));
    el.key_context("LogsList")
        .track_focus(&r.focus)
        .track_scroll(&r.scroll)
        .on_action(cx.listener(move |this, _: &LineDown, _, cx| down(this, cx)))
        .on_action(cx.listener(move |this, _: &LineUp, _, cx| up(this, cx)))
        .on_action(cx.listener(move |this, _: &PageDown, _, cx| page_down(this, cx)))
        .on_action(cx.listener(move |this, _: &PageUp, _, cx| page_up(this, cx)))
        .on_action(cx.listener(move |this, _: &HalfPageDown, _, cx| half_down(this, cx)))
        .on_action(cx.listener(move |this, _: &HalfPageUp, _, cx| half_up(this, cx)))
        .on_action(cx.listener(move |this, _: &Top, _, cx| top(this, cx)))
        .on_action(cx.listener(move |this, _: &SelectFirst, _, cx| top(this, cx)))
        .on_action(cx.listener(move |this, _: &Bottom, _, cx| bottom(this, cx)))
        .on_action(cx.listener(move |this, _: &SelectLast, _, cx| bottom(this, cx)))
        .on_action(cx.listener(move |this, _: &OpenLine, w, cx| run(this, true, w, cx)))
        .on_action(cx.listener(move |this, _: &TickRow, w, cx| run(this, false, w, cx)))
}
