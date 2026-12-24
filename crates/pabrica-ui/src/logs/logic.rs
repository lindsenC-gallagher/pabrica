//! The Logs page's pure parts: how a row is painted, what a right-click picks, the CloudWatch
//! scratch file and group list, and how `logs.set_view` fills the form. No GPUI here.

use std::ops::Range;

use pabrica_core::{LogGroupInfo, LogLine, LogMode, LogsView, Timestamp};
use pabrica_logs::filter::{Highlight, Op, Rule, RuleAction, Target};
use pabrica_logs::parse::{Level, ParsedLine, TokenKind};
use pabrica_logs::when::{self, Zone};

use crate::devops::time_range::{TimeRange, Zone as RangeZone, parse_range};

/// What a piece of a row is, so the view can colour it from the theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paint {
    /// A plain line's text, coloured by its level when it has one.
    Line(Option<Level>),
    Timestamp,
    Level(Option<Level>),
    Logger,
    Thread,
    Key,
    Value,
    Str,
    Num,
    Punct,
}

/// A background under part of a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Back {
    /// A Highlight rule's colour.
    Rule([u8; 3]),
    /// A Find hit; `true` on the line Find stepped to.
    Hit(bool),
}

/// One run of a painted row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub range: Range<usize>,
    pub paint: Paint,
    pub back: Option<Back>,
}

/// A row as drawn: its text (with the timestamp retimed when the zones differ) and its runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Painted {
    pub text: String,
    pub runs: Vec<Run>,
    /// The timestamp's place in `text` and in the file's line, when it was retimed.
    pub stamp: Option<(Range<usize>, Range<usize>)>,
    /// A highlight rule asked for the whole row.
    pub whole: Option<[u8; 3]>,
}

/// Paints `text`: tokens by kind, highlight rules and Find hits as backgrounds, and the timestamp
/// swapped for `retimed` when given.
pub fn paint_row(
    text: &str,
    parsed: &ParsedLine,
    highlights: &[Highlight],
    hits: &[(usize, usize)],
    current: bool,
    retimed: Option<&str>,
) -> Painted {
    let mut backs: Vec<(usize, usize, Back)> = Vec::new();
    let mut whole = None;
    for h in highlights {
        if h.whole_line {
            whole = Some(h.colour);
        }
        backs.push((h.start as usize, h.end as usize, Back::Rule(h.colour)));
    }
    for (s, e) in hits {
        backs.push((*s, *e, Back::Hit(current)));
    }
    let mut cuts = vec![0, text.len()];
    for t in &parsed.tokens {
        cuts.extend([t.start as usize, t.end as usize]);
    }
    for (s, e, _) in &backs {
        cuts.extend([*s, *e]);
    }
    cuts.retain(|c| *c <= text.len() && text.is_char_boundary(*c));
    cuts.sort_unstable();
    cuts.dedup();
    let mut runs: Vec<Run> = Vec::new();
    for w in cuts.windows(2) {
        let (s, e) = (w[0], w[1]);
        if s >= e {
            continue;
        }
        let paint = match token_at(parsed, s) {
            Some(TokenKind::Timestamp) => Paint::Timestamp,
            Some(TokenKind::Level) => Paint::Level(parsed.level),
            Some(TokenKind::Logger) => Paint::Logger,
            Some(TokenKind::Thread) => Paint::Thread,
            Some(TokenKind::Key) => Paint::Key,
            Some(TokenKind::Value) => Paint::Value,
            Some(TokenKind::StringLit) => Paint::Str,
            Some(TokenKind::Number) => Paint::Num,
            Some(TokenKind::Punct) => Paint::Punct,
            Some(TokenKind::Message) | None => Paint::Line(parsed.level),
        };
        let back = backs
            .iter()
            .find(|(bs, be, _)| *bs <= s && e <= *be)
            .map(|(_, _, b)| *b);
        match runs.last_mut() {
            Some(last) if last.paint == paint && last.back == back && last.range.end == s => {
                last.range.end = e;
            }
            _ => runs.push(Run {
                range: s..e,
                paint,
                back,
            }),
        }
    }
    let stamp = retimed.and_then(|r| {
        let t = parsed
            .tokens
            .iter()
            .find(|t| t.kind == TokenKind::Timestamp)?;
        Some((r, t.start as usize..t.end as usize))
    });
    let Some((new, old)) = stamp else {
        return Painted {
            text: text.to_owned(),
            runs,
            stamp: None,
            whole,
        };
    };
    // Runs inside the stamp become one run over its new text; later runs shift by the difference.
    let shift = new.len() as isize - old.len() as isize;
    let moved = |i: usize| (i as isize + shift) as usize;
    let mut out: Vec<Run> = Vec::new();
    for r in runs {
        if r.range.end <= old.start {
            out.push(r);
        } else if r.range.start >= old.end {
            out.push(Run {
                range: moved(r.range.start)..moved(r.range.end),
                ..r
            });
        } else if r.range.start == old.start {
            out.push(Run {
                range: old.start..old.start + new.len(),
                paint: Paint::Timestamp,
                back: r.back,
            });
        }
    }
    let drawn = old.start..old.start + new.len();
    Painted {
        text: format!("{}{new}{}", &text[..old.start], &text[old.end..]),
        runs: out,
        stamp: Some((drawn, old)),
        whole,
    }
}

