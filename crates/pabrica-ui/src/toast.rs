//! In-app toasts and the notification feed. Owned by stream S10.
//!
//! The engine raises notifications; this file only shows them. A toast button runs the
//! notification's own `Command`, so it does exactly what the matching board action does.

use std::rc::Rc;

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window,
    div, prelude::FluentBuilder, px,
};
use gpui_component::{
    ActiveTheme, Sizable,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState},
    notification::NotificationType,
    v_flex,
};
use pabrica_core::{
    Command, EngineHandle, EntityRef, Level, Notification, NotificationId, NotificationKind,
    NotifyGroup, Reply,
};

use crate::keymap::{
    DismissSelected, Jump, LeaveFilter, MarkAllRead, NextTab, OpenSelected, PrevTab, SelectNext,
    SelectPrev, SnoozeSelected,
};

/// The feed icon, so a mention, a PR, a work item change and the rest tell apart at a glance.
pub fn kind_icon(kind: NotificationKind) -> gpui_component::Icon {
    use gpui_kit_assets::IconName as K;
    match (kind, kind.group()) {
        (NotificationKind::WorkItemChanged, _) => K::SquareKanban.into(),
        (_, NotifyGroup::Mentions) => K::AtSign.into(),
        (_, NotifyGroup::WaitingOnMe) => K::Hand.into(),
        (_, NotifyGroup::Prs) => K::GitPullRequest.into(),
        (_, NotifyGroup::Other) => gpui_component::IconName::Bell.into(),
    }
}

/// Whether every word of `q` is in the title or body, case ignored.
fn feed_matches(n: &Notification, q: &str) -> bool {
    let text = format!("{} {}", n.title, n.body).to_lowercase();
    q.to_lowercase()
        .split_whitespace()
        .all(|w| text.contains(w))
}

/// How long Snooze puts a notification away; it comes back unread with a new toast.
const SNOOZE: chrono::Duration = chrono::Duration::hours(1);

fn snooze(engine: &EngineHandle, id: NotificationId, cx: &mut App) {
    let until = chrono::Utc::now() + SNOOZE;
    run(engine, Command::NotificationSnooze { id, until }, cx);
}

/// Opens an entity in the app; the shell supplies it.
pub type OpenFn = Rc<dyn Fn(EntityRef, &mut Window, &mut App)>;

/// The toast style for a notification.
pub fn toast_type(n: &Notification) -> NotificationType {
    match (n.level, n.kind) {
        (
            _,
            NotificationKind::MergeReady
            | NotificationKind::RowClosed
            | NotificationKind::ClaudeAnswered,
        ) => NotificationType::Success,
        (Level::Warning, _) => NotificationType::Warning,
        (Level::Action, NotificationKind::AgentFailed) => NotificationType::Error,
        (Level::Action, _) => NotificationType::Warning,
        (Level::Info, _) => NotificationType::Info,
    }
}

/// Action and Warning toasts stay until dismissed; Info fades.
pub fn autohides(n: &Notification) -> bool {
    n.level == Level::Info
}

