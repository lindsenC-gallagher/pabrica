//! Combining several log sources into one time-ordered view, plus grouping
//! lines by correlation id so one request can be followed across services.
//!
//! Nothing here opens a file or knows about `LogFile`. Callers hand in line
//! references and, where line text is needed, a closure that returns it.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

/// One line, identified by which source file it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceRef {
    /// Index into the caller's list of open files.
    pub source: u16,
    /// Zero-based line number within that file.
    pub line: u32,
    /// Epoch nanoseconds, when the line carried a timestamp.
    pub timestamp: Option<i64>,
}

/// Byte span of a correlation id found in a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdSpan {
    pub start: u32,
    pub end: u32,
}

/// Finds a correlation id such as `req=15a8ab82`, `requestId: abc`, or
/// `"traceId":"abc"`. `keys` are the key names to look for, case-insensitively.
///
/// The span covers the value, not the key. When several keys match, the one
/// earliest in the line wins.
pub fn extract_correlation_id(line: &str, keys: &[&str]) -> Option<IdSpan> {
    let bytes = line.as_bytes();
    for start in 0..bytes.len() {
        // A key must start a word, so `id` inside `reqId` is not a key.
        if start > 0 && is_word_byte(bytes[start - 1]) {
            continue;
        }
        for key in keys {
            let kb = key.as_bytes();
            if kb.is_empty() {
                continue;
            }
            let end = start + kb.len();
            if end > bytes.len() || !bytes[start..end].eq_ignore_ascii_case(kb) {
                continue;
            }
            if let Some(span) = value_after_key(bytes, end) {
                return Some(span);
            }
        }
    }
    None
}

/// Reads the value that follows a key match ending at `key_end`.
fn value_after_key(bytes: &[u8], key_end: usize) -> Option<IdSpan> {
    let mut i = key_end;
    // A JSON key is quoted, so step past its closing quote first.
    if is_quote(bytes.get(i)) {
        i += 1;
    }
    let before_space = i;
    i = skip_space(bytes, i);
    let had_space = i > before_space;
    match bytes.get(i) {
        Some(b'=') | Some(b':') => i = skip_space(bytes, i + 1),
        // `[reqId abc123]` separates key and value with nothing but a space.
        _ if had_space => {}
        _ => return None,
    }
    if is_quote(bytes.get(i)) {
        i += 1;
    }
    let start = i;
    while matches!(bytes.get(i), Some(c) if is_value_byte(*c)) {
        i += 1;
    }
    if i == start {
        return None;
    }
    Some(IdSpan {
        start: start as u32,
        end: i as u32,
    })
}

fn skip_space(bytes: &[u8], mut i: usize) -> usize {
    while matches!(bytes.get(i), Some(b' ') | Some(b'\t')) {
        i += 1;
    }
    i
}

fn is_quote(b: Option<&u8>) -> bool {
    matches!(b, Some(b'"') | Some(b'\''))
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_value_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.'
}

/// Sort key for the merge heap. Field order is the tie-break order: time first,
/// then source index, then position within that source.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct HeapKey {
    /// Effective time, which an untimestamped line inherits from the line above
    /// it in its own source. `None` sorts first, for lines with nothing above.
    time: Option<i64>,
    source: usize,
    pos: usize,
}

/// Merges per-source lists into one list ordered by timestamp.
/// Each input list must already be in timestamp order. Lines without a
/// timestamp keep the position of the last timestamped line before them, so a
/// stack trace stays attached to the line it belongs to.
pub fn merge_by_time(sources: Vec<Vec<SourceRef>>) -> Vec<SourceRef> {
    let total: usize = sources.iter().map(|s| s.len()).sum();
    let mut out = Vec::with_capacity(total);
    let mut next = vec![0usize; sources.len()];
    let mut carried = vec![None; sources.len()];
    let mut heap = BinaryHeap::with_capacity(sources.len());

    for (s, slot) in next.iter_mut().enumerate() {
        if let Some(key) = key_at(&sources, &mut carried, s, 0) {
            heap.push(Reverse(key));
            *slot = 1;
        }
    }
    while let Some(Reverse(key)) = heap.pop() {
        out.push(sources[key.source][key.pos]);
        let pos = next[key.source];
        if let Some(next_key) = key_at(&sources, &mut carried, key.source, pos) {
            heap.push(Reverse(next_key));
            next[key.source] = pos + 1;
        }
    }
    out
}

