//! Ordered filter rules: include, exclude, highlight.
//!
//! Rules run top to bottom. The first matching Include or Exclude rule decides
//! whether the line shows, and visibility evaluation stops there. Highlight
//! rules never change visibility and every one of them runs, so highlights keep
//! accumulating after the visibility question is answered.
//!
//! A case-sensitive literal goes through `memchr::memmem`, which beats a regex
//! for the common case. Everything else compiles to a regex over `&str`, so
//! every offset handed back is a char boundary.
//!
//! A rule can also look at one part of the line rather than the whole of it: a
//! severity, a logger, a thread, the message text, or a named field such as
//! `status`. A named field is read from a JSON member and from a `key=value`
//! token with the same name, so one rule covers both styles of log. Offsets
//! handed back for those rules are still positions in the whole line, because
//! the renderer paints over the original text.

use memchr::memmem::Finder;
use regex::{Regex, RegexBuilder};

use crate::parse::detect_level;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RuleAction {
    Include,
    Exclude,
    Highlight,
}

/// What part of a line a rule looks at.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Target {
    /// The whole line. This is what every existing rule does.
    #[default]
    Line,
    Level,
    Logger,
    Thread,
    Message,
    /// A named field. Matches a JSON key (`"status":500`) and a plain
    /// key=value token (`status=500`) with the same name, so one rule covers
    /// both styles of log.
    Field(String),
}

/// How the pattern is compared against the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Op {
    /// Substring, which is what every existing rule does.
    #[default]
    Contains,
    /// The whole target equals the pattern.
    Is,
    /// The whole target does not equal the pattern. A line that has no such
    /// field does not match, because a rule about `status` says nothing about a
    /// line without one. The other reading, where every such line matches, would
    /// make one rule about one field hide most of a file.
    IsNot,
    /// Regular expression.
    Matches,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Rule {
    pub name: String,
    pub pattern: String,
    pub is_regex: bool,
    pub case_sensitive: bool,
    pub action: RuleAction,
    /// RGB used by Highlight rules.
    pub colour: [u8; 3],
    /// A Highlight rule paints the whole row rather than just the match.
    pub whole_line: bool,
    pub enabled: bool,
    /// Defaulted so a config written before targets existed keeps its meaning.
    #[serde(default)]
    pub target: Target,
    #[serde(default)]
    pub op: Op,
}

