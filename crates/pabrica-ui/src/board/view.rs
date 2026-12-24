//! Board rendering: toolbar, quick-add bar, lanes, cards.

use gpui::{
    Animation, AnimationExt, AnyElement, AppContext, Context, Div, Entity, Hsla,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div, list, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputState};
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::scroll::{Scrollbar, ScrollbarMode};
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Sizable, WindowExt as _, h_flex, v_flex};
use pabrica_core::{AgentId, BoardFilter, Phase, RowView, TaskId, TaskStatus, TaskView};

use super::keys::{self, *};
use super::nav::{
    AVATARS_SHOWN, COL_MINS, COL_WEIGHTS, Chip, Column, Dir, Sel, agent_working, avatar_overflow,
    column_widths, initials, ready_to_merge,
};
use super::{BoardView, SLIDE};
use crate::theme::{kind_color, status_color};
use crate::webview::CTRL_TIP;

/// Pipeline phases shown on the stepper; Proposed and Complete are its ends.
const STEPS: [Phase; 6] = [
    Phase::Research,
    Phase::Plan,
    Phase::Development,
    Phase::Review,
    Phase::Test,
    Phase::HumanReview,
];

/// The row, its title and its place on the board.
#[derive(Clone)]
pub(super) struct DragRow(pub pabrica_core::RowId, pub SharedString, usize);
#[derive(Clone)]
pub(super) struct DragTask(pub TaskId, pub SharedString);

/// A card-sized copy of what is dragged, held where it was grabbed, following the pointer.
struct Ghost {
    title: SharedString,
    meta: SharedString,
    accent: gpui::Hsla,
}

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .w(px(260.0))
            .p_2()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_l_4()
            .border_color(self.accent)
            .bg(theme.secondary)
            .shadow_lg()
            .opacity(0.92)
            .child(div().text_sm().child(self.title.clone()))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(self.meta.clone()),
            )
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
    board = board.child(grid(this, cx));
    let mut root = h_flex().absolute().inset_0().child(board);
    let mut overlay = None;
    match &this.detail {
        // Modal: the shell draws it over the whole window.
        Some(_) if crate::panel::panels(cx).detail.modal => {}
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
                    // Else the board under it takes the click and the focus too.
                    .occlude()
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_detail(cx)))
                    .child(d.clone()),
            )
        }
        None => {}
    }
    // Absolute, so a wide board scrolls inside the page instead of widening it.
    div().size_full().relative().child(root).children(overlay)
}

/// Under this width the toolbar has short labels, so it is a few lines and not six.
const NARROW: f32 = 760.0;

fn toolbar(
    this: &BoardView,
    search: Entity<InputState>,
    cx: &mut Context<BoardView>,
) -> impl IntoElement {
    let theme = cx.theme().clone();
    let narrow = this.narrow;
    let me = cx.entity().downgrade();
    let width = gpui::canvas(
        move |b, _, cx| {
            let now = b.size.width < px(NARROW);
            if now != narrow {
                cx.defer(move |cx| {
                    let _ = me.update(cx, |this, cx| {
                        this.narrow = now;
                        cx.notify();
                    });
                });
            }
        },
        |_, _, _, _| {},
    );
    let mut chips = h_flex().gap_1().flex_wrap();
    for (i, chip) in Chip::ALL.into_iter().enumerate() {
        let on = chip.is_on(&this.filter);
        let label = if narrow { chip.short() } else { chip.label() };
        let mut b = Button::new(("chip", i))
            .debug_selector(move || format!("chip-{i}"))
            .label(format!("{label} ({})", this.chip_counts[i]))
            .when(narrow, |b| b.tooltip(chip.label()))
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
            .debug_selector(|| "graveyard".into())
            .label(match (narrow, graveyard) {
                (true, _) => "Graveyard",
                (_, true) => "Hide graveyard",
                _ => "Show graveyard",
            })
            .small()
            .ghost()
            .child(graveyard_key(cx))
            .tooltip(if graveyard {
                "Hides the finished rows"
            } else {
                "Shows the finished rows, below the open ones"
            })
            .on_click(cx.listener(|this, _, _, cx| this.toggle_graveyard(cx))),
    );
    v_flex()
        .debug_selector(|| "board-toolbar".into())
        .relative()
        .px_3()
        .py_2()
        .gap_1()
        .border_b_1()
        .border_color(theme.border)
        .child(width.absolute().size_full())
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(div().flex_1())
                .child(
                    div()
                        .debug_selector(|| "filter-box".into())
                        .flex_none()
                        .w(px(200.0))
                        .key_context(keys::FILTER_CONTEXT)
                        // Esc leaves the box for the board and keeps the text, as Todo and History do.
                        .on_action(cx.listener(|this, _: &LeaveFilter, window, cx| {
                            window.focus(&this.focus, cx)
                        }))
                        .child(Input::new(&search).small()),
                )
                .child(
                    Button::new("refresh-all")
                        .label(if narrow { "Refresh" } else { "Refresh all" })
                        .small()
                        .ghost()
                        .tooltip(
                            "Poll every PR and work item now, and look for new review requests",
                        )
                        .child(crate::keymap::key_hint("F5"))
                        .on_click(cx.listener(|this, _, _, cx| this.refresh_all(cx))),
                )
                .child(
                    Button::new("new-row")
                        .debug_selector(|| "filter-end".into())
                        .label("New row")
                        .small()
                        .primary()
                        .child(crate::keymap::key_hint("N"))
                        .on_click(cx.listener(|this, _, window, cx| this.open_new_row(window, cx))),
                ),
        )
        .child(chips)
}

