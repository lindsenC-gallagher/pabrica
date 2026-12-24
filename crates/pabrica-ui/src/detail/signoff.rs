//! The Signoff view of a YOLO row (U9): every decision made on my behalf, Accept or Reject each.

use super::caret::words;
use std::collections::HashMap;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext, Context, Entity, Hsla, InteractiveElement, IntoElement, ParentElement, Styled,
    Window, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputState};
use gpui_component::{ActiveTheme, Sizable, WindowExt as _, h_flex, v_flex};
use pabrica_core::{Command, Decision, DecisionId, Reply, RowId, Significance, TaskId, TaskKind};

use super::DetailPane;
use super::drawn::drawn;
use super::views::chip;

/// What the Signoff view needs beyond the task: the row's decisions and its task titles.
#[derive(Default)]
pub(super) struct SignoffState {
    /// `None` until they have loaded: then nothing is known to be decided.
    pub decisions: Option<Vec<Decision>>,
    pub failed: Option<String>,
    pub task_titles: HashMap<TaskId, String>,
    /// The decision whose reject note is being written.
    pub rejecting: Option<DecisionId>,
    pub note: Option<Entity<InputState>>,
}

impl SignoffState {
    pub fn mine(&self) -> Vec<&Decision> {
        ordered(self.decisions.as_deref().unwrap_or_default())
    }

    pub fn has_text(&self, cx: &gpui::App) -> bool {
        (self.note.iter()).any(|n| !n.read(cx).value().trim().is_empty())
    }
}

fn card_id(d: &DecisionId) -> String {
    format!("decision {d}")
}

/// Decisions made on my behalf, most significant first.
pub(super) fn ordered(decisions: &[Decision]) -> Vec<&Decision> {
    let mut ds: Vec<&Decision> = decisions
        .iter()
        .filter(|d| d.yolo.on_behalf_of_user)
        .collect();
    ds.sort_by_key(|d| d.signoff_key());
    ds
}