impl Rule {
    /// An enabled rule with the default highlight colour, case blind, matching `pattern` by `op`.
    pub fn simple(action: RuleAction, target: Target, op: Op, pattern: &str) -> Self {
        Self {
            name: String::new(),
            pattern: pattern.to_string(),
            is_regex: op == Op::Matches,
            case_sensitive: false,
            action,
            colour: [255, 200, 0],
            whole_line: false,
            enabled: true,
            target,
            op,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RuleSet {
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Highlight {
    pub start: u32,
    pub end: u32,
    pub colour: [u8; 3],
    pub whole_line: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Decision {
    pub visible: bool,
    pub highlights: Vec<Highlight>,
}

#[derive(Debug)]
// A Finder inlines its prefilter tables, so it is large. It is built once per
// search and only ever used by reference, and boxing it would put an
// indirection in the per-match loop for nothing.
#[allow(clippy::large_enum_variant)]
enum Pattern {
    Literal(Finder<'static>),
    Regex(Regex),
}

impl Pattern {
    fn is_match(&self, line: &str) -> bool {
        match self {
            Pattern::Literal(finder) => finder.find(line.as_bytes()).is_some(),
            Pattern::Regex(re) => re.is_match(line),
        }
    }

    /// Calls `f` with the byte range of every match, in increasing order.
    fn for_each_range(&self, line: &str, mut f: impl FnMut(usize, usize)) {
        match self {
            Pattern::Literal(finder) => {
                let n = finder.needle().len();
                // A valid UTF-8 needle only ever lands on a char boundary.
                for off in finder.find_iter(line.as_bytes()) {
                    f(off, off + n);
                }
            }
            Pattern::Regex(re) => {
                for m in re.find_iter(line) {
                    if m.end() > m.start() {
                        f(m.start(), m.end());
                    }
                }
            }
        }
    }
}

/// How a compiled rule compares its pattern against the text it looks at.
#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
enum Compare {
    /// Contains and Matches both search inside the text.
    Search(Pattern),
    /// Is and IsNot compare the whole text, trimmed.
    Equals {
        pattern: String,
        case_sensitive: bool,
        negated: bool,
    },
}

#[derive(Debug)]
struct CompiledRule {
    target: Target,
    compare: Compare,
    action: RuleAction,
    colour: [u8; 3],
    whole_line: bool,
}

#[derive(Debug)]
pub struct CompiledRuleSet {
    rules: Vec<CompiledRule>,
    has_include: bool,
    has_visibility: bool,
    has_highlight: bool,
    has_fields: bool,
}

impl RuleSet {
    /// Compiles every enabled rule. Returns the first bad pattern as an error.
    pub fn compile(&self) -> Result<CompiledRuleSet, String> {
        let mut rules = Vec::new();
        for rule in &self.rules {
            // An empty pattern matches nothing, so it is dropped here. Keeping it
            // would turn an empty Include rule into a whitelist of nothing and
            // blank the view while the user is still typing.
            if !rule.enabled || rule.pattern.is_empty() {
                continue;
            }
            rules.push(CompiledRule {
                target: rule.target.clone(),
                compare: compile_compare(rule)?,
                action: rule.action,
                colour: rule.colour,
                whole_line: rule.whole_line,
            });
        }
        let has_include = rules.iter().any(|r| r.action == RuleAction::Include);
        let has_visibility = rules.iter().any(|r| r.action != RuleAction::Highlight);
        let has_highlight = rules.iter().any(|r| r.action == RuleAction::Highlight);
        let has_fields = rules.iter().any(|r| r.target != Target::Line);
        Ok(CompiledRuleSet {
            rules,
            has_include,
            has_visibility,
            has_highlight,
            has_fields,
        })
    }
}

/// `is_regex: true` and `Op::Matches` mean the same thing, so a config that only
/// set `is_regex` still compiles to a regex. An op the user picked wins, since
/// `Is` on a stored regex flag would otherwise be impossible to express.
fn effective_op(rule: &Rule) -> Op {
    if rule.op == Op::Contains && rule.is_regex {
        Op::Matches
    } else {
        rule.op
    }
}

fn compile_compare(rule: &Rule) -> Result<Compare, String> {
    let op = effective_op(rule);
    match op {
        Op::Is | Op::IsNot => Ok(Compare::Equals {
            pattern: rule.pattern.clone(),
            case_sensitive: rule.case_sensitive,
            negated: op == Op::IsNot,
        }),
        _ => compile_pattern(rule, op == Op::Matches).map(Compare::Search),
    }
}

fn compile_pattern(rule: &Rule, as_regex: bool) -> Result<Pattern, String> {
    if !as_regex && rule.case_sensitive {
        return Ok(Pattern::Literal(
            Finder::new(rule.pattern.as_bytes()).into_owned(),
        ));
    }
    let source = if as_regex {
        rule.pattern.clone()
    } else {
        regex::escape(&rule.pattern)
    };
    RegexBuilder::new(&source)
        .case_insensitive(!rule.case_sensitive)
        .multi_line(false)
        .build()
        .map(Pattern::Regex)
        .map_err(|e| format!("rule \"{}\": {e}", rule.name))
}

impl CompiledRule {
    fn is_match(&self, line: &str) -> bool {
        match &self.compare {
            Compare::Search(p) => match &self.target {
                // The whole line path never extracts anything, so it costs what
                // it always did.
                Target::Line => p.is_match(line),
                t => find_target(line, t).is_some_and(|f| p.is_match(f.text())),
            },
            // A rule about a field says nothing about a line that has no such
            // field, so IsNot stays quiet there instead of matching every line.
            Compare::Equals {
                pattern,
                case_sensitive,
                negated,
            } => find_target(line, &self.target)
                .is_some_and(|f| equals(f.text().trim(), pattern, *case_sensitive) != *negated),
        }
    }

    /// Calls `f` with the byte range of every match within the whole line.
    fn for_each_range(&self, line: &str, mut f: impl FnMut(usize, usize)) {
        match &self.compare {
            Compare::Search(p) => match &self.target {
                Target::Line => p.for_each_range(line, f),
                t => match find_target(line, t) {
                    Some(Found::At(off, text)) => {
                        p.for_each_range(text, |s, e| f(s + off, e + off))
                    }
                    // A severity is normalised, so it has no range of its own
                    // and the row carries the mark instead.
                    Some(Found::Value(text)) if p.is_match(text) => f(0, line.len()),
                    _ => {}
                },
            },
            Compare::Equals { .. } => {
                if !self.is_match(line) {
                    return;
                }
                match find_target(line, &self.target) {
                    Some(Found::At(off, text)) => {
                        let lead = text.len() - text.trim_start().len();
                        f(off + lead, off + lead + text.trim().len());
                    }
                    _ => f(0, line.len()),
                }
            }
        }
    }
}

impl CompiledRuleSet {
    pub fn decide(&self, line: &str) -> Decision {
        // With no Include rule the default is visible, otherwise a line has to
        // earn its place by matching one of them.
        let mut visible = !self.has_include;
        let mut decided = false;
        let mut spans: Vec<Highlight> = Vec::new();

        for rule in &self.rules {
            if rule.action == RuleAction::Highlight {
                if rule.whole_line {
                    if rule.is_match(line) {
                        push_span(&mut spans, 0, line.len(), rule.colour, true);
                    }
                } else {
                    rule.for_each_range(line, |s, e| {
                        push_span(&mut spans, s, e, rule.colour, false)
                    });
                }
            } else if !decided && rule.is_match(line) {
                visible = rule.action == RuleAction::Include;
                decided = true;
                if !self.has_highlight {
                    break;
                }
            }
        }

        Decision {
            visible,
            highlights: resolve_overlaps(spans),
        }
    }

    /// Whether the rules show this line, without working out any highlight
    /// spans. The filter scan reads every line in the file and needs only this
    /// answer, and resolving overlapping spans costs far more than the match.
    pub fn shows(&self, line: &str) -> bool {
        let mut visible = !self.has_include;
        for rule in &self.rules {
            if rule.action != RuleAction::Highlight && rule.is_match(line) {
                visible = rule.action == RuleAction::Include;
                break;
            }
        }
        visible
    }

    /// True when no enabled rule would change anything.
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// True when at least one enabled Include or Exclude rule exists.
    pub fn filters_visibility(&self) -> bool {
        self.has_visibility
    }

    /// True when at least one enabled rule looks at something other than the
    /// whole line. The caller uses this to skip field extraction entirely, which
    /// keeps whole-line filtering exactly as fast as it is today.
    pub fn needs_fields(&self) -> bool {
        self.has_fields
    }

    /// Every field name any enabled rule refers to, so a caller can offer them.
    /// Built in targets such as Level are not field names, so they are left out.
    pub fn field_names(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for rule in &self.rules {
            if let Target::Field(name) = &rule.target {
                if !out.iter().any(|seen| seen.eq_ignore_ascii_case(name)) {
                    out.push(name.clone());
                }
            }
        }
        out
    }
}

/// Most highlight spans kept for one line. Resolving overlaps costs more than
/// the square of this number, and a rule matching one common letter in a 64 KB
/// line produces thousands of spans nobody can read anyway.
const MAX_SPANS_PER_LINE: usize = 256;

fn push_span(
    out: &mut Vec<Highlight>,
    start: usize,
    end: usize,
    colour: [u8; 3],
    whole_line: bool,
) {
    if out.len() >= MAX_SPANS_PER_LINE {
        return;
    }
    let (Ok(start), Ok(end)) = (u32::try_from(start), u32::try_from(end)) else {
        return;
    };
    if end <= start {
        return;
    }
    out.push(Highlight {
        start,
        end,
        colour,
        whole_line,
    });
}

/// Trims candidates against the ones already kept, so an earlier rule owns any
/// region two rules both want. The result is sorted by start and non-overlapping.
fn resolve_overlaps(spans: Vec<Highlight>) -> Vec<Highlight> {
    if spans.len() < 2 {
        return spans;
    }
    let mut out: Vec<Highlight> = Vec::with_capacity(spans.len());
    let mut pieces: Vec<(u32, u32)> = Vec::new();

    for span in spans {
        // Sorted and non-overlapping, so the last entry carries the largest end.
        if out.last().is_none_or(|last| last.end <= span.start) {
            out.push(span);
            continue;
        }
        pieces.clear();
        let mut cur = span.start;
        for kept in out.iter() {
            if kept.start >= span.end {
                break;
            }
            if kept.end <= cur {
                continue;
            }
            if kept.start > cur {
                pieces.push((cur, kept.start));
            }
            cur = kept.end;
            if cur >= span.end {
                break;
            }
        }
        if cur < span.end {
            pieces.push((cur, span.end));
        }
        if pieces.is_empty() {
            continue;
        }
        for &(start, end) in &pieces {
            out.push(Highlight { start, end, ..span });
        }
        out.sort_unstable_by_key(|h| h.start);
    }
    out
}

// ------------------------------------------------------------------ extraction

/// The text a target takes, and where it sits in the line when it sits there.
#[derive(Debug, Clone, Copy)]
enum Found<'a> {
    At(usize, &'a str),
    /// A normalised value that is not a slice of the line.
    Value(&'static str),
}

impl<'a> Found<'a> {
    fn text(&self) -> &'a str {
        match *self {
            Found::At(_, text) => text,
            Found::Value(text) => text,
        }
    }
}

/// Keys that carry a logger name in a JSON or key=value log.
const LOGGER_KEYS: [&str; 4] = ["logger", "loggername", "logger_name", "module"];
/// Keys that carry a thread name or id.
const THREAD_KEYS: [&str; 4] = ["thread", "threadname", "thread_name", "tid"];
/// Keys that carry the human readable text. `message` also finds `@message`,
/// because `@` is not a word character.
const MESSAGE_KEYS: [&str; 3] = ["msg", "message", "text"];

/// The text a target takes in one line, or None when the line has no such
/// field. Public so the app can sample a file and offer the values a field
/// actually takes.
///
/// A named field comes back without the quotes around it and without
/// surrounding whitespace. A severity comes back normalised, so `err` and
/// `Error` both read as `ERROR`. `Target::Line` is the line exactly as given.
pub fn extract<'a>(line: &'a str, target: &Target) -> Option<&'a str> {
    find_target(line, target).map(|found| found.text())
}

fn find_target<'a>(line: &'a str, target: &Target) -> Option<Found<'a>> {
    match target {
        Target::Line => Some(Found::At(0, line)),
        // detect_level allocates nothing and already knows every spelling, so
        // the severity question is answered there rather than here.
        Target::Level => detect_level(line).map(|l| Found::Value(l.as_str())),
        Target::Field(name) => find_field(line, name),
        Target::Logger => named_or_structural(line, &LOGGER_KEYS, |s| s.logger),
        Target::Thread => named_or_structural(line, &THREAD_KEYS, |s| s.thread),
        Target::Message => named_or_structural(line, &MESSAGE_KEYS, |s| s.message),
    }
}

/// A named field wins over the layout, because a line that says `logger=X` has
/// already answered the question.
fn named_or_structural<'a>(
    line: &'a str,
    keys: &[&str],
    pick: impl Fn(&Structure) -> Option<(usize, usize)>,
) -> Option<Found<'a>> {
    for key in keys {
        if let Some(found) = find_field(line, key) {
            return Some(found);
        }
    }
    let (start, end) = pick(&scan_structure(line))?;
    slice_trimmed(line, start, end)
}

