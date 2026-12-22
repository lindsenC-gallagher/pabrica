//! Expanding a log line for the detail pane.
//!
//! Log lines are often JSON, or carry a JSON object after a timestamp and a
//! level. This module finds that JSON, re-formats it with two-space
//! indentation, and falls back to word wrapping when there is no JSON to show.
//!
//! The re-formatting walks the original text rather than round-tripping through
//! `serde_json::Value`. Without the `preserve_order` feature a `Value` map sorts
//! its keys, and a log reader needs the keys in the order the writer emitted them.

/// Where a JSON object or array sits inside a line, if there is one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsonSpan {
    pub start: usize,
    pub end: usize,
}

/// One line of an expanded view.
#[derive(Debug, Clone, PartialEq)]
pub struct PrettyLine {
    pub indent: u16,
    pub text: String,
}

/// How many candidate start positions [`find_json`] will try. Without a cap, a
/// line of thousands of unbalanced braces costs a full scan per brace.
const MAX_CANDIDATES: usize = 64;

/// A quick check that does not allocate or fully parse.
pub fn looks_like_json(text: &str) -> bool {
    let t = text.trim();
    if t.len() < 2 {
        return false;
    }
    let b = t.as_bytes();
    matches!((b[0], b[b.len() - 1]), (b'{', b'}') | (b'[', b']'))
}

/// Finds a balanced JSON object or array embedded in a line, skipping any
/// prefix such as a timestamp and level. Returns the largest one starting at
/// the earliest position that actually parses.
pub fn find_json(line: &str) -> Option<JsonSpan> {
    let b = line.as_bytes();
    let mut tried = 0usize;
    for start in 0..b.len() {
        if b[start] != b'{' && b[start] != b'[' {
            continue;
        }
        if tried >= MAX_CANDIDATES {
            return None;
        }
        tried += 1;
        if let Some(end) = balanced_end(b, start) {
            if serde_json::from_str::<serde_json::Value>(&line[start..end]).is_ok() {
                return Some(JsonSpan { start, end });
            }
        }
    }
    None
}

/// Re-formats JSON text with two-space indentation. Returns None when the text
/// is not valid JSON.
pub fn pretty_json(text: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(text).ok()?;
    reformat(text)
}

/// Expands the JSON in a log line, one field per line, keeping any log text
/// before and after it. None means the line carries no JSON, so the caller is
/// free to go on showing it however it already does.
pub fn expand_json(line: &str) -> Option<Vec<PrettyLine>> {
    let span = find_json(line)?;
    let pretty = pretty_json(&line[span.start..span.end])?;

    let mut out = Vec::new();
    let prefix = line[..span.start].trim_end();
    if !prefix.is_empty() {
        out.push(PrettyLine {
            indent: 0,
            text: prefix.to_string(),
        });
    }
    out.extend(pretty.lines().map(pretty_line));
    // Anything after the JSON is still log text, so it is kept rather than dropped.
    let suffix = line[span.end..].trim();
    if !suffix.is_empty() {
        out.push(PrettyLine {
            indent: 0,
            text: suffix.to_string(),
        });
    }
    Some(out)
}

/// Rows a line takes once its JSON is expanded, or None when it carries none.
/// Runs the same expansion the view draws from, so a count and what lands on
/// screen cannot drift apart.
pub fn json_rows(line: &str) -> Option<u32> {
    expand_json(line).map(|parts| u32::try_from(parts.len()).unwrap_or(u32::MAX).max(1))
}

/// Expands a log line for the detail pane. When the line contains JSON, the
/// prefix is kept as the first line and the JSON is expanded under it. When it
/// does not, the line is wrapped at `width`.
pub fn expand(line: &str, width: usize) -> Vec<PrettyLine> {
    if let Some(parts) = expand_json(line) {
        return parts;
    }
    wrap(line, width)
        .into_iter()
        .map(|text| PrettyLine { indent: 0, text })
        .collect()
}

