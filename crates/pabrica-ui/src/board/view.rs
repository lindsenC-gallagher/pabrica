//! Board rendering: toolbar, quick-add bar, lanes, cards.

use gpui::{
    Animation, AnimationExt, AnyElement, AppContext, Context, Div, Entity, Hsla,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div, ease_out_quint, list, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputState};
use gpui_component::scroll::{Scrollbar, ScrollbarMode};
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use pabrica_core::{AgentId, BoardFilter, Phase, RowView, TaskId, TaskStatus, TaskView};

use super::keys::{self, *};
use super::nav::{
    AVATARS_SHOWN, COL_MINS, COL_WEIGHTS, Chip, Column, Dir, Sel, agent_working, avatar_overflow,
    column_widths, initials, ready_to_merge,
};
use super::{BoardView, FormKind, SLIDE};
use crate::detail::remote_chip_text;
use crate::theme::{kind_color, status_color};

/// Pipeline phases shown on the stepper; Proposed and Complete are its ends.
const STEPS: [Phase; 6] = [
    Phase::Research,
    Phase::Plan,
    Phase::Development,
    Phase::Review,
    Phase::Test,
    Phase::HumanReview,
];

#[derive(Clone)]
pub(super) struct DragRow(pub pabrica_core::RowId, pub SharedString);
#[derive(Clone)]
pub(super) struct DragTask(pub TaskId, pub SharedString);

/// The small label that follows the pointer while dragging.
struct Ghost(SharedString);

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(cx.theme().secondary)
            .border_1()
            .border_color(cx.theme().primary)
            .text_sm()
            .child(self.0.clone())
    }
}

pub(super) fn render(
    this: &mut BoardView,
    search: Entity<InputState>,
    _window: &mut Window,
    cx: &mut Context<BoardView>,
) -> impl IntoElement {
    // The drag ended (dropped anywhere): lanes get their full height back.
    if this.dragging_row && !cx.has_active_drag() {
        this.dragging_row = false;
        this.lanes.remeasure();
    }
    let mut board = v_flex()
        .flex_1()
        .min_w(px(crate::shell::PAGE_MIN_W))
        .overflow_hidden()
        .h_full()
        .child(toolbar(this, search, cx));
    if let Some(form) = &this.form {
        board = board.child(form_bar(this, form.kind.clone(), form.input.clone(), cx));
    }
    board = board.child(grid(this, cx));
    let mut root = h_flex().absolute().inset_0().child(board);
    let mut overlay = None;
    match &this.detail {
        Some(d) if crate::panel::panels(cx).detail.pinned => root = root.child(d.clone()),
        // Floating: over the board's right side; a click elsewhere hides it.
        Some(d) => {
            overlay = Some(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .shadow_lg()
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_detail(cx)))
                    .child(d.clone()),
            )
        }
        None => {}
    }
    // Absolute, so a wide board scrolls inside the page instead of widening it.
    div().size_full().relative().child(root).children(overlay)
}

fn toolbar(
    this: &BoardView,
    search: Entity<InputState>,
    cx: &mut Context<BoardView>,
) -> impl IntoElement {
    let theme = cx.theme().clone();
    let mut chips = h_flex().gap_1().flex_wrap();
    for (i, chip) in Chip::ALL.into_iter().enumerate() {
        let on = chip.is_on(&this.filter);
        let mut b = Button::new(("chip", i))
            .label(format!("{} ({})", chip.label(), this.chip_counts[i]))
            .small()
            .child(crate::keymap::key_hint(&(i + 1).to_string()))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_chip(chip, cx)));
        b = if on { b.primary() } else { b.ghost() };
        chips = chips.child(b);
    }
    let filtered = !BoardFilter {
        include_closed: false,
        ..this.filter.clone()
    }
    .is_empty();
    if filtered {
        chips = chips.child(
            Button::new("chip-clear")
                .label("Clear")
                .small()
                .ghost()
                .child(crate::keymap::key_hint("0"))
                .on_click(cx.listener(|this, _, window, cx| this.clear_filters(window, cx))),
        );
    }
    let graveyard = this.filter.include_closed;
    chips = chips.child(div().flex_1()).child(
        Button::new("graveyard")
            .label(if graveyard {
                "Hide graveyard"
            } else {
                "Show graveyard"
            })
            .small()
            .ghost()
            .child(crate::keymap::key_hint("G"))
            .tooltip("Finished rows, below the open ones")
            .on_click(cx.listener(|this, _, _, cx| this.toggle_graveyard(cx))),
    );
    let counts = this.snapshot.as_ref().map(|s| {
        format!(
            "{} rows · {} waiting · {} available · {} in progress · {} blocked · {} answered",
            s.counts.rows,
            s.counts.waiting,
            s.counts.available,
            s.counts.in_progress,
            s.counts.blocked,
            s.counts.answered
        )
    });
    v_flex()
        .px_3()
        .py_2()
        .gap_1()
        .border_b_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(counts.unwrap_or_default()),
                )
                .child(div().flex_1())
                .child(div().w(px(200.0)).child(Input::new(&search).small()))
                .child(
                    Button::new("new-row")
                        .label("New row")
                        .small()
                        .primary()
                        .child(crate::keymap::key_hint("N"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_form(FormKind::Row, window, cx)
                        })),
                ),
        )
        .child(chips)
}

