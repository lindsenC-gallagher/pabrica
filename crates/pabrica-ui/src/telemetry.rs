//! The window's half of the action log: everything that happens here, batched to the engine.
//!
//! Every shortcut and action goes through one keystroke observer, mouse and scroll through one
//! layer drawn over the window, and the rest through [`track`]. Lines are buffered and sent as
//! one `actions.record_many` every 250 ms, so logging never waits on the engine. High-volume
//! input (mouse moves, scrolling, typing) becomes one line per gesture or per second, with a
//! count. Typed text never leaves this file: only how many keys, and where.

use std::cell::{RefCell, RefMut};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    Action, App, AppContext, Bounds, DispatchPhase, Global, IntoElement, KeyContext,
    KeystrokeEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, OperatingSystem,
    Pixels, Point, ScrollEvent, Styled, Window, canvas, px,
};
use pabrica_core::{ActionKind, ActionLogItem, Command, EngineHandle};
use serde_json::{Value, json};

/// How often the buffer is sent.
pub const EVERY: Duration = Duration::from_millis(250);
/// Lines held before new ones are dropped and counted.
const MAX_BUFFER: usize = 5_000;
/// A scroll gesture ends after this long with no wheel event.
const SCROLL_GAP: Duration = Duration::from_millis(300);
/// A typing run ends after this long with no key.
const TYPING_GAP: Duration = Duration::from_secs(1);
/// A still mouse for this long is a hover; tooltips show after the same wait.
const DWELL: Duration = Duration::from_millis(500);
/// Mouse moves are summed per this window.
const MOVE_WINDOW: Duration = Duration::from_secs(1);
/// A press that moves this far is a drag, not a click.
const DRAG_PX: f32 = 4.0;

/// Actions not logged one by one, each with why. Everything else that is dispatched is logged.
pub const SKIPPED_NAMESPACES: [(&str, &str); 1] = [(
    "input::",
    "editing keys in a text field: counted as typing, since they follow what I type",
)];

/// Where the window is and what it is doing, for the lines it writes.
#[derive(Default)]
pub struct Telemetry {
    engine: Option<EngineHandle>,
    buf: Vec<ActionLogItem>,
    dropped: u64,
    page: String,
    focus: String,
    typing: Option<Typing>,
    moves: Option<Moves>,
    scroll: Option<Scroll>,
    press: Option<Press>,
    still: Option<Still>,
    bounds: Option<(Bounds<Pixels>, Instant)>,
    last_action: Option<(String, Instant)>,
    panels: Vec<(&'static str, bool)>,
    errors: std::collections::HashSet<String>,
}

/// Shared behind a cell so a mouse move never marks a global as changed (that queues an effect).
struct Shared(Rc<RefCell<Telemetry>>);

impl Global for Shared {}

/// The log state; `None` before `init` or while another caller holds it.
fn state(cx: &App) -> Option<RefMut<'_, Telemetry>> {
    cx.try_global::<Shared>()?.0.try_borrow_mut().ok()
}

struct Typing {
    target: String,
    keys: u64,
    at: chrono::DateTime<chrono::Utc>,
    last: Instant,
}

struct Moves {
    count: u64,
    from: Point<Pixels>,
    to: Point<Pixels>,
    since: Instant,
    at: chrono::DateTime<chrono::Utc>,
}

struct Scroll {
    dx: f32,
    dy: f32,
    events: u64,
    at_point: Point<Pixels>,
    last: Instant,
    at: chrono::DateTime<chrono::Utc>,
}

struct Press {
    button: MouseButton,
    from: Point<Pixels>,
    dragging: bool,
}

struct Still {
    at_point: Point<Pixels>,
    since: Instant,
    reported: bool,
}

/// Starts logging for the app: the keystroke observer and the 250 ms sender.
pub fn init(engine: EngineHandle, cx: &mut App) {
    cx.set_global(Shared(Rc::new(RefCell::new(Telemetry {
        engine: Some(engine),
        ..Default::default()
    }))));
    cx.observe_keystrokes(on_keystroke).detach();
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(EVERY).await;
            cx.update(flush);
        }
    })
    .detach();
}

/// Logs one thing the window did. A no-op before `init`, as in tests that draw one pane.
pub fn track(cx: &App, kind: ActionKind, name: &str, target: Option<String>, payload: Value) {
    if let Some(mut t) = state(cx) {
        t.push(kind, name, target, payload);
    }
}