fn token_at(parsed: &ParsedLine, at: usize) -> Option<TokenKind> {
    parsed
        .tokens
        .iter()
        .find(|t| (t.start as usize) <= at && at < t.end as usize)
        .map(|t| t.kind)
}

/// A byte in the drawn row back to the file's line; `None` inside a retimed stamp.
pub fn drawn_to_source(byte: usize, stamp: &Option<(Range<usize>, Range<usize>)>) -> Option<usize> {
    let Some((drawn, old)) = stamp else {
        return Some(byte);
    };
    if byte < drawn.start {
        Some(byte)
    } else if byte < drawn.end {
        None
    } else {
        Some(byte - drawn.end + old.end)
    }
}

/// What sits under the pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pick {
    /// The whitespace-delimited word, without quotes and brackets.
    pub word: String,
    /// The field name and value, when the pointer is on a `key=value` token or a JSON value.
    pub field: Option<(String, String)>,
}

/// What the user right-clicked, from the byte under the pointer in the file's line.
pub fn pick_at(text: &str, parsed: &ParsedLine, byte: usize) -> Option<Pick> {
    if byte >= text.len()
        || !text.is_char_boundary(byte)
        || text[byte..].starts_with(char::is_whitespace)
    {
        return None;
    }
    let start = text[..byte].rfind(char::is_whitespace).map_or(0, |i| i + 1);
    let end = text[byte..]
        .find(char::is_whitespace)
        .map_or(text.len(), |i| byte + i);
    let word = text
        .get(start..end)?
        .trim_matches(|c: char| matches!(c, '"' | ',' | '{' | '}' | '[' | ']' | ';'));
    if word.is_empty() {
        return None;
    }
    if let Some((k, v)) = word.split_once('=')
        && !k.is_empty()
        && !v.is_empty()
    {
        return Some(Pick {
            word: word.to_owned(),
            field: Some((k.to_owned(), v.to_owned())),
        });
    }
    let field = (|| {
        let value = parsed.tokens.iter().find(|t| {
            matches!(
                t.kind,
                TokenKind::Value | TokenKind::StringLit | TokenKind::Number
            ) && (t.start as usize) <= byte
                && byte < t.end as usize
        })?;
        let key = parsed
            .tokens
            .iter()
            .rfind(|t| t.kind == TokenKind::Key && t.end <= value.start)?;
        let name = text.get(key.start as usize..key.end as usize)?;
        let v = text.get(value.start as usize..value.end as usize)?;
        Some((
            name.trim_matches('"').to_owned(),
            v.trim_matches('"').to_owned(),
        ))
    })();
    Some(Pick {
        word: word.to_owned(),
        field,
    })
}

/// Every value of a line that a right-click could be on: the fields first, then the words.
pub fn picks(text: &str, parsed: &ParsedLine) -> Vec<Pick> {
    let tokens = parsed.tokens.iter().map(|t| t.start as usize);
    let words = text
        .char_indices()
        .filter(|&(i, c)| !c.is_whitespace() && !text[..i].ends_with(|p: char| !p.is_whitespace()));
    let starts = tokens.chain(words.map(|(i, _)| i));
    let mut out: Vec<Pick> = Vec::new();
    for pick in starts.filter_map(|at| pick_at(text, parsed, at)) {
        let seen = |p: &Pick| match &pick.field {
            Some(_) => p.field == pick.field,
            None => p.word == pick.word,
        };
        // One letter or a dash is no value.
        if pick.word.chars().count() > 1 && !out.iter().any(seen) {
            out.push(pick);
        }
    }
    out.sort_by_key(|p| p.field.is_none());
    out
}

