//! Colours for log lines: times, levels, keys, strings and numbers, found by a small scanner.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tok {
    Time,
    Level(Level),
    /// A `key=` or JSON `"key":` name.
    Key,
    Str,
    Num,
    /// `{ } [ ]`.
    Punct,
}

/// The level a word names, as logs write them: `ERROR`, `warn`, `I`, ...
pub fn level_of(word: &str) -> Option<Level> {
    let w = word.trim_matches(|c: char| !c.is_ascii_alphabetic());
    let l = w.to_ascii_lowercase();
    // Short forms only in capitals, so a plain "i" or "e" in a sentence stays plain.
    let caps = w.chars().all(|c| c.is_ascii_uppercase());
    match l.as_str() {
        "error" | "err" | "fatal" | "panic" | "critical" | "crit" | "severe" => Some(Level::Error),
        "warn" | "warning" => Some(Level::Warn),
        "info" | "notice" => Some(Level::Info),
        "debug" | "trace" | "verbose" => Some(Level::Debug),
        "e" | "f" if caps => Some(Level::Error),
        "w" if caps => Some(Level::Warn),
        _ => None,
    }
}

fn level_key(k: &str) -> bool {
    matches!(
        k.trim_matches('"').to_ascii_lowercase().as_str(),
        "level" | "lvl" | "severity" | "loglevel" | "log.level" | "@l"
    )
}

/// Length of a time at the start of `s`: `2026-12-20T10:00:00.123Z`, `2026-12-20 10:00:00,5` or
/// `10:00:00.123`, with an optional zone.
fn time_len(s: &[u8]) -> usize {
    fn pat(s: &[u8], p: &[u8]) -> bool {
        s.len() >= p.len()
            && p.iter().zip(s).all(|(p, c)| match p {
                b'd' => c.is_ascii_digit(),
                _ => p == c,
            })
    }
    let mut n = if pat(s, b"dddd-dd-ddTdd:dd:dd") || pat(s, b"dddd-dd-dd dd:dd:dd") {
        19
    } else if pat(s, b"dd:dd:dd") {
        8
    } else {
        return 0;
    };
    if matches!(s.get(n), Some(b'.' | b',')) && s.get(n + 1).is_some_and(u8::is_ascii_digit) {
        n += 1;
        while s.get(n).is_some_and(u8::is_ascii_digit) {
            n += 1;
        }
    }
    if s.get(n) == Some(&b'Z') {
        n += 1;
    } else if matches!(s.get(n), Some(b'+' | b'-')) && pat(&s[n + 1..], b"dd:dd") {
        n += 6;
    }
    n
}

fn word_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-' | b'@')
}

