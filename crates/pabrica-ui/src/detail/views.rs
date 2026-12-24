//! Task and row detail content.

use super::caret::words;
use gpui::{
    AnyElement, Context, Div, Entity, Hsla, InteractiveElement, IntoElement, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::text::TextView;
use gpui_component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use pabrica_core::{
    Agent, AgentId, AgentRole, BlockReason, ReplyPost, SessionState, Task, TaskKind, TaskStatus,
    role_for,
};

use super::drawn::{buttons_id, drawn, permission_id};
use super::session::{LineKind, lines};
use super::typed::{MY_NOTE, MY_REPLY};
use super::{
    DetailEvent, DetailPane, DetailTarget, ROW_TAB_PR, ROW_TAB_TERMINAL, ROW_TAB_TIMELINE,
    ROW_TAB_WI, remote, timeline,
};
use crate::theme::status_color;

pub(super) fn chip(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .px_1p5()
        .rounded_sm()
        .border_1()
        .border_color(color)
        .text_xs()
        .text_color(color)
        .child(words(text.into()))
}

/// One line that ends in "..." when the pane is too narrow, with the full text in its tooltip.
pub(crate) fn one_line(text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    let full = text.clone();
    div()
        .id(text.clone())
        .min_w_0()
        .max_w_full()
        .truncate()
        .tooltip(move |w, cx| {
            let full = full.clone();
            let words = move |_: &mut _, _: &mut _| {
                let text = div().max_w(px(480.)).child(full.clone());
                text.debug_selector(|| "full-text".into())
            };
            gpui_component::tooltip::Tooltip::element(words).build(w, cx)
        })
        .child(words(text))
}

/// [`chip`] for a name that can be long.
pub(super) fn long_chip(text: impl Into<SharedString>, color: Hsla) -> Stateful<Div> {
    let text = text.into();
    one_line(text.clone())
        .debug_selector(move || format!("chip-{text}"))
        .px_1p5()
        .rounded_sm()
        .border_1()
        .border_color(color)
        .text_xs()
        .text_color(color)
}

/// The Assignee menu: who a task can go to. Approvals and merges are only ever mine.
pub(crate) fn assign_choices(roster: &[Agent], kind: TaskKind) -> Vec<(String, Option<AgentId>)> {
    if kind.runs_remotely() {
        return Vec::new();
    }
    if role_for(kind) == AgentRole::Human {
        return vec![("Me".into(), Some(AgentId::me()))];
    }
    let agents = roster.iter().filter(|a| a.enabled).map(|a| {
        let label = if a.id.is_me() {
            "Me (no agent picks it up)".to_owned()
        } else {
            // Name only: model and effort are set per task, not per agent (2026-12-21).
            a.name.clone()
        };
        (label, Some(a.id.clone()))
    });
    std::iter::once(("Let pabrica pick".to_owned(), None))
        .chain(agents)
        .collect()
}

/// The open tasks a task waits on, as "Title (Status)", for the "Waits on" chip.
pub(super) fn waits_on(deps: &[Task]) -> Vec<(pabrica_core::TaskId, String)> {
    deps.iter()
        .filter(|t| t.is_open())
        .map(|t| (t.id.clone(), format!("{} ({})", t.title, t.status.label())))
        .collect()
}

/// A section heading; it marks its place so `}` and `{` can jump to it.
pub(super) fn section(title: &'static str, cx: &Context<DetailPane>) -> Div {
    let pane = cx.entity().downgrade();
    let mark = gpui::canvas(
        move |b, _, cx| {
            let _ = pane.update(cx, |p, _| p.heads.push(b.top()));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full();
    div()
        .pt_3()
        .pb_1()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(div().relative().child(words(title)).child(mark))
}

pub(super) fn markdown(
    pane: &DetailPane,
    id: impl Into<SharedString>,
    text: &str,
    cx: &Context<DetailPane>,
) -> AnyElement {
    markdown_with(pane, id, text, None, cx)
}

/// Markdown whose web images load through `images` (a PR, issue or work item body).
pub(super) fn markdown_with(
    pane: &DetailPane,
    id: impl Into<SharedString>,
    text: &str,
    images: Option<&crate::markdown::RemoteImages>,
    cx: &Context<DetailPane>,
) -> AnyElement {
    if text.trim().is_empty() {
        return div()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(words("Nothing written yet."))
            .into_any_element();
    }
    let id: SharedString = id.into();
    // CRLF bodies (GitHub, ADO) would otherwise show a blank line between code lines.
    let text = &text.replace("\r\n", "\n");
    // A block with a state of its own: the character cursor reads where its text painted.
    let view = match pane.chars.docs.borrow_mut().view_for(id.clone(), text) {
        Some(state) => TextView::new(&state).selectable(true),
        None => TextView::markdown(id, text.clone()).selectable(true),
    }
    .style(crate::markdown::code_style());
    // Without a handler gpui opens any scheme with ShellExecute (file://, ms-*): route through the policy.
    let view = view.on_link_click(|url, ev, _, cx| crate::webview::open_click(url, ev, cx));
    match images {
        Some(i) => view.image_source(i.resolver()).into_any_element(),
        None => view.into_any_element(),
    }
}

impl DetailPane {
    /// The kind and title the header shows; the title is `None` until a task or row loads.
    pub fn heading(&self) -> (&'static str, Option<String>) {
        match &self.target {
            DetailTarget::Task(_) => (
                "Task",
                self.task.as_ref().map(|t| t.view.task.title.clone()),
            ),
            DetailTarget::Row(_) => ("Row", self.row.as_ref().map(|r| r.view.row.title.clone())),
            DetailTarget::Pr(pr) => (
                "Pull request",
                Some(
                    self.pr_snap
                        .as_ref()
                        .map_or_else(|| format!("#{}", pr.number), |p| p.title.clone()),
                ),
            ),
            DetailTarget::WorkItem(wi) => (
                "Work item",
                Some(
                    self.wi_snap
                        .as_ref()
                        .map_or_else(|| format!("AB#{}", wi.id), |w| w.title.clone()),
                ),
            ),
        }
    }
}

/// The task's or row's `T42` / `R7`; a click copies it, so I can paste it to Claude Code.
fn copy_ref(text: String) -> impl IntoElement {
    let copy = text.clone();
    div()
        .id("detail-short-ref")
        .cursor_pointer()
        .hover(|s| s.underline())
        .tooltip(|window, cx| {
            gpui_component::tooltip::Tooltip::new("Copy the short ref").build(window, cx)
        })
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone()))
        })
        .child(text)
}

impl DetailPane {
    /// `T42` or `R7` once the task or row has loaded.
    pub fn short_ref(&self) -> Option<String> {
        match &self.target {
            DetailTarget::Task(_) => self.task.as_ref().map(|t| t.view.task.short_ref()),
            DetailTarget::Row(_) => self.row.as_ref().map(|r| r.view.row.short_ref()),
            _ => None,
        }
    }
}

