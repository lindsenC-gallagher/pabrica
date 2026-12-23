//! Finds secrets kept as plain text in the REST files, and rewrites a file once one has moved to
//! the keystore. It works on the text itself, so the rest of the file keeps its form.

use std::ops::Range;

use crate::hide::plain_parts;
use crate::scan::{LineKind, lines, placeholders};
use crate::{Environments, SHARED, looks_secret, parse_env, variable};

/// One value in the env file.
#[derive(Clone, PartialEq, Eq)]
pub struct EnvSpan {
    pub env: String,
    pub name: String,
    /// From the name's first quote to the value's end.
    pub range: Range<usize>,
    pub value: Range<usize>,
    /// The value as a send reads it, unless it is a keystore reference.
    pub text: Option<String>,
    pub keystore: Option<String>,
}

/// A value to warn about. It never holds the value itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Warning {
    pub range: Range<usize>,
    pub message: String,
    pub kind: WarningKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarningKind {
    /// Make secret can move it.
    Movable,
    /// In a header or a URL: it needs a variable first.
    Inline,
    /// Two environments name one keystore entry.
    Shared,
}

/// Reads the two levels of a valid env file with their places in the text.
struct Reader<'a> {
    text: &'a str,
    at: usize,
    spans: Vec<EnvSpan>,
    /// Each environment's name and the place just inside its `{`.
    envs: Vec<(String, usize)>,
}

impl Reader<'_> {
    fn space(&mut self) {
        let rest = &self.text[self.at..];
        self.at += rest.len() - rest.trim_start().len();
    }

    /// Steps over `c` if it is next.
    fn take(&mut self, c: char) -> bool {
        self.space();
        let is = self.text[self.at..].starts_with(c);
        self.at += usize::from(is) * c.len_utf8();
        is
    }

    /// The place of the JSON value here, stepping over it.
    fn value(&mut self) -> Option<Range<usize>> {
        self.space();
        let start = self.at;
        let mut values = serde_json::Deserializer::from_str(&self.text[start..])
            .into_iter::<serde_json::Value>();
        values.next()?.ok()?;
        self.at = start + values.byte_offset();
        Some(start..self.at)
    }

    fn name(&mut self) -> Option<(usize, String)> {
        let r = self.value()?;
        let name = serde_json::from_str(&self.text[r.clone()]).ok()?;
        self.take(':').then_some((r.start, name))
    }

    fn read(&mut self) -> Option<()> {
        self.take('{');
        while !self.take('}') {
            let (_, env) = self.name()?;
            self.take('{');
            self.envs.push((env.clone(), self.at));
            while !self.take('}') {
                let (start, name) = self.name()?;
                let value = self.value()?;
                let raw = &self.text[value.clone()];
                let (text, keystore) = match serde_json::from_str(raw).ok()? {
                    crate::EnvValue::Secret { keystore } => (None, Some(keystore)),
                    crate::EnvValue::Text(t) => (Some(t), None),
                    _ => (Some(raw.to_owned()), None),
                };
                self.spans.push(EnvSpan {
                    env: env.clone(),
                    name,
                    range: start..value.end,
                    value,
                    text,
                    keystore,
                });
                self.take(',');
            }
            self.take(',');
        }
        Some(())
    }
}

fn read(text: &str) -> Reader<'_> {
    let mut r = Reader {
        text,
        at: 0,
        spans: Vec::new(),
        envs: Vec::new(),
    };
    if parse_env(text).is_ok() {
        r.read();
    }
    r
}

/// Every value in the env file; none while the file does not parse.
pub fn env_spans(text: &str) -> Vec<EnvSpan> {
    read(text).spans
}

/// The keystore entry for `name` in `env`: never one that another variable already uses. Windows
/// ignores case in an entry's name, so this does too.
pub fn keystore_name(envs: &Environments, env: &str, name: &str) -> String {
    let used = |key: &str| {
        envs.0.iter().any(|(e, vars)| {
            vars.iter().any(|(n, v)| {
                (e != env || n != name)
                    && matches!(v, crate::EnvValue::Secret { keystore } if same_entry(keystore, key))
            })
        })
    };
    let base = format!("rest:{env}:{name}");
    let more = (2..).map(|i| format!("{base}-{i}"));
    std::iter::once(base.clone())
        .chain(more)
        .find(|k| !used(k))
        .unwrap_or(base)
}

