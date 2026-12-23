//! Text typed in a form that closed before I sent it, however it closed. The form has it when it
//! opens again. Never for a secret.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{AnyEntity, App, Entity, FocusHandle, Global, InteractiveElement, Window};
use gpui_component::input::{Escape, InputEvent, InputState};

#[derive(Default)]
struct Kept {
    /// Whole forms, alive, so the quit question and the recovery file still know their text.
    forms: HashMap<String, AnyEntity>,
    /// Short texts, such as a file name, which no quit asks about once their box is closed.
    texts: HashMap<String, String>,
}
impl Global for Kept {}

pub fn form<T: 'static>(id: &str, cx: &App) -> Option<Entity<T>> {
    let form = cx.try_global::<Kept>()?.forms.get(id)?.clone();
    form.downcast().ok()
}

/// Call it as the form opens.
pub fn keep<T: 'static>(id: &str, form: &Entity<T>, cx: &mut App) {
    let form = form.clone().into_any();
    cx.default_global::<Kept>().forms.insert(id.into(), form);
}

/// The form kept under `id`, or else one whose id goes on from it, that `has_text`. With its id.
pub fn waiting<T: 'static>(
    id: &str,
    cx: &App,
    has_text: impl Fn(&T) -> bool,
) -> Option<(String, Entity<T>)> {
    let forms = &cx.try_global::<Kept>()?.forms;
    let more = |k: &str| {
        k.strip_prefix(id)
            .is_some_and(|r| r.is_empty() || r.starts_with(' '))
    };
    let mut ids: Vec<_> = forms.keys().filter(|k| more(k)).cloned().collect();
    ids.sort();
    ids.into_iter()
        .filter_map(|id| form::<T>(&id, cx).map(|f| (id, f)))
        .find(|(_, f)| has_text(f.read(cx)))
}

/// Keeps a form that was refused. One opened since then under this id is left as it is.
pub fn keep_refused<T: 'static>(id: &str, form: &Entity<T>, cx: &mut App) {
    let mut id = id.to_owned();
    while cx.default_global::<Kept>().forms.contains_key(&id) {
        id.push_str(" refused");
    }
    keep(&id, form, cx);
}

/// The same for a short text.
pub fn put_back(id: &str, text: String, cx: &mut App) {
    let texts = &mut cx.default_global::<Kept>().texts;
    texts.entry(id.to_owned()).or_insert(text);
}

/// Puts back what I typed in this box before, and keeps what I type from now on.
pub fn keep_text(id: &str, input: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    let start = input.read(cx).value();
    if let Some(t) = cx.default_global::<Kept>().texts.get(id).cloned() {
        input.update(cx, |i, cx| i.set_value(t, window, cx));
    }
    let id = id.to_owned();
    cx.subscribe(input, move |input, ev: &InputEvent, cx| {
        if let InputEvent::Change = ev {
            let now = input.read(cx).value();
            let texts = &mut cx.default_global::<Kept>().texts;
            if now == start || now.trim().is_empty() {
                texts.remove(&id);
            } else {
                texts.insert(id.clone(), now.to_string());
            }
        }
    })
    .detach();
}

/// The text was sent.
pub fn sent(id: &str, cx: &mut App) {
    let kept = cx.default_global::<Kept>();
    kept.forms.remove(id);
    kept.texts.remove(id);
}

type Send = Rc<dyn Fn(&mut Window, &mut App)>;

/// Esc in a box of a form gives the keys to the form, so vim's Esc loses nothing. Then Esc closes
/// the form, `i` goes back to the box, and Enter or Ctrl+Enter sends.
#[derive(Clone)]
pub struct Leave {
    form: FocusHandle,
    from: Rc<RefCell<Option<FocusHandle>>>,
    send: Send,
}

impl Leave {
    /// `form` must be tracked inside the form, so its own keys work from there too.
    pub fn new(form: FocusHandle, send: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self {
            form,
            from: Rc::default(),
            send: Rc::new(send),
        }
    }

    pub fn form(&self) -> &FocusHandle {
        &self.form
    }

    pub fn around<E: InteractiveElement>(&self, form: E) -> E {
        let (out, keys) = (self.clone(), self.clone());
        form.on_action(move |_: &Escape, window, cx| {
            *out.from.borrow_mut() = window.focused(cx);
            window.focus(&out.form, cx);
        })
        .on_key_down(move |ev, window, cx| {
            let m = &ev.keystroke.modifiers;
            if !keys.form.is_focused(window) || m.alt || m.shift || m.platform || ev.is_held {
                return;
            }
            match ev.keystroke.key.as_str() {
                "i" if !m.control => {
                    if let Some(b) = keys.from.borrow().as_ref() {
                        window.focus(b, cx);
                    }
                }
                "enter" => (keys.send)(window, cx),
                _ => return,
            }
            cx.stop_propagation();
        })
    }

    /// For a dialog's `on_ok`, which takes Enter before the form hears it.
    pub fn enter(&self, window: &mut Window, cx: &mut App) -> bool {
        if self.form.is_focused(window) {
            (self.send)(window, cx);
        }
        false
    }
}
