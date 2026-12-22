//! W3C extended log format: CloudFront standard logs, and IIS.
//!
//! These files describe themselves. A header names the columns, and every line
//! after it is those columns separated by tabs:
//!
//! ```text
//! #Version: 1.0
//! #Fields: date time x-edge-location sc-status cs-uri-stem x-edge-request-id
//! 2026-09-18 <TAB> 01:23:45 <TAB> SYD1-C1 <TAB> 200 <TAB> /api/login <TAB> AbCdEf==
//! ```
//!
//! Two things make this worth its own module rather than a regex. The date and
//! the time are separate columns, so a timestamp has to be rebuilt from both.
//! And the correlation id is a column by position, not a `key=value` token, so
//! nothing that scans for keys will find it.
//!
//! A layout belongs to the file it was read from, so layouts are registered as
//! files open and `LogFormat::W3c` carries the index of one.

use parking_lot::RwLock;
use std::sync::Arc;

/// Most layouts registered before new ones are refused. One per open file, and
/// a window holding this many logs at once is not a case worth growing for.
pub const MAX_LAYOUTS: usize = 255;

/// The header naming the columns.
const FIELDS_PREFIX: &str = "#fields:";

/// Column names holding the date and the time, in the order they are tried.
const DATE_COLUMNS: [&str; 2] = ["date", "x-edge-date"];
const TIME_COLUMNS: [&str; 2] = ["time", "x-edge-time"];

/// Column names holding the response status, for deciding whether a line failed.
pub const STATUS_COLUMNS: [&str; 4] = [
    "sc-status",
    "x-edge-response-result-type",
    "status",
    "httpstatus",
];

/// Column names carrying an id worth following a request by.
pub const ID_COLUMNS: [&str; 5] = [
    "x-edge-request-id",
    "x-amz-cf-id",
    "cs(x-amz-cf-id)",
    "requestid",
    "x-amzn-trace-id",
];

/// What the columns of one file are called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// Column names, lowercased, in the order they appear on a line.
    columns: Vec<String>,
    date: Option<usize>,
    time: Option<usize>,
}

impl Layout {
    /// Reads a `#Fields:` header. None when the line is not one.
    pub fn from_fields_line(line: &str) -> Option<Self> {
        let rest = line
            .trim_start()
            .strip_prefix(|c| c == '#')
            .map(|r| format!("#{r}"))?;
        let lowered = rest.to_ascii_lowercase();
        let after = lowered.strip_prefix(FIELDS_PREFIX)?;
        // The header itself is space separated even though the rows are tabs.
        let columns: Vec<String> = after.split_whitespace().map(str::to_owned).collect();
        if columns.is_empty() {
            return None;
        }
        let date = first_index(&columns, &DATE_COLUMNS);
        let time = first_index(&columns, &TIME_COLUMNS);
        Some(Self {
            columns,
            date,
            time,
        })
    }

    /// The column names, for offering them as filter fields.
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// Where a named column sits, matched without case.
    pub fn column_of(&self, name: &str) -> Option<usize> {
        let name = name.to_ascii_lowercase();
        self.columns.iter().position(|c| *c == name)
    }

    /// The value of a named column on this line.
    pub fn value<'a>(&self, line: &'a str, name: &str) -> Option<&'a str> {
        let at = self.column_of(name)?;
        cell(line, at)
    }

    /// The line's timestamp, rebuilt from its separate date and time columns.
    pub fn timestamp(&self, line: &str) -> Option<i64> {
        let date = cell(line, self.date?)?;
        let time = cell(line, self.time?)?;
        // Joined with a space, which is what the ISO scanner already reads. The
        // columns carry no zone, and CloudFront writes UTC.
        crate::parse::detect_timestamp(&format!("{date} {time}"))
    }

    /// Byte span of the timestamp as it sits on the line, which is the date and
    /// the time columns and the tab between them.
    pub fn timestamp_span(&self, line: &str) -> Option<(usize, usize)> {
        let (date, time) = (self.date?, self.time?);
        // Only when the two are next to each other, since a span has to be one
        // run of bytes and the view underlines it as a single token.
        if time != date + 1 {
            return None;
        }
        let (start, _) = cell_span(line, date)?;
        let (_, end) = cell_span(line, time)?;
        Some((start, end))
    }

    /// The first id column this line actually carries a value for.
    pub fn id_value<'a>(&self, line: &'a str) -> Option<&'a str> {
        ID_COLUMNS
            .iter()
            .filter_map(|name| self.value(line, name))
            .find(|value| !is_blank(value))
    }

    /// The response status this line reports, when it has one.
    pub fn status<'a>(&self, line: &'a str) -> Option<&'a str> {
        STATUS_COLUMNS
            .iter()
            .filter_map(|name| self.value(line, name))
            .find(|value| !is_blank(value))
    }
}

