//! A small vim mode for the Files tab editor (E4 in DECISIONS), behind `ui.editor.vim`.
//! Pure: it reads the text and cursor and says what to change, so it tests without a window.
//! Keys: counts, h j k l, w b, 0 $, gg G, i a o, x, dd, yy, p, u, dw cw diw ciw, v V, / n N, ., :w, Esc.

use std::ops::Range;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Mode {
    #[default]
    Normal,
    Insert,
    /// `v` selects by character, `V` by line.
    Visual {
        line: bool,
    },
    /// Typing an ex command after `:`.
    Command(String),
    /// Typing a search after `/`.
    Search(String),
}

/// What the editor should do after a key.
#[derive(Debug, Default, PartialEq)]
pub struct Out {
    /// False lets the key through to the editor (insert mode typing).
    pub handled: bool,
    /// Replace this byte range with this text.
    pub edit: Option<(Range<usize>, String)>,
    /// Swap the whole text for this one (undo, `.`).
    pub restore: Option<String>,
    /// Where the cursor goes, after any edit.
    pub cursor: Option<usize>,
    /// Select this range after the cursor moves; true puts the caret at its start.
    pub select: Option<(Range<usize>, bool)>,
    /// Put this on the system clipboard.
    pub copy: Option<String>,
    pub save: bool,
}

#[derive(Clone, Debug)]
struct Register {
    text: String,
    linewise: bool,
}

/// The last change, for `.`: its keys and the text typed in the insert it started.
#[derive(Clone, Debug)]
struct Change {
    keys: Vec<String>,
    typed: String,
}

#[derive(Default)]
pub struct Vim {
    pub mode: Mode,
    count: Option<usize>,
    /// An operator or prefix waiting for the rest: `g`, `d`, `c`, `y`, `di`, `ci`.
    pending: String,
    register: Option<Register>,
    undo: Vec<(String, usize)>,
    /// Visual mode's fixed end and moving end.
    anchor: usize,
    head: usize,
    search: Option<String>,
    /// Keys of the normal-mode command being typed.
    keys: Vec<String>,
    last: Option<Change>,
    /// Where an insert began and the text's length then, to read back what was typed.
    inserting: Option<(usize, usize)>,
    replaying: bool,
}

const UNDO_LIMIT: usize = 100;
const COUNT_LIMIT: usize = 9999;

impl Vim {
    /// One key: a typed character (`"G"`, `"$"`) or a key name (`"escape"`, `"enter"`, `"backspace"`).
    pub fn key(&mut self, key: &str, text: &str, cursor: usize) -> Out {
        let cursor = cursor.min(text.len());
        match &mut self.mode {
            Mode::Insert => {
                if key != "escape" {
                    return Out::default();
                }
                self.mode = Mode::Normal;
                // What was typed, when the insert only added text before the cursor.
                if let (Some((start, len)), Some(last)) =
                    (self.inserting.take(), self.last.as_mut())
                    && text.len().checked_sub(len) == cursor.checked_sub(start)
                    && let Some(typed) = text.get(start..cursor)
                {
                    last.typed = typed.into();
                }
                // Vim steps back onto the last typed character.
                let back = if cursor > line_start(text, cursor) {
                    prev(text, cursor)
                } else {
                    cursor
                };
                Out::moved(back)
            }
            Mode::Command(cmd) => {
                match key {
                    "escape" => self.mode = Mode::Normal,
                    "backspace" => {
                        if cmd.pop().is_none() {
                            self.mode = Mode::Normal;
                        }
                    }
                    "enter" => {
                        let save = matches!(cmd.trim(), "w" | "write" | "wq" | "x");
                        self.mode = Mode::Normal;
                        return Out {
                            handled: true,
                            save,
                            ..Out::default()
                        };
                    }
                    k if k.chars().count() == 1 => cmd.push_str(k),
                    _ => {}
                }
                Out::handled()
            }
            Mode::Search(pat) => {
                match key {
                    "escape" => self.mode = Mode::Normal,
                    "backspace" => {
                        if pat.pop().is_none() {
                            self.mode = Mode::Normal;
                        }
                    }
                    "enter" => {
                        let pat = std::mem::take(pat);
                        self.mode = Mode::Normal;
                        if !pat.is_empty() {
                            self.search = Some(pat);
                        }
                        return Out::moved(self.find(text, cursor, true, 1).unwrap_or(cursor));
                    }
                    k if k.chars().count() == 1 => pat.push_str(k),
                    _ => {}
                }
                Out::handled()
            }
            Mode::Visual { line } => {
                let line = *line;
                self.visual(key, text, line)
            }
            Mode::Normal => {
                self.keys.push(key.into());
                let out = self.normal(key, text, cursor);
                if self.count.is_none() && self.pending.is_empty() {
                    let keys = std::mem::take(&mut self.keys);
                    let insert = self.mode == Mode::Insert;
                    if !self.replaying && (out.edit.is_some() || insert) {
                        self.last = Some(Change {
                            keys,
                            typed: String::new(),
                        });
                        self.inserting = insert.then(|| {
                            let len = out
                                .edit
                                .as_ref()
                                .map_or(text.len(), |(r, s)| text.len() - r.len() + s.len());
                            (out.cursor.unwrap_or(cursor), len)
                        });
                    }
                }
                out
            }
        }
    }

