//! Keeps the page in step with its files when something else changes them: an editor, git, OneDrive.

use std::path::Path;

use gpui::{Context, Window};
use gpui_component::WindowExt as _;

use super::*;
use crate::ask::{self, Answer};
use crate::detail::files::vim::Mode;
use crate::recovery::Lost;

/// The `kind` of its texts in the recovery file.
pub(super) const KIND: &str = "rest";

/// Unsaved text of a file that is not open.
pub(super) struct Draft {
    pub text: String,
    /// The text on disk it started from, as in [`Open::saved`].
    pub saved: Option<String>,
    pub replaced: Vec<String>,
    pub undone: bool,
}

/// Windows takes names that differ only in case for one file.
pub(super) fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The file's text; `None` when there is no such file.
pub(super) fn read(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

const GOES: &str = match cfg!(windows) {
    true => "The file goes to the Recycle Bin.",
    false => "The file is deleted for good.",
};

/// Deletes a file; on Windows it goes to the Recycle Bin, so it can be put back.
fn to_bin(path: &Path) -> std::io::Result<()> {
    // Tests would fill the bin of whoever runs them.
    #[cfg(all(windows, not(test)))]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::{
            FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
            FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
        };
        // Two zeros end the list of files.
        let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
        // SAFETY: `from` outlives the call, and an all-zero struct is valid.
        let (code, aborted) = unsafe {
            let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
            op.wFunc = FO_DELETE;
            op.pFrom = from.as_ptr();
            op.fFlags = (FOF_ALLOWUNDO
                | FOF_NOCONFIRMATION
                | FOF_NOERRORUI
                | FOF_SILENT
                | FOF_WANTNUKEWARNING) as u16;
            (SHFileOperationW(&mut op), op.fAnyOperationsAborted != 0)
        };
        match (code, aborted) {
            (0, false) => Ok(()),
            (0, true) => Err(std::io::Error::other("it was cancelled")),
            (code, _) => Err(std::io::Error::other(format!("Windows error {code:#x}"))),
        }
    }
    #[cfg(not(all(windows, not(test))))]
    std::fs::remove_file(path)
}

/// Whether the file surely has no other name (hard link), which would keep the old text.
pub(crate) fn only_name(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).is_ok_and(|m| m.nlink() == 1)
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        std::fs::File::open(path).is_ok_and(|f| {
            // SAFETY: the handle is open while `f` lives, and an all-zero struct is valid.
            unsafe {
                let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
                GetFileInformationByHandle(f.as_raw_handle(), &mut info) != 0
                    && info.nNumberOfLinks == 1
            }
        })
    }
}

