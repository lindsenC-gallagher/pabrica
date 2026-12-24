//! The PagerDuty keys. Others are on call, so a key acts only on the incident it was drawn on.

use std::collections::{HashMap, HashSet};

use gpui::{Bounds, Context, IntoElement, Pixels, ScrollHandle, Styled as _, Window};
use gpui_component::WindowExt as _;
use pabrica_core::{Command, DevopsView, Incident, IncidentStatus};

use super::{DevopsPage, incident_step_allowed};
use crate::reading_cursor::{Move, bring_into_view};

/// The incident the keys act on, by id: its place changes each time the list loads.
#[derive(Default)]
pub(super) struct Cursor {
    pub id: Option<String>,
    pub scroll: ScrollHandle,
    /// Where the last draw put each incident, and the status it showed.
    at: HashMap<String, (IncidentStatus, Bounds<Pixels>)>,
    /// The next draw of this one scrolls to it.
    go: Option<String>,
    /// Those PagerDuty did not answer for yet.
    sending: HashSet<String>,
    /// The list was asked for while it loaded, so that one is out of date.
    pub again: bool,
}

impl Cursor {
    /// Each draw starts here: what it does not draw is not on screen.
    pub fn forget_drawn(&mut self) {
        self.at.clear();
    }
}

/// Goes in the row of `inc`, which must be `relative()`.
pub(super) fn drawn(inc: &Incident, cx: &Context<DevopsPage>) -> impl IntoElement + use<> {
    let (id, status) = (inc.id.clone(), inc.status);
    let page = cx.entity().downgrade();
    gpui::canvas(
        move |b, _, cx| {
            let _ = page.update(cx, |page, cx| {
                let pd = &mut page.pd;
                if pd.go.as_ref() == Some(&id) {
                    pd.go = None;
                    if !bring_into_view(&pd.scroll, b) {
                        // This frame still has the old place.
                        let me = cx.entity();
                        cx.defer(move |cx| me.update(cx, |_, cx| cx.notify()));
                    }
                }
                pd.at.insert(id, (status, b));
            });
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

impl DevopsPage {
    pub(super) fn incident(&self, id: &str) -> Option<&Incident> {
        let Some(Ok(list)) = &self.incidents else {
            return None;
        };
        list.iter().find(|i| i.id == id)
    }

    /// The reading cursor's keys, on this list.
    pub(super) fn move_incident(&mut self, m: Move, cx: &mut Context<Self>) {
        let by = match m {
            Move::Lines(n) => n as isize,
            Move::HalfPages(n) => n as isize * 5,
            Move::Top => -10_000,
            Move::Bottom => 10_000,
            Move::To(_) => return,
        };
        if m == Move::Bottom && self.pd.id.is_none() {
            // From nothing, the first step only selects the first.
            self.step_incident(1, cx);
        }
        self.step_incident(by, cx);
    }

    /// With no incident selected, either way selects the first.
    /// `Alt+Down` and `Alt+Up`: the incidents, or the cells of the open runbook.
    pub(super) fn step_item(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        match self.view == DevopsView::Pagerduty && self.books.open.is_some() {
            true => self.step_cell(by, window, cx),
            false => self.step_incident(by, cx),
        }
    }

    pub(super) fn step_incident(&mut self, by: isize, cx: &mut Context<Self>) {
        let list = match &self.incidents {
            Some(Ok(l)) if self.view == DevopsView::Pagerduty && self.books.open.is_none() => l,
            _ => return,
        };
        let at = list.iter().position(|i| Some(&i.id) == self.pd.id.as_ref());
        let to = at.map_or(0, |i| i.saturating_add_signed(by).min(list.len() - 1));
        self.pd.id = list.get(to).map(|i| i.id.clone());
        self.pd.go = self.pd.id.clone();
        cx.notify();
    }

    /// Acknowledge or ask to resolve the selected incident, when that step is open to it. One that
    /// is not in view, or that changed since it was drawn, is only shown.
    pub(super) fn key_incident(
        &mut self,
        to: IncidentStatus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.view != DevopsView::Pagerduty || !matches!(self.incidents, Some(Ok(_))) {
            return;
        }
        if self.books.open.is_some() {
            self.error = Some("Go back to the incidents first, with Esc.".into());
            return cx.notify();
        }
        let picked = self.pd.id.clone();
        let Some(inc) = picked.and_then(|id| self.incident(&id)) else {
            self.error = Some("Select an incident first, with Alt+Down.".into());
            return cx.notify();
        };
        let (id, status) = (inc.id.clone(), inc.status);
        if !incident_step_allowed(status, to) {
            return;
        }
        let at = self.pd.at.remove(&id);
        if !at.is_some_and(|(s, b)| s == status && bring_into_view(&self.pd.scroll, b)) {
            self.pd.go = Some(id);
            self.error = Some("Here is the incident. Press again to go on.".into());
            return cx.notify();
        }
        self.error = None;
        match to {
            IncidentStatus::Resolved => self.ask_resolve(id, window, cx),
            _ => self.set_incident(id, to, cx),
        }
    }

    pub(super) fn ask_resolve(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inc) = self.incident(&id) else {
            return;
        };
        let title = format!("Resolve {}?", inc.numbered_title());
        let about = format!(
            "{}, {}. PagerDuty closes it for everyone on call.",
            inc.service.name,
            inc.status.label()
        );
        let me = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (me, id) = (me.clone(), id.clone());
            let alert = alert.title(title.clone()).description(about.clone());
            crate::ask::one_act(alert, "Resolve", 'r', "Cancel", move |_, cx| {
                let _ = me.update(cx, |this, cx| {
                    // The list may have loaded again while the question was open.
                    if this.incident(&id).is_some() {
                        this.set_incident(id.clone(), IncidentStatus::Resolved, cx);
                    } else {
                        this.error = Some("It is no longer in this list. Nothing was sent.".into());
                        cx.notify();
                    }
                });
            })
        });
    }

    /// Through the window-only `incident.set_status`.
    pub(super) fn set_incident(
        &mut self,
        id: String,
        status: IncidentStatus,
        cx: &mut Context<Self>,
    ) {
        if !self.pd.sending.insert(id.clone()) {
            return;
        }
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let c = Command::IncidentSetStatus {
                id: id.clone(),
                status,
            };
            let got = engine.call(c).await;
            let _ = this.update(cx, |this, cx| {
                this.pd.sending.remove(&id);
                match got {
                    Ok(_) => {
                        this.error = None;
                        if status == IncidentStatus::Resolved && this.pd.id.as_ref() == Some(&id) {
                            this.pd.id = None;
                        }
                    }
                    Err(e) => this.error = Some(e.message),
                }
                // After an error too: PagerDuty may have done it.
                this.load_incidents(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
#[path = "incidents_tests.rs"]
mod tests;
