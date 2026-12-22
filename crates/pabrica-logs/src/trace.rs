//! Following one request across every log it touched.
//!
//! A request through a stack like
//!
//! ```text
//! CloudFront -> WAF -> API Gateway -> login lambda -> Command Centre gateway
//! ```
//!
//! is not held together by one id. CloudFront writes `x-edge-request-id`, API
//! Gateway writes its own `requestId`, the lambda writes another, and the app
//! may carry a correlation id of its own. No single value spans the chain.
//!
//! What does hold it together is overlap. A hop that sits between two others
//! usually logs both ids on one line, so the ids form a chain: start from the
//! one you have, take every id found beside it, look those up, and repeat. This
//! module supplies the pieces for that walk, and turns what it finds into the
//! hops a waterfall draws.

use crate::parse::{self, Level, LogFormat};
use std::collections::BTreeSet;

/// Key names whose value is worth following a request by.
///
/// Ordered roughly outside-in, so the id nearest the edge is tried first when
/// a line carries several.
pub const DEFAULT_KEYS: &[&str] = &[
    "x-amz-cf-id",
    "x-edge-request-id",
    "x-amzn-trace-id",
    "x-amzn-requestid",
    "extendedrequestid",
    "requestid",
    "request-id",
    "req",
    "traceparent",
    "traceid",
    "trace-id",
    "correlationid",
    "correlation-id",
    "x-correlation-id",
    "spanid",
];

/// Shortest value taken seriously as an id.
///
/// Below this it is a status code, a port or a counter, and following it would
/// drag in every unrelated line that happens to share the number.
const MIN_ID_CHARS: usize = 8;

/// Longest value taken as an id, so a whole base64 body is never chased.
const MAX_ID_CHARS: usize = 200;

/// How a hop ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Reported success, so the request got through this hop.
    Ok,
    /// Reported a failure, which is where to look first.
    Failed,
    /// Nothing in the lines said either way.
    Unknown,
}

/// Every real zone offset is a whole number of quarter hours, India's +05:30
/// and Chatham's +12:45 included. A gap that lands on one of those to the
/// second is a clock misread rather than elapsed time.
const QUARTER_HOUR_NANOS: i64 = 15 * 60 * 1_000_000_000;

/// How far off an exact quarter hour a gap may be and still look deliberate.
const ZONE_SLOP_NANOS: i64 = 2 * 1_000_000_000;

/// Smallest gap worth suspecting of being a zone mistake. Below a quarter hour
/// there is no offset it could be.
const ZONE_MIN_NANOS: i64 = QUARTER_HOUR_NANOS - ZONE_SLOP_NANOS;

/// Whether a gap between two lines looks like a timezone mistake rather than
/// time actually passing, and by how many minutes if so.
///
/// Two services logging the same request cannot really be an exact number of
/// quarter hours apart. When they appear to be, one of the two stamps carried
/// no zone and was read as UTC when it was not.
pub fn looks_like_zone_offset(nanos: i64) -> Option<i64> {
    let gap = nanos.abs();
    if gap < ZONE_MIN_NANOS {
        return None;
    }
    let remainder = gap % QUARTER_HOUR_NANOS;
    let off_by = remainder.min(QUARTER_HOUR_NANOS - remainder);
    (off_by <= ZONE_SLOP_NANOS).then(|| {
        // Rounded to the nearest quarter hour, which is the offset it looks like.
        let quarters = (gap + QUARTER_HOUR_NANOS / 2) / QUARTER_HOUR_NANOS;
        quarters * 15
    })
}

/// How two hops came to be in the same trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// A value both lines carry. Certain.
    Id(String),
    /// Nothing shared, so it was matched on these attributes and the clock.
    /// A guess, and drawn as one.
    Inferred { by: String, gap_nanos: i64 },
}

impl Link {
    /// Whether this link is certain, which decides how it is drawn.
    pub fn is_certain(&self) -> bool {
        matches!(self, Link::Id(_))
    }

