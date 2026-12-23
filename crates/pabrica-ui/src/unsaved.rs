//! What would be lost if pabrica closed now. Every editor registers here, and every way out asks.

use std::path::PathBuf;
use std::rc::Rc;

use crate::ask::{self, Answer};
use crate::recovery::Lost;
use gpui::{AnyWindowHandle, App, Context, Entity, Global, SharedString, Window};
use gpui_component::WindowExt as _;
use gpui_component::dialog::DialogId;
use gpui_component::input::{InputState, TextareaState};

type Names = Box<dyn Fn(&App) -> Option<Vec<String>>>;
type Save = Rc<dyn Fn(&mut Window, &mut App)>;
type Texts = Box<dyn Fn(&App) -> Vec<Lost>>;
type Forget = Rc<dyn Fn(Option<&Lost>, &mut App)>;

struct Source {
    /// What is unsaved in it; `None` once it is gone.
    names: Names,
    /// `None`: typed text that only you can finish or send.
    save: Option<Save>,
}

#[derive(Default)]
struct Sources(Vec<Source>);
impl Global for Sources {}

/// Text that no save may write any more, as its row or folder is gone.
struct Stray {
    texts: Texts,
    /// Forgets this text, or all of them.
    drop_: Forget,
}

#[derive(Default)]
struct Strays(Vec<Stray>);
impl Global for Strays {}

/// The quit question and `stray` offer to copy or delete `texts`. `drop_` forgets one of them, or
/// all. Each one is also among the names given to [`watch`].
pub fn watch_stray<T: 'static>(
    editor: &Entity<T>,
    cx: &mut App,
    texts: impl Fn(&T, &App) -> Vec<Lost> + 'static,
    drop_: impl Fn(&mut T, Option<&Lost>, &mut Context<T>) + 'static,
) {
    let (weak, dropped) = (editor.downgrade(), editor.downgrade());
    cx.default_global::<Strays>().0.push(Stray {
        texts: Box::new(move |cx| {
            let t = weak.upgrade();
            t.map(|t| texts(t.read(cx), cx)).unwrap_or_default()
        }),
        drop_: Rc::new(move |only, cx| {
            let _ = dropped.update(cx, |t, cx| drop_(t, only, cx));
        }),
    });
}

pub fn strays(cx: &App) -> Vec<Lost> {
    let all = cx.try_global::<Strays>().into_iter().flat_map(|s| &s.0);
    all.flat_map(|s| (s.texts)(cx)).collect()
}

/// The strays that are not on the clipboard yet, among `copied`.
fn uncopied(copied: &[String], cx: &App) -> Vec<Lost> {
    let mut all = strays(cx);
    all.retain(|l| !copied.contains(&crate::recovery::as_text(std::slice::from_ref(l))));
    all
}

/// Everything unsaved but what is copied. That is dropped as the app goes, so a Cancel keeps it.
fn left(copied: &[String], cx: &App) -> Vec<String> {
    let sources = cx.try_global::<Sources>().into_iter().flat_map(|s| &s.0);
    let count: usize = sources.map(|s| (s.names)(cx).map_or(0, |n| n.len())).sum();
    let (all, texts) = (names(cx), strays(cx));
    if count <= texts.len() && uncopied(copied, cx).is_empty() {
        return Vec::new();
    }
    let done = texts
        .iter()
        .filter(|l| copied.contains(&crate::recovery::as_text(std::slice::from_ref(l))));
    let done: Vec<String> = done.map(crate::detail::files::unsaved_name).collect();
    let rest: Vec<String> = all.iter().filter(|n| !done.contains(n)).cloned().collect();
    // Two texts can have one name. Something is left, so say which.
    if rest.is_empty() { all } else { rest }
}

/// Forgets `lost`, if it is still a text that no save may write.
pub fn drop_stray(lost: &Lost, cx: &mut App) {
    drop_from_all(Some(lost), cx);
}

fn drop_from_all(only: Option<&Lost>, cx: &mut App) {
    let all = cx.default_global::<Strays>().0.iter();
    for drop_ in all.map(|s| s.drop_.clone()).collect::<Vec<_>>() {
        drop_(only, cx);
    }
}

/// `None` once its editor is gone.
type Paths = Box<dyn Fn(&App) -> Option<Vec<PathBuf>>>;
#[derive(Default)]
struct Files(Vec<Paths>);
impl Global for Files {}