/// Wraps text at `width`, breaking at whitespace where possible and hard
/// breaking a word that is longer than `width`. Never splits a UTF-8 character.
///
/// Whitespace that would start a line is dropped. A `width` of 0 leaves no
/// usable line length, so the text comes back as a single line.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![text.to_string()];
    }
    let mut out: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut len = 0usize;

    let mut rest = text;
    while !rest.is_empty() {
        let ws_end = rest
            .find(|c: char| !c.is_whitespace())
            .unwrap_or(rest.len());
        let (ws, tail) = rest.split_at(ws_end);
        if tail.is_empty() {
            break;
        }
        let word_end = tail.find(char::is_whitespace).unwrap_or(tail.len());
        let (word, next) = tail.split_at(word_end);
        rest = next;

        let ws_len = ws.chars().count();
        let word_len = word.chars().count();
        if len > 0 && len + ws_len + word_len <= width {
            line.push_str(ws);
            line.push_str(word);
            len += ws_len + word_len;
            continue;
        }
        if len > 0 {
            out.push(std::mem::take(&mut line));
            len = 0;
        }
        if word_len <= width {
            line.push_str(word);
            len = word_len;
        } else {
            for ch in word.chars() {
                if len == width {
                    out.push(std::mem::take(&mut line));
                    len = 0;
                }
                line.push(ch);
                len += 1;
            }
        }
    }

    if !line.is_empty() || out.is_empty() {
        out.push(line);
    }
    out
}

fn pretty_line(l: &str) -> PrettyLine {
    let spaces = l.len() - l.trim_start_matches(' ').len();
    PrettyLine {
        indent: u16::try_from(spaces / 2).unwrap_or(u16::MAX),
        text: l[spaces..].to_string(),
    }
}

/// Index just past the closing quote of the string starting at `i`, or None if
/// it never closes.
fn string_end(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i + 1;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 2,
            b'"' => return Some(j + 1),
            _ => j += 1,
        }
    }
    None
}

/// Index just past the bracket that balances the one at `start`, or None when
/// it never balances or the brackets are mismatched.
fn balanced_end(b: &[u8], start: usize) -> Option<usize> {
    let mut stack: Vec<u8> = Vec::new();
    let mut i = start;
    while i < b.len() {
        match b[i] {
            b'"' => i = string_end(b, i)?,
            b'{' => {
                stack.push(b'}');
                i += 1;
            }
            b'[' => {
                stack.push(b']');
                i += 1;
            }
            b'}' | b']' => {
                if stack.pop()? != b[i] {
                    return None;
                }
                i += 1;
                if stack.is_empty() {
                    return Some(i);
                }
            }
            _ => i += 1,
        }
    }
    None
}

fn next_non_ws(b: &[u8], from: usize) -> Option<usize> {
    (from..b.len()).find(|&j| !matches!(b[j], b' ' | b'\t' | b'\n' | b'\r'))
}