fn key_at(
    sources: &[Vec<SourceRef>],
    carried: &mut [Option<i64>],
    source: usize,
    pos: usize,
) -> Option<HeapKey> {
    let time = sources.get(source)?.get(pos)?.timestamp.or(carried[source]);
    carried[source] = time;
    Some(HeapKey { time, source, pos })
}

/// Groups refs by correlation id. `id_of` returns the id text for a ref, or
/// None when that line has no id. Groups come back sorted by the timestamp of
/// their earliest line, and refs inside a group stay in merge order.
pub fn group_by_id(
    refs: &[SourceRef],
    id_of: impl Fn(&SourceRef) -> Option<String>,
) -> Vec<(String, Vec<SourceRef>)> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut groups: Vec<(String, Vec<SourceRef>)> = Vec::new();
    for r in refs {
        let id = match id_of(r) {
            Some(id) => id,
            None => continue,
        };
        match seen.get(&id) {
            Some(&i) => groups[i].1.push(*r),
            None => {
                seen.insert(id.clone(), groups.len());
                groups.push((id, vec![*r]));
            }
        }
    }
    // Stable sort, so groups whose earliest time matches keep first-seen order.
    groups.sort_by_key(|(_, rs)| rs.iter().filter_map(|r| r.timestamp).min());
    groups
}

