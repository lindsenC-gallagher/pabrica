//! The `?` sheet: every key, the app's own and each page's, read from the bindings in force.
//! `j`/`k` and Ctrl+D/U scroll it, `g g` and `G` go to the ends, `}` and `{` jump a row of
//! columns, Esc closes it.

use gpui::{
    App, AppContext, Context, FocusHandle, Global, InteractiveElement, IntoElement, KeyBinding,
    OperatingSystem, ParentElement, Render, ScrollHandle, StatefulInteractiveElement, Styled,
    Window, div, point, px,
};
use gpui_component::kbd::Kbd;
use gpui_component::{ActiveTheme, WindowExt, h_flex, v_flex};

use crate::detail::caret::{Motion, TextCursor, on_motions, words};
use crate::keymap::{ActiveKeys, SHORTCUTS, VIM_SHORTCUTS, display_keys};
use crate::leader;
use crate::reading_cursor::Move;

gpui::actions!(
    key_sheet,
    [Down, Up, HalfDown, HalfUp, PageDown, PageUp, Top, Bottom]
);

const CONTEXT: &str = "KeySheet";
/// One `j` or `k`.
const LINE: f32 = 40.0;

/// Each page's key contexts, as the sheet titles them.
const PAGES: &[(&str, &[&str])] = &[
    ("Board", &["Board", "BoardFilter"]),
    (
        "Todo",
        &["TodoList", "TodoEditor", "TodoChips", "TodoPrompt"],
    ),
    ("History", &["History", "HistoryFilter"]),
    ("Settings", &["SettingsPage"]),
    ("DevOps", &["DevopsPage"]),
    ("Logs", &["LogsPage"]),
    ("Timesheet", &["TimesheetPage"]),
    ("REST", &["RestPage", "RestList"]),
    ("Ask Claude", &["ChatPanel"]),
    ("Terminal", &["Terminal"]),
    ("Files tab", &["FilesView", "FilesTree"]),
    ("Search", &["Palette"]),
    ("Diagram lightbox", &["Lightbox"]),
];

/// The web page's own keys, from its injected script (`webview::keys`), with the vim keys on.
const WEB: &[(&str, &str)] = &[
    ("f", "Link hints: type the letters to click"),
    ("j / k", "Scroll"),
    ("g g / G", "Top / bottom"),
    ("d / u", "Half a page down / up"),
    ("Ctrl+F / Ctrl+B", "A page down / up"),
    ("H / L", "Back / forward"),
    ("/", "Find (Enter next, Shift+Enter back)"),
    ("y y", "Copy the URL"),
    ("x", "Close the tab"),
    ("Ctrl+\\ Ctrl+N", "Give the keys back to pabrica"),
];

/// `board::MoveRowUp` reads "Move row up".
pub fn humanize(action: &str) -> String {
    let name = action.rsplit("::").next().unwrap_or(action);
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// The first name in a context predicate, e.g. `ChatPanel` from `ChatPanel && !Input`.
fn first_context(predicate: &str) -> &str {
    let p = predicate.trim_start_matches(['(', '!', ' ']);
    let end = p
        .find(|c: char| !c.is_alphanumeric() && c != '_')
        .unwrap_or(p.len());
    &p[..end]
}

/// Lines for one page: each action once, with all its keys, in binding order.
pub fn page_lines(contexts: &[&str], cx: &App) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    for b in keymap.bindings() {
        let name = b.action().name();
        if gpui::is_no_action(b.action()) || gpui::is_unbind(b.action()) {
            continue;
        }
        let Some(p) = b.predicate() else { continue };
        if !contexts.contains(&first_context(&p.to_string())) {
            continue;
        }
        let keys: Vec<String> = (b.keystrokes().iter())
            .map(|k| display_keys(&k.unparse(OperatingSystem::Windows)))
            .collect();
        let keys = keys.join(" ");
        let help = humanize(name);
        match out.iter_mut().find(|(h, _)| *h == help) {
            Some((_, k)) if !k.split(" / ").any(|x| x == keys) => {
                k.push_str(" / ");
                k.push_str(&keys);
            }
            Some(_) => {}
            None => out.push((help, keys)),
        }
    }
    out
}