    /// What to say joined the two hops.
    pub fn describe(&self) -> String {
        match self {
            Link::Id(id) => format!("id {id}"),
            Link::Inferred { by, gap_nanos } => {
                format!(
                    "inferred from {by}, {} apart",
                    crate::fmt_gap(*gap_nanos).trim()
                )
            }
        }
    }
}

/// One line belonging to a trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Index into the caller's list of sources.
    pub source: u16,
    pub line: u32,
    pub timestamp: Option<i64>,
    pub outcome: Outcome,
    /// What said so: a status code, a WAF action, an error word.
    pub detail: Option<String>,
}

/// How close two lines must be to be taken for the same request when nothing
/// but the clock and the client join them.
///
/// Two seconds, because a request crossing an edge, a firewall and a gateway
/// is logged by each within that, and widening it is what makes two different
/// requests from one client look like the same one.
pub const INFER_WINDOW_NANOS: i64 = 2 * 1_000_000_000;

/// A line already in the trace, for matching others against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    pub timestamp: i64,
    /// Client addresses this line names.
    pub addresses: Vec<String>,
}

/// A line that might belong to the trace, in a log sharing no id with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub line: u32,
    pub timestamp: Option<i64>,
    pub addresses: Vec<String>,
}

/// Whether one candidate is the same request as exactly one anchor.
///
/// Refused unless a single anchor is close enough and shares an address. Two
/// candidates is a guess between them, and a wrong link is worse than none, so
/// nothing is returned. A gap that looks like a zone offset is refused too, and
/// says so, because that is a misread clock rather than a slow hop.
pub fn infer_link(
    anchors: &[Anchor],
    candidate: &Candidate,
    window_nanos: i64,
) -> Result<Option<Link>, String> {
    let Some(at) = candidate.timestamp else {
        return Ok(None);
    };
    if candidate.addresses.is_empty() {
        return Ok(None);
    }

    let mut near: Vec<(&Anchor, i64)> = Vec::new();
    let mut zone_suspect: Option<i64> = None;
    for anchor in anchors {
        if !anchor
            .addresses
            .iter()
            .any(|a| candidate.addresses.contains(a))
        {
            continue;
        }
        let gap = at - anchor.timestamp;
        if gap.abs() <= window_nanos {
            near.push((anchor, gap));
        } else if let Some(minutes) = looks_like_zone_offset(gap) {
            zone_suspect = Some(minutes);
        }
    }

    match near.len() {
        1 => {
            let (_, gap) = near[0];
            Ok(Some(Link::Inferred {
                by: format!("client {}", candidate.addresses.join(", ")),
                gap_nanos: gap,
            }))
        }
        0 => match zone_suspect {
            Some(minutes) => Err(format!(
                "a line for the same client is exactly {minutes} minutes away, \
                 which is a zone offset rather than elapsed time. Check what zone \
                 each log writes in under View then \"Times in the file are\"."
            )),
            None => Ok(None),
        },
        // More than one, so which is the same request cannot be told apart.
        _ => Ok(None),
    }
}

/// Client addresses a line names, for matching two logs that share no id.
///
/// A W3C line is asked for its `c-ip` column, since that is the client rather
/// than one of the proxies. Anything else has its IPv4 addresses read off it.
pub fn addresses_of(line: &str, format: LogFormat) -> Vec<String> {
    if let LogFormat::W3c(index) = format {
        if let Some(layout) = crate::w3c::layout(index) {
            if let Some(ip) = layout.value(line, "c-ip") {
                return ipv4s(ip);
            }
        }
    }
    // A named field first, which is what a structured log writes.
    for key in ["sourceip", "clientip", "ip", "c-ip", "remoteaddr"] {
        let found: Vec<String> = values_for_key(line, key)
            .iter()
            .flat_map(|v| ipv4s(v))
            .collect();
        if !found.is_empty() {
            return found;
        }
    }
    ipv4s(line)
}

