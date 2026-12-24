//! The character cursor of a pane you read: a one-character block over the text that `h` `j` `k`
//! `l` `w` `b` `e` `0` `$` move, with `v` and `V` to select and `y` to copy. A markdown block keeps
//! a `TextViewState` and other text is drawn with [`words`]. Their last paint says where every
//! character is, so the cursor always lands on the text whatever the line heights.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, AppContext as _, Bounds, Element, ElementId, Entity, GlobalElementId, HighlightStyle,
    Hsla, InspectorElementId, InteractiveElement, KeyBinding, LayoutId, Pixels, Point,
    ScrollHandle, SharedString, StyledText, TextLayout, Window, point, px, size,
};
use gpui_component::ActiveTheme as _;
use gpui_component::text::{CaretAffinity, RangeHighlight, RenderedText, TextViewState};

use crate::reading_cursor::{Move, step};

gpui::actions!(
    caret,
    [
        Left,
        Right,
        WordNext,
        WordPrev,
        WordEnd,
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
    WordPrev,
    WordEnd,
    LineStart,
    LineEnd,
}

/// A piece of text with a background, and the colour of its letters when that changes too.
type Mark = (Range<usize>, Hsla, Option<Hsla>);

struct Doc {
    state: Entity<TextViewState>,
    text: String,
    /// Rendered offset to source offset, for the rendered text it was built from.
    map: Option<(RenderedText, Vec<Option<usize>>)>,
    /// The highlights last given to the state, so an unchanged set is not sent again.
    shown: Vec<Mark>,
}

/// Text drawn with [`words`]: what it last painted, and where.
#[derive(Default)]
struct Plain {
    text: SharedString,
    painted: Option<(String, TextLayout)>,
    marks: Vec<Mark>,
}

/// The pane's texts, by element id.
#[derive(Default)]
pub struct Docs {
    docs: HashMap<SharedString, Doc>,
    plain: HashMap<SharedString, Plain>,
    /// Texts drawn in the last render, top to bottom.
    order: Vec<SharedString>,
    /// How many of each text the render has listed so far.
    seen: HashMap<SharedString, usize>,
    /// Blocks to make or refresh once the render is done.
    pending: Vec<(SharedString, String)>,
}

/// The pane's texts behind a `RefCell`, as the render helpers only get `&DetailPane`.
pub type DocsCell = RefCell<Docs>;

thread_local! {
    /// The pane that renders now, so [`words`] needs no pane passed down to every helper.
    static RENDERING: RefCell<Option<Rc<DocsCell>>> = const { RefCell::new(None) };
}

/// `text` that the character cursor can go over, when the pane it is drawn in has one.
pub fn words(text: impl Into<SharedString>) -> Words {
    let text = text.into();
    let docs = RENDERING.with(|r| r.borrow().clone());
    let place = docs.map(|docs| {
        let id = docs.borrow_mut().list_words(&text);
        (docs, id)
    });
    Words {
        inner: StyledText::new(text.clone()),
        text,
        place,
    }
}

pub struct Words {
    text: SharedString,
    place: Option<(Rc<DocsCell>, SharedString)>,
    inner: StyledText,
}

impl Element for Words {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        if let Some((docs, at)) = &self.place {
            let docs = docs.borrow();
            let marks = docs.plain.get(at).map_or(&[][..], |p| &p.marks);
            // The marks are for the text as painted, which a narrow pane may have cut short.
            let fit = |i: usize| self.text.floor_char_boundary(i);
            let marks: Vec<_> = marks
                .iter()
                .map(|(r, back, letters)| {
                    let style = HighlightStyle {
                        background_color: Some(*back),
                        color: *letters,
                        ..Default::default()
                    };
                    (fit(r.start)..fit(r.end), style)
                })
                .filter(|(r, _)| !r.is_empty())
                .collect();
            if !marks.is_empty() {
                self.inner = StyledText::new(self.text.clone()).with_highlights(marks);
            }
        }
        self.inner.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner
            .prepaint(id, inspector, bounds, state, window, cx);
        if let Some((docs, at)) = &self.place
            && let Some(p) = docs.borrow_mut().plain.get_mut(at)
        {
            let layout = self.inner.layout().clone();
            p.painted = Some((layout.text(), layout));
        }
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner
            .paint(id, inspector, bounds, state, prepaint, window, cx);
    }
}

