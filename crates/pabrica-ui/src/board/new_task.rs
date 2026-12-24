//! The new-task dialog: a title, a prompt for the agent, and who does it.

use crate::form_frame::form_frame;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, Styled, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, Sizable, v_flex};
use pabrica_core::{Agent, AgentId, NewTask, RowId};

pub enum NewTaskEvent {
    Create(Box<NewTask>),
    Cancel,
}

pub struct NewTaskForm {
    row: RowId,
    row_title: String,
    title: Entity<InputState>,
    prompt: Entity<TextareaState>,
    /// `None` lets any free agent take it.
    assignee: Option<AgentId>,
    /// Me first, then each enabled agent.
    picks: Vec<(AgentId, String)>,
    error: Option<String>,
    /// Has the keys after Esc in a box.
    pub(super) rest: FocusHandle,
    _subs: Vec<Subscription>,
}

impl EventEmitter<NewTaskEvent> for NewTaskForm {}

impl Focusable for NewTaskForm {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.prompt.focus_handle(cx)
    }
}

/// The task from the dialog's fields, or why it cannot be made. A blank title takes the
/// prompt's first line, so a prompt alone is enough.
pub fn build_task(
    row: RowId,
    title: &str,
    prompt: &str,
    assignee: Option<AgentId>,
) -> Result<NewTask, &'static str> {
    let prompt = prompt.trim();
    let title = match title.trim() {
        "" => prompt.lines().next().unwrap_or("").trim(),
        t => t,
    };
    if title.is_empty() {
        return Err("Write a prompt or a title.");
    }
    let mut t = NewTask::manual(row, title);
    t.body_md = prompt.to_owned();
    t.assignee = assignee;
    Ok(t)
}

impl NewTaskForm {
    pub fn new(
        row: RowId,
        row_title: String,
        agents: &[Agent],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Short name (optional: the prompt's first line)")
        });
        let prompt = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("What should the agent do? It runs in the row's worktree.")
        });
        crate::unsaved::watch_text(&title, "a new task", cx);
        crate::unsaved::watch_text(&prompt, "a new task", cx);
        let submit = |this: &mut Self,
                      _: &Entity<_>,
                      ev: &InputEvent,
                      _: &mut Window,
                      cx: &mut Context<Self>| {
            if let InputEvent::PressEnter {
                secondary: true, ..
            } = ev
            {
                this.submit(cx);
            }
        };
        let subs = vec![
            cx.subscribe_in(&prompt, window, submit),
            cx.subscribe_in(&title, window, |this, _, ev: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.submit(cx);
                }
            }),
        ];
        let picks = std::iter::once((AgentId::me(), "Me".to_owned()))
            .chain(
                agents
                    .iter()
                    .filter(|a| a.enabled && a.id != AgentId::me())
                    .map(|a| (a.id.clone(), a.name.clone())),
            )
            .collect();
        Self {
            row,
            row_title,
            title,
            prompt,
            assignee: None,
            picks,
            error: None,
            rest: cx.focus_handle(),
            _subs: subs,
        }
    }

    pub fn has_text(&self, cx: &App) -> bool {
        !self.title.read(cx).value().trim().is_empty()
            || !self.prompt.read(cx).value().trim().is_empty()
    }

    /// Call it once the dialog is open: that takes the keys.
    pub fn focus_box(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt.update(cx, |s, cx| s.focus(window, cx));
    }

    pub(super) fn submit(&mut self, cx: &mut Context<Self>) {
        let built = build_task(
            self.row.clone(),
            &self.title.read(cx).value(),
            &self.prompt.read(cx).value(),
            self.assignee.clone(),
        );
        match built {
            Ok(t) => cx.emit(NewTaskEvent::Create(Box::new(t))),
            Err(e) => {
                self.error = Some(e.into());
                cx.notify();
            }
        }
    }

    fn who(&self) -> String {
        match &self.assignee {
            None => "Any free agent".into(),
            Some(id) => self
                .picks
                .iter()
                .find(|(a, _)| a == id)
                .map_or(id.0.clone(), |(_, n)| n.clone()),
        }
    }

    fn field(label: &str, help: Option<&str>, control: impl IntoElement, cx: &App) -> gpui::Div {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_1()
            .child(div().text_sm().child(label.to_owned()))
            .child(control)
            .children(help.map(|h| div().text_xs().text_color(muted).child(h.to_owned())))
    }
}

impl Render for NewTaskForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity().downgrade();
        let current = self.assignee.clone();
        let choices: Vec<(Option<AgentId>, String)> =
            std::iter::once((None, "Any free agent".to_owned()))
                .chain(
                    self.picks
                        .iter()
                        .map(|(id, n)| (Some(id.clone()), n.clone())),
                )
                .collect();
        let who = Button::new("nt-who")
            .debug_selector(|| "form-last".into())
            .label(self.who())
            .outline()
            .small()
            .dropdown_menu(move |mut menu, _, _| {
                for (id, name) in choices.clone() {
                    let me = me.clone();
                    let checked = current == id;
                    menu = menu.item(PopupMenuItem::new(name).checked(checked).on_click(
                        move |_, _, cx| {
                            let _ = me.update(cx, |this, cx| {
                                this.assignee = id.clone();
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            });
        let col = v_flex()
            .gap_3()
            .p_4()
            .w_full()
            .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
                if crate::kept::sends(ev, window, cx) {
                    cx.stop_propagation();
                    this.submit(cx);
                }
            }))
            .child(crate::kept::form_title("New task", &self.rest, window, cx))
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("On: {}", self.row_title)),
            )
            .child(Self::field(
                "Prompt",
                Some("Ctrl+Enter adds the task."),
                Textarea::new(&self.prompt).h(px(220.0)),
                cx,
            ))
            .child(Self::field("Title", None, Input::new(&self.title), cx))
            .child(Self::field(
                "Who",
                Some("Me waits until you start it. Any other choice runs the prompt as soon as an agent is free."),
                who,
                cx,
            ));
        let buttons = vec![
            Button::new("nt-cancel")
                .label("Cancel")
                .child(crate::keymap::key_hint("Esc"))
                .ghost()
                .on_click(cx.listener(|_, _, _, cx| cx.emit(NewTaskEvent::Cancel)))
                .into_any_element(),
            Button::new("nt-create")
                .label("Add task")
                .child(crate::keymap::key_hint("Ctrl+Enter"))
                .primary()
                .on_click(cx.listener(|this, _, _, cx| this.submit(cx)))
                .into_any_element(),
        ];
        let error = self.error.as_deref();
        form_frame(col, error, buttons, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_alone_makes_a_task_titled_by_its_first_line() {
        let t = build_task("r".into(), " ", "Post the docs\nto the wiki", None).unwrap();
        assert_eq!(t.title, "Post the docs");
        assert_eq!(t.body_md, "Post the docs\nto the wiki");
        assert_eq!(t.kind, pabrica_core::TaskKind::Manual);
    }

    #[test]
    fn a_title_wins_and_an_empty_dialog_is_refused() {
        let t = build_task("r".into(), "Docs", "do it", Some(AgentId::me())).unwrap();
        assert_eq!(
            (t.title.as_str(), t.assignee),
            ("Docs", Some(AgentId::me()))
        );
        assert!(build_task("r".into(), "", "  ", None).is_err());
    }
}
