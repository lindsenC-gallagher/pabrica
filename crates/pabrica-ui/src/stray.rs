//! Unsaved text that no save can write any more, as its row is closed or its folder is gone. A bar
//! says so, and a dialog shows each text to read, copy or delete.

use std::time::Duration;

use gpui::{
    App, AppContext as _, ClipboardItem, Context, Entity, Focusable as _, Global,
    InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, Render, Styled as _,
    Subscription, Task, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::dialog::DialogId;
use gpui_component::input::{
    Editor, EditorState, MoveDown, MovePageDown, MovePageUp, MoveToEnd, MoveToStart, MoveUp,
};
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme as _, Sizable as _, WindowExt as _, h_flex, v_flex};

use crate::ask;
use crate::detail::files::path_of;
use crate::keymap::{self, ActiveKeys, Jump, ShowUnsaved, display_keys, key_hint};
use crate::recovery::{Lost, shown};
use crate::unsaved::{drop_stray, strays};

gpui::actions!(stray, [Next, Prev, Copy, Delete, Close]);

const CONTEXT: &str = "StrayText";
/// The text has the keys, so these beat the editor's own.
const TEXT: &str = "StrayText > Input";
/// A folder can go with no word of it, so the bar looks this often.
const LOOK: Duration = Duration::from_secs(10);

struct Bound;
impl Global for Bound {}

fn bind(cx: &mut App) {
    if cx.has_global::<Bound>() {
        return;
    }
    cx.set_global(Bound);
    let c = Some(TEXT);
    cx.bind_keys([
        KeyBinding::new("n", Next, c),
        KeyBinding::new("p", Prev, c),
        KeyBinding::new("c", Copy, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("escape", Close, c),
        KeyBinding::new("j", MoveDown, c),
        KeyBinding::new("k", MoveUp, c),
        KeyBinding::new("ctrl-f", MovePageDown, c),
        KeyBinding::new("ctrl-b", MovePageUp, c),
    ]);
    cx.bind_keys(keymap::jump_bindings(TEXT));
    cx.bind_keys(keymap::half_bindings(TEXT));
}

/// The bar under the top bar, while there is such text I have not looked at.
#[derive(Default)]
pub struct StrayBar {
    /// The whole name of each, and the short one the bar shows.
    names: Vec<(String, String)>,
    /// The names when I last opened the list: only new ones bring the bar back.
    looked: Vec<(String, String)>,
    _look: Option<Task<()>>,
}

impl StrayBar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.observe_global::<crate::unsaved::Unsaved>(|bar, cx| bar.look(cx))
            .detach();
        let look = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LOOK).await;
                if this.update(cx, |bar: &mut Self, cx| bar.look(cx)).is_err() {
                    return;
                }
            }
        });
        Self {
            _look: Some(look),
            ..Self::default()
        }
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let both = |l: &Lost| (shown(l), short(l));
        let names: Vec<_> = strays(cx).iter().map(both).collect();
        if names != self.names {
            self.looked.retain(|n| names.contains(n));
            self.names = names;
            cx.notify();
        }
    }

    /// Opens the list, and hides the bar until there is more.
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.look(cx);
        self.looked = self.names.clone();
        cx.notify();
        window.defer(cx, open);
    }
}

/// Its file and folder: the start of a long path would leave no room for them in the bar.
fn short(l: &Lost) -> String {
    let all = shown(l);
    let Some(path) = path_of(l) else { return all };
    let path = path.to_string_lossy().into_owned();
    let parts: Vec<_> = path.split(['/', '\\']).collect();
    let end = parts[parts.len().saturating_sub(2)..].join("/");
    match all.strip_prefix(&path) {
        Some(row) => format!("{end}{row}"),
        None => all,
    }
}

impl Render for StrayBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let new = self.names.iter().filter(|n| !self.looked.contains(n));
        let new: Vec<_> = new.map(|(_, short)| short.clone()).collect();
        if new.is_empty() {
            return div().into_any_element();
        }
        let theme = cx.theme();
        let keys = ActiveKeys::get(cx).label(&ShowUnsaved).unwrap_or_default();
        h_flex()
            .debug_selector(|| "stray-bar".into())
            .w_full()
            .px_3()
            .py_0p5()
            .gap_2()
            .bg(theme.warning.opacity(0.15))
            .border_b_1()
            .border_color(theme.warning)
            .text_sm()
            .child(div().flex_1().min_w_0().truncate().child(format!(
                "Unsaved text with no place to save it: {}",
                new.join(", ")
            )))
            .child(
                Button::new("stray-show")
                    .label("Show")
                    .xsmall()
                    .child(key_hint(&keys))
                    .on_click(cx.listener(|bar, _, window, cx| bar.open(window, cx))),
            )
            .into_any_element()
    }
}

