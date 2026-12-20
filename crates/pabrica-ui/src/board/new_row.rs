//! The new-row dialog: kind, title, details, repo, PR or work item link, where it starts, YOLO, hold.

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    ParentElement, Render, Styled, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use pabrica_core::{NewRow, PipelineTemplates, RepoId, RowKind, StartAt, TaskKind};

pub enum NewRowEvent {
    Create(Box<NewRow>),
    Cancel,
}

pub struct NewRowForm {
    kind: RowKind,
    title: Entity<InputState>,
    body: Entity<TextareaState>,
    link: Entity<InputState>,
    repos: Vec<RepoId>,
    repo: Option<RepoId>,
    start: StartAt,
    yolo: bool,
    hold: bool,
    /// The pipelines in use, for the Start choices.
    pipelines: PipelineTemplates,
    error: Option<String>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<NewRowEvent> for NewRowForm {}

impl Focusable for NewRowForm {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.title.focus_handle(cx)
    }
}

/// The built-in pipeline steps a feature or bug row can start at, in order.
pub fn start_steps(kind: RowKind) -> Vec<TaskKind> {
    start_steps_in(kind, &pabrica_core::default_pipelines())
}

/// The steps a feature or bug row can start at in `pipelines`. Other kinds start at the top.
pub fn start_steps_in(kind: RowKind, pipelines: &PipelineTemplates) -> Vec<TaskKind> {
    if !kind.takes_yolo() {
        return Vec::new();
    }
    pipelines
        .0
        .get(&kind)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.kind)
        .collect()
}

/// What the form's boxes and switches hold.
pub struct Fields<'a> {
    pub kind: RowKind,
    pub title: &'a str,
    pub body: &'a str,
    pub link: &'a str,
    pub repo: Option<RepoId>,
    pub start: StartAt,
    pub yolo: bool,
    pub hold: bool,
}

/// The row the form describes, or what is missing.
pub fn build_row(f: Fields) -> Result<NewRow, &'static str> {
    let Fields {
        kind,
        title,
        body,
        link,
        repo,
        start,
        yolo,
        hold,
    } = f;
    let (title, link) = (title.trim(), link.trim());
    if title.is_empty() && link.is_empty() {
        return Err("Give it a title, or paste a PR or work item link.");
    }
    let mut row = NewRow::new(kind, if title.is_empty() { link } else { title });
    row.body_md = body.trim().to_owned();
    row.url = (!link.is_empty()).then(|| link.to_owned());
    row.repo = repo;
    row.start = if start_steps(kind).is_empty() {
        StartAt::Auto
    } else {
        start
    };
    row.yolo = yolo && kind.takes_yolo();
    row.hold = hold;
    Ok(row)
}

