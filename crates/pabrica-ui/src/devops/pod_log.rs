//! The open pod's log. Only the lines in view are drawn: there can be 3,000, and one can wrap to
//! any height.

use gpui::{FollowMode, ListAlignment, ListOffset, ListState, Pixels, px};
use pabrica_core::PodLogLine;

use crate::reading_cursor::Move;

/// Lines kept of an open pod's tailed log.
const MAX: usize = 3000;

pub(super) struct PodLog {
    lines: Vec<PodLogLine>,
    pub list: ListState,
    /// The line with the reading cursor. None until a key or the wheel leaves the end.
    at: Option<usize>,
    /// Keep the log scrolled to its end. Scrolling up pauses it.
    follow: bool,
    /// The user scrolled down, so reaching the end resumes following.
    check_bottom: bool,
}

impl PodLog {
    pub fn new() -> Self {
        // A page further on must be measured already, or a jump there falls short.
        let list = ListState::new(0, ListAlignment::Top, px(3000.));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            lines: Vec::new(),
            list,
            at: None,
            follow: true,
            check_bottom: false,
        }
    }

    pub fn lines(&self) -> &[PodLogLine] {
        &self.lines
    }

    pub fn following(&self) -> bool {
        self.follow
    }

    /// Several containers write to it, so each line names its own.
    pub fn multi(&self) -> bool {
        let mut names = self.lines.iter().map(|l| &l.container);
        names.next().is_some_and(|f| names.any(|n| n != f))
    }

    pub fn add(&mut self, new: Vec<PodLogLine>) {
        let (old, multi) = (self.lines.len(), self.multi());
        self.lines.extend(new);
        let over = self.lines.len().saturating_sub(MAX);
        self.lines.drain(..over);
        let gone = over.min(old);
        self.list.splice(0..gone, 0);
        let kept = old - gone;
        self.list.splice(kept..kept, self.lines.len() - kept);
        self.at = self.at.map(|at| at.saturating_sub(over));
        if multi != self.multi() {
            self.list.remeasure();
        }
    }

    /// The whole log again, for a log with no times to ask for newer lines by.
    pub fn replace(&mut self, new: Vec<PodLogLine>) {
        if new != self.lines {
            self.list.splice(0..self.lines.len(), 0);
            self.lines.clear();
            self.add(new);
            self.at = self.at.map(|at| at.min(self.last()));
        }
    }

    fn last(&self) -> usize {
        self.lines.len().saturating_sub(1)
    }

    /// The line the cursor is on: the newest one while it follows.
    pub fn cursor(&self) -> usize {
        self.at.unwrap_or_else(|| self.last())
    }

    pub fn follow(&mut self) {
        (self.at, self.follow, self.check_bottom) = (None, true, false);
        self.list.set_follow_mode(FollowMode::Tail);
    }

    fn pause(&mut self) {
        self.at.get_or_insert(self.lines.len().saturating_sub(1));
        (self.follow, self.check_bottom) = (false, false);
        self.list.set_follow_mode(FollowMode::Normal);
    }

    /// The first and the last line that show.
    fn in_view(&self) -> (usize, usize) {
        let bottom = self.list.viewport_bounds().bottom() + px(1.);
        let top = self.list.logical_scroll_top().item_ix.min(self.last());
        let end = (top..self.lines.len())
            .take_while(|&i| (self.list.bounds_for_item(i)).is_some_and(|b| b.bottom() <= bottom))
            .last();
        (top, end.unwrap_or(top))
    }

    /// How much taller than the view line `i` is.
    fn taller(&self, i: usize) -> Option<Pixels> {
        let all = self.list.bounds_for_item(i)?.size.height;
        let over = all - self.list.viewport_bounds().size.height;
        (over > px(1.)).then_some(over)
    }

    /// A cursor scrolled out of view starts from the view's edge, as in vim. The end follows again.
    /// A line taller than the view is read to its end first, by `row` for each `j`.
    pub fn go(&mut self, m: Move, row: Pixels) {
        if self.lines.is_empty() {
            return;
        }
        if m == Move::Bottom {
            return self.follow();
        }
        let (top, bottom) = self.in_view();
        let at = self.cursor().clamp(top, bottom);
        let half = ((bottom + 1 - top) / 2).max(1) as f32;
        let by = match m {
            Move::Lines(n) => n,
            Move::HalfPages(n) => n * half,
            Move::Top | Move::Bottom | Move::To(_) => -(at as f32),
        };
        self.pause();
        self.at = Some(at);
        let down = by > 0.;
        let view = self.list.viewport_bounds();
        let tall = self.taller(at).and(self.list.bounds_for_item(at));
        if let Some(b) = tall.filter(|_| m != Move::Top) {
            let rest = match down {
                true => b.bottom() - view.bottom(),
                false => view.top() - b.top(),
            };
            let part = match m {
                Move::HalfPages(n) => view.size.height * 0.5 * n.abs(),
                Move::Lines(n) => row * n.abs(),
                Move::Top | Move::Bottom | Move::To(_) => rest,
            };
            if rest > px(1.) {
                let by = part.min(rest);
                return self.list.scroll_by(if down { by } else { -by });
            }
        }
        let mut to = at.saturating_add_signed(by as isize).min(self.last());
        let start = |i| ListOffset {
            item_ix: i,
            offset_in_item: px(0.),
        };
        if to < at {
            // A line above the view has no size to read until the list is there.
            self.list.scroll_to(start(to));
            if m != Move::Top {
                to = (to..at)
                    .rev()
                    .find(|&i| self.taller(i).is_some())
                    .unwrap_or(to);
            }
        } else {
            to = (at + 1..=to)
                .find(|&i| self.taller(i).is_some())
                .unwrap_or(to);
        }
        self.at = Some(to);
        match self.taller(to) {
            Some(over) => {
                self.list.scroll_to(start(to));
                if !down && m != Move::Top {
                    self.list.scroll_by(over);
                }
            }
            None => self.list.scroll_to_reveal_item(to),
        }
    }

    /// The wheel moved by `dy`: up pauses, and the end is looked for on the way down.
    pub fn wheel(&mut self, dy: Pixels) {
        if dy > px(0.) {
            self.pause();
        } else if dy < px(0.) {
            self.check_bottom = !self.follow;
        }
    }

    /// Back at the end after scrolling down: follow again.
    pub fn resume_at_end(&mut self) {
        let end = self.list.viewport_bounds().bottom() + px(4.);
        let last = self.list.bounds_for_item(self.last());
        if self.check_bottom && last.is_some_and(|b| b.bottom() <= end) {
            self.follow();
        }
    }
}