/// Whether a line is a header rather than data. Those start with `#`.
pub fn is_directive(line: &str) -> bool {
    line.trim_start().starts_with('#')
}

/// A CloudFront cell writes `-` when it has no value, so an empty column and a
/// dash both mean nothing is there.
fn is_blank(value: &str) -> bool {
    value.is_empty() || value == "-"
}

fn first_index(columns: &[String], names: &[&str]) -> Option<usize> {
    names
        .iter()
        .find_map(|name| columns.iter().position(|c| c == name))
}

/// The nth tab-separated cell of a line.
fn cell(line: &str, at: usize) -> Option<&str> {
    let (start, end) = cell_span(line, at)?;
    Some(&line[start..end])
}

/// Byte span of the nth tab-separated cell.
fn cell_span(line: &str, at: usize) -> Option<(usize, usize)> {
    let bytes = line.as_bytes();
    let mut start = 0;
    let mut column = 0;
    for i in 0..=bytes.len() {
        let boundary = i == bytes.len() || bytes[i] == b'\t';
        if !boundary {
            continue;
        }
        if column == at {
            // Trailing \r, since these files are often written with CRLF.
            let mut end = i;
            if end > start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
            return Some((start, end));
        }
        column += 1;
        start = i + 1;
    }
    None
}

/// The layout described by the first lines of a file, when they describe one.
pub fn layout_from_sample(sample: &[&str]) -> Option<Layout> {
    sample
        .iter()
        .find_map(|line| Layout::from_fields_line(line))
}

static REGISTRY: RwLock<Vec<Arc<Layout>>> = RwLock::new(Vec::new());

/// Registers a layout and returns the index `LogFormat::W3c` carries.
///
/// The same layout registered twice gets the same index, so reopening a file,
/// or opening a second file written by the same distribution, costs nothing.
/// None when the registry is full.
pub fn register(layout: Layout) -> Option<u8> {
    let mut registry = REGISTRY.write();
    if let Some(at) = registry.iter().position(|held| **held == layout) {
        return Some(at as u8);
    }
    if registry.len() >= MAX_LAYOUTS {
        return None;
    }
    registry.push(Arc::new(layout));
    Some((registry.len() - 1) as u8)
}

/// One registered layout by index.
pub fn layout(index: u8) -> Option<Arc<Layout>> {
    REGISTRY.read().get(index as usize).cloned()
}

#[cfg(test)]
mod tests {
    use super::{is_directive, layout_from_sample, register, Layout};

    const HEADER: &str =
        "#Fields: date time x-edge-location sc-status cs-uri-stem x-edge-request-id";
    const ROW: &str = "2026-09-18\t01:23:45\tSYD1-C1\t200\t/api/login\tAbCdEf12==";

    fn layout() -> Layout {
        Layout::from_fields_line(HEADER).expect("a header")
    }

    #[test]
    fn the_header_names_every_column() {
        assert_eq!(
            layout().columns(),
            [
                "date",
                "time",
                "x-edge-location",
                "sc-status",
                "cs-uri-stem",
                "x-edge-request-id"
            ]
        );
    }

    #[test]
    fn a_column_is_read_by_name() {
        let l = layout();
        assert_eq!(l.value(ROW, "sc-status"), Some("200"));
        assert_eq!(l.value(ROW, "cs-uri-stem"), Some("/api/login"));
        assert_eq!(l.value(ROW, "x-edge-request-id"), Some("AbCdEf12=="));
        assert_eq!(l.value(ROW, "not-a-column"), None);
    }