    /// A digit adds to the count; a lone `0` is the line-start motion instead.
    fn digit(&mut self, key: &str) -> bool {
        let Some(d) = key.parse::<usize>().ok().filter(|_| key.len() == 1) else {
            return false;
        };
        if d == 0 && self.count.is_none() {
            return false;
        }
        self.count = Some((self.count.unwrap_or(0) * 10 + d).min(COUNT_LIMIT));
        true
    }

    /// Where a motion key moves the cursor; None when the key is not a motion.
    fn motion(&self, key: &str, text: &str, cur: usize, count: Option<usize>) -> Option<usize> {
        let n = count.unwrap_or(1);
        let times = |f: &dyn Fn(usize) -> usize| (0..n).fold(cur, |at, _| f(at));
        Some(match key {
            "h" => times(&|at| {
                if at > line_start(text, at) {
                    prev(text, at)
                } else {
                    at
                }
            }),
            "l" => times(&|at| {
                if at < last_char(text, at) {
                    next(text, at)
                } else {
                    at
                }
            }),
            "j" => vertical(text, cur, true, n),
            "k" => vertical(text, cur, false, n),
            "w" => times(&|at| word_forward(text, at)),
            "b" => times(&|at| word_back(text, at)),
            "0" => line_start(text, cur),
            "$" => last_char(text, cur),
            "G" => count.map_or_else(
                || line_start(text, last_line_end(text)),
                |n| line_n(text, n),
            ),
            "n" | "N" => self.find(text, cur, key == "n", n)?,
            _ => return None,
        })
    }

    /// The `n`th match of the last search after (or before) `cur`, wrapping round the text.
    fn find(&self, text: &str, cur: usize, forward: bool, n: usize) -> Option<usize> {
        let p = self.search.as_deref()?;
        (0..n).try_fold(cur, |at, _| {
            if forward {
                let from = next(text, at);
                text[from..]
                    .find(p)
                    .map(|i| from + i)
                    .or_else(|| text.find(p))
            } else {
                text[..at].rfind(p).or_else(|| text.rfind(p))
            }
        })
    }

    fn normal(&mut self, key: &str, text: &str, cur: usize) -> Out {
        if key != "escape" && self.digit(key) {
            return Out::handled();
        }
        let count = self.count.take();
        let n = count.unwrap_or(1);
        let pending = std::mem::take(&mut self.pending);
        let ls = line_start(text, cur);
        let le = line_end(text, cur);
        match (pending.as_str(), key) {
            (_, "escape") => Out::handled(),
            ("g", "g") => Out::moved(line_n(text, n)),
            ("d", "d") => self.delete_lines(text, cur, ls, lines_end(text, cur, n)),
            ("y", "y") => {
                self.yank_lines(text, ls, lines_end(text, cur, n));
                Out::handled()
            }
            ("d" | "c", "w") => self.word_op(pending == "c", text, cur, n),
            ("di" | "ci", "w") => self.inner_word(pending == "ci", text, cur),
            ("d" | "c", "i") | ("", "g" | "d" | "y" | "c") => {
                self.pending = format!("{pending}{key}");
                self.count = count;
                Out::handled()
            }
            (_, "v" | "V") => {
                self.mode = Mode::Visual { line: key == "V" };
                (self.anchor, self.head) = (cur, cur);
                self.selection(text)
            }
            (_, "/") => {
                self.mode = Mode::Search(String::new());
                Out::handled()
            }
            (_, ".") => self.repeat(text, cur),
            (_, "i") => self.insert(text, cur, cur),
            (_, "a") => {
                let at = if le > ls {
                    next(text, cur).min(le)
                } else {
                    cur
                };
                self.insert(text, cur, at)
            }
            (_, "o") => {
                self.snapshot(text, cur);
                self.mode = Mode::Insert;
                let end = line_break(text, cur);
                Out::edit(end..end, "\n".into(), end + 1)
            }
            (_, "x") if cur < le => {
                let end = (1..n).fold(
                    next(text, cur),
                    |e, _| if e < le { next(text, e) } else { e },
                );
                self.cut(false, text, cur, cur..end)
            }
            (_, "p") => self.paste(text, cur),
            (_, "u") => match self.undo.pop() {
                Some((old, at)) => Out {
                    handled: true,
                    restore: Some(old),
                    cursor: Some(at),
                    ..Out::default()
                },
                None => Out::handled(),
            },
            (_, ":") => {
                self.mode = Mode::Command(String::new());
                Out::handled()
            }
            // Other printable keys do nothing in normal mode; named keys (arrows, F12) pass through.
            (_, k) => match self.motion(k, text, cur, count) {
                Some(to) => Out::moved(to),
                None => Out {
                    handled: k.chars().count() == 1,
                    ..Out::default()
                },
            },
        }
    }

