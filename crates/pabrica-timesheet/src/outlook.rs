//! Calendar events from Outlook on the web, read inside the user's own signed-in page. The read
//! script (see `script.rs`) posts what Outlook's own JSON endpoints answered; this module turns
//! that into the `{subject, startWithTimezone, endWithTimezone}` array `parse_events` reads.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde_json::{Value, json};

use crate::input::add_days;

/// The calendar page the Timesheet page opens.
pub const OUTLOOK_URL: &str = "https://outlook.office.com/calendar/view/workweek";

/// Whether `host` is Outlook on the web, so its pages may answer the calendar script.
pub fn is_outlook_host(host: &str) -> bool {
    matches!(
        host,
        "outlook.office.com" | "outlook.office365.com" | "outlook.cloud.microsoft"
    )
}

/// One calendar item as Outlook gave it.
#[derive(Clone, Debug, PartialEq)]
pub struct OutlookItem {
    pub subject: String,
    /// RFC 3339, in UTC when Outlook gave no offset.
    pub start: String,
    pub end: String,
    pub all_day: bool,
    pub cancelled: bool,
    /// "Free", "Busy", "Tentative", "OOF"...
    pub show_as: String,
}

/// The week's range for the read script: Monday 00:00 to the next Monday 00:00 in `tz`, in UTC.
pub fn week_range(monday: Date, tz: &TimeZone) -> (Timestamp, Timestamp) {
    let at = |d: Date| {
        d.to_zoned(tz.clone())
            .map(|z| z.timestamp())
            .unwrap_or(Timestamp::UNIX_EPOCH)
    };
    (at(monday), at(add_days(monday, 7)))
}

