//! One open log on the Logs page: its rows, drawn only for the lines on screen from the
//! memory-mapped index, so a file of any size scrolls at the same cost. Owns the minimap, the
//! timeline strip and the detail pane for its log.

use gpui::{
    AnyElement, App, Bounds, Context, FocusHandle, Focusable, HighlightStyle, Hsla,
    InteractiveElement, InteractiveText, IntoElement, MouseButton, ParentElement, Pixels, Render,
    ScrollDelta, ScrollEvent, SharedString, StatefulInteractiveElement, Styled, StyledText,
    WeakEntity, Window, canvas, div, fill, point, prelude::*, px, size,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_component::{ActiveTheme, Sizable as _, h_flex, v_flex};
use pabrica_logs::filter::RuleAction;
use pabrica_logs::parse::{self, Level};
use pabrica_logs::view::document::Document;
use pabrica_logs::view::histogram;
use pabrica_logs::when::{self, Zone};
use pabrica_logs::{Matcher, pretty, wrap};

use super::LogsPage;
use super::logic::{self, Back, Paint};

/// Height of one row.
pub const ROW_H: f32 = 18.0;
const TEXT: f32 = 12.5;
/// Characters drawn of a line when wrap is off; the detail pane shows the rest.
const MAX_DRAWN: usize = 4000;
const MINIMAP_W: f32 = 56.0;
const TIMELINE_H: f32 = 44.0;

/// How the page shows every log; the page hands a copy to each tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewOpts {
    pub wrap: bool,
    pub json: bool,
    pub gap: bool,
    /// Times are shown in this zone.
    pub zone: Zone,
    /// A time with no zone of its own is read as this.
    pub file_zone: Zone,
    pub minimap: bool,
    pub timeline: bool,
}

pub struct LogTab {
    pub doc: Document,
    pub title: String,
    pub opts: ViewOpts,
    page: WeakEntity<LogsPage>,
    focus: FocusHandle,
    body: Bounds<Pixels>,
    char_w: Pixels,
    /// Scroll left over from the last wheel event, in rows.
    wheel: f32,
    /// The file line and byte under the pointer, for the right-click menu.
    pub hover: Option<(usize, usize)>,
    pub timeline: Option<histogram::Run>,
    /// The line the trace or split view jumped to, flashed until the next click.
    pub mark: Option<usize>,
    /// The detail under the log, once `Enter` gave it the keys.
    pub detail_focus: FocusHandle,
    detail_scroll: gpui::ScrollHandle,
    detail_keyed: bool,
}

impl Focusable for LogTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl LogTab {
    pub fn new(
        doc: Document,
        title: String,
        opts: ViewOpts,
        page: WeakEntity<LogsPage>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut tab = Self {
            doc,
            title,
            opts: ViewOpts {
                wrap: false,
                json: false,
                ..opts
            },
            page,
            focus: cx.focus_handle(),
            body: Bounds::default(),
            char_w: px(7.5),
            wheel: 0.0,
            hover: None,
            timeline: None,
            mark: None,
            detail_focus: cx.focus_handle(),
            detail_scroll: gpui::ScrollHandle::new(),
            detail_keyed: false,
        };
        tab.set_opts(opts);
        tab
    }

    pub fn set_opts(&mut self, opts: ViewOpts) {
        self.doc.set_wrap(opts.wrap);
        self.doc.set_expand_json(opts.json);
        if opts.timeline && self.timeline.is_none() {
            self.rebuild_timeline();
        }
        if !opts.timeline {
            self.timeline = None;
        }
        self.opts = opts;
    }

    pub fn rebuild_timeline(&mut self) {
        self.timeline = Some(histogram::Run::start(
            self.doc.log.clone(),
            self.doc.filter.visible.clone(),
        ));
    }

    /// Polls every background job; true when something changed on screen.
    pub fn poll(&mut self, alert: Option<&Matcher>) -> bool {
        let mut changed = self.doc.poll_search();
        if self.doc.poll_filter() {
            changed = true;
            if self.opts.timeline {
                self.rebuild_timeline();
            }
        }
        changed |= self.doc.poll_tail(alert);
        self.doc.resolve_parts();
        let rows = (f32::from(self.body.size.height) as usize).max(1);
        if self.opts.minimap {
            changed |= self.doc.refresh_minimap(rows);
        }
        if self.doc.wrap.multi_row() {
            let before = self.doc.wrap.running;
            self.doc.refresh_wrap(self.cols());
            changed |= before && !self.doc.wrap.running;
        }
        if let Some(t) = &mut self.timeline {
            changed |= t.poll();
        }
        changed || self.doc.is_busy()
    }

