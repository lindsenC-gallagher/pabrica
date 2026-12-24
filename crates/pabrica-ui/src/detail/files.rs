//! The row's Files tab: a file tree over the row's folder and the picked file, with syntax
//! highlighting, code navigation from the language servers the engine runs (`lsp.*`), and editing on
//! trusted rows (later.md, E1-E6 in DECISIONS). Reading aids: file tabs, breadcrumbs, sticky
//! scroll, the outline and go to symbol (`files_outline.rs`), diagnostics and peek, and the PR's
//! changes as a diff (`files_changes.rs`).

#[path = "diff.rs"]
mod diff;
#[path = "files_changes.rs"]
mod files_changes;
#[path = "files_disk.rs"]
mod files_disk;
#[path = "files_minimap.rs"]
mod files_minimap;
#[path = "files_outline.rs"]
mod files_outline;
#[path = "line_endings.rs"]
pub(crate) mod line_endings;
#[path = "lsp.rs"]
mod lsp;
#[path = "quick_open.rs"]
mod quick_open;
#[path = "symbols.rs"]
mod symbols;
#[path = "vim.rs"]
pub(crate) mod vim;
#[path = "vim_editor.rs"]
pub(crate) mod vim_editor;

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use crate::ask::{self, Answer};
#[cfg(test)]
pub(crate) use files_disk::keep_for_test;
use files_disk::{Base, Draft, Next, Then, drafts};
pub(crate) use files_disk::{
    ROW_KIND, path_of, shown as shown_lost, start as start_drafts, unsaved_name,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext, Context, Entity, Focusable, InteractiveElement, IntoElement, KeyBinding,
    ParentElement, Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Task, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{
    Backspace, DefinitionProvider, Editor, EditorState, GoToDefinition, HoverProvider, Input,
    InputEvent, InputState, Rope, RopeExt,
};
use gpui_component::{
    ActiveTheme, Icon, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use lsp::LspClient;
use lsp_types as lt;
use pabrica_core::{
    ActionKind, Command, EngineHandle, ErrorCode, Event, LspStatus, Reply, RowId, Topic, Topics,
};
use serde_json::{Value, json};

gpui::actions!(
    files,
    [
        FindReferences,
        SaveFile,
        TreeDown,
        TreeUp,
        TreeOpen,
        TreeClose,
        TreeLeave,
        QuickOpen,
        FindInFiles,
        QuickNext,
        QuickPrev,
        QuickPick,
        QuickClose,
        ToggleMinimap,
        ToggleWrap,
        SymbolInFile,
        SymbolInRepo,
        ToggleOutline,
        NextTab,
        PrevTab,
        MoveTabLeft,
        MoveTabRight,
        NextProblem,
        PrevProblem,
        ToggleProblems,
        PeekDefinition,
        CloseReferences,
        PickReference,
        ToggleChanges,
        PickChanged,
        CloseFile,
        FindHere,
        UseUnsaved,
        LeaveUnsaved,
        DeleteUnsaved
    ]
);

/// Where the cursor goes in a file being opened: in the editor's character columns, or in a
/// language server's UTF-16 ones, turned into characters once the text is there.
#[derive(Clone, Copy, Debug, PartialEq)]
enum At {
    Char(lt::Position),
    Lsp(lt::Position),
}

impl At {
    fn resolve(self, text: &Rope) -> lt::Position {
        match self {
            At::Char(p) => p,
            At::Lsp(p) => lsp::from_lsp(text, p),
        }
    }
}

/// One file tab. A preview tab (from a single click) is replaced by the next file opened.
#[derive(Clone, Debug, PartialEq)]
struct FileTab {
    path: PathBuf,
    preview: bool,
    /// Where the cursor was when the tab was left.
    at: Option<lt::Position>,
}

/// Puts `path` in the tabs and returns its index: an open tab is reused (and kept for good when
/// `keep`); otherwise it takes the preview tab's place, or goes after the active tab.
fn place_tab(tabs: &mut Vec<FileTab>, active: Option<usize>, path: &Path, keep: bool) -> usize {
    if let Some(i) = tabs.iter().position(|t| t.path == path) {
        tabs[i].preview &= !keep;
        return i;
    }
    let tab = FileTab {
        path: path.to_path_buf(),
        preview: !keep,
        at: None,
    };
    if let Some(i) = tabs.iter().position(|t| t.preview) {
        tabs[i] = tab;
        return i;
    }
    let i = active.map_or(tabs.len(), |a| (a + 1).min(tabs.len()));
    tabs.insert(i, tab);
    i
}
/// The quick open box; its keys run ahead of the text box's own.
const QUICK: &str = "QuickOpen > Input";
/// The file tree with the keys.
const TREE: &str = "FilesTree";

const CONTEXT: &str = "FilesView";
// gpui 0.3 cannot parse "secondary-s".
const SAVE_KEYS: &str = if cfg!(target_os = "macos") {
    "cmd-s"
} else {
    "ctrl-s"
};

const CHANGES_KEYS: &str = "ctrl-shift-g";
const CHANGED_KEYS: &str = "ctrl-alt-g";
const PROBLEMS_KEYS: &str = "alt-shift-m";
const OUTLINE_KEYS: &str = "alt-o";
const WRAP_KEYS: &str = "alt-z";
const MINIMAP_KEYS: &str = "alt-m";
/// Ctrl+W closes the app's tab.
pub(super) const CLOSE_KEYS: &str = "ctrl-f4";

/// For text another row left. None is a vim key or a page's key.
const REFS_KEYS: &str = "alt-shift-f12";
const PEEK_KEYS: &str = "alt-f12";
const USE_KEYS: &str = "alt-u";
const PICK_REF_KEYS: &str = "alt-shift-r";
const LEAVE_KEYS: &str = "alt-shift-u";
const DELETE_KEYS: &str = "alt-shift-d";

/// Folders the tree leaves out: version control and build output.
const SKIP: [&str; 7] = [
    ".git",
    "target",
    "node_modules",
    "bin",
    "obj",
    ".vs",
    "dist",
];
/// Files bigger than this are not opened.
const MAX_BYTES: u64 = 2 * 1024 * 1024;
/// The tree stops listing after this many lines.
const MAX_ROWS: usize = 5000;
const UNTRUSTED_NOTE: &str = "Code navigation is off: this is someone else's code, and a language server can run code from the repo.";

/// One line of the tree.
#[derive(Clone, Debug, PartialEq)]
pub struct TreeRow {
    pub depth: usize,
    pub path: PathBuf,
    pub dir: bool,
    /// Git ignores it (or a folder it is in), so the tree dims it.
    pub ignored: bool,
}

/// The tree under `root`, opening only the folders in `open`: folders first, then by name.
pub fn tree_rows(root: &Path, open: &BTreeSet<PathBuf>) -> Vec<TreeRow> {
    fn walk(
        dir: &Path,
        depth: usize,
        in_ignored: bool,
        open: &BTreeSet<PathBuf>,
        out: &mut Vec<TreeRow>,
    ) {
        let kept = if in_ignored {
            Default::default()
        } else {
            quick_open::kept_in(dir)
        };
        let mut entries: Vec<(bool, String, PathBuf)> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let is_dir = e.file_type().ok()?.is_dir();
                (!(is_dir && SKIP.contains(&name.as_str()))).then(|| (is_dir, name, e.path()))
            })
            .collect();
        entries.sort_by_key(|(d, n, _)| (!*d, n.to_lowercase()));
        for (is_dir, _, path) in entries {
            if out.len() >= MAX_ROWS {
                return;
            }
            let expand = is_dir && open.contains(&path);
            let ignored = in_ignored || !kept.contains(&path);
            out.push(TreeRow {
                depth,
                path: path.clone(),
                dir: is_dir,
                ignored,
            });
            if expand {
                walk(&path, depth + 1, ignored, open, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, 0, false, open, &mut out);
    out
}

/// The highlighter language for a file, from its extension; plain text when unknown.
pub fn language_for(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    match ext.as_str() {
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "cs" => "csharp",
        "c" | "cc" | "cpp" | "cxx" | "h" | "hh" | "hpp" | "hxx" => "cpp",
        "yaml" | "yml" => "yaml",
        "rs" => "rust",
        "json" => "json",
        "md" => "markdown",
        _ => "text",
    }
}

/// A file's text, or why it is not shown.
pub fn read_text(path: &Path) -> Result<String, String> {
    files_disk::read_file(path).map(|(text, _)| text)
}

/// `p` spelled as under `root` when it is there in another case (servers lowercase drives).
fn under_root(root: &Path, p: PathBuf) -> PathBuf {
    let (r, s) = (root.to_string_lossy(), p.to_string_lossy());
    if cfg!(windows)
        && let (Some(head), Some(tail)) = (s.get(..r.len()), s.get(r.len()..))
        && head.eq_ignore_ascii_case(&r)
    {
        return PathBuf::from(format!("{r}{tail}"));
    }
    p
}

/// The language server for this tab's folder, started on the first file it knows.
enum LspState {
    NotStarted,
    /// Never started here: why, shown under the file.
    Off(String),
    /// What it is doing now.
    Starting(String),
    Ready(Arc<LspClient>),
    Failed(String),
}

/// Whether a row's language server may run: never on someone else's code (E5).
pub fn lsp_allowed(untrusted: bool) -> Result<(), &'static str> {
    if untrusted {
        Err(UNTRUSTED_NOTE)
    } else {
        Ok(())
    }
}

/// Answers the editor's go to definition and hover from the server.
struct ServerHooks {
    client: Arc<LspClient>,
    uri: lt::Uri,
}

impl DefinitionProvider for ServerHooks {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Vec<lt::LocationLink>>> {
        crate::telemetry::ui(
            cx,
            "lsp.definition",
            Some(self.uri.to_string()),
            Value::Null,
        );
        let at = lsp::to_lsp(text, text.offset_to_position(offset));
        let f = self.client.definition(self.uri.clone(), at);
        let (uri, text) = (self.uri.clone(), text.clone());
        cx.background_spawn(async move {
            let mut links = f.await.map_err(anyhow::Error::msg)?;
            // The editor jumps within its own file itself, in character columns.
            for l in links.iter_mut().filter(|l| l.target_uri == uri) {
                for r in [&mut l.target_range, &mut l.target_selection_range] {
                    *r = lt::Range::new(lsp::from_lsp(&text, r.start), lsp::from_lsp(&text, r.end));
                }
            }
            Ok(links)
        })
    }
}

impl HoverProvider for ServerHooks {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<lt::Hover>>> {
        crate::telemetry::ui(cx, "lsp.hover", Some(self.uri.to_string()), Value::Null);
        let at = lsp::to_lsp(text, text.offset_to_position(offset));
        let f = self.client.hover(self.uri.clone(), at);
        let text = text.clone();
        cx.background_spawn(async move {
            let mut hover = f.await.map_err(anyhow::Error::msg)?;
            if let Some(r) = hover.as_mut().and_then(|h| h.range.as_mut()) {
                *r = lt::Range::new(lsp::from_lsp(&text, r.start), lsp::from_lsp(&text, r.end));
            }
            Ok(hover)
        })
    }
}

/// The quick open box (Ctrl+P), or find in files (Ctrl+Shift+F): its text box, the folder's
/// files once listed, and the matches.
struct Quick {
    /// Find in files: the box searches file text, not names.
    text: bool,
    input: Entity<InputState>,
    /// `None` while the files are being listed.
    files: Option<Arc<Vec<String>>>,
    hits: Vec<quick_open::Hit>,
    found: Vec<quick_open::Found>,
    /// A text search is running.
    searching: bool,
    cursor: usize,
    /// Where the keys go back to on Esc.
    back: Option<gpui::FocusHandle>,
    scroll: ScrollHandle,
    /// Go to symbol (in the file, or the repo): the box ranks symbols instead.
    sym: Option<files_outline::SymQuick>,
    _sub: Subscription,
    _list: Task<()>,
    _rank: Option<Task<()>>,
}

/// One place a symbol is used, for the references list.
#[derive(Clone, Debug)]
struct RefHit {
    path: PathBuf,
    at: lt::Position,
    line: String,
}

enum Refs {
    Loading,
    Found(Vec<RefHit>),
    Failed(String),
}

/// Marks the Files tab keys as bound, so they are bound once per app.
struct KeysBound;
impl gpui::Global for KeysBound {}

pub struct FilesView {
    id: gpui::EntityId,
    engine: EngineHandle,
    row: RowId,
    /// The row's short ref and title, for the name of an unsaved file.
    label: String,
    root: Option<PathBuf>,
    untrusted: bool,
    error: Option<String>,
    open: BTreeSet<PathBuf>,
    /// The tree as last read, built off the UI thread by `rebuild_tree`.
    pub(super) tree: Vec<TreeRow>,
    _tree_task: Option<Task<()>>,
    /// The file being read; replacing it drops an older read.
    _load_task: Option<Task<()>>,
    selected: Option<PathBuf>,
    editor: Option<Entity<EditorState>>,
    note: Option<String>,
    tree_scroll: gpui::UniformListScrollHandle,
    /// The tree when it has the keys, its cursor row, and where Esc hands them back.
    pub(crate) tree_focus: gpui::FocusHandle,
    pub(super) tree_cursor: usize,
    leave_to: Option<gpui::FocusHandle>,
    lsp: LspState,
    /// The file open on the server.
    doc: Option<lt::Uri>,
    refs: Option<Refs>,
    refs_scroll: ScrollHandle,
    /// The open file has edits not yet saved.
    dirty: bool,
    /// What a save compares the disk with.
    base: Base,
    /// Texts of closed rows that I said to leave.
    left: std::collections::HashSet<files_disk::Key>,
    /// How the open file differs from the disk, shown ahead of `note`.
    disk_note: Option<String>,
    /// Raised whenever another file, or none, takes the editor's place.
    loads: u64,
    /// A save is writing; one asked for meanwhile waits in `queued`.
    saving: Option<u64>,
    queued: Option<Next>,
    /// Asks for the open file to be checked against the disk.
    recheck: Option<flume::Sender<()>>,
    _watcher: Option<pabrica_config::DirWatcher>,
    _watch_task: Option<Task<()>>,
    _disk_task: Option<Task<()>>,
    /// The open file's version on the server, raised on each edit.
    version: i32,
    _editor_sub: Option<Subscription>,
    /// For the open editor.
    endings: Option<line_endings::LineEndings>,
    _idle: Task<()>,
    _release: Subscription,
    /// Vim keys, when `Config::editor_vim` says so.
    vim: Option<vim::Vim>,
    _vim_keys: Option<Subscription>,
    quick: Option<Quick>,
    /// The next file shown takes the keys (after quick open).
    focus_editor: bool,
    tabs: Vec<FileTab>,
    strip: crate::tab_strip::Strip,
    /// Long lines wrap (Alt+Z), for every file in this tab.
    wrap: bool,
    minimap_on: bool,
    minimap: files_minimap::Minimap,
    /// Raised on every edit, so work done on older text can tell.
    edits: u64,
    /// The open file's symbols, from the server or the line scanner.
    symbols: Vec<symbols::Symbol>,
    /// The symbols came from the language server.
    symbols_lsp: bool,
    _symbols_task: Option<Task<()>>,
    outline: bool,
    outline_scroll: ScrollHandle,
    /// Marks on the editor's scrollbar: search hits, diagnostics and changed lines.
    ruler: Option<gpui_component::input::OverviewRulerDecorationCollection>,
    /// The search matches the ruler last showed, to notice new ones.
    ruler_hits: Option<Rc<Vec<std::ops::Range<usize>>>>,
    /// The server's diagnostics by file, as it sent them (UTF-16 columns).
    diags: HashMap<PathBuf, Vec<lt::Diagnostic>>,
    problems: bool,
    problems_scroll: ScrollHandle,
    _diag_task: Option<Task<()>>,
    peek: Option<Peek>,
    /// Ctrl+O and Ctrl+I in vim style: places left by jumps.
    jumps: vim::Jumps<(PathBuf, lt::Position)>,
    /// Moving through the jump list, which must not add to it.
    jumping: bool,
    changes: files_changes::Changes,
}

/// Peek definition (Alt+F12): the definition's file, read only, under the editor.
struct Peek {
    path: PathBuf,
    at: lt::Position,
    editor: Entity<EditorState>,
}

impl FilesView {
    /// Asks the engine for the row's folder (readying its worktree or clone if needed).
    pub fn new(engine: EngineHandle, row: RowId, cx: &mut Context<Self>) -> Self {
        if !cx.has_global::<KeysBound>() {
            cx.set_global(KeysBound);
            cx.bind_keys([
                KeyBinding::new("f12", GoToDefinition, Some(CONTEXT)),
                KeyBinding::new("shift-f12", FindReferences, Some(CONTEXT)),
                KeyBinding::new(SAVE_KEYS, SaveFile, Some(CONTEXT)),
                KeyBinding::new(USE_KEYS, UseUnsaved, Some(CONTEXT)),
                KeyBinding::new(LEAVE_KEYS, LeaveUnsaved, Some(CONTEXT)),
                KeyBinding::new(DELETE_KEYS, DeleteUnsaved, Some(CONTEXT)),
                KeyBinding::new("j", TreeDown, Some(TREE)),
                KeyBinding::new("down", TreeDown, Some(TREE)),
                KeyBinding::new("k", TreeUp, Some(TREE)),
                KeyBinding::new("up", TreeUp, Some(TREE)),
                KeyBinding::new("l", TreeOpen, Some(TREE)),
                KeyBinding::new("enter", TreeOpen, Some(TREE)),
                KeyBinding::new("h", TreeClose, Some(TREE)),
                KeyBinding::new("escape", TreeLeave, Some(TREE)),
            ]);
            cx.bind_keys(crate::keymap::jump_bindings(TREE));
            cx.bind_keys(crate::keymap::half_bindings(TREE));
            cx.bind_keys([
                KeyBinding::new("down", QuickNext, Some(QUICK)),
                KeyBinding::new("up", QuickPrev, Some(QUICK)),
                KeyBinding::new("enter", QuickPick, Some(QUICK)),
                KeyBinding::new("escape", QuickClose, Some(QUICK)),
                KeyBinding::new(WRAP_KEYS, ToggleWrap, Some(CONTEXT)),
                KeyBinding::new(MINIMAP_KEYS, ToggleMinimap, Some(CONTEXT)),
                KeyBinding::new(PROBLEMS_KEYS, ToggleProblems, Some(CONTEXT)),
                KeyBinding::new(CLOSE_KEYS, CloseFile, Some(CONTEXT)),
                KeyBinding::new("ctrl-shift-o", SymbolInFile, Some(CONTEXT)),
                KeyBinding::new("ctrl-t", SymbolInRepo, Some(CONTEXT)),
                KeyBinding::new(OUTLINE_KEYS, ToggleOutline, Some(CONTEXT)),
                KeyBinding::new("ctrl-pagedown", NextTab, Some(CONTEXT)),
                KeyBinding::new("ctrl-pageup", PrevTab, Some(CONTEXT)),
                KeyBinding::new("]", NextTab, Some(TREE)),
                KeyBinding::new("[", PrevTab, Some(TREE)),
                KeyBinding::new("ctrl-shift-pagedown", MoveTabRight, Some(CONTEXT)),
                KeyBinding::new("ctrl-shift-pageup", MoveTabLeft, Some(CONTEXT)),
                KeyBinding::new("f8", NextProblem, Some(CONTEXT)),
                KeyBinding::new("shift-f8", PrevProblem, Some(CONTEXT)),
                KeyBinding::new(PEEK_KEYS, PeekDefinition, Some(CONTEXT)),
                KeyBinding::new(REFS_KEYS, CloseReferences, Some(CONTEXT)),
                KeyBinding::new(PICK_REF_KEYS, PickReference, Some(CONTEXT)),
                KeyBinding::new(CHANGES_KEYS, ToggleChanges, Some(CONTEXT)),
                KeyBinding::new(CHANGED_KEYS, PickChanged, Some(CONTEXT)),
                KeyBinding::new("/", FindHere, Some(TREE)),
            ]);
        }
        Self::watch_unsaved(cx);
        drafts(cx).update(cx, |d, cx| {
            d.follow(engine.clone(), cx);
            d.add_row(&row, cx);
        });
        let (engine_kept, row_kept) = (engine.clone(), row.clone());
        cx.spawn(async move |this, cx| {
            let vim = match engine.call(Command::ConfigGet).await {
                Ok(Reply::Config(c)) => crate::keymap::editor_vim_from_config(&c),
                _ => false,
            };
            let reply = engine.call(Command::RowFolder { id: row.clone() }).await;
            let label = match engine.call(Command::RowGet { id: row }).await {
                Ok(Reply::Row(d)) => format!("{} {}", d.view.row.short_ref(), d.view.row.title),
                _ => String::new(),
            };
            let _ = this.update(cx, |v, cx| {
                v.label = label;
                if vim {
                    v.start_vim(cx);
                }
                match reply {
                    Ok(Reply::Folder { path, untrusted }) => {
                        v.root = Some(path);
                        v.untrusted = untrusted;
                        v.listen_diagnostics(cx);
                        v.rebuild_tree(cx);
                        v.load_changes(cx);
                    }
                    Ok(_) => v.error = Some("The engine sent no folder.".into()),
                    Err(e) if e.code == ErrorCode::NotFound => v.error = Some(e.message),
                    Err(e) => {
                        v.error = Some(format!("Could not open the row's folder: {}", e.message))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        let idle = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(60))
                    .await;
                // Also picks up files that appeared since.
                let tick = |v: &mut Self, cx: &mut Context<Self>| {
                    v.rebuild_tree(cx);
                    v.load_changes(cx);
                    if let Some(tx) = &v.recheck {
                        let _ = tx.send(());
                    }
                };
                if this.update(cx, tick).is_err() {
                    break;
                }
            }
        });
        // Unsaved edits outlive the tab as drafts; nothing is written without Ctrl+S.
        let release = cx.on_release(|v: &mut Self, cx| {
            // The engine stops the row's language servers.
            let (engine, row) = (v.engine.clone(), v.row.clone());
            cx.background_spawn(async move {
                let _ = engine.call(Command::LspStop { row }).await;
            })
            .detach();
            v.keep_draft(cx);
        });
        Self {
            id: cx.entity_id(),
            engine: engine_kept,
            row: row_kept,
            label: String::new(),
            root: None,
            untrusted: false,
            error: None,
            open: BTreeSet::new(),
            tree: Vec::new(),
            _tree_task: None,
            _load_task: None,
            selected: None,
            editor: None,
            note: None,
            tree_scroll: Default::default(),
            tree_focus: cx.focus_handle(),
            tree_cursor: 0,
            leave_to: None,
            lsp: LspState::NotStarted,
            doc: None,
            refs: None,
            refs_scroll: ScrollHandle::new(),
            dirty: false,
            base: Base::default(),
            left: Default::default(),
            disk_note: None,
            loads: 0,
            saving: None,
            queued: None,
            recheck: None,
            _watcher: None,
            _watch_task: None,
            _disk_task: None,
            version: 1,
            _editor_sub: None,
            endings: None,
            _idle: idle,
            _release: release,
            vim: None,
            _vim_keys: None,
            quick: None,
            focus_editor: false,
            tabs: Vec::new(),
            strip: Default::default(),
            wrap: false,
            minimap_on: true,
            minimap: files_minimap::Minimap::default(),
            edits: 0,
            symbols: Vec::new(),
            symbols_lsp: false,
            _symbols_task: None,
            outline: false,
            outline_scroll: ScrollHandle::new(),
            ruler: None,
            ruler_hits: None,
            diags: HashMap::new(),
            problems: false,
            problems_scroll: ScrollHandle::new(),
            _diag_task: None,
            peek: None,
            jumps: vim::Jumps::default(),
            jumping: false,
            changes: files_changes::Changes::default(),
        }
    }

    /// Demo steps only: opens the folders on the way to `rel`, then the file.
    #[cfg(all(debug_assertions, feature = "demo"))]
    pub fn open_rel(&mut self, rel: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        self.open_at(root.join(rel), None, window, cx);
    }

    /// A click on a tree row; a double click on a file keeps its tab (single clicks preview).
    fn click(&mut self, row: &TreeRow, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        if row.dir {
            if keep {
                return;
            }
            if !self.open.remove(&row.path) {
                self.open.insert(row.path.clone());
            }
            self.rebuild_tree(cx);
            cx.notify();
        } else if keep {
            self.keep_tab(&row.path, cx);
        } else {
            self.open_at(row.path.clone(), None, window, cx);
        }
    }

    fn keep_tab(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.iter_mut().find(|t| t.path == path) {
            t.preview = false;
            cx.notify();
        }
    }

    fn active_tab(&self) -> Option<usize> {
        let sel = self.selected.as_ref()?;
        self.tabs.iter().position(|t| &t.path == sel)
    }

    /// Switches to the tab `by` places along, wrapping round.
    fn step_tab(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.len() as isize;
        let Some(i) = self.active_tab().filter(|_| n > 1) else {
            return;
        };
        let to = (i as isize + by).rem_euclid(n) as usize;
        let path = self.tabs[to].path.clone();
        self.show_tab(path, window, cx);
    }

    /// Shows the file of a tab. Its text takes the keys.
    fn show_tab(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        match &self.editor {
            Some(e) if self.selected.as_ref() == Some(&path) => {
                e.update(cx, |e, cx| e.focus(window, cx))
            }
            _ => {
                self.focus_editor = true;
                self.open_at(path, None, window, cx);
            }
        }
    }

    fn move_tab(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(i) = self.active_tab() else {
            return;
        };
        let to = i.saturating_add_signed(by);
        if crate::tab_strip::shift(&mut self.tabs, i, to) {
            cx.notify();
        }
    }

    /// Closes tab `i`. Unsaved edits in it stay as a draft, as when the row detail closes (E6).
    fn close_tab(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if i >= self.tabs.len() {
            return;
        }
        let active = self.active_tab() == Some(i);
        if active {
            self.keep_draft(cx);
        }
        self.tabs.remove(i);
        if !active {
            return cx.notify();
        }
        match self.tabs.get(i.min(self.tabs.len().saturating_sub(1))) {
            Some(t) => {
                let path = t.path.clone();
                // The text had the keys: the next file gets them.
                let keyed = |e: &Entity<EditorState>| e.focus_handle(cx).is_focused(window);
                self.focus_editor |= self.editor.as_ref().is_some_and(keyed);
                self.open_at(path, None, window, cx);
            }
            None => {
                self.close_doc(cx);
                self.leave_file();
                self.selected = None;
                self.editor = None;
                self._editor_sub = None;
                self.endings = None;
                self.symbols.clear();
                self.ruler = None;
                self.peek = None;
                self.changes.view = None;
                cx.notify();
            }
        }
    }

    /// Remembers where the cursor is, before a jump away from it.
    fn remember(&mut self, cx: &App) {
        if self.jumping {
            return;
        }
        if let (Some(path), Some(e)) = (&self.selected, &self.editor) {
            self.jumps
                .push((path.clone(), e.read(cx).cursor_position()));
        }
    }

    /// Ctrl+O (`back`) or Ctrl+I: moves along the jump list.
    fn jump(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let here = match (&self.selected, &self.editor) {
            (Some(p), Some(e)) => (p.clone(), e.read(cx).cursor_position()),
            _ => return,
        };
        let to = if back {
            self.jumps.back(here)
        } else {
            self.jumps.forward()
        };
        if let Some((path, at)) = to {
            self.jumping = true;
            self.open_at(path, Some(At::Char(at)), window, cx);
            self.jumping = false;
        }
    }

    /// Gives the tree the keys; Esc there hands them to `back`.
    pub fn focus_tree(&mut self, back: gpui::FocusHandle, window: &mut Window, cx: &mut App) {
        self.leave_to = Some(back);
        window.focus(&self.tree_focus, cx);
    }

    fn show_tree_cursor(&self) {
        self.tree_scroll
            .scroll_to_item(self.tree_cursor, gpui::ScrollStrategy::Nearest);
    }

    fn tree_step(&mut self, by: isize, cx: &mut Context<Self>) {
        let last = self.tree.len().saturating_sub(1);
        self.tree_cursor = self.tree_cursor.saturating_add_signed(by).min(last);
        self.show_tree_cursor();
        cx.notify();
    }

    /// `l` or Enter: opens the folder or file under the cursor, as a click does; an open folder
    /// stays open.
    fn tree_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.tree.get(self.tree_cursor).cloned() else {
            return;
        };
        if !(row.dir && self.open.contains(&row.path)) {
            self.click(&row, false, window, cx);
        }
    }

    /// `h`: shuts the folder under the cursor, else moves to its parent folder.
    fn tree_close(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.tree.get(self.tree_cursor).cloned() else {
            return;
        };
        if row.dir && self.open.remove(&row.path) {
            self.rebuild_tree(cx);
        } else if let Some(i) =
            (self.tree.iter()).position(|r| Some(r.path.as_path()) == row.path.parent())
        {
            self.tree_cursor = i;
            self.show_tree_cursor();
        }
        cx.notify();
    }

    /// Opens `path` (showing it in the tree when under the folder), with the cursor at `at`.
    fn open_at(
        &mut self,
        path: PathBuf,
        at: Option<At>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = match &self.root {
            Some(root) => under_root(root, path),
            None => path,
        };
        let other = self.selected.as_ref() != Some(&path) || self.editor.is_none();
        if other || at.is_some() {
            self.remember(cx);
        }
        if other {
            // The text of a closed row goes back to where it is offered.
            if self.dirty && self.using(cx).is_none() {
                return self.confirm_leave(Then::Open(path, at), window, cx);
            }
            // Back to a tab: where its cursor was.
            let at = at.or_else(|| {
                let t = self.tabs.iter().find(|t| t.path == path)?;
                t.at.map(At::Char)
            });
            return self.load(&path, at, window, cx);
        }
        if let (Some(at), Some(editor)) = (at, &self.editor) {
            editor.update(cx, |e, cx| {
                let at = at.resolve(e.text());
                e.set_cursor_position(at, window, cx)
            });
        }
        cx.notify();
    }

    /// The cursor is kept on its row, wherever that is now.
    fn set_tree(&mut self, rows: Vec<TreeRow>) {
        let was = self.tree.get(self.tree_cursor).map(|r| r.path.clone());
        let at = (rows.iter()).position(|r| Some(&r.path) == was.as_ref());
        let at = at.unwrap_or(self.tree_cursor.min(rows.len().saturating_sub(1)));
        self.tree = rows;
        if at != self.tree_cursor {
            self.tree_cursor = at;
            self.show_tree_cursor();
        }
    }

    /// Reads the tree on the background executor, then shows it.
    fn rebuild_tree(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        let open = self.open.clone();
        self._tree_task = Some(cx.spawn(async move |this, cx| {
            let rows = cx
                .background_spawn(async move { tree_rows(&root, &open) })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.set_tree(rows);
                cx.notify();
            });
        }));
    }

    /// Opens `path`: a draft straight away, else read on the background executor.
    fn load(&mut self, path: &Path, at: Option<At>, window: &mut Window, cx: &mut Context<Self>) {
        self.put_down(cx);
        self.load_text(path, at, window, cx);
    }

    fn load_text(
        &mut self,
        path: &Path,
        at: Option<At>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::telemetry::ui(
            cx,
            "files.open",
            Some(path.display().to_string()),
            Value::Null,
        );
        if let Some(root) = &self.root {
            self.open.extend(
                path.ancestors()
                    .skip(1)
                    .take_while(|p| p.starts_with(root) && *p != root)
                    .map(Path::to_path_buf),
            );
            self.rebuild_tree(cx);
        }
        // The tab being left keeps its cursor.
        if let (Some(i), Some(e)) = (self.active_tab(), &self.editor) {
            self.tabs[i].at = Some(e.read(cx).cursor_position());
        }
        let active = self.active_tab();
        place_tab(&mut self.tabs, active, path, false);
        self.close_doc(cx);
        self.leave_file();
        self.watch(path, window, cx);
        self.selected = Some(path.to_path_buf());
        self._editor_sub = None;
        self.endings = None;
        self.editor = None;
        self.note = None;
        self.symbols.clear();
        self.ruler = None;
        self.ruler_hits = None;
        self.changes.view = None;
        self.changes.file = None;
        self.changes.gutter = None;
        let draft = drafts(cx).update(cx, |d, cx| {
            let used = d.used(self.id).filter(|(k, _)| k.0 == path);
            let used = used.map(|(_, d)| d.clone());
            used.or_else(|| d.take(path, &self.row, cx))
        });
        self.dirty = draft.is_some();
        if let Some(Draft { text, base, .. }) = draft {
            self._load_task = None;
            self.base = base;
            self.show(path, text, at, window, cx);
            return self.check_disk(window, cx);
        }
        self.note = Some("Opening…".into());
        let path = path.to_path_buf();
        self._load_task = Some(cx.spawn_in(window, async move |this, cx| {
            let p = path.clone();
            let read = cx
                .background_spawn(async move { files_disk::read_file(&p) })
                .await;
            let _ = this.update_in(cx, |v, window, cx| {
                match read {
                    Ok((text, bytes)) => {
                        v.base = Base::new(bytes);
                        v.show(&path, text, at, window, cx)
                    }
                    Err(e) => v.note = Some(e),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Puts `text` in a new editor for `path`, with the cursor at `at`.
    fn show(
        &mut self,
        path: &Path,
        text: String,
        at: Option<At>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let lang = language_for(path);
        let wrap = self.wrap;
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(lang)
                .soft_wrap(wrap)
                .default_value(text)
        });
        self._editor_sub = Some(cx.subscribe(&editor, |v, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                v.changed(cx);
            }
        }));
        self.endings = Some(line_endings::LineEndings::watch(&editor, window, cx));
        if let Some(at) = at {
            editor.update(cx, |e, cx| {
                let at = at.resolve(e.text());
                e.set_cursor_position(at, window, cx)
            });
        }
        if std::mem::take(&mut self.focus_editor) {
            editor.update(cx, |e, cx| e.focus(window, cx));
        }
        self.ruler = Some(editor.update(cx, |e, cx| {
            e.create_overview_ruler_decorations_collection(Vec::new(), cx)
        }));
        if let Some(v) = &mut self.vim {
            v.change_text();
        }
        self.editor = Some(editor);
        self.note = self
            .dirty
            .then(|| "Unsaved changes from before; Ctrl+S saves them.".into())
            .or_else(|| {
                let why = "Not UTF-8 text, so it is read only: saving would change it.";
                self.base.lossy.then(|| why.into())
            });
        self.version = 1;
        self.attach_lsp(window, cx);
        self.apply_diagnostics(cx);
        self.refresh_symbols(cx);
        self.load_file_changes(window, cx);
    }

    /// After an edit: mark the file unsaved and send the new text to the server.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.edits += 1;
        self.follow_use(cx);
        let dirty = self
            .editor
            .as_ref()
            .is_some_and(|e| self.base.edited(&e.read(cx).value()));
        if dirty != self.dirty {
            self.dirty = dirty;
            // An edited file keeps its tab.
            if let (true, Some(i)) = (dirty, self.active_tab()) {
                self.tabs[i].preview = false;
            }
            cx.notify();
        }
        self.refresh_symbols_soon(cx);
        self.send_text(cx);
    }

    /// Sends the editor's text to the file's server.
    fn send_text(&mut self, cx: &mut Context<Self>) {
        if let (LspState::Ready(client), Some(_), Some(editor)) =
            (&self.lsp, &self.doc, &self.editor)
        {
            self.version += 1;
            let text = editor.read(cx).value().to_string();
            cx.background_spawn(client.did_change(self.version, text))
                .detach();
        }
    }

    fn save(&mut self, _: &SaveFile, window: &mut Window, cx: &mut Context<Self>) {
        self.write(None, window, cx);
    }

    /// `:q` and Ctrl+F4: closes the open file's tab, and asks first when it has unsaved edits.
    fn close_file(&mut self, how: vim::Close, window: &mut Window, cx: &mut Context<Self>) {
        // The text of a closed row goes back to where it is offered.
        let mine = self.dirty && self.using(cx).is_none();
        match how {
            vim::Close::Ask if mine => self.confirm_leave(Then::Close, window, cx),
            vim::Close::Save if self.dirty => self.write(Some(Then::Close), window, cx),
            vim::Close::Drop if mine => {
                self.dirty = false;
                self.close_open(window, cx);
            }
            _ => self.close_open(window, cx),
        }
    }

    /// Closes the open file's tab. The next file, or the tree, takes the keys.
    fn close_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.active_tab() else {
            return;
        };
        self.focus_editor = self.tabs.len() > 1;
        if !self.focus_editor {
            window.focus(&self.tree_focus, cx);
        }
        self.close_tab(i, window, cx);
    }

    /// Asks before leaving a file with unsaved edits: save, drop them, or stay.
    fn confirm_leave(&mut self, then: Then, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .selected
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let go = |save: bool| {
                let (this, then) = (this.clone(), then.clone());
                move |window: &mut Window, cx: &mut App| {
                    window.close_dialog(cx);
                    let _ = this.update(cx, |v, cx| {
                        if save {
                            v.write(Some(then.clone()), window, cx);
                        } else {
                            v.dirty = false;
                            v.go(then.clone(), window, cx);
                        }
                    });
                }
            };
            let buttons = vec![
                Answer::cancel("files-leave-cancel"),
                Answer::new("files-leave-drop", "Don't save", 'd', go(false)).danger(),
                Answer::new("files-leave-save", "Save", 's', go(true)).primary(),
            ];
            let alert = alert
                .title(format!("Save changes to {name}?"))
                .description("Your edits are lost if you don't save them.");
            ask::answers(alert, buttons)
        });
    }

    /// Opens the file on its language server through the engine, which starts the server if
    /// needed, then hooks the editor up to it.
    fn attach_lsp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(path), Some(editor)) = (self.selected.clone(), self.editor.clone()) else {
            return;
        };
        if let Err(why) = lsp_allowed(self.untrusted) {
            self.lsp = LspState::Off(why.into());
            return;
        }
        if self.root.is_none() {
            return;
        }
        self.lsp = LspState::Starting("Starting the language server…".into());
        let text = editor.read(cx).value().to_string();
        let edits = self.edits;
        let (engine, row) = (self.engine.clone(), self.row.clone());
        let open = Command::LspOpen {
            row: row.clone(),
            path: path.clone(),
            text,
        };
        cx.spawn_in(window, async move |this, cx| {
            let reply = engine.call(open).await;
            let _ = this.update_in(cx, |v, _, cx| {
                let client = LspClient::new(engine, row, path.clone(), String::new());
                if v.selected.as_ref() != Some(&path) {
                    // Another file opened meanwhile: close this one on its server.
                    cx.background_spawn(client.did_close()).detach();
                    return;
                }
                v.lsp = match reply {
                    Ok(Reply::LspStatus(LspStatus {
                        server: Some(name),
                        note,
                    })) => {
                        v.note = note.or(v.note.take());
                        LspState::Ready(Arc::new(client.named(name)))
                    }
                    Ok(Reply::LspStatus(LspStatus { note: Some(n), .. })) => LspState::Off(n),
                    Ok(_) => LspState::NotStarted,
                    Err(e) => LspState::Failed(e.message),
                };
                v.hook_lsp(cx);
                // Typed, or read again from disk, while the server started.
                if v.edits != edits {
                    v.send_text(cx);
                }
                v.refresh_symbols(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Points the editor's go to definition and hover at the file's server.
    fn hook_lsp(&mut self, cx: &mut Context<Self>) {
        let (LspState::Ready(client), Some(path), Some(editor)) =
            (&self.lsp, self.selected.clone(), self.editor.clone())
        else {
            return;
        };
        let Ok(uri) = lsp::file_uri(&path) else {
            return;
        };
        self.doc = Some(uri.clone());
        let hooks = Rc::new(ServerHooks {
            client: client.clone(),
            uri,
        });
        let show = self.show_document_hook(path, cx);
        editor.update(cx, |e, _| {
            let l = e.lsp_mut();
            l.definition_provider = Some(hooks.clone());
            l.hover_provider = Some(hooks);
            l.show_document = Some(show);
        });
    }

    /// Opens a definition in another file here; the editor jumps within its own file itself.
    fn show_document_hook(
        &self,
        current: PathBuf,
        cx: &mut Context<Self>,
    ) -> gpui_component::input::ShowDocumentHandler {
        let this = cx.entity().downgrade();
        Rc::new(move |params, window, cx| {
            let Some(target) = lsp::uri_path(&params.uri) else {
                return false;
            };
            let same =
                target.to_string_lossy().to_lowercase() == current.to_string_lossy().to_lowercase();
            if same {
                return false;
            }
            crate::telemetry::ui(
                cx,
                "lsp.go_to",
                Some(target.display().to_string()),
                Value::Null,
            );
            let (this, at) = (this.clone(), params.selection.map(|r| At::Lsp(r.start)));
            window.defer(cx, move |window, cx| {
                let _ = this.update(cx, |v, cx| v.open_at(target, at, window, cx));
            });
            true
        })
    }

    /// Keeps the row's diagnostics by file as the engine sends them, and shows the open file's.
    fn listen_diagnostics(&mut self, cx: &mut Context<Self>) {
        let rx = self.engine.subscribe(Topics::of(&[Topic::Lsp]));
        let row = self.row.clone();
        self._diag_task = Some(cx.spawn(async move |this, cx| {
            while let Ok(ev) = rx.recv_async().await {
                if let Event::LspNote { row: r, path, note } = &ev
                    && *r == row
                {
                    let _ = this.update(cx, |v, cx| v.starting_note(path, note, cx));
                }
                let Event::LspDiagnostics {
                    row: r,
                    path,
                    diagnostics,
                } = ev
                else {
                    continue;
                };
                if r != row {
                    continue;
                }
                let list: Vec<lt::Diagnostic> =
                    serde_json::from_value(diagnostics).unwrap_or_default();
                let kept = this.update(cx, |v, cx| {
                    let path = match &v.root {
                        Some(root) => under_root(root, path),
                        None => path,
                    };
                    if list.is_empty() {
                        v.diags.remove(&path);
                    } else {
                        v.diags.insert(path, list);
                    }
                    v.apply_diagnostics(cx);
                    cx.notify();
                });
                if kept.is_err() {
                    break;
                }
            }
        }));
    }

    /// Says what the open file's server is doing while it starts.
    fn starting_note(&mut self, path: &Path, note: &str, cx: &mut Context<Self>) {
        if self.selected.as_deref() == Some(path)
            && let LspState::Starting(s) = &mut self.lsp
        {
            *s = note.into();
            cx.notify();
        }
    }

    /// Shows the open file's diagnostics as squiggles (with their message on hover).
    fn apply_diagnostics(&mut self, cx: &mut Context<Self>) {
        let (Some(path), Some(editor)) = (&self.selected, &self.editor) else {
            return;
        };
        let list = self.diags.get(path).cloned().unwrap_or_default();
        editor.update(cx, |e, cx| {
            let text = e.text().clone();
            let list = list.into_iter().map(|mut d| {
                let r = d.range;
                d.range =
                    lt::Range::new(lsp::from_lsp(&text, r.start), lsp::from_lsp(&text, r.end));
                gpui_base::input::Diagnostic::from(d)
            });
            if let Some(set) = e.diagnostics_mut() {
                set.reset(&text);
                set.extend(list);
            }
            cx.notify();
        });
        self.refresh_ruler(cx);
    }

    /// Marks on the scrollbar: search hits (middle), changed lines (left), diagnostics (right).
    fn refresh_ruler(&mut self, cx: &mut Context<Self>) {
        use gpui_base::input::DiagnosticSeverity as S;
        use gpui_component::input::{OverviewRulerDecoration as D, OverviewRulerLane as L};
        let (Some(editor), Some(ruler)) = (&self.editor, &self.ruler) else {
            return;
        };
        let theme = cx.theme().clone();
        let e = editor.read(cx);
        let mut marks: Vec<D> = Vec::new();
        let search = e.search_session();
        if search.is_active() {
            let hits = search.matcher.matched_ranges();
            marks.extend(hits.iter().take(5000).map(|r| {
                D::new(r.clone())
                    .with_lane(L::Center)
                    .with_color(theme.warning)
            }));
        }
        for (range, color) in self.changes.ruler(e.text(), &theme) {
            marks.push(D::new(range).with_lane(L::Left).with_color(color));
        }
        if let Some(diags) = e.diagnostics() {
            marks.extend(diags.iter().map(|d| {
                let color = match d.severity {
                    S::Error => theme.danger,
                    S::Warning => theme.warning,
                    S::Info | S::Hint => theme.info,
                };
                D::new(d.range.clone())
                    .with_lane(L::Right)
                    .with_color(color)
            }));
        }
        ruler.set(marks, cx);
    }

    /// Moves to the next (or previous) diagnostic in the file, wrapping round.
    fn step_problem(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.clone() else {
            return;
        };
        editor.update(cx, |e, cx| {
            let cur = e.cursor();
            let mut starts: Vec<usize> = e
                .diagnostics()
                .map(|d| d.iter().map(|d| d.range.start).collect())
                .unwrap_or_default();
            starts.sort_unstable();
            let to = if forward {
                starts.iter().find(|s| **s > cur).or(starts.first())
            } else {
                starts.iter().rev().find(|s| **s < cur).or(starts.last())
            };
            if let Some(&to) = to {
                let at = e.text().offset_to_position(to);
                e.set_cursor_position(at, window, cx);
                e.focus(window, cx);
            }
        });
    }

    fn close_doc(&mut self, cx: &mut Context<Self>) {
        if let (LspState::Ready(client), Some(_)) = (&self.lsp, self.doc.take()) {
            cx.background_spawn(client.did_close()).detach();
        }
    }

    fn find_references(&mut self, _: &FindReferences, _: &mut Window, cx: &mut Context<Self>) {
        let (LspState::Ready(client), Some(editor), Some(uri)) =
            (&self.lsp, &self.editor, &self.doc)
        else {
            return;
        };
        let e = editor.read(cx);
        let at = lsp::to_lsp(e.text(), e.text().offset_to_position(e.cursor()));
        crate::telemetry::ui(cx, "lsp.references", Some(uri.to_string()), Value::Null);
        let f = client.references(uri.clone(), at);
        self.refs = Some(Refs::Loading);
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move { f.await.map(|locs| ref_hits(&locs)) })
                .await;
            let _ = this.update(cx, |v, cx| {
                let p = match &found {
                    Ok(h) => json!({ "found": h.len() }),
                    Err(e) => json!({ "error": e }),
                };
                crate::telemetry::ui(cx, "lsp.references_result", None, p);
                v.refs = Some(match found {
                    Ok(hits) => Refs::Found(hits),
                    Err(e) => Refs::Failed(e),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Vim keys run ahead of the editor's own key bindings, while the editor has focus.
    pub(crate) fn start_vim(&mut self, cx: &mut Context<Self>) {
        self.vim = Some(vim::Vim::default());
        let this = cx.entity().downgrade();
        self._vim_keys = Some(cx.intercept_keystrokes(move |ev, window, cx| {
            let _ = this.update(cx, |v, cx| v.vim_key(&ev.keystroke, window, cx));
        }));
    }

    #[cfg(test)]
    pub(crate) fn open_for_test(
        &mut self,
        root: &Path,
        rel: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.root = Some(root.to_owned());
        self.open_at(root.join(rel), None, window, cx);
        self.start_vim(cx);
    }

    #[cfg(test)]
    pub(crate) fn root_for_test(&mut self, root: &Path, cx: &mut Context<Self>) {
        self.root = Some(root.to_owned());
        self.rebuild_tree(cx);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn focus_for_test(&self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.editor.clone().unwrap();
        editor.update(cx, |e, cx| e.focus(window, cx));
    }

    #[cfg(test)]
    pub(crate) fn type_for_test(&self, t: &str, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.editor.clone().unwrap();
        editor.update(cx, |e, cx| e.replace(t.to_owned(), window, cx));
    }

    #[cfg(test)]
    pub(crate) fn text_for_test(&self, cx: &App) -> String {
        self.editor.as_ref().unwrap().read(cx).value().to_string()
    }

    fn editor_keyed(&self, window: &Window, cx: &App) -> bool {
        let editor = self.editor.iter();
        { editor }.any(|e| e.focus_handle(cx).is_focused(window))
    }

    /// In normal mode the editor takes no typing; vim edits it instead.
    fn vim_holds_keys(&self) -> bool {
        vim_editor::holds_keys(self.vim.as_ref())
    }

    fn vim_key(&mut self, ks: &gpui::Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(vim), Some(editor)) = (self.vim.as_mut(), self.editor.clone()) else {
            return;
        };
        let m = &ks.modifiers;
        let focused = editor.focus_handle(cx).is_focused(window);
        let ctrl = m.control && !(m.alt || m.shift || m.platform) && focused;
        match (ks.key.as_str(), vim.mode == vim::Mode::Insert) {
            // The jump list, ahead of the app's own Ctrl+O.
            ("o" | "i", false) if ctrl && !vim.awaits_pane() => {
                cx.stop_propagation();
                return self.jump(ks.key == "o", window, cx);
            }
            // As in vim, ahead of the editor's Replace.
            ("h", true) if ctrl => {
                cx.stop_propagation();
                return window.dispatch_action(Box::new(Backspace), cx);
            }
            _ => {}
        }
        let Some(out) = vim_editor::press(vim, &editor, ks, "Files > Vim", window, cx) else {
            return;
        };
        if out.jump {
            self.remember(cx);
        }
        match out.ask {
            Some(vim::Ask::Definition) => {
                self.remember(cx);
                window.dispatch_action(Box::new(GoToDefinition), cx);
            }
            Some(vim::Ask::References) => self.find_references(&FindReferences, window, cx),
            Some(vim::Ask::Hover) => editor.update(cx, |e, cx| e.show_hover(window, cx)),
            None => {}
        }
        let (save, close) = (out.save, out.close);
        if let Some(c) = &out.unknown {
            self.note = Some(vim_editor::unknown(c));
        }
        if let Some(e) = &self.endings {
            e.hold(cx);
        }
        let edits = vim_editor::carry_out(out, &editor, !self.read_only(), window, cx);
        if edits {
            self.changed(cx);
        }
        if save {
            self.save(&SaveFile, window, cx);
        }
        if let Some(how) = close {
            self.close_file(how, window, cx);
        }
        cx.notify();
    }

    /// Ctrl+P: opens the quick open box and lists the folder's files off the UI thread.
    fn quick_open(&mut self, _: &QuickOpen, window: &mut Window, cx: &mut Context<Self>) {
        self.open_quick(false, window, cx);
    }

    /// Ctrl+Shift+F: the same box, searching the files' text.
    fn find_in_files(&mut self, _: &FindInFiles, window: &mut Window, cx: &mut Context<Self>) {
        self.open_quick(true, window, cx);
    }

    fn open_quick(&mut self, text: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        match &self.quick {
            Some(q) if q.text == text && q.sym.is_none() => {
                return q.input.update(cx, |i, cx| i.focus(window, cx));
            }
            // The other mode: start again, but keep where Esc goes back to.
            Some(_) => {
                let back = self.quick.take().and_then(|q| q.back);
                window.focus(back.as_ref().unwrap_or(&self.tree_focus), cx);
            }
            None => {}
        }
        let (event, hint) = if text {
            ("files.find_in_files", "Find in files")
        } else {
            ("files.quick_open", "Go to a file by name")
        };
        crate::telemetry::ui(cx, event, None, Value::Null);
        let back = window.focused(cx);
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        input.update(cx, |i, cx| i.focus(window, cx));
        let sub = cx.subscribe(&input, |v, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                v.quick_rank(cx);
            }
        });
        let list = cx.spawn(async move |this, cx| {
            let files = cx
                .background_spawn(async move { quick_open::list_files(&root, &SKIP) })
                .await;
            let _ = this.update(cx, |v, cx| {
                if let Some(q) = &mut v.quick {
                    q.files = Some(Arc::new(files));
                }
                v.quick_rank(cx);
            });
        });
        self.quick = Some(Quick {
            text,
            input,
            files: None,
            hits: Vec::new(),
            found: Vec::new(),
            searching: false,
            cursor: 0,
            back,
            scroll: ScrollHandle::new(),
            _sub: sub,
            _list: list,
            sym: None,
            _rank: None,
        });
        cx.notify();
    }

    /// Ranks the files against the box's text off the UI thread; a newer query drops an older one.
    fn quick_rank(&mut self, cx: &mut Context<Self>) {
        if self.quick.as_ref().is_some_and(|q| q.sym.is_some()) {
            return self.sym_rank(cx);
        }
        let Some(q) = &mut self.quick else {
            return;
        };
        let Some(files) = q.files.clone() else {
            return;
        };
        let query = q.input.read(cx).value().to_string();
        if q.text {
            let Some(root) = self.root.clone() else {
                return;
            };
            // One letter matches nearly every line: wait for a second.
            q.searching = query.chars().count() >= 2;
            if !q.searching {
                q.found.clear();
                q._rank = None;
                return cx.notify();
            }
            q._rank = Some(cx.spawn(async move |this, cx| {
                let found = cx
                    .background_spawn(async move {
                        quick_open::find_in_files(&root, &files, &query, quick_open::MAX_FOUND)
                    })
                    .await;
                let _ = this.update(cx, |v, cx| {
                    if let Some(q) = &mut v.quick {
                        q.found = found;
                        q.searching = false;
                        q.cursor = 0;
                        q.scroll.scroll_to_item(0);
                    }
                    cx.notify();
                });
            }));
            return cx.notify();
        }
        q._rank = Some(cx.spawn(async move |this, cx| {
            let hits = cx
                .background_spawn(
                    async move { quick_open::rank(&files, &query, quick_open::SHOWN) },
                )
                .await;
            let _ = this.update(cx, |v, cx| {
                if let Some(q) = &mut v.quick {
                    q.hits = hits;
                    q.cursor = 0;
                    q.scroll.scroll_to_item(0);
                }
                cx.notify();
            });
        }));
    }

    fn quick_step(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(q) = &mut self.quick {
            let shown = match &q.sym {
                Some(s) => s.picks.len(),
                None if q.text => q.found.len(),
                None => q.hits.len(),
            };
            let last = shown.saturating_sub(1);
            q.cursor = q.cursor.saturating_add_signed(by).min(last);
            q.scroll.scroll_to_item(q.cursor);
            cx.notify();
        }
    }

    /// Opens match `i` (the highlighted one when `None`) in the editor and gives it the keys.
    fn quick_pick(&mut self, i: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick.as_ref().is_some_and(|q| q.sym.is_some()) {
            return self.sym_pick(i, window, cx);
        }
        let (Some(q), Some(root)) = (&self.quick, self.root.clone()) else {
            return;
        };
        let i = i.unwrap_or(q.cursor);
        let (rel, at) = if q.text {
            let Some(f) = q.found.get(i) else {
                return;
            };
            (&f.rel, Some(At::Char(lt::Position::new(f.line, f.col))))
        } else {
            let Some(hit) = q.hits.get(i) else {
                return;
            };
            (&hit.rel, None)
        };
        let path = rel.split('/').fold(root, |p, s| p.join(s));
        self.quick = None;
        match &self.editor {
            Some(e) if self.selected.as_ref() == Some(&path) => {
                e.update(cx, |e, cx| e.focus(window, cx))
            }
            _ => self.focus_editor = true,
        }
        self.open_at(path, at, window, cx);
    }

    fn quick_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let back = self.quick.take().and_then(|q| q.back);
        window.focus(back.as_ref().unwrap_or(&self.tree_focus), cx);
        cx.notify();
    }

    fn render_quick(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let q = self.quick.as_ref()?;
        if q.sym.is_some() {
            return self.render_sym_quick(cx);
        }
        let theme = cx.theme().clone();
        let strong = gpui::HighlightStyle {
            font_weight: Some(gpui::FontWeight::BOLD),
            color: Some(theme.link),
            ..Default::default()
        };
        let mut list = v_flex()
            .id("files-quick-list")
            .max_h(px(360.0))
            .overflow_y_scroll()
            .track_scroll(&q.scroll);
        let line = |i: usize| {
            div()
                .id(("quick", i))
                .flex_none()
                .px_3()
                .py_0p5()
                .text_sm()
                .truncate()
                .cursor_pointer()
                .when(i == q.cursor, |d| d.bg(theme.accent))
                .hover(|s| s.bg(theme.secondary_hover))
        };
        if q.text {
            for (i, f) in q.found.iter().enumerate() {
                let text = gpui::StyledText::new(f.text.clone()).with_highlights(
                    [(f.at.clone(), strong)]
                        .into_iter()
                        .filter(|(r, _)| !r.is_empty()),
                );
                list = list.child(
                    line(i)
                        .flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_none()
                                .text_color(theme.muted_foreground)
                                .child(format!("{}:{}", f.rel, f.line + 1)),
                        )
                        .child(div().min_w_0().truncate().child(text))
                        .on_click(cx.listener(move |v, _, w, cx| v.quick_pick(Some(i), w, cx))),
                );
            }
        } else {
            for (i, hit) in q.hits.iter().enumerate() {
                let runs = hit.at.iter().map(|&b| {
                    let len = hit.rel[b..].chars().next().map_or(1, char::len_utf8);
                    (b..b + len, strong)
                });
                let text = gpui::StyledText::new(hit.rel.clone()).with_highlights(runs);
                list = list.child(
                    line(i)
                        .child(text)
                        .on_click(cx.listener(move |v, _, w, cx| v.quick_pick(Some(i), w, cx))),
                );
            }
        }
        let typed = q.input.read(cx).value().chars().count();
        let empty = match (&q.files, q.text) {
            (None, _) => Some("Listing files…".to_owned()),
            (Some(_), false) if q.hits.is_empty() => Some("No file matches.".to_owned()),
            (Some(_), true) if typed < 2 => Some("Type two or more letters.".to_owned()),
            (Some(_), true) if q.searching => Some("Searching…".to_owned()),
            (Some(_), true) if q.found.is_empty() => Some("No file has that text.".to_owned()),
            (Some(_), true) if q.found.len() >= quick_open::MAX_FOUND => Some(format!(
                "The first {} lines. Type more to narrow it down.",
                quick_open::MAX_FOUND
            )),
            _ => None,
        };
        let panel = v_flex()
            .key_context("QuickOpen")
            .occlude()
            .w(px(560.0))
            .max_w_full()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .shadow_lg()
            .child(div().p_2().child(Input::new(&q.input).small()))
            .children(empty.map(|t| {
                div()
                    .px_3()
                    .pb_2()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(t)
            }))
            .child(list.pb_1());
        let overlay = h_flex()
            .absolute()
            .top_2()
            .left_0()
            .right_0()
            .justify_center()
            .child(panel);
        Some(overlay.into_any_element())
    }

    fn lsp_status(&self) -> Option<String> {
        self.selected.as_ref()?;
        Some(match &self.lsp {
            LspState::NotStarted => return None,
            LspState::Off(s) | LspState::Failed(s) | LspState::Starting(s) => s.clone(),
            LspState::Ready(c) => {
                format!(
                    "{}: F12 or Ctrl+click: go to definition. Shift+F12: find references. Alt+F12: peek. F8: next problem. Ctrl+P: open a file. Ctrl+F: find in file. Ctrl+Shift+F: find in all files.",
                    c.name
                )
            }
        })
    }

    fn rel<'a>(&self, p: &'a Path) -> std::borrow::Cow<'a, str> {
        match &self.root {
            Some(root) => p.strip_prefix(root).unwrap_or(p).to_string_lossy(),
            None => p.to_string_lossy(),
        }
    }

    fn pick_reference(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Refs::Found(hits)) = &self.refs else {
            return;
        };
        let item = |h: &RefHit| {
            let (me, h) = (cx.entity().downgrade(), h.clone());
            crate::link_picker::Item {
                label: format!("{}:{}  {}", self.rel(&h.path), h.at.line + 1, h.line.trim()),
                does: std::rc::Rc::new(move |w, cx| {
                    let at = Some(At::Lsp(h.at));
                    let _ = me.update(cx, |v, cx| {
                        v.focus_editor = true;
                        v.open_at(h.path.clone(), at, w, cx)
                    });
                }),
            }
        };
        let items: Vec<_> = hits.iter().map(item).collect();
        if !items.is_empty() {
            crate::link_picker::open_titled("References", items, true, window, cx);
        }
    }

    fn render_refs(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let refs = self.refs.as_ref()?;
        let theme = cx.theme().clone();
        let head = match refs {
            Refs::Loading => "Finding references…".to_string(),
            Refs::Failed(e) => format!("Could not find references: {e}"),
            Refs::Found(h) if h.is_empty() => "No references.".into(),
            Refs::Found(h) => {
                let key = crate::keymap::display_keys(PICK_REF_KEYS);
                format!("{} references ({key} picks one)", h.len())
            }
        };
        let mut list = v_flex();
        if let Refs::Found(hits) = refs {
            for (i, hit) in hits.iter().enumerate() {
                let h = hit.clone();
                let place = format!("{}:{}", self.rel(&hit.path), hit.at.line + 1);
                list = list.child(
                    h_flex()
                        .id(("ref", i))
                        .gap_3()
                        .px_3()
                        .py_0p5()
                        .text_sm()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.secondary_hover))
                        .child(div().flex_none().text_color(theme.link).child(place))
                        .child(
                            div()
                                .truncate()
                                .text_color(theme.muted_foreground)
                                .child(hit.line.trim().to_string()),
                        )
                        .on_click(cx.listener(move |v, _, window, cx| {
                            v.open_at(h.path.clone(), Some(At::Lsp(h.at)), window, cx)
                        })),
                );
            }
        }
        let close = close_button("refs-close", REFS_KEYS).on_click(cx.listener(|v, _, _, cx| {
            v.refs = None;
            cx.notify();
        }));
        Some(self.bottom_panel("files-refs", close, head, list, &self.refs_scroll, cx))
    }
}

