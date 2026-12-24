//! In-app toasts and the notification feed. Owned by stream S10.
//!
//! The engine raises notifications; this file only shows them. A toast button runs the
//! notification's own `Command`, so it does exactly what the matching board action does.

use std::rc::Rc;

use crate::webview::cover;
use gpui::{
    App, AppContext, AvailableSpace, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, ParentElement, Pixels, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, WindowId, canvas, div, prelude::FluentBuilder, px,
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
    DismissSelected, FocusFilter, Jump, LeaveFilter, MarkAllRead, MarkRead, NextTab, OpenSelected,
    PrevTab, SelectNext, SelectPrev, SnoozeSelected,
};

/// The feed icon, so a mention, a PR, a work item change and the rest tell apart at a glance.
pub fn kind_icon(kind: NotificationKind) -> gpui_component::Icon {
    use gpui_kit_assets::IconName as K;
    match (kind, kind.group()) {
        (NotificationKind::WorkItemChanged, _) => K::SquareKanban.into(),
        (NotificationKind::AgentQuestion, _) => K::CircleQuestionMark.into(),
        (NotificationKind::AgentPermission, _) => K::SquareTerminal.into(),
        (NotificationKind::AgentFailed, _) => K::OctagonX.into(),
        (_, NotifyGroup::Mentions) => K::AtSign.into(),
        (_, NotifyGroup::WaitingOnMe) => K::Hand.into(),
        (_, NotifyGroup::Prs) => K::GitPullRequest.into(),
        (_, NotifyGroup::Other) => gpui_component::IconName::Bell.into(),
    }
}

/// The icon's colour: a failed agent in the error colour, the rest muted.
fn kind_icon_color(kind: NotificationKind, cx: &App) -> gpui::Hsla {
    match kind {
        NotificationKind::AgentFailed => cx.theme().danger,
        _ => cx.theme().muted_foreground,
    }
}

/// Unread notifications in each feed tab, All first, in the tabs' order.
fn unread_counts(all: &[Notification]) -> Vec<usize> {
    std::iter::once(None)
        .chain(NotifyGroup::ALL.map(Some))
        .map(|g| {
            all.iter()
                .filter(|n| n.read_at.is_none() && g.is_none_or(|g| n.kind.group() == g))
                .count()
        })
        .collect()
}

/// Whether every word of `q` is in the title or body, case ignored.
fn feed_matches(n: &Notification, q: &str) -> bool {
    let text = format!("{} {}", n.title, n.body).to_lowercase();
    q.to_lowercase()
        .split_whitespace()
        .all(|w| text.contains(w))
}