fn form_bar(
    this: &BoardView,
    kind: FormKind,
    input: Entity<InputState>,
    cx: &mut Context<BoardView>,
) -> impl IntoElement {
    let theme = cx.theme().clone();
    let label = match &kind {
        FormKind::Row => format!("New {} row", this.new_row_kind.label().to_lowercase()),
        FormKind::Task(row) => format!(
            "New task in {}",
            this.row_view(row).map_or("row", |r| r.row.title.as_str())
        ),
    };
    let mut bar = h_flex()
        .key_context(keys::FORM_CONTEXT)
        .on_action(cx.listener(|this, _: &CancelForm, window, cx| this.cancel_form(window, cx)))
        .px_3()
        .py_2()
        .gap_2()
        .border_b_1()
        .border_color(theme.border)
        .bg(theme.secondary)
        .child(div().text_sm().child(label));
    if kind == FormKind::Row {
        for (i, k) in pabrica_core::RowKind::ALL.into_iter().enumerate() {
            let mut b = Button::new(("kind", i))
                .label(k.label())
                .xsmall()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.new_row_kind = k;
                    cx.notify();
                }));
            b = if this.new_row_kind == k {
                b.primary()
            } else {
                b.ghost()
            };
            bar = bar.child(b);
        }
        if this.new_row_kind.takes_yolo() {
            let on = this.new_row_yolo;
            let b = Button::new("yolo")
                .label(if on { "YOLO on" } else { "YOLO off" })
                .xsmall()
                .tooltip("Agents decide for you and list each call on a Signoff at the end")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.new_row_yolo = !this.new_row_yolo;
                    cx.notify();
                }));
            bar = bar.child(if on { b.danger() } else { b.ghost() });
        }
        if !this.repos.is_empty() {
            bar = bar.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("in"),
            );
            let picks = std::iter::once(None).chain(this.repos.iter().cloned().map(Some));
            for (i, repo) in picks.enumerate() {
                let label = repo.as_ref().map_or("No repo".to_owned(), |r| r.0.clone());
                let on = this.new_row_repo == repo;
                let b = Button::new(("repo", i))
                    .label(label)
                    .xsmall()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.new_row_repo = repo.clone();
                        cx.notify();
                    }));
                bar = bar.child(if on { b.primary() } else { b.ghost() });
            }
        }
    }
    bar.child(div().flex_1().child(Input::new(&input).small()))
        .child(
            Button::new("form-add")
                .label("Add")
                .small()
                .primary()
                .child(crate::keymap::key_hint("Enter"))
                .on_click(cx.listener(|this, _, window, cx| this.submit_form(window, cx))),
        )
        .child(
            Button::new("form-cancel")
                .label("Cancel")
                .small()
                .ghost()
                .child(crate::keymap::key_hint("Esc"))
                .on_click(cx.listener(|this, _, window, cx| this.cancel_form(window, cx))),
        )
}