/// `paths` gives the files on disk that `editor` has unsaved text of, also when nothing may save
/// it: the engine keeps their folders. Call it next to [`watch`].
pub fn watch_files<T: 'static>(
    editor: &Entity<T>,
    cx: &mut App,
    paths: impl Fn(&T) -> Vec<PathBuf> + 'static,
) {
    let weak = editor.downgrade();
    let paths = move |cx: &App| Some(paths(weak.upgrade()?.read(cx)));
    cx.default_global::<Files>().0.push(Box::new(paths));
}

fn files(cx: &App) -> Vec<PathBuf> {
    let all = cx.try_global::<Files>().into_iter().flat_map(|s| &s.0);
    let mut out: Vec<PathBuf> = all.filter_map(|paths| paths(cx)).flatten().collect();
    // The last run's, until I say what to do with them.
    out.extend(crate::recovery::waiting_files(cx));
    out.sort();
    out.dedup();
    out
}

/// The names as last seen, for the engine to refuse a quit from the API with, and the files, for
/// it to keep their folders.
#[derive(Default, PartialEq)]
pub struct Unsaved(pub Vec<String>, pub Vec<PathBuf>);
impl Global for Unsaved {}

/// The open question, while it is up.
#[derive(Default)]
struct Question(Option<DialogId>);
impl Global for Question {}

/// Whether the question is up. It takes the keys, and a box that saves as it loses them must not:
/// I may yet pick "Quit without saving".
pub fn asking(cx: &App) -> bool {
    cx.try_global::<Question>().is_some_and(|q| q.0.is_some())
}

/// How often a save had to ask something of its own.
#[derive(Default)]
struct Asked(u32);
impl Global for Asked {}

/// An editor calls this when its save opens a question, so "Save all" waits for the answer.
pub fn save_asked(cx: &mut App) {
    cx.default_global::<Asked>().0 += 1;
}

struct MainWindow(AnyWindowHandle);
impl Global for MainWindow {}

/// Registers an editor for as long as it lives. `names` says what is unsaved in it now; `save`
/// writes it, and leaves it unsaved when that fails or needs an answer.
pub fn watch<T: 'static>(
    editor: &Entity<T>,
    cx: &mut App,
    names: impl Fn(&T, &App) -> Vec<String> + 'static,
    save: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) {
    let weak = editor.downgrade();
    let save = move |window: &mut Window, cx: &mut App| {
        let _ = weak.update(cx, |t, cx| save(t, window, cx));
    };
    add(editor, cx, names, Some(Rc::new(save)));
}

pub trait Typed: 'static {
    fn typed(&self) -> SharedString;
}
impl Typed for InputState {
    fn typed(&self) -> SharedString {
        self.value()
    }
}
impl Typed for TextareaState {
    fn typed(&self) -> SharedString {
        self.value()
    }
}

/// Registers a box whose text is lost until I send or save it myself, such as a reply. Call it
/// with the box as it opens: only a change from that counts.
pub fn watch_text<T: Typed>(input: &Entity<T>, what: impl Into<String>, cx: &mut App) {
    let what = what.into();
    let name = what.clone();
    let start = input.read(cx).typed();
    let first = start.clone();
    crate::recovery::keep(input, cx, move |t, _| {
        let now = t.typed();
        let new = now != first && !now.trim().is_empty();
        let lost = || crate::recovery::Lost {
            kind: crate::recovery::BOX.into(),
            name: name.clone(),
            text: now.to_string(),
            base: None,
        };
        new.then(lost).into_iter().collect()
    });
    watch_typed(input, start, what, cx);
}

/// As [`watch_text`], for a secret: its text never goes to the recovery file.
pub fn watch_secret<T: Typed>(input: &Entity<T>, cx: &mut App) {
    let start = input.read(cx).typed();
    watch_typed(input, start, "a secret".into(), cx);
}

fn watch_typed<T: Typed>(input: &Entity<T>, start: SharedString, what: String, cx: &mut App) {
    let names = move |t: &T, _: &App| {
        let now = t.typed();
        let new = now != start && !now.trim().is_empty();
        new.then(|| what.clone()).into_iter().collect()
    };
    add(input, cx, names, None);
}

fn add<T: 'static>(
    editor: &Entity<T>,
    cx: &mut App,
    names: impl Fn(&T, &App) -> Vec<String> + 'static,
    save: Option<Save>,
) {
    let weak = editor.downgrade();
    cx.default_global::<Sources>().0.push(Source {
        names: Box::new(move |cx| Some(names(weak.upgrade()?.read(cx), cx))),
        save,
    });
    cx.observe(editor, |_, cx| cx.defer(refresh)).detach();
    cx.observe_release(editor, |_, cx| cx.defer(refresh))
        .detach();
}