/// A time as Outlook wrote it, made an instant: no offset means UTC, as the script asks for.
fn utc(s: &str) -> Option<String> {
    let s = s.trim();
    if s.parse::<Timestamp>().is_ok() {
        return Some(s.to_owned());
    }
    let z = format!("{s}Z");
    z.parse::<Timestamp>().is_ok().then_some(z)
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// A time field: a plain string (OWA service) or `{ DateTime, TimeZone }` (REST).
fn time(v: &Value, key: &str) -> Option<String> {
    match v.get(key)? {
        Value::String(s) => utc(s),
        Value::Object(o) => utc(o.get("DateTime")?.as_str()?),
        _ => None,
    }
}

fn item(v: &Value) -> Option<OutlookItem> {
    let flag = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
    let show_as = match text(v, "ShowAs") {
        "" => text(v, "FreeBusyType"),
        s => s,
    };
    let show_as = match show_as {
        "" => text(v, "LegacyFreeBusyStatus"),
        s => s,
    };
    Some(OutlookItem {
        subject: text(v, "Subject").trim().to_owned(),
        start: time(v, "Start")?,
        end: time(v, "End")?,
        all_day: flag("IsAllDayEvent") || flag("IsAllDay"),
        cancelled: flag("IsCancelled"),
        show_as: show_as.to_owned(),
    })
}

/// The item array in any of the answers the script may bring: `GetCalendarView`
/// (`Body.Items`), `FindItem` (`Body.ResponseMessages.Items[0].RootFolder.Items`) or the REST
/// calendar view (`value`).
fn item_array(body: &Value) -> Option<&Vec<Value>> {
    body.pointer("/Body/Items")
        .or_else(|| body.pointer("/Body/ResponseMessages/Items/0/RootFolder/Items"))
        .or_else(|| body.get("value"))
        .and_then(Value::as_array)
}

/// Why an answer had no items: Outlook's own error text when it gave one.
fn owa_error(body: &Value) -> Option<String> {
    for p in [
        "/Body/ResponseMessages/Items/0/MessageText",
        "/Body/MessageText",
        "/error/message",
        "/Body/ExceptionName",
    ] {
        if let Some(s) = body.pointer(p).and_then(Value::as_str) {
            return Some(s.to_owned());
        }
    }
    None
}

/// The read script's result: `{ via, attempts: [{ via, status, body }] }`, where `body` is the
/// first answer that held items. Returns the items and which endpoint gave them.
pub fn parse_read(result: &Value) -> Result<(Vec<OutlookItem>, String), String> {
    let attempts = result
        .get("attempts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut tried = Vec::new();
    for a in &attempts {
        let via = text(a, "via");
        let status = a.get("status").and_then(Value::as_i64).unwrap_or(0);
        let body = a.get("body").cloned().unwrap_or(Value::Null);
        if status == 200
            && let Some(items) = item_array(&body)
        {
            return Ok((items.iter().filter_map(item).collect(), via.to_owned()));
        }
        let why = owa_error(&body).unwrap_or_else(|| match status {
            401 | 403 => "not signed in".to_owned(),
            0 => "no answer".to_owned(),
            s => format!("HTTP {s}"),
        });
        tried.push(format!("{via}: {why}"));
    }
    Err(if tried.is_empty() {
        "Outlook gave no answer. Is the Outlook tab signed in?".to_owned()
    } else {
        format!(
            "Outlook did not give the calendar ({}). Sign in to Outlook in its tab, then read again.",
            tried.join("; ")
        )
    })
}

/// The events to time: not all-day, not cancelled, not shown as free. All-day ones come back
/// apart by subject, so the page can say to mark a holiday or leave day instead.
pub fn to_events_json(items: &[OutlookItem]) -> (String, Vec<String>) {
    let mut all_day = Vec::new();
    let mut out = Vec::new();
    for i in items {
        if i.cancelled || i.show_as.eq_ignore_ascii_case("free") || i.subject.is_empty() {
            continue;
        }
        if i.all_day {
            all_day.push(i.subject.clone());
            continue;
        }
        out.push(json!({
            "subject": i.subject,
            "startWithTimezone": i.start,
            "endWithTimezone": i.end,
        }));
    }
    (Value::Array(out).to_string(), all_day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attempt(via: &str, status: i64, body: Value) -> Value {
        json!({ "via": via, "status": status, "body": body })
    }

    #[test]
    fn get_calendar_view_items_are_read_with_their_offsets() {
        let body = json!({ "Body": { "Items": [
            { "Subject": " Stand up ", "Start": "2026-12-21T09:00:00+13:00", "End": "2026-12-21T09:15:00+13:00", "FreeBusyType": "Busy" },
            { "Subject": "Christmas", "Start": "2026-12-25T00:00:00+13:00", "End": "2026-12-26T00:00:00+13:00", "IsAllDayEvent": true },
        ] } });
        let (items, via) =
            parse_read(&json!({ "attempts": [attempt("GetCalendarView", 200, body)] })).unwrap();
        assert_eq!(via, "GetCalendarView");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].subject, "Stand up");
        assert_eq!(items[0].start, "2026-12-21T09:00:00+13:00");
        assert!(items[1].all_day);
    }

    #[test]
    fn find_item_and_rest_answers_are_read_and_no_offset_means_utc() {
        let find = json!({ "Body": { "ResponseMessages": { "Items": [ { "RootFolder": { "Items": [
            { "Subject": "Sprint review", "Start": "2026-12-21T20:00:00", "End": "2026-12-21T21:00:00", "LegacyFreeBusyStatus": "Busy" }
        ] } } ] } } });
        let (items, via) = parse_read(&json!({ "attempts": [
            attempt("GetCalendarView", 500, json!({ "Body": { "ExceptionName": "OwaInvalidRequestException" } })),
            attempt("FindItem", 200, find),
        ] }))
        .unwrap();
        assert_eq!(via, "FindItem");
        assert_eq!(items[0].start, "2026-12-21T20:00:00Z");

        let rest = json!({ "value": [ { "Subject": "1:1", "IsCancelled": true, "ShowAs": "Busy",
            "Start": { "DateTime": "2026-12-22T01:00:00.0000000", "TimeZone": "UTC" },
            "End": { "DateTime": "2026-12-22T01:30:00.0000000", "TimeZone": "UTC" } } ] });
        let (items, _) = parse_read(&json!({ "attempts": [attempt("rest", 200, rest)] })).unwrap();
        assert_eq!(items[0].start, "2026-12-22T01:00:00.0000000Z");
        assert!(items[0].cancelled);
    }

    #[test]
    fn a_failed_read_says_what_each_endpoint_answered() {
        let e = parse_read(&json!({ "attempts": [
            attempt("GetCalendarView", 440, Value::Null),
            attempt("FindItem", 401, Value::Null),
        ] }))
        .unwrap_err();
        assert!(e.contains("GetCalendarView: HTTP 440"), "{e}");
        assert!(e.contains("FindItem: not signed in"), "{e}");
        assert!(parse_read(&json!({})).unwrap_err().contains("no answer"));
    }

    #[test]
    fn events_drop_cancelled_free_and_all_day_items_and_parse_as_input() {
        let it = |s: &str, all_day, cancelled, show_as: &str| OutlookItem {
            subject: s.into(),
            start: "2026-12-21T09:00:00+13:00".into(),
            end: "2026-12-21T10:00:00+13:00".into(),
            all_day,
            cancelled,
            show_as: show_as.into(),
        };
        let (json, all_day) = to_events_json(&[
            it("Planning", false, false, "Busy"),
            it("Gone", false, true, "Busy"),
            it("Focus time", false, false, "Free"),
            it("Leave", true, false, "OOF"),
        ]);
        assert_eq!(all_day, ["Leave"]);
        let tz = TimeZone::get("Pacific/Auckland").unwrap();
        let events = crate::parse_events(&json, &tz).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].subject, "Planning");
        assert_eq!(events[0].date, jiff::civil::date(2026, 12, 21));
        assert_eq!(events[0].minutes, 60.0);
    }

    #[test]
    fn the_week_range_is_local_midnight_to_midnight_in_utc() {
        let tz = TimeZone::get("Pacific/Auckland").unwrap();
        let (a, b) = week_range(jiff::civil::date(2026, 12, 21), &tz);
        assert_eq!(a.to_string(), "2026-12-20T11:00:00Z");
        assert_eq!(b.to_string(), "2026-12-27T11:00:00Z");
    }
}
