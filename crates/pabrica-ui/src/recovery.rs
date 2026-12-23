//! Windows does not wait for an answer as it logs off or shuts down. What is unsaved then goes to
//! one file, encrypted for this Windows user, and the next start offers it back.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{App, ClipboardItem, Context, Entity, Global, Window};
use gpui_component::WindowExt as _;
use gpui_component::notification::Notification;

use crate::ask::{self, Answer};

/// The `kind` of text typed in a box, which no editor takes back.
pub const BOX: &str = "box";

/// One unsaved text.
#[derive(Clone, Debug, PartialEq)]
pub struct Lost {
    /// Which editor takes it back.
    pub kind: String,
    /// The file or todo it belongs to, or what the box is for.
    pub name: String,
    pub text: String,
    /// The text on disk it started from, so a save still notices another change.
    pub base: Option<String>,
}

type Texts = Box<dyn Fn(&App) -> Vec<Lost>>;
type PutBack = Rc<dyn Fn(Lost, &mut Window, &mut App) -> bool>;

/// The version of the file. The first one was a bare list with no version.
const VERSION: u32 = 1;

type Row<'a> = (&'a str, &'a str, &'a str, Option<&'a str>);
type OwnedRow = (String, String, String, Option<String>);

#[derive(Default)]
struct Recovery {
    /// In this PC's cache folder: never in the data folder, a backup or an export.
    file: PathBuf,
    texts: Vec<Texts>,
    put_back: Vec<(&'static str, PutBack)>,
    /// From the last run, not answered yet.
    waiting: Vec<Lost>,
    /// I picked "Quit without saving".
    dropped: bool,
    /// Texts I copied, as [`as_text`] has them. They go with the app.
    copied: Vec<String>,
}
impl Global for Recovery {}

/// `texts` gives what is unsaved in `editor`, for as long as it lives. Never give it a secret's box.
pub fn keep<T: 'static>(
    editor: &Entity<T>,
    cx: &mut App,
    texts: impl Fn(&T, &App) -> Vec<Lost> + 'static,
) {
    let weak = editor.downgrade();
    let texts = move |cx: &App| {
        let t = weak.upgrade();
        t.map(|t| texts(t.read(cx), cx)).unwrap_or_default()
    };
    let all = &mut cx.default_global::<Recovery>().texts;
    all.push(Box::new(texts));
}

/// `editor` takes back texts of `kind`, as unsaved edits. It says false when it does not, for
/// one because it has newer text; the text is then kept in the file until I copy it.
pub fn put_back<T: 'static>(
    kind: &'static str,
    editor: &Entity<T>,
    cx: &mut App,
    take: impl Fn(&mut T, Lost, &mut Window, &mut Context<T>) -> bool + 'static,
) {
    let weak = editor.downgrade();
    let take = move |lost: Lost, window: &mut Window, cx: &mut App| {
        let taken = weak.update(cx, |t, cx| take(t, lost, window, cx));
        taken.unwrap_or(false)
    };
    let all = &mut cx.default_global::<Recovery>().put_back;
    all.push((kind, Rc::new(take)));
}

/// I said to lose it.
pub fn drop_all(cx: &mut App) {
    cx.default_global::<Recovery>().dropped = true;
}

/// I copied these texts, so the file does not need them.
pub fn copied(texts: Vec<String>, cx: &mut App) {
    cx.default_global::<Recovery>().copied = texts;
}

/// The app did not end after all, so that answer no longer counts.
pub fn keep_again(cx: &mut App) {
    let r = cx.default_global::<Recovery>();
    r.dropped = false;
    r.copied.clear();
}

/// Writes what is unsaved as the app ends, and offers what the last run left in `file`.
pub fn start(file: PathBuf, window: &mut Window, cx: &mut App) {
    let found = read(&file);
    cx.default_global::<Recovery>().file = file;
    cx.on_app_quit(|cx| {
        write(cx);
        async {}
    })
    .detach();
    match found {
        Ok(lost) if lost.is_empty() => {}
        Ok(lost) => {
            cx.default_global::<Recovery>().waiting = lost;
            cx.defer(crate::unsaved::refresh);
            window.defer(cx, offer);
        }
        Err(e) => window.defer(cx, move |window, cx| {
            let text = format!("Unsaved text from the last run could not be read: {e}.");
            window.push_notification(Notification::warning(text).autohide(false), cx);
        }),
    }
}

