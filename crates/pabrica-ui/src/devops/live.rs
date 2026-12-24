//! Live mode of the Logs view (`Alt+F`, off until I turn it on): new lines of the search every
//! few seconds. Also the CloudWatch link of one line (`y`).

use std::time::{Duration, Instant};

use chrono::Utc;
use gpui::{Context, Window, px};
use gpui_component::WindowExt as _;
use pabrica_core::devops::{LogLine, LogMode, LogQuery, LogResult};
use pabrica_core::{Command, Timestamp};

use super::{DevopsPage, DevopsView, LinesOf, MAX_LINES, copy, logs_of};
use crate::logs::logic::log_line_url;

/// How often it reads. One `FilterLogEvents` call per log group, which AWS does not bill.
const EVERY: Duration = Duration::from_secs(5);
/// CloudWatch shows some lines late, so each read goes back over the end of the last one.
const OVERLAP: i64 = 30;
/// Away for longer than this, it searches again. Reading all that was missed takes too long.
const AWAY: i64 = 120;

pub(super) struct Live {
    query: LogQuery,
    /// When the last read was made.
    from: Timestamp,
    tried: Instant,
    busy: bool,
}

impl DevopsPage {
    pub(super) fn is_live(&self) -> bool {
        self.live.is_some()
    }

    pub(super) fn toggle_live(&mut self, cx: &mut Context<Self>) {
        match self.live.take() {
            Some(_) => cx.notify(),
            None => {
                self.start_live(cx);
                self.run_logs(cx);
            }
        }
    }

    /// Reads on from now with the search as it is.
    pub(super) fn start_live(&mut self, cx: &mut Context<Self>) {
        self.live = Some(Live {
            query: self.current_query(cx),
            from: Utc::now(),
            tried: Instant::now(),
            busy: false,
        });
    }

    /// The first lines are there: the cursor goes to the newest. A search that failed ends it.
    pub(super) fn live_searched(&mut self) {
        match &self.logs {
            Some(Ok(r)) => {
                self.lines_cursor = r.lines.len().saturating_sub(1);
                self.lines_scroll.scroll_to_bottom();
            }
            _ => self.live = None,
        }
    }

    pub(super) fn tick_live(&mut self, cx: &mut Context<Self>) {
        if self
            .live
            .as_ref()
            .is_some_and(|l| l.tried.elapsed() >= EVERY)
        {
            self.read_live(cx);
        }
    }