fn grid(this: &BoardView, cx: &mut Context<BoardView>) -> impl IntoElement {
    let theme = cx.theme().clone();
    let mut header = h_flex()
        .border_b_1()
        .border_color(theme.border)
        .child(column(0, div()).p_2().text_sm().child("Work"));
    for (i, col) in Column::ALL.into_iter().enumerate() {
        header = header.child(
            column(i + 1, div())
                .p_2()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(col.label()),
        );
    }

    let body = match (&this.snapshot, &this.error) {
        (None, Some(err)) => div()
            .p_4()
            .text_color(theme.danger)
            .child(err.clone())
            .into_any_element(),
        (None, None) => div()
            .p_4()
            .text_color(theme.muted_foreground)
            .child("Loading...")
            .into_any_element(),
        (Some(snap), _) if snap.rows.is_empty() => div()
            .p_4()
            .text_color(theme.muted_foreground)
            .child(
                if this.filter.text.is_none() && Chip::ALL.iter().all(|c| !c.is_on(&this.filter)) {
                    "No rows yet. Press n to add one."
                } else {
                    "No rows match the filters. Press 0 to clear them."
                },
            )
            .into_any_element(),
        (Some(_), _) => list(
            this.lanes.clone(),
            cx.processor(|this: &mut BoardView, i: usize, _, cx| {
                let this = &*this;
                let Some(snap) = this.snapshot.as_ref() else {
                    return div().into_any_element();
                };
                match snap.rows.get(i) {
                    Some(row) if this.graveyard_at == Some(i) => v_flex()
                        .child(graveyard_heading(snap.rows.len() - i, cx))
                        .child(lane(this, i, row, cx))
                        .into_any_element(),
                    Some(row) => lane(this, i, row, cx),
                    None => div().into_any_element(),
                }
            }),
        )
        .flex_1()
        .into_any_element(),
    };

    v_flex().flex_1().min_h_0().child(
        v_flex()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id("board-grid")
                    .key_context(keys::CONTEXT)
                    .track_focus(&this.focus)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)),
                    )
                    .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step(Dir::Up, cx)))
                    .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step(Dir::Down, cx)))
                    .on_action(cx.listener(|this, _: &SelectLeft, _, cx| this.step(Dir::Left, cx)))
                    .on_action(
                        cx.listener(|this, _: &SelectRight, _, cx| this.step(Dir::Right, cx)),
                    )
                    .on_action(cx.listener(|this, _: &OpenSelected, _, cx| this.open_selected(cx)))
                    .on_action(cx.listener(|this, _: &CloseDetail, _, cx| {
                        // With no pane open, Esc goes on to the workspace (e.g. to hide a floating sidebar).
                        if this.detail.is_some() {
                            this.close_detail(cx)
                        } else {
                            cx.propagate()
                        }
                    }))
                    .on_action(cx.listener(|this, _: &NewRow, window, cx| {
                        this.open_form(FormKind::Row, window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &NewTask, window, cx| {
                        if let Some(row) = this.selected_row() {
                            this.open_form(FormKind::Task(row), window, cx)
                        }
                    }))
                    .on_action(cx.listener(|this, _: &CloseTask, _, cx| this.close_task(cx)))
                    .on_action(cx.listener(|this, _: &ReopenTask, _, cx| this.reopen(cx)))
                    .on_action(cx.listener(|this, _: &StartTask, _, cx| this.start_task(cx)))
                    .on_action(cx.listener(|this, _: &Reassign, _, cx| this.reassign(cx)))
                    .on_action(
                        cx.listener(|this, _: &ToggleHold, _, cx| this.toggle_hold(None, cx)),
                    )
                    .on_action(cx.listener(|this, _: &SplitRow, _, cx| this.split(cx)))
                    .on_action(
                        cx.listener(|this, _: &MoveRowUp, _, cx| this.move_row(None, true, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &MoveRowDown, _, cx| this.move_row(None, false, cx)),
                    )
                    .on_action(cx.listener(|this, _: &MoveTaskUp, _, cx| this.move_task(true, cx)))
                    .on_action(
                        cx.listener(|this, _: &MoveTaskDown, _, cx| this.move_task(false, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &ToggleClosed, _, cx| this.toggle_closed(None, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &ToggleGraveyard, _, cx| this.toggle_graveyard(cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &OpenInBrowser, _, cx| this.open_in_browser(cx)),
                    )
                    .on_action(cx.listener(|this, _: &RefreshPr, _, cx| this.refresh_pr(cx)))
                    .on_action(cx.listener(|this, _: &OpenShell, window, cx| {
                        if this.detail.is_none() {
                            this.open_selected(cx);
                        }
                        this.with_detail(cx, |d, cx| d.open_shell(window, cx))
                    }))
                    .on_action(cx.listener(|this, _: &NextTab, _, cx| {
                        this.with_detail(cx, |d, cx| d.step_tab(true, cx))
                    }))
                    .on_action(cx.listener(|this, _: &PrevTab, _, cx| {
                        this.with_detail(cx, |d, cx| d.step_tab(false, cx))
                    }))
                    .on_action(cx.listener(|this, _: &FocusReply, window, cx| {
                        if this.detail.is_none() && matches!(this.sel, Some(Sel::Task(_))) {
                            this.open_selected(cx);
                        }
                        this.with_detail(cx, |d, cx| d.focus_reply(window, cx))
                    }))
                    .on_action(cx.listener(|this, _: &Allow, _, cx| {
                        this.with_detail(cx, |d, cx| d.answer_permission(true, cx))
                    }))
                    .on_action(cx.listener(|this, _: &Deny, _, cx| {
                        this.with_detail(cx, |d, cx| d.answer_permission(false, cx))
                    }))
                    .on_action(cx.listener(|this, _: &FilterAssignedToMe, _, cx| {
                        this.toggle_chip(Chip::AssignedToMe, cx)
                    }))
                    .on_action(cx.listener(|this, _: &FilterBlocked, _, cx| {
                        this.toggle_chip(Chip::BlockedOnMe, cx)
                    }))
                    .on_action(
                        cx.listener(|this, _: &FilterHasPr, _, cx| {
                            this.toggle_chip(Chip::HasPr, cx)
                        }),
                    )
                    .on_action(cx.listener(|this, _: &FilterDraftPr, _, cx| {
                        this.toggle_chip(Chip::DraftPr, cx)
                    }))
                    .on_action(cx.listener(|this, _: &FilterHasSession, _, cx| {
                        this.toggle_chip(Chip::HasSession, cx)
                    }))
                    .on_action(cx.listener(|this, _: &FilterReviewing, _, cx| {
                        this.toggle_chip(Chip::Reviewing, cx)
                    }))
                    .on_action(cx.listener(|this, _: &FilterClaudeAnswered, _, cx| {
                        this.toggle_chip(Chip::ClaudeAnswered, cx)
                    }))
                    .on_action(cx.listener(|this, _: &ClearFilters, window, cx| {
                        this.clear_filters(window, cx)
                    }))
                    .flex_1()
                    .min_h_0()
                    .overflow_x_scroll()
                    .track_scroll(&this.hscroll)
                    .child(
                        v_flex()
                            .size_full()
                            .min_w(gpui::rems(COL_MINS.iter().sum::<f32>() / 16.0))
                            .child(header)
                            .child(body),
                    ),
            )
            // Shown only while the columns are wider than the board.
            .child(
                div().absolute().inset_0().child(
                    Scrollbar::horizontal(&this.hscroll)
                        .id("board-hscroll")
                        .mode(ScrollbarMode::Always),
                ),
            ),
    )
}

/// The window's bottom bar: the board's busy line, errors and status, plus the board's keys
/// when `hints`. The shell draws it across the whole window, so side panels never cover it.
pub(crate) fn status_bar(this: &BoardView, hints: bool, cx: &gpui::App) -> Div {
    let theme = cx.theme();
    let mut footer = h_flex()
        .flex_none()
        .w_full()
        .px_3()
        .py_1()
        .gap_3()
        .text_xs()
        .bg(theme.title_bar)
        .border_t_1()
        .border_color(theme.border);
    if let Some(busy) = this.busy_line() {
        footer = footer.child(
            h_flex()
                .gap_1()
                .items_center()
                .text_color(theme.muted_foreground)
                .child(Spinner::new().xsmall().color(theme.info))
                .child(busy),
        );
    }
    if let (Some(e), Some(_)) = (&this.error, &this.snapshot) {
        footer = footer.child(div().text_color(theme.danger).child(e.clone()));
    }
    if let Some(s) = &this.status {
        footer = footer.child(div().text_color(theme.muted_foreground).child(s.clone()));
    }
    footer = footer.child(div().flex_1());
    if hints {
        footer = footer.child(div().text_color(theme.muted_foreground).child(
            "hjkl move · Enter open · n row · t task · c close · Alt+↑↓ rank · Ctrl+T shell",
        ));
    }
    footer
}

/// Sizes grid column `i` alike in the header and every lane, as `nav::column_widths` computes.
fn column<E: Styled>(i: usize, mut el: E) -> E {
    el.style().flex_grow = Some(COL_WEIGHTS[i]);
    el.flex_basis(px(0.0))
        .min_w(gpui::rems(COL_MINS[i] / 16.0))
        .overflow_hidden()
}

/// A card that just changed column slides in from the old column's side and fades in.
/// gpui shows the end state at once when reduce motion is on.
fn slide_in(
    this: &BoardView,
    id: &TaskId,
    card: impl IntoElement,
    cx: &Context<BoardView>,
) -> AnyElement {
    let Some(s) = this.slides.get(id).filter(|s| s.at.elapsed() < SLIDE) else {
        return card.into_any_element();
    };
    let scale = crate::panel::text_scale(cx);
    let widths = column_widths(f32::from(this.hscroll.bounds().size.width) / scale);
    let (a, b) = (s.from.index() + 1, s.to.index() + 1);
    let dist: f32 = widths[a.min(b)..a.max(b)].iter().sum::<f32>() * scale;
    let start = if a < b { -dist } else { dist };
    div()
        .relative()
        .child(card)
        .with_animation(
            ("slide", s.seq as usize),
            Animation::new(SLIDE).with_easing(ease_out_quint()),
            move |d, p| d.left(px(start * (1.0 - p))).opacity(0.4 + 0.6 * p),
        )
        .into_any_element()
}

/// The line above the first closed row; a click hides the graveyard again.
fn graveyard_heading(n: usize, cx: &mut Context<BoardView>) -> impl IntoElement {
    let theme = cx.theme().clone();
    h_flex()
        .id("graveyard-heading")
        .px_3()
        .py_1()
        .gap_2()
        .border_b_1()
        .border_color(theme.border)
        .bg(theme.secondary)
        .text_sm()
        .text_color(theme.muted_foreground)
        .cursor_pointer()
        .hover(|s| s.text_color(theme.foreground))
        .child(format!("Graveyard ({n}) · hide"))
        .child(crate::keymap::key_hint("G"))
        .on_click(cx.listener(|this, _, _, cx| this.toggle_graveyard(cx)))
}

fn is_selected(this: &BoardView, sel: &Sel) -> bool {
    this.sel.as_ref() == Some(sel)
}

fn lane(this: &BoardView, index: usize, view: &RowView, cx: &mut Context<BoardView>) -> AnyElement {
    let theme = cx.theme().clone();
    let id = view.row.id.clone();
    let mut line = h_flex()
        .id(("lane", index))
        .w_full()
        .items_start()
        .border_b_1()
        .border_color(theme.border)
        .when(ready_to_merge(view), |l| l.bg(theme.success.opacity(0.10)))
        .drag_over::<DragRow>(move |s, _, _, cx| s.border_t_2().border_color(cx.theme().primary))
        .on_drop(cx.listener({
            let id = id.clone();
            move |this, d: &DragRow, _, cx| this.move_row_before(d.0.clone(), id.clone(), cx)
        }));
    if this.dragging_row {
        return line.child(collapsed_header(view, cx)).into_any_element();
    }
    line = line.child(row_header(this, index, view, cx));
    for (i, col) in Column::ALL.into_iter().enumerate() {
        let mut cell = column(i + 1, v_flex())
            .p_1()
            .gap_1()
            .min_h(px(48.0))
            .drag_over::<DragTask>(|s, _, _, cx| s.bg(cx.theme().primary.opacity(0.10)))
            .on_drop(cx.listener(move |this, d: &DragTask, window, cx| {
                this.drop_on_column(d.0.clone(), col, window, cx)
            }));
        let tasks = col.tasks(view);
        if col == Column::Closed && !this.expanded.contains(&id) {
            let n = tasks.len();
            if n > 0 {
                let rid = id.clone();
                cell = cell.child(
                    div()
                        .id(("closed", index))
                        .p_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .cursor_pointer()
                        .hover(|s| s.text_color(theme.foreground))
                        .child(format!("{n} closed · show"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_closed(Some(rid.clone()), cx)
                        })),
                );
            }
        } else {
            for task in &tasks {
                let c = card(this, view, task, cx).into_any_element();
                cell = cell.child(slide_in(this, &task.task.id, c, cx));
            }
            if col == Column::Closed && !tasks.is_empty() {
                let rid = id.clone();
                cell = cell.child(
                    div()
                        .id(("closed-hide", index))
                        .px_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .cursor_pointer()
                        .child("hide")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_closed(Some(rid.clone()), cx)
                        })),
                );
            }
        }
        line = line.child(cell);
    }
    // Held rows and the graveyard are dimmed; both stay openable.
    if view.row.hold || !view.row.is_open() {
        line.opacity(0.55).into_any_element()
    } else {
        line.into_any_element()
    }
}