fn same_entry(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// Another environment that names the keystore entry `key`. `$shared` is meant for all of them.
pub fn sharer<'a>(spans: &'a [EnvSpan], env: &str, key: &str) -> Option<&'a str> {
    spans
        .iter()
        .find(|s| {
            s.env != env
                && s.env != SHARED
                && env != SHARED
                && s.keystore.as_deref().is_some_and(|k| same_entry(k, key))
        })
        .map(|s| s.env.as_str())
}

fn reference(key: &str) -> String {
    format!("{{ \"keystore\": {} }}", serde_json::Value::from(key))
}

/// The env file with `env`'s `name` naming the keystore entry `key`. Only where `is` agrees, so a
/// value typed meanwhile is not lost.
pub fn point_at_keystore(
    text: &str,
    env: &str,
    name: &str,
    key: &str,
    is: impl Fn(&EnvSpan) -> bool,
) -> Option<String> {
    let mut out = text.to_owned();
    let mut spans = env_spans(text);
    spans.retain(|s| s.env == env && s.name == name && is(s));
    for s in spans.iter().rev() {
        out.replace_range(s.value.clone(), &reference(key));
    }
    (!spans.is_empty()).then_some(out)
}

/// The env file with a new `name` in `env`; `None` when it has no such environment or has the name.
pub fn add_secret(text: &str, env: &str, name: &str, key: &str) -> Option<String> {
    let r = read(text);
    if r.spans.iter().any(|s| s.env == env && s.name == name) {
        return None;
    }
    let (_, at) = r.envs.iter().rfind(|(e, _)| e == env)?;
    let empty = !r.spans.iter().any(|s| s.env == env);
    let end = if empty { "\n  " } else { "," };
    let line = format!(
        "\n    {}: {}{end}",
        serde_json::Value::from(name),
        reference(key)
    );
    Some(format!("{}{line}{}", &text[..*at], &text[*at..]))
}

/// The `@name = value` on the line at `offset`, with the place of the value.
pub fn variable_at(text: &str, offset: usize) -> Option<(String, String, Range<usize>)> {
    let (line, _) = lines(text)
        .into_iter()
        .find(|(r, k)| *k == LineKind::Variable && r.start <= offset && offset <= r.end)?;
    let (name, value) = variable(&text[line.clone()])?;
    let range = value_range(text, line);
    Some((name, value, range))
}

/// The trimmed text after the line's `=` or `:`.
fn value_range(text: &str, line: Range<usize>) -> Range<usize> {
    let whole = &text[line.clone()];
    let from = whole.find(['=', ':']).map_or(0, |i| i + 1);
    let value = whole[from..].trim_start();
    let start = line.end - value.len();
    start..start + value.trim_end().len()
}

/// The `.http` file without its `@name = value` lines that hold exactly `value`.
pub fn drop_variable(text: &str, name: &str, value: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for (line, kind) in lines(text) {
        let is = kind == LineKind::Variable
            && variable(&text[line.clone()]).is_some_and(|(n, v)| n == name && v == value);
        if is {
            out.push_str(&text[from..line.start]);
            let rest = &text[line.end..];
            let end = rest.find('\n').map_or(rest.len(), |i| i + 1);
            from = line.end + end;
        }
    }
    out.push_str(&text[from..]);
    (from > 0).then_some(out)
}

/// What to mark in the env file.
pub fn env_warnings(text: &str) -> Vec<Warning> {
    let spans = env_spans(text);
    let mut out = Vec::new();
    for s in &spans {
        if let Some(t) = &s.text
            && looks_secret(&s.name, t)
        {
            out.push(Warning {
                range: s.value.clone(),
                message: format!("{} in {} looks like a secret in plain text.", s.name, s.env),
                kind: WarningKind::Movable,
            });
        }
        if let Some(k) = &s.keystore
            && let Some(other) = sharer(&spans, &s.env, k)
        {
            out.push(Warning {
                range: s.value.clone(),
                message: format!("{} and {other} share one keystore secret, {k}.", s.env),
                kind: WarningKind::Shared,
            });
        }
    }
    out
}

