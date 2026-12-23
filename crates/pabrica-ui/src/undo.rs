//! The undo toast: every delete in the window says what went and offers Undo for a few seconds.
//!
//! Pages call [`push`] with a label and the code that puts the thing back. The toasts stack
//! above the notification toasts; each closes by itself after `ui.undo_secs` (hovering pauses
//! the count). `Ctrl+Z` outside a text box, or the palette's "Undo last delete", undoes the
//! newest one still open.

use std::time::Duration;

use gpui::{
    App, AppContext as _, Context, Entity, Global, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement as _, Styled, Task, Window, div, px, relative,
};
use gpui_component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use pabrica_core::{Command, EngineHandle, Event, Reply, Topic, Topics, Trashed};

/// What a toast runs: Undo, or the clean-up when it closes without one.
pub type UndoFn = Box<dyn FnOnce(&mut App)>;

/// The count steps this often; it is also how often the bar redraws.
pub const TICK: Duration = Duration::from_millis(100);
pub const DEFAULT_SECS: u32 = 8;
/// More than this and the oldest closes, its undo gone.
const MAX: usize = 5;

struct Item {
    id: u64,
    label: SharedString,
    left: Duration,
    total: Duration,
    undo: Option<UndoFn>,
    expire: Option<UndoFn>,
}

pub struct UndoList {
    items: Vec<Item>,
    next: u64,
    secs: u32,
    /// The pointer is over a toast: every count stops.
    paused: bool,
    ticker: Option<Task<()>>,
    _config: Option<Task<()>>,
}

struct UndoGlobal(Entity<UndoList>);
impl Global for UndoGlobal {}

impl UndoList {
    fn new() -> Self {
        Self {
            items: Vec::new(),
            next: 0,
            secs: DEFAULT_SECS,
            paused: false,
            ticker: None,
            _config: None,
        }
    }

    /// Makes the window's list, kept in step with `ui.undo_secs`.
    pub fn install(engine: EngineHandle, cx: &mut App) -> Entity<UndoList> {
        let list = list(cx);
        list.update(cx, |l, cx| {
            let events = engine.subscribe(Topics::of(&[Topic::Config]));
            l._config = Some(cx.spawn(async move |this, cx| {
                loop {
                    if let Ok(Reply::Config(v)) = engine.call(Command::ConfigGet).await {
                        let secs = secs_from_config(&v);
                        if this.update(cx, |l, _| l.secs = secs).is_err() {
                            break;
                        }
                    }
                    loop {
                        match events.recv_async().await {
                            Ok(Event::ConfigChanged) => break,
                            Ok(_) => continue,
                            Err(_) => return,
                        }
                    }
                }
            }));
        });
        list
    }

    fn add(
        &mut self,
        label: SharedString,
        undo: UndoFn,
        expire: Option<UndoFn>,
        cx: &mut Context<Self>,
    ) -> u64 {
        let total = Duration::from_secs(u64::from(self.secs.max(1)));
        self.next += 1;
        let id = self.next;
        self.items.push(Item {
            id,
            label,
            left: total,
            total,
            undo: Some(undo),
            expire,
        });
        while self.items.len() > MAX {
            let gone = self.items.remove(0);
            Self::close(gone, cx);
        }
        if self.ticker.is_none() {
            self.ticker = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    match this.update(cx, |l, cx| l.tick(TICK, cx)) {
                        Ok(true) => {}
                        _ => break,
                    }
                }
            }));
        }
        cx.notify();
        id
    }

    /// Counts down; returns whether any toast is still open.
    fn tick(&mut self, step: Duration, cx: &mut Context<Self>) -> bool {
        if !self.paused {
            for i in &mut self.items {
                i.left = i.left.saturating_sub(step);
            }
            let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.items)
                .into_iter()
                .partition(|i| i.left.is_zero());
            self.items = kept;
            for g in gone {
                Self::close(g, cx);
            }
        }
        let alive = !self.items.is_empty();
        if !alive {
            self.ticker = None;
        }
        cx.notify();
        alive
    }

    /// Runs `id`'s undo, or the newest toast's when `None`. False when there is none.
    fn undo(&mut self, id: Option<u64>, cx: &mut Context<Self>) -> bool {
        let Some(ix) = (match id {
            Some(id) => self.items.iter().position(|i| i.id == id),
            None => self.items.len().checked_sub(1),
        }) else {
            return false;
        };
        let item = self.items.remove(ix);
        crate::telemetry::ui(
            cx,
            "undo.run",
            None,
            serde_json::json!({ "label": item.label }),
        );
        if let Some(f) = item.undo {
            // Deferred: the undo may push a toast of its own.
            cx.defer(f);
        }
        cx.notify();
        true
    }

    fn dismiss(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(ix) = self.items.iter().position(|i| i.id == id) {
            let item = self.items.remove(ix);
            Self::close(item, cx);
        }
        cx.notify();
    }

    fn close(item: Item, cx: &mut Context<Self>) {
        if let Some(f) = item.expire {
            cx.defer(f);
        }
    }

    #[cfg(test)]
    pub fn labels(&self) -> Vec<String> {
        self.items.iter().map(|i| i.label.to_string()).collect()
    }

    #[cfg(test)]
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }
}