/// Everyone on the row, as overlapping avatars with a "+N" past four; hover lists their names.
fn avatars(this: &BoardView, index: usize, view: &RowView, cx: &Context<BoardView>) -> AnyElement {
    if view.agents.is_empty() {
        return div().into_any_element();
    }
    let ring = cx.theme().background;
    let names: Vec<String> = view.agents.iter().map(|a| agent_name(this, a)).collect();
    let mut stack = h_flex().id(("avatars", index)).flex_none();
    for (i, (a, name)) in view
        .agents
        .iter()
        .zip(&names)
        .take(AVATARS_SHOWN)
        .enumerate()
    {
        let b = badge(name, a.is_me(), cx).border_1().border_color(ring);
        stack = stack.child(if i == 0 { b } else { b.ml(px(-6.0)) });
    }
    if let Some(more) = avatar_overflow(names.len()) {
        let theme = cx.theme();
        stack = stack.child(
            badge("", false, cx)
                .ml(px(-6.0))
                .border_1()
                .border_color(ring)
                .bg(theme.muted)
                .text_color(theme.muted_foreground)
                .child(more),
        );
    }
    let tip: SharedString = names.join(", ").into();
    stack
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .into_any_element()
}

/// A small round badge with an agent's initials, like an avatar.
fn badge(name: &str, is_me: bool, cx: &Context<BoardView>) -> Div {
    let theme = cx.theme();
    let bg = if is_me { theme.primary } else { theme.accent };
    let fg = if is_me {
        theme.primary_foreground
    } else {
        theme.accent_foreground
    };
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .size(px(20.0))
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .text_size(px(9.0))
        .child(initials(name))
}

