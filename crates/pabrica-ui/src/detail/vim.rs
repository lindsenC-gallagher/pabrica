//! A small vim mode for the Files tab editor (E4 in DECISIONS), behind `ui.editor.vim`.
//! Pure: it reads the text and cursor and says what to change, so it tests without a window.
//! Keys: h j k l, w b, 0 $, gg G, i a o, x, dd, yy, p, u, :w, Esc.

use std::ops::Range;

#[derive(Clone, Debug, PartialEq)]
pub enum Mode {
    Normal,
    Insert,
    /// Typing an ex command after `:`.
    Command(String),
}

/// What the editor should do after a key.
#[derive(Debug, Default, PartialEq)]
pub struct Out {
    /// False lets the key through to the editor (insert mode typing).
    pub handled: bool,
    /// Replace this byte range with this text.
    pub edit: Option<(Range<usize>, String)>,
    /// Swap the whole text for this one (undo).
    pub restore: Option<String>,
    /// Where the cursor goes, after any edit.
    pub cursor: Option<usize>,
    pub save: bool,
}

#[derive(Clone, Debug)]
struct Register {
    text: String,
    linewise: bool,
}

pub struct Vim {
    pub mode: Mode,
    pending: Option<char>,
    register: Option<Register>,
    undo: Vec<(String, usize)>,
}

const UNDO_LIMIT: usize = 100;

impl Default for Vim {
    fn default() -> Self {
        Self {
            mode: Mode::Normal,
            pending: None,
            register: None,
            undo: Vec::new(),
        }
    }
}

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
            Mode::Normal => self.normal(key, text, cursor),
        }
    }

    fn normal(&mut self, key: &str, text: &str, cur: usize) -> Out {
        let pending = self.pending.take();
        let ls = line_start(text, cur);
        let le = line_end(text, cur);
        match (pending, key) {
            (_, "escape") => Out::handled(),
            (Some('g'), "g") => Out::moved(0),
            (Some('d'), "d") => self.delete_line(text, cur),
            (Some('y'), "y") => {
                self.register = Some(Register {
                    text: format!("{}\n", &text[ls..le]),
                    linewise: true,
                });
                Out::handled()
            }
            (None, "g" | "d" | "y") => {
                self.pending = key.chars().next();
                Out::handled()
            }
            (_, "h") => Out::moved(if cur > ls { prev(text, cur) } else { cur }),
            (_, "l") => Out::moved(if cur < last_char(text, cur) {
                next(text, cur)
            } else {
                cur
            }),
            (_, "j") => Out::moved(vertical(text, cur, true)),
            (_, "k") => Out::moved(vertical(text, cur, false)),
            (_, "w") => Out::moved(word_forward(text, cur)),
            (_, "b") => Out::moved(word_back(text, cur)),
            (_, "0") => Out::moved(ls),
            (_, "$") => Out::moved(last_char(text, cur)),
            (_, "G") => Out::moved(line_start(text, last_line_end(text))),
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
                self.snapshot(text, cur);
                let end = next(text, cur);
                self.register = Some(Register {
                    text: text[cur..end].into(),
                    linewise: false,
                });
                let after = if end >= le && cur > ls {
                    prev(text, cur)
                } else {
                    cur
                };
                Out::edit(cur..end, String::new(), after)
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
            (_, k) => Out {
                handled: k.chars().count() == 1,
                ..Out::default()
            },
        }
    }

    fn insert(&mut self, text: &str, cur: usize, at: usize) -> Out {
        self.snapshot(text, cur);
        self.mode = Mode::Insert;
        Out::moved(at)
    }

    fn delete_line(&mut self, text: &str, cur: usize) -> Out {
        self.snapshot(text, cur);
        let ls = line_start(text, cur);
        let brk = line_break(text, cur);
        self.register = Some(Register {
            text: format!("{}\n", &text[ls..line_end(text, cur)]),
            linewise: true,
        });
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

    fn snapshot(&mut self, text: &str, cur: usize) {
        if self.undo.len() == UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.undo.push((text.to_string(), cur));
    }

    /// What the status line shows.
    pub fn label(&self) -> String {
        match &self.mode {
            Mode::Normal => match self.pending {
                Some(p) => format!("NORMAL {p}"),
                None => "NORMAL".into(),
            },
            Mode::Insert => "INSERT".into(),
            Mode::Command(c) => format!(":{c}"),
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

fn vertical(text: &str, cur: usize, down: bool) -> usize {
    let ls = line_start(text, cur);
    let col = text[ls..cur].chars().count();
    let target = if down {
        let brk = line_break(text, cur);
        if brk >= last_line_end(text) {
            return cur;
        }
        brk + 1
    } else {
        if ls == 0 {
            return cur;
        }
        line_start(text, ls - 1)
    };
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
    pos.min(last_char(text, text.len()).max(cur))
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
}