impl Recovery {
    fn unsaved(&self, cx: &App) -> Vec<Lost> {
        let mut new: Vec<Lost> = self.texts.iter().flat_map(|t| t(cx)).collect();
        new.retain(|l| !self.copied.contains(&as_text(std::slice::from_ref(l))));
        new
    }
}

/// How many texts the file would get if the app quit now.
#[cfg(test)]
pub fn at_quit(cx: &mut gpui::VisualTestContext) -> usize {
    cx.update(|_, cx| cx.global::<Recovery>().unsaved(cx).len())
}

fn write(cx: &mut App) {
    let Some(r) = cx.try_global::<Recovery>().filter(|r| !r.dropped) else {
        return;
    };
    let new = r.unsaved(cx);
    if new.is_empty() {
        return;
    }
    // An offer with no answer yet is kept, after the newer text: the first one goes to the editor.
    let all = new
        .iter()
        .chain(r.waiting.iter().filter(|w| !new.contains(w)));
    if let Err(e) = store(&r.file, all) {
        eprintln!("unsaved text was not kept: {e}");
    }
}

fn store<'a>(file: &Path, texts: impl Iterator<Item = &'a Lost>) -> std::io::Result<()> {
    let rows: Vec<Row> = texts
        .map(|l| (&*l.kind, &*l.name, &*l.text, l.base.as_deref()))
        .collect();
    let bytes = seal(&serde_json::to_vec(&(VERSION, rows))?)?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, file)
}

