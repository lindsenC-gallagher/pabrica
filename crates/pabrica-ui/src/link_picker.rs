//! `g x`: every link and diagram in the focused content, in a list you pick from by key.
//! Links in rendered markdown take only clicks, so this is how the keyboard reaches them.

use std::rc::Rc;

use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Global, InteractiveElement, IntoElement,
    KeyBinding, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Window, div, prelude::FluentBuilder as _,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme, Sizable, WindowExt, v_flex};

gpui::actions!(links, [Next, Prev, Open, Search, Leave]);

const CONTEXT: &str = "LinkPicker";
/// The filter box above the list.
const FILTER: &str = "LinkPickerFilter";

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

/// About what one line of the dialog holds.
const LABEL_CHARS: usize = 44;

/// `text` in at most `max` characters, cut in the middle: a path's end names the file.
fn cut_middle(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max {
        return text.to_owned();
    }
    let head = max / 4;
    let tail = chars.len() - (max - head - 1);
    let part = |c: &[char]| c.iter().collect::<String>();
    format!("{}…{}", part(&chars[..head]), part(&chars[tail..]))
}

struct Bound;
impl Global for Bound {}

pub struct LinkPicker {
    items: Vec<Item>,
    /// The cursor, an index into the items the query matches.
    cursor: usize,
    focus: FocusHandle,
    query: Entity<InputState>,
    _sub: Subscription,
}

/// The items whose label has every word of `q`, in any case, as indexes into `items`.
pub fn matching(items: &[Item], q: &str) -> Vec<usize> {
    let words: Vec<String> = q.split_whitespace().map(str::to_lowercase).collect();
    (0..items.len())
        .filter(|&i| {
            let label = items[i].label.to_lowercase();
            words.iter().all(|w| label.contains(w.as_str()))
        })
        .collect()
}

/// Opens the picker over `items`; with none, says so instead.
pub fn open(items: Vec<Item>, window: &mut Window, cx: &mut App) {
    open_titled(
        "Links and diagrams  (j k move · Enter opens · 1-9 picks · / filters · Esc closes)",
        items,
        false,
        window,
        cx,
    )
}

/// [`open`] with its own title; `search` starts in the filter box.
pub fn open_titled(
    title: &'static str,
    items: Vec<Item>,
    search: bool,
    window: &mut Window,
    cx: &mut App,
) {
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
            KeyBinding::new("/", Search, c),
            KeyBinding::new("escape", Leave, Some(FILTER)),
        ]);
    }
    let query = cx.new(|cx| InputState::new(window, cx).placeholder("Filter (/)"));
    let view = cx.new(|cx| LinkPicker {
        items,
        cursor: 0,
        focus: cx.focus_handle(),
        _sub: cx.subscribe_in(&query, window, |p: &mut LinkPicker, _, ev, w, cx| {
            match ev {
                InputEvent::Change => p.cursor = 0,
                InputEvent::PressEnter { .. } => p.run(p.cursor, w, cx),
                _ => {}
            }
            cx.notify();
        }),
        query: query.clone(),
    });
    let focus = view.read(cx).focus.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.title(title).child(view.clone())
    });
    if search {
        query.update(cx, |q, cx| q.focus(window, cx));
    } else {
        window.focus(&focus, cx);
    }
}

impl LinkPicker {
    fn shown(&self, cx: &App) -> Vec<usize> {
        matching(&self.items, &self.query.read(cx).value())
    }

    /// Runs the `ix`th item still shown.
    fn run(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.shown(cx).get(ix).map(|&i| self.items[i].clone()) else {
            return;
        };
        window.close_dialog(cx);
        (item.does)(window, cx);
    }
}

