//! The Inbox page: gh-plus's views in one place. PRs coloured by what they need from you, the
//! checks on your own TFS items with their fixes, and the robot's job list.

use gpui::{
    App, Context, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window, div, prelude::*,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputState};
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use pabrica_core::ghplus::{InboxColour, InboxPr, Job, RobotJobs, WiCheck, WiCheckKind};
use pabrica_core::{Command, EngineHandle, EntityRef, Reply, Route};

pub const CONTEXT: &str = "InboxPage";

/// Asks the shell to go somewhere: a PR opens in the detail pane.
pub enum InboxEvent {
    Go(Route),
}

impl gpui::EventEmitter<InboxEvent> for InboxPage {}

pub struct InboxPage {
    engine: EngineHandle,
    focus: FocusHandle,
    prs: Vec<InboxPr>,
    checks: Option<Result<Vec<WiCheck>, String>>,
    jobs: Option<RobotJobs>,
    /// The size typed for each estimate check, by check key.
    sizes: Vec<(String, gpui::Entity<InputState>)>,
    note: Option<String>,
}

impl InboxPage {
    pub fn new(engine: EngineHandle, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut page = Self {
            engine,
            focus: cx.focus_handle(),
            prs: Vec::new(),
            checks: None,
            jobs: None,
            sizes: Vec::new(),
            note: None,
        };
        page.refresh(cx);
        page
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let prs = engine.call(Command::InboxGet).await;
            let jobs = engine.call(Command::RobotJobs).await;
            let checks = engine.call(Command::WorkItemChecks).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(Reply::Inbox(p)) = prs {
                    this.prs = p;
                }
                if let Ok(Reply::Jobs(j)) = jobs {
                    this.jobs = Some(*j);
                }
                this.checks = Some(match checks {
                    Ok(Reply::WorkItemChecks(c)) => Ok(c),
                    Ok(_) => Ok(Vec::new()),
                    Err(e) => Err(e.message),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn fix(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
        let size = self
            .sizes
            .iter()
            .find(|(k, _)| *k == key)
            .and_then(|(_, i)| i.read(cx).value().trim().parse::<f64>().ok());
        let _ = window;
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let r = engine.call(Command::WorkItemFix { key, size }).await;
            let _ = this.update(cx, |this, cx| {
                this.note = r.err().map(|e| e.message);
                this.refresh(cx);
            });
        })
        .detach();
    }

    fn size_input(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Entity<InputState> {
        if let Some((_, i)) = self.sizes.iter().find(|(k, _)| k == key) {
            return i.clone();
        }
        let i = cx.new(|cx| InputState::new(window, cx).placeholder("Size"));
        self.sizes.push((key.to_owned(), i.clone()));
        i
    }
}

impl Focusable for InboxPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The colour's meaning, worst first, as the legend shows it.
pub fn colour_help(c: InboxColour) -> &'static str {
    match c {
        InboxColour::Reset => "your approval was dropped",
        InboxColour::Responded => "someone answered you",
        InboxColour::Waiting => "waits on your review",
        InboxColour::Failing => "checks fail",
        InboxColour::Conflict => "has conflicts",
        InboxColour::Changes => "changes requested",
        InboxColour::Approved => "approved",
        InboxColour::Done => "ready to merge",
        InboxColour::Quiet => "nothing to do",
    }
}

fn swatch(c: InboxColour, cx: &App) -> gpui::Hsla {
    let t = cx.theme();
    match c {
        InboxColour::Reset | InboxColour::Failing | InboxColour::Conflict => t.danger,
        InboxColour::Responded | InboxColour::Changes => t.warning,
        InboxColour::Waiting => t.info,
        InboxColour::Approved | InboxColour::Done => t.success,
        InboxColour::Quiet => t.muted_foreground,
    }
}

fn heading(text: String) -> gpui::Div {
    div()
        .pt_2()
        .text_sm()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(text)
}

fn job_list(jobs: &[Job], id: &'static str, cx: &App) -> gpui::Div {
    let theme = cx.theme();
    let mut list = v_flex().gap_0p5();
    if jobs.is_empty() {
        return list.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("None."),
        );
    }
    for (i, j) in jobs.iter().enumerate() {
        list = list.child(
            h_flex()
                .id((id, i))
                .gap_2()
                .text_sm()
                .child(j.title.clone())
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(j.row_title.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(j.detail.clone()),
                ),
        );
    }
    list
}