    pub(super) fn read_live(&mut self, cx: &mut Context<Self>) {
        let now = Utc::now();
        let Some(live) = self.live.as_mut().filter(|l| !l.busy && !self.logs_busy) else {
            return;
        };
        live.tried = Instant::now();
        if now - live.from > chrono::Duration::seconds(AWAY) {
            return self.run_logs(cx);
        }
        live.busy = true;
        let from = live.from;
        let query = LogQuery {
            mode: LogMode::Filter,
            since: Some(from - chrono::Duration::seconds(OVERLAP)),
            ..live.query.clone()
        };
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = logs_of(engine.call(Command::DevopsLogsQuery(query)).await);
            let _ = this.update(cx, |this, cx| {
                // Another search, or live mode off and on, while this read was out.
                let Some(live) = this.live.as_mut().filter(|l| l.from == from) else {
                    return;
                };
                live.busy = false;
                match got {
                    Ok(new) => {
                        // A group that failed is read again from where it was.
                        if new.errors.is_empty() {
                            live.from = now;
                        }
                        this.add_live(new);
                    }
                    Err(e) => {
                        if let Some(Ok(r)) = &mut this.logs {
                            r.errors = vec![e];
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Adds the lines not there yet. At the end of the list, the cursor goes with them.
    fn add_live(&mut self, new: LogResult) {
        let Some(Ok(r)) = &mut self.logs else {
            return;
        };
        let scroll = &self.lines_scroll;
        let at_end = self.lines_cursor + 1 >= r.lines.len()
            && -scroll.offset().y >= scroll.max_offset().y - px(20.);
        let on = r.lines.get(self.lines_cursor).cloned();
        *r = join(std::mem::take(&mut r.lines), new);
        if self.trace.is_some() {
            return;
        }
        if at_end {
            self.lines_cursor = r.lines.len().saturating_sub(1);
            self.lines_scroll.scroll_to_bottom();
        } else if let Some(i) = on.and_then(|l| r.lines.iter().position(|o| *o == l)) {
            self.lines_cursor = i;
        }
    }

    /// The line with the cursor, in the trace or the results.
    fn cursor_line(&self) -> Option<&LogLine> {
        let of = match self.trace {
            Some(_) => LinesOf::Trace,
            None => LinesOf::Results,
        };
        self.lines_of(of).get(self.lines_cursor)
    }

    pub(super) fn copy_line_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view != DevopsView::Logs {
            return cx.propagate();
        }
        let Some(url) = self.cursor_line().map(|l| self.line_link(l)) else {
            return window.push_notification("There is no line to copy the link of.", cx);
        };
        copy::copy(url, cx);
        window.push_notification("Copied the CloudWatch link of this line.", cx);
    }

    pub(super) fn line_link(&self, l: &LogLine) -> String {
        let cfg = self.cfg.by_region();
        let region = cfg.env(&l.source).map_or("", |e| e.aws.region.as_str());
        log_line_url(region, l)
    }
}

/// `old` with the lines of `new` it does not have, the newest [`MAX_LINES`] of them.
fn join(old: Vec<LogLine>, new: LogResult) -> LogResult {
    let same = |a: &LogLine, b: &LogLine| match (&a.event, &b.event) {
        (Some(a), Some(b)) => a == b,
        // Logs Insights gives no event ids.
        _ => a.at == b.at && a.group == b.group && a.stream == b.stream && a.message == b.message,
    };
    let first = new.lines.first().map(|l| l.at);
    let recent = first.map_or(old.len(), |f| old.partition_point(|l| l.at < f));
    let mut add = new.lines;
    add.retain(|n| !old[recent..].iter().any(|o| same(o, n)));
    let mut all = LogResult::new(vec![old, add], new.errors);
    let extra = all.lines.len().saturating_sub(MAX_LINES);
    if extra > 0 {
        all = LogResult::new(vec![all.lines.split_off(extra)], all.errors);
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(secs: i64, message: &str, event: Option<&str>) -> LogLine {
        LogLine {
            at: chrono::DateTime::from_timestamp(secs, 0).unwrap(),
            source: "dev".into(),
            group: "api".into(),
            stream: Some("s".into()),
            message: message.into(),
            trace: None,
            event: event.map(Into::into),
        }
    }

    fn texts(r: &LogResult) -> Vec<&str> {
        r.lines.iter().map(|l| l.message.as_str()).collect()
    }

    #[test]
    fn a_read_adds_only_the_lines_that_are_not_there() {
        let old = vec![line(1, "a", None), line(5, "b", None)];
        let new = vec![
            line(5, "b", Some("1")),
            line(4, "late", Some("2")),
            line(6, "c", Some("3")),
        ];
        let r = join(old, LogResult::new(vec![new.clone()], vec![]));
        assert_eq!(texts(&r), ["a", "late", "b", "c"]);
        // The same text at the same time is another line when its id is another.
        let twin = LogResult::new(vec![vec![line(6, "c", Some("4"))]], vec![]);
        assert_eq!(texts(&join(r.lines, twin)), ["a", "late", "b", "c", "c"]);
    }

    #[test]
    fn it_keeps_the_newest_lines() {
        let old = (0..MAX_LINES as i64).map(|i| line(i, "x", None)).collect();
        let new = LogResult::new(vec![vec![line(9_999, "new", None)]], vec![]);
        let r = join(old, new);
        assert_eq!(r.lines.len(), MAX_LINES);
        assert_eq!(r.lines.last().unwrap().message, "new");
    }
}