/// `ui.undo_secs` in a `config.get` reply, at least one second.
pub fn secs_from_config(config: &serde_json::Value) -> u32 {
    config
        .pointer("/ui/undo_secs")
        .and_then(serde_json::Value::as_u64)
        .map_or(DEFAULT_SECS, |s| s.clamp(1, 600) as u32)
}

/// The window's list, made on first use (tests and pages built without a window get one too).
pub fn list(cx: &mut App) -> Entity<UndoList> {
    if let Some(g) = cx.try_global::<UndoGlobal>() {
        return g.0.clone();
    }
    let l = cx.new(|_| UndoList::new());
    cx.set_global(UndoGlobal(l.clone()));
    l
}

/// The list if one exists, for drawing.
pub fn current(cx: &App) -> Option<Entity<UndoList>> {
    cx.try_global::<UndoGlobal>().map(|g| g.0.clone())
}

/// Shows "label" with an Undo button; `undo` puts the thing back.
pub fn push(label: impl Into<SharedString>, undo: impl FnOnce(&mut App) + 'static, cx: &mut App) {
    push_with(label, undo, None::<fn(&mut App)>, cx);
}

/// As [`push`]; `expire` runs when the toast closes without an undo.
pub fn push_with(
    label: impl Into<SharedString>,
    undo: impl FnOnce(&mut App) + 'static,
    expire: Option<impl FnOnce(&mut App) + 'static>,
    cx: &mut App,
) {
    let label = label.into();
    let expire = expire.map(|f| Box::new(f) as UndoFn);
    list(cx).update(cx, |l, cx| l.add(label, Box::new(undo), expire, cx));
}

/// A delete the engine can put back with `trash.restore`.
pub fn push_trash(
    label: impl Into<SharedString>,
    engine: &EngineHandle,
    item: Trashed,
    cx: &mut App,
) {
    let engine = engine.clone();
    push(label, move |cx| restore(&engine, item, cx), cx);
}

/// A file moved into a trash folder (`<data>/backups/...`): Undo moves it back, then runs `then`.
pub fn push_file(
    label: impl Into<SharedString>,
    trashed: std::path::PathBuf,
    home: std::path::PathBuf,
    then: impl FnOnce(&mut App) + 'static,
    cx: &mut App,
) {
    push(
        label,
        move |cx| match move_back(&trashed, &home) {
            Ok(()) => then(cx),
            Err(e) => eprintln!("pabrica: undo failed: {e}"),
        },
        cx,
    );
}

/// Moves `trashed` back to `home`, never over a file made there since.
pub fn move_back(trashed: &std::path::Path, home: &std::path::Path) -> std::io::Result<()> {
    if home.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("{} exists again", home.display()),
        ));
    }
    if let Some(dir) = home.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::rename(trashed, home)
}

/// Sends `trash.restore`, saying so in the log when the undo ran out.
pub fn restore(engine: &EngineHandle, item: Trashed, cx: &mut App) {
    let engine = engine.clone();
    cx.background_spawn(async move {
        if let Err(e) = engine.call(Command::TrashRestore { item }).await {
            eprintln!("pabrica: undo failed: {e}");
        }
    })
    .detach();
}

/// Undoes the newest delete still showing. False when nothing is.
pub fn undo_last(cx: &mut App) -> bool {
    current(cx).is_some_and(|l| l.update(cx, |l, cx| l.undo(None, cx)))
}

/// Hides the newest one. False when none shows.
pub fn hide_last(cx: &mut App) -> bool {
    current(cx).is_some_and(|l| {
        l.update(cx, |l, cx| {
            let last = l.items.last().map(|i| i.id);
            if let Some(id) = last {
                l.dismiss(id, cx);
            }
            last.is_some()
        })
    })
}