/// The motion keys of a pane you read, for vim style. The detail pane lists its own in the keymap.
pub fn vim_bindings() -> impl Iterator<Item = KeyBinding> {
    const PANES: [&str; 4] = [
        "KeySheet",
        "QuestionText",
        "ChatPanel && !Input",
        "Runbook && !Input",
    ];
    PANES.into_iter().flat_map(|c| {
        let c = Some(c);
        [
            KeyBinding::new("h", Left, c),
            KeyBinding::new("left", Left, c),
            KeyBinding::new("l", Right, c),
            KeyBinding::new("right", Right, c),
            KeyBinding::new("w", WordNext, c),
            KeyBinding::new("b", WordPrev, c),
            KeyBinding::new("e", WordEnd, c),
            KeyBinding::new("0", LineStart, c),
            KeyBinding::new("$", LineEnd, c),
        ]
    })
}

/// `el` with the motion keys sent to `go`.
pub fn on_motions<E: InteractiveElement>(
    el: E,
    go: impl Fn(Motion, &mut Window, &mut App) + Clone + 'static,
) -> E {
    let to = |m: Motion| {
        let go = go.clone();
        move |window: &mut Window, cx: &mut App| go(m, window, cx)
    };
    let (left, right) = (to(Motion::Left), to(Motion::Right));
    let (next, prev, end) = (
        to(Motion::WordNext),
        to(Motion::WordPrev),
        to(Motion::WordEnd),
    );
    let (first, last) = (to(Motion::LineStart), to(Motion::LineEnd));
    el.on_action(move |_: &Left, w, cx| left(w, cx))
        .on_action(move |_: &Right, w, cx| right(w, cx))
        .on_action(move |_: &WordNext, w, cx| next(w, cx))
        .on_action(move |_: &WordPrev, w, cx| prev(w, cx))
        .on_action(move |_: &WordEnd, w, cx| end(w, cx))
        .on_action(move |_: &LineStart, w, cx| first(w, cx))
        .on_action(move |_: &LineEnd, w, cx| last(w, cx))
}

/// The block's colours: the letter's own two swapped, as in a terminal. In the default style, and
/// in a pane without the keys, a faint block and no change to the letter.
pub fn block_colors(focused: bool, cx: &App) -> (Hsla, Option<Hsla>) {
    if focused && crate::keymap::ActiveKeys::get(cx).vim() {
        (cx.theme().foreground, Some(cx.theme().background))
    } else {
        let (_, edge) = crate::theme::cursor_colors(focused, cx);
        (edge.opacity(0.5), None)
    }
}

/// The character cursor of one scrolled pane: draw between [`begin`](Self::begin) and
/// [`end`](Self::end), and send it the moves.
#[derive(Default)]
pub struct TextCursor {
    pub docs: Rc<DocsCell>,
    pub at: Option<Caret>,
    /// Where a selection started, and how it selects.
    pub visual: Option<(Visual, Caret)>,
    /// Where it was last shown, in content pixels.
    pub y: f32,
    /// The column `j` and `k` keep, from the pane's left edge.
    want_x: Option<Pixels>,
    /// The keys are on something else in the pane, so no block is drawn.
    pub hidden: bool,
}

impl TextCursor {
    /// Starts a render. In vim style everything drawn with [`words`] until `end` is in it.
    pub fn begin(&self, cx: &App) {
        self.docs.borrow_mut().begin();
        let vim = crate::keymap::ActiveKeys::get(cx).vim();
        RENDERING.with(|r| *r.borrow_mut() = vim.then(|| self.docs.clone()));
    }

    /// Ends the render and paints the cursor. Whether there is any text for it, and whether the
    /// pane must draw once more.
    pub fn end(&mut self, focused: bool, cx: &mut App) -> (bool, bool) {
        RENDERING.with(|r| *r.borrow_mut() = None);
        let mut docs = self.docs.borrow_mut();
        let again = docs.flush(cx);
        if self.at.as_ref().is_none_or(|c| !docs.has(&c.doc)) {
            self.at = docs.first();
            self.visual = None;
        }
        let colors = (block_colors(focused, cx), cx.theme().selection);
        let visual = self.visual.as_ref().map(|(m, a)| (*m, a));
        let at = self.at.as_ref().filter(|_| !self.hidden);
        docs.paint(at, visual, colors, cx);
        (!docs.is_empty(), again)
    }

