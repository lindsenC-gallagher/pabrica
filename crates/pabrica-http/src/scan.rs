//! What each line of a `.http` file is, for colours, suggestions and hover. It reads half-typed
//! files that `parse_http` refuses, so it never fails.

use std::ops::Range;

use crate::parse::{METHODS, comment, variable};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Blank,
    /// `### name`.
    Separator,
    Comment,
    /// `@name = value`, finished or not.
    Variable,
    Request,
    /// `?` or `&` carrying on the URL.
    Query,
    Header,
    /// `< ./file` as the body.
    BodyFile,
    Json,
    Text,
}

/// What a stretch of a line is, for its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    Separator,
    Comment,
    /// `@name` in a comment.
    NameTag,
    Method,
    Url,
    HeaderName,
    Value,
    /// The name a `@name = value` line sets.
    Defined,
    /// `{{name}}`, braces included.
    Placeholder,
    Key,
    String,
    Number,
    Literal,
}

/// Longer lines (a minified body) get no colours inside, so drawing them stays quick.
const MAX_LINE: usize = 10_000;

/// Every line's bytes, without its line ending, and what it is.
pub fn lines(text: &str) -> Vec<(Range<usize>, LineKind)> {
    #[derive(PartialEq)]
    enum At {
        Before,
        Query,
        Headers,
        BodyStart,
        Body(LineKind),
    }
    let mut at = At::Before;
    let mut out = Vec::new();
    let mut start = 0;
    for raw in text.split('\n') {
        let line = raw.trim_end_matches('\r');
        let t = line.trim_start();
        if at == At::Query && !t.starts_with(['?', '&']) {
            at = At::Headers;
        }
        let kind = if line.starts_with("###") {
            at = At::Before;
            LineKind::Separator
        } else {
            match &at {
                At::Before if t.is_empty() => LineKind::Blank,
                At::Before | At::Headers if comment(line).is_some() => LineKind::Comment,
                At::Before if line.starts_with('@') => LineKind::Variable,
                At::Before => {
                    at = At::Query;
                    LineKind::Request
                }
                At::Query => LineKind::Query,
                At::Headers if t.is_empty() => {
                    at = At::BodyStart;
                    LineKind::Blank
                }
                At::Headers => LineKind::Header,
                At::BodyStart if t.is_empty() => LineKind::Blank,
                At::BodyStart => {
                    let kind = if t.starts_with("< ") {
                        LineKind::BodyFile
                    } else if t.starts_with(['{', '[']) {
                        LineKind::Json
                    } else {
                        LineKind::Text
                    };
                    let rest = if kind == LineKind::Json {
                        kind
                    } else {
                        LineKind::Text
                    };
                    at = At::Body(rest);
                    kind
                }
                At::Body(kind) => *kind,
            }
        };
        out.push((start..start + line.len(), kind));
        start += raw.len() + 1;
    }
    out
}

/// The `@name = value` lines, in file order. The same as `parse_http` gives, when it can read the file.
pub fn variables(text: &str) -> Vec<(String, String)> {
    lines(text)
        .into_iter()
        .filter(|(_, k)| *k == LineKind::Variable)
        .filter_map(|(r, _)| variable(&text[r]))
        .collect()
}

/// Each `{{name}}` in `text`: its bytes, braces included, and its trimmed name.
pub fn placeholders(text: &str) -> Vec<(Range<usize>, &str)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(open) = text[from..].find("{{").map(|i| from + i) {
        let Some(close) = text[open + 2..].find("}}").map(|i| open + 2 + i) else {
            break;
        };
        out.push((open..close + 2, text[open + 2..close].trim()));
        from = close + 2;
    }
    out
}

/// The `{{name}}` that byte `offset` is in, unless it is in a comment, where nothing fills in.
pub fn placeholder_at(text: &str, offset: usize) -> Option<(Range<usize>, &str)> {
    let (line, kind) = lines(text)
        .into_iter()
        .find(|(r, _)| r.start <= offset && offset <= r.end)?;
    if matches!(kind, LineKind::Comment | LineKind::Separator) {
        return None;
    }
    placeholders(&text[line.clone()])
        .into_iter()
        .map(|(r, name)| (line.start + r.start..line.start + r.end, name))
        .find(|(r, _)| r.contains(&offset))
}

/// The coloured stretches of one line, in order and not overlapping. The rest is plain.
pub fn tokens(line: &str, kind: LineKind) -> Vec<(Range<usize>, Token)> {
    if line.len() > MAX_LINE {
        return Vec::new();
    }
    let all = 0..line.len();
    let indent = line.len() - line.trim_start().len();
    let base = match kind {
        LineKind::Blank | LineKind::Text => Vec::new(),
        LineKind::Separator => return vec![(all, Token::Separator)],
        LineKind::Comment => {
            let text = comment(line).unwrap_or_default().trim_start();
            let at = line.len() - text.len();
            if !text.starts_with("@name") {
                return vec![(all, Token::Comment)];
            }
            let end = at + "@name".len();
            return vec![
                (0..at, Token::Comment),
                (at..end, Token::NameTag),
                (end..line.len(), Token::Value),
            ];
        }
        LineKind::Variable => match line.find('=') {
            Some(eq) => vec![(0..eq, Token::Defined), (eq + 1..line.len(), Token::Value)],
            None => vec![(all, Token::Defined)],
        },
        LineKind::Request => {
            let word = line[indent..]
                .find(char::is_whitespace)
                .map_or(line.len(), |i| indent + i);
            if METHODS.contains(&line[indent..word].to_ascii_uppercase().as_str()) {
                vec![
                    (indent..word, Token::Method),
                    (word..line.len(), Token::Url),
                ]
            } else {
                vec![(indent..line.len(), Token::Url)]
            }
        }
        LineKind::Query | LineKind::BodyFile => vec![(all, Token::Url)],
        LineKind::Header => match line.find(':') {
            Some(c) => vec![(0..c, Token::HeaderName), (c + 1..line.len(), Token::Value)],
            None => vec![(all, Token::HeaderName)],
        },
        LineKind::Json => json(line),
    };
    // A `{{name}}` cuts through whatever it sits in.
    let mut out = Vec::new();
    let mut holes = placeholders(line).into_iter().map(|(r, _)| r).peekable();
    for (r, t) in base {
        let mut from = r.start;
        while let Some(h) = holes.next_if(|h| h.start < r.end) {
            if from < h.start {
                out.push((from..h.start, t));
            }
            from = from.max(h.end);
            out.push((h, Token::Placeholder));
        }
        if from < r.end {
            out.push((from..r.end, t));
        }
    }
    out.extend(holes.map(|h| (h, Token::Placeholder)));
    out.retain(|(r, _)| !r.is_empty());
    out
}