    fn cols(&self) -> usize {
        let w = f32::from(self.body.size.width) - f32::from(self.gutter_w());
        ((w / f32::from(self.char_w)).floor() as usize).max(20)
    }

    fn gutter_w(&self) -> Pixels {
        let digits = self.doc.log.line_count().max(1).ilog10() as f32 + 1.0;
        let gap = if self.opts.gap {
            pabrica_logs::GAP_WIDTH as f32 + 1.0
        } else {
            0.0
        };
        self.char_w * (digits + 2.0 + gap)
    }

    fn rows_on_screen(&self) -> usize {
        ((f32::from(self.body.size.height) / ROW_H).floor() as usize).max(1)
    }

    fn max_top(&self) -> usize {
        self.doc.row_count().saturating_sub(self.rows_on_screen())
    }

    pub fn scroll_by(&mut self, rows: isize) {
        let top = (self.doc.top_row as isize + rows).clamp(0, self.max_top() as isize);
        self.doc.top_row = top as usize;
        // Scrolling up stops following; reaching the end again resumes it.
        if self.doc.tailer.is_some() {
            self.doc.follow_tail = self.doc.top_row >= self.max_top();
        }
    }

    /// Selects and shows a file line.
    pub fn go_to_line(&mut self, line: usize) {
        self.doc.selected_line = Some(line);
        self.doc.selection_anchor = None;
        self.mark = Some(line);
        self.doc.scroll_to_line(line);
    }

    /// The line with the cursor, else the first on screen.
    pub fn cursor_line(&self) -> Option<usize> {
        let first = || self.doc.line_of_row(self.doc.top_row);
        self.doc.selected_line.or_else(first)
    }

    /// `step`, with the lines on the way selected too, as Shift and a click do.
    pub fn extend(&mut self, by: isize) {
        let anchor = self.doc.selection_anchor.or(self.doc.selected_line);
        self.step(by);
        self.doc.selection_anchor = anchor;
    }

    /// Moves the selection by `by` rows, and to another line at least. A line taller than the
    /// screen is read to its end first.
    pub fn step(&mut self, by: isize) {
        let (rows, screen) = (self.doc.row_count(), self.rows_on_screen());
        if rows == 0 {
            return;
        }
        let ends = |t: &Self, line: usize| {
            let first = t.doc.row_of_line(line);
            (first, t.doc.row_of_line(line + 1).max(first + 1) - 1)
        };
        let top = self.doc.top_row;
        let row = match self.doc.selected_line {
            None => top as isize + by,
            Some(line) => {
                let (first, last) = ends(self, line);
                let tall = last + 1 - first > screen;
                let on_screen = first < top + screen && last >= top;
                if tall
                    && on_screen
                    && (if by > 0 {
                        last >= top + screen
                    } else {
                        first < top
                    })
                {
                    let by = by.clamp(-(screen as isize / 2), screen as isize / 2);
                    return self.scroll_by(by);
                }
                match by > 0 {
                    true => (first as isize + by).max(last as isize + 1),
                    false => (first as isize + by).min(first as isize - 1),
                }
            }
        };
        let row = row.clamp(0, rows as isize - 1) as usize;
        let Some(line) = self.doc.line_of_row(row) else {
            return;
        };
        self.select(line);
        let (first, last) = ends(self, line);
        if first < top {
            // From below, the end of a tall line shows first.
            let tall = last + 1 - first > screen;
            self.doc.top_row = if tall { last + 1 - screen } else { first };
        } else if last >= top + screen {
            self.doc.top_row = first.min(last + 1 - screen);
        }
    }

    /// Half a page, or to an end: the cursor goes along, and the end follows again.
    pub fn jump(&mut self, by: isize) {
        let rows = self.doc.row_count();
        if by.unsigned_abs() <= rows {
            return self.step(by);
        }
        let end = if by > 0 { rows.saturating_sub(1) } else { 0 };
        if let Some(line) = self.doc.line_of_row(end) {
            self.select(line);
        }
        self.scroll_by(by);
    }

