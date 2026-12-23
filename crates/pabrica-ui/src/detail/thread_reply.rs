//! The reply box on each open review thread. What I type to a person waits as a draft with
//! Post reply and Discard (the reply rule, security review 2.2); only a thread of bots alone
//! posts on Post. Posting goes through `pr.reply`, which only the app window may send.

use gpui::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use pabrica_core::{Command, ReviewThreadView};

use super::views::markdown;
use super::{DetailPane, DetailTarget, ROW_TAB_PR};
use crate::reading_cursor::{bring_into_view, mark};

/// The one reply being written, on the thread `thread`.
pub(crate) struct ThreadReply {
    thread: String,
    pub(super) input: Entity<TextareaState>,
    /// The text waiting for Post reply or Discard.
    pub(super) draft: Option<String>,
    pub(super) sending: bool,
    pub(super) error: Option<String>,
    /// Where the last draw put the draft, and that a key asked to see it first.
    at: Option<gpui::Bounds<gpui::Pixels>>,
    show: bool,
}

impl ThreadReply {
    pub(super) fn has_text(&self, cx: &gpui::App) -> bool {
        self.draft.is_some() || !self.input.read(cx).value().trim().is_empty()
    }
}

/// What Post does with the box's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PostStep {
    Nothing,
    /// Show it as a draft first: the thread has a person in it.
    Draft(String),
    /// Send now: every comment is a bot's.
    Send(String),
}

/// A thread with any person's comment gets the draft step.
pub fn needs_draft(t: &ReviewThreadView) -> bool {
    t.comments.iter().any(|c| !c.is_bot)
}

pub fn on_post(text: &str, t: &ReviewThreadView) -> PostStep {
    let text = text.trim();
    match (text.is_empty(), needs_draft(t)) {
        (true, _) => PostStep::Nothing,
        (false, true) => PostStep::Draft(text.to_owned()),
        (false, false) => PostStep::Send(text.to_owned()),
    }
}

impl DetailPane {
    fn thread(&self, id: &str) -> Option<&ReviewThreadView> {
        self.pr.as_ref()?.threads.iter().find(|t| t.id == id)
    }

