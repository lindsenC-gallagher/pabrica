//! The DevOps page: one view at a time (Dashboards, Logs, AWS, Kubernetes, PagerDuty), picked
//! from the sidebar. All but PagerDuty read the environment picked at the top. Every call runs
//! only while its view shows. See `docs/specs/devops.md`.

mod model;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme, Selectable, Sizable, h_flex, v_flex};
use pabrica_config::{DevopsConfig, Panel};
use pabrica_core::{
    AwsStatus, Command, DevopsView, EngineHandle, EntityRef, Incident, IncidentStatus, LogLine,
    LogMode, LogQuery, LogResult, PodDetail, PodFilter, PodList, Reply, Route,
};

pub use model::*;

gpui::actions!(
    devops,
    [
        ShowDashboards,
        ShowLogs,
        ShowAws,
        ShowKubernetes,
        ShowPagerduty,
        SignIn
    ]
);

/// The page's key context: its keys work anywhere in it, the filters included.
pub const CONTEXT: &str = "DevopsPage";
/// AWS sign-in ("login"); a modifier, so typing in the filters is not taken.
pub const SIGN_IN_KEYS: &str = "ctrl-shift-l";

struct Bound;
impl gpui::Global for Bound {}

fn bind(cx: &mut App) {
    if cx.has_global::<Bound>() {
        return;
    }
    cx.set_global(Bound);
    cx.bind_keys([gpui::KeyBinding::new(SIGN_IN_KEYS, SignIn, Some(CONTEXT))]);
}

/// Lines a log list draws at most; the rest are counted.
const MAX_LINES: usize = 2000;
/// Rows a dashboard panel draws.
const PANEL_ROWS: usize = 40;

/// The page asks the shell to go somewhere, so the route, history and sidebar follow.
#[derive(Clone, Debug, PartialEq)]
pub enum DevopsEvent {
    Go(Route),
    /// Open the AWS sign-in tab: PowerShell in `dir` with `aws sso login --profile <profile>` typed.
    SignIn {
        profile: String,
        dir: Option<String>,
    },
}

