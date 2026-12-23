//! Takes secrets out of text from outside, such as a server's reply, in the forms they come in.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use aho_corasick::{AhoCorasick, AhoCorasickBuilder, Input, MatchKind};

use crate::{HIDDEN, looks_secret};

/// Shorter secrets are left alone: hiding every `1234` would spoil the text and give it away.
pub const MIN_HIDDEN: usize = 6;

/// The secrets to look for, as they are and as Base64.
pub struct Hider {
    needles: Vec<Needle>,
    /// Finds where a needle may start, so only those places are checked in full.
    starts: Option<AhoCorasick>,
    /// The needles to check at a match of each start.
    of_start: Vec<Vec<usize>>,
}

struct Needle {
    /// Each character's written forms.
    chars: Vec<Vec<Form>>,
    base64: bool,
}

/// One way to write a character: itself, or encoded, when upper and lower case mean the same.
enum Form {
    Itself(String),
    Encoded(String),
}

/// Enough characters to make a chance match rare.
const START: usize = 3;

/// Characters compared before a text is given up, about a second of work in a debug build. Only
/// a text made of beginnings of a secret gets near it.
const MAX_WORK: usize = 4_000_000;

/// Shown in place of a text that was given up: never the text itself.
pub const WITHHELD: &str = "This was not shown. So much of it looks like the start of a keystore secret that checking it all would take minutes.";

impl Hider {
    pub fn new(secrets: impl IntoIterator<Item = String>) -> Self {
        let mut all: Vec<(String, bool)> = Vec::new();
        for s in secrets {
            let s = s.trim();
            if s.chars().count() < MIN_HIDDEN {
                continue;
            }
            let forms = base64_forms(s.as_bytes());
            let url = forms.iter().map(|b| b.replace('+', "-").replace('/', "_"));
            all.push((s.to_owned(), false));
            all.extend(url.chain(forms.clone()).map(|b| (b, true)));
        }
        all.sort();
        all.dedup();
        let needles: Vec<_> = all
            .into_iter()
            .map(|(s, base64)| Needle {
                chars: s.chars().map(written).collect(),
                base64,
            })
            .collect();
        let mut by_start: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
        for (i, n) in needles.iter().enumerate() {
            for s in n.starts() {
                by_start
                    .entry(s.to_ascii_lowercase())
                    .or_default()
                    .insert(i);
            }
        }
        let starts: Vec<&String> = by_start.keys().collect();
        // One place can match a longer start and a shorter one, and only one of them is reported.
        let of_start = starts.iter().map(|s| {
            let longer = by_start.range::<String, _>(*s..);
            let longer = longer.take_while(|(l, _)| l.starts_with(*s));
            let shorter = s.char_indices().filter_map(|(i, _)| by_start.get(&s[..i]));
            let all: BTreeSet<_> = longer.map(|(_, n)| n).chain(shorter).flatten().collect();
            all.into_iter().copied().collect()
        });
        let of_start: Vec<Vec<usize>> = of_start.collect();
        Self {
            of_start,
            starts: AhoCorasickBuilder::new()
                .ascii_case_insensitive(true)
                .match_kind(MatchKind::LeftmostFirst)
                .build(&starts)
                .ok()
                .filter(|_| !starts.is_empty()),
            needles,
        }
    }

    /// `text` with every secret as [`HIDDEN`], and whether there was one. A text that would take
    /// too long is [`WITHHELD`] whole.
    pub fn hide(&self, text: &str) -> (String, bool) {
        let next = |at| {
            let found = self.starts.as_ref()?.find(Input::new(text).range(at..))?;
            Some((
                found.start(),
                &self.of_start[found.pattern().as_usize()][..],
            ))
        };
        self.hide_from(text, MAX_WORK, next)
            .unwrap_or_else(|| (WITHHELD.to_owned(), true))
    }

    /// `next` gives the first place at or after another where a needle may start, and which ones.
    /// `None` once the work passes `limit`.
    fn hide_from<'a>(
        &'a self,
        text: &str,
        limit: usize,
        next: impl Fn(usize) -> Option<(usize, &'a [usize])>,
    ) -> Option<(String, bool)> {
        let work = Cell::new(0);
        let mut out = String::with_capacity(text.len());
        let (mut at, mut kept) = (0, 0);
        while let Some((found, which)) = next(at) {
            if work.get() > limit {
                return None;
            }
            at = found;
            let end = which
                .iter()
                .map(|n| &self.needles[*n])
                .filter_map(|n| Some((n.end(text, at, &work)?, n.base64)))
                .max();
            let Some((mut end, base64)) = end else {
                at += text[at..].chars().next().map_or(1, char::len_utf8);
                continue;
            };
            let mut start = at;
            if base64 {
                // The characters beside it hold a few of the secret's bits.
                let part = |c: &char| c.is_ascii_alphanumeric() || "+/-_".contains(*c);
                if text[kept..at].chars().next_back().is_some_and(|c| part(&c)) {
                    start -= 1;
                }
                end += text[end..]
                    .chars()
                    .next()
                    .filter(part)
                    .map_or(0, char::len_utf8);
            }
            out.push_str(&text[kept..start]);
            out.push_str(HIDDEN);
            (at, kept) = (end, end);
        }
        out.push_str(&text[kept..]);
        Some((out, kept > 0))
    }
}