/// The request and trace ids among them.
pub fn ids(picks: &[Pick]) -> Vec<String> {
    let id = |p: &Pick| p.field.as_ref().map_or(p.word.clone(), |(_, v)| v.clone());
    let mut all: Vec<String> = picks.iter().map(id).collect();
    // A time, a path and a service name look like ids to it too.
    all.retain(|v| {
        let digit = v.contains(|c: char| c.is_ascii_digit());
        digit && !v.contains(['/', ':']) && pabrica_logs::trace::looks_like_id(v)
    });
    let mut seen = std::collections::HashSet::new();
    all.retain(|v| seen.insert(v.clone()));
    all
}

/// Right-click highlights get their own colour, apart from Find's.
pub const QUICK_COLOUR: [u8; 3] = [120, 190, 120];

/// The rule a right-click menu item adds: against the field when there is one, else the word.
pub fn quick_rule(pick: &Pick, action: RuleAction, on_field: bool) -> Rule {
    let mut rule = match (&pick.field, on_field) {
        (Some((name, value)), true) => {
            Rule::simple(action, Target::Field(name.clone()), Op::Is, value)
        }
        _ => Rule::simple(action, Target::Line, Op::Contains, &pick.word),
    };
    rule.colour = QUICK_COLOUR;
    rule
}

/// How a rule reads in the filter list: "Show where status is 500".
pub fn describe_rule(r: &Rule) -> String {
    let action = match r.action {
        RuleAction::Include => "Show",
        RuleAction::Exclude => "Hide",
        RuleAction::Highlight => "Highlight",
    };
    let target = match &r.target {
        Target::Line => "line".to_owned(),
        Target::Level => "level".to_owned(),
        Target::Logger => "logger".to_owned(),
        Target::Thread => "thread".to_owned(),
        Target::Message => "message".to_owned(),
        Target::Field(f) => f.clone(),
    };
    let op = match r.op {
        Op::Contains => "contains",
        Op::Is => "is",
        Op::IsNot => "is not",
        Op::Matches => "matches",
    };
    format!("{action} where {target} {op} {}", r.pattern)
}

/// The moment a timestamp names, written in the zone the view is not showing: "09:15 UTC".
pub fn other_zone(nanos: i64, file: Zone, display: Zone) -> String {
    let other = match display {
        Zone::Utc => Zone::Local,
        Zone::Local => Zone::Utc,
    };
    let at =
        when::reinterpret(nanos, file, other).unwrap_or_else(|| when::format_nanos(nanos, other));
    match other {
        Zone::Utc => format!("{at} UTC"),
        Zone::Local => format!("{at} local ({})", when::local_offset_label()),
    }
}

/// The CloudWatch lines read, as a log file: an ISO 8601 UTC time, the group, then the message
/// on one line, so the format detector, Find and the filters all work on it.
pub fn cloud_text(lines: &[LogLine]) -> String {
    let mut out = String::new();
    for l in lines {
        let msg = l.message.trim_end().replace(['\r', '\n'], " ");
        out.push_str(&format!(
            "{} [{}] {msg}\n",
            l.at.format("%Y-%m-%dT%H:%M:%S%.3fZ"),
            l.group
        ));
    }
    out
}

/// The groups to show in the browser: those matching `query`, starred first, then by name.
pub fn shown_groups<'a>(groups: &'a [LogGroupInfo], query: &str) -> Vec<&'a LogGroupInfo> {
    let q = query.trim().to_lowercase();
    let mut out: Vec<&LogGroupInfo> = groups
        .iter()
        .filter(|g| q.is_empty() || g.name.to_lowercase().contains(&q))
        .collect();
    out.sort_by(|a, b| b.starred.cmp(&a.starred).then_with(|| a.name.cmp(&b.name)));
    out
}

/// The groups a read covers: the ticked ones, else the starred ones, else the environment's own.
pub fn read_groups(ticked: &[String], starred: &[String], env_groups: &[String]) -> Vec<String> {
    [ticked, starred, env_groups]
        .into_iter()
        .find(|g| !g.is_empty())
        .unwrap_or_default()
        .to_vec()
}

/// The CloudWatch form: what the next read asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloudForm {
    pub env: Option<String>,
    pub ticked: Vec<String>,
    pub minutes: u32,
    pub end: Option<Timestamp>,
    pub filter: String,
    pub mode: LogMode,
    pub find: String,
    pub trace: Option<String>,
}

impl Default for CloudForm {
    fn default() -> Self {
        Self {
            env: None,
            ticked: Vec::new(),
            minutes: 60,
            end: None,
            filter: String::new(),
            mode: LogMode::Filter,
            find: String::new(),
            trace: None,
        }
    }
}

