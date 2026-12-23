//! New text gets the line ending its file already uses. The editor kit types and pastes `\n`,
//! which would leave a file with both kinds, and lines I never touched in a PR.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Entity, Focusable as _, Subscription, Window};
use gpui_component::input::{EditorState, InputEditsEvent, Redo, Rope, Undo};

/// The ending most of `text`'s lines have. None without a line break.
pub fn of(text: &str) -> Option<&'static str> {
    let all = text.matches('\n').count();
    let crlf = text.matches("\r\n").count();
    (all > 0).then_some(if crlf * 2 >= all { "\r\n" } else { "\n" })
}

/// `new` with the line endings of `text`, or as it is when that has none.
pub fn like(text: &str, new: &str) -> String {
    match of(text) {
        Some(end) => new.replace("\r\n", "\n").replace('\n', end),
        None => new.to_owned(),
    }
}

/// Watches one editor. Each edit that brings in another ending is undone and made again with the
/// file's own, so one undo still takes it back.
#[derive(Clone)]
pub struct LineEndings {
    editor: Entity<EditorState>,
    /// The text before the next edit.
    last: Rc<RefCell<Rope>>,
    /// Undo, redo and text from disk go in as they are.
    held: Rc<Cell<bool>>,
    _sub: Rc<Subscription>,
}

impl LineEndings {
    pub fn watch(editor: &Entity<EditorState>, window: &mut Window, cx: &mut App) -> Self {
        let last = Rc::new(RefCell::new(editor.read(cx).text().clone()));
        let held = Rc::new(Cell::new(false));
        let (old, hold) = (last.clone(), held.clone());
        let sub = window.subscribe(
            editor,
            cx,
            move |editor, ev: &InputEditsEvent, window, cx| {
                let Some((_, text)) = ev.edits().last() else {
                    return;
                };
                let before = old.replace(text.clone());
                if hold.get() {
                    return;
                }
                let Some(fix) = Fix::of(&before, ev) else {
                    return;
                };
                window.defer(cx, move |window, cx| fix.make(&editor, window, cx));
            },
        );
        Self {
            editor: editor.clone(),
            last,
            held,
            _sub: Rc::new(sub),
        }
    }

    /// Call it before setting the text from code. What changes until this turn ends is kept as is.
    pub fn hold(&self, cx: &mut App) {
        self.held.set(true);
        let this = self.clone();
        // The edit's own event is queued after the first defer and before the second.
        cx.defer(move |cx| {
            cx.defer(move |cx| {
                this.held.set(false);
                *this.last.borrow_mut() = this.editor.read(cx).text().clone();
            })
        });
    }

    /// Put it on the element around the editor, to know undo and redo from typing.
    pub fn around<E: InteractiveElement>(&self, el: E) -> E {
        let (undo, redo) = (self.clone(), self.clone());
        el.capture_action(move |_: &Undo, _, cx| undo.hold(cx))
            .capture_action(move |_: &Redo, _, cx| redo.hold(cx))
    }
}

/// An edit to make again: `range` of the text before it becomes `new`.
struct Fix {
    before: Rope,
    range: Range<usize>,
    new: String,
    /// The whole text it should come to, for when undo did not give `before` back.
    whole: String,
    selections: Vec<(Range<usize>, bool)>,
    /// Where text was put in, its length, and what it should be.
    pieces: Vec<(usize, usize, String)>,
}