fn indent_into(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

/// Lays out already-validated JSON text. Strings are copied byte for byte, so
/// escapes and key order survive exactly as written.
fn reformat(text: &str) -> Option<String> {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len() * 2);
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < b.len() {
        match b[i] {
            b' ' | b'\t' | b'\n' | b'\r' => i += 1,
            b'"' => {
                let end = string_end(b, i)?;
                out.push_str(&text[i..end]);
                i = end;
            }
            b'{' | b'[' => {
                let open = b[i];
                let close = if open == b'{' { b'}' } else { b']' };
                out.push(open as char);
                match next_non_ws(b, i + 1) {
                    Some(j) if b[j] == close => {
                        out.push(close as char);
                        i = j + 1;
                    }
                    _ => {
                        depth += 1;
                        out.push('\n');
                        indent_into(&mut out, depth);
                        i += 1;
                    }
                }
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                out.push('\n');
                indent_into(&mut out, depth);
                out.push(b[i] as char);
                i += 1;
            }
            b',' => {
                out.push(',');
                out.push('\n');
                indent_into(&mut out, depth);
                i += 1;
            }
            b':' => {
                out.push_str(": ");
                i += 1;
            }
            _ => {
                let ch = text[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(indent: u16, text: &str) -> PrettyLine {
        PrettyLine {
            indent,
            text: text.to_string(),
        }
    }

    #[test]
    fn expand_json_gives_one_row_per_field() {
        let parts = expand_json(r#"INFO {"a":1,"b":"two"} done"#).expect("json");
        assert_eq!(
            parts,
            vec![
                line(0, "INFO"),
                line(0, "{"),
                line(1, "\"a\": 1,"),
                line(1, "\"b\": \"two\""),
                line(0, "}"),
                line(0, "done"),
            ]
        );
    }

    #[test]
    fn a_line_without_json_is_not_expanded() {
        assert_eq!(expand_json("plain log line"), None);
        assert_eq!(json_rows("plain log line"), None);
    }

    #[test]
    fn json_rows_counts_what_expand_json_returns() {
        for line in [
            r#"{"a":1}"#,
            r#"INFO {"a":{"b":[1,2]}} done"#,
            r#"{"empty":{}}"#,
        ] {
            let rows = expand_json(line).map(|p| p.len() as u32);
            assert_eq!(json_rows(line), rows, "{line}");
        }
    }

    #[test]
    fn looks_like_json_accepts_objects_and_arrays() {
        assert!(looks_like_json(r#"{"a":1}"#));
        assert!(looks_like_json("  [1, 2]  "));
        assert!(looks_like_json("{}"));
        assert!(looks_like_json("[]"));
    }

    #[test]
    fn looks_like_json_rejects_everything_else() {
        assert!(!looks_like_json(""));
        assert!(!looks_like_json("{"));
        assert!(!looks_like_json("["));
        assert!(!looks_like_json("plain log line"));
        assert!(!looks_like_json(r#"INFO {"a":1}"#));
        assert!(!looks_like_json("{]"));
    }

    #[test]
    fn find_json_whole_line() {
        let s = r#"{"a":1}"#;
        assert_eq!(find_json(s), Some(JsonSpan { start: 0, end: 7 }));
    }

    #[test]
    fn find_json_with_prefix() {
        let s = r#"2026-01-01 00:00:00 INFO payload={"a":1,"b":[2,3]}"#;
        let span = find_json(s).expect("json span");
        assert_eq!(span.start, 33);
        assert_eq!(span.end, s.len());
        assert_eq!(&s[span.start..span.end], r#"{"a":1,"b":[2,3]}"#);
        assert_eq!(&s[..span.start], "2026-01-01 00:00:00 INFO payload=");
    }

    #[test]
    fn find_json_takes_the_whole_array_not_an_inner_one() {
        let s = r#"WARN [{"a":1},{"b":2}] done"#;
        let span = find_json(s).expect("json span");
        assert_eq!(&s[span.start..span.end], r#"[{"a":1},{"b":2}]"#);
    }

    #[test]
    fn find_json_respects_braces_inside_strings() {
        let s = r#"{"msg":"has } brace"}"#;
        let span = find_json(s).expect("json span");
        assert_eq!(&s[span.start..span.end], s);
    }

    #[test]
    fn find_json_respects_escaped_quotes_inside_strings() {
        let s = r#"ERROR body={"msg":"say \"hi\" }","n":2} tail"#;
        let span = find_json(s).expect("json span");
        assert_eq!(&s[span.start..span.end], r#"{"msg":"say \"hi\" }","n":2}"#);
    }

    #[test]
    fn find_json_rejects_truncated() {
        assert_eq!(find_json(r#"{"a":1,"b":[2,3"#), None);
        assert_eq!(find_json(r#"INFO {"a":1"#), None);
    }

    #[test]
    fn find_json_rejects_unbalanced() {
        assert_eq!(find_json("}}}"), None);
        assert_eq!(find_json("{{{{{"), None);
        assert_eq!(find_json(r#"{"a":[1}"#), None);
    }

    #[test]
    fn find_json_rejects_braces_that_are_not_json() {
        assert_eq!(find_json("log {not json} here"), None);
        assert_eq!(find_json("plain log line"), None);
        assert_eq!(find_json(""), None);
    }

    #[test]
    fn find_json_skips_an_unparsable_candidate_and_takes_the_next() {
        let s = r#"{oops} then {"a":1}"#;
        let span = find_json(s).expect("json span");
        assert_eq!(&s[span.start..span.end], r#"{"a":1}"#);
        assert_eq!(span.start, 12);
    }

    #[test]
    fn find_json_never_returns_a_span_that_fails_to_parse() {
        for s in [r#"{"a":1,}"#, r#"{'a':1}"#, "{,}", "[1,,2]", r#"{"a" 1}"#] {
            if let Some(span) = find_json(s) {
                assert!(
                    serde_json::from_str::<serde_json::Value>(&s[span.start..span.end]).is_ok(),
                    "returned an unparsable span for {s}"
                );
            }
        }
    }

    #[test]
    fn pretty_json_preserves_key_order() {
        let out = pretty_json(r#"{"zebra":1,"apple":2,"mango":3}"#).expect("pretty");
        assert_eq!(
            out,
            "{\n  \"zebra\": 1,\n  \"apple\": 2,\n  \"mango\": 3\n}"
        );
        let keys: Vec<&str> = out
            .lines()
            .filter_map(|l| l.trim().split(':').next())
            .filter(|k| k.starts_with('"'))
            .collect();
        assert_eq!(keys, vec!["\"zebra\"", "\"apple\"", "\"mango\""]);
    }

    #[test]
    fn pretty_json_preserves_key_order_when_nested() {
        let out = pretty_json(r#"{"b":{"y":1,"x":2},"a":3}"#).expect("pretty");
        assert_eq!(
            out,
            "{\n  \"b\": {\n    \"y\": 1,\n    \"x\": 2\n  },\n  \"a\": 3\n}"
        );
    }

    #[test]
    fn pretty_json_nests_objects_and_arrays() {
        let out = pretty_json(r#"{"a":1,"b":[2,{"c":[3]}]}"#).expect("pretty");
        let expected = "{\n  \"a\": 1,\n  \"b\": [\n    2,\n    {\n      \"c\": [\n        3\n      ]\n    }\n  ]\n}";
        assert_eq!(out, expected);
    }

    #[test]
    fn pretty_json_keeps_empty_containers_on_one_line() {
        assert_eq!(pretty_json("{}").unwrap(), "{}");
        assert_eq!(pretty_json("[]").unwrap(), "[]");
        assert_eq!(pretty_json("[ ]").unwrap(), "[]");
        assert_eq!(
            pretty_json(r#"{"a":{},"b":[]}"#).unwrap(),
            "{\n  \"a\": {},\n  \"b\": []\n}"
        );
    }

    #[test]
    fn pretty_json_accepts_scalars_and_already_formatted_input() {
        assert_eq!(pretty_json("42").unwrap(), "42");
        assert_eq!(pretty_json("  true ").unwrap(), "true");
        assert_eq!(pretty_json("null").unwrap(), "null");
        assert_eq!(
            pretty_json("{\n  \"a\" : 1\n}").unwrap(),
            "{\n  \"a\": 1\n}"
        );
    }

    #[test]
    fn pretty_json_copies_string_escapes_verbatim() {
        let src = r#"{"a":"line\nbreak \"quoted\" \\ end","b":"c:\\tmp"}"#;
        let out = pretty_json(src).expect("pretty");
        assert!(out.contains(r#""line\nbreak \"quoted\" \\ end""#));
        assert!(out.contains(r#""c:\\tmp""#));
    }

    #[test]
    fn pretty_json_leaves_punctuation_inside_strings_alone() {
        let out = pretty_json(r#"{"a":"x, y: z {w}"}"#).expect("pretty");
        assert_eq!(out, "{\n  \"a\": \"x, y: z {w}\"\n}");
    }

    #[test]
    fn pretty_json_handles_multibyte_characters() {
        let src = r#"{"名前":"日本語","emoji":"🎉 ok"}"#;
        let out = pretty_json(src).expect("pretty");
        assert_eq!(out, "{\n  \"名前\": \"日本語\",\n  \"emoji\": \"🎉 ok\"\n}");
    }

    #[test]
    fn pretty_json_returns_none_for_invalid() {
        assert_eq!(pretty_json(""), None);
        assert_eq!(pretty_json("{"), None);
        assert_eq!(pretty_json(r#"{"a":1"#), None);
        assert_eq!(pretty_json(r#"{"a":1,}"#), None);
        assert_eq!(pretty_json("not json"), None);
        assert_eq!(pretty_json(r#"{"a":1} trailing"#), None);
    }

    #[test]
    fn wrap_breaks_at_whitespace() {
        assert_eq!(wrap("hello world", 5), vec!["hello", "world"]);
        assert_eq!(wrap("hello world", 11), vec!["hello world"]);
        assert_eq!(wrap("hello world", 100), vec!["hello world"]);
        assert_eq!(
            wrap("the quick brown fox jumps", 10),
            vec!["the quick", "brown fox", "jumps"]
        );
    }

    #[test]
    fn wrap_at_various_widths_never_exceeds_the_width() {
        let text = "2026-01-01 INFO the quick brown fox jumps over the lazy dog";
        for width in 1..=40 {
            for l in wrap(text, width) {
                assert!(
                    l.chars().count() <= width,
                    "line {l:?} is longer than width {width}"
                );
            }
        }
    }

    #[test]
    fn wrap_hard_breaks_a_word_longer_than_the_width() {
        assert_eq!(wrap("abcdefgh", 3), vec!["abc", "def", "gh"]);
        assert_eq!(wrap("ab abcdefgh", 3), vec!["ab", "abc", "def", "gh"]);
        assert_eq!(wrap("abcdef", 6), vec!["abcdef"]);
        assert_eq!(wrap("abcdef", 1), vec!["a", "b", "c", "d", "e", "f"]);
    }

    #[test]
    fn wrap_with_width_zero_returns_one_line() {
        assert_eq!(wrap("hello world", 0), vec!["hello world"]);
        assert_eq!(wrap("", 0), vec![""]);
    }

    #[test]
    fn wrap_handles_empty_and_whitespace_only_input() {
        assert_eq!(wrap("", 10), vec![""]);
        assert_eq!(wrap("   ", 10), vec![""]);
        assert_eq!(wrap("\t\n ", 10), vec![""]);
    }

    #[test]
    fn wrap_never_splits_a_utf8_character() {
        assert_eq!(wrap("日本語テスト", 3), vec!["日本語", "テスト"]);
        assert_eq!(wrap("αβγ δε", 3), vec!["αβγ", "δε"]);
        let out = wrap("🎉🎉🎉🎉", 2);
        assert_eq!(out, vec!["🎉🎉", "🎉🎉"]);
        for width in 1..=8 {
            let joined: String = wrap("héllo wörld 🎉", width).concat();
            assert!(joined.chars().count() >= 11);
        }
    }

    #[test]
    fn expand_wraps_a_plain_line() {
        assert_eq!(
            expand("plain log line", 5),
            vec![line(0, "plain"), line(0, "log"), line(0, "line")]
        );
        assert_eq!(
            expand("plain log line", 100),
            vec![line(0, "plain log line")]
        );
    }

    #[test]
    fn expand_handles_empty_input() {
        assert_eq!(expand("", 10), vec![line(0, "")]);
        assert_eq!(expand("", 0), vec![line(0, "")]);
    }

    #[test]
    fn expand_whole_line_json() {
        assert_eq!(
            expand(r#"{"a":1,"b":"two"}"#, 80),
            vec![
                line(0, "{"),
                line(1, r#""a": 1,"#),
                line(1, r#""b": "two""#),
                line(0, "}"),
            ]
        );
    }

    #[test]
    fn expand_json_with_a_prefix() {
        let s = r#"2026-01-01 00:00:00 INFO payload={"a":1,"b":[2,3]}"#;
        assert_eq!(
            expand(s, 80),
            vec![
                line(0, "2026-01-01 00:00:00 INFO payload="),
                line(0, "{"),
                line(1, r#""a": 1,"#),
                line(1, r#""b": ["#),
                line(2, "2,"),
                line(2, "3"),
                line(1, "]"),
                line(0, "}"),
            ]
        );
    }

    #[test]
    fn expand_keeps_text_after_the_json() {
        let out = expand(r#"INFO {"a":1} took 4ms"#, 80);
        assert_eq!(out.first().unwrap(), &line(0, "INFO"));
        assert_eq!(out.last().unwrap(), &line(0, "took 4ms"));
    }

    #[test]
    fn expand_indents_from_nesting_depth() {
        let out = expand(r#"{"a":{"b":{"c":[1]}}}"#, 80);
        let indents: Vec<u16> = out.iter().map(|l| l.indent).collect();
        assert_eq!(indents, vec![0, 1, 2, 3, 4, 3, 2, 1, 0]);
    }

    #[test]
    fn expand_wraps_a_line_whose_braces_are_not_json() {
        assert_eq!(
            expand("log {not json} here", 9),
            vec![line(0, "log {not"), line(0, "json}"), line(0, "here")]
        );
    }

    #[test]
    fn nothing_panics_on_awkward_input() {
        let big_open = "{".repeat(5000);
        let big_line = "x".repeat(70_000);
        let inputs: Vec<String> = vec![
            String::new(),
            "{".into(),
            "}".into(),
            "[".into(),
            r#"{"a":"#.into(),
            r#"{"a":"unterminated"#.into(),
            r#"{"a":"trailing escape\"#.into(),
            "\\".into(),
            "日本語 {".into(),
            r#"{"🎉":[{"x":"}"}]}"#.into(),
            big_open,
            big_line,
        ];
        for s in inputs {
            let _ = looks_like_json(&s);
            let _ = find_json(&s);
            let _ = pretty_json(&s);
            for width in [0usize, 1, 7, 80] {
                let _ = wrap(&s, width);
                let _ = expand(&s, width);
            }
        }
    }
}