/// Keys, strings, numbers and literals in one line of JSON; a string cannot run over a line.
fn json(line: &str) -> Vec<(Range<usize>, Token)> {
    let b = line.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                // An escape at the end of the line may step past it, or into a character.
                i = (i + 1).min(b.len());
                while !line.is_char_boundary(i) {
                    i += 1;
                }
                let key = line[i..].trim_start().starts_with(':');
                out.push((start..i, if key { Token::Key } else { Token::String }));
            }
            c if c == b'-' || c.is_ascii_alphanumeric() => {
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b"+-.".contains(&b[i])) {
                    i += 1;
                }
                let number = c == b'-' || c.is_ascii_digit();
                out.push((
                    start..i,
                    if number {
                        Token::Number
                    } else {
                        Token::Literal
                    },
                ));
            }
            // `{{name}}` is coloured as one, not as JSON.
            b'{' if line[i..].starts_with("{{") => {
                i = line[i..].find("}}").map_or(i + 1, |n| i + n + 2);
            }
            _ => i += 1,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_http;

    fn coloured(text: &str) -> Vec<(&str, Token)> {
        lines(text)
            .into_iter()
            .flat_map(|(r, k)| {
                let line = &text[r];
                tokens(line, k)
                    .into_iter()
                    .map(move |(t, token)| (line[t].trim(), token))
            })
            .collect()
    }

    #[test]
    fn every_part_of_a_request_has_its_own_colour() {
        use Token::*;
        let text = "@host = https://{{name}}.local\r\n\r\n### List\r\n# plain\r\n# @name list\r\nget {{host}}/a\r\n  ?top=1\r\nAccept: x/{{v}}\r\n\r\n{ \"a\": [\"b\", -1.5, true, {{n}}, \"x{{y}}z\"] }\r\n";
        assert_eq!(
            coloured(text),
            [
                ("@host", Defined),
                ("https://", Value),
                ("{{name}}", Placeholder),
                (".local", Value),
                ("### List", Separator),
                ("# plain", Comment),
                ("#", Comment),
                ("@name", NameTag),
                ("list", Value),
                ("get", Method),
                ("", Url),
                ("{{host}}", Placeholder),
                ("/a", Url),
                ("?top=1", Url),
                ("Accept", HeaderName),
                ("x/", Value),
                ("{{v}}", Placeholder),
                ("\"a\"", Key),
                ("\"b\"", String),
                ("-1.5", Number),
                ("true", Literal),
                ("{{n}}", Placeholder),
                ("\"x", String),
                ("{{y}}", Placeholder),
                ("z\"", String),
            ]
        );
    }

    #[test]
    fn a_placeholder_is_found_from_any_of_its_characters() {
        let text = "# {{c}}\nGET {{a}}/{{ b }}\n";
        let at = |s: &str| placeholder_at(text, text.find(s).unwrap());
        assert_eq!(at("{{a"), Some((12..17, "a")));
        assert_eq!(at("}/{").map(|(_, n)| n), Some("a"));
        assert_eq!(at("/{").map(|(_, n)| n), None);
        assert_eq!(at("b }").map(|(_, n)| n), Some("b"));
        assert_eq!(at("c}"), None, "in a comment");
    }

    #[test]
    fn half_typed_files_still_read_and_the_ranges_are_safe() {
        for text in [
            "GET ",
            "PO",
            "@ho",
            "GET https://x\nAuthor",
            "GET https://x/{{ho",
            "POST x\nA: b\n\n{ \"a\": \"é\\",
            "POST x\n\n{ \"a\\é",
            "POST x\n\n< ",
            "\n\n",
            "",
        ] {
            for (r, k) in lines(text) {
                let line = &text[r];
                let mut end = 0;
                for (t, _) in tokens(line, k) {
                    assert!(
                        t.start >= end && line.get(t.clone()).is_some(),
                        "{text:?} {t:?}"
                    );
                    end = t.end;
                }
            }
        }
        assert_eq!(
            coloured("GET https://x\nAuthor")[2],
            ("Author", Token::HeaderName)
        );
    }

    #[test]
    fn it_reads_the_same_variables_and_requests_as_the_parser() {
        let text = "@a = 1\n### x\n@b={{a}}\n# c\nGET x\n@not: a variable\n\n@c = body\n###\n@a = 2\nPOST y\n?q=@z=1\n";
        let file = parse_http(text).unwrap();
        assert_eq!(variables(text), file.variables);
        let requests: Vec<_> = lines(text)
            .iter()
            .enumerate()
            .filter(|(_, (_, k))| *k == LineKind::Request)
            .map(|(i, _)| i + 1)
            .collect();
        let parsed: Vec<_> = file.requests.iter().map(|r| r.line).collect();
        assert_eq!(requests, parsed);
    }
}