/// Buttons a toast shows: the notification's own actions, plus Open when it has a target and
/// no action already opens it.
pub fn buttons(n: &Notification) -> Vec<ToastButton> {
    let mut out: Vec<ToastButton> = n
        .actions
        .iter()
        .map(|a| {
            if a.label.eq_ignore_ascii_case("open") {
                ToastButton::Open
            } else {
                ToastButton::Run(a.label.clone(), Box::new(a.command.clone()))
            }
        })
        .collect();
    if n.target.is_some() && !out.iter().any(|b| matches!(b, ToastButton::Open)) {
        out.insert(0, ToastButton::Open);
    }
    if n.target.is_none() {
        out.retain(|b| !matches!(b, ToastButton::Open));
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub enum ToastButton {
    Open,
    Run(String, Box<Command>),
}

/// How long an Info toast stays.
const AUTOHIDE: std::time::Duration = std::time::Duration::from_secs(5);

/// In-app toasts, bottom right, drawn by pabrica rather than the kit (U24): a hovered toast
/// fades and lets clicks through to what is under it, except on its own buttons.
pub struct ToastStack {
    engine: EngineHandle,
    open: OpenFn,
    items: Vec<Notification>,
    hovered: Option<NotificationId>,
    /// The pointer is on one of the hovered toast's buttons: it stays opaque so you can read it.
    on_button: bool,
}

impl ToastStack {
    pub fn new(engine: EngineHandle, open: OpenFn) -> Self {
        Self {
            engine,
            open,
            items: Vec::new(),
            hovered: None,
            on_button: false,
        }
    }

    /// Shows `n`; a newer copy of the same notification replaces the old one.
    pub fn push(&mut self, n: Notification, cx: &mut Context<Self>) {
        crate::telemetry::track(
            cx,
            pabrica_core::ActionKind::Notice,
            "toast.shown",
            Some(n.id.to_string()),
            serde_json::json!({ "kind": n.kind, "level": n.level }),
        );
        self.items.retain(|x| x.id != n.id);
        if autohides(&n) {
            let id = n.id.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(AUTOHIDE).await;
                let _ = this.update(cx, |s, cx| s.dismiss(&id, cx));
            })
            .detach();
        }
        self.items.push(n);
        cx.notify();
    }

    fn dismiss(&mut self, id: &NotificationId, cx: &mut Context<Self>) {
        crate::telemetry::ui(
            cx,
            "toast.hidden",
            Some(id.to_string()),
            serde_json::Value::Null,
        );
        self.items.retain(|x| &x.id != id);
        if self.hovered.as_ref() == Some(id) {
            self.hovered = None;
        }
        cx.notify();
    }

    fn card(&self, n: &Notification, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let accent = match toast_type(n) {
            NotificationType::Success => theme.success,
            NotificationType::Warning => theme.warning,
            NotificationType::Error => theme.danger,
            _ => theme.info,
        };
        let hovered = self.hovered.as_ref() == Some(&n.id);
        let mut row = h_flex().gap_2().mt_1();
        for (i, b) in buttons(n).into_iter().enumerate() {
            let label = match &b {
                ToastButton::Open => "Open".to_owned(),
                ToastButton::Run(l, _) => l.clone(),
            };
            let (engine, id, target, open) = (
                self.engine.clone(),
                n.id.clone(),
                n.target.clone(),
                self.open.clone(),
            );
            let button = Button::new(SharedString::from(format!("toast-{}-{i}", n.id.0)))
                .label(label)
                .small()
                .on_click(cx.listener(move |s, _, window, cx| {
                    // The toast lets clicks through, so its own buttons must not.
                    cx.stop_propagation();
                    mark_read(&engine, id.clone(), cx);
                    match &b {
                        ToastButton::Open => {
                            if let Some(t) = target.clone() {
                                open(t, window, cx);
                            }
                        }
                        ToastButton::Run(_, command) => run(&engine, (**command).clone(), cx),
                    }
                    s.dismiss(&id, cx);
                }));
            row = row.child(if i == 0 {
                button.primary()
            } else {
                button.ghost()
            });
        }
        let (engine, snooze_id) = (self.engine.clone(), n.id.clone());
        row = row.child(
            Button::new(SharedString::from(format!("toast-snooze-{}", n.id.0)))
                .label("Snooze 1h")
                .small()
                .ghost()
                .on_click(cx.listener(move |s, _, _, cx| {
                    cx.stop_propagation();
                    snooze(&engine, snooze_id.clone(), cx);
                    s.dismiss(&snooze_id, cx);
                })),
        );
        let close_id = n.id.clone();
        let hover_id = n.id.clone();
        let mut body = v_flex().flex_1().min_w_0().gap_0p5().child(
            div()
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(n.title.clone()),
        );
        if !n.body.is_empty() {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(n.body.clone()),
            );
        }
        h_flex()
            .id(SharedString::from(format!("toast-{}", n.id.0)))
            .w_full()
            .items_start()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_l_4()
            .border_color(accent)
            .bg(theme.popover)
            .shadow_lg()
            // Not occluding: what is under the toast still gets the mouse.
            .on_hover(cx.listener(move |s, on: &bool, _, cx| {
                s.hovered = on.then(|| hover_id.clone());
                cx.notify();
            }))
            .when(hovered && !self.on_button, |c| c.opacity(0.25))
            .child(body.child(keep_opaque(format!("toast-row-{}", n.id.0), row, cx)))
            .child(keep_opaque(
                format!("toast-x-{}", n.id.0),
                Button::new(SharedString::from(format!("toast-close-{}", n.id.0)))
                    .icon(gpui_component::IconName::Close)
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(move |s, _, _, cx| {
                        cx.stop_propagation();
                        s.dismiss(&close_id, cx);
                    })),
                cx,
            ))
    }
}