    pub fn reset(&mut self) {
        self.at = None;
        self.visual = None;
        self.want_x = None;
    }

    /// Moves the cursor and scrolls it into view; false when it cannot go that way.
    pub fn go(&mut self, m: Motion, scroll: &ScrollHandle, cx: &App) -> bool {
        let Some(c) = self.at.clone() else {
            return false;
        };
        let keep_x = matches!(m, Motion::Up | Motion::Down);
        // From the pane's edge, as the pane moves when the window changes size.
        let left = scroll.bounds().left();
        let want = self.want_x.filter(|_| keep_x).map(|x| x + left);
        let Some((to, x)) = self.docs.borrow_mut().step(&c, m, want, cx) else {
            return false;
        };
        self.at = Some(to);
        self.want_x = x.map(|x| x - left);
        self.show(scroll, cx);
        true
    }

    /// `j`, `k`, the pages and the ends. False when the pane has no text for a cursor, so the caller
    /// only scrolls.
    pub fn read(&mut self, m: Move, line: Pixels, scroll: &ScrollHandle, cx: &App) -> bool {
        let Some(b) = self.bounds(cx) else {
            return false;
        };
        let motion = match m {
            Move::Lines(n) if n > 0. => Some(Motion::Down),
            Move::Lines(_) => Some(Motion::Up),
            _ => None,
        };
        if motion.is_some_and(|m| self.go(m, scroll, cx)) {
            return true;
        }
        let (view, off) = (scroll.bounds(), scroll.offset());
        let y = f32::from(b.top() - view.top() - off.y);
        let view_h = f32::from(view.size.height);
        let content_h = view_h + f32::from(scroll.max_offset().y);
        let (y, top) = step(y, m, f32::from(line), -f32::from(off.y), view_h, content_h);
        let top = match m {
            // As in vim, the text goes along and the cursor keeps its place in the view.
            Move::HalfPages(n) => (-f32::from(off.y) + n * view_h / 2.)
                .min(content_h - view_h)
                .min(y)
                .max(y + f32::from(line) - view_h)
                .max(0.),
            _ => top,
        };
        scroll.set_offset(point(off.x, px(-top)));
        // At the last line `j` only shows what is below it.
        if motion.is_none() {
            // The texts are where the last paint had them, so by the old offset.
            let x = matches!(m, Move::HalfPages(_)).then_some(b.left());
            let y = if m == Move::Bottom { content_h } else { y };
            let at = view.top() + off.y + px(y + 2.);
            if let Some(c) = self.docs.borrow().at_height(at, x, cx) {
                self.at = Some(c);
                self.want_x = None;
            }
        }
        true
    }

    /// How many texts the render has listed so far.
    pub fn count(&self) -> usize {
        self.docs.borrow().order.len()
    }

    /// Which of the listed texts the cursor is in.
    pub fn place(&self) -> Option<usize> {
        let at = self.at.as_ref()?;
        self.docs.borrow().order.iter().position(|d| *d == at.doc)
    }

    /// Puts the cursor at the start of the listed `texts`, or on their last line.
    /// False when they have not painted yet.
    pub fn put(
        &mut self,
        texts: Range<usize>,
        last: bool,
        scroll: &ScrollHandle,
        cx: &App,
    ) -> bool {
        let docs = self.docs.borrow();
        let ids = docs.order.get(texts).unwrap_or_default();
        let at = |id: &SharedString| {
            let b = docs.view_bounds(id, cx)?;
            let y = if last {
                b.bottom() - px(2.)
            } else {
                b.top() + px(2.)
            };
            docs.hit(id, point(b.left() + px(1.), y), cx)
        };
        let at = if last {
            ids.iter().rev().find_map(at)
        } else {
            ids.iter().find_map(at)
        };
        drop(docs);
        if at.is_none() {
            return false;
        }
        self.at = at;
        self.want_x = None;
        self.show(scroll, cx);
        true
    }

    /// Scrolls so the cursor shows.
    fn show(&mut self, scroll: &ScrollHandle, cx: &App) {
        let Some(b) = self.bounds(cx) else { return };
        let view = scroll.bounds();
        let mut off = scroll.offset();
        self.y = f32::from(b.top() - view.top() - off.y);
        let pad = b.size.height;
        if b.top() < view.top() + pad {
            off.y += view.top() + pad - b.top();
        } else if b.bottom() > view.bottom() - pad {
            off.y -= b.bottom() - view.bottom() + pad;
        }
        off.y = off.y.clamp(-scroll.max_offset().y, px(0.));
        scroll.set_offset(off);
    }

