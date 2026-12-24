//! `g x`: every link and diagram in the focused content, in a list you pick from by key.
//! Links in rendered markdown take only clicks, so this is how the keyboard reaches them.

use std::rc::Rc;

use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Global, InteractiveElement, IntoElement,
    KeyBinding, ParentElement, Render, Styled, Window, div, px,
};
use gpui_component::command::{Command, CommandItem, CommandState};
use gpui_component::{ActiveTheme, IndexPath, Sizable, WindowExt};

gpui::actions!(links, [Next, Prev, Open, Search, Leave]);

const CONTEXT: &str = "LinkPicker";
/// The keys are on the list, out of the filter box.
const LIST: &str = "LinkPicker && !Input";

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

const WIDTH: f32 = 720.0;

/// The dialog's width in a window this wide.
fn width(window_w: f32) -> f32 {
    WIDTH.min(window_w - 48.0)
}

/// About how many characters one line of a dialog this wide holds, after its number.
fn label_chars(w: f32) -> usize {
    ((w - 80.0) / 8.4) as usize
}

/// `text` in at most `max` characters, cut in the middle: a path's end names the file, and a link's
/// start says what it is.
fn cut_middle(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max {
        return text.to_owned();
    }
    let head = max / 2;
    let tail = chars.len() - (max - head - 1);
    let part = |c: &[char]| c.iter().collect::<String>();
    format!("{}…{}", part(&chars[..head]), part(&chars[tail..]))
}

struct Bound;
impl Global for Bound {}

pub struct LinkPicker {
    items: Vec<Item>,
    /// The items the filter keeps, as indexes into `items`.
    shown: Vec<usize>,
    /// The kit's list with its filter box: it draws, scrolls and has the cursor.
    list: Entity<CommandState>,
    focus: FocusHandle,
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
        let c = Some(LIST);
        cx.bind_keys([
            KeyBinding::new("j", Next, c),
            KeyBinding::new("down", Next, c),
            KeyBinding::new("k", Prev, c),
            KeyBinding::new("up", Prev, c),
            KeyBinding::new("enter", Open, c),
            KeyBinding::new("/", Search, c),
            KeyBinding::new("escape", Leave, Some("LinkPicker > Command > Input")),
        ]);
        cx.bind_keys(crate::keymap::jump_bindings(LIST));
        cx.bind_keys(crate::keymap::half_bindings(LIST));
    }
    let list = cx.new(|cx| CommandState::new(window, cx));
    let view = cx.new(|cx| LinkPicker {
        shown: matching(&items, ""),
        items,
        list: list.clone(),
        focus: cx.focus_handle(),
    });
    let focus = view.read(cx).focus.clone();
    window.open_dialog(cx, move |dialog, window, _| {
        let w = width(f32::from(window.viewport_size().width));
        dialog.title(title).w(px(w)).child(view.clone())
    });
    if search {
        list.update(cx, |l, cx| l.focus(window, cx));
    } else {
        window.focus(&focus, cx);
    }
}

impl LinkPicker {
    /// Runs the `ix`th item still shown.
    fn run(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.shown.get(ix).map(|&i| self.items[i].clone()) else {
            return;
        };
        window.close_dialog(cx);
        (item.does)(window, cx);
    }

    fn cursor(&self, cx: &App) -> usize {
        self.list.read(cx).selected_index().map_or(0, |p| p.row)
    }

    /// The cursor `by` lines on, stopping at the ends. The list scrolls to it.
    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let last = self.shown.len().saturating_sub(1);
        let to = self.cursor(cx).saturating_add_signed(by).min(last);
        self.list.update(cx, |l, cx| {
            l.set_selected_index(Some(IndexPath::new(to)), window, cx)
        });
    }
}

impl Render for LinkPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let chars = label_chars(width(f32::from(window.viewport_size().width)));
        let items = self.shown.iter().enumerate().map(|(n, &i)| {
            let num = match n {
                0..9 => format!("{}  ", n + 1),
                _ => "   ".into(),
            };
            let label = cut_middle(&self.items[i].label, chars);
            CommandItem::new().label(format!("{num}{label}"))
        });
        let (on_query, on_confirm) = (cx.entity().downgrade(), cx.entity().downgrade());
        let list = Command::new(&self.list)
            // The words of the filter may come in any order, and the cut labels are not all of it.
            .filterable(false)
            .bordered(false)
            .small()
            .max_h(px(480.0).min(window.viewport_size().height - px(220.0)))
            .placeholder("Filter (/)")
            .items(items)
            .on_query(move |q, _, cx| {
                let _ = on_query.update(cx, |p, cx| {
                    p.shown = matching(&p.items, q);
                    cx.notify();
                });
            })
            .on_confirm(move |at, window, cx| {
                let _ = on_confirm.update(cx, |p, cx| p.run(at.row, window, cx));
            })
            .empty(|_, _, cx| {
                div()
                    .p_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("Nothing matches the filter.")
            });
        let el = div()
            .w_full()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|p, _: &Leave, w, cx| w.focus(&p.focus, cx)))
            .on_action(
                cx.listener(|p, _: &Search, w, cx| p.list.update(cx, |l, cx| l.focus(w, cx))),
            )
            .on_action(cx.listener(|p, _: &Next, w, cx| p.step(1, w, cx)))
            .on_action(cx.listener(|p, _: &Prev, w, cx| p.step(-1, w, cx)))
            .on_action(cx.listener(|p, _: &Open, w, cx| p.run(p.cursor(cx), w, cx)))
            .on_key_down(cx.listener(|p, ev: &gpui::KeyDownEvent, w, cx| {
                let k = &ev.keystroke;
                if p.focus.is_focused(w)
                    && let Some(d) = k.key.parse::<usize>().ok().filter(|d| (1..=9).contains(d))
                    && !k.modifiers.modified()
                {
                    p.run(d - 1, w, cx);
                }
            }));
        crate::keymap::on_jumps(el, cx, |p, j, w, cx| p.step(j.delta(), w, cx)).child(list)
    }
}