/// Every dotted-quad in a string, each octet checked so a version number is
/// not read as an address.
fn ipv4s(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() || (i > 0 && is_address_byte(bytes[i - 1])) {
            i += 1;
            continue;
        }
        let start = i;
        let mut end = i;
        while end < bytes.len() && is_address_byte(bytes[end]) {
            end += 1;
        }
        let word = &text[start..end];
        if is_ipv4(word) {
            out.push(word.to_string());
        }
        i = end.max(start + 1);
    }
    out.dedup();
    out
}

fn is_address_byte(b: u8) -> bool {
    b.is_ascii_digit() || b == b'.'
}

/// Four octets, each 0 to 255, and no leading zeros beyond a bare `0`.
fn is_ipv4(word: &str) -> bool {
    let mut parts = 0;
    for part in word.split('.') {
        parts += 1;
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        if part.len() > 1 && part.starts_with('0') {
            return false;
        }
        if part.parse::<u16>().unwrap_or(256) > 255 {
            return false;
        }
    }
    parts == 4
}

/// One service the request passed through, as a waterfall draws it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hop {
    pub source: u16,
    /// Earliest and latest moment seen here, which spans the call and its
    /// return when both were logged.
    pub first: i64,
    pub last: i64,
    /// Lines belonging to this hop, in the order they were logged.
    pub lines: Vec<u32>,
    pub outcome: Outcome,
    pub detail: Option<String>,
}

impl Hop {
    /// How long this hop took, in nanoseconds.
    pub fn nanos(&self) -> i64 {
        (self.last - self.first).max(0)
    }
}

/// Whether a value is worth following as an id.
///
/// Length rules most of it out. A value that is all digits is a count, a port
/// or a status, so it is rejected however long it is.
pub fn looks_like_id(value: &str) -> bool {
    let chars = value.chars().count();
    if !(MIN_ID_CHARS..=MAX_ID_CHARS).contains(&chars) {
        return false;
    }
    if value.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    // At least one digit or dash, which every generated id has and an ordinary
    // English word does not.
    value.bytes().any(|b| b.is_ascii_digit() || b == b'-')
}

/// Every id on one line, in the order the keys are listed.
///
/// A W3C line keeps its ids in named columns rather than in `key=value` pairs,
/// so the layout is asked instead of the line being scanned.
pub fn ids_of(line: &str, format: LogFormat, keys: &[&str]) -> Vec<String> {
    let mut found = BTreeSet::new();
    if let LogFormat::W3c(index) = format {
        if let Some(layout) = crate::w3c::layout(index) {
            for column in crate::w3c::ID_COLUMNS {
                if let Some(value) = layout.value(line, column) {
                    if looks_like_id(value) {
                        found.insert(value.to_string());
                    }
                }
            }
            return found.into_iter().collect();
        }
    }
    for key in keys {
        for value in values_for_key(line, key) {
            if looks_like_id(&value) {
                found.insert(value);
            }
        }
    }
    found.into_iter().collect()
}

/// Every value written against one key on a line, since a line can carry the
/// same key twice, for instance in a header list and again in a message.
fn values_for_key(line: &str, key: &str) -> Vec<String> {
    let bytes = line.as_bytes();
    let kb = key.as_bytes();
    if kb.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut start = 0;
    while start + kb.len() <= bytes.len() {
        // A key must start a word, so `id` inside `reqId` is not a key.
        let boundary = start == 0 || !is_word_byte(bytes[start - 1]);
        if boundary && bytes[start..start + kb.len()].eq_ignore_ascii_case(kb) {
            if let Some(value) = value_after(bytes, start + kb.len()) {
                out.push(value);
            }
        }
        start += 1;
    }
    out
}

