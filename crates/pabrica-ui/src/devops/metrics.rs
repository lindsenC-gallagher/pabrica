//! Prometheus dashboards on the Dashboards view: files in `<config>/dashboards/`, one tab each.

use std::collections::BTreeSet;
use std::path::PathBuf;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px, relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::chart::LineChart;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, Selectable, Sizable, h_flex, v_flex};
use pabrica_config::{MetricsDashboard, MetricsPanel, PanelKind};
use pabrica_core::devops::{MetricSeries, MetricsQuery};
use pabrica_core::{Command, Reply};

use super::DevopsPage;
use super::time_range::{
    RANGE_PRESETS, REFRESH_PRESETS, TimeRange, Zone, parse_range, short_duration,
};
use crate::form_frame::named_box;

pub type MetricFile = (PathBuf, Result<MetricsDashboard, String>);
pub type PanelResult = Result<Vec<MetricSeries>, String>;

/// What a panel asks for: its query, or the plain amounts behind the percentages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Part {
    Lines,
    Usage,
}

/// `1234.5` → `1.23k`; small values keep two decimals.
pub fn short_number(v: f64) -> String {
    let a = v.abs();
    let (n, s) = if a >= 1e9 {
        (v / 1e9, "G")
    } else if a >= 1e6 {
        (v / 1e6, "M")
    } else if a >= 1e3 {
        (v / 1e3, "k")
    } else {
        (v, "")
    };
    let t = format!("{n:.2}");
    let t = t.trim_end_matches('0').trim_end_matches('.');
    format!("{t}{s}")
}

/// A value with its unit: `12 req/s`, but `45%`.
fn with_unit(v: f64, unit: &str) -> String {
    match unit {
        "" => short_number(v),
        "%" => format!("{}%", short_number(v)),
        _ => format!("{} {unit}", short_number(v)),
    }
}

/// The amount behind `percent`, and the whole it is a part of: `1.2 of 2 GiB`, `0.31 of 4 cores`.
fn of_total(used: f64, percent: f64, unit: &str) -> String {
    // Nothing used says nothing about the whole.
    let total = (percent > 0.0).then(|| used * 100.0 / percent);
    let (size, unit) = match unit {
        "bytes" => {
            let mut size = 1.0;
            let mut name = "B";
            for next in ["KiB", "MiB", "GiB", "TiB"] {
                if total.unwrap_or(used) < size * 1024.0 {
                    break;
                }
                (size, name) = (size * 1024.0, next);
            }
            (size, name)
        }
        other => (1.0, other),
    };
    // One decimal is enough beside a percentage; a small amount keeps two.
    let short = |v: f64| {
        let v = v / size;
        let t = if v < 1.0 {
            format!("{v:.2}")
        } else {
            format!("{v:.1}")
        };
        t.trim_end_matches('0').trim_end_matches('.').to_owned()
    };
    let text = match total {
        Some(t) => format!("{} of {} {unit}", short(used), short(t)),
        None => format!("{} {unit}", short(used)),
    };
    text.trim_end().to_owned()
}

fn value_at(points: &[(i64, f64)], at: i64) -> Option<f64> {
    let i = points.binary_search_by_key(&at, |p| p.0).ok()?;
    Some(points[i].1)
}

/// The usage of the line `legend`: `doors-api (% of its limit)` is the usage named `doors-api`.
fn usage_of<'a>(usage: &'a [MetricSeries], legend: &str) -> Option<&'a MetricSeries> {
    let same = |u: &&MetricSeries| {
        (legend.strip_prefix(u.legend.as_str()))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(" ("))
    };
    usage.iter().filter(|u| !u.legend.is_empty()).find(same)
}

/// One line of a chart, for the box that hovering shows.
struct Hovered {
    color: gpui::Hsla,
    name: String,
    points: Vec<(i64, f64)>,
    usage: Vec<(i64, f64)>,
}

impl Hovered {
    /// `62%, 1.2 of 2 GiB`, or nothing when the line has no point there.
    fn text(&self, at: i64, unit: &str, usage_unit: &str) -> Option<String> {
        let v = value_at(&self.points, at)?;
        let shown = with_unit(v, unit);
        Some(match value_at(&self.usage, at) {
            Some(used) if unit == "%" => format!("{shown}, {}", of_total(used, v, usage_unit)),
            Some(used) => format!("{shown}, {}", with_unit(used, usage_unit)),
            None => shown,
        })
    }
}

/// The value axis: from 0, or below it for negative values. Percentages always reach 100, so a
/// line's height says how full it is.
fn axis(values: impl Iterator<Item = f64>, unit: &str) -> (f64, f64) {
    let (lo, hi) = values.fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)));
    if unit == "%" {
        (lo.min(0.0), hi.max(100.0))
    } else if lo >= hi {
        (lo - 1.0, hi + 1.0)
    } else {
        (lo.min(0.0), hi)
    }
}