    /// The cursor on `line`. An open detail follows it.
    fn select(&mut self, line: usize) {
        self.doc.selected_line = Some(line);
        self.doc.selection_anchor = None;
        if self.doc.detail_line.is_some() {
            self.doc.detail_line = Some(line);
            self.detail_scroll = gpui::ScrollHandle::new();
        }
    }

    fn scroll_detail(&mut self, by: f32, cx: &mut Context<Self>) {
        let s = &self.detail_scroll;
        let y = (s.offset().y - px(by * ROW_H)).max(-s.max_offset().y);
        s.set_offset(point(px(0.), y.min(px(0.))));
        cx.notify();
    }

    pub fn page(&mut self, down: bool) {
        let n = self.rows_on_screen().saturating_sub(1).max(1) as isize;
        self.scroll_by(if down { n } else { -n });
    }

    /// The text a timestamp is shown as, when the view's zone differs from how it is read.
    fn retime(&self, text: &str, nanos: Option<i64>) -> Option<String> {
        let from = if parse::timestamp_has_zone(text) {
            Zone::Utc
        } else {
            self.opts.file_zone
        };
        nanos.and_then(|n| when::reinterpret(n, from, self.opts.zone))
    }

    /// The timestamp of the nearest shown line above `row` that has one, for the gap column.
    fn previous_stamp(&self, row: usize) -> Option<i64> {
        let first = self.doc.line_of_row(row)?;
        let mut r = row;
        for _ in 0..64 {
            r = r.checked_sub(1)?;
            let line = self.doc.line_of_row(r)?;
            if line == first {
                continue;
            }
            if let Some(ts) = self.doc.line_text(line).and_then(parse::detect_timestamp) {
                return Some(ts);
            }
        }
        None
    }