/// Asks how long, then puts the notification away; it comes back unread with a new toast.
fn ask_snooze(
    engine: &EngineHandle,
    id: NotificationId,
    then: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let engine = engine.clone();
    crate::snooze_picker::open(
        "Snooze notification",
        &id.0.clone(),
        move |until, window, cx| {
            run(
                &engine,
                Command::NotificationSnooze {
                    id: id.clone(),
                    until,
                },
                cx,
            );
            then(window, cx);
        },
        window,
        cx,
    );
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

/// The key that hides the newest toast, undo or warning bar.
pub fn hide_keys(cx: &App) -> String {
    let keys = crate::keymap::ActiveKeys::get(cx).label(&crate::keymap::HideNotice);
    keys.unwrap_or_default()
}

pub fn hide_tip(what: &str, cx: &App) -> String {
    format!("{what}  {}", hide_keys(cx))
}

/// Whether the key may press `b`: it only takes me somewhere. One that acts wants a click, as the
/// key works while I type.
fn only_goes(b: &ToastButton) -> bool {
    match b {
        ToastButton::Open => true,
        ToastButton::Run(_, c) => matches!(**c, Command::AppNavigate { .. }),
    }
}

/// A key pressed this soon after a toast came was meant for the one before.
const JUST_CAME: std::time::Duration = std::time::Duration::from_secs(1);

/// How long an Info toast stays.
const AUTOHIDE: std::time::Duration = std::time::Duration::from_secs(5);

/// How long one that waits on you keeps its card, before it folds into the status bar.
const CARD_TIME: std::time::Duration = std::time::Duration::from_secs(20);

/// Most fading toasts on screen at once; the oldest leaves first. The feed keeps them all.
const MAX_TOASTS: usize = 4;

/// A toast stays while its notification is listed, unread and unresolved.
fn still_open(toast: &Notification, all: &[Notification]) -> bool {
    all.iter()
        .any(|n| n.id == toast.id && n.read_at.is_none() && n.resolved_at.is_none())
}

/// How wide a toast is, and how far it sits from an edge.
const TOAST_W: f32 = 380.0;
const TOAST_GAP: f32 = 16.0;
/// The status bar's height, with a little air: cards sit above it, the folded line on it.
const STATUS_BAR: f32 = 36.0;
const LINE_W: f32 = 320.0;

/// Opens the notifications panel.
pub type FeedFn = Rc<dyn Fn(&mut Window, &mut App)>;

/// A time I asked to be told about: its card is up until I answer it.
fn reminds(n: &Notification) -> bool {
    n.kind == NotificationKind::Reminder
}

/// The toasts shown as cards, and those folded into one line. Two that wait on you fold, so they
/// never pile up over the page, and so does one of the `rested`. With no room for a card
/// (`tight`), every toast does.
fn fold(
    items: &[Notification],
    tight: bool,
    rested: &[NotificationId],
) -> (Vec<Notification>, Vec<Notification>) {
    let few = items.iter().filter(|n| reminds(n)).count() < MAX_TOASTS;
    let card = |n: &Notification| autohides(n) || (few && reminds(n));
    let (fading, waiting): (Vec<_>, Vec<_>) = items.iter().cloned().partition(card);
    if tight {
        (Vec::new(), items.to_vec())
    } else if waiting.len() > 1 || waiting.iter().any(|n| rested.contains(&n.id)) {
        (fading, waiting)
    } else {
        (items.to_vec(), Vec::new())
    }
}

/// Whether an agent waits on you for an answer.
fn asks(n: &&Notification) -> bool {
    matches!(
        n.kind,
        NotificationKind::AgentQuestion | NotificationKind::AgentPermission
    )
}

/// The toast the folded line names: the newest reminder, else the newest an agent waits on you
/// for, else the newest.
fn lead(folded: &[Notification]) -> Option<&Notification> {
    let mut newest = folded.iter().rev();
    let reminder = newest.clone().find(|n| reminds(n));
    reminder.or_else(|| newest.find(asks)).or(folded.last())
}

/// The folded line's words, and how many toasts they leave out.
fn line_text(folded: &[Notification]) -> Option<(String, usize)> {
    let n = lead(folded)?;
    Some(match folded.iter().filter(asks).count() {
        asking @ 2.. if !reminds(n) => (format!("{asking} agents ask"), folded.len() - asking),
        _ => (n.title.clone(), folded.len() - 1),
    })
}

/// A question's toast says it once, in the body: its title keeps who asks and the task.
fn card_title(n: &Notification) -> String {
    match n.title.split_once(" asks: ") {
        Some((who, rest)) if n.kind == NotificationKind::AgentQuestion && !n.body.is_empty() => {
            match rest.rsplit_once(" · ") {
                Some((_, task)) => format!("{who} asks · {task}"),
                None => format!("{who} asks"),
            }
        }
        _ => n.title.clone(),
    }
}

/// Where the open side panes are in the frame being laid out.
#[derive(Default)]
struct Panes(Vec<(WindowId, Bounds<Pixels>)>);

impl gpui::Global for Panes {}

/// Marks a pane whose controls toasts must not cover. The parent must be `relative`.
pub fn keep_clear() -> impl IntoElement {
    canvas(
        |bounds, window, cx| {
            let id = window.window_handle().window_id();
            cx.default_global::<Panes>().0.push((id, bounds));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

/// Draws the cards of `stack` bottom right, left of any marked pane, and its folded line on the
/// status bar. Goes after the panes, whose places it needs. `page_left` is where the sidebar ends.
pub fn layer(stack: Entity<ToastStack>, page_left: Pixels) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            let id = window.window_handle().window_id();
            let panes = &mut cx.default_global::<Panes>().0;
            let edge = (panes.iter().filter(|(w, _)| *w == id))
                .map(|(_, b)| b.left())
                .fold(bounds.right(), |a, b| a.min(b));
            panes.retain(|(w, _)| *w != id);
            let tight = edge - bounds.left() - page_left < px(TOAST_W + 2.0 * TOAST_GAP);
            stack.update(cx, |s, _| s.tight = tight);
            let line = stack.update(cx, |s, cx| s.line(cx));
            // With no room the cards are folded, so only undo toasts are left to draw.
            let right = if tight { bounds.right() } else { edge };
            let parts = [
                (Some(stack.clone().into_any_element()), right, STATUS_BAR),
                (line, bounds.right(), 2.0),
            ];
            let mut at = [Bounds::default(); 2];
            let mut els = Vec::new();
            for (i, (el, right, up)) in parts.into_iter().enumerate() {
                let Some(mut el) = el else { continue };
                let size = el.layout_as_root(AvailableSpace::min_size(), window, cx);
                let place = gpui::point(
                    right - px(TOAST_GAP) - size.width,
                    bounds.bottom() - px(up) - size.height,
                );
                at[i] = Bounds::new(place, size);
                el.prepaint_at(place, window, cx);
                els.push(el);
            }
            stack.update(cx, |s, _| s.at = at);
            els
        },
        |_, els, window, cx| {
            for mut el in els {
                el.paint(window, cx);
            }
        },
    )
    .absolute()
    .inset_0()
}

/// In-app toasts, bottom right, drawn by pabrica rather than the kit (U24): a hovered toast
/// fades and lets clicks through to what is under it, except on its own buttons.
pub struct ToastStack {
    engine: EngineHandle,
    open: OpenFn,
    feed: FeedFn,
    items: Vec<Notification>,
    /// When the newest toast came.
    came: Option<std::time::Instant>,
    /// Those whose card was up for [`CARD_TIME`].
    rested: Vec<NotificationId>,
    /// No room beside the open pane: see [`fold`].
    tight: bool,
    /// Where the cards and the folded line were last drawn.
    at: [Bounds<Pixels>; 2],
    hovered: Option<NotificationId>,
    /// The pointer is on one of the hovered toast's buttons: it stays opaque so you can read it.
    on_button: bool,
}

impl ToastStack {
    pub fn new(engine: EngineHandle, open: OpenFn, feed: FeedFn) -> Self {
        Self {
            engine,
            open,
            feed,
            rested: Vec::new(),
            tight: false,
            at: Default::default(),
            items: Vec::new(),
            came: None,
            hovered: None,
            on_button: false,
        }
    }

    /// The reminders I have not answered, after a start: a restart must not hide them.
    pub fn restore(&self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let unread = Command::NotificationList {
                unread_only: true,
                limit: 500,
            };
            if let Ok(Reply::Notifications(all)) = engine.call(unread).await {
                let _ = this.update(cx, |s, cx| {
                    // The list is newest first.
                    for n in all
                        .iter()
                        .rev()
                        .filter(|n| reminds(n) && still_open(n, &all))
                    {
                        s.push(n.clone(), cx);
                    }
                });
            }
        })
        .detach();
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
        self.rested.retain(|id| *id != n.id);
        let (id, fades) = (n.id.clone(), autohides(&n));
        cx.spawn(async move |this, cx| {
            let time = if fades { AUTOHIDE } else { CARD_TIME };
            cx.background_executor().timer(time).await;
            let _ = this.update(cx, |s, cx| match fades {
                true => s.dismiss(&id, cx),
                false => s.rest(id, cx),
            });
        })
        .detach();
        self.items.push(n);
        self.came = Some(cx.background_executor().now());
        // Waiting ones fold into one line, so only the fading ones need a limit.
        let mut over =
            (self.items.iter().filter(|n| autohides(n)).count()).saturating_sub(MAX_TOASTS);
        self.items.retain(|n| {
            let drop = over > 0 && autohides(n);
            over -= usize::from(drop);
            !drop
        });
        cx.notify();
    }

    fn rest(&mut self, id: NotificationId, cx: &mut Context<Self>) {
        if self.items.iter().any(|n| n.id == id) {
            self.rested.push(id);
            self.hovered = None;
            cx.notify();
        }
    }

    /// The toast the keys act on: the newest card, or the one the folded line names.
    fn front(&self) -> Option<&Notification> {
        let (cards, folded) = fold(&self.items, self.tight, &self.rested);
        let id = cards.last().or(lead(&folded))?.id.clone();
        self.items.iter().find(|n| n.id == id)
    }

    #[cfg(test)]
    pub(crate) fn titles(&self) -> Vec<String> {
        self.items.iter().map(|n| n.title.clone()).collect()
    }

    /// Hides the front toast. False when none shows.
    pub fn hide_front(&mut self, cx: &mut Context<Self>) -> bool {
        let id = self.front().map(|n| n.id.clone());
        if let Some(id) = &id {
            self.dismiss(id, cx);
        }
        id.is_some()
    }

    /// Opens what the front toast is about.
    pub fn press_front(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let new = |t| now.saturating_duration_since(t) < JUST_CAME;
        let Some(n) = self.front().filter(|_| !self.came.is_some_and(new)) else {
            return;
        };
        let n = n.clone();
        if let Some(b) = buttons(&n).iter().find(|b| only_goes(b)) {
            self.press(&n, b, window, cx);
        }
    }

    pub fn snooze_front(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.front().map(|n| n.id.clone()) {
            self.snooze(id, window, cx);
        }
    }

    fn press(
        &mut self,
        n: &Notification,
        b: &ToastButton,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        mark_read(&self.engine, n.id.clone(), cx);
        match b {
            ToastButton::Open => {
                if let Some(t) = n.target.clone() {
                    (self.open.clone())(t, window, cx);
                }
            }
            ToastButton::Run(_, command) => run(&self.engine, (**command).clone(), cx),
        }
        self.dismiss(&n.id, cx);
    }

    fn snooze(&mut self, id: NotificationId, window: &mut Window, cx: &mut Context<Self>) {
        let (stack, gone) = (cx.entity().downgrade(), id.clone());
        let then = move |_: &mut Window, cx: &mut App| {
            let _ = stack.update(cx, |s, cx| s.dismiss(&gone, cx));
        };
        ask_snooze(&self.engine, id, then, window, cx);
    }

    /// Drops toasts whose notification was handled elsewhere: resolved, read, dismissed or snoozed.
    pub fn prune(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let r = engine
                .call(Command::NotificationList {
                    unread_only: false,
                    limit: 500,
                })
                .await;
            if let Ok(Reply::Notifications(all)) = r {
                let _ = this.update(cx, |s, cx| {
                    let before = s.items.len();
                    s.items.retain(|t| still_open(t, &all));
                    if s.items.len() != before {
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn dismiss(&mut self, id: &NotificationId, cx: &mut Context<Self>) {
        crate::telemetry::ui(
            cx,
            "toast.hidden",
            Some(id.to_string()),
            serde_json::Value::Null,
        );
        self.items.retain(|x| &x.id != id);
        self.rested.retain(|x| x != id);
        if self.hovered.as_ref() == Some(id) {
            self.hovered = None;
        }
        cx.notify();
    }

    /// Whether a press at `p` lands on a toast.
    pub fn covers(&self, p: gpui::Point<Pixels>) -> bool {
        self.at.iter().any(|b| b.contains(&p))
    }

    /// How much of the status bar's right end the folded line takes.
    pub fn line_width(&self) -> Pixels {
        match fold(&self.items, self.tight, &self.rested).1.is_empty() {
            true => px(0.0),
            false => px(LINE_W + TOAST_GAP),
        }
    }

    /// The folded toasts: the one that matters most, how many more, and a click for all of them.
    fn line(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let folded = fold(&self.items, self.tight, &self.rested).1;
        let n = lead(&folded)?;
        let (text, more) = line_text(&folded)?;
        let theme = cx.theme();
        let feed = self.feed.clone();
        let key = crate::keymap::ActiveKeys::get(cx)
            .label(&crate::keymap::OpenFeed)
            .unwrap_or_default();
        let id = n.id.clone();
        Some(
            h_flex()
                .id("toast-line")
                .debug_selector(|| "toast-line".into())
                .w(px(LINE_W))
                .h(px(22.0))
                .gap_2()
                .px_2()
                .text_xs()
                .text_color(theme.foreground)
                .rounded_lg()
                .border_1()
                .border_color(theme.warning)
                .bg(theme.popover)
                .occlude()
                .cursor_pointer()
                .hover(|l| l.bg(theme.muted))
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(format!("Open notifications  {key}"))
                        .build(window, cx)
                })
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    feed(window, cx)
                })
                .child(
                    kind_icon(n.kind)
                        .small()
                        .flex_none()
                        .text_color(kind_icon_color(n.kind, cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(text),
                )
                .when(more > 0, |l| {
                    l.child(
                        div()
                            .flex_none()
                            .text_color(theme.warning)
                            .child(format!("+{more} more")),
                    )
                })
                .child(
                    Button::new("toast-line-close")
                        .debug_selector(|| "toast-line-close".into())
                        .icon(gpui_component::IconName::Close)
                        .ghost()
                        .xsmall()
                        .tooltip(hide_tip("Hide this one. It stays in notifications.", cx))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            cx.stop_propagation();
                            s.dismiss(&id, cx);
                        })),
                )
                .into_any_element(),
        )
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
        // The keys act on the front toast, so only it shows them.
        let front = self.front().is_some_and(|f| f.id == n.id);
        let key = |a: &dyn gpui::Action| {
            let keys = crate::keymap::ActiveKeys::get(cx).label(a);
            crate::keymap::key_hint(&keys.unwrap_or_default())
        };
        let mut row = h_flex().flex_wrap().gap_2().mt_1();
        let all = buttons(n);
        let keyed = all.iter().position(only_goes).filter(|_| front);
        for (i, b) in all.into_iter().enumerate() {
            let label = match &b {
                ToastButton::Open => "Open".to_owned(),
                ToastButton::Run(l, _) => l.clone(),
            };
            let of = n.clone();
            let button = Button::new(SharedString::from(format!("toast-{}-{i}", n.id.0)))
                .debug_selector(move || format!("toast-button-{i}"))
                .label(label)
                .small()
                .on_click(cx.listener(move |s, _, window, cx| {
                    // The toast lets clicks through, so its own buttons must not.
                    cx.stop_propagation();
                    s.press(&of, &b, window, cx);
                }));
            let button = button.when(keyed == Some(i), |b| {
                b.child(key(&crate::keymap::PressNotice))
            });
            row = row.child(if i == 0 {
                button.primary()
            } else {
                button.ghost()
            });
        }
        let snooze_id = n.id.clone();
        row = row.child(
            Button::new(SharedString::from(format!("toast-snooze-{}", n.id.0)))
                .debug_selector(|| "toast-snooze".into())
                .label("Snooze…")
                .small()
                .ghost()
                .when(front, |b| b.child(key(&crate::keymap::SnoozeNotice)))
                .on_click(cx.listener(move |s, _, window, cx| {
                    cx.stop_propagation();
                    s.snooze(snooze_id.clone(), window, cx);
                })),
        );
        let close_id = n.id.clone();
        let hover_id = n.id.clone();
        let mut body = v_flex().flex_1().min_w_0().gap_0p5().child(
            div()
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(card_title(n)),
        );
        if !n.body.is_empty() {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    // The whole text is in the notifications.
                    .line_clamp(6)
                    .text_ellipsis()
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
            .child(
                kind_icon(n.kind)
                    .small()
                    .flex_none()
                    .mt(px(2.0))
                    .text_color(kind_icon_color(n.kind, cx)),
            )
            .child(body.child(keep_opaque(format!("toast-row-{}", n.id.0), row, cx)))
            .child(keep_opaque(
                format!("toast-x-{}", n.id.0),
                Button::new(SharedString::from(format!("toast-close-{}", n.id.0)))
                    .icon(gpui_component::IconName::Close)
                    .tooltip(hide_tip("Hide", cx))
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
        let mut stack = v_flex()
            .w(px(TOAST_W))
            .gap_2()
            .debug_selector(|| "toasts".into());
        for n in &fold(&self.items, self.tight, &self.rested).0 {
            let card = self.card(n, cx);
            stack = stack.child(
                div()
                    .relative()
                    .debug_selector(|| "toast-card".into())
                    .child(card)
                    .child(cover::mark()),
            );
        }
        // Undo toasts sit under the cards, newest last.
        if let Some(undo) = crate::undo::current(cx) {
            stack = stack.child(div().relative().child(undo).child(cover::mark()));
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
    /// Every unresolved notification, newest first; `items` is the shown part.
    all: Vec<Notification>,
    pub(crate) items: Vec<Notification>,
    pub(crate) cursor: usize,
    focus: FocusHandle,
    /// Words every shown notification's title or body holds; `/` focuses it.
    pub(crate) filter: Entity<InputState>,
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
                InputEvent::Change => f.apply(cx),
                InputEvent::PressEnter { .. } => window.focus(&f.focus, cx),
                _ => {}
            },
        );
        Self {
            engine,
            group: None,
            all: Vec::new(),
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
        self.apply(cx);
        self.refresh(cx);
    }

    /// Every group, with no filter.
    pub fn show_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |s, cx| s.set_value("", window, cx));
        self.show_group(None, cx);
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
                if let Ok(Reply::Notifications(mut n)) = r {
                    n.retain(|n| n.resolved_at.is_none());
                    n.sort_by_key(|n| std::cmp::Reverse(n.created_at));
                    f.all = n;
                    f.apply(cx);
                }
            });
        })
        .detach();
    }

    /// Rebuilds the shown list from `all` with the tab and the filter.
    fn apply(&mut self, cx: &mut Context<Self>) {
        let q = self.filter.read(cx).value().to_string();
        self.items = self
            .all
            .iter()
            .filter(|n| self.group.is_none_or(|g| n.kind.group() == g) && feed_matches(n, &q))
            .cloned()
            .collect();
        self.cursor = self.cursor.min(self.items.len().saturating_sub(1));
        cx.notify();
    }

    /// Marks these read here, before the engine's change comes back.
    fn set_read(&mut self, ids: &[NotificationId], cx: &mut Context<Self>) {
        let now = chrono::Utc::now();
        for n in &mut self.all {
            if ids.contains(&n.id) {
                n.read_at.get_or_insert(now);
            }
        }
        self.apply(cx);
    }

    /// Takes one out of the feed here, before the engine's change comes back.
    fn remove(&mut self, id: &NotificationId, cx: &mut Context<Self>) {
        self.all.retain(|n| &n.id != id);
        self.apply(cx);
    }

    fn open(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(n) = self.items.get(ix).cloned() else {
            return;
        };
        crate::telemetry::ui(
            cx,
            "feed.open",
            Some(n.id.to_string()),
            serde_json::Value::Null,
        );
        mark_read(&self.engine, n.id.clone(), cx);
        self.set_read(std::slice::from_ref(&n.id), cx);
        if let Some(t) = n.target {
            cx.emit(FeedEvent::Open(t));
        }
    }

    fn dismiss(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(n) = self.items.get(ix) else {
            return;
        };
        let id = n.id.clone();
        let label = format!("Dismissed {}", crate::undo::quoted(&n.title));
        let item = pabrica_core::Trashed::Notification { id: id.clone() };
        crate::undo::push_trash(label, &self.engine, item, cx);
        run(
            &self.engine,
            Command::NotificationDismiss { id: id.clone() },
            cx,
        );
        self.remove(&id, cx);
    }

    fn ask_snooze(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.items.get(ix).map(|n| n.id.clone()) else {
            return;
        };
        let (feed, gone) = (cx.entity().downgrade(), id.clone());
        ask_snooze(
            &self.engine,
            id,
            move |_, cx| {
                let _ = feed.update(cx, |f, cx| f.remove(&gone, cx));
            },
            window,
            cx,
        );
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

    fn mark_read(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(id) = self.items.get(ix).map(|n| n.id.clone()) else {
            return;
        };
        mark_read(&self.engine, id.clone(), cx);
        self.set_read(&[id], cx);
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
        run(
            &self.engine,
            Command::NotificationRead { ids: ids.clone() },
            cx,
        );
        self.set_read(&ids, cx);
    }
}

