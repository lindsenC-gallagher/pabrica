//! Keeps the open file in step with the disk, where agents, git and other editors change it too.
//! The rules are the REST page's (`rest/disk.rs`), on bytes and off the UI thread.

use std::collections::{BTreeMap, HashSet};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::sync::atomic::{AtomicU64, Ordering};

use gpui_component::Disableable as _;
use gpui_component::button::{Button, ButtonVariants as _};

use super::*;
use crate::ask::{self, Answer};

/// What leaves the open file: another one, or closing its tab.
#[derive(Clone)]
pub(super) enum Then {
    Open(PathBuf, Option<At>),
    Close,
}

/// What to do once a save is through.
pub(super) type Next = Option<Then>;

/// The open file as last read or written here, which a save compares with the disk.
#[derive(Clone, Default)]
pub(super) struct Base {
    /// `None` when there is no file.
    bytes: Option<Vec<u8>>,
    /// Not UTF-8, so the editor's text is not what the file says: never saved.
    pub lossy: bool,
    /// Hashes of the texts a reload replaced. Undo brings them back over the other change.
    replaced: HashSet<u64>,
    /// Undo went back to one of those, and nothing was saved or read since.
    undone: bool,
    /// In a draft: the save that was writing as its editor closed.
    during: Option<u64>,
}

impl Base {
    pub fn new(bytes: Vec<u8>) -> Self {
        let mut base = Self::default();
        base.show(bytes);
        base
    }

    /// The editor shows `bytes` now.
    fn show(&mut self, bytes: Vec<u8>) {
        self.lossy = std::str::from_utf8(&bytes).is_err();
        self.set(Some(bytes));
    }

    fn set(&mut self, bytes: Option<Vec<u8>>) {
        self.bytes = bytes;
        self.undone = false;
    }

    /// Takes in an edit. True when `text` has edits this file does not.
    pub fn edited(&mut self, text: &str) -> bool {
        let differs = self.differs(text);
        self.undone = differs && (self.undone || self.replaced.contains(&hash(text)));
        differs
    }

    /// `text` has edits this file does not.
    pub fn differs(&self, text: &str) -> bool {
        !self.lossy && self.bytes.as_deref() != Some(text.as_bytes())
    }
}

/// Unsaved text of a file that is not open.
#[derive(Clone)]
pub(super) struct Draft {
    pub text: String,
    pub base: Base,
    /// Why "Save all" left it unsaved.
    pub refused: Option<String>,
    /// What its row is called.
    pub label: String,
    /// The Files tab that shows it after "Use it", and names and saves it until it is put back.
    pub used_by: Option<gpui::EntityId>,
}

impl Draft {
    fn lost(&self, (path, row): &Key) -> crate::recovery::Lost {
        lost(
            path,
            row.as_ref(),
            &self.label,
            self.text.clone(),
            &self.base,
        )
    }
}

/// No row: from the recovery file of an older pabrica, which did not say.
pub(super) type Key = (PathBuf, Option<RowId>);

/// Unsaved text of files whose Files tab closed, one for each row, so reopening one brings the
/// edits back.
#[derive(Default)]
pub(super) struct Drafts {
    all: BTreeMap<Key, Draft>,
    /// Every row that had a Files tab or a text here, and whether it is closed or gone.
    rows: BTreeMap<RowId, bool>,
    engine: Option<EngineHandle>,
    _follow: Option<Task<()>>,
}

/// The `kind` of the texts in the recovery file.
const KIND: &str = "file";
/// The same with its row: the name is a `RowFile` as JSON.
pub(crate) const ROW_KIND: &str = "row-file";
type RowFile = (String, RowId, String);

fn lost(
    path: &Path,
    row: Option<&RowId>,
    label: &str,
    text: String,
    base: &Base,
) -> crate::recovery::Lost {
    // Without a base the save asks, as it does for a text that undo brought back.
    let base = base.bytes.clone().filter(|_| !base.undone);
    let path = path.to_string_lossy().into_owned();
    let (kind, name) = match row {
        Some(row) => (ROW_KIND, json!((path, row, label)).to_string()),
        None => (KIND, path),
    };
    crate::recovery::Lost {
        kind: kind.into(),
        name,
        text,
        base: base.and_then(|b| String::from_utf8(b).ok()),
    }
}

/// The file a kept text is of; `None` for a text that is not from a Files tab.
pub(crate) fn path_of(l: &crate::recovery::Lost) -> Option<PathBuf> {
    match l.kind.as_str() {
        KIND => Some(PathBuf::from(&l.name)),
        ROW_KIND => Some(PathBuf::from(
            serde_json::from_str::<RowFile>(&l.name).ok()?.0,
        )),
        _ => None,
    }
}

/// How the restore question names a text of [`ROW_KIND`].
pub(crate) fn shown(name: &str) -> Option<String> {
    let (path, _, label) = serde_json::from_str::<RowFile>(name).ok()?;
    Some(labelled(path, &label))
}