impl EventEmitter<DevopsEvent> for DevopsPage {}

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
    view: DevopsView,
    /// A route named the view, so the remembered one must not replace it when config loads.
    view_chosen: bool,
    /// Config has been read once; nothing is fetched before, so the right environment is used.
    loaded: bool,
    focus: FocusHandle,
    // Kubernetes
    pods: Option<PodList>,
    pods_busy: bool,
    pod_filter: Entity<InputState>,
    open_pod: Option<PodKey>,
    detail: Option<Result<PodDetail, String>>,
    // Logs
    log_filter: Entity<InputState>,
    minutes: Entity<InputState>,
    /// Log groups of the environment to search; none ticked means all.
    groups: Vec<String>,
    mode: LogMode,
    logs: Option<Result<LogResult, String>>,
    logs_busy: bool,
    /// The trace shown in place of the search result.
    trace: Option<(String, Result<LogResult, String>)>,
    // AWS
    aws: Option<Result<AwsStatus, String>>,
    aws_busy: bool,
    // PagerDuty
    incidents: Option<Result<Vec<Incident>, String>>,
    incidents_busy: bool,
    // Dashboards
    dash_name: Entity<InputState>,
    /// The dashboard shown, which "Save to dashboard" also adds to.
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
        bind(cx);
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
                    if secs > 0 && shown && due && this.view == DevopsView::Kubernetes {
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
            view: DevopsView::default(),
            view_chosen: false,
            loaded: false,
            focus: cx.focus_handle(),
            pods: None,
            pods_busy: false,
            pod_filter,
            open_pod: None,
            detail: None,
            log_filter,
            minutes,
            groups: Vec::new(),
            mode: LogMode::Insights,
            logs: None,
            logs_busy: false,
            trace: None,
            aws: None,
            aws_busy: false,
            incidents: None,
            incidents_busy: false,
            dash_name,
            last_dashboard: None,
            panels: HashMap::new(),
            error: None,
            last_shown: None,
            last_pods: None,
            _subs: subs,
            _poll: poll,
        };
        page.load_config(false, cx);
        page
    }

    /// The view shown now.
    pub fn view(&self) -> DevopsView {
        self.view
    }

    /// Shows `view`, or the last one for `None`, and fetches what it needs. Called by the shell
    /// for `Route::Devops`, so the sidebar, palette and `app.navigate` all land here.
    pub fn set_view(&mut self, view: Option<DevopsView>, cx: &mut Context<Self>) {
        let Some(view) = view else {
            return;
        };
        self.view_chosen = true;
        if self.view != view {
            self.view = view;
            if self.cfg.view != Some(view) {
                self.cfg.view = Some(view);
                self.remember(serde_json::json!({ "view": view }), cx);
            }
            self.fetch(cx);
        }
        cx.notify();
    }

    fn go(&mut self, view: DevopsView, cx: &mut Context<Self>) {
        cx.emit(DevopsEvent::Go(Route::Devops(Some(view))));
    }

    /// Saves a `devops.*` setting the page remembers, such as the environment picked.
    fn remember(&self, devops: serde_json::Value, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        let patch = serde_json::json!({ "devops": devops });
        cx.background_spawn(async move {
            let _ = engine.call(Command::ConfigPatch { patch }).await;
        })
        .detach();
    }

    /// The target every view but PagerDuty reads: `integration`, or `integration/US` when the
    /// environment has regions. `None` when none is set up.
    fn env(&self) -> Option<String> {
        self.cfg.current_target()
    }

    pub fn set_env(&mut self, name: String, cx: &mut Context<Self>) {
        if self.cfg.current_env().map(|e| e.name.as_str()) == Some(name.as_str()) {
            return;
        }
        self.cfg.environment = Some(name.clone());
        self.remember(serde_json::json!({ "environment": name }), cx);
        self.refetch(cx);
    }

    pub fn set_region(&mut self, name: String, cx: &mut Context<Self>) {
        if self.cfg.current_region().map(|r| r.name.as_str()) == Some(name.as_str()) {
            return;
        }
        self.cfg.region = Some(name.clone());
        self.remember(serde_json::json!({ "region": name }), cx);
        self.refetch(cx);
    }

    /// The environment switcher for the top bar, shared by every view: one chip per environment,
    /// then one per region when the picked environment has them.
    pub fn switcher(page: &Entity<Self>, cx: &App) -> AnyElement {
        let this = page.read(cx);
        let theme = cx.theme();
        if this.cfg.environments.is_empty() {
            return muted("No environments yet. Add them in Settings → DevOps.", theme)
                .into_any_element();
        }
        let env = this.cfg.current_env().map(|e| e.name.clone());
        let mut bar = h_flex().gap_1();
        for (i, e) in this.cfg.environments.iter().enumerate() {
            let (name, page) = (e.name.clone(), page.clone());
            bar = bar.child(
                Button::new(SharedString::from(format!("devops-env-{i}")))
                    .label(e.name.clone())
                    .small()
                    .selected(env.as_deref() == Some(e.name.as_str()))
                    .on_click(move |_, _, cx| page.update(cx, |p, cx| p.set_env(name.clone(), cx))),
            );
        }
        let regions = this
            .cfg
            .current_env()
            .map(|e| e.regions.clone())
            .unwrap_or_default();
        if !regions.is_empty() {
            let picked = this.cfg.current_region().map(|r| r.name.clone());
            bar = bar.child(div().w(px(1.0)).h(px(16.0)).mx_1().bg(theme.border));
            for (i, r) in regions.into_iter().enumerate() {
                let page = page.clone();
                let on = picked.as_deref() == Some(r.name.as_str());
                let label = if r.region.is_empty() {
                    r.name.clone()
                } else {
                    format!("{} · {}", r.name, r.region)
                };
                bar = bar.child(
                    Button::new(SharedString::from(format!("devops-region-{i}")))
                        .label(label)
                        .small()
                        .selected(on)
                        .on_click(move |_, _, cx| {
                            page.update(cx, |p, cx| p.set_region(r.name.clone(), cx))
                        }),
                );
            }
        }
        bar.into_any_element()
    }

    /// The AWS profile to sign in to, when something on screen failed for want of an SSO session.
    fn sso_needed(&self) -> Option<String> {
        let mut texts: Vec<&str> = self.error.iter().map(String::as_str).collect();
        if let Some(p) = &self.pods {
            texts.extend(p.errors.iter().map(String::as_str));
        }
        match &self.logs {
            Some(Ok(l)) => texts.extend(l.errors.iter().map(String::as_str)),
            Some(Err(e)) => texts.push(e),
            None => {}
        }
        match &self.aws {
            Some(Ok(a)) => texts.extend(a.error.as_deref()),
            Some(Err(e)) => texts.push(e),
            None => {}
        }
        let fallback = self.cfg.current_env().map(|e| e.aws.profile.as_str());
        sso_profile(&texts, fallback)
    }

    /// Ctrl+Shift+L or `space w s`: sign in to the profile that failed, else the environment's.
    fn sign_in(&mut self, cx: &mut Context<Self>) {
        let profile = self.sso_needed().or_else(|| {
            self.cfg
                .current_env()
                .map(|e| e.aws.profile.clone())
                .filter(|p| !p.is_empty())
        });
        match profile {
            Some(profile) => cx.emit(DevopsEvent::SignIn {
                profile,
                dir: self.cfg.sign_in_dir.clone(),
            }),
            None => {
                self.error = Some(
                    "This environment has no AWS profile. Set one in Settings → DevOps.".into(),
                );
                cx.notify();
            }
        }
    }

    /// After a sign-in: everything is fetched again.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.refetch(cx);
    }

    /// Drops what the old environment or region showed and fetches the view again.
    fn refetch(&mut self, cx: &mut Context<Self>) {
        self.pods = None;
        self.open_pod = None;
        self.detail = None;
        self.groups.clear();
        self.logs = None;
        self.trace = None;
        self.aws = None;
        self.panels.clear();
        self.fetch(cx);
        cx.notify();
    }

    /// Runs the calls the current view needs, and only those. Logs wait for Search.
    fn fetch(&mut self, cx: &mut Context<Self>) {
        if !self.loaded {
            return;
        }
        match self.view {
            DevopsView::Kubernetes => self.refresh_pods(cx),
            DevopsView::Aws => self.load_aws(cx),
            DevopsView::Pagerduty => self.load_incidents(cx),
            DevopsView::Dashboards => {
                let ix = self
                    .last_dashboard
                    .filter(|i| *i < self.cfg.dashboards.len())
                    .or((!self.cfg.dashboards.is_empty()).then_some(0));
                if let Some(ix) = ix {
                    self.last_dashboard = Some(ix);
                    self.load_panels(ix, cx);
                }
            }
            DevopsView::Logs => {}
        }
    }

    /// Reads `devops.*`; with `fetch`, the view then loads its data.
    fn load_config(&mut self, fetch: bool, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::ConfigGet).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(Reply::Config(v)) = got {
                    this.cfg = devops_of(&v);
                    this.loaded = true;
                    if !this.view_chosen {
                        this.view = this.cfg.view.unwrap_or_default();
                    }
                }
                if fetch {
                    this.fetch(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_aws(&mut self, cx: &mut Context<Self>) {
        let Some(env) = self.env() else {
            return;
        };
        if self.aws_busy {
            return;
        }
        self.aws_busy = true;
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::DevopsAws { env: env.clone() }).await;
            let _ = this.update(cx, |this, cx| {
                this.aws_busy = false;
                if this.env().as_deref() != Some(env.as_str()) {
                    this.load_aws(cx);
                    return;
                }
                this.aws = Some(match got {
                    Ok(Reply::Aws(s)) => Ok(*s),
                    Ok(other) => Err(format!("Unexpected reply: {other:?}")),
                    Err(e) => Err(e.message),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn load_incidents(&mut self, cx: &mut Context<Self>) {
        if self.incidents_busy {
            return;
        }
        self.incidents_busy = true;
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::IncidentList).await;
            let _ = this.update(cx, |this, cx| {
                this.incidents_busy = false;
                this.incidents = Some(match got {
                    Ok(Reply::Incidents(list)) => Ok(list),
                    Ok(other) => Err(format!("Unexpected reply: {other:?}")),
                    Err(e) => Err(e.message),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Acknowledge or resolve, through the window-only `incident.set_status`.
    fn set_incident(&mut self, id: String, status: IncidentStatus, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::IncidentSetStatus { id, status }).await;
            let _ = this.update(cx, |this, cx| {
                match got {
                    Ok(_) => this.load_incidents(cx),
                    Err(e) => this.error = Some(e.message),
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
        let filter = env_pods(self.env().as_deref(), &PodFilter::default());
        let asked = filter.env.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::DevopsPods { filter }).await;
            let _ = this.update(cx, |this, cx| {
                this.pods_busy = false;
                // The environment changed while this was out.
                if this.env() != asked {
                    this.refresh_pods(cx);
                    return;
                }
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
            sources: self.env().into_iter().collect(),
            groups: self.groups.clone(),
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
        if self.view != DevopsView::Logs {
            self.go(DevopsView::Logs, cx);
        }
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

    fn new_dashboard(&mut self, cx: &mut Context<Self>) {
        let name = new_dashboard_name(&self.cfg.dashboards);
        self.cfg.dashboards.push(pabrica_config::Dashboard {
            name,
            panels: Vec::new(),
        });
        self.save_dashboards(cx);
        self.show_dashboard(self.cfg.dashboards.len() - 1, cx);
    }

    fn show_dashboard(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.cfg.dashboards.len() {
            return;
        }
        self.last_dashboard = Some(ix);
        self.load_panels(ix, cx);
    }

    fn rename_dashboard(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.last_dashboard else {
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
            self.save_dashboards(cx);
            self.fetch(cx);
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

    /// Runs every panel of dashboard `ix` against the environment picked.
    fn load_panels(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.panels.clear();
        let Some(d) = self.cfg.dashboards.get(ix) else {
            return;
        };
        let env = self.env();
        for (p, panel) in d.panels.iter().enumerate() {
            self.panels.insert((ix, p), PanelData::Loading);
            let cmd = panel_command(panel, env.as_deref());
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

    fn toggle_group(&mut self, name: &str, cx: &mut Context<Self>) {
        match self.groups.iter().position(|s| s == name) {
            Some(i) => {
                self.groups.remove(i);
            }
            None => self.groups.push(name.to_owned()),
        }
        cx.notify();
    }

    /// The Dashboards view: a tab per dashboard, then the one picked.
    fn render_dashboards(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut tabs = h_flex().px_3().pt_2().gap_1();
        for (i, d) in self.cfg.dashboards.iter().enumerate() {
            tabs = tabs.child(
                Button::new(SharedString::from(format!("devops-dash-{i}")))
                    .label(d.name.clone())
                    .small()
                    .selected(self.last_dashboard == Some(i))
                    .on_click(cx.listener(move |this, _, _, cx| this.show_dashboard(i, cx))),
            );
        }
        tabs = tabs.child(
            Button::new("devops-new-dash")
                .label("New dashboard")
                .small()
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| this.new_dashboard(cx))),
        );
        let body = match self.last_dashboard {
            Some(ix) if ix < self.cfg.dashboards.len() => {
                let name = self.cfg.dashboards[ix].name.clone();
                if self.dash_name.read(cx).value().as_ref() != name.as_str()
                    && !self.dash_name.read(cx).focus_handle(cx).is_focused(window)
                {
                    self.dash_name
                        .update(cx, |s, cx| s.set_value(name, window, cx));
                }
                self.render_dashboard(ix, cx)
            }
            _ => div()
                .px_3()
                .py_2()
                .child(muted(
                    "No dashboards yet. Press New dashboard, or Save to a dashboard on Logs or Kubernetes.",
                    cx.theme(),
                ))
                .into_any_element(),
        };
        v_flex()
            .size_full()
            .child(tabs)
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    /// The AWS view: the environment's profile, whether its sign-in works, and its log groups.
    fn render_aws(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let toolbar = h_flex().px_3().py_2().gap_2().child(
            Button::new("devops-aws-refresh")
                .label(if self.aws_busy {
                    "Checking..."
                } else {
                    "Check again"
                })
                .small()
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| this.load_aws(cx))),
        );
        let mut body = v_flex().px_3().gap_2();
        match &self.aws {
            None if self.env().is_none() => {}
            None => body = body.child(muted("Checking the sign-in...", &theme)),
            Some(Err(e)) => {
                body = body.child(div().text_sm().text_color(theme.danger).child(e.clone()))
            }
            Some(Ok(s)) => {
                let or = |v: &str, blank: &str| {
                    if v.is_empty() {
                        blank.to_owned()
                    } else {
                        v.to_owned()
                    }
                };
                body = body
                    .child(kv("Profile", or(&s.profile, "default"), &theme))
                    .child(kv("Region", or(&s.region, "the profile's region"), &theme));
                body = match &s.error {
                    None => body.child(
                        div()
                            .text_sm()
                            .text_color(theme.success)
                            .child("Signed in: a read worked just now."),
                    ),
                    Some(e) => {
                        body.child(div().text_sm().text_color(theme.danger).child(e.clone()))
                    }
                };
                body = body.child(section_title("Log groups", &theme));
                if s.groups.is_empty() {
                    body = body.child(muted("This environment has no log groups.", &theme));
                }
                let now = chrono::Utc::now();
                for g in &s.groups {
                    let last = match (&g.error, g.last_event) {
                        (Some(e), _) => e.clone(),
                        (None, Some(t)) => format!("last event {} ago", age(Some(t), now)),
                        (None, None) if s.signed_in => "no events".into(),
                        (None, None) => String::new(),
                    };
                    body = body.child(
                        h_flex()
                            .gap_3()
                            .text_sm()
                            .child(div().w(px(360.0)).truncate().child(g.name.clone()))
                            .child(
                                div()
                                    .flex_1()
                                    .when(g.error.is_some(), |d| d.text_color(theme.danger))
                                    .when(g.error.is_none(), |d| {
                                        d.text_color(theme.muted_foreground)
                                    })
                                    .child(last),
                            ),
                    );
                }
            }
        }
        v_flex()
            .size_full()
            .child(toolbar)
            .child(body)
            .into_any_element()
    }

    /// The PagerDuty view: open incidents with Acknowledge and Resolve, and a link to each row.
    fn render_pagerduty(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let toolbar = h_flex().px_3().py_2().gap_2().child(
            Button::new("devops-pd-refresh")
                .label(if self.incidents_busy {
                    "Loading..."
                } else {
                    "Refresh"
                })
                .small()
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| this.load_incidents(cx))),
        );
        let mut body = v_flex().px_3().gap_1();
        match &self.incidents {
            None => body = body.child(muted("Loading incidents...", &theme)),
            Some(Err(e)) => {
                body = body.child(div().text_sm().text_color(theme.danger).child(e.clone()))
            }
            Some(Ok(list)) if list.is_empty() => {
                body = body.child(muted(
                    "No open incidents. PagerDuty is set up in Settings → PagerDuty.",
                    &theme,
                ))
            }
            Some(Ok(list)) => {
                let now = chrono::Utc::now();
                for (i, inc) in list.iter().enumerate() {
                    body = body.child(self.incident_row(i, inc, now, &theme, cx));
                }
            }
        }
        v_flex()
            .size_full()
            .child(toolbar)
            .child(
                div()
                    .id("devops-pd-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .into_any_element()
    }

    fn incident_row(
        &self,
        i: usize,
        inc: &Incident,
        now: chrono::DateTime<chrono::Utc>,
        theme: &gpui_component::Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let status = inc.status;
        let high = inc.urgency == pabrica_core::IncidentUrgency::High;
        let mut row = h_flex()
            .gap_3()
            .px_2()
            .py_1()
            .rounded_md()
            .text_sm()
            .child(
                div()
                    .w(px(100.0))
                    .flex_none()
                    .when(status == IncidentStatus::Triggered, |d| {
                        d.text_color(theme.danger)
                    })
                    .child(status.label()),
            )
            .child(
                div()
                    .w(px(50.0))
                    .flex_none()
                    .when(high, |d| d.text_color(theme.danger))
                    .child(inc.urgency.label()),
            )
            .child(
                div()
                    .w(px(160.0))
                    .flex_none()
                    .truncate()
                    .child(inc.service.name.clone()),
            )
            .child(div().flex_1().min_w_0().truncate().child(inc.row_title()))
            .child(
                div()
                    .w(px(40.0))
                    .flex_none()
                    .text_color(theme.muted_foreground)
                    .child(age(Some(inc.created_at), now)),
            );
        let id = inc.id.clone();
        if status == IncidentStatus::Triggered {
            let id = id.clone();
            row = row.child(
                Button::new(SharedString::from(format!("devops-pd-ack-{i}")))
                    .label("Acknowledge")
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_incident(id.clone(), IncidentStatus::Acknowledged, cx)
                    })),
            );
        }
        if status != IncidentStatus::Resolved {
            row = row.child(
                Button::new(SharedString::from(format!("devops-pd-resolve-{i}")))
                    .label("Resolve")
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_incident(id.clone(), IncidentStatus::Resolved, cx)
                    })),
            );
        }
        if let Some(r) = inc.row.clone() {
            row = row.child(
                Button::new(SharedString::from(format!("devops-pd-row-{i}")))
                    .label("Open row")
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(DevopsEvent::Go(Route::Entity(EntityRef::Row(r.clone()))))
                    })),
            );
        }
        row.into_any_element()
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
        let mut chips = h_flex().gap_1().flex_wrap();
        let groups = self
            .cfg
            .current_env()
            .map(|e| e.log_groups.clone())
            .unwrap_or_default();
        for (i, name) in groups.iter().enumerate() {
            let name = name.clone();
            let on = self.groups.contains(&name);
            chips = chips.child(
                Button::new(SharedString::from(format!("devops-group-{i}")))
                    .label(name.clone())
                    .small()
                    .when(on, |b| b.primary())
                    .when(!on, |b| b.ghost())
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_group(&name, cx))),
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
        if groups.is_empty() {
            let text = match self.env() {
                Some(env) => format!("{env} has no log groups yet. Add them in Settings → DevOps."),
                None => "No environments yet. Add them in Settings → DevOps.".to_owned(),
            };
            body = body.child(div().px_3().child(muted(&text, &theme)));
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
                "Pick log groups and a time range, then Search. With none picked, it searches them all.",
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
                "No panels yet. On Kubernetes or Logs, set a filter and press Save to this dashboard.",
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

fn kv(key: &str, value: String, theme: &gpui_component::Theme) -> gpui::Div {
    h_flex()
        .gap_3()
        .text_sm()
        .child(
            div()
                .w(px(80.0))
                .text_color(theme.muted_foreground)
                .child(key.to_owned()),
        )
        .child(value)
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stale = self.last_shown.is_none_or(|t| {
            t.elapsed() > Duration::from_secs(u64::from(self.cfg.refresh_secs).max(30) + 2)
        });
        self.last_shown = Some(Instant::now());
        if stale {
            // Back on the page after a while: reread the environments, then fetch the view.
            self.load_config(true, cx);
        }
        let theme = cx.theme().clone();
        let body = match self.view {
            DevopsView::Dashboards => self.render_dashboards(window, cx),
            DevopsView::Logs => self.render_logs(cx),
            DevopsView::Aws => self.render_aws(cx),
            DevopsView::Kubernetes => self.render_pods(cx),
            DevopsView::Pagerduty => self.render_pagerduty(cx),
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
        let sso = self.sso_needed().map(|profile| {
            let dir = self.cfg.sign_in_dir.clone();
            h_flex()
                .px_3()
                .py_2()
                .gap_2()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .child(format!("AWS sign-in needed for profile {profile}.")),
                )
                .child(
                    Button::new("devops-sso")
                        .label("Sign in")
                        .child(crate::keymap::key_hint(SIGN_IN_KEYS))
                        .small()
                        .primary()
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(DevopsEvent::SignIn {
                                profile: profile.clone(),
                                dir: dir.clone(),
                            })
                        })),
                )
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
            .on_action(
                cx.listener(|this, _: &ShowDashboards, _, cx| this.go(DevopsView::Dashboards, cx)),
            )
            .on_action(cx.listener(|this, _: &ShowLogs, _, cx| this.go(DevopsView::Logs, cx)))
            .on_action(cx.listener(|this, _: &ShowAws, _, cx| this.go(DevopsView::Aws, cx)))
            .on_action(
                cx.listener(|this, _: &ShowKubernetes, _, cx| this.go(DevopsView::Kubernetes, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ShowPagerduty, _, cx| this.go(DevopsView::Pagerduty, cx)),
            )
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &SignIn, _, cx| this.sign_in(cx)))
            .children(sso)
            .child(div().flex_1().min_h_0().child(body))
            .children(footer)
    }
}

/// The profile in an `aws sso login --profile X` hint, or `fallback` when a text only says the SSO
/// session is gone. `None` when nothing failed for that reason.
fn sso_profile(texts: &[&str], fallback: Option<&str>) -> Option<String> {
    let hit = texts.iter().find(|t| {
        let l = t.to_lowercase();
        l.contains("aws sso login")
            || (l.contains("sso") && (l.contains("expired") || l.contains("token")))
    })?;
    if let Some(i) = hit.find("--profile ") {
        let p: String = hit[i + "--profile ".len()..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c))
            .collect();
        if !p.is_empty() {
            return Some(p);
        }
    }
    fallback.filter(|p| !p.is_empty()).map(str::to_owned)
}

#[cfg(test)]
mod sso_tests {
    use super::sso_profile;

    #[test]
    fn the_profile_comes_from_the_hint_else_the_environment() {
        let hint =
            "AWS: token expired. Sign in with `aws sso login --profile staging`, then retry.";
        assert_eq!(sso_profile(&[hint], Some("x")).as_deref(), Some("staging"));
        let kube =
            "iau: Error when retrieving token from sso: Token has expired and refresh failed";
        assert_eq!(
            sso_profile(&["ok", kube], Some("integration")).as_deref(),
            Some("integration")
        );
        assert_eq!(
            sso_profile(&["connection refused"], Some("integration")),
            None
        );
        assert_eq!(sso_profile(&[kube], Some("")), None);
        // Only profile-name characters are taken, so nothing else can reach the command line.
        let evil = "aws sso login --profile a;rm -rf /";
        assert_eq!(sso_profile(&[evil], None).as_deref(), Some("a"));
    }
}

#[cfg(test)]
mod local_terminal_tests {
    use pabrica_core::{Command, PtySize, TerminalTarget};

    #[test]
    fn only_a_local_shell_is_window_only() {
        let size = PtySize { rows: 1, cols: 1 };
        let open = |target| Command::TerminalOpen { target, size };
        assert!(open(TerminalTarget::Local { cwd: None }).ui_only());
        assert!(
            !open(TerminalTarget::Shell {
                row: pabrica_core::RowId("r".into())
            })
            .ui_only()
        );
    }
}
