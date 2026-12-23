//! Takes secrets out of text from outside, such as a server's reply, in the forms they come in.

use crate::{HIDDEN, looks_secret};

/// Shorter secrets are left alone: hiding every `1234` would spoil the text and give it away.
pub const MIN_HIDDEN: usize = 6;

/// The secrets to look for, as they are and as Base64.
pub struct Hider {
    needles: Vec<(Vec<char>, bool)>,
}

impl Hider {
    pub fn new(secrets: impl IntoIterator<Item = String>) -> Self {
        let mut needles = Vec::new();
        for s in secrets {
            let s = s.trim();
            if s.chars().count() < MIN_HIDDEN {
                continue;
            }
            needles.push((s.chars().collect(), false));
            for b in base64_forms(s.as_bytes()) {
                needles.push((
                    b.replace('+', "-").replace('/', "_").chars().collect(),
                    true,
                ));
                needles.push((b.chars().collect(), true));
            }
        }
        Self { needles }
    }

    /// `text` with every secret as [`HIDDEN`], and whether there was one.
    pub fn hide(&self, text: &str) -> (String, bool) {
        let mut out = String::with_capacity(text.len());
        let (mut at, mut kept) = (0, 0);
        while let Some(c) = text[at..].chars().next() {
            let end = self
                .needles
                .iter()
                .filter_map(|(n, base64)| Some((ends(text, at, n)?, *base64)))
                .max();
            let Some((mut end, base64)) = end else {
                at += c.len_utf8();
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
        (out, kept > 0)
    }
}

/// Where `needle` ends if it starts at `at`. Each character may be itself, URL-encoded or
/// escaped as in JSON or HTML.
fn ends(text: &str, at: usize, needle: &[char]) -> Option<usize> {
    let mut places = vec![at];
    for c in needle {
        let mut next = Vec::new();
        for p in places {
            for len in forms(&text[p..], *c).into_iter().flatten() {
                if !next.contains(&(p + len)) {
                    next.push(p + len);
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

/// The length of each form of `c` that `text` starts with.
fn forms(text: &str, c: char) -> [Option<usize>; 4] {
    let itself = text.starts_with(c).then(|| c.len_utf8());
    let mut out = [itself, None, None, None];
    match text.as_bytes().first() {
        Some(b'+') if c == ' ' => out[1] = Some(1),
        Some(b'%') => {
            let mut utf8 = [0; 4];
            let mut rest = text;
            let all = c.encode_utf8(&mut utf8).bytes().all(|b| {
                let hex = rest.strip_prefix('%').and_then(|r| r.get(..2));
                let same = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) == Some(b);
                rest = rest.get(3..).unwrap_or("");
                same
            });
            out[1] = all.then_some(3 * c.len_utf8());
        }
        Some(b'\\') => {
            let after = text.get(1..2).unwrap_or("");
            let short = match c {
                '\n' => "n",
                '\t' => "t",
                '\r' => "r",
                '"' => "\"",
                '\\' => "\\",
                '/' => "/",
                _ => "-",
            };
            out[1] = (after == short).then_some(2);
            let mut utf16 = [0; 2];
            let units = c.encode_utf16(&mut utf16);
            let all = units.iter().enumerate().all(|(i, u)| {
                let hex = text
                    .get(6 * i..6 * i + 6)
                    .and_then(|h| h.strip_prefix("\\u"));
                hex.and_then(|h| u16::from_str_radix(h, 16).ok()) == Some(*u)
            });
            out[2] = all.then_some(6 * units.len());
        }
        Some(b'&') => {
            let names: &[&str] = match c {
                '&' => &["&amp;"],
                '<' => &["&lt;"],
                '>' => &["&gt;"],
                '"' => &["&quot;", "&#34;"],
                '\'' => &["&#39;", "&#x27;", "&apos;"],
                _ => &[],
            };
            out[1] = names
                .iter()
                .find(|n| text.starts_with(**n))
                .map(|n| n.len());
        }
        _ => {}
    }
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
