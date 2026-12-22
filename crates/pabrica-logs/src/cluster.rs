//! Grouping lines that say the same thing.
//!
//! A four gigabyte log is usually a few hundred distinct sentences repeated
//! millions of times with different values in them. Answering "what is this
//! file mostly saying" means collapsing
//!
//! ```text
//! Connection to 10.1.2.3 timed out after 30000ms
//! Connection to 10.1.2.9 timed out after 45000ms
//! ```
//!
//! into one row: `Connection to <n>.<n>.<n>.<n> timed out after <n>ms  x2`.
//!
//! The template is built by replacing the parts that vary, so two lines group
//! together when only their values differ. Nothing is learned or guessed: the
//! same line always gives the same template, which is what makes the counts
//! mean something.

use std::collections::HashMap;

/// Longest template kept, in characters. A line of machine output can run to
/// kilobytes, and a row that long is unreadable and costs more to hold than it
/// is worth. What is kept is enough to recognise the sentence.
const MAX_TEMPLATE_CHARS: usize = 200;

/// A run of hex this long or longer is an id rather than a word.
const HEX_ID_MIN: usize = 8;

/// One group of lines that say the same thing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cluster {
    /// The sentence, with the parts that vary replaced.
    pub template: String,
    pub count: usize,
    /// First line matching it, so the list can jump to an example.
    pub first_line: u32,
}

/// Counts of each template seen so far.
///
/// Built per block of lines and merged, so the work parallelises.
#[derive(Debug, Default)]
pub struct Clusters {
    /// Template to (count, first line seen).
    seen: HashMap<String, (usize, u32)>,
}

impl Clusters {
    pub fn new() -> Self {
        Self::default()
    }

    /// Files one line under its template.
    pub fn add(&mut self, line: u32, text: &str) {
        let template = template(text);
        if template.is_empty() {
            return;
        }
        self.seen
            .entry(template)
            .and_modify(|(count, first)| {
                *count += 1;
                *first = (*first).min(line);
            })
            .or_insert((1, line));
    }

    /// Folds another block's counts in.
    pub fn merge(&mut self, other: Clusters) {
        for (template, (count, first)) in other.seen {
            self.seen
                .entry(template)
                .and_modify(|(have, seen_at)| {
                    *have += count;
                    *seen_at = (*seen_at).min(first);
                })
                .or_insert((count, first));
        }
    }

    /// How many distinct templates were found.
    pub fn distinct(&self) -> usize {
        self.seen.len()
    }

    /// Lines filed so far, across every template.
    pub fn total(&self) -> usize {
        self.seen.values().map(|(count, _)| count).sum()
    }

    /// The commonest templates, most first, at most `limit` of them.
    ///
    /// Equal counts are broken by where the template first appeared, so the
    /// order is the same every run rather than whatever the map hands back.
    pub fn top(self, limit: usize) -> Vec<Cluster> {
        let mut out: Vec<Cluster> = self
            .seen
            .into_iter()
            .map(|(template, (count, first_line))| Cluster {
                template,
                count,
                first_line,
            })
            .collect();
        out.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| a.first_line.cmp(&b.first_line))
        });
        out.truncate(limit);
        out
    }
}

/// The sentence a line is saying, with the parts that vary replaced.
///
/// The leading timestamp goes entirely, since every line has a different one.
/// After that, numbers become `<n>`, long hex runs and UUIDs become `<id>`, and
/// quoted strings become `<str>`. Everything else is copied through, so the
/// words that make the sentence recognisable survive.
pub fn template(line: &str) -> String {
    // The timestamp is the one part that differs on every single line, so
    // dropping it is what stops every line being its own cluster.
    let body = match crate::parse::timestamp_span(line) {
        Some((_, end)) if end <= line.len() => &line[end..],
        _ => line,
    };

    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len().min(MAX_TEMPLATE_CHARS));
    let mut i = 0;

    while i < bytes.len() {
        if out.chars().count() >= MAX_TEMPLATE_CHARS {
            break;
        }
        let c = bytes[i];

        if c == b'"' || c == b'\'' {
            if let Some(end) = quoted_end(bytes, i) {
                out.push_str("<str>");
                i = end;
                continue;
            }
        }

        if c.is_ascii_hexdigit() {
            let run = token_end(bytes, i);
            let word = &bytes[i..run];
            if is_uuid(word) || is_hex_id(word) {
                out.push_str("<id>");
                i = run;
                continue;
            }
        }

        if c.is_ascii_digit() {
            let end = number_end(bytes, i);
            out.push_str("<n>");
            i = end;
            continue;
        }

        // Not a varying part, so copy the character across whole.
        let width = utf8_width(c);
        let end = (i + width).min(bytes.len());
        out.push_str(&body[i..end]);
        i = end;
    }

    out.trim().to_string()
}

