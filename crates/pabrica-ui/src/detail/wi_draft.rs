//! The field changes an agent drafted for a work item: all of them on screen, then Write to Azure
//! DevOps, Send back or Discard.

use super::caret::words;
use gpui::{Context, Div, ParentElement as _, Styled as _, div};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{ActiveTheme as _, Sizable as _, v_flex};
use pabrica_core::{ArtifactKind, BlockReason, Command, WorkItemDraft};

use super::DetailPane;
use super::drawn::drawn;
use super::views::{command_block, muted};
use crate::keymap::key_hint;

const READ_IT: &str = "Read what goes to the work item, then press again";

fn card_id(draft: &str) -> String {
    format!("work item draft {draft}")
}

impl DetailPane {
    /// The draft that waits for me, and its artifact id. The newest one, as the engine picks it.
    fn wi_draft(&self) -> Option<(String, WorkItemDraft)> {
        let t = self.task.as_ref()?;
        if t.view.task.block != Some(BlockReason::WorkItemDraft) {
            return None;
        }
        let all = t.artifacts.iter();
        let last = all
            .filter(|a| a.kind == ArtifactKind::WorkItemDraft)
            .max_by_key(|a| a.created_at)?;
        let draft = WorkItemDraft::from_markdown(&last.content_md)?;
        Some((last.id.0.clone(), draft))
    }

    /// `a` or a click. The id of the draft that I read goes along, and the engine refuses another.
    pub(super) fn write_wi_draft(&mut self, by_key: bool, cx: &mut Context<Self>) {
        let (Some((draft, _)), Some(t)) = (self.wi_draft(), &self.task) else {
            return;
        };
        let (id, card) = (t.view.task.id.clone(), card_id(&draft));
        let read = match by_key {
            true => self.had_time(&card, cx) && self.seen(&card, Some(0), READ_IT, cx),
            false => self.was_read(&card, cx),
        };
        if !read {
            self.seen(&card, Some(0), READ_IT, cx);
            self.status = Some(READ_IT.into());
            return cx.notify();
        }
        let cmd = Command::TaskTriage {
            id,
            fix: true,
            note: Some(draft),
        };
        self.run(vec![cmd], "Writing to Azure DevOps", cx);
    }

    /// `b` or a click: the agent drafts again, with my note.
    pub(super) fn send_wi_draft_back(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        // Without a note the engine drops the draft, which is what Discard is for.
        if !self.has_note(cx) {
            self.set_tab(0, cx);
            self.show_next(super::typed::MY_NOTE);
            let input = self.reply_input(window, cx);
            input.update(cx, |s, cx| s.focus(window, cx));
            self.status = Some("Say what to change, then send it back".into());
            return cx.notify();
        }
        if !self.agent_can_hear(cx) || !self.text_shown(cx) {
            return;
        }
        let Some(t) = &self.task else { return };
        let id = t.view.task.id.clone();
        let note = self.take_note(cx);
        let cmd = Command::TaskTriage {
            id,
            fix: false,
            note,
        };
        self.run(vec![cmd], "Sent back to the agent", cx);
    }

    /// `c` or a click: nothing is written. False when no draft waits.
    pub(super) fn discard_wi_draft(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(_), Some(t)) = (self.wi_draft(), &self.task) else {
            return false;
        };
        let cmd = Command::TaskTriage {
            id: t.view.task.id.clone(),
            fix: false,
            note: None,
        };
        self.run(vec![cmd], "Draft discarded. Nothing was written", cx);
        true
    }
}

/// Every field and the comment, in full: what I cannot see is something I would write unread.
pub(super) fn card(pane: &DetailPane, cx: &Context<DetailPane>) -> Option<Div> {
    let (id, draft) = pane.wi_draft()?;
    let theme = cx.theme();
    let to = pane.task.as_ref()?.row.work_item.as_ref();
    let to = to.map_or("the work item".into(), |wi| {
        format!("work item {} in {}", wi.id, wi.project)
    });
    let fields = draft.fields.iter().map(|(k, v)| (k.as_str(), v));
    let comment = draft.comment.iter().map(|c| ("Comment", c));
    Some(
        v_flex()
            .relative()
            .child(drawn(card_id(&id), cx))
            .mt_2()
            .p_2()
            .gap_2()
            .rounded_md()
            .border_1()
            .border_color(theme.warning)
            .child(
                div()
                    .text_sm()
                    .text_color(theme.warning)
                    .child(words(format!(
                        "Not written yet. This goes to {to}, as you:"
                    ))),
            )
            .children(fields.chain(comment).map(|(name, text)| {
                v_flex()
                    .gap_1()
                    .child(muted(pabrica_core::spell_hidden(name), cx))
                    .child(command_block(text, cx))
            })),
    )
}

pub(super) fn buttons(row: Div, cx: &mut Context<DetailPane>) -> Div {
    row.child(
        Button::new("wi-draft-write")
            .label("Write to Azure DevOps")
            .small()
            .primary()
            .child(key_hint("A"))
            .tooltip("Writes the fields above to the work item, as you")
            .on_click(cx.listener(|p, _, _, cx| p.write_wi_draft(false, cx))),
    )
    .child(
        Button::new("wi-draft-send-back")
            .label("Send back")
            .small()
            .child(super::back_hint(cx))
            .tooltip("The agent drafts it again, with the note in the box below")
            .on_click(cx.listener(|p, _, w, cx| p.send_wi_draft_back(w, cx))),
    )
    .child(
        Button::new("wi-draft-discard")
            .label("Discard")
            .small()
            .child(key_hint("C"))
            .tooltip("Closes the task and writes nothing")
            .on_click(cx.listener(|p, _, _, cx| {
                p.discard_wi_draft(cx);
            })),
    )
}