impl CloudForm {
    /// Takes what `logs.set_view` names; anything left out stays. A new environment drops the
    /// ticked groups, since they belonged to the old one.
    pub fn apply(&mut self, v: &LogsView) {
        if let Some(env) = &v.env
            && self.env.as_ref() != Some(env)
        {
            self.env = Some(env.clone());
            self.ticked.clear();
        }
        if let Some(g) = &v.groups {
            self.ticked = g.clone();
        }
        if let Some(m) = v.minutes {
            self.minutes = m.clamp(1, 60 * 24 * 14);
        }
        if v.end.is_some() {
            self.end = v.end;
        }
        if let Some(f) = &v.filter {
            self.filter = f.clone();
        }
        if let Some(m) = v.mode {
            self.mode = m;
        }
        if let Some(f) = &v.find {
            self.find = f.clone();
        }
        if let Some(t) = &v.trace {
            self.trace = (!t.trim().is_empty()).then(|| t.trim().to_owned());
        }
    }
}

/// `s` percent-encoded with `mark` in place of `%`; letters, digits and `keep` stay as they are.
fn encode(s: &str, mark: char, keep: &str, upper: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || keep.as_bytes().contains(&b) {
            out.push(b as char);
        } else if upper {
            out.push_str(&format!("{mark}{b:02X}"));
        } else {
            out.push_str(&format!("{mark}{b:02x}"));
        }
    }
    out
}

/// The Logs Insights query a read stands for, as the console shows it.
pub fn insights_query(filter: &str) -> String {
    let mut q = String::from("fields @timestamp, @message, @logStream, @log");
    let f = filter.trim();
    if !f.is_empty() {
        let mut re = String::new();
        for c in f.chars() {
            if "\\.+*?()|[]{}^$/".contains(c) {
                re.push('\\');
            }
            re.push(c);
        }
        q.push_str(&format!("\n| filter @message like /{re}/"));
    }
    q.push_str("\n| sort @timestamp desc");
    q
}

/// Logs Insights in the AWS console for `groups`, `query` and the range, in UTC. The console
/// reads its state from the fragment, values `*`-encoded inside a `$`-encoded `queryDetail`.
pub fn insights_url(
    region: &str,
    groups: &[String],
    query: &str,
    start: Timestamp,
    end: Timestamp,
) -> String {
    let star = |s: &str| encode(s, '*', "-_.", false);
    let iso = |t: Timestamp| t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
    let sources: String = groups.iter().map(|g| format!("~'{}", star(g))).collect();
    let detail = format!(
        "~(end~'{}~start~'{}~timeType~'ABSOLUTE~tz~'UTC~editorString~'{}~source~({sources}))",
        star(&iso(end)),
        star(&iso(start)),
        star(query)
    );
    let fragment = encode(&format!("?queryDetail={detail}"), '$', "-_.!~*'()", true);
    format!(
        "{}#logsV2:logs-insights{fragment}",
        console_home(region, "cloudwatch")
    )
}

/// One log line in the AWS console: its stream, from that line on. The console wants the group and
/// the stream encoded twice.
pub fn log_line_url(region: &str, l: &LogLine) -> String {
    let keep = "-_.!~*'()";
    let part = |s: &str| encode(&encode(s, '%', keep, true), '$', keep, true);
    let stream = l.stream.as_deref().map(|s| format!("/{}", part(s)));
    let event = l.event.as_deref().map(|e| format!("&refEventId={e}"));
    let at = format!(
        "?start={}{}",
        l.at.timestamp_millis(),
        event.unwrap_or_default()
    );
    format!(
        "{}#logsV2:log-groups/log-group/{}/log-events{}{}",
        console_home(region, "cloudwatch"),
        part(&l.group),
        stream.unwrap_or_default(),
        encode(&at, '$', keep, true)
    )
}

fn console_home(region: &str, service: &str) -> String {
    match region.trim() {
        "" => format!("https://console.aws.amazon.com/{service}/home"),
        r => format!("https://{r}.console.aws.amazon.com/{service}/home?region={r}"),
    }
}

/// The S3 console page of an object, or of a folder when `key` is empty or ends in `/`.
pub fn s3_console_url(region: &str, bucket: &str, key: &str) -> String {
    let page = if key.is_empty() || key.ends_with('/') {
        "buckets"
    } else {
        "object"
    };
    let mut url = format!(
        "https://s3.console.aws.amazon.com/s3/{page}/{}",
        encode(bucket, '%', "-_.", true)
    );
    let mut query = Vec::new();
    if !region.trim().is_empty() {
        query.push(format!("region={}", region.trim()));
    }
    if !key.is_empty() {
        query.push(format!("prefix={}", encode(key, '%', "-_./", true)));
    }
    if !query.is_empty() {
        url.push('?');
        url.push_str(&query.join("&"));
    }
    url
}

