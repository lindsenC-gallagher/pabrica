//! What can be typed at a place in a `.http` file, which may be half typed.

use std::ops::Range;

use crate::parse::METHODS;
use crate::{LineKind, Origin, Variables, lines};

/// Common request headers, each with values worth offering.
const HEADERS: [(&str, &[&str]); 18] = [
    ("Accept", MEDIA),
    ("Accept-Encoding", &["gzip, deflate, br", "identity"]),
    ("Accept-Language", &["en", "en-NZ"]),
    ("Authorization", &["Bearer ", "Basic ", "GGL-API-KEY "]),
    ("Cache-Control", &["no-cache", "no-store"]),
    ("Connection", &["keep-alive", "close"]),
    ("Content-Type", MEDIA),
    ("Cookie", &[]),
    ("Host", &[]),
    ("If-Match", &["*"]),
    ("If-Modified-Since", &[]),
    ("If-None-Match", &["*"]),
    ("Origin", &[]),
    ("Prefer", &["return=representation", "return=minimal"]),
    ("Referer", &[]),
    ("User-Agent", &[]),
    ("X-API-Key", &[]),
    ("X-Requested-With", &["XMLHttpRequest"]),
];
const MEDIA: &[&str] = &[
    "application/json",
    "application/xml",
    "application/x-www-form-urlencoded",
    "application/octet-stream",
    "multipart/form-data",
    "text/plain",
    "text/html",
    "*/*",
];
/// The dynamic variables, in a form ready to use.
const DYNAMIC: [&str; 7] = [
    "$guid",
    "$timestamp",
    "$randomInt 1 100",
    "$datetime iso8601",
    "$datetime rfc1123",
    "$localDatetime iso8601",
    "$localDatetime rfc1123",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub label: String,
    /// Where a variable comes from; empty for the rest. Never a value.
    pub detail: String,
    /// Written over the range.
    pub insert: String,
}

/// The suggestions at byte `offset`, best first, and the bytes they replace. With `asked` off
/// (typing, not a key) it stays quiet until there is something to go on.
pub fn suggest(
    text: &str,
    offset: usize,
    asked: bool,
    vars: &Variables,
) -> Option<(Range<usize>, Vec<Suggestion>)> {
    let (line, mut kind) = lines(text)
        .into_iter()
        .find(|(r, _)| r.start <= offset && offset <= r.end)?;
    if kind == LineKind::Blank && asked {
        // What a letter typed here would make of the line.
        let typed = format!("{}x{}", &text[..offset], &text[offset..]);
        (_, kind) = lines(&typed)
            .into_iter()
            .find(|(r, _)| r.start == line.start)?;
    }
    let before = &text[line.start..offset];
    if matches!(kind, LineKind::Comment | LineKind::Separator) {
        return None;
    }
    let plain = |start: usize, list: &mut dyn Iterator<Item = &str>, after: &str| {
        let items = list
            .map(|l| Suggestion {
                label: l.trim_end().to_owned(),
                detail: String::new(),
                insert: format!("{l}{after}"),
            })
            .collect();
        (line.start + start..offset, items)
    };
    let (range, items) =
        if let Some(open) = before.rfind("{{").filter(|o| !before[*o..].contains("}}")) {
            let typed = before[open + 2..].trim_start().len();
            // Braces the editor closed by itself are written over, not doubled.
            let closed = text[offset..line.end]
                .bytes()
                .take(2)
                .take_while(|b| *b == b'}')
                .count();
            let named = vars.names().into_iter().map(|(n, o)| (n, origin_label(&o)));
            let made = DYNAMIC.map(|d| (d.to_owned(), origin_label(&Origin::Dynamic)));
            let items = named
                .chain(made)
                .map(|(label, detail)| Suggestion {
                    insert: format!("{label}}}}}"),
                    label,
                    detail,
                })
                .collect();
            return pick(text, offset - typed..offset + closed, offset, items);
        } else {
            let word = before.trim_start();
            let start = before.len() - word.len();
            match kind {
                LineKind::Request if !word.contains(char::is_whitespace) => {
                    plain(start, &mut METHODS.into_iter(), " ")
                }
                LineKind::Header => match word.split_once(':') {
                    None => plain(start, &mut HEADERS.iter().map(|(n, _)| *n), ": "),
                    Some((name, value)) => {
                        let (_, values) = HEADERS
                            .iter()
                            .find(|(n, _)| n.eq_ignore_ascii_case(name.trim()))?;
                        let start = before.len() - value.trim_start().len();
                        let (r, items) = plain(start, &mut values.iter().copied(), "");
                        return pick(text, r, offset, items);
                    }
                },
                _ => return None,
            }
        };
    if range.is_empty() && !asked {
        return None;
    }
    pick(text, range, offset, items)
}

/// Keeps what matches the typed part, names that start with it first.
fn pick(
    text: &str,
    range: Range<usize>,
    offset: usize,
    mut items: Vec<Suggestion>,
) -> Option<(Range<usize>, Vec<Suggestion>)> {
    let typed = text[range.start..offset].to_lowercase();
    // Typed in full: a list now would only take the next Enter.
    if items.iter().any(|i| i.label.to_lowercase() == typed) && range.end == offset {
        return None;
    }
    items.retain(|i| i.label.to_lowercase().contains(&typed));
    // Enter takes the first: the one typed in full, then a variable by length. The fixed lists
    // already have the most used first.
    items.sort_by_key(|i| {
        let label = i.label.to_lowercase();
        let starts = !typed.is_empty() && label.starts_with(&typed);
        let length = if starts && !i.detail.is_empty() {
            label.len()
        } else {
            0
        };
        (label != typed, !starts, length)
    });
    (!items.is_empty()).then_some((range, items))
}

