//! The DevOps page: Kubernetes pods, CloudWatch logs joined by trace id, and saved
//! dashboards. See `docs/specs/devops.md`.

mod model;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Render, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Task, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme, Selectable, Sizable, h_flex, v_flex};
use pabrica_config::{DevopsConfig, Panel};
use pabrica_core::{
    Command, EngineHandle, LogLine, LogMode, LogQuery, LogResult, PodDetail, PodFilter, PodList,
    Reply,
};

pub use model::*;

/// Lines a log list draws at most; the rest are counted.
const MAX_LINES: usize = 2000;
/// Rows a dashboard panel draws.
const PANEL_ROWS: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Pods,
    Logs,
    Dashboard(usize),
}

enum PanelData {
    Loading,
    Pods(PodList),
    Logs(LogResult),
    Failed(String),
}

type PodKey = (String, String, String);

pub struct DevopsPage {
    engine: EngineHandle,
    cfg: DevopsConfig,
    view: View,
    focus: FocusHandle,
    // Pods
    pods: Option<PodList>,
    pods_busy: bool,
    pod_filter: Entity<InputState>,
    open_pod: Option<PodKey>,
    detail: Option<Result<PodDetail, String>>,
    // Logs
    log_filter: Entity<InputState>,
    minutes: Entity<InputState>,
    sources: Vec<String>,
    mode: LogMode,
    logs: Option<Result<LogResult, String>>,
    logs_busy: bool,
    /// The trace shown in place of the search result.
    trace: Option<(String, Result<LogResult, String>)>,
    // Dashboards
    dash_name: Entity<InputState>,
    /// The dashboard "Save to dashboard" adds to.
    last_dashboard: Option<usize>,
    panels: HashMap<(usize, usize), PanelData>,
    error: Option<String>,
    last_shown: Option<Instant>,
    last_pods: Option<Instant>,
    _subs: Vec<Subscription>,
    _poll: Task<()>,
}

