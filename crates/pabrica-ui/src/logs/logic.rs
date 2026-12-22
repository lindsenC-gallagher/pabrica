//! The Logs page's pure parts: how a row is painted, what a right-click picks, the CloudWatch
//! scratch file and group list, and how `logs.set_view` fills the form. No GPUI here.

use std::ops::Range;

use pabrica_core::{LogGroupInfo, LogLine, LogMode, LogsView, Timestamp};
use pabrica_logs::filter::{Highlight, Op, Rule, RuleAction, Target};
use pabrica_logs::parse::{Level, ParsedLine, TokenKind};
use pabrica_logs::when::{self, Zone};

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
}