impl DetailPane {
    /// Fetches the row's decisions and task titles for the Signoff view.
    pub(super) fn load_signoff(&mut self, row: RowId, cx: &mut Context<Self>) {
        let asked = self.target.clone();
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let decisions = engine
                .call(Command::DecisionList { row: row.clone() })
                .await;
            let detail = engine.call(Command::RowGet { id: row }).await;
            let _ = this.update(cx, |this, cx| {
                if this.target != asked {
                    return;
                }
                (this.signoff.decisions, this.signoff.failed) = match decisions {
                    Ok(Reply::Decisions(d)) => (Some(d), None),
                    other => (None, Some(super::describe(other))),
                };
                if let Ok(Reply::Row(r)) = detail {
                    this.signoff.task_titles = r
                        .view
                        .tasks
                        .iter()
                        .map(|t| (t.task.id.clone(), t.task.title.clone()))
                        .collect();
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Before a key acts on a decision: false when it was not on screen whole. It is now.
    pub(super) fn decision_shown(&mut self, id: &DecisionId, cx: &mut Context<Self>) -> bool {
        let say = "Read the decision, then press the key again";
        self.seen(&card_id(id), Some(0), say, cx)
    }

    /// The decisions that wait for me, in the order drawn.
    pub(super) fn undecided(&self) -> Vec<DecisionId> {
        let ds = self.signoff.mine().into_iter();
        ds.filter(|d| d.awaits_signoff())
            .map(|d| d.id.clone())
            .collect()
    }

    pub(super) fn is_open_signoff(&self) -> bool {
        let task = self.task.as_ref().map(|t| &t.view.task);
        task.is_some_and(|t| t.kind == TaskKind::Signoff && t.is_open())
    }

    /// True, with a message, for a Signoff whose decisions are not here: it cannot be approved.
    pub(super) fn signoff_unknown(&mut self, cx: &mut Context<Self>) -> bool {
        let kind = self.task.as_ref().map(|t| t.view.task.kind);
        let unknown = kind == Some(TaskKind::Signoff) && self.signoff.decisions.is_none();
        if unknown {
            self.status = Some("The decisions have not loaded, so nothing was approved".into());
            cx.notify();
        }
        unknown
    }

    /// `r`, or the button under the error.
    pub(super) fn reload_signoff(&mut self, cx: &mut Context<Self>) {
        let row = (self.task.as_ref())
            .filter(|t| t.view.task.kind == TaskKind::Signoff)
            .map(|t| t.row.id.clone());
        if let Some(row) = row {
            self.load_signoff(row, cx);
        }
    }

    /// `a` on a Signoff: a few decisions at once are asked about, as not all fit on the screen.
    pub(super) fn approve_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.signoff_unknown(cx) {
            return;
        }
        let ids = self.undecided();
        match ids.as_slice() {
            [] if self.buttons_shown(cx) => self.approve(cx),
            [one] if self.decision_shown(one, cx) => self.approve(cx),
            [] | [_] => {}
            _ if self.buttons_shown(cx) => {
                let cards: Vec<String> = ids.iter().map(card_id).collect();
                let unread = match self.unread(&cards).len() {
                    0 => "You have seen all of them.".to_owned(),
                    1 => "You have not seen 1 of them yet.".to_owned(),
                    n => format!("You have not seen {n} of them yet."),
                };
                let ready = match self.task.as_ref().is_some_and(|t| t.row.pr.is_some()) {
                    true => " and marks the PR ready",
                    false => "",
                };
                let (title, why) = (
                    format!("Approve all {} decisions?", ids.len()),
                    format!("{unread} It also closes the Signoff{ready}."),
                );
                let (me, target) = (cx.entity().downgrade(), self.target.clone());
                window.open_alert_dialog(cx, move |alert, _, _| {
                    let (me, target, ids) = (me.clone(), target.clone(), ids.clone());
                    let alert = alert.title(title.clone()).description(why.clone());
                    crate::ask::one_act(alert, "Approve all", 'a', "Go back", move |_, cx| {
                        let _ = me.update(cx, |p, cx| {
                            if p.target == target && p.undecided() == ids {
                                return p.approve(cx);
                            }
                            p.status = Some("The decisions changed, so nothing was sent".into());
                            cx.notify();
                        });
                    })
                });
            }
            _ => {}
        }
    }

    pub(super) fn accept(&mut self, id: DecisionId, cx: &mut Context<Self>) {
        if self.signoff.rejecting.as_ref() == Some(&id) {
            self.signoff.rejecting = None;
            self.signoff.note = None;
        }
        self.run(
            vec![Command::DecisionReview {
                id,
                accept: true,
                note: None,
            }],
            "Accepted",
            cx,
        );
    }

    pub(super) fn start_reject(
        &mut self,
        id: DecisionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let texted = self.signoff.has_text(cx);
        if let (Some(on), Some(note)) = (&self.signoff.rejecting, &self.signoff.note)
            && (*on == id || texted)
        {
            if *on != id {
                let say = "You have a note on another decision. Send or cancel it first";
                self.status = Some(say.into());
            }
            note.update(cx, |s, cx| s.focus(window, cx));
            return cx.notify();
        }
        let what = self.on_this("a sign-off note");
        self.relisten = true;
        let note = self
            .signoff
            .note
            .get_or_insert_with(|| {
                let note = cx.new(|cx| {
                    InputState::new(window, cx).placeholder("Why, and what the agent should do")
                });
                crate::unsaved::watch_text(&note, what, cx);
                note
            })
            .clone();
        note.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx);
        });
        self.signoff.rejecting = Some(id);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn reject_note(&self, cx: &gpui::App) -> Option<String> {
        let note = self.signoff.note.as_ref()?;
        Some(note.read(cx).value().to_string())
    }

    pub(super) fn reject(&mut self, cx: &mut Context<Self>) {
        let (Some(id), Some(note)) = (self.signoff.rejecting.clone(), self.signoff.note.clone())
        else {
            return;
        };
        let text = note.read(cx).value().trim().to_owned();
        if text.is_empty() {
            self.error = Some("Write a note for the agent first".into());
            cx.notify();
            return;
        }
        self.signoff.rejecting = None;
        self.signoff.note = None;
        self.run(
            vec![Command::DecisionReview {
                id,
                accept: false,
                note: Some(text),
            }],
            "Rejected; the task that made it runs again with your note",
            cx,
        );
    }
}

fn significance_color(s: Option<Significance>, cx: &Context<DetailPane>) -> Hsla {
    let theme = cx.theme();
    match s {
        Some(Significance::High) => theme.danger,
        Some(Significance::Medium) => theme.warning,
        _ => theme.muted_foreground,
    }
}

/// The decision cards with Accept and Reject with note.
pub(super) fn signoff_view(pane: &DetailPane, cx: &mut Context<DetailPane>) -> impl IntoElement {
    let theme = cx.theme().clone();
    if pane.signoff.decisions.is_none() {
        let failed = pane.signoff.failed.as_ref();
        let line = failed.map_or("Loading the decisions.".to_owned(), |e| {
            format!("The decisions did not load: {e}")
        });
        return v_flex()
            .gap_2()
            .items_start()
            .child(
                div()
                    .debug_selector(|| "signoff-unknown".into())
                    .text_sm()
                    .when(failed.is_some(), |d| d.text_color(theme.danger))
                    .child(words(line)),
            )
            .when(failed.is_some(), |d| {
                d.child(
                    Button::new("signoff-reload")
                        .label("Load again")
                        .child(crate::keymap::key_hint("R"))
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| this.reload_signoff(cx))),
                )
            });
    }
    let ds = pane.signoff.mine();
    let waiting = ds.iter().filter(|d| d.awaits_signoff()).count();
    let mut list = v_flex().gap_2().child(
        div()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(words(if ds.is_empty() {
                "No decisions were made on your behalf.".to_owned()
            } else {
                format!(
                    "{} decisions were made on your behalf, most significant first. {waiting} wait for you.",
                    ds.len()
                )
            })),
    );
    let first = pane.first_decision();
    for (i, d) in ds.into_iter().enumerate() {
        let color = significance_color(d.yolo.significance, cx);
        let sig = d.yolo.significance.map_or("Unrated", Significance::label);
        let line = |label: &'static str, text: String| {
            h_flex()
                .gap_1()
                .items_start()
                .text_sm()
                .child(div().text_color(theme.muted_foreground).child(words(label)))
                .child(div().flex_1().min_w_0().child(words(text)))
        };
        let alts = if d.yolo.alternatives.is_empty() {
            "none recorded".to_owned()
        } else {
            d.yolo.alternatives.join("; ")
        };
        let task = d
            .task_id
            .as_ref()
            .and_then(|t| pane.signoff.task_titles.get(t))
            .map_or_else(String::new, |t| format!(", task \"{t}\""));
        let mut card = v_flex()
            .id(("decision", i))
            .p_2()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_l_4()
            .border_color(color)
            .child(
                h_flex()
                    .gap_2()
                    .child(chip(sig, color))
                    .child(div().flex_1().min_w_0().child(words(d.question.clone()))),
            )
            .child(line("Choice:", d.choice.clone()))
            .child(line("Alternatives:", alts))
            .child(line("Reason:", or_dash(&d.why)))
            .child(line("How to reverse:", or_dash(&d.yolo.how_to_reverse)))
            .child(line("Made by:", format!("{}{task}", d.made_by)));
        let id = d.id.clone();
        let keyed = first.as_ref() == Some(&id);
        card = card.relative().child(drawn(card_id(&id), cx));
        card = match &d.yolo.review {
            Some(r) if r.accepted => card.child(chip("Accepted", theme.success)),
            Some(r) => card.child(chip(
                format!("Rejected: {}", r.note.as_deref().unwrap_or("")),
                theme.danger,
            )),
            None if pane.signoff.rejecting.as_ref() == Some(&id) => {
                let note = pane.signoff.note.clone();
                let mut row = h_flex().gap_2().w_full();
                if let Some(note) = note {
                    row = row.child(div().flex_1().child(Input::new(&note).small()));
                }
                card.child(
                    row.child(
                        Button::new(("send-reject", i))
                            .label("Reject and send back")
                            .small()
                            .danger()
                            .child(crate::keymap::key_hint("Enter"))
                            .on_click(cx.listener(|this, _, _, cx| this.reject(cx))),
                    )
                    .child(
                        Button::new(("cancel-reject", i))
                            .label("Cancel")
                            .child(crate::keymap::key_hint("Shift+Esc"))
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.signoff.rejecting = None;
                                this.signoff.note = None;
                                cx.notify();
                            })),
                    ),
                )
            }
            None => {
                let accept = id.clone();
                card.child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new(("accept", i))
                                .label("Accept")
                                .small()
                                .when(keyed, |b| b.child(crate::keymap::key_hint("M A")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.accept(accept.clone(), cx)
                                })),
                        )
                        .child(
                            Button::new(("reject", i))
                                .label("Reject with note")
                                .when(keyed, |b| b.child(super::back_hint(cx)))
                                .small()
                                .ghost()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.start_reject(id.clone(), window, cx)
                                })),
                        ),
                )
            }
        };
        list = list.child(card);
    }
    list
}

fn or_dash(s: &str) -> String {
    if s.trim().is_empty() {
        "-".into()
    } else {
        s.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_core::*;

    fn dec(q: &str, sig: Option<Significance>, mine: bool, at: i64) -> Decision {
        Decision {
            id: DecisionId::from(q),
            row_id: RowId::from("row"),
            question: q.into(),
            choice: "c".into(),
            why: String::new(),
            made_by: AgentId::from("developer"),
            at: chrono::DateTime::from_timestamp(at, 0).unwrap(),
            task_id: None,
            yolo: OnBehalf {
                on_behalf_of_user: mine,
                significance: sig,
                ..Default::default()
            },
        }
    }

    #[test]
    fn the_signoff_lists_my_decisions_high_first_then_oldest_first() {
        let ds = vec![
            dec("low", Some(Significance::Low), true, 1),
            dec("high late", Some(Significance::High), true, 5),
            dec("not mine", Some(Significance::High), false, 0),
            dec("medium", Some(Significance::Medium), true, 2),
            dec("high early", Some(Significance::High), true, 3),
        ];
        let order: Vec<&str> = ordered(&ds).iter().map(|d| d.question.as_str()).collect();
        assert_eq!(order, ["high early", "high late", "medium", "low"]);
    }
}