    /// The cursor's box in the window, as last painted.
    pub fn bounds(&self, cx: &App) -> Option<Bounds<Pixels>> {
        self.docs.borrow_mut().bounds(self.at.as_ref()?, cx)
    }

    /// The character under the cursor.
    #[cfg(test)]
    pub fn letter(&self, cx: &App) -> Option<String> {
        let c = self.at.as_ref()?;
        let text = self.docs.borrow().text(&c.doc, cx)?;
        text.get(c.at..)?.chars().next().map(String::from)
    }

    /// Puts the cursor on the text at window height `y`.
    pub fn snap(&mut self, y: Pixels, cx: &App) {
        let at = self.docs.borrow().at_height(y, None, cx);
        if at.is_some() {
            self.at = at;
            self.want_x = None;
        }
    }

    /// `v` or `V`: starts a selection at the cursor, or ends it when pressed again.
    pub fn toggle_visual(&mut self, mode: Visual) {
        self.visual = match (&self.visual, &self.at) {
            (Some((m, _)), _) if *m == mode => None,
            (Some((_, anchor)), _) => Some((mode, anchor.clone())),
            (None, Some(c)) => Some((mode, c.clone())),
            (None, None) => None,
        };
    }

    /// `y`: the selected text, and the end of the selection.
    pub fn yank(&mut self, cx: &App) -> Option<String> {
        let (mode, anchor) = self.visual.take()?;
        let c = self.at.as_ref()?;
        let mut docs = self.docs.borrow_mut();
        Some(docs.selected_text(mode, &anchor, c, cx))
    }
}

impl Docs {
    pub fn clear(&mut self) {
        *self = Docs::default();
    }

    /// Starts a render: texts are listed again as they draw.
    pub fn begin(&mut self) {
        self.order.clear();
        self.seen.clear();
    }

