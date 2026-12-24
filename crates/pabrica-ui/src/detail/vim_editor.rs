//! Feeds a code editor's keys to the vim mode and carries out its answers, for every editor
//! that has one: the Files tab and the REST page.

use gpui::{
    App, Bounds, Entity, Focusable as _, IntoElement, Keystroke, Pixels, Styled as _, TextAlign,
    TextRun, Window, canvas, fill, font, point,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{DeleteToPreviousWordStart, EditorState, RopeExt as _};

use super::vim::{Mode, Out, Pane, Vim};
use crate::keymap::{FocusPaneLeft, FocusPaneNext, FocusPanePrev, FocusPaneRight};

/// In normal mode the editor takes no typing (make it read only); vim edits it instead.
pub fn holds_keys(vim: Option<&Vim>) -> bool {
    vim.is_some_and(|v| v.mode != Mode::Insert)
}

/// What to say about an ex command that does nothing here.
pub fn unknown(command: &str) -> String {
    format!("There is no {command} here. These work: :w, :q, :q!, :wq, :x and :noh.")
}

/// The key context around an editor whose vim is out of insert mode, for the app's own vim keys.
pub const NORMAL: &str = "VimNormal";

/// One key from an interceptor, ahead of the editor's own bindings. None when it is not vim's: a
/// Ctrl (but Ctrl+W) or Alt key, insert mode typing, or the editor has no focus. Pass the answer to
/// [`carry_out`].
pub fn press(
    vim: &mut Vim,
    editor: &Entity<EditorState>,
    ks: &Keystroke,
    place: &str,
    window: &mut Window,
    cx: &mut App,
) -> Option<Out> {
    let m = &ks.modifiers;
    if !editor.focus_handle(cx).is_focused(window) {
        return None;
    }
    if m.control && !(m.alt || m.shift || m.platform) && ks.key == "w" && !vim.awaits_pane() {
        cx.stop_propagation();
        if vim.mode == Mode::Insert {
            window.dispatch_action(Box::new(DeleteToPreviousWordStart), cx);
            return None;
        }
        vim.window_key();
        return Some(Out::default());
    }
    if vim.awaits_pane() {
        cx.stop_propagation();
        let (out, pane) = vim.after_window(&ks.key, m.control);
        let action: Box<dyn gpui::Action> = match pane {
            Some(Pane::Left) => Box::new(FocusPaneLeft),
            Some(Pane::Right) => Box::new(FocusPaneRight),
            Some(Pane::Next) => Box::new(FocusPaneNext),
            Some(Pane::Prev) => Box::new(FocusPanePrev),
            None => return Some(out),
        };
        window.dispatch_action(action, cx);
        return Some(out);
    }
    if m.control || m.alt || m.platform {
        return None;
    }
    let key = match (ks.key.as_str(), ks.key_char.as_deref()) {
        (k @ ("escape" | "enter" | "backspace" | "tab"), _) => k,
        (_, Some(c)) if !c.is_empty() => c,
        (k, _) => k,
    };
    if vim.mode == Mode::Insert && key != "escape" {
        return None;
    }
    // The leader menu and the app's tabs, which vim style has on keys this vim has no use for.
    if matches!(key, " " | "H" | "L") && vim.idle() && crate::keymap::ActiveKeys::get(cx).vim() {
        return None;
    }
    // Esc shuts the editor's list or hover, and leaves insert mode with the same press.
    let e = editor.read(cx);
    if key == "escape" && (e.completion_menu_state().open || e.hover_popover().is_some()) {
        editor.update(cx, |e, cx| e.dismiss_lsp_overlays(cx));
        if vim.mode != Mode::Insert {
            cx.stop_propagation();
            return Some(Out::default());
        }
    }
    let (text, cursor) = {
        let e = editor.read(cx);
        (e.value().to_string(), e.cursor())
    };
    let out = vim.key(key, &text, cursor);
    if out.handled {
        crate::telemetry::key(cx, place);
        cx.stop_propagation();
    }
    show_search(vim, editor, cx);
    Some(out)
}

/// The vim search's matches show as the editor's own search does.
fn show_search(vim: &Vim, editor: &Entity<EditorState>, cx: &mut App) {
    if let Some((p, whole)) = vim.pattern() {
        let stale = {
            let s = editor.read(cx).search_session();
            !s.is_active() || s.query != p || s.is_whole_word() != whole
        };
        if stale {
            let p = p.to_owned();
            editor.update(cx, |e, cx| {
                e.set_search_query(p, false, cx);
                e.set_search_whole_word(whole, cx);
            });
        }
    } else {
        // `:noh` cleared it; the Ctrl+F panel, when open, keeps its own.
        let s = editor.read(cx).search_session();
        if s.is_active() && !s.open {
            editor.update(cx, |e, cx| e.close_search(cx));
        }
    }
}

/// Applies the edit, cursor, selection and copy. True when the text changed.
pub fn carry_out(
    out: Out,
    editor: &Entity<EditorState>,
    editable: bool,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let edits = editable && (out.restore.is_some() || out.edit.is_some());
    editor.update(cx, |e, cx| {
        if edits {
            if let Some(t) = out.restore {
                e.set_value(t, window, cx);
            }
            if let Some((range, t)) = out.edit {
                e.set_selected_range(range, cx);
                e.replace(t, window, cx);
            }
        }
        if let Some(c) = out.cursor {
            let at = e.text().offset_to_position(c);
            e.set_cursor_position(at, window, cx);
        }
        if let Some((range, reversed)) = out.select {
            e.set_selected_range_with_direction(range, reversed, cx);
        }
    });
    if let Some(copy) = out.copy {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy));
    }
    edits
}