pub(super) fn header(pane: &DetailPane, cx: &mut Context<DetailPane>) -> impl IntoElement {
    let theme = cx.theme().clone();
    let (kind, title) = pane.heading();
    // The row pane's YOLO chip toggles like the board's (U9).
    let yolo = match (&pane.target, &pane.row) {
        (DetailTarget::Row(_), Some(r)) if r.view.row.kind.takes_yolo() => {
            let on = r.view.row.yolo;
            let (text, color) = crate::board::yolo_chip(on, &theme);
            let fill = if on {
                color.opacity(0.15)
            } else {
                gpui::transparent_black()
            };
            Some(
                chip(text, color)
                    .bg(fill)
                    .mt_1()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(crate::board::yolo_key())
                    .debug_selector(|| "detail-yolo-chip".into())
                    .id("detail-yolo")
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_yolo(cx))),
            )
        }
        _ => None,
    };
    // The title takes its own full-width line under the buttons, so a long one never squeezes.
    let title_el = match (&pane.title_edit, &pane.target) {
        (Some(input), _) => Input::new(input).into_any_element(),
        (None, DetailTarget::Row(_)) if pane.row.is_some() => div()
            .id("detail-title")
            .text_lg()
            .cursor_text()
            .hover(|s| s.bg(theme.muted))
            .rounded_sm()
            .tooltip(|w, cx| {
                let key = super::key_of(&crate::keymap::detail::Edit, cx);
                gpui_component::tooltip::Tooltip::new(format!(
                    "Click or press {key} to edit the title"
                ))
                .build(w, cx)
            })
            .on_click(cx.listener(|this, _, window, cx| this.edit_title(window, cx)))
            .child(title.unwrap_or_default())
            .into_any_element(),
        _ => div()
            .text_lg()
            .child(title.unwrap_or_else(|| "Loading...".into()))
            .into_any_element(),
    };
    // Wraps in a narrow pane, so the icons beside it always show.
    let about = h_flex()
        .flex_1()
        .min_w_0()
        .flex_wrap()
        .gap_x_1()
        .child(
            h_flex()
                .gap_2()
                .pt_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .debug_selector(|| "detail-ref".into())
                .child(kind)
                .children(pane.short_ref().map(copy_ref)),
        )
        .child(div().flex_1())
        .children(yolo)
        .children(row_agent_button(pane, cx))
        .children(
            pane.row
                .as_ref()
                .filter(|r| matches!(pane.target, DetailTarget::Row(_)) && r.view.row.is_open())
                .map(|_| {
                    Button::new("detail-close-row")
                        .label("Close row")
                        .child(crate::keymap::key_hint("Shift+X"))
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, window, cx| this.close_row(window, cx)))
                }),
        );
    let icons = h_flex()
        .flex_none()
        .gap_1()
        .debug_selector(|| "detail-icons".into())
        .children(matches!(pane.target, DetailTarget::Row(_)).then(|| {
            Button::new("detail-files")
                .icon(gpui_component::Icon::new(gpui_kit_assets::IconName::Folder))
                .small()
                .ghost()
                .tooltip("The row's files in a tab  F")
                .on_click(cx.listener(|this, _, _, cx| this.open_files(cx)))
        }))
        .child(open_button(pane, cx))
        .child(crate::panel::modal_button("detail-modal", cx))
        // In a tab or beside a page it is always docked.
        .children((!pane.fill).then(|| crate::panel::pin_button(crate::panel::Side::Detail, cx)))
        .child(
            Button::new("detail-close")
                .icon(gpui_component::IconName::Close)
                .small()
                .ghost()
                .tooltip("Close  Esc")
                .on_click(cx.listener(|_, _, _, cx| cx.emit(DetailEvent::Close))),
        );
    v_flex()
        .p_3()
        .gap_1()
        .border_b_1()
        .border_color(theme.border)
        .debug_selector(|| "detail-header".into())
        .child(h_flex().gap_2().items_start().child(about).child(icons))
        .child(
            div()
                .w_full()
                .debug_selector(|| "detail-title-line".into())
                .child(title_el),
        )
}

pub(super) fn tab_bar(pane: &DetailPane, cx: &mut Context<DetailPane>) -> impl IntoElement {
    let tabs = pane.target.tabs();
    // Wraps so the last tab is not cut off in a narrow pane.
    let mut bar = h_flex()
        .flex_wrap()
        .px_2()
        .gap_x_1()
        .border_b_1()
        .border_color(cx.theme().border);
    if tabs.len() < 2 {
        return bar;
    }
    for (i, name) in tabs.iter().enumerate() {
        let selected = i == pane.tab;
        let mut b = Button::new(("detail-tab", i))
            .label(*name)
            .small()
            .tooltip(format!("{name}  ([ previous tab, ] next tab)"))
            .on_click(cx.listener(move |this, _, _, cx| this.set_tab(i, cx)));
        b = if selected { b.primary() } else { b.ghost() };
        bar = bar.child(div().py_1().child(b));
    }
    bar
}

// ---- Task ----

pub(super) fn task_body(
    pane: &DetailPane,
    reply: Option<Entity<TextareaState>>,
    cx: &mut Context<DetailPane>,
) -> AnyElement {
    let Some(_) = &pane.task else {
        return div().child(words("Loading...")).into_any_element();
    };
    match pane.tab {
        0 => task_overview(pane, reply, cx).into_any_element(),
        1 => task_session(pane, cx).into_any_element(),
        _ => task_terminal(pane, cx),
    }
}

fn row_terminal(pane: &DetailPane, cx: &mut Context<DetailPane>) -> AnyElement {
    if pane.terminal().is_some() {
        return task_terminal(pane, cx);
    }
    v_flex()
        .gap_2()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(words("Ctrl+T opens a shell in this row's worktree."))
        .children(runs_in(pane))
        .child(
            h_flex().child(
                Button::new("open-shell")
                    .label("Open shell")
                    .small()
                    .child(crate::keymap::key_hint("Ctrl+T"))
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| this.open_shell(window, cx))),
            ),
        )
        .into_any_element()
}

/// "In dev container" or "On host: why", for the Session and Terminal tabs.
fn runs_in(pane: &DetailPane) -> Option<&'static str> {
    let task = pane.task.as_ref().and_then(|t| t.runs_in);
    task.or_else(|| pane.row.as_ref().and_then(|r| r.runs_in))
        .map(pabrica_core::RunsIn::label)
}

fn task_terminal(pane: &DetailPane, cx: &mut Context<DetailPane>) -> AnyElement {
    let has_session = pane.task.as_ref().is_some_and(|t| t.session.is_some());
    let Some(term) = pane.terminal().cloned() else {
        let in_tab = pane.in_own_tab(cx).is_some();
        let hand_back = pane.mine().then(|| {
            Button::new("hand-back-closed")
                .debug_selector(|| "hand-back-closed".into())
                .label("Hand back")
                .child(crate::keymap::key_hint("Ctrl+Shift+H"))
                .small()
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| this.hand_back(cx)))
        });
        return v_flex()
            .gap_2()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(words(if in_tab {
                "You have this session, in a tab of its own."
            } else if pane.mine() {
                "You have this session, but it is not open in a terminal."
            } else if has_session {
                "Take over runs `claude --resume` on this session in a terminal you can type in."
            } else {
                "This task has no session yet, so there is nothing to take over."
            }))
            .children(runs_in(pane))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("take-over-tab")
                            .label(if in_tab {
                                "Go to its tab"
                            } else if pane.mine() {
                                "Try again"
                            } else {
                                "Take over"
                            })
                            .child(crate::keymap::key_hint("Ctrl+Shift+T"))
                            .small()
                            .primary()
                            .disabled(!has_session)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.take_over(window, cx)),
                            ),
                    )
                    .children(hand_back),
            )
            .into_any_element();
    };
    v_flex()
        .size_full()
        .child(
            h_flex()
                .px_2()
                .py_1()
                .gap_2()
                .justify_between()
                // The button goes under the line in a narrow pane, so the line can be read.
                .flex_wrap()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(div().flex_1().min_w(px(240.)).child({
                    let (what, more) = if pane.shell() {
                        ("A shell in this row's worktree.", "Close ends it.")
                    } else {
                        (
                            "You have this session.",
                            "Hand back lets the agent carry on.",
                        )
                    };
                    one_line(match runs_in(pane) {
                        Some(w) => format!("{what} {w}. {more}"),
                        None => format!("{what} {more}"),
                    })
                    .debug_selector(|| "terminal-line".into())
                }))
                .child(
                    Button::new("hand-back")
                        .label(if pane.shell() {
                            "Close shell"
                        } else {
                            "Hand back"
                        })
                        .child(crate::keymap::key_hint("Ctrl+Shift+T"))
                        .small()
                        .ghost()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.leave_terminal(window, cx)),
                        ),
                ),
        )
        .child(
            div()
                .debug_selector(|| "detail-terminal".into())
                .flex_1()
                .min_h_0()
                .child(term),
        )
        .into_any_element()
}

/// "Assignee: X" with a menu to pick someone else (`task.assign`).
fn assignee_menu(pane: &DetailPane, cx: &mut Context<DetailPane>) -> AnyElement {
    let Some(t) = &pane.task else {
        return div().into_any_element();
    };
    let label = format!(
        "Assignee: {}",
        t.view.assignee_name.as_deref().unwrap_or("nobody yet")
    );
    let choices = assign_choices(&t.roster, t.view.task.kind);
    if choices.is_empty() || !t.view.task.is_open() {
        return long_chip(label, cx.theme().muted_foreground).into_any_element();
    }
    let current = t.view.task.assignee.clone();
    let entity = cx.entity().downgrade();
    let tip = format!("{label}. Click to assign it to someone else");
    let menu = Button::new("assignee")
        .label(label)
        .xsmall()
        .ghost()
        .max_w_full()
        .child(crate::keymap::key_hint("Shift+A"))
        .tooltip(tip)
        .dropdown_menu(move |mut menu, _, _| {
            for (name, who) in &choices {
                let (pane, who) = (entity.clone(), who.clone());
                let item = PopupMenuItem::new(name.clone())
                    .checked(who == current)
                    .on_click(move |_, _, cx| {
                        let who = who.clone();
                        let _ = pane.update(cx, |p, cx| p.assign(who, cx));
                    });
                menu = menu.item(item);
            }
            menu
        });
    div().max_w_full().child(menu).into_any_element()
}