/// Logs a UI event that sends no command, such as a panel opening.
pub fn ui(cx: &App, name: &str, target: Option<String>, payload: Value) {
    track(cx, ActionKind::UiEvent, name, target, payload);
}

/// Counts one key an interceptor took, such as vim's, as typing at `target`. Never the key.
pub fn key(cx: &App, target: &str) {
    if let Some(mut t) = state(cx) {
        t.count_key(target);
    }
}

/// An error the window hit or showed, logged once per distinct message: render paths repeat.
pub fn error(cx: &App, what: &str, message: &str) {
    let Some(mut t) = state(cx) else {
        return;
    };
    if t.errors.len() > 1_000 {
        t.errors.clear();
    }
    if t.errors.insert(format!("{what}\n{message}")) {
        t.push(ActionKind::Notice, what, None, json!({ "error": message }));
    }
}

/// Logs an action run by a click, a palette pick or the leader menu rather than a key.
pub fn action(cx: &App, a: &dyn Action, via: &str) {
    if let Some(mut t) = state(cx) {
        let name = a.name().to_owned();
        t.push(ActionKind::UiAction, &name, None, json!({ "via": via }));
        t.last_action = Some((name, Instant::now()));
    }
}

/// Which panels are open, from each render: a change is logged as `panel.open` or `panel.close`.
pub fn panels(cx: &App, now: &[(&'static str, bool)]) {
    let Some(mut t) = state(cx) else {
        return;
    };
    if t.panels == now {
        return;
    }
    let before = std::mem::replace(&mut t.panels, now.to_vec());
    for (name, open) in now {
        let was = before
            .iter()
            .find(|(n, _)| n == name)
            .is_some_and(|(_, o)| *o);
        if was != *open {
            let what = if *open { "panel.open" } else { "panel.close" };
            t.push(
                ActionKind::UiEvent,
                what,
                Some((*name).to_owned()),
                Value::Null,
            );
        }
    }
}

/// The page now on screen, so every line can say where it happened.
pub fn set_page(cx: &App, page: &str) {
    if let Some(mut t) = state(cx) {
        t.page = page.to_owned();
    }
}

impl Telemetry {
    fn push(&mut self, kind: ActionKind, name: &str, target: Option<String>, payload: Value) {
        self.push_at(chrono::Utc::now(), kind, name, target, payload);
    }

    fn push_at(
        &mut self,
        at: chrono::DateTime<chrono::Utc>,
        kind: ActionKind,
        name: &str,
        target: Option<String>,
        payload: Value,
    ) {
        if self.buf.len() >= MAX_BUFFER {
            self.dropped += 1;
            return;
        }
        let mut payload = payload;
        if payload.is_null() {
            payload = json!({});
        }
        if let Value::Object(o) = &mut payload
            && !self.page.is_empty()
        {
            o.entry("page").or_insert_with(|| json!(self.page));
        }
        self.buf.push(ActionLogItem {
            at: Some(at),
            kind,
            name: name.to_owned(),
            target,
            error: None,
            payload,
        });
    }

    /// One more key typed at `target`; a new target starts a new run.
    fn count_key(&mut self, target: &str) {
        if self.typing.as_ref().is_some_and(|ty| ty.target != target) {
            self.end_typing();
        }
        let now = Instant::now();
        let ty = self.typing.get_or_insert_with(|| Typing {
            target: target.to_owned(),
            keys: 0,
            at: chrono::Utc::now(),
            last: now,
        });
        ty.keys += 1;
        ty.last = now;
    }

    fn end_typing(&mut self) {
        if let Some(t) = self.typing.take() {
            let p = json!({ "keys": t.keys });
            self.push_at(t.at, ActionKind::UiEvent, "typing", Some(t.target), p);
        }
    }

    fn end_moves(&mut self) {
        if let Some(m) = self.moves.take() {
            let p = json!({ "count": m.count, "from": xy(m.from), "to": xy(m.to) });
            self.push_at(m.at, ActionKind::UiEvent, "mouse.move", None, p);
        }
    }

    fn end_scroll(&mut self) {
        if let Some(s) = self.scroll.take() {
            let p = json!({
                "dx": s.dx.round(), "dy": s.dy.round(), "events": s.events,
                "at": xy(s.at_point), "focus": self.focus,
            });
            self.push_at(s.at, ActionKind::UiEvent, "scroll", None, p);
        }
    }

    /// Closes every run that has gone quiet, and takes what is ready to send.
    fn drain(&mut self, now: Instant) -> Vec<ActionLogItem> {
        if self
            .typing
            .as_ref()
            .is_some_and(|t| now - t.last >= TYPING_GAP)
        {
            self.end_typing();
        }
        if self
            .scroll
            .as_ref()
            .is_some_and(|s| now - s.last >= SCROLL_GAP)
        {
            self.end_scroll();
        }
        if self
            .moves
            .as_ref()
            .is_some_and(|m| now - m.since >= MOVE_WINDOW)
        {
            self.end_moves();
        }
        if let Some(s) = self.still.as_mut()
            && !s.reported
            && now - s.since >= DWELL
        {
            s.reported = true;
            let p = json!({ "at": xy(s.at_point), "focus": self.focus });
            self.push(ActionKind::UiEvent, "hover.dwell", None, p);
        }
        if let Some((b, since)) = self.bounds
            && now - since >= SCROLL_GAP
        {
            self.bounds = None;
            let p = json!({ "width": f32::from(b.size.width).round(), "height": f32::from(b.size.height).round() });
            self.push(ActionKind::UiEvent, "window.resize", None, p);
        }
        if self.dropped > 0 {
            let p = json!({ "count": std::mem::take(&mut self.dropped) });
            self.buf.push(ActionLogItem {
                at: None,
                kind: ActionKind::Lifecycle,
                name: "ui.log.dropped".into(),
                target: None,
                error: None,
                payload: p,
            });
        }
        std::mem::take(&mut self.buf)
    }
}

/// Sends what is buffered; a failed send is dropped, never retried, and never blocks the UI.
fn flush(cx: &mut App) {
    let Some(mut t) = state(cx) else {
        return;
    };
    let items = t.drain(Instant::now());
    let Some(engine) = t.engine.clone() else {
        return;
    };
    if items.is_empty() {
        return;
    }
    cx.background_spawn(async move {
        let _ = engine.call(Command::ActionsRecordMany { items }).await;
    })
    .detach();
}

fn os() -> OperatingSystem {
    if cfg!(target_os = "macos") {
        OperatingSystem::Mac
    } else if cfg!(target_os = "linux") {
        OperatingSystem::Linux
    } else {
        OperatingSystem::Windows
    }
}

/// The focused element's key contexts, outermost first: `Workspace > Board`.
pub fn context_path(stack: &[KeyContext]) -> String {
    stack
        .iter()
        .filter_map(|c| c.primary().map(|e| e.key.to_string()))
        .collect::<Vec<_>>()
        .join(" > ")
}

fn xy(p: Point<Pixels>) -> [f32; 2] {
    [f32::from(p.x).round(), f32::from(p.y).round()]
}

/// Whether an action is counted as typing rather than logged on its own.
pub fn skipped(name: &str) -> bool {
    SKIPPED_NAMESPACES
        .iter()
        .any(|(ns, _)| name.starts_with(ns))
}

/// Every key that reached the window: a shortcut is logged by its action, anything else is
/// typing and only counted. Keys an interceptor took (leader menu, terminal, vim) never get here;
/// the leader logs its own picks and the terminal its input count.
fn on_keystroke(ev: &KeystrokeEvent, _window: &mut Window, cx: &mut App) {
    let Some(mut t) = state(cx) else {
        return;
    };
    let target = context_path(&ev.context_stack);
    match ev.action.as_deref() {
        Some(a) if !skipped(a.name()) => {
            t.end_typing();
            let name = a.name().to_owned();
            let keys = ev.keystroke.unparse(os());
            // A click or palette pick already logged this action; add the keys to it.
            let fresh = t
                .last_action
                .take()
                .is_some_and(|(n, at)| n == name && at.elapsed() < Duration::from_millis(50));
            match t.buf.last_mut() {
                Some(last) if fresh && last.name == name => {
                    if let Value::Object(o) = &mut last.payload {
                        o.insert("via".into(), json!("key"));
                        o.insert("keys".into(), json!(keys));
                    }
                }
                _ => t.push(
                    ActionKind::UiAction,
                    &name,
                    Some(target),
                    json!({ "via": "key", "keys": keys }),
                ),
            }
        }
        _ if ev.keystroke.is_modifier_key() => {}
        _ => t.count_key(&target),
    }
}

/// An invisible layer over the window that watches the mouse in the capture phase, so no
/// element can hide a click, drag or scroll from it. Put it last in the window's root.
pub fn mouse_layer() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |_, _, window, cx| {
            // After the frame: the frame being painted has no dispatch tree yet to read focus from.
            window.defer(cx, note_focus);
            window.on_mouse_event(|e: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    on_down(e, window, cx);
                }
            });
            window.on_mouse_event(|e: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    on_up(e, cx);
                }
            });
            window.on_mouse_event(|e: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    on_move(e, cx);
                }
            });
            window.on_mouse_event(|e: &ScrollEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    on_scroll(e, cx);
                }
            });
        },
    )
    .absolute()
    .size_full()
}