/// `todo 'Buy milk'` style quoting for labels, cut to stay on one line.
pub fn quoted(text: &str) -> String {
    let t: String = text.chars().take(60).collect();
    if t.len() < text.len() {
        format!("'{t}…'")
    } else {
        format!("'{t}'")
    }
}

impl Render for UndoList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let key = crate::keymap::ActiveKeys::get(cx).label(&crate::keymap::UndoDelete);
        let mut col =
            v_flex()
                .id("undo-toasts")
                .gap_2()
                .on_hover(cx.listener(|l, on: &bool, _, cx| {
                    l.paused = *on;
                    cx.notify();
                }));
        for item in &self.items {
            let (id, close) = (item.id, item.id);
            let frac = item.left.as_secs_f32() / item.total.as_secs_f32().max(0.001);
            let mut undo = Button::new(SharedString::from(format!("undo-{id}")))
                .label("Undo")
                .small()
                .primary()
                .on_click(cx.listener(move |l, _, _, cx| {
                    cx.stop_propagation();
                    l.undo(Some(id), cx);
                }));
            if let Some(k) = &key {
                undo = undo.child(crate::keymap::key_hint(k));
            }
            col = col.child(
                v_flex()
                    .id(SharedString::from(format!("undo-card-{id}")))
                    .w_full()
                    .rounded_lg()
                    .border_1()
                    .border_l_4()
                    .border_color(theme.info)
                    .bg(theme.popover)
                    .shadow_lg()
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .gap_2()
                            .p_3()
                            .items_center()
                            .child(
                                gpui_component::Icon::from(gpui_kit_assets::IconName::Trash)
                                    .small()
                                    .flex_none()
                                    .text_color(theme.muted_foreground),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .truncate()
                                    .child(item.label.clone()),
                            )
                            .child(undo)
                            .child(
                                Button::new(SharedString::from(format!("undo-close-{id}")))
                                    .icon(gpui_component::IconName::Close)
                                    .tooltip(crate::toast::hide_tip("Hide", cx))
                                    .ghost()
                                    .xsmall()
                                    .on_click(cx.listener(move |l, _, _, cx| {
                                        cx.stop_propagation();
                                        l.dismiss(close, cx);
                                    })),
                            ),
                    )
                    // Time left, shrinking to nothing.
                    .child(
                        div()
                            .h(px(3.0))
                            .w(relative(frac.clamp(0.0, 1.0)))
                            .bg(theme.info),
                    ),
            );
        }
        col
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    fn counter() -> (Rc<Cell<u32>>, impl FnOnce(&mut App) + 'static) {
        let n = Rc::new(Cell::new(0));
        let m = n.clone();
        (n, move |_: &mut App| m.set(m.get() + 1))
    }

    #[gpui::test]
    fn a_toast_closes_by_itself_and_runs_its_clean_up(cx: &mut gpui::TestAppContext) {
        let (undone, undo) = counter();
        let (expired, expire) = counter();
        cx.update(|cx| push_with("Deleted todo 'Buy milk'", undo, Some(expire), cx));
        let l = cx.update(list);
        cx.executor()
            .advance_clock(Duration::from_secs(u64::from(DEFAULT_SECS)) - TICK * 2);
        cx.run_until_parked();
        assert_eq!(
            l.read_with(cx, |l, _| l.labels()),
            ["Deleted todo 'Buy milk'"]
        );
        cx.executor().advance_clock(TICK * 3);
        cx.run_until_parked();
        assert!(
            l.read_with(cx, |l, _| l.labels()).is_empty(),
            "gone after 8 s"
        );
        assert_eq!((undone.get(), expired.get()), (0, 1));
        assert!(!cx.update(undo_last), "nothing left to undo");
    }

    #[gpui::test]
    fn hovering_pauses_the_count(cx: &mut gpui::TestAppContext) {
        let (_, undo) = counter();
        cx.update(|cx| push("Deleted reminder", undo, cx));
        let l = cx.update(list);
        l.update(cx, |l, _| l.set_paused(true));
        cx.executor().advance_clock(Duration::from_secs(60));
        cx.run_until_parked();
        assert_eq!(l.read_with(cx, |l, _| l.labels()).len(), 1, "paused");
        l.update(cx, |l, _| l.set_paused(false));
        cx.executor().advance_clock(Duration::from_secs(9));
        cx.run_until_parked();
        assert!(l.read_with(cx, |l, _| l.labels()).is_empty());
    }

    #[gpui::test]
    fn toasts_stack_and_the_key_undoes_the_newest_first(cx: &mut gpui::TestAppContext) {
        let (first, undo1) = counter();
        let (second, undo2) = counter();
        cx.update(|cx| {
            push("one", undo1, cx);
            push("two", undo2, cx);
        });
        assert!(cx.update(undo_last));
        cx.run_until_parked();
        assert_eq!((first.get(), second.get()), (0, 1));
        let l = cx.update(list);
        assert_eq!(
            l.read_with(cx, |l, _| l.labels()),
            ["one"],
            "the older stays"
        );
        assert!(cx.update(undo_last));
        cx.run_until_parked();
        assert_eq!(first.get(), 1);
    }

    #[gpui::test]
    fn a_sixth_toast_closes_the_oldest(cx: &mut gpui::TestAppContext) {
        let (expired, expire) = counter();
        cx.update(|cx| {
            push_with("0", |_| {}, Some(expire), cx);
            for i in 1..=5 {
                push(i.to_string(), |_| {}, cx);
            }
        });
        cx.run_until_parked();
        let l = cx.update(list);
        assert_eq!(
            l.read_with(cx, |l, _| l.labels()),
            ["1", "2", "3", "4", "5"]
        );
        assert_eq!(expired.get(), 1);
    }

    /// A whole window on the sample state, in keymap `style`; `f` gets it with an undo counter.
    fn in_window(
        style: crate::keymap::KeymapStyle,
        f: impl FnOnce(&mut gpui::VisualTestContext, Rc<Cell<u32>>) + Send + 'static,
    ) {
        // A whole window overflows the default stack in debug.
        std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                let mut app = gpui::TestAppContext::single();
                let engine = pabrica_core::fixtures::FakeEngine::start_with(
                    pabrica_core::fixtures::FakeState::sample(),
                );
                app.update(|cx| {
                    gpui_component::init(cx);
                    crate::keymap::bind(cx);
                });
                let (_, cx) = app.add_window_view(|window, cx| {
                    let w = cx.new(|cx| crate::Workspace::new(engine, window, cx));
                    gpui_component::Root::new(w, window, cx)
                });
                cx.update(|_, cx| {
                    crate::keymap::apply(&Default::default(), style, cx);
                });
                cx.run_until_parked();
                let n = Rc::new(Cell::new(0));
                let m = n.clone();
                cx.update(|_, cx| push("Deleted todo 'x'", move |_| m.set(m.get() + 1), cx));
                f(cx, n);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn ctrl_z_undoes_outside_a_text_box_and_the_box_keeps_it() {
        in_window(crate::keymap::KeymapStyle::Default, |cx, n| {
            // The palette's search box has focus: Ctrl+Z is the box's own undo.
            cx.simulate_keystrokes("ctrl-k");
            cx.run_until_parked();
            cx.simulate_keystrokes("ctrl-z");
            cx.run_until_parked();
            assert_eq!(n.get(), 0, "a text box keeps Ctrl+Z");
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            cx.simulate_keystrokes("ctrl-z");
            cx.run_until_parked();
            assert_eq!(n.get(), 1, "Ctrl+Z undoes the delete");
        });
    }

    #[test]
    fn vim_style_keeps_ctrl_z_and_adds_space_u() {
        in_window(crate::keymap::KeymapStyle::Vim, |cx, n| {
            let key = cx.update(|_, cx| {
                crate::keymap::ActiveKeys::get(cx).label(&crate::keymap::UndoDelete)
            });
            assert_eq!(
                key.as_deref(),
                Some("Ctrl+Z"),
                "the toast's button shows it"
            );
            cx.simulate_keystrokes("space u");
            cx.run_until_parked();
            assert_eq!(n.get(), 1, "Space u undoes");
        });
    }

    #[test]
    fn seconds_come_from_config_with_a_floor() {
        assert_eq!(secs_from_config(&serde_json::json!({})), 8);
        assert_eq!(
            secs_from_config(&serde_json::json!({"ui": {"undo_secs": 3}})),
            3
        );
        assert_eq!(
            secs_from_config(&serde_json::json!({"ui": {"undo_secs": 0}})),
            1
        );
    }

    #[test]
    fn long_labels_are_cut() {
        assert_eq!(quoted("Buy milk"), "'Buy milk'");
        assert!(quoted(&"x".repeat(80)).ends_with("…'"));
    }
}