/// "Close" with its key, for a panel under the editor.
fn close_button(id: &'static str, keys: &str) -> Button {
    Button::new(id)
        .debug_selector(move || id.into())
        .label("Close")
        .ghost()
        .xsmall()
        .child(crate::keymap::key_hint(&crate::keymap::display_keys(keys)))
}

/// The hits for a references reply, each with its line's text.
fn ref_hits(locs: &[lt::Location]) -> Vec<RefHit> {
    let mut files: HashMap<PathBuf, Vec<String>> = HashMap::new();
    locs.iter()
        .filter_map(|l| {
            let path = lsp::uri_path(&l.uri)?;
            let lines = files.entry(path.clone()).or_insert_with(|| {
                read_text(&path)
                    .map(|t| t.lines().map(str::to_string).collect())
                    .unwrap_or_default()
            });
            let line = lines
                .get(l.range.start.line as usize)
                .cloned()
                .unwrap_or_default();
            Some(RefHit {
                path,
                at: l.range.start,
                line,
            })
        })
        .collect()
}

/// How a file's icon is tinted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tint {
    Code,
    Data,
    Doc,
    Plain,
}

/// The tree icon for a file or folder named `name`, by its extension.
pub fn file_icon(name: &str, dir: bool, open: bool) -> (gpui_kit_assets::IconName, Tint) {
    use gpui_kit_assets::IconName as I;
    if dir {
        return (if open { I::FolderOpen } else { I::Folder }, Tint::Plain);
    }
    let lower = name.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map_or("", |(_, e)| e);
    match ext {
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "rs" | "cs" | "py" | "go" | "java" | "rb"
        | "c" | "cpp" | "h" | "css" | "scss" | "html" | "vue" | "svelte" | "sql" => {
            (I::FileCode, Tint::Code)
        }
        "json" | "jsonc" | "json5" => (I::FileBraces, Tint::Data),
        "yml" | "yaml" | "toml" | "ini" | "xml" | "config" | "props" | "csproj" | "sln" => {
            (I::FileCog, Tint::Data)
        }
        "md" | "mdx" | "txt" | "rst" => (I::FileText, Tint::Doc),
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "ico" | "webp" => (I::FileImage, Tint::Doc),
        "lock" => (I::FileLock, Tint::Plain),
        "sh" | "ps1" | "bat" | "cmd" => (I::FileTerminal, Tint::Code),
        _ if lower.starts_with(".env") || lower.starts_with(".git") || lower.ends_with("rc") => {
            (I::FileCog, Tint::Plain)
        }
        _ => (I::File, Tint::Plain),
    }
}