/// Reads the value written after a key match ending at `key_end`.
fn value_after(bytes: &[u8], key_end: usize) -> Option<String> {
    let mut i = key_end;
    // A JSON key is quoted, so step past its closing quote first.
    if matches!(bytes.get(i), Some(b'"') | Some(b'\'')) {
        i += 1;
    }
    let before = i;
    while matches!(bytes.get(i), Some(b' ') | Some(b'\t')) {
        i += 1;
    }
    let had_space = i > before;
    match bytes.get(i) {
        Some(b'=') | Some(b':') => {
            i += 1;
            while matches!(bytes.get(i), Some(b' ') | Some(b'\t')) {
                i += 1;
            }
        }
        // `[reqId abc123]` separates key from value with nothing but a space.
        _ if had_space => {}
        _ => return None,
    }
    let quoted = matches!(bytes.get(i), Some(b'"') | Some(b'\''));
    if quoted {
        i += 1;
    }
    let start = i;
    while matches!(bytes.get(i), Some(c) if is_id_byte(*c)) {
        i += 1;
    }
    (i > start).then(|| String::from_utf8_lossy(&bytes[start..i]).into_owned())
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Bytes an id can be made of. Base64 padding and the base64url alphabet are
/// included, because CloudFront request ids end in `==` and AWS ids are full of
/// dashes and underscores.
fn is_id_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'=' | b'+' | b':' | b'@')
}

/// One regex pattern matching any of these ids.
///
/// A round of chaining searches every file once for all the ids it is chasing,
/// rather than once per id, so this is what it compiles. Every id is escaped,
/// because a CloudFront id ends in `==` and can carry `+`.
pub fn alternation_pattern(ids: &[String]) -> String {
    ids.iter()
        .map(|id| regex::escape(id))
        .collect::<Vec<_>>()
        .join("|")
}

/// Words a line uses when something went wrong, checked without case.
const FAILURE_WORDS: [&str; 8] = [
    "\"block\"",
    "task timed out",
    "errortype",
    "unhandled",
    "exception",
    "traceback",
    "internal server error",
    "access denied",
];

/// Whether a line reports a failure, and what said so.
///
/// A W3C line is judged by its status column. Everything else is judged by its
/// severity, then by the words it uses.
pub fn outcome_of(line: &str, format: LogFormat) -> (Outcome, Option<String>) {
    if let LogFormat::W3c(index) = format {
        if let Some(layout) = crate::w3c::layout(index) {
            return match layout.status(line) {
                Some(status) => (outcome_of_status(status), Some(status.to_string())),
                None => (Outcome::Unknown, None),
            };
        }
    }

    // A JSON status, which is how API Gateway and most services write one.
    if let Some(status) = json_status(line) {
        return (outcome_of_status(&status), Some(status));
    }

    match parse::detect_level(line) {
        Some(Level::Error) | Some(Level::Fatal) => {
            return (Outcome::Failed, Some("ERROR".to_string()))
        }
        Some(Level::Warn) => return (Outcome::Unknown, Some("WARN".to_string())),
        Some(_) => return (Outcome::Ok, None),
        None => {}
    }

    let lowered = line.to_ascii_lowercase();
    for word in FAILURE_WORDS {
        if lowered.contains(word) {
            return (Outcome::Failed, Some(word.trim_matches('"').to_string()));
        }
    }
    (Outcome::Unknown, None)
}

/// A status code is a failure from 400 up. A 401 on a login is the answer the
/// trace was opened to find, so client errors count as failures rather than
/// being waved through.
fn outcome_of_status(status: &str) -> Outcome {
    if status.eq_ignore_ascii_case("error") || status.eq_ignore_ascii_case("block") {
        return Outcome::Failed;
    }
    match status.parse::<u16>() {
        Ok(code) if code >= 400 => Outcome::Failed,
        Ok(_) => Outcome::Ok,
        Err(_) => Outcome::Unknown,
    }
}