    fn row_el(
        &self,
        row: usize,
        line: usize,
        segment: u32,
        text: &str,
        prev: &mut Option<i64>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let doc = &self.doc;
        let is_part = segment == 0 && doc.part_at_line(line).is_some();
        let parsed = parse::parse_line(text, doc.format);
        let decision = doc.decide(text);
        let hits = doc
            .search
            .matcher
            .as_ref()
            .map(|m| m.ranges(text.as_bytes()))
            .unwrap_or_default();
        let current = doc.search.matches.get(doc.search.current) == Some(&(line as u32));
        let retimed = self.retime(text, parsed.timestamp);
        let painted = logic::paint_row(
            text,
            &parsed,
            &decision.highlights,
            &hits,
            current,
            retimed.as_deref(),
        );
        // The piece of the line this row shows.
        let (shown, offset): (String, usize) = if self.doc.wrap.json
            && let Some(parts) = pretty::expand_json(text)
        {
            let p = parts
                .get(segment as usize)
                .map(|p| format!("{}{}", "  ".repeat(p.indent as usize), p.text))
                .unwrap_or_default();
            (p, usize::MAX)
        } else if self.doc.wrap.enabled {
            let segs = wrap::segments(&painted.text, self.cols());
            let s = segs.get(segment as usize).copied().unwrap_or("");
            let at = s.as_ptr() as usize - painted.text.as_ptr() as usize;
            (s.to_owned(), at)
        } else {
            let end = painted
                .text
                .char_indices()
                .nth(MAX_DRAWN)
                .map_or(painted.text.len(), |(i, _)| i);
            (painted.text[..end].to_owned(), 0)
        };
        let styles: Vec<(std::ops::Range<usize>, HighlightStyle)> = if offset == usize::MAX {
            Vec::new()
        } else {
            painted
                .runs
                .iter()
                .filter_map(|r| {
                    let s = r.range.start.max(offset).saturating_sub(offset);
                    let e = r.range.end.min(offset + shown.len()).saturating_sub(offset);
                    (s < e).then(|| (s..e, style(r.paint, r.back, theme)))
                })
                .collect()
        };
        let level = parsed.level;
        let selected = doc
            .selected_range()
            .is_some_and(|(a, b)| (a..=b).contains(&line));
        let bookmarked = self
            .page
            .upgrade()
            .is_some_and(|p| p.read(cx).bookmarked(&self.doc.path, line));
        let number = if segment == 0 {
            format!("{}", line + 1)
        } else {
            "↪".to_owned()
        };
        let gap = (self.opts.gap && segment == 0).then(|| {
            let ts = parsed.timestamp;
            let text = match (*prev, ts) {
                (Some(p), Some(t)) => pabrica_logs::fmt_gap(t - p),
                _ => " ".repeat(pabrica_logs::GAP_WIDTH),
            };
            if ts.is_some() {
                *prev = ts;
            }
            text
        });
        let tab = cx.entity().downgrade();
        let hover_tab = tab.clone();
        let tip_text = text.to_owned();
        let (file_zone, zone) = (self.opts.file_zone, self.opts.zone);
        let stamp = painted.stamp.clone();
        let interactive = InteractiveText::new(
            ("log-row-text", row),
            StyledText::new(SharedString::from(shown.clone())).with_highlights(styles),
        )
        .on_hover(move |ix, _, _, cx| {
            let _ = hover_tab.update(cx, |t, _| {
                let byte = ix.map(|i| i + offset.min(usize::MAX - i));
                t.hover = byte
                    .and_then(|b| logic::drawn_to_source(b, &stamp))
                    .map(|b| (line, b));
            });
        })
        .tooltip(move |ix, _, cx| {
            // Two zones at once: a timestamp says what it is in the other zone.
            let p = parse::parse_line(&tip_text, parse::detect_format(&[&tip_text]));
            let nanos = p.timestamp?;
            let t = p
                .tokens
                .iter()
                .find(|t| t.kind == parse::TokenKind::Timestamp)?;
            let at = ix.checked_add(offset.min(usize::MAX - ix))?;
            if at > t.end as usize + 24 || (offset == 0 && at > 40) {
                return None;
            }
            let from = if parse::timestamp_has_zone(&tip_text) {
                Zone::Utc
            } else {
                file_zone
            };
            let text = logic::other_zone(nanos, from, zone);
            Some(gpui::AnyView::from(cx.new(|_| Tip(text))))
        });
        let line_color = level_color(level, theme);
        h_flex()
            .id(("log-row", row))
            .h(px(ROW_H))
            .w_full()
            .flex_none()
            .overflow_hidden()
            .whitespace_nowrap()
            .when(selected, |d| d.bg(theme.accent))
            .when(self.mark == Some(line) && !selected, |d| {
                d.bg(theme.warning.opacity(0.15))
            })
            .when_some(painted.whole, |d, c| d.bg(rgb3(c).opacity(0.25)))
            .when(is_part, |d| d.border_t_1().border_color(theme.primary))
            .child(
                div()
                    .w(self.char_w * ((self.doc.log.line_count().max(1).ilog10() + 2) as f32))
                    .flex_none()
                    .text_color(theme.muted_foreground)
                    .when(bookmarked && segment == 0, |d| d.text_color(theme.primary))
                    .child(if bookmarked && segment == 0 {
                        format!("◆{number}")
                    } else {
                        number
                    }),
            )
            // A wrapped line has several rows: the first one drawn has the menu.
            .children(
                (doc.selected_line == Some(line) && (segment == 0 || row == doc.top_row))
                    .then(|| crate::item_menu::here(cx)),
            )
            .children(gap.map(|g| {
                div()
                    .flex_none()
                    .pr(self.char_w)
                    .text_color(theme.cyan)
                    .child(g)
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(line_color.unwrap_or(theme.foreground))
                    .child(interactive),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    if ev.modifiers.shift {
                        if this.doc.selection_anchor.is_none() {
                            this.doc.selection_anchor = this.doc.selected_line;
                        }
                    } else {
                        this.doc.selection_anchor = None;
                    }
                    this.doc.selected_line = Some(line);
                    this.mark = None;
                    if ev.click_count >= 2 {
                        this.doc.detail_line = Some(line);
                    }
                    cx.notify();
                }),
            )
            .context_menu(move |menu, _, cx| row_menu(menu, &tab, line, cx))
            .into_any_element()
    }