/// A focus change shows up as a new key context path on the next frame.
fn note_focus(window: &mut Window, cx: &mut App) {
    let path = context_path(&window.context_stack());
    if let Some(mut t) = state(cx)
        && t.focus != path
    {
        let from = std::mem::replace(&mut t.focus, path.clone());
        t.end_typing();
        t.push(
            ActionKind::UiEvent,
            "focus.change",
            Some(path),
            json!({ "from": from }),
        );
    }
}

fn on_down(e: &MouseDownEvent, window: &mut Window, cx: &mut App) {
    let focus = context_path(&window.context_stack());
    if let Some(mut t) = state(cx) {
        t.end_moves();
        t.press = Some(Press {
            button: e.button,
            from: e.position,
            dragging: false,
        });
        t.push(
            ActionKind::UiEvent,
            "mouse.down",
            None,
            json!({
                "button": format!("{:?}", e.button).to_lowercase(), "at": xy(e.position),
                "clicks": e.click_count, "focus": focus,
            }),
        );
    }
}

fn on_up(e: &MouseUpEvent, cx: &mut App) {
    if let Some(mut t) = state(cx)
        && let Some(p) = t.press.take()
    {
        if p.dragging {
            t.push(
                ActionKind::UiEvent,
                "drag.drop",
                None,
                json!({ "from": xy(p.from), "to": xy(e.position) }),
            );
        } else if p.button == e.button {
            t.push(
                ActionKind::UiEvent,
                "mouse.click",
                None,
                json!({ "at": xy(e.position), "clicks": e.click_count }),
            );
        }
    }
}