fn grid(this: &BoardView, cx: &mut Context<BoardView>) -> impl IntoElement {
    let theme = cx.theme().clone();
    // In a narrow column the count drops under the label, so neither wraps mid-word.
    let head = |label: &'static str, col: Option<Column>| {
        let count = this.snapshot.as_ref().map(|s| {
            let shown = super::nav::column_count(&s.counts, col);
            let total = this
                .totals
                .as_ref()
                .map(|t| super::nav::column_count(t, col));
            super::nav::count_label(shown, total)
        });
        h_flex()
            .flex_wrap()
            .gap_x_2()
            .child(div().whitespace_nowrap().child(label))
            .children(count.map(|c| div().whitespace_nowrap().child(c)))
    };
    let mut header = h_flex()
        .border_b_1()
        .border_color(theme.border)
        .child(column(0, div()).p_2().text_sm().child(head("Work", None)));
    for (i, col) in Column::ALL.into_iter().enumerate() {
        header = header.child(
            column(i + 1, div())
                .p_2()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(head(col.label(), Some(col))),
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
                if this.filter.text.is_none()
                    && this.filter.kinds.is_empty()
                    && Chip::ALL.iter().all(|c| !c.is_on(&this.filter))
                {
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
                        .w_full()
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
            .child(this.width_mark(cx))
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
                    .map(|d| crate::keymap::on_jumps(d, cx, |this, j, _, cx| this.jump(j, cx)))
                    .on_action(cx.listener(|this, _: &OpenSelected, window, cx| {
                        this.open_selected_focused(window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &CloseDetail, _, cx| {
                        // With no pane open, Esc goes on to the workspace (e.g. to hide a floating sidebar).
                        if this.detail.is_some() {
                            this.close_detail(cx)
                        } else {
                            cx.propagate()
                        }
                    }))
                    .on_action(
                        cx.listener(|this, _: &NewRow, window, cx| this.open_new_row(window, cx)),
                    )
                    .on_action(cx.listener(|this, _: &NewTask, window, cx| {
                        if let Some(row) = this.selected_row() {
                            this.open_new_task(row, window, cx)
                        }
                    }))
                    .on_action(
                        cx.listener(|this, _: &CloseTask, window, cx| this.close_task(window, cx)),
                    )
                    .on_action(cx.listener(|this, _: &ReopenTask, _, cx| this.reopen(cx)))
                    .on_action(cx.listener(|this, _: &StartTask, _, cx| this.start_task(cx)))
                    .on_action(cx.listener(|this, _: &Reassign, _, cx| this.reassign(cx)))
                    .on_action(
                        cx.listener(|this, _: &ToggleYolo, _, cx| this.toggle_yolo(None, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &ToggleHold, w, cx| this.toggle_hold(None, w, cx)),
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
                        cx.listener(|this, _: &CloseRow, window, cx| this.close_row(window, cx)),
                    )
                    .on_action(cx.listener(|this, _: &ShowRowInfo, window, cx| {
                        this.show_row_info(window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &FocusFilter, window, cx| {
                        if let Some(s) = this.search.clone() {
                            s.update(cx, |s, cx| s.focus(window, cx));
                        }
                    }))
                    .on_action(
                        cx.listener(|this, _: &OpenInBrowser, _, cx| {
                            this.open_in_browser(false, cx)
                        }),
                    )
                    .on_action(cx.listener(|this, _: &OpenInSystemBrowser, _, cx| {
                        this.open_in_browser(true, cx)
                    }))
                    .on_action(cx.listener(|this, _: &OpenHere, _, cx| this.open_here(cx)))
                    .on_action(
                        cx.listener(|this, _: &OpenWaitingFor, _, cx| this.open_waiting_for(cx)),
                    )
                    .on_action(cx.listener(|this, _: &HandBack, _, cx| this.hand_back(cx)))
                    .on_action(cx.listener(|this, _: &RefreshPr, _, cx| this.refresh_pr(cx)))
                    .on_action(cx.listener(|this, _: &RefreshAll, _, cx| this.refresh_all(cx)))
                    .on_action(
                        cx.listener(|this, _: &UpdateBranch, _, cx| this.update_branch(None, cx)),
                    )
                    .on_action(cx.listener(|this, _: &TryAgain, _, cx| this.try_again_selected(cx)))
                    .on_action(cx.listener(|this, _: &ResumeQueue, _, cx| this.resume_selected(cx)))
                    .on_action(cx.listener(|this, _: &OpenShell, window, cx| {
                        if this.detail.is_none() {
                            this.open_selected(cx);
                        }
                        if this.detail.is_none() {
                            let why = "Select a row first, then open its shell.";
                            return window.push_notification(why, cx);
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
                        this.with_detail(cx, |d, cx| d.answer_permission_by_key(true, cx))
                    }))
                    .on_action(cx.listener(|this, _: &Deny, _, cx| {
                        this.with_detail(cx, |d, cx| d.answer_permission_by_key(false, cx))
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
            )
            .child(crate::theme::focus_ring(this.keyed, cx)),
    )
}

/// The window's bottom bar: the board's busy line, errors and status, plus the `keys` of the pane
/// that has them, most useful first. The shell draws it across the whole window, so side panels never cover it.
/// `taken` is what the folded toasts cover at its right end.
pub(crate) fn status_bar(
    this: &BoardView,
    keys: &[&str],
    lights: gpui::AnyElement,
    taken: gpui::Pixels,
    cx: &gpui::App,
) -> Div {
    let theme = cx.theme();
    let mut footer = h_flex()
        .flex_none()
        .w_full()
        .pl_3()
        .pr(px(12.0) + taken)
        .py_1()
        .gap_3()
        .text_xs()
        .bg(theme.title_bar)
        .border_t_1()
        .border_color(theme.border)
        .child(lights);
    if let Some((busy, words)) = this.busy_line() {
        let tip = gpui::SharedString::from(busy.clone());
        footer = footer.child(
            h_flex()
                .id("busy")
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                .gap_1()
                .items_center()
                .text_color(theme.muted_foreground)
                .child(Spinner::new().xsmall().color(theme.info))
                .children(words.then_some(busy)),
        );
    }
    if let (Some(e), Some(_)) = (&this.error, &this.snapshot) {
        footer = footer.child(selectable("status-error", e, theme.danger));
    }
    if let Some(s) = &this.status {
        footer = footer.child(selectable("status-text", s, theme.muted_foreground));
    }
    // One line high and wrapping, so a key that does not fit is left out whole.
    let mut line = h_flex()
        .debug_selector(|| "footer-keys".into())
        .flex_1()
        .min_w_0()
        .h(gpui::rems(1.0))
        .line_height(gpui::rems(1.0))
        .overflow_hidden()
        .flex_wrap()
        .justify_end()
        .text_color(theme.muted_foreground);
    for (i, k) in keys.iter().enumerate() {
        let dot = if i > 0 { " · " } else { "" };
        line = line.child(
            div()
                .debug_selector(move || format!("footer-key-{i}"))
                .flex_none()
                .whitespace_nowrap()
                .child(format!("{dot}{k}")),
        );
    }
    footer.child(line)
}

/// Status bar text you can select and copy, drawn as escaped markdown so it shows as typed.
fn selectable(id: &'static str, text: &str, color: Hsla) -> Div {
    let escaped = markdown_escape(text);
    div().min_w_0().text_color(color).child(
        gpui_component::text::TextView::markdown(id, escaped)
            .selectable(true)
            .on_link_click(|url, ev, _, cx| crate::webview::open_click(url, ev, cx)),
    )
}

/// `text` with markdown's special characters escaped, so it renders literally.
pub(crate) fn markdown_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "\\`*_{}[]<>()#+-.!|~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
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
            Animation::new(SLIDE).with_easing(super::nav::ease_in_out_cubic),
            move |d, p| d.left(px(start * (1.0 - p))).opacity(0.4 + 0.6 * p),
        )
        .into_any_element()
}

/// `g`, or its place in the leader menu: vim style has `g g` for the first row.
fn graveyard_key(cx: &gpui::App) -> impl IntoElement + use<> {
    let vim = crate::keymap::ActiveKeys::get(cx).vim();
    crate::keymap::key_hint(if vim { "Space M G" } else { "G" })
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
        .child(graveyard_key(cx))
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
        .debug_selector(move || format!("lane-{index}"))
        .w_full()
        .items_start()
        .border_b_1()
        .border_color(theme.border)
        .when(ready_to_merge(view), |l| l.bg(theme.success.opacity(0.10)))
        // The line shows where the row lands: above when moving up, below when down.
        .drag_over::<DragRow>(move |s, d, _, cx| {
            let s = s.border_color(cx.theme().primary);
            if d.2 > index {
                s.border_t_2()
            } else {
                s.border_b_2()
            }
        })
        .on_drop(cx.listener({
            let id = id.clone();
            move |this, d: &DragRow, _, cx| this.drop_row(d.0.clone(), id.clone(), cx)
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
            // A card can be dropped anywhere in the column, below its last card too.
            .self_stretch()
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
            // As on the TFS task board: a green + under the first column's cards adds a task.
            if i == 0 && view.row.is_open() {
                let rid = id.clone();
                cell = cell.child(
                    div()
                        .id(("add-task", index))
                        .size(px(22.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_sm()
                        .bg(theme.success)
                        .hover(|s| s.opacity(0.85))
                        .cursor_pointer()
                        .child(
                            gpui_component::Icon::new(gpui_component::IconName::Plus)
                                .size_4()
                                .text_color(theme.success_foreground),
                        )
                        .tooltip(|w, cx| Tooltip::new("Add a task to this row (t)").build(w, cx))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_new_task(rid.clone(), window, cx)
                        })),
                );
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
    // The line with the cursor is not, so the cursor shows in full.
    let here = match &this.sel {
        Some(Sel::Row(id)) => *id == view.row.id,
        Some(Sel::Task(id)) => view.tasks.iter().any(|t| t.task.id == *id),
        None => false,
    };
    if !here && (view.row.hold || !view.row.is_open()) {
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
    // Labelled lines first (ADO item, ADO task, PR, branch), then every other tag on its own line.
    // One fixed-width label column, so every value starts at the same x.
    let label = |text: SharedString| {
        h_flex()
            .flex_none()
            .w(px(68.0))
            .gap_0p5()
            .text_color(theme.muted_foreground)
            .child(text)
    };
    let line = || h_flex().w_full().min_w_0().gap_1().text_xs();
    let value = |text: String| div().min_w_0().truncate().child(text);
    let wi_text = |w: &pabrica_core::WorkItemRef| match &view.work_item {
        Some(s) => format!("AB#{} {}", w.id, s.title),
        None => format!("AB#{}", w.id),
    };
    let wi_kind = view
        .work_item
        .as_ref()
        .map(|s| s.kind.clone())
        .unwrap_or_default();
    let is_task = wi_kind.eq_ignore_ascii_case("task");
    let id_of_row = id.clone();
    let wi_url = view
        .work_item
        .as_ref()
        .map(|s| s.url.clone())
        .filter(|u| !u.is_empty());
    let wi_line = |id: &'static str, show: bool, cx: &mut Context<BoardView>| {
        let rid = id_of_row.clone();
        let url = wi_url.clone();
        match view.row.work_item.as_ref().filter(|_| show) {
            Some(w) => value(wi_text(w))
                .id((id, index))
                .tooltip({
                    let full = match &url {
                        Some(_) => format!("{}\n{CTRL_TIP}", wi_text(w)),
                        None => wi_text(w),
                    };
                    move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(full.clone()).build(window, cx)
                    }
                })
                .text_color(theme.info)
                .cursor_pointer()
                .hover(|s| s.underline())
                // The work item itself in TFS; pabrica's own summary when its URL is not known yet.
                .on_click(cx.listener(move |this, ev, _, cx| {
                    cx.stop_propagation();
                    match &url {
                        Some(u) => crate::webview::open_click(u, ev, cx),
                        None => this.open_wi_tab(rid.clone(), cx),
                    }
                }))
                .into_any_element(),
            None => div().into_any_element(),
        }
    };
    let parent = view
        .work_item
        .as_ref()
        .and_then(|s| s.parent.clone())
        .filter(|_| is_task);
    let item_label: SharedString = format!(
        "ADO {}:",
        super::nav::wi_short_kind(match (&parent, is_task) {
            (Some(p), _) => &p.kind,
            (None, true) => "",
            (None, false) => &wi_kind,
        })
    )
    .into();
    // A Task's FBI line is its parent, linked to the parent in TFS.
    let ado_item = line().child(label(item_label)).child(match parent {
        Some(p) => {
            let full = format!("AB#{} {}", p.wi.id, p.title);
            let tip = format!("{full}\n{CTRL_TIP}");
            value(full)
                .id(("wi-parent", index))
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                .text_color(theme.info)
                .cursor_pointer()
                .hover(|s| s.underline())
                .on_click(move |ev, _, cx| {
                    cx.stop_propagation();
                    crate::webview::open_click(&p.url, ev, cx);
                })
                .into_any_element()
        }
        None => wi_line("wi-item", !is_task, cx),
    });
    let ado_task = line()
        .child(label("ADO Task:".into()))
        .child(wi_line("wi-task", is_task, cx));
    let tone = |t: crate::detail::ChipTone| match t {
        crate::detail::ChipTone::Good => theme.success,
        crate::detail::ChipTone::Bad => theme.danger,
        crate::detail::ChipTone::Busy => theme.warning,
        crate::detail::ChipTone::Plain => theme.muted_foreground,
    };
    // Approved while the PR is open; Merge always, so merged and closed PRs still say so.
    let pr_status: Vec<_> = view
        .pr
        .as_ref()
        .map(|p| {
            let open = p.state == pabrica_core::PrState::Open;
            let (a, at) = super::nav::approved_text(p);
            let (m, mt) = super::nav::merge_text(p);
            // "behind main": hosts give no count, so the base it is behind is what it says.
            let m = match m {
                "behind" => format!("behind {}", p.base_branch),
                m => m.to_owned(),
            };
            let who = if p.approvers.is_empty() {
                "No approvals yet".to_owned()
            } else {
                format!("Approved by {}", p.approvers.join(", "))
            };
            let approved = open.then(|| {
                line().child(label("Approved:".into())).child(
                    value(a.into())
                        .id(("approved-line", index))
                        .text_color(tone(at))
                        .tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(who.clone()).build(window, cx)
                        }),
                )
            });
            let behind = super::nav::can_update_branch(view).then(|| {
                let rid = id.clone();
                gpui_component::button::Button::new(("update-branch", index))
                    .label("Update branch")
                    .xsmall()
                    .ghost()
                    .tooltip("The branch is behind its base. Merge the base in and push. Approvals may reset.")
                    .child(crate::keymap::key_hint("U"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.update_branch(Some(rid.clone()), cx)
                    }))
            });
            approved
                .into_iter()
                // Wraps: the button goes under the state when the card is narrow.
                .chain([line()
                    .flex_wrap()
                    .child(label("Merge:".into()))
                    .child(
                        value(m)
                            .text_color(tone(mt))
                            .debug_selector(move || format!("merge-text-{index}")),
                    )
                    .children(behind.map(|b| {
                        div()
                            .debug_selector(move || format!("update-branch-{index}"))
                            .child(b)
                    }))])
                .collect()
        })
        .unwrap_or_default();
    let mut chips = v_flex().gap_0p5().items_start();
    let pr_value = match (&view.pr, &view.row.pr) {
        (Some(p), _) => {
            // Grey while a draft, green once open for review.
            let color = if p.state == pabrica_core::PrState::Open && !p.draft {
                theme.success
            } else {
                theme.muted_foreground
            };
            let full = format!("#{} {}", p.pr.number, p.title);
            let tip = format!("{full}\n{CTRL_TIP}");
            value(full)
                .id(("pr-line", index))
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                .text_color(color)
                .cursor_pointer()
                .hover(|s| s.underline())
                .on_click({
                    let url = p.url.clone();
                    move |ev, _, cx| {
                        cx.stop_propagation();
                        crate::webview::open_click(&url, ev, cx);
                    }
                })
                .into_any_element()
        }
        (None, Some(pr)) => value(format!("#{}", pr.number))
            .text_color(theme.muted_foreground)
            .into_any_element(),
        (None, None) => div().into_any_element(),
    };
    // A personal row has no code: its blank PR, ADO and branch lines would be noise.
    let code = view.row.kind != pabrica_core::RowKind::Personal
        || view.row.pr.is_some()
        || view.row.work_item.is_some();
    chips = chips.when(code, |chips| {
        chips
            .child(
                line()
                    .child(
                        h_flex()
                            .flex_none()
                            .w(px(68.0))
                            .text_color(theme.muted_foreground)
                            .child(
                                gpui_component::Icon::new(gpui_component::IconName::Github)
                                    .xsmall(),
                            )
                            .child(":"),
                    )
                    .child(pr_value),
            )
            .children(pr_status)
            .child(ado_item)
            .child(ado_task)
            .child(line().child(label("branch:".into())).children(
                super::nav::branch_line(view).map(|b| {
                    let url = view.pr.as_ref().and_then(super::nav::branch_url);
                    value(b.clone())
                        .id(("branch-line", index))
                        .tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(b.clone()).build(window, cx)
                        })
                        .when_some(url, |d, url| {
                            d.text_color(theme.info)
                                .cursor_pointer()
                                .hover(|s| s.underline())
                                .on_click(move |ev, _, cx| {
                                    cx.stop_propagation();
                                    crate::webview::open_click(&url, ev, cx);
                                })
                        })
                }),
            ))
    });
    chips = chips.child(chip(view.row.kind.label(), kind).bg(kind.opacity(0.12)));
    if let Some(w) = &view.work_item {
        chips = chips.child(chip(
            format!("{} {}", super::nav::wi_short_kind(&w.kind), w.state),
            theme.info,
        ));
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
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.toggle_hold(Some(rid.clone()), window, cx)
        })),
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
                .when(selected, |c| c.debug_selector(|| "yolo-chip".into()))
                .flex()
                .items_center()
                .gap_1()
                .children(selected.then(yolo_key))
                .id(("yolo", index))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_yolo(Some(rid.clone()), cx)
                })),
        );
    }

    let avatars = avatars(this, index, view, cx);

    let click_id = id.clone();
    let title: SharedString = view.row.title.clone().into();
    column(0, v_flex())
        .debug_selector(move || format!("row-card-{index}"))
        .id(("row-header", index))
        .p_2()
        .gap_1()
        .border_l_4()
        .border_color(kind)
        // A ring and a tint, so the keyboard cursor is easy to find (U24).
        .when(selected, |s| {
            let (fill, edge) = crate::theme::cursor_colors(this.keyed, cx);
            s.border_2().border_l_4().border_color(edge).bg(fill)
        })
        .cursor_pointer()
        .on_drag(DragRow(id.clone(), title.clone(), index), {
            let board = cx.entity().downgrade();
            let row_kind_label: SharedString = view.row.kind.label().into();
            move |d, _, _, cx| {
                let _ = board.update(cx, |b, cx| {
                    b.dragging_row = true;
                    b.lanes.remeasure();
                    cx.notify();
                });
                let meta: SharedString = row_kind_label.clone();
                cx.new(|_| Ghost {
                    title: d.1.clone(),
                    meta,
                    accent: kind,
                })
            }
        })
        .on_click(cx.listener(move |this, _, _, cx| this.click(Sel::Row(click_id.clone()), cx)))
        .relative()
        .children(selected.then(|| this.cursor_mark(cx)))
        .children(selected.then(|| crate::item_menu::here(cx)))
        .child(
            h_flex()
                .gap_2()
                .child(div().flex_1().min_w_0().child(title))
                .child(short_ref(view.row.short_ref(), cx))
                .child(avatars),
        )
        .child(stepper(view.phase, cx))
        .child(chips)
        .context_menu({
            let items = super::nav::row_copy_items(view);
            move |menu, _, _| copy_menu(menu, &items)
        })
}