fn task_overview(
    pane: &DetailPane,
    reply: Option<Entity<TextareaState>>,
    cx: &mut Context<DetailPane>,
) -> impl IntoElement {
    let Some(t) = pane.task.clone() else {
        return v_flex();
    };
    let theme = cx.theme().clone();
    let task = &t.view.task;
    let mut meta = h_flex()
        .gap_2()
        .flex_wrap()
        .child(chip(task.status.label(), status_color(task.status, cx)))
        .child(chip(task.kind.label(), theme.muted_foreground))
        .child(assignee_menu(pane, cx))
        .child(long_chip(
            format!("Row: {}", t.row.title),
            theme.muted_foreground,
        ));
    // Reviewing or merging means reading the PR: link it right here.
    let pr_link = matches!(
        task.kind,
        TaskKind::HumanReview | TaskKind::Signoff | TaskKind::Merge
    )
    .then(|| t.row.pr.as_ref())
    .flatten()
    .and_then(|pr| Some((pr.number, super::remote::pr_web_url(pr)?)));
    if let Some((number, url)) = pr_link {
        let open = url.clone();
        let link = Button::new("task-pr-link")
            .icon(gpui_component::IconName::Github)
            .label(format!("PR #{number} on GitHub"))
            .child(crate::keymap::key_hint("O"))
            .xsmall()
            .outline()
            .tooltip(crate::webview::link_tip(&url))
            .on_click(move |ev, _, cx| crate::webview::open_click(&open, ev, cx));
        meta = meta.child(crate::webview::with_link_menu(div().child(link), url));
    }
    let open_deps = waits_on(&t.deps);
    if !open_deps.is_empty() {
        let tip: SharedString = open_deps
            .iter()
            .map(|(_, line)| line.as_str())
            .collect::<Vec<_>>()
            .join("\n")
            .into();
        let pane_entity = cx.entity().downgrade();
        meta = meta.child(
            Button::new("waits-on")
                .label(format!("Waits on {} task(s)", open_deps.len()))
                .child(crate::keymap::key_hint("M O"))
                .xsmall()
                .ghost()
                .tooltip(tip)
                .dropdown_menu(move |mut menu, _, _| {
                    for (id, line) in &open_deps {
                        let (pane, id) = (pane_entity.clone(), id.clone());
                        menu = menu.item(PopupMenuItem::new(line.clone()).on_click(
                            move |_, _, cx| {
                                let target = DetailTarget::Task(id.clone());
                                let _ = pane.update(cx, |p, cx| p.open(target, cx));
                            },
                        ));
                    }
                    menu
                }),
        );
    }
    let mut body = v_flex().gap_1().child(meta);

    if let Some(p) = pane.pending() {
        body = body.child(permission_card(&p, cx).mt_2());
    } else if let Some(why) = task.why() {
        let color = match task.block {
            Some(_) => theme.danger,
            None => theme.warning,
        };
        body = body.child(
            div()
                .mt_2()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(color)
                .text_sm()
                .text_color(color)
                .child(words(why))
                .debug_selector(|| "task-why".into()),
        );
    }

    if let Some(note) = &t.note_waits {
        body = body.child(note_waits(note, cx));
    }
    body = body.children(super::wi_draft::card(pane, cx));
    body = body.child(task_actions(pane, reply, cx));

    let mention = task.kind == TaskKind::ClaudeMention;
    body = if task.kind == TaskKind::Signoff {
        body.child(section("Decisions made on your behalf", cx))
            .child(super::signoff::signoff_view(pane, cx))
    } else if mention {
        body.child(section("Mention", cx))
            .child(markdown(pane, "task-body", &task.body_md, cx))
    } else {
        body.child(description(pane, &task.body_md, cx))
    };
    if let Some(a) = &task.answer {
        let green = status_color(TaskStatus::Answered, cx);
        let url = a.url.clone();
        body = body.child(section("Claude's answer", cx)).child(
            v_flex()
                .p_2()
                .gap_1()
                .rounded_md()
                .border_1()
                .border_color(green)
                .child(
                    div()
                        .text_xs()
                        .text_color(green)
                        .child(words(format!("{} answered", a.author))),
                )
                // The whole reply when it was kept; older answers only have the excerpt.
                .child(if a.body.is_empty() {
                    div()
                        .text_sm()
                        .child(words(a.excerpt.clone()))
                        .into_any_element()
                } else {
                    markdown(pane, "task-answer", &a.body, cx).into_any_element()
                })
                .child(crate::webview::link("task-answer-url", url.clone(), cx)),
        );
    }
    if let Some(url) = &task.url {
        let url = url.clone();
        body = body
            .child(section("Source", cx))
            .child(crate::webview::link("task-url", url, cx));
    }
    if let Some(m) = super::verify::matrix_view("task", &t.artifacts, cx) {
        body = body.child(section("Verify matrix", cx)).child(m);
    }
    if !t.artifacts.is_empty() {
        body = body.child(section("Artifacts", cx));
        for (i, a) in t.artifacts.iter().enumerate() {
            body = body
                .child(div().text_sm().child(words(artifact_name(a))))
                .child(markdown(
                    pane,
                    format!("task-art-{i}"),
                    &pabrica_core::ghplus::readable(&a.content_md),
                    cx,
                ));
        }
    }
    let lines = activity_lines(
        &t.history,
        &t.runs,
        &t.roster,
        *chrono::Local::now().offset(),
    );
    if !lines.is_empty() {
        body = body.child(section("Activity", cx));
        for l in lines {
            body = body.child(div().text_xs().child(words(l)));
        }
    }
    body
}

fn kind_label(k: pabrica_core::ArtifactKind) -> &'static str {
    use pabrica_core::ArtifactKind as Kind;
    match k {
        Kind::Research => "Research",
        Kind::Plan => "Plan",
        Kind::Summary => "Summary",
        Kind::ReviewReport => "Review report",
        Kind::File => "File",
        Kind::Link => "Link",
        Kind::WorkItemDraft => "Work item draft",
        Kind::Evidence => "Evidence",
        Kind::Verdict => "Verdict",
    }
}

/// Its kind and title, once when they say the same.
fn artifact_name(a: &pabrica_core::Artifact) -> String {
    let kind = kind_label(a.kind);
    if a.title.trim().is_empty() || a.title.eq_ignore_ascii_case(kind) {
        return kind.into();
    }
    format!("{kind}: {}", a.title)
}

#[cfg(test)]
#[test]
fn an_artifact_s_name_is_in_words_and_says_a_thing_once() {
    let mut a = pabrica_core::fixtures::FakeState::sample().artifacts[0].clone();
    let mut name = |kind, title: &str| {
        (a.kind, a.title) = (kind, title.into());
        artifact_name(&a)
    };
    use pabrica_core::ArtifactKind as Kind;
    assert_eq!(name(Kind::Summary, "Summary"), "Summary");
    let verdict = name(Kind::ReviewReport, "Comment verdict");
    assert_eq!(verdict, "Review report: Comment verdict");
}

/// `T7 Code review`: the task an artifact came from.
fn artifact_task(t: &pabrica_core::Task) -> String {
    format!("{} {}", t.short_ref(), t.kind.label())
}

/// Who may run a row's tasks, as `(label, agent)`.
pub(super) fn row_agent_choices(roster: &[Agent]) -> Vec<(String, Option<AgentId>)> {
    let agents = roster.iter().filter(|a| a.enabled && !a.is_human());
    std::iter::once(("Any free agent".to_owned(), None))
        .chain(agents.map(|a| (a.name.clone(), Some(a.id.clone()))))
        .collect()
}

/// The row's agent: runs its tasks unless a task names its own.
fn row_agent_button(pane: &DetailPane, cx: &mut Context<DetailPane>) -> Option<gpui::AnyElement> {
    let r = pane
        .row
        .as_ref()
        .filter(|r| matches!(pane.target, DetailTarget::Row(_)) && r.view.row.is_open())?;
    let current = r.view.row.agent.clone();
    let name = |id: &AgentId| {
        r.roster
            .iter()
            .find(|a| &a.id == id)
            .map_or(id.0.clone(), |a| a.name.clone())
    };
    let label = format!("Agent: {}", current.as_ref().map_or("any".to_owned(), name));
    let choices = row_agent_choices(&r.roster);
    let entity = cx.entity().downgrade();
    let tip = format!("{label}. Click to pick which agent runs this row's tasks");
    let menu = Button::new("row-agent")
        .label(label)
        .small()
        .ghost()
        .max_w_full()
        .child(crate::keymap::key_hint("Shift+A"))
        .tooltip(tip)
        .dropdown_menu(move |mut menu, _, _| {
            for (n, who) in &choices {
                let (pane, who) = (entity.clone(), who.clone());
                menu = menu.item(
                    PopupMenuItem::new(n.clone())
                        .checked(who == current)
                        .on_click(move |_, _, cx| {
                            let who = who.clone();
                            let _ = pane.update(cx, |p, cx| p.set_row_agent(who, cx));
                        }),
                );
            }
            menu
        });
    Some(div().max_w_full().child(menu).into_any_element())
}

