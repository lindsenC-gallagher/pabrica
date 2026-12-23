//! What I typed in a detail pane, by task, row or PR. However a pane closes, its text waits here
//! for the next pane on the same thing.

use gpui::{
    App, AppContext as _, Context, Entity, EntityId, Focusable as _, Global, WeakEntity, Window,
};
use gpui_component::input::{InputEvent, TextareaState};
use pabrica_core::{ArtifactKind, BlockReason};

use super::{DetailPane, DetailTarget, questions, signoff, thread_reply};

/// The text boxes of one target.
#[derive(Default)]
pub(super) struct Typed {
    reply: Option<Entity<TextareaState>>,
    answers: questions::Answers,
    desc_edit: Option<Entity<TextareaState>>,
    pub thread_reply: Option<thread_reply::ThreadReply>,
    signoff: signoff::SignoffState,
    post: Option<Post>,
}

/// The agent's draft for a reviewer's thread, as I edit it. Apart from the reply box, so a note
/// to the agent is never posted.
pub(super) struct Post {
    pub input: Entity<TextareaState>,
    draft: String,
}

impl Post {
    pub fn edited(&self, cx: &App) -> bool {
        filled(&self.input, cx) && self.input.read(cx).value().trim() != self.draft.trim()
    }
}

impl Typed {
    fn has_text(&self, cx: &App) -> bool {
        self.desc_edit.is_some()
            || (self.reply.iter().chain(&self.answers.boxes)).any(|i| filled(i, cx))
            || self.signoff.has_text(cx)
            || self.post.iter().any(|p| p.edited(cx))
            || self.thread_reply.iter().any(|r| r.has_text(cx))
    }
}

pub(super) fn filled(i: &Entity<TextareaState>, cx: &App) -> bool {
    !i.read(cx).value().trim().is_empty()
}

#[derive(Default)]
struct Store {
    /// Text whose pane closed or shows something else.
    waiting: Vec<(DetailTarget, Typed)>,
    panes: Vec<WeakEntity<DetailPane>>,
}
impl Global for Store {}

fn take_waiting(target: &DetailTarget, cx: &mut App) -> Option<Typed> {
    let all = &mut cx.default_global::<Store>().waiting;
    let i = all.iter().rposition(|(t, _)| t == target)?;
    Some(all.remove(i).1)
}

/// Before the window draws: each pane that is drawn takes it back, and a failure in the others
/// needs a message.
pub(crate) fn all_away(cx: &mut App) {
    let panes = &mut cx.default_global::<Store>().panes;
    panes.retain(|p| p.upgrade().is_some());
    for p in panes.clone() {
        let _ = p.update(cx, |p, _| {
            // Away for a whole draw: another pane may have its text by now.
            p.hidden |= p.away;
            p.away = true;
        });
    }
}

/// The live panes on `target`. None of them may be in an update.
fn panes_on(target: &DetailTarget, cx: &mut App) -> Vec<Entity<DetailPane>> {
    let panes = &mut cx.default_global::<Store>().panes;
    panes.retain(|p| p.upgrade().is_some());
    let all: Vec<_> = panes.iter().filter_map(WeakEntity::upgrade).collect();
    all.into_iter()
        .filter(|p| p.read(cx).target == *target)
        .collect()
}

/// Runs `f` on each review reply to `target`, in a pane or waiting. Says which pane it was for.
pub(super) fn each_thread_reply(
    target: &DetailTarget,
    cx: &mut App,
    mut f: impl FnMut(&mut Option<thread_reply::ThreadReply>, Option<&DetailPane>),
) {
    for p in panes_on(target, cx) {
        p.update(cx, |p, cx| {
            let mut r = p.thread_reply.take();
            f(&mut r, Some(p));
            p.thread_reply = r;
            cx.notify();
        });
    }
    let mut waiting = std::mem::take(&mut cx.default_global::<Store>().waiting);
    for (_, t) in waiting.iter_mut().filter(|(t, _)| t == target) {
        f(&mut t.thread_reply, None);
    }
    waiting.retain(|(_, t)| t.has_text(cx));
    cx.default_global::<Store>().waiting = waiting;
}