fn agent_name(this: &BoardView, id: &AgentId) -> String {
    this.agents
        .iter()
        .find(|a| &a.id == id)
        .map_or_else(|| id.0.clone(), |a| a.name.clone())
}

fn chip(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .px_1p5()
        .rounded_sm()
        .border_1()
        .border_color(color)
        .text_xs()
        .text_color(color)
        .max_w_full()
        .truncate()
        .child(text.into())
}

/// A lane while a row is dragged: just the kind stripe and the title.
fn collapsed_header(view: &RowView, cx: &Context<BoardView>) -> impl IntoElement {
    column(0, h_flex())
        .px_2()
        .py_1()
        .border_l_4()
        .border_color(kind_color(view.row.kind, cx))
        .text_sm()
        .child(div().min_w_0().truncate().child(view.row.title.clone()))
}

fn row_header(
    this: &BoardView,
    index: usize,
    view: &RowView,
    cx: &mut Context<BoardView>,
) -> impl IntoElement {
    let theme = cx.theme().clone();
    let id = view.row.id.clone();
    let selected = is_selected(this, &Sel::Row(id.clone()));
    let kind = kind_color(view.row.kind, cx);
    let mut chips = h_flex()
        .gap_1()
        .flex_wrap()
        .child(chip(view.row.kind.label(), kind).bg(kind.opacity(0.12)));
    if let Some(pr) = &view.pr {
        let (text, color) = remote_chip_text(pr);
        let color = match color {
            crate::detail::ChipTone::Good => theme.success,
            crate::detail::ChipTone::Bad => theme.danger,
            crate::detail::ChipTone::Busy => theme.warning,
            crate::detail::ChipTone::Plain => theme.muted_foreground,
        };
        let rid = id.clone();
        chips = chips.child(
            chip(text, color)
                .id(("pr-chip", index))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.open_pr_tab(rid.clone(), cx))),
        );
    } else if let Some(pr) = &view.row.pr {
        chips = chips.child(chip(format!("#{}", pr.number), theme.muted_foreground));
    }
    // The PR's head branch, else the row's own; only rows with a PR show it.
    let branch = view
        .pr
        .as_ref()
        .map(|p| p.head_branch.clone())
        .filter(|b| !b.is_empty())
        .or_else(|| view.row.branch.clone().filter(|_| view.row.pr.is_some()));
    if let Some(branch) = branch {
        chips = chips.child(chip(format!("⎇ {branch}"), theme.muted_foreground));
    }
    if let Some(wi) = &view.row.work_item {
        let text = match &view.work_item {
            Some(w) => format!("AB#{} {}", wi.id, w.state),
            None => format!("AB#{}", wi.id),
        };
        let rid = id.clone();
        chips = chips.child(
            chip(text, theme.info)
                .id(("wi-chip", index))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.open_wi_tab(rid.clone(), cx))),
        );
    }
    for dep in &view.row.depends_on {
        let open = this
            .row_view(dep)
            .map(|r| (r.row.title.clone(), r.row.is_open()));
        if let Some((title, true)) = open {
            chips = chips.child(chip(format!("needs {title}"), theme.warning));
        }
    }
    let rid = id.clone();
    chips = chips.child(
        chip(
            if view.row.hold { "On hold" } else { "Hold" },
            if view.row.hold {
                theme.warning
            } else {
                theme.muted_foreground
            },
        )
        .id(("hold", index))
        .cursor_pointer()
        .on_click(cx.listener(move |this, _, _, cx| this.toggle_hold(Some(rid.clone()), cx))),
    );
    if view.row.kind.takes_yolo() {
        let rid = id.clone();
        let (text, color) = yolo_chip(view.row.yolo, &theme);
        let fill = if view.row.yolo {
            color.opacity(0.15)
        } else {
            gpui::transparent_black()
        };
        chips = chips.child(
            chip(text, color)
                .bg(fill)
                .id(("yolo", index))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_yolo(rid.clone(), cx))),
        );
    }

    let avatars = avatars(this, index, view, cx);

    let click_id = id.clone();
    let title: SharedString = view.row.title.clone().into();
    column(0, v_flex())
        .id(("row-header", index))
        .p_2()
        .gap_1()
        .border_l_4()
        .border_color(kind)
        // A ring and a tint, so the keyboard cursor is easy to find (U24).
        .when(selected, |s| {
            s.border_2()
                .border_l_4()
                .border_color(theme.ring)
                .bg(theme.primary.opacity(0.16))
        })
        .cursor_pointer()
        .on_drag(DragRow(id.clone(), title.clone()), {
            let board = cx.entity().downgrade();
            move |d, _, _, cx| {
                let _ = board.update(cx, |b, cx| {
                    b.dragging_row = true;
                    b.lanes.remeasure();
                    cx.notify();
                });
                cx.new(|_| Ghost(d.1.clone()))
            }
        })
        .on_click(cx.listener(move |this, _, _, cx| this.click(Sel::Row(click_id.clone()), cx)))
        .child(
            h_flex()
                .gap_2()
                .child(div().flex_1().min_w_0().child(title))
                .child(short_ref(view.row.short_ref(), cx))
                .child(avatars),
        )
        .child(stepper(view.phase, cx))
        .child(chips)
}

