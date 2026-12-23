//! The detail pane's character cursor: a one-character block over the rendered markdown that
//! `h` `j` `k` `l` `w` `0` `$` move, with `v` and `V` to select and `y` to copy. Each markdown
//! block keeps a `TextViewState`, whose last paint says where every character sits, so the
//! cursor always lands on the text whatever the line heights.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;

use gpui::{App, AppContext as _, Bounds, Entity, Hsla, Pixels, Point, SharedString, point, px};
use gpui_component::text::{CaretAffinity, RangeHighlight, RenderedText, TextViewState};

gpui::actions!(
    caret,
    [
        Left,
        Right,
        WordNext,
        LineStart,
        LineEnd,
        VisualChar,
        VisualLine,
        Yank,
        LeaveVisual
    ]
);

/// Where the cursor is: a markdown block and a byte offset of its rendered text.
#[derive(Clone, Debug, PartialEq)]
pub struct Caret {
    pub doc: SharedString,
    pub at: usize,
}

/// What `v` and `V` select.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Visual {
    Char,
    Line,
}

/// A cursor move.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    WordNext,
    LineStart,
    LineEnd,
}

struct Doc {
    state: Entity<TextViewState>,
    text: String,
    /// Rendered offset to source offset, for the rendered text it was built from.
    map: Option<(RenderedText, Vec<Option<usize>>)>,
    /// The highlights last given to the state, so an unchanged set is not sent again.
    shown: Vec<(Range<usize>, Hsla)>,
}

/// The pane's markdown blocks, by element id.
#[derive(Default)]
pub struct Docs {
    docs: HashMap<SharedString, Doc>,
    /// Blocks drawn in the last render, top to bottom.
    order: Vec<SharedString>,
    /// Blocks to make or refresh once the render is done.
    pending: Vec<(SharedString, String)>,
}

/// The pane's blocks behind a `RefCell`, as the render helpers only get `&DetailPane`.
pub type DocsCell = RefCell<Docs>;

impl Docs {
    pub fn clear(&mut self) {
        *self = Docs::default();
    }

    /// Starts a render: blocks are listed again as they draw.
    pub fn begin(&mut self) {
        self.order.clear();
    }

    /// The state to draw block `id` with, noting it in draw order. A new block, or one whose text
    /// changed, is made or refreshed after the render; a new one draws stateless until then.
    pub fn view_for(&mut self, id: SharedString, text: &str) -> Option<Entity<TextViewState>> {
        self.order.push(id.clone());
        let doc = self.docs.get(&id);
        if doc.is_none_or(|d| d.text != text) {
            self.pending.push((id, text.to_owned()));
        }
        doc.map(|d| d.state.clone())
    }

    /// Makes and refreshes the blocks noted in the render; true when any changed.
    pub fn flush(&mut self, cx: &mut App) -> bool {
        let pending = std::mem::take(&mut self.pending);
        let changed = !pending.is_empty();
        for (id, text) in pending {
            match self.docs.get_mut(&id) {
                Some(d) => {
                    d.state.update(cx, |s, cx| s.set_text(&text, cx));
                    d.text = text;
                    d.map = None;
                }
                None => {
                    let state = cx.new(|cx| {
                        TextViewState::markdown(&text, cx)
                            .selectable(true)
                            .hit_testable(true)
                    });
                    let doc = Doc {
                        state,
                        text,
                        map: None,
                        shown: Vec::new(),
                    };
                    self.docs.insert(id, doc);
                }
            }
        }
        changed
    }