fn read(file: &Path) -> std::io::Result<Vec<Lost>> {
    let bytes = match std::fs::read(file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let rows = match open(&bytes).and_then(|b| rows(&b)) {
        Ok(rows) => rows,
        Err(e) => {
            // Out of the way, so the next start does not warn again.
            let bad = file.with_extension("bad");
            std::fs::rename(file, &bad)?;
            let why = format!("{e}. The file is kept as {}", bad.display());
            return Err(std::io::Error::other(why));
        }
    };
    let lost = rows.into_iter().map(|(kind, name, text, base)| Lost {
        kind,
        name,
        text,
        base,
    });
    Ok(lost.collect())
}

fn rows(bytes: &[u8]) -> std::io::Result<Vec<OwnedRow>> {
    if let Ok((version, rows)) = serde_json::from_slice::<(u32, Vec<OwnedRow>)>(bytes) {
        return match version {
            VERSION => Ok(rows),
            _ => Err(std::io::Error::other("a newer pabrica wrote it")),
        };
    }
    Ok(serde_json::from_slice(bytes)?)
}

pub(crate) fn shown(l: &Lost) -> String {
    use crate::detail::files;
    match l.kind.as_str() {
        files::ROW_KIND => files::shown_lost(&l.name).unwrap_or_default(),
        // Its name is an id, and its text starts with its title.
        "todo" => format!("the todo \"{}\"", l.text.lines().next().unwrap_or_default()),
        _ => l.name.clone(),
    }
}

/// For the clipboard: each text under its name.
pub(crate) fn as_text(texts: &[Lost]) -> String {
    let texts = texts.iter().map(|l| format!("{}:\n{}", shown(l), l.text));
    texts.collect::<Vec<_>>().join("\n\n")
}

/// Names only: a REST file can have a secret in it.
fn offer(window: &mut Window, cx: &mut App) {
    let r = cx.default_global::<Recovery>();
    let mut names: Vec<String> = r.waiting.iter().map(shown).collect();
    names.dedup();
    let list = names.join(", ");
    window.open_alert_dialog(cx, move |alert, _, _| {
        let alert = alert
            .title("Restore unsaved text?")
            .description(format!(
                "Pabrica closed with this unsaved: {list}. Restore puts files and todos back as unsaved edits, and then offers to copy the rest. Later asks again at the next start."
            ))
;
        ask::answers(
            alert,
            vec![
                Answer::no("recover-later", "Later", |window, cx| window.close_dialog(cx)),
                Answer::new("recover-delete", "Delete", 'd', |window, cx| {
                    window.close_dialog(cx);
                    answered(cx);
                })
                .danger(),
                Answer::new("recover-restore", "Restore", 'r', |window, cx| {
                    window.close_dialog(cx);
                    restore(window, cx);
                })
                .primary(),
            ],
        )
    });
}

/// The files on disk whose text from the last run has no answer yet.
pub(crate) fn waiting_files(cx: &App) -> Vec<PathBuf> {
    let waiting = cx.try_global::<Recovery>().into_iter();
    let waiting = waiting.flat_map(|r| &r.waiting);
    waiting.filter_map(crate::detail::files::path_of).collect()
}

/// Ends the offer: I have the texts or do not want them, so the file goes.
fn answered(cx: &mut App) -> Vec<Lost> {
    cx.defer(crate::unsaved::refresh);
    let r = cx.default_global::<Recovery>();
    let _ = std::fs::remove_file(&r.file);
    std::mem::take(&mut r.waiting)
}

fn restore(window: &mut Window, cx: &mut App) {
    let mut left = std::mem::take(&mut cx.default_global::<Recovery>().waiting);
    left.retain(|lost| {
        let all = &cx.default_global::<Recovery>().put_back;
        let take = all.iter().find(|(kind, _)| *kind == lost.kind);
        let take = take.map(|(_, take)| take.clone());
        !take.is_some_and(|take| take(lost.clone(), window, cx))
    });
    if left.is_empty() {
        answered(cx);
        return;
    }
    cx.defer(crate::unsaved::refresh);
    let r = cx.default_global::<Recovery>();
    r.waiting = left;
    // If this fails, the file still has all of it.
    if let Err(e) = store(&r.file, r.waiting.iter()) {
        eprintln!("the recovery file was not updated: {e}");
    }
    offer_copy(window, cx);
}

/// For text no editor takes back. It can hold a secret, so only my own key copies it.
fn offer_copy(window: &mut Window, cx: &mut App) {
    let mut names: Vec<String> = cx
        .default_global::<Recovery>()
        .waiting
        .iter()
        .map(shown)
        .collect();
    names.dedup();
    let list = names.join(", ");
    window.open_alert_dialog(cx, move |alert, _, _| {
        let alert = alert.title("Copy the rest?").description(format!(
            "Not put back, because it was typed in a box, is gone, or has newer text: {list}. Copy puts the text on the clipboard and deletes the recovery file. Later keeps it and asks again at the next start."
        ));
        ask::answers(
            alert,
            vec![
                Answer::no("recover-copy-later", "Later", |window, cx| window.close_dialog(cx)),
                Answer::new("recover-copy", "Copy", 'c', |window, cx| {
                    window.close_dialog(cx);
                    let texts = answered(cx);
                    cx.write_to_clipboard(ClipboardItem::new_string(as_text(&texts)));
                })
                .primary(),
            ],
        )
    });
}

#[cfg(windows)]
use dpapi::{open, seal};

/// Without the user's own encryption nothing is written.
#[cfg(not(windows))]
fn seal(_: &[u8]) -> std::io::Result<Vec<u8>> {
    Err(std::io::ErrorKind::Unsupported.into())
}
#[cfg(not(windows))]
fn open(_: &[u8]) -> std::io::Result<Vec<u8>> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Windows' own encryption for the logged-on user.
#[cfg(windows)]
mod dpapi {
    use std::ffi::c_void;
    use std::io;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::LocalFree;

    #[repr(C)]
    struct Blob {
        len: u32,
        data: *mut u8,
    }

    /// `CRYPTPROTECT_UI_FORBIDDEN`: fail, never ask.
    const NO_UI: u32 = 1;

    // Declared here: the feature that has them would rebuild windows-sys for every crate.
    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            input: *const Blob,
            description: *const u16,
            entropy: *const Blob,
            reserved: *const c_void,
            prompt: *const c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
        fn CryptUnprotectData(
            input: *const Blob,
            description: *mut *mut u16,
            entropy: *const Blob,
            reserved: *const c_void,
            prompt: *const c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
    }

    pub fn seal(bytes: &[u8]) -> io::Result<Vec<u8>> {
        call(bytes, |i, o| unsafe {
            CryptProtectData(i, null(), null(), null(), null(), NO_UI, o)
        })
    }

    pub fn open(bytes: &[u8]) -> io::Result<Vec<u8>> {
        call(bytes, |i, o| unsafe {
            CryptUnprotectData(i, null_mut(), null(), null(), null(), NO_UI, o)
        })
    }

    fn call(bytes: &[u8], f: impl Fn(*const Blob, *mut Blob) -> i32) -> io::Result<Vec<u8>> {
        let input = Blob {
            len: u32::try_from(bytes.len()).map_err(io::Error::other)?,
            // Windows only reads it.
            data: bytes.as_ptr().cast_mut(),
        };
        let mut out = Blob {
            len: 0,
            data: null_mut(),
        };
        if f(&input, &mut out) == 0 {
            return Err(io::Error::last_os_error());
        }
        let copy = unsafe { std::slice::from_raw_parts(out.data, out.len as usize) }.to_vec();
        unsafe { LocalFree(out.data.cast()) };
        Ok(copy)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use gpui::{AppContext as _, TestAppContext, VisualTestContext};
    use gpui_component::Root;
    use gpui_component::input::InputState;

    use super::*;

    #[derive(Default)]
    struct Doc {
        text: Option<&'static str>,
        back: Vec<Lost>,
    }

    fn lost(text: &str) -> Lost {
        Lost {
            kind: "doc".into(),
            name: "a.http".into(),
            text: text.into(),
            base: Some("old".into()),
        }
    }

    /// A run of the app with one editor on `file`.
    fn run<'a>(
        app: &'a mut TestAppContext,
        file: &Path,
    ) -> (Entity<Doc>, &'a mut VisualTestContext) {
        app.update(gpui_component::init);
        let (_, cx) = app.add_window_view(|window, cx| {
            let empty = cx.new(|_| gpui::Empty);
            Root::new(empty, window, cx)
        });
        let doc = cx.update(|window, cx| {
            let d = cx.new(|_| Doc::default());
            keep(&d, cx, |d, _| d.text.map(lost).into_iter().collect());
            put_back("doc", &d, cx, |d, lost, _, _| {
                // As the editors do: the first text of a file wins.
                let free = d.back.is_empty();
                if free {
                    d.back.push(lost);
                }
                free
            });
            start(file.to_path_buf(), window, cx);
            d
        });
        cx.run_until_parked();
        (doc, cx)
    }

    /// One run that Windows ends with `text` unsaved.
    fn ended_with(text: &'static str, file: &Path) {
        let mut app = TestAppContext::single();
        let (doc, cx) = run(&mut app, file);
        doc.update(cx, |d, _| d.text = Some(text));
        // Not on `cx`: quit frees it.
        app.quit();
    }

    fn asks(cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| window.has_active_dialog(cx))
    }

    fn press(key: &str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
    }

    #[test]
    fn unsaved_text_comes_back_encrypted_and_the_file_goes() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("cache/unsaved.bin");
        ended_with("password=hunter2", &file);
        let raw = std::fs::read(&file).unwrap();
        assert!(!raw.windows(7).any(|w| w == b"hunter2"));

        let mut app = TestAppContext::single();
        let (doc, cx) = run(&mut app, &file);
        assert!(asks(cx));
        press("alt-r", cx);
        let back = doc.read_with(cx, |d, _| d.back.clone());
        assert_eq!(back, [lost("password=hunter2")]);
        assert!(!file.exists() && !asks(cx));
    }

    #[test]
    fn delete_drops_it_and_later_keeps_it_with_what_comes_after() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("unsaved.bin");
        ended_with("one", &file);
        {
            let mut app = TestAppContext::single();
            let (doc, cx) = run(&mut app, &file);
            press("escape", cx);
            assert!(!asks(cx) && file.exists());
            doc.update(cx, |d, _| d.text = Some("two"));
            cx.update(|_, cx| write(cx));
        }
        assert_eq!(read(&file).unwrap(), [lost("two"), lost("one")]);
        {
            // The newer text goes to the editor, and the older one waits for me to copy it.
            let copy = d.path().join("copy.bin");
            std::fs::copy(&file, &copy).unwrap();
            let mut app = TestAppContext::single();
            let (doc, cx) = run(&mut app, &copy);
            press("alt-r", cx);
            assert_eq!(doc.read_with(cx, |d, _| d.back.clone()), [lost("two")]);
            assert!(asks(cx) && cx.read_from_clipboard().is_none());
            assert_eq!(read(&copy).unwrap(), [lost("one")]);
            press("alt-c", cx);
            let text = cx.read_from_clipboard().and_then(|c| c.text());
            assert_eq!(text.as_deref(), Some("a.http:\none"));
            assert!(!copy.exists() && !asks(cx));
        }
        let mut app = TestAppContext::single();
        let (doc, cx) = run(&mut app, &file);
        press("alt-d", cx);
        assert!(!file.exists() && doc.read_with(cx, |d, _| d.back.is_empty()));
    }

    #[test]
    fn a_damaged_file_warns_once_and_is_set_aside() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("unsaved.bin");
        std::fs::write(&file, "not encrypted").unwrap();
        let mut app = TestAppContext::single();
        let (_, cx) = run(&mut app, &file);
        assert!(!asks(cx) && !file.exists());
        let bad = std::fs::read(file.with_extension("bad")).unwrap();
        assert_eq!(bad, b"not encrypted");
    }

    /// Tonight's first version wrote a bare list.
    #[test]
    fn a_file_without_a_version_is_still_read() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("unsaved.bin");
        let old = r#"[["doc","a.http","mine","old"],["box","a reply","hi",null]]"#;
        std::fs::write(&file, seal(old.as_bytes()).unwrap()).unwrap();
        let back = read(&file).unwrap();
        assert_eq!(back[0], lost("mine"));
        assert_eq!((back[1].kind.as_str(), &back[1].base), (BOX, &None));
    }

    #[test]
    fn quit_without_saving_and_a_secrets_box_write_nothing() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("unsaved.bin");
        let mut app = TestAppContext::single();
        let (doc, cx) = run(&mut app, &file);
        let boxed = cx.update(|window, cx| {
            let b = cx.new(|cx| InputState::new(window, cx));
            crate::unsaved::watch_secret(&b, cx);
            b.update(cx, |b, cx| b.set_value("hunter2", window, cx));
            b
        });
        cx.update(|_, cx| write(cx));
        assert!(!file.exists());
        // Any other box is kept.
        cx.update(|_, cx| {
            crate::unsaved::watch_text(&boxed, "a reply", cx);
        });
        cx.update(|window, cx| boxed.update(cx, |b, cx| b.set_value("my reply", window, cx)));
        cx.update(|_, cx| write(cx));
        let kept = read(&file).unwrap();
        assert_eq!(
            (kept[0].kind.as_str(), kept[0].text.as_str()),
            (BOX, "my reply")
        );
        assert_eq!(kept.len(), 1);
        std::fs::remove_file(&file).unwrap();
        doc.update(cx, |d, _| d.text = Some("x"));
        cx.update(|_, cx| {
            drop_all(cx);
            write(cx);
        });
        assert!(!file.exists());
        // The restart failed, so I am still typing.
        cx.update(|_, cx| {
            keep_again(cx);
            write(cx);
        });
        assert!(file.exists());
    }

    #[test]
    fn text_from_a_box_is_kept_until_i_copy_it() {
        let mut app = TestAppContext::single();
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("unsaved.bin");
        let (doc, cx) = run(&mut app, &file);
        cx.update(|window, cx| {
            let mut l = lost("my reply");
            (l.kind, l.name) = (BOX.into(), "a reply".into());
            cx.default_global::<Recovery>().waiting = vec![l];
            restore(window, cx);
        });
        // Not now: it is still there, also after another logoff.
        press("escape", cx);
        assert!(!asks(cx) && cx.read_from_clipboard().is_none());
        doc.update(cx, |d, _| d.text = Some("newer"));
        cx.update(|_, cx| write(cx));
        assert_eq!(read(&file).unwrap().len(), 2);
        cx.update(restore);
        press("alt-c", cx);
        assert!(!file.exists());
        let text = cx.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(text.as_deref(), Some("a reply:\nmy reply"));
    }
}