/// A `"status": 500` or `status=500` written anywhere in the line.
fn json_status(line: &str) -> Option<String> {
    for key in ["\"status\"", "\"statuscode\"", "\"sc-status\"", "status"] {
        for value in values_for_key(line, key.trim_matches('"')) {
            if value.len() == 3 && value.bytes().all(|b| b.is_ascii_digit()) {
                return Some(value);
            }
        }
    }
    None
}

/// Groups entries into one hop per source, ordered by when each was first seen.
///
/// A hop fails when any line in it failed, because one bad response is what the
/// trace was opened to find and it must not be averaged away by the good ones.
pub fn hops(entries: &[Entry]) -> Vec<Hop> {
    let mut hops: Vec<Hop> = Vec::new();
    for entry in entries {
        let at = match hops.iter().position(|h| h.source == entry.source) {
            Some(at) => at,
            None => {
                hops.push(Hop {
                    source: entry.source,
                    first: i64::MAX,
                    last: i64::MIN,
                    lines: Vec::new(),
                    outcome: Outcome::Unknown,
                    detail: None,
                });
                hops.len() - 1
            }
        };
        let hop = &mut hops[at];
        hop.lines.push(entry.line);
        if let Some(at) = entry.timestamp {
            hop.first = hop.first.min(at);
            hop.last = hop.last.max(at);
        }
        if entry.outcome == Outcome::Failed && hop.outcome != Outcome::Failed {
            hop.outcome = Outcome::Failed;
            hop.detail = entry.detail.clone();
        } else if hop.outcome == Outcome::Unknown && entry.outcome == Outcome::Ok {
            hop.outcome = Outcome::Ok;
            hop.detail = hop.detail.take().or_else(|| entry.detail.clone());
        }
    }

    // A hop nothing was timestamped in keeps a usable span rather than the
    // sentinels it was seeded with.
    for hop in &mut hops {
        if hop.first > hop.last {
            hop.first = 0;
            hop.last = 0;
        }
        hop.lines.sort_unstable();
        hop.lines.dedup();
    }
    hops.sort_by_key(|h| (h.first, h.source));
    hops
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEYS: &[&str] = DEFAULT_KEYS;

    fn entry(source: u16, line: u32, at: i64, outcome: Outcome) -> Entry {
        Entry {
            source,
            line,
            timestamp: Some(at),
            outcome,
            detail: None,
        }
    }

    // ------------------------------------------------------------------- ids

    #[test]
    fn a_key_value_id_is_found() {
        let ids = ids_of(
            "2026-01-01 INFO req=15a8ab82ffee marker",
            LogFormat::Plain,
            KEYS,
        );
        assert_eq!(ids, ["15a8ab82ffee"]);
    }

    #[test]
    fn a_json_id_is_found() {
        let ids = ids_of(
            r#"{"level":"info","requestId":"abc123def456","msg":"ok"}"#,
            LogFormat::Plain,
            KEYS,
        );
        assert_eq!(ids, ["abc123def456"]);
    }

    #[test]
    fn a_base64_id_keeps_its_padding() {
        let line = "x-amz-cf-id: bd6bKiDRx7ETxe6R0pPnnRsrY1BZBM4ppVGGik7CS6CYX2OwqvYI4w==";
        let ids = ids_of(line, LogFormat::Plain, KEYS);
        assert_eq!(
            ids,
            ["bd6bKiDRx7ETxe6R0pPnnRsrY1BZBM4ppVGGik7CS6CYX2OwqvYI4w=="]
        );
    }

    #[test]
    fn several_ids_on_one_line_all_come_back() {
        // This is the line that links two hops together.
        let line = r#"{"requestId":"aaaa1111bbbb","x-amzn-trace-id":"Root=1-abc-def123456"}"#;
        let ids = ids_of(line, LogFormat::Plain, KEYS);
        assert_eq!(ids.len(), 2, "{ids:?}");
        assert!(ids.contains(&"aaaa1111bbbb".to_string()));
        assert!(ids.contains(&"Root=1-abc-def123456".to_string()));
    }

    #[test]
    fn a_key_inside_a_longer_word_is_not_a_key() {
        // `req` must not match inside `prereq`.
        let ids = ids_of("prereq=12345678abc", LogFormat::Plain, KEYS);
        assert!(ids.is_empty(), "{ids:?}");
    }

    #[test]
    fn a_short_or_numeric_value_is_not_an_id() {
        assert!(!looks_like_id("500"));
        assert!(!looks_like_id("abc"));
        assert!(!looks_like_id("123456789012"));
        assert!(!looks_like_id("theresnodigitshere"));
        assert!(looks_like_id("15a8ab82ffee"));
        assert!(looks_like_id("067e6162-3b6f-4ae2-a171"));
    }

    #[test]
    fn a_line_with_no_id_gives_nothing() {
        assert!(ids_of("just some text", LogFormat::Plain, KEYS).is_empty());
    }

    // -------------------------------------------------------------- outcomes

    #[test]
    fn a_server_error_status_is_a_failure() {
        let (outcome, detail) = outcome_of(r#"{"status":500,"msg":"boom"}"#, LogFormat::Plain);
        assert_eq!(outcome, Outcome::Failed);
        assert_eq!(detail.as_deref(), Some("500"));
    }

    #[test]
    fn a_client_error_status_is_also_a_failure() {
        // A 401 on a login is the answer the trace was opened to find.
        let (outcome, _) = outcome_of(r#"{"status":401}"#, LogFormat::Plain);
        assert_eq!(outcome, Outcome::Failed);
    }

    #[test]
    fn a_success_status_passes() {
        let (outcome, _) = outcome_of(r#"{"status":200}"#, LogFormat::Plain);
        assert_eq!(outcome, Outcome::Ok);
    }

    #[test]
    fn an_error_level_is_a_failure() {
        let (outcome, detail) = outcome_of("2026-01-01 ERROR something broke", LogFormat::Plain);
        assert_eq!(outcome, Outcome::Failed);
        assert_eq!(detail.as_deref(), Some("ERROR"));
    }

    #[test]
    fn a_waf_block_is_a_failure() {
        let (outcome, detail) = outcome_of(
            r#"{"action":"BLOCK","terminatingRuleId":"x"}"#,
            LogFormat::Plain,
        );
        assert_eq!(outcome, Outcome::Failed);
        assert_eq!(detail.as_deref(), Some("block"));
    }

    #[test]
    fn a_lambda_timeout_is_a_failure() {
        let (outcome, _) = outcome_of(
            "2026-01-01T00:00:00Z abc Task timed out after 30.00 seconds",
            LogFormat::Plain,
        );
        assert_eq!(outcome, Outcome::Failed);
    }

    #[test]
    fn a_line_saying_nothing_either_way_is_unknown() {
        let (outcome, _) = outcome_of("just some text", LogFormat::Plain);
        assert_eq!(outcome, Outcome::Unknown);
    }

    // ------------------------------------------------------- zone shenanigans

    const SEC: i64 = 1_000_000_000;

    #[test]
    fn a_whole_hour_gap_looks_like_a_zone_offset() {
        assert_eq!(looks_like_zone_offset(3_600 * SEC), Some(60));
        assert_eq!(looks_like_zone_offset(-3_600 * SEC), Some(60));
        assert_eq!(looks_like_zone_offset(13 * 3_600 * SEC), Some(13 * 60));
    }

    #[test]
    fn the_half_and_quarter_hour_zones_are_caught_too() {
        // India is +05:30, Chatham is +12:45.
        assert_eq!(
            looks_like_zone_offset(5 * 3_600 * SEC + 1_800 * SEC),
            Some(330)
        );
        assert_eq!(
            looks_like_zone_offset(12 * 3_600 * SEC + 2_700 * SEC),
            Some(765)
        );
    }

    #[test]
    fn an_ordinary_gap_does_not_look_like_a_zone() {
        assert_eq!(looks_like_zone_offset(0), None);
        assert_eq!(looks_like_zone_offset(SEC), None);
        assert_eq!(looks_like_zone_offset(90 * SEC), None);
        // Twenty minutes is not a quarter-hour multiple.
        assert_eq!(looks_like_zone_offset(1_200 * SEC), None);
    }

    #[test]
    fn a_gap_a_couple_of_seconds_off_the_hour_still_looks_like_a_zone() {
        // Two clocks an hour apart will not agree to the nanosecond.
        assert_eq!(looks_like_zone_offset(3_600 * SEC + SEC), Some(60));
        assert_eq!(looks_like_zone_offset(3_600 * SEC - SEC), Some(60));
        // Ten seconds off is elapsed time, not an offset.
        assert_eq!(looks_like_zone_offset(3_600 * SEC + 10 * SEC), None);
    }

    // ------------------------------------------------------------- addresses

    #[test]
    fn a_client_address_is_read_off_a_line() {
        assert_eq!(
            addresses_of(r#"{"ip":"203.184.33.3","status":200}"#, LogFormat::Plain),
            ["203.184.33.3"]
        );
    }

    #[test]
    fn a_version_number_is_not_an_address() {
        assert!(addresses_of("running 1.2.3 build 4", LogFormat::Plain).is_empty());
        assert!(addresses_of("octet 999.1.1.1 is not one", LogFormat::Plain).is_empty());
    }

    #[test]
    fn a_line_with_no_address_gives_nothing() {
        assert!(addresses_of("nothing here", LogFormat::Plain).is_empty());
    }

    // --------------------------------------------------------- inferred links

    fn anchor(at: i64, ip: &str) -> Anchor {
        Anchor {
            timestamp: at,
            addresses: vec![ip.to_string()],
        }
    }

    fn candidate(line: u32, at: i64, ip: &str) -> Candidate {
        Candidate {
            line,
            timestamp: Some(at),
            addresses: vec![ip.to_string()],
        }
    }

    #[test]
    fn one_close_line_from_the_same_client_is_inferred() {
        let anchors = [anchor(1_000 * SEC, "203.184.33.3")];
        let link = infer_link(
            &anchors,
            &candidate(7, 1_001 * SEC, "203.184.33.3"),
            INFER_WINDOW_NANOS,
        )
        .expect("no zone trouble")
        .expect("a link");
        assert!(!link.is_certain(), "an inferred link is never certain");
        assert!(link.describe().contains("inferred"), "{}", link.describe());
        assert!(link.describe().contains("203.184.33.3"));
    }

    #[test]
    fn two_equally_close_lines_are_left_unlinked() {
        // A guess between them would be wrong half the time.
        let anchors = [
            anchor(1_000 * SEC, "203.184.33.3"),
            anchor(1_001 * SEC, "203.184.33.3"),
        ];
        let link = infer_link(
            &anchors,
            &candidate(7, 1_000 * SEC, "203.184.33.3"),
            INFER_WINDOW_NANOS,
        )
        .expect("no zone trouble");
        assert_eq!(link, None);
    }

    #[test]
    fn a_different_client_is_not_the_same_request() {
        let anchors = [anchor(1_000 * SEC, "203.184.33.3")];
        let link = infer_link(
            &anchors,
            &candidate(7, 1_000 * SEC, "10.0.0.1"),
            INFER_WINDOW_NANOS,
        )
        .expect("no zone trouble");
        assert_eq!(link, None);
    }

    #[test]
    fn a_line_outside_the_window_is_not_linked() {
        let anchors = [anchor(1_000 * SEC, "203.184.33.3")];
        let link = infer_link(
            &anchors,
            &candidate(7, 1_010 * SEC, "203.184.33.3"),
            INFER_WINDOW_NANOS,
        )
        .expect("no zone trouble");
        assert_eq!(link, None);
    }

    #[test]
    fn a_gap_of_exactly_one_zone_offset_is_reported_rather_than_linked() {
        let anchors = [anchor(1_000 * SEC, "203.184.33.3")];
        let err = infer_link(
            &anchors,
            &candidate(7, 1_000 * SEC + 13 * 3_600 * SEC, "203.184.33.3"),
            INFER_WINDOW_NANOS,
        )
        .unwrap_err();
        assert!(err.contains("780 minutes"), "{err}");
        assert!(err.contains("zone offset"), "{err}");
    }

    #[test]
    fn a_candidate_with_no_timestamp_cannot_be_inferred() {
        let anchors = [anchor(1_000 * SEC, "203.184.33.3")];
        let link = infer_link(
            &anchors,
            &Candidate {
                line: 7,
                timestamp: None,
                addresses: vec!["203.184.33.3".into()],
            },
            INFER_WINDOW_NANOS,
        )
        .expect("no zone trouble");
        assert_eq!(link, None);
    }

    #[test]
    fn a_candidate_with_no_address_cannot_be_inferred() {
        let anchors = [anchor(1_000 * SEC, "203.184.33.3")];
        let link = infer_link(
            &anchors,
            &Candidate {
                line: 7,
                timestamp: Some(1_000 * SEC),
                addresses: Vec::new(),
            },
            INFER_WINDOW_NANOS,
        )
        .expect("no zone trouble");
        assert_eq!(link, None);
    }

    #[test]
    fn an_id_link_says_which_id_joined_them() {
        let link = Link::Id("abc123def".into());
        assert!(link.is_certain());
        assert_eq!(link.describe(), "id abc123def");
    }

    // ------------------------------------------------------------------ hops

    #[test]
    fn hops_come_back_in_visit_order() {
        let entries = [
            entry(2, 5, 300, Outcome::Ok),
            entry(0, 1, 100, Outcome::Ok),
            entry(1, 9, 200, Outcome::Ok),
            entry(0, 2, 900, Outcome::Ok),
        ];
        let hops = hops(&entries);
        assert_eq!(hops.iter().map(|h| h.source).collect::<Vec<_>>(), [0, 1, 2]);
        // The first hop spans its call and its return.
        assert_eq!(hops[0].first, 100);
        assert_eq!(hops[0].last, 900);
        assert_eq!(hops[0].nanos(), 800);
        assert_eq!(hops[0].lines, [1, 2]);
    }

    #[test]
    fn one_failing_line_fails_the_whole_hop() {
        let entries = [
            entry(0, 1, 100, Outcome::Ok),
            Entry {
                detail: Some("401".into()),
                ..entry(0, 2, 200, Outcome::Failed)
            },
            entry(0, 3, 300, Outcome::Ok),
        ];
        let hops = hops(&entries);
        assert_eq!(hops[0].outcome, Outcome::Failed);
        assert_eq!(hops[0].detail.as_deref(), Some("401"));
    }

    #[test]
    fn a_hop_with_no_timestamps_still_has_a_usable_span() {
        let entries = [Entry {
            source: 0,
            line: 1,
            timestamp: None,
            outcome: Outcome::Unknown,
            detail: None,
        }];
        let hops = hops(&entries);
        assert_eq!(hops[0].first, 0);
        assert_eq!(hops[0].last, 0);
        assert_eq!(hops[0].nanos(), 0);
    }

    #[test]
    fn no_entries_make_no_hops() {
        assert!(hops(&[]).is_empty());
    }

    #[test]
    fn the_same_line_twice_is_counted_once() {
        let entries = [entry(0, 7, 100, Outcome::Ok), entry(0, 7, 100, Outcome::Ok)];
        assert_eq!(hops(&entries)[0].lines, [7]);
    }
}