/// Puts the environment's name in place of `$environment`, as a Grafana variable, so one file serves them all.
pub fn with_environment(query: &str, env: &str) -> String {
    query.replace("$environment", env)
}

/// Each line's name with its latest, lowest and highest value, for a question to Claude.
pub(super) fn text(series: &[MetricSeries], panel: &MetricsPanel) -> String {
    let unit = panel.unit.as_deref().unwrap_or_default();
    let line = |s: &MetricSeries| {
        let values = || s.points.iter().map(|p| p.1);
        let now = with_unit(latest(s)?, unit);
        let low = with_unit(values().fold(f64::INFINITY, f64::min), unit);
        let high = with_unit(values().fold(f64::NEG_INFINITY, f64::max), unit);
        Some(format!(
            "{}: now {now}, lowest {low}, highest {high}",
            s.legend
        ))
    };
    let lines: Vec<_> = series.iter().filter_map(line).collect();
    match lines.is_empty() {
        true => "No data".into(),
        false => lines.join("\n"),
    }
}

fn latest(s: &MetricSeries) -> Option<f64> {
    s.points.last().map(|p| p.1)
}

/// A list to pick a time from by key.
fn pick<T: Copy + 'static>(
    title: &'static str,
    presets: impl IntoIterator<Item = (&'static str, T)>,
    window: &mut gpui::Window,
    cx: &mut Context<DevopsPage>,
    does: impl Fn(&mut DevopsPage, T, &mut Context<DevopsPage>) + Copy + 'static,
) {
    let items = presets.into_iter().map(|(label, value)| {
        let me = cx.entity().downgrade();
        crate::link_picker::Item {
            label: label.into(),
            does: std::rc::Rc::new(move |_, cx| {
                let _ = me.update(cx, |this, cx| does(this, value, cx));
            }),
        }
    });
    crate::link_picker::open_titled(title, items.collect(), false, window, cx);
}

/// Show only one line of a chart, and add one to those that show.
pub(super) const LINE_KEYS: &str = "f";
pub(super) const ADD_LINE_KEYS: &str = "shift-f";

impl DevopsPage {
    pub(super) fn reload_metric_files(&mut self) {
        self.metric_files =
            pabrica_config::load_dashboards(&pabrica_config::Paths::from_system().dashboards_dir());
        pabrica_config::sort_by_order(&mut self.metric_files, &self.cfg.dashboard_order);
        // A file deleted in Settings takes its tab with it.
        if self
            .metrics_pick
            .is_some_and(|i| i >= self.metric_files.len())
        {
            self.metrics_pick = None;
        }
    }

    pub(super) fn show_metrics(&mut self, ix: usize, cx: &mut Context<Self>) {
        // Another dashboard starts from its own range and refresh, as in Grafana.
        if self.metrics_pick != Some(ix) {
            self.metrics_range = None;
            self.metrics_refresh = None;
            self.metrics_custom_error = None;
            self.metrics_legend.clear();
        }
        self.metrics_pick = Some(ix);
        self.load_metrics(cx);
    }

    fn picked_metrics(&self) -> Option<&MetricsDashboard> {
        match self.metric_files.get(self.metrics_pick?) {
            Some((_, Ok(d))) => Some(d),
            _ => None,
        }
    }

    /// The clock times show in: local, or UTC once picked on the toolbar.
    pub(super) fn zone(&self) -> Zone {
        Zone::of(self.cfg.utc)
    }

    /// The toolbar's Local / UTC switch; the pick is kept in `devops.utc`.
    pub(super) fn set_utc(&mut self, utc: bool, cx: &mut Context<Self>) {
        self.cfg.utc = utc;
        self.remember(serde_json::json!({ "utc": utc }), cx);
        cx.notify();
    }

    /// The picker's range, else the file's.
    fn time_range(&self) -> TimeRange {
        self.metrics_range.unwrap_or_else(|| {
            TimeRange::Last(
                self.picked_metrics()
                    .map_or(3_600, MetricsDashboard::range_secs),
            )
        })
    }

    /// The picker's auto refresh, else the file's; 0 is off.
    fn refresh_every(&self) -> u32 {
        self.metrics_refresh
            .unwrap_or_else(|| self.picked_metrics().map_or(0, |d| d.refresh_secs))
    }

    fn set_range(&mut self, r: TimeRange, cx: &mut Context<Self>) {
        self.metrics_range = Some(r);
        self.metrics_custom_error = None;
        self.load_metrics(cx);
        cx.notify();
    }