impl RestPage {
    /// Reads the folder again whenever a file in it changes.
    pub(super) fn watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (tx, rx) = flume::unbounded();
        let ours = |p: &Path| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            name.ends_with(EXT) || name == ENV_FILE
        };
        // No folder yet: the next reload tries again.
        let Ok(w) = pabrica_config::DirWatcher::new(&self.dir, ours, move |_| {
            let _ = tx.send(());
        }) else {
            return;
        };
        self.watcher = Some(w);
        cx.spawn_in(window, async move |this, cx| {
            while rx.recv_async().await.is_ok() {
                if this
                    .update_in(cx, |p, window, cx| p.reload(window, cx))
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();
    }

    fn folder_made(&self) -> Option<std::time::SystemTime> {
        let m = std::fs::metadata(&self.dir).ok().filter(|m| m.is_dir())?;
        // Some disks do not keep it; then only a folder that is missing is noticed.
        Some(m.created().unwrap_or(std::time::UNIX_EPOCH))
    }

    /// Starts watching, and again when the folder went and came back.
    pub(super) fn keep_watching(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let made = self.folder_made();
        if made != self.watched {
            self.watcher = None;
        }
        if made.is_some() && self.watcher.is_none() {
            self.watch(window, cx);
            self.watched = self.watcher.as_ref().and(made);
        }
        if self._watching.is_none() {
            self._watching = Some(cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(5))
                        .await;
                    let look = this.update_in(cx, |p, window, cx| {
                        if p.watched != p.folder_made() {
                            p.keep_watching(window, cx);
                            p.reload(window, cx);
                        }
                    });
                    if look.is_err() {
                        return;
                    }
                }
            }));
        }
    }

    /// Notes when undo brings back a text from before a reload. Called on every change.
    pub(super) fn note_undone(&mut self, cx: &App) {
        if let Some(o) = &mut self.open {
            let now = o.editor.read(cx).value();
            if o.replaced.iter().any(|t| t == now.as_ref()) {
                o.undone = true;
            } else if o.saved.as_deref() == Some(now.as_ref()) {
                o.undone = false;
            }
        }
    }

    pub(super) fn has_unsaved(&self, name: &str, cx: &App) -> bool {
        let open = self.open.as_ref().filter(|_| self.dirty(cx));
        let mut all = open.map(|o| &o.name).into_iter().chain(self.drafts.keys());
        all.any(|n| same_name(n, name))
    }

    /// The files with unsaved edits, open or not.
    pub(super) fn unsaved(&self, cx: &gpui::App) -> Vec<String> {
        let open = self.open.as_ref().filter(|_| self.dirty(cx));
        let all = open.map(|o| &o.name).into_iter().chain(self.drafts.keys());
        let mut all: Vec<String> = all.map(|n| format!("{n} (REST)")).collect();
        all.sort();
        all
    }

    /// The unsaved edits, for the recovery file.
    pub(super) fn lost(&self, cx: &App) -> Vec<Lost> {
        // Without a base the save asks, as it does for a text that undo brought back.
        let lost = |name: &str, text: String, saved: &Option<String>, undone: bool| Lost {
            kind: KIND.into(),
            name: name.into(),
            text,
            base: saved.clone().filter(|_| !undone),
        };
        let open = self.open.as_ref().filter(|_| self.dirty(cx));
        let open = open.map(|o| {
            lost(
                &o.name,
                o.editor.read(cx).value().to_string(),
                &o.saved,
                o.undone,
            )
        });
        let drafts = self.drafts.iter();
        let drafts = drafts.map(|(n, d)| lost(n, d.text.clone(), &d.saved, d.undone));
        open.into_iter().chain(drafts).collect()
    }

    /// Opens the file with the edits a past run left unsaved. Next to newer edits here, they come
    /// back as a new unsaved file: the text can hold a secret, so it goes nowhere else.
    pub(super) fn take_back(
        &mut self,
        lost: Lost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.has_unsaved(&lost.name, cx) {
            let draft = Draft {
                text: lost.text,
                saved: None,
                replaced: Vec::new(),
                undone: false,
            };
            self.drafts
                .insert(self.recovered_name(&lost.name, cx), draft);
            self.files = self.all_files(cx);
            cx.notify();
            return true;
        }
        if self.open_name() == Some(&lost.name) {
            self.open = None;
        }
        let draft = Draft {
            text: lost.text,
            saved: lost.base,
            replaced: Vec::new(),
            undone: false,
        };
        self.drafts.insert(lost.name.clone(), draft);
        self.open_file(&lost.name, window, cx);
        true
    }

    /// Whether `name` is only unsaved text here: never saved, or its file was deleted.
    pub(super) fn only_here(&self, name: &str, cx: &App) -> bool {
        // A disk that cannot be read is no proof that the file is gone.
        self.unsaved_here(name, cx) && matches!(self.dir.join(name).try_exists(), Ok(false))
    }

    fn unsaved_here(&self, name: &str, cx: &App) -> bool {
        match self.open.as_ref().filter(|o| o.name == name) {
            Some(_) => self.dirty(cx),
            None => self.drafts.contains_key(name),
        }
    }

    /// Asks before deleting the file, or before dropping text with no file on disk: this is the
    /// only copy of it.
    pub(super) fn ask_delete(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.only_here(name, cx) {
            if name == ENV_FILE {
                self.note = Some("The environments file is not deleted here.".into());
                return cx.notify();
            }
            return self.ask_delete_file(name, window, cx);
        }
        let (this, name) = (cx.entity().downgrade(), name.to_owned());
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, name) = (this.clone(), name.clone());
            let alert = alert
                .title(format!("Discard the text of {name}?"))
                .description(
                    "There is no such file on disk, so this is the only copy of its text.",
                );
            ask::one_act(alert, "Discard", 'd', "Keep", move |window, cx| {
                let _ = this.update(cx, |p, cx| p.discard(&name, window, cx));
            })
        });
    }

    fn ask_delete_file(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let lost = match self.unsaved_here(name, cx) {
            true => " Its unsaved text is lost.",
            false => "",
        };
        let text = format!("{GOES}{lost}");
        let (this, name) = (cx.entity().downgrade(), name.to_owned());
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, name) = (this.clone(), name.clone());
            let alert = alert
                .title(format!("Delete {name}?"))
                .description(text.clone());
            ask::one_act(alert, "Delete", 'd', "Keep", move |window, cx| {
                let _ = this.update(cx, |p, cx| p.delete_file(&name, window, cx));
            })
        });
    }

    fn delete_file(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = to_bin(&self.dir.join(name)) {
            self.note = Some(format!("Could not delete {name}: {e}"));
            return cx.notify();
        }
        if let Some(dir) = &self.history_dir {
            forget_history(dir, name);
        }
        self.drop_file(name, window, cx);
        self.note = Some(format!("Deleted {name}"));
    }

    fn discard(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        // It may have been saved since the question opened.
        if !self.only_here(name, cx) {
            return;
        }
        self.drop_file(name, window, cx);
        self.note = Some(format!("Discarded {name}"));
    }

    /// Closes `name`, which is gone, and opens another file.
    fn drop_file(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.drafts.remove(name);
        self.renaming.take_if(|r| r.from == name);
        let was_open = self.open.take_if(|o| o.name == name).is_some();
        self.reload(window, cx);
        // The closing question gives the keys back to an editor that is gone.
        if was_open && !self.in_list {
            match self.open {
                Some(_) => self.focus_editor(window, cx),
                None => window.focus(&self.list_focus, cx),
            }
        }
    }

    /// `a (recovered).http` for `a.http`, or the first such name that is free.
    fn recovered_name(&self, name: &str, cx: &App) -> String {
        let stem = Path::new(name).file_stem().unwrap_or_default();
        let stem = stem.to_string_lossy();
        let mut new = format!("{stem} (recovered){EXT}");
        let mut n = 2;
        while self.has_unsaved(&new, cx) || self.dir.join(&new).exists() {
            new = format!("{stem} (recovered {n}){EXT}");
            n += 1;
        }
        new
    }

    /// Saves every file with unsaved edits, and stops at one that cannot be saved or needs an
    /// answer. After a lock that ends in time it goes on.
    pub(super) fn save_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        loop {
            if self.dirty(cx) {
                self.save(window, cx);
                if self.dirty(cx) {
                    self.saving_all = true;
                    return;
                }
            }
            let Some(next) = self.drafts.keys().next().cloned() else {
                return;
            };
            self.open_file(&next, window, cx);
            if self.open_name() != Some(&next) {
                return;
            }
        }
    }

    /// The files on disk, and those that only live on as unsaved text here.
    pub(super) fn all_files(&self, cx: &App) -> Vec<String> {
        let mut all = list_files(&self.dir);
        let open = self.open.as_ref().filter(|_| self.dirty(cx));
        let ours = open.map(|o| &o.name).into_iter().chain(self.drafts.keys());
        for name in ours.filter(|n| *n != ENV_FILE) {
            if !all.contains(name) {
                all.push(name.clone());
            }
        }
        all.sort_by_key(|n| n.to_lowercase());
        all
    }

    /// Takes over what changed in the open file on disk, unless that would drop unsaved edits.
    /// Returns what to tell the user.
    pub(super) fn follow_disk(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let mine = self.text(cx)?;
        let dirty = self.dirty(cx);
        let o = self.open.as_mut()?;
        let name = o.name.clone();
        let disk = match read(&self.dir.join(&name)) {
            Ok(d) => d,
            Err(e) => return Some(e),
        };
        if disk == o.saved {
            return None;
        }
        if disk.as_ref() == Some(&mine) {
            o.saved = disk;
            return None;
        }
        let key = crate::keymap::display_keys(SAVE_KEYS);
        // The untouched example for a missing environments file is nobody's edit.
        let sample = o.saved.is_none() && mine == NEW_ENV;
        match disk {
            Some(_) if dirty && !sample => Some(format!(
                "{name} changed on disk. Your unsaved edits are still here, and {key} asks which to keep."
            )),
            Some(t) => {
                self.load(t, window, cx);
                Some(format!("{name} changed on disk, so it was read again."))
            }
            None if dirty => Some(format!(
                "{name} was deleted on disk. Your unsaved edits are still here."
            )),
            None => {
                if name == ENV_FILE {
                    o.saved = None;
                }
                Some(format!("{name} was deleted on disk."))
            }
        }
    }

    /// Shows `text` as the open file's text on disk. The cursor and the keys stay where they are.
    fn load(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(o) = &mut self.open else {
            return;
        };
        let keys = window.focused(cx);
        let editor = o.editor.clone();
        let (old, cursor, at) = {
            let e = editor.read(cx);
            (e.value().to_string(), e.cursor(), e.cursor_position())
        };
        if let Some(v) = &mut self.vim {
            // A selection is of the old text.
            if !matches!(v.mode, Mode::Normal | Mode::Insert) {
                v.change_text();
            }
            v.snapshot(&old, cursor);
        }
        o.saved = Some(text.clone());
        o.replaced.retain(|t| *t != text);
        o.replaced.push(old);
        o.undone = false;
        o.endings.hold(cx);
        editor.update(cx, |e, cx| {
            e.replace_all(text, window, cx);
            e.set_cursor_position(at, window, cx);
        });
        match keys {
            Some(k) => window.focus(&k, cx),
            None => window.blur(cx),
        }
        self.parse(cx);
    }

    /// The file on disk is not the one these edits started from: nothing is written until I choose.
    pub(super) fn ask_which(
        &mut self,
        disk: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self.open_name().map(str::to_owned) else {
            return;
        };
        crate::unsaved::save_asked(cx);
        let gone = disk.is_none();
        self.note = Some(match gone {
            true => format!("{name} was deleted on disk, so nothing was saved yet."),
            false => format!("{name} changed on disk, so nothing was saved yet."),
        });
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (theirs, mine) = (this.clone(), this.clone());
            let (file, name_, disk) = (name.clone(), name.clone(), disk.clone());
            let mut buttons = vec![Answer::cancel("rest-disk-cancel")];
            if !gone {
                buttons.push(Answer::new(
                    "rest-disk-theirs",
                    "Use the file on disk",
                    'd',
                    move |window, cx| {
                        window.close_dialog(cx);
                        let _ = theirs.update(cx, |p, cx| p.keep_theirs(&file, window, cx));
                    },
                ));
            }
            let (label, key) = match gone {
                true => ("Save it again", 's'),
                false => ("Overwrite with mine", 'o'),
            };
            buttons.push(
                Answer::new("rest-disk-mine", label, key, move |window, cx| {
                    window.close_dialog(cx);
                    let _ = mine.update(cx, |p, cx| p.save_over(&name_, disk.clone(), window, cx));
                })
                .danger(),
            );
            let (title, why) = match gone {
                true => (
                    format!("{name} was deleted on disk"),
                    "Save your text as a new file, or cancel and keep it unsaved.",
                ),
                false => (
                    format!("{name} changed on disk"),
                    "Something else changed it after you opened it. Using the file on disk drops your unsaved edits; overwriting drops the other change.",
                ),
            };
            ask::answers(alert.title(title).description(why), buttons)
        });
        cx.notify();
    }

    pub(super) fn keep_theirs(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_name() != Some(name) {
            return;
        }
        match read(&self.dir.join(name)) {
            Ok(Some(t)) => {
                self.load(t, window, cx);
                self.note = Some(format!("{name} is as on disk now."));
                self.reload(window, cx);
            }
            Ok(None) => self.note = Some(format!("{name} was deleted on disk.")),
            Err(e) => self.note = Some(e),
        }
        cx.notify();
    }

    /// Saves over `disk`, the text I was asked about. Another change since then asks again.
    pub(super) fn save_over(
        &mut self,
        name: &str,
        disk: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(o) = self.open.as_mut().filter(|o| o.name == name) {
            o.saved = disk;
            let mine = o.editor.read(cx).value();
            o.replaced.retain(|t| t != mine.as_ref());
            o.undone = false;
            self.save(window, cx);
        }
    }
}