impl FilesView {
    fn render_tree_row(
        &self,
        i: usize,
        keyed: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let row = self.tree.get(i)?.clone();
        let theme = cx.theme().clone();
        let name = row
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let open = self.open.contains(&row.path);
        let chevron = match (row.dir, open) {
            (true, true) => Some(gpui_kit_assets::IconName::ChevronDown),
            (true, false) => Some(gpui_kit_assets::IconName::ChevronRight),
            _ => None,
        };
        let (icon, tint) = file_icon(&name, row.dir, open);
        let tint = match tint {
            Tint::Code => theme.info,
            Tint::Data => theme.warning,
            Tint::Doc => theme.success,
            Tint::Plain => theme.muted_foreground,
        };
        let picked = self.selected.as_ref() == Some(&row.path);
        let here = self.tree_cursor == i;
        let mark = self
            .changes
            .tree_mark(&self.rel(&row.path).replace('\\', "/"), row.dir, &theme);

        Some(
            h_flex()
                .id(("file", i))
                .debug_selector(move || format!("file-row-{i}"))
                .w_full()
                // The list needs every row to be as high as the first.
                .flex_none()
                .h(gpui::rems(1.5))
                .gap_1()
                .pl(px(4.0 + 14.0 * row.depth as f32))
                .pr_2()
                .text_sm()
                .cursor_pointer()
                .when(picked, |d| d.bg(theme.accent))
                .map(|d| crate::theme::keyboard_cursor(d, here, keyed, cx))
                .hover(|s| s.bg(theme.secondary_hover))
                .child(div().flex_none().w(px(14.0)).children(
                    chevron.map(|c| Icon::new(c).xsmall().text_color(theme.muted_foreground)),
                ))
                .child(Icon::new(icon).small().text_color(tint))
                .when(row.ignored, |d| d.text_color(theme.muted_foreground))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when_some(mark.as_ref(), |d, (_, c)| d.text_color(*c))
                        .child(SharedString::from(name)),
                )
                .children(mark.map(|(m, c)| div().flex_none().text_xs().text_color(c).child(m)))
                .on_click(cx.listener(move |v, ev: &gpui::ClickEvent, window, cx| {
                    v.tree_cursor = i;
                    v.click(&row, ev.click_count() > 1, window, cx)
                }))
                .into_any_element(),
        )
    }
}