/// Longest read the range box asks for.
const MAX_RANGE_MINUTES: u32 = 60 * 24 * 31;

/// The range box as minutes back and an end (unset: now). Takes minutes (`60`), a duration
/// (`45m`, `3d`) or `<from> to <to>` as the DevOps dashboards' picker does, read in `zone`.
pub fn read_range(
    text: &str,
    now: i64,
    zone: RangeZone,
) -> Result<(u32, Option<Timestamp>), String> {
    let t = text.trim();
    if let Ok(n) = t.parse::<u32>() {
        return Ok((n.clamp(1, MAX_RANGE_MINUTES), None));
    }
    let minutes = |secs: u64| {
        u32::try_from(secs.div_ceil(60))
            .unwrap_or(u32::MAX)
            .clamp(1, MAX_RANGE_MINUTES)
    };
    match parse_range(t, now, zone)? {
        TimeRange::Last(s) => Ok((minutes(s), None)),
        TimeRange::Between(a, b) => Ok((
            minutes(b.saturating_sub(a).unsigned_abs()),
            chrono::DateTime::from_timestamp(b, 0),
        )),
    }
}

/// From and to for an S3 listing; a blank box lists every date.
pub fn s3_range(
    text: &str,
    now: i64,
    zone: RangeZone,
) -> Result<(Option<Timestamp>, Option<Timestamp>), String> {
    if text.trim().is_empty() {
        return Ok((None, None));
    }
    let (minutes, end) = read_range(text, now, zone)?;
    let to = end.unwrap_or_else(|| chrono::DateTime::from_timestamp(now, 0).unwrap_or_default());
    Ok((
        Some(to - chrono::Duration::minutes(i64::from(minutes))),
        end,
    ))
}

/// The range box's text for a form: `60`, or `2026-12-22 09:00 to 2026-12-22 12:30` in `zone`.
pub fn range_text(minutes: u32, end: Option<Timestamp>, zone: RangeZone) -> String {
    let Some(end) = end else {
        return minutes.to_string();
    };
    let to = end.timestamp();
    let from = to - i64::from(minutes) * 60;
    let fmt = |s: i64| {
        zone.wall(s)
            .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default()
    };
    format!("{} to {}", fmt(from), fmt(to))
}

/// A saved place, `bucket/prefix` (an `s3://` in front is dropped), as bucket and prefix.
pub fn split_place(place: &str) -> (String, String) {
    let p = place.trim().trim_start_matches("s3://");
    match p.split_once('/') {
        Some((b, rest)) => (b.to_owned(), rest.to_owned()),
        None => (p.to_owned(), String::new()),
    }
}

/// The folder above `prefix`: `a/b/` is under `a/`, and `a/` is under the bucket.
pub fn parent_prefix(prefix: &str) -> String {
    let p = prefix.trim_end_matches('/');
    match p.rfind('/') {
        Some(i) => p[..=i].to_owned(),
        None => String::new(),
    }
}

/// Lines Claude is shown at most, and characters.
pub const ASK_LINES: usize = 300;
pub const ASK_CHARS: usize = 24_000;

/// Which of `total` shown lines Claude sees: all when they fit, else the first and last halves.
pub fn ask_sample(total: usize, cap: usize) -> Vec<usize> {
    if total <= cap {
        return (0..total).collect();
    }
    let half = cap / 2;
    (0..half).chain(total - (cap - half)..total).collect()
}

/// The read-only question for Claude about the lines shown: the local sentence counts, then
/// the lines, each scrubbed of secrets, cut to [`ASK_CHARS`].
pub fn claude_prompt(
    title: &str,
    shown: usize,
    lines: &[(usize, &str)],
    top: &[(u64, String)],
) -> String {
    let mut out = format!(
        "Read only: do not change anything. Tell me what this log says, in a few short bullets: \
         what happened, the errors and warnings and their likely cause, and anything unusual.\n\n\
         Log: {title}. {shown} lines are shown on the Logs page"
    );
    if lines.len() < shown {
        out.push_str(&format!("; you see {} of them", lines.len()));
    }
    out.push_str(".\n");
    if !top.is_empty() {
        out.push_str("\nMost common sentences (count, then the sentence with numbers as <n>):\n");
        for (n, t) in top.iter().take(25) {
            out.push_str(&format!("{n}  {}\n", pabrica_core::scrub_text(t)));
        }
    }
    out.push_str("\nLines:\n```\n");
    let mut last = None;
    for (i, l) in lines {
        if last.is_some_and(|p| p + 1 != *i) {
            out.push_str("…\n");
        }
        last = Some(*i);
        let line: String = l.chars().take(400).collect();
        let line = pabrica_core::scrub_text(&line);
        if out.len() + line.len() > ASK_CHARS {
            out.push_str("… (cut to fit)\n");
            break;
        }
        out.push_str(&line);
        out.push('\n');
    }
    out.push_str("```\n");
    out
}