/// Right-click Copy entries: each puts its text on the clipboard.
fn copy_menu(
    mut menu: gpui_component::menu::PopupMenu,
    items: &[(&'static str, String)],
) -> gpui_component::menu::PopupMenu {
    for (label, text) in items {
        let text = text.clone();
        menu = menu.item(gpui_component::menu::PopupMenuItem::new(*label).on_click(
            move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone())),
        ));
    }
    menu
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
    // Beside a pane that has the keys, the card's own do something else.
    let keyed = selected && this.keyed;
    let blocked = t.task.status == TaskStatus::Blocked;
    let answered = t.task.status == TaskStatus::Answered;
    let who = t.assignee_name.clone();
    let mut meta = h_flex()
        .gap_1()
        // A narrow column puts who has it on its own line instead of clipping it.
        .flex_wrap()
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
    if t.task.resolution == Some(pabrica_core::Resolution::Cancelled) {
        meta = meta.child(div().text_xs().text_color(theme.warning).child("Skipped"));
    }
    // Clicking who has it opens the Assignee menu, as in the detail pane.
    let choices = if t.task.is_open() {
        crate::detail::assign_choices(&this.agents, t.task.kind)
    } else {
        Vec::new()
    };
    let label = match &who {
        Some(name) => name.clone(),
        None if t.task.kind.runs_remotely() => "Claude app".to_owned(),
        None => "Unassigned".to_owned(),
    };
    if let Some(name) = &who {
        meta = meta.child(badge(name, t.task.is_assigned_to_me(), cx));
    }
    let who_el = if choices.is_empty() {
        div()
            .min_w_0()
            .truncate()
            .text_xs()
            .when(who.is_none(), |d| d.text_color(theme.muted_foreground))
            .child(label)
            .into_any_element()
    } else {
        use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
        let (board, task, current) = (
            cx.entity().downgrade(),
            t.task.id.clone(),
            t.task.assignee.clone(),
        );
        Button::new(SharedString::from(format!("assign-{}", t.task.id.0)))
            .debug_selector({
                let id = t.task.id.clone();
                move || format!("assign-{}", id.0)
            })
            .max_w_full()
            .accessibility_label(label.clone())
            .child(div().min_w_0().truncate().child(label))
            .when(keyed, |b| {
                let key = crate::keymap::key_hint("A");
                b.child(div().debug_selector(|| "card-key".into()).child(key))
            })
            .xsmall()
            .ghost()
            .tooltip("Who does it")
            .dropdown_menu(move |mut menu, _, _| {
                for (name, agent) in &choices {
                    let (board, task, agent) = (board.clone(), task.clone(), agent.clone());
                    let item = PopupMenuItem::new(name.clone())
                        .checked(agent == current)
                        .on_click(move |_, _, cx| {
                            let cmd = pabrica_core::Command::TaskAssign {
                                id: task.clone(),
                                agent: agent.clone(),
                            };
                            let _ = board.update(cx, |b, cx| b.send(vec![cmd], "Assigned", cx));
                        });
                    menu = menu.item(item);
                }
                menu
            })
            .into_any_element()
    };
    meta = meta.child(div().max_w_full().min_w_0().child(who_el));
    let title: SharedString = t.task.title.clone().into();
    let drop_id = id.clone();
    let click_id = id.clone();
    let mut card = v_flex()
        .debug_selector({
            let id = id.clone();
            move || format!("card-{}", id.0)
        })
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
            let (fill, edge) = crate::theme::cursor_colors(this.keyed, cx);
            s.border_2()
                .border_l_4()
                .border_color(edge)
                .bg(fill)
                .shadow_lg()
        })
        .cursor_pointer()
        .on_drag(DragTask(id.clone(), title.clone()), {
            let meta: SharedString = t.task.kind.label().into();
            move |d, _, _, cx| {
                cx.new(|_| Ghost {
                    title: d.1.clone(),
                    meta: meta.clone(),
                    accent: color,
                })
            }
        })
        .drag_over::<DragTask>(|s, _, _, cx| s.border_color(cx.theme().primary))
        .on_drop(cx.listener(move |this, d: &DragTask, window, cx| {
            this.drop_on_card(d.0.clone(), drop_id.clone(), window, cx)
        }))
        .on_click(cx.listener(move |this, _, _, cx| this.click(Sel::Task(click_id.clone()), cx)))
        .relative()
        .children(selected.then(|| this.cursor_mark(cx)))
        .children(selected.then(|| crate::item_menu::here(cx)))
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
    if let Some(why) = t.task.why() {
        let color = match t.task.block {
            Some(_) => theme.danger,
            None => theme.warning,
        };
        let name = format!("why-{}", t.task.id);
        // A long command or question is whole in the task's panel.
        let line = div()
            .text_xs()
            .text_color(color)
            .line_clamp(6)
            .text_ellipsis()
            .child(why);
        card = card.child(line.debug_selector(|| name));
    }
    if matches!(
        t.task.block,
        Some(pabrica_core::BlockReason::AgentFailed { .. })
    ) {
        let retry_id = id.clone();
        card = card.child(
            h_flex().child(
                Button::new(SharedString::from(format!("retry-{}", id.0)))
                    .debug_selector({
                        let id = id.clone();
                        move || format!("retry-{}", id.0)
                    })
                    .label("Try again")
                    .when(keyed, |b| b.child(crate::keymap::key_hint("E")))
                    .xsmall()
                    .ghost()
                    .tooltip("Resume the same session. Open the task to add a note or start over.")
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.try_again(retry_id.clone(), cx)),
                    ),
            ),
        );
    }
    if answered {
        card = card.child(div().text_xs().text_color(color).child("Claude answered"));
    }
    if let Some(why) = t.retrying.clone() {
        card = card.child(div().text_xs().text_color(theme.warning).child(why));
    }
    if t.queue_paused {
        card = card.child(
            h_flex()
                .gap_x_1()
                .flex_wrap()
                .items_center()
                .text_xs()
                .text_color(theme.warning)
                .child("Queue paused")
                .child(
                    Button::new(SharedString::from(format!("resume-{}", id.0)))
                        .debug_selector({
                            let id = id.clone();
                            move || format!("resume-{}", id.0)
                        })
                        // The word and the key do not fit side by side on a narrow card.
                        .when(!keyed, |b| b.label("Resume"))
                        .when(keyed, |b| {
                            b.icon(gpui_component::IconName::Play)
                                .child(crate::keymap::key_hint("Alt+E"))
                        })
                        .xsmall()
                        .ghost()
                        .tooltip("Resume the queue")
                        .on_click(cx.listener(|this, _, _, cx| this.resume_queue(cx))),
                ),
        );
    }
    if let Some((wait_id, on)) = t.waiting_for.clone().zip(t.waits_on.as_ref()) {
        let (name, yours) = (on.name.clone(), on.yours.clone());
        let back_key = this.keyed && yours.is_some() && yours == this.hands_back();
        card = card.child(
            h_flex()
                .gap_x_1()
                .flex_wrap()
                .items_center()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if yours.is_some() {
                    "You have"
                } else {
                    "Waiting for"
                })
                .child(
                    Button::new(SharedString::from(format!("waits-{}", id.0)))
                        .debug_selector({
                            let id = id.clone();
                            move || format!("waits-{}", id.0)
                        })
                        .label(name.clone())
                        .when(keyed, |b| b.child(crate::keymap::key_hint("W")))
                        .xsmall()
                        .ghost()
                        .tooltip(match &on.repo {
                            Some(r) => {
                                format!(
                                    "All rows of {r} share one folder, one at a time. Open {name}"
                                )
                            }
                            None => format!("Agents do one task per row at a time. Open {name}"),
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.show_task(wait_id.clone(), cx)
                        })),
                )
                .children((on.repo.as_ref()).map(|r| {
                    let line = div().max_w_full().truncate().child(format!("in {r}"));
                    line.debug_selector(|| format!("shared-{}", id.0))
                }))
                .children(yours.map(|session| {
                    let back = format!("back-{}", id.0);
                    Button::new(SharedString::from(back.clone()))
                        .debug_selector(move || back.clone())
                        .label("Hand back")
                        .xsmall()
                        .ghost()
                        .tooltip("Closes your Claude, so an agent can start here  Ctrl+Shift+H")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.hand_back_session(session.clone(), cx)
                        }))
                }))
                // Beside the button and not in it, so a narrow card shows it on the next line.
                .children(back_key.then(|| {
                    let hint = crate::keymap::key_hint("Ctrl+Shift+H");
                    div().debug_selector(|| "back-key".into()).child(hint)
                })),
        );
    }
    let items = vec![
        ("Copy title", t.task.title.clone()),
        ("Copy task ref", t.task.short_ref()),
        ("Copy row title", row.row.title.clone()),
    ];
    card.context_menu(move |menu, _, _| copy_menu(menu, &items))
}

/// The YOLO chip on a feature or bug row header (U9): magenta and filled when on.
pub(crate) fn yolo_chip(on: bool, theme: &gpui_component::Theme) -> (&'static str, Hsla) {
    if on {
        ("YOLO", theme.magenta)
    } else {
        ("YOLO off", theme.muted_foreground)
    }
}

/// The key on the YOLO chip of the row it acts on.
pub(crate) fn yolo_key() -> impl IntoElement {
    let hint = crate::keymap::key_hint("Ctrl+Alt+Y");
    div()
        .debug_selector(|| "yolo-key".into())
        .ml_1()
        .child(hint)
}

/// The small muted `R7` / `T42` I use to name a row or task in chat.
fn short_ref(text: String, cx: &Context<BoardView>) -> Div {
    div()
        .flex_none()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

#[cfg(test)]
mod tests {
    #[test]
    fn status_text_is_escaped_so_it_shows_as_typed() {
        assert_eq!(
            super::markdown_escape("poll_pr failed: *404* [gh]"),
            "poll\\_pr failed: \\*404\\* \\[gh\\]"
        );
    }
}