    fn visual(&mut self, key: &str, text: &str, line: bool) -> Out {
        (self.anchor, self.head) = (self.anchor.min(text.len()), self.head.min(text.len()));
        let head = self.head;
        if key != "escape" && self.digit(key) {
            return Out::handled();
        }
        let count = self.count.take();
        let pending = std::mem::take(&mut self.pending);
        let (from, to) = (self.anchor.min(head), self.anchor.max(head));
        match (pending.as_str(), key) {
            (_, "escape") => {
                self.mode = Mode::Normal;
                Out::moved(head)
            }
            (_, "v" | "V") if (key == "V") == line => {
                self.mode = Mode::Normal;
                Out::moved(head)
            }
            (_, "v" | "V") => {
                self.mode = Mode::Visual { line: !line };
                self.selection(text)
            }
            (_, "y") => {
                self.mode = Mode::Normal;
                if line {
                    self.yank_lines(text, line_start(text, from), line_break(text, to));
                } else {
                    let range = self.visual_range(text, line);
                    self.register = Some(Register {
                        text: text[range].into(),
                        linewise: false,
                    });
                }
                Out {
                    handled: true,
                    cursor: Some(if line { line_start(text, from) } else { from }),
                    copy: self.register.as_ref().map(|r| r.text.clone()),
                    ..Out::default()
                }
            }
            (_, "d" | "x") => {
                self.mode = Mode::Normal;
                if line {
                    self.delete_lines(text, head, line_start(text, from), line_break(text, to))
                } else {
                    let range = self.visual_range(text, line);
                    self.cut(false, text, head, range)
                }
            }
            ("g", "g") => {
                self.head = line_n(text, count.unwrap_or(1));
                self.selection(text)
            }
            ("", "g") => {
                self.pending = "g".into();
                self.count = count;
                Out::handled()
            }
            (_, k) => match self.motion(k, text, head, count) {
                Some(to) => {
                    self.head = to;
                    self.selection(text)
                }
                None => Out {
                    handled: k.chars().count() == 1,
                    ..Out::default()
                },
            },
        }
    }

    /// The selected bytes: through the head's character, or whole lines with their break.
    fn visual_range(&self, text: &str, line: bool) -> Range<usize> {
        let (from, to) = (self.anchor.min(self.head), self.anchor.max(self.head));
        if line {
            line_start(text, from)..(line_break(text, to) + 1).min(text.len())
        } else {
            from..next(text, to)
        }
    }

    fn selection(&self, text: &str) -> Out {
        let line = self.mode == Mode::Visual { line: true };
        Out {
            handled: true,
            cursor: Some(self.head),
            select: Some((self.visual_range(text, line), self.head < self.anchor)),
            ..Out::default()
        }
    }

    fn insert(&mut self, text: &str, cur: usize, at: usize) -> Out {
        self.snapshot(text, cur);
        self.mode = Mode::Insert;
        Out::moved(at)
    }

    /// `dw` deletes to the next word on this line; `cw` on a word changes to its end, like `ce`.
    fn word_op(&mut self, change: bool, text: &str, cur: usize, n: usize) -> Out {
        let le = line_end(text, cur);
        let on_word = text[cur..]
            .chars()
            .next()
            .is_some_and(|c| !c.is_whitespace());
        let end = if change && on_word {
            (0..n).fold(cur, |mut at, i| {
                if i > 0 {
                    while at < le && text[at..].starts_with(char::is_whitespace) {
                        at = next(text, at);
                    }
                }
                run_end(text, at, le)
            })
        } else {
            (0..n).fold(cur, |at, _| word_forward_to(text, at)).min(le)
        };
        self.cut(change, text, cur, cur..end.max(cur))
    }

