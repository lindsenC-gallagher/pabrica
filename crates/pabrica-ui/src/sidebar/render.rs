//! Drawing the sidebar.

use gpui::{
    AnyElement, App, AppContext, Context, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};

use gpui_component::{
    ActiveTheme, Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    h_flex, v_flex,
};
use pabrica_core::{NotifyGroup, Page, TaskStatus};

use crate::keymap::{
    self, AskClaude, Jump, NextKind, OpenPalette, OpenSelected, PrevKind, SelectNext, SelectPrev,
    TogglePin,
};
use crate::panel::{self, Side};
use crate::theme::{remote_state_color, status_color};

use super::*;

pub(super) fn badge(n: u32, bg: Hsla, fg: Hsla) -> impl IntoElement {
    div()
        .px_1p5()
        .min_w(px(18.0))
        .h(px(18.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .text_xs()
        .child(n.to_string())
}

/// The PRs entry's tooltip: my PR numbers, then its keys.
fn prs_tip(mine: crate::prs::MyPrs, cx: &App) -> String {
    let keys: Vec<String> = [
        keys_of(&crate::keymap::ShowPrs, cx),
        keys_of(&crate::keymap::Leader, cx).map(|k| format!("{k} p")),
    ]
    .into_iter()
    .flatten()
    .collect();
    format!(
        "GitHub's PR inbox. Your open PRs: {}\n{}",
        mine.label(),
        keys.join(", ")
    )
}

impl Sidebar {
    /// The green dot of a PagerDuty shift I am on.
    pub(super) fn shift_dot(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let on = self.on_call.as_ref()?;
        let until = on.until.map_or_else(String::new, |t| {
            let t = t.with_timezone(&crate::history::local_tz());
            format!(" until {}", t.format("%a %H:%M"))
        });
        let tip = format!("On call: {}, level {}{until}", on.name, on.escalation_level);
        Some(
            div()
                .id("on-shift")
                .debug_selector(|| "on-shift".into())
                .size(px(8.0))
                .flex_none()
                .rounded_full()
                .bg(status_color(TaskStatus::Answered, cx))
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                }),
        )
    }

    /// The red number of alerts nobody acknowledged.
    pub(super) fn alert_badge(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let red = status_color(TaskStatus::Blocked, cx);
        let fg = cx.theme().danger_foreground;
        (self.alerts > 0).then(|| {
            div()
                .debug_selector(|| "alerts".into())
                .child(badge(self.alerts, red, fg))
        })
    }
}

