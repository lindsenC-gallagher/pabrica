//! Prometheus dashboards on the Dashboards view: files in `<config>/dashboards/`, one tab each.

use std::path::PathBuf;

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px, relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::chart::LineChart;
use gpui_component::input::Input;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, Selectable, Sizable, h_flex, v_flex};
use pabrica_config::{MetricsDashboard, PanelKind};
use pabrica_core::devops::{MetricSeries, MetricsQuery};
use pabrica_core::{Command, Reply};

use super::DevopsPage;
use super::time_range::{RANGE_PRESETS, REFRESH_PRESETS, TimeRange, parse_range, short_duration};

pub type MetricFile = (PathBuf, Result<MetricsDashboard, String>);
pub type PanelResult = Result<Vec<MetricSeries>, String>;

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

/// Puts the environment's name in place of `$environment`, as a Grafana variable, so one file serves them all.
pub fn with_environment(query: &str, env: &str) -> String {
    query.replace("$environment", env)
}

fn latest(s: &MetricSeries) -> Option<f64> {
    s.points.last().map(|p| p.1)
}

impl DevopsPage {
    pub(super) fn reload_metric_files(&mut self) {
        self.metric_files =
            pabrica_config::load_dashboards(&pabrica_config::Paths::from_system().dashboards_dir());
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
        match parse_range(&text, chrono::Utc::now().timestamp()) {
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
        let (start, end) = self.time_range().span(chrono::Utc::now().timestamp());
        let secs = (end - start).max(1).unsigned_abs();
        let step = u32::try_from((secs / 200).max(10)).unwrap_or(u32::MAX);
        for (p, panel) in d.panels.iter().enumerate() {
            let q = MetricsQuery {
                env: env.clone(),
                query: with_environment(&panel.query, env.split('/').next().unwrap_or_default()),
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
                    if this.metrics_pick == Some(ix) {
                        this.metrics_data.insert(p, got);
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

    /// The time picker: Grafana's presets, ticked when one is in use.
    fn range_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity().downgrade();
        let current = self.time_range();
        Button::new("devops-metrics-range")
            .label(current.label())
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

    pub(super) fn render_metrics(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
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
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(env),
            )
            .child(self.range_picker(cx))
            .child(
                Button::new("devops-metrics-back")
                    .label("<")
                    .small()
                    .ghost()
                    .tooltip("Move back by the range")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let r = this
                            .time_range()
                            .shift(chrono::Utc::now().timestamp(), false);
                        this.set_range(r, cx);
                    })),
            )
            .child(
                Button::new("devops-metrics-forward")
                    .label(">")
                    .small()
                    .ghost()
                    .tooltip("Move forward by the range")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let r = this
                            .time_range()
                            .shift(chrono::Utc::now().timestamp(), true);
                        this.set_range(r, cx);
                    })),
            )
            .child(
                Button::new("devops-metrics-zoom")
                    .label("Zoom out")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let r = this.time_range().zoom_out(chrono::Utc::now().timestamp());
                        this.set_range(r, cx);
                    })),
            )
            .child(
                div()
                    .w(px(260.))
                    .child(Input::new(&self.metrics_custom).small()),
            )
            .child(
                Button::new("devops-metrics-refresh")
                    .label("Refresh")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.load_metrics(cx))),
            )
            .child(self.refresh_picker(cx))
            .child(
                Button::new("devops-metrics-reload")
                    .label("Reload files")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.reload_metric_files();
                        this.metrics_data.clear();
                        this.load_metrics(cx);
                    })),
            );
        let error = self
            .metrics_custom_error
            .clone()
            .map(|e| div().px_3().text_sm().text_color(theme.danger).child(e));
        let colors = [
            theme.chart_1,
            theme.chart_2,
            theme.chart_3,
            theme.chart_4,
            theme.chart_5,
        ];
        let mut grid = h_flex().flex_wrap().items_start().px_2();
        for (p, panel) in d.panels.iter().enumerate() {
            let unit = panel.unit.clone().unwrap_or_default();
            let body: AnyElement = match self.metrics_data.get(&p) {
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
                            .map_or("-".into(), short_number);
                        div()
                            .text_3xl()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(format!("{v} {unit}"))
                            .into_any_element()
                    }
                    PanelKind::Table => {
                        let mut rows = v_flex().gap_0p5().text_sm();
                        for s in series {
                            rows = rows.child(
                                h_flex()
                                    .gap_2()
                                    .child(div().flex_1().truncate().child(s.legend.clone()))
                                    .child(
                                        latest(s).map_or("-".into(), short_number)
                                            + &format!(" {unit}"),
                                    ),
                            );
                        }
                        rows.into_any_element()
                    }
                    PanelKind::Timeseries => timeseries(ix, p, series, &colors, &theme),
                },
            };
            grid = grid.child(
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
                    ),
            );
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
                    .child(grid),
            )
            .into_any_element()
    }
}

/// Every series as a line on one shared scale, with a legend underneath.
fn timeseries(
    dash: usize,
    panel: usize,
    series: &[MetricSeries],
    colors: &[gpui::Hsla; 5],
    theme: &gpui_component::Theme,
) -> AnyElement {
    let shown: Vec<&MetricSeries> = series
        .iter()
        .filter(|s| !s.points.is_empty())
        .take(10)
        .collect();
    let (lo, hi) = shown
        .iter()
        .flat_map(|s| s.points.iter().map(|p| p.1))
        .fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)));
    let (lo, hi) = if lo >= hi {
        (lo - 1.0, hi + 1.0)
    } else {
        (lo.min(0.0), hi)
    };
    let mut stack = div().relative().h(px(180.));
    for (i, s) in shown.iter().enumerate() {
        let first = i == 0;
        // Every line keeps both axes so all share one plot area; only the first labels its times.
        let time = move |p: &(i64, f64)| -> SharedString {
            if !first {
                return SharedString::default();
            }
            chrono::DateTime::from_timestamp_millis(p.0)
                .map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string())
                .unwrap_or_default()
                .into()
        };
        stack = stack.child(
            div().absolute().size_full().child(
                LineChart::new(s.points.clone())
                    .id(SharedString::from(format!("metrics-{dash}-{panel}-{i}")))
                    .x(time)
                    .y(|p| p.1)
                    .y_domain(lo, hi)
                    .stroke(colors[i % colors.len()])
                    .linear()
                    .name(s.legend.clone())
                    .grid(first)
                    .y_axis(true)
                    .y_tick_format(short_number)
                    .x_tick_count(6)
                    .interactive(first)
                    .appear(false),
            ),
        );
    }
    let mut legend = h_flex().flex_wrap().gap_x_3().text_xs();
    for (i, s) in shown.iter().enumerate() {
        legend =
            legend.child(
                h_flex()
                    .gap_1()
                    .child(div().size_2().rounded_full().bg(colors[i % colors.len()]))
                    .child(div().text_color(theme.muted_foreground).child(
                        if s.legend.is_empty() {
                            "value".to_owned()
                        } else {
                            s.legend.clone()
                        },
                    )),
            );
    }
    if series.len() > shown.len() {
        legend = legend.child(
            div()
                .text_color(theme.muted_foreground)
                .child(format!("and {} more", series.len() - shown.len())),
        );
    }
    v_flex()
        .gap_2()
        .child(stack)
        .child(legend)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::short_number;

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