impl Focusable for DevopsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl DevopsPage {
    pub fn new(engine: EngineHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pod_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter pods"));
        let log_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("Text or trace id to find"));
        let minutes = cx.new(|cx| InputState::new(window, cx).placeholder("Minutes"));
        minutes.update(cx, |s, cx| s.set_value("60", window, cx));
        let dash_name = cx.new(|cx| InputState::new(window, cx).placeholder("Dashboard name"));
        let subs = vec![
            cx.subscribe(&pod_filter, |_, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe(&log_filter, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.run_logs(cx);
                }
            }),
            cx.subscribe(&dash_name, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.rename_dashboard(cx);
                }
            }),
        ];
        // Pods refresh on a timer, but only while the page is on screen (it renders).
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let ok = this.update(cx, |this, cx| {
                    let secs = u64::from(this.cfg.refresh_secs);
                    let shown = this
                        .last_shown
                        .is_some_and(|t| t.elapsed() < Duration::from_secs(secs + 2));
                    let due = this
                        .last_pods
                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(secs));
                    if secs > 0 && shown && due && this.view == View::Pods {
                        this.refresh_pods(cx);
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        });
        let mut page = Self {
            engine,
            cfg: DevopsConfig::default(),
            view: View::Pods,
            focus: cx.focus_handle(),
            pods: None,
            pods_busy: false,
            pod_filter,
            open_pod: None,
            detail: None,
            log_filter,
            minutes,
            sources: Vec::new(),
            mode: LogMode::Insights,
            logs: None,
            logs_busy: false,
            trace: None,
            dash_name,
            last_dashboard: None,
            panels: HashMap::new(),
            error: None,
            last_shown: None,
            last_pods: None,
            _subs: subs,
            _poll: poll,
        };
        page.load_config(cx);
        page
    }

    fn load_config(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::ConfigGet).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(Reply::Config(v)) = got {
                    this.cfg = devops_of(&v);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_pods(&mut self, cx: &mut Context<Self>) {
        if self.pods_busy {
            return;
        }
        self.pods_busy = true;
        self.last_pods = Some(Instant::now());
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine
                .call(Command::DevopsPods {
                    filter: PodFilter::default(),
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.pods_busy = false;
                match got {
                    Ok(Reply::Pods(list)) => {
                        this.pods = Some(*list);
                        this.error = None;
                    }
                    Ok(other) => this.error = Some(format!("Unexpected reply: {other:?}")),
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_pod(&mut self, key: PodKey, cx: &mut Context<Self>) {
        if self.open_pod.as_ref() == Some(&key) {
            self.open_pod = None;
            self.detail = None;
            cx.notify();
            return;
        }
        self.open_pod = Some(key.clone());
        self.detail = None;
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let (context, namespace, name) = key.clone();
            let got = engine
                .call(Command::DevopsPod {
                    context,
                    namespace,
                    name,
                    tail: 100,
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.open_pod.as_ref() != Some(&key) {
                    return;
                }
                this.detail = Some(match got {
                    Ok(Reply::Pod(p)) => Ok(*p),
                    Ok(other) => Err(format!("Unexpected reply: {other:?}")),
                    Err(e) => Err(e.message),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn current_query(&self, cx: &App) -> LogQuery {
        LogQuery {
            sources: self.sources.clone(),
            filter: self.log_filter.read(cx).value().trim().to_owned(),
            minutes: self.minutes.read(cx).value().trim().parse().unwrap_or(60),
            mode: self.mode,
            ..LogQuery::default()
        }
    }

    fn run_logs(&mut self, cx: &mut Context<Self>) {
        let q = self.current_query(cx);
        self.logs_busy = true;
        self.trace = None;
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::DevopsLogsQuery(q)).await;
            let _ = this.update(cx, |this, cx| {
                this.logs_busy = false;
                this.logs = Some(logs_of(got));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_trace(&mut self, id: String, cx: &mut Context<Self>) {
        let query = self.current_query(cx);
        self.view = View::Logs;
        self.logs_busy = true;
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine
                .call(Command::DevopsTrace {
                    id: id.clone(),
                    query,
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.logs_busy = false;
                this.trace = Some((id, logs_of(got)));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn save_dashboards(&mut self, cx: &mut Context<Self>) {
        let patch = dashboards_patch(&self.cfg.dashboards);
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::ConfigPatch { patch }).await;
            let _ = this.update(cx, |this, cx| {
                if let Err(e) = got {
                    this.error = Some(format!("Could not save the dashboard: {}", e.message));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_panel(&mut self, panel: Panel, cx: &mut Context<Self>) {
        let ix = add_panel(&mut self.cfg.dashboards, self.last_dashboard, panel);
        self.last_dashboard = Some(ix);
        self.save_dashboards(cx);
    }

    fn new_dashboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = new_dashboard_name(&self.cfg.dashboards);
        self.cfg.dashboards.push(pabrica_config::Dashboard {
            name,
            panels: Vec::new(),
        });
        self.save_dashboards(cx);
        self.show_dashboard(self.cfg.dashboards.len() - 1, window, cx);
    }

    fn show_dashboard(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.cfg.dashboards.get(ix) else {
            return;
        };
        let name = d.name.clone();
        self.view = View::Dashboard(ix);
        self.last_dashboard = Some(ix);
        self.dash_name
            .update(cx, |s, cx| s.set_value(name, window, cx));
        self.load_panels(ix, cx);
    }

    fn rename_dashboard(&mut self, cx: &mut Context<Self>) {
        let View::Dashboard(ix) = self.view else {
            return;
        };
        let name = self.dash_name.read(cx).value().trim().to_owned();
        match self.cfg.dashboards.get_mut(ix) {
            Some(d) if !name.is_empty() && d.name != name => d.name = name,
            _ => return,
        }
        self.save_dashboards(cx);
        cx.notify();
    }

    fn delete_dashboard(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.cfg.dashboards.len() {
            self.cfg.dashboards.remove(ix);
            self.panels.clear();
            self.last_dashboard = None;
            self.view = View::Pods;
            self.save_dashboards(cx);
        }
    }

    fn remove_panel(&mut self, d: usize, p: usize, cx: &mut Context<Self>) {
        if let Some(dash) = self.cfg.dashboards.get_mut(d)
            && p < dash.panels.len()
        {
            dash.panels.remove(p);
            self.save_dashboards(cx);
            self.load_panels(d, cx);
        }
    }

    fn load_panels(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.panels.clear();
        let Some(d) = self.cfg.dashboards.get(ix) else {
            return;
        };
        for (p, panel) in d.panels.iter().enumerate() {
            self.panels.insert((ix, p), PanelData::Loading);
            let cmd = match panel {
                Panel::Pods { filter, .. } => Command::DevopsPods {
                    filter: filter.clone(),
                },
                Panel::Logs { query, .. } => Command::DevopsLogsQuery(query.clone()),
            };
            let engine = self.engine.clone();
            cx.spawn(async move |this, cx| {
                let got = engine.call(cmd).await;
                let _ = this.update(cx, |this, cx| {
                    let data = match got {
                        Ok(Reply::Pods(l)) => PanelData::Pods(*l),
                        Ok(Reply::Logs(r)) => PanelData::Logs(*r),
                        Ok(other) => PanelData::Failed(format!("Unexpected reply: {other:?}")),
                        Err(e) => PanelData::Failed(e.message),
                    };
                    // A reload since may have replaced this slot.
                    if this.panels.contains_key(&(ix, p)) {
                        this.panels.insert((ix, p), data);
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn toggle_source(&mut self, name: &str, cx: &mut Context<Self>) {
        match self.sources.iter().position(|s| s == name) {
            Some(i) => {
                self.sources.remove(i);
            }
            None => self.sources.push(name.to_owned()),
        }
        cx.notify();
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mut bar = h_flex()
            .px_3()
            .py_2()
            .gap_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                Button::new("devops-pods")
                    .label("Pods")
                    .small()
                    .selected(self.view == View::Pods)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.view = View::Pods;
                        if this.pods.is_none() {
                            this.refresh_pods(cx);
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("devops-logs")
                    .label("Logs")
                    .small()
                    .selected(self.view == View::Logs)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.view = View::Logs;
                        cx.notify();
                    })),
            );
        for (i, d) in self.cfg.dashboards.iter().enumerate() {
            bar = bar.child(
                Button::new(SharedString::from(format!("devops-dash-{i}")))
                    .label(d.name.clone())
                    .small()
                    .selected(self.view == View::Dashboard(i))
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.show_dashboard(i, window, cx)),
                    ),
            );
        }
        bar.child(
            Button::new("devops-new-dash")
                .label("New dashboard")
                .small()
                .ghost()
                .on_click(cx.listener(|this, _, window, cx| this.new_dashboard(window, cx))),
        )
    }

    fn render_pods(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let text = self.pod_filter.read(cx).value().to_string();
        let save_to = self.save_label();
        let toolbar = h_flex()
            .px_3()
            .py_2()
            .gap_2()
            .child(
                div()
                    .w(px(280.0))
                    .child(Input::new(&self.pod_filter).small()),
            )
            .child(
                Button::new("devops-pods-refresh")
                    .label(if self.pods_busy {
                        "Loading..."
                    } else {
                        "Refresh"
                    })
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_pods(cx))),
            )
            .child(div().flex_1())
            .child(
                Button::new("devops-pods-save")
                    .label(save_to)
                    .small()
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let text = this.pod_filter.read(cx).value().to_string();
                        this.save_panel(pods_panel(&PodFilter::default(), &text), cx)
                    })),
            );
        let mut body = v_flex().px_3().gap_1();
        match &self.pods {
            None if self.pods_busy => body = body.child(muted("Loading pods...", &theme)),
            None => body = body.child(muted("Pods load when you open this page.", &theme)),
            Some(list) => {
                for e in &list.errors {
                    body = body.child(div().text_sm().text_color(theme.danger).child(e.clone()));
                }
                let now = chrono::Utc::now();
                let shown: Vec<_> = list.pods.iter().filter(|p| pod_matches(p, &text)).collect();
                if shown.is_empty() && list.errors.is_empty() {
                    body = body.child(muted("No pods match.", &theme));
                }
                if !shown.is_empty() {
                    body = body.child(pod_header(&theme));
                }
                for p in shown {
                    let key: PodKey = (p.context.clone(), p.namespace.clone(), p.name.clone());
                    let open = self.open_pod.as_ref() == Some(&key);
                    let id =
                        SharedString::from(format!("pod-{}-{}-{}", p.context, p.namespace, p.name));
                    body = body.child(
                        pod_row_el(p, &age(p.created, now), &theme)
                            .id(id)
                            .when(open, |d| d.bg(theme.accent))
                            .hover(|d| d.bg(theme.secondary))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.open_pod(key.clone(), cx)),
                            ),
                    );
                }
            }
        }
        let list = v_flex()
            .id("devops-pod-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb_3()
            .child(body);
        let detail = self
            .open_pod
            .as_ref()
            .map(|_| self.render_pod_detail(&theme));
        v_flex()
            .size_full()
            .child(toolbar)
            .child(list)
            .children(detail)
            .into_any_element()
    }

    fn render_pod_detail(&self, theme: &gpui_component::Theme) -> AnyElement {
        let mut d = v_flex()
            .id("devops-pod-detail")
            .h(px(340.0))
            .overflow_y_scroll()
            .border_t_1()
            .border_color(theme.border)
            .px_3()
            .py_2()
            .gap_2();
        match &self.detail {
            None => d = d.child(muted("Loading the pod...", theme)),
            Some(Err(e)) => d = d.child(div().text_color(theme.danger).child(e.clone())),
            Some(Ok(p)) => {
                d = d.child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(format!("{} / {}", p.pod.namespace, p.pod.name)),
                );
                for e in &p.errors {
                    d = d.child(div().text_sm().text_color(theme.danger).child(e.clone()));
                }
                d = d.child(section_title("Containers", theme));
                for c in &p.containers {
                    let state = match &c.reason {
                        Some(r) => format!("{} ({r})", c.state),
                        None => c.state.clone(),
                    };
                    d = d.child(
                        h_flex()
                            .gap_3()
                            .text_sm()
                            .child(div().w(px(160.0)).truncate().child(c.name.clone()))
                            .child(div().w(px(180.0)).child(state))
                            .child(div().w(px(90.0)).child(format!("{} restarts", c.restarts)))
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_color(theme.muted_foreground)
                                    .child(c.image.clone()),
                            ),
                    );
                }
                d = d.child(section_title("Events", theme));
                if p.events.is_empty() {
                    d = d.child(muted("No recent events.", theme));
                }
                for e in &p.events {
                    let when =
                        e.at.map(|t| {
                            t.with_timezone(&chrono::Local)
                                .format("%H:%M:%S")
                                .to_string()
                        })
                        .unwrap_or_default();
                    let warn = e.kind == "Warning";
                    d = d.child(
                        h_flex()
                            .gap_3()
                            .text_sm()
                            .child(div().w(px(70.0)).child(when))
                            .child(
                                div()
                                    .w(px(140.0))
                                    .when(warn, |d| d.text_color(theme.danger))
                                    .child(e.reason.clone()),
                            )
                            .child(div().w(px(40.0)).child(format!("x{}", e.count)))
                            .child(div().flex_1().child(e.message.clone())),
                    );
                }
                d = d.child(section_title("Last log lines", theme));
                d = d.child(
                    div()
                        .font_family("monospace")
                        .text_xs()
                        .whitespace_normal()
                        .children(p.logs.lines().map(|l| div().child(l.to_owned()))),
                );
            }
        }
        d.into_any_element()
    }

    fn save_label(&self) -> String {
        match self.last_dashboard.and_then(|i| self.cfg.dashboards.get(i)) {
            Some(d) => format!("Save to {}", d.name),
            None => "Save to a dashboard".into(),
        }
    }

    fn render_logs(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut chips = h_flex().gap_1();
        for s in &self.cfg.cloudwatch.sources {
            let name = s.name.clone();
            let on = self.sources.contains(&name);
            chips = chips.child(
                Button::new(SharedString::from(format!("devops-src-{name}")))
                    .label(name.clone())
                    .small()
                    .when(on, |b| b.primary())
                    .when(!on, |b| b.ghost())
                    .tooltip(format!("{} log groups", s.log_groups.len()))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_source(&name, cx))),
            );
        }
        let mode = self.mode;
        let toolbar = h_flex()
            .px_3()
            .py_2()
            .gap_2()
            .flex_wrap()
            .child(
                div()
                    .w(px(300.0))
                    .child(Input::new(&self.log_filter).small()),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(div().w(px(70.0)).child(Input::new(&self.minutes).small()))
                    .child(muted("min", &theme)),
            )
            .child(chips)
            .child(
                Button::new("devops-mode-insights")
                    .label("Insights")
                    .small()
                    .selected(mode == LogMode::Insights)
                    .tooltip("Logs Insights: one query over each source's groups")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.mode = LogMode::Insights;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("devops-mode-filter")
                    .label("Filter")
                    .small()
                    .selected(mode == LogMode::Filter)
                    .tooltip("Plain text match, one group at a time")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.mode = LogMode::Filter;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("devops-logs-run")
                    .label(if self.logs_busy {
                        "Searching..."
                    } else {
                        "Search"
                    })
                    .small()
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.run_logs(cx))),
            )
            .child(div().flex_1())
            .child(
                Button::new("devops-logs-save")
                    .label(self.save_label())
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let q = this.current_query(cx);
                        this.save_panel(logs_panel(&q), cx)
                    })),
            );
        let mut body = h_flex().flex_1().min_h_0().items_start();
        if self.cfg.cloudwatch.sources.is_empty() {
            body = body.child(div().px_3().child(muted(
                "No CloudWatch sources yet. Add them under devops.cloudwatch.sources in the config file.",
                &theme,
            )));
        } else if let Some((id, result)) = &self.trace {
            let back = Button::new("devops-trace-back")
                .label("Back to results")
                .small()
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.trace = None;
                    cx.notify();
                }));
            body = body.child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .size_full()
                    .child(
                        h_flex()
                            .px_3()
                            .gap_2()
                            .child(back)
                            .child(div().text_sm().child(format!("Trace {id}"))),
                    )
                    .child(self.render_lines("devops-trace-lines", result, false, cx)),
            );
        } else if let Some(result) = &self.logs {
            if let Ok(r) = result
                && !r.traces.is_empty()
            {
                let mut traces = v_flex()
                    .id("devops-traces")
                    .w(px(260.0))
                    .h_full()
                    .overflow_y_scroll()
                    .px_3()
                    .gap_1()
                    .child(section_title("Traces", &theme));
                for t in r.traces.iter().take(200) {
                    let id = t.id.clone();
                    traces = traces.child(
                        v_flex()
                            .id(SharedString::from(format!("trace-{}", t.id)))
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .hover(|d| d.bg(theme.secondary))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.open_trace(id.clone(), cx)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_family("monospace")
                                    .truncate()
                                    .child(t.id.clone()),
                            )
                            .child(muted(
                                &format!("{} lines in {} groups", t.lines, t.groups.len()),
                                &theme,
                            )),
                    );
                }
                body = body.child(traces);
            }
            body = body.child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .size_full()
                    .child(self.render_lines("devops-log-lines", result, true, cx)),
            );
        } else {
            body = body.child(div().px_3().child(muted(
                "Pick sources and a time range, then Search. With no source picked, it searches them all.",
                &theme,
            )));
        }
        v_flex()
            .size_full()
            .child(toolbar)
            .child(body)
            .into_any_element()
    }

    fn render_lines(
        &self,
        id: &'static str,
        result: &Result<LogResult, String>,
        trace_links: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let mut list = v_flex()
            .id(id)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_3()
            .pb_3();
        match result {
            Err(e) => list = list.child(div().text_color(theme.danger).child(e.clone())),
            Ok(r) => {
                for e in &r.errors {
                    list = list.child(div().text_sm().text_color(theme.danger).child(e.clone()));
                }
                if r.lines.is_empty() {
                    list = list.child(muted("No lines in that time range.", &theme));
                }
                for (i, l) in r.lines.iter().take(MAX_LINES).enumerate() {
                    list = list.child(self.line_el(i, l, trace_links, &theme, cx));
                }
                if r.lines.len() > MAX_LINES {
                    list = list.child(muted(
                        &format!(
                            "{} more lines not shown. Narrow the search.",
                            r.lines.len() - MAX_LINES
                        ),
                        &theme,
                    ));
                }
            }
        }
        list.into_any_element()
    }

    fn line_el(
        &self,
        i: usize,
        l: &LogLine,
        trace_links: bool,
        theme: &gpui_component::Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let when =
            l.at.with_timezone(&chrono::Local)
                .format("%H:%M:%S%.3f")
                .to_string();
        let trace = l.trace.clone().filter(|_| trace_links).map(|t| {
            let id = t.clone();
            div()
                .id(SharedString::from(format!("line-trace-{i}")))
                .text_color(theme.link)
                .cursor_pointer()
                .child(short_trace(&t))
                .on_click(cx.listener(move |this, _, _, cx| this.open_trace(id.clone(), cx)))
        });
        h_flex()
            .gap_3()
            .items_start()
            .py(px(1.0))
            .text_xs()
            .child(div().w(px(90.0)).flex_none().child(when))
            .child(
                div()
                    .w(px(200.0))
                    .flex_none()
                    .truncate()
                    .text_color(theme.muted_foreground)
                    .child(format!("{} {}", l.source, l.group)),
            )
            .children(trace)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family("monospace")
                    .whitespace_normal()
                    .child(l.message.clone()),
            )
            .into_any_element()
    }

    fn render_dashboard(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(dash) = self.cfg.dashboards.get(ix).cloned() else {
            return muted("That dashboard is gone.", &theme).into_any_element();
        };
        let toolbar = h_flex()
            .px_3()
            .py_2()
            .gap_2()
            .child(
                div()
                    .w(px(240.0))
                    .child(Input::new(&self.dash_name).small()),
            )
            .child(
                Button::new("devops-dash-refresh")
                    .label("Refresh")
                    .small()
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| this.load_panels(ix, cx))),
            )
            .child(div().flex_1())
            .child(
                Button::new("devops-dash-delete")
                    .label("Delete dashboard")
                    .small()
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| this.delete_dashboard(ix, cx))),
            );
        let mut panels = v_flex().px_3().pb_3().gap_3();
        if dash.panels.is_empty() {
            panels = panels.child(muted(
                "No panels yet. On Pods or Logs, set a filter and press Save to this dashboard.",
                &theme,
            ));
        }
        let now = chrono::Utc::now();
        for (p, panel) in dash.panels.iter().enumerate() {
            let mut card = v_flex()
                .border_1()
                .border_color(theme.border)
                .rounded_md()
                .p_2()
                .gap_1()
                .child(
                    h_flex()
                        .child(
                            div()
                                .flex_1()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(panel.title().to_owned()),
                        )
                        .child(
                            Button::new(SharedString::from(format!("devops-panel-x-{p}")))
                                .label("Remove")
                                .small()
                                .ghost()
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.remove_panel(ix, p, cx)),
                                ),
                        ),
                );
            match self.panels.get(&(ix, p)) {
                None | Some(PanelData::Loading) => card = card.child(muted("Loading...", &theme)),
                Some(PanelData::Failed(e)) => {
                    card = card.child(div().text_sm().text_color(theme.danger).child(e.clone()))
                }
                Some(PanelData::Pods(list)) => {
                    for e in &list.errors {
                        card =
                            card.child(div().text_sm().text_color(theme.danger).child(e.clone()));
                    }
                    let bad = list.pods.iter().filter(|p| pod_unhealthy(p)).count();
                    card = card.child(muted(
                        &format!("{} pods, {bad} not healthy", list.pods.len()),
                        &theme,
                    ));
                    card = card.child(pod_header(&theme));
                    for pod in list.pods.iter().take(PANEL_ROWS) {
                        card = card.child(pod_row_el(pod, &age(pod.created, now), &theme));
                    }
                }
                Some(PanelData::Logs(r)) => {
                    for e in &r.errors {
                        card =
                            card.child(div().text_sm().text_color(theme.danger).child(e.clone()));
                    }
                    card = card.child(muted(
                        &format!("{} lines, {} traces", r.lines.len(), r.traces.len()),
                        &theme,
                    ));
                    let start = r.lines.len().saturating_sub(PANEL_ROWS);
                    for (i, l) in r.lines.iter().enumerate().skip(start) {
                        card = card.child(self.line_el(p * 100_000 + i, l, true, &theme, cx));
                    }
                }
            }
            panels = panels.child(card);
        }
        v_flex()
            .size_full()
            .child(toolbar)
            .child(
                div()
                    .id("devops-dash-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(panels),
            )
            .into_any_element()
    }
}

