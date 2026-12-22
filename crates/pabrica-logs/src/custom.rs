//! Log formats described by the user rather than built in.
//!
//! Seven layouts are recognised out of the box, and the eighth is always
//! somebody's in-house format. Rather than adding formats one at a time
//! forever, a regex with named groups says where the fields are:
//!
//! ```text
//! ^(?<timestamp>\S+) (?<level>\w+) \[(?<thread>[^\]]+)\] (?<logger>\S+): (?<message>.*)$
//! ```
//!
//! Every group is optional. The ones that are recognised are `timestamp`,
//! `level`, `logger`, `thread` and `message`; anything else in the pattern is
//! used for matching and then ignored.
//!
//! The set is read once at startup and never changes, so it lives in a
//! [`OnceLock`] rather than being threaded through the per-row parse call.

use regex::bytes::Regex;
use std::sync::OnceLock;

/// Most formats that can be defined. The index is stored in a `u8` so
/// `LogFormat` stays a cheap `Copy` value on the per-row path.
pub const MAX_FORMATS: usize = 255;

/// Group names read off a pattern, in the order they are tried.
const FIELDS: [&str; 5] = ["timestamp", "level", "logger", "thread", "message"];

/// Where each recognised field sits in one line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Fields {
    pub timestamp: Option<(usize, usize)>,
    pub level: Option<(usize, usize)>,
    pub logger: Option<(usize, usize)>,
    pub thread: Option<(usize, usize)>,
    pub message: Option<(usize, usize)>,
}

/// One user-defined format.
#[derive(Debug)]
pub struct CustomFormat {
    pub name: String,
    regex: Regex,
    /// Whether each of [`FIELDS`] appears in the pattern, so a line that does
    /// not match is rejected without looking up absent groups.
    has: [bool; FIELDS.len()],
}

impl CustomFormat {
    /// Compiles a pattern. Fails when the regex is bad, or when it names none
    /// of the recognised fields, which would match lines and describe nothing.
    pub fn new(name: &str, pattern: &str) -> Result<Self, String> {
        let regex = Regex::new(pattern).map_err(|e| format!("{name}: {e}"))?;
        let names: Vec<&str> = regex.capture_names().flatten().collect();
        let has = FIELDS.map(|field| names.contains(&field));
        if !has.iter().any(|found| *found) {
            return Err(format!(
                "{name}: names none of timestamp, level, logger, thread or message"
            ));
        }
        Ok(Self {
            name: name.to_string(),
            regex,
            has,
        })
    }

    /// Whether this format recognises the line at all.
    pub fn matches(&self, line: &[u8]) -> bool {
        self.regex.is_match(line)
    }

    /// Where each field sits, or None when the line does not match.
    pub fn fields(&self, line: &[u8]) -> Option<Fields> {
        let caps = self.regex.captures(line)?;
        let at = |index: usize| -> Option<(usize, usize)> {
            if !self.has[index] {
                return None;
            }
            let m = caps.name(FIELDS[index])?;
            // An empty group is not worth a token, and the view rejects one.
            (m.end() > m.start()).then(|| (m.start(), m.end()))
        };
        Some(Fields {
            timestamp: at(0),
            level: at(1),
            logger: at(2),
            thread: at(3),
            message: at(4),
        })
    }
}

static REGISTRY: OnceLock<Vec<CustomFormat>> = OnceLock::new();

/// Installs the user's formats. Only the first call takes effect, because the
/// set is read once at startup; later calls return false and change nothing.
pub fn set_formats(formats: Vec<CustomFormat>) -> bool {
    let mut formats = formats;
    formats.truncate(MAX_FORMATS);
    REGISTRY.set(formats).is_ok()
}

/// The installed formats, empty when none were set.
pub fn formats() -> &'static [CustomFormat] {
    REGISTRY.get().map(Vec::as_slice).unwrap_or(&[])
}

/// One installed format by index.
pub fn format(index: u8) -> Option<&'static CustomFormat> {
    formats().get(index as usize)
}

/// The share of `sample` a format has to recognise before it is believed.
///
/// Well under half, because a sample usually carries banner lines, stack traces
/// and blank lines that no format matches. High enough that a loose pattern
/// matching the odd line by accident does not win.
const MIN_SHARE: f32 = 0.35;

/// The installed format that best recognises a sample, with its index.
///
/// Ties go to the earlier format, so the order in the config file is the order
/// of preference.
pub fn best_match(sample: &[&str]) -> Option<(u8, &'static CustomFormat)> {
    if sample.is_empty() {
        return None;
    }
    let mut best: Option<(u8, &CustomFormat, usize)> = None;
    for (index, format) in formats().iter().enumerate().take(MAX_FORMATS) {
        let hits = sample
            .iter()
            .filter(|line| format.matches(line.as_bytes()))
            .count();
        if best.is_none_or(|(_, _, most)| hits > most) {
            best = Some((index as u8, format, hits));
        }
    }
    let (index, format, hits) = best?;
    let share = hits as f32 / sample.len() as f32;
    (share >= MIN_SHARE).then_some((index, format))
}

#[cfg(test)]
mod tests {
    use super::{best_match, CustomFormat, Fields};

    const PATTERN: &str =
        r"^(?<timestamp>\S+) (?<level>\w+) \[(?<thread>[^\]]+)\] (?<logger>\S+): (?<message>.*)$";

    fn compiled() -> CustomFormat {
        CustomFormat::new("house", PATTERN).expect("valid pattern")
    }

    #[test]
    fn every_named_field_is_found_where_it_sits() {
        let line = "2026-01-31T09:12:44Z WARN [pool-3] app.Store: disk nearly full";
        let fields = compiled().fields(line.as_bytes()).expect("a match");

        let text = |span: Option<(usize, usize)>| {
            let (start, end) = span.expect("a span");
            &line[start..end]
        };
        assert_eq!(text(fields.timestamp), "2026-01-31T09:12:44Z");
        assert_eq!(text(fields.level), "WARN");
        assert_eq!(text(fields.thread), "pool-3");
        assert_eq!(text(fields.logger), "app.Store");
        assert_eq!(text(fields.message), "disk nearly full");
    }

    #[test]
    fn a_line_the_pattern_does_not_describe_gives_nothing() {
        assert_eq!(compiled().fields(b"nothing like it"), None);
    }

    #[test]
    fn an_empty_group_is_not_given_a_span() {
        let format = CustomFormat::new("empty", r"^(?<level>\w*)(?<message>.*)$").unwrap();
        let fields = format.fields(b" only a message").expect("a match");
        assert_eq!(fields.level, None);
        assert_eq!(fields.message, Some((0, 15)));
    }

    #[test]
    fn a_pattern_naming_no_recognised_field_is_refused() {
        let err = CustomFormat::new("odd", r"^(?<whatever>.*)$").unwrap_err();
        assert!(err.contains("names none of"), "{err}");
    }

    #[test]
    fn a_bad_regex_is_refused_with_its_name() {
        let err = CustomFormat::new("broken", r"^(?<message>[a-").unwrap_err();
        assert!(err.starts_with("broken: "), "{err}");
    }

    #[test]
    fn fields_default_to_nothing_found() {
        assert_eq!(Fields::default().message, None);
    }

    #[test]
    fn no_formats_installed_means_no_best_match() {
        // The registry is empty in this test binary, since nothing sets it.
        assert!(best_match(&["anything at all"]).is_none());
    }
}