fn on_move(e: &MouseMoveEvent, cx: &mut App) {
    let Some(mut t) = state(cx) else {
        return;
    };
    let now = Instant::now();
    t.still = Some(Still {
        at_point: e.position,
        since: now,
        reported: false,
    });
    if let Some(p) = t.press.as_mut()
        && !p.dragging
        && e.pressed_button.is_some()
        && (e.position - p.from).magnitude() as f32 >= DRAG_PX
    {
        p.dragging = true;
        let from = p.from;
        t.push(
            ActionKind::UiEvent,
            "drag.start",
            None,
            json!({ "from": xy(from) }),
        );
    }
    let m = t.moves.get_or_insert_with(|| Moves {
        count: 0,
        from: e.position,
        to: e.position,
        since: now,
        at: chrono::Utc::now(),
    });
    m.count += 1;
    m.to = e.position;
}

fn on_scroll(e: &ScrollEvent, cx: &mut App) {
    let Some(mut t) = state(cx) else {
        return;
    };
    let d = e.delta.pixel_delta(px(20.0));
    let now = Instant::now();
    let s = t.scroll.get_or_insert_with(|| Scroll {
        dx: 0.0,
        dy: 0.0,
        events: 0,
        at_point: e.position,
        last: now,
        at: chrono::Utc::now(),
    });
    s.dx += f32::from(d.x);
    s.dy += f32::from(d.y);
    s.events += 1;
    s.last = now;
}

/// Window focus, blur and resize, for the workspace to subscribe to.
pub fn window_activation(window: &mut Window, cx: &mut App) {
    let name = if window.is_window_active() {
        "window.focus"
    } else {
        "window.blur"
    };
    ui(cx, name, None, Value::Null);
}