fn logs_of(got: Result<Reply, pabrica_core::EngineError>) -> Result<LogResult, String> {
    match got {
        Ok(Reply::Logs(r)) => Ok(*r),
        Ok(other) => Err(format!("Unexpected reply: {other:?}")),
        Err(e) => Err(e.message),
    }
}

/// The first and last few characters of a long trace id.
fn short_trace(id: &str) -> String {
    let n = id.chars().count();
    if n <= 14 {
        return id.to_owned();
    }
    let head: String = id.chars().take(6).collect();
    let tail: String = id.chars().skip(n - 6).collect();
    format!("{head}..{tail}")
}

fn muted(text: &str, theme: &gpui_component::Theme) -> gpui::Div {
    div()
        .text_sm()
        .text_color(theme.muted_foreground)
        .child(text.to_owned())
}

fn section_title(text: &str, theme: &gpui_component::Theme) -> gpui::Div {
    div()
        .pt_1()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(text.to_owned())
}

const POD_COLS: [(&str, f32); 7] = [
    ("Namespace", 140.0),
    ("Name", 0.0),
    ("Ready", 60.0),
    ("Status", 150.0),
    ("Restarts", 70.0),
    ("Age", 50.0),
    ("Node", 160.0),
];

fn cell(text: String, w: f32) -> gpui::Div {
    let d = div().truncate().child(text);
    if w > 0.0 {
        d.w(px(w)).flex_none()
    } else {
        d.flex_1().min_w_0()
    }
}

