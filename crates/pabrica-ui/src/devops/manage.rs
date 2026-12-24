//! Dashboard files and the manage panel the gear opens on the Dashboards view: rename, reorder,
//! delete, new, and a form for a Prometheus dashboard's panels, range and refresh.

use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, Sizable, WindowExt as _, h_flex, v_flex};
use pabrica_config::{MetricsDashboard, MetricsPanel, PanelKind, Paths};

use super::DevopsPage;
use crate::tab_scroll::tab_row;

/// Which list a dashboard is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DashKind {
    Logs,
    Prometheus,
}

/// The manage panel while open.
pub struct Manage {
    /// One title box per dashboard: the log ones, then the Prometheus ones, as the tabs show.
    rows: Vec<(DashKind, PathBuf, Entity<InputState>)>,
    editor: Option<Editor>,
    note: Option<String>,
    _subs: Vec<Subscription>,
}

/// The form for one Prometheus dashboard file.
struct Editor {
    path: PathBuf,
    environment: Option<String>,
    title: Entity<InputState>,
    range: Entity<InputState>,
    refresh: Entity<InputState>,
    panels: Vec<PanelForm>,
    error: Option<String>,
    /// [`Editor::typed`] as it opened.
    start: Vec<String>,
}

impl Editor {
    fn new(
        path: PathBuf,
        d: &MetricsDashboard,
        window: &mut Window,
        cx: &mut Context<DevopsPage>,
    ) -> Self {
        let mut e = Self {
            path,
            environment: d.environment.clone(),
            title: input(&d.title, "Title", window, cx),
            range: input(&d.range, "1h", window, cx),
            refresh: input(&d.refresh_secs.to_string(), "0", window, cx),
            panels: d.panels.iter().map(|p| panel_form(p, window, cx)).collect(),
            error: None,
            start: Vec::new(),
        };
        e.start = e.typed(cx);
        e
    }

    /// Everything the form says, box by box.
    fn typed(&self, cx: &App) -> Vec<String> {
        let text = |b: &Entity<InputState>| b.read(cx).value().to_string();
        let mut all = vec![text(&self.title), text(&self.range), text(&self.refresh)];
        for p in &self.panels {
            all.push(format!("{:?}", p.kind));
            all.extend([&p.title, &p.query, &p.unit, &p.width].map(text));
        }
        all
    }
}

struct PanelForm {
    kind: PanelKind,
    title: Entity<InputState>,
    query: Entity<InputState>,
    unit: Entity<InputState>,
    usage: [Option<String>; 2],
    width: Entity<InputState>,
}

/// One panel as typed in the form.
pub struct PanelText {
    pub kind: PanelKind,
    pub title: String,
    pub query: String,
    pub unit: String,
    /// Not in the form, only kept.
    pub usage: [Option<String>; 2],
    pub width: String,
}

