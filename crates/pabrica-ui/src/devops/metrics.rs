//! Prometheus dashboards on the Dashboards view: files in `<config>/dashboards/`, one tab each.

use std::path::PathBuf;

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px, relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::chart::LineChart;
use gpui_component::{ActiveTheme, Selectable, Sizable, h_flex, v_flex};
use pabrica_config::{MetricsDashboard, PanelKind};
use pabrica_core::devops::{MetricSeries, MetricsQuery};
use pabrica_core::{Command, Reply};

use super::DevopsPage;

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

fn latest(s: &MetricSeries) -> Option<f64> {
    s.points.last().map(|p| p.1)
}

impl DevopsPage {
    pub(super) fn reload_metric_files(&mut self) {
        self.metric_files =
            pabrica_config::load_dashboards(&pabrica_config::Paths::from_system().dashboards_dir());
    }

    pub(super) fn show_metrics(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.metrics_pick = Some(ix);
        self.load_metrics(cx);
    }

    /// The environment a dashboard reads: its own, else the one picked on the page.
    fn metrics_env(&self, d: &MetricsDashboard) -> Option<String> {
        d.environment
            .clone()
            .or_else(|| self.cfg.current_env().map(|e| e.name.clone()))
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
        for (p, panel) in d.panels.iter().enumerate() {
            let q = MetricsQuery {
                env: env.clone(),
                query: panel.query.clone(),
                range_secs: match panel.kind {
                    PanelKind::Timeseries => d.range_secs(),
                    _ => 0,
                },
                step_secs: d.step_secs(),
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

    /// Refreshes the shown dashboard when its `refresh_secs` has passed; called from the page's poll.
    pub(super) fn tick_metrics(&mut self, cx: &mut Context<Self>) {
        let Some(Some((_, Ok(d)))) = self.metrics_pick.map(|i| self.metric_files.get(i)) else {
            return;
        };
        let due = d.refresh_secs > 0
            && self
                .metrics_at
                .is_none_or(|t| t.elapsed().as_secs() >= u64::from(d.refresh_secs));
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
                    .child(format!("{env} · last {}", d.range)),
            )
            .child(
                Button::new("devops-metrics-refresh")
                    .label("Refresh")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.load_metrics(cx))),
            )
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
}