/// A stored size for people: "48.0 MB".
pub fn size_text(bytes: Option<i64>) -> String {
    bytes
        .and_then(|b| u64::try_from(b).ok())
        .map(pabrica_logs::fmt_bytes)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_logs::parse::{LogFormat, parse_line};

    #[test]
    fn the_link_of_a_line_opens_its_stream_at_that_line() {
        let mut l: LogLine = serde_json::from_value(serde_json::json!({
            "at": "2026-12-24T10:00:00.250Z", "source": "dev", "message": "x",
            "group": "/aws/ecs/api", "stream": "web/1[a]", "event": "3788"
        }))
        .unwrap();
        assert_eq!(
            log_line_url("us-east-1", &l),
            "https://us-east-1.console.aws.amazon.com/cloudwatch/home?region=us-east-1#logsV2:log-groups/log-group/$252Faws$252Fecs$252Fapi/log-events/web$252F1$255Ba$255D$3Fstart$3D1798106400250$26refEventId$3D3788"
        );
        (l.stream, l.event) = (None, None);
        assert!(log_line_url("", &l).ends_with("api/log-events$3Fstart$3D1798106400250"));
    }

    #[test]
    fn a_row_is_cut_into_runs_by_token_and_background() {
        let text = "2026-01-31T09:00:00Z ERROR boom here";
        let parsed = parse_line(text, LogFormat::Iso8601);
        let at = text.find("boom").unwrap();
        let p = paint_row(text, &parsed, &[], &[(at, at + 4)], true, None);
        assert_eq!(p.text, text);
        assert_eq!(p.runs.first().map(|r| r.paint), Some(Paint::Timestamp));
        assert!(
            p.runs
                .iter()
                .any(|r| r.paint == Paint::Level(Some(Level::Error)))
        );
        let hit = p.runs.iter().find(|r| r.back.is_some()).unwrap();
        assert_eq!(&text[hit.range.clone()], "boom");
        assert_eq!(hit.back, Some(Back::Hit(true)));
        // Runs cover the line end to end with no gaps.
        assert_eq!(p.runs.last().unwrap().range.end, text.len());
        assert!(
            p.runs
                .windows(2)
                .all(|w| w[0].range.end == w[1].range.start)
        );
    }

    #[test]
    fn a_retimed_stamp_shifts_the_runs_after_it_and_maps_back() {
        let text = "2026-01-31T09:00:00Z INFO ok";
        let parsed = parse_line(text, LogFormat::Iso8601);
        let p = paint_row(text, &parsed, &[], &[], false, Some("31/01 22:00"));
        assert_eq!(p.text, "31/01 22:00 INFO ok");
        assert_eq!(p.runs[0].range, 0..11);
        assert_eq!(p.runs.last().unwrap().range.end, p.text.len());
        let info = p.text.find("INFO").unwrap();
        assert_eq!(drawn_to_source(info, &p.stamp), text.find("INFO"));
        assert_eq!(drawn_to_source(3, &p.stamp), None);
    }

    #[test]
    fn right_click_picks_a_key_value_a_json_field_or_a_word() {
        let kv = "09:00 INFO done status=500 in 3ms";
        let parsed = parse_line(kv, LogFormat::Plain);
        let p = pick_at(kv, &parsed, kv.find("500").unwrap()).unwrap();
        assert_eq!(p.field, Some(("status".into(), "500".into())));
        let rule = quick_rule(&p, RuleAction::Include, true);
        assert_eq!(rule.target, Target::Field("status".into()));
        assert_eq!(describe_rule(&rule), "Show where status is 500");
        let json = r#"{"level":"info","user":"ann"}"#;
        let parsed = parse_line(json, LogFormat::Json);
        let p = pick_at(json, &parsed, json.find("ann").unwrap()).unwrap();
        assert_eq!(p.field, Some(("user".into(), "ann".into())));
        let p = pick_at(kv, &parsed_plain(kv), kv.find("done").unwrap()).unwrap();
        assert_eq!((p.word.as_str(), &p.field), ("done", &None));
        assert_eq!(
            describe_rule(&quick_rule(&p, RuleAction::Exclude, true)),
            "Hide where line contains done"
        );
        assert_eq!(pick_at(kv, &parsed_plain(kv), kv.find(' ').unwrap()), None);
    }

    fn parsed_plain(t: &str) -> ParsedLine {
        parse_line(t, LogFormat::Plain)
    }

    #[test]
    fn cloudwatch_lines_become_one_iso_line_each_with_their_group() {
        use chrono::TimeZone;
        let line = |s: i64, msg: &str| LogLine {
            at: chrono::Utc.timestamp_opt(1_766_000_000 + s, 0).unwrap(),
            source: "integration".into(),
            group: "/ecs/doors-api".into(),
            stream: None,
            message: msg.into(),
            trace: None,
            event: None,
        };
        let text = cloud_text(&[line(0, "first\nsecond"), line(1, r#"{"a":1}"#)]);
        let rows: Vec<&str> = text.lines().collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[0],
            "2025-12-17T19:33:20.000Z [/ecs/doors-api] first second"
        );
        assert!(rows[1].ends_with(r#"{"a":1}"#));
        let fmt = pabrica_logs::parse::detect_format(&rows);
        assert_eq!(fmt, LogFormat::Iso8601);
    }

    #[test]
    fn groups_show_starred_first_and_a_read_falls_back_to_stars_then_the_environment() {
        let g = |n: &str, s: bool| LogGroupInfo {
            name: n.into(),
            starred: s,
            ..Default::default()
        };
        let all = [g("/b", false), g("/a", false), g("/z", true)];
        let names: Vec<&str> = shown_groups(&all, "")
            .iter()
            .map(|g| g.name.as_str())
            .collect();
        assert_eq!(names, ["/z", "/a", "/b"]);
        assert_eq!(shown_groups(&all, "B").len(), 1);
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(read_groups(&[], &s(&["/z"]), &s(&["/e"])), s(&["/z"]));
        assert_eq!(read_groups(&s(&["/t"]), &s(&["/z"]), &[]), s(&["/t"]));
        assert_eq!(read_groups(&[], &[], &s(&["/e"])), s(&["/e"]));
    }

    #[test]
    fn set_view_fills_only_what_it_names_and_a_new_environment_drops_the_ticks() {
        let mut f = CloudForm {
            env: Some("integration".into()),
            ticked: vec!["/x".into()],
            filter: "keep".into(),
            ..CloudForm::default()
        };
        f.apply(&LogsView {
            minutes: Some(5),
            ..Default::default()
        });
        assert_eq!(
            (f.minutes, f.filter.as_str(), f.ticked.len()),
            (5, "keep", 1)
        );
        f.apply(&LogsView {
            env: Some("staging".into()),
            trace: Some(" abc-123 ".into()),
            ..Default::default()
        });
        assert!(f.ticked.is_empty());
        assert_eq!(f.trace.as_deref(), Some("abc-123"));
        f.apply(&LogsView {
            groups: Some(vec!["/ecs/a".into()]),
            minutes: Some(0),
            ..Default::default()
        });
        assert_eq!((f.ticked.len(), f.minutes), (1, 1));
    }

    #[test]
    fn the_other_zone_is_named() {
        assert!(other_zone(0, Zone::Utc, Zone::Local).ends_with("UTC"));
        assert!(other_zone(0, Zone::Utc, Zone::Utc).contains("local ("));
    }

    #[test]
    fn the_insights_link_carries_the_groups_query_and_range() {
        use chrono::TimeZone;
        let start = chrono::Utc.with_ymd_and_hms(2026, 12, 22, 9, 0, 0).unwrap();
        let end = chrono::Utc
            .with_ymd_and_hms(2026, 12, 22, 10, 0, 0)
            .unwrap();
        let q = insights_query("time out/1");
        assert_eq!(
            q,
            "fields @timestamp, @message, @logStream, @log\n| filter @message like /time out\\/1/\n| sort @timestamp desc"
        );
        let url = insights_url(
            "ap-southeast-2",
            &["/ecs/doors-api".into(), "/ecs/web".into()],
            "fields @message",
            start,
            end,
        );
        assert!(url.starts_with(
            "https://ap-southeast-2.console.aws.amazon.com/cloudwatch/home?region=ap-southeast-2#logsV2:logs-insights$3FqueryDetail$3D~(end~'2026-12-22T10*3a00*3a00.000Z~start~'2026-12-22T09*3a00*3a00.000Z~timeType~'ABSOLUTE~tz~'UTC~editorString~'fields*20*40message~source~(~'*2fecs*2fdoors-api~'*2fecs*2fweb))"
        ), "{url}");
        assert!(
            insights_url("", &[], "", start, end)
                .starts_with("https://console.aws.amazon.com/cloudwatch/home#")
        );
    }

    #[test]
    fn the_s3_link_opens_an_object_or_a_folder() {
        assert_eq!(
            s3_console_url("us-east-1", "doors-logs", "cf/E2.2026-12-22-09.ab.gz"),
            "https://s3.console.aws.amazon.com/s3/object/doors-logs?region=us-east-1&prefix=cf/E2.2026-12-22-09.ab.gz"
        );
        assert_eq!(
            s3_console_url("", "doors-logs", "cf/a b/"),
            "https://s3.console.aws.amazon.com/s3/buckets/doors-logs?prefix=cf/a%20b/"
        );
    }

    #[test]
    fn the_range_box_takes_minutes_durations_and_from_to() {
        use chrono::TimeZone;
        let z = RangeZone::Utc;
        let now = chrono::Utc
            .with_ymd_and_hms(2026, 12, 22, 16, 0, 0)
            .unwrap();
        let n = now.timestamp();
        assert_eq!(read_range("90", n, z), Ok((90, None)));
        assert_eq!(read_range("0", n, z), Ok((1, None)));
        assert_eq!(read_range("3d", n, z), Ok((3 * 24 * 60, None)));
        let end = chrono::Utc
            .with_ymd_and_hms(2026, 12, 22, 12, 30, 0)
            .single();
        assert_eq!(
            read_range("2026-12-22 09:00 to 12:30", n, z),
            Ok((210, end))
        );
        assert_eq!(
            range_text(210, end, z),
            "2026-12-22 09:00 to 2026-12-22 12:30"
        );
        assert_eq!(range_text(60, None, z), "60");
        assert!(read_range("soon", n, z).is_err());
        assert_eq!(s3_range(" ", n, z), Ok((None, None)));
        let (from, to) = s3_range("2026-12-22 09:00 to 12:30", n, z).unwrap();
        assert_eq!(
            (from, to),
            (
                chrono::Utc.with_ymd_and_hms(2026, 12, 22, 9, 0, 0).single(),
                end
            )
        );
        let (from, to) = s3_range("2h", n, z).unwrap();
        assert_eq!(
            (from, to),
            (
                chrono::Utc
                    .with_ymd_and_hms(2026, 12, 22, 14, 0, 0)
                    .single(),
                None
            )
        );
    }

    #[test]
    fn places_split_into_bucket_and_prefix_and_go_up_a_folder() {
        assert_eq!(
            split_place("s3://logs/cf/2026/"),
            ("logs".into(), "cf/2026/".into())
        );
        assert_eq!(split_place("logs"), ("logs".into(), String::new()));
        assert_eq!(parent_prefix("cf/2026/"), "cf/");
        assert_eq!(parent_prefix("cf/"), "");
        assert_eq!(parent_prefix(""), "");
    }

    #[test]
    fn claude_sees_a_capped_scrubbed_sample_and_the_sentence_counts() {
        assert_eq!(ask_sample(3, 10), [0, 1, 2]);
        assert_eq!(ask_sample(10, 4), [0, 1, 8, 9]);
        let lines = [
            (0, "09:00 INFO start"),
            (1, "09:01 ERROR login failed password=hunter2"),
            (8, "09:09 WARN slow"),
        ];
        let p = claude_prompt("app.log", 10, &lines, &[(7, "slow <n> ms".into())]);
        assert!(p.starts_with("Read only: do not change anything."));
        assert!(p.contains("10 lines are shown on the Logs page; you see 3 of them."));
        assert!(p.contains("7  slow <n> ms"));
        assert!(p.contains("password=(hidden)") && !p.contains("hunter2"));
        assert!(p.contains("failed password=(hidden)\n…\n09:09 WARN slow"));
        let long = "x".repeat(300);
        let many: Vec<(usize, &str)> = (0..200).map(|i| (i, long.as_str())).collect();
        let p = claude_prompt("big", 200, &many, &[]);
        assert!(p.len() < ASK_CHARS + 500);
        assert!(p.contains("(cut to fit)"));
    }
}
