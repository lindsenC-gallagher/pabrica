//! A key that decides something acts only on what is on screen, by its id. When it is not, the
//! first press goes there and does nothing else.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::{Bounds, Context, IntoElement, Pixels, Styled as _};

use super::DetailPane;
use crate::reading_cursor::{bring_into_view, in_view};

/// A command on screen for less than this has not been read.
const READ_IT: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct Drawn {
    /// What the last draw put on screen, by id.
    at: HashMap<String, Bounds<Pixels>>,
    /// What a key asked to see: the next draw that has it scrolls there.
    go: Option<String>,
    /// When each first came into view.
    since: HashMap<String, Instant>,
}

impl DetailPane {
    /// Each draw starts here: what it does not draw is not on screen.
    pub(super) fn forget_drawn(&mut self) {
        self.drawn.at.clear();
    }

    /// Before a key decides on `id`: false when it was not all in view. The pane goes there, to
    /// `tab` when the pane has tabs, and says `say`.
    pub(super) fn seen(
        &mut self,
        id: &str,
        tab: Option<usize>,
        say: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let at = self.drawn.at.remove(id);
        let here = tab.is_none_or(|t| t == self.tab);
        if here && at.is_some_and(|b| bring_into_view(&self.body_scroll, b)) {
            return true;
        }
        if let Some(tab) = tab.filter(|_| !here) {
            self.set_tab(tab, cx);
        }
        self.show_next(id);
        self.status = Some(say.to_owned());
        cx.notify();
        false
    }

    /// The next draw of `id` scrolls to it.
    pub(super) fn show_next(&mut self, id: &str) {
        self.drawn.go = Some(id.to_owned());
    }

    /// `id` has been in view long enough to read.
    pub(super) fn had_time(&self, id: &str, cx: &Context<Self>) -> bool {
        let now = cx.background_executor().now();
        (self.drawn.since.get(id)).is_some_and(|t| now.saturating_duration_since(*t) >= READ_IT)
    }

    /// Which of `ids` have never been in view.
    pub(super) fn unread<'a>(&self, ids: &'a [String]) -> HashSet<&'a String> {
        let never = |id: &&String| !self.drawn.since.contains_key(*id);
        ids.iter().filter(never).collect()
    }

    fn drew(&mut self, id: String, b: Bounds<Pixels>, cx: &Context<Self>) {
        if self.drawn.go.as_ref() == Some(&id) {
            self.drawn.go = None;
            bring_into_view(&self.body_scroll, b);
        } else if in_view(&self.body_scroll, b) {
            let now = cx.background_executor().now();
            self.drawn.since.entry(id.clone()).or_insert(now);
        }
        self.drawn.at.insert(id, b);
    }
}

/// Goes in the card or row of buttons of `id`, which must be `relative()`.
pub(super) fn drawn(id: String, cx: &Context<DetailPane>) -> impl IntoElement + use<> {
    let pane = cx.entity().downgrade();
    gpui::canvas(
        move |b, _, cx| {
            let _ = pane.update(cx, |p, cx| p.drew(id, b, cx));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

pub(super) fn permission_id(p: &super::PendingPermission) -> String {
    format!("permission {}", p.request_id)
}

/// The task's buttons: another block has other buttons.
pub(super) fn buttons_id(t: &pabrica_core::Task) -> String {
    format!("buttons {} {:?} {:?}", t.id, t.status, t.block)
}

#[cfg(test)]
impl DetailPane {
    pub(crate) fn hears(
        &mut self,
        transcript: Vec<pabrica_core::AgentEventRecord>,
        cx: &mut Context<Self>,
    ) {
        self.transcript = transcript;
        cx.notify();
    }

    pub(super) fn drawn_at(&self, id: &str) -> Option<Bounds<Pixels>> {
        self.drawn.at.get(id).copied()
    }

    pub(crate) fn note_in_view(&self) -> bool {
        let at = self.drawn_at(super::typed::MY_NOTE);
        at.is_some_and(|b| in_view(&self.body_scroll, b))
    }

    pub(crate) fn on_tab(&self) -> usize {
        self.tab
    }
}
