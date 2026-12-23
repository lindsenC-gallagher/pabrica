//! New text gets the line ending its file already uses. The editor kit types and pastes `\n`,
//! which would leave a file with both kinds, and lines I never touched in a PR.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Entity, Focusable as _, Subscription, Window};
use gpui_base::input::SearchMatcher;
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
                let mut search = editor.read(cx).search_session().matcher.clone();
                let Some(fix) = Fix::of(&before, ev, &mut search) else {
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
    fn of(before: &Rope, ev: &InputEditsEvent, search: &mut SearchMatcher) -> Option<Self> {
        let after = &ev.edits().last()?.1;
        // Where text came in, what was there before, and what came.
        let mut pieces: Vec<(Range<usize>, String, String)> = Vec::new();
        let mut old = before;
        for (e, text) in ev.edits() {
            // Edits come last one first, so this moves the ones already seen.
            let (gone, came) = (e.old_end_byte - e.start_byte, e.new_end_byte - e.start_byte);
            for (r, ..) in &mut pieces {
                *r = r.start + came - gone..r.end + came - gone;
            }
            let whole = e.start_byte == 0 && came == text.len() && gone == old.len();
            match whole.then(|| replaced(old, text, search)).flatten() {
                Some(all) => pieces.extend(all),
                None => pieces.push((
                    e.start_byte..e.new_end_byte,
                    old.slice(e.start_byte..e.old_end_byte).to_string(),
                    text.slice(e.start_byte..e.new_end_byte).to_string(),
                )),
            }
            old = text;
        }
        if !pieces.iter().any(|(.., t)| t.contains('\n')) {
            return None;
        }
        let was = before.to_string();
        let end = of(&was)?;
        let mut pieces: Vec<_> = pieces
            .into_iter()
            .map(|(r, o, t)| (r.start, t.len(), relined(&o, &t, end), t))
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
                // As far into the same line. Only the line breaks before it differ.
                let part = &typed[*start..at];
                let breaks = part.matches('\n').count();
                let line = |s: &str| {
                    s.split_inclusive('\n')
                        .take(breaks)
                        .map(str::len)
                        .sum::<usize>()
                };
                to = to + line(new) - line(part);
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

/// The pieces of a Replace All, which the editor reports as one edit of the whole text.
/// None when the edit was something else.
fn replaced(
    old: &Rope,
    new: &Rope,
    search: &mut SearchMatcher,
) -> Option<Vec<(Range<usize>, String, String)>> {
    search.update(old);
    let found = search.matched_ranges();
    let gone: usize = found.iter().map(Range::len).sum();
    let came = (new.len() + gone).checked_sub(old.len())?;
    let (first, len) = (found.first()?.start, came / found.len());
    if came % found.len() != 0 || first + len > new.len() {
        return None;
    }
    let (old, new) = (old.to_string(), new.to_string());
    let with = new.get(first..first + len)?;
    let (mut made, mut at, mut pieces) = (String::with_capacity(new.len()), 0, Vec::new());
    for r in found.iter() {
        made.push_str(&old[at..r.start]);
        let start = made.len();
        made.push_str(with);
        pieces.push((
            start..made.len(),
            old[r.clone()].to_owned(),
            with.to_owned(),
        ));
        at = r.end;
    }
    made.push_str(&old[at..]);
    (made == new).then_some(pieces)
}

/// `new` with the line endings of the lines of `old` it replaces, and `end` on the other lines.
fn relined(old: &str, new: &str, end: &str) -> String {
    let (o, n): (Vec<_>, Vec<_>) = (old.split('\n').collect(), new.split('\n').collect());
    let last = n.len() - 1;
    let mut out = String::with_capacity(new.len() + n.len());
    for (j, (line, from)) in n.iter().zip(pairs(&o, &n)).enumerate() {
        if j == last {
            out.push_str(line);
            break;
        }
        out.push_str(line.strip_suffix('\r').unwrap_or(line));
        out.push_str(match from {
            Some(i) if i + 1 < o.len() && o[i].ends_with('\r') => "\r\n",
            Some(i) if i + 1 < o.len() => "\n",
            _ => end,
        });
    }
    out
}

/// For each line of `new`, the line of `old` it was, by the fewest changes from one to the other.
/// Spaces around a line don't count, so an indent changes nothing.
fn pairs(old: &[&str], new: &[&str]) -> Vec<Option<usize>> {
    let same = |a: &str, b: &str| a.trim() == b.trim();
    let head = (old.iter().zip(new))
        .take_while(|(a, b)| same(a, b))
        .count();
    let tail = (old[head..].iter().rev().zip(new[head..].iter().rev()))
        .take_while(|(a, b)| same(a, b))
        .count();
    let (mut i, mut j) = (old.len() - tail, new.len() - tail);
    let mut out = vec![None; new.len()];
    for (k, from) in out.iter_mut().enumerate() {
        if k < head {
            *from = Some(k);
        } else if k >= j {
            *from = Some(k - j + i);
        }
    }
    let (rows, wide) = (i - head + 1, j - head + 1);
    // Too many changed lines to compare: they pair up from the last one.
    let compare = rows.saturating_mul(wide) <= 4_000_000;
    let mut cost = vec![0u32; if compare { rows * wide } else { 0 }];
    let at = |i: usize, j: usize| (i - head) * wide + j - head;
    if compare {
        for a in head..=i {
            for b in head..=j {
                cost[at(a, b)] = if a == head || b == head {
                    (a - head + b - head) as u32
                } else {
                    let swap = cost[at(a - 1, b - 1)] + u32::from(!same(old[a - 1], new[b - 1]));
                    swap.min(cost[at(a - 1, b)] + 1).min(cost[at(a, b - 1)] + 1)
                };
            }
        }
    }
    while i > head && j > head {
        let changed = u32::from(!same(old[i - 1], new[j - 1]));
        if !compare || cost[at(i, j)] == cost[at(i - 1, j - 1)] + changed {
            (i, j) = (i - 1, j - 1);
            out[j] = Some(i);
        } else if cost[at(i, j)] == cost[at(i, j - 1)] + 1 {
            j -= 1;
        } else {
            i -= 1;
        }
    }
    out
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
    fn a_rewritten_line_keeps_its_ending() {
        let end = "\r\n";
        // As many lines: each keeps its own.
        assert_eq!(relined("a\r\nb\nc", "x\ny\nz", end), "x\r\ny\nz");
        // A line more, a line less.
        assert_eq!(
            relined("a\nb\nc\n", "a\nnew\nb\nc\n", end),
            "a\nnew\r\nb\nc\n"
        );
        assert_eq!(relined("a\nb\r\nc\n", "a\nc\n", end), "a\nc\n");
        // One went and another came, so the lines between them moved.
        assert_eq!(relined("a\nb\r\nc\n", "b\nc\nd\n", end), "b\r\nc\nd\r\n");
        assert_eq!(relined("", "a\nb", end), "a\r\nb");
    }

    #[test]
    fn a_long_rewrite_pairs_lines_without_comparing_them_all() {
        let old: String = (0..3000).map(|i| format!("a{i}\n")).collect();
        let new: String = (0..3000).map(|i| format!("b{i}\n")).collect();
        assert_eq!(relined(&old, &new, "\r\n"), new);
    }
}