/// How [`crate::unsaved::names`] names a text that no save may write.
pub(crate) fn unsaved_name(l: &crate::recovery::Lost) -> String {
    match serde_json::from_str::<RowFile>(&l.name) {
        Ok((path, _, label)) if l.kind == ROW_KIND => {
            labelled(short_name(Path::new(&path)), &label)
        }
        _ => short_name(Path::new(&l.name)),
    }
}

fn from_label(label: &str) -> String {
    match label {
        "" => "an earlier version".into(),
        label => label.into(),
    }
}

fn labelled(file: String, label: &str) -> String {
    match label {
        "" => file,
        _ => format!("{file} in {label}"),
    }
}

/// So a text from the last run has somewhere to go before a Files tab opens.
pub(crate) fn start(engine: EngineHandle, cx: &mut App) {
    drafts(cx).update(cx, |d, cx| d.follow(engine, cx));
}

/// Keeps a text as if its Files tab had closed.
#[cfg(test)]
pub(crate) fn keep_for_test(path: &Path, row: &RowId, text: &str, cx: &mut App) {
    let lost = lost(path, Some(row), "R1 Fix", text.into(), &Base::default());
    drafts(cx).update(cx, |d, cx| assert!(d.take_back(lost, cx)));
}

struct KeptDrafts(Entity<Drafts>);
impl gpui::Global for KeptDrafts {}

/// The app's drafts. They outlive every Files tab, so they report what is unsaved themselves.
pub(super) fn drafts(cx: &mut App) -> Entity<Drafts> {
    if let Some(d) = cx.try_global::<KeptDrafts>() {
        return d.0.clone();
    }
    let d = cx.new(|_| Drafts::default());
    cx.set_global(KeptDrafts(d.clone()));
    crate::unsaved::watch(&d, cx, |d, _| d.names(), |d, _, cx| d.save(cx));
    crate::unsaved::watch_files(&d, cx, |d| d.all.keys().map(|k| k.0.clone()).collect());
    crate::unsaved::watch_stray(
        &d,
        cx,
        |d, _| d.stray(),
        |d, only, cx| {
            let drops = |k: &Key, t: &Draft| {
                let this = |l: &crate::recovery::Lost| *l == t.lost(k);
                d.is_stray(k, t) && only.is_none_or(this)
            };
            let gone = d.all.iter().filter(|(k, t)| drops(k, t));
            for key in gone.map(|(k, _)| k.clone()).collect::<Vec<_>>() {
                d.all.remove(&key);
            }
            cx.notify();
        },
    );
    crate::recovery::keep(&d, cx, |d, _| d.lost());
    for kind in [KIND, ROW_KIND] {
        crate::recovery::put_back(kind, &d, cx, |d, lost, _, cx| d.take_back(lost, cx));
    }
    d
}

/// `path` can no longer be written where it was.
fn folder_gone(path: &Path) -> bool {
    !path.parent().is_some_and(Path::is_dir)
}

impl Drafts {
    /// Knows from now on when a row closes or opens again.
    pub fn follow(&mut self, engine: EngineHandle, cx: &mut Context<Self>) {
        if self._follow.is_some() {
            return;
        }
        let events = engine.subscribe(Topics::of(&[Topic::Board]));
        self.engine = Some(engine);
        self._follow = Some(cx.spawn(async move |this, cx| {
            while events.recv_async().await.is_ok() {
                while events.try_recv().is_ok() {}
                let Ok(check) = this.update(cx, |d, cx| d.check_rows(cx)) else {
                    return;
                };
                check.await;
            }
        }));
    }

    /// Asks the engine again which of the rows are open.
    fn check_rows(&self, cx: &mut Context<Self>) -> Task<()> {
        let Some(engine) = self.engine.clone() else {
            return Task::ready(());
        };
        let rows: Vec<RowId> = self.rows.keys().cloned().collect();
        cx.spawn(async move |this, cx| {
            for id in rows {
                let gone = match engine.call(Command::RowGet { id: id.clone() }).await {
                    Ok(Reply::Row(d)) => !d.view.row.is_open(),
                    Err(e) if e.code == ErrorCode::NotFound => true,
                    _ => continue,
                };
                let _ = this.update(cx, |d, cx| {
                    if d.rows.insert(id, gone) != Some(gone) {
                        cx.notify();
                    }
                });
            }
        })
    }

    pub fn add_row(&mut self, row: &RowId, cx: &mut Context<Self>) {
        self.rows.entry(row.clone()).or_default();
        self.check_rows(cx).detach();
    }

    /// The row is closed, gone or not known.
    pub fn is_gone(&self, row: Option<&RowId>) -> bool {
        row.is_none_or(|r| self.rows.get(r).copied().unwrap_or_default())
    }

    fn is_stray(&self, (path, row): &Key, draft: &Draft) -> bool {
        draft.used_by.is_none() && (self.is_gone(row.as_ref()) || folder_gone(path))
    }