/// Wraps a toast's buttons so the pointer on them keeps the toast opaque.
fn keep_opaque(
    id: String,
    child: impl IntoElement,
    cx: &mut Context<ToastStack>,
) -> impl IntoElement {
    div()
        .id(SharedString::from(id))
        .on_hover(cx.listener(|s, on: &bool, _, cx| {
            s.on_button = *on;
            cx.notify();
        }))
        .child(child)
}

impl Render for ToastStack {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut stack = v_flex().w(px(380.0)).gap_2();
        let items = self.items.clone();
        for n in &items {
            stack = stack.child(self.card(n, cx));
        }
        stack
    }
}

fn mark_read(engine: &EngineHandle, id: NotificationId, cx: &mut App) {
    run(engine, Command::NotificationRead { ids: vec![id] }, cx);
}

fn run(engine: &EngineHandle, command: Command, cx: &mut App) {
    let engine = engine.clone();
    cx.background_spawn(async move {
        if let Err(e) = engine.call(command).await {
            eprintln!("pabrica: toast action failed: {e}");
        }
    })
    .detach();
}

pub enum FeedEvent {
    Open(EntityRef),
    Close,
}

/// The notification feed: newest first, unread in bold. Enter opens, x dismisses.
pub struct Feed {
    engine: EngineHandle,
    /// The sidebar icon it was opened from; `None` shows every notification.
    pub group: Option<NotifyGroup>,
    pub(crate) items: Vec<Notification>,
    pub(crate) cursor: usize,
    focus: FocusHandle,
    /// Words every shown notification's title or body holds; `/` focuses it.
    filter: Entity<InputState>,
    _filter_sub: gpui::Subscription,
    pub(crate) scroll: gpui::ScrollHandle,
}

impl EventEmitter<FeedEvent> for Feed {}

impl Focusable for Feed {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Feed {
    pub fn new(engine: EngineHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter (/)"));
        let sub = cx.subscribe_in(
            &filter,
            window,
            |f: &mut Self, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => f.refresh(cx),
                InputEvent::PressEnter { .. } => window.focus(&f.focus, cx),
                _ => {}
            },
        );
        Self {
            engine,
            group: None,
            items: Vec::new(),
            cursor: 0,
            focus: cx.focus_handle(),
            filter,
            _filter_sub: sub,
            scroll: gpui::ScrollHandle::new(),
        }
    }