    /// `diw` and `ciw`: the run of word, punctuation or blank characters under the cursor.
    fn inner_word(&mut self, change: bool, text: &str, cur: usize) -> Out {
        let (ls, le) = (line_start(text, cur), line_end(text, cur));
        let Some(k) = text[cur..le].chars().next().map(class) else {
            return Out::handled();
        };
        let start = text[ls..cur]
            .char_indices()
            .rev()
            .take_while(|(_, c)| class(*c) == k)
            .last()
            .map_or(cur, |(i, _)| ls + i);
        self.cut(change, text, cur, start..run_end(text, cur, le))
    }

    /// Deletes `range` into the register; with `change`, insert mode starts there.
    fn cut(&mut self, change: bool, text: &str, cur: usize, range: Range<usize>) -> Out {
        if range.is_empty() && !change {
            return Out::handled();
        }
        self.snapshot(text, cur);
        if change {
            self.mode = Mode::Insert;
        }
        if range.is_empty() {
            return Out::moved(range.start);
        }
        self.register = Some(Register {
            text: text[range.clone()].into(),
            linewise: false,
        });
        // Normal mode's cursor stays on a character, so a cut to the line end steps back.
        let at_end = text[range.end..]
            .chars()
            .next()
            .is_none_or(|c| c == '\n' || c == '\r');
        let at = if !change && at_end && range.start > line_start(text, range.start) {
            prev(text, range.start)
        } else {
            range.start
        };
        Out::edit(range, String::new(), at)
    }

    fn yank_lines(&mut self, text: &str, ls: usize, brk: usize) {
        self.register = Some(Register {
            text: format!("{}\n", &text[ls..line_end(text, brk)]),
            linewise: true,
        });
    }

    /// Deletes the lines from `ls` to the line break `brk`.
    fn delete_lines(&mut self, text: &str, cur: usize, ls: usize, brk: usize) -> Out {
        self.snapshot(text, cur);
        self.yank_lines(text, ls, brk);
        // The last line takes the line break before it instead.
        let range = if brk < text.len() {
            ls..brk + 1
        } else if ls > 0 {
            let before = if text[..ls - 1].ends_with('\r') { 2 } else { 1 };
            ls - before..brk
        } else {
            ls..brk
        };
        let start = range.start;
        // Past the end means the last line went: land on the one before it.
        let left = text.len() - range.len();
        let after = if start < left || start == 0 {
            start
        } else {
            line_start(text, start - 1)
        };
        Out::edit(range, String::new(), after)
    }

    fn paste(&mut self, text: &str, cur: usize) -> Out {
        let Some(reg) = self.register.clone() else {
            return Out::handled();
        };
        self.snapshot(text, cur);
        if reg.linewise {
            let brk = line_break(text, cur);
            if brk < text.len() {
                Out::edit(brk + 1..brk + 1, reg.text, brk + 1)
            } else {
                let body = reg.text.strip_suffix('\n').unwrap_or(&reg.text);
                Out::edit(brk..brk, format!("\n{body}"), brk + 1)
            }
        } else {
            let at = if cur < line_end(text, cur) {
                next(text, cur)
            } else {
                cur
            };
            let end = at + reg.text.len();
            Out::edit(at..at, reg.text.clone(), prev_in(&reg.text, end, at))
        }
    }

    /// `.`: plays the last change's keys and typing again, as one undo step.
    fn repeat(&mut self, text: &str, cur: usize) -> Out {
        let Some(change) = self.last.clone() else {
            return Out::handled();
        };
        let depth = self.undo.len();
        self.replaying = true;
        let (mut t, mut at) = (text.to_string(), cur);
        for k in &change.keys {
            let out = self.key(k, &t, at);
            apply(out, &mut t, &mut at);
        }
        if self.mode == Mode::Insert {
            t.insert_str(at, &change.typed);
            at += change.typed.len();
            let out = self.key("escape", &t, at);
            apply(out, &mut t, &mut at);
        }
        self.replaying = false;
        self.undo.truncate(depth);
        if t == text {
            return Out::moved(at);
        }
        self.snapshot(text, cur);
        Out {
            handled: true,
            restore: Some(t),
            cursor: Some(at),
            ..Out::default()
        }
    }