/// The tasks of a row that wait for me, as its phase alone can say Complete.
fn waits_for_me(tasks: &[pabrica_core::TaskView], cx: &Context<DetailPane>) -> Option<Div> {
    let mut waits = (tasks.iter())
        .filter(|t| t.task.status == TaskStatus::Blocked)
        .peekable();
    waits.peek()?;
    let lines = waits.map(|t| div().text_sm().child(words(format!("• {}", t.task.title))));
    Some(
        v_flex()
            .debug_selector(|| "row-waits".into())
            .child(section(
                "Waits for you (] goes to Tasks, Enter opens one)",
                cx,
            ))
            .children(lines),
    )
}

/// The task's description, which agents read as extra context; a click swaps in a text box.
fn description(pane: &DetailPane, body_md: &str, cx: &mut Context<DetailPane>) -> Div {
    let head = h_flex().child(section("Description", cx));
    let Some(input) = pane.desc_edit.clone() else {
        let text = if body_md.trim().is_empty() {
            muted("No description. Add context the agent should know.", cx).into_any_element()
        } else {
            markdown(pane, "task-body", body_md, cx).into_any_element()
        };
        let hover = cx.theme().muted.opacity(0.5);
        let body = div()
            .id("desc-edit")
            .rounded_md()
            .cursor_text()
            .hover(move |s| s.bg(hover))
            .tooltip(|window, cx| {
                let key = super::key_of(&crate::keymap::detail::Edit, cx);
                gpui_component::tooltip::Tooltip::new(format!(
                    "Click or press {key} to edit: extra context the agent gets when it starts this task"
                ))
                .build(window, cx)
            })
            .on_click(cx.listener(|this, _, window, cx| this.edit_description(window, cx)))
            .child(text);
        return v_flex().child(head).child(body);
    };
    let buttons = h_flex()
        .gap_2()
        .justify_end()
        .child(
            Button::new("desc-cancel")
                .label("Cancel")
                .child(crate::keymap::key_hint("Shift+Esc"))
                .small()
                .on_click(cx.listener(|this, _, window, cx| this.cancel_description(window, cx))),
        )
        .child(
            Button::new("desc-save")
                .label("Save  Ctrl+Enter")
                .small()
                .primary()
                .on_click(cx.listener(|this, _, window, cx| this.save_description(window, cx))),
        );
    v_flex()
        .gap_2()
        .child(head)
        .child(Textarea::new(&input).h(px(160.0)))
        .child(buttons)
}

/// What a key looks for on screen before it drops the note.
pub(super) const NOTE_WAITS: &str = "note waits";

/// A note no agent has yet, for me to drop.
fn note_waits(note: &str, cx: &mut Context<DetailPane>) -> impl IntoElement + use<> {
    let theme = cx.theme();
    v_flex()
        .relative()
        .mt_2()
        .p_2()
        .gap_1()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .text_sm()
        .child(super::drawn::drawn(NOTE_WAITS.into(), cx))
        .child(muted(
            "This note waits. It goes to the agent when it starts next.",
            cx,
        ))
        .child(words(note.to_owned()))
        .child(
            h_flex().child(
                Button::new("drop-note")
                    .label("Drop note")
                    .xsmall()
                    .outline()
                    .child(crate::keymap::key_hint("M N"))
                    .tooltip("The agent never gets this note")
                    .on_click(cx.listener(|this, _, _, cx| this.drop_note(cx))),
            ),
        )
        .debug_selector(|| "note-waits".into())
}

/// The buttons of a task, under what became of the reply it posted.
fn task_actions(
    pane: &DetailPane,
    reply: Option<Entity<TextareaState>>,
    cx: &mut Context<DetailPane>,
) -> impl IntoElement {
    let actions = actions(pane, reply, cx);
    let Some(post) = pane.task.as_ref().and_then(|t| t.view.task.reply.as_ref()) else {
        return actions;
    };
    let line = match post {
        ReplyPost::Pushing => muted(
            "The reply waits for the branch push. It is not sent yet.",
            cx,
        ),
        ReplyPost::Posting => muted("Posting the reply. No answer has come yet.", cx),
        ReplyPost::Posted => muted("The reply is posted.", cx),
        ReplyPost::Failed { why, maybe_posted } => {
            let text = match maybe_posted {
                true => format!(
                    "The reply may have been posted: {why}. Look at the thread before you post it again."
                ),
                false => format!("The reply was not posted: {why}"),
            };
            let open = Button::new("reply-thread")
                .label("Open the thread")
                .small()
                .child(crate::keymap::key_hint("O"))
                .on_click(cx.listener(|this, _, _, cx| this.open_in_browser(false, cx)));
            v_flex()
                .gap_2()
                .items_start()
                .child(div().text_sm().text_color(cx.theme().danger).child(text))
                .child(open)
        }
    };
    h_flex().child(v_flex().w_full().gap_2().pt_2().child(line).child(actions))
}

/// The buttons a task offers, by kind and status.
fn actions(
    pane: &DetailPane,
    reply: Option<Entity<TextareaState>>,
    cx: &mut Context<DetailPane>,
) -> Div {
    let row = h_flex().gap_2().pt_2().flex_wrap().relative();
    let Some(t) = &pane.task else { return row };
    let task = &t.view.task;
    let row = row.child(drawn(buttons_id(task), cx));
    let open = task.status != TaskStatus::Closed;
    // One fn per arm: a debug build gives every builder temporary its own slot, and as one fn
    // this frame reached 640 KB and overflowed the 1 MB main thread stack.
    let row = match (task.kind, open) {
        (TaskKind::HumanReview, true) => {
            review_actions(row, t.row.pr.is_some(), pane.sends_back(), cx)
        }
        (TaskKind::Plan, true) if task.block == Some(BlockReason::PlanReview) => {
            plan_actions(row, cx)
        }
        (_, true) if task.block == Some(BlockReason::WorkItemDraft) => {
            super::wi_draft::buttons(row, cx)
        }
        (_, true) if task.reply_on_its_way() => row,
        (_, true) if task.block == Some(BlockReason::ReplyDraft) => reply_draft_actions(row, cx),
        // A person's comment, judged by an agent: I decide (U23).
        (TaskKind::TriageComment, true) if task.status == TaskStatus::Blocked => {
            triage_actions(row, cx)
        }
        (_, true) if matches!(task.block, Some(BlockReason::AgentFailed { .. })) => {
            retry_actions(row, cx)
        }
        (TaskKind::Signoff, true) => signoff_actions(row, t.row.pr.is_some(), cx),
        (TaskKind::Merge, true) => merge_actions(row, t, cx),
        (_, true) => open_actions(row, task, cx),
        (_, false) => closed_actions(row, task, cx),
    };
    let row = row.children(ask_pr_button(pane, cx));
    // What the buttons send is beside them, and says where it goes. It has no Send of its own.
    let lost = task.kind == TaskKind::HumanReview && !pane.sends_back();
    let goes = note_goes(task).filter(|_| reply.is_some() && !lost);
    let noted = goes.is_some();
    let row = match (goes, &reply) {
        (Some(goes), Some(reply)) => {
            let input = v_flex().relative().child(drawn(MY_NOTE.into(), cx));
            let input = input.child(Textarea::new(reply).h(px(72.0)));
            with_box(row, goes, input, cx)
        }
        _ => row,
    };
    if let Some(post) = &pane.post
        && pane.reply_draft().is_some()
    {
        let changed = match (post.changed, post.newer) {
            (true, _) => Some("The draft changed. Read it before you post it."),
            (_, true) => {
                Some("The agent wrote a newer draft, which is under Artifacts. Your text is kept.")
            }
            _ if post.edited(cx) => Some("You changed this reply."),
            _ => None,
        };
        let sending = task.reply_on_its_way();
        let input = v_flex()
            .relative()
            .gap_2()
            .child(drawn(MY_REPLY.into(), cx))
            .children(changed.map(|c| div().text_sm().text_color(cx.theme().warning).child(c)))
            .child(Textarea::new(&post.input).h(px(160.0)).disabled(sending))
            .child(muted(POST_ADDS, cx));
        let row = with_box(row, POST_GOES, input, cx);
        return match &reply {
            Some(r) if post.note || pane.has_note(cx) => {
                let input = v_flex()
                    .relative()
                    .gap_2()
                    .items_start()
                    .child(drawn(MY_NOTE.into(), cx))
                    .child(Textarea::new(r).h(px(72.0)))
                    .child(
                        Button::new("note-send")
                            .label("Send note to the agent")
                            .small()
                            .child(crate::keymap::key_hint("Ctrl+Enter"))
                            .on_click(cx.listener(|p, _, window, cx| p.send_reply(window, cx))),
                    );
                with_box(row, NOTE_GOES, input, cx)
            }
            _ => row,
        };
    }
    if !pane.answers.boxes.is_empty() {
        return super::questions::form(pane, row, cx);
    }
    // A question or a human review note is answered from the overview too.
    if !noted
        && matches!(
            task.block,
            Some(BlockReason::Question { .. } | BlockReason::HumanReview)
        )
        && pane.no_reply().is_none()
        && let Some(reply) = reply
    {
        return h_flex().child(
            v_flex()
                .w_full()
                .gap_2()
                .child(row)
                .child(reply_box(reply, false, cx)),
        );
    }
    row
}