/// The dialog: one text at a time, read only.
struct StrayList {
    texts: Vec<Lost>,
    at: usize,
    editor: Entity<EditorState>,
    note: Option<&'static str>,
    dialog: Option<DialogId>,
    _changed: Subscription,
}

fn editor(text: &str, window: &mut Window, cx: &mut Context<StrayList>) -> Entity<EditorState> {
    let text = text.to_owned();
    let editor = cx.new(|cx| {
        EditorState::new(window, cx)
            .soft_wrap(true)
            .default_value(text)
    });
    let e = editor.clone();
    // The dialog takes the keys as it opens.
    window.defer(cx, move |window, cx| {
        e.update(cx, |e, cx| e.focus(window, cx))
    });
    editor
}

fn open(window: &mut Window, cx: &mut App) {
    let texts = strays(cx);
    let Some(first) = texts.first() else {
        let note = "There is no unsaved text without a place to save it.";
        return window.push_notification(Notification::info(note), cx);
    };
    bind(cx);
    let text = first.text.clone();
    let list = cx.new(|cx| StrayList {
        editor: editor(&text, window, cx),
        texts,
        at: 0,
        note: None,
        dialog: None,
        _changed: cx.observe_global_in::<crate::unsaved::Unsaved>(window, StrayList::refresh),
    });
    let shown = list.clone();
    let id = window.open_dialog(cx, move |dialog, window, _| {
        let height = window.viewport_size().height - px(220.0);
        dialog
            .title("Unsaved text with no place to save it")
            .w(px(760.0).min(window.viewport_size().width - px(32.0)))
            .child(div().h(height.max(px(160.0))).child(shown.clone()))
    });
    list.update(cx, |l, _| l.dialog = Some(id));
    #[cfg(test)]
    cx.set_global(Shown(list));
}

#[cfg(test)]
struct Shown(Entity<StrayList>);
#[cfg(test)]
impl Global for Shown {}

/// The line with the cursor, and how many lines show.
#[cfg(test)]
pub(crate) fn line_and_page(cx: &App) -> (usize, usize) {
    let e = cx.global::<Shown>().0.read(cx).editor.read(cx);
    let page = e.input_bounds().size.height / e.line_height().unwrap_or(px(20.0));
    (e.cursor_position().line as usize, page as usize)
}

impl StrayList {
    fn show(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.at = at.min(self.texts.len().saturating_sub(1));
        self.note = None;
        if let Some(l) = self.texts.get(self.at) {
            let text = l.text.clone();
            self.editor = editor(&text, window, cx);
        }
        cx.notify();
    }

    fn step(&mut self, by: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.texts.len() > 1 {
            self.show((self.at + by) % self.texts.len(), window, cx);
        }
    }

    /// A row opened again, or the text went: the one on screen is kept when it is still there.
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = strays(cx);
        if now == self.texts {
            return;
        }
        let shown = self.texts.get(self.at).cloned();
        self.texts = now;
        if self.texts.is_empty() {
            // A question may be on top of it.
            if let Some(id) = self.dialog.take() {
                window.close_dialog_by_id(id, cx);
            }
            return;
        }
        match self.texts.iter().position(|l| Some(l) == shown.as_ref()) {
            Some(i) => self.at = i,
            None => self.show(self.at, window, cx),
        }
        cx.notify();
    }

    fn jump(&mut self, j: Jump, window: &mut Window, cx: &mut Context<Self>) {
        let e = self.editor.read(cx);
        let line = e.line_height().unwrap_or(px(20.0));
        let half = (e.input_bounds().size.height / line / 2.0).max(1.0) as usize;
        let (step, n): (Box<dyn gpui::Action>, _) = match j {
            Jump::First => (Box::new(MoveToStart), 1),
            Jump::Last => (Box::new(MoveToEnd), 1),
            Jump::HalfDown => (Box::new(MoveDown), half),
            Jump::HalfUp => (Box::new(MoveUp), half),
        };
        for _ in 0..n {
            window.dispatch_action(step.boxed_clone(), cx);
        }
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(l) = self.texts.get(self.at) {
            cx.write_to_clipboard(ClipboardItem::new_string(l.text.clone()));
            self.note = Some("Copied. The text is still kept here.");
            cx.notify();
        }
    }

    fn ask_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(lost) = self.texts.get(self.at).cloned() else {
            return;
        };
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, lost) = (this.clone(), lost.clone());
            let alert = alert
                .title("Delete the unsaved text?")
                .description(format!("{} is kept nowhere else.", shown(&lost)));
            ask::one_act(alert, "Delete", 'd', "Cancel", move |window, cx| {
                drop_stray(&lost, cx);
                let this = this.clone();
                window.defer(cx, move |window, cx| {
                    let _ = this.update(cx, |l, cx| l.refresh(window, cx));
                });
            })
        });
    }
}