/// The dashboard the form describes; checked again when saved.
pub fn dashboard_of_form(
    title: &str,
    environment: Option<String>,
    range: &str,
    refresh: &str,
    panels: Vec<PanelText>,
) -> Result<MetricsDashboard, String> {
    let refresh_secs = match refresh.trim() {
        "" => 0,
        r => r
            .parse()
            .map_err(|_| format!("refresh \"{r}\" is not a number of seconds"))?,
    };
    let panels = panels
        .into_iter()
        .enumerate()
        .map(|(i, p)| {
            let width =
                p.width.trim().parse().map_err(|_| {
                    format!("panel {}: width \"{}\" is not 1 to 12", i + 1, p.width)
                })?;
            let unit = p.unit.trim();
            let [usage, usage_unit] = p.usage;
            Ok(MetricsPanel {
                title: p.title.trim().to_owned(),
                kind: p.kind,
                query: p.query.trim().to_owned(),
                unit: (!unit.is_empty()).then(|| unit.to_owned()),
                usage,
                usage_unit,
                width,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(MetricsDashboard {
        title: title.trim().to_owned(),
        environment,
        range: match range.trim() {
            "" => "1h".to_owned(),
            r => r.to_owned(),
        },
        refresh_secs,
        panels,
    })
}

/// The new order of file names after moving `name` one place up or down among `names`.
pub fn moved(names: &[String], name: &str, up: bool) -> Vec<String> {
    let mut v = names.to_vec();
    if let Some(i) = v.iter().position(|n| n == name) {
        let j = if up { i.checked_sub(1) } else { Some(i + 1) };
        if let Some(j) = j.filter(|j| *j < v.len()) {
            v.swap(i, j);
        }
    }
    v
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

fn dir() -> PathBuf {
    Paths::from_system().dashboards_dir()
}

fn input(
    text: &str,
    hint: &str,
    window: &mut Window,
    cx: &mut Context<DevopsPage>,
) -> Entity<InputState> {
    let (text, hint) = (text.to_owned(), hint.to_owned());
    let b = cx.new(|cx| {
        let mut s = InputState::new(window, cx).placeholder(hint);
        s.set_value(text, window, cx);
        s
    });
    // So what is unsaved is counted again.
    cx.subscribe(&b, |_, _, ev: &InputEvent, cx| {
        if let InputEvent::Change = ev {
            cx.notify();
        }
    })
    .detach();
    b
}

impl DevopsPage {
    /// The open form, when it has edits.
    fn edited(&self, cx: &App) -> Option<&Editor> {
        let e = self.manage.as_ref()?.editor.as_ref()?;
        (e.typed(cx) != e.start).then_some(e)
    }

    /// The title boxes with a new title in them.
    fn retitled(&self, cx: &App) -> Vec<(DashKind, PathBuf, String)> {
        let rows = self.manage.iter().flat_map(|m| &m.rows);
        rows.filter_map(|(kind, path, b)| {
            let now = b.read(cx).value().trim().to_owned();
            let old = match kind {
                DashKind::Logs => {
                    let ix = self.log_paths.iter().position(|p| p == path)?;
                    &self.cfg.dashboards.get(ix)?.name
                }
                DashKind::Prometheus => {
                    let (_, d) = self.metric_files.iter().find(|(p, _)| p == path)?;
                    &d.as_ref().ok()?.title
                }
            };
            (!now.is_empty() && now != *old).then(|| (*kind, path.clone(), now))
        })
        .collect()
    }

    pub(super) fn unsaved(&self, cx: &App) -> Vec<String> {
        let form = self.edited(cx);
        let form = form.map(|e| format!("the dashboard {}", file_name(&e.path)));
        let titles = self.name_typed || !self.retitled(cx).is_empty();
        let titles = titles.then(|| "a dashboard title".to_owned());
        form.into_iter().chain(titles).collect()
    }

    pub(super) fn lost(&self, cx: &App) -> Vec<crate::recovery::Lost> {
        let form = self.edited(cx).into_iter();
        form.map(|e| crate::recovery::Lost {
            kind: crate::recovery::BOX.into(),
            name: format!("the dashboard {}", file_name(&e.path)),
            text: e.typed(cx).join("\n"),
            base: None,
        })
        .collect()
    }

    pub(super) fn save_unsaved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.name_typed {
            self.rename_dashboard(cx);
        }
        for (kind, path, title) in self.retitled(cx) {
            self.rename_file(kind, &path, &title, cx);
        }
        if self.edited(cx).is_some() {
            self.save_editor(window, cx);
        }
    }

    /// After the config is read: the old `devops.dashboards` list moves to files once, then the
    /// log dashboards come from their files.
    pub(super) fn adopt_log_dashboards(&mut self, cx: &mut Context<Self>) {
        let old = std::mem::take(&mut self.cfg.dashboards);
        if !old.is_empty() && !self.log_migrated {
            self.log_migrated = true;
            match pabrica_config::migrate_log_dashboards(&old, &dir()) {
                Ok(_) => self.remember(serde_json::json!({ "dashboards": [] }), cx),
                Err(e) => {
                    self.error = Some(format!("Could not move the log dashboards to files: {e}"))
                }
            }
        }
        self.reload_log_files();
    }

    /// Reads the log dashboard files again, in the saved tab order.
    pub(super) fn reload_log_files(&mut self) {
        let mut files = pabrica_config::load_log_dashboards(&dir());
        pabrica_config::sort_by_order(&mut files, &self.cfg.dashboard_order);
        let (paths, dashboards): (Vec<_>, Vec<_>) = files
            .into_iter()
            .filter_map(|(p, d)| d.ok().map(|d| (p, d)))
            .unzip();
        self.log_paths = paths;
        self.cfg.dashboards = dashboards;
        if self
            .last_dashboard
            .is_some_and(|i| i >= self.cfg.dashboards.len())
        {
            self.last_dashboard = None;
        }
    }

    /// Writes log dashboard `ix` to its file; a new one gets a file named after it.
    /// False when that failed.
    pub(super) fn save_log(&mut self, ix: usize, cx: &mut Context<Self>) -> bool {
        let Some(d) = self.cfg.dashboards.get(ix) else {
            return false;
        };
        if ix >= self.log_paths.len() {
            self.log_paths
                .push(pabrica_config::new_dashboard_path(&dir(), &d.name));
        }
        let Some(path) = self.log_paths.get(ix) else {
            return false;
        };
        let saved = pabrica_config::save_log_dashboard(path, d);
        let ok = saved.is_ok();
        if let Err(e) = saved {
            self.error = Some(format!("Could not save the dashboard: {e}"));
        }
        cx.notify();
        ok
    }

    /// Gives log dashboard `ix` a new name. When that is not saved it has its old one again, so
    /// the typed one still counts as unsaved.
    pub(super) fn save_name(&mut self, ix: usize, name: String, cx: &mut Context<Self>) -> bool {
        let old = std::mem::replace(&mut self.cfg.dashboards[ix].name, name);
        let ok = self.save_log(ix, cx);
        if !ok {
            self.cfg.dashboards[ix].name = old;
        }
        ok
    }

    /// Moves log dashboard `ix`'s file to the backups folder. False when there is none.
    pub(super) fn delete_log(&mut self, ix: usize, cx: &mut Context<Self>) -> bool {
        if ix >= self.cfg.dashboards.len() {
            return false;
        }
        if let Some(path) = self.log_paths.get(ix).cloned() {
            if let Err(e) = backup(&path, cx) {
                self.error = Some(e);
                cx.notify();
                return false;
            }
            self.log_paths.remove(ix);
        }
        self.cfg.dashboards.remove(ix);
        true
    }

    /// The gear: opens the manage panel on Dashboards, or closes it.
    pub fn toggle_manage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.manage {
            Some(_) => self.close_manage(true, window, cx),
            None => self.open_manage(None, window, cx),
        }
        cx.notify();
    }

    pub(super) fn managing(&self) -> bool {
        self.view == pabrica_core::DevopsView::Dashboards && self.manage.is_some()
    }

    /// The form on a dashboard that has no file, with an edit.
    #[cfg(test)]
    pub(crate) fn edit_in_memory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let d = dashboard_of_form("API", None, "", "", Vec::new()).unwrap();
        let editor = Editor::new("api.yaml".into(), &d, window, cx);
        (editor.title).update(cx, |t, cx| t.set_value("Mine", window, cx));
        self.view = pabrica_core::DevopsView::Dashboards;
        self.manage = Some(Manage {
            rows: Vec::new(),
            editor: Some(editor),
            note: None,
            _subs: Vec::new(),
        });
        cx.notify();
    }

    /// The list with one log dashboard, saved in `path`.
    #[cfg(test)]
    pub(crate) fn list_in_memory(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::FocusHandle {
        let title = input("Mine", "Title", window, cx);
        let focus = gpui::Focusable::focus_handle(title.read(cx), cx);
        self.view = pabrica_core::DevopsView::Dashboards;
        self.cfg.dashboards = vec![pabrica_config::Dashboard {
            name: "Old".into(),
            ..Default::default()
        }];
        self.log_paths = vec![path.clone()];
        self.manage = Some(Manage {
            rows: vec![(DashKind::Logs, path, title)],
            editor: None,
            note: None,
            _subs: Vec::new(),
        });
        cx.notify();
        focus
    }

    /// The list, or a form, that is longer than a small window.
    #[cfg(test)]
    pub(super) fn long_manage(&mut self, form: bool, window: &mut Window, cx: &mut Context<Self>) {
        let panel = |i: usize| PanelText {
            kind: PanelKind::Timeseries,
            title: format!("Panel {i}"),
            query: "up".into(),
            unit: String::new(),
            usage: [None, None],
            width: "6".into(),
        };
        let panels = (0..20).map(panel).collect();
        let d = dashboard_of_form("API", None, "", "", panels).unwrap();
        let row = |i| {
            (
                DashKind::Logs,
                PathBuf::new(),
                input(&format!("{i}"), "", window, cx),
            )
        };
        self.manage = Some(Manage {
            rows: (0..30).map(row).collect(),
            editor: None,
            note: None,
            _subs: Vec::new(),
        });
        self.view = pabrica_core::DevopsView::Dashboards;
        if form && let Some(m) = &mut self.manage {
            m.editor = Some(Editor::new("api.yaml".into(), &d, window, cx));
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn editor_title(&self, cx: &App) -> gpui::FocusHandle {
        let editor = self.manage.as_ref().and_then(|m| m.editor.as_ref());
        gpui::Focusable::focus_handle(editor.unwrap().title.read(cx), cx)
    }

    pub(crate) fn editing(&self) -> bool {
        self.manage.as_ref().is_some_and(|m| m.editor.is_some())
    }

    /// Esc: out of the editor, else out of the manage panel.
    pub(super) fn leave_manage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_manage(false, window, cx);
    }

    /// Out of the editor, or of the whole panel when `all`. Asks first when the form has edits.
    fn close_manage(&mut self, all: bool, window: &mut Window, cx: &mut Context<Self>) {
        // A title is saved as its box loses the keys, and here the box goes first.
        for (kind, path, title) in self.retitled(cx) {
            self.rename_file(kind, &path, &title, cx);
        }
        if !self.retitled(cx).is_empty() {
            return cx.notify();
        }
        let Some(name) = self.edited(cx).map(|e| file_name(&e.path)) else {
            return self.drop_manage(all, cx);
        };
        if window.has_active_dialog(cx) {
            return;
        }
        let me = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let me = me.clone();
            let alert = alert
                .title("Drop your changes?")
                .description(format!("The changes to {name} are not saved."));
            crate::ask::one_act(alert, "Drop them", 'd', "Keep editing", move |_, cx| {
                let _ = me.update(cx, |p, cx| p.drop_manage(all, cx));
            })
        });
    }

    fn drop_manage(&mut self, all: bool, cx: &mut Context<Self>) {
        let editor = self.manage.as_mut().and_then(|m| m.editor.take());
        if all || editor.is_none() {
            self.manage = None;
        }
        cx.notify();
    }

    /// `Ctrl+N`: a panel in the editor, else a log dashboard.
    pub(super) fn add_in_manage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing() {
            self.add_panel(window, cx);
        } else {
            self.new_log(window, cx);
        }
    }

    fn open_manage(&mut self, note: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.reload_log_files();
        self.reload_metric_files();
        let mut rows = Vec::new();
        for (p, d) in self.log_paths.iter().zip(&self.cfg.dashboards) {
            rows.push((DashKind::Logs, p.clone(), d.name.clone()));
        }
        for (p, d) in &self.metric_files {
            let title = d
                .as_ref()
                .map_or_else(|_| file_name(p), |d| d.title.clone());
            rows.push((DashKind::Prometheus, p.clone(), title));
        }
        let mut subs = Vec::new();
        let rows = rows
            .into_iter()
            .map(|(kind, path, title)| {
                let box_ = input(&title, "Title", window, cx);
                let p = path.clone();
                subs.push(cx.subscribe_in(
                    &box_,
                    window,
                    move |this, b, ev: &InputEvent, _, cx| {
                        let blur = matches!(ev, InputEvent::Blur) && !crate::unsaved::asking(cx);
                        if blur || matches!(ev, InputEvent::PressEnter { .. }) {
                            let t = b.read(cx).value().trim().to_owned();
                            this.rename_file(kind, &p, &t, cx);
                        }
                    },
                ));
                (kind, path, box_)
            })
            .collect();
        self.manage = Some(Manage {
            rows,
            editor: None,
            note,
            _subs: subs,
        });
    }

    /// Opens the manage panel again so it shows the files as they are now.
    fn refresh_manage(
        &mut self,
        note: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_manage(note, window, cx);
        self.metrics_data.clear();
        self.panels.clear();
        cx.notify();
    }

    fn rename_file(&mut self, kind: DashKind, path: &Path, title: &str, cx: &mut Context<Self>) {
        if title.is_empty() {
            return;
        }
        match kind {
            DashKind::Logs => {
                let Some(ix) = self.log_paths.iter().position(|p| p == path) else {
                    return;
                };
                if self.cfg.dashboards[ix].name == title {
                    return;
                }
                self.save_name(ix, title.to_owned(), cx);
            }
            DashKind::Prometheus => {
                let Some((_, Ok(d))) = self.metric_files.iter().find(|(p, _)| p == path) else {
                    return;
                };
                if d.title == title {
                    return;
                }
                let mut d = d.clone();
                d.title = title.to_owned();
                if let Err(e) = pabrica_config::save_dashboard(path, &d) {
                    return self.manage_note(e, cx);
                }
                self.reload_metric_files();
            }
        }
        cx.notify();
    }

    fn manage_note(&mut self, note: String, cx: &mut Context<Self>) {
        if let Some(m) = &mut self.manage {
            m.note = Some(note);
        }
        cx.notify();
    }

    /// Up or down among dashboards of its kind; the order is kept in `devops.dashboard_order`.
    fn move_file(
        &mut self,
        kind: DashKind,
        path: &Path,
        up: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let logs: Vec<String> = self.log_paths.iter().map(|p| file_name(p)).collect();
        let proms: Vec<String> = self
            .metric_files
            .iter()
            .map(|(p, _)| file_name(p))
            .collect();
        let name = file_name(path);
        let (logs, proms) = match kind {
            DashKind::Logs => (moved(&logs, &name, up), proms),
            DashKind::Prometheus => (logs, moved(&proms, &name, up)),
        };
        let order: Vec<String> = logs.into_iter().chain(proms).collect();
        self.remember(serde_json::json!({ "dashboard_order": order }), cx);
        self.cfg.dashboard_order = order;
        self.last_dashboard = None;
        self.metrics_pick = None;
        self.refresh_manage(None, window, cx);
    }

    fn confirm_delete(
        &mut self,
        kind: DashKind,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let me = cx.entity().downgrade();
        let name = file_name(&path);
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (me, path) = (me.clone(), path.clone());
            let alert = alert
                .title(format!("Delete the dashboard {name}?"))
                .description("The file moves to the backups folder, so it can be put back.");
            crate::ask::one_act(alert, "Delete", 'd', "Keep", move |window, cx| {
                let _ = me.update(cx, |this, cx| this.delete_file(kind, &path, window, cx));
            })
        });
    }

    fn delete_file(
        &mut self,
        kind: DashKind,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let done = match kind {
            DashKind::Logs => match self.log_paths.iter().position(|p| p == path) {
                Some(ix) => self
                    .delete_log(ix, cx)
                    .then_some(())
                    .ok_or_else(|| format!("Could not delete {}", path.display())),
                None => Err(format!("{} is gone already", path.display())),
            },
            DashKind::Prometheus => backup(path, cx).map(|_| ()),
        };
        let note = match done {
            Ok(()) => format!(
                "Deleted {}. It is in {}.",
                file_name(path),
                Paths::from_system()
                    .data_dir
                    .join("backups")
                    .join("deleted-dashboards")
                    .display()
            ),
            Err(e) => e,
        };
        self.last_dashboard = None;
        self.metrics_pick = None;
        self.refresh_manage(Some(note), window, cx);
    }

    pub(super) fn new_prometheus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = "New dashboard";
        let path = pabrica_config::new_dashboard_path(&dir(), title);
        let d = MetricsDashboard {
            title: title.into(),
            environment: None,
            range: "1h".into(),
            refresh_secs: 0,
            panels: vec![MetricsPanel {
                title: "Targets up".into(),
                kind: PanelKind::Timeseries,
                query: "up".into(),
                unit: None,
                usage: None,
                usage_unit: None,
                width: 6,
            }],
        };
        if let Err(e) = pabrica_config::save_dashboard(&path, &d) {
            return self.manage_note(e, cx);
        }
        self.refresh_manage(None, window, cx);
        self.edit_file(&path, window, cx);
    }

    fn new_log(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_dashboard(cx);
        self.refresh_manage(None, window, cx);
    }

    fn edit_file(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, Ok(d))) = self.metric_files.iter().find(|(p, _)| p == path).cloned() else {
            return;
        };
        let editor = Editor::new(path.to_owned(), &d, window, cx);
        if let Some(m) = &mut self.manage {
            m.editor = Some(editor);
        }
        cx.notify();
    }

    fn add_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let p = MetricsPanel {
            title: "New panel".into(),
            kind: PanelKind::Timeseries,
            query: "up".into(),
            unit: None,
            usage: None,
            usage_unit: None,
            width: 6,
        };
        let form = panel_form(&p, window, cx);
        self.with_editor(cx, |e| e.panels.push(form));
    }

    pub(super) fn save_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.manage.as_ref().and_then(|m| m.editor.as_ref()) else {
            return;
        };
        let text = |s: &Entity<InputState>| s.read(cx).value().to_string();
        let panels = e
            .panels
            .iter()
            .map(|p| PanelText {
                kind: p.kind,
                title: text(&p.title),
                query: text(&p.query),
                unit: text(&p.unit),
                usage: p.usage.clone(),
                width: text(&p.width),
            })
            .collect();
        let path = e.path.clone();
        let got = dashboard_of_form(
            &text(&e.title),
            e.environment.clone(),
            &text(&e.range),
            &text(&e.refresh),
            panels,
        )
        .and_then(|d| pabrica_config::save_dashboard(&path, &d));
        match got {
            Ok(()) => self.refresh_manage(Some(format!("Saved {}.", file_name(&path))), window, cx),
            Err(err) => {
                if let Some(e) = self.manage.as_mut().and_then(|m| m.editor.as_mut()) {
                    e.error = Some(err);
                }
                cx.notify();
            }
        }
    }

    fn with_editor(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Editor)) {
        if let Some(e) = self.manage.as_mut().and_then(|m| m.editor.as_mut()) {
            f(e);
        }
        cx.notify();
    }

    /// The manage panel, in place of the dashboard.
    pub(super) fn render_manage(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let scroll = self.body_scroll();
        let Some(m) = &self.manage else {
            return div().into_any_element();
        };
        let theme = cx.theme().clone();
        if let Some(e) = &m.editor {
            return self.render_editor(e, &scroll, cx);
        }
        let mut list = v_flex().gap_1();
        for (kind, rows) in [
            (DashKind::Logs, "Log dashboards"),
            (DashKind::Prometheus, "Prometheus dashboards"),
        ] {
            list = list.child(
                div()
                    .pt_2()
                    .text_sm()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(rows),
            );
            let mine: Vec<_> = m.rows.iter().filter(|r| r.0 == kind).collect();
            if mine.is_empty() {
                list = list.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("None yet."),
                );
            }
            for (i, (_, path, title)) in mine.into_iter().enumerate() {
                let id = |what: &str| SharedString::from(format!("manage-{what}-{kind:?}-{i}"));
                let (p1, p2, p3, p4) = (path.clone(), path.clone(), path.clone(), path.clone());
                let broken = self
                    .metric_files
                    .iter()
                    .find(|(p, _)| p == path)
                    .and_then(|(_, d)| d.as_ref().err().cloned());
                let mut row =
                    h_flex()
                        .gap_2()
                        .child(div().w(px(280.)).child(Input::new(title).small()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(if broken.is_some() {
                                    theme.danger
                                } else {
                                    theme.muted_foreground
                                })
                                .child(broken.unwrap_or_else(|| file_name(path))),
                        )
                        .child(Button::new(id("up")).label("Up").small().ghost().on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.move_file(kind, &p1, true, window, cx)
                            }),
                        ))
                        .child(
                            Button::new(id("down"))
                                .label("Down")
                                .small()
                                .ghost()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.move_file(kind, &p2, false, window, cx)
                                })),
                        );
                if kind == DashKind::Prometheus {
                    row = row.child(
                        Button::new(id("edit"))
                            .label("Edit")
                            .small()
                            .outline()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.edit_file(&p3, window, cx)
                            })),
                    );
                }
                row = row.child(
                    Button::new(id("delete"))
                        .label("Delete")
                        .small()
                        .danger()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.confirm_delete(kind, p4.clone(), window, cx)
                        })),
                );
                list = list.child(tab_row(id("row"), row, &scroll, &self.focus));
            }
        }
        v_flex()
            .id("devops-manage")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .px_3()
            .py_2()
            .gap_2()
            .child(tab_row(
                "manage-row-top",
                h_flex()
                    .gap_2()
                    // The buttons go under the text in a narrow window.
                    .flex_wrap()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Each dashboard is a YAML file. A title saves on Enter or when you leave its box."),
                    )
                    .child(
                        Button::new("manage-new-prom")
                            .label("New Prometheus dashboard")
                            .child(crate::keymap::key_hint("Alt+Y"))
                            .small()
                            .outline()
                            .on_click(cx.listener(|this, _, window, cx| this.new_prometheus(window, cx))),
                    )
                    .child(
                        Button::new("manage-new-log")
                            .label("New log dashboard")
                            .child(crate::keymap::key_hint("Ctrl+N"))
                            .small()
                            .outline()
                            .on_click(cx.listener(|this, _, window, cx| this.new_log(window, cx))),
                    )
                    .child(
                        Button::new("manage-folder")
                            .label("Open folder")
                            .child(crate::keymap::key_hint("Ctrl+Shift+O"))
                            .small()
                            .ghost()
                            .on_click(|_, _, cx| open_folder(cx)),
                    )
                    .child(
                        Button::new("manage-close")
                            .label("Done")
                            .child(crate::keymap::key_hint("Ctrl+E"))
                            .small()
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| this.toggle_manage(window, cx))),
                    ),
                &scroll,
                &self.focus,
            ))
            .children(m.note.clone().map(|n| div().text_sm().child(n)))
            .child(list)
            .into_any_element()
    }

    fn render_editor(
        &self,
        e: &Editor,
        scroll: &gpui::ScrollHandle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let label = |t: &str| {
            div()
                .w(px(90.))
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(t.to_owned())
        };
        let mut panels = v_flex().gap_2();
        let count = e.panels.len();
        for (i, p) in e.panels.iter().enumerate() {
            let id = |what: &str| SharedString::from(format!("editor-{what}-{i}"));
            let me = cx.entity().downgrade();
            let kind = p.kind;
            let card = v_flex()
                .gap_1()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().child(Input::new(&p.title).small()))
                        .child(
                            Button::new(id("kind"))
                                .label(format!("{kind:?}"))
                                .small()
                                .outline()
                                .dropdown_menu(move |mut menu, _, _| {
                                    for k in
                                        [PanelKind::Timeseries, PanelKind::Stat, PanelKind::Table]
                                    {
                                        let me = me.clone();
                                        menu = menu.item(
                                            PopupMenuItem::new(format!("{k:?}"))
                                                .checked(k == kind)
                                                .on_click(move |_, _, cx| {
                                                    let _ = me.update(cx, |this, cx| {
                                                        this.with_editor(cx, |e| {
                                                            e.panels[i].kind = k
                                                        })
                                                    });
                                                }),
                                        );
                                    }
                                    menu
                                }),
                        )
                        .child(div().w(px(110.)).child(Input::new(&p.unit).small()))
                        .child(div().w(px(60.)).child(Input::new(&p.width).small()))
                        .child(Button::new(id("up")).label("Up").small().ghost().on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.with_editor(cx, |e| {
                                    if i > 0 {
                                        e.panels.swap(i, i - 1)
                                    }
                                })
                            }),
                        ))
                        .child(
                            Button::new(id("down"))
                                .label("Down")
                                .small()
                                .ghost()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.with_editor(cx, |e| {
                                        if i + 1 < count {
                                            e.panels.swap(i, i + 1)
                                        }
                                    })
                                })),
                        )
                        .child(
                            Button::new(id("remove"))
                                .label("Remove")
                                .small()
                                .ghost()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.with_editor(cx, |e| {
                                        e.panels.remove(i);
                                    })
                                })),
                        ),
                )
                .child(Input::new(&p.query).small());
            panels = panels.child(tab_row(id("row"), card, scroll, &self.focus));
        }
        // Save and the error stay above the panels as they scroll.
        let fields = v_flex()
            .id("devops-editor")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(scroll)
            .gap_2()
            .child(tab_row(
                "editor-row-title",
                h_flex()
                    .gap_2()
                    .child(label("Title"))
                    .child(div().w(px(320.)).child(Input::new(&e.title).small())),
                scroll,
                &self.focus,
            ))
            .child(tab_row(
                "editor-row-range",
                h_flex()
                    .gap_2()
                    .child(label("Range"))
                    .child(div().w(px(100.)).child(Input::new(&e.range).small()))
                    .child(label("Refresh (s)"))
                    .child(div().w(px(100.)).child(Input::new(&e.refresh).small())),
                scroll,
                &self.focus,
            ))
            .child(panels)
            .child(tab_row(
                "editor-row-add",
                h_flex().child(
                    Button::new("editor-add")
                        .label("Add panel")
                        .child(crate::keymap::key_hint("Ctrl+N"))
                        .small()
                        .outline()
                        .on_click(cx.listener(|this, _, window, cx| this.add_panel(window, cx))),
                ),
                scroll,
                &self.focus,
            ));
        v_flex()
            .size_full()
            .px_3()
            .py_2()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{}: panels are title, type, unit, width (1 to 12) and the PromQL query. $environment becomes the environment's name.",
                                file_name(&e.path)
                            )),
                    )
                    .child(
                        Button::new("editor-save")
                            .label("Save")
                            .child(crate::keymap::key_hint("Ctrl+S"))
                            .small()
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| this.save_editor(window, cx))),
                    )
                    .child(
                        Button::new("editor-cancel")
                            .label("Cancel")
                            .child(crate::keymap::key_hint("Esc"))
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, window, cx| this.leave_manage(window, cx))),
                    ),
            )
            .children(
                e.error
                    .clone()
                    .map(|err| div().text_sm().text_color(theme.danger).child(err)),
            )
            .child(fields)
            .into_any_element()
    }
}