    /// Whether block `id` drew in the last render.
    pub fn has(&self, id: &SharedString) -> bool {
        self.order.contains(id)
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// The first block drawn, for a cursor that has none yet.
    pub fn first(&self) -> Option<Caret> {
        self.order.first().map(|doc| Caret {
            doc: doc.clone(),
            at: 0,
        })
    }

    fn rendered(&self, id: &SharedString, cx: &App) -> Option<RenderedText> {
        Some(self.docs.get(id)?.state.read(cx).rendered_text())
    }

    /// The source offset rendered at `at` in block `id`.
    fn source_at(&mut self, id: &SharedString, at: usize, cx: &App) -> Option<usize> {
        let doc = self.docs.get_mut(id)?;
        let rt = doc.state.read(cx).rendered_text();
        if doc.map.as_ref().is_none_or(|(r, _)| *r != rt) {
            let map = source_map(&rt);
            doc.map = Some((rt, map));
        }
        let (_, map) = doc.map.as_ref()?;
        map.get(at).copied().flatten()
    }

    /// The cursor's box in window coordinates, as the block last painted it.
    pub fn bounds(&mut self, c: &Caret, cx: &App) -> Option<Bounds<Pixels>> {
        let s = self.source_at(&c.doc, c.at, cx)?;
        let state = self.docs.get(&c.doc)?.state.read(cx);
        state.bounds_for_source_offset(s, CaretAffinity::Downstream)
    }

    fn view_bounds(&self, id: &SharedString, cx: &App) -> Option<Bounds<Pixels>> {
        let b = self.docs.get(id)?.state.read(cx).bounds();
        (b.size.height > px(0.)).then_some(b)
    }

    /// The character under window point `p` in block `id`.
    fn hit(&self, id: &SharedString, p: Point<Pixels>, cx: &App) -> Option<Caret> {
        let doc = self.docs.get(id)?;
        let state = doc.state.read(cx);
        let s = state.source_offset_for_point(p)?.offset();
        let rt = state.rendered_text();
        let src = rt.source();
        let end = next_boundary(src, s).max(s);
        let at = match rt.range_for_source(s..end) {
            Some(r) => r.start,
            None => rt.len(),
        };
        // Past the end of a line is its last character, as in vim.
        let at = stop_at_or_before(rt.as_str(), at);
        Some(Caret {
            doc: id.clone(),
            at,
        })
    }

    /// The cursor after motion `m`, and the column `j` and `k` keep; `None` when it cannot move.
    pub fn step(
        &mut self,
        c: &Caret,
        m: Motion,
        want_x: Option<Pixels>,
        cx: &App,
    ) -> Option<(Caret, Option<Pixels>)> {
        let rt = self.rendered(&c.doc, cx)?;
        let text = rt.as_str();
        let moved = |at: usize| Caret {
            doc: c.doc.clone(),
            at,
        };
        match m {
            Motion::Right => next_stop(text, c.at, false).map(|a| (moved(a), None)),
            Motion::Left => prev_stop(text, c.at).map(|a| (moved(a), None)),
            Motion::WordNext => match next_word(text, c.at) {
                Some(a) => Some((moved(a), None)),
                None => {
                    let d = self.neighbour(&c.doc, true)?;
                    let at = first_stop(self.rendered(&d, cx)?.as_str());
                    Some((Caret { doc: d, at }, None))
                }
            },
            Motion::LineStart | Motion::LineEnd => {
                let b = self.bounds(c, cx)?;
                let vb = self.view_bounds(&c.doc, cx)?;
                let x = if m == Motion::LineStart {
                    vb.left() + px(1.)
                } else {
                    vb.right() - px(1.)
                };
                let y = b.top() + b.size.height / 2.;
                self.hit(&c.doc, point(x, y), cx).map(|c| (c, None))
            }
            Motion::Down | Motion::Up => self.vertical(c, m == Motion::Down, want_x, cx),
        }
    }

    fn vertical(
        &mut self,
        c: &Caret,
        down: bool,
        want_x: Option<Pixels>,
        cx: &App,
    ) -> Option<(Caret, Option<Pixels>)> {
        let b = self.bounds(c, cx)?;
        let x = want_x.unwrap_or(b.left() + px(1.));
        let h = b.size.height.max(px(8.));
        if let Some(vb) = self.view_bounds(&c.doc, cx) {
            // Step a line at a time, so a gap between paragraphs is crossed, not mistaken for the end.
            let mut y = if down {
                b.bottom() + h / 2.
            } else {
                b.top() - h / 2.
            };
            // The column may be past the edge of a pane that got narrower.
            let x = x.min(vb.right() - px(1.));
            while y > vb.top() && y < vb.bottom() {
                if let Some(n) = self.hit(&c.doc, point(x, y), cx)
                    && let Some(nb) = self.bounds(&n, cx)
                    && (nb.top() - b.top()).abs() > px(1.)
                {
                    return Some((n, Some(x)));
                }
                y = if down { y + h } else { y - h };
            }
        }
        // Off the block's edge: the nearest row of the next block that has one.
        let mut id = c.doc.clone();
        while let Some(d) = self.neighbour(&id, down) {
            if let Some(vb) = self.view_bounds(&d, cx) {
                let y = if down {
                    vb.top() + px(2.)
                } else {
                    vb.bottom() - px(2.)
                };
                let at = point(x.min(vb.right() - px(1.)), y);
                if let Some(n) = self.hit(&d, at, cx) {
                    return Some((n, Some(x)));
                }
            }
            id = d;
        }
        None
    }

    /// The block drawn after (or before) `id`.
    fn neighbour(&self, id: &SharedString, after: bool) -> Option<SharedString> {
        let i = self.order.iter().position(|d| d == id)?;
        let j = if after { i + 1 } else { i.checked_sub(1)? };
        self.order.get(j).cloned()
    }

    /// The cursor on the text at window height `y`: in the block there, else the next one down.
    pub fn at_height(&self, y: Pixels, cx: &App) -> Option<Caret> {
        let mut below = None;
        for id in &self.order {
            let Some(vb) = self.view_bounds(id, cx) else {
                continue;
            };
            if vb.top() <= y && y <= vb.bottom() {
                return self.hit(id, point(vb.left() + px(1.), y), cx);
            }
            if vb.top() > y && below.is_none() {
                below = self.hit(id, point(vb.left() + px(1.), vb.top() + px(2.)), cx);
            }
        }
        below.or_else(|| {
            let id = self.order.last()?;
            let vb = self.view_bounds(id, cx)?;
            self.hit(id, point(vb.left() + px(1.), vb.bottom() - px(2.)), cx)
        })
    }

    /// Paints the cursor and any selection as highlights, sending only what changed.
    pub fn paint(
        &mut self,
        caret: Option<&Caret>,
        visual: Option<(Visual, &Caret)>,
        (caret_color, select_color): (Hsla, Hsla),
        cx: &mut App,
    ) {
        let selected = match (visual, caret) {
            (Some((mode, anchor)), Some(c)) => self.selection(mode, anchor, c, cx),
            _ => HashMap::new(),
        };
        let ids: Vec<SharedString> = self.docs.keys().cloned().collect();
        for id in ids {
            let Some(rt) = self.rendered(&id, cx) else {
                continue;
            };
            let mut want: Vec<(Range<usize>, Hsla)> = Vec::new();
            if let Some(r) = selected.get(&id).filter(|r| !r.is_empty()) {
                want.push((r.clone(), select_color));
            }
            if let Some(c) = caret.filter(|c| c.doc == id && self.order.contains(&id)) {
                let at = c.at.min(rt.len());
                let end = next_boundary(rt.as_str(), at);
                if end > at {
                    want.push((at..end, caret_color));
                }
            }
            let Some(doc) = self.docs.get_mut(&id) else {
                continue;
            };
            if doc.shown == want {
                continue;
            }
            let set = want.iter().map(|(r, c)| RangeHighlight::new(r.clone(), *c));
            let ok = doc.state.update(cx, |s, cx| {
                s.set_range_highlights(set.collect::<Vec<_>>(), cx)
            });
            doc.shown = if ok.is_ok() { want } else { Vec::new() };
        }
    }

    /// The selected range in each block, from `anchor` to `c` either way round.
    fn selection(
        &mut self,
        mode: Visual,
        anchor: &Caret,
        c: &Caret,
        cx: &App,
    ) -> HashMap<SharedString, Range<usize>> {
        let (Some(a), Some(b)) = (pos(&self.order, anchor), pos(&self.order, c)) else {
            return HashMap::new();
        };
        let (mut lo, mut hi) = if a <= b {
            (anchor.clone(), c.clone())
        } else {
            (c.clone(), anchor.clone())
        };
        if mode == Visual::Line {
            if let Some((s, _)) = self.step(&lo, Motion::LineStart, None, cx) {
                lo = s;
            }
            if let Some((e, _)) = self.step(&hi, Motion::LineEnd, None, cx) {
                hi = e;
            }
        }
        let (Some((li, _)), Some((hi_i, _))) = (pos(&self.order, &lo), pos(&self.order, &hi))
        else {
            return HashMap::new();
        };
        let mut out = HashMap::new();
        for i in li..=hi_i {
            let id = self.order[i].clone();
            let Some(rt) = self.rendered(&id, cx) else {
                continue;
            };
            let len = rt.len();
            let start = if i == li { lo.at.min(len) } else { 0 };
            let end = if i == hi_i {
                next_boundary(rt.as_str(), hi.at.min(len))
            } else {
                len
            };
            out.insert(id, start..end.max(start));
        }
        out
    }

    /// The text from `anchor` to `c`, blocks joined by a blank line, for `y`.
    pub fn selected_text(&mut self, mode: Visual, anchor: &Caret, c: &Caret, cx: &App) -> String {
        let ranges = self.selection(mode, anchor, c, cx);
        let mut parts = Vec::new();
        for id in self.order.clone() {
            if let (Some(r), Some(rt)) = (ranges.get(&id), self.rendered(&id, cx)) {
                parts.push(rt.as_str()[r.clone()].trim_end_matches('\n').to_owned());
            }
        }
        parts.join("\n\n")
    }
}

/// Where `x` is in draw order: its block's place, then its offset.
fn pos(order: &[SharedString], x: &Caret) -> Option<(usize, usize)> {
    Some((order.iter().position(|d| *d == x.doc)?, x.at))
}

/// Rendered offset to the source offset it came from, for each byte of `rt` and its end.
pub fn source_map(rt: &RenderedText) -> Vec<Option<usize>> {
    let src = rt.source();
    let mut map = vec![None; rt.len() + 1];
    for (s, ch) in src.char_indices() {
        if let Some(r) = rt.range_for_source(s..s + ch.len_utf8()) {
            for slot in &mut map[r] {
                slot.get_or_insert(s);
            }
        }
    }
    map[rt.len()] = Some(src.len());
    map
}

/// The offset of the character after the one at `at`, or `at` at the end.
pub fn next_boundary(text: &str, at: usize) -> usize {
    text.get(at..)
        .and_then(|t| t.chars().next())
        .map_or(at, |c| at + c.len_utf8())
}

/// Whether the cursor may rest on the character at `at`: not a line break, not past the end.
fn is_stop(text: &str, at: usize) -> bool {
    text.get(at..)
        .and_then(|t| t.chars().next())
        .is_some_and(|c| c != '\n')
}

fn first_stop(text: &str) -> usize {
    text.char_indices()
        .find(|(i, _)| is_stop(text, *i))
        .map_or(0, |(i, _)| i)
}

/// `l`: the next character on the same line (or past line breaks when `cross`).
pub fn next_stop(text: &str, at: usize, cross: bool) -> Option<usize> {
    let mut i = next_boundary(text, at);
    while i < text.len() {
        if is_stop(text, i) {
            return Some(i);
        }
        if !cross {
            return None;
        }
        i = next_boundary(text, i);
    }
    None
}

/// `h`: the character before on the same line.
pub fn prev_stop(text: &str, at: usize) -> Option<usize> {
    let (i, c) = text.get(..at)?.char_indices().next_back()?;
    (c != '\n').then_some(i)
}

/// `at`, or the character before it when `at` is a line break or the end.
fn stop_at_or_before(text: &str, at: usize) -> usize {
    if is_stop(text, at) {
        return at;
    }
    prev_stop(text, at).unwrap_or(at)
}

/// `w`: the start of the next word, across lines; `None` at the end of the text.
pub fn next_word(text: &str, at: usize) -> Option<usize> {
    let class = |c: char| {
        if c.is_whitespace() {
            0
        } else if c.is_alphanumeric() || c == '_' {
            1
        } else {
            2
        }
    };
    let mut chars = text.get(at..)?.char_indices().map(|(i, c)| (at + i, c));
    let (_, first) = chars.next()?;
    let start = class(first);
    let mut left_word = start == 0;
    for (i, c) in chars {
        let k = class(c);
        if k == 0 {
            left_word = true;
        } else if left_word || k != start {
            return Some(i);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h_and_l_stay_on_the_line_and_w_crosses_it() {
        let t = "ab cd\nef";
        assert_eq!(next_stop(t, 0, false), Some(1));
        assert_eq!(next_stop(t, 4, false), None, "l stops at the line end");
        assert_eq!(prev_stop(t, 6), None, "h stops at the line start");
        assert_eq!(next_word(t, 0), Some(3));
        assert_eq!(next_word(t, 3), Some(6), "w goes on to the next line");
        assert_eq!(next_word(t, 6), None);
        assert_eq!(
            next_word("a.b", 0),
            Some(1),
            "punctuation is a word of its own"
        );
    }

    #[test]
    fn each_rendered_character_maps_back_to_its_source() {
        let app = gpui::TestAppContext::single();
        app.update(|cx| {
            let state = cx.new(|cx| TextViewState::markdown("**ab** c", cx));
            let rt = state.read(cx).rendered_text();
            assert_eq!(rt.as_str().trim_end(), "ab c");
            let map = source_map(&rt);
            assert_eq!(map[0], Some(2), "a comes after the bold marks");
            assert_eq!(map[3], Some(7));
        });
    }
}