    fn snapshot(&mut self, text: &str, cur: usize) {
        if self.undo.len() == UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.undo.push((text.to_string(), cur));
    }

    /// What the status line shows.
    pub fn label(&self) -> String {
        let name = match &self.mode {
            Mode::Normal => "NORMAL",
            Mode::Visual { line: false } => "VISUAL",
            Mode::Visual { line: true } => "VISUAL LINE",
            Mode::Insert => return "INSERT".into(),
            Mode::Command(c) => return format!(":{c}"),
            Mode::Search(s) => return format!("/{s}"),
        };
        let count = self.count.map(|c| c.to_string()).unwrap_or_default();
        match format!("{count}{}", self.pending) {
            typed if typed.is_empty() => name.into(),
            typed => format!("{name} {typed}"),
        }
    }
}

impl Out {
    fn handled() -> Self {
        Self {
            handled: true,
            ..Self::default()
        }
    }

    fn moved(to: usize) -> Self {
        Self {
            handled: true,
            cursor: Some(to),
            ..Self::default()
        }
    }

    fn edit(range: Range<usize>, text: String, cursor: usize) -> Self {
        Self {
            handled: true,
            edit: Some((range, text)),
            cursor: Some(cursor),
            ..Self::default()
        }
    }
}

/// Applies an `Out` to a text and cursor, as the editor does.
fn apply(out: Out, text: &mut String, cur: &mut usize) {
    if let Some(t) = out.restore {
        *text = t;
    }
    if let Some((r, s)) = out.edit {
        text.replace_range(r, &s);
    }
    if let Some(c) = out.cursor {
        *cur = c;
    }
}

/// The start of line `n` (from 1), or of the last line.
fn line_n(text: &str, n: usize) -> usize {
    let mut at = 0;
    for _ in 1..n {
        let brk = line_break(text, at);
        if brk >= last_line_end(text) {
            break;
        }
        at = brk + 1;
    }
    at
}

/// The line break of the `n`th line from the cursor's, or of the last line.
fn lines_end(text: &str, cur: usize, n: usize) -> usize {
    let mut brk = line_break(text, cur);
    for _ in 1..n {
        if brk >= last_line_end(text) {
            break;
        }
        brk = line_break(text, brk + 1);
    }
    brk
}

/// The end of the run of same-class characters from `at`, stopping at `le`.
fn run_end(text: &str, at: usize, le: usize) -> usize {
    let Some(k) = text[at..le].chars().next().map(class) else {
        return at;
    };
    text[at..le]
        .char_indices()
        .find(|(_, c)| class(*c) != k)
        .map_or(le, |(i, _)| at + i)
}

/// Where the last line ends; a final line break ends a line, it does not start one.
fn last_line_end(text: &str) -> usize {
    text.strip_suffix('\n').map_or(text.len(), str::len)
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

/// Where the line's `\n` is, or the end of the text.
fn line_break(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i)
}

/// The end of the line's text, before any `\r\n`.
fn line_end(text: &str, at: usize) -> usize {
    let brk = line_break(text, at);
    if brk > line_start(text, at) && text[..brk].ends_with('\r') {
        brk - 1
    } else {
        brk
    }
}

/// The last character on the line, where normal mode's cursor stops.
fn last_char(text: &str, at: usize) -> usize {
    let (ls, le) = (line_start(text, at), line_end(text, at));
    if le > ls { prev(text, le) } else { ls }
}

fn prev(text: &str, at: usize) -> usize {
    text[..at].char_indices().next_back().map_or(0, |(i, _)| i)
}

fn next(text: &str, at: usize) -> usize {
    text[at..]
        .chars()
        .next()
        .map_or(text.len(), |c| at + c.len_utf8())
}

/// The start of the char before `end` in `s` placed at `base`; `base` when `s` is empty.
fn prev_in(s: &str, end: usize, base: usize) -> usize {
    s.char_indices()
        .next_back()
        .map_or(base, |(i, _)| (base + i).min(end))
}

fn vertical(text: &str, cur: usize, down: bool, n: usize) -> usize {
    let ls = line_start(text, cur);
    let col = text[ls..cur].chars().count();
    let mut target = ls;
    for _ in 0..n {
        if down {
            let brk = line_break(text, target);
            if brk >= last_line_end(text) {
                break;
            }
            target = brk + 1;
        } else {
            if target == 0 {
                break;
            }
            target = line_start(text, target - 1);
        }
    }
    if target == ls {
        return cur;
    }
    let last = last_char(text, target);
    text[target..]
        .char_indices()
        .nth(col)
        .map_or(last, |(i, _)| (target + i).min(last))
}