    /// The text that this Files tab uses.
    pub fn used(&self, by: gpui::EntityId) -> Option<(&Key, &Draft)> {
        self.all.iter().find(|(_, d)| d.used_by == Some(by))
    }

    fn lost_where(&self, keep: impl Fn(&Key, &Draft) -> bool) -> Vec<crate::recovery::Lost> {
        let all = self.all.iter().filter(|(k, d)| keep(k, d));
        all.map(|(k, d)| d.lost(k)).collect()
    }

    pub(super) fn lost(&self) -> Vec<crate::recovery::Lost> {
        self.lost_where(|_, _| true)
    }

    /// Never saved by "Save all": the folder can be another row's by now.
    fn stray(&self) -> Vec<crate::recovery::Lost> {
        self.lost_where(|k, d| self.is_stray(k, d))
    }

    /// Newer edits here win.
    pub(super) fn take_back(
        &mut self,
        lost: crate::recovery::Lost,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut base = Base::default();
        base.set(lost.base.map(String::into_bytes));
        let (path, row, label) = match lost.kind.as_str() {
            ROW_KIND => match serde_json::from_str::<RowFile>(&lost.name) {
                Ok((path, row, label)) => (path, Some(row), label),
                Err(_) => return false,
            },
            _ => (lost.name, None, String::new()),
        };
        let draft = Draft {
            text: lost.text,
            base,
            refused: None,
            label,
            used_by: None,
        };
        let key = (PathBuf::from(path), row);
        if self.all.contains_key(&key) {
            return false;
        }
        if let Some(row) = &key.1 {
            self.add_row(row, cx);
        }
        self.all.insert(key, draft);
        cx.notify();
        true
    }

    pub fn put(&mut self, path: &Path, row: &RowId, draft: Draft, cx: &mut Context<Self>) {
        self.all
            .insert((path.to_path_buf(), Some(row.clone())), draft);
        self.add_row(row, cx);
        cx.notify();
    }

    /// The row's own text of the file.
    pub fn take(&mut self, path: &Path, row: &RowId, cx: &mut Context<Self>) -> Option<Draft> {
        self.take_key(&(path.to_path_buf(), Some(row.clone())), cx)
    }

    pub fn take_key(&mut self, key: &Key, cx: &mut Context<Self>) -> Option<Draft> {
        cx.notify();
        self.all.remove(key)
    }

    /// The first text of the file whose row is closed or not known, and which I did not `leave`.
    fn offer(&self, path: &Path, row: &RowId, leave: &HashSet<Key>) -> Option<(&Key, &Draft)> {
        self.all.iter().find(|(k, d)| {
            d.used_by.is_none()
                && k.0 == path
                && k.1.as_ref() != Some(row)
                && self.is_gone(k.1.as_ref())
                && !leave.contains(k)
        })
    }

    fn names(&self) -> Vec<String> {
        let name = |(key, d): (&Key, &Draft)| {
            let name = labelled(short_name(&key.0), &d.label);
            match &d.refused {
                Some(why) if !self.is_stray(key, d) => format!("{name} ({why})"),
                _ => name,
            }
        };
        let all = self.all.iter().filter(|(_, d)| d.used_by.is_none());
        all.map(name).collect()
    }

    /// `text` is on disk now, so a draft of it is not needed. One typed on top of it during the
    /// `save` starts from it; one from another view never saw it.
    fn saved(&mut self, path: &Path, text: &str, save: Option<u64>, cx: &mut Context<Self>) {
        self.all.retain(|(p, _), d| p != path || d.text != text);
        for ((p, _), d) in &mut self.all {
            if p == path && save.is_some() && d.base.during == save {
                d.base.set(Some(text.into()));
            }
        }
        cx.notify();
    }