    /// Enter in the custom range box.
    pub(super) fn apply_custom_range(&mut self, cx: &mut Context<Self>) {
        let text = self.metrics_custom.read(cx).value().to_string();
        match parse_range(&text, chrono::Utc::now().timestamp(), self.zone()) {
            Ok(r) => self.set_range(r, cx),
            Err(e) => {
                self.metrics_custom_error = Some(e);
                cx.notify();
            }
        }
    }

    /// The target a dashboard reads (`production/AU`): its own environment, else the one and
    /// region picked on the page.
    fn metrics_env(&self, d: &MetricsDashboard) -> Option<String> {
        d.environment.clone().or_else(|| self.cfg.current_target())
    }

    /// Runs every panel's query of the picked dashboard again.
    pub(super) fn load_metrics(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.metrics_pick else { return };
        let Some((_, Ok(d))) = self.metric_files.get(ix) else {
            return;
        };
        let Some(env) = self.metrics_env(d) else {
            return;
        };
        self.metrics_at = Some(std::time::Instant::now());
        let span = self.time_range().span(chrono::Utc::now().timestamp());
        let still = move |this: &Self| this.metrics_pick == Some(ix);
        for (p, panel) in d.panels.iter().enumerate() {
            self.query_panel(p, panel, &env, span, still, cx);
        }
    }