/// Everything unsaved now, each name once.
pub fn names(cx: &App) -> Vec<String> {
    let all = cx.try_global::<Sources>().into_iter().flat_map(|s| &s.0);
    let mut out: Vec<String> = all.filter_map(|s| (s.names)(cx)).flatten().collect();
    let mut seen = std::collections::HashSet::new();
    out.retain(|n| seen.insert(n.clone()));
    out
}

/// The names and files at the last change. Safe while an editor is being updated, unlike [`names`].
pub fn seen(cx: &App) -> (Vec<String>, Vec<PathBuf>) {
    let last = cx.try_global::<Unsaved>();
    last.map(|u| (u.0.clone(), u.1.clone())).unwrap_or_default()
}

pub fn refresh(cx: &mut App) {
    let mut all = std::mem::take(cx.default_global::<Sources>());
    all.0.retain(|s| (s.names)(cx).is_some());
    // Any added meanwhile come after.
    let added = std::mem::replace(cx.global_mut::<Sources>(), all);
    cx.global_mut::<Sources>().0.extend(added.0);
    let mut paths = std::mem::take(cx.default_global::<Files>());
    paths.0.retain(|p| p(cx).is_some());
    cx.set_global(paths);
    let now = Unsaved(names(cx), files(cx));
    if *cx.default_global::<Unsaved>() != now {
        cx.set_global(now);
    }
}

/// Makes closing `window` quit the app, once nothing is unsaved. The window closes in the quit,
/// so what runs before a quit still finds it open.
pub fn guard(window: &mut Window, cx: &mut App) {
    cx.set_global(MainWindow(window.window_handle()));
    window.on_window_should_close(cx, |window, cx| {
        if names(cx).is_empty() {
            cx.quit();
        } else {
            ask(Rc::new(|cx: &mut App| cx.quit()), Vec::new(), window, cx);
        }
        false
    });
}

pub fn quit(cx: &mut App) {
    leave(cx, |cx| cx.quit());
}

/// Runs `go`, which ends the app, once nothing is unsaved or I say to drop it.
pub fn leave(cx: &mut App, go: impl Fn(&mut App) + 'static) {
    let go: Rc<dyn Fn(&mut App)> = Rc::new(go);
    // Deferred, as the window may be the one running this.
    cx.defer(move |cx| {
        if names(cx).is_empty() {
            return go(cx);
        }
        // Without a window to ask in, nothing is lost by staying open.
        if let Some(w) = cx.try_global::<MainWindow>().map(|w| w.0) {
            let _ = w.update(cx, |_, window, cx| {
                window.activate_window();
                ask(go, Vec::new(), window, cx);
            });
        }
    });
}

/// Closes the question and nothing else: a form with the unsaved text may be open under it.
fn close_question(window: &mut Window, cx: &mut App) {
    if let Some(id) = cx.default_global::<Question>().0.take() {
        window.close_dialog_by_id(id, cx);
    }
}