impl NewRowForm {
    pub fn new(
        kind: RowKind,
        repos: Vec<RepoId>,
        repo: Option<RepoId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = cx.new(|cx| InputState::new(window, cx).placeholder("What is it?"));
        let body = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder("Details for the agents (optional)")
        });
        let link =
            cx.new(|cx| InputState::new(window, cx).placeholder("PR or work item URL (optional)"));
        title.update(cx, |s, cx| s.focus(window, cx));
        let enter = cx.subscribe_in(&title, window, |this, _, ev: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.submit(cx);
            }
        });
        Self {
            kind,
            title,
            body,
            link,
            repos,
            repo,
            start: StartAt::Auto,
            yolo: false,
            hold: false,
            pipelines: pabrica_core::default_pipelines(),
            error: None,
            _subs: vec![enter],
        }
    }

    /// Uses `pipelines` (the config's) for the Start choices.
    pub fn set_pipelines(&mut self, pipelines: PipelineTemplates) {
        self.pipelines = pipelines;
    }

    /// Fills the Link box, as when a link pasted in search starts the row.
    pub fn set_link(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let url = url.to_owned();
        self.link.update(cx, |s, cx| s.set_value(url, window, cx));
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let built = build_row(Fields {
            kind: self.kind,
            title: &self.title.read(cx).value(),
            body: &self.body.read(cx).value(),
            link: &self.link.read(cx).value(),
            repo: self.repo.clone(),
            start: self.start,
            yolo: self.yolo,
            hold: self.hold,
        });
        match built {
            Ok(row) => cx.emit(NewRowEvent::Create(Box::new(row))),
            Err(e) => {
                self.error = Some(e.into());
                cx.notify();
            }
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

    fn start_label(start: StartAt) -> String {
        match start {
            StartAt::Auto => "Auto: from the PR".into(),
            StartAt::Step(k) => format!("At {}", k.label()),
        }
    }
}

impl Render for NewRowForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut kinds = h_flex().gap_1().flex_wrap();
        // Only a PagerDuty poll makes an incident row.
        let manual = RowKind::ALL.into_iter().filter(|k| *k != RowKind::Incident);
        for (i, k) in manual.enumerate() {
            let b = Button::new(("nr-kind", i))
                .label(k.label())
                .small()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.kind = k;
                    this.start = StartAt::Auto;
                    cx.notify();
                }));
            kinds = kinds.child(if this_kind(self, k) {
                b.primary()
            } else {
                b.ghost()
            });
        }

        let me = cx.entity().downgrade();
        let repo_label = self
            .repo
            .as_ref()
            .map_or("No repo".to_owned(), |r| r.0.clone());
        let picks: Vec<Option<RepoId>> = std::iter::once(None)
            .chain(self.repos.iter().cloned().map(Some))
            .collect();
        let current = self.repo.clone();
        let repo = Button::new("nr-repo")
            .label(repo_label)
            .outline()
            .small()
            .dropdown_menu(move |mut menu, _, _| {
                for r in picks.clone() {
                    let label = r.as_ref().map_or("No repo".to_owned(), |r| r.0.clone());
                    let me = me.clone();
                    let pick = r.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(current == r).on_click(
                        move |_, _, cx| {
                            let _ = me.update(cx, |this, cx| {
                                this.repo = pick.clone();
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            });

        let steps = start_steps_in(self.kind, &self.pipelines);
        let mut col = v_flex()
            .gap_3()
            .p_4()
            .w_full()
            .child(div().text_lg().child("New row"))
            .child(Self::field("Kind", None, kinds, cx))
            .child(Self::field(
                "Title",
                Some("Leave it blank to use the linked PR's title, or the work item's."),
                Input::new(&self.title),
                cx,
            ))
            .child(Self::field(
                "Details",
                None,
                Textarea::new(&self.body).h(px(110.0)),
                cx,
            ))
            .child(Self::field(
                "Link",
                Some("A PR or work item this row is about."),
                Input::new(&self.link),
                cx,
            ));
        if !self.repos.is_empty() {
            col = col.child(Self::field("Repo", None, repo, cx));
        }
        if !steps.is_empty() {
            let me = cx.entity().downgrade();
            let current = self.start;
            let choices: Vec<StartAt> = std::iter::once(StartAt::Auto)
                .chain(steps.into_iter().map(StartAt::Step))
                .collect();
            let start = Button::new("nr-start")
                .label(Self::start_label(self.start))
                .outline()
                .small()
                .dropdown_menu(move |mut menu, _, _| {
                    for s in choices.clone() {
                        let me = me.clone();
                        menu = menu.item(
                            PopupMenuItem::new(Self::start_label(s))
                                .checked(current == s)
                                .on_click(move |_, _, cx| {
                                    let _ = me.update(cx, |this, cx| {
                                        this.start = s;
                                        cx.notify();
                                    });
                                }),
                        );
                    }
                    menu
                });
            col = col.child(Self::field(
                "Start",
                Some("For work already under way. Auto starts a draft PR at Review and a ready one at Human review. Picking a step marks the steps before it done."),
                start,
                cx,
            ));
        }
        let mut switches = h_flex().gap_6();
        if self.kind.takes_yolo() {
            switches = switches.child(
                Switch::new("nr-yolo")
                    .label("YOLO")
                    .checked(self.yolo)
                    .tooltip("Agents decide for you and list each call on a Signoff at the end")
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.yolo = *on;
                        cx.notify();
                    })),
            );
        }
        switches = switches.child(
            Switch::new("nr-hold")
                .label("Hold")
                .checked(self.hold)
                .tooltip("Added, but no agent starts on it until you release it")
                .on_click(cx.listener(|this, on: &bool, _, cx| {
                    this.hold = *on;
                    cx.notify();
                })),
        );
        col = col.child(switches);
        if let Some(e) = &self.error {
            col = col.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(e.clone()),
            );
        }
        col.child(
            h_flex()
                .gap_2()
                .justify_end()
                .child(
                    Button::new("nr-cancel")
                        .label("Cancel")
                        .ghost()
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(NewRowEvent::Cancel))),
                )
                .child(
                    Button::new("nr-create")
                        .label("Add row")
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                ),
        )
    }
}

fn this_kind(f: &NewRowForm, k: RowKind) -> bool {
    f.kind == k
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_builds_a_row_and_needs_a_title_or_a_link() {
        let blank = |kind| Fields {
            kind,
            title: "",
            body: "",
            link: "",
            repo: None,
            start: StartAt::Auto,
            yolo: false,
            hold: false,
        };
        let row = build_row(Fields {
            title: " Export ",
            body: "by month",
            repo: Some("app".into()),
            start: StartAt::Step(TaskKind::Develop),
            yolo: true,
            ..blank(RowKind::Feature)
        })
        .unwrap();
        assert_eq!(row.title, "Export");
        assert_eq!(row.body_md, "by month");
        assert_eq!(row.repo, Some("app".into()));
        assert_eq!(row.start, StartAt::Step(TaskKind::Develop));
        assert!(row.yolo);
        let url = "https://github.com/o/app/pull/7";
        let row = build_row(Fields {
            link: url,
            yolo: true,
            hold: true,
            ..blank(RowKind::Personal)
        })
        .unwrap();
        assert_eq!((row.title.as_str(), row.url.as_deref()), (url, Some(url)));
        assert!(!row.yolo, "only feature and bug rows take YOLO");
        assert!(row.hold);
        assert!(
            build_row(Fields {
                title: " ",
                ..blank(RowKind::Feature)
            })
            .is_err()
        );
    }

    #[test]
    fn only_rows_with_a_pipeline_offer_a_start_step() {
        assert_eq!(start_steps(RowKind::Feature)[0], TaskKind::Research);
        assert!(start_steps(RowKind::Bug).contains(&TaskKind::Fix));
        assert!(start_steps(RowKind::Personal).is_empty());
        assert!(start_steps(RowKind::PrReview).is_empty());
    }
}