/// The refs belonging to one correlation id, in order.
pub fn select_by_id(
    refs: &[SourceRef],
    id: &str,
    id_of: impl Fn(&SourceRef) -> Option<String>,
) -> Vec<SourceRef> {
    refs.iter()
        .filter(|r| id_of(r).as_deref() == Some(id))
        .copied()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id_text<'a>(line: &'a str, keys: &[&str]) -> Option<&'a str> {
        let span = extract_correlation_id(line, keys)?;
        Some(&line[span.start as usize..span.end as usize])
    }

    fn sr(source: u16, line: u32, timestamp: Option<i64>) -> SourceRef {
        SourceRef {
            source,
            line,
            timestamp,
        }
    }

    fn pairs(refs: &[SourceRef]) -> Vec<(u16, u32)> {
        refs.iter().map(|r| (r.source, r.line)).collect()
    }

    #[test]
    fn eq_shape() {
        assert_eq!(
            id_text("GET /x req=15a8ab82 ok", &["req"]),
            Some("15a8ab82")
        );
    }

    #[test]
    fn eq_shape_with_spaces() {
        assert_eq!(id_text("GET /x req = 15a8ab82", &["req"]), Some("15a8ab82"));
    }

    #[test]
    fn colon_shape() {
        assert_eq!(
            id_text("INFO requestId: abc-123 done", &["requestId"]),
            Some("abc-123")
        );
    }

    #[test]
    fn json_shape() {
        assert_eq!(
            id_text(r#"{"level":"info","traceId":"abc123"}"#, &["traceId"]),
            Some("abc123")
        );
    }

    #[test]
    fn json_shape_with_space_and_underscore_key() {
        assert_eq!(
            id_text(r#"{"trace_id": "abc123"}"#, &["trace_id"]),
            Some("abc123")
        );
    }

    #[test]
    fn bracket_shape() {
        assert_eq!(
            id_text("[reqId abc123] starting", &["reqId"]),
            Some("abc123")
        );
    }

    #[test]
    fn key_match_is_case_insensitive() {
        assert_eq!(id_text("REQID=abc", &["reqId"]), Some("abc"));
        assert_eq!(id_text("TraceID: abc", &["traceid"]), Some("abc"));
    }

    #[test]
    fn key_as_suffix_of_another_word_does_not_match() {
        assert_eq!(id_text("reqId: abc123", &["id"]), None);
        assert_eq!(id_text("prereq=abc123", &["req"]), None);
        assert_eq!(id_text(r#"{"trace_id":"abc"}"#, &["id"]), None);
    }

    #[test]
    fn key_as_prefix_of_another_word_does_not_match() {
        assert_eq!(id_text("requestId=abc123", &["req"]), None);
        assert_eq!(id_text("requested by bob", &["req"]), None);
    }

    #[test]
    fn value_stops_at_delimiters() {
        assert_eq!(id_text("req=abc,def", &["req"]), Some("abc"));
        assert_eq!(id_text("req=abc def", &["req"]), Some("abc"));
        assert_eq!(id_text("[reqId abc123] x", &["reqId"]), Some("abc123"));
        assert_eq!(id_text(r#"req="abc" x"#, &["req"]), Some("abc"));
        assert_eq!(id_text("req=abc", &["req"]), Some("abc"));
    }

    #[test]
    fn value_keeps_dash_underscore_and_dot() {
        assert_eq!(id_text("req=a-b_c.d9", &["req"]), Some("a-b_c.d9"));
        assert_eq!(id_text("req=a/b", &["req"]), Some("a"));
    }

    #[test]
    fn empty_value_is_not_a_match() {
        assert_eq!(id_text("req=", &["req"]), None);
        assert_eq!(id_text("req= ", &["req"]), None);
        assert_eq!(id_text("req=,x", &["req"]), None);
    }

    #[test]
    fn earliest_key_in_the_line_wins() {
        assert_eq!(
            id_text("traceId=aaa req=bbb", &["req", "traceId"]),
            Some("aaa")
        );
        assert_eq!(
            id_text("req=bbb traceId=aaa", &["traceId", "req"]),
            Some("bbb")
        );
    }

    #[test]
    fn a_later_key_still_matches_when_the_first_one_has_no_value() {
        assert_eq!(
            id_text("req=, traceId=aaa", &["req", "traceId"]),
            Some("aaa")
        );
    }

    /// A space after the separator is part of the `req = 15a8ab82` shape, so the
    /// next token is the value even when the line meant the key to be empty.
    #[test]
    fn a_space_after_the_separator_does_not_end_the_value() {
        assert_eq!(id_text("req= traceId", &["req"]), Some("traceId"));
    }

    #[test]
    fn no_keys_or_no_match_returns_none() {
        assert_eq!(id_text("req=abc", &[]), None);
        assert_eq!(id_text("", &["req"]), None);
        assert_eq!(id_text("nothing to see here", &["req"]), None);
        assert_eq!(id_text("req=abc", &[""]), None);
    }

    #[test]
    fn span_is_the_value_not_the_key() {
        let line = "x req=15a8ab82";
        let span = extract_correlation_id(line, &["req"]).unwrap();
        assert_eq!((span.start, span.end), (6, 14));
    }

    #[test]
    fn non_ascii_line_does_not_break_the_span() {
        let line = "café req=abc";
        let span = extract_correlation_id(line, &["req"]).unwrap();
        assert_eq!(&line[span.start as usize..span.end as usize], "abc");
    }

    #[test]
    fn merge_two_sources() {
        let a = vec![sr(0, 0, Some(10)), sr(0, 1, Some(30))];
        let b = vec![sr(1, 0, Some(20)), sr(1, 1, Some(40))];
        let out = merge_by_time(vec![a, b]);
        assert_eq!(pairs(&out), vec![(0, 0), (1, 0), (0, 1), (1, 1)]);
    }

    #[test]
    fn merge_three_sources() {
        let a = vec![sr(0, 0, Some(1)), sr(0, 1, Some(9))];
        let b = vec![sr(1, 0, Some(2)), sr(1, 1, Some(5))];
        let c = vec![sr(2, 0, Some(3))];
        let out = merge_by_time(vec![a, b, c]);
        assert_eq!(pairs(&out), vec![(0, 0), (1, 0), (2, 0), (1, 1), (0, 1)]);
    }

    #[test]
    fn equal_timestamps_keep_source_order() {
        let a = vec![sr(0, 0, Some(5))];
        let b = vec![sr(1, 0, Some(5))];
        let c = vec![sr(2, 0, Some(5))];
        // Position in the input list decides, not the `source` field.
        let out = merge_by_time(vec![c, b, a]);
        assert_eq!(pairs(&out), vec![(2, 0), (1, 0), (0, 0)]);
    }

    #[test]
    fn continuation_lines_stay_with_their_parent() {
        let a = vec![
            sr(0, 0, Some(10)),
            sr(0, 1, None),
            sr(0, 2, None),
            sr(0, 3, Some(30)),
        ];
        let b = vec![sr(1, 0, Some(20))];
        let out = merge_by_time(vec![a, b]);
        assert_eq!(pairs(&out), vec![(0, 0), (0, 1), (0, 2), (1, 0), (0, 3)]);
    }

    #[test]
    fn continuation_lines_stay_attached_on_equal_timestamps() {
        let a = vec![sr(0, 0, Some(10)), sr(0, 1, None)];
        let b = vec![sr(1, 0, Some(10)), sr(1, 1, None)];
        let out = merge_by_time(vec![a, b]);
        assert_eq!(pairs(&out), vec![(0, 0), (0, 1), (1, 0), (1, 1)]);
    }

    #[test]
    fn untimestamped_head_lines_come_first() {
        let a = vec![sr(0, 0, None), sr(0, 1, Some(50))];
        let b = vec![sr(1, 0, Some(10))];
        let out = merge_by_time(vec![a, b]);
        assert_eq!(pairs(&out), vec![(0, 0), (1, 0), (0, 1)]);
    }

    #[test]
    fn empty_inputs_are_handled() {
        assert!(merge_by_time(Vec::new()).is_empty());
        assert!(merge_by_time(vec![Vec::new(), Vec::new()]).is_empty());
        let out = merge_by_time(vec![Vec::new(), vec![sr(1, 0, Some(1))], Vec::new()]);
        assert_eq!(pairs(&out), vec![(1, 0)]);
    }

    #[test]
    fn single_source_is_returned_unchanged() {
        let a = vec![sr(0, 0, Some(1)), sr(0, 1, None), sr(0, 2, Some(2))];
        assert_eq!(merge_by_time(vec![a.clone()]), a);
    }

    #[test]
    fn all_none_timestamps_keep_source_blocks_in_order() {
        let a = vec![sr(0, 0, None), sr(0, 1, None)];
        let b = vec![sr(1, 0, None)];
        let out = merge_by_time(vec![a, b]);
        assert_eq!(pairs(&out), vec![(0, 0), (0, 1), (1, 0)]);
    }

    #[test]
    fn sources_of_very_different_lengths_merge() {
        let long: Vec<SourceRef> = (0..1000).map(|i| sr(0, i, Some(i as i64 * 2))).collect();
        let short = vec![sr(1, 0, Some(1)), sr(1, 1, Some(1999))];
        let out = merge_by_time(vec![long, short]);
        assert_eq!(out.len(), 1002);
        assert_eq!(pairs(&out)[..3], [(0, 0), (1, 0), (0, 1)]);
        assert_eq!(out[1000], sr(0, 999, Some(1998)));
        assert_eq!(out[1001], sr(1, 1, Some(1999)));
        let times: Vec<i64> = out.iter().filter_map(|r| r.timestamp).collect();
        assert!(times.windows(2).all(|w| w[0] <= w[1]));
    }

    /// Ids keyed off the line number, so a test can say which line carries which id.
    fn ids(map: &[(u32, &'static str)]) -> impl Fn(&SourceRef) -> Option<String> {
        let map: Vec<(u32, String)> = map.iter().map(|(l, s)| (*l, s.to_string())).collect();
        move |r: &SourceRef| {
            map.iter()
                .find(|(l, _)| *l == r.line)
                .map(|(_, s)| s.clone())
        }
    }

    #[test]
    fn groups_come_back_sorted_by_earliest_line() {
        let refs = vec![
            sr(0, 0, Some(10)),
            sr(0, 1, Some(20)),
            sr(0, 2, Some(30)),
            sr(0, 3, Some(40)),
        ];
        let groups = group_by_id(&refs, ids(&[(0, "b"), (1, "a"), (2, "b"), (3, "a")]));
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].0, "b");
        assert_eq!(pairs(&groups[0].1), vec![(0, 0), (0, 2)]);
        assert_eq!(groups[1].0, "a");
        assert_eq!(pairs(&groups[1].1), vec![(0, 1), (0, 3)]);
    }

    #[test]
    fn a_group_spans_more_than_one_source() {
        let refs = merge_by_time(vec![
            vec![sr(0, 0, Some(10)), sr(0, 1, Some(30))],
            vec![sr(1, 0, Some(20))],
        ]);
        let groups = group_by_id(&refs, |_| Some("req-1".to_string()));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].0, "req-1");
        assert_eq!(pairs(&groups[0].1), vec![(0, 0), (1, 0), (0, 1)]);
    }

    #[test]
    fn lines_without_an_id_are_left_out() {
        let refs = vec![sr(0, 0, Some(10)), sr(0, 1, Some(20)), sr(0, 2, Some(30))];
        let groups = group_by_id(&refs, ids(&[(0, "a"), (2, "a")]));
        assert_eq!(groups.len(), 1);
        assert_eq!(pairs(&groups[0].1), vec![(0, 0), (0, 2)]);
        assert!(group_by_id(&refs, |_| None).is_empty());
        assert!(group_by_id(&[], |_| Some("a".to_string())).is_empty());
    }

    #[test]
    fn groups_with_no_timestamps_sort_before_timed_ones() {
        let refs = vec![sr(0, 0, Some(10)), sr(0, 1, None)];
        let groups = group_by_id(&refs, ids(&[(0, "timed"), (1, "untimed")]));
        assert_eq!(groups[0].0, "untimed");
        assert_eq!(groups[1].0, "timed");
    }

    #[test]
    fn select_by_id_keeps_order_across_sources() {
        let refs = merge_by_time(vec![
            vec![sr(0, 0, Some(10)), sr(0, 2, Some(40))],
            vec![sr(1, 1, Some(20)), sr(1, 3, Some(30))],
        ]);
        let id_of = ids(&[(0, "a"), (1, "a"), (2, "a"), (3, "b")]);
        assert_eq!(
            pairs(&select_by_id(&refs, "a", &id_of)),
            vec![(0, 0), (1, 1), (0, 2)]
        );
        assert_eq!(pairs(&select_by_id(&refs, "b", &id_of)), vec![(1, 3)]);
        assert!(select_by_id(&refs, "missing", &id_of).is_empty());
        assert!(select_by_id(&[], "a", &id_of).is_empty());
    }

    #[test]
    fn grouping_uses_ids_pulled_out_of_line_text() {
        let lines = ["start req=a1", "work req=b2", "end req=a1", "no id here"];
        let refs: Vec<SourceRef> = (0..4).map(|i| sr(0, i, Some(i as i64))).collect();
        let id_of = |r: &SourceRef| {
            let line = lines[r.line as usize];
            extract_correlation_id(line, &["req"])
                .map(|s| line[s.start as usize..s.end as usize].to_string())
        };
        let groups = group_by_id(&refs, id_of);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].0, "a1");
        assert_eq!(pairs(&groups[0].1), vec![(0, 0), (0, 2)]);
        assert_eq!(groups[1].0, "b2");
    }
}