/// Byte ranges of `line` to colour, in order and not overlapping.
pub fn highlight(line: &str) -> Vec<(Range<usize>, Tok)> {
    let b = line.as_bytes();
    let mut out: Vec<(Range<usize>, Tok)> = Vec::new();
    // Set after a level key, so its value is coloured by level.
    let mut level_value = false;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let boundary = i == 0 || !word_char(b[i - 1]);
        if boundary && c.is_ascii_digit() {
            let n = time_len(&b[i..]);
            if n > 0 {
                out.push((i..i + n, Tok::Time));
                i += n;
                continue;
            }
        }
        if c == b'"' {
            let mut j = i + 1;
            while j < b.len() && b[j] != b'"' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            let end = (j + 1).min(b.len());
            let mut k = end;
            while k < b.len() && b[k] == b' ' {
                k += 1;
            }
            let text = &line[i..end];
            if k < b.len() && b[k] == b':' {
                out.push((i..end, Tok::Key));
                level_value = level_key(text);
            } else {
                let tok = match level_of(text.trim_matches('"')) {
                    Some(l) if level_value => Tok::Level(l),
                    _ => Tok::Str,
                };
                out.push((i..end, tok));
                level_value = false;
            }
            i = end;
            continue;
        }
        if boundary && (c.is_ascii_alphabetic() || c == b'_' || c == b'@') {
            let mut j = i;
            while j < b.len() && word_char(b[j]) {
                j += 1;
            }
            let word = &line[i..j];
            if b.get(j) == Some(&b'=') {
                out.push((i..j, Tok::Key));
                level_value = level_key(word);
                i = j + 1;
                continue;
            }
            let lvl = level_of(word).filter(|_| {
                level_value || word.len() > 1 && word.chars().all(|c| !c.is_ascii_lowercase())
            });
            if let Some(l) = lvl {
                out.push((i..j, Tok::Level(l)));
            }
            level_value = false;
            i = j;
            continue;
        }
        if boundary && c.is_ascii_digit() {
            let mut j = i;
            while j < b.len() && (b[j].is_ascii_digit() || b[j] == b'.') {
                j += 1;
            }
            // `3ms`, `200OK` and ids like `9f2c` are not plain numbers.
            if j >= b.len() || !word_char(b[j]) || b[j] == b'.' {
                out.push((i..j, Tok::Num));
            }
            while j < b.len() && word_char(b[j]) {
                j += 1;
            }
            i = j;
            continue;
        }
        if matches!(c, b'{' | b'}' | b'[' | b']') {
            out.push((i..i + 1, Tok::Punct));
        }
        // Step a whole character, so a range never splits UTF-8.
        i += line[i..].chars().next().map_or(1, char::len_utf8);
    }
    out
}

/// The line's level: the first level token in it.
pub fn line_level(spans: &[(Range<usize>, Tok)]) -> Option<Level> {
    spans.iter().find_map(|(_, t)| match t {
        Tok::Level(l) => Some(*l),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(line: &str) -> Vec<(&str, Tok)> {
        highlight(line)
            .into_iter()
            .map(|(r, t)| (&line[r], t))
            .collect()
    }

    #[test]
    fn plain_lines_get_time_level_and_numbers() {
        assert_eq!(
            toks("2026-12-20T10:00:00.123Z ERROR failed after 3 tries"),
            [
                ("2026-12-20T10:00:00.123Z", Tok::Time),
                ("ERROR", Tok::Level(Level::Error)),
                ("3", Tok::Num),
            ]
        );
        assert_eq!(
            toks("10:00:01 [WARN] slow"),
            [
                ("10:00:01", Tok::Time),
                ("[", Tok::Punct),
                ("WARN", Tok::Level(Level::Warn)),
                ("]", Tok::Punct),
            ]
        );
        // A lower-case "error" in a sentence is just a word; ids and units are not numbers.
        assert!(toks("no error here, took 30ms, id 9f2c").is_empty());
    }

    #[test]
    fn key_values_and_json() {
        assert_eq!(
            toks("level=error msg=\"boom\" code=500"),
            [
                ("level", Tok::Key),
                ("error", Tok::Level(Level::Error)),
                ("msg", Tok::Key),
                ("\"boom\"", Tok::Str),
                ("code", Tok::Key),
                ("500", Tok::Num),
            ]
        );
        assert_eq!(
            toks(r#"{"level":"warn","msg":"a \"q\"","n":1.5}"#),
            [
                ("{", Tok::Punct),
                ("\"level\"", Tok::Key),
                ("\"warn\"", Tok::Level(Level::Warn)),
                ("\"msg\"", Tok::Key),
                (r#""a \"q\"""#, Tok::Str),
                ("\"n\"", Tok::Key),
                ("1.5", Tok::Num),
                ("}", Tok::Punct),
            ]
        );
        assert_eq!(
            line_level(&highlight(r#"{"severity":"ERROR"}"#)),
            Some(Level::Error)
        );
    }

    #[test]
    fn odd_text_never_splits_a_character() {
        for line in [
            "héllo \"wörld",
            "→ 12 ✓",
            "\"unterminated",
            "{]",
            "日本 level=info",
        ] {
            for (r, _) in highlight(line) {
                assert!(line.is_char_boundary(r.start) && line.is_char_boundary(r.end));
            }
        }
    }
}