    /// Runs the queries of one panel over `span` and keeps the answers under `p`, if `still` wanted.
    pub(super) fn query_panel(
        &self,
        p: usize,
        panel: &MetricsPanel,
        env: &str,
        (start, end): (i64, i64),
        still: impl Fn(&Self) -> bool + Copy + 'static,
        cx: &mut Context<Self>,
    ) {
        let usage = panel.usage.as_ref().map(|q| (Part::Usage, q));
        let usage = usage.filter(|_| panel.kind == PanelKind::Timeseries);
        let secs = (end - start).max(1).unsigned_abs();
        let step = u32::try_from((secs / 200).max(10)).unwrap_or(u32::MAX);
        for (part, query) in [(Part::Lines, &panel.query)].into_iter().chain(usage) {
            let q = MetricsQuery {
                env: env.to_owned(),
                query: with_environment(query, env.split('/').next().unwrap_or_default()),
                range_secs: match panel.kind {
                    PanelKind::Timeseries => secs,
                    _ => 0,
                },
                step_secs: step,
                end: Some(end),
            };
            let engine = self.engine.clone();
            cx.spawn(async move |this, cx| {
                let got: PanelResult = match engine.call(Command::MetricsQuery(q)).await {
                    Ok(Reply::Metrics(s)) => Ok(s),
                    Ok(other) => Err(format!("Unexpected reply: {other:?}")),
                    Err(e) => Err(e.message),
                };
                let _ = this.update(cx, |this, cx| {
                    if still(this) {
                        this.metrics_data.insert((p, part), got);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    /// Refreshes the shown dashboard when its auto refresh has passed; called from the page's poll.
    pub(super) fn tick_metrics(&mut self, cx: &mut Context<Self>) {
        let every = self.refresh_every();
        let due = self.picked_metrics().is_some()
            && every > 0
            && self
                .metrics_at
                .is_none_or(|t| t.elapsed().as_secs() >= u64::from(every));
        if due {
            self.load_metrics(cx);
        }
    }

    /// One tab per dashboard file; a broken file's tab shows its error.
    pub(super) fn metric_tabs(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.metric_files
            .iter()
            .enumerate()
            .map(|(i, (path, d))| {
                let label = match d {
                    Ok(d) => d.title.clone(),
                    Err(_) => path
                        .file_name()
                        .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
                };
                Button::new(SharedString::from(format!("devops-metrics-{i}")))
                    .label(label)
                    .icon(gpui_component::IconName::ChartPie)
                    .small()
                    .selected(self.metrics_pick == Some(i))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.metrics_data.clear();
                        this.show_metrics(i, cx);
                    }))
                    .into_any_element()
            })
            .collect()
    }

    /// A Prometheus dashboard is on show, so its keys work.
    pub(super) fn on_metrics(&self) -> bool {
        self.view == pabrica_core::DevopsView::Dashboards
            && self.manage.is_none()
            && self.picked_metrics().is_some()
    }

    pub(super) fn shift_range(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.on_metrics() {
            let now = chrono::Utc::now().timestamp();
            self.set_range(self.time_range().shift(now, forward), cx);
        }
    }

    pub(super) fn zoom_out(&mut self, cx: &mut Context<Self>) {
        if self.on_metrics() {
            let now = chrono::Utc::now().timestamp();
            self.set_range(self.time_range().zoom_out(now), cx);
        }
    }

    pub(super) fn reload_files(&mut self, cx: &mut Context<Self>) {
        if self.on_metrics() {
            self.reload_metric_files();
            self.reload_log_files();
            self.metrics_data.clear();
            self.load_metrics(cx);
        }
    }

    /// `Alt+N`: the time picker as a list for the keyboard.
    pub(super) fn pick_range(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if self.on_metrics() {
            pick("Time range", RANGE_PRESETS, window, cx, |this, secs, cx| {
                this.set_range(TimeRange::Last(secs), cx)
            });
        }
    }

    /// `Alt+O`: how often to run the queries again.
    pub(super) fn pick_refresh(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if self.on_metrics() {
            pick(
                "Auto refresh",
                REFRESH_PRESETS,
                window,
                cx,
                |this, secs, cx| {
                    this.metrics_refresh = Some(secs);
                    cx.notify();
                },
            );
        }
    }

    /// The time picker: Grafana's presets, ticked when one is in use.
    fn range_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity().downgrade();
        let current = self.time_range();
        Button::new("devops-metrics-range")
            .label(current.label(self.zone()))
            .child(crate::keymap::key_hint("Alt+N"))
            .icon(gpui_component::IconName::Calendar)
            .small()
            .outline()
            .dropdown_menu(move |mut menu, _, _| {
                for (label, secs) in RANGE_PRESETS {
                    let me = me.clone();
                    let pick = TimeRange::Last(secs);
                    menu = menu.item(PopupMenuItem::new(label).checked(current == pick).on_click(
                        move |_, _, cx| {
                            let _ = me.update(cx, |this, cx| this.set_range(pick, cx));
                        },
                    ));
                }
                menu
            })
    }

    /// How often the dashboard runs its queries again by itself.
    fn refresh_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity().downgrade();
        let every = self.refresh_every();
        let label = match every {
            0 => "Auto refresh: off".to_owned(),
            s => format!("Auto refresh: {}", short_duration(u64::from(s))),
        };
        Button::new("devops-metrics-every")
            .label(label)
            .child(crate::keymap::key_hint("Alt+O"))
            .small()
            .outline()
            .dropdown_menu(move |mut menu, _, _| {
                for (label, secs) in REFRESH_PRESETS {
                    let me = me.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(every == secs).on_click(
                        move |_, _, cx| {
                            let _ = me.update(cx, |this, cx| {
                                this.metrics_refresh = Some(secs);
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            })
    }

    pub(super) fn render_metrics(
        &self,
        ix: usize,
        scroll: &gpui::ScrollHandle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let d = match self.metric_files.get(ix) {
            Some((_, Ok(d))) => d,
            Some((_, Err(e))) => {
                return div()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(e.clone())
                    .into_any_element();
            }
            None => return div().into_any_element(),
        };
        let env = self
            .metrics_env(d)
            .unwrap_or_else(|| "no environment".into());
        let toolbar = h_flex()
            .px_3()
            .py_2()
            .gap_2()
            .flex_wrap()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(env),
            )
            .child(self.range_picker(cx))
            .child({
                let utc = self.cfg.utc;
                Button::new("devops-metrics-zone")
                    .label(if utc { "UTC" } else { "Local time" })
                    .child(crate::keymap::key_hint("Alt+U"))
                    .small()
                    .outline()
                    .tooltip(if utc {
                        "Times are in UTC. Click for local time"
                    } else {
                        "Times are in local time. Click for UTC"
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.set_utc(!utc, cx)))
            })
            .child(
                Button::new("devops-metrics-back")
                    .label("<")
                    .small()
                    .ghost()
                    .tooltip("Move back by the range  Alt+,")
                    .on_click(cx.listener(|this, _, _, cx| this.shift_range(false, cx))),
            )
            .child(
                Button::new("devops-metrics-forward")
                    .label(">")
                    .small()
                    .ghost()
                    .tooltip("Move forward by the range  Alt+.")
                    .on_click(cx.listener(|this, _, _, cx| this.shift_range(true, cx))),
            )
            .child(
                Button::new("devops-metrics-zoom")
                    .label("Zoom out")
                    .child(crate::keymap::key_hint("Alt+Z"))
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_out(cx))),
            )
            .child(div().flex_none().w(px(260.)).child(named_box(
                "Range",
                &self.metrics_custom,
                cx,
            )))
            .child(
                Button::new("devops-metrics-refresh")
                    .label("Refresh")
                    .child(crate::keymap::key_hint("F5"))
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.load_metrics(cx))),
            )
            .child(self.refresh_picker(cx))
            .child(
                Button::new("devops-metrics-reload")
                    .label("Reload files")
                    .child(crate::keymap::key_hint("Shift+F5"))
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.reload_files(cx))),
            );
        let error = self
            .metrics_custom_error
            .clone()
            .map(|e| div().px_3().text_sm().text_color(theme.danger).child(e));
        let mut grid = h_flex().flex_wrap().items_start().px_2();
        for (p, panel) in d.panels.iter().enumerate() {
            grid = grid.child(self.metric_card(ix, p, panel, cx));
        }
        v_flex()
            .size_full()
            .child(toolbar)
            .children(error)
            .child(
                div()
                    .id("devops-metrics-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(scroll)
                    .child(grid),
            )
            .into_any_element()
    }

    /// One panel in its frame, as wide as it asks for. `p` is where its answers are kept.
    pub(super) fn metric_card(
        &self,
        dash: usize,
        p: usize,
        panel: &MetricsPanel,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let theme = cx.theme().clone();
        let colors = [
            theme.chart_1,
            theme.chart_2,
            theme.chart_3,
            theme.chart_4,
            theme.chart_5,
        ];
        let unit = panel.unit.clone().unwrap_or_default();
        let body: AnyElement = match self.metrics_data.get(&(p, Part::Lines)) {
            None => div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Loading...")
                .into_any_element(),
            Some(Err(e)) => div()
                .text_sm()
                .text_color(theme.danger)
                .child(e.clone())
                .into_any_element(),
            Some(Ok(s)) if s.iter().all(|s| s.points.is_empty()) => div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("No data")
                .into_any_element(),
            Some(Ok(series)) => match panel.kind {
                PanelKind::Stat => {
                    let v = series
                        .iter()
                        .find_map(latest)
                        .map_or("-".into(), |v| with_unit(v, &unit));
                    div()
                        .text_3xl()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(v)
                        .into_any_element()
                }
                PanelKind::Table => {
                    let mut rows = v_flex().gap_0p5().text_sm();
                    for s in series {
                        rows = rows.child(
                            h_flex()
                                .gap_2()
                                .child(div().flex_1().truncate().child(s.legend.clone()))
                                .child(latest(s).map_or("-".into(), |v| with_unit(v, &unit))),
                        );
                    }
                    rows.into_any_element()
                }
                PanelKind::Timeseries => {
                    let usage_unit = panel.usage_unit.as_deref().unwrap_or_default();
                    self.timeseries(dash, p, series, [&unit, usage_unit], &colors, cx)
                }
            },
        };
        div()
            .w(relative(f32::from(panel.width) / 12.0))
            .p_1()
            .child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(div().text_sm().font_weight(gpui::FontWeight::MEDIUM).child(
                        if unit.is_empty() || panel.kind != PanelKind::Timeseries {
                            panel.title.clone()
                        } else {
                            format!("{} ({unit})", panel.title)
                        },
                    ))
                    .child(body),
            )
    }
}

