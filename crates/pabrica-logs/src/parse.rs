//! Log line parsing: format detection, severity, timestamp and syntax classification.
//!
//! This runs once per visible row, so every scanner here is hand rolled over
//! bytes. Nothing allocates except the token vector `parse_line` returns.
//!
//! Timestamps come back as nanoseconds since the Unix epoch. A timestamp with no
//! zone is read as UTC. Syslog and logcat lines carry no year, so the current
//! year is assumed. That year is read once per process, so a session left open
//! across New Year keeps using the year it started in.

use chrono::{Datelike, NaiveDate, Utc};
use std::sync::OnceLock;

use self::TokenKind as K;

/// Severity of a log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Trace => "TRACE",
            Level::Debug => "DEBUG",
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
            Level::Fatal => "FATAL",
        }
    }
}

/// What a token is, so the UI can colour it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Timestamp,
    Level,
    Logger,
    Thread,
    Message,
    Key,
    Value,
    StringLit,
    Number,
    Punct,
}

/// A byte range within one line. Quotes belong to the string token they wrap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub start: u32,
    pub end: u32,
    pub kind: TokenKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Cardax,
    Iso8601,
    Json,
    Syslog,
    Logcat,
    PythonLogging,
    Plain,
    /// One of the user's own formats, by index into [`crate::custom::formats`].
    Custom(u8),
    /// W3C extended format, by index into [`crate::w3c::layout`]. CloudFront
    /// standard logs and IIS, where a header names the columns.
    W3c(u8),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedLine {
    pub level: Option<Level>,
    /// Nanoseconds since the Unix epoch.
    pub timestamp: Option<i64>,
    pub tokens: Vec<Token>,
}

/// `detect_level` never looks past this many bytes, so a very long row stays cheap.
const LEVEL_SCAN_BYTES: usize = 200;

/// `parse_line` only tokenises this much of a line. Anything longer is machine
/// output, and the viewer cuts it off for display anyway.
const MAX_TOKENIZE_BYTES: usize = 64 * 1024;

/// Keys whose value is read as a severity.
const LEVEL_KEYS: [&str; 6] = [
    "level",
    "lvl",
    "severity",
    "loglevel",
    "log_level",
    "priority",
];

/// Keys whose value is read as a timestamp.
const TS_KEYS: [&str; 8] = [
    "ts",
    "time",
    "timestamp",
    "@timestamp",
    "datetime",
    "@t",
    // API Gateway access logs, whose own stamp is the only one on the line.
    "requesttime",
    "eventtime",
];

/// Keys whose value is the human readable part of the line.
const MSG_KEYS: [&str; 4] = ["msg", "message", "@message", "text"];

// ---------------------------------------------------------------- byte helpers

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