/// Where a variable is from, in a few words.
pub fn origin_label(o: &Origin) -> String {
    match o {
        Origin::Dynamic => "made when sent".into(),
        Origin::File => "this file".into(),
        Origin::Env(e) => e.clone(),
        Origin::Keystore { env, set, .. } => {
            let set = match set {
                Some(true) => " set",
                Some(false) => " not set",
                None => "",
            };
            format!("{env}, secret{set}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_typed_in_full_comes_first_then_the_shortest() {
        let text = "@my_host = 1\n@hostname = 2\n@hosts = 3\n@host = 4\nGET {{host}}\n";
        let file = crate::variables(text);
        let vars = Variables {
            file: &file,
            envs: &Default::default(),
            env: None,
            is_set: &|_| None,
        };
        let names = |typed: &str| -> Vec<String> {
            let at = text.find(typed).unwrap() + typed.len();
            let (_, items) = suggest(text, at, true, &vars).unwrap();
            items.into_iter().map(|i| i.label).collect()
        };
        assert_eq!(names("{{host"), ["host", "hosts", "hostname", "my_host"]);
        assert_eq!(
            names("{{")[..2],
            ["my_host", "hostname"],
            "nothing typed: file order"
        );
    }
    use crate::{Dynamic, parse_env, variables};

    const ENVS: &str = r#"{ "$shared": { "version": "v2" },
        "dev": { "host": "https://dev", "token": { "keystore": "rest:dev" }, "pass": "hunter2" } }"#;

    /// The suggestions at `|` in `text`.
    fn at(text: &str, asked: bool) -> Option<(String, Vec<Suggestion>)> {
        let offset = text.find('|').unwrap();
        let text = text.replacen('|', "", 1);
        let (file, envs) = (variables(&text), parse_env(ENVS).unwrap());
        let vars = Variables {
            file: &file,
            envs: &envs,
            env: Some("dev"),
            is_set: &|_| Some(true),
        };
        let (r, items) = suggest(&text, offset, asked, &vars)?;
        Some((text[r].to_owned(), items))
    }

    fn labels(text: &str, asked: bool) -> Vec<String> {
        at(text, asked)
            .map(|(_, i)| i.into_iter().map(|i| i.label).collect())
            .unwrap_or_default()
    }

    #[test]
    fn methods_headers_and_values_come_where_they_fit() {
        assert_eq!(labels("po|", false), ["POST"]);
        assert_eq!(labels("p|", false)[..3], ["POST", "PUT", "PATCH"]);
        assert_eq!(labels("###\n|", true).len(), 9);
        assert!(
            at("###\n|", false).is_none(),
            "quiet until a letter or the key"
        );
        assert!(at("GET|", false).is_none(), "typed in full");
        assert!(at("GET https://x|", true).is_none());
        let (typed, items) = at("GET x\ncontent|", false).unwrap();
        assert_eq!(
            (typed.as_str(), items[0].insert.as_str()),
            ("content", "Content-Type: ")
        );
        assert_eq!(labels("GET x\nA: b\n|", true).len(), HEADERS.len());
        assert_eq!(labels("GET x\naccept: |", false)[0], "application/json");
        assert_eq!(
            labels("GET x\nAccept: text/|", false),
            ["text/plain", "text/html"]
        );
        assert!(at("GET x\n\n{ \"po|", true).is_none(), "a body has none");
        assert!(at("# {{|", true).is_none(), "nor a comment");
    }

    #[test]
    fn variables_come_after_two_braces_anywhere_with_where_they_are_from() {
        let (_, items) = at("@api = 1\n@api = 2\nGET {{|", false).unwrap();
        let of = |l: &str| {
            let mut found = items.iter().filter(|i| i.label == l);
            let one = found.next().unwrap().detail.clone();
            assert!(found.next().is_none(), "{l} once");
            one
        };
        assert_eq!(of("api"), "this file");
        assert_eq!(of("host"), "dev");
        assert_eq!(of("version"), "$shared");
        assert_eq!(of("token"), "dev, secret set");
        assert_eq!(of("$guid"), "made when sent");
        assert!(!format!("{items:?}").contains("hunter2"));
        for text in [
            "GET x\nA: {{ho|",
            "GET x\n\n{ \"a\": {{ho|",
            "@a = {{ ho|",
            "GET {{a}}/{{ho|",
        ] {
            assert_eq!(labels(text, false), ["host"], "{text}");
        }
        // The closing braces are written once.
        for text in ["GET {{ho|", "GET {{ho|}", "GET {{ho|}}/x"] {
            let (range, items) = at(text, false).unwrap();
            assert!(
                range.starts_with("ho") && items[0].insert == "host}}",
                "{range}"
            );
        }
        assert_eq!(at("GET {{ho|}}/x", false).unwrap().0, "ho}}");
        assert!(at("GET {{host}}|", true).is_none());
    }

    #[test]
    fn every_dynamic_suggestion_fills_in() {
        let d = Dynamic {
            now_ms: 0,
            local_offset_s: 0,
            random: &|| 7,
        };
        for name in DYNAMIC {
            assert!(d.value(name).is_some(), "{name}");
        }
    }
}