struct Bound;
impl Global for Bound {}

pub struct KeySheet {
    focus: FocusHandle,
    pub(crate) scroll: ScrollHandle,
    /// The character cursor, in vim style.
    pub(crate) chars: TextCursor,
    /// Each column.s top at the last paint, by window y, for `}` and `{`.
    tops: std::rc::Rc<std::cell::RefCell<Vec<gpui::Pixels>>>,
}

/// Opens the sheet over the window, with the keys in it.
pub fn open(window: &mut Window, cx: &mut App) -> gpui::Entity<KeySheet> {
    if !cx.has_global::<Bound>() {
        cx.set_global(Bound);
        let c = Some(CONTEXT);
        cx.bind_keys([
            KeyBinding::new("j", Down, c),
            KeyBinding::new("down", Down, c),
            KeyBinding::new("k", Up, c),
            KeyBinding::new("up", Up, c),
            KeyBinding::new("ctrl-d", HalfDown, c),
            KeyBinding::new("ctrl-u", HalfUp, c),
            KeyBinding::new("d", HalfDown, c),
            KeyBinding::new("u", HalfUp, c),
            KeyBinding::new("ctrl-f", PageDown, c),
            KeyBinding::new("ctrl-b", PageUp, c),
            KeyBinding::new("pagedown", PageDown, c),
            KeyBinding::new("pageup", PageUp, c),
            KeyBinding::new("g g", Top, c),
            KeyBinding::new("shift-g", Bottom, c),
        ]);
    }
    let view: gpui::Entity<KeySheet> = cx.new(|cx| KeySheet {
        focus: cx.focus_handle(),
        scroll: ScrollHandle::new(),
        chars: Default::default(),
        tops: Default::default(),
    });
    let focus = view.read(cx).focus.clone();
    let shown = view.clone();
    window.open_dialog(cx, move |dialog, window, _| {
        let view = shown.clone();
        dialog
            .title("Keyboard shortcuts  (j k or Ctrl+D Ctrl+U scroll · } { jump · Esc closes)")
            .w(px(900.0))
            .child(
                div()
                    .h(window.viewport_size().height - px(200.0))
                    .child(view.clone()),
            )
    });
    window.focus(&focus, cx);
    view
}

impl KeySheet {
    /// Moves the character cursor by `m`; where there is none, scrolls by `dy`.
    fn go(&mut self, m: Move, dy: f32, window: &Window, cx: &mut Context<Self>) {
        if self.chars.read(m, window.line_height(), &self.scroll, cx) {
            cx.notify();
        } else {
            self.scroll_by(dy, cx);
        }
    }

    fn scroll_by(&mut self, dy: f32, cx: &mut Context<Self>) {
        let max = f32::from(self.scroll.max_offset().y);
        let y = (f32::from(self.scroll.offset().y) - dy).clamp(-max, 0.0);
        self.scroll.set_offset(point(px(0.0), px(y)));
        cx.notify();
    }

    /// `}` and `{`: the next row of columns to the top, or back to this one.s.
    fn jump(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let view_top = -f32::from(self.scroll.offset().y);
        let origin = self.scroll.bounds().origin.y + self.scroll.offset().y;
        let ys: Vec<f32> = (self.tops.borrow().iter())
            .map(|y| f32::from(*y - origin))
            .collect();
        let at = view_top + if forward { 1.0 } else { -1.0 };
        if let Some(y) = crate::reading_cursor::section_jump(&ys, at, forward) {
            self.go(Move::To(y), y - view_top, window, cx);
        }
    }

    fn half(&self) -> f32 {
        f32::from(self.scroll.bounds().size.height) / 2.0
    }
}