/// Which lines of a timeseries panel show, picked in its legend as in Grafana; empty shows all.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LegendPick(BTreeSet<String>);

impl LegendPick {
    pub fn shows(&self, name: &str) -> bool {
        self.0.is_empty() || self.0.contains(name)
    }

    pub fn is_all(&self) -> bool {
        self.0.is_empty()
    }

    /// A click shows only `name`, or all again when it was the only one. Ctrl+click adds or
    /// removes `name` from what shows. `all` is every name in the legend.
    pub fn click(&mut self, name: &str, ctrl: bool, all: &[String]) {
        if !ctrl {
            let only = self.0.len() == 1 && self.0.contains(name);
            self.0.clear();
            if !only {
                self.0.insert(name.to_owned());
            }
            return;
        }
        if self.0.is_empty() {
            self.0 = all.iter().filter(|n| *n != name).cloned().collect();
        } else if !self.0.remove(name) {
            self.0.insert(name.to_owned());
        }
        // None left, or every one, is the same as all.
        if all.iter().all(|n| self.0.contains(n)) {
            self.0.clear();
        }
    }
}

/// The box that hovering a chart shows: the time, then each line with its value there.
fn hover_box(
    at: i64,
    title: String,
    lines: &[Hovered],
    [unit, usage_unit]: &[String; 2],
    cx: &gpui::App,
) -> impl IntoElement + use<> {
    let muted = cx.theme().muted_foreground;
    // Other units are in the panel's title.
    let unit = if unit == "%" { "%" } else { "" };
    let rows: Vec<_> = (lines.iter())
        .filter_map(|l| Some((l, l.text(at, unit, usage_unit)?)))
        .map(|(l, text)| {
            h_flex()
                .gap_2()
                .child(div().flex_none().size_2().rounded_full().bg(l.color))
                .child(div().flex_1().text_color(muted).child(l.name.clone()))
                .child(div().flex_none().child(text))
        })
        .collect();
    v_flex()
        .gap_0p5()
        .text_xs()
        .child(div().font_weight(gpui::FontWeight::MEDIUM).child(title))
        .children(rows)
}