impl Render for InboxPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut page = v_flex()
            .id("inbox-page")
            .size_full()
            .p_3()
            .gap_1()
            .overflow_y_scroll()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .child(
                h_flex()
                    .gap_2()
                    .child(div().text_lg().child("Inbox"))
                    .child(
                        Button::new("inbox-refresh")
                            .label("Refresh")
                            .small()
                            .ghost()
                            .on_click(cx.listener(|p, _, _, cx| p.refresh(cx))),
                    ),
            );
        if let Some(n) = &self.note {
            page = page.child(div().text_xs().text_color(theme.danger).child(n.clone()));
        }

        page = page.child(heading(format!("Pull requests ({})", self.prs.len())));
        for (i, p) in self.prs.iter().enumerate() {
            let target = EntityRef::Pr(p.pr.clone());
            let colour = swatch(p.colour, cx);
            let mut line = h_flex()
                .id(("inbox-pr", i))
                .gap_2()
                .px_1()
                .rounded_sm()
                .text_sm()
                .cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .border_l_4()
                .border_color(colour)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(InboxEvent::Go(Route::Entity(target.clone())))
                }))
                .child(format!("{}#{}", p.pr.repo, p.pr.number))
                .child(div().flex_1().truncate().child(p.title.clone()))
                .child(
                    div()
                        .text_xs()
                        .text_color(colour)
                        .child(colour_help(p.colour)),
                );
            if p.draft {
                line = line.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("draft"),
                );
            }
            if let Some(base) = &p.stacked_on {
                line = line.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("stacked on {base}")),
                );
            }
            page = page.child(line);
        }

        page = page.child(heading("My TFS items".into()));
        match &self.checks {
            None => page = page.child(div().text_xs().child("Checking...")),
            Some(Err(e)) => {
                page = page.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(e.clone()),
                )
            }
            Some(Ok(c)) if c.is_empty() => {
                page = page.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Nothing to fix."),
                )
            }
            Some(Ok(checks)) => {
                for (i, c) in checks.clone().into_iter().enumerate() {
                    let key = c.key.clone();
                    let mut line = h_flex()
                        .id(("inbox-wi", i))
                        .gap_2()
                        .text_sm()
                        .child(format!("AB#{} {}", c.id, c.title))
                        .child(div().text_xs().text_color(theme.warning).child(c.text()));
                    if matches!(c.kind, WiCheckKind::Estimate) {
                        let input = self.size_input(&key, window, cx);
                        line = line.child(div().w_16().child(Input::new(&input).small()));
                    }
                    line = line.child(
                        Button::new(("inbox-wi-fix", i))
                            .label("Fix")
                            .xsmall()
                            .on_click(cx.listener(move |p, _, w, cx| p.fix(key.clone(), w, cx))),
                    );
                    page = page.child(line);
                }
            }
        }

        if let Some(j) = &self.jobs {
            page = page
                .child(heading(format!("Working now ({})", j.running.len())))
                .child(job_list(&j.running, "inbox-run", cx))
                .child(heading(format!(
                    "Waiting on you ({})",
                    j.waiting_on_me.len()
                )))
                .child(job_list(&j.waiting_on_me, "inbox-wait", cx))
                .child(heading(format!("Done lately ({})", j.done.len())))
                .child(job_list(&j.done, "inbox-done", cx));
        }
        page.child(
            div()
                .pt_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("The same views run on github.com and TFS through pabrica's browser extension: see extension/README.md."),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_colour_says_what_it_means() {
        use InboxColour::*;
        for c in [
            Reset, Responded, Waiting, Failing, Conflict, Changes, Approved, Done, Quiet,
        ] {
            assert!(!colour_help(c).is_empty());
        }
    }
}