    fn render_rows(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let screen = self.rows_on_screen();
        if let Some(row) = self.doc.scroll_to_row.take() {
            self.doc.top_row = row.min(self.max_top());
        }
        if self.doc.follow_tail && self.doc.tailer.is_some() {
            self.doc.top_row = self.max_top();
        }
        self.doc.top_row = self.doc.top_row.min(self.max_top());
        self.doc.rows_on_screen = screen;
        let top = self.doc.top_row;
        let rows: Vec<(usize, u32, String)> = self
            .doc
            .wrapped_rows(top, screen + 1)
            .into_iter()
            .map(|(l, s, t)| (l, s, t.to_owned()))
            .collect();
        let mut prev = if self.opts.gap {
            self.previous_stamp(top)
        } else {
            None
        };
        rows.iter()
            .enumerate()
            .map(|(i, (line, seg, text))| self.row_el(top + i, *line, *seg, text, &mut prev, cx))
            .collect()
    }

    fn render_minimap(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let buckets = self.doc.minimap.buckets.clone();
        let requested = self.doc.minimap.requested.max(1);
        let total = self.doc.row_count().max(1);
        let (top, screen) = (self.doc.top_row, self.rows_on_screen());
        let (err, warn, hit, view, track) = (
            theme.danger,
            theme.warning,
            theme.primary,
            theme.foreground.opacity(0.12),
            theme.muted.opacity(0.5),
        );
        let lines = self.doc.log.line_count().max(1);
        let paint = canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                window.paint_quad(fill(b, track));
                let h = f32::from(b.size.height);
                let n = buckets.len().max(1);
                // A file shorter than the strip draws one line per pixel row.
                let row_h = (h / requested.max(n) as f32).max(1.0);
                for (i, k) in buckets.iter().enumerate() {
                    let y = b.origin.y + px(i as f32 * row_h);
                    let w = f32::from(b.size.width);
                    let mut x = b.origin.x;
                    for (share, color) in [
                        (k.error_density(), err),
                        (k.warn_density(), warn),
                        (k.match_density(), hit),
                    ] {
                        if share > 0.0 {
                            let bw = (w * share.max(0.15)).min(w);
                            window.paint_quad(fill(
                                Bounds::new(point(x, y), size(px(bw), px(row_h))),
                                color.opacity(0.8),
                            ));
                            x += px(bw / 3.0);
                        }
                    }
                    if let Some(c) = k.highlight {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(b.origin.x + px(w - 6.0), y),
                                size(px(6.0), px(row_h)),
                            ),
                            rgb3(c),
                        ));
                    }
                }
                let y0 = h * top as f32 / total as f32;
                let vh = (h * screen as f32 / total as f32).max(4.0);
                window.paint_quad(fill(
                    Bounds::new(
                        point(b.origin.x, b.origin.y + px(y0)),
                        size(b.size.width, px(vh)),
                    ),
                    view,
                ));
                let _ = lines;
            },
        )
        .size_full();
        div()
            .id("log-minimap")
            .w(px(MINIMAP_W))
            .h_full()
            .flex_none()
            .border_l_1()
            .border_color(theme.border)
            .child(paint)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                    this.jump_fraction(ev.position.y, cx)
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, _, cx| {
                if ev.pressed_button == Some(MouseButton::Left) {
                    this.jump_fraction(ev.position.y, cx)
                }
            }))
            .into_any_element()
    }

    fn jump_fraction(&mut self, y: Pixels, cx: &mut Context<Self>) {
        let b = self.body;
        let h = f32::from(b.size.height).max(1.0);
        let f = ((f32::from(y - b.origin.y)) / h).clamp(0.0, 1.0);
        let row = (self.doc.row_count() as f32 * f) as usize;
        self.doc.top_row = row
            .saturating_sub(self.rows_on_screen() / 2)
            .min(self.max_top());
        if self.doc.tailer.is_some() {
            self.doc.follow_tail = f >= 0.999;
        }
        cx.notify();
    }

    fn render_timeline(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let strip = div()
            .id("log-timeline")
            .h(px(TIMELINE_H))
            .w_full()
            .flex_none()
            .border_b_1()
            .border_color(theme.border);
        let Some(run) = &self.timeline else {
            return strip.into_any_element();
        };
        let Some(result) = &run.result else {
            return strip
                .px_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!(
                    "Counting lines over time… {:.0}%",
                    run.fraction() * 100.0
                ))
                .into_any_element();
        };
        let Some(h) = result.clone() else {
            return strip
                .px_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("This log has no timestamps, so there is no timeline.")
                .into_any_element();
        };
        let (bar, warn, err) = (
            theme.muted_foreground.opacity(0.45),
            theme.warning,
            theme.danger,
        );
        let busiest = h.busiest().max(1) as f32;
        let hh = h.clone();
        let zone = self.opts.zone;
        let label = format!(
            "{}  to  {}",
            when::format_nanos(h.start, zone),
            when::format_nanos(h.end, zone)
        );
        let paint = canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                let n = hh.buckets.len().max(1);
                let w = f32::from(b.size.width) / n as f32;
                let full = f32::from(b.size.height) - 12.0;
                for (i, k) in hh.buckets.iter().enumerate() {
                    if k.total == 0 {
                        continue;
                    }
                    let x = b.origin.x + px(i as f32 * w);
                    let bottom = b.origin.y + px(f32::from(b.size.height));
                    let mut part = |count: u32, color: Hsla, from: f32| -> f32 {
                        let hgt = full * count as f32 / busiest;
                        if hgt > 0.0 {
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(x, bottom - px(from + hgt)),
                                    size(px((w - 1.0).max(1.0)), px(hgt)),
                                ),
                                color,
                            ));
                        }
                        from + hgt
                    };
                    let other = k.total.saturating_sub(k.warnings + k.errors);
                    let y = part(k.errors, err, 0.0);
                    let y = part(k.warnings, warn, y);
                    part(other, bar, y);
                }
            },
        )
        .size_full();
        strip
            .relative()
            .child(paint)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(label),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                    let w = f32::from(window.bounds().size.width).max(1.0);
                    let _ = w;
                    this.jump_time_at(ev.position.x, &h, cx);
                }),
            )
            .into_any_element()
    }

    fn jump_time_at(
        &mut self,
        x: Pixels,
        h: &pabrica_logs::histogram::Histogram,
        cx: &mut Context<Self>,
    ) {
        let b = self.body;
        let w = f32::from(b.size.width) + MINIMAP_W;
        let f = (f32::from(x - b.origin.x) / w.max(1.0)).clamp(0.0, 1.0);
        let n = h.buckets.len().max(1);
        let at = h.time_of(((n as f32 * f) as usize).min(n - 1));
        self.jump_to_nanos(at);
        cx.notify();
    }

    /// Lands on the line nearest `nanos`, by binary search over the file.
    pub fn jump_to_nanos(&mut self, nanos: i64) -> bool {
        let log = self.doc.log.clone();
        let line = pabrica_logs::seek::line_at_time(log.line_count(), nanos, |i| {
            log.line(i).and_then(parse::detect_timestamp)
        });
        match line {
            Some(l) => {
                self.go_to_line(l);
                true
            }
            None => false,
        }
    }

    fn render_detail(&self, line: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let text = self.doc.line_text(line).unwrap_or_default().to_owned();
        let parts = pretty::expand(&text, 160);
        let body = parts
            .into_iter()
            .map(|p| format!("{}{}", "  ".repeat(p.indent as usize), p.text))
            .collect::<Vec<_>>()
            .join("\n");
        v_flex()
            .id("log-detail")
            .h(px(220.0))
            .flex_none()
            .border_t_1()
            .border_color(match self.detail_keyed {
                true => theme.primary,
                false => theme.border,
            })
            .track_focus(&self.detail_focus)
            .on_action(cx.listener(|t, _: &super::LineDown, _, cx| t.scroll_detail(1., cx)))
            .on_action(cx.listener(|t, _: &super::LineUp, _, cx| t.scroll_detail(-1., cx)))
            .on_action(cx.listener(|t, _: &super::PageDown, _, cx| t.scroll_detail(9., cx)))
            .on_action(cx.listener(|t, _: &super::PageUp, _, cx| t.scroll_detail(-9., cx)))
            .on_action(cx.listener(|t, _: &super::Top, _, cx| t.scroll_detail(-1e6, cx)))
            .on_action(cx.listener(|t, _: &super::Bottom, _, cx| t.scroll_detail(1e6, cx)))
            .map(|d| {
                crate::keymap::on_jumps(d, cx, |t: &mut Self, j, _, cx| {
                    let by = (j.delta() as f32).clamp(-1e6, 1e6);
                    t.scroll_detail(by / 2., cx)
                })
            })
            .child(
                h_flex()
                    .px_2()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .gap_2()
                            .child(format!("Line {}", line + 1))
                            .when(!self.detail_keyed, |d| {
                                d.child(crate::keymap::key_hint("Enter"))
                                    .child("to scroll it")
                            }),
                    )
                    .child(
                        Button::new("log-detail-close")
                            .debug_selector(|| "log-detail-close".into())
                            .label("Close")
                            .ghost()
                            .xsmall()
                            .child(crate::keymap::key_hint("Esc"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.doc.detail_line = None;
                                if let Some(page) = this.page.upgrade() {
                                    window.focus(&page.focus_handle(cx), cx);
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .id("log-detail-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.detail_scroll)
                    .px_2()
                    .whitespace_normal()
                    .child(gpui_base::SelectableText::new("log-detail-text", body)),
            )
            .into_any_element()
    }
}

/// A plain tooltip.
struct Tip(String);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .text_xs()
            .child(self.0.clone())
    }
}

fn rgb3(c: [u8; 3]) -> Hsla {
    gpui::Rgba {
        r: f32::from(c[0]) / 255.0,
        g: f32::from(c[1]) / 255.0,
        b: f32::from(c[2]) / 255.0,
        a: 1.0,
    }
    .into()
}

fn level_color(level: Option<Level>, theme: &gpui_component::Theme) -> Option<Hsla> {
    match level? {
        Level::Error | Level::Fatal => Some(theme.danger),
        Level::Warn => Some(theme.warning),
        Level::Trace | Level::Debug => Some(theme.muted_foreground),
        Level::Info => None,
    }
}

fn style(paint: Paint, back: Option<Back>, theme: &gpui_component::Theme) -> HighlightStyle {
    let color = match paint {
        Paint::Line(None) => None,
        Paint::Line(level) => level_color(level, theme),
        Paint::Timestamp => Some(theme.muted_foreground),
        Paint::Level(level) => level_color(level, theme).or(Some(theme.info)),
        Paint::Logger => Some(theme.blue),
        Paint::Thread => Some(theme.magenta),
        Paint::Key => Some(theme.cyan),
        Paint::Value | Paint::Str => Some(theme.green),
        Paint::Num => Some(theme.magenta),
        Paint::Punct => Some(theme.muted_foreground),
    };
    // The line's own colour (red on an error) cannot be read on the find colour.
    let color = match back {
        Some(Back::Hit(true)) => Some(theme.warning_foreground),
        Some(Back::Hit(false)) => Some(theme.foreground),
        _ => color,
    };
    let background_color = back.map(|b| match b {
        Back::Rule(c) => rgb3(c).opacity(0.45),
        Back::Hit(true) => theme.warning.opacity(0.75),
        Back::Hit(false) => theme.warning.opacity(0.35),
    });
    HighlightStyle {
        color,
        background_color,
        ..Default::default()
    }
}

/// The right-click menu on a row: filter by what is under the pointer, bookmark, trace, copy.
fn row_menu(
    mut menu: gpui_component::menu::PopupMenu,
    tab: &WeakEntity<LogTab>,
    line: usize,
    cx: &mut App,
) -> gpui_component::menu::PopupMenu {
    let Some(t) = tab.upgrade() else {
        return menu;
    };
    let (text, pick, page, path) = {
        let t = t.read(cx);
        let text = t.doc.line_text(line).unwrap_or_default().to_owned();
        let parsed = parse::parse_line(&text, t.doc.format);
        let pick = t
            .hover
            .filter(|(l, _)| *l == line)
            .and_then(|(_, b)| logic::pick_at(&text, &parsed, b));
        (text, pick, t.page.clone(), t.doc.path.clone())
    };
    let add = |rule: pabrica_logs::filter::Rule| {
        let page = page.clone();
        move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
            let _ = page.update(cx, |p, cx| p.add_rule(rule.clone(), cx));
        }
    };
    if let Some(pick) = &pick {
        if let Some((name, value)) = &pick.field {
            for (label, action) in [
                ("Show only where", RuleAction::Include),
                ("Hide where", RuleAction::Exclude),
                ("Highlight where", RuleAction::Highlight),
            ] {
                menu = menu.item(
                    PopupMenuItem::new(format!("{label} {name} is {value}"))
                        .on_click(add(logic::quick_rule(pick, action, true))),
                );
            }
            menu = menu.separator();
        }
        let w = short(&pick.word);
        for (label, action) in [
            ("Show only lines with", RuleAction::Include),
            ("Hide lines with", RuleAction::Exclude),
            ("Highlight", RuleAction::Highlight),
        ] {
            menu = menu.item(
                PopupMenuItem::new(format!("{label} \"{w}\""))
                    .on_click(add(logic::quick_rule(pick, action, false))),
            );
        }
        let (word, p) = (pick.word.clone(), page.clone());
        menu = menu.item(PopupMenuItem::new(format!("Find \"{w}\"")).on_click(
            move |_, window, cx| {
                let _ = p.update(cx, |p, cx| p.find_text(&word, window, cx));
            },
        ));
        let id = pick
            .field
            .as_ref()
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| pick.word.clone());
        if pabrica_logs::trace::looks_like_id(&id) {
            let p = page.clone();
            menu = menu.item(
                PopupMenuItem::new(format!("Trace this request ({})", short(&id))).on_click(
                    move |_, _, cx| {
                        let _ = p.update(cx, |p, cx| p.trace(id.clone(), cx));
                    },
                ),
            );
        }
        menu = menu.separator();
    }
    let marked = page
        .upgrade()
        .is_some_and(|p| p.read(cx).bookmarked(&path, line));
    let (p, path2, preview) = (page.clone(), path.clone(), text.clone());
    menu = menu.item(
        PopupMenuItem::new(if marked {
            "Remove bookmark"
        } else {
            "Bookmark line (Ctrl+B)"
        })
        .on_click(move |_, _, cx| {
            let _ = p.update(cx, |p, cx| p.toggle_bookmark(&path2, line, &preview, cx));
        }),
    );
    let tab2 = tab.clone();
    menu = menu.item(PopupMenuItem::new("Open in detail pane (Enter)").on_click(
        move |_, _, cx| {
            let _ = tab2.update(cx, |t, cx| {
                t.doc.detail_line = Some(line);
                cx.notify();
            });
        },
    ));
    menu.item(PopupMenuItem::new("Copy line").on_click(move |_, _, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()))
    }))
}