impl Fix {
    fn of(before: &Rope, ev: &InputEditsEvent) -> Option<Self> {
        let after = &ev.edits().last()?.1;
        let mut pieces: Vec<(Range<usize>, String)> = Vec::new();
        let mut old = before;
        for (e, text) in ev.edits() {
            let (mut start, mut end) = (e.start_byte, e.new_end_byte);
            // An input method reports the whole text: only what differs is new.
            if start == 0 && end == text.len() && e.old_end_byte == old.len() {
                let (a, b) = (old.to_string(), text.to_string());
                (start, end) = differs(&a, &b);
            }
            // Edits come last one first, so this moves the ones already seen.
            let (gone, came) = (e.old_end_byte - e.start_byte, e.new_end_byte - e.start_byte);
            for (r, _) in &mut pieces {
                *r = r.start + came - gone..r.end + came - gone;
            }
            pieces.push((start..end, text.slice(start..end).to_string()));
            old = text;
        }
        if !pieces.iter().any(|(_, t)| t.contains('\n')) {
            return None;
        }
        let was = before.to_string();
        let mut pieces: Vec<_> = pieces
            .into_iter()
            .map(|(r, t)| (r.start, t.len(), like(&was, &t), t))
            .collect();
        if pieces.iter().all(|(_, _, new, t)| new == t) {
            return None;
        }
        pieces.sort_by_key(|p| p.0);
        let after = after.to_string();
        let (from, to) = (pieces.first()?.0, pieces.last().map(|p| p.0 + p.1)?);
        let (mut new, mut at) = (String::new(), from);
        for (start, len, text, _) in &pieces {
            new.push_str(&after[at..*start]);
            new.push_str(text);
            at = start + len;
        }
        let tail = after.len() - to;
        Some(Self {
            before: before.clone(),
            range: from..was.len().checked_sub(tail)?.max(from),
            whole: format!("{}{new}{}", &after[..from], &after[to..]),
            new,
            selections: Vec::new(),
            pieces: pieces.into_iter().map(|(s, l, n, _)| (s, l, n)).collect(),
        })
    }

    /// An offset in the text as typed, in the text as it should be.
    fn moved(&self, at: usize, typed: &str) -> usize {
        let mut to = at;
        for (start, len, new) in &self.pieces {
            if at >= start + len {
                to = to + new.len() - len;
            } else if at > *start {
                let part = &typed[*start..at];
                let crlf = new.contains("\r\n");
                let ends = part.matches('\n').count();
                let had = part.matches("\r\n").count();
                to = if crlf { to + ends - had } else { to - had };
            }
        }
        to
    }

    fn make(mut self, editor: &Entity<EditorState>, window: &mut Window, cx: &mut App) {
        let e = editor.read(cx);
        let typed = e.value();
        self.selections = e
            .selections()
            .into_iter()
            .map(|(r, back)| (self.moved(r.start, &typed)..self.moved(r.end, &typed), back))
            .collect();
        let focus = e.focus_handle(cx);
        focus.dispatch_action(&Undo, window, cx);
        editor.update(cx, |e, cx| {
            let (range, new) = if *e.text() == self.before {
                (self.range, self.new)
            } else {
                (0..e.text().len(), self.whole)
            };
            e.set_selected_range(range, cx);
            e.replace(new, window, cx);
            e.set_selections(self.selections, cx);
        });
    }
}

/// The part of `b` that `a` does not have, between what they start and end with alike.
fn differs(a: &str, b: &str) -> (usize, usize) {
    let start: usize = a
        .chars()
        .zip(b.chars())
        .take_while(|(x, y)| x == y)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let same: usize = a[start..]
        .chars()
        .rev()
        .zip(b[start..].chars().rev())
        .take_while(|(x, y)| x == y)
        .map(|(c, _)| c.len_utf8())
        .sum();
    (start, b.len() - same)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_text_takes_the_ending_most_lines_have() {
        assert_eq!(of("one"), None);
        assert_eq!(of("a\r\nb\r\nc\n"), Some("\r\n"));
        assert_eq!(of("a\nb\nc\r\n"), Some("\n"));
        assert_eq!(like("a\r\n", "x\ny\r\nz"), "x\r\ny\r\nz");
        assert_eq!(like("a\n", "x\ny\r\nz"), "x\ny\nz");
        assert_eq!(like("a", "x\ny\r\n"), "x\ny\r\n");
    }

    #[test]
    fn only_the_new_part_of_a_whole_text_counts() {
        assert_eq!(differs("a\r\nb\n", "a\r\nxy\nb\n"), (3, 6));
        assert_eq!(differs("aa", "aaa"), (2, 3));
    }
}