    pub(super) fn open_thread_reply(
        &mut self,
        thread: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| TextareaState::new(window, cx).placeholder("Write a reply"));
        crate::unsaved::watch_text(&input, self.on_this("a reply to a review comment"), cx);
        self.relisten = true;
        input.update(cx, |s, cx| s.focus(window, cx));
        self.thread_reply = Some(ThreadReply {
            thread,
            input,
            draft: None,
            sending: false,
            error: None,
            at: None,
            show: false,
        });
        cx.notify();
    }

    /// Post: a draft to check for a person's thread, straight out for a bot's.
    pub(super) fn post_thread_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = &self.thread_reply else { return };
        let text = r.input.read(cx).value().to_string();
        let step = match self.thread(&r.thread) {
            Some(t) => on_post(&text, t),
            None => PostStep::Nothing,
        };
        match step {
            PostStep::Nothing => {}
            PostStep::Draft(body) => {
                if let Some(r) = &mut self.thread_reply {
                    r.draft = Some(body);
                }
                window.focus(&self.focus, cx);
            }
            PostStep::Send(body) => {
                if let Some(r) = &mut self.thread_reply {
                    r.draft = Some(body);
                }
                self.send_thread_reply(cx);
            }
        }
        cx.notify();
    }

    /// Post reply on the draft: `pr.reply`, then a fresh fetch so it shows in the thread.
    pub(super) fn send_thread_reply(&mut self, cx: &mut Context<Self>) {
        let pr = self.pr.as_ref().map(|d| d.snapshot.pr.clone());
        let what = self.name();
        let Some(r) = &mut self.thread_reply else {
            return;
        };
        let (Some(pr), Some(body)) = (pr, r.draft.clone()) else {
            return;
        };
        r.sending = true;
        r.error = None;
        let text = body.clone();
        let cmd = Command::PrReply {
            pr,
            thread_id: r.thread.clone(),
            body,
        };
        let (asked, thread, id) = (self.target.clone(), r.thread.clone(), cx.entity_id());
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let failed = engine.call(cmd).await.err().map(|e| e.to_string());
            let mut seen = false;
            cx.update(|cx| {
                super::typed::each_thread_reply(&asked, cx, |slot, pane| {
                    // Another reply may have been started meanwhile.
                    let Some(r) = slot.as_mut().filter(|r| r.thread == thread) else {
                        return;
                    };
                    match &failed {
                        None => *slot = None,
                        Some(e) => {
                            r.sending = false;
                            r.error = Some(e.clone());
                        }
                    }
                    seen |= pane.is_some_and(|p| !p.away);
                })
            });
            let _ = this.update(cx, |this, cx| {
                if this.target == asked && failed.is_none() {
                    this.status = Some("Reply posted".into());
                    this.refresh_remote(cx);
                }
            });
            if let Some(e) = failed.filter(|_| !seen) {
                let e = format!("{e}\nWhat you typed: {text}");
                cx.update(|cx| super::say_failed(id, &what, &e, cx));
            }
        })
        .detach();
        cx.notify();
    }

    /// Back from the draft to the box, text kept.
    /// False when no draft waits.
    pub(super) fn edit_thread_reply(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(r) = self.thread_reply.as_mut().filter(|r| r.draft.is_some()) else {
            return false;
        };
        if !r.sending {
            r.draft = None;
            r.error = None;
            r.input.update(cx, |i, cx| i.focus(window, cx));
        }
        cx.notify();
        true
    }

    /// Before a key posts or drops the draft: false when it was not on screen. It is now.
    pub(super) fn draft_shown(&mut self, cx: &mut Context<Self>) -> bool {
        let at = self.thread_reply.as_mut().and_then(|r| r.at.take());
        if let (DetailTarget::Row(_), true) = (&self.target, self.tab != ROW_TAB_PR) {
            self.set_tab(ROW_TAB_PR, cx);
        } else if at.is_some_and(|b| bring_into_view(&self.body_scroll, b)) {
            return true;
        }
        if let Some(r) = &mut self.thread_reply {
            r.show = true;
        }
        self.status = Some("Read your reply, then press the key again".into());
        cx.notify();
        false
    }

    /// `text` in each box that a key can send from: my reply on a thread, or the task's.
    #[cfg(test)]
    pub(crate) fn wait_with_text(&mut self, text: &str, w: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.target, DetailTarget::Row(_)) {
            let detail = serde_json::json!({ "snapshot": self.pr_snap, "author": "",
                "body_md": "", "checks": [], "comments": [], "threads": [{ "id": "T1",
                    "resolved": false, "comments": [] }] });
            self.pr = Some(serde_json::from_value(detail).unwrap());
            self.type_thread_reply(text, w, cx);
            if let Some(r) = &mut self.thread_reply {
                r.draft = Some(text.into());
            }
        } else {
            self.type_reply(text, w, cx);
            if let Some(p) = &self.post {
                (p.input).update(cx, |i, cx| i.set_value(text.to_owned(), w, cx));
            }
        }
    }

    /// Each draw starts here: what it does not draw is not on screen.
    pub(super) fn forget_drawn(&mut self) {
        if let Some(r) = &mut self.thread_reply {
            r.at = None;
        }
        self.signoff.at = None;
    }

    fn draft_drawn(&mut self, b: gpui::Bounds<gpui::Pixels>) {
        let Some(r) = &mut self.thread_reply else {
            return;
        };
        r.at = Some(b);
        // It scrolls on the frame that first has it: the PR may still load when its tab opens.
        if std::mem::take(&mut r.show) {
            bring_into_view(&self.body_scroll, b);
        }
    }

    /// Discard or Cancel: nothing is posted.
    pub(super) fn discard_thread_reply(&mut self, cx: &mut Context<Self>) {
        self.thread_reply = None;
        cx.notify();
    }
}