/// Notes a resize; one line is written once the size stops changing.
pub fn window_bounds(window: &mut Window, cx: &mut App) {
    let b = window.bounds();
    if let Some(mut t) = state(cx) {
        t.bounds = Some((b, Instant::now()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(t: &mut Telemetry, after: Duration) -> Vec<ActionLogItem> {
        t.drain(Instant::now() + after)
    }

    #[test]
    fn typing_is_one_line_with_a_count_and_no_text() {
        let mut t = Telemetry {
            typing: Some(Typing {
                target: "Workspace > Todo > Input".into(),
                keys: 7,
                at: chrono::Utc::now(),
                last: Instant::now(),
            }),
            ..Default::default()
        };
        assert!(drain(&mut t, Duration::ZERO).is_empty());
        let out = drain(&mut t, TYPING_GAP);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "typing");
        assert_eq!(out[0].payload["keys"], 7);
    }

    #[test]
    fn a_scroll_gesture_and_a_second_of_moves_are_one_line_each() {
        let mut t = Telemetry::default();
        let now = Instant::now();
        t.scroll = Some(Scroll {
            dx: 0.0,
            dy: -240.4,
            events: 12,
            at_point: Point::new(px(10.0), px(20.0)),
            last: now,
            at: chrono::Utc::now(),
        });
        t.moves = Some(Moves {
            count: 40,
            from: Point::new(px(0.0), px(0.0)),
            to: Point::new(px(100.0), px(5.0)),
            since: now,
            at: chrono::Utc::now(),
        });
        let out = drain(&mut t, MOVE_WINDOW);
        let names: Vec<&str> = out.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["scroll", "mouse.move"]);
        assert_eq!(out[0].payload["dy"], -240.0);
        assert_eq!(out[1].payload["count"], 40);
    }

    #[test]
    fn an_overflow_is_counted_not_kept() {
        let mut t = Telemetry::default();
        for _ in 0..MAX_BUFFER + 3 {
            t.push(ActionKind::UiEvent, "x", None, Value::Null);
        }
        let out = drain(&mut t, Duration::ZERO);
        assert_eq!(out.len(), MAX_BUFFER + 1);
        assert_eq!(out[MAX_BUFFER].payload["count"], 3);
    }

    struct Keys {
        focus: gpui::FocusHandle,
    }

    impl gpui::Render for Keys {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            use gpui::{InteractiveElement as _, ParentElement as _};
            gpui::div()
                .track_focus(&self.focus)
                .key_context("Test")
                .on_action(|_: &crate::keymap::OpenPalette, _, _| {})
                .child("keys")
        }
    }

    #[test]
    fn a_shortcut_is_logged_by_its_action_and_typing_only_counted() {
        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            cx.set_global(Shared(Rc::new(RefCell::new(Telemetry::default()))));
            cx.observe_keystrokes(on_keystroke).detach();
            cx.bind_keys([gpui::KeyBinding::new(
                "ctrl-k",
                crate::keymap::OpenPalette,
                None,
            )]);
        });
        let (view, cx) = app.add_window_view(|_, cx| Keys {
            focus: cx.focus_handle(),
        });
        cx.update(|window, cx| {
            let focus = view.read(cx).focus.clone();
            window.focus(&focus, cx)
        });
        cx.simulate_keystrokes("ctrl-k s e c r e t");
        let out = app.update(|cx| state(cx).unwrap().drain(Instant::now() + TYPING_GAP));
        let names: Vec<&str> = out.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["pabrica::OpenPalette", "typing"], "{out:?}");
        assert_eq!(out[0].payload["keys"], "ctrl-k");
        assert_eq!(out[1].payload["keys"], 6);
        let text = serde_json::to_string(&out).unwrap();
        assert!(
            !text.contains("secret") && !text.contains("\"s\""),
            "{text}"
        );
    }

    /// The enforcement test: every action gpui knows is logged when dispatched, unless its
    /// namespace is in `SKIPPED_NAMESPACES` with a reason.
    #[test]
    fn every_registered_action_is_logged_or_skipped_with_a_reason() {
        let app = gpui::TestAppContext::single();
        app.update(|cx| {
            let names = cx.all_action_names();
            for (ns, why) in SKIPPED_NAMESPACES {
                assert!(!why.trim().is_empty(), "{ns} is skipped with no reason");
                assert!(
                    names.iter().any(|n| n.starts_with(ns)),
                    "{ns} matches no action"
                );
            }
            let ours = [
                "pabrica::",
                "board::",
                "todo::",
                "history::",
                "list::",
                "palette::",
                "files::",
            ];
            let mine: Vec<&&str> = names
                .iter()
                .filter(|n| ours.iter().any(|o| n.starts_with(o)))
                .collect();
            assert!(
                mine.len() > 100,
                "only {} app actions registered",
                mine.len()
            );
            for n in mine {
                assert!(!skipped(n), "{n} is an app action but is not logged");
            }
        });
    }
}