fn column(title: &str, lines: Vec<(String, String)>, sheet: &KeySheet, cx: &App) -> gpui::Div {
    let muted = cx.theme().muted_foreground;
    let tops = sheet.tops.clone();
    let mark = gpui::canvas(
        move |b, _, _| tops.borrow_mut().push(b.top()),
        |_, _, _, _| {},
    );
    let mut col = v_flex()
        .gap_1()
        .w(px(260.0))
        .relative()
        .child(mark.absolute().size_full())
        .child(
            div()
                .pb_1()
                .text_sm()
                .text_color(muted)
                .child(words(title.to_owned())),
        );
    for (help, keys) in lines {
        col = col.child(
            h_flex()
                .justify_between()
                .gap_4()
                .text_sm()
                .child(div().flex_1().min_w_0().child(words(help)))
                .child(Kbd::label(keys)),
        );
    }
    col
}

impl Render for KeySheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let keys = ActiveKeys::get(cx);
        self.chars.begin(cx);
        self.tops.borrow_mut().clear();
        let vim = if keys.vim() { VIM_SHORTCUTS } else { &[] };
        let all: Vec<_> = SHORTCUTS.iter().chain(vim).collect();
        let mut groups: Vec<&str> = all.iter().map(|s| s.group).collect();
        groups.dedup();
        let mut cols = h_flex().gap_8().items_start().flex_wrap();
        for g in groups {
            let lines = (all.iter().filter(|s| s.group == g))
                .map(|s| (s.help.to_owned(), display_keys(&keys.keys(s))))
                .collect();
            cols = cols.child(column(g, lines, self, cx));
        }
        if keys.vim() {
            let lines = leader::ROOT
                .iter()
                .map(|e| {
                    let label = if e.is_group() {
                        format!("+{}", e.label())
                    } else {
                        e.label().to_owned()
                    };
                    (label, display_keys(&format!("space {}", e.key)))
                })
                .collect();
            cols = cols.child(column("Leader", lines, self, cx));
        }
        for (title, contexts) in PAGES {
            cols = cols.child(column(title, page_lines(contexts, cx), self, cx));
        }
        let web = WEB.iter().map(|(k, h)| ((*h).to_owned(), (*k).to_owned()));
        cols = cols.child(column("Web page (vim keys on)", web.collect(), self, cx));
        self.chars.end(self.focus.is_focused(window), cx);
        let this = cx.entity().downgrade();
        let motion = move |m: Motion, _: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |s, cx| {
                s.chars.go(m, &s.scroll, cx);
                cx.notify();
            });
        };
        on_motions(div().id("key-sheet"), motion)
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_action(cx.listener(|s, _: &Down, w, cx| s.go(Move::Lines(1.), LINE, w, cx)))
            .on_action(cx.listener(|s, _: &Up, w, cx| s.go(Move::Lines(-1.), -LINE, w, cx)))
            .on_action(cx.listener(|s, _: &HalfDown, w, cx| {
                let half = s.half();
                s.go(Move::HalfPages(1.), half, w, cx)
            }))
            .on_action(cx.listener(|s, _: &HalfUp, w, cx| {
                let half = s.half();
                s.go(Move::HalfPages(-1.), -half, w, cx)
            }))
            .on_action(cx.listener(|s, _: &PageDown, w, cx| {
                let half = s.half();
                s.go(Move::HalfPages(2.), half * 2., w, cx)
            }))
            .on_action(cx.listener(|s, _: &PageUp, w, cx| {
                let half = s.half();
                s.go(Move::HalfPages(-2.), -half * 2., w, cx)
            }))
            .on_action(cx.listener(|s, _: &Top, w, cx| s.go(Move::Top, f32::MIN, w, cx)))
            .on_action(cx.listener(|s, _: &Bottom, w, cx| s.go(Move::Bottom, f32::MAX, w, cx)))
            .on_action(
                cx.listener(|s, _: &crate::reading_cursor::NextSection, w, cx| s.jump(true, w, cx)),
            )
            .on_action(
                cx.listener(|s, _: &crate::reading_cursor::PrevSection, w, cx| {
                    s.jump(false, w, cx)
                }),
            )
            .child(cols)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_names_read_as_words_and_contexts_by_their_first_name() {
        assert_eq!(humanize("board::MoveRowUp"), "Move row up");
        assert_eq!(humanize("cursor::Down"), "Down");
        assert_eq!(first_context("ChatPanel && !Input"), "ChatPanel");
        assert_eq!(first_context("Board"), "Board");
    }
}