impl Render for LinkPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.shown(cx);
        let mut list = v_flex().gap_0p5();
        if shown.is_empty() {
            list = list.child(
                div()
                    .px_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("Nothing matches the filter."),
            );
        }
        for (n, &i) in shown.iter().enumerate() {
            let here = n == self.cursor;
            let num = if n < 9 {
                format!("{}  ", n + 1)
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
                    .on_click(cx.listener(move |p, _, w, cx| p.run(n, w, cx)))
                    .child(SharedString::from(format!(
                        "{num}{}",
                        cut_middle(&self.items[i].label, LABEL_CHARS)
                    ))),
            );
        }
        let len = shown.len();
        v_flex()
            .gap_2()
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .key_context(FILTER)
                    .on_action(cx.listener(|p, _: &Leave, w, cx| w.focus(&p.focus, cx)))
                    .child(Input::new(&self.query).small()),
            )
            .child(
                v_flex()
                    .id("link-picker")
                    .key_context(CONTEXT)
                    .track_focus(&self.focus)
                    .max_h(gpui::px(480.0))
                    .overflow_y_scroll()
                    .on_action(cx.listener(move |p, _: &Next, _, cx| {
                        p.cursor = (p.cursor + 1).min(len.saturating_sub(1));
                        cx.notify();
                    }))
                    .on_action(cx.listener(|p, _: &Prev, _, cx| {
                        p.cursor = p.cursor.saturating_sub(1);
                        cx.notify();
                    }))
                    .on_action(cx.listener(|p, _: &Open, w, cx| p.run(p.cursor, w, cx)))
                    .on_action(cx.listener(|p, _: &Search, w, cx| {
                        p.query.update(cx, |q, cx| q.focus(w, cx))
                    }))
                    .on_key_down(cx.listener(|p, ev: &gpui::KeyDownEvent, w, cx| {
                        let k = &ev.keystroke;
                        if let Some(d) = k.key.parse::<usize>().ok().filter(|d| (1..=9).contains(d))
                            && !k.modifiers.modified()
                        {
                            p.run(d - 1, w, cx);
                        }
                    }))
                    .child(list),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Empty;
    impl Render for Empty {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    fn items(labels: &[&str], picked: &Rc<RefCell<Vec<String>>>) -> Vec<Item> {
        labels
            .iter()
            .map(|l| {
                let (l, picked) = (l.to_string(), picked.clone());
                Item {
                    label: l.clone(),
                    does: Rc::new(move |_, _| picked.borrow_mut().push(l.clone())),
                }
            })
            .collect()
    }

    #[test]
    fn a_long_path_is_cut_in_the_middle_and_keeps_its_file_name() {
        let path = "C:/Users/me/AppData/Local/Temp/a/very/long/way/down/sample.log";
        let cut = cut_middle(path, LABEL_CHARS);
        assert_eq!(cut.chars().count(), LABEL_CHARS);
        assert!(cut.starts_with("C:/Users/me"), "{cut}");
        assert!(cut.ends_with("/way/down/sample.log"), "{cut}");
        assert_eq!(cut_middle("short.log", LABEL_CHARS), "short.log");
    }

    #[test]
    fn the_filter_keeps_labels_with_every_word_in_any_case() {
        let none = Rc::default();
        let it = items(&["Fix login bug", "Board keys", "login page copy"], &none);
        assert_eq!(matching(&it, ""), [0, 1, 2]);
        assert_eq!(matching(&it, "LOGIN"), [0, 2]);
        assert_eq!(matching(&it, "copy login"), [2]);
        assert!(matching(&it, "zzz").is_empty());
    }

    #[test]
    fn slash_filters_the_list_and_enter_opens_the_first_match() {
        let mut app = gpui::TestAppContext::single();
        app.update(gpui_component::init);
        let (_, cx) = app.add_window_view(|window, cx| {
            let v = cx.new(|_| Empty);
            gpui_component::Root::new(v, window, cx)
        });
        let picked: Rc<RefCell<Vec<String>>> = Rc::default();
        let list = items(&["Fix login bug", "Board keys", "login page copy"], &picked);
        cx.update(|w, cx| open_titled("Your chats", list, false, w, cx));
        cx.simulate_keystrokes("/ c o p y");
        cx.simulate_keystrokes("escape j enter");
        assert_eq!(
            *picked.borrow(),
            ["login page copy"],
            "j stays on the one match"
        );
        let list = items(&["Fix login bug", "Board keys"], &picked);
        cx.update(|w, cx| open_titled("Your chats", list, true, w, cx));
        cx.simulate_keystrokes("k e y enter");
        assert_eq!(picked.borrow()[1], "Board keys", "search starts in the box");
    }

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
