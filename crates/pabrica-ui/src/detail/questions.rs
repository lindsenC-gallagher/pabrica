//! Several questions from one agent, each answered in its own box (T76).

use gpui::{AppContext, Context, Entity, ParentElement, Styled, Subscription, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use pabrica_core::{BlockReason, Command, QuestionItem};

use super::{DetailPane, DetailTarget};

/// The answer boxes of the open task's questions, rebuilt when the questions change.
#[derive(Default)]
pub(super) struct Answers {
    key: String,
    pub boxes: Vec<Entity<TextareaState>>,
    _subs: Vec<Subscription>,
}

/// The reply to the agent: one numbered line per question.
pub(super) fn compose(items: &[QuestionItem], answers: &[String]) -> String {
    let mut out = String::from("My answers, by question number:\n");
    for (n, q) in items.iter().enumerate() {
        let a = answers.get(n).map_or("", |a| a.trim());
        let line = match (a, &q.recommended) {
            ("", Some(r)) => format!("Use your recommendation ({r})."),
            ("", None) => "No answer: use your best judgement.".to_owned(),
            (a, _) if a.ends_with('?') => {
                format!("Clarifying question, answer it and ask again: {a}")
            }
            (a, _) => a.to_owned(),
        };
        out.push_str(&format!("\n{}. {line}", n + 1));
    }
    out
}

impl DetailPane {
    fn open_questions(&self) -> &[QuestionItem] {
        match self.task.as_ref().and_then(|t| t.view.task.block.as_ref()) {
            Some(BlockReason::Question { questions, .. }) => questions,
            _ => &[],
        }
    }

    /// Makes one box per open question, keeping what was typed while they stay the same.
    pub(super) fn answer_boxes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Until the task is in, its questions are not known, and boxes may have come back for them.
        if self.task.is_none() {
            return;
        }
        let items = self.open_questions().to_vec();
        let key = match &self.target {
            DetailTarget::Task(id) => format!("{id}\n{}", QuestionItem::as_markdown("", &items)),
            _ => String::new(),
        };
        if key == self.answers.key {
            return;
        }
        let mut answers = Answers {
            key,
            ..Default::default()
        };
        for q in &items {
            let hint = match &q.recommended {
                Some(r) => format!("Answer, or ask a question back. Blank takes: {r}"),
                None => "Answer, or ask a question back".to_owned(),
            };
            let input = cx.new(|cx| TextareaState::new(window, cx).placeholder(hint));
            crate::unsaved::watch_text(&input, "an answer to the agent", cx);
            answers._subs.push(cx.subscribe_in(
                &input,
                window,
                |this, _, ev: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter {
                        secondary: true, ..
                    } = ev
                    {
                        this.send_answers(window, cx);
                    }
                },
            ));
            answers.boxes.push(input);
        }
        self.answers = answers;
    }

    pub(super) fn send_answers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let DetailTarget::Task(id) = self.target.clone() else {
            return;
        };
        let items = self.open_questions().to_vec();
        let texts: Vec<String> = (self.answers.boxes.iter())
            .map(|b| b.read(cx).value().to_string())
            .collect();
        for b in self.answers.boxes.clone() {
            b.update(cx, |s, cx| s.clean(window, cx));
        }
        let text = compose(&items, &texts);
        self.run(vec![Command::TaskReply { id, text }], "Answers sent", cx);
        cx.emit(super::DetailEvent::FocusBoard);
    }
}

/// Each question with its own answer box, and one Send for all of them.
pub(super) fn form(
    pane: &DetailPane,
    actions: gpui::Div,
    cx: &mut Context<DetailPane>,
) -> gpui::Div {
    let theme = cx.theme().clone();
    let items = pane.open_questions();
    let mut list = v_flex().w_full().gap_3();
    for (n, (q, b)) in items.iter().zip(&pane.answers.boxes).enumerate() {
        list = list.child(
            v_flex()
                .gap_1()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("Question {} of {}", n + 1, items.len())),
                )
                .child(super::views::markdown(
                    pane,
                    format!("question-{n}"),
                    &q.question,
                    cx,
                ))
                .child(Textarea::new(b).h(px(56.0))),
        );
    }
    let send = Button::new("send-answers")
        .label("Send answers")
        .small()
        .primary()
        .child(crate::keymap::key_hint("Ctrl+Enter"))
        .tooltip("A blank box takes the recommendation; one ending in ? asks the agent back")
        .on_click(cx.listener(|this, _, window, cx| this.send_answers(window, cx)));
    h_flex().child(
        v_flex()
            .w_full()
            .gap_2()
            .child(actions)
            .child(list)
            .child(h_flex().justify_end().child(send)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(rec: Option<&str>) -> QuestionItem {
        QuestionItem {
            question: "Which one?".into(),
            recommended: rec.map(Into::into),
        }
    }

    #[test]
    fn blank_takes_the_recommendation_and_a_question_asks_back() {
        let items = [q(Some("A")), q(None), q(Some("B")), q(None)];
        let answers = [
            "".into(),
            "  ".into(),
            "What is B?".into(),
            "C, but keep X".into(),
        ];
        assert_eq!(
            compose(&items, &answers),
            "My answers, by question number:\n\
             \n1. Use your recommendation (A).\
             \n2. No answer: use your best judgement.\
             \n3. Clarifying question, answer it and ask again: What is B?\
             \n4. C, but keep X"
        );
    }
}