/// `copied`: the texts Copy has put on the clipboard already.
fn ask(go: Rc<dyn Fn(&mut App)>, copied: Vec<String>, window: &mut Window, cx: &mut App) {
    let all = cx.try_global::<Sources>().into_iter().flat_map(|s| &s.0);
    let files = all
        .filter(|s| s.save.is_some())
        .map(|s| (s.names)(cx).map_or(0, |n| n.len()));
    let files: usize = files.sum();
    let can_save = files > strays(cx).len();
    let stray = uncopied(&copied, cx);
    let stray: Vec<String> = stray.iter().map(crate::recovery::shown).collect();
    let list = left(&copied, cx).join(", ");
    // Asked twice: the newer question takes the place of the older.
    close_question(window, cx);
    let id = window.open_alert_dialog(cx, move |alert, _, _| {
        let (save, drop_) = (go.clone(), go.clone());
        let mut buttons = vec![
            Answer::no("quit-cancel", "Cancel", close_question),
            Answer::new("quit-drop", "Quit without saving", 'q', move |window, cx| {
                close_question(window, cx);
                crate::recovery::drop_all(cx);
                drop_(cx);
            })
            .danger(),
        ];
        if can_save {
            let copied = copied.clone();
            let save = Answer::new("quit-save", "Save all", 's', move |window, cx| {
                close_question(window, cx);
                save_rest(save.clone(), copied.clone(), window, cx);
            });
            buttons.push(save.primary());
        }
        if !stray.is_empty() {
            let (copy, delete) = (go.clone(), go.clone());
            let (had, copied) = (copied.clone(), copied.clone());
            buttons.push(
                Answer::new("quit-stray-delete", "Delete", 'd', move |window, cx| {
                    close_question(window, cx);
                    drop_from_all(None, cx);
                    go_on(delete.clone(), copied.clone(), window, cx);
                })
                .danger(),
            );
            buttons.push(Answer::new("quit-stray-copy", "Copy", 'c', move |window, cx| {
                close_question(window, cx);
                // All of them, as the clipboard has only the last copy.
                let texts = strays(cx);
                let text = crate::recovery::as_text(&texts);
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                let mut had = had.clone();
                had.extend(texts.chunks(1).map(crate::recovery::as_text));
                go_on(copy.clone(), had, window, cx);
            }));
        }
        let gone = match stray.is_empty() {
            true => String::new(),
            false => format!(
                " Pabrica cannot save {}, because the row is closed or not known, or its folder is gone. Copy puts that text on the clipboard, and Delete drops it. Both then go on to quit.",
                stray.join(", ")
            ),
        };
        let kept = match copied.is_empty() {
            true => "",
            false => " The text you copied is dropped only when pabrica quits.",
        };
        let how = match can_save {
            _ if files > 0 && !can_save => "",
            true => "Save all writes the files, then quits. Text in a box is not a file: send or copy it first.",
            false => "Pabrica cannot save text in a box: send or copy it first.",
        };
        let alert = alert
            .title("Quit with unsaved text?")
            .description(format!("Not saved: {list}. {how}{gone}{kept}"))
            .on_close(|_, _, cx| cx.default_global::<Question>().0 = None);
        ask::answers(alert, buttons)
    });
    cx.set_global(Question(Some(id)));
}

/// Goes if nothing else is unsaved, else asks about that.
fn go_on(go: Rc<dyn Fn(&mut App)>, copied: Vec<String>, window: &mut Window, cx: &mut App) {
    if !left(&copied, cx).is_empty() {
        return ask(go, copied, window, cx);
    }
    crate::recovery::copied(copied, cx);
    go(cx);
}

#[cfg(test)]
pub fn save_all(go: Rc<dyn Fn(&mut App)>, window: &mut Window, cx: &mut App) {
    save_rest(go, Vec::new(), window, cx);
}