/// The header button that collapses the sidebar to icons, or expands it again.
pub(super) fn collapse_button(collapsed: bool, cx: &App) -> Button {
    let keys = keys_of(&keymap::ToggleSidebar, cx).unwrap_or_default();
    let (icon, tip) = if collapsed {
        (IconName::PanelLeftOpen, "Expand")
    } else {
        (IconName::PanelLeftClose, "Collapse")
    };
    Button::new("sidebar-collapse")
        .icon(icon)
        .ghost()
        .small()
        .tooltip(format!("{tip}  {keys}"))
        .on_click(move |_, window, cx| panel::set_sidebar_collapsed(!collapsed, window, cx))
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.contains_focused(window, cx);
        self.end_peek(focused);
        let collapsed = self.is_collapsed(cx);
        let theme = cx.theme();
        let (muted, danger_fg, warning, warning_fg, success_fg) = (
            theme.muted_foreground,
            theme.danger_foreground,
            theme.warning,
            theme.warning_foreground,
            theme.success_foreground,
        );
        let blocked_red = status_color(TaskStatus::Blocked, cx);
        let answered_green = status_color(TaskStatus::Answered, cx);

        let mut nav = v_flex().gap_0p5();
        for (i, page) in Page::ALL.into_iter().enumerate() {
            if self.off.contains(&page) {
                continue;
            }
            let count = match page {
                Page::Board => (self.blocked, blocked_red, danger_fg),
                Page::Todo => (self.todo_due, warning, warning_fg),
                _ => (0, muted, muted),
            };
            let mut right = h_flex().gap_2();
            if count.0 > 0 {
                right = right.child(badge(count.0, count.1, count.2));
            }
            if page == Page::Board && self.answered > 0 {
                right = right.child(badge(self.answered, answered_green, success_fg));
            }
            // The PagerDuty line has them while DevOps is open.
            if page == Page::Devops && self.page != Page::Devops {
                right = right
                    .children(self.shift_dot(cx))
                    .children(self.alert_badge(cx));
            }
            if page == Page::Prs {
                let t = cx.theme();
                if self.my_prs.draft > 0 {
                    right = right.child(badge(self.my_prs.draft, t.muted, t.muted_foreground));
                }
                if self.my_prs.review > 0 {
                    right = right.child(badge(self.my_prs.review, t.info, t.info_foreground));
                }
            }
            if let Some(keys) = keys_of(page_action(page).as_ref(), cx) {
                right = right.child(div().text_xs().text_color(muted).child(keys));
            }
            let mut icon = Icon::new(page_icon(page));
            // Collapsed, the badge has no room, so the icon takes its colour.
            if collapsed && count.0 > 0 {
                icon = icon.text_color(count.1);
            } else if collapsed && page == Page::Devops && self.alerts > 0 {
                icon = icon.text_color(blocked_red);
            } else if collapsed && page == Page::Prs && self.my_prs.review > 0 {
                icon = icon.text_color(cx.theme().info);
            }
            let icon = icon.into_any_element();
            let label: SharedString = match page {
                // Collapsed, the tooltip is the label, so it carries the numbers.
                Page::Prs if collapsed => format!("PRs: {}", self.my_prs.label()).into(),
                _ => page.label().into(),
            };
            let mut row = self.row(i, focused, icon, label, right, cx);
            // DevOps marks the line of its view instead.
            if page == self.page && (page != Page::Devops || collapsed) {
                row = row.relative().child(self.page_mark(cx));
            }
            if page == Page::Prs && !collapsed {
                let tip = prs_tip(self.my_prs, cx);
                row = row.tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                });
            }
            if page == self.page && !self.tab_front {
                let t = cx.theme();
                // The cursor's fill shows over it.
                let cursor = focused && i == self.cursor && self.sub.is_none();
                row = row
                    .when(!cursor, |r| r.bg(t.sidebar_accent))
                    .text_color(t.sidebar_accent_foreground)
                    .font_weight(FontWeight::SEMIBOLD);
            }
            nav = nav.child(row);
            if page == Page::Board && self.page == Page::Board && !collapsed {
                nav = nav.child(self.kind_menu(focused, cx));
            }
            if page == Page::Devops && self.page == Page::Devops && !collapsed {
                nav = nav.child(self.devops_menu(focused, cx));
            }
        }

        let has_recent = !collapsed && !(self.pins.is_empty() && self.recent.is_empty());
        let mut recent = v_flex().gap_0p5();
        if !self.pins.is_empty() && !collapsed {
            recent = recent.child(self.section_head(Fold::Pinned, cx));
        }
        for (j, pin) in self.shown_pins().iter().enumerate() {
            let icon = match self.favicons.get(&pin_icon_url(pin)).cloned().flatten() {
                Some(image) => gpui::img(image).size(px(16.0)).into_any_element(),
                None => Icon::new(IconName::Globe)
                    .small()
                    .text_color(muted)
                    .into_any_element(),
            };
            let title = SharedString::from(pin.title.clone());
            let url = pin.url.clone();
            let line = self
                .row(
                    Page::ALL.len() + j,
                    focused,
                    icon,
                    title.clone(),
                    h_flex(),
                    cx,
                )
                .text_sm()
                .debug_selector(move || format!("pin-{j}"))
                .on_drag(DragPin(j, title), |d, _, _, cx| {
                    cx.new(|_| PinGhost(d.1.clone()))
                })
                // The line shows where the pin lands: above when moving up, below when down.
                .drag_over::<DragPin>(move |s, d, _, cx| {
                    let s = s.border_color(cx.theme().primary);
                    if d.0 > j {
                        s.border_t_2()
                    } else {
                        s.border_b_2()
                    }
                })
                .on_drop(cx.listener(move |s, d: &DragPin, _, cx| s.move_pin(d.0, j, cx)));
            recent = recent.child(if collapsed {
                line
            } else {
                line.tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(url.clone()).build(window, cx)
                })
            });
        }
        if !collapsed {
            if !self.recent.is_empty() {
                recent = recent.child(self.section_head(Fold::Recent, cx));
            }
            for (j, item) in self.shown_recent().iter().enumerate() {
                let mut right = h_flex().gap_1();
                if item.pinned {
                    right = right.child(Icon::new(IconName::Star).xsmall().text_color(muted));
                }
                if let Some(state) = item.state {
                    right = right.child(
                        div()
                            .size(px(8.0))
                            .rounded_full()
                            .bg(remote_state_color(state, cx)),
                    );
                }
                // No key hint: it squeezed the title; the keys are in the shortcut sheet.
                let icon = Icon::new(entity_icon(&item.target))
                    .small()
                    .text_color(muted)
                    .into_any_element();
                let i = self.recent_start() + j;
                let title = SharedString::from(item.title.clone());
                let mut line = self
                    .row(i, focused, icon, title.clone(), right, cx)
                    .text_sm();
                // The title is cut to fit; hover shows all of it.
                if !self.is_collapsed(cx) {
                    line = line.tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(title.clone()).build(window, cx)
                    });
                }
                recent = recent.child(line);
            }
        }

        let working = self
            .active
            .iter()
            .any(|a| look(Some(a.state)) == Look::Busy);
        let theme = cx.theme();
        let mut title = h_flex()
            .px_2()
            .h(px(32.0))
            .justify_between()
            .font_weight(FontWeight::SEMIBOLD)
            .child(
                h_flex()
                    .gap_1p5()
                    .when(!collapsed, |t| {
                        t.child(factory_logo(working, theme.muted_foreground))
                            .child("pabrica")
                    })
                    .when(!collapsed && pabrica_config::profile().is_demo(), |t| {
                        t.child(
                            div()
                                .id("demo-badge")
                                .px_1p5()
                                .rounded_sm()
                                .border_1()
                                .border_color(theme.warning)
                                .text_xs()
                                .text_color(theme.warning)
                                .child("Demo"),
                        )
                    }),
            );
        title = title.child(collapse_button(collapsed, cx));
        if collapsed {
            title = title.justify_center().px_0();
        }
        let root = v_flex()
            .relative()
            .track_focus(&self.focus)
            .key_context(keymap::SIDEBAR)
            .on_action(cx.listener(|s, _: &SelectPrev, _, cx| s.step_up(cx)))
            .on_action(cx.listener(|s, _: &SelectNext, _, cx| s.step_down(cx)))
            .on_action(cx.listener(|s, _: &NextKind, w, cx| s.step_kind(1, w, cx)))
            .on_action(cx.listener(|s, _: &keymap::MoveUp, _, cx| s.move_pin_by(-1, cx)))
            .on_action(cx.listener(|s, _: &keymap::MoveDown, _, cx| s.move_pin_by(1, cx)))
            .on_action(cx.listener(|s, _: &PrevKind, w, cx| s.step_kind(-1, w, cx)))
            .on_action(cx.listener(|s, _: &OpenSelected, _, cx| s.open_cursor(cx)))
            .on_action(cx.listener(|s, _: &TogglePin, _, cx| s.toggle_pin(cx)))
            .on_action(
                cx.listener(|s, _: &keymap::FoldPinned, _, cx| s.toggle_fold(Fold::Pinned, cx)),
            )
            .on_action(
                cx.listener(|s, _: &keymap::FoldRecent, _, cx| s.toggle_fold(Fold::Recent, cx)),
            )
            .on_action(
                cx.listener(|s, _: &keymap::FoldAgents, _, cx| s.toggle_fold(Fold::Agents, cx)),
            )
            .on_action(cx.listener(|s, _: &keymap::TallerAgents, _, cx| {
                s.size_agents(Some(panel::RESIZE_STEP), cx)
            }))
            .on_action(cx.listener(|s, _: &keymap::ShorterAgents, _, cx| {
                s.size_agents(Some(-panel::RESIZE_STEP), cx)
            }))
            .on_action(cx.listener(|s, _: &keymap::FitAgents, _, cx| s.size_agents(None, cx)))
            .w(px(self.width(cx)))
            .flex_none()
            .h_full()
            .p_2()
            .gap_2()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(title)
            .child(
                div()
                    .id("sidebar-nav")
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.nav_scroll)
                    .child(nav),
            )
            .child(
                crate::hover_scroll::hover_scroll_list(
                    "sidebar-recent",
                    &self.recent_scroll,
                    recent,
                )
                // A title and two lines always show, so the cursor has somewhere to be.
                .when(has_recent, |d| d.min_h(gpui::rems(6.)).flex_shrink_0()),
            )
            .child(self.footer(focused, cx))
            .child(crate::theme::focus_ring(focused, cx))
            .child(crate::reading_cursor::mark(cx, |s: &mut Self, b| {
                s.drawn.1 = b.size.height
            }));
        let root = keymap::on_jumps(root, cx, |s, j: Jump, _, cx| {
            s.go_to(j.from(s.cursor, s.len()), cx)
        });
        // p_2 below the footer.
        let root = panel::on_resize_agents(root, 8.0);
        if collapsed {
            return root;
        }
        panel::on_resize(root.child(panel::handle(Side::Sidebar, cx)), Side::Sidebar)
    }
}