/// A series' name in the legend.
fn legend_name(s: &MetricSeries) -> String {
    if s.legend.is_empty() {
        "value".to_owned()
    } else {
        s.legend.clone()
    }
}

impl DevopsPage {
    /// A legend click on panel `panel`'s series `name`; Ctrl adds or removes it.
    /// The charts on show, each with the place of its answers.
    fn charts(&self) -> Vec<(usize, &MetricsPanel)> {
        let all: Vec<_> = match self.picked_metrics().filter(|_| self.on_metrics()) {
            Some(d) => d.panels.iter().enumerate().collect(),
            None => self.book_charts(),
        };
        let lines = |(_, p): &(usize, &MetricsPanel)| p.kind == PanelKind::Timeseries;
        all.into_iter().filter(lines).collect()
    }

    /// The legends of all charts as one list: a click on a line of one, or Ctrl+click with `add`.
    pub(super) fn pick_chart_line(
        &mut self,
        add: bool,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let me = cx.entity().downgrade();
        let mut items = Vec::new();
        for (at, panel) in self.charts() {
            let Some(Ok(series)) = self.metrics_data.get(&(at, Part::Lines)) else {
                continue;
            };
            let pick = self.metrics_legend.get(&at).cloned().unwrap_or_default();
            for s in series.iter().filter(|s| !s.points.is_empty()).take(10) {
                let (me, name) = (me.clone(), legend_name(s));
                let on = if pick.shows(&name) { "●" } else { "○" };
                items.push(crate::link_picker::Item {
                    label: format!("{on} {}: {name}", panel.title),
                    does: std::rc::Rc::new(move |_, cx| {
                        let _ = me.update(cx, |this, cx| this.pick_legend(at, &name, add, cx));
                    }),
                });
            }
        }
        if items.is_empty() {
            return cx.propagate();
        }
        let title = match add {
            true => "Add or remove a line  (j k move · Enter picks · / filters · Esc closes)",
            false => "Show only this line  (j k move · Enter picks · / filters · Esc closes)",
        };
        crate::link_picker::open_titled(title, items, false, window, cx);
    }

    fn pick_legend(&mut self, panel: usize, name: &str, ctrl: bool, cx: &mut Context<Self>) {
        let all: Vec<String> = match self.metrics_data.get(&(panel, Part::Lines)) {
            Some(Ok(s)) => s
                .iter()
                .filter(|s| !s.points.is_empty())
                .take(10)
                .map(legend_name)
                .collect(),
            _ => return,
        };
        let pick = self.metrics_legend.entry(panel).or_default();
        pick.click(name, ctrl, &all);
        if pick.is_all() {
            self.metrics_legend.remove(&panel);
        }
        cx.notify();
    }

    /// Esc on a dashboard: every legend shows all its lines again.
    pub(super) fn clear_legends(&mut self, cx: &mut Context<Self>) {
        self.metrics_legend.clear();
        cx.notify();
    }