/// Saves every file, then goes, or asks again about what could not be saved.
fn save_rest(go: Rc<dyn Fn(&mut App)>, copied: Vec<String>, window: &mut Window, cx: &mut App) {
    let all = cx.try_global::<Sources>().into_iter().flat_map(|s| &s.0);
    let saves: Vec<_> = all
        .filter(|s| (s.names)(cx).is_some_and(|n| !n.is_empty()))
        .filter_map(|s| s.save.clone())
        .collect();
    let before = cx.default_global::<Asked>().0;
    for save in saves {
        save(window, cx);
        // It has a question of its own, such as which version to keep.
        if cx.default_global::<Asked>().0 != before {
            return;
        }
    }
    window
        .spawn(cx, async move |cx| {
            // Some editors save in the background.
            for _ in 0..30 {
                let done = cx.update(|_, cx| left(&copied, cx).is_empty());
                if done.unwrap_or(true) {
                    break;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
            }
            let _ = cx.update(|window, cx| {
                if cx.default_global::<Asked>().0 == before || left(&copied, cx).is_empty() {
                    go_on(go, copied, window, cx);
                }
            });
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui::{AppContext as _, TestAppContext, VisualTestContext};
    use gpui_component::Root;

    use super::*;

    struct Doc {
        unsaved: bool,
        fails: bool,
    }

    fn window(app: &mut TestAppContext) -> (Rc<Cell<u32>>, &mut VisualTestContext) {
        app.update(gpui_component::init);
        let (_, cx) = app.add_window_view(|window, cx| {
            let empty = cx.new(|_| gpui::Empty);
            Root::new(empty, window, cx)
        });
        cx.update(guard);
        (Rc::default(), cx)
    }

    fn quit_into(left: &Rc<Cell<u32>>, cx: &mut VisualTestContext) {
        let left = left.clone();
        cx.update(|_, cx| leave(cx, move |_| left.set(left.get() + 1)));
        cx.run_until_parked();
    }

    fn asks(cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| window.has_active_dialog(cx))
    }

    fn doc(cx: &mut VisualTestContext, unsaved: bool, fails: bool) -> Entity<Doc> {
        cx.update(|_, cx| {
            let d = cx.new(|_| Doc { unsaved, fails });
            let names = |d: &Doc, _: &App| d.unsaved.then(|| "a.http".into()).into_iter().collect();
            watch(&d, cx, names, |d, _, cx| {
                d.unsaved = d.fails;
                cx.notify();
            });
            d
        })
    }

    #[test]
    fn quitting_asks_only_while_something_is_unsaved() {
        let mut app = TestAppContext::single();
        let (left, cx) = window(&mut app);
        let d = doc(cx, false, false);
        quit_into(&left, cx);
        assert_eq!((left.get(), asks(cx)), (1, false));
        d.update(cx, |d, cx| {
            d.unsaved = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| cx.global::<Unsaved>().0.clone()),
            ["a.http"]
        );
        quit_into(&left, cx);
        assert_eq!((left.get(), asks(cx)), (1, true));
        // Ctrl+Q held a moment too long types a q.
        cx.simulate_keystrokes("q enter s");
        assert_eq!((left.get(), asks(cx)), (1, true));
        cx.simulate_keystrokes("alt-q");
        assert_eq!((left.get(), asks(cx)), (2, false));
        quit_into(&left, cx);
        assert_eq!((left.get(), asks(cx)), (2, true));
        // An editor that is gone has nothing to lose.
        cx.update(|window, cx| window.close_all_dialogs(cx));
        drop(d);
        // An update ends with letting go of what was dropped.
        cx.update(|_, _| {});
        cx.run_until_parked();
        assert!(cx.update(|_, cx| cx.global::<Unsaved>().0.is_empty()));
        quit_into(&left, cx);
        assert_eq!((left.get(), asks(cx)), (3, false));
    }

    /// The unsaved text may be in a dialog itself, such as New row.
    #[test]
    fn the_question_leaves_the_form_it_is_about_open() {
        let mut app = TestAppContext::single();
        let (left, cx) = window(&mut app);
        let form = Rc::new(Cell::new(true));
        let closed = form.clone();
        cx.update(|window, cx| {
            window.open_dialog(cx, move |d, _, _| {
                let closed = closed.clone();
                d.on_close(move |_, _, _| closed.set(false))
            })
        });
        let _d = doc(cx, true, true);
        // Asked twice, then cancelled.
        quit_into(&left, cx);
        quit_into(&left, cx);
        cx.update(close_question);
        cx.run_until_parked();
        assert!(asks(cx) && form.get(), "the form is still there");
        // Only the form is left: no second question under the first.
        cx.update(|window, cx| window.close_dialog(cx));
        assert!(!asks(cx));
    }

    #[test]
    fn save_all_works_with_a_form_open() {
        let mut app = TestAppContext::single();
        let (left, cx) = window(&mut app);
        cx.update(|window, cx| window.open_dialog(cx, |d, _, _| d));
        let _d = doc(cx, true, false);
        let go = left.clone();
        cx.update(|window, cx| save_all(Rc::new(move |_| go.set(1)), window, cx));
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(5));
        cx.run_until_parked();
        assert_eq!(left.get(), 1);
    }

    #[test]
    fn save_all_goes_only_when_everything_was_saved() {
        for fails in [false, true] {
            let mut app = TestAppContext::single();
            let (left, cx) = window(&mut app);
            let _d = doc(cx, true, fails);
            let go = left.clone();
            cx.update(|window, cx| save_all(Rc::new(move |_| go.set(1)), window, cx));
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(5));
            cx.run_until_parked();
            assert_eq!((left.get() == 1, asks(cx)), (!fails, fails));
        }
    }

    #[test]
    fn typed_text_counts_until_it_is_sent() {
        let mut app = TestAppContext::single();
        let (left, cx) = window(&mut app);
        let set = |b: &Entity<TextareaState>, t: &'static str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| b.update(cx, |b, cx| b.set_value(t, window, cx)));
        };
        let b = cx.update(|window, cx| {
            let b = cx.new(|cx| TextareaState::new(window, cx).default_value("as saved"));
            watch_text(&b, "a reply", cx);
            b
        });
        assert!(cx.update(|_, cx| names(cx)).is_empty(), "nothing typed yet");
        set(&b, "half a thought", cx);
        assert_eq!(cx.update(|_, cx| names(cx)), ["a reply"]);
        // Saving files cannot send it, so pabrica stays open and asks again.
        let go = left.clone();
        cx.update(|window, cx| save_all(Rc::new(move |_| go.set(1)), window, cx));
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(5));
        cx.run_until_parked();
        assert_eq!((left.get(), asks(cx)), (0, true));
        set(&b, " ", cx);
        assert!(cx.update(|_, cx| names(cx)).is_empty());
    }
}
