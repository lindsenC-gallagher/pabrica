//! The Kubernetes view's table: gpui-component's `DataTable` over pods, deployments, services,
//! ingresses, cron jobs and jobs, with sortable, resizable columns and expandable rows.

use std::collections::HashSet;

use gpui::{
    App, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::ActiveTheme;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::table::{Column, ColumnSort, TableDelegate, TableState};
use pabrica_config::KubeView;
use pabrica_core::{KubeKind, KubeResource, Pod};

use super::kube::*;
use super::{DevopsPage, copy};

pub struct KubeTable {
    pub kind: KubeKind,
    pub cols: Vec<Col>,
    pub items: Vec<KubeResource>,
    /// Every pod of the environment, for the pods under a service or deployment.
    pub pods: Vec<Pod>,
    pub lines: Vec<Line>,
    pub view: KubeView,
    pub filter: Filter,
    /// Column key and descending.
    pub sort: Option<(String, bool)>,
    pub expanded: HashSet<RowKey>,
    /// The pod whose pane is open.
    pub open: Option<RowKey>,
    pub loading: bool,
    pub page: WeakEntity<DevopsPage>,
}

/// What a table row shows.
pub enum RowRef<'a> {
    Item(&'a KubeResource),
    Pod(&'a Pod),
}

impl KubeTable {
    pub fn new(page: WeakEntity<DevopsPage>) -> Self {
        Self {
            kind: KubeKind::Pods,
            cols: columns(KubeKind::Pods),
            items: Vec::new(),
            pods: Vec::new(),
            lines: Vec::new(),
            view: KubeView::default(),
            filter: Filter::default(),
            sort: None,
            expanded: HashSet::new(),
            open: None,
            loading: false,
            page,
        }
    }

    pub fn rebuild(&mut self) {
        self.lines = build_lines(
            &self.items,
            &self.pods,
            &self.cols,
            &self.filter,
            &self.view,
            self.sort.as_ref().map(|(k, d)| (k.as_str(), *d)),
            &self.expanded,
            chrono::Utc::now(),
        );
    }

    pub fn row(&self, ix: usize) -> Option<RowRef<'_>> {
        match *self.lines.get(ix)? {
            Line::Item(i) => self.items.get(i).map(RowRef::Item),
            Line::Child { pod, .. } => self.pods.get(pod).map(RowRef::Pod),
        }
    }

    /// The pod a row opens: a pod row, or a pod under an expanded one.
    pub fn pod_key(&self, ix: usize) -> Option<RowKey> {
        match self.row(ix)? {
            RowRef::Item(r) if r.kind == KubeKind::Pods => Some(row_key(r)),
            RowRef::Item(_) => None,
            RowRef::Pod(p) => Some((p.context.clone(), p.namespace.clone(), p.name.clone())),
        }
    }

    /// What names a row, whether an item or a pod under one.
    pub fn key(&self, ix: usize) -> Option<RowKey> {
        Some(match self.row(ix)? {
            RowRef::Item(r) => row_key(r),
            RowRef::Pod(p) => (p.context.clone(), p.namespace.clone(), p.name.clone()),
        })
    }

    /// Whether a row has pods under it to show.
    pub fn expandable(&self, r: &KubeResource) -> bool {
        r.kind != KubeKind::Pods && !r.selector.is_empty()
    }

    fn star(&self, ix: usize, cx: &App) -> Option<gpui::AnyElement> {
        let RowRef::Item(r) = self.row(ix)? else {
            return None;
        };
        let star = star_of(&self.view, r);
        let on = star.is_some();
        let tip = match star {
            Some(f) => format!(
                "Starred as {} in {}. New pods that match stay starred.",
                star_pattern(f, r.kind),
                if f.namespace.is_empty() {
                    "every namespace"
                } else {
                    f.namespace.as_str()
                }
            ),
            None => format!("Star {}", fav_name(r)),
        };
        let (ns, name) = toggle_key(&self.view, r);
        let page = self.page.clone();
        Some(
            div()
                .id(SharedString::from(format!("kube-star-{ix}")))
                .w_full()
                .cursor_pointer()
                .text_color(if on {
                    cx.theme().warning
                } else {
                    cx.theme().muted_foreground
                })
                .child(if on { "★" } else { "☆" })
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let _ = page.update(cx, |p, cx| p.toggle_favourite(&ns, &name, cx));
                })
                .into_any_element(),
        )
    }
}

impl TableDelegate for KubeTable {
    fn columns_count(&self, _: &App) -> usize {
        self.cols.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.lines.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let Some(c) = self.cols.get(col_ix) else {
            return Column::new("", "");
        };
        let col = Column::new(c.key, c.name).width(px(c.width)).movable(false);
        let col = if c.key == STAR {
            col.resizable(false).min_width(px(24.0))
        } else {
            col
        };
        match &self.sort {
            Some((k, true)) if k == c.key => col.descending(),
            Some((k, false)) if k == c.key => col.ascending(),
            _ => col.sortable(),
        }
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        let key = self.cols.get(col_ix).map(|c| c.key.to_owned());
        self.sort = match (key, sort) {
            (Some(k), ColumnSort::Ascending) => Some((k, false)),
            (Some(k), ColumnSort::Descending) => Some((k, true)),
            _ => None,
        };
        self.rebuild();
        cx.notify();
    }