impl Render for Feed {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let keyed = self.focus.contains_focused(window, cx);
        let theme = cx.theme();
        let badge_bg = theme.primary.opacity(0.2);
        let mut list = v_flex();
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
            let unread = n.read_at.is_none();
            // Read ones go gray, title included; unread ones get a dot and a bold title.
            let text = if unread {
                theme.foreground
            } else {
                theme.muted_foreground
            };
            let icon = kind_icon(n.kind)
                .small()
                .flex_none()
                .mt(px(2.0))
                .text_color(kind_icon_color(n.kind, cx));
            let title = div()
                .flex_1()
                .min_w_0()
                .text_color(text)
                .when(unread, |t| t.font_weight(gpui::FontWeight::BOLD))
                .child(n.title.clone());
            let dot = div()
                .flex_none()
                .mt(px(7.0))
                .size(px(6.0))
                .rounded_full()
                .when(unread, |d| d.bg(theme.primary));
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
            // One child per item, its divider inside, so `scroll_to_item` keeps the index.
            let divider = (i > 0).then(|| div().mx_3().my_0p5().h(px(1.0)).bg(theme.border));
            list = list.child(
                v_flex().children(divider).child(
                    v_flex()
                        .id(("feed", i))
                        .px_3()
                        .py_2()
                        .gap_0p5()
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
                                .child(dot)
                                .child(icon)
                                .child(title)
                                .child(
                                    div()
                                        .flex_none()
                                        .mt(px(2.0))
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(
                                            n.created_at
                                                .with_timezone(&chrono::Local)
                                                .format("%a %H:%M")
                                                .to_string(),
                                        ),
                                )
                                .child(
                                    Button::new(("feed-snooze", i))
                                        .flex_none()
                                        .label("Snooze…")
                                        .child(crate::keymap::key_hint("s"))
                                        .xsmall()
                                        .ghost()
                                        .on_click(cx.listener(move |f, _, window, cx| {
                                            cx.stop_propagation();
                                            f.ask_snooze(i, window, cx);
                                        })),
                                ),
                        )
                        .when(!n.body.is_empty(), |d| {
                            d.child(
                                div()
                                    .pl(px(36.0))
                                    .text_xs()
                                    .text_color(text)
                                    // Long ones show 3 lines until selected.
                                    .when(!selected, |b| b.line_clamp(3).text_ellipsis())
                                    .child(n.body.clone()),
                            )
                        })
                        .child(actions),
                ),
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
            .on_action(cx.listener(|f, _: &SnoozeSelected, w, cx| f.ask_snooze(f.cursor, w, cx)))
            .on_action(cx.listener(|f, _: &MarkAllRead, _, cx| f.mark_all_read(cx)))
            .on_action(cx.listener(|f, _: &MarkRead, _, cx| f.mark_read(f.cursor, cx)))
            .on_action(cx.listener(|f, _: &FocusFilter, window, cx| {
                f.filter.update(cx, |s, cx| s.focus(window, cx))
            }))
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
                    .items_start()
                    .gap_1()
                    .px_3()
                    .pt_3()
                    .child(
                        // Wraps in a narrow panel, so the icons beside it always show.
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .flex_wrap()
                            .justify_between()
                            .child(div().text_lg().child(match self.group {
                                Some(g) => g.label(),
                                None => "Notifications",
                            }))
                            .child(
                                Button::new("feed-read-all")
                                    .label("Mark all read")
                                    .small()
                                    .ghost()
                                    .child(crate::keymap::key_hint("Shift+A"))
                                    .on_click(cx.listener(|f, _, _, cx| f.mark_all_read(cx))),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_1()
                            .debug_selector(|| "feed-icons".into())
                            .child(crate::panel::modal_button("feed-modal", cx))
                            .child(crate::panel::feed_pin_button(cx))
                            .child(
                                Button::new("feed-close")
                                    .icon(gpui_component::IconName::Close)
                                    .small()
                                    .ghost()
                                    .tooltip("Close  Esc")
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
                let counts = unread_counts(&self.all);
                for (ix, g) in std::iter::once(None)
                    .chain(NotifyGroup::ALL.map(Some))
                    .enumerate()
                {
                    let unread = counts.get(ix).copied().unwrap_or(0);
                    let label = g.map_or("All", NotifyGroup::label);
                    let b = Button::new(SharedString::from(format!("feed-tab-{g:?}")))
                        .label(label)
                        .when(unread > 0, |b| {
                            b.child(
                                div()
                                    .px_1()
                                    .min_w(px(16.0))
                                    .rounded_full()
                                    .text_xs()
                                    .text_center()
                                    .bg(badge_bg)
                                    .child(unread.to_string()),
                            )
                        })
                        .xsmall()
                        .tooltip(format!("{label} ([ previous tab, ] next tab)"))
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
    fn a_toast_leaves_once_its_notification_is_handled() {
        let toast = note(NotificationKind::MergeReady, vec![]);
        assert!(still_open(&toast, std::slice::from_ref(&toast)));
        assert!(!still_open(&toast, &[]), "gone from the store");
        let mut resolved = toast.clone();
        resolved.resolved_at = Some(chrono::Utc::now());
        assert!(!still_open(&toast, &[resolved]), "resolved or dismissed");
        let mut read = toast.clone();
        read.read_at = Some(chrono::Utc::now());
        assert!(!still_open(&toast, &[read]), "read or snoozed");
    }

    #[test]
    fn waiting_toasts_fold_into_one_line_led_by_what_an_agent_asks() {
        let ready = note(NotificationKind::MergeReady, vec![]);
        let asks = note(NotificationKind::AgentQuestion, vec![]);
        let behind = note(NotificationKind::Custom, vec![]);
        let info = note(NotificationKind::WorkItemChanged, vec![]);
        let one = [ready.clone(), info.clone()];
        assert_eq!(
            fold(&one, false, &[]),
            (one.to_vec(), vec![]),
            "one waits: its card"
        );
        assert_eq!(
            fold(&one, false, std::slice::from_ref(&ready.id)),
            (vec![info.clone()], vec![ready.clone()]),
            "its card was up long enough"
        );
        let (cards, folded) = fold(&[asks.clone(), info.clone(), ready.clone()], false, &[]);
        assert_eq!(cards, [info], "a fading one keeps its card");
        assert_eq!(folded, [asks.clone(), ready.clone()]);
        assert_eq!(lead(&folded), Some(&asks), "the question leads");
        assert_eq!(
            lead(&[behind, ready.clone()]),
            Some(&ready),
            "else the newest"
        );
        assert_eq!(
            fold(&one, true, &[]),
            (vec![], one.to_vec()),
            "no room: all fold"
        );
        assert_eq!(line_text(&folded), Some((asks.title.clone(), 1)));
        let two = [asks.clone(), ready, asks];
        assert_eq!(line_text(&two), Some(("2 agents ask".into(), 1)));
    }

    #[test]
    fn a_restart_shows_the_reminders_i_have_not_answered() {
        let mut app = gpui::TestAppContext::single();
        let (engine, inbox) = EngineHandle::channel();
        std::thread::spawn(move || {
            let of = |id: &str, kind, read_at| Notification {
                id: NotificationId::from(id),
                title: id.into(),
                read_at,
                ..note(kind, vec![])
            };
            let now = Some(chrono::Utc::now());
            let all = vec![
                of("new", NotificationKind::Reminder, None),
                of("read", NotificationKind::Reminder, now),
                of("merge", NotificationKind::MergeReady, None),
                of("old", NotificationKind::Reminder, None),
            ];
            while let Ok(env) = inbox.requests.recv() {
                let _ = env.reply.send(Ok(Reply::Notifications(all.clone())));
            }
        });
        let stack = app.update(|cx| {
            cx.new(|_| ToastStack::new(engine, Rc::new(|_, _, _| {}), Rc::new(|_, _| {})))
        });
        stack.update(&mut app, |s, cx| s.restore(cx));
        for _ in 0..200 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            app.run_until_parked();
            if stack.read_with(&app, |s, _| s.titles().len()) == 2 {
                break;
            }
        }
        assert_eq!(stack.read_with(&app, |s, _| s.titles()), ["old", "new"]);
    }

    #[test]
    fn a_reminder_keeps_its_card_and_leads_the_line() {
        let named = |kind, id: &str| Notification {
            id: NotificationId::from(id),
            title: id.into(),
            ..note(kind, vec![])
        };
        let reminder = named(NotificationKind::Reminder, "remind");
        let asks = named(NotificationKind::AgentQuestion, "asks");
        let all = [reminder.clone(), asks.clone(), asks.clone()];
        let rested = [reminder.id.clone()];
        let (cards, folded) = fold(&all, false, &rested);
        assert_eq!(
            cards,
            std::slice::from_ref(&reminder),
            "after its time, and beside others"
        );
        assert_eq!(folded, [asks.clone(), asks]);
        assert_eq!(
            line_text(&fold(&all, true, &[]).1),
            Some(("remind".into(), 2))
        );
        let many = vec![reminder; MAX_TOASTS];
        assert!(
            fold(&many, false, &[]).0.is_empty(),
            "many never cover the page"
        );
    }

    #[test]
    fn a_question_toast_says_the_question_once() {
        let mut n = note(NotificationKind::AgentQuestion, vec![]);
        n.title = "An agent asks: Fix it, or dism... · T65".into();
        n.body = "Fix it, or dismiss the comment?".into();
        assert_eq!(card_title(&n), "An agent asks · T65");
        n.title = "Dev asks: Keep it?".into();
        assert_eq!(card_title(&n), "Dev asks");
        n.body.clear();
        assert_eq!(card_title(&n), "Dev asks: Keep it?", "nowhere else says it");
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

    #[test]
    fn tab_badges_count_unread_only_and_all_counts_every_one() {
        let n = |kind: NotificationKind, read: bool| Notification {
            id: NotificationId::from("n"),
            kind,
            level: kind.default_level(),
            title: String::new(),
            body: String::new(),
            target: None,
            actions: vec![],
            dedupe_key: String::new(),
            created_at: chrono::Utc::now(),
            read_at: read.then(chrono::Utc::now),
            resolved_at: None,
        };
        let all = [
            n(NotificationKind::Mention, false),
            n(NotificationKind::Mention, true),
            n(NotificationKind::AgentQuestion, false),
        ];
        let counts = unread_counts(&all);
        let at =
            |g: NotifyGroup| counts[1 + NotifyGroup::ALL.iter().position(|x| *x == g).unwrap()];
        assert_eq!(counts[0], 2);
        assert_eq!(at(NotifyGroup::Mentions), 1);
        assert_eq!(at(NotifyGroup::WaitingOnMe), 1);
        assert_eq!(at(NotifyGroup::Prs), 0);
    }
}
