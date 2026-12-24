//! The cloud side of the Logs page: pick an environment, browse and star its log groups, read a
//! time range through `devops.logs` (or S3 objects, in `s3.rs`), and open the lines as a tab.

use gpui::{
    AnyElement, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, Disableable, Selectable, Sizable, h_flex, v_flex};
use pabrica_config::DevopsConfig;
use pabrica_core::{
    Command, EngineHandle, LogGroupInfo, LogMode, LogQuery, LogResult, LogsView, Reply,
};
use pabrica_logs::view::bookmarks::RecentFetch;
use pabrica_logs::view::scratch;

use super::logic::{self, CloudForm};
use super::{FocusFind, LogsPage, StarRow, ToList, rows};
use crate::devops::time_range::{RANGE_PRESETS, Zone as RangeZone};
use crate::form_frame::named_box;
use crate::tab_scroll::{TabRow, tab_row};

/// Lines a read asks CloudWatch for, per environment.
const READ_LIMIT: u32 = 10_000;

/// Where the panel reads from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Source {
    #[default]
    CloudWatch,
    S3,
}

pub struct Cloud {
    engine: Option<EngineHandle>,
    pub form: CloudForm,
    pub cfg: DevopsConfig,
    groups: Option<Result<Vec<LogGroupInfo>, String>>,
    groups_busy: bool,
    pub source: Source,
    search: Entity<InputState>,
    /// Minutes, a duration or `<from> to <to>`, as the DevOps dashboards' picker reads them.
    range: Entity<InputState>,
    filter: Entity<InputState>,
    pub busy: bool,
    /// A `logs.set_view` came before the environments loaded: read once they have.
    pub read_when_loaded: bool,
    error: Option<String>,
    /// A read finished and waits to open as a tab.
    done: Option<Result<LogResult, String>>,
}

pub fn subscriptions(
    c: &Cloud,
    window: &mut Window,
    cx: &mut Context<LogsPage>,
) -> Vec<Subscription> {
    vec![
        cx.subscribe_in(
            &c.search,
            window,
            |this, _, ev: &InputEvent, w, cx| match ev {
                InputEvent::Change => {
                    this.cloud_rows.go(0);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.focus_list(w, cx),
                _ => {}
            },
        ),
        cx.subscribe(&c.filter, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.read_cloud(cx);
            }
        }),
        cx.subscribe(&c.range, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.read_cloud(cx);
            }
        }),
    ]
}

/// "env integration, last 5 min, filter "timeout"", for the status bar.
pub fn describe(v: &LogsView) -> String {
    let mut bits = Vec::new();
    if let Some(e) = &v.env {
        bits.push(format!("environment {e}"));
    }
    if let Some(g) = &v.groups {
        bits.push(format!("groups {}", g.join(", ")));
    }
    if let Some(m) = v.minutes {
        bits.push(format!("last {m} min"));
    }
    if let Some(f) = v.filter.as_ref().filter(|f| !f.is_empty()) {
        bits.push(format!("filter \"{f}\""));
    }
    if let Some(f) = v.find.as_ref().filter(|f| !f.is_empty()) {
        bits.push(format!("find \"{f}\""));
    }
    if let Some(t) = &v.trace {
        bits.push(format!("trace {t}"));
    }
    if bits.is_empty() {
        "no change".into()
    } else {
        bits.join(", ")
    }
}

/// Five rows of the log group or object list.
pub(super) const LIST_MIN_H: f32 = 130.0;