    #[test]
    fn a_column_name_is_matched_without_case() {
        assert_eq!(layout().value(ROW, "SC-Status"), Some("200"));
    }

    #[test]
    fn the_timestamp_is_rebuilt_from_the_date_and_time_columns() {
        let at = layout().timestamp(ROW).expect("a timestamp");
        // 2026-09-18 01:23:45 UTC.
        assert_eq!(at, 1_789_694_625_000_000_000);
    }

    #[test]
    fn the_timestamp_span_covers_both_columns_and_the_tab() {
        let (start, end) = layout().timestamp_span(ROW).expect("a span");
        assert_eq!(&ROW[start..end], "2026-09-18\t01:23:45");
    }

    #[test]
    fn the_id_column_is_found_by_name() {
        assert_eq!(layout().id_value(ROW), Some("AbCdEf12=="));
    }

    #[test]
    fn a_dash_means_the_column_is_empty() {
        let l = Layout::from_fields_line("#Fields: date time x-edge-request-id").unwrap();
        assert_eq!(l.id_value("2026-09-18\t01:23:45\t-"), None);
    }

    #[test]
    fn a_trailing_carriage_return_is_not_part_of_the_last_column() {
        let l = layout();
        assert_eq!(
            l.value(&format!("{ROW}\r"), "x-edge-request-id"),
            Some("AbCdEf12==")
        );
    }

    #[test]
    fn a_header_is_recognised_as_a_directive() {
        assert!(is_directive("#Version: 1.0"));
        assert!(is_directive(HEADER));
        assert!(!is_directive(ROW));
    }

    #[test]
    fn a_line_that_is_not_a_fields_header_describes_nothing() {
        assert_eq!(Layout::from_fields_line("#Version: 1.0"), None);
        assert_eq!(Layout::from_fields_line(ROW), None);
        assert_eq!(Layout::from_fields_line("#Fields:"), None);
    }

    #[test]
    fn the_layout_is_found_in_a_sample_that_starts_with_other_directives() {
        let sample = ["#Version: 1.0", HEADER, ROW];
        let found = layout_from_sample(&sample).expect("a layout");
        assert_eq!(found.value(ROW, "sc-status"), Some("200"));
    }

    #[test]
    fn the_same_layout_registers_once() {
        let first = register(layout()).expect("registered");
        let again = register(layout()).expect("registered");
        assert_eq!(first, again);
    }

    #[test]
    fn the_status_column_is_found() {
        assert_eq!(layout().status(ROW), Some("200"));
    }

    /// Two CloudFront standard log files joined, as the Logs page reads them from S3: each keeps
    /// its own header lines, which are drawn as directives and never parsed as rows.
    #[test]
    fn joined_cloudfront_files_read_as_one_w3c_log() {
        use crate::parse::{detect_format, parse_line, Level, LogFormat};
        let header = "#Version: 1.0\n#Fields: date time x-edge-location sc-bytes c-ip cs-method cs(Host) cs-uri-stem sc-status cs(Referer) cs(User-Agent) cs-uri-query cs(Cookie) x-edge-result-type x-edge-request-id x-host-header cs-protocol cs-bytes time-taken";
        let row = |t: &str, status: u16, id: &str| {
            format!("2026-12-22\t{t}\tSYD1-C1\t512\t203.0.113.7\tGET\td111.cloudfront.net\t/api\t{status}\t-\tMozilla/5.0\t-\t-\tError\t{id}\tdoors.example.com\thttps\t220\t0.012")
        };
        let text = format!(
            "{header}\n{}\n{header}\n{}\n",
            row("09:00:05", 200, "id-a"),
            row("10:00:05", 504, "id-b")
        );
        let lines: Vec<&str> = text.lines().collect();
        let LogFormat::W3c(index) = detect_format(&lines) else {
            panic!("CloudFront reads as W3C");
        };
        let format = LogFormat::W3c(index);
        let late = parse_line(lines[5], format);
        assert_eq!(late.level, Some(Level::Error));
        assert!(late.timestamp > parse_line(lines[2], format).timestamp);
        assert_eq!(parse_line(lines[3], format).timestamp, None);
        let l = super::layout(index).expect("registered");
        assert_eq!(l.id_value(lines[5]), Some("id-b"));
    }
}