/// A slice of `line`, pulled onto char boundaries and trimmed. None when empty.
fn slice_trimmed(line: &str, start: usize, end: usize) -> Option<Found<'_>> {
    let mut s = start.min(line.len());
    let mut e = end.min(line.len());
    while s < line.len() && !line.is_char_boundary(s) {
        s += 1;
    }
    while e > s && !line.is_char_boundary(e) {
        e -= 1;
    }
    let raw = line.get(s..e)?;
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    Some(Found::At(s + (raw.len() - raw.trim_start().len()), text))
}

// -------------------------------------------------------------- byte helpers

#[inline]
fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

#[inline]
fn is_space(b: u8) -> bool {
    b == b' ' || b == b'\t' || b == b'\r' || b == b'\n'
}

#[inline]
fn skip_space(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && is_space(b[i]) {
        i += 1;
    }
    i
}

#[inline]
fn word_chars_end(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && is_word(b[i]) {
        i += 1;
    }
    i
}

/// End of the whitespace delimited token starting at `i`.
#[inline]
fn token_end(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && !is_space(b[i]) {
        i += 1;
    }
    i
}

// -------------------------------------------------------------- named fields

/// Value of `key`, written either as a JSON member (`"status":500`) or as a
/// plain token (`status=500`, `status: 500`). The key has to be a whole word,
/// so `status` never matches `httpStatus`. Matching on the key ignores case.
fn find_field<'a>(line: &'a str, key: &str) -> Option<Found<'a>> {
    let b = line.as_bytes();
    let k = key.as_bytes();
    if k.is_empty() {
        return None;
    }
    let mut i = 0;
    while i < b.len() {
        if !is_word(b[i]) || (i > 0 && is_word(b[i - 1])) {
            i += 1;
            continue;
        }
        let start = i;
        i = word_chars_end(b, i);
        if i - start != k.len() || !b[start..i].eq_ignore_ascii_case(k) {
            continue;
        }
        let mut j = i;
        // The closing quote of a JSON key sits between the key and the colon.
        if matches!(b.get(j), Some(b'"') | Some(0x27)) {
            j += 1;
        }
        j = skip_space(b, j);
        if !matches!(b.get(j), Some(b':') | Some(b'=')) {
            continue;
        }
        if let Some(found) = read_value(line, skip_space(b, j + 1)) {
            return Some(found);
        }
    }
    None
}

/// The value starting at `v`, without the quotes that wrap a string.
fn read_value(line: &str, v: usize) -> Option<Found<'_>> {
    let b = line.as_bytes();
    let first = *b.get(v)?;
    if first == b'"' || first == 0x27 {
        let mut e = v + 1;
        while e < b.len() && b[e] != first {
            e += if b[e] == 0x5C { 2 } else { 1 };
        }
        return slice_trimmed(line, v + 1, e.min(b.len()));
    }
    let mut e = v;
    while e < b.len() && !is_space(b[e]) && !matches!(b[e], b',' | b'}' | b']') {
        e += 1;
    }
    slice_trimmed(line, v, e)
}

// ----------------------------------------------------------------- structure

/// Where the logger, thread and message sit in a line, as byte ranges.
#[derive(Debug, Default)]
struct Structure {
    thread: Option<(usize, usize)>,
    logger: Option<(usize, usize)>,
    message: Option<(usize, usize)>,
}

/// `detect_level` never looks past this many bytes, and neither does this.
const PREFIX_SCAN_BYTES: usize = 200;
/// How far past the message start a `tag:` separator is still believable.
const TAG_SCAN_BYTES: usize = 96;

/// Works the logger, thread and message out of the layout alone.
///
/// A full `parse_line` allocates a token vector per line, and `decide` runs over
/// every line of a file that can hold tens of millions, so this walks the first
/// few tokens instead and stops as soon as the message starts. Nothing is
/// allocated. It reads the layouts the parser knows: a bracketed field is a
/// thread before the severity and a logger after it, a word before ` - ` is a
/// logger, and a `tag: ` in front of the text is a logger too. A JSON line is
/// read by key instead, so this returns nothing for one.
fn scan_structure(line: &str) -> Structure {
    let b = line.as_bytes();
    let mut st = Structure::default();
    let start = skip_space(b, 0);
    if start >= b.len() || b[start] == b'{' {
        return st;
    }
    let limit = b.len().min(PREFIX_SCAN_BYTES);
    let mut level_seen = false;
    let mut i = start;
    while i < limit {
        i = skip_space(b, i);
        if i >= limit {
            break;
        }
        if b[i] == b'[' {
            let Some(close) = memchr::memchr(b']', &b[i..]).map(|rel| i + rel) else {
                break;
            };
            if level_seen || st.thread.is_some() {
                st.logger.get_or_insert((i + 1, close));
            } else {
                st.thread = Some((i + 1, close));
            }
            i = close + 1;
            continue;
        }
        let e = token_end(b, i);
        // An all caps severity is recognised on its own, which is all that is
        // needed here: a lowercase one only appears in a field the keys cover.
        if !level_seen && line.get(i..e).and_then(detect_level).is_some() {
            level_seen = true;
            i = e;
            continue;
        }
        if looks_like_time(&b[i..e]) {
            i = e;
            continue;
        }
        let dash = skip_space(b, e);
        if b.get(dash) == Some(&b'-') && b.get(dash + 1).is_none_or(|c| is_space(*c)) {
            st.logger.get_or_insert((i, e));
            i = dash + 1;
            continue;
        }
        break;
    }

    let rest = skip_space(b, i);
    if rest >= b.len() {
        return st;
    }
    if st.logger.is_some() {
        st.message = Some((rest, b.len()));
        return st;
    }
    let hunt = b.len().min(rest + TAG_SCAN_BYTES);
    let Some(colon) = tag_colon(b, rest, hunt) else {
        st.message = Some((rest, b.len()));
        return st;
    };
    // `host app[pid]: text` and `Tag: text` put the logger right before the colon.
    let mut tag_end = colon;
    while tag_end > rest && is_space(b[tag_end - 1]) {
        tag_end -= 1;
    }
    let mut tag_start = tag_end;
    while tag_start > rest && !is_space(b[tag_start - 1]) {
        tag_start -= 1;
    }
    let mut name_end = tag_end;
    if tag_end > tag_start && b[tag_end - 1] == b']' {
        if let Some(rel) = b[tag_start..tag_end].iter().rposition(|c| *c == b'[') {
            st.thread.get_or_insert((tag_start + rel + 1, tag_end - 1));
            name_end = tag_start + rel;
        }
    }
    if name_end > tag_start {
        st.logger = Some((tag_start, name_end));
    }
    st.message = Some((skip_space(b, colon + 1), b.len()));
    st
}