/// No agent works on this task, so its note has nowhere to go: ask Claude about the PR instead.
fn ask_pr_button(pane: &DetailPane, cx: &Context<DetailPane>) -> Option<Button> {
    let pr = pane.ask_pr()?;
    let key = crate::keymap::key_hint("Shift+R");
    let ask = Button::new("ask-pr")
        .label("Ask Claude about this PR")
        .small();
    let ask = ask
        .child(key)
        .tooltip("Opens a chat with Claude about the row's PR");
    Some(ask.on_click(
        cx.listener(move |_, _, window, cx| super::remote::ask(&pr, None, "click", window, cx)),
    ))
}

const POST_GOES: &str =
    "This goes on the reviewer's thread, as you. Edit it (E) or post it as it is.";
const POST_ADDS: &str = "Post reply also resolves the thread. The line \"Answered by a pabrica agent\" is added below your text.";
const NOTE_GOES: &str =
    "Your note to the agent. It is not posted. The agent gets it and writes another reply.";

/// Which buttons of `task` send the reply box to the agent, or `None` when none does.
fn note_goes(task: &Task) -> Option<&'static str> {
    let block = task.block.as_ref();
    match task.kind {
        _ if task.status == TaskStatus::Closed || block == Some(&BlockReason::ReplyDraft) => None,
        // The engine tries its own steps again; no agent reads a note.
        kind if kind.runs_in_engine() => None,
        TaskKind::HumanReview => Some("Your note to the agent. Send back sends it."),
        TaskKind::Plan if block == Some(&BlockReason::PlanReview) => {
            Some("Your note to the agent. Approve plan and Send back both send it.")
        }
        _ if block == Some(&BlockReason::WorkItemDraft) => {
            Some("Your note to the agent. Send back sends it.")
        }
        TaskKind::TriageComment if task.status == TaskStatus::Blocked => {
            Some("Your note to the agent. Fix it sends it. Dismiss does not.")
        }
        _ if matches!(block, Some(BlockReason::AgentFailed { .. })) => {
            Some("Your note to the agent. Try again and Start over both send it.")
        }
        _ => None,
    }
}

/// `row` with a text box under it, and a line that says where the text goes.
fn with_box(row: Div, goes: &'static str, input: Div, cx: &Context<DetailPane>) -> Div {
    h_flex().child(
        v_flex()
            .w_full()
            .gap_2()
            .child(row)
            .child(muted(goes, cx))
            .child(input),
    )
}

fn review_actions(row: Div, pr: bool, back: bool, cx: &mut Context<DetailPane>) -> Div {
    let row = row.child(
        Button::new("approve")
            .label(match pr {
                true => "Approve and mark ready",
                false => "Approve",
            })
            .small()
            .primary()
            .child(crate::keymap::key_hint("A"))
            .on_click(cx.listener(|this, _, _, cx| this.approve(cx))),
    );
    if !back {
        return row;
    }
    row.child(
        Button::new("send-back")
            .label("Send back")
            .small()
            .child(super::back_hint(cx))
            .tooltip("Opens Develop or Fix again with the note in the reply box")
            .on_click(cx.listener(|this, _, _, cx| this.send_back(cx))),
    )
}

fn retry_actions(row: Div, cx: &mut Context<DetailPane>) -> Div {
    row.child(
        Button::new("try-again")
            .label("Try again")
            .small()
            .primary()
            .child(crate::keymap::key_hint("T"))
            .tooltip("Resumes the same session; the box below goes with it as a note")
            .on_click(cx.listener(|this, _, _, cx| this.retry(false, cx))),
    )
    .child(
        Button::new("start-over")
            .label("Start over")
            .small()
            .child(crate::keymap::key_hint("Shift+T"))
            .tooltip("Starts a fresh session on the task, with the note below")
            .on_click(cx.listener(|this, _, _, cx| this.retry(true, cx))),
    )
    .child(
        Button::new("close-task")
            .label("Close task")
            .small()
            .child(crate::keymap::key_hint("C"))
            .on_click(cx.listener(|this, _, _, cx| this.close_task(cx))),
    )
}

fn plan_actions(row: Div, cx: &mut Context<DetailPane>) -> Div {
    row.child(
        Button::new("plan-approve")
            .label("Approve plan")
            .small()
            .primary()
            .child(crate::keymap::key_hint("A"))
            .tooltip("Locks the plan in and starts Develop; the reply box adds a note for it")
            .on_click(cx.listener(|this, _, _, cx| this.triage(true, cx))),
    )
    .child(
        Button::new("plan-send-back")
            .label("Send back")
            .small()
            .child(super::back_hint(cx))
            .tooltip(
                "The agent reworks the plan in the same session, with the note in the reply box",
            )
            .on_click(cx.listener(|this, _, _, cx| this.triage(false, cx))),
    )
}

fn reply_draft_actions(row: Div, cx: &mut Context<DetailPane>) -> Div {
    row.child(
        Button::new("reply-post")
            .label("Post reply")
            .small()
            .primary()
            .child(crate::keymap::key_hint("A"))
            .tooltip("Posts the text in the box below on the reviewer's thread, as you, and resolves the thread")
            .on_click(cx.listener(|this, _, _, cx| this.triage(true, cx))),
    )
    .child(
        Button::new("reply-discard")
            .label("Discard")
            .small()
            .child(super::back_hint(cx))
            .tooltip("Closes the task and posts nothing; the thread stays open")
            .on_click(cx.listener(|this, _, window, cx| this.discard_draft(window, cx))),
    )
    .child(
        Button::new("reply-note")
            .label("Reply to the agent")
            .small()
            .ghost()
            .child(crate::keymap::key_hint("Shift+R"))
            .tooltip("Opens a box for a note to the agent. The note is not posted")
            .on_click(cx.listener(|this, _, window, cx| this.focus_reply(window, cx))),
    )
}

fn triage_actions(row: Div, cx: &mut Context<DetailPane>) -> Div {
    row.child(
        Button::new("triage-fix")
            .label("Fix it")
            .small()
            .primary()
            .child(crate::keymap::key_hint("A"))
            .tooltip("An agent applies the verdict's fix, replies and resolves the thread; the reply box adds a note")
            .on_click(cx.listener(|this, _, _, cx| this.triage(true, cx))),
    )
    .child(
        Button::new("triage-dismiss")
            .label("Dismiss")
            .small()
            .child(super::back_hint(cx))
            .tooltip("Closes the task and leaves the thread on the PR as it is")
            .on_click(cx.listener(|this, _, _, cx| this.triage(false, cx))),
    )
}

fn signoff_actions(row: Div, pr: bool, cx: &mut Context<DetailPane>) -> Div {
    row.child(
        Button::new("approve-all")
            .label("Approve all")
            .small()
            .primary()
            .child(crate::keymap::key_hint("A"))
            .tooltip(match pr {
                true => {
                    "Accepts every decision still waiting, closes the Signoff and marks the PR ready"
                }
                false => "Accepts every decision still waiting and closes the Signoff",
            })
            .on_click(cx.listener(|this, _, _, cx| this.approve(cx))),
    )
}