fn pod_header(theme: &gpui_component::Theme) -> gpui::Div {
    POD_COLS.iter().fold(
        h_flex()
            .gap_3()
            .px_2()
            .text_xs()
            .text_color(theme.muted_foreground),
        |row, (name, w)| row.child(cell((*name).to_owned(), *w)),
    )
}

fn pod_row_el(p: &pabrica_core::Pod, age: &str, theme: &gpui_component::Theme) -> gpui::Div {
    let bad = pod_unhealthy(p);
    let vals = [
        p.namespace.clone(),
        p.name.clone(),
        p.ready.clone(),
        p.status.clone(),
        p.restarts.to_string(),
        age.to_owned(),
        p.node.clone().unwrap_or_default(),
    ];
    let mut row = h_flex().gap_3().px_2().py(px(2.0)).rounded_md().text_sm();
    for (i, (v, (_, w))) in vals.into_iter().zip(POD_COLS).enumerate() {
        let c = cell(v, w);
        row = row.child(if i == 3 && bad {
            c.text_color(theme.danger)
        } else {
            c
        });
    }
    row
}

impl Render for DevopsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stale = self.last_shown.is_none_or(|t| {
            t.elapsed() > Duration::from_secs(u64::from(self.cfg.refresh_secs) + 2)
        });
        self.last_shown = Some(Instant::now());
        if stale && self.view == View::Pods {
            // Back on the page after a while: refresh now, not at the next tick.
            self.refresh_pods(cx);
        }
        let theme = cx.theme().clone();
        let body = match self.view {
            View::Pods => self.render_pods(cx),
            View::Logs => self.render_logs(cx),
            View::Dashboard(i) => self.render_dashboard(i, cx),
        };
        let footer = self.error.clone().map(|e| {
            div()
                .px_3()
                .py_1()
                .text_xs()
                .border_t_1()
                .border_color(theme.border)
                .text_color(theme.danger)
                .child(e)
        });
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.focus.contains_focused(window, cx) {
                        window.focus(&this.focus, cx)
                    }
                }),
            )
            .child(self.render_tabs(cx))
            .child(div().flex_1().min_h_0().child(body))
            .children(footer)
    }
}