/// A timestamp piece or a bare id, the tokens a line opens with.
fn looks_like_time(w: &[u8]) -> bool {
    !w.is_empty()
        && w.iter().all(|c| {
            c.is_ascii_digit()
                || matches!(
                    c,
                    b'-' | b':' | b'.' | b',' | b'+' | b'/' | b'T' | b'Z' | b't' | b'z'
                )
        })
}

/// First colon in `from..to` that ends a tag, so the one in a clock time is skipped.
fn tag_colon(b: &[u8], from: usize, to: usize) -> Option<usize> {
    let mut i = from;
    while i < to {
        let c = i + memchr::memchr(b':', &b[i..to])?;
        if b.get(c + 1).is_none_or(|n| is_space(*n)) {
            return Some(c);
        }
        i = c + 1;
    }
    None
}

/// Whole string equality. The insensitive form folds through `char::to_lowercase`,
/// which matches the Unicode folding the regex path already does and allocates nothing.
fn equals(a: &str, b: &str, case_sensitive: bool) -> bool {
    if case_sensitive {
        return a == b;
    }
    let mut x = a.chars().flat_map(char::to_lowercase);
    let mut y = b.chars().flat_map(char::to_lowercase);
    loop {
        match (x.next(), y.next()) {
            (None, None) => return true,
            (p, q) if p == q => {}
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: [u8; 3] = [255, 0, 0];
    const GREEN: [u8; 3] = [0, 255, 0];
    const BLUE: [u8; 3] = [0, 0, 255];

    fn rule(name: &str, pattern: &str, action: RuleAction) -> Rule {
        Rule {
            name: name.into(),
            pattern: pattern.into(),
            is_regex: false,
            case_sensitive: true,
            action,
            colour: RED,
            whole_line: false,
            enabled: true,
            target: Target::Line,
            op: Op::Contains,
        }
    }

    fn set(rules: Vec<Rule>) -> CompiledRuleSet {
        RuleSet { rules }.compile().expect("compiles")
    }

    #[test]
    fn shows_agrees_with_decide_visible() {
        // scan_visible reads only the visibility answer, so the fast path must
        // never disagree with the full one.
        let rules = set(vec![
            rule("errors", "ERROR", RuleAction::Include),
            rule("noise", "heartbeat", RuleAction::Exclude),
            rule("mark", "user", RuleAction::Highlight),
        ]);
        for line in [
            "ERROR user 7 failed",
            "INFO heartbeat",
            "INFO user 7 ok",
            "ERROR heartbeat user",
            "",
        ] {
            assert_eq!(rules.shows(line), rules.decide(line).visible, "{line:?}");
        }
    }

    #[test]
    fn highlight_spans_per_line_are_capped() {
        // Resolving overlaps costs more than the square of the span count, so a
        // rule matching one common letter in a long line used to freeze a frame
        // for seconds.
        let rules = set(vec![
            rule("e", "e", RuleAction::Highlight),
            rule("o", "o", RuleAction::Highlight),
        ]);
        let line = "the quick brown fox jumps over the lazy dog ".repeat(2000);
        let d = rules.decide(&line);
        assert!(
            d.highlights.len() <= MAX_SPANS_PER_LINE,
            "{} spans",
            d.highlights.len()
        );
        check(&line, &d);
    }

    /// Every decision has to hold these, whatever the rules were.
    fn check(line: &str, d: &Decision) {
        let mut prev_end = 0u32;
        for h in &d.highlights {
            assert!(h.end > h.start, "zero width span in {:?}", d.highlights);
            assert!(
                h.start >= prev_end,
                "unsorted or overlapping {:?}",
                d.highlights
            );
            assert!(
                line.is_char_boundary(h.start as usize),
                "bad start boundary"
            );
            assert!(line.is_char_boundary(h.end as usize), "bad end boundary");
            prev_end = h.end;
        }
    }

    fn decide(rs: &CompiledRuleSet, line: &str) -> Decision {
        let d = rs.decide(line);
        check(line, &d);
        d
    }

    #[test]
    fn first_matching_visibility_rule_wins() {
        let rs = set(vec![
            rule("keep", "ERROR", RuleAction::Include),
            rule("drop", "noisy", RuleAction::Exclude),
        ]);
        assert!(decide(&rs, "ERROR noisy thing").visible);

        let rs = set(vec![
            rule("drop", "noisy", RuleAction::Exclude),
            rule("keep", "ERROR", RuleAction::Include),
        ]);
        assert!(!decide(&rs, "ERROR noisy thing").visible);
    }

    #[test]
    fn include_rules_act_as_a_whitelist() {
        let rs = set(vec![rule("keep", "ERROR", RuleAction::Include)]);
        assert!(decide(&rs, "an ERROR happened").visible);
        assert!(!decide(&rs, "just a note").visible);
    }

    #[test]
    fn exclude_only_hides_matches_and_keeps_the_rest() {
        let rs = set(vec![rule("drop", "DEBUG", RuleAction::Exclude)]);
        assert!(!decide(&rs, "DEBUG chatter").visible);
        assert!(decide(&rs, "INFO ready").visible);
    }

    #[test]
    fn no_rules_means_everything_shows() {
        let rs = set(vec![]);
        assert!(rs.is_empty());
        assert!(!rs.filters_visibility());
        assert!(decide(&rs, "anything").visible);
    }

    #[test]
    fn disabled_rules_are_skipped_entirely() {
        let disabled = Rule {
            enabled: false,
            ..rule("keep", "ERROR", RuleAction::Include)
        };
        let rs = set(vec![disabled]);
        assert!(rs.is_empty());
        assert!(!rs.filters_visibility());
        assert!(decide(&rs, "just a note").visible);

        let disabled_highlight = Rule {
            enabled: false,
            ..rule("mark", "note", RuleAction::Highlight)
        };
        let rs = set(vec![
            rule("drop", "DEBUG", RuleAction::Exclude),
            disabled_highlight,
        ]);
        assert!(decide(&rs, "just a note").highlights.is_empty());
    }

    #[test]
    fn disabled_rule_does_not_break_the_order() {
        let rs = set(vec![
            Rule {
                enabled: false,
                ..rule("drop", "noisy", RuleAction::Exclude)
            },
            rule("keep", "ERROR", RuleAction::Include),
        ]);
        assert!(decide(&rs, "ERROR noisy thing").visible);
    }

    #[test]
    fn invalid_regex_returns_the_rule_name() {
        let bad = Rule {
            is_regex: true,
            ..rule("broken", "ERROR(", RuleAction::Include)
        };
        let err = RuleSet { rules: vec![bad] }.compile().unwrap_err();
        assert!(err.contains("broken"), "{err}");
    }

    #[test]
    fn a_disabled_bad_regex_does_not_fail_the_compile() {
        let bad = Rule {
            is_regex: true,
            enabled: false,
            ..rule("broken", "ERROR(", RuleAction::Include)
        };
        assert!(RuleSet { rules: vec![bad] }.compile().is_ok());
    }

    #[test]
    fn empty_patterns_match_nothing_and_highlight_nothing() {
        let rs = set(vec![
            rule("blank", "", RuleAction::Include),
            rule("blank mark", "", RuleAction::Highlight),
        ]);
        assert!(rs.is_empty());
        let d = decide(&rs, "anything at all");
        assert!(d.visible);
        assert!(d.highlights.is_empty());
    }

    #[test]
    fn zero_width_regex_matches_produce_no_highlights() {
        let rs = set(vec![Rule {
            is_regex: true,
            ..rule("mark", "x*", RuleAction::Highlight)
        }]);
        assert!(decide(&rs, "abc").highlights.is_empty());
    }

    #[test]
    fn literal_patterns_are_not_treated_as_regex() {
        let rs = set(vec![rule("keep", "a.c", RuleAction::Include)]);
        assert!(decide(&rs, "xxa.cxx").visible);
        assert!(!decide(&rs, "xxabcxx").visible);
    }

    #[test]
    fn regex_patterns_match() {
        let rs = set(vec![Rule {
            is_regex: true,
            ..rule("keep", "^\\d{3} ERROR", RuleAction::Include)
        }]);
        assert!(decide(&rs, "404 ERROR not found").visible);
        assert!(!decide(&rs, "ERROR 404 not found").visible);
    }

    #[test]
    fn case_sensitive_literal_only_matches_the_same_case() {
        let rs = set(vec![rule("keep", "Error", RuleAction::Include)]);
        assert!(decide(&rs, "an Error here").visible);
        assert!(!decide(&rs, "an ERROR here").visible);
    }

    #[test]
    fn case_insensitive_literal_matches_any_case() {
        let rs = set(vec![Rule {
            case_sensitive: false,
            ..rule("keep", "error", RuleAction::Include)
        }]);
        assert!(decide(&rs, "an ERROR here").visible);
        assert!(decide(&rs, "an Error here").visible);
        assert!(!decide(&rs, "all fine").visible);
    }

    #[test]
    fn case_insensitive_literal_still_escapes_the_pattern() {
        let rs = set(vec![Rule {
            case_sensitive: false,
            ..rule("keep", "a.c", RuleAction::Include)
        }]);
        assert!(decide(&rs, "xxA.Cxx").visible);
        assert!(!decide(&rs, "xxabcxx").visible);
    }

    #[test]
    fn case_sensitivity_applies_to_regex_too() {
        let sensitive = set(vec![Rule {
            is_regex: true,
            ..rule("keep", "err(or)?", RuleAction::Include)
        }]);
        assert!(!decide(&sensitive, "ERR").visible);

        let insensitive = set(vec![Rule {
            is_regex: true,
            case_sensitive: false,
            ..rule("keep", "err(or)?", RuleAction::Include)
        }]);
        assert!(decide(&insensitive, "ERR").visible);
    }

    #[test]
    fn highlights_accumulate_across_rules_and_matches() {
        let rs = set(vec![
            Rule {
                colour: RED,
                ..rule("a", "cat", RuleAction::Highlight)
            },
            Rule {
                colour: GREEN,
                ..rule("b", "dog", RuleAction::Highlight)
            },
        ]);
        let line = "cat dog cat";
        let d = decide(&rs, line);
        assert_eq!(d.highlights.len(), 3);
        assert_eq!(d.highlights[0].colour, RED);
        assert_eq!(d.highlights[1].colour, GREEN);
        assert_eq!(d.highlights[2].colour, RED);
        assert_eq!((d.highlights[1].start, d.highlights[1].end), (4, 7));
        assert_eq!(&line[4..7], "dog");
    }

    #[test]
    fn highlights_never_change_visibility() {
        let rs = set(vec![rule("mark", "cat", RuleAction::Highlight)]);
        assert!(!rs.filters_visibility());
        assert!(!rs.is_empty());
        assert!(decide(&rs, "no cat here").visible);
        assert!(decide(&rs, "nothing here").visible);
    }

    #[test]
    fn highlights_still_run_on_a_hidden_line() {
        let rs = set(vec![
            rule("drop", "DEBUG", RuleAction::Exclude),
            rule("mark", "cat", RuleAction::Highlight),
        ]);
        let d = decide(&rs, "DEBUG cat");
        assert!(!d.visible);
        assert_eq!(d.highlights.len(), 1);
    }

    #[test]
    fn an_earlier_rule_owns_the_overlapping_region() {
        let rs = set(vec![
            Rule {
                colour: RED,
                ..rule("first", "error", RuleAction::Highlight)
            },
            Rule {
                colour: GREEN,
                ..rule("second", "rror log", RuleAction::Highlight)
            },
        ]);
        let line = "an error log";
        let d = decide(&rs, line);
        assert_eq!(
            d.highlights,
            vec![
                Highlight {
                    start: 3,
                    end: 8,
                    colour: RED,
                    whole_line: false
                },
                Highlight {
                    start: 8,
                    end: 12,
                    colour: GREEN,
                    whole_line: false
                },
            ]
        );
        assert_eq!(&line[3..8], "error");
        assert_eq!(&line[8..12], " log");
    }

    #[test]
    fn a_fully_covered_later_match_is_dropped() {
        let rs = set(vec![
            Rule {
                colour: RED,
                ..rule("wide", "abcdef", RuleAction::Highlight)
            },
            Rule {
                colour: GREEN,
                ..rule("inner", "cd", RuleAction::Highlight)
            },
        ]);
        let d = decide(&rs, "abcdef");
        assert_eq!(d.highlights.len(), 1);
        assert_eq!(d.highlights[0].colour, RED);
    }

    #[test]
    fn a_later_match_keeps_the_parts_nobody_claimed() {
        let rs = set(vec![
            Rule {
                colour: RED,
                ..rule("middle", "cd", RuleAction::Highlight)
            },
            Rule {
                colour: GREEN,
                ..rule("wide", "abcdef", RuleAction::Highlight)
            },
        ]);
        let d = decide(&rs, "abcdef");
        assert_eq!(
            d.highlights,
            vec![
                Highlight {
                    start: 0,
                    end: 2,
                    colour: GREEN,
                    whole_line: false
                },
                Highlight {
                    start: 2,
                    end: 4,
                    colour: RED,
                    whole_line: false
                },
                Highlight {
                    start: 4,
                    end: 6,
                    colour: GREEN,
                    whole_line: false
                },
            ]
        );
    }

    #[test]
    fn whole_line_highlight_covers_the_row() {
        let rs = set(vec![Rule {
            whole_line: true,
            colour: BLUE,
            ..rule("row", "cat", RuleAction::Highlight)
        }]);
        let line = "a cat sat";
        let d = decide(&rs, line);
        assert_eq!(
            d.highlights,
            vec![Highlight {
                start: 0,
                end: line.len() as u32,
                colour: BLUE,
                whole_line: true,
            }]
        );
        assert!(decide(&rs, "no match").highlights.is_empty());
    }

    #[test]
    fn a_whole_line_highlight_yields_to_an_earlier_rule() {
        let rs = set(vec![
            Rule {
                colour: RED,
                ..rule("word", "cat", RuleAction::Highlight)
            },
            Rule {
                whole_line: true,
                colour: BLUE,
                ..rule("row", "cat", RuleAction::Highlight)
            },
        ]);
        let line = "a cat sat";
        let d = decide(&rs, line);
        assert_eq!(d.highlights.len(), 3);
        assert_eq!(d.highlights[0].colour, BLUE);
        assert!(d.highlights[0].whole_line);
        assert_eq!(d.highlights[1].colour, RED);
        assert!(!d.highlights[1].whole_line);
        assert_eq!(d.highlights[2].end, line.len() as u32);
    }

    #[test]
    fn multi_byte_lines_give_char_boundaries() {
        let line = "αβγ ERROR δεζ 日本語";
        let rs = set(vec![
            rule("mark", "ERROR", RuleAction::Highlight),
            Rule {
                colour: GREEN,
                ..rule("jp", "日本語", RuleAction::Highlight)
            },
        ]);
        let d = decide(&rs, line);
        assert_eq!(d.highlights.len(), 2);
        let first = d.highlights[0];
        assert_eq!(&line[first.start as usize..first.end as usize], "ERROR");
        let second = d.highlights[1];
        assert_eq!(&line[second.start as usize..second.end as usize], "日本語");
    }

    #[test]
    fn multi_byte_case_folding_works_both_ways() {
        let rs = set(vec![Rule {
            case_sensitive: false,
            ..rule("keep", "über", RuleAction::Include)
        }]);
        assert!(decide(&rs, "ÜBER alles").visible);
        assert!(decide(&rs, "über alles").visible);

        let sensitive = set(vec![rule("keep", "über", RuleAction::Include)]);
        assert!(!decide(&sensitive, "ÜBER alles").visible);
    }

    #[test]
    fn odd_lines_never_panic() {
        let rs = set(vec![
            Rule {
                is_regex: true,
                ..rule("row", "^", RuleAction::Highlight)
            },
            Rule {
                is_regex: true,
                whole_line: true,
                ..rule("all", ".*", RuleAction::Highlight)
            },
            rule("drop", "x", RuleAction::Exclude),
        ]);
        for line in ["", " ", "\u{0}", "日", "x", "🙂🙂"] {
            let _ = decide(&rs, line);
        }
    }

    #[test]
    fn filters_visibility_reports_include_and_exclude_rules() {
        let include = set(vec![rule("keep", "a", RuleAction::Include)]);
        assert!(include.filters_visibility());
        let exclude = set(vec![rule("drop", "a", RuleAction::Exclude)]);
        assert!(exclude.filters_visibility());
        let highlight = set(vec![rule("mark", "a", RuleAction::Highlight)]);
        assert!(!highlight.filters_visibility());
    }

    #[test]
    fn a_rule_set_round_trips_through_serde() {
        let original = RuleSet {
            rules: vec![
                Rule {
                    is_regex: true,
                    case_sensitive: false,
                    colour: [12, 34, 56],
                    whole_line: true,
                    ..rule("keep", "^\\d+", RuleAction::Include)
                },
                rule("drop", "DEBUG", RuleAction::Exclude),
                rule("mark", "cat", RuleAction::Highlight),
            ],
        };
        let json = serde_json::to_string(&original).expect("serialises");
        let back: RuleSet = serde_json::from_str(&json).expect("deserialises");
        assert_eq!(original, back);
    }

    // ------------------------------------------------------- targets and ops

    const CARDAX: &str =
        "2026-01-01 00:00:00.001 [Worker-17] FATAL Cardax.Data.MigrationRunner - could not migrate status=500";
    const ISO: &str = "2024-03-05T09:12:44.512Z ERROR [api] request failed status=500";
    const JSON: &str = r#"{"ts":"2026-01-01T00:00:00.057Z","level":"debug","logger":"Cardax.Web","thread":"w-3","msg":"request done","status":500}"#;
    const SYSLOG: &str = "Mar  5 09:12:44 hostname sshd[1234]: Accepted password for root";
    const LOGCAT: &str = "03-05 09:12:44.512  1234  5678 W ActivityManager: Slow operation";
    const PYTHON: &str = "2024-03-05 09:12:44,512 - myapp.module - WARNING - disk nearly full";

    fn targeted(pattern: &str, target: Target, op: Op, action: RuleAction) -> Rule {
        Rule {
            target,
            op,
            ..rule("t", pattern, action)
        }
    }

    /// True when a single Include rule with this target and op keeps the line.
    fn hit(line: &str, target: &Target, op: Op, pattern: &str) -> bool {
        let rs = set(vec![targeted(
            pattern,
            target.clone(),
            op,
            RuleAction::Include,
        )]);
        decide(&rs, line).visible
    }

    fn field(name: &str) -> Target {
        Target::Field(name.into())
    }

    #[test]
    fn extract_reads_the_level_normalised() {
        assert_eq!(extract(CARDAX, &Target::Level), Some("FATAL"));
        assert_eq!(extract(ISO, &Target::Level), Some("ERROR"));
        assert_eq!(extract(JSON, &Target::Level), Some("DEBUG"));
        assert_eq!(extract(PYTHON, &Target::Level), Some("WARN"));
        assert_eq!(extract("nothing structured here", &Target::Level), None);
    }

    #[test]
    fn extract_reads_the_logger_from_every_layout() {
        assert_eq!(
            extract(CARDAX, &Target::Logger),
            Some("Cardax.Data.MigrationRunner")
        );
        assert_eq!(extract(ISO, &Target::Logger), Some("api"));
        assert_eq!(extract(JSON, &Target::Logger), Some("Cardax.Web"));
        assert_eq!(extract(SYSLOG, &Target::Logger), Some("sshd"));
        assert_eq!(extract(LOGCAT, &Target::Logger), Some("ActivityManager"));
        assert_eq!(extract(PYTHON, &Target::Logger), Some("myapp.module"));
    }

    #[test]
    fn extract_reads_the_thread() {
        assert_eq!(extract(CARDAX, &Target::Thread), Some("Worker-17"));
        assert_eq!(extract(JSON, &Target::Thread), Some("w-3"));
        assert_eq!(extract(SYSLOG, &Target::Thread), Some("1234"));
        assert_eq!(extract(ISO, &Target::Thread), None);
        assert_eq!(extract(PYTHON, &Target::Thread), None);
    }

    #[test]
    fn extract_reads_the_message() {
        assert_eq!(
            extract(CARDAX, &Target::Message),
            Some("could not migrate status=500")
        );
        assert_eq!(extract(JSON, &Target::Message), Some("request done"));
        assert_eq!(
            extract(SYSLOG, &Target::Message),
            Some("Accepted password for root")
        );
        assert_eq!(extract(LOGCAT, &Target::Message), Some("Slow operation"));
        assert_eq!(extract(PYTHON, &Target::Message), Some("disk nearly full"));
        assert_eq!(
            extract("plain text line", &Target::Message),
            Some("plain text line")
        );
    }

    #[test]
    fn extract_reads_a_json_field_in_every_written_form() {
        let status = field("status");
        assert_eq!(extract(r#"{"status":500}"#, &status), Some("500"));
        assert_eq!(extract(r#"{"status": "500"}"#, &status), Some("500"));
        assert_eq!(extract(r#"{"status" : null}"#, &status), Some("null"));
        assert_eq!(
            extract(r#"{"a":1,"status":"not found","b":2}"#, &status),
            Some("not found")
        );
        assert_eq!(extract(JSON, &status), Some("500"));
    }

    #[test]
    fn extract_reads_a_plain_field_in_every_written_form() {
        let status = field("status");
        assert_eq!(extract("done status=500 ok", &status), Some("500"));
        assert_eq!(extract("done status = 500 ok", &status), Some("500"));
        assert_eq!(extract("done status:500 ok", &status), Some("500"));
        assert_eq!(extract("done status: 500", &status), Some("500"));
        assert_eq!(
            extract(r#"done status="not found" ok"#, &status),
            Some("not found")
        );
        assert_eq!(extract(CARDAX, &status), Some("500"));
    }

    #[test]
    fn a_field_name_matches_only_a_whole_word() {
        let status = field("status");
        assert_eq!(extract("httpStatus=500", &status), None);
        assert_eq!(extract(r#"{"httpStatus":500}"#, &status), None);
        assert_eq!(extract("http_status=500", &status), None);
        assert_eq!(extract("statuses=500", &status), None);
        // The name itself is matched without regard to case.
        assert_eq!(extract("STATUS=500", &status), Some("500"));
        assert_eq!(extract("Status=500", &field("STATUS")), Some("500"));
    }

    #[test]
    fn extract_returns_none_when_there_is_nothing_to_read() {
        assert_eq!(extract("", &field("status")), None);
        assert_eq!(extract("", &Target::Level), None);
        assert_eq!(extract("", &Target::Logger), None);
        assert_eq!(extract("no fields at all", &field("status")), None);
        // An empty value is the same as no value.
        assert_eq!(extract("done status=", &field("status")), None);
        assert_eq!(extract("done status=  ", &field("status")), None);
        assert_eq!(extract("status", &field("status")), None);
        // Whitespace after the separator belongs to the value, which is what
        // lets `status = 500` work, so the next token is read as the value.
        assert_eq!(extract("status= next", &field("status")), Some("next"));
        assert_eq!(extract(r#"{"status":""}"#, &field("status")), None);
        // The whole line target always has something to give.
        assert_eq!(extract("", &Target::Line), Some(""));
        assert_eq!(extract(CARDAX, &Target::Line), Some(CARDAX));
    }

    #[test]
    fn every_op_works_against_every_target() {
        let cases: [(Target, &str); 6] = [
            (Target::Line, CARDAX),
            (Target::Level, "FATAL"),
            (Target::Logger, "Cardax.Data.MigrationRunner"),
            (Target::Thread, "Worker-17"),
            (Target::Message, "could not migrate status=500"),
            (field("status"), "500"),
        ];
        for (target, whole) in cases {
            assert_eq!(extract(CARDAX, &target), Some(whole), "target {target:?}");
            let part = &whole[1..whole.len() - 1];

            assert!(hit(CARDAX, &target, Op::Contains, part), "{target:?}");
            assert!(!hit(CARDAX, &target, Op::Contains, "zzz"), "{target:?}");

            assert!(hit(CARDAX, &target, Op::Is, whole), "{target:?}");
            assert!(!hit(CARDAX, &target, Op::Is, part), "{target:?}");

            assert!(!hit(CARDAX, &target, Op::IsNot, whole), "{target:?}");
            assert!(hit(CARDAX, &target, Op::IsNot, part), "{target:?}");

            let anchored = format!("^{}$", regex::escape(whole));
            assert!(hit(CARDAX, &target, Op::Matches, &anchored), "{target:?}");
            assert!(!hit(CARDAX, &target, Op::Matches, "^zzz$"), "{target:?}");
        }
    }

    #[test]
    fn is_compares_the_whole_field_not_a_prefix() {
        assert!(hit("status=500", &field("status"), Op::Is, "500"));
        assert!(!hit("status=5000", &field("status"), Op::Is, "500"));
        assert!(!hit("status=500x", &field("status"), Op::Is, "500"));
        // Level is ERROR must not match ERRORLOG.
        assert!(hit(
            "2024-01-01 ERROR boom",
            &Target::Level,
            Op::Is,
            "ERROR"
        ));
        assert!(!hit(
            "2024-01-01 ERRORLOG boom",
            &Target::Level,
            Op::Is,
            "ERROR"
        ));
    }

    #[test]
    fn is_ignores_whitespace_and_quotes_around_the_value() {
        assert!(hit(r#"{"status": "500"}"#, &field("status"), Op::Is, "500"));
        assert!(hit("status =  500 ", &field("status"), Op::Is, "500"));
        assert!(hit("  padded line  ", &Target::Line, Op::Is, "padded line"));
    }

    #[test]
    fn is_not_says_nothing_about_a_line_without_the_field() {
        let status = field("status");
        assert!(hit("status=404", &status, Op::IsNot, "500"));
        assert!(!hit("status=500", &status, Op::IsNot, "500"));
        // No status at all, so a rule about status has no opinion.
        assert!(!hit("nothing to see here", &status, Op::IsNot, "500"));
        assert!(!hit(
            "nothing to see here",
            &Target::Level,
            Op::IsNot,
            "INFO"
        ));
        // An Exclude rule reads the same way: the line is left alone.
        let rs = set(vec![targeted(
            "500",
            status,
            Op::IsNot,
            RuleAction::Exclude,
        )]);
        assert!(decide(&rs, "nothing to see here").visible);
        assert!(!decide(&rs, "status=404").visible);
    }

    #[test]
    fn is_folds_case_when_the_rule_asks_for_it() {
        let insensitive = set(vec![Rule {
            case_sensitive: false,
            ..targeted("error", Target::Level, Op::Is, RuleAction::Include)
        }]);
        assert!(decide(&insensitive, "2024-01-01 ERROR boom").visible);
        let sensitive = set(vec![targeted(
            "error",
            Target::Level,
            Op::Is,
            RuleAction::Include,
        )]);
        assert!(!decide(&sensitive, "2024-01-01 ERROR boom").visible);

        let folded = set(vec![Rule {
            case_sensitive: false,
            ..targeted("über", field("user"), Op::Is, RuleAction::Include)
        }]);
        assert!(decide(&folded, "saved user=ÜBER ok=1").visible);
    }

    #[test]
    fn a_field_highlight_lands_on_the_field_inside_the_whole_line() {
        let line = "2026-01-01 00:00:00.001 [Worker-17] INFO  Cardax.Web - handled request status=404 ms=12";
        let rs = set(vec![targeted(
            "404",
            field("status"),
            Op::Contains,
            RuleAction::Highlight,
        )]);
        let d = decide(&rs, line);
        assert_eq!(d.highlights.len(), 1);
        let h = d.highlights[0];
        assert_eq!(h.start as usize, line.find("404").expect("present"));
        assert_eq!(&line[h.start as usize..h.end as usize], "404");
    }

    #[test]
    fn an_is_highlight_covers_the_whole_field_inside_the_line() {
        let line = "2026-01-01 00:00:00.001 INFO  Cardax.Web - handled request status=404 ms=12";
        let rs = set(vec![targeted(
            "404",
            field("status"),
            Op::Is,
            RuleAction::Highlight,
        )]);
        let d = decide(&rs, line);
        assert_eq!(d.highlights.len(), 1);
        let h = d.highlights[0];
        assert_eq!(&line[h.start as usize..h.end as usize], "404");
        assert_eq!(h.start as usize, line.find("404").expect("present"));
    }

    #[test]
    fn a_message_highlight_skips_the_prefix() {
        let rs = set(vec![targeted(
            "migrate",
            Target::Message,
            Op::Contains,
            RuleAction::Highlight,
        )]);
        let d = decide(&rs, CARDAX);
        assert_eq!(d.highlights.len(), 1);
        let h = d.highlights[0];
        assert_eq!(&CARDAX[h.start as usize..h.end as usize], "migrate");
        assert!(h.start as usize > CARDAX.find("Cardax.Data").expect("present"));
    }

    #[test]
    fn a_level_highlight_covers_the_row() {
        // A severity is normalised, so there is no range in the line to paint.
        let rs = set(vec![targeted(
            "FATAL",
            Target::Level,
            Op::Is,
            RuleAction::Highlight,
        )]);
        let d = decide(&rs, CARDAX);
        assert_eq!(d.highlights.len(), 1);
        assert_eq!(
            (d.highlights[0].start, d.highlights[0].end),
            (0, CARDAX.len() as u32)
        );
        assert!(decide(&rs, "2024-01-01 INFO fine").highlights.is_empty());
    }

    #[test]
    fn multi_byte_field_values_keep_char_boundaries() {
        let line = "2026-01-01 00:00:00.001 INFO  Cardax.Web - saved user=日本語さん ok=1";
        assert_eq!(extract(line, &field("user")), Some("日本語さん"));
        let rs = set(vec![targeted(
            "日本",
            field("user"),
            Op::Contains,
            RuleAction::Highlight,
        )]);
        let d = decide(&rs, line);
        assert_eq!(d.highlights.len(), 1);
        let h = d.highlights[0];
        assert_eq!(&line[h.start as usize..h.end as usize], "日本");
        assert_eq!(h.start as usize, line.find("日本").expect("present"));
        assert!(hit(line, &field("user"), Op::Is, "日本語さん"));
    }

    #[test]
    fn a_field_rule_on_a_line_without_the_field_never_highlights() {
        let rs = set(vec![targeted(
            "500",
            field("status"),
            Op::Contains,
            RuleAction::Highlight,
        )]);
        assert!(decide(&rs, "nothing here").highlights.is_empty());
        assert!(decide(&rs, "").highlights.is_empty());
    }

    #[test]
    fn a_whole_line_highlight_still_works_on_a_field_rule() {
        let rs = set(vec![Rule {
            whole_line: true,
            colour: BLUE,
            ..targeted("500", field("status"), Op::Is, RuleAction::Highlight)
        }]);
        let d = decide(&rs, CARDAX);
        assert_eq!(d.highlights.len(), 1);
        assert!(d.highlights[0].whole_line);
        assert_eq!(d.highlights[0].end, CARDAX.len() as u32);
    }

    #[test]
    fn matches_and_is_regex_mean_the_same_thing() {
        let by_op = set(vec![targeted(
            "^\\d{3}$",
            field("status"),
            Op::Matches,
            RuleAction::Include,
        )]);
        let by_flag = set(vec![Rule {
            is_regex: true,
            target: field("status"),
            ..rule("t", "^\\d{3}$", RuleAction::Include)
        }]);
        for rs in [&by_op, &by_flag] {
            assert!(decide(rs, "status=500").visible);
            assert!(!decide(rs, "status=5000").visible);
        }
        // A bad regex still fails to compile when only the flag is set.
        let bad = Rule {
            is_regex: true,
            target: field("status"),
            ..rule("broken", "ERROR(", RuleAction::Include)
        };
        assert!(RuleSet { rules: vec![bad] }.compile().is_err());
    }

    #[test]
    fn needs_fields_is_false_until_a_rule_looks_past_the_line() {
        let plain = set(vec![
            rule("keep", "ERROR", RuleAction::Include),
            rule("mark", "cat", RuleAction::Highlight),
        ]);
        assert!(!plain.needs_fields());
        assert!(!set(vec![]).needs_fields());

        let level = set(vec![targeted(
            "ERROR",
            Target::Level,
            Op::Is,
            RuleAction::Include,
        )]);
        assert!(level.needs_fields());
        let named = set(vec![targeted(
            "500",
            field("status"),
            Op::Is,
            RuleAction::Include,
        )]);
        assert!(named.needs_fields());
        // A disabled field rule does not count.
        let disabled = set(vec![Rule {
            enabled: false,
            ..targeted("500", field("status"), Op::Is, RuleAction::Include)
        }]);
        assert!(!disabled.needs_fields());
    }

    #[test]
    fn field_names_lists_every_named_field_once() {
        let rs = set(vec![
            targeted("500", field("status"), Op::Is, RuleAction::Include),
            targeted("x", field("userId"), Op::Contains, RuleAction::Highlight),
            targeted("404", field("STATUS"), Op::Is, RuleAction::Exclude),
            targeted("ERROR", Target::Level, Op::Is, RuleAction::Include),
            rule("plain", "cat", RuleAction::Highlight),
        ]);
        assert_eq!(rs.field_names(), vec!["status", "userId"]);
        assert!(set(vec![rule("plain", "cat", RuleAction::Highlight)])
            .field_names()
            .is_empty());
    }

    #[test]
    fn targets_and_ops_round_trip_through_serde() {
        let original = RuleSet {
            rules: vec![
                targeted("500", field("status"), Op::Is, RuleAction::Include),
                targeted("DEBUG", Target::Level, Op::IsNot, RuleAction::Exclude),
                targeted(
                    "^a.*z$",
                    Target::Message,
                    Op::Matches,
                    RuleAction::Highlight,
                ),
                targeted("x", Target::Thread, Op::Contains, RuleAction::Highlight),
            ],
        };
        let json = serde_json::to_string(&original).expect("serialises");
        let back: RuleSet = serde_json::from_str(&json).expect("deserialises");
        assert_eq!(original, back);
    }

    #[test]
    fn a_config_written_before_targets_existed_still_loads_and_behaves() {
        let json = r#"{"rules":[
            {"name":"keep","pattern":"ERROR","is_regex":false,"case_sensitive":true,
             "action":"Include","colour":[255,0,0],"whole_line":false,"enabled":true},
            {"name":"mark","pattern":"cat","is_regex":false,"case_sensitive":true,
             "action":"Highlight","colour":[0,255,0],"whole_line":false,"enabled":true}
        ]}"#;
        let loaded: RuleSet = serde_json::from_str(json).expect("deserialises");
        assert_eq!(loaded.rules[0].target, Target::Line);
        assert_eq!(loaded.rules[0].op, Op::Contains);

        let rs = loaded.compile().expect("compiles");
        assert!(!rs.needs_fields());
        assert!(rs.field_names().is_empty());
        assert!(decide(&rs, "an ERROR with a cat").visible);
        assert!(!decide(&rs, "just a note").visible);
        let d = decide(&rs, "an ERROR with a cat");
        assert_eq!(d.highlights.len(), 1);
        assert_eq!(
            &"an ERROR with a cat"[d.highlights[0].start as usize..d.highlights[0].end as usize],
            "cat"
        );
    }

    #[test]
    fn targeted_rules_keep_the_ordering_semantics() {
        let rs = set(vec![
            targeted("500", field("status"), Op::Is, RuleAction::Include),
            targeted("FATAL", Target::Level, Op::Is, RuleAction::Exclude),
        ]);
        // The Include rule matches first, so the Exclude never runs.
        assert!(decide(&rs, CARDAX).visible);

        let flipped = set(vec![
            targeted("FATAL", Target::Level, Op::Is, RuleAction::Exclude),
            targeted("500", field("status"), Op::Is, RuleAction::Include),
        ]);
        assert!(!decide(&flipped, CARDAX).visible);
    }

    #[test]
    fn odd_lines_never_panic_with_targeted_rules() {
        let targets = [
            Target::Line,
            Target::Level,
            Target::Logger,
            Target::Thread,
            Target::Message,
            field("status"),
            field("日本語"),
        ];
        let lines = [
            "",
            " ",
            "{",
            "{\"status\":",
            "{\"status\":\"",
            "status=",
            "status==",
            "[[[[[",
            "]]]]]",
            ": : :",
            " - - - ",
            "日本語",
            "🙂 status=🙂 🙂",
            "\u{0}\u{1}",
            &"x".repeat(5_000),
            &"[".repeat(300),
            &format!("{} status=500", " ".repeat(400)),
        ];
        for target in &targets {
            for op in [Op::Contains, Op::Is, Op::IsNot, Op::Matches] {
                let rs = set(vec![
                    targeted("500", target.clone(), op, RuleAction::Highlight),
                    targeted("5", target.clone(), op, RuleAction::Exclude),
                ]);
                for line in lines {
                    let _ = decide(&rs, line);
                    let _ = extract(line, target);
                }
            }
        }
    }
}