    /// Shows one group, or all with `None`, and refetches.
    pub fn show_group(&mut self, group: Option<NotifyGroup>, cx: &mut Context<Self>) {
        self.group = group;
        self.cursor = 0;
        self.refresh(cx);
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let r = engine
                .call(Command::NotificationList {
                    unread_only: false,
                    limit: 200,
                })
                .await;
            let _ = this.update(cx, |f, cx| {
                let q = f.filter.read(cx).value().to_string();
                if let Ok(Reply::Notifications(mut n)) = r {
                    n.retain(|n| {
                        n.resolved_at.is_none()
                            && f.group.is_none_or(|g| n.kind.group() == g)
                            && feed_matches(n, &q)
                    });
                    n.sort_by_key(|n| std::cmp::Reverse(n.created_at));
                    f.items = n;
                    f.cursor = f.cursor.min(f.items.len().saturating_sub(1));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(n) = self.items.get_mut(ix) else {
            return;
        };
        crate::telemetry::ui(
            cx,
            "feed.open",
            Some(n.id.to_string()),
            serde_json::Value::Null,
        );
        mark_read(&self.engine, n.id.clone(), cx);
        n.read_at = Some(chrono::Utc::now());
        if let Some(t) = n.target.clone() {
            cx.emit(FeedEvent::Open(t));
        }
        cx.notify();
    }

    fn dismiss(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.items.len() {
            return;
        }
        let n = self.items.remove(ix);
        run(&self.engine, Command::NotificationDismiss { id: n.id }, cx);
        self.cursor = self.cursor.min(self.items.len().saturating_sub(1));
        cx.notify();
    }

    fn snooze(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.items.len() {
            return;
        }
        let n = self.items.remove(ix);
        snooze(&self.engine, n.id, cx);
        self.cursor = self.cursor.min(self.items.len().saturating_sub(1));
        cx.notify();
    }

    /// Moves the cursor to `ix` and scrolls the list to keep it in view.
    fn go_to(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.cursor = ix.min(self.items.len().saturating_sub(1));
        self.scroll.scroll_to_item(self.cursor);
        cx.notify();
    }

    /// `1` to `9`: the selected notification's buttons, as its toast shows them.
    fn press(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(self.cursor) else {
            return;
        };
        match buttons(item).into_iter().nth(n) {
            Some(ToastButton::Open) => self.open(self.cursor, cx),
            Some(ToastButton::Run(_, command)) => {
                mark_read(&self.engine, item.id.clone(), cx);
                run(&self.engine, *command, cx);
                self.dismiss(self.cursor, cx);
            }
            None => {}
        }
        window.focus(&self.focus, cx);
    }

    fn mark_all_read(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<NotificationId> = self
            .items
            .iter()
            .filter(|n| n.read_at.is_none())
            .map(|n| n.id.clone())
            .collect();
        if ids.is_empty() {
            return;
        }
        run(&self.engine, Command::NotificationRead { ids }, cx);
        let now = chrono::Utc::now();
        for n in &mut self.items {
            n.read_at.get_or_insert(now);
        }
        cx.notify();
    }
}

impl Render for Feed {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let keyed = self.focus.contains_focused(window, cx);
        let theme = cx.theme();
        let mut list = v_flex().gap_1();
        if self.items.is_empty() {
            list = list.child(
                div()
                    .p_3()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("No notifications"),
            );
        }
        for (i, n) in self.items.iter().enumerate() {
            let selected = i == self.cursor;
            let icon = kind_icon(n.kind)
                .small()
                .flex_none()
                .mt(px(2.0))
                .text_color(theme.muted_foreground);
            let title = div().flex_1().min_w_0().child(n.title.clone());
            let title = if n.read_at.is_none() {
                title.font_weight(gpui::FontWeight::BOLD)
            } else {
                title
            };
            // The selected one offers its toast's buttons, each with a number key.
            let mut actions = h_flex().gap_1().flex_wrap();
            if selected {
                for (k, b) in buttons(n).into_iter().enumerate().take(9) {
                    let label = match &b {
                        ToastButton::Open => "Open".to_owned(),
                        ToastButton::Run(l, _) => l.clone(),
                    };
                    actions = actions.child(
                        Button::new(SharedString::from(format!("feed-act-{i}-{k}")))
                            .label(label)
                            .child(crate::keymap::key_hint(&(k + 1).to_string()))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(move |f, _, window, cx| {
                                cx.stop_propagation();
                                f.press(k, window, cx);
                            })),
                    );
                }
            }
            list = list.child(
                v_flex()
                    .id(("feed", i))
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .map(|d| crate::theme::keyboard_cursor(d, selected, keyed, cx))
                    .hover(|s| s.bg(theme.list_hover))
                    .on_click(cx.listener(move |f, _, _, cx| {
                        f.cursor = i;
                        f.open(i, cx);
                    }))
                    .child(
                        h_flex()
                            .items_start()
                            .gap_2()
                            .child(icon)
                            .child(title)
                            .child(
                                Button::new(("feed-snooze", i))
                                    .flex_none()
                                    .label("Snooze 1h")
                                    .child(crate::keymap::key_hint("s"))
                                    .xsmall()
                                    .ghost()
                                    .on_click(cx.listener(move |f, _, _, cx| {
                                        cx.stop_propagation();
                                        f.snooze(i, cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{}  {}",
                                n.created_at
                                    .with_timezone(&chrono::Local)
                                    .format("%a %H:%M"),
                                n.body
                            )),
                    )
                    .child(actions),
            );
        }
        v_flex()
            .track_focus(&self.focus)
            .key_context("Feed")
            .on_key_down(cx.listener(|f, ev: &gpui::KeyDownEvent, window, cx| {
                let k = &ev.keystroke;
                if k.key == "/" && !k.modifiers.modified() && f.focus.is_focused(window) {
                    f.filter.update(cx, |s, cx| s.focus(window, cx));
                    cx.stop_propagation();
                } else if let Some(d) = k.key.parse::<usize>().ok().filter(|d| (1..=9).contains(d))
                    && !k.modifiers.modified()
                    && f.focus.is_focused(window)
                {
                    f.press(d - 1, window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_action(
                cx.listener(|f, _: &SelectPrev, _, cx| f.go_to(f.cursor.saturating_sub(1), cx)),
            )
            .on_action(cx.listener(|f, _: &SelectNext, _, cx| f.go_to(f.cursor + 1, cx)))
            .map(|d| {
                crate::keymap::on_jumps(d, cx, |f, j: Jump, _, cx| {
                    f.go_to(j.from(f.cursor, f.items.len()), cx)
                })
            })
            .on_action(cx.listener(|f, _: &OpenSelected, _, cx| f.open(f.cursor, cx)))
            .on_action(cx.listener(|f, _: &DismissSelected, _, cx| f.dismiss(f.cursor, cx)))
            .on_action(cx.listener(|f, _: &SnoozeSelected, _, cx| f.snooze(f.cursor, cx)))
            .on_action(cx.listener(|f, _: &MarkAllRead, _, cx| f.mark_all_read(cx)))
            .on_action(
                cx.listener(|f, _: &NextTab, _, cx| f.show_group(step_group(f.group, 1), cx)),
            )
            .on_action(
                cx.listener(|f, _: &PrevTab, _, cx| f.show_group(step_group(f.group, -1), cx)),
            )
            .relative()
            .size_full()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .px_3()
                    .pt_3()
                    .child(div().text_lg().child(match self.group {
                        Some(g) => g.label(),
                        None => "Notifications",
                    }))
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("feed-read-all")
                                    .label("Mark all read")
                                    .small()
                                    .ghost()
                                    .child(crate::keymap::key_hint("Shift+A"))
                                    .on_click(cx.listener(|f, _, _, cx| f.mark_all_read(cx))),
                            )
                            .child(crate::panel::modal_button("feed-modal", cx))
                            .child(
                                Button::new("feed-close")
                                    .icon(gpui_component::IconName::Close)
                                    .small()
                                    .ghost()
                                    .tooltip("Close")
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(FeedEvent::Close))),
                            ),
                    ),
            )
            .child(
                div()
                    .px_3()
                    .key_context("FeedFilter")
                    // Esc leaves the box first, as chat and search do; Esc again closes the feed.
                    .on_action(
                        cx.listener(|f, _: &LeaveFilter, window, cx| window.focus(&f.focus, cx)),
                    )
                    .child(Input::new(&self.filter).small()),
            )
            .child({
                // Switch group without going back to the sidebar.
                let mut tabs = h_flex().px_3().gap_1().flex_wrap();
                for g in std::iter::once(None).chain(NotifyGroup::ALL.map(Some)) {
                    let b = Button::new(SharedString::from(format!("feed-tab-{g:?}")))
                        .label(g.map_or("All", NotifyGroup::label))
                        .xsmall()
                        .on_click(cx.listener(move |f, _, _, cx| f.show_group(g, cx)));
                    tabs = tabs.child(if self.group == g {
                        b.primary()
                    } else {
                        b.ghost()
                    });
                }
                tabs
            })
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(crate::hover_scroll::hover_scroll_list(
                        "feed-list",
                        &self.scroll,
                        list.px_2(),
                    )),
            )
            .child(crate::theme::focus_ring(keyed, cx))
    }
}

#[cfg(test)]
mod tests {
    use pabrica_core::{NotificationAction, RowId};

    use super::*;

    fn note(kind: NotificationKind, actions: Vec<NotificationAction>) -> Notification {
        Notification {
            id: NotificationId::from("n1"),
            kind,
            level: kind.default_level(),
            title: "Ready to merge: fix-login #482".into(),
            body: String::new(),
            target: Some(EntityRef::Row(RowId::from("r1"))),
            actions,
            dedupe_key: "k".into(),
            created_at: chrono::Utc::now(),
            read_at: None,
            resolved_at: None,
        }
    }

    #[test]
    fn the_feed_filter_needs_every_word_in_title_or_body() {
        let mut n = note(NotificationKind::MergeReady, vec![]);
        n.title = "PR 42 ready to merge".into();
        n.body = "doors-api".into();
        assert!(feed_matches(&n, ""));
        assert!(feed_matches(&n, "MERGE doors"));
        assert!(!feed_matches(&n, "merge alarms"));
    }

    #[test]
    fn levels_decide_style_and_fading() {
        let merge = note(NotificationKind::MergeReady, vec![]);
        assert!(matches!(toast_type(&merge), NotificationType::Success));
        assert!(!autohides(&merge));
        let info = note(NotificationKind::WorkItemChanged, vec![]);
        assert!(autohides(&info));
        let failed = note(NotificationKind::AgentFailed, vec![]);
        assert!(matches!(toast_type(&failed), NotificationType::Warning));
        assert!(!autohides(&failed));
    }

    #[test]
    fn open_is_added_once_and_only_with_a_target() {
        let merge = Command::OrchestratorPause;
        let n = note(
            NotificationKind::MergeReady,
            vec![
                NotificationAction {
                    label: "Merge".into(),
                    command: merge.clone(),
                },
                NotificationAction {
                    label: "Open".into(),
                    command: Command::AppFocus,
                },
            ],
        );
        let b = buttons(&n);
        assert_eq!(
            b,
            vec![
                ToastButton::Run("Merge".into(), Box::new(merge)),
                ToastButton::Open
            ]
        );
        let mut plain = note(NotificationKind::Custom, vec![]);
        assert_eq!(buttons(&plain), vec![ToastButton::Open]);
        plain.target = None;
        assert!(buttons(&plain).is_empty());
    }
}

/// The feed tab `delta` steps from `group` (All first), wrapping round.
fn step_group(group: Option<NotifyGroup>, delta: isize) -> Option<NotifyGroup> {
    let tabs: Vec<Option<NotifyGroup>> = std::iter::once(None)
        .chain(NotifyGroup::ALL.map(Some))
        .collect();
    let at = tabs.iter().position(|g| *g == group).unwrap_or(0) as isize;
    tabs[(at + delta).rem_euclid(tabs.len() as isize) as usize]
}

#[cfg(test)]
mod tab_tests {
    use super::*;

    #[test]
    fn tabs_step_both_ways_and_wrap() {
        let last = *NotifyGroup::ALL.last().unwrap();
        assert_eq!(step_group(None, 1), Some(NotifyGroup::ALL[0]));
        assert_eq!(step_group(None, -1), Some(last));
        assert_eq!(step_group(Some(last), 1), None);
    }
}