impl Needle {
    /// Where it ends if it starts at `at`.
    fn end(&self, text: &str, at: usize, work: &Cell<usize>) -> Option<usize> {
        let mut places = vec![at];
        for forms in &self.chars {
            work.set(work.get() + places.len());
            let mut next = Vec::new();
            for p in places {
                for end in forms.iter().filter_map(|f| Some(p + f.len_in(&text[p..])?)) {
                    if !next.contains(&end) {
                        next.push(end);
                    }
                }
            }
            if next.is_empty() {
                return None;
            }
            places = next;
        }
        places.into_iter().max()
    }

    /// Every way to write its first characters.
    fn starts(&self) -> Vec<String> {
        let mut out = vec![String::new()];
        for forms in self.chars.iter().take(START) {
            let longer = |s: &String| -> Vec<String> {
                forms.iter().map(|f| format!("{s}{}", f.text())).collect()
            };
            out = out.iter().flat_map(longer).collect();
        }
        out
    }
}

impl Form {
    fn text(&self) -> &str {
        match self {
            Self::Itself(s) | Self::Encoded(s) => s,
        }
    }

    /// Its length when `text` starts with it.
    fn len_in(&self, text: &str) -> Option<usize> {
        let start = text.get(..self.text().len())?;
        let same = match self {
            Self::Itself(s) => start == s,
            Self::Encoded(s) => start.eq_ignore_ascii_case(s),
        };
        same.then_some(start.len())
    }
}

/// `c` as itself, URL-encoded, and escaped as in JSON or HTML.
fn written(c: char) -> Vec<Form> {
    let mut utf16 = [0; 2];
    let units = c.encode_utf16(&mut utf16).iter();
    let bytes = c.to_string().into_bytes();
    let mut out = vec![
        bytes.iter().map(|b| format!("%{b:02x}")).collect(),
        units.map(|u| format!("\\u{u:04x}")).collect::<String>(),
    ];
    let more: &[&str] = match c {
        ' ' => &["+"],
        '\n' => &["\\n"],
        '\t' => &["\\t"],
        '\r' => &["\\r"],
        '\\' => &["\\\\"],
        '/' => &["\\/"],
        '"' => &["\\\"", "&quot;", "&#34;"],
        '&' => &["&amp;"],
        '<' => &["&lt;"],
        '>' => &["&gt;"],
        '\'' => &["&#39;", "&#x27;", "&apos;"],
        _ => &[],
    };
    out.extend(more.iter().map(|s| (*s).to_owned()));
    let mut out: Vec<_> = out.into_iter().map(Form::Encoded).collect();
    out.push(Form::Itself(c.to_string()));
    out
}

/// The part of `secret`'s Base64 that is the same whatever stands before and after it, as in
/// `Basic base64(user:secret)`: one form for each way it can line up.
fn base64_forms(secret: &[u8]) -> Vec<String> {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    (0..3)
        .map(|before| {
            let bits = |i: usize| -> u8 {
                let byte = (i / 8).checked_sub(before).and_then(|b| secret.get(b));
                byte.map_or(0, |b| b >> (7 - i % 8) & 1)
            };
            let first = (before * 8).div_ceil(6);
            let last = (before + secret.len()) * 8 / 6;
            (first..last)
                .map(|n| {
                    let six = (0..6).fold(0, |v, i| v << 1 | bits(n * 6 + i));
                    char::from(ABC[usize::from(six)])
                })
                .collect()
        })
        .collect()
}

/// A request's label for the history and the log: a secret typed straight into its URL is hidden.
pub fn hide_plain(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut from = 0;
    for r in plain_parts(label) {
        out.push_str(&label[from..r.start]);
        out.push_str(HIDDEN);
        from = r.end;
    }
    out.push_str(&label[from..]);
    out
}