impl DetailPane {
    /// Every new pane: found by the others, and its text is kept when it closes.
    pub(super) fn join_typed(&mut self, cx: &mut Context<Self>) {
        let me = cx.entity().downgrade();
        cx.default_global::<Store>().panes.push(me);
        cx.on_release(|p, cx| p.put_typed(cx)).detach();
    }

    fn give_typed(&mut self, cx: &App) -> Option<Typed> {
        // An editor I only opened holds nothing of mine.
        if let (Some(i), Some(t)) = (&self.desc_edit, &self.task)
            && i.read(cx).value() == t.view.task.body_md
        {
            self.desc_edit = None;
        }
        self.typed_subs.clear();
        self.relisten = true;
        let here = Typed {
            reply: self.reply.take_if(|i| filled(i, cx)),
            answers: std::mem::take(&mut self.answers),
            desc_edit: self.desc_edit.take(),
            thread_reply: self.thread_reply.take(),
            signoff: std::mem::take(&mut self.signoff),
            post: self.post.take_if(|p| p.edited(cx)),
        };
        here.has_text(cx).then_some(here)
    }

    /// Puts away what I typed here.
    pub(super) fn put_typed(&mut self, cx: &mut App) {
        if let Some(t) = self.give_typed(cx) {
            let to = self.target.clone();
            cx.default_global::<Store>().waiting.push((to, t));
        }
    }

    /// Brings back what I typed on this target, also from a pane that still shows it.
    pub(super) fn claim_typed(&mut self, cx: &mut Context<Self>) {
        let (me, target) = (cx.entity().downgrade(), self.target.clone());
        // Deferred: another pane may be in an update, or about to close.
        cx.defer(move |cx| {
            let Some(me) = me.upgrade().filter(|p| p.read(cx).target == target) else {
                return;
            };
            if me.read(cx).has_typed(cx) {
                return;
            }
            let found = take_waiting(&target, cx).or_else(|| {
                let mut others = panes_on(&target, cx).into_iter().filter(|p| *p != me);
                others.find_map(|p| {
                    p.update(cx, |p, cx| {
                        cx.notify();
                        p.has_typed(cx).then(|| p.give_typed(cx)).flatten()
                    })
                })
            });
            let Some(back) = found else { return };
            me.update(cx, |p, cx| {
                if let Some(b) = back.reply {
                    p.replaced = p.reply.replace(b);
                }
                if !back.answers.boxes.is_empty() {
                    p.answers = back.answers;
                }
                p.desc_edit = back.desc_edit;
                p.thread_reply = back.thread_reply;
                p.signoff.rejecting = back.signoff.rejecting;
                p.signoff.note = back.signoff.note;
                p.post = back.post.or(p.post.take());
                p.relisten = true;
                cx.notify();
            });
        });
    }