/// End of the whitespace delimited token starting at `i`.
#[inline]
fn word_end(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && !is_space(b[i]) {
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

#[inline]
fn digits_end(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    i
}

#[inline]
fn at(b: &[u8], i: usize) -> Option<u8> {
    b.get(i).copied()
}

// ---------------------------------------------------------------------- levels

fn level_from_word(w: &[u8]) -> Option<Level> {
    let l = match w.len() {
        3 if w.eq_ignore_ascii_case(b"ERR") => Level::Error,
        4 if w.eq_ignore_ascii_case(b"INFO") => Level::Info,
        4 if w.eq_ignore_ascii_case(b"WARN") => Level::Warn,
        4 if w.eq_ignore_ascii_case(b"CRIT") => Level::Fatal,
        5 if w.eq_ignore_ascii_case(b"TRACE") => Level::Trace,
        5 if w.eq_ignore_ascii_case(b"DEBUG") => Level::Debug,
        5 if w.eq_ignore_ascii_case(b"ERROR") => Level::Error,
        5 if w.eq_ignore_ascii_case(b"FATAL") => Level::Fatal,
        6 if w.eq_ignore_ascii_case(b"SEVERE") => Level::Fatal,
        7 if w.eq_ignore_ascii_case(b"VERBOSE") => Level::Trace,
        7 if w.eq_ignore_ascii_case(b"WARNING") => Level::Warn,
        8 if w.eq_ignore_ascii_case(b"CRITICAL") => Level::Fatal,
        11 if w.eq_ignore_ascii_case(b"INFORMATION") => Level::Info,
        _ => return None,
    };
    Some(l)
}

fn single_letter_level(c: u8) -> Option<Level> {
    match c {
        b'V' => Some(Level::Trace),
        b'D' => Some(Level::Debug),
        b'I' => Some(Level::Info),
        b'W' => Some(Level::Warn),
        b'E' => Some(Level::Error),
        b'F' => Some(Level::Fatal),
        _ => None,
    }
}

fn key_matches(key: &[u8], set: &[&str]) -> bool {
    !key.is_empty() && set.iter().any(|k| key.eq_ignore_ascii_case(k.as_bytes()))
}

/// True when the word sits where a severity field goes rather than in prose.
///
/// An all caps spelling is accepted anywhere in the scanned prefix. Anything
/// else has to look like a field: `[warn]`, `level=error`, `"severity":"info"`,
/// or `error:` at the very start of the line.
fn word_in_level_position(b: &[u8], start: usize, end: usize) -> bool {
    if !b[start..end].iter().any(|c| c.is_ascii_lowercase()) {
        return true;
    }
    if start > 0 && b[start - 1] == b'[' && at(b, end) == Some(b']') {
        return true;
    }
    if at(b, end) == Some(b':') && b[..start].iter().all(|c| is_space(*c)) {
        return true;
    }
    preceded_by_level_key(b, start)
}

fn preceded_by_level_key(b: &[u8], start: usize) -> bool {
    let mut i = start;
    if i > 0 && (b[i - 1] == b'"' || b[i - 1] == 0x27) {
        i -= 1;
    }
    while i > 0 && is_space(b[i - 1]) {
        i -= 1;
    }
    if i == 0 || (b[i - 1] != b':' && b[i - 1] != b'=') {
        return false;
    }
    i -= 1;
    while i > 0 && is_space(b[i - 1]) {
        i -= 1;
    }
    if i > 0 && (b[i - 1] == b'"' || b[i - 1] == 0x27) {
        i -= 1;
    }
    let key_end = i;
    while i > 0 && is_word(b[i - 1]) {
        i -= 1;
    }
    key_matches(&b[i..key_end], &LEVEL_KEYS)
}

/// A lone letter is a severity only in the logcat layouts: `1234 5678 W Tag:`
/// or `W/Tag`. Prose is full of a standalone I, and of E and W in tables.
fn letter_in_level_position(b: &[u8], pos: usize) -> bool {
    if pos > 0 && !is_space(b[pos - 1]) {
        return false;
    }
    match at(b, pos + 1) {
        Some(b'/') => true,
        Some(c) if is_space(c) => prev_word_all_digits(b, pos),
        _ => false,
    }
}

fn prev_word_all_digits(b: &[u8], pos: usize) -> bool {
    let mut i = pos;
    while i > 0 && is_space(b[i - 1]) {
        i -= 1;
    }
    let end = i;
    while i > 0 && b[i - 1].is_ascii_digit() {
        i -= 1;
    }
    i < end && (i == 0 || is_space(b[i - 1]))
}

/// First severity word in the bounded prefix, with its byte range.
fn find_level(b: &[u8]) -> Option<(Level, usize, usize)> {
    let n = b.len().min(LEVEL_SCAN_BYTES);
    let hay = &b[..n];
    let mut i = 0;
    while i < n {
        if !is_word(hay[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < n && is_word(hay[i]) {
            i += 1;
        }
        // A word the scan window cut in half may not be the word it looks like.
        if i == n && n < b.len() && is_word(b[n]) {
            break;
        }
        let w = &hay[start..i];
        if w.len() == 1 {
            if let Some(l) = single_letter_level(w[0]) {
                if letter_in_level_position(hay, start) {
                    return Some((l, start, i));
                }
            }
        } else if let Some(l) = level_from_word(w) {
            if word_in_level_position(hay, start, i) {
                return Some((l, start, i));
            }
        }
    }
    None
}

/// Severity only. Much cheaper than a full parse; used per visible row and by the minimap.
pub fn detect_level(line: &str) -> Option<Level> {
    find_level(line.as_bytes()).map(|(l, _, _)| l)
}

// ------------------------------------------------------------------ timestamps

struct Stamp {
    nanos: i64,
    end: usize,
}

fn current_year() -> i32 {
    static YEAR: OnceLock<i32> = OnceLock::new();
    *YEAR.get_or_init(|| Utc::now().year())
}

fn digits(b: &[u8], i: usize, n: usize) -> Option<u32> {
    let mut v = 0u32;
    for k in 0..n {
        let c = at(b, i + k)?;
        if !c.is_ascii_digit() {
            return None;
        }
        v = v * 10 + (c - b'0') as u32;
    }
    Some(v)
}

fn to_nanos(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    min: u32,
    sec: u32,
    nanos: u32,
) -> Option<i64> {
    NaiveDate::from_ymd_opt(year, month, day)?
        .and_hms_nano_opt(hour, min, sec, nanos)?
        .and_utc()
        .timestamp_nanos_opt()
}

/// Reads `.123` or `,123456789` at `i`. Digits past nanosecond precision are dropped.
fn scan_fraction(b: &[u8], i: usize) -> (u32, usize) {
    scan_fraction_with(b, i, false)
}

/// Same, plus the `HH:MM:SS:mmm` form some loggers write, where a colon separates
/// the fraction too. Only a 3, 6 or 9 digit run counts as a fraction there, so a
/// colon that opens the next field is left where it is.
fn scan_fraction_after_time(b: &[u8], i: usize) -> (u32, usize) {
    scan_fraction_with(b, i, true)
}

fn scan_fraction_with(b: &[u8], i: usize, colon_too: bool) -> (u32, usize) {
    let sep = at(b, i);
    let colon = sep == Some(b':');
    if sep != Some(b'.') && sep != Some(b',') && !(colon_too && colon) {
        return (0, i);
    }
    let first = i + 1;
    let mut j = first;
    let mut v = 0u32;
    while j < b.len() && b[j].is_ascii_digit() {
        if j - first < 9 {
            v = v * 10 + (b[j] - b'0') as u32;
        }
        j += 1;
    }
    if j == first || (colon && !matches!(j - first, 3 | 6 | 9)) {
        return (0, i);
    }
    let mut scale = 9usize.saturating_sub(j - first);
    while scale > 0 {
        v *= 10;
        scale -= 1;
    }
    (v, j)
}

/// `YYYY-MM-DD` then `T` or a space, a time, an optional fraction and an optional zone.
fn scan_iso(b: &[u8], p: usize) -> Option<Stamp> {
    let year = digits(b, p, 4)? as i32;
    if at(b, p + 4)? != b'-' {
        return None;
    }
    let month = digits(b, p + 5, 2)?;
    if at(b, p + 7)? != b'-' {
        return None;
    }
    let day = digits(b, p + 8, 2)?;
    let sep = at(b, p + 10)?;
    if sep != b'T' && sep != b't' && sep != b' ' {
        return None;
    }
    let mut i = p + 11;
    let hour = digits(b, i, 2)?;
    if at(b, i + 2)? != b':' {
        return None;
    }
    let min = digits(b, i + 3, 2)?;
    i += 5;
    let mut sec = 0;
    if at(b, i) == Some(b':') {
        if let Some(s) = digits(b, i + 1, 2) {
            sec = s;
            i += 3;
        }
    }
    let (nanos, after_frac) = scan_fraction_after_time(b, i);
    i = after_frac;
    let mut offset = 0i32;
    match at(b, i) {
        Some(b'Z') | Some(b'z') => i += 1,
        Some(c) if c == b'+' || c == b'-' => {
            if let Some(oh) = digits(b, i + 1, 2) {
                let sign = if c == b'-' { -1 } else { 1 };
                let mut j = i + 3;
                if at(b, j) == Some(b':') {
                    j += 1;
                }
                let om = match digits(b, j, 2) {
                    Some(m) => {
                        j += 2;
                        m
                    }
                    None => 0,
                };
                offset = sign * (oh as i32 * 3600 + om as i32 * 60);
                i = j;
            }
        }
        _ => {}
    }
    let nanos = to_nanos(year, month, day, hour, min, sec, nanos)?
        .checked_sub(offset as i64 * 1_000_000_000)?;
    Some(Stamp { nanos, end: i })
}

/// `MM-DD HH:MM:SS.mmm`, the android logcat prefix. The year is assumed.
fn scan_logcat(b: &[u8], p: usize) -> Option<Stamp> {
    let month = digits(b, p, 2)?;
    if at(b, p + 2)? != b'-' {
        return None;
    }
    let day = digits(b, p + 3, 2)?;
    if !is_space(at(b, p + 5)?) {
        return None;
    }
    let mut i = skip_space(b, p + 5);
    let hour = digits(b, i, 2)?;
    if at(b, i + 2)? != b':' {
        return None;
    }
    let min = digits(b, i + 3, 2)?;
    if at(b, i + 5)? != b':' {
        return None;
    }
    let sec = digits(b, i + 6, 2)?;
    i += 8;
    let (nanos, after_frac) = scan_fraction(b, i);
    i = after_frac;
    let nanos = to_nanos(current_year(), month, day, hour, min, sec, nanos)?;
    Some(Stamp { nanos, end: i })
}

fn month_from_name(w: &[u8]) -> Option<u32> {
    const NAMES: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    NAMES
        .iter()
        .position(|n| w.eq_ignore_ascii_case(n.as_bytes()))
        .map(|i| i as u32 + 1)
}

/// `DD/Mmm/YYYY:HH:MM:SS ±hhmm`, the Common Log Format stamp.
///
/// API Gateway writes this in its access logs, as do Apache and nginx. The zone
/// is part of it, so unlike syslog nothing has to be assumed.
fn scan_clf(b: &[u8], p: usize) -> Option<Stamp> {
    let day = digits(b, p, 2)?;
    if at(b, p + 2)? != b'/' {
        return None;
    }
    let month = month_from_name(b.get(p + 3..p + 6)?)?;
    if at(b, p + 6)? != b'/' {
        return None;
    }
    let year = digits(b, p + 7, 4)? as i32;
    if at(b, p + 11)? != b':' {
        return None;
    }
    let hour = digits(b, p + 12, 2)?;
    if at(b, p + 14)? != b':' {
        return None;
    }
    let min = digits(b, p + 15, 2)?;
    if at(b, p + 17)? != b':' {
        return None;
    }
    let sec = digits(b, p + 18, 2)?;
    let mut end = p + 20;

    // The offset is separated by a space and is the only part that may be
    // missing, since some writers leave it off.
    let mut offset_secs = 0i64;
    let after = skip_space(b, end);
    if after > end {
        if let Some((secs, offset_end)) = scan_offset(b, after) {
            offset_secs = secs;
            end = offset_end;
        }
    }

    let nanos = to_nanos(year, month, day, hour, min, sec, 0)?;
    Some(Stamp {
        nanos: nanos - offset_secs * 1_000_000_000,
        end,
    })
}

/// `+1300`, `-0530` or `+13:00` at `i`, as seconds east of UTC.
fn scan_offset(b: &[u8], i: usize) -> Option<(i64, usize)> {
    let sign = match at(b, i)? {
        b'+' => 1i64,
        b'-' => -1i64,
        _ => return None,
    };
    let hours = digits(b, i + 1, 2)? as i64;
    let (mins, end) = match at(b, i + 3) {
        Some(b':') => (digits(b, i + 4, 2)? as i64, i + 6),
        _ => (digits(b, i + 3, 2)? as i64, i + 5),
    };
    if hours > 14 || mins > 59 {
        return None;
    }
    Some((sign * (hours * 3600 + mins * 60), end))
}

/// `Mmm  D HH:MM:SS`, the BSD syslog prefix. The year is assumed.
fn scan_syslog(b: &[u8], p: usize) -> Option<Stamp> {
    let month = month_from_name(b.get(p..p + 3)?)?;
    let mut i = skip_space(b, p + 3);
    if i == p + 3 {
        return None;
    }
    let ds = i;
    i = digits_end(b, i);
    if i == ds || i - ds > 2 {
        return None;
    }
    let day = digits(b, ds, i - ds)?;
    i = skip_space(b, i);
    let hour = digits(b, i, 2)?;
    if at(b, i + 2)? != b':' {
        return None;
    }
    let min = digits(b, i + 3, 2)?;
    if at(b, i + 5)? != b':' {
        return None;
    }
    let sec = digits(b, i + 6, 2)?;
    i += 8;
    let (nanos, after_frac) = scan_fraction(b, i);
    i = after_frac;
    let nanos = to_nanos(current_year(), month, day, hour, min, sec, nanos)?;
    Some(Stamp { nanos, end: i })
}

/// Reads a bare epoch number, guessing the unit from its magnitude.
fn epoch_from_number(w: &[u8]) -> Option<i64> {
    let neg = w.first() == Some(&b'-');
    let mut i = usize::from(neg || w.first() == Some(&b'+'));
    let start = i;
    let mut int = 0i64;
    while i < w.len() && w[i].is_ascii_digit() {
        int = int.checked_mul(10)?.checked_add((w[i] - b'0') as i64)?;
        i += 1;
    }
    if i == start {
        return None;
    }
    let (frac, _) = scan_fraction(w, i);
    let ns = if int < 100_000_000_000 {
        int.checked_mul(1_000_000_000)?.checked_add(frac as i64)?
    } else if int < 100_000_000_000_000 {
        int.checked_mul(1_000_000)?
    } else if int < 100_000_000_000_000_000 {
        int.checked_mul(1_000)?
    } else {
        int
    };
    Some(if neg { -ns } else { ns })
}

/// Contents of a JSON string starting at the quote `q`: `(start, end, after)`.
/// The returned range excludes the quotes.
fn read_json_string(b: &[u8], q: usize) -> Option<(usize, usize, usize)> {
    let mut i = q + 1;
    while i < b.len() {
        match b[i] {
            0x5C => i += 2,
            b'"' => return Some((q + 1, i, i + 1)),
            _ => i += 1,
        }
    }
    None
}

/// Value of the first member whose key is in `keys`: `(start, end, is_string)`.
fn json_member_value(b: &[u8], keys: &[&str]) -> Option<(usize, usize, bool)> {
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'"' {
            i += 1;
            continue;
        }
        let (ks, ke, after) = read_json_string(b, i)?;
        i = after;
        let colon = skip_space(b, i);
        if at(b, colon) != Some(b':') {
            continue;
        }
        let mut v = skip_space(b, colon + 1);
        if v >= b.len() {
            return None;
        }
        let matched = key_matches(&b[ks..ke], keys);
        if b[v] == b'"' {
            let (vs, ve, after_v) = read_json_string(b, v)?;
            if matched {
                return Some((vs, ve, true));
            }
            i = after_v;
        } else {
            let start = v;
            while v < b.len() && !matches!(b[v], b',' | b'}' | b']') && !is_space(b[v]) {
                v += 1;
            }
            if matched {
                return Some((start, v, false));
            }
            i = v.max(start + 1);
        }
    }
    None
}

fn json_timestamp(b: &[u8]) -> Option<(i64, usize, usize)> {
    let (vs, ve, is_string) = json_member_value(b, &TS_KEYS)?;
    if is_string {
        // ISO first, then the Common Log Format one API Gateway writes.
        let st = scan_iso(b, vs).or_else(|| scan_clf(b, vs))?;
        Some((st.nanos, vs, ve))
    } else {
        Some((epoch_from_number(&b[vs..ve])?, vs, ve))
    }
}

/// Timestamp at the start of the line, or in a JSON timestamp member.
fn find_timestamp(b: &[u8]) -> Option<(i64, usize, usize)> {
    let p = skip_space(b, 0);
    if p >= b.len() {
        return None;
    }
    if b[p] == b'{' {
        return json_timestamp(b);
    }
    if let Some(st) = scan_iso(b, p) {
        return Some((st.nanos, p, st.end));
    }
    if let Some(st) = scan_clf(b, p) {
        return Some((st.nanos, p, st.end));
    }
    if let Some(st) = scan_logcat(b, p) {
        return Some((st.nanos, p, st.end));
    }
    if let Some(st) = scan_syslog(b, p) {
        return Some((st.nanos, p, st.end));
    }
    None
}

/// Whether the timestamp on this line said which zone it is in.
///
/// This matters for anything comparing two files. A stamp carrying `Z`, an
/// offset, or a bare epoch number is an absolute moment. A bare
/// `2026-09-18 00:46:28` is a wall clock, read as UTC because something has to
/// be assumed, and is wrong by the writer's offset when that assumption is.
pub fn timestamp_has_zone(line: &str) -> bool {
    let b = line.as_bytes();
    let Some((_, start, end)) = find_timestamp(b) else {
        return false;
    };
    let text = &b[start..end.min(b.len())];
    // A bare epoch number is absolute by definition.
    if !text.is_empty() && text.iter().all(u8::is_ascii_digit) {
        return true;
    }
    match text.last() {
        Some(b'Z') | Some(b'z') => true,
        // An offset was read, so the span ends in its digits. Look for the
        // sign that opened it, which sits within six bytes of the end.
        _ => {
            let from = text.len().saturating_sub(6);
            text[from..].iter().any(|c| *c == b'+' || *c == b'-')
                && text[from..].iter().any(u8::is_ascii_digit)
        }
    }
}

/// Timestamp only, as epoch nanoseconds. Used to merge multiple files in time order.
pub fn detect_timestamp(line: &str) -> Option<i64> {
    find_timestamp(line.as_bytes()).map(|(n, _, _)| n)
}

/// Byte range the leading timestamp occupies, for a caller that wants the rest
/// of the line without it. None when the line carries no timestamp.
pub fn timestamp_span(line: &str) -> Option<(usize, usize)> {
    find_timestamp(line.as_bytes()).map(|(_, start, end)| (start, end))
}

// ------------------------------------------------------------ format detection

fn fmt_index(f: LogFormat) -> usize {
    match f {
        LogFormat::Cardax => 0,
        LogFormat::Iso8601 => 1,
        LogFormat::Json => 2,
        LogFormat::Syslog => 3,
        LogFormat::Logcat => 4,
        LogFormat::PythonLogging => 5,
        // None of these is ever counted: `classify` only returns built-in
        // formats, and the others are decided before the counting starts.
        LogFormat::Plain | LogFormat::Custom(_) | LogFormat::W3c(_) => 6,
    }
}

const FORMATS: [LogFormat; 6] = [
    LogFormat::Cardax,
    LogFormat::Iso8601,
    LogFormat::Json,
    LogFormat::Syslog,
    LogFormat::Logcat,
    LogFormat::PythonLogging,
];

fn looks_like_json(b: &[u8], p: usize) -> bool {
    let mut i = p + 1;
    while i < b.len() && is_space(b[i]) {
        i += 1;
    }
    if at(b, i) == Some(b'}') {
        return true;
    }
    match at(b, i) {
        Some(b'"') => match read_json_string(b, i) {
            Some((_, _, after)) => at(b, skip_space(b, after)) == Some(b':'),
            None => false,
        },
        _ => false,
    }
}

fn classify(line: &str) -> LogFormat {
    let b = line.as_bytes();
    let p = skip_space(b, 0);
    if p >= b.len() {
        return LogFormat::Plain;
    }
    if b[p] == b'{' && looks_like_json(b, p) {
        return LogFormat::Json;
    }
    if let Some(st) = scan_iso(b, p) {
        if matches!(at(b, p + 10), Some(b'T') | Some(b't')) {
            return LogFormat::Iso8601;
        }
        // A comma before the milliseconds is the python logging default.
        if at(b, p + 19) == Some(b',') {
            return LogFormat::PythonLogging;
        }
        if at(b, skip_space(b, st.end)) == Some(b'[') {
            return LogFormat::Cardax;
        }
        return LogFormat::Iso8601;
    }
    if scan_logcat(b, p).is_some() {
        return LogFormat::Logcat;
    }
    if scan_syslog(b, p).is_some() {
        return LogFormat::Syslog;
    }
    LogFormat::Plain
}

/// Guesses the format from a sample of lines (typically the first 50).
///
/// A format the user defined wins over a built-in one, because defining it says
/// the built-in guess was wrong for this log.
pub fn detect_format(sample: &[&str]) -> LogFormat {
    // A W3C file names its own columns in a header, so there is nothing to
    // guess and nothing should override it.
    if let Some(layout) = crate::w3c::layout_from_sample(sample) {
        if let Some(index) = crate::w3c::register(layout) {
            return LogFormat::W3c(index);
        }
    }
    if let Some((index, _)) = crate::custom::best_match(sample) {
        return LogFormat::Custom(index);
    }
    let mut counts = [0usize; 6];
    for line in sample {
        let f = classify(line);
        if f != LogFormat::Plain {
            counts[fmt_index(f)] += 1;
        }
    }
    let mut best = LogFormat::Plain;
    let mut best_n = 0;
    for (i, &c) in counts.iter().enumerate() {
        if c > best_n {
            best_n = c;
            best = FORMATS[i];
        }
    }
    best
}

// ----------------------------------------------------------------- tokenising

fn push(out: &mut Vec<Token>, start: usize, end: usize, kind: TokenKind) {
    if end > start && end <= u32::MAX as usize {
        out.push(Token {
            start: start as u32,
            end: end as u32,
            kind,
        });
    }
}

fn push_message(b: &[u8], mut s: usize, mut e: usize, out: &mut Vec<Token>) {
    while s < e && is_space(b[s]) {
        s += 1;
    }
    while e > s && is_space(b[e - 1]) {
        e -= 1;
    }
    push(out, s, e, K::Message);
}

fn is_number(w: &[u8]) -> bool {
    let mut i = usize::from(w.first() == Some(&b'-') || w.first() == Some(&b'+'));
    let mut seen = 0;
    let mut dot = false;
    while i < w.len() {
        match w[i] {
            c if c.is_ascii_digit() => seen += 1,
            b'.' if !dot => dot = true,
            _ => return false,
        }
        i += 1;
    }
    seen > 0
}

fn read_value(b: &[u8], v: usize, to: usize) -> (usize, usize, TokenKind) {
    if b[v] == b'"' {
        if let Some((_, _, after)) = read_json_string(b, v) {
            if after <= to {
                return (v, after, K::StringLit);
            }
        }
    }
    let mut e = v;
    while e < to && !is_space(b[e]) {
        e += 1;
    }
    let kind = if is_number(&b[v..e]) {
        K::Number
    } else {
        K::Value
    };
    (v, e, kind)
}

/// Message text, split so that any `key=value` pairs inside it get their own tokens.
fn tokenize_message(b: &[u8], from: usize, to: usize, out: &mut Vec<Token>) {
    let to = to.min(b.len());
    if from >= to {
        return;
    }
    let mut run = from;
    let mut i = from;
    while i < to {
        if !is_word(b[i]) || (i > 0 && is_word(b[i - 1])) {
            i += 1;
            continue;
        }
        let ks = i;
        i = word_chars_end(b, i).min(to);
        if at(b, i) != Some(b'=') || i >= to {
            continue;
        }
        let eq = i;
        let v = eq + 1;
        if v >= to || is_space(b[v]) {
            i = v;
            continue;
        }
        push_message(b, run, ks, out);
        push(out, ks, eq, K::Key);
        push(out, eq, eq + 1, K::Punct);
        let (vs, ve, kind) = read_value(b, v, to);
        push(out, vs, ve, kind);
        i = ve.max(v);
        run = i;
    }
    push_message(b, run, to, out);
}

/// Sorts, drops overlaps and pulls every boundary onto a UTF-8 char boundary.
fn finish(line: &str, mut tokens: Vec<Token>) -> Vec<Token> {
    tokens.sort_by_key(|t| t.start);
    let mut out: Vec<Token> = Vec::with_capacity(tokens.len());
    let mut last_end = 0u32;
    for mut t in tokens {
        if t.end <= t.start || t.start < last_end {
            continue;
        }
        let mut s = t.start as usize;
        let mut e = (t.end as usize).min(line.len());
        while s > 0 && !line.is_char_boundary(s) {
            s -= 1;
        }
        while e > s && !line.is_char_boundary(e) {
            e -= 1;
        }
        if e <= s || (s as u32) < last_end {
            continue;
        }
        t.start = s as u32;
        t.end = e as u32;
        last_end = t.end;
        out.push(t);
    }
    out
}

fn find_close(b: &[u8], open: usize, close: u8) -> usize {
    match memchr::memchr(close, &b[open..]) {
        Some(rel) => open + rel + 1,
        None => b.len(),
    }
}

fn eat_dash(b: &[u8], i: usize, out: &mut Vec<Token>) -> usize {
    let j = skip_space(b, i);
    if at(b, j) == Some(b'-') && at(b, j + 1).is_none_or(is_space) {
        push(out, j, j + 1, K::Punct);
        return j + 1;
    }
    i
}

/// Timestamp, then bracketed fields and a severity word, then `Logger - message`.
/// Covers both the Cardax layout and a plain ISO8601 prefix.
fn parse_prefixed(b: &[u8], p: &mut ParsedLine, out: &mut Vec<Token>) {
    let mut i = skip_space(b, 0);
    if let Some(st) = scan_iso(b, i) {
        p.timestamp = Some(st.nanos);
        push(out, i, st.end, K::Timestamp);
        i = st.end;
    }
    loop {
        i = skip_space(b, i);
        if i >= b.len() {
            break;
        }
        // Some loggers comma-separate the prefix fields. The comma is punctuation
        // between them, so step over it and keep reading fields.
        if b[i] == b',' {
            push(out, i, i + 1, K::Punct);
            i += 1;
            continue;
        }
        // A bracketed field before the severity is a thread, after it a logger.
        if b[i] == b'[' {
            let end = find_close(b, i, b']');
            let kind = if p.level.is_some() {
                K::Logger
            } else {
                K::Thread
            };
            push(out, i, end, kind);
            i = end;
            continue;
        }
        if p.level.is_none() {
            let we = word_chars_end(b, i);
            if let Some(l) = level_from_word(&b[i..we]) {
                p.level = Some(l);
                push(out, i, we, K::Level);
                i = we;
                if matches!(at(b, i), Some(b':') | Some(b',')) {
                    push(out, i, i + 1, K::Punct);
                    i += 1;
                }
                continue;
            }
        }
        break;
    }
    if p.level.is_some() {
        let ws = skip_space(b, i);
        let we = word_end(b, ws);
        let dash = skip_space(b, we);
        if we > ws && at(b, dash) == Some(b'-') && at(b, dash + 1).is_none_or(is_space) {
            push(out, ws, we, K::Logger);
            push(out, dash, dash + 1, K::Punct);
            i = dash + 1;
        }
    }
    if p.level.is_none() {
        p.level = find_level(b).map(|(l, _, _)| l);
    }
    tokenize_message(b, skip_space(b, i), b.len(), out);
}

fn parse_python(b: &[u8], p: &mut ParsedLine, out: &mut Vec<Token>) {
    let mut i = skip_space(b, 0);
    if let Some(st) = scan_iso(b, i) {
        p.timestamp = Some(st.nanos);
        push(out, i, st.end, K::Timestamp);
        i = st.end;
    }
    i = eat_dash(b, i, out);
    let ws = skip_space(b, i);
    let we = word_end(b, ws);
    if we > ws {
        push(out, ws, we, K::Logger);
        i = we;
    }
    i = eat_dash(b, i, out);
    let ws = skip_space(b, i);
    let we = word_chars_end(b, ws);
    if let Some(l) = level_from_word(&b[ws..we]) {
        p.level = Some(l);
        push(out, ws, we, K::Level);
        i = we;
    }
    i = eat_dash(b, i, out);
    if p.level.is_none() {
        p.level = find_level(b).map(|(l, _, _)| l);
    }
    tokenize_message(b, skip_space(b, i), b.len(), out);
}

fn parse_syslog(b: &[u8], p: &mut ParsedLine, out: &mut Vec<Token>) {
    let mut i = skip_space(b, 0);
    if let Some(st) = scan_syslog(b, i) {
        p.timestamp = Some(st.nanos);
        push(out, i, st.end, K::Timestamp);
        i = st.end;
    }
    let hs = skip_space(b, i);
    let he = word_end(b, hs);
    if he > hs {
        push(out, hs, he, K::Logger);
        i = he;
    }
    let ts = skip_space(b, i);
    let mut te = ts;
    while te < b.len() && !is_space(b[te]) && b[te] != b'[' && b[te] != b':' {
        te += 1;
    }
    if te > ts {
        push(out, ts, te, K::Logger);
        i = te;
    }
    if at(b, i) == Some(b'[') {
        let end = find_close(b, i, b']');
        push(out, i, end, K::Thread);
        i = end;
    }
    if at(b, i) == Some(b':') {
        push(out, i, i + 1, K::Punct);
        i += 1;
    }
    p.level = find_level(b).map(|(l, _, _)| l);
    tokenize_message(b, skip_space(b, i), b.len(), out);
}

/// How far past the tag start a logcat tag separator is still believable.
const LOGCAT_TAG_LIMIT: usize = 96;

fn parse_logcat(b: &[u8], p: &mut ParsedLine, out: &mut Vec<Token>) {
    let mut i = skip_space(b, 0);
    if let Some(st) = scan_logcat(b, i) {
        p.timestamp = Some(st.nanos);
        push(out, i, st.end, K::Timestamp);
        i = st.end;
    }
    // Process and thread ids.
    for _ in 0..2 {
        let s = skip_space(b, i);
        let e = digits_end(b, s);
        if e == s || at(b, e).is_some_and(|c| !is_space(c)) {
            break;
        }
        push(out, s, e, K::Number);
        i = e;
    }
    let s = skip_space(b, i);
    if let Some(l) = at(b, s).and_then(|c| single_letter_level(c.to_ascii_uppercase())) {
        let next = at(b, s + 1);
        if next.is_none_or(|c| is_space(c) || c == b'/') {
            p.level = Some(l);
            push(out, s, s + 1, K::Level);
            i = s + 1;
            if next == Some(b'/') {
                push(out, i, i + 1, K::Punct);
                i += 1;
            }
        }
    }
    let ts = skip_space(b, i);
    let hunt = &b[ts..b.len().min(ts + LOGCAT_TAG_LIMIT)];
    if let Some(rel) = memchr::memchr(b':', hunt) {
        let colon = ts + rel;
        let mut te = colon;
        while te > ts && is_space(b[te - 1]) {
            te -= 1;
        }
        push(out, ts, te, K::Logger);
        push(out, colon, colon + 1, K::Punct);
        i = colon + 1;
    }
    if p.level.is_none() {
        p.level = find_level(b).map(|(l, _, _)| l);
    }
    tokenize_message(b, skip_space(b, i), b.len(), out);
}

fn parse_plain(b: &[u8], p: &mut ParsedLine, out: &mut Vec<Token>) {
    let mut marks = [(0usize, 0usize); 2];
    let mut n = 0;
    if let Some((ts, s, e)) = find_timestamp(b) {
        p.timestamp = Some(ts);
        push(out, s, e, K::Timestamp);
        marks[n] = (s, e);
        n += 1;
    }
    if let Some((l, s, e)) = find_level(b) {
        p.level = Some(l);
        push(out, s, e, K::Level);
        marks[n] = (s, e);
        n += 1;
    }
    if n == 2 && marks[0].0 > marks[1].0 {
        marks.swap(0, 1);
    }
    let mut cur = 0;
    for &(s, e) in &marks[..n] {
        if s > cur {
            tokenize_message(b, cur, s, out);
        }
        cur = cur.max(e);
    }
    tokenize_message(b, cur, b.len(), out);
}

fn json_string_kind(
    b: &[u8],
    key: (usize, usize),
    vs: usize,
    ve: usize,
    p: &mut ParsedLine,
) -> TokenKind {
    let k = &b[key.0..key.1];
    if key_matches(k, &LEVEL_KEYS) {
        if let Some(l) = level_from_word(&b[vs..ve]) {
            p.level = Some(l);
            return K::Level;
        }
    }
    if key_matches(k, &TS_KEYS) {
        if let Some(st) = scan_iso(b, vs) {
            p.timestamp = Some(st.nanos);
            return K::Timestamp;
        }
    }
    if key_matches(k, &MSG_KEYS) {
        return K::Message;
    }
    K::StringLit
}

/// Nesting deeper than this keeps its tokens but stops tracking object context.
const JSON_MAX_DEPTH: usize = 32;

fn parse_json(b: &[u8], p: &mut ParsedLine, out: &mut Vec<Token>) {
    let mut in_object = [false; JSON_MAX_DEPTH];
    let mut depth = 0usize;
    let mut expect_key = false;
    let mut last_key = (0usize, 0usize);
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        match c {
            b'{' | b'[' => {
                push(out, i, i + 1, K::Punct);
                if depth < JSON_MAX_DEPTH {
                    in_object[depth] = c == b'{';
                }
                depth += 1;
                expect_key = c == b'{';
                i += 1;
            }
            b'}' | b']' => {
                push(out, i, i + 1, K::Punct);
                depth = depth.saturating_sub(1);
                expect_key = false;
                i += 1;
            }
            b',' => {
                push(out, i, i + 1, K::Punct);
                expect_key = depth > 0 && depth <= JSON_MAX_DEPTH && in_object[depth - 1];
                i += 1;
            }
            b':' => {
                push(out, i, i + 1, K::Punct);
                expect_key = false;
                i += 1;
            }
            b'"' => match read_json_string(b, i) {
                Some((cs, ce, after)) => {
                    if expect_key {
                        push(out, i, after, K::Key);
                        last_key = (cs, ce);
                        expect_key = false;
                    } else {
                        let kind = json_string_kind(b, last_key, cs, ce, p);
                        push(out, i, after, kind);
                    }
                    i = after;
                }
                None => {
                    push(out, i, b.len(), K::StringLit);
                    i = b.len();
                }
            },
            c if c.is_ascii_digit() || c == b'-' || c == b'+' => {
                let s = i;
                while i < b.len() && !matches!(b[i], b',' | b'}' | b']') && !is_space(b[i]) {
                    i += 1;
                }
                if key_matches(&b[last_key.0..last_key.1], &TS_KEYS) && p.timestamp.is_none() {
                    p.timestamp = epoch_from_number(&b[s..i]);
                }
                push(out, s, i, K::Number);
            }
            c if c.is_ascii_alphabetic() => {
                let s = i;
                i = word_chars_end(b, i);
                push(out, s, i, K::Value);
            }
            _ => i += 1,
        }
    }
    if p.level.is_none() {
        p.level = find_level(b).map(|(l, _, _)| l);
    }
    if p.timestamp.is_none() {
        p.timestamp = json_timestamp(b).map(|(n, _, _)| n);
    }
}

fn tokenize_limit(line: &str) -> usize {
    if line.len() <= MAX_TOKENIZE_BYTES {
        return line.len();
    }
    let mut e = MAX_TOKENIZE_BYTES;
    while e > 0 && !line.is_char_boundary(e) {
        e -= 1;
    }
    e
}

/// Full parse, producing tokens for syntax highlighting.
/// Tokenises with one of the user's own formats.
///
/// Falls back to the plain parser when the line does not match, which is what a
/// banner or a stack trace continuation does, so those still read sensibly.
fn parse_custom(index: u8, b: &[u8], p: &mut ParsedLine, out: &mut Vec<Token>) {
    let Some(format) = crate::custom::format(index) else {
        return parse_plain(b, p, out);
    };
    let Some(fields) = format.fields(b) else {
        return parse_plain(b, p, out);
    };

    // Collected then sorted, because nothing stops a pattern naming its groups
    // out of order and the view needs tokens in reading order.
    let mut spans = Vec::with_capacity(4);
    if let Some((s, e)) = fields.timestamp {
        p.timestamp = find_timestamp(&b[s..e]).map(|(n, _, _)| n);
        spans.push((s, e, K::Timestamp));
    }
    if let Some((s, e)) = fields.level {
        p.level = find_level(&b[s..e]).map(|(l, _, _)| l);
        spans.push((s, e, K::Level));
    }
    if let Some((s, e)) = fields.logger {
        spans.push((s, e, K::Logger));
    }
    if let Some((s, e)) = fields.thread {
        spans.push((s, e, K::Thread));
    }
    spans.sort_by_key(|(start, _, _)| *start);
    for (start, end, kind) in spans {
        push(out, start, end, kind);
    }

    // The message is tokenised rather than pushed whole, so its JSON and
    // key=value parts colour the same as in a built-in format.
    match fields.message {
        Some((s, e)) => tokenize_message(b, s, e, out),
        // Nothing named as the message, so the level word decides the colour of
        // the line and there is nothing further to break up.
        None => {
            if p.level.is_none() {
                p.level = find_level(b).map(|(l, _, _)| l);
            }
        }
    }
}

/// Tokenises a W3C extended line, whose columns the file's own header named.
///
/// Severity comes from the response status rather than a level word, since
/// these files carry no level: 5xx is an error, 4xx a warning.
fn parse_w3c(index: u8, line: &str, p: &mut ParsedLine, out: &mut Vec<Token>) {
    let b = line.as_bytes();
    // A `#Version:` or `#Fields:` header is not data, so it is drawn whole.
    if crate::w3c::is_directive(line) {
        push(out, 0, b.len(), K::Logger);
        return;
    }
    let Some(layout) = crate::w3c::layout(index) else {
        return parse_plain(b, p, out);
    };

    p.timestamp = layout.timestamp(line);
    if let Some((start, end)) = layout.timestamp_span(line) {
        push(out, start, end, K::Timestamp);
    }
    if let Some(status) = layout.status(line) {
        p.level = level_of_status(status);
        if let Some((start, end)) = span_of(line, status) {
            push(out, start, end, K::Level);
        }
    }
    // The rest is coloured as a message, so the values still read as values
    // rather than as one undifferentiated row.
    let from = out.last().map(|t| t.end as usize).unwrap_or(0);
    tokenize_message(b, from, b.len(), out);
}

/// Severity read from an HTTP status, for a format that carries no level word.
fn level_of_status(status: &str) -> Option<Level> {
    // CloudFront also writes words here, such as Error or LimitExceeded.
    if status.eq_ignore_ascii_case("error") {
        return Some(Level::Error);
    }
    match status.parse::<u16>().ok()? {
        500..=599 => Some(Level::Error),
        400..=499 => Some(Level::Warn),
        _ => Some(Level::Info),
    }
}

/// Where a slice borrowed from `line` sits inside it.
fn span_of(line: &str, part: &str) -> Option<(usize, usize)> {
    let start = (part.as_ptr() as usize).checked_sub(line.as_ptr() as usize)?;
    let end = start.checked_add(part.len())?;
    (end <= line.len()).then_some((start, end))
}

pub fn parse_line(line: &str, format: LogFormat) -> ParsedLine {
    let b = &line.as_bytes()[..tokenize_limit(line)];
    let mut parsed = ParsedLine::default();
    let mut out = Vec::new();
    match format {
        LogFormat::Json => parse_json(b, &mut parsed, &mut out),
        LogFormat::Cardax | LogFormat::Iso8601 => parse_prefixed(b, &mut parsed, &mut out),
        LogFormat::Syslog => parse_syslog(b, &mut parsed, &mut out),
        LogFormat::Logcat => parse_logcat(b, &mut parsed, &mut out),
        LogFormat::PythonLogging => parse_python(b, &mut parsed, &mut out),
        LogFormat::Plain => parse_plain(b, &mut parsed, &mut out),
        LogFormat::Custom(index) => parse_custom(index, b, &mut parsed, &mut out),
        LogFormat::W3c(index) => parse_w3c(index, line, &mut parsed, &mut out),
    }
    parsed.tokens = finish(line, out);
    parsed
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARDAX: &str = "2026-01-01 00:00:00.001 [Worker-17] FATAL Cardax.Data.MigrationRunner - NEEDLE-00000000 marker req=15a8ab82";
    const ISO: &str = "2024-03-05T09:12:44.512Z ERROR [api] request failed status=500";
    const JSON: &str = r#"{"ts":"2026-01-01T00:00:00.057Z","level":"debug","logger":"X","msg":"done","durationMs":3370}"#;
    const SYSLOG: &str = "Mar  5 09:12:44 hostname sshd[1234]: Accepted password for root";
    const LOGCAT: &str = "03-05 09:12:44.512  1234  5678 W ActivityManager: Slow operation";
    const PYTHON: &str = "2024-03-05 09:12:44,512 - myapp.module - WARNING - disk nearly full";
    const PLAIN: &str = "just some text with no structure at all";

    fn nanos(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32, ns: u32) -> i64 {
        NaiveDate::from_ymd_opt(y, mo, d)
            .unwrap()
            .and_hms_nano_opt(h, mi, s, ns)
            .unwrap()
            .and_utc()
            .timestamp_nanos_opt()
            .unwrap()
    }

    /// Parses and asserts every token invariant the UI relies on.
    fn checked(line: &str, format: LogFormat) -> ParsedLine {
        let p = parse_line(line, format);
        let mut last = 0u32;
        for t in &p.tokens {
            assert!(t.end > t.start, "empty token {t:?} in {line:?}");
            assert!(t.start >= last, "tokens out of order {t:?} in {line:?}");
            assert!(t.end as usize <= line.len(), "token past end {t:?}");
            assert!(
                line.is_char_boundary(t.start as usize),
                "start not a char boundary {t:?} in {line:?}"
            );
            assert!(
                line.is_char_boundary(t.end as usize),
                "end not a char boundary {t:?} in {line:?}"
            );
            last = t.end;
        }
        p
    }

    fn kinds(p: &ParsedLine) -> Vec<TokenKind> {
        p.tokens.iter().map(|t| t.kind).collect()
    }

    fn text<'a>(line: &'a str, p: &ParsedLine, kind: TokenKind) -> Vec<&'a str> {
        p.tokens
            .iter()
            .filter(|t| t.kind == kind)
            .map(|t| &line[t.start as usize..t.end as usize])
            .collect()
    }

    const ALL_FORMATS: [LogFormat; 7] = [
        LogFormat::Cardax,
        LogFormat::Iso8601,
        LogFormat::Json,
        LogFormat::Syslog,
        LogFormat::Logcat,
        LogFormat::PythonLogging,
        LogFormat::Plain,
    ];

    // ------------------------------------------------------------------ levels

    #[test]
    fn level_as_str() {
        assert_eq!(Level::Trace.as_str(), "TRACE");
        assert_eq!(Level::Fatal.as_str(), "FATAL");
        assert!(Level::Trace < Level::Fatal);
        assert!(Level::Warn < Level::Error);
    }

    #[test]
    fn level_in_every_format() {
        assert_eq!(detect_level(CARDAX), Some(Level::Fatal));
        assert_eq!(detect_level(ISO), Some(Level::Error));
        assert_eq!(detect_level(JSON), Some(Level::Debug));
        assert_eq!(detect_level(LOGCAT), Some(Level::Warn));
        assert_eq!(detect_level(PYTHON), Some(Level::Warn));
        assert_eq!(detect_level(SYSLOG), None);
        assert_eq!(detect_level(PLAIN), None);
    }

    #[test]
    fn level_spellings() {
        for (line, want) in [
            ("2024-01-01 VERBOSE x", Level::Trace),
            ("2024-01-01 TRACE x", Level::Trace),
            ("2024-01-01 DEBUG x", Level::Debug),
            ("2024-01-01 INFO x", Level::Info),
            ("2024-01-01 INFORMATION x", Level::Info),
            ("2024-01-01 WARN x", Level::Warn),
            ("2024-01-01 WARNING x", Level::Warn),
            ("2024-01-01 ERR x", Level::Error),
            ("2024-01-01 ERROR x", Level::Error),
            ("2024-01-01 FATAL x", Level::Fatal),
            ("2024-01-01 CRITICAL x", Level::Fatal),
            ("2024-01-01 CRIT x", Level::Fatal),
            ("2024-01-01 SEVERE x", Level::Fatal),
        ] {
            assert_eq!(detect_level(line), Some(want), "line {line:?}");
        }
    }

    #[test]
    fn level_informational_is_not_info() {
        assert_eq!(detect_level("2024-01-01 INFORMATIONAL something"), None);
        assert_eq!(detect_level("INFOS INFOX WARNS ERRORS TRACES"), None);
        assert_eq!(detect_level("level=INFORMATIONAL"), None);
    }

    #[test]
    fn level_prose_words_are_not_levels() {
        assert_eq!(
            detect_level("the request failed with an error while saving"),
            None
        );
        assert_eq!(detect_level("a warning sign was ignored"), None);
        assert_eq!(
            detect_level(r#"{"msg":"error handling failed","logger":"X"}"#),
            None
        );
        assert_eq!(detect_level("debugging the trace of a fatal crash"), None);
    }

    #[test]
    fn level_lowercase_needs_a_field_position() {
        assert_eq!(detect_level("[warn] disk nearly full"), Some(Level::Warn));
        assert_eq!(
            detect_level("level=error could not open"),
            Some(Level::Error)
        );
        assert_eq!(detect_level("severity: info ready"), Some(Level::Info));
        assert_eq!(
            detect_level("error: could not open file"),
            Some(Level::Error)
        );
        assert_eq!(
            detect_level(r#"{"lvl":"trace","msg":"x"}"#),
            Some(Level::Trace)
        );
        assert_eq!(detect_level("it was an error: try again"), None);
    }

    #[test]
    fn level_single_letters_only_in_logcat_position() {
        assert_eq!(detect_level(LOGCAT), Some(Level::Warn));
        assert_eq!(
            detect_level("03-05 09:12:44.512 1234 5678 E AndroidRuntime: boom"),
            Some(Level::Error)
        );
        assert_eq!(
            detect_level("03-05 09:12:44.512 W/ActivityManager(1234): slow"),
            Some(Level::Warn)
        );
        assert_eq!(detect_level("I told them E and W were fine"), None);
        assert_eq!(detect_level("V D I W E F"), None);
    }

    #[test]
    fn level_mixed_case() {
        assert_eq!(detect_level("2024-01-01 [Error] boom"), Some(Level::Error));
        assert_eq!(detect_level("2024-01-01 [warning] boom"), Some(Level::Warn));
        assert_eq!(detect_level("2024-01-01 WaRnInG boom"), None);
    }

    #[test]
    fn level_scan_is_bounded() {
        let mut line = " ".repeat(LEVEL_SCAN_BYTES + 10);
        line.push_str("ERROR boom");
        assert_eq!(detect_level(&line), None);
        let near = format!("{}ERROR boom", " ".repeat(LEVEL_SCAN_BYTES - 20));
        assert_eq!(detect_level(&near), Some(Level::Error));
    }

    #[test]
    fn level_word_cut_by_the_scan_window_is_ignored() {
        // "INFORMATIONAL" straddles the window, so the visible "INFO" is dropped.
        let line = format!("{}INFORMATIONAL tail", " ".repeat(LEVEL_SCAN_BYTES - 4));
        assert_eq!(detect_level(&line), None);
    }

    // -------------------------------------------------------------- timestamps

    #[test]
    fn timestamp_cardax() {
        assert_eq!(detect_timestamp(CARDAX), Some(1_767_225_600_001_000_000));
    }

    #[test]
    fn timestamp_iso_zones() {
        assert_eq!(
            detect_timestamp(ISO),
            Some(nanos(2024, 3, 5, 9, 12, 44, 512_000_000))
        );
        let base = nanos(2024, 3, 5, 9, 12, 44, 0);
        assert_eq!(
            detect_timestamp("2024-03-05T09:12:44+13:00 x"),
            Some(base - 13 * 3_600_000_000_000)
        );
        assert_eq!(
            detect_timestamp("2024-03-05T09:12:44-0530 x"),
            Some(base + 5 * 3_600_000_000_000 + 30 * 60_000_000_000)
        );
        assert_eq!(detect_timestamp("2024-03-05T09:12:44 x"), Some(base));
        assert_eq!(detect_timestamp("2024-03-05t09:12:44Z x"), Some(base));
    }

    #[test]
    fn timestamp_fractions() {
        let base = nanos(2024, 3, 5, 9, 12, 44, 0);
        assert_eq!(
            detect_timestamp("2024-03-05T09:12:44.5Z"),
            Some(base + 500_000_000)
        );
        assert_eq!(
            detect_timestamp("2024-03-05T09:12:44.123456789Z"),
            Some(base + 123_456_789)
        );
        // Digits past nanosecond precision are dropped, not rounded.
        assert_eq!(
            detect_timestamp("2024-03-05T09:12:44.1234567891234Z"),
            Some(base + 123_456_789)
        );
        assert_eq!(
            detect_timestamp("2024-03-05T09:12Z"),
            Some(base - 44_000_000_000)
        );
    }

    #[test]
    fn timestamp_python_comma_fraction() {
        assert_eq!(
            detect_timestamp(PYTHON),
            Some(nanos(2024, 3, 5, 9, 12, 44, 512_000_000))
        );
    }

    #[test]
    fn timestamp_syslog_and_logcat_assume_the_current_year() {
        // The parser caches this once per process. Reading a fresh Utc::now()
        // here instead would disagree with it across a year rollover.
        let y = current_year();
        assert_eq!(detect_timestamp(SYSLOG), Some(nanos(y, 3, 5, 9, 12, 44, 0)));
        assert_eq!(
            detect_timestamp(LOGCAT),
            Some(nanos(y, 3, 5, 9, 12, 44, 512_000_000))
        );
        assert_eq!(
            detect_timestamp("Dec 25 23:59:59 host app: x"),
            Some(nanos(y, 12, 25, 23, 59, 59, 0))
        );
    }

    #[test]
    fn timestamp_json() {
        assert_eq!(
            detect_timestamp(JSON),
            Some(nanos(2026, 1, 1, 0, 0, 0, 57_000_000))
        );
        assert_eq!(
            detect_timestamp(r#"{"time":"2024-03-05T09:12:44Z","msg":"x"}"#),
            Some(nanos(2024, 3, 5, 9, 12, 44, 0))
        );
        // Bare epoch numbers, unit guessed from magnitude.
        assert_eq!(
            detect_timestamp(r#"{"ts":1709629964,"msg":"x"}"#),
            Some(1_709_629_964_000_000_000)
        );
        assert_eq!(
            detect_timestamp(r#"{"ts":1709629964512,"msg":"x"}"#),
            Some(1_709_629_964_512_000_000)
        );
        assert_eq!(
            detect_timestamp(r#"{"ts":1709629964512345678,"msg":"x"}"#),
            Some(1_709_629_964_512_345_678)
        );
        // A timestamp shaped string under some other key is not the line time.
        assert_eq!(detect_timestamp(r#"{"msg":"2024-03-05T09:12:44Z"}"#), None);
    }

    #[test]
    fn timestamp_absent_or_invalid() {
        assert_eq!(detect_timestamp(PLAIN), None);
        assert_eq!(detect_timestamp(""), None);
        assert_eq!(detect_timestamp("2024-13-45 09:12:44 boom"), None);
        assert_eq!(detect_timestamp("2024-02-30T00:00:00Z"), None);
        assert_eq!(detect_timestamp("2024-03-05T99:99:99Z"), None);
        assert_eq!(detect_timestamp("99999-01-01T00:00:00Z"), None);
        assert_eq!(detect_timestamp("Mar 5"), None);
        assert_eq!(detect_timestamp("03-05 not a time"), None);
    }

    // ---------------------------------------------------------- format detect

    #[test]
    fn detect_each_format() {
        assert_eq!(detect_format(&[CARDAX, CARDAX]), LogFormat::Cardax);
        assert_eq!(detect_format(&[ISO, ISO]), LogFormat::Iso8601);
        assert_eq!(detect_format(&[JSON, JSON]), LogFormat::Json);
        assert_eq!(detect_format(&[SYSLOG, SYSLOG]), LogFormat::Syslog);
        assert_eq!(detect_format(&[LOGCAT, LOGCAT]), LogFormat::Logcat);
        assert_eq!(detect_format(&[PYTHON, PYTHON]), LogFormat::PythonLogging);
        assert_eq!(detect_format(&[PLAIN, PLAIN]), LogFormat::Plain);
    }

    #[test]
    fn detect_format_ignores_continuation_lines() {
        let sample = [
            CARDAX,
            "   at Cardax.Data.SqlSession.Execute(String sql)",
            "--- End of stack trace from previous location ---",
            CARDAX,
        ];
        assert_eq!(detect_format(&sample), LogFormat::Cardax);
    }

    #[test]
    fn detect_format_takes_the_majority() {
        let sample = [PLAIN, JSON, JSON, ISO];
        assert_eq!(detect_format(&sample), LogFormat::Json);
    }

    #[test]
    fn detect_format_on_nothing() {
        assert_eq!(detect_format(&[]), LogFormat::Plain);
        assert_eq!(detect_format(&["", "   ", "\t"]), LogFormat::Plain);
    }

    #[test]
    fn detect_format_iso_without_a_thread_field() {
        assert_eq!(
            detect_format(&["2024-03-05 09:12:44.512 ERROR boom"]),
            LogFormat::Iso8601
        );
    }

    // ------------------------------------------------------------------ parse

    #[test]
    fn parse_cardax_line() {
        let p = checked(CARDAX, LogFormat::Cardax);
        assert_eq!(p.level, Some(Level::Fatal));
        assert_eq!(p.timestamp, Some(1_767_225_600_001_000_000));
        assert_eq!(text(CARDAX, &p, K::Timestamp), ["2026-01-01 00:00:00.001"]);
        assert_eq!(text(CARDAX, &p, K::Thread), ["[Worker-17]"]);
        assert_eq!(text(CARDAX, &p, K::Level), ["FATAL"]);
        assert_eq!(text(CARDAX, &p, K::Logger), ["Cardax.Data.MigrationRunner"]);
        assert_eq!(text(CARDAX, &p, K::Key), ["req"]);
        assert_eq!(text(CARDAX, &p, K::Value), ["15a8ab82"]);
        assert_eq!(text(CARDAX, &p, K::Message), ["NEEDLE-00000000 marker"]);
    }

    const COMMA_DELIMITED: &str =
        "2026-09-08 10:18:18:146, [14892:1], WARN, AppHostUiProvider.LoadViewers gave up";

    #[test]
    fn parse_colon_fraction_and_comma_separated_fields() {
        let p = checked(COMMA_DELIMITED, LogFormat::Iso8601);
        assert_eq!(p.level, Some(Level::Warn));
        assert_eq!(
            p.timestamp,
            Some(nanos(2026, 9, 8, 10, 18, 18, 146_000_000))
        );
        assert_eq!(
            text(COMMA_DELIMITED, &p, K::Timestamp),
            ["2026-09-08 10:18:18:146"]
        );
        assert_eq!(text(COMMA_DELIMITED, &p, K::Thread), ["[14892:1]"]);
        assert_eq!(text(COMMA_DELIMITED, &p, K::Level), ["WARN"]);
    }

    #[test]
    fn a_colon_fraction_needs_a_full_millisecond_run() {
        // `:1` opens the next field, so the stamp ends at the seconds.
        let line = "2026-09-08 10:18:18:1 rest";
        let p = parse_line(line, LogFormat::Iso8601);
        assert_eq!(text(line, &p, K::Timestamp), ["2026-09-08 10:18:18"]);
    }

    #[test]
    fn parse_iso_line() {
        let p = checked(ISO, LogFormat::Iso8601);
        assert_eq!(p.level, Some(Level::Error));
        assert_eq!(p.timestamp, Some(nanos(2024, 3, 5, 9, 12, 44, 512_000_000)));
        assert_eq!(text(ISO, &p, K::Timestamp), ["2024-03-05T09:12:44.512Z"]);
        assert_eq!(text(ISO, &p, K::Level), ["ERROR"]);
        assert_eq!(text(ISO, &p, K::Logger), ["[api]"]);
        assert_eq!(text(ISO, &p, K::Message), ["request failed"]);
        assert_eq!(text(ISO, &p, K::Key), ["status"]);
        assert_eq!(text(ISO, &p, K::Number), ["500"]);
    }

    #[test]
    fn parse_json_line() {
        let p = checked(JSON, LogFormat::Json);
        assert_eq!(p.level, Some(Level::Debug));
        assert_eq!(p.timestamp, Some(nanos(2026, 1, 1, 0, 0, 0, 57_000_000)));
        assert_eq!(
            text(JSON, &p, K::Key),
            [
                r#""ts""#,
                r#""level""#,
                r#""logger""#,
                r#""msg""#,
                r#""durationMs""#
            ]
        );
        assert_eq!(
            text(JSON, &p, K::Timestamp),
            [r#""2026-01-01T00:00:00.057Z""#]
        );
        assert_eq!(text(JSON, &p, K::Level), [r#""debug""#]);
        assert_eq!(text(JSON, &p, K::StringLit), [r#""X""#]);
        assert_eq!(text(JSON, &p, K::Message), [r#""done""#]);
        assert_eq!(text(JSON, &p, K::Number), ["3370"]);
        assert_eq!(kinds(&p).first(), Some(&K::Punct));
    }

    #[test]
    fn parse_json_nested_and_literals() {
        let line = r#"{"a":{"b":[1,2,true]},"level":"warn","ok":null}"#;
        let p = checked(line, LogFormat::Json);
        assert_eq!(p.level, Some(Level::Warn));
        assert_eq!(text(line, &p, K::Number), ["1", "2"]);
        assert_eq!(text(line, &p, K::Value), ["true", "null"]);
        assert_eq!(
            text(line, &p, K::Key),
            [r#""a""#, r#""b""#, r#""level""#, r#""ok""#]
        );
    }

    // ------------------------------------------------- common log format

    #[test]
    fn the_common_log_format_stamp_parses_with_its_offset() {
        assert_eq!(
            detect_timestamp("18/Sep/2026:00:40:22 +0000"),
            Some(nanos(2026, 9, 18, 0, 40, 22, 0))
        );
        // +1300 means the same instant is 13 hours earlier in UTC.
        assert_eq!(
            detect_timestamp("18/Sep/2026:00:40:22 +1300"),
            Some(nanos(2026, 9, 17, 11, 40, 22, 0))
        );
        assert_eq!(
            detect_timestamp("18/Sep/2026:00:40:22 -0530"),
            Some(nanos(2026, 9, 18, 6, 10, 22, 0))
        );
    }

    #[test]
    fn an_api_gateway_access_line_gives_up_its_request_time() {
        // The stamp is a string inside JSON, under a key of its own.
        let line = r#"  {	"requestTime": "18/Sep/2026:00:40:22 +0000",	"status": 200}"#;
        assert_eq!(
            detect_timestamp(line),
            Some(nanos(2026, 9, 18, 0, 40, 22, 0))
        );
    }

    #[test]
    fn a_common_log_stamp_with_no_offset_is_read_as_utc() {
        assert_eq!(
            detect_timestamp("18/Sep/2026:00:40:22"),
            Some(nanos(2026, 9, 18, 0, 40, 22, 0))
        );
    }

    #[test]
    fn a_nonsense_offset_is_refused_rather_than_wrapped() {
        // 99 hours is not a zone, so the offset is left off the stamp.
        assert_eq!(
            detect_timestamp("18/Sep/2026:00:40:22 +9900"),
            Some(nanos(2026, 9, 18, 0, 40, 22, 0))
        );
    }

    // ----------------------------------------------------- zone confidence

    #[test]
    fn a_stamp_carrying_its_zone_is_known_to_be_absolute() {
        for line in [
            "2026-09-18T00:46:28Z rest",
            "2026-09-18T00:46:28+13:00 rest",
            "18/Sep/2026:00:40:22 +0000",
            r#"{"timestamp":1789692022189}"#,
        ] {
            assert!(timestamp_has_zone(line), "{line}");
        }
    }

    #[test]
    fn a_bare_wall_clock_is_known_not_to_carry_a_zone() {
        for line in [
            "2026-09-18 00:46:28 rest",
            "2026-01-01 00:00:00.001 [Worker-17] FATAL x",
        ] {
            assert!(!timestamp_has_zone(line), "{line}");
        }
    }

    #[test]
    fn a_line_with_no_stamp_carries_no_zone_either() {
        assert!(!timestamp_has_zone("just some text"));
    }

    #[test]
    fn a_custom_format_tokenises_its_named_fields() {
        // Installed here rather than through the registry, which is set once
        // per process and would make this test depend on running first.
        let format = crate::custom::CustomFormat::new(
            "house",
            r"^(?<timestamp>\S+) (?<level>\w+) \[(?<thread>[^\]]+)\] (?<logger>\S+): (?<message>.*)$",
        )
        .expect("valid pattern");
        let line = "2026-01-31T09:12:44Z WARN [pool-3] app.Store: disk nearly full";

        let fields = format.fields(line.as_bytes()).expect("a match");
        let text = |span: (usize, usize)| &line[span.0..span.1];
        assert_eq!(
            detect_timestamp(text(fields.timestamp.unwrap())),
            Some(nanos(2026, 1, 31, 9, 12, 44, 0))
        );
        assert_eq!(detect_level(text(fields.level.unwrap())), Some(Level::Warn));
        assert_eq!(text(fields.thread.unwrap()), "pool-3");
        assert_eq!(text(fields.logger.unwrap()), "app.Store");
        assert_eq!(text(fields.message.unwrap()), "disk nearly full");
    }

    #[test]
    fn a_custom_index_with_nothing_behind_it_falls_back_to_plain() {
        // Index 200 is never installed, so this is the damaged-config case.
        let p = checked(PLAIN, LogFormat::Custom(200));
        assert_eq!(p.timestamp, None);
        assert!(!p.tokens.is_empty());
    }

    #[test]
    fn parse_syslog_line() {
        let p = checked(SYSLOG, LogFormat::Syslog);
        assert_eq!(p.level, None);
        assert!(p.timestamp.is_some());
        assert_eq!(text(SYSLOG, &p, K::Timestamp), ["Mar  5 09:12:44"]);
        assert_eq!(text(SYSLOG, &p, K::Logger), ["hostname", "sshd"]);
        assert_eq!(text(SYSLOG, &p, K::Thread), ["[1234]"]);
        assert_eq!(text(SYSLOG, &p, K::Message), ["Accepted password for root"]);
    }

    #[test]
    fn parse_logcat_line() {
        let p = checked(LOGCAT, LogFormat::Logcat);
        assert_eq!(p.level, Some(Level::Warn));
        assert!(p.timestamp.is_some());
        assert_eq!(text(LOGCAT, &p, K::Timestamp), ["03-05 09:12:44.512"]);
        assert_eq!(text(LOGCAT, &p, K::Number), ["1234", "5678"]);
        assert_eq!(text(LOGCAT, &p, K::Level), ["W"]);
        assert_eq!(text(LOGCAT, &p, K::Logger), ["ActivityManager"]);
        assert_eq!(text(LOGCAT, &p, K::Message), ["Slow operation"]);
    }

    #[test]
    fn parse_python_line() {
        let p = checked(PYTHON, LogFormat::PythonLogging);
        assert_eq!(p.level, Some(Level::Warn));
        assert_eq!(p.timestamp, Some(nanos(2024, 3, 5, 9, 12, 44, 512_000_000)));
        assert_eq!(text(PYTHON, &p, K::Timestamp), ["2024-03-05 09:12:44,512"]);
        assert_eq!(text(PYTHON, &p, K::Logger), ["myapp.module"]);
        assert_eq!(text(PYTHON, &p, K::Level), ["WARNING"]);
        assert_eq!(text(PYTHON, &p, K::Message), ["disk nearly full"]);
        assert_eq!(text(PYTHON, &p, K::Punct), ["-", "-", "-"]);
    }

    #[test]
    fn parse_plain_line() {
        let p = checked(PLAIN, LogFormat::Plain);
        assert_eq!(p.level, None);
        assert_eq!(p.timestamp, None);
        assert_eq!(text(PLAIN, &p, K::Message), [PLAIN]);
    }

    #[test]
    fn parse_plain_still_finds_a_level_and_time() {
        let line = "2024-03-05T09:12:44Z something ERROR happened id=7";
        let p = checked(line, LogFormat::Plain);
        assert_eq!(p.level, Some(Level::Error));
        assert_eq!(p.timestamp, Some(nanos(2024, 3, 5, 9, 12, 44, 0)));
        assert_eq!(text(line, &p, K::Key), ["id"]);
        assert_eq!(text(line, &p, K::Number), ["7"]);
    }

    #[test]
    fn parse_key_value_pairs() {
        let line = "2024-03-05T09:12:44Z INFO done a=1 b=-2.5 c=hello d=\"two words\" e=";
        let p = checked(line, LogFormat::Iso8601);
        assert_eq!(text(line, &p, K::Key), ["a", "b", "c", "d"]);
        assert_eq!(text(line, &p, K::Number), ["1", "-2.5"]);
        assert_eq!(text(line, &p, K::Value), ["hello"]);
        assert_eq!(text(line, &p, K::StringLit), ["\"two words\""]);
    }

    #[test]
    fn parse_cardax_without_a_thread_field() {
        let line = "2026-01-01 00:00:00.001 INFO  Cardax.Web.ApiGateway - all good";
        let p = checked(line, LogFormat::Cardax);
        assert_eq!(p.level, Some(Level::Info));
        assert_eq!(text(line, &p, K::Logger), ["Cardax.Web.ApiGateway"]);
        assert_eq!(text(line, &p, K::Message), ["all good"]);
    }

    #[test]
    fn parse_sample_lines_under_every_format() {
        for line in [CARDAX, ISO, JSON, SYSLOG, LOGCAT, PYTHON, PLAIN] {
            for f in ALL_FORMATS {
                checked(line, f);
            }
        }
    }

    // ---------------------------------------------------------------- garbage

    #[test]
    fn empty_and_blank_input() {
        for line in ["", " ", "\t\t", "   \r"] {
            for f in ALL_FORMATS {
                let p = checked(line, f);
                assert_eq!(p.level, None);
                assert_eq!(p.timestamp, None);
            }
            assert_eq!(detect_level(line), None);
            assert_eq!(detect_timestamp(line), None);
        }
    }

    #[test]
    fn malformed_and_truncated_input() {
        let lines = [
            "{",
            "{\"",
            "{\"ts\"",
            "{\"ts\":",
            "{\"ts\":\"2026-01-01T00:00",
            "}{][,,::\"\"",
            "{\"a\":\"\\\"}",
            "2026-01-01 00:00:00.0",
            "2026-01-",
            "[[[[[[",
            "]]]]]]",
            "= = = a= =b",
            "\u{0}\u{1}\u{2}\u{7f}",
            "----",
            "Mar",
            "03-",
            "level=",
            "\"level\":\"",
        ];
        for line in lines {
            for f in ALL_FORMATS {
                checked(line, f);
            }
            let _ = detect_level(line);
            let _ = detect_timestamp(line);
            let _ = detect_format(&[line]);
        }
    }

    #[test]
    fn multi_byte_utf8_tokens_land_on_char_boundaries() {
        let lines = [
            "2026-01-01 00:00:00.001 [Wörker-17] FATAL Cardax.Dätä - 日本語のメッセージ req=aé1",
            "{\"ts\":\"2026-01-01T00:00:00.057Z\",\"level\":\"debug\",\"msg\":\"日本語\"}",
            "03-05 09:12:44.512  1 2 W Tåg: emoji 🎉 here",
            "Mar  5 09:12:44 hôte sshd[1]: mot de passe accepté",
            "2024-03-05 09:12:44,512 - módulo - WARNING - año",
            "🎉🎉🎉 no structure 🎉🎉🎉",
        ];
        for line in lines {
            for f in ALL_FORMATS {
                checked(line, f);
            }
        }
    }

    #[test]
    fn multi_byte_prefix_does_not_shift_tokens() {
        let line = "héllo wörld key=välue";
        let p = checked(line, LogFormat::Plain);
        assert_eq!(text(line, &p, K::Key), ["key"]);
        assert_eq!(text(line, &p, K::Value), ["välue"]);
        assert_eq!(text(line, &p, K::Message), ["héllo wörld"]);
    }

    #[test]
    fn very_long_lines() {
        let long = format!(
            "2026-01-01 00:00:00.001 [Worker-17] FATAL Cardax.X - {}",
            "a=1 ".repeat(50_000)
        );
        let p = checked(&long, LogFormat::Cardax);
        assert_eq!(p.level, Some(Level::Fatal));
        assert!(p.tokens.last().unwrap().end as usize <= MAX_TOKENIZE_BYTES);

        let blob = "x".repeat(500_000);
        for f in ALL_FORMATS {
            checked(&blob, f);
        }
        assert_eq!(detect_level(&blob), None);
    }

    #[test]
    fn long_multi_byte_line_is_cut_on_a_char_boundary() {
        let line = "日".repeat(30_000);
        for f in ALL_FORMATS {
            checked(&line, f);
        }
    }

    #[test]
    fn deeply_nested_json_does_not_panic() {
        let line = format!("{}1{}", "[".repeat(200), "]".repeat(200));
        checked(&line, LogFormat::Json);
        let objs = format!("{}\"a\":1{}", "{".repeat(200), "}".repeat(200));
        checked(&objs, LogFormat::Json);
    }
}