/// A regex matching the lines a template stands for, so a cluster can be turned
/// into a filter rule.
///
/// The literal parts are escaped and the placeholders become patterns again. It
/// is not anchored, because the template has the leading timestamp taken off and
/// the rule runs against the whole line.
pub fn template_regex(template: &str) -> String {
    let mut out = String::with_capacity(template.len() * 2);
    let mut rest = template;
    while !rest.is_empty() {
        let found = ["<n>", "<id>", "<str>"]
            .iter()
            .filter_map(|token| rest.find(token).map(|at| (at, *token)))
            .min();
        match found {
            Some((at, token)) => {
                push_escaped(&mut out, &rest[..at]);
                out.push_str(match token {
                    "<n>" => r"[0-9][0-9.,]*",
                    "<id>" => r"[0-9a-fA-F][0-9a-fA-F-]*",
                    _ => r#"("[^"]*"|'[^']*')"#,
                });
                rest = &rest[at + token.len()..];
            }
            None => {
                push_escaped(&mut out, rest);
                break;
            }
        }
    }
    out
}

/// Copies text into a regex with every special character escaped.
fn push_escaped(out: &mut String, text: &str) {
    for c in text.chars() {
        if r"\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
}

/// Where the quoted string starting at `open` ends, one past its closing quote.
/// None when the quote is never closed, so an apostrophe in prose is left alone.
fn quoted_end(bytes: &[u8], open: usize) -> Option<usize> {
    let quote = bytes[open];
    let mut i = open + 1;
    while i < bytes.len() {
        match bytes[i] {
            // A backslash hides the next byte, so an escaped quote is not the end.
            b'\\' => i += 2,
            b if b == quote => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// End of a number: digits, with single dots or commas between digit runs, so
/// `1,024` and `3.14` each count as one value rather than three.
fn number_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len() {
        // A separator only stays in the number when a digit follows it, so the
        // full stop ending a sentence is not swallowed.
        let inside = bytes[i].is_ascii_digit()
            || (matches!(bytes[i], b'.' | b',')
                && bytes.get(i + 1).is_some_and(u8::is_ascii_digit));
        if !inside {
            break;
        }
        i += 1;
    }
    i
}

/// End of a run of characters that could make up an id: hex digits and dashes.
fn token_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len() && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'-') {
        i += 1;
    }
    i
}

/// The 8-4-4-4-12 shape, which is what a GUID looks like in a log.
fn is_uuid(word: &[u8]) -> bool {
    const GROUPS: [usize; 5] = [8, 4, 4, 4, 12];
    let mut parts = word.split(|b| *b == b'-');
    for width in GROUPS {
        match parts.next() {
            Some(part) if part.len() == width && part.iter().all(u8::is_ascii_hexdigit) => {}
            _ => return false,
        }
    }
    parts.next().is_none()
}

/// A long run of hex with at least one digit in it. The digit is what separates
/// a hash from an ordinary word, since `deadbeef` is hex but `facade` is a word.
fn is_hex_id(word: &[u8]) -> bool {
    word.len() >= HEX_ID_MIN
        && word.iter().all(u8::is_ascii_hexdigit)
        && word.iter().any(u8::is_ascii_digit)
}

/// Bytes in the UTF-8 character starting with this byte, so a multi-byte
/// character is copied whole rather than split down the middle.
fn utf8_width(first: u8) -> usize {
    match first {
        b if b < 0x80 => 1,
        b if b >> 5 == 0b110 => 2,
        b if b >> 4 == 0b1110 => 3,
        b if b >> 3 == 0b11110 => 4,
        // A stray continuation byte is not the start of anything. Take it on its
        // own rather than looping forever.
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::{template, Clusters};

    #[test]
    fn lines_differing_only_in_their_values_share_a_template() {
        let a = template("Connection to 10.1.2.3 timed out after 30000ms");
        let b = template("Connection to 10.1.2.9 timed out after 45000ms");
        assert_eq!(a, b);
        // Dots between digits stay inside the number, so an address is one
        // value rather than four.
        assert_eq!(a, "Connection to <n> timed out after <n>ms");
    }

    #[test]
    fn lines_saying_different_things_stay_apart() {
        let a = template("Connection to 10.1.2.3 timed out");
        let b = template("Connection to 10.1.2.3 refused");
        assert_ne!(a, b);
    }

    #[test]
    fn the_leading_timestamp_is_dropped() {
        let a = template("2026-01-31 09:12:44.512 INFO ready");
        let b = template("2026-02-01 22:41:03.001 INFO ready");
        assert_eq!(a, b);
        assert_eq!(a, "INFO ready");
    }

    #[test]
    fn a_uuid_becomes_one_placeholder() {
        let out = template("user 067e6162-3b6f-4ae2-a171-2470b63dff00 signed in");
        assert_eq!(out, "user <id> signed in");
    }

    #[test]
    fn a_long_hex_id_becomes_a_placeholder_but_a_word_does_not() {
        assert_eq!(template("hash a1b2c3d4e5f6a7b8 ok"), "hash <id> ok");
        // All letters, so it is a word even though every character is hex.
        assert_eq!(template("the facade held"), "the facade held");
    }

    #[test]
    fn a_quoted_string_becomes_one_placeholder() {
        let a = template(r#"rejected name="alice smith" reason=bad"#);
        let b = template(r#"rejected name="bob jones" reason=bad"#);
        assert_eq!(a, b);
        assert_eq!(a, "rejected name=<str> reason=bad");
    }

    #[test]
    fn an_escaped_quote_does_not_end_the_string() {
        assert_eq!(template(r#"said "a\"b" done"#), "said <str> done");
    }

    #[test]
    fn an_unclosed_quote_is_left_as_written() {
        assert_eq!(template("it's fine"), "it's fine");
    }

    #[test]
    fn a_decimal_or_grouped_number_is_one_value() {
        assert_eq!(template("took 3.14 seconds"), "took <n> seconds");
        assert_eq!(template("read 1,024 rows"), "read <n> rows");
    }

    #[test]
    fn a_very_long_line_is_cut_rather_than_kept_whole() {
        let line = format!("start {}", "word ".repeat(500));
        assert!(template(&line).chars().count() <= 200);
    }

    #[test]
    fn multibyte_characters_survive_intact() {
        assert_eq!(template("café ready"), "café ready");
        assert_eq!(template("値 42 ok"), "値 <n> ok");
    }

    #[test]
    fn counts_come_back_commonest_first() {
        let mut clusters = Clusters::new();
        clusters.add(0, "timeout after 1ms");
        clusters.add(1, "refused");
        clusters.add(2, "timeout after 2ms");
        clusters.add(3, "timeout after 3ms");

        let top = clusters.top(10);
        assert_eq!(top.len(), 2);
        assert_eq!(top[0].count, 3);
        assert_eq!(top[0].template, "timeout after <n>ms");
        assert_eq!(top[0].first_line, 0);
        assert_eq!(top[1].count, 1);
        assert_eq!(top[1].first_line, 1);
    }

    #[test]
    fn merging_two_blocks_adds_their_counts_and_keeps_the_earlier_line() {
        let mut first = Clusters::new();
        first.add(10, "ready");
        let mut second = Clusters::new();
        second.add(2, "ready");
        second.add(3, "stopped");

        first.merge(second);
        let top = first.top(10);
        assert_eq!(top[0].template, "ready");
        assert_eq!(top[0].count, 2);
        assert_eq!(top[0].first_line, 2);
        assert_eq!(first_of(&top, "stopped"), 3);
    }

    #[test]
    fn top_keeps_only_what_was_asked_for() {
        let mut clusters = Clusters::new();
        // Distinct words, since distinct numbers would all reduce to <n>.
        for (i, word) in ('a'..='t').enumerate() {
            clusters.add(i as u32, &format!("failed to open {word}"));
        }
        assert_eq!(clusters.distinct(), 20);
        assert_eq!(clusters.total(), 20);
        assert_eq!(clusters.top(5).len(), 5);
    }

    #[test]
    fn a_blank_line_is_not_a_cluster() {
        let mut clusters = Clusters::new();
        clusters.add(0, "   ");
        clusters.add(1, "");
        assert_eq!(clusters.distinct(), 0);
    }

    #[test]
    fn a_template_turns_back_into_a_regex_that_matches_its_lines() {
        let lines = [
            "2026-01-31 09:12:44.512 Connection to 10.1.2.3 timed out after 30000ms",
            "2026-02-01 22:41:03.001 Connection to 10.9.9.9 timed out after 45ms",
        ];
        let pattern = super::template_regex(&template(lines[0]));
        let re = regex::Regex::new(&pattern).expect("valid regex");
        for line in lines {
            assert!(re.is_match(line), "{pattern} did not match {line}");
        }
        assert!(!re.is_match("Connection to 10.1.2.3 refused"));
    }

    #[test]
    fn regex_special_characters_in_a_template_are_escaped() {
        let pattern = super::template_regex(&template("cost (a+b) went up 5%"));
        let re = regex::Regex::new(&pattern).expect("valid regex");
        assert!(re.is_match("cost (a+b) went up 7%"));
        assert!(!re.is_match("cost ab went up 7%"));
    }

    #[test]
    fn a_quoted_placeholder_matches_a_quoted_value() {
        let pattern = super::template_regex(&template(r#"user name="alice" ok"#));
        let re = regex::Regex::new(&pattern).expect("valid regex");
        assert!(re.is_match(r#"user name="bob jones" ok"#));
    }

    fn first_of(top: &[super::Cluster], template: &str) -> u32 {
        top.iter()
            .find(|c| c.template == template)
            .expect("template present")
            .first_line
    }
}