pub(super) fn open_folder(cx: &mut App) {
    let dir = dir();
    let _ = std::fs::create_dir_all(&dir);
    cx.open_with_system(&dir);
}

fn panel_form(p: &MetricsPanel, window: &mut Window, cx: &mut Context<DevopsPage>) -> PanelForm {
    PanelForm {
        kind: p.kind,
        title: input(&p.title, "Title", window, cx),
        query: input(&p.query, "PromQL query", window, cx),
        unit: input(p.unit.as_deref().unwrap_or_default(), "Unit", window, cx),
        usage: [p.usage.clone(), p.usage_unit.clone()],
        width: input(&p.width.to_string(), "6", window, cx),
    }
}

/// Moves a dashboard file to `<data>/backups/deleted-dashboards/`.
/// Moves a dashboard file to the backups folder, with an undo toast that moves it back.
fn backup(path: &Path, cx: &mut Context<DevopsPage>) -> Result<PathBuf, String> {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let to = pabrica_config::delete_dashboard(path, &Paths::from_system().data_dir, &stamp)
        .map_err(|e| format!("Could not delete {}: {e}", path.display()))?;
    let this = cx.entity().downgrade();
    crate::undo::push_file(
        format!(
            "Deleted dashboard {}",
            crate::undo::quoted(&file_name(path))
        ),
        to.clone(),
        path.to_owned(),
        move |cx| {
            let _ = this.update(cx, |p, cx| {
                p.reload_log_files();
                p.reload_metric_files();
                cx.notify();
            });
        },
        cx,
    );
    Ok(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panel(width: &str) -> PanelText {
        PanelText {
            kind: PanelKind::Stat,
            title: " Up ".into(),
            query: " up ".into(),
            unit: " ".into(),
            usage: Default::default(),
            width: width.into(),
        }
    }

    /// Nothing here saves: the dashboards folder is the user's.
    #[test]
    fn a_half_written_dashboard_counts_as_unsaved() {
        let mut app = gpui::TestAppContext::single();
        app.update(gpui_component::init);
        let engine = pabrica_core::fixtures::FakeEngine::start();
        let (page, cx) = app.add_window_view(|window, cx| DevopsPage::new(engine, window, cx));
        let names = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|_, cx| crate::unsaved::names(cx))
        };
        page.update_in(cx, |p, window, cx| {
            let d = dashboard_of_form("API", None, "", "", vec![panel("3")]).unwrap();
            let editor = Editor::new("api.yaml".into(), &d, window, cx);
            p.manage = Some(Manage {
                rows: Vec::new(),
                editor: Some(editor),
                note: None,
                _subs: Vec::new(),
            });
        });
        assert!(names(cx).is_empty());
        let boxes = |p: &DevopsPage| {
            let e = p.manage.as_ref().unwrap().editor.as_ref().unwrap();
            (e.refresh.clone(), e.panels[0].query.clone())
        };
        let (refresh, query) = page.read_with(cx, |p, _| boxes(p));
        cx.update(|window, cx| {
            query.update(cx, |q, cx| q.set_value("rate(x[5m])", window, cx));
            refresh.update(cx, |r, cx| r.set_value("soon", window, cx));
        });
        assert_eq!(names(cx), ["the dashboard api.yaml"]);
        let lost = page.read_with(cx, |p, cx| p.lost(cx));
        assert!(lost[0].text.contains("rate(x[5m])"));
        // A save that is refused keeps the form.
        page.update_in(cx, |p, window, cx| p.save_unsaved(window, cx));
        assert_eq!(names(cx), ["the dashboard api.yaml"]);
    }

    /// The file is a folder, so the save fails and nothing is written.
    #[test]
    fn a_dashboard_title_that_is_not_saved_still_counts() {
        let mut app = gpui::TestAppContext::single();
        app.update(gpui_component::init);
        let engine = pabrica_core::fixtures::FakeEngine::start();
        let (page, cx) = app.add_window_view(|window, cx| DevopsPage::new(engine, window, cx));
        cx.run_until_parked();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().to_path_buf();
        page.update_in(cx, |p, window, cx| {
            p.log_paths = vec![path.clone()];
            p.cfg.dashboards = vec![pabrica_config::Dashboard {
                name: "Old".into(),
                panels: Vec::new(),
            }];
            // In the manage panel.
            let title = input("New", "Title", window, cx);
            p.manage = Some(Manage {
                rows: vec![(DashKind::Logs, path, title)],
                editor: None,
                note: None,
                _subs: Vec::new(),
            });
            p.save_unsaved(window, cx);
            assert_eq!(p.unsaved(cx), ["a dashboard title"]);
            // On the dashboard itself.
            p.manage = None;
            p.last_dashboard = Some(0);
            p.dash_name
                .update(cx, |b, cx| b.set_value("New", window, cx));
            p.name_typed = true;
            p.save_unsaved(window, cx);
            assert_eq!(p.unsaved(cx), ["a dashboard title"]);
            assert_eq!(p.cfg.dashboards[0].name, "Old");
            assert!(p.error.is_some());
            p.view = pabrica_core::DevopsView::Dashboards;
            window.focus(&p.focus, cx);
            cx.notify();
        });
        // Drawing the page leaves my title in the box.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let typed = page.read_with(cx, |p, cx| p.dash_name.read(cx).value());
        assert_eq!(typed.as_ref(), "New");
    }

    #[test]
    fn the_form_becomes_a_dashboard_and_saves_back_to_yaml() {
        let d =
            dashboard_of_form(" API ", Some("staging".into()), "", "30", vec![panel("3")]).unwrap();
        assert_eq!(d.title, "API");
        assert_eq!(d.range, "1h");
        assert_eq!(d.refresh_secs, 30);
        assert_eq!(d.environment.as_deref(), Some("staging"));
        assert_eq!(
            (d.panels[0].title.as_str(), d.panels[0].query.as_str()),
            ("Up", "up")
        );
        assert_eq!((d.panels[0].unit.clone(), d.panels[0].width), (None, 3));
        let dir = std::env::temp_dir().join(format!("pabrica-manage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("api.yaml");
        pabrica_config::save_dashboard(&path, &d).unwrap();
        let back = pabrica_config::load_dashboards(&dir);
        assert_eq!(back[0].1.as_ref().unwrap(), &d);
        assert!(
            dashboard_of_form("t", None, "1h", "soon", vec![])
                .unwrap_err()
                .contains("refresh")
        );
        assert!(
            dashboard_of_form("t", None, "1h", "", vec![panel("wide")])
                .unwrap_err()
                .contains("width")
        );
        // Out of range widths are caught when the file is checked.
        let d = dashboard_of_form("t", None, "1h", "", vec![panel("13")]).unwrap();
        assert!(pabrica_config::save_dashboard(&path, &d).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn moving_swaps_with_the_neighbour_and_stops_at_the_ends() {
        let n: Vec<String> = ["a", "b", "c"].map(String::from).to_vec();
        assert_eq!(moved(&n, "b", true), ["b", "a", "c"]);
        assert_eq!(moved(&n, "b", false), ["a", "c", "b"]);
        assert_eq!(moved(&n, "a", true), n);
        assert_eq!(moved(&n, "c", false), n);
        assert_eq!(moved(&n, "x", true), n);
    }
}