fn short(s: &str) -> String {
    if s.chars().count() > 40 {
        format!("{}…", s.chars().take(39).collect::<String>())
    } else {
        s.to_owned()
    }
}

impl Render for LogTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.detail_keyed = self.detail_focus.is_focused(window);
        let theme = cx.theme().clone();
        let me = cx.entity().downgrade();
        let measure = canvas(
            move |b, _, cx| {
                let _ = me.update(cx, |t, cx| {
                    if t.body != b {
                        t.body = b;
                        cx.notify();
                    }
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let rows = self.render_rows(cx);
        let body = v_flex()
            .id("log-body")
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .font_family(super::log_font(cx))
            .text_size(px(TEXT))
            .child(measure)
            .children(rows)
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                let rows = match ev.delta {
                    ScrollDelta::Pixels(p) => -f32::from(p.y) / ROW_H,
                    ScrollDelta::Lines(l) => -l.y * 3.0,
                };
                this.wheel += rows;
                let whole = this.wheel.trunc();
                this.wheel -= whole;
                if whole != 0.0 {
                    this.scroll_by(whole as isize);
                    cx.notify();
                }
            }));
        let empty = self.doc.row_count() == 0;
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .when(self.opts.timeline, |d| d.child(self.render_timeline(cx)))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(if empty && !self.doc.is_busy() {
                        div()
                            .flex_1()
                            .p_4()
                            .text_color(theme.muted_foreground)
                            .child(if self.doc.filter.visible.is_some() {
                                "No line passes the filters."
                            } else {
                                "This log is empty."
                            })
                            .into_any_element()
                    } else {
                        body.into_any_element()
                    })
                    .when(self.opts.minimap, |d| d.child(self.render_minimap(cx))),
            )
            .children(self.doc.detail_line.map(|l| self.render_detail(l, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_find_hit_does_not_keep_the_red_of_an_error_line() {
        let app = gpui::TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            let theme = cx.theme();
            let line = Paint::Line(Some(Level::Error));
            assert_eq!(style(line, None, theme).color, Some(theme.danger));
            for current in [true, false] {
                let hit = style(line, Some(Back::Hit(current)), theme);
                assert_ne!(hit.color, Some(theme.danger));
            }
        });
    }
}