impl Render for FilesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let muted = |t: String| {
            div()
                .p_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(t)
        };
        if self.root.is_none() {
            let text = match &self.error {
                Some(e) => e.clone(),
                None => "Getting the row's folder ready…".into(),
            };
            return div().size_full().child(muted(text)).into_any_element();
        }
        let body = match (&self.editor, &self.note) {
            (Some(state), _) => {
                let block = self.vim_holds_keys().then(|| vim_editor::block(state));
                let main = self.render_diff(cx).unwrap_or_else(|| {
                    Editor::new(state)
                        .readonly(self.read_only() || self.vim_holds_keys())
                        .bordered(false)
                        .h_full()
                        .into_any_element()
                });
                let plain = self.changes.view.is_none();
                let sticky = plain.then(|| self.render_sticky(cx)).flatten();
                let minimap = plain.then(|| self.render_minimap(cx)).flatten();
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_start()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .relative()
                            .when(self.vim_holds_keys(), |d| d.key_context(vim_editor::NORMAL))
                            .map(|d| match &self.endings {
                                Some(e) => e.around(d),
                                None => d,
                            })
                            .child(main)
                            .children(block)
                            .children(sticky),
                    )
                    .children(minimap)
                    .children(self.render_outline(cx))
                    .into_any_element()
            }
            (None, Some(n)) => muted(n.clone()).into_any_element(),
            (None, None) => {
                muted("Pick a file on the left, press Ctrl+P to open one by name, Ctrl+Shift+F to find text in every file, or Ctrl+T to go to a symbol.".into())
                    .into_any_element()
            }
        };
        // New search matches: the scrollbar marks follow, after this frame.
        if let Some(e) = &self.editor {
            let s = e.read(cx).search_session();
            let hits = s.is_active().then(|| s.matcher.matched_ranges());
            let same = match (&hits, &self.ruler_hits) {
                (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                (a, b) => a.is_none() && b.is_none(),
            };
            if !same {
                self.ruler_hits = hits;
                cx.defer_in(window, |v, _, cx| v.refresh_ruler(cx));
            }
        }
        self.sync_diff_scroll(cx);
        let status = self
            .selected
            .clone()
            .filter(|_| self.editor.is_some())
            .map(|path| {
                let msg = self
                    .disk_note
                    .clone()
                    .or_else(|| self.note.clone())
                    .or_else(|| self.lsp_status());
                let button = |id: &'static str, label: String, on: bool, keys: &str| {
                    Button::new(id)
                        .debug_selector(move || id.into())
                        .flex_none()
                        .label(label)
                        .ghost()
                        .xsmall()
                        .selected(on)
                        .child(crate::keymap::key_hint(&crate::keymap::display_keys(keys)))
                };
                let problems = self.diags.values().map(Vec::len).sum::<usize>();
                // The path keeps a line of its own when the buttons leave it no room.
                let line = h_flex()
                    .flex_wrap()
                    .gap_x_2()
                    .child(self.render_breadcrumbs(&path, cx))
                    .when(self.read_only(), |d| {
                        d.child(div().text_color(theme.muted_foreground).child("Read only"))
                    })
                    .when(self.changes.files.contains_key(&self.rel(&path).replace('\\', "/")), |d| {
                        d.child(
                            button("files-diff", self.changes.mode_label().into(), self.changes.mode.is_some(), CHANGES_KEYS)
                                .tooltip("Show the PR's changes to this file: inline, side by side, or off")
                                .on_click(cx.listener(|v, _, w, cx| v.toggle_changes(w, cx))),
                        )
                    })
                    .when(problems > 0 || matches!(self.lsp, LspState::Ready(_)), |d| {
                        d.child(
                            button("files-problems", format!("Problems {problems}"), self.problems, PROBLEMS_KEYS)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.problems = !v.problems;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        button("files-outline", "Outline".into(), self.outline, OUTLINE_KEYS)
                            .on_click(cx.listener(|v, _, _, cx| v.toggle_outline(cx))),
                    )
                    .child(
                        button("files-wrap", "Wrap".into(), self.wrap, WRAP_KEYS)
                            .on_click(cx.listener(|v, _, w, cx| v.toggle_wrap(w, cx))),
                    )
                    .child(
                        button("files-map", "Minimap".into(), self.minimap_on, MINIMAP_KEYS)
                            .tooltip("Show the whole file small beside the code, when there is room")
                            .on_click(cx.listener(|v, _, _, cx| v.toggle_minimap(cx))),
                    )
                    .children(self.vim.as_ref().map(|v| {
                        div()
                            .flex_none()
                            .font_family(theme.mono_font_family.clone())
                            .child(v.label())
                    }));
                // The message wraps: an install command cut short is no use.
                v_flex()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(line)
                    .children(msg.map(|m| div().text_color(theme.muted_foreground).child(m)))
            });
        let tabs = self.render_tabs(cx);
        let offer = self.render_offer(cx);
        let peek = self.render_peek(cx);
        let refs = self.render_refs(cx);
        let problems = self.render_problems(cx);
        let quick = self.render_quick(cx);
        let changed = self.render_changed_list(cx);
        h_flex()
            .size_full()
            .items_start()
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::find_references))
            .on_action(cx.listener(Self::save))
            .on_action(cx.listener(Self::use_unsaved))
            .on_action(
                cx.listener(|v, _: &crate::keymap::FocusPaneLeft, window, cx| {
                    match v.editor_keyed(window, cx) {
                        true => window.focus(&v.tree_focus, cx),
                        false => cx.propagate(),
                    }
                    cx.notify();
                }),
            )
            .on_action(
                cx.listener(|v, _: &crate::keymap::FocusPaneRight, window, cx| {
                    match v.editor.clone().filter(|_| v.tree_focus.is_focused(window)) {
                        Some(e) => e.update(cx, |e, cx| e.focus(window, cx)),
                        None => cx.propagate(),
                    }
                    cx.notify();
                }),
            )
            .on_action(cx.listener(Self::leave_unsaved))
            .on_action(cx.listener(Self::delete_unsaved))
            .on_action(cx.listener(Self::quick_open))
            .on_action(cx.listener(Self::find_in_files))
            .on_action(cx.listener(|v, _: &QuickNext, _, cx| v.quick_step(1, cx)))
            .on_action(cx.listener(|v, _: &QuickPrev, _, cx| v.quick_step(-1, cx)))
            .on_action(cx.listener(|v, _: &QuickPick, w, cx| v.quick_pick(None, w, cx)))
            .on_action(cx.listener(|v, _: &QuickClose, w, cx| v.quick_close(w, cx)))
            .on_action(cx.listener(|v, _: &TreeDown, _, cx| v.tree_step(1, cx)))
            .on_action(cx.listener(|v, _: &TreeUp, _, cx| v.tree_step(-1, cx)))
            .on_action(cx.listener(|v, _: &TreeOpen, w, cx| v.tree_open(w, cx)))
            .on_action(cx.listener(|v, _: &TreeClose, _, cx| v.tree_close(cx)))
            .on_action(cx.listener(|v, _: &TreeLeave, w, cx| {
                if let Some(back) = v.leave_to.clone() {
                    w.focus(&back, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &ToggleWrap, w, cx| v.toggle_wrap(w, cx)))
            .on_action(cx.listener(|v, _: &ToggleMinimap, _, cx| v.toggle_minimap(cx)))
            .on_action(cx.listener(|v, _: &SymbolInFile, w, cx| v.open_symbols(false, w, cx)))
            .on_action(cx.listener(|v, _: &SymbolInRepo, w, cx| v.open_symbols(true, w, cx)))
            .on_action(cx.listener(|v, _: &ToggleOutline, _, cx| v.toggle_outline(cx)))
            .on_action(cx.listener(|v, _: &NextTab, w, cx| v.step_tab(1, w, cx)))
            .on_action(cx.listener(|v, _: &PrevTab, w, cx| v.step_tab(-1, w, cx)))
            .on_action(cx.listener(|v, _: &MoveTabLeft, _, cx| v.move_tab(-1, cx)))
            .on_action(cx.listener(|v, _: &MoveTabRight, _, cx| v.move_tab(1, cx)))
            .on_action(cx.listener(|v, _: &NextProblem, w, cx| v.step_problem(true, w, cx)))
            .on_action(cx.listener(|v, _: &PrevProblem, w, cx| v.step_problem(false, w, cx)))
            .on_action(cx.listener(|v, _: &ToggleProblems, _, cx| {
                v.problems = !v.problems;
                cx.notify();
            }))
            .on_action(cx.listener(|v, _: &PeekDefinition, w, cx| v.peek_definition(w, cx)))
            .on_action(cx.listener(|v, _: &CloseReferences, _, cx| {
                v.refs = None;
                cx.notify();
            }))
            .on_action(cx.listener(|v, _: &ToggleChanges, w, cx| v.toggle_changes(w, cx)))
            .on_action(cx.listener(|v, _: &PickChanged, w, cx| v.pick_changed(w, cx)))
            .on_action(cx.listener(|v, _: &PickReference, w, cx| v.pick_reference(w, cx)))
            .on_action(cx.listener(|v, _: &CloseFile, w, cx| v.close_file(vim::Close::Ask, w, cx)))
            .on_action(cx.listener(|v, _: &FindHere, w, cx| v.find_here(w, cx)))
            .child(
                v_flex()
                    .track_focus(&self.tree_focus)
                    .key_context(TREE)
                    .map(|d| {
                        crate::keymap::on_jumps(d, cx, |v, j, _, cx| v.tree_step(j.delta(), cx))
                    })
                    .w(px(260.0))
                    .h_full()
                    .flex_none()
                    .border_r_1()
                    .border_color(theme.border)
                    .children(changed)
                    .child(crate::hover_scroll::hover_scroll_rows(
                        "files-tree",
                        &self.tree_scroll,
                        // Only the rows in view are built: a repo can have thousands open.
                        gpui::uniform_list(
                            "files-tree",
                            self.tree.len(),
                            cx.processor(|v, rows: std::ops::Range<usize>, window, cx| {
                                let keyed = v.tree_focus.is_focused(window);
                                rows.filter_map(|i| v.render_tree_row(i, keyed, cx))
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .py_1(),
                    )),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .relative()
                    .children(tabs)
                    .children(status)
                    .children(offer)
                    .child(body)
                    .children(peek)
                    .children(refs)
                    .children(problems)
                    .children(quick),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tree_lists_folders_first_skips_build_output_and_opens_on_request() {
        let root = std::env::temp_dir().join(format!("pabrica-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["src", "target", ".git", "docs"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        for f in ["src/main.rs", "README.md", "b.txt"] {
            std::fs::write(root.join(f), "x").unwrap();
        }
        let names = |rows: Vec<TreeRow>| -> Vec<String> {
            rows.iter()
                .map(|r| {
                    format!(
                        "{}{}",
                        " ".repeat(r.depth),
                        r.path.file_name().unwrap().to_string_lossy()
                    )
                })
                .collect()
        };
        assert_eq!(
            names(tree_rows(&root, &BTreeSet::new())),
            ["docs", "src", "b.txt", "README.md"]
        );
        let open = BTreeSet::from([root.join("src")]);
        assert_eq!(
            names(tree_rows(&root, &open)),
            ["docs", "src", " main.rs", "b.txt", "README.md"]
        );

        std::fs::write(root.join("bin.dat"), [0u8, 1, 2]).unwrap();
        assert!(read_text(&root.join("bin.dat")).is_err());
        assert_eq!(read_text(&root.join("b.txt")).unwrap(), "x");

        std::fs::write(root.join(".gitignore"), "src/\n*.dat\n").unwrap();
        let ignored: Vec<String> = tree_rows(&root, &open)
            .into_iter()
            .filter(|r| r.ignored)
            .map(|r| r.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            ignored,
            ["src", "main.rs", "bin.dat"],
            "dimmed, with what is inside"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_new_file_takes_the_preview_tab_or_goes_after_the_active_one() {
        let tab = |p: &str, preview| FileTab {
            path: PathBuf::from(p),
            preview,
            at: None,
        };
        let mut tabs = vec![tab("a", false), tab("b", true), tab("c", false)];
        assert_eq!(place_tab(&mut tabs, Some(0), Path::new("d"), false), 1);
        assert_eq!(tabs[1], tab("d", true), "the preview tab is reused");
        assert_eq!(place_tab(&mut tabs, Some(0), Path::new("e"), true), 1);
        assert_eq!(tabs.len(), 3, "a kept file takes the preview's place too");
        assert!(!tabs[1].preview);
        assert_eq!(place_tab(&mut tabs, Some(0), Path::new("f"), false), 1);
        assert_eq!(tabs.len(), 4, "no preview: after the active tab");
        assert_eq!(
            place_tab(&mut tabs, None, Path::new("c"), true),
            3,
            "an open file is reused"
        );
        assert_eq!(place_tab(&mut tabs, None, Path::new("f"), true), 1);
        assert!(!tabs[1].preview, "and kept");
    }

    #[test]
    fn lsp_columns_count_utf16_units_and_the_editor_counts_characters() {
        let line = "a😀b";
        assert_eq!(lsp::utf16_col(line, 2), 3, "the emoji is two units");
        assert_eq!(lsp::char_col(line, 3), 2);
        assert_eq!(lsp::char_col(line, 2), 1, "inside the emoji: before it");
        assert_eq!(lsp::char_col(line, 99), 3, "past the end: the end");
        let text = Rope::from("x\n😀😀 y\n");
        assert_eq!(
            lsp::to_lsp(&text, lt::Position::new(1, 3)),
            lt::Position::new(1, 5)
        );
        assert_eq!(
            lsp::from_lsp(&text, lt::Position::new(1, 5)),
            lt::Position::new(1, 3)
        );
        assert_eq!(At::Lsp(lt::Position::new(1, 5)).resolve(&text).character, 3);
        assert_eq!(
            At::Char(lt::Position::new(1, 5)).resolve(&text).character,
            5
        );
    }

    #[test]
    fn languages_follow_the_extension() {
        assert_eq!(language_for(Path::new("a/App.tsx")), "tsx");
        assert_eq!(language_for(Path::new("Door.cs")), "csharp");
        assert_eq!(language_for(Path::new("x.HPP")), "cpp");
        assert_eq!(language_for(Path::new("ci.yml")), "yaml");
        assert_eq!(language_for(Path::new("Makefile")), "text");
    }

    #[test]
    fn someone_elses_code_never_gets_a_language_server() {
        assert_eq!(lsp_allowed(true), Err(UNTRUSTED_NOTE));
        assert_eq!(lsp_allowed(false), Ok(()));
    }

    #[test]
    fn only_trusted_rows_save() {
        let file = std::env::temp_dir().join(format!("pabrica-save-{}.ts", std::process::id()));
        std::fs::write(&file, "a\r\nb").unwrap();
        let base = Base::new(b"a\r\nb".to_vec());
        let save = |untrusted| files_disk::save_file(&file, "x\r\ny", &base, untrusted);
        assert!(save(true).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "a\r\nb");
        assert_eq!(save(false), Ok(files_disk::Saved::Done));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "x\r\ny",
            "line endings kept"
        );
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn reference_hits_carry_their_line() {
        let dir = std::env::temp_dir().join(format!("pabrica-refs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.ts");
        std::fs::write(&file, "const a = 1;\nuse(a);\n").unwrap();
        let uri = lsp::file_uri(&file).unwrap();
        let at = |line| lt::Range::new(lt::Position::new(line, 4), lt::Position::new(line, 5));
        let hits = ref_hits(&[
            lt::Location::new(uri.clone(), at(1)),
            lt::Location::new(uri, at(7)),
        ]);
        assert_eq!(hits[0].line, "use(a);");
        assert_eq!(hits[0].path, file);
        assert_eq!(hits[1].line, "", "a line past the end is blank");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn server_paths_land_under_the_folder_as_the_tree_spells_it() {
        if cfg!(windows) {
            let root = Path::new(r"C:\Dev\repo");
            assert_eq!(
                under_root(root, PathBuf::from(r"c:\Dev\repo\src\a.ts")),
                PathBuf::from(r"C:\Dev\repo\src\a.ts")
            );
        }
        let other = PathBuf::from("/elsewhere/lib.d.ts");
        assert_eq!(under_root(Path::new("/r"), other.clone()), other);
    }
}

#[cfg(test)]
#[path = "files_minimap_tests.rs"]
mod files_minimap_tests;

#[cfg(test)]
#[path = "files_disk_tests.rs"]
mod files_disk_tests;

#[cfg(test)]
mod files_key_tests {
    use super::*;

    /// Waits for the fake engine, on its own thread: it answers in order, so one more reply means
    /// every earlier one is in.
    fn settle(cx: &mut gpui::VisualTestContext) {
        let files = cx.update(|window, _| window.root::<FilesView>().flatten().unwrap());
        let engine = files.read_with(cx, |f, _| f.engine.clone());
        for _ in 0..20 {
            cx.run_until_parked();
            engine.call_blocking(Command::AgentList).unwrap();
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
    }

    /// The tree takes the keys: j, l and h walk it and Esc hands the keys back.
    #[test]
    fn the_files_tree_is_walked_by_key() {
        let run = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let state = pabrica_core::fixtures::FakeState::sample();
                let id = state.rows[0].id.clone();
                let engine = pabrica_core::fixtures::FakeEngine::start_with(state);
                let mut app = gpui::TestAppContext::single();
                app.update(|cx| {
                    gpui_component::init(cx);
                    crate::keymap::bind(cx);
                });
                let (files, cx) = app.add_window_view(|_, cx| FilesView::new(engine, id, cx));
                let back = cx.update(|_, cx| cx.focus_handle());
                settle(cx);
                let b = back.clone();
                cx.update(|w, cx| files.update(cx, |f, cx| f.focus_tree(b, w, cx)));
                settle(cx);
                let in_tree = cx.update(|w, cx| files.read(cx).tree_focus.is_focused(w));
                assert!(in_tree, "the tree has the keys");
                let len =
                    |cx: &mut gpui::VisualTestContext| files.read_with(cx, |f, _| f.tree.len());
                let first = len(cx);
                assert!(first > 0, "the row's folder is listed");
                // The folders come first, so the cursor starts on one: l opens it, h shuts it.
                cx.simulate_keystrokes("l");
                settle(cx);
                assert!(len(cx) > first, "l opens the folder");
                cx.simulate_keystrokes("j");
                assert_eq!(files.read_with(cx, |f, _| f.tree_cursor), 1, "j moves down");
                cx.simulate_keystrokes("h");
                assert_eq!(
                    files.read_with(cx, |f, _| f.tree_cursor),
                    0,
                    "h goes to the parent"
                );
                cx.simulate_keystrokes("h");
                settle(cx);
                assert_eq!(len(cx), first, "h shuts the folder");
                cx.simulate_keystrokes("escape");
                assert!(
                    cx.update(|w, _| back.is_focused(w)),
                    "Esc hands the keys back"
                );
            })
            .unwrap();
        run.join().unwrap();
    }

    /// Ctrl+P opens quick open, typing ranks the files, Enter opens the best one with the keys,
    /// and Ctrl+F there opens the editor's own find panel.
    #[test]
    fn ctrl_p_opens_a_file_by_name_and_ctrl_f_finds_in_it() {
        let run = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let state = pabrica_core::fixtures::FakeState::sample();
                let id = state.rows[0].id.clone();
                let engine = pabrica_core::fixtures::FakeEngine::start_with(state);
                let mut app = gpui::TestAppContext::single();
                app.update(|cx| {
                    gpui_component::init(cx);
                    crate::keymap::bind(cx);
                });
                let (files, cx) = app.add_window_view(|_, cx| FilesView::new(engine, id, cx));
                let back = cx.update(|_, cx| cx.focus_handle());
                settle(cx);
                cx.update(|w, cx| files.update(cx, |f, cx| f.focus_tree(back, w, cx)));
                cx.simulate_keystrokes("ctrl-p");
                settle(cx);
                let typing = cx.update(|w, cx| {
                    let f = files.read(cx);
                    f.quick
                        .as_ref()
                        .map(|q| q.input.focus_handle(cx).is_focused(w))
                });
                assert_eq!(typing, Some(true), "Ctrl+P opens the box with the keys");
                // The fake row's folder is this crate.
                cx.simulate_input("detail/files.rs");
                settle(cx);
                let top = files.read_with(cx, |f, _| f.quick.as_ref().unwrap().hits[0].rel.clone());
                assert_eq!(top, "src/detail/files.rs");
                cx.simulate_keystrokes("down up enter");
                settle(cx);
                let (open, gone) =
                    files.read_with(cx, |f, _| (f.selected.clone(), f.quick.is_none()));
                assert!(gone, "Enter closes the box");
                assert!(open.unwrap().ends_with("src/detail/files.rs"));
                let editor = files
                    .read_with(cx, |f, _| f.editor.clone())
                    .expect("the file shows");
                assert!(
                    cx.update(|w, cx| editor.focus_handle(cx).is_focused(w)),
                    "the editor has the keys"
                );
                cx.simulate_keystrokes("ctrl-f");
                settle(cx);
                assert!(
                    editor.read_with(cx, |e, _| e.search_session().open),
                    "Ctrl+F finds in the file"
                );
                cx.simulate_keystrokes("escape");
                cx.update(|w, cx| files.update(cx, |f, cx| f.tree_focus.focus(w, cx)));
                cx.simulate_keystrokes("ctrl-p");
                settle(cx);
                cx.simulate_keystrokes("escape");
                assert!(
                    files.read_with(cx, |f, _| f.quick.is_none()),
                    "Esc closes the box"
                );
                assert!(
                    cx.update(|w, cx| files.read(cx).tree_focus.is_focused(w)),
                    "and gives the keys back"
                );
            })
            .unwrap();
        run.join().unwrap();
    }

    #[test]
    fn ctrl_shift_f_finds_text_and_opens_the_file_at_its_line() {
        let run = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let state = pabrica_core::fixtures::FakeState::sample();
                let id = state.rows[0].id.clone();
                let engine = pabrica_core::fixtures::FakeEngine::start_with(state);
                let mut app = gpui::TestAppContext::single();
                app.update(|cx| {
                    gpui_component::init(cx);
                    crate::keymap::bind(cx);
                });
                let (files, cx) = app.add_window_view(|_, cx| FilesView::new(engine, id, cx));
                let back = cx.update(|_, cx| cx.focus_handle());
                settle(cx);
                cx.update(|w, cx| files.update(cx, |f, cx| f.focus_tree(back, w, cx)));
                cx.simulate_keystrokes("ctrl-shift-f");
                settle(cx);
                let text_mode = files.read_with(cx, |f, _| f.quick.as_ref().map(|q| q.text));
                assert_eq!(text_mode, Some(true), "Ctrl+Shift+F opens find in files");
                // Built here, so this file does not match it too. The fake row's folder is this crate.
                let wanted = ["MAX_", "FOUND: usize = 500"].concat();
                cx.simulate_input(&wanted);
                settle(cx);
                let found = files.read_with(cx, |f, _| f.quick.as_ref().unwrap().found.clone());
                assert_eq!(found.len(), 1, "{found:?}");
                assert_eq!(found[0].rel, "src/detail/quick_open.rs");
                cx.simulate_keystrokes("enter");
                settle(cx);
                let open = files.read_with(cx, |f, _| f.selected.clone()).unwrap();
                assert!(open.ends_with("src/detail/quick_open.rs"));
                let editor = files.read_with(cx, |f, _| f.editor.clone()).unwrap();
                let at = editor.read_with(cx, |e, _| e.cursor_position());
                assert_eq!((at.line, at.character), (found[0].line, found[0].col));
            })
            .unwrap();
        run.join().unwrap();
    }

    /// A Files tab on the fake row (this crate), with the tree holding the keys.
    fn files_tab(
        app: &mut gpui::TestAppContext,
    ) -> (Entity<FilesView>, &mut gpui::VisualTestContext) {
        let state = pabrica_core::fixtures::FakeState::sample();
        let id = state.rows[0].id.clone();
        let engine = pabrica_core::fixtures::FakeEngine::start_with(state);
        app.update(|cx| {
            gpui_component::init(cx);
            crate::keymap::bind(cx);
        });
        let (files, cx) = app.add_window_view(|_, cx| FilesView::new(engine, id, cx));
        let back = cx.update(|_, cx| cx.focus_handle());
        settle(cx);
        cx.update(|w, cx| files.update(cx, |f, cx| f.focus_tree(back, w, cx)));
        (files, cx)
    }

    fn open(files: &Entity<FilesView>, rel: &str, cx: &mut gpui::VisualTestContext) {
        let path = files.read_with(cx, |f, _| f.root.clone().unwrap().join(rel));
        cx.update(|w, cx| files.update(cx, |f, cx| f.open_at(path, None, w, cx)));
        settle(cx);
    }

    fn cursor(files: &Entity<FilesView>, cx: &mut gpui::VisualTestContext) -> lt::Position {
        let editor = files.read_with(cx, |f, _| f.editor.clone()).unwrap();
        editor.read_with(cx, |e, _| e.cursor_position())
    }

    #[test]
    fn single_clicks_preview_one_tab_and_double_clicks_keep_it() {
        let run = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (files, cx) = files_tab(&mut app);
                let tabs = |cx: &mut gpui::VisualTestContext| {
                    files.read_with(cx, |f, _| {
                        f.tabs
                            .iter()
                            .map(|t| {
                                (
                                    t.path.file_name().unwrap().to_string_lossy().into_owned(),
                                    t.preview,
                                )
                            })
                            .collect::<Vec<_>>()
                    })
                };
                open(&files, "src/detail/vim.rs", cx);
                open(&files, "src/detail/diff.rs", cx);
                assert_eq!(
                    tabs(cx),
                    [("diff.rs".to_string(), true)],
                    "a preview replaces a preview"
                );
                let diff = files.read_with(cx, |f, _| f.selected.clone().unwrap());
                files.update(cx, |f, cx| f.keep_tab(&diff, cx));
                open(&files, "src/detail/vim.rs", cx);
                assert_eq!(
                    tabs(cx),
                    [("diff.rs".to_string(), false), ("vim.rs".to_string(), true)]
                );
                cx.simulate_keystrokes("ctrl-pageup");
                settle(cx);
                let open_now = files.read_with(cx, |f, _| f.selected.clone().unwrap());
                assert!(
                    open_now.ends_with("diff.rs"),
                    "Ctrl+PageUp goes to the tab before"
                );
                cx.update(|w, cx| files.update(cx, |f, cx| f.close_tab(0, w, cx)));
                settle(cx);
                assert_eq!(tabs(cx), [("vim.rs".to_string(), true)]);
                let open_now = files.read_with(cx, |f, _| f.selected.clone().unwrap());
                assert!(
                    open_now.ends_with("vim.rs"),
                    "closing the open tab opens its neighbour"
                );
            })
            .unwrap();
        run.join().unwrap();
    }

    #[test]
    fn a_middle_click_closes_a_file_tab_on_release_over_it() {
        let run = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (files, cx) = files_tab(&mut app);
                open(&files, "src/detail/diff.rs", cx);
                let diff = files.read_with(cx, |f, _| f.selected.clone().unwrap());
                files.update(cx, |f, cx| f.keep_tab(&diff, cx));
                open(&files, "src/detail/vim.rs", cx);
                let first = cx.debug_bounds("file-tab-0").expect("drawn").center();
                let second = cx.debug_bounds("file-tab-1").expect("drawn").center();
                let count =
                    |cx: &mut gpui::VisualTestContext| files.read_with(cx, |f, _| f.tabs.len());
                crate::middle_click::simulate(first, Some(second), cx);
                assert_eq!(count(cx), 2, "let go over another tab");
                crate::middle_click::simulate(first, None, cx);
                assert_eq!(count(cx), 1);
                let left = files.read_with(cx, |f, _| f.selected.clone().unwrap());
                assert!(left.ends_with("vim.rs"), "the open file is kept");
            })
            .unwrap();
        run.join().unwrap();
    }

    #[test]
    fn ctrl_shift_o_goes_to_a_symbol_and_the_view_keys_toggle() {
        let run = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (files, cx) = files_tab(&mut app);
                open(&files, "src/detail/diff.rs", cx);
                let symbols = files.read_with(cx, |f, _| f.symbols.clone());
                let target = symbols
                    .iter()
                    .find(|s| s.name == "parse_hunks")
                    .expect("the scanner found the function")
                    .clone();
                cx.simulate_keystrokes("ctrl-shift-o");
                settle(cx);
                assert!(
                    files.read_with(cx, |f, _| f.quick.as_ref().is_some_and(|q| q.sym.is_some()))
                );
                cx.simulate_input("parse_hunks");
                settle(cx);
                cx.simulate_keystrokes("enter");
                settle(cx);
                assert_eq!(
                    cursor(&files, cx),
                    lt::Position::new(target.line, target.col)
                );
                let crumbs = cx.update(|_, cx| {
                    files
                        .read(cx)
                        .cursor_symbols(cx)
                        .iter()
                        .map(|s| s.name.clone())
                        .collect::<Vec<_>>()
                });
                assert_eq!(crumbs, ["parse_hunks"], "the breadcrumbs name the symbol");
                cx.simulate_keystrokes("alt-z alt-o");
                assert!(
                    files.read_with(cx, |f, _| f.wrap && f.outline),
                    "Alt+Z wraps, Alt+O outlines"
                );
                cx.update(|w, cx| files.update(cx, |f, cx| f.tree_focus.focus(w, cx)));
                cx.simulate_keystrokes("/");
                settle(cx);
                let editor = files.read_with(cx, |f, _| f.editor.clone()).unwrap();
                assert!(
                    editor.read_with(cx, |e, _| e.search_session().open),
                    "/ in the tree finds in the open file"
                );
            })
            .unwrap();
        run.join().unwrap();
    }

    #[test]
    fn vim_jumps_go_back_with_ctrl_o_and_forward_with_ctrl_i() {
        let run = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (files, cx) = files_tab(&mut app);
                files.update(cx, |f, cx| f.start_vim(cx));
                open(&files, "src/detail/diff.rs", cx);
                let editor = files.read_with(cx, |f, _| f.editor.clone()).unwrap();
                cx.update(|w, cx| editor.update(cx, |e, cx| e.focus(w, cx)));
                cx.simulate_keystrokes("j j shift-g");
                settle(cx);
                let bottom = cursor(&files, cx).line;
                assert!(bottom > 100, "G goes to the end");
                cx.simulate_keystrokes("ctrl-o");
                settle(cx);
                assert_eq!(cursor(&files, cx).line, 2, "Ctrl+O comes back");
                cx.simulate_keystrokes("ctrl-i");
                settle(cx);
                assert_eq!(cursor(&files, cx).line, bottom, "Ctrl+I goes again");
            })
            .unwrap();
        run.join().unwrap();
    }

    #[test]
    fn vim_undo_and_mode_stay_with_the_file_they_belong_to() {
        let run = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (files, cx) = files_tab(&mut app);
                files.update(cx, |f, cx| f.start_vim(cx));
                let text = |cx: &mut gpui::VisualTestContext| {
                    files.read_with(cx, |f, cx| {
                        f.editor.as_ref().unwrap().read(cx).value().to_string()
                    })
                };
                let focus = |cx: &mut gpui::VisualTestContext| {
                    let editor = files.read_with(cx, |f, _| f.editor.clone()).unwrap();
                    cx.update(|w, cx| editor.update(cx, |e, cx| e.focus(w, cx)));
                };
                open(&files, "src/detail/diff.rs", cx);
                let diff = text(cx);
                focus(cx);
                cx.simulate_keystrokes("d d");
                assert_ne!(text(cx), diff);
                // Dropped edits, as "Don't save" does, then the next file.
                let drop_edits =
                    |cx: &mut gpui::VisualTestContext| files.update(cx, |f, _| f.dirty = false);
                files.update(cx, |f, cx| {
                    let path = f.selected.clone().unwrap();
                    f.keep_tab(&path, cx);
                });
                drop_edits(cx);
                cx.simulate_keystrokes("i");
                open(&files, "src/detail/vim.rs", cx);
                let vim = text(cx);
                assert!(
                    files.read_with(cx, |f, _| f.vim_holds_keys()),
                    "normal mode"
                );
                focus(cx);
                cx.simulate_keystrokes("u");
                assert_eq!(text(cx), vim, "u does not bring in diff.rs");
                assert!(!files.read_with(cx, |f, _| f.dirty), "nothing to save");
                // Back to the first tab, which is read from disk again.
                cx.simulate_keystrokes("x");
                drop_edits(cx);
                cx.simulate_keystrokes("ctrl-pageup");
                settle(cx);
                assert_eq!(text(cx), diff);
                focus(cx);
                cx.simulate_keystrokes("u");
                assert_eq!(text(cx), diff, "nor vim.rs, nor its own dropped edit");
            })
            .unwrap();
        run.join().unwrap();
    }

    #[test]
    fn known_file_types_get_their_own_icon() {
        use gpui_kit_assets::IconName as I;
        assert_eq!(
            file_icon("app.tsx", false, false),
            (I::FileCode, Tint::Code)
        );
        assert_eq!(
            file_icon("package.json", false, false),
            (I::FileBraces, Tint::Data)
        );
        assert_eq!(
            file_icon("README.md", false, false),
            (I::FileText, Tint::Doc)
        );
        assert_eq!(file_icon("pnpm-lock.yaml", false, false).0, I::FileCog);
        assert_eq!(file_icon(".gitignore", false, false).0, I::FileCog);
        assert_eq!(file_icon("docs", true, true).0, I::FolderOpen);
        assert_eq!(file_icon("LICENSE", false, false).0, I::File);
    }
}