    /// The series picked in the legend as lines on one shared scale, with the legend underneath.
    fn timeseries(
        &self,
        dash: usize,
        panel: usize,
        series: &[MetricSeries],
        [unit, usage_unit]: [&str; 2],
        colors: &[gpui::Hsla; 5],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let zone = self.zone();
        let pick = self.metrics_legend.get(&panel).cloned().unwrap_or_default();
        // Colours go by place among all lines, so a line keeps its colour when others hide.
        let all: Vec<(usize, &MetricSeries)> = series
            .iter()
            .filter(|s| !s.points.is_empty())
            .take(10)
            .enumerate()
            .collect();
        let shown: Vec<(usize, &MetricSeries)> = all
            .iter()
            .copied()
            .filter(|(_, s)| pick.shows(&legend_name(s)))
            .collect();
        let values = (shown.iter()).flat_map(|(_, s)| s.points.iter().map(|p| p.1));
        let (lo, hi) = axis(values, unit);
        // Other units are in the panel's title.
        let percent = unit == "%";
        let tick = if percent { "%" } else { "" };
        // The 10 px is the chart default. Without it 100% is the top line, so ticks fall on 25%.
        let headroom = if percent { 0. } else { 10. };
        let (usage, usage_error) = match self.metrics_data.get(&(panel, Part::Usage)) {
            Some(Ok(u)) => (u.as_slice(), None),
            Some(Err(e)) => (&[][..], Some(format!("No usage in the hover text: {e}"))),
            None => (&[][..], None),
        };
        let hovered = shown.iter().map(|(i, s)| Hovered {
            color: colors[i % colors.len()],
            name: legend_name(s),
            points: s.points.clone(),
            usage: usage_of(usage, &s.legend).map_or_else(Vec::new, |u| u.points.clone()),
        });
        let hovered: std::rc::Rc<Vec<Hovered>> = std::rc::Rc::new(hovered.collect());
        // One time axis for all: a line with fewer points would otherwise be stretched over it.
        let times: BTreeSet<i64> = (shown.iter())
            .flat_map(|(_, s)| s.points.iter().map(|p| p.0))
            .collect();
        let top = |at: i64| {
            let all = shown.iter().filter_map(|(_, s)| value_at(&s.points, at));
            all.fold(f64::MIN, f64::max)
        };
        // Not a line: it has the axes and the hover, which needs a value everywhere.
        let base: Vec<(i64, f64)> = times.iter().map(|t| (*t, top(*t))).collect();
        let base = (gpui::transparent_black(), usize::MAX, base);
        let lines = shown.iter().map(|(i, s)| {
            let at = |t: &i64| (*t, value_at(&s.points, *t).unwrap_or(f64::NAN));
            (colors[i % colors.len()], *i, times.iter().map(at).collect())
        });
        let mut stack = div().relative().h(px(180.));
        for (n, (color, i, points)) in std::iter::once(base).chain(lines).enumerate() {
            let first = n == 0;
            // Every line keeps both axes so all share one plot area; only the first labels its times.
            let time = move |p: &(i64, f64)| -> SharedString {
                if !first {
                    return SharedString::default();
                }
                zone.format(p.0, "%H:%M").into()
            };
            let (hovered, units) = (hovered.clone(), [unit.to_owned(), usage_unit.to_owned()]);
            stack = stack.child(
                div().absolute().size_full().child(
                    LineChart::new::<Vec<(i64, f64)>>(points)
                        .id(SharedString::from(format!("metrics-{dash}-{panel}-{i}")))
                        .x(time)
                        .y(|p| p.1)
                        .y_domain(lo, hi)
                        .y_padding(headroom, 0.)
                        .stroke(color)
                        .linear()
                        .grid(first)
                        .y_axis(true)
                        .y_tick_format(move |v| with_unit(v, tick))
                        .x_tick_count(6)
                        .interactive(first)
                        .tooltip_content(move |p, _, cx| {
                            let day = zone.format(p.0, "%d %b %H:%M:%S");
                            let title = format!("{day}{}", zone.suffix());
                            hover_box(p.0, title, &hovered, &units, cx)
                        })
                        .appear(false),
                ),
            );
        }
        let mut legend = h_flex().flex_wrap().gap_x_3().text_xs();
        for (i, s) in &all {
            let name = legend_name(s);
            let on = pick.shows(&name);
            legend = legend.child(
                h_flex()
                    .id(SharedString::from(format!(
                        "metrics-legend-{dash}-{panel}-{i}"
                    )))
                    .gap_1()
                    .cursor_pointer()
                    .when(!on, |d| d.opacity(0.4))
                    .tooltip(|w, cx| {
                        gpui_component::tooltip::Tooltip::new(
                            "Click or F: show only this line. Ctrl+click or Shift+F: add or remove it. Esc: show all",
                        )
                        .build(w, cx)
                    })
                    .child(div().size_2().rounded_full().bg(colors[i % colors.len()]))
                    .child(div().text_color(theme.muted_foreground).child(name.clone()))
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                        let m = ev.modifiers();
                        this.pick_legend(panel, &name, m.control || m.platform, cx);
                    })),
            );
        }
        if series.len() > all.len() {
            legend = legend.child(
                div()
                    .text_color(theme.muted_foreground)
                    .child(format!("and {} more", series.len() - all.len())),
            );
        }
        v_flex()
            .gap_2()
            .child(stack)
            .child(legend)
            .children(
                usage_error.map(|e| div().text_xs().text_color(theme.muted_foreground).child(e)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Hovered, LegendPick, MetricSeries, axis, of_total, usage_of};
    use super::{short_number, with_unit};

    #[test]
    fn the_time_range_and_the_refresh_are_picked_by_key() {
        use gpui::AppContext as _;
        crate::link_picker::on_page(
            |window, cx| {
                let engine = pabrica_core::fixtures::FakeEngine::start();
                cx.new(|cx| super::DevopsPage::new(engine, window, cx))
            },
            |page, cx| {
                page.update(cx, |p, cx| {
                    p.view = pabrica_core::DevopsView::Dashboards;
                    let board = super::MetricsDashboard {
                        title: "Doors".into(),
                        environment: Some("dev".into()),
                        range: "1h".into(),
                        refresh_secs: 0,
                        panels: vec![],
                    };
                    p.metric_files = vec![("doors.yaml".into(), Ok(board))];
                    p.metrics_pick = Some(0);
                    cx.notify();
                });
                cx.simulate_keystrokes("alt-n");
                assert!(crate::link_picker::is_open(cx));
                cx.simulate_keystrokes("j enter");
                let want = super::TimeRange::Last(super::RANGE_PRESETS[1].1);
                assert_eq!(page.read_with(cx, |p, _| p.metrics_range), Some(want));
                cx.simulate_keystrokes("alt-o 2");
                let want = super::REFRESH_PRESETS[1].1;
                assert_eq!(page.read_with(cx, |p, _| p.metrics_refresh), Some(want));
            },
        );
    }

    #[test]
    fn hovering_says_how_much_of_what() {
        const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
        assert_eq!(of_total(1.24 * GIB, 62.0, "bytes"), "1.2 of 2 GiB");
        assert_eq!(
            of_total(300.0 * 1024.0 * 1024.0, 60.0, "bytes"),
            "300 of 500 MiB"
        );
        assert_eq!(of_total(0.31, 7.75, "cores"), "0.31 of 4 cores");
        assert_eq!(of_total(0.0, 0.0, "cores"), "0 cores");
        let line = Hovered {
            color: gpui::transparent_black(),
            name: "a".into(),
            points: vec![(1, 62.0), (2, 50.0)],
            usage: vec![(1, 1.24 * GIB)],
        };
        let text = |at| line.text(at, "%", "bytes");
        assert_eq!(text(1).as_deref(), Some("62%, 1.2 of 2 GiB"));
        assert_eq!(text(2).as_deref(), Some("50%"));
        assert_eq!(text(3), None, "the line has no point there");
    }

    #[test]
    fn usage_goes_to_the_line_whose_name_it_has() {
        let usage = ["api", "api-2"].map(|n| MetricSeries {
            legend: n.into(),
            points: vec![],
        });
        let of = |l: &str| usage_of(&usage, l).map(|u| u.legend.as_str());
        assert_eq!(of("api (% of its limit)"), Some("api"));
        assert_eq!(of("api-2 (no limit, % of node)"), Some("api-2"));
        assert_eq!(of("api"), Some("api"));
        assert_eq!(of("api-3 (% of its limit)"), None);
    }

    #[test]
    fn a_percentage_reads_45_and_its_axis_runs_from_0_to_100() {
        assert_eq!(with_unit(45.0, "%"), "45%");
        assert_eq!(with_unit(12.0, "req/s"), "12 req/s");
        assert_eq!(with_unit(12.0, ""), "12");
        assert_eq!(axis([18.0, 22.0].into_iter(), "%"), (0.0, 100.0));
        assert_eq!(axis([130.0].into_iter(), "%"), (0.0, 130.0));
        assert_eq!(axis([18.0, 22.0].into_iter(), "cores"), (0.0, 22.0));
        assert_eq!(axis([5.0].into_iter(), "cores"), (4.0, 6.0));
    }

    #[test]
    fn a_legend_click_shows_one_line_and_ctrl_click_adds_or_removes_one() {
        let all: Vec<String> = ["api", "db", "web"].map(String::from).to_vec();
        let shown = |p: &LegendPick| -> Vec<&str> {
            all.iter()
                .filter(|n| p.shows(n))
                .map(String::as_str)
                .collect()
        };
        let mut p = LegendPick::default();
        assert_eq!(shown(&p), ["api", "db", "web"]);
        p.click("db", false, &all);
        assert_eq!(shown(&p), ["db"]);
        // Clicking the only one again shows them all.
        p.click("db", false, &all);
        assert!(p.is_all());
        // Ctrl+click from all hides that one.
        p.click("web", true, &all);
        assert_eq!(shown(&p), ["api", "db"]);
        p.click("web", true, &all);
        assert!(p.is_all(), "every line back is the same as all");
        p.click("api", false, &all);
        p.click("web", true, &all);
        assert_eq!(shown(&p), ["api", "web"]);
        p.click("api", true, &all);
        p.click("web", true, &all);
        assert!(p.is_all(), "none left shows all");
        // A plain click on another line switches to it alone.
        p.click("api", false, &all);
        p.click("db", false, &all);
        assert_eq!(shown(&p), ["db"]);
    }

    #[test]
    fn numbers_shorten_with_a_suffix() {
        assert_eq!(short_number(82.0), "82");
        assert_eq!(short_number(0.126), "0.13");
        assert_eq!(short_number(1234.5), "1.23k");
        assert_eq!(short_number(-2_500_000.0), "-2.5M");
        assert_eq!(short_number(3e9), "3G");
    }

    #[test]
    fn the_environment_variable_is_filled_in() {
        assert_eq!(
            super::with_environment("up{namespace=\"commandcentre-$environment\"}", "staging"),
            "up{namespace=\"commandcentre-staging\"}"
        );
    }
}