/// Under thread `i`'s comments: a Reply line, the box, or the draft with Post reply / Discard.
pub(super) fn reply_area(
    i: usize,
    t: &ReviewThreadView,
    pane: &DetailPane,
    cx: &Context<DetailPane>,
) -> AnyElement {
    let theme = cx.theme();
    let Some(r) = pane.thread_reply.as_ref().filter(|r| r.thread == t.id) else {
        let id = t.id.clone();
        return div()
            .id(("th-reply-open", i))
            .px_2()
            .py_1()
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .text_sm()
            .text_color(theme.muted_foreground)
            .cursor_text()
            .hover(|s| s.border_color(theme.ring))
            .on_click(cx.listener(move |p, _, w, cx| p.open_thread_reply(id.clone(), w, cx)))
            .child("Reply...")
            .into_any_element();
    };
    let error = r.error.clone().map(|e| {
        div()
            .text_xs()
            .text_color(theme.danger)
            .child(format!("Could not post: {e}"))
    });
    if let Some(draft) = &r.draft {
        return v_flex()
            .gap_1()
            .p_2()
            .border_1()
            .border_color(theme.warning)
            .rounded(theme.radius)
            .relative()
            .child(mark(cx, DetailPane::draft_drawn))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Your reply, not posted yet. It posts as you."),
            )
            .child(markdown(pane, format!("th-reply-draft-{i}"), draft, cx))
            .children(error)
            .child(
                h_flex()
                    .gap_1()
                    .justify_end()
                    .child(
                        Button::new(("th-reply-discard", i))
                            .label("Discard")
                            .child(crate::keymap::key_hint("B"))
                            .small()
                            .ghost()
                            .on_click(cx.listener(|p, _, _, cx| p.discard_thread_reply(cx))),
                    )
                    .child(
                        Button::new(("th-reply-edit", i))
                            .label("Edit")
                            .child(crate::keymap::key_hint("E"))
                            .small()
                            .ghost()
                            .disabled(r.sending)
                            .on_click(cx.listener(|p, _, w, cx| {
                                p.edit_thread_reply(w, cx);
                            })),
                    )
                    .child(
                        Button::new(("th-reply-post", i))
                            .label(if r.sending {
                                "Posting..."
                            } else {
                                "Post reply"
                            })
                            .child(crate::keymap::key_hint("A"))
                            .small()
                            .primary()
                            .disabled(r.sending)
                            .on_click(cx.listener(|p, _, _, cx| p.send_thread_reply(cx))),
                    ),
            )
            .into_any_element();
    }
    v_flex()
        .gap_1()
        .child(Textarea::new(&r.input).h(px(72.)))
        .children(error)
        .child(
            h_flex()
                .gap_1()
                .justify_end()
                .child(
                    Button::new(("th-reply-cancel", i))
                        .label("Cancel")
                        .child(crate::keymap::key_hint("Shift+Esc"))
                        .small()
                        .ghost()
                        .on_click(cx.listener(|p, _, _, cx| p.discard_thread_reply(cx))),
                )
                .child(
                    Button::new(("th-reply-send", i))
                        .label("Post")
                        .small()
                        .primary()
                        .child(crate::keymap::key_hint("Ctrl+Enter"))
                        .on_click(cx.listener(|p, _, w, cx| p.post_thread_reply(w, cx))),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_core::Comment;

    fn thread(bots: &[bool]) -> ReviewThreadView {
        ReviewThreadView {
            id: "t".into(),
            path: None,
            line: None,
            resolved: false,
            comments: bots
                .iter()
                .enumerate()
                .map(|(i, &is_bot)| Comment {
                    id: i.to_string(),
                    author: "x".into(),
                    is_bot,
                    body_md: String::new(),
                    created_at: chrono::Utc::now(),
                    url: None,
                })
                .collect(),
        }
    }

    #[test]
    fn a_reply_to_a_person_waits_as_a_draft_and_only_a_bot_thread_sends_at_once() {
        let person = thread(&[true, false]);
        assert!(needs_draft(&person));
        assert_eq!(
            on_post("  Fixed, thanks. ", &person),
            PostStep::Draft("Fixed, thanks.".into())
        );
        let bots = thread(&[true, true]);
        assert_eq!(on_post("ok", &bots), PostStep::Send("ok".into()));
        assert_eq!(on_post("  \n", &person), PostStep::Nothing);
    }
}