fn merge_actions(row: Div, t: &pabrica_core::TaskDetail, cx: &mut Context<DetailPane>) -> Div {
    let pane = cx.entity().downgrade();
    let ready = t.merge_waits.is_none();
    // A lost approval has its own box above.
    let why = t
        .merge_waits
        .clone()
        .filter(|_| t.view.task.waits.is_none());
    let row = row.children(why.map(|why| {
        let line = div().w_full().text_sm().text_color(cx.theme().warning);
        line.child(why).debug_selector(|| "merge-waits".into())
    }));
    row.children(ready.then(|| {
        let merge = Button::new("merge")
            .label("Merge")
            .small()
            .primary()
            .child(crate::keymap::key_hint("Shift+M"))
            .on_click(cx.listener(|this, _, _, cx| this.merge(cx)));
        div().child(merge).debug_selector(|| "merge-button".into())
    }))
    .child(
        Button::new("not-yet")
            .label("Not yet")
            .child(crate::keymap::key_hint("M Z"))
            .small()
            .tooltip("Snooze the Merge task")
            .dropdown_menu(move |mut menu, _, _| {
                for s in super::snooze::Snooze::ALL {
                    let pane = pane.clone();
                    menu = menu.item(PopupMenuItem::new(s.label()).on_click(move |_, _, cx| {
                        let _ = pane.update(cx, |p, cx| p.snooze(s, cx));
                    }));
                }
                menu
            }),
    )
}

fn open_actions(mut row: Div, task: &Task, cx: &mut Context<DetailPane>) -> Div {
    if task.is_assigned_to_me() && task.status == TaskStatus::Waiting {
        let id = task.id.clone();
        row = row.child(
            Button::new("start")
                .label("Start")
                .child(crate::keymap::key_hint("S"))
                .small()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.run(
                        vec![pabrica_core::Command::TaskStart { id: id.clone() }],
                        "Started",
                        cx,
                    )
                })),
        );
    }
    row.child(
        Button::new("close-task")
            .label("Close task")
            .small()
            .child(crate::keymap::key_hint("C"))
            .on_click(cx.listener(|this, _, _, cx| this.close_task(cx))),
    )
}

/// The note "Run again" reopens a finished agent task with, so the agent redoes it in full.
pub(super) const RUN_AGAIN_NOTE: &str = "Run this task again from the start. The PR, the code or \
     the facts may have changed since your last run, or that run went wrong. Do the whole task \
     again and report fresh results; do not just repeat your last answer.";

/// Agent tasks can be run again; human steps only reopen.
pub(super) fn can_run_again(kind: pabrica_core::TaskKind) -> bool {
    !matches!(pabrica_core::role_for(kind), pabrica_core::AgentRole::Human)
        && !kind.runs_in_engine()
}

fn closed_actions(row: Div, task: &Task, cx: &mut Context<DetailPane>) -> Div {
    let id = task.id.clone();
    let row = gpui::prelude::FluentBuilder::when(row, can_run_again(task.kind), |r| {
        r.child(
            Button::new("run-again")
                .label("Run again")
                .child(crate::keymap::key_hint("Shift+T"))
                .small()
                .primary()
                .tooltip("Reopens the task and has its agent do it again from the start")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.run_again(cx);
                })),
        )
    });
    row.child(
        Button::new("reopen-task")
            .label("Reopen")
            .small()
            .child(crate::keymap::key_hint("Shift+C"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.run(
                    vec![pabrica_core::Command::TaskReopen {
                        id: id.clone(),
                        note: None,
                    }],
                    "Reopened",
                    cx,
                )
            })),
    )
}

/// The reply box with its Send, which on a Human review sends the work back.
fn reply_box(
    reply: Entity<TextareaState>,
    back: bool,
    cx: &mut Context<DetailPane>,
) -> impl IntoElement {
    v_flex()
        .w_full()
        .gap_1()
        .child(Textarea::new(&reply).h(px(72.0)))
        .child(
            h_flex().justify_end().child(
                Button::new("send-reply")
                    .label(if back { "Send back" } else { "Send" })
                    .small()
                    .primary()
                    .child(crate::keymap::key_hint("Ctrl+Enter"))
                    .on_click(cx.listener(|this, _, window, cx| this.send_reply(window, cx))),
            ),
        )
}

fn task_session(pane: &DetailPane, cx: &mut Context<DetailPane>) -> impl IntoElement {
    let theme = cx.theme().clone();
    let Some(t) = &pane.task else { return v_flex() };
    let mut body = v_flex().gap_2();
    match &t.session {
        None => {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(words(
                        "No Claude session yet. One starts when an agent picks the task up.",
                    )),
            );
        }
        Some(s) => {
            let ratio = s.context_ratio().clamp(0.0, 1.0);
            body = body
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(chip(format!("{:?}", s.state), session_color(s.state, cx)))
                        .child(long_chip(s.model.clone(), theme.muted_foreground))
                        .children(
                            runs_in(pane).map(|w| long_chip(w.to_owned(), theme.muted_foreground)),
                        )
                        .child(chip(
                            format!(
                                "{}k / {}k context",
                                s.context_tokens / 1000,
                                s.context_limit / 1000
                            ),
                            theme.muted_foreground,
                        ))
                        .child(chip(format!("${:.2}", s.cost_usd), theme.muted_foreground)),
                )
                .child(
                    div()
                        .h(px(3.0))
                        .w_full()
                        .bg(theme.muted)
                        .child(div().h_full().w(gpui::relative(ratio)).bg(theme.info)),
                );
            if let Some(a) = &s.last_action {
                body = body.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(words(format!("Last: {a}"))),
                );
            }
        }
    }

    if let Some(p) = pane.pending() {
        body = body.child(permission_card(&p, cx));
    } else if let Some(BlockReason::PermissionRequest { tool, detail }) = &t.view.task.block {
        body = body
            .child(
                div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(words(format!("Wants to run {tool}:"))),
            )
            .child(command_block(detail, cx));
    }

    let mut log = v_flex().gap_1().pt_2();
    let shown = lines(&pane.transcript);
    if shown.is_empty() {
        log = log.child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(words("The transcript is empty.")),
        );
    }
    for (i, line) in shown.iter().enumerate() {
        let (who, color) = match line.kind {
            LineKind::You => ("You", theme.primary),
            LineKind::Claude => ("Claude", theme.foreground),
            LineKind::Tool => ("Tool", theme.muted_foreground),
            LineKind::Permission => ("Asks", theme.danger),
            LineKind::Meta => ("", theme.muted_foreground),
            LineKind::Error => ("Error", theme.danger),
        };
        let text: AnyElement = if line.kind == LineKind::Claude {
            markdown(pane, format!("tx-{i}"), &line.text, cx)
        } else {
            div()
                .text_sm()
                .text_color(color)
                .child(words(line.text.clone()))
                .into_any_element()
        };
        log = log.child(
            h_flex()
                .gap_2()
                .items_start()
                .child(
                    div()
                        .w(px(48.0))
                        .flex_none()
                        .text_xs()
                        .text_color(color)
                        .child(words(who)),
                )
                .child(div().flex_1().min_w_0().child(text)),
        );
    }
    body.child(log)
}

/// The Session tab's Reply box and Take over, fixed under the transcript so they never scroll away.
pub(super) fn session_footer(
    pane: &DetailPane,
    reply: Option<Entity<TextareaState>>,
    cx: &mut Context<DetailPane>,
) -> Div {
    let has_session = pane.task.as_ref().is_some_and(|t| t.session.is_some());
    let mut f = v_flex()
        .px_3()
        .pt_2()
        .gap_2()
        .border_t_1()
        .border_color(cx.theme().border);
    if pane.reply_draft().is_some() {
        f = f.child(muted(
            "The agent has finished. Its reply is on Overview.",
            cx,
        ));
    } else if let Some(why) = pane.no_reply() {
        // Text typed before the task moved on is still here to copy.
        let kept = reply.filter(|_| pane.has_note(cx));
        f = f
            .child(muted(why, cx))
            .children(kept.map(|r| Textarea::new(&r).h(px(72.0))))
            .children(ask_pr_button(pane, cx).map(|b| h_flex().child(b)));
    } else if let Some(reply) = reply {
        let back = pane.sends_back();
        if back {
            f = f.child(muted("Your note opens Develop or Fix again.", cx));
        }
        f = f.child(reply_box(reply, back, cx));
    }
    f.child(
        h_flex().child(
            Button::new("take-over")
                .label("Take over in terminal")
                .child(crate::keymap::key_hint("Ctrl+Shift+T"))
                .small()
                .ghost()
                .disabled(!has_session)
                .on_click(cx.listener(|this, _, window, cx| this.take_over(window, cx))),
        ),
    )
}