#[derive(PartialEq)]
enum Class {
    Space,
    Word,
    Punct,
}

fn class(c: char) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

fn word_forward(text: &str, cur: usize) -> usize {
    word_forward_to(text, cur).min(last_char(text, text.len()).max(cur))
}

/// The next word's start, or the end of the text.
fn word_forward_to(text: &str, cur: usize) -> usize {
    let mut it = text[cur..]
        .char_indices()
        .map(|(i, c)| (cur + i, c))
        .peekable();
    let Some((_, first)) = it.next() else {
        return cur;
    };
    let start = class(first);
    let mut pos = text.len();
    let mut left_word = start == Class::Space;
    for (i, c) in it {
        let k = class(c);
        if !left_word {
            if k != start {
                left_word = true;
            } else {
                continue;
            }
        }
        if k != Class::Space {
            pos = i;
            break;
        }
    }
    pos
}

fn word_back(text: &str, cur: usize) -> usize {
    let chars: Vec<(usize, char)> = text[..cur].char_indices().collect();
    let mut i = chars.len();
    while i > 0 && class(chars[i - 1].1) == Class::Space {
        i -= 1;
    }
    if i == 0 {
        return 0;
    }
    let k = class(chars[i - 1].1);
    while i > 0 && class(chars[i - 1].1) == k {
        i -= 1;
    }
    chars.get(i).map_or(0, |(at, _)| *at)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `keys` (space-separated) on `text` from `cursor`, applying edits like the editor.
    fn run(vim: &mut Vim, text: &str, cursor: usize, keys: &str) -> (String, usize, bool) {
        let (mut text, mut cur, mut saved) = (text.to_string(), cursor, false);
        for k in keys.split(' ') {
            let out = vim.key(k, &text, cur);
            if let Some(t) = out.restore {
                text = t;
            }
            if let Some((r, s)) = out.edit {
                text.replace_range(r, &s);
            }
            if let Some(c) = out.cursor {
                cur = c;
            }
            saved |= out.save;
        }
        (text, cur, saved)
    }

    const T: &str = "fn main() {\n    let x = 1;\n}\n";

    #[test]
    fn motions_move_within_lines_and_across_them() {
        let mut v = Vim::default();
        assert_eq!(run(&mut v, T, 0, "l l").1, 2);
        assert_eq!(run(&mut v, T, 0, "h").1, 0, "h stops at the line start");
        assert_eq!(run(&mut v, T, 0, "$").1, 10);
        assert_eq!(run(&mut v, T, 10, "0").1, 0);
        assert_eq!(run(&mut v, T, 10, "l").1, 10, "l stops on the last char");
        assert_eq!(run(&mut v, T, 2, "j").1, 14, "same column on the next line");
        assert_eq!(run(&mut v, T, 20, "j").1, 27, "clamped to a shorter line");
        assert_eq!(
            run(&mut v, T, 27, "j").1,
            27,
            "no line after the final break"
        );
        assert_eq!(run(&mut v, T, 0, "G").1, 27);
        assert_eq!(run(&mut v, T, 14, "k").1, 2);
        assert_eq!(run(&mut v, T, 20, "g g").1, 0);
        assert_eq!(run(&mut v, "a\nb\nc", 0, "G").1, 4);
        assert_eq!(run(&mut v, T, 0, "w").1, 3, "fn -> main");
        assert_eq!(run(&mut v, T, 3, "w").1, 7, "main -> (");
        assert_eq!(run(&mut v, T, 7, "b").1, 3);
        assert_eq!(
            run(&mut v, T, 12, "w").1,
            16,
            "across a line break and indent"
        );
    }

    #[test]
    fn crlf_lines_end_before_the_carriage_return() {
        let mut v = Vim::default();
        let t = "ab\r\ncd\r\n";
        assert_eq!(run(&mut v, t, 0, "$").1, 1);
        assert_eq!(run(&mut v, t, 0, "j").1, 4);
        let (text, cur, _) = run(&mut v, t, 4, "d d");
        assert_eq!((text.as_str(), cur), ("ab\r\n", 0));
    }

    #[test]
    fn x_dd_yy_and_p_edit_and_u_undoes() {
        let mut v = Vim::default();
        let (t1, c1, _) = run(&mut v, "abc", 1, "x");
        assert_eq!((t1.as_str(), c1), ("ac", 1));
        let (t2, _, _) = run(&mut v, &t1, 1, "p");
        assert_eq!(t2, "acb", "x put the char in the register");

        let mut v = Vim::default();
        let (t, c, _) = run(&mut v, "one\ntwo\nthree", 5, "d d");
        assert_eq!((t.as_str(), c), ("one\nthree", 4));
        let (t, c, _) = run(&mut v, &t, 0, "p");
        assert_eq!(
            (t.as_str(), c),
            ("one\ntwo\nthree", 4),
            "linewise put goes below"
        );
        let (t, _, _) = run(&mut v, &t, 9, "d d");
        assert_eq!(t, "one\ntwo", "the last line takes its line break");
        let (t, _, _) = run(&mut v, &t, 0, "y y j p");
        assert_eq!(t, "one\ntwo\none");
        let (t, _, _) = run(&mut v, &t, 0, "u u");
        assert_eq!(t, "one\ntwo\nthree", "undo steps back one edit at a time");
    }

    #[test]
    fn insert_modes_let_typing_through_and_escape_returns() {
        let mut v = Vim::default();
        let out = v.key("i", "ab", 1);
        assert_eq!(out.cursor, Some(1));
        assert_eq!(v.mode, Mode::Insert);
        assert!(!v.key("z", "ab", 1).handled, "typing goes to the editor");
        assert_eq!(v.key("escape", "azb", 2).cursor, Some(1));
        assert_eq!(v.mode, Mode::Normal);

        assert_eq!(v.key("a", "ab", 0).cursor, Some(1));
        v.key("escape", "ab", 1);
        let (t, c, _) = run(&mut v, "ab\ncd", 0, "o");
        assert_eq!((t.as_str(), c), ("ab\n\ncd", 3));
        assert_eq!(v.mode, Mode::Insert);
    }

    #[test]
    fn colon_w_saves_and_normal_mode_swallows_typing() {
        let mut v = Vim::default();
        let (_, _, saved) = run(&mut v, "x", 0, ": w enter");
        assert!(saved);
        assert_eq!(v.mode, Mode::Normal);
        let (_, _, saved) = run(&mut v, "x", 0, ": q escape");
        assert!(!saved);
        assert!(v.key("z", "x", 0).handled, "no stray typing in normal mode");
        assert!(!v.key("f12", "x", 0).handled, "named keys pass through");
        assert_eq!(v.label(), "NORMAL");
    }

    #[test]
    fn counts_repeat_motions_and_line_edits() {
        let mut v = Vim::default();
        let t = "a\nb\nc\nd\ne\n";
        assert_eq!(run(&mut v, t, 0, "3 j").1, 6);
        assert_eq!(run(&mut v, t, 8, "2 k").1, 4);
        assert_eq!(run(&mut v, t, 0, "9 j").1, 8, "clamped to the last line");
        assert_eq!(run(&mut v, t, 0, "4 G").1, 6);
        assert_eq!(run(&mut v, t, 8, "2 g g").1, 2);
        assert_eq!(run(&mut v, "one two three four", 0, "2 w").1, 8);
        assert_eq!(
            run(&mut v, T, 0, "1 0 l").1,
            10,
            "10l stops at the line end"
        );
        assert_eq!(run(&mut v, T, 10, "0").1, 0, "a lone 0 is still a motion");
        let (t2, c, _) = run(&mut v, t, 2, "2 d d");
        assert_eq!((t2.as_str(), c), ("a\nd\ne\n", 2));
        assert_eq!(run(&mut v, "abcdef", 1, "3 x").0, "aef");
        assert_eq!(run(&mut v, "a\nb\nc", 0, "2 y y G p").0, "a\nb\nc\na\nb");
        v.key("3", t, 0);
        v.key("d", t, 0);
        assert_eq!(v.label(), "NORMAL 3d");
        v.key("escape", t, 0);
        assert_eq!(v.label(), "NORMAL", "Esc drops the count");
    }

    #[test]
    fn visual_mode_selects_extends_copies_and_deletes() {
        let mut v = Vim::default();
        let t = "one two\nthree\n";
        assert_eq!(v.key("v", t, 4).select, Some((4..5, false)));
        assert_eq!(v.label(), "VISUAL");
        assert_eq!(v.key("l", t, 5).select, Some((4..6, false)));
        let out = v.key("y", t, 6);
        assert_eq!((out.copy.as_deref(), out.cursor), (Some("tw"), Some(4)));
        assert_eq!(v.mode, Mode::Normal);
        assert_eq!(run(&mut v, "x", 0, "p").0, "xtw", "y filled the register");

        v.key("v", t, 4);
        assert_eq!(v.key("b", t, 0).select, Some((0..5, true)), "backwards");
        assert_eq!(v.key("escape", t, 0).cursor, Some(0));
        assert_eq!(v.mode, Mode::Normal);

        let (t2, c, _) = run(&mut v, t, 4, "v $ d");
        assert_eq!((t2.as_str(), c), ("one \nthree\n", 3));
        assert_eq!(v.key("v", t, 0).select, Some((0..1, false)));
        assert_eq!(v.key("2", t, 0).select, None);
        assert_eq!(v.key("l", t, 0).select, Some((0..3, false)), "counts work");
        v.key("escape", t, 2);

        let t = "a\nb\nc\n";
        v.key("V", t, 0);
        assert_eq!(v.label(), "VISUAL LINE");
        assert_eq!(v.key("j", t, 0).select, Some((0..4, false)));
        assert_eq!(v.key("y", t, 2).copy.as_deref(), Some("a\nb\n"));
        let (t2, c, _) = run(&mut v, t, 2, "V j d");
        assert_eq!((t2.as_str(), c), ("a\n", 0));
        assert_eq!(run(&mut v, t, 0, "v V V").1, 0);
        assert_eq!(v.mode, Mode::Normal, "the same key again leaves");
    }

    #[test]
    fn dw_cw_diw_and_ciw_change_words() {
        let t = "let foo_bar = 1;";
        let mut v = Vim::default();
        assert_eq!(run(&mut v, t, 4, "d w").0, "let = 1;");
        assert_eq!(run(&mut v, t, 6, "d i w").0, "let  = 1;");
        assert_eq!(run(&mut v, "a b c d", 0, "2 d w").0, "c d");
        assert_eq!(
            run(&mut v, "ab cd\nef", 3, "d w"),
            ("ab \nef".into(), 2, false),
            "dw stops at the line end"
        );

        let (t2, c, _) = run(&mut v, t, 5, "c w");
        assert_eq!(
            (t2.as_str(), c),
            ("let f = 1;", 5),
            "cw keeps the blank after"
        );
        assert_eq!(v.mode, Mode::Insert);
        v.key("escape", &t2, 5);
        let (t2, c, _) = run(&mut v, t, 6, "c i w");
        assert_eq!((t2.as_str(), c), ("let  = 1;", 4));
        assert_eq!(v.mode, Mode::Insert);
        v.key("escape", &t2, 4);
        assert_eq!(run(&mut v, "a b c", 0, "2 c w").0, " c");
    }

    #[test]
    fn slash_searches_and_n_goes_to_the_next_match() {
        let mut v = Vim::default();
        let t = "foo bar\nfoo baz\nfoo";
        assert_eq!(run(&mut v, t, 0, "/ b a enter").1, 4);
        assert_eq!(v.mode, Mode::Normal);
        assert_eq!(run(&mut v, t, 4, "n").1, 12);
        assert_eq!(run(&mut v, t, 12, "n").1, 4, "wraps to the top");
        assert_eq!(run(&mut v, t, 4, "N").1, 12, "wraps to the bottom");
        assert_eq!(run(&mut v, t, 0, "/ f o o enter").1, 8);
        assert_eq!(run(&mut v, t, 0, "2 n").1, 16);
        v.key("/", t, 0);
        v.key("x", t, 0);
        assert_eq!(v.label(), "/x");
        v.key("escape", t, 0);
        assert_eq!(v.mode, Mode::Normal);
        assert_eq!(run(&mut v, t, 0, "/ z z enter").1, 0, "no match stays put");
    }

    #[test]
    fn dot_repeats_the_last_change_with_its_typing() {
        let mut v = Vim::default();
        assert_eq!(run(&mut v, "a b c d", 0, "x .").0, "b c d");
        let mut v = Vim::default();
        assert_eq!(run(&mut v, "1\n2\n3\n4\n5\n", 0, "2 d d .").0, "5\n");

        let mut v = Vim::default();
        let (t, _, _) = run(&mut v, "foo bar baz", 0, "c w");
        // The editor takes the typing in insert mode.
        let t = format!("qux{t}");
        let (t, c, _) = run(&mut v, &t, 3, "escape w .");
        assert_eq!((t.as_str(), c), ("qux qux baz", 6));
        assert_eq!(run(&mut v, &t, 6, "u").0, "qux bar baz", "one undo step");
    }
}
