//! `g x`: every link and diagram in the focused content, in a list you pick from by key.
//! Links in rendered markdown take only clicks, so this is how the keyboard reaches them.

use std::rc::Rc;

use gpui::{
    App, AppContext, Context, FocusHandle, Global, InteractiveElement, IntoElement, KeyBinding,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _,
};
use gpui_component::{ActiveTheme, WindowExt, v_flex};

gpui::actions!(links, [Next, Prev, Open]);

const CONTEXT: &str = "LinkPicker";

/// What a picked line does.
pub type Does = Rc<dyn Fn(&mut Window, &mut App)>;

/// One line of the picker.
#[derive(Clone)]
pub struct Item {
    pub label: String,
    pub does: Does,
}

impl Item {
    /// A web link: opens as a click on it does.
    pub fn url(label: impl Into<String>, url: String) -> Self {
        Self {
            label: label.into(),
            does: Rc::new(move |_, cx| crate::webview::open(&url, cx)),
        }
    }
}

/// Every link in `md`: `[text](url)`, `<url>` and bare `http(s)://` ones, each once, as
/// `(label, url)`.
pub fn links_in(md: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut push = |label: &str, url: &str| {
        if !url.is_empty() && !out.iter().any(|(_, u)| u == url) {
            out.push((label.to_owned(), url.to_owned()));
        }
    };
    let mut taken = Vec::new();
    let mut at = 0;
    while let Some(i) = md[at..].find("](") {
        let close = at + i;
        let start = close + 2;
        let Some(end) = md[start..].find(')').map(|e| start + e) else {
            break;
        };
        let open = md[..close].rfind('[');
        let url = md[start..end].split_whitespace().next().unwrap_or("");
        if let Some(o) = open.filter(|_| url.contains(':') || url.starts_with('/')) {
            let text = md[o + 1..close].trim();
            push(if text.is_empty() { url } else { text }, url);
            taken.push(o..end);
        }
        at = end;
    }
    for scheme in ["https://", "http://"] {
        let mut at = 0;
        while let Some(i) = md[at..].find(scheme) {
            let s = at + i;
            let e = md[s..]
                .find(|c: char| c.is_whitespace() || "<>()\"'`".contains(c))
                .map_or(md.len(), |e| s + e);
            if !taken.iter().any(|r| r.contains(&s)) {
                let url = md[s..e].trim_end_matches(['.', ',', ';', ':', '!', '?']);
                push(url, url);
            }
            at = e.max(s + 1);
        }
    }
    out
}

struct Bound;
impl Global for Bound {}

pub struct LinkPicker {
    items: Vec<Item>,
    cursor: usize,
    focus: FocusHandle,
}

/// Opens the picker over `items`; with none, says so instead.
pub fn open(items: Vec<Item>, window: &mut Window, cx: &mut App) {
    if items.is_empty() {
        window.push_notification("No links or diagrams here.", cx);
        return;
    }
    if !cx.has_global::<Bound>() {
        cx.set_global(Bound);
        let c = Some(CONTEXT);
        cx.bind_keys([
            KeyBinding::new("j", Next, c),
            KeyBinding::new("down", Next, c),
            KeyBinding::new("k", Prev, c),
            KeyBinding::new("up", Prev, c),
            KeyBinding::new("enter", Open, c),
        ]);
    }
    let view = cx.new(|cx| LinkPicker {
        items,
        cursor: 0,
        focus: cx.focus_handle(),
    });
    let focus = view.read(cx).focus.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title("Links and diagrams  (j k move · Enter opens · 1-9 picks · Esc closes)")
            .child(view.clone())
    });
    window.focus(&focus, cx);
}

impl LinkPicker {
    fn run(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(ix).cloned() else {
            return;
        };
        window.close_dialog(cx);
        (item.does)(window, cx);
    }
}

impl Render for LinkPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = v_flex().gap_0p5();
        for (i, item) in self.items.iter().enumerate() {
            let here = i == self.cursor;
            let num = if i < 9 {
                format!("{}  ", i + 1)
            } else {
                "   ".into()
            };
            list = list.child(
                div()
                    .id(("link-pick", i))
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .text_sm()
                    .truncate()
                    .map(|d| crate::theme::keyboard_cursor(d, here, true, cx))
                    .on_click(cx.listener(move |p, _, w, cx| p.run(i, w, cx)))
                    .child(SharedString::from(format!("{num}{}", item.label))),
            );
        }
        v_flex()
            .id("link-picker")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .max_h(gpui::px(480.0))
            .overflow_y_scroll()
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(|p, _: &Next, _, cx| {
                p.cursor = (p.cursor + 1).min(p.items.len().saturating_sub(1));
                cx.notify();
            }))
            .on_action(cx.listener(|p, _: &Prev, _, cx| {
                p.cursor = p.cursor.saturating_sub(1);
                cx.notify();
            }))
            .on_action(cx.listener(|p, _: &Open, w, cx| p.run(p.cursor, w, cx)))
            .on_key_down(cx.listener(|p, ev: &gpui::KeyDownEvent, w, cx| {
                let k = &ev.keystroke;
                if let Some(d) = k.key.parse::<usize>().ok().filter(|d| (1..=9).contains(d))
                    && !k.modifiers.modified()
                {
                    p.run(d - 1, w, cx);
                }
            }))
            .child(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_found_once_each_with_their_text() {
        let md = "See [the docs](https://a.dev/x) and https://b.dev/y. Again https://a.dev/x \
                  or <https://c.dev>, not [a note](#top).";
        let got = links_in(md);
        assert_eq!(
            got,
            vec![
                ("the docs".to_owned(), "https://a.dev/x".to_owned()),
                ("https://b.dev/y".to_owned(), "https://b.dev/y".to_owned()),
                ("https://c.dev".to_owned(), "https://c.dev".to_owned()),
            ]
        );
    }
}