fn session_color(state: SessionState, cx: &Context<DetailPane>) -> Hsla {
    let t = cx.theme();
    match state {
        SessionState::Running | SessionState::Starting => t.info,
        SessionState::WaitingHuman => t.danger,
        SessionState::Interactive => t.warning,
        _ => t.muted_foreground,
    }
}

// ---- Row ----

pub(super) fn row_body(pane: &DetailPane, cx: &mut Context<DetailPane>) -> AnyElement {
    let Some(r) = pane.row.clone() else {
        return div().child(words("Loading...")).into_any_element();
    };
    let theme = cx.theme().clone();
    match pane.tab {
        0 => {
            let row = &r.view.row;
            let mut meta = h_flex()
                .gap_2()
                .flex_wrap()
                .child(chip(row.kind.label(), theme.muted_foreground))
                .child(chip(r.view.phase.label(), theme.primary));
            if row.hold {
                meta = meta.child(chip("On hold", theme.warning));
            }
            if let Some(repo) = &row.repo {
                meta = meta.child(long_chip(
                    format!("Repo: {}", repo.0),
                    theme.muted_foreground,
                ));
            }
            if let Some(b) = &row.branch {
                meta = meta.child(long_chip(format!("Branch: {b}"), theme.muted_foreground));
            }
            if let Some(p) = &r.view.pr {
                meta = meta.child(remote::pr_chip(p, cx));
            } else if let Some(p) = &row.pr {
                meta = meta.child(chip(format!("#{}", p.number), theme.muted_foreground));
            }
            if let Some(w) = &row.work_item {
                meta = meta.child(chip(format!("AB#{}", w.id), theme.muted_foreground));
            }
            let mut body = v_flex()
                .gap_1()
                .child(meta)
                .children(waits_for_me(&r.view.tasks, cx))
                .child(section("Description", cx))
                .child(markdown(pane, "row-body", &row.body_md, cx));
            if !row.depends_on.is_empty() {
                body = body.child(section("Depends on", cx)).child(
                    div().text_sm().child(
                        row.depends_on
                            .iter()
                            .map(|d| d.0.clone())
                            .collect::<Vec<_>>()
                            .join(", "),
                    ),
                );
            }
            if !r.children.is_empty() {
                body = body.child(section("Split into", cx)).child(
                    div()
                        .text_sm()
                        .child(words(format!("{} rows", r.children.len()))),
                );
            }
            if !r.todos.is_empty() {
                body = body.child(section("Linked todos", cx));
                for t in &r.todos {
                    body = body.child(div().text_sm().child(words(format!("• {}", t.title))));
                }
            }
            body.into_any_element()
        }
        1 => {
            let mut list = v_flex().gap_1();
            for (i, tv) in r.view.tasks.iter().enumerate() {
                let id = tv.task.id.clone();
                let color = status_color(tv.task.status, cx);
                let (view, marked) = (cx.entity().downgrade(), id.clone());
                let mark = gpui::canvas(
                    move |b, _, cx| {
                        let _ = view.update(cx, |p, _| p.task_marks.push((marked, b)));
                    },
                    |_, _, _, _| {},
                );
                list = list.child(
                    h_flex()
                        .id(("row-task", i))
                        .relative()
                        .child(mark.absolute().top_0().left_0().size_full())
                        .gap_2()
                        .p_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.secondary))
                        .child(div().size(px(8.0)).flex_none().rounded_full().bg(color))
                        .child(one_line(tv.task.title.clone()).flex_1().text_sm())
                        .child(
                            one_line(format!(
                                "{} · {}",
                                tv.task.status.label(),
                                tv.assignee_name.as_deref().unwrap_or("unassigned")
                            ))
                            .max_w(gpui::relative(0.5))
                            .text_xs()
                            .text_color(theme.muted_foreground),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open(DetailTarget::Task(id.clone()), cx)
                        })),
                );
            }
            list.into_any_element()
        }
        2 => {
            let mut list = v_flex().gap_2();
            if r.artifacts.is_empty() {
                list = list.child(muted("No artifacts yet.", cx));
            }
            if let Some(m) = super::verify::matrix_view("row", &r.artifacts, cx) {
                list = list.child(m);
            }
            for (i, a) in r.artifacts.iter().enumerate() {
                // Every task's report is titled "Summary", so its task tells them apart.
                let task = (r.view.tasks.iter()).find(|t| Some(&t.task.id) == a.task_id.as_ref());
                list = list
                    .child(
                        h_flex()
                            .id(("row-art", i))
                            .gap_2()
                            .flex_wrap()
                            .child(one_line(artifact_name(a)).text_sm())
                            .children(task.map(|t| {
                                let name = artifact_task(&t.task);
                                div()
                                    .debug_selector({
                                        let name = name.clone();
                                        move || format!("artifact-{name}")
                                    })
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child(words(name))
                            })),
                    )
                    .child(markdown(
                        pane,
                        format!("row-art-{i}"),
                        &pabrica_core::ghplus::readable(&a.content_md),
                        cx,
                    ));
            }
            list.into_any_element()
        }
        3 => {
            let mut list = v_flex().gap_2();
            if r.decisions.is_empty() {
                list = list.child(muted("No decisions recorded.", cx));
            }
            for d in &r.decisions {
                list = list.child(
                    v_flex()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .child(div().text_sm().child(words(d.question.clone())))
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.primary)
                                .child(words(d.choice.clone())),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(words(format!("{} · by {}", d.why, d.made_by.0))),
                        ),
                );
            }
            list.into_any_element()
        }
        ROW_TAB_PR => match &r.view.row.pr {
            Some(_) => remote::pr_view(pane, cx).into_any_element(),
            None => muted("This row has no pull request.", cx).into_any_element(),
        },
        ROW_TAB_WI => match &r.view.row.work_item {
            Some(_) => remote::wi_view(pane, cx).into_any_element(),
            None => muted("This row has no work item.", cx).into_any_element(),
        },
        ROW_TAB_TIMELINE => timeline_view(pane, &r, cx).into_any_element(),
        ROW_TAB_TERMINAL => row_terminal(pane, cx),
        _ => div().into_any_element(),
    }
}

pub(super) fn muted(text: impl Into<SharedString>, cx: &Context<DetailPane>) -> Div {
    div()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(words(text.into()))
}

/// What the agent wants to run, with Allow and Deny: on Overview, where a task opens, and on Session.
fn permission_card(p: &super::PendingPermission, cx: &Context<DetailPane>) -> Div {
    let theme = cx.theme();
    v_flex()
        .relative()
        .child(drawn(permission_id(p), cx))
        .p_2()
        .gap_2()
        .rounded_md()
        .border_1()
        .border_color(theme.danger)
        .child(
            div()
                .text_sm()
                .text_color(theme.danger)
                .child(words(format!(
                    "Wants to run {}:",
                    pabrica_core::spell_hidden(&p.tool)
                ))),
        )
        .children(p.fields.iter().map(|(name, text)| {
            v_flex()
                .gap_1()
                .children((!name.is_empty()).then(|| muted(pabrica_core::spell_hidden(name), cx)))
                .child(command_block(text, cx))
        }))
        .child(
            h_flex()
                .debug_selector(|| "permission-buttons".into())
                .gap_2()
                .child(
                    Button::new("allow")
                        .label("Allow")
                        .small()
                        .primary()
                        .child(crate::keymap::key_hint("Y"))
                        .on_click(cx.listener(|this, _, _, cx| this.answer_permission(true, cx))),
                )
                .child(
                    Button::new("deny")
                        .label("Deny")
                        .small()
                        .danger()
                        .child(crate::keymap::key_hint("Shift+N"))
                        .on_click(cx.listener(|this, _, _, cx| this.answer_permission(false, cx))),
                ),
        )
}

/// All of what a permission request asks for. It never scrolls inside: an end I cannot see is
/// one I would allow unread.
pub(super) fn command_block(text: &str, cx: &Context<DetailPane>) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let text = pabrica_core::spell_hidden(text);
    div()
        .p_2()
        .rounded_md()
        .bg(theme.muted)
        .font_family(theme.mono_font_family.clone())
        .text_xs()
        .text_color(theme.foreground)
        .children(
            text.lines()
                .map(|l| div().child(words(if l.is_empty() { " " } else { l }.to_owned()))),
        )
}