impl Sidebar {
    pub(super) fn row(
        &self,
        i: usize,
        focused: bool,
        icon: AnyElement,
        label: SharedString,
        right: gpui::Div,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = cx.theme();
        let mut row = h_flex()
            .id(("sidebar-row", i))
            .gap_2()
            .px_2()
            .h(gpui::rems(1.875))
            .flex_none()
            .rounded_md()
            .border_1()
            .border_color(theme.transparent)
            // Fainter than the current page, so a stale hover never looks like a second selection.
            .hover(|s| s.bg(theme.sidebar_accent.opacity(0.4)))
            .on_click(cx.listener(move |s, _, _, cx| s.open(i, cx)))
            .child(icon);
        if self.is_collapsed(cx) {
            row = row.justify_center().tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(label.clone()).build(window, cx)
            });
        } else {
            row = row
                .child(div().flex_1().truncate().child(label))
                .child(right);
        }
        if i == self.cursor && self.sub.is_none() {
            let (fill, edge) = crate::theme::cursor_colors(focused, cx);
            row = row.bg(fill).border_color(edge);
            if i < Page::ALL.len() {
                row = row.relative().child(self.cursor_mark(cx));
            }
        }
        row
    }

    pub(super) fn footer(&self, focused: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let paused = self.queue.as_ref().is_some_and(|q| q.paused);
        let ask_keys = keys_of(&AskClaude, cx).unwrap_or_default();
        let search_keys = keys_of(&OpenPalette, cx).unwrap_or_default();
        let queue_keys = keys_of(&keymap::ToggleQueue, cx).unwrap_or_default();

        let queue_button = Button::new("queue-toggle")
            .icon(if paused {
                IconName::Play
            } else {
                IconName::Pause
            })
            .ghost()
            .xsmall()
            .tooltip(if paused {
                format!("Resume the queue  {queue_keys}")
            } else {
                format!("Pause the queue  {queue_keys}")
            })
            .on_click(cx.listener(|s, _, window, cx| s.toggle_queue(window, cx)));
        // One icon per group; stacked on the collapsed rail.
        let mut bell_box = if self.is_collapsed(cx) {
            v_flex().items_center()
        } else {
            h_flex()
        }
        .gap_0p5();
        for group in NotifyGroup::ALL {
            let icon: Icon = match group {
                NotifyGroup::Mentions => gpui_kit_assets::IconName::AtSign.into(),
                NotifyGroup::WaitingOnMe => gpui_kit_assets::IconName::Hand.into(),
                NotifyGroup::Prs => gpui_kit_assets::IconName::GitPullRequest.into(),
                NotifyGroup::Other => IconName::Bell.into(),
            };
            let n = self.unread.get(&group).copied().unwrap_or(0);
            let action: Box<dyn gpui::Action> = match group {
                NotifyGroup::Mentions => Box::new(keymap::OpenMentions),
                NotifyGroup::WaitingOnMe => Box::new(keymap::OpenWaiting),
                NotifyGroup::Prs => Box::new(keymap::OpenPrFeed),
                NotifyGroup::Other => Box::new(keymap::OpenOtherFeed),
            };
            let head = format!(
                "{}  {}",
                group.label(),
                keys_of(action.as_ref(), cx).unwrap_or_default()
            );
            let tip = hover_list(&head, self.unread_titles.get(&group));
            let button = Button::new(SharedString::from(format!("feed-{group:?}")))
                .icon(icon)
                .ghost()
                .small()
                .tooltip(tip)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(SidebarEvent::Feed(group))));
            let mut cell = h_flex().child(button);
            if n > 0 {
                let (bg, fg) = match group {
                    NotifyGroup::WaitingOnMe => (theme.danger, theme.danger_foreground),
                    _ => (theme.primary, theme.primary_foreground),
                };
                cell = cell.child(badge(n, bg, fg));
            }
            bell_box = bell_box.child(cell);
        }
        let search = Button::new("search")
            .icon(IconName::Search)
            .ghost()
            .small()
            .tooltip(format!("Search  {search_keys}"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::Search)));
        let ask = Button::new("ask-claude-sidebar")
            .icon(IconName::Bot)
            .ghost()
            .small()
            .tooltip(format!("Ask Claude  {ask_keys}"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::AskClaude)));

        if self.is_collapsed(cx) {
            return v_flex()
                .gap_1()
                .items_center()
                .child(bell_box)
                .child(search)
                .child(ask);
        }

        let (busy, limit) = self
            .queue
            .as_ref()
            .map_or((0, 0), |q| (q.running_sessions, q.max_parallel_agents));
        let mut agents = v_flex().gap_0p5().pt(px(AGENTS_TOP_ROOM));
        // Which agent line with a task this is, for the keyboard cursor.
        let mut working = 0;
        for (i, (name, a)) in agent_lines(&self.roster, &self.active)
            .into_iter()
            .enumerate()
        {
            let line = h_flex()
                .id(("agent-line", i))
                .gap_2()
                .px_2()
                .rounded_sm()
                .text_xs();
            let Some(a) = a else {
                // No Claude Code running for this agent.
                agents = agents.child(
                    line.text_color(muted)
                        .child(agent_icon(self.container_up(name), Look::Asleep, cx))
                        .child(div().flex_none().pl_2().child(name.to_owned()))
                        .children(
                            idle_note(
                                self.queue.as_ref().and_then(|q| q.idle_stopped.get(name)),
                                crate::history::local_tz(),
                            )
                            .map(|t| div().truncate().child(t)),
                        ),
                );
                continue;
            };
            let id = a.task_id.clone();
            let here = self.cursor == self.agents_start() + working;
            working += 1;
            let (fill, edge) = crate::theme::cursor_colors(focused, cx);
            agents =
                agents.child(
                    line.cursor_pointer()
                        .border_1()
                        .border_color(if here {
                            edge
                        } else {
                            gpui::transparent_black()
                        })
                        .when(here, |d| d.bg(fill))
                        .hover(|s| s.bg(cx.theme().sidebar_accent))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(SidebarEvent::JumpToTask(id.clone()))
                        }))
                        .child(agent_icon(self.container_up(name), look(Some(a.state)), cx))
                        .child(div().flex_none().pl_2().child(name.to_owned()))
                        .child(div().truncate().text_color(muted).child(a.task.clone())),
                );
        }
        // Short-lived Claude runs (Ask Claude, clone set-up) at the bottom; they come and go.
        for (i, t) in self.queue.iter().flat_map(|q| q.temp.iter()).enumerate() {
            let label = SharedString::from(t.label.clone());
            agents = agents.child(
                h_flex()
                    .id(("temp-line", i))
                    .gap_2()
                    .px_2()
                    .text_xs()
                    .text_color(muted)
                    .child(
                        Icon::new(gpui_kit_assets::IconName::Hourglass)
                            .small()
                            .text_color(cx.theme().info),
                    )
                    .child(div().truncate().pl_2().child(label.clone()))
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(label.clone()).build(window, cx)
                    }),
            );
        }

        // Folded, Agents is just its title and Recent takes the room.
        let folded = self.folded.contains(&Fold::Agents);
        let height = panel::panels(cx).agents_height.filter(|_| !folded);
        let agents = match height {
            Some(_) => {
                crate::hover_scroll::hover_scroll("sidebar-agents", &self.agents_scroll, agents)
                    .into_any_element()
            }
            None => agents.into_any_element(),
        };
        let queue_line = h_flex()
            .debug_selector(|| "sidebar-queue".into())
            .px_2()
            .gap_2()
            .justify_between()
            .text_sm()
            .child(h_flex().gap_2().child(queue_button).child(if paused {
                "Queue paused"
            } else {
                "Queue running"
            }))
            .child(div().text_color(muted).child(format!("{busy} / {limit}")));
        let head = h_flex()
            .justify_between()
            .pr_1()
            .child(self.section_head(Fold::Agents, cx))
            .child(self.token_menu(cx));
        let theme = cx.theme();
        v_flex()
            .relative()
            .flex_none()
            .when_some(height, |d, h| d.h(px(h)))
            .when(!folded, |d| d.child(panel::agents_divider(cx)))
            .child(crate::reading_cursor::mark(cx, |s: &mut Self, b| {
                s.drawn.0 = b.size.height
            }))
            .gap_2()
            .pt_2()
            .border_t_1()
            .border_color(theme.sidebar_border)
            .child(head)
            .when(!folded, |d| d.child(queue_line).child(agents))
            .child(
                h_flex()
                    .debug_selector(|| "sidebar-bells".into())
                    .px_1()
                    .justify_between()
                    .child(bell_box)
                    .child(h_flex().child(search).child(ask)),
            )
    }
}

/// The pabrica logo: a factory that puffs smoke while any agent is working.
pub(super) fn factory_logo(working: bool, smoke: gpui::Hsla) -> impl IntoElement {
    use gpui::{Animation, AnimationExt as _};
    // One puff, starting `phase` of the way through the cycle, rising and fading from the chimney.
    let puff = |i: usize, phase: f32| {
        div()
            .absolute()
            .left(px(3.0 + i as f32 * 2.0))
            .top(px(0.0))
            .size(px(3.0))
            .rounded_full()
            .bg(smoke)
            .with_animation(
                ("smoke", i),
                Animation::new(std::time::Duration::from_millis(1800)).repeat(),
                move |d, delta| {
                    let t = (delta + phase) % 1.0;
                    d.top(px(-1.0 - t * 9.0))
                        .left(px(3.0 + i as f32 * 2.0 + t * 3.0))
                        .opacity(0.8 * (1.0 - t))
                },
            )
    };
    div()
        .relative()
        .flex_none()
        .child(Icon::new(gpui_kit_assets::IconName::Factory))
        .when(working, |d| {
            d.child(puff(0, 0.0))
                .child(puff(1, 0.33))
                .child(puff(2, 0.66))
        })
}