/// Runs `check` on a page in a window of its own with the keys on it, once in each key style.
#[cfg(test)]
pub(crate) fn on_page<V: gpui::Focusable + Render>(
    page: impl Fn(&mut Window, &mut App) -> Entity<V> + Send + 'static,
    check: impl Fn(&Entity<V>, &mut gpui::VisualTestContext) + Send + 'static,
) {
    use crate::keymap::{KeymapStyle, apply};
    let run = move || {
        for style in [KeymapStyle::Vim, KeymapStyle::Default] {
            let mut app = gpui::TestAppContext::single();
            app.update(|cx| {
                gpui_component::init(cx);
                crate::keymap::bind(cx);
                apply(&Default::default(), style, cx);
            });
            let mut view = None;
            let (_, cx) = app.add_window_view(|window, cx| {
                let v = page(window, cx);
                view = Some(v.clone());
                gpui_component::Root::new(v, window, cx)
            });
            let view = view.unwrap();
            settle_engine(cx);
            cx.update(|w, cx| w.focus(&view.read(cx).focus_handle(cx), cx));
            cx.run_until_parked();
            check(&view, cx);
        }
    };
    let run = std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(run);
    run.unwrap().join().unwrap();
}

/// Whether a list, or any dialog, is open.
#[cfg(test)]
pub(crate) fn is_open(cx: &mut gpui::VisualTestContext) -> bool {
    cx.update(|w, cx| w.has_active_dialog(cx))
}

/// Time for the fake engine, which answers on its own thread.
#[cfg(test)]
pub(crate) fn settle_engine(cx: &mut gpui::VisualTestContext) {
    for _ in 0..10 {
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    cx.run_until_parked();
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
        let cut = cut_middle(path, 44);
        assert_eq!(cut.chars().count(), 44);
        assert!(cut.starts_with("C:/Users/me"), "{cut}");
        assert!(cut.ends_with("/way/down/sample.log"), "{cut}");
        assert_eq!(cut_middle("short.log", 44), "short.log");
    }

    #[test]
    fn a_wide_window_shows_more_of_a_link_and_a_narrow_one_still_holds_the_dialog() {
        assert_eq!(width(1500.0), WIDTH);
        assert!(label_chars(width(1100.0)) > 70);
        assert_eq!(width(640.0), 592.0);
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

    /// The rows drawn now, top to bottom, inside the box.
    fn drawn(cx: &mut gpui::VisualTestContext) -> Vec<String> {
        cx.simulate_accessibility_activation();
        cx.run_until_parked();
        cx.update(|w, cx| w.draw(cx).clear(cx));
        let json = cx.update(|w, _| w.debug_a11y_tree_json()).unwrap();
        let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
        let nodes = tree["nodes"].as_object().unwrap().values();
        nodes
            .filter(|n| n["aria"]["selected"] == true)
            .filter_map(|n| n["aria"]["label"].as_str().map(str::to_owned))
            .collect()
    }

    #[test]
    fn a_long_list_scrolls_to_the_cursor_in_both_key_styles() {
        use crate::keymap::{KeymapStyle, apply};
        for style in [KeymapStyle::Vim, KeymapStyle::Default] {
            let mut app = gpui::TestAppContext::single();
            app.update(|cx| {
                gpui_component::init(cx);
                crate::keymap::bind(cx);
                apply(&Default::default(), style, cx);
            });
            let (_, cx) = app.add_window_view(|window, cx| {
                let v = cx.new(|_| Empty);
                gpui_component::Root::new(v, window, cx)
            });
            let picked: Rc<RefCell<Vec<String>>> = Rc::default();
            let labels: Vec<String> = (0..200).map(|i| format!("link {i}")).collect();
            let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
            let open = |search: bool, cx: &mut gpui::VisualTestContext| {
                let list = items(&labels, &picked);
                cx.update(|w, cx| open_titled("Links", list, search, w, cx));
                cx.run_until_parked();
            };
            open(false, cx);
            // Only rows in the box are drawn, so the cursor's row is there once the list scrolled.
            for _ in 0..60 {
                cx.simulate_keystrokes("j");
            }
            assert_eq!(drawn(cx), ["   link 60"], "{style:?}");
            cx.simulate_keystrokes("k up down shift-g");
            assert_eq!(drawn(cx), ["   link 199"], "{style:?}");
            cx.simulate_keystrokes("j");
            assert_eq!(drawn(cx), ["   link 199"], "no wrap");
            cx.simulate_keystrokes("g g");
            assert_eq!(drawn(cx), ["1  link 0"], "{style:?}");
            cx.simulate_keystrokes("3");
            // Digits and j are text in the box, and the arrows move from it.
            open(true, cx);
            cx.simulate_keystrokes("1 9 down down enter");
            open(false, cx);
            cx.simulate_keystrokes("/ 1 9 escape j 1");
            assert_eq!(*picked.borrow(), ["link 2", "link 190", "link 19"]);
            assert!(!cx.update(|w, cx| w.has_active_dialog(cx)));
            open(false, cx);
            cx.simulate_keystrokes("escape");
            assert!(!cx.update(|w, cx| w.has_active_dialog(cx)), "Esc closes");
        }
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