fn timeline_view(
    pane: &DetailPane,
    r: &pabrica_core::RowDetail,
    cx: &mut Context<DetailPane>,
) -> impl IntoElement {
    let theme = cx.theme().clone();
    let mut list = v_flex().gap_1();
    for (i, e) in timeline::row_timeline(r, &pane.sessions, pane.pr.as_ref())
        .into_iter()
        .enumerate()
    {
        let color = match e.kind {
            timeline::Kind::Row => theme.primary,
            timeline::Kind::Task => theme.muted_foreground,
            timeline::Kind::Session => theme.info,
            timeline::Kind::Artifact | timeline::Kind::Decision => theme.warning,
            timeline::Kind::Pr => theme.accent_foreground,
            timeline::Kind::Answer => theme.success,
        };
        let when =
            e.at.with_timezone(&chrono::Local)
                .format("%d %b %H:%M")
                .to_string();
        let line = h_flex()
            .id(("timeline", i))
            .gap_2()
            .items_start()
            .p_1()
            .rounded_sm()
            .child(div().mt_1p5().size(px(8.0)).rounded_full().bg(color))
            .child(
                div()
                    .w(px(92.0))
                    .flex_none()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(words(when)),
            )
            .child(div().flex_1().min_w_0().text_sm().child(words(e.text)));
        match e.url {
            Some(url) => {
                let open = url.clone();
                let line = line
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.secondary))
                    .on_click(move |ev, _, cx| crate::webview::open_click(&open, ev, cx));
                list = list.child(crate::webview::with_link_menu(line, url));
            }
            None => list = list.child(line),
        }
    }
    list
}

/// Opens the PR or work item: in the web view (U7), Ctrl+click in your browser.
/// Right-click it for Open here, Open in browser and Copy link.
fn open_button(pane: &DetailPane, cx: &mut Context<DetailPane>) -> gpui::AnyElement {
    let url = pane.url();
    let here = url
        .as_deref()
        .is_some_and(|u| crate::webview::policy(cx).opens_here(u));
    let button = Button::new("detail-browser")
        .icon(gpui_kit_assets::IconName::SquareArrowOutUpRight)
        .small()
        .ghost()
        .tooltip(if here {
            "Open  O\nCtrl+click or Ctrl+O: open in your browser"
        } else {
            "Open in browser  O"
        })
        .disabled(url.is_none())
        .on_click(cx.listener(|this, ev, _, cx| {
            this.open_in_browser(crate::webview::external_click(ev), cx)
        }));
    match url {
        Some(url) => crate::webview::with_link_menu(div().child(button), url).into_any_element(),
        None => button.into_any_element(),
    }
}

#[cfg(test)]
mod assign_tests {
    use super::*;
    use pabrica_core::fixtures::{FakeState, sample};

    /// `a` approves in the pane, so the Assignee button has another key.
    #[test]
    fn the_assignee_button_shows_its_own_key() {
        let src = include_str!("views.rs");
        let from = src.find("fn assignee_menu(").unwrap();
        let body = &src[from..from + src[from..].find("\n}\n").unwrap()];
        assert!(body.contains("Button::new(\"assignee\")"));
        assert!(body.contains("key_hint(\"Shift+A\")"), "{body}");
    }

    #[test]
    fn the_assignee_menu_offers_pabrica_then_each_agent_and_approvals_only_to_me() {
        let roster = sample::agents();
        let names: Vec<String> = assign_choices(&roster, TaskKind::Develop)
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(
            names,
            [
                "Let pabrica pick",
                "Architect",
                "Developer",
                "Reviewer",
                "Me (no agent picks it up)"
            ]
        );
        assert_eq!(
            assign_choices(&roster, TaskKind::Merge),
            [("Me".to_owned(), Some(AgentId::me()))]
        );
        assert!(assign_choices(&roster, TaskKind::ClaudeMention).is_empty());
    }

    #[test]
    fn waits_on_lists_each_open_task_with_its_status() {
        let tasks = FakeState::sample().tasks;
        let deps: Vec<Task> = tasks.iter().take(4).cloned().collect();
        let lines: Vec<String> = waits_on(&deps).into_iter().map(|(_, l)| l).collect();
        let want: Vec<String> = deps
            .iter()
            .filter(|t| t.is_open())
            .map(|t| format!("{} ({})", t.title, t.status.label()))
            .collect();
        assert_eq!(lines, want);
        assert!(
            !lines.is_empty() && lines.len() < deps.len(),
            "closed ones are left out"
        );
    }
}

/// The task's activity, oldest first: each run (agent, model, effort, cost), then each status
/// change with when, who, and how long the task sat in the status it left.
pub(crate) fn activity_lines(
    history: &[pabrica_core::TaskStatusChange],
    runs: &[pabrica_core::Session],
    roster: &[pabrica_core::Agent],
    tz: chrono::FixedOffset,
) -> Vec<String> {
    let name = |id: &str| {
        roster
            .iter()
            .find(|a| a.id.0 == id)
            .map_or(id.to_owned(), |a| a.name.clone())
    };
    let span = |d: chrono::Duration| {
        let s = d.num_seconds().max(0);
        match s {
            0..60 => format!("{s}s"),
            60..3600 => format!("{}m {}s", s / 60, s % 60),
            _ => format!("{}h {}m", s / 3600, s % 3600 / 60),
        }
    };
    let mut out: Vec<String> = runs
        .iter()
        .map(|s| {
            let effort = s.effort.as_deref().unwrap_or("default");
            format!(
                "Run on {} · model {} · effort {effort} · ${:.2}",
                name(&s.agent_id.0),
                s.model,
                s.cost_usd
            )
        })
        .collect();
    for (i, c) in history.iter().enumerate() {
        let when = c.at.with_timezone(&tz).format("%d %b %H:%M:%S");
        let held = i
            .checked_sub(1)
            .map(|p| format!(" after {}", span(c.at - history[p].at)))
            .unwrap_or_default();
        let why = c.why.as_ref().map(|w| format!(": {w}")).unwrap_or_default();
        out.push(format!(
            "{when} {} → {} by {}{held}{why}",
            c.from.label(),
            c.to.label(),
            name(&c.by)
        ));
    }
    out
}

#[cfg(test)]
mod activity_tests {
    use chrono::{TimeZone, Utc};
    use pabrica_core::{Session, SessionState, TaskStatus, TaskStatusChange};

    #[test]
    fn activity_names_the_run_and_times_each_step() {
        let at = |m: u32, s: u32| Utc.with_ymd_and_hms(2026, 12, 18, 9, m, s).unwrap();
        let change = |from, to, by: &str, at| TaskStatusChange {
            task_id: "t".into(),
            row_id: "r".into(),
            from,
            to,
            at,
            by: by.into(),
            why: None,
        };
        let history = [
            change(
                TaskStatus::Waiting,
                TaskStatus::InProgress,
                "ccws-1",
                at(0, 0),
            ),
            change(
                TaskStatus::InProgress,
                TaskStatus::Closed,
                "ccws-1",
                at(3, 12),
            ),
        ];
        let run = Session {
            id: "s".into(),
            claude_session_id: None,
            task_id: Some("t".into()),
            agent_id: "ccws-1".into(),
            cwd: ".".into(),
            model: "opus".into(),
            effort: Some("high".into()),
            state: SessionState::Ended,
            context_tokens: 0,
            context_limit: 0,
            cost_usd: 0.42,
            last_action: None,
            updated_at: at(3, 12),
        };
        let lines = super::activity_lines(
            &history,
            &[run],
            &[],
            chrono::FixedOffset::east_opt(0).unwrap(),
        );
        assert_eq!(lines[0], "Run on ccws-1 · model opus · effort high · $0.42");
        assert_eq!(lines[1], "18 Dec 09:00:00 Waiting → In progress by ccws-1");
        assert_eq!(
            lines[2],
            "18 Dec 09:03:12 In progress → Closed by ccws-1 after 3m 12s"
        );
        let mut crashed = history[1].clone();
        crashed.why = Some("Agent 1 stopped unexpectedly".into());
        let tz = chrono::FixedOffset::east_opt(0).unwrap();
        let line = super::activity_lines(&[crashed], &[], &[], tz).remove(0);
        assert!(
            line.ends_with("by ccws-1: Agent 1 stopped unexpectedly"),
            "{line}"
        );
    }
}

#[cfg(test)]
mod run_again_tests {
    use pabrica_core::TaskKind;

    #[test]
    fn agent_tasks_run_again_but_human_and_engine_steps_only_reopen() {
        assert!(super::can_run_again(TaskKind::Research));
        assert!(super::can_run_again(TaskKind::PrSummary));
        assert!(super::can_run_again(TaskKind::CodeReview));
        assert!(!super::can_run_again(TaskKind::HumanReview));
        assert!(!super::can_run_again(TaskKind::MarkReady));
    }
}