    fn render_tr(
        &mut self,
        row_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = cx.theme();
        let tr = div().id(("kube-row", row_ix));
        let (crashing, unhealthy, open) = match self.row(row_ix) {
            Some(RowRef::Item(r)) => (
                r.kind == KubeKind::Pods && r.unhealthy,
                r.unhealthy,
                self.open == Some(row_key(r)),
            ),
            Some(RowRef::Pod(p)) => (
                pod_crashing(p),
                false,
                self.open.as_ref()
                    == Some(&(p.context.clone(), p.namespace.clone(), p.name.clone())),
            ),
            None => return tr,
        };
        tr.when(open, |d| d.bg(theme.accent))
            .when(crashing, |d| {
                d.text_color(theme.danger)
                    .when(!open, |d| d.bg(theme.danger.opacity(0.08)))
            })
            .when(!crashing && unhealthy, |d| d.text_color(theme.warning))
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some(key) = self.cols.get(col_ix).map(|c| c.key) else {
            return div().into_any_element();
        };
        let now = chrono::Utc::now();
        if key == STAR {
            return self
                .star(row_ix, cx)
                .unwrap_or_else(|| div().into_any_element());
        }
        let text = match self.row(row_ix) {
            Some(RowRef::Item(r)) if key == "name" && self.expandable(r) => {
                let open = self.expanded.contains(&row_key(r));
                format!("{} {}", if open { "▾" } else { "▸" }, r.name)
            }
            Some(RowRef::Item(r)) => cell_text(r, key, now),
            Some(RowRef::Pod(p)) => child_cell(p, &self.cols, key, now),
            None => String::new(),
        };
        div().truncate().child(text).into_any_element()
    }

    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        let name = match self.row(row_ix) {
            Some(RowRef::Item(r)) => r.name.clone(),
            Some(RowRef::Pod(p)) => p.name.clone(),
            None => return menu,
        };
        let row = copy::row_text(
            (0..self.cols.len())
                .filter(|&i| self.cols[i].key != STAR)
                .map(|i| self.cell_text(row_ix, i, cx)),
        );
        let menu = menu
            .item(copy::copy_item("Copy name", name))
            .item(copy::copy_item("Copy row", row));
        let Some(RowRef::Item(r)) = self.row(row_ix) else {
            return menu;
        };
        let menu = menu.separator();
        let page = self.page.clone();
        let (ns, name) = toggle_key(&self.view, r);
        let starred = is_favourite(&self.view, r);
        let mut menu = menu;
        if starred && let Some(f) = star_of(&self.view, r) {
            let shown = star_pattern(f, r.kind);
            let (page, ns, old) = (page.clone(), ns.clone(), name.clone());
            menu = menu.item(PopupMenuItem::new("Edit star pattern…").on_click(
                move |_, window, cx| {
                    let _ = page.update(cx, |p, cx| p.edit_star(&ns, &old, &shown, window, cx));
                },
            ));
        }
        let mut menu = menu.item(
            PopupMenuItem::new(if starred {
                format!("Unstar {name}")
            } else {
                format!("Star {name}")
            })
            .on_click({
                let (page, ns, name) = (page.clone(), ns.clone(), name.clone());
                move |_, _, cx| {
                    let _ = page.update(cx, |p, cx| p.toggle_favourite(&ns, &name, cx));
                }
            }),
        );
        let now = chrono::Utc::now();
        for c in self
            .cols
            .iter()
            .filter(|c| c.key != STAR && c.key != "name")
        {
            let value = cell_text(r, c.key, now);
            if value.is_empty() || value.contains(' ') || c.key == "age" {
                continue;
            }
            let term = format!("{}:{value}", c.key);
            let page = page.clone();
            menu = menu.item(
                PopupMenuItem::new(format!("Only {} {value}", c.name.to_lowercase())).on_click(
                    move |_, window, cx| {
                        let _ = page.update(cx, |p, cx| p.add_filter(&term, window, cx));
                    },
                ),
            );
        }
        menu
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let text = if self.loading {
            "Loading..."
        } else if self.items.is_empty() {
            "Nothing here."
        } else if favourites_only(&self.view) {
            "None of your favourites match. Press All to see everything."
        } else {
            "Nothing matches the filter."
        };
        div()
            .p_3()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(text)
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize, _: &App) -> String {
        let (Some(key), now) = (self.cols.get(col_ix).map(|c| c.key), chrono::Utc::now()) else {
            return String::new();
        };
        match self.row(row_ix) {
            Some(RowRef::Item(r)) => cell_text(r, key, now),
            Some(RowRef::Pod(p)) => child_cell(p, &self.cols, key, now),
            None => String::new(),
        }
    }
}