fn stepper(phase: Phase, cx: &Context<BoardView>) -> impl IntoElement {
    let theme = cx.theme();
    let mut steps = h_flex().gap_1();
    for step in STEPS {
        let color: Hsla = if phase == Phase::Complete || step < phase {
            theme.success
        } else if step == phase {
            theme.primary
        } else {
            theme.muted
        };
        steps = steps.child(div().w(px(18.0)).h(px(4.0)).rounded_sm().bg(color));
    }
    h_flex()
        .flex_wrap()
        .gap_x_2()
        .items_center()
        .child(steps)
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(phase.label()),
        )
}

fn card(
    this: &BoardView,
    row: &RowView,
    t: &TaskView,
    cx: &mut Context<BoardView>,
) -> impl IntoElement {
    let theme = cx.theme().clone();
    let color = status_color(t.task.status, cx);
    let id = t.task.id.clone();
    let selected = is_selected(this, &Sel::Task(id.clone()));
    let blocked = t.task.status == TaskStatus::Blocked;
    let answered = t.task.status == TaskStatus::Answered;
    let who = t.assignee_name.clone();
    let mut meta = h_flex()
        .gap_1()
        .items_center()
        .child(short_ref(t.task.short_ref(), cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(theme.muted_foreground)
                .when(t.task.kind.label() != t.task.title, |d| {
                    d.child(t.task.kind.label())
                }),
        );
    if agent_working(t) {
        meta = meta.child(Spinner::new().xsmall().color(theme.info));
    }
    match &who {
        Some(name) => {
            let me = t.task.is_assigned_to_me();
            meta = meta
                .child(badge(name, me, cx))
                .child(div().min_w_0().truncate().text_xs().child(name.clone()));
        }
        None => {
            meta = meta.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if t.task.kind.runs_remotely() {
                        "Claude app"
                    } else {
                        "Unassigned"
                    }),
            )
        }
    }
    let title: SharedString = t.task.title.clone().into();
    let drop_id = id.clone();
    let click_id = id.clone();
    let mut card = v_flex()
        .id(SharedString::from(format!("card-{}", id.0)))
        .p_2()
        .gap_1()
        .rounded_md()
        .border_1()
        .border_l_4()
        .border_color(color)
        .bg(if blocked {
            theme.danger.opacity(0.10)
        } else if answered {
            color.opacity(0.10)
        } else {
            theme.secondary
        })
        .when(selected, |s| {
            s.border_2()
                .border_l_4()
                .border_color(theme.ring)
                .bg(theme.primary.opacity(0.18))
                .shadow_lg()
        })
        .cursor_pointer()
        .on_drag(DragTask(id.clone(), title.clone()), |d, _, _, cx| {
            cx.new(|_| Ghost(d.1.clone()))
        })
        .drag_over::<DragTask>(|s, _, _, cx| s.border_color(cx.theme().primary))
        .on_drop(cx.listener(move |this, d: &DragTask, window, cx| {
            this.drop_on_card(d.0.clone(), drop_id.clone(), window, cx)
        }))
        .on_click(cx.listener(move |this, _, _, cx| this.click(Sel::Task(click_id.clone()), cx)))
        .child(div().text_sm().child(title))
        .child(meta);
    if let Some(s) = &t.session {
        let ratio = if s.context_limit == 0 {
            0.0
        } else {
            (s.context_tokens as f32 / s.context_limit as f32).min(1.0)
        };
        card = card.child(
            div()
                .h(px(2.0))
                .w_full()
                .bg(theme.muted)
                .child(div().h_full().w(gpui::relative(ratio)).bg(theme.info)),
        );
    }
    // Dependency chips: only deps that are still open matter.
    for dep in &t.task.depends_on {
        if let Some(d) = row.tasks.iter().find(|x| &x.task.id == dep)
            && d.task.is_open()
            && Column::of(t) == Column::Waiting
        {
            card = card.child(chip(
                format!("after {}", d.task.title),
                theme.muted_foreground,
            ));
        }
    }
    if let Some(block) = &t.task.block {
        card = card.child(
            div()
                .text_xs()
                .text_color(theme.danger)
                .child(block.summary()),
        );
    }
    if answered {
        card = card.child(div().text_xs().text_color(color).child("Claude answered"));
    }
    card
}

/// The YOLO chip on a feature or bug row header (U9): magenta and filled when on.
pub(crate) fn yolo_chip(on: bool, theme: &gpui_component::Theme) -> (&'static str, Hsla) {
    if on {
        ("YOLO", theme.magenta)
    } else {
        ("YOLO off", theme.muted_foreground)
    }
}

/// The small muted `R7` / `T42` I use to name a row or task in chat.
fn short_ref(text: String, cx: &Context<BoardView>) -> Div {
    div()
        .flex_none()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}