    /// Writes each draft of an open row. One that would drop another change is kept: opening the
    /// file asks.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        let check = self.check_rows(cx);
        cx.spawn(async move |this, cx| {
            check.await;
            this.update(cx, |d, cx| d.save_known(cx))
        })
        .detach();
    }

    fn save_known(&mut self, cx: &mut Context<Self>) {
        let own = |(k, d): &(&Key, &Draft)| d.used_by.is_none() && !self.is_stray(k, d);
        for (key, draft) in self.all.iter().filter(own) {
            let (key, draft) = (key.clone(), draft.clone());
            cx.spawn(async move |this, cx| {
                let (p, d) = (key.0.clone(), draft.clone());
                let saved = cx
                    .background_spawn(async move { save_file(&p, &d.text, &d.base, false) })
                    .await;
                let _ = this.update(cx, |all, cx| {
                    let why = match saved {
                        Ok(Saved::Done) => return all.saved(&key.0, &draft.text, None, cx),
                        Ok(Saved::Asks(Some(_))) => "changed on disk: open it to choose".into(),
                        Ok(Saved::Asks(None)) => "deleted on disk: open it to choose".into(),
                        Err(e) => format!("could not save: {e}"),
                    };
                    if let Some(d) = all.all.get_mut(&key) {
                        d.refused = Some(why);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }
}

/// The file with its folder, to tell two of the same name apart.
fn short_name(path: &Path) -> String {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
    let parts = [path.parent().and_then(name), name(path)];
    parts.into_iter().flatten().collect::<Vec<_>>().join("/")
}

#[derive(Debug, PartialEq)]
pub(super) enum Saved {
    Done,
    /// Nothing is written: saving would drop what the disk has now (`None`: the file is gone).
    Asks(Option<Vec<u8>>),
}

fn hash(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// The file's bytes, up to `max` of them; `None` when there is no such file.
fn read_disk(path: &Path, max: u64) -> Result<Option<Vec<u8>>, String> {
    let read = std::fs::metadata(path).and_then(|m| {
        Ok(match m.len() {
            n if n > max => Err(format!("Too big to show ({} KB).", n / 1024)),
            _ => Ok(std::fs::read(path)?),
        })
    });
    match read {
        Ok(bytes) => bytes.map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// For a save, off the window's thread: waits 200 ms for a program that lets nobody read the file.
fn read_waiting(path: &Path) -> Result<Option<Vec<u8>>, String> {
    for _ in 0..5 {
        if let Ok(disk) = read_disk(path, u64::MAX) {
            return Ok(disk);
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    read_disk(path, u64::MAX)
}

/// The file's text, and the bytes it came from.
pub(super) fn read_file(path: &Path) -> Result<(String, Vec<u8>), String> {
    let bytes = read_disk(path, MAX_BYTES)?.ok_or("There is no such file.")?;
    Ok((decode(&bytes)?, bytes))
}

fn decode(bytes: &[u8]) -> Result<String, String> {
    if bytes.iter().take(8192).any(|b| *b == 0) {
        return Err("A binary file.".into());
    }
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

/// Writes an edited file, unless the disk no longer has what the edits started from. Never on
/// someone else's code, where the editor is read only too.
pub(super) fn save_file(
    path: &Path,
    text: &str,
    base: &Base,
    untrusted: bool,
) -> Result<Saved, String> {
    if untrusted {
        return Err("this is someone else's code, so it is read only".into());
    }
    if base.lossy {
        return Err("the file is not UTF-8 text, so it is read only".into());
    }
    // Two rows can save one file at once, and the second is to see what the first wrote.
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    // My own edits may have made it bigger than the tab opens.
    let disk = read_waiting(path)?;
    if disk.as_deref() == Some(text.as_bytes()) {
        return Ok(Saved::Done);
    }
    if disk != base.bytes || base.undone {
        return Ok(Saved::Asks(disk));
    }
    // Replacing the file whole would get round this.
    if std::fs::metadata(path).is_ok_and(|m| m.permissions().readonly()) {
        return Err("the file is read only on disk".into());
    }
    let in_place = || std::fs::write(path, text).map(|()| true);
    let unchanged = || read_waiting(path).is_ok_and(|now| now == disk);
    let wrote = if disk.is_some() && !crate::rest::disk::only_name(path) {
        // Its other names (hard links) are to get the text too.
        in_place()
    } else {
        match pabrica_config::write_atomic_if(path, text, unchanged) {
            // Another program has it open, or the folder takes no new files.
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && unchanged() => in_place(),
            wrote => wrote,
        }
    };
    match wrote.map_err(|e| e.to_string())? {
        true => Ok(Saved::Done),
        false => match read_waiting(path)? {
            // It could not be read just before the swap.
            now if now == disk => Err("another program has the file locked".into()),
            // It changed while the text was being written.
            now => Ok(Saved::Asks(now)),
        },
    }
}

impl FilesView {
    fn open_name(&self) -> String {
        let name = self.selected.as_ref().and_then(|p| p.file_name());
        name.map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    pub(super) fn read_only(&self) -> bool {
        self.untrusted || self.base.lossy
    }

    /// The open file, when it has unsaved edits.
    pub(super) fn unsaved_name(&self) -> Vec<String> {
        let open = self.selected.iter().filter(|_| self.dirty);
        open.map(|p| labelled(short_name(p), &self.label)).collect()
    }

    /// The open file's unsaved edits, for the recovery file. A text it uses is in the drafts.
    pub(super) fn lost(&self, cx: &App) -> Vec<crate::recovery::Lost> {
        match self.using(cx) {
            Some(_) => Vec::new(),
            None => self.unsaved_text(cx),
        }
    }

    fn unsaved_text(&self, cx: &App) -> Vec<crate::recovery::Lost> {
        let (true, Some(path), Some(editor)) = (self.dirty, &self.selected, &self.editor) else {
            return Vec::new();
        };
        let text = editor.read(cx).value().to_string();
        vec![lost(path, Some(&self.row), &self.label, text, &self.base)]
    }

    /// The open file's unsaved edits, when nothing may write them.
    fn stray(&self, cx: &App) -> Vec<crate::recovery::Lost> {
        let kept = cx.try_global::<KeptDrafts>();
        let gone = kept.is_some_and(|d| d.0.read(cx).is_gone(Some(&self.row)))
            || self.selected.as_deref().is_some_and(folder_gone);
        if gone {
            self.unsaved_text(cx)
        } else {
            Vec::new()
        }
    }

    /// The text of a closed row that the editor shows, and what to call it.
    pub(super) fn using(&self, cx: &App) -> Option<(Key, String)> {
        let drafts = cx.try_global::<KeptDrafts>()?.0.read(cx);
        let (key, d) = drafts.used(self.id)?;
        Some((key.clone(), from_label(&d.label)))
    }

    /// The kept text goes along with my edits.
    pub(super) fn follow_use(&mut self, cx: &mut App) {
        if let (Some((key, _)), Some(e)) = (self.using(cx), &self.editor) {
            let text = e.read(cx).value().to_string();
            drafts(cx).update(cx, |d, _| {
                if let Some(d) = d.all.get_mut(&key) {
                    d.text = text;
                }
            });
        }
    }

    /// The text of a closed row is only offered again, with my edits. False when none is in use.
    pub(super) fn put_down(&mut self, cx: &mut App) -> bool {
        let Some((key, _)) = self.using(cx) else {
            return false;
        };
        let mut base = self.base.clone();
        base.during = self.saving;
        self.dirty = false;
        drafts(cx).update(cx, |d, cx| {
            if let Some(d) = d.all.get_mut(&key) {
                (d.base, d.used_by) = (base, None);
            }
            cx.notify();
        });
        true
    }

    /// Tells the quit question and the recovery file about this tab.
    pub(super) fn watch_unsaved(cx: &mut Context<Self>) {
        let me = cx.entity();
        crate::unsaved::watch(
            &me,
            cx,
            |v, _| v.unsaved_name(),
            |v, window, cx| {
                if v.dirty && v.stray(cx).is_empty() {
                    v.write(None, window, cx)
                }
            },
        );
        crate::unsaved::watch_stray(&me, cx, Self::stray, |v, only, cx| {
            if v.stray(cx).iter().any(|l| only.is_none_or(|o| o == l)) {
                if let Some((key, _)) = v.using(cx) {
                    drafts(cx).update(cx, |d, cx| d.take_key(&key, cx));
                }
                v.dirty = false;
                cx.notify();
            }
        });
        crate::recovery::keep(&me, cx, Self::lost);
        crate::unsaved::watch_files(&me, cx, |v| {
            let open = v.selected.iter().filter(|_| v.dirty);
            open.cloned().collect()
        });
        let drafts = drafts(cx);
        cx.observe(&drafts, |_, _, cx| cx.notify()).detach();
    }

    /// Text of the open file that another row left, and what to call it.
    pub(super) fn offer(&self, cx: &App) -> Option<(Key, String)> {
        if self.using(cx).is_some() {
            return None;
        }
        let drafts = cx.try_global::<KeptDrafts>()?.0.read(cx);
        let (key, d) = drafts.offer(self.selected.as_ref()?, &self.row, &self.left)?;
        Some((key.clone(), from_label(&d.label)))
    }

    /// Shows that text in a new editor, still unsaved, or puts it back and shows the disk. Undo
    /// does not cross either. What the text started from comes with it, so a save asks when the
    /// file here is not the same. Not over edits of this row: the bar says so.
    pub(super) fn use_unsaved(
        &mut self,
        _: &UseUnsaved,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keys = |e: &Entity<EditorState>| e.focus_handle(cx).is_focused(window);
        let keyed = self.editor.as_ref().is_some_and(keys);
        if let Some(((path, _), _)) = self.using(cx) {
            if self.saving.is_none() {
                self.focus_editor = keyed;
                self.load(&path, None, window, cx);
            }
            return;
        }
        let (Some((key, _)), None) = (self.offer(cx), self.saving) else {
            return cx.propagate();
        };
        if self.dirty {
            return;
        }
        if self.read_only() {
            self.note = Some("This file is read only here, so the text cannot go in.".into());
            return cx.notify();
        }
        let id = self.id;
        drafts(cx).update(cx, |d, cx| {
            if let Some(d) = d.all.get_mut(&key) {
                d.used_by = Some(id);
            }
            cx.notify();
        });
        self.focus_editor = keyed;
        self.load_text(&key.0, None, window, cx);
        cx.notify();
    }

    pub(super) fn leave_unsaved(
        &mut self,
        _: &LeaveUnsaved,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((key, _)) = self.offer(cx) else {
            return cx.propagate();
        };
        self.left.insert(key);
        cx.notify();
    }

    pub(super) fn delete_unsaved(
        &mut self,
        _: &DeleteUnsaved,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((key, from)) = self.offer(cx) else {
            return cx.propagate();
        };
        window.open_alert_dialog(cx, move |alert, _, _| {
            let key = key.clone();
            let alert = alert
                .title("Delete the unsaved text?")
                .description(format!("The text from {from} is kept nowhere else."));
            ask::one_act(alert, "Delete", 'd', "Cancel", move |_, cx| {
                drafts(cx).update(cx, |d, cx| d.take_key(&key, cx));
            })
        });
    }

    pub(super) fn render_offer(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let using = self.using(cx).map(|(_, from)| from);
        let used = using.is_some();
        let from = using.or_else(|| Some(self.offer(cx)?.1))?;
        let says = match used {
            true => format!("Using unsaved text from {from}"),
            false => format!("Unsaved text from {from}"),
        };
        let theme = cx.theme();
        let button = |id: &'static str, label: &'static str, keys: &'static str| {
            Button::new(id)
                .debug_selector(move || id.into())
                .label(label)
                .xsmall()
                .child(crate::keymap::key_hint(&crate::keymap::display_keys(keys)))
        };
        let bar = h_flex()
            .flex_none()
            .flex_wrap()
            .gap_2()
            .px_3()
            .py_1()
            .text_xs()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .child(div().min_w_0().child(says));
        if used {
            let back = button("files-unsaved-back", "Put it back", USE_KEYS)
                .on_click(cx.listener(|v, _, w, cx| v.use_unsaved(&UseUnsaved, w, cx)));
            return Some(bar.child(back).into_any_element());
        }
        Some(
            bar.children(self.dirty.then(|| {
                let why = "To use it, first save or undo your own edits to this file.";
                div().text_color(theme.muted_foreground).child(why)
            }))
            .child(
                button("files-unsaved-use", "Use it", USE_KEYS)
                    .disabled(self.dirty)
                    .on_click(cx.listener(|v, _, w, cx| v.use_unsaved(&UseUnsaved, w, cx))),
            )
            .child(
                button("files-unsaved-leave", "Leave it", LEAVE_KEYS)
                    .on_click(cx.listener(|v, _, w, cx| v.leave_unsaved(&LeaveUnsaved, w, cx))),
            )
            .child(
                button("files-unsaved-delete", "Delete", DELETE_KEYS)
                    .danger()
                    .on_click(cx.listener(|v, _, w, cx| v.delete_unsaved(&DeleteUnsaved, w, cx))),
            )
            .into_any_element(),
        )
    }

    /// Unsaved edits outlive their editor as a draft.
    pub(super) fn keep_draft(&mut self, cx: &mut App) {
        if self.put_down(cx) {
            return;
        }
        if let (true, Some(path), Some(editor)) = (self.dirty, &self.selected, &self.editor) {
            let text = editor.read(cx).value().to_string();
            let mut base = self.base.clone();
            base.during = self.saving;
            let draft = Draft {
                text,
                base,
                refused: None,
                label: self.label.clone(),
                used_by: None,
            };
            let path = path.clone();
            self.dirty = false;
            drafts(cx).update(cx, |d, cx| d.put(&path, &self.row, draft, cx));
        }
    }

    /// Forgets how the open file and the disk compare, before another takes its place.
    pub(super) fn leave_file(&mut self) {
        self.loads += 1;
        self.base = Base::default();
        self.disk_note = None;
        self.queued = None;
        self.recheck = None;
        self._watcher = None;
        self._watch_task = None;
        self._disk_task = None;
    }

    /// Checks the open file again whenever something writes it.
    pub(super) fn watch(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let (tx, rx) = flume::unbounded();
        let name = path.file_name().unwrap_or_default().to_owned();
        let ours = move |p: &Path| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(&name));
        let told = tx.clone();
        // With no watcher (the folder is gone, say) the once a minute check still runs.
        self._watcher = path.parent().and_then(|dir| {
            pabrica_config::DirWatcher::new(dir, ours, move |_| {
                let _ = told.send(());
            })
            .ok()
        });
        self.recheck = Some(tx);
        self._watch_task = Some(cx.spawn_in(window, async move |this, cx| {
            while rx.recv_async().await.is_ok() {
                if this.update_in(cx, |v, w, cx| v.check_disk(w, cx)).is_err() {
                    return;
                }
            }
        }));
    }

    /// Reads the open file again on the background executor, then follows what changed.
    pub(super) fn check_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(path), Some(_), false) =
            (self.selected.clone(), &self.editor, self.saving.is_some())
        else {
            return;
        };
        let max = MAX_BYTES.max(self.base.bytes.as_ref().map_or(0, |b| b.len() as u64));
        self._disk_task = Some(cx.spawn_in(window, async move |this, cx| {
            let disk = cx
                .background_spawn(async move { read_disk(&path, max) })
                .await;
            let _ = this.update_in(cx, |v, window, cx| {
                v.follow_disk(disk, window, cx);
                cx.notify();
            });
        }));
    }

    /// Takes over what changed on disk, unless that would drop unsaved edits.
    fn follow_disk(
        &mut self,
        disk: Result<Option<Vec<u8>>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &self.editor else {
            return;
        };
        let name = self.open_name();
        let disk = match disk {
            Ok(d) => d,
            Err(e) => {
                self.disk_note = Some(format!("Could not read {name} again: {e}"));
                return;
            }
        };
        if disk == self.base.bytes {
            self.disk_note = None;
            return;
        }
        if disk.as_deref() == Some(editor.read(cx).value().as_bytes()) {
            self.base.set(disk);
            self.dirty = false;
            self.disk_note = None;
            if let Some((key, _)) = self.using(cx) {
                drafts(cx).update(cx, |d, cx| d.take_key(&key, cx));
            }
            return;
        }
        let key = crate::keymap::display_keys(SAVE_KEYS);
        self.disk_note = match disk {
            Some(_) if self.dirty => Some(format!(
                "{name} changed on disk. Your unsaved edits are still here, and {key} asks which to keep."
            )),
            Some(bytes) => match decode(&bytes) {
                Ok(text) => {
                    self.reload(bytes, text, window, cx);
                    self.note = Some(format!("{name} changed on disk, so it was read again."));
                    None
                }
                Err(e) => Some(format!("{name} changed on disk and cannot be shown: {e}")),
            },
            None if self.dirty => Some(format!(
                "{name} was deleted on disk. Your unsaved edits are still here."
            )),
            None => Some(format!(
                "{name} was deleted on disk. This is its last text."
            )),
        };
    }

    /// Shows the text on disk in the same editor: the cursor, the undo steps and the keys are kept,
    /// and the editor's change event sends the text to the language server.
    fn reload(
        &mut self,
        bytes: Vec<u8>,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.put_down(cx);
        if let Some(e) = &self.editor {
            self.base.replaced.insert(hash(&e.read(cx).value()));
        }
        self.base.show(bytes);
        self.dirty = false;
        self.replace_text(text, window, cx);
        self.load_file_changes(window, cx);
    }

    fn replace_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.clone() else {
            return;
        };
        let keys = window.focused(cx);
        let (old, cursor, at) = {
            let e = editor.read(cx);
            (e.value().to_string(), e.cursor(), e.cursor_position())
        };
        if let Some(v) = &mut self.vim {
            // A selection is of the old text.
            if !matches!(v.mode, vim::Mode::Normal | vim::Mode::Insert) {
                v.change_text();
            }
            v.snapshot(&old, cursor);
        }
        if let Some(e) = &self.endings {
            e.hold(cx);
        }
        editor.update(cx, |e, cx| {
            e.replace_all(text, window, cx);
            e.set_cursor_position(at, window, cx);
        });
        match keys {
            Some(k) => window.focus(&k, cx),
            None => window.blur(cx),
        }
    }

    /// Leaves the open file. Its edits are saved or dropped by now.
    pub(super) fn go(&mut self, then: Then, window: &mut Window, cx: &mut Context<Self>) {
        match then {
            Then::Open(path, at) => self.open_at(path, at, window, cx),
            Then::Close => self.close_open(window, cx),
        }
    }

    /// Saves the open file on the background executor, then does `then` if it saved.
    pub(super) fn write(&mut self, then: Next, window: &mut Window, cx: &mut Context<Self>) {
        self.write_over(self.base.clone(), then, window, cx);
    }

    /// The disk has to be as in `base`.
    fn write_over(&mut self, base: Base, then: Next, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(path), Some(editor)) = (self.selected.clone(), &self.editor) else {
            return;
        };
        if self.saving.is_some() {
            self.queued = Some(then);
            return;
        }
        static SAVES: AtomicU64 = AtomicU64::new(0);
        let save = Some(SAVES.fetch_add(1, Ordering::Relaxed));
        self.saving = save;
        // A read from before this save would bring the old text back.
        self._disk_task = None;
        let text = editor.read(cx).value().to_string();
        let (untrusted, loads) = (self.untrusted, self.loads);
        let size = json!({ "chars": text.chars().count() });
        crate::telemetry::ui(cx, "files.save", Some(path.display().to_string()), size);
        cx.spawn_in(window, async move |this, cx| {
            let (p, t) = (path.clone(), text.clone());
            let saved = cx
                .background_spawn(async move { save_file(&p, &t, &base, untrusted) })
                .await;
            // The tab, or the whole view, may have closed meanwhile and kept a draft.
            if saved == Ok(Saved::Done) {
                let _ = cx.update(|_, cx| {
                    drafts(cx).update(cx, |d, cx| d.saved(&path, &text, save, cx));
                });
            }
            let _ = this.update_in(cx, |v, window, cx| {
                v.saving = None;
                let queued = v.queued.take();
                if v.loads != loads {
                    // Another file, or this one read again, is open now.
                    return match queued {
                        Some(next) => v.write(next, window, cx),
                        None => v.check_disk(window, cx),
                    };
                }
                match saved {
                    Ok(Saved::Done) => {
                        v.base.replaced.remove(&hash(&text));
                        v.base.set(Some(text.into_bytes()));
                        // Edits typed while it saved are still unsaved.
                        v.dirty = v
                            .editor
                            .as_ref()
                            .is_some_and(|e| v.base.differs(&e.read(cx).value()));
                        v.note = None;
                        v.disk_note = None;
                        let again = queued.is_some();
                        let next = queued.flatten().or(then);
                        if v.dirty && (again || next.is_some()) {
                            v.write(next, window, cx);
                        } else if let Some(then) = next {
                            v.go(then, window, cx);
                        } else {
                            v.check_disk(window, cx);
                        }
                    }
                    // Nothing of mine to lose: the same as a change the watcher saw.
                    Ok(Saved::Asks(disk @ Some(_))) if !v.dirty => {
                        v.follow_disk(Ok(disk), window, cx)
                    }
                    Ok(Saved::Asks(disk)) => v.ask_which(disk, then, window, cx),
                    // A failed save stays put, with its note.
                    Err(e) => {
                        let (at, p) = (Some(path.display().to_string()), json!({ "error": e }));
                        crate::telemetry::track(cx, ActionKind::Notice, "files.save_failed", at, p);
                        v.note = Some(format!("Could not save: {e}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Saving would drop another change: nothing is written until I choose.
    fn ask_which(
        &mut self,
        disk: Option<Vec<u8>>,
        then: Next,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::unsaved::save_asked(cx);
        let name = labelled(self.open_name(), &self.label);
        let (loads, gone) = (self.loads, disk.is_none());
        let undone = disk == self.base.bytes;
        let did = if gone { "was deleted" } else { "changed" };
        self.disk_note = Some(format!("{name} {did} on disk, so nothing was saved yet."));
        let disk = Rc::new(disk);
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (theirs, mine) = (this.clone(), this.clone());
            let (disk, next, then) = (disk.clone(), then.clone(), then.clone());
            let mut buttons = vec![Answer::cancel("files-disk-cancel")];
            if !gone {
                buttons.push(Answer::new(
                    "files-disk-theirs",
                    "Use the file on disk",
                    'd',
                    move |window, cx| {
                        window.close_dialog(cx);
                        let _ = theirs
                            .update(cx, |v, cx| v.keep_theirs(loads, next.clone(), window, cx));
                    },
                ));
            }
            let (label, key) = match gone {
                true => ("Save it again", 's'),
                false => ("Overwrite with mine", 'o'),
            };
            buttons.push(
                Answer::new("files-disk-mine", label, key, move |window, cx| {
                    window.close_dialog(cx);
                    let _ = mine.update(cx, |v, cx| {
                        v.save_over(loads, (*disk).clone(), then.clone(), window, cx)
                    });
                })
                .danger(),
            );
            let why = match (gone, undone) {
                (true, _) => "Save your text as a new file, or cancel and keep it unsaved.",
                (_, true) => {
                    "Undo brought back the text from before that change. Using the file on disk keeps the change. Overwriting drops it."
                }
                _ => {
                    "Something else changed it after you opened it. Using the file on disk drops your unsaved edits. Overwriting drops the other change."
                }
            };
            let alert = alert
                .title(format!("{name} {did} on disk"))
                .description(why);
            ask::answers(alert, buttons)
        });
    }

    pub(super) fn keep_theirs(
        &mut self,
        loads: u64,
        then: Next,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(path), true) = (self.selected.clone(), self.loads == loads) else {
            return;
        };
        if let Some(then) = then {
            self.dirty = false;
            return self.go(then, window, cx);
        }
        cx.spawn_in(window, async move |this, cx| {
            let disk = cx
                .background_spawn(async move { read_disk(&path, MAX_BYTES) })
                .await;
            let _ = this.update_in(cx, |v, window, cx| {
                if v.loads != loads {
                    return;
                }
                let read = match disk {
                    Ok(Some(b)) => decode(&b).map(|t| (b, t)),
                    Ok(None) => Err("it was deleted".into()),
                    Err(e) => Err(e),
                };
                match read {
                    Ok((bytes, text)) => {
                        v.reload(bytes, text, window, cx);
                        v.disk_note = None;
                        v.note = Some(format!("{} is as on disk now.", v.open_name()));
                    }
                    Err(e) => {
                        v.disk_note = Some(format!("Could not read {} again: {e}", v.open_name()))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Saves over `disk`, the bytes I was asked about. Another change since then asks again.
    pub(super) fn save_over(
        &mut self,
        loads: u64,
        disk: Option<Vec<u8>>,
        then: Next,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(editor), true) = (&self.editor, self.loads == loads) else {
            return;
        };
        // This row's base is kept until the write is through: it can fail.
        let mut base = self.base.clone();
        base.replaced.remove(&hash(&editor.read(cx).value()));
        base.set(disk);
        self.write_over(base, then, window, cx);
    }
}
