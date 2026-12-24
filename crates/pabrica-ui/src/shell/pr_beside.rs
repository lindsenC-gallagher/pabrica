//! Our PR pane beside a GitHub PR's web tab. It shows by itself on a PR until you close it, and
//! then stays closed on every PR until you open it again.

use gpui::{
    AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, Styled as _, Subscription, Window, div, px,
};
use gpui_component::ActiveTheme as _;
use pabrica_core::PrRef;

use crate::detail::{DetailEvent, DetailPane, DetailTarget};
use crate::panel;
use crate::webview::WebPane;

use super::{PAGE_MIN_W, Workspace, pr_from_url, side_panel};

/// The pane of one PR. Kept while a web tab is on that PR; text typed in it outlives it.
pub(super) struct PrBeside {
    pr: PrRef,
    pub(super) pane: Entity<DetailPane>,
    _sub: Subscription,
}

/// How the PR pane and an open chat or notifications panel share the right side of a web page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Share {
    /// Side by side, each this wide.
    Columns(f32),
    /// One above the other in one column, as there is no room for two.
    Stacked(f32),
}

pub(super) fn share(avail: f32, w: f32) -> Share {
    let each = (avail - PAGE_MIN_W) / 2.0;
    if each >= panel::DETAIL_MIN {
        Share::Columns(w.min(each))
    } else {
        Share::Stacked(super::beside_web(avail, w))
    }
}

/// The PR a web pane shows, on a host pabrica knows as a code host.
fn pr_of(pane: &Entity<WebPane>, cx: &gpui::App) -> Option<PrRef> {
    let url = pane.read(cx).url();
    pr_from_url(url).filter(|_| crate::webview::policy(cx).is_code_link(url))
}

impl Workspace {
    fn shown_pr(&self, cx: &gpui::App) -> Option<PrRef> {
        pr_of(&self.shown_web(cx)?, cx)
    }

    /// The pane to draw beside the page now.
    pub(super) fn pr_beside(&self, cx: &gpui::App) -> Option<Entity<DetailPane>> {
        if self.pr_pane_closed {
            return None;
        }
        let pr = self.shown_pr(cx)?;
        let p = self.pr_panes.iter().find(|p| p.pr == pr)?;
        Some(p.pane.clone())
    }

    /// The PRs that web tabs and pinned pages are on.
    fn web_prs(&self, cx: &gpui::App) -> Vec<PrRef> {
        let tabs = self.tabs.iter().filter_map(super::Tab::web);
        (tabs.chain(self.pinned.iter().map(|(p, _)| p)))
            .filter_map(|p| pr_of(p, cx))
            .collect()
    }

    /// Whether a page moved to or away from a PR since [`Self::sync_pr_panes`].
    pub(super) fn pr_panes_stale(&self, window: &Window, cx: &gpui::App) -> bool {
        let missing = !self.pr_pane_closed
            && self
                .shown_pr(cx)
                .is_some_and(|pr| self.pr_panes.iter().all(|p| p.pr != pr));
        let on = self.web_prs(cx);
        missing
            || self.hidden_pane_has_keys(window, cx)
            || self.pr_panes.iter().any(|p| !on.contains(&p.pr))
    }

    /// The page left the PR while its pane had the keys, so nothing on screen has them.
    fn hidden_pane_has_keys(&self, window: &Window, cx: &gpui::App) -> bool {
        let shown = self.pr_beside(cx).map(|p| p.entity_id());
        (self.pr_panes.iter()).any(|p| {
            Some(p.pane.entity_id()) != shown
                && p.pane.focus_handle(cx).contains_focused(window, cx)
        })
    }

    /// Drops the panes of PRs no page is on, and makes the shown PR's. Loading one only reads.
    pub(super) fn sync_pr_panes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on = self.web_prs(cx);
        let lost = self.hidden_pane_has_keys(window, cx);
        self.pr_panes.retain(|p| on.contains(&p.pr));
        if let Some(pr) = self.shown_pr(cx)
            && !self.pr_pane_closed
            && self.pr_panes.iter().all(|p| p.pr != pr)
        {
            let pane = cx.new(|cx| {
                let mut p = DetailPane::new(self.engine.clone(), DetailTarget::Pr(pr.clone()), cx);
                p.fill = true;
                p
            });
            let sub = cx.subscribe_in(&pane, window, |ws, _, ev: &DetailEvent, window, cx| {
                if ws.leads_elsewhere(ev, window, cx) {
                    return;
                }
                if *ev == DetailEvent::Close {
                    ws.show_pr_pane(false, window, cx);
                }
                ws.focus_page(window, cx);
            });
            self.pr_panes.push(PrBeside {
                pr,
                pane,
                _sub: sub,
            });
        }
        // Its pane went with the PR it was for; the keys go to the app, not nowhere.
        if lost {
            self.focus_page(window, cx);
        }
        cx.notify();
    }

    /// Opens or closes the pane, for this PR and the next ones.
    pub(super) fn show_pr_pane(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.pr_pane_closed = !on;
        if on {
            self.sync_pr_panes(window, cx);
            if let Some(p) = self.pr_beside(cx) {
                window.focus(&p.focus_handle(cx), cx);
            }
        } else {
            self.focus_page(window, cx);
        }
        cx.notify();
    }

    /// The button on a review thread in `page`: its place in the pane. The page can send this by
    /// itself, so the keys are left where they are, and what I type never lands in the pane.
    pub(super) fn show_thread(
        &mut self,
        page: &Entity<WebPane>,
        comment: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shown_web(cx).as_ref() != Some(page) || self.shown_pr(cx).is_none() {
            return;
        }
        self.pr_pane_closed = false;
        self.sync_pr_panes(window, cx);
        if let Some(p) = self.pr_beside(cx) {
            p.update(cx, |p, cx| p.show_thread(comment, cx));
        }
    }

    /// The key: opens the pane, or moves the keys into an open one, or closes the one with the keys.
    pub(super) fn toggle_pr_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown_pr(cx).is_none() {
            return cx.propagate();
        }
        let has_keys =
            (self.pr_beside(cx)).is_some_and(|p| p.focus_handle(cx).contains_focused(window, cx));
        self.show_pr_pane(!has_keys, window, cx);
    }

    /// The pane at the right of the page, with `below` under it when they share a column.
    pub(super) fn pr_column(
        &self,
        w: f32,
        pane: Entity<DetailPane>,
        below: Option<gpui::AnyElement>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let half = |name: &'static str| {
            div()
                .debug_selector(move || name.into())
                .flex_1()
                .min_h(px(0.0))
                .w_full()
        };
        let line = cx.theme().border;
        side_panel(w, cx)
            .p_0()
            .gap_0()
            .child(half("pr-pane").child(pane))
            .children(below.map(|el| {
                half("under-pr-pane")
                    .border_t_1()
                    .border_color(line)
                    .child(el)
            }))
    }
}