impl Render for StrayList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The question about Delete closed: the dialog has the keys, and the text needs them.
        let focus = self.editor.focus_handle(cx);
        if !focus.is_focused(window) && focus.within_focused(window, cx) {
            window.defer(cx, move |window, cx| window.focus(&focus, cx));
        }
        let theme = cx.theme().clone();
        let name = self.texts.get(self.at).map(shown).unwrap_or_default();
        let button = |id: &'static str, label: &'static str, keys: &'static str| {
            Button::new(id)
                .debug_selector(move || id.into())
                .label(label)
                .small()
                .child(key_hint(&display_keys(keys)))
        };
        let count = self.texts.len();
        let mut bar = h_flex()
            .flex_none()
            .flex_wrap()
            .gap_2()
            .child(
                button("stray-copy", "Copy", "c")
                    .primary()
                    .on_click(cx.listener(|l, _, _, cx| l.copy(cx))),
            )
            .child(
                button("stray-delete", "Delete", "delete")
                    .danger()
                    .on_click(cx.listener(|l, _, w, cx| l.ask_delete(w, cx))),
            );
        if count > 1 {
            bar = bar
                .child(
                    button("stray-prev", "Previous", "p")
                        .on_click(cx.listener(move |l, _, w, cx| l.step(count - 1, w, cx))),
                )
                .child(
                    button("stray-next", "Next", "n")
                        .on_click(cx.listener(|l, _, w, cx| l.step(1, w, cx))),
                )
                .child(div().text_sm().child(format!("{} of {count}", self.at + 1)));
        }
        keymap::on_jumps(v_flex(), cx, Self::jump)
            .key_context(CONTEXT)
            .size_full()
            .gap_2()
            .on_action(cx.listener(move |l, _: &Next, w, cx| l.step(1, w, cx)))
            .on_action(cx.listener(move |l, _: &Prev, w, cx| l.step(count.max(1) - 1, w, cx)))
            .on_action(cx.listener(|l, _: &Copy, _, cx| l.copy(cx)))
            .on_action(cx.listener(|l, _: &Delete, w, cx| l.ask_delete(w, cx)))
            .on_action(cx.listener(|_, _: &Close, w, cx| w.close_dialog(cx)))
            .child(div().text_sm().child(name))
            .child(div().text_xs().text_color(theme.muted_foreground).child(
                "Its row is closed or not known, or its folder is gone. Copy the text, or delete it.",
            ))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(Editor::new(&self.editor).readonly(true).h_full())
                    .child(crate::zoom::on_wheel()),
            )
            .child(bar)
            .children(self.note.map(|n| div().text_xs().child(n)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_names_the_file_of_a_long_path() {
        let path = "C:/Users/me/AppData/Local/pabrica\\worktrees\\doors/row-a/src/doors.rs";
        let row = serde_json::json!((path, "row_a", "R1 Read/write doors"));
        let of = |kind: &str, name: String| {
            short(&Lost {
                kind: kind.into(),
                name,
                text: String::new(),
                base: None,
            })
        };
        // The row's title has a slash of its own.
        let want = "src/doors.rs in R1 Read/write doors";
        assert_eq!(of(crate::detail::files::ROW_KIND, row.to_string()), want);
        assert_eq!(of("rest", "a/b/c.http".into()), "a/b/c.http");
    }
}