    /// Lists `text` in draw order. Its id is the text, so it is the same one when others come or go.
    fn list_words(&mut self, text: &SharedString) -> SharedString {
        let n = self.seen.entry(text.clone()).or_default();
        *n += 1;
        let id = SharedString::from(format!("words:{n}:{text}"));
        self.order.push(id.clone());
        self.plain.entry(id.clone()).or_default().text = text.clone();
        id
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
        let listed: HashSet<_> = self.order.iter().collect();
        self.plain.retain(|id, _| listed.contains(id));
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

    /// The text of `id` as drawn.
    fn text(&self, id: &SharedString, cx: &App) -> Option<String> {
        match self.plain.get(id) {
            Some(p) => p.painted.as_ref().map(|(t, _)| t.clone()),
            None => self.rendered(id, cx).map(|rt| rt.as_str().to_owned()),
        }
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
        if let Some(p) = self.plain.get(&c.doc) {
            let (text, layout) = p.painted.as_ref()?;
            return char_bounds(text, layout, c.at);
        }
        let s = self.source_at(&c.doc, c.at, cx)?;
        let state = self.docs.get(&c.doc)?.state.read(cx);
        state.bounds_for_source_offset(s, CaretAffinity::Downstream)
    }

    fn view_bounds(&self, id: &SharedString, cx: &App) -> Option<Bounds<Pixels>> {
        let b = match self.plain.get(id) {
            Some(p) => p
                .painted
                .as_ref()
                .filter(|(t, _)| !t.trim().is_empty())
                .map(|(_, l)| l.bounds())?,
            None => self.docs.get(id)?.state.read(cx).bounds(),
        };
        (b.size.height > px(0.)).then_some(b)
    }

    /// The character under window point `p` in block `id`.
    fn hit(&self, id: &SharedString, p: Point<Pixels>, cx: &App) -> Option<Caret> {
        if let Some(plain) = self.plain.get(id) {
            let (text, layout) = plain.painted.as_ref()?;
            let at = match layout.index_for_position(p) {
                Ok(i) => text.floor_char_boundary(i),
                // Past the end of a row is its last character, as in vim.
                Err(i) => {
                    let i = text.floor_char_boundary(i);
                    prev_stop(text, i).unwrap_or(i)
                }
            };
            return Some(Caret {
                doc: id.clone(),
                at: stop_at_or_before(text, at),
            });
        }
        let doc = self.docs.get(id)?;
        let state = doc.state.read(cx);
        let s = state.source_offset_for_point(p)?.offset();
        let rt = state.rendered_text();
        let src = rt.source();
        let drawn = |i: usize| rt.range_for_source(i..next_boundary(src, i));
        let at = drawn(s).map(|r| r.start).unwrap_or_else(|| {
            // Past the end of a paragraph, or level with the next one, which starts further on.
            let next = (s..src.len())
                .filter(|i| src.is_char_boundary(*i))
                .find_map(|i| Some((i, drawn(i)?.start)));
            let level = |i| {
                let b = state.bounds_for_source_offset(i, CaretAffinity::Downstream);
                b.is_some_and(|b| b.top() <= p.y)
            };
            match next {
                Some((i, at)) if level(i) => at,
                Some((_, at)) => rt.as_str()[..at].trim_end_matches('\n').len(),
                None => rt.as_str().trim_end_matches('\n').len(),
            }
        });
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
        let text = self.text(&c.doc, cx)?;
        let text = text.as_str();
        let moved = |at: usize| Caret {
            doc: c.doc.clone(),
            at,
        };
        let to = match m {
            Motion::Down | Motion::Up => return self.vertical(c, m == Motion::Down, want_x, cx),
            Motion::Right => match next_stop(text, c.at, false) {
                Some(a) => moved(a),
                None => self.beside(c, true, cx)?,
            },
            Motion::Left => match prev_stop(text, c.at) {
                Some(a) => moved(a),
                None => self.beside(c, false, cx)?,
            },
            Motion::WordNext => match next_word(text, c.at) {
                Some(a) => moved(a),
                None => self.other(&c.doc, true, cx, |t| Some(first_stop(t)))?,
            },
            Motion::WordEnd => match word_end(text, c.at) {
                Some(a) => moved(a),
                None => self.other(&c.doc, true, cx, |t| {
                    let at = first_stop(t);
                    match next_stop(t, at, false) {
                        Some(n) if same_word(t, at, n) => word_end(t, at),
                        _ => Some(at),
                    }
                })?,
            },
            Motion::WordPrev => match prev_word(text, c.at) {
                Some(a) => moved(a),
                None => self.other(&c.doc, false, cx, |t| prev_word(t, t.len()))?,
            },
            Motion::LineStart | Motion::LineEnd => {
                let y = self.bounds(c, cx)?.center().y;
                let row = self.row(y, cx);
                let (id, vb) = if m == Motion::LineStart {
                    row.first()?
                } else {
                    row.last()?
                };
                let x = if m == Motion::LineStart {
                    vb.left() + px(1.)
                } else {
                    vb.right() - px(1.)
                };
                self.hit(id, point(x, y), cx)?
            }
        };
        Some((to, None))
    }

    /// The texts at window height `y`, left to right.
    fn row(&self, y: Pixels, cx: &App) -> Vec<(SharedString, Bounds<Pixels>)> {
        let mut row: Vec<_> = self
            .order
            .iter()
            .filter_map(|id| Some((id.clone(), self.view_bounds(id, cx)?)))
            .filter(|(_, b)| b.top() <= y && y < b.bottom())
            .collect();
        row.sort_by_key(|(_, b)| b.left());
        row
    }

    /// `l` and `h` at the end of a text: the one beside it on the line, such as the next chip.
    fn beside(&mut self, c: &Caret, after: bool, cx: &App) -> Option<Caret> {
        let y = self.bounds(c, cx)?.center().y;
        let row = self.row(y, cx);
        let i = row.iter().position(|(id, _)| *id == c.doc)?;
        let (id, b) = row.get(if after { i + 1 } else { i.checked_sub(1)? })?;
        let x = if after {
            b.left() + px(1.)
        } else {
            b.right() - px(1.)
        };
        self.hit(id, point(x, y), cx)
    }

    /// The nearest text after or before `id` where `find` has a place.
    fn other(
        &self,
        id: &SharedString,
        after: bool,
        cx: &App,
        find: impl Fn(&str) -> Option<usize>,
    ) -> Option<Caret> {
        let mut id = id.clone();
        loop {
            id = self.neighbour(&id, after)?;
            let text = self.text(&id, cx).unwrap_or_default();
            if let Some(at) = find(&text).filter(|at| is_stop(&text, *at)) {
                return Some(Caret { doc: id, at });
            }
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
        // Off the text's edge: the nearest line above or below, and the text there under the column.
        let mut others: Vec<_> = self
            .order
            .iter()
            .filter(|id| **id != c.doc)
            .filter_map(|id| Some((id.clone(), self.view_bounds(id, cx)?)))
            .filter_map(|(id, vb)| {
                let far = if down {
                    vb.top() - b.bottom()
                } else {
                    b.top() - vb.bottom()
                };
                (far > -h / 2.).then_some((far, id, vb))
            })
            .collect();
        while let Some(near) = others.iter().map(|(far, ..)| *far).reduce(|a, b| a.min(b)) {
            let aside = |vb: &Bounds<Pixels>| (vb.left() - x).max(x - vb.right()).max(px(0.));
            let line = others.iter().enumerate();
            let (i, _) = line
                .filter(|(_, (far, ..))| *far < near + h / 2.)
                .min_by_key(|(_, (_, _, vb))| aside(vb))?;
            let (_, id, vb) = others.swap_remove(i);
            let y = if down {
                vb.top() + px(2.)
            } else {
                vb.bottom() - px(2.)
            };
            let x_there = x.min(vb.right() - px(1.)).max(vb.left() + px(1.));
            if let Some(n) = self.hit(&id, point(x_there, y), cx) {
                return Some((n, Some(x)));
            }
        }
        None
    }

    /// The block drawn after (or before) `id`.
    fn neighbour(&self, id: &SharedString, after: bool) -> Option<SharedString> {
        let i = self.order.iter().position(|d| d == id)?;
        let j = if after { i + 1 } else { i.checked_sub(1)? };
        self.order.get(j).cloned()
    }

    /// The cursor on the text at window height `y`: the one there, else the next one down, else the
    /// last. Of those side by side, the one under column `x`, or the first.
    pub fn at_height(&self, y: Pixels, x: Option<Pixels>, cx: &App) -> Option<Caret> {
        let far = |b: &Bounds<Pixels>| match () {
            _ if y > b.bottom() => (2, y - b.bottom()),
            _ if y < b.top() => (1, b.top() - y),
            _ => (0, px(0.)),
        };
        let texts = self.order.iter();
        let (id, b) = texts
            .filter_map(|id| Some((id, self.view_bounds(id, cx)?)))
            .min_by_key(|(_, b)| {
                (
                    far(b),
                    x.map(|x| (b.left() - x).max(x - b.right()).max(px(0.))),
                )
            })?;
        let x = x.unwrap_or(b.left()).max(b.left() + px(1.));
        let at = point(
            x.min(b.right() - px(1.)),
            y.max(b.top() + px(2.)).min(b.bottom() - px(2.)),
        );
        self.hit(id, at, cx)
    }

    /// Paints the cursor and any selection as highlights, sending only what changed.
    pub fn paint(
        &mut self,
        caret: Option<&Caret>,
        visual: Option<(Visual, &Caret)>,
        ((caret_color, letter), select_color): ((Hsla, Option<Hsla>), Hsla),
        cx: &mut App,
    ) {
        let selected = match (visual, caret) {
            (Some((mode, anchor)), Some(c)) => self.selection(mode, anchor, c, cx),
            _ => HashMap::new(),
        };
        let block = |text: &str, at: usize| {
            let at = text.floor_char_boundary(at);
            at..next_boundary(text, at)
        };
        for (id, plain) in &mut self.plain {
            plain.marks.clear();
            let text = plain.painted.as_ref().map_or(&*plain.text, |(t, _)| t);
            let here = caret.filter(|c| c.doc == *id).map(|c| block(text, c.at));
            // In order and never one over the other: the text is split at each mark.
            let mut rest = selected.get(id).cloned().unwrap_or_default();
            if let Some(r) = here.filter(|r| !r.is_empty()) {
                if rest.start < r.start {
                    let to = rest.end.min(r.start);
                    plain.marks.push((rest.start..to, select_color, None));
                }
                rest.start = rest.start.max(r.end);
                plain.marks.push((r, caret_color, letter));
            }
            if rest.start < rest.end {
                plain.marks.push((rest, select_color, None));
            }
        }
        let ids: Vec<SharedString> = self.docs.keys().cloned().collect();
        for id in ids {
            let Some(rt) = self.rendered(&id, cx) else {
                continue;
            };
            let mut want: Vec<Mark> = Vec::new();
            if let Some(r) = selected.get(&id).filter(|r| !r.is_empty()) {
                want.push((r.clone(), select_color, None));
            }
            if let Some(c) = caret.filter(|c| c.doc == id && self.order.contains(&id)) {
                let r = block(rt.as_str(), c.at);
                if !r.is_empty() {
                    want.push((r, caret_color, letter));
                }
            }
            let Some(doc) = self.docs.get_mut(&id) else {
                continue;
            };
            if doc.shown == want {
                continue;
            }
            let set = want.iter().map(|(r, back, letter)| {
                let mark = RangeHighlight::new(r.clone(), *back);
                match letter {
                    Some(c) => mark.with_foreground(*c),
                    None => mark,
                }
            });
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
            let Some(text) = self.text(&id, cx) else {
                continue;
            };
            let len = text.len();
            let start = if i == li { lo.at.min(len) } else { 0 };
            let end = if i == hi_i {
                next_boundary(&text, hi.at.min(len))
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
            if let (Some(r), Some(t)) = (ranges.get(&id), self.text(&id, cx)) {
                parts.push(t[r.clone()].trim_end_matches('\n').to_owned());
            }
        }
        parts.join("\n\n")
    }
}

/// Where `x` is in draw order: its block's place, then its offset.
fn pos(order: &[SharedString], x: &Caret) -> Option<(usize, usize)> {
    Some((order.iter().position(|d| *d == x.doc)?, x.at))
}

/// The box of the character at `at`. A row's first one is there, and never at the end of the row
/// before, which is the same offset.
fn char_bounds(text: &str, layout: &TextLayout, at: usize) -> Option<Bounds<Pixels>> {
    let h = layout.line_height();
    let from = layout.position_for_index(at)?;
    let to = layout.position_for_index(next_boundary(text, at));
    let (from, right) = match to {
        Some(to) if to.y > from.y => (point(layout.bounds().left(), to.y), to.x),
        Some(to) => (from, to.x),
        None => (from, from.x),
    };
    Some(Bounds::new(from, size((right - from.x).max(px(1.)), h)))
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

/// Space, word or punctuation: a word is a run of one of the last two.
fn class(c: char) -> u8 {
    if c.is_whitespace() {
        0
    } else if c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

fn class_at(text: &str, at: usize) -> u8 {
    let c = text.get(at..).and_then(|t| t.chars().next());
    c.map_or(0, class)
}

fn same_word(text: &str, a: usize, b: usize) -> bool {
    class_at(text, a) == class_at(text, b) && class_at(text, a) != 0
}

/// `e`: the last character of this word, or of the next one from there; across lines.
pub fn word_end(text: &str, at: usize) -> Option<usize> {
    let mut i = next_boundary(text, at);
    while i < text.len() && class_at(text, i) == 0 {
        i = next_boundary(text, i);
    }
    if i >= text.len() {
        return None;
    }
    loop {
        let n = next_boundary(text, i);
        if n >= text.len() || !same_word(text, i, n) {
            return Some(i);
        }
        i = n;
    }
}

/// `b`: the first character of this word, or of the one before from there; across lines.
pub fn prev_word(text: &str, at: usize) -> Option<usize> {
    let mut before = text.get(..at)?.char_indices().rev().peekable();
    while before.next_if(|(_, c)| class(*c) == 0).is_some() {}
    let (mut start, last) = before.next()?;
    while let Some((i, _)) = before.next_if(|(_, c)| class(*c) == class(last)) {
        start = i;
    }
    Some(start)
}

/// `w`: the start of the next word, across lines; `None` at the end of the text.
pub fn next_word(text: &str, at: usize) -> Option<usize> {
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
    fn b_and_e_go_to_the_start_and_the_end_of_a_word() {
        let t = "ab c.d\nef";
        assert_eq!(word_end(t, 0), Some(1));
        assert_eq!(word_end(t, 1), Some(3), "a word of one letter");
        assert_eq!(word_end(t, 5), Some(8), "e crosses a line");
        assert_eq!(word_end(t, 8), None);
        assert_eq!(prev_word(t, 8), Some(7), "to the start of its own word");
        assert_eq!(prev_word(t, 7), Some(5), "b crosses a line");
        assert_eq!(prev_word(t, 5), Some(4), "punctuation is a word");
        assert_eq!(prev_word(t, 0), None);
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