    /// On each draw: text that came to wait after this pane opened or that another pane took while
    /// this one was hidden, and the keys of the boxes.
    pub(super) fn sync_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = cx.try_global::<Store>();
        let waits = store.is_some_and(|s| s.waiting.iter().any(|(t, _)| *t == self.target));
        if (std::mem::take(&mut self.hidden) || waits) && !self.has_typed(cx) {
            self.claim_typed(cx);
        }
        if let (Some(old), Some(new)) = (self.replaced.take(), &self.reply)
            && old.read(cx).focus_handle(cx).is_focused(window)
        {
            new.update(cx, |s, cx| s.focus(window, cx));
        }
        if std::mem::take(&mut self.relisten) {
            self.typed_subs.clear();
            let answers = self.answers.boxes.clone();
            let thread = self.thread_reply.as_ref().map(|r| r.input.clone());
            self.send_key(self.reply.clone(), Self::send_reply, window, cx);
            self.send_key(answers, Self::send_answers, window, cx);
            self.send_key(self.desc_edit.clone(), Self::save_description, window, cx);
            self.send_key(thread, Self::post_thread_reply, window, cx);
            let post = self.post.as_ref().map(|p| p.input.clone());
            self.send_key(post, |p, _, cx| p.triage(true, cx), window, cx);
            if let Some(note) = &self.signoff.note {
                let sub = cx.subscribe(note, |p, _, ev, cx| {
                    if let InputEvent::PressEnter { .. } = ev {
                        p.reject(cx)
                    }
                });
                self.typed_subs.push(sub);
            }
        }
    }

    /// Ctrl+Enter in each of `boxes` runs `send`.
    fn send_key(
        &mut self,
        boxes: impl IntoIterator<Item = Entity<TextareaState>>,
        send: fn(&mut Self, &mut Window, &mut Context<Self>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for b in boxes {
            let sub = cx.subscribe_in(&b, window, move |p, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter {
                    secondary: true, ..
                } = ev
                {
                    send(p, window, cx);
                }
            });
            self.typed_subs.push(sub);
        }
    }

    /// The agent's draft, while it waits for me to post it.
    pub(super) fn reply_draft(&self) -> Option<String> {
        let task = self.task.as_ref()?;
        let waits = task.view.task.block == Some(BlockReason::ReplyDraft);
        let all = task.artifacts.iter();
        waits.then(|| {
            all.filter(|a| a.kind == ArtifactKind::Summary)
                .max_by_key(|a| a.created_at)
                .map(|a| a.content_md.clone())
                .unwrap_or_default()
        })
    }

    /// On each draw: the box with the draft in it. One I have edited is kept.
    pub(super) fn sync_post(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.reply_draft();
        let edited = self.post.as_ref().is_some_and(|p| p.edited(cx));
        if self.task.is_none() || edited || self.post.as_ref().map(|p| &p.draft) == draft.as_ref() {
            return;
        }
        self.post = draft.map(|draft| {
            let input = cx.new(|cx| {
                let mut s = TextareaState::new(window, cx).placeholder("The reply to post");
                s.set_value(draft.clone(), window, cx);
                s
            });
            crate::unsaved::watch_text(&input, self.on_this("a reply to a reviewer"), cx);
            Post { input, draft }
        });
        self.relisten = true;
    }

    /// Before a key sends the reply or my note: false when it was not on screen. It is now.
    pub(super) fn text_shown(&mut self, cx: &mut Context<Self>) -> bool {
        if self.tab == 0 {
            return true;
        }
        self.set_tab(0, cx);
        self.status = Some("Read the text that goes out, then press the key again".into());
        false
    }

    pub(super) fn has_note(&self, cx: &App) -> bool {
        self.reply.as_ref().is_some_and(|i| filled(i, cx))
    }

    /// The reply box's text as a note for the agent. It leaves the box, so it goes out once.
    pub(super) fn take_note(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let input = self.reply.take_if(|i| filled(i, cx))?;
        let note = input.read(cx).value().trim().to_owned();
        let (me, target) = (cx.entity().downgrade(), self.target.clone());
        // Emptying it needs the window, which is in an update now.
        cx.defer(move |cx| {
            let Some(me) = me.upgrade().filter(|p| p.read(cx).target == target) else {
                return;
            };
            let id: EntityId = me.entity_id();
            let emptied = cx.with_window(id, |w, cx| input.update(cx, |s, cx| s.clean(w, cx)));
            if emptied.is_some() {
                me.update(cx, |p, _| p.reply.get_or_insert(input).clone());
            }
        });
        Some(note)
    }

    /// `what`, and the task, row or PR it is on, for the "Not saved" question.
    pub(super) fn on_this(&self, what: &str) -> String {
        match self.heading().1 {
            Some(t) => format!("{what} on \"{t}\""),
            None => what.to_owned(),
        }
    }
}