/// The parts of a request line or a URL that look like a secret in plain text.
pub(crate) fn plain_parts(line: &str) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut at = 0;
    for part in line.split_inclusive(['?', '&', ' ', '#']) {
        let end = part.trim_end_matches(['?', '&', ' ', '#']);
        let (name, value) = end.split_once('=').unwrap_or(("", end));
        if looks_secret(name, value) {
            out.push(at + end.len() - value.len()..at + end.len());
        }
        at += part.len();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "p/ss+W0rd \"é&";

    fn hide(text: &str) -> String {
        Hider::new([SECRET.to_owned()]).hide(text).0
    }

    #[test]
    fn a_secret_is_hidden_as_it_is_and_escaped() {
        let forms = [
            SECRET,
            "p%2Fss%2BW0rd%20%22%C3%A9%26",
            "p%2fss%2bW0rd+%22%c3%a9%26",
            r#"p/ss+W0rd \"é&"#,
            r#"p\/ss+W0rd \"\u00e9\u0026"#,
            "p/ss+W0rd &quot;é&amp;",
        ];
        for f in forms {
            assert_eq!(hide(&format!("a={f};b")), format!("a={HIDDEN};b"), "{f}");
            let twice = format!("{f}{f}");
            assert_eq!(hide(&twice), format!("{HIDDEN}{HIDDEN}"));
        }
        for near in ["p/ss+W0rd", "é%2", "\\u00", "%C3", ""] {
            assert_eq!(hide(near), near);
        }
    }

    #[test]
    fn a_secret_is_hidden_in_base64_wherever_it_lines_up() {
        // Encoded elsewhere: `hunter2!` after 0, 1 and 2 other bytes, then with some after it.
        let h = Hider::new(["hunter2!".to_owned()]);
        for (text, want) in [
            ("aHVudGVyMiE=", "••••••="),
            ("Omh1bnRlcjIh", "O••••••"),
            ("YTpodW50ZXIyIQ==", "YT••••••=="),
            ("Basic dXNlcjpodW50ZXIyIQ==", "Basic dXNlcj••••••=="),
            ("dTpodW50ZXIyIXg=", "dT••••••g="),
        ] {
            let (got, any) = h.hide(text);
            assert!(any && !got.contains("dW50ZXIy"), "{text} gave {got}");
            assert_eq!(
                got.replace("••••••", ""),
                want.replace("••••••", ""),
                "{text}"
            );
        }
        // The URL form, and Base64 that is URL-encoded in turn.
        let h = Hider::new(["??>>??>>".to_owned()]);
        for text in ["Pz8+Pj8/Pj4=", "Pz8-Pj8_Pj4", "Pz8%2BPj8%2FPj4%3D"] {
            assert!(h.hide(text).1, "{text}");
        }
    }

    /// The quick search skips no place that a check of every place would find.
    #[test]
    fn the_quick_search_finds_what_a_check_of_every_place_finds() {
        let secrets = ["aab/+\"&", "ab%2f<é ", "QUJDREVG"].map(str::to_owned);
        let h = Hider::new(secrets.clone());
        let mut parts = vec![
            "a".to_owned(),
            "%".into(),
            "\\".into(),
            "&".into(),
            "é".into(),
        ];
        for s in &secrets {
            for n in 0..6 {
                // Each secret with a mix of its characters' forms.
                let mix = s.chars().enumerate().map(|(i, c)| {
                    let forms = written(c);
                    let t = forms[(i * n + n) % forms.len()].text().to_owned();
                    if n % 2 == 0 { t } else { t.to_uppercase() }
                });
                parts.push(mix.collect());
            }
            parts.extend(base64_forms(s.as_bytes()));
            parts.push(s.clone());
        }
        let mut seed = 7_usize;
        let mut hits = 0;
        for _ in 0..3000 {
            let mut text = String::new();
            for _ in 0..4 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                text.push_str(&parts[(seed >> 33) % parts.len()]);
            }
            let all: Vec<usize> = (0..h.needles.len()).collect();
            let every = |at: usize| (at < text.len()).then_some((at, &all[..]));
            let slow = h.hide_from(&text, usize::MAX, every).unwrap();
            assert_eq!(h.hide(&text), slow, "{text}");
            hits += usize::from(slow.1);
        }
        assert!(hits > 1000, "{hits}");
    }

    /// A server that knows the token could keep a send busy for minutes with its first letters.
    #[test]
    fn a_text_made_to_be_slow_is_withheld_whole() {
        let h = Hider::new(["s3cret-Value/09+x".to_owned()]);
        for part in ["s3c", "s3cret-Value/09+"] {
            let mut text = part.repeat((8 << 20) / part.len());
            text.push_str("s3cret-Value/09+x");
            let start = std::time::Instant::now();
            assert_eq!(h.hide(&text), (WITHHELD.to_owned(), true));
            assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
        }
        // Ordinary text of that size is shown, secret hidden.
        let text = "{\"id\":12,\"name\":\"Ann s3 cret\"},".repeat(100_000) + "s3cret-Value/09+x";
        let (out, any) = h.hide(&text);
        assert!(any && out.ends_with(HIDDEN) && out.len() > 3_000_000);
    }

    #[test]
    fn short_secrets_and_other_text_stay() {
        let h = Hider::new(["12345".to_owned(), String::new(), "  ".into()]);
        assert_eq!(h.hide("id 12345 é"), ("id 12345 é".to_owned(), false));
    }

    #[test]
    fn a_label_loses_a_secret_typed_into_its_url() {
        let l = "GET https://x/a?token=abc&page=2&key={{k}}";
        assert_eq!(
            hide_plain(l),
            format!("GET https://x/a?token={HIDDEN}&page=2&key={{{{k}}}}")
        );
        assert_eq!(
            hide_plain("GET https://me:pw@host/a?b=1"),
            format!("GET {HIDDEN}?b=1")
        );
        assert_eq!(hide_plain("List all doors"), "List all doors");
    }
}