/// The block cursor of normal and visual mode, over an editor that is drawn just before it in the
/// same `relative` box. The editor itself only has a thin line.
pub fn block(editor: &Entity<EditorState>) -> impl IntoElement + use<> {
    let editor = editor.clone();
    canvas(
        |_, _, _| (),
        move |_, _, window, cx| {
            if !editor.focus_handle(cx).is_focused(window) {
                return;
            }
            let Some((at, letter)) = under(editor.read(cx)) else {
                return;
            };
            let (back, color) = crate::detail::caret::block_colors(true, cx);
            let color = color.unwrap_or(cx.theme().background);
            let run = TextRun {
                len: letter.len_utf8(),
                font: font(cx.theme().mono_font_family.clone()),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let size = cx.theme().mono_font_size;
            let text = letter.to_string().into();
            let line = window.text_system().shape_line(text, size, &[run], None);
            let mut at = at;
            // A line break has no width of its own.
            at.size.width = at.size.width.max(line.width);
            window.paint_quad(fill(at, back));
            let _ = line.paint(at.origin, at.size.height, TextAlign::Left, None, window, cx);
        },
    )
    .absolute()
    .size_full()
}

/// Where the character under the cursor is, and what it is. A line break counts as a space.
pub(crate) fn under(e: &EditorState) -> Option<(Bounds<Pixels>, char)> {
    let text = e.text();
    let picked = e.selected_range();
    let mut c = e.cursor();
    // A selection takes in the character the cursor is on, so its end is one past it.
    if !picked.is_empty() && c == picked.end {
        c = text.floor_char_boundary(c - 1);
    }
    let letter = text.slice(c..).chars().next();
    let end = c + letter.map_or(0, char::len_utf8);
    let letter = letter.filter(|l| !l.is_control()).unwrap_or(' ');
    let line = e.line_height()?;
    let mut at = e.range_to_bounds(&(c..c))?;
    if let Some(to) = e.range_to_bounds(&(end..end)) {
        if to.top() == at.top() {
            at.size.width = to.left() - at.left();
        } else if letter != ' ' {
            // The first character of a wrapped row: its place is the end of the row before too.
            at = Bounds::new(point(e.text_bounds()?.left(), to.top()), to.size);
            at.size.width = to.left() - at.left();
        }
    }
    at.size.height = line;
    Some((at, letter))
}