impl Cloud {
    pub fn new(window: &mut Window, cx: &mut Context<LogsPage>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("part of a name"));
        let range =
            cx.new(|cx| InputState::new(window, cx).placeholder("60, 45m, 3d or a date range"));
        range.update(cx, |s, cx| s.set_value("60", window, cx));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("empty reads all lines"));
        Self {
            engine: None,
            form: CloudForm::default(),
            cfg: DevopsConfig::default(),
            groups: None,
            groups_busy: false,
            source: Source::CloudWatch,
            search,
            range,
            filter,
            busy: false,
            read_when_loaded: false,
            error: None,
            done: None,
        }
    }

    #[cfg(test)]
    pub fn set_groups(&mut self, groups: Vec<LogGroupInfo>) {
        (self.groups, self.groups_busy) = (Some(Ok(groups)), false);
    }

    /// Reads the environments, then the picked one's log groups.
    pub fn load(&mut self, cx: &mut Context<LogsPage>) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::ConfigGet).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(Reply::Config(v)) = got {
                    this.cloud.cfg = crate::devops::devops_of(&v);
                    if this.cloud.form.env.is_none() {
                        this.cloud.form.env = this
                            .cloud
                            .cfg
                            .environments
                            .iter()
                            .find(|e| !e.aws.profile.is_empty() || !e.log_groups.is_empty())
                            .map(|e| e.name.clone());
                    }
                    this.cloud.load_groups(cx);
                    if std::mem::take(&mut this.cloud.read_when_loaded) {
                        this.read_cloud(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_groups(&mut self, cx: &mut Context<LogsPage>) {
        let (Some(engine), Some(env)) = (self.engine.clone(), self.form.env.clone()) else {
            return;
        };
        self.groups_busy = true;
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::DevopsLogGroups { env }).await;
            let _ = this.update(cx, |this, cx| {
                this.cloud.groups_busy = false;
                this.cloud.groups = Some(match got {
                    Ok(Reply::LogGroups(g)) => Ok(g),
                    Ok(other) => Err(format!("Unexpected reply: {other:?}")),
                    Err(e) => Err(e.message),
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub fn set_engine(&mut self, engine: EngineHandle) {
        self.engine = Some(engine);
    }

    /// The environments have been read from the config.
    pub fn loaded(&self) -> bool {
        !self.cfg.environments.is_empty()
    }

    pub fn apply_view(
        &mut self,
        v: &LogsView,
        zone: RangeZone,
        window: &mut Window,
        cx: &mut Context<LogsPage>,
    ) {
        let env_before = self.form.env.clone();
        self.form.apply(v);
        self.source = Source::CloudWatch;
        let f = &self.form;
        let (range, filter) = (logic::range_text(f.minutes, f.end, zone), f.filter.clone());
        self.range
            .update(cx, |s, cx| s.set_value(range, window, cx));
        self.filter
            .update(cx, |s, cx| s.set_value(filter, window, cx));
        if self.form.env != env_before || self.groups.is_none() {
            self.groups = None;
            self.load(cx);
        }
    }

    pub fn poll(&mut self, _: &mut Context<LogsPage>) -> bool {
        self.busy
    }

    fn starred(&self) -> Vec<String> {
        self.form
            .env
            .as_deref()
            .map(|e| self.cfg.starred_groups(e).to_vec())
            .unwrap_or_default()
    }

    fn env_groups(&self) -> Vec<String> {
        self.form
            .env
            .as_deref()
            .and_then(|e| self.cfg.env(e))
            .map(|e| e.log_groups.clone())
            .unwrap_or_default()
    }
}

impl LogsPage {
    /// Reads the form's range from CloudWatch through `devops.logs`.
    pub fn read_cloud(&mut self, cx: &mut Context<Self>) {
        let zone = self.range_zone();
        let c = &mut self.cloud;
        let now = chrono::Utc::now();
        match logic::read_range(&c.range.read(cx).value(), now.timestamp(), zone) {
            Ok((minutes, end)) => (c.form.minutes, c.form.end) = (minutes, end),
            Err(e) => {
                c.error = Some(e);
                return cx.notify();
            }
        }
        c.form.filter = c.filter.read(cx).value().trim().to_owned();
        let Some(env) = c.form.env.clone() else {
            c.error = Some("Pick an environment first.".into());
            return cx.notify();
        };
        let groups = logic::read_groups(&c.form.ticked, &c.starred(), &c.env_groups());
        if groups.is_empty() {
            c.error = Some(format!(
                "Tick or star a log group of {env} to read, or add log_groups to it in Settings → DevOps."
            ));
            return cx.notify();
        }
        let q = LogQuery {
            sources: vec![env.clone()],
            groups: groups.clone(),
            filter: c.form.filter.clone(),
            minutes: c.form.minutes,
            end: c.form.end,
            since: None,
            mode: c.form.mode,
            limit: READ_LIMIT,
        };
        c.busy = true;
        c.error = None;
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::DevopsLogsQuery(q)).await;
            let _ = this.update(cx, |this, cx| {
                this.cloud.busy = false;
                let got = match got {
                    Ok(Reply::Logs(r)) => Ok(*r),
                    Ok(other) => Err(format!("Unexpected reply: {other:?}")),
                    Err(e) => Err(e.message),
                };
                this.cloud.done = Some(got);
                this.open_cloud_read(env, groups, now, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn open_cloud_read(
        &mut self,
        env: String,
        groups: Vec<String>,
        read_at: pabrica_core::Timestamp,
        cx: &mut Context<Self>,
    ) {
        let Some(got) = self.cloud.done.take() else {
            return;
        };
        let result = match got {
            Ok(r) => r,
            Err(e) => {
                self.cloud.error = Some(e);
                return cx.notify();
            }
        };
        if !result.errors.is_empty() {
            self.cloud.error = Some(result.errors.join("\n"));
        }
        let text = logic::cloud_text(&result.lines);
        let path = match scratch::new_output_file("pabrica-cloudwatch")
            .and_then(|(p, mut f)| std::io::Write::write_all(&mut f, text.as_bytes()).map(|_| p))
        {
            Ok(p) => p,
            Err(e) => {
                self.cloud.error = Some(format!("Could not write the scratch file: {e}"));
                return cx.notify();
            }
        };
        let (profile, region) = self
            .cloud
            .cfg
            .env(&env)
            .map(|e| (e.aws.profile.clone(), e.aws.region.clone()))
            .unwrap_or_default();
        let end = self.cloud.form.end.unwrap_or(read_at);
        let start = end - chrono::Duration::minutes(i64::from(self.cloud.form.minutes));
        let link = logic::insights_url(
            &region,
            &groups,
            &logic::insights_query(&self.cloud.form.filter),
            start,
            end,
        );
        self.links.insert(path.clone(), link);
        let fetch = RecentFetch {
            group: if groups.len() == 1 {
                groups[0].clone()
            } else {
                format!("{} ({} groups)", env, groups.len())
            },
            profile,
            region,
            env: env.clone(),
            filter: self.cloud.form.filter.clone(),
            keys: Vec::new(),
        };
        for g in &groups {
            self.settings.read(RecentFetch {
                group: g.clone(),
                ..fetch.clone()
            });
        }
        let _ = self.settings.save(&self.dir);
        self.status = Some(format!(
            "Read {} lines from {} in {env}",
            result.lines.len(),
            if groups.len() == 1 {
                groups[0].clone()
            } else {
                format!("{} groups", groups.len())
            }
        ));
        if self.open_document(&path, None, Some(fetch), cx).is_none() {
            return;
        }
        if let Some(id) = self.cloud.form.trace.take() {
            self.trace(id, cx);
        }
        cx.notify();
    }

    fn toggle_star(&mut self, group: &str, cx: &mut Context<Self>) {
        let Some(env) = self.cloud.form.env.clone() else {
            return;
        };
        let base = env.split('/').next().unwrap_or(&env).to_owned();
        let stars = self.cloud.cfg.log_stars.entry(base.clone()).or_default();
        match stars.iter().position(|s| s == group) {
            Some(i) => {
                stars.remove(i);
            }
            None => stars.push(group.to_owned()),
        }
        let list = stars.clone();
        if let Some(Ok(groups)) = &mut self.cloud.groups {
            for g in groups.iter_mut() {
                g.starred = list.contains(&g.name);
            }
        }
        let engine = self.engine.clone();
        let patch = serde_json::json!({ "devops": { "log_stars": { base: list } } });
        cx.background_spawn(async move {
            let _ = engine.call(Command::ConfigPatch { patch }).await;
        })
        .detach();
        cx.notify();
    }

    /// Reads what the browser on the left has picked.
    pub(super) fn read(&mut self, cx: &mut Context<Self>) {
        match self.cloud.source {
            _ if !self.cloud_open => {}
            Source::S3 => self.read_s3(cx),
            Source::CloudWatch => self.read_cloud(cx),
        }
    }

    pub(super) fn pick_env(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let v = LogsView {
            env: Some(name),
            fill_only: true,
            ..LogsView::default()
        };
        let (zone, source) = (self.range_zone(), self.cloud.source);
        self.cloud.apply_view(&v, zone, window, cx);
        self.cloud.source = source;
        self.s3.reset();
        cx.notify();
    }

    /// `Alt+E`: the next environment that has logs.
    pub(super) fn next_env(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let all = self.cloud.cfg.environments.iter();
        let all = all.filter(|e| !e.aws.profile.is_empty() || !e.log_groups.is_empty());
        let names: Vec<String> = all.map(|e| e.name.clone()).collect();
        let at = names
            .iter()
            .position(|n| Some(n) == self.cloud.form.env.as_ref());
        let next = at.map_or(0, |i| (i + 1) % names.len());
        if let (true, Some(name)) = (self.cloud_open, names.get(next)) {
            self.pick_env(name.clone(), window, cx);
        }
    }

    pub(super) fn next_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cloud_open {
            self.cloud.source = match self.cloud.source {
                Source::CloudWatch => Source::S3,
                Source::S3 => Source::CloudWatch,
            };
            self.cloud_rows.go(0);
            self.focus_cloud(window, cx);
            cx.notify();
        }
    }

    /// A part of the panel, which scrolls when Tab gets to it.
    pub(super) fn cloud_row(&self, id: &'static str, el: gpui::Div) -> TabRow {
        tab_row(id, el, &self.cloud_scroll, &self.cloud_focus)
    }

    /// The list of this panel, with its keys.
    pub(super) fn cloud_list(
        &self,
        el: gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        rows::keys(el, |p| &mut p.cloud_rows, &self.cloud_rows, cx)
            .on_action(cx.listener(|this, _: &FocusFind, w, cx| this.focus_cloud(w, cx)))
            .on_action(cx.listener(|this, _: &StarRow, _, cx| this.star_row(cx)))
    }

    /// From a box of the panel to its list.
    pub(super) fn focus_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.cloud_rows.focus, cx);
        cx.notify();
    }

    /// `*`: the star of the group with the cursor, which goes along with it, or of the S3 place.
    fn star_row(&mut self, cx: &mut Context<Self>) {
        if self.cloud.source == Source::S3 {
            return self.toggle_place(cx);
        }
        let query = self.cloud.search.read(cx).value().to_string();
        let at = self.cloud_rows.at;
        let names = |this: &Self| match &this.cloud.groups {
            Some(Ok(all)) => (logic::shown_groups(all, &query).iter())
                .map(|g| g.name.clone())
                .collect(),
            _ => Vec::new(),
        };
        let Some(name) = names(self).get(at).cloned() else {
            return;
        };
        self.toggle_star(&name, cx);
        let to = names(self).iter().position(|n| *n == name);
        self.cloud_rows.go(to.unwrap_or(at));
    }

    /// Puts the keys in the panel's first box, so a typed letter never runs a page key.
    pub(super) fn focus_cloud(&self, window: &mut Window, cx: &mut Context<Self>) {
        let first = match self.cloud.source {
            Source::CloudWatch => &self.cloud.search,
            Source::S3 => &self.s3.place,
        };
        first.update(cx, |s, cx| s.focus(window, cx));
    }

    /// What the first box of CloudWatch and of S3 has in it.
    #[cfg(test)]
    pub(crate) fn first_boxes(&self, cx: &gpui::App) -> [String; 2] {
        [&self.cloud.search, &self.s3.place].map(|i| i.read(cx).value().to_string())
    }

    /// The view settings that single letters switch.
    #[cfg(test)]
    pub(crate) fn toggles(&self) -> [bool; 3] {
        let s = &self.settings;
        [s.wrap, s.expand_json, s.show_gap]
    }

    #[cfg(test)]
    pub(crate) fn cloud_mode(&self) -> LogMode {
        self.cloud.form.mode
    }

    pub(super) fn toggle_mode(&mut self, cx: &mut Context<Self>) {
        if self.cloud_open && self.cloud.source == Source::CloudWatch {
            let mode = &mut self.cloud.form.mode;
            *mode = match mode {
                LogMode::Insights => LogMode::Filter,
                LogMode::Filter => LogMode::Insights,
            };
            cx.notify();
        }
    }

    /// The panel on the left. In a short window it scrolls, and its list keeps five rows.
    pub(super) fn render_cloud(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = self.cloud_rows.draw(window);
        let theme = cx.theme().clone();
        let c = &self.cloud;
        let envs_shown = !c.cfg.environments.is_empty();
        let mut envs = h_flex().gap_1().flex_wrap();
        for (i, e) in c.cfg.environments.iter().enumerate() {
            let usable = !e.aws.profile.is_empty() || !e.log_groups.is_empty();
            let name = e.name.clone();
            envs = envs.child(
                Button::new(("logs-env", i))
                    .label(name.clone())
                    .small()
                    .ghost()
                    .disabled(!usable)
                    .selected(c.form.env.as_deref() == Some(name.as_str()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pick_env(name.clone(), window, cx)
                    })),
            );
        }
        if envs_shown {
            envs = envs.child(crate::keymap::key_hint("Alt+E"));
        }
        let source = c.source;
        let pick = |id: &'static str, label: &'static str, s: Source, cx: &mut Context<Self>| {
            Button::new(id)
                .label(label)
                .small()
                .ghost()
                .selected(source == s)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.cloud.source = s;
                    this.cloud_rows.go(0);
                    this.focus_cloud(window, cx);
                    cx.notify();
                }))
        };
        let head = h_flex()
            .gap_1()
            .child(pick("logs-src-cw", "CloudWatch", Source::CloudWatch, cx))
            .child(pick("logs-src-s3", "S3", Source::S3, cx))
            .child(crate::keymap::key_hint("Alt+N"));
        if source == Source::S3 {
            let body = self.render_s3(rows, cx);
            return v_flex()
                .id("logs-s3")
                .key_context("LogsCloud")
                .track_focus(&self.cloud_focus)
                .on_action(cx.listener(|this, _: &ToList, w, cx| this.focus_list(w, cx)))
                .debug_selector(|| "logs-panel".into())
                .overflow_y_scroll()
                .track_scroll(&self.cloud_scroll)
                .w(px(340.0))
                .flex_none()
                .h_full()
                .p_2()
                .gap_2()
                .border_r_1()
                .border_color(theme.border)
                .child(self.cloud_row("head", head))
                .child(self.cloud_row("envs", envs))
                .child(body)
                .into_any_element();
        }
        let c = &self.cloud;
        let query = c.search.read(cx).value().to_string();
        let starred = c.starred();
        let mut list = v_flex().gap_0p5();
        match &c.groups {
            None if c.groups_busy => list = list.child(muted("Reading log groups…", &theme)),
            None => {
                list = list.child(muted(
                    if c.cfg.environments.is_empty() {
                        "No DevOps environments yet. Add one in Settings → DevOps."
                    } else {
                        "Pick an environment."
                    },
                    &theme,
                ))
            }
            Some(Err(e)) => {
                list = list.child(
                    div()
                        .text_xs()
                        .text_color(theme.danger)
                        .whitespace_normal()
                        .child(e.clone()),
                )
            }
            Some(Ok(groups)) => {
                let shown = logic::shown_groups(groups, &query);
                if shown.is_empty() {
                    list = list.child(muted("No log group matches.", &theme));
                }
                for (i, g) in shown.into_iter().take(400).enumerate() {
                    let (name, name2) = (g.name.clone(), g.name.clone());
                    let ticked = c.form.ticked.contains(&g.name);
                    let default = c.form.ticked.is_empty() && starred.contains(&g.name);
                    let tick = move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                        let t = &mut this.cloud.form.ticked;
                        match t.iter().position(|x| *x == name) {
                            Some(i) => {
                                t.remove(i);
                            }
                            None => t.push(name.clone()),
                        }
                        cx.notify();
                    };
                    let row = h_flex().id(("logs-group", i));
                    list = list.child(
                        rows.row(row, false, std::rc::Rc::new(tick), cx)
                            .gap_1()
                            .px_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .when(ticked, |d| d.bg(theme.accent))
                            .child(
                                div()
                                    .id(("logs-star", i))
                                    .text_color(if g.starred {
                                        theme.warning
                                    } else {
                                        theme.muted_foreground
                                    })
                                    .child(if g.starred { "★" } else { "☆" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_star(&name2, cx)
                                    })),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .when(default, |d| d.text_color(theme.primary))
                                    .child(g.name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(logic::size_text(g.stored_bytes)),
                            ),
                    );
                }
            }
        }
        let reads = logic::read_groups(&c.form.ticked, &starred, &c.env_groups());
        let what = match (c.form.ticked.is_empty(), reads.len()) {
            (_, 0) => "Nothing to read: tick or star a group.".to_owned(),
            (true, n) => format!("Reads the {n} starred (or configured) groups."),
            (false, n) => format!("Reads the {n} ticked groups."),
        };
        let mode = c.form.mode;
        self.cloud_rows.drawn(rows);
        let c = &self.cloud;
        v_flex()
            .id("logs-cloudwatch")
            .key_context("LogsCloud")
            .track_focus(&self.cloud_focus)
            .on_action(cx.listener(|this, _: &ToList, w, cx| this.focus_list(w, cx)))
            .debug_selector(|| "logs-panel".into())
            .overflow_y_scroll()
            .track_scroll(&self.cloud_scroll)
            .w(px(340.0))
            .flex_none()
            .h_full()
            .p_2()
            .gap_2()
            .border_r_1()
            .border_color(theme.border)
            .child(self.cloud_row("head", head))
            .child(self.cloud_row("envs", envs))
            .child(self.cloud_row("groups", div().child(named_box("Groups", &c.search, cx))))
            .child(
                self.cloud_row(
                    "list",
                    v_flex().flex_1().min_h(px(LIST_MIN_H)).child(
                        self.cloud_list(div().id("logs-groups"), cx)
                            .debug_selector(|| "logs-list".into())
                            .flex_1()
                            .min_h(px(LIST_MIN_H))
                            .overflow_y_scroll()
                            .child(list),
                    ),
                ),
            )
            .child(muted(&what, &theme))
            .child(muted(
                "Down goes to the list · Enter or Space ticks · * stars",
                &theme,
            ))
            .child(self.cloud_row("filter", div().child(named_box("Filter", &c.filter, cx))))
            .child(
                self.cloud_row(
                    "row-1",
                    h_flex()
                        .gap_1()
                        .child(div().flex_1().child(named_box("Time", &c.range, cx)))
                        .child(presets_button("logs-range-presets", c.range.clone())),
                ),
            )
            .child(
                self.cloud_row(
                    "row-2",
                    h_flex()
                        .gap_1()
                        .flex_wrap()
                        .child(
                            Button::new("logs-mode-filter")
                                .label("Filter")
                                .small()
                                .ghost()
                                .selected(mode == LogMode::Filter)
                                .tooltip("FilterLogEvents: plain text match, no Insights cost")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cloud.form.mode = LogMode::Filter;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("logs-mode-insights")
                                .label("Insights")
                                .small()
                                .ghost()
                                .selected(mode == LogMode::Insights)
                                .tooltip("One Logs Insights query over the groups")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cloud.form.mode = LogMode::Insights;
                                    cx.notify();
                                })),
                        )
                        .child(crate::keymap::key_hint("Alt+M"))
                        .child(
                            Button::new("logs-read")
                                .label(if c.busy { "Reading…" } else { "Read" })
                                .child(crate::keymap::key_hint("Ctrl+Enter"))
                                .small()
                                .primary()
                                .on_click(cx.listener(|this, _, _, cx| this.read_cloud(cx))),
                        ),
                ),
            )
            .children(c.error.clone().map(|e| {
                div()
                    .text_xs()
                    .text_color(theme.danger)
                    .whitespace_normal()
                    .child(e)
            }))
            .into_any_element()
    }
}

/// Grafana's presets for a range box, as the DevOps dashboards offer them.
pub fn presets_button(id: &'static str, input: Entity<InputState>) -> impl IntoElement {
    Button::new(id)
        .icon(gpui_component::IconName::Calendar)
        .small()
        .ghost()
        .tooltip("Presets; or type 45m, 3d, or 2026-12-22 09:00 to 12:30")
        .dropdown_menu(move |mut menu, _, _| {
            for (label, secs) in RANGE_PRESETS {
                let input = input.clone();
                let text = crate::devops::time_range::short_duration(secs);
                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    input.update(cx, |s, cx| s.set_value(text.clone(), window, cx));
                }));
            }
            menu
        })
}

pub fn muted(text: &str, theme: &gpui_component::Theme) -> gpui::Div {
    div()
        .text_xs()
        .text_color(theme.muted_foreground)
        .whitespace_normal()
        .child(text.to_owned())
}