/// What to mark in a `.http` file: variables, headers and URLs.
pub fn http_warnings(text: &str) -> Vec<Warning> {
    let mut out = Vec::new();
    for (line, kind) in lines(text) {
        let whole = &text[line.clone()];
        match kind {
            LineKind::Variable => {
                if let Some((name, value)) = variable(whole)
                    && looks_secret(&name, &value)
                {
                    out.push(Warning {
                        range: value_range(text, line),
                        message: format!("{name} looks like a secret in plain text."),
                        kind: WarningKind::Movable,
                    });
                }
            }
            LineKind::Header => {
                if let Some((name, value)) = whole.split_once(':')
                    && header_secret(name.trim(), value.trim())
                {
                    out.push(Warning {
                        range: value_range(text, line),
                        message: format!("{} looks like it holds a secret.", name.trim()),
                        kind: WarningKind::Inline,
                    });
                }
            }
            LineKind::Request | LineKind::Query => {
                for r in plain_parts(whole) {
                    out.push(Warning {
                        range: line.start + r.start..line.start + r.end,
                        message: "This URL looks like it holds a secret.".into(),
                        kind: WarningKind::Inline,
                    });
                }
            }
            _ => {}
        }
    }
    out
}

/// `Authorization: GGL-API-KEY abc` has a scheme of its own, so any plain second word counts.
fn header_secret(name: &str, value: &str) -> bool {
    let mut words = value.split_whitespace();
    let second = words.nth(1).is_some_and(|w| placeholders(w).is_empty());
    looks_secret(name, value)
        || (name.eq_ignore_ascii_case("authorization") && placeholders(value).is_empty() && second)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENV: &str = r#"{
  "$shared": { "all": { "keystore": "k" } },
  "dev": { "host": "https://dev", "api_key": "a\"bé", "pin": 1234, "t": { "keystore": "rest:x" } },
  "prod": { "t": { "keystore": "rest:x" }, "all": { "keystore": "k" } },
  "new": {}
}
"#;

    #[test]
    fn every_value_of_the_env_file_is_found_in_its_place() {
        let spans = env_spans(ENV);
        let names: Vec<_> = spans
            .iter()
            .map(|s| (s.env.as_str(), s.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("$shared", "all"),
                ("dev", "host"),
                ("dev", "api_key"),
                ("dev", "pin"),
                ("dev", "t"),
                ("prod", "t"),
                ("prod", "all"),
            ]
        );
        assert_eq!(spans[2].text.as_deref(), Some("a\"bé"));
        assert_eq!(&ENV[spans[2].range.clone()], r#""api_key": "a\"bé""#);
        assert_eq!(spans[3].text.as_deref(), Some("1234"));
        assert_eq!(spans[4].keystore.as_deref(), Some("rest:x"));
        assert!(env_spans("{ \"dev\": ").is_empty(), "half typed");
        assert!(env_spans("{ \"dev\": 3 }").is_empty());
    }

    #[test]
    fn moving_a_value_changes_only_that_value() {
        let is = |s: &EnvSpan| s.text.as_deref() == Some("a\"bé");
        let out = point_at_keystore(ENV, "dev", "api_key", "rest:dev:api_key", is).unwrap();
        let want = ENV.replace(r#""a\"bé""#, r#"{ "keystore": "rest:dev:api_key" }"#);
        assert_eq!(out, want);
        assert!(parse_env(&out).is_ok());
        // Another value by now, or another environment's: nothing changes.
        assert_eq!(point_at_keystore(ENV, "dev", "host", "k", is), None);
        assert_eq!(point_at_keystore(ENV, "prod", "api_key", "k", is), None);
    }

    #[test]
    fn a_new_secret_goes_into_its_environment_only() {
        for env in ["dev", "new"] {
            let out = add_secret(ENV, env, "token", "rest:t").unwrap();
            let spans = env_spans(&out);
            let got: Vec<_> = spans.iter().filter(|s| s.name == "token").collect();
            assert_eq!(got.len(), 1, "{out}");
            assert_eq!(
                (got[0].env.as_str(), got[0].keystore.as_deref()),
                (env, Some("rest:t"))
            );
            assert_eq!(spans.len(), env_spans(ENV).len() + 1);
        }
        assert_eq!(add_secret(ENV, "dev", "host", "k"), None, "it has one");
        assert_eq!(add_secret(ENV, "nope", "token", "k"), None);
    }

    #[test]
    fn each_environment_gets_its_own_keystore_entry() {
        let envs = parse_env(ENV).unwrap();
        assert_eq!(keystore_name(&envs, "dev", "token"), "rest:dev:token");
        assert_eq!(keystore_name(&envs, "prod", "token"), "rest:prod:token");
        // `dev` was copied to `prod`, reference and all.
        let copied = r#"{ "dev": { "t": { "keystore": "rest:prod:t" } }, "prod": { "t": { "keystore": "rest:prod:t" } } }"#;
        let envs = parse_env(copied).unwrap();
        assert_eq!(keystore_name(&envs, "prod", "t"), "rest:prod:t-2");
        let spans = env_spans(ENV);
        assert_eq!(sharer(&spans, "dev", "rest:x"), Some("prod"));
        assert_eq!(sharer(&spans, "prod", "k"), None, "$shared is for all");
    }

    /// Windows takes `rest:Dev:t` and `rest:dev:t` for one credential.
    #[test]
    fn names_that_differ_only_in_case_do_not_share_an_entry() {
        let text = r#"{ "dev": { "t": { "keystore": "rest:dev:t" } }, "Dev": { "t": "x" } }"#;
        let envs = parse_env(text).unwrap();
        assert_eq!(keystore_name(&envs, "Dev", "t"), "rest:Dev:t-2");
        assert_eq!(keystore_name(&envs, "dev", "T"), "rest:dev:T-2");
        assert_eq!(keystore_name(&envs, "dev", "t"), "rest:dev:t", "its own");
        let text = text.replace("\"x\"", r#"{ "keystore": "REST:dev:t" }"#);
        assert_eq!(sharer(&env_spans(&text), "dev", "rest:dev:t"), Some("Dev"));
    }

    #[test]
    fn plain_secrets_and_shared_ones_are_marked_without_their_value() {
        let w = env_warnings(ENV);
        let kinds: Vec<_> = w.iter().map(|w| w.kind).collect();
        assert_eq!(
            kinds,
            [
                WarningKind::Movable,
                WarningKind::Shared,
                WarningKind::Shared
            ]
        );
        assert_eq!(&ENV[w[0].range.clone()], r#""a\"bé""#);
        assert!(!w[0].message.contains("bé"), "{}", w[0].message);

        let text = "@api_key =  marker-1 \n@host = https://x\n\n### A\nGET {{host}}/a?token=marker-2&n=1\n&secret=marker-3\nAuthorization: GGL-API-KEY marker-4\nX-Api-Key: {{api_key}}\nAccept: */*\n\n{\"password\": \"in a body\"}\n";
        let w = http_warnings(text);
        let marked: Vec<_> = w.iter().map(|w| (&text[w.range.clone()], w.kind)).collect();
        assert_eq!(
            marked,
            [
                ("marker-1", WarningKind::Movable),
                ("marker-2", WarningKind::Inline),
                ("marker-3", WarningKind::Inline),
                ("GGL-API-KEY marker-4", WarningKind::Inline),
            ]
        );
        assert!(w.iter().all(|w| !w.message.contains("marker")));
        assert!(http_warnings("Authorization: Bearer {{t}}\n").is_empty());
        assert!(http_warnings("GET https://x\nAuthorization: K {{t}}\n").is_empty());
    }

    #[test]
    fn a_moved_variable_leaves_the_http_file() {
        let text = "@a = 1\r\n@pw = marker\r\n@pw = other\nGET https://x/{{pw}}\n\n@pw = marker\n";
        let (name, value, at) = variable_at(text, 10).unwrap();
        assert_eq!((name.as_str(), value.as_str()), ("pw", "marker"));
        assert_eq!(&text[at], "marker");
        assert!(variable_at(text, text.find("GET").unwrap()).is_none());
        let out = drop_variable(text, "pw", "marker").unwrap();
        assert!(
            out.starts_with("@a = 1\r\n@pw = other\nGET https://x/{{pw}}\n"),
            "{out}"
        );
        assert_eq!(drop_variable(text, "pw", "nope"), None);
    }
}
