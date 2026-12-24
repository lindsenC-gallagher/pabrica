//! The REST page, like Postman: `.http` collections in `<config>/rest/`, an environment from
//! `http-client.env.json`, an editor for the file and the response below. Sending goes through
//! `rest.send`, so keystore secrets fill in inside the engine. See `docs/specs/rest.md`.

mod assist;
pub(crate) mod disk;
use disk::same_name;
mod highlight;
mod logic;
mod secrets;

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, Global, InteractiveElement,
    IntoElement, KeyBinding, ParentElement, Render, ScrollHandle, Styled, Subscription, Window,
    div, prelude::*, px,
};
use gpui_base::SelectableText;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_component::resizable::{ResizableState, h_resizable, resizable_panel, v_resizable};
use gpui_component::{ActiveTheme, Disableable, Selectable, Sizable, h_flex, v_flex};
use gpui_kit_assets::IconName;
use pabrica_core::rest::{RestResponse, RestSend};
use pabrica_core::{Command, EngineHandle, Reply, SecretKey};

use crate::detail::files::{
    line_endings::LineEndings,
    vim::{Ask, Close, Vim},
    vim_editor,
};
use crate::keymap::{
    ActiveKeys, FocusPaneLeft, FocusPaneNext, FocusPanePrev, FocusPaneRight, HalfPageDown,
    HalfPageUp, NarrowPanel, ToggleModalDetail, WidenPanel,
};
use crate::shell::PaneStep;
pub use assist::Assist;
use logic::*;

gpui::actions!(
    rest,
    [
        Send,
        Save,
        NewRequest,
        NewFile,
        Rename,
        NextEnv,
        NextFile,
        ToggleRaw,
        ToggleHeaders,
        CopyBody,
        ToggleSide,
        LeaveFull,
        CancelInput,
        FocusList,
        ListDown,
        ListUp,
        ListFirst,
        ListLast,
        ListOpen,
        ListShow,
        Suggest,
        ShowVariable,
        MakeSecret,
        Discard,
    ]
);

pub const CONTEXT: &str = "RestPage";
/// Around the file's editor and the response's: the pane keys work in here (`keymap::PANES`).
const EDITOR_CONTEXT: &str = "RestEditor";
/// With [`vim_editor::NORMAL`].
const EDITOR_NORMAL: &str = "RestEditor VimNormal";
/// The list has the keys; the rename box inside it takes plain typing.
const LIST: &str = "RestList && !Input";
/// The new file name, rename and secret boxes: Esc closes them.
const INPUT_CONTEXT: &str = "RestInput";
// Every key has a modifier or is a function key, so typing in the editor is never taken.
const SEND_KEYS: &str = "ctrl-enter";
const SAVE_KEYS: &str = "ctrl-s";
const NEW_REQUEST_KEYS: &str = "alt-n";
const NEW_FILE_KEYS: &str = "ctrl-alt-n";
const RENAME_KEYS: &str = "f2";
const DISCARD_KEYS: &str = "ctrl-shift-delete";
/// VS Code's key for its file list. Vim style also gets here with Ctrl+H.
const LIST_KEYS: &str = "ctrl-shift-e";
/// Vim's normal mode has `K` too.
const VARIABLE_KEYS: &str = "alt-q";
/// M for move.
const MAKE_SECRET_KEYS: &str = "alt-m";
const SUGGEST_KEYS: &str = "ctrl-space";
const ENV_KEYS: &str = "alt-e";
const FILE_KEYS: &str = "alt-f";
const RAW_KEYS: &str = "alt-r";
const HEADERS_KEYS: &str = "alt-v";
/// The response headers.
const HEADERS: &str = "RestHeaders";
const COPY_BODY_KEYS: &str = "ctrl-shift-s";
/// O for orientation.
const SIDE_KEYS: &str = "alt-o";
/// The response fills the page.
const FULL_BOTH: &str = "RestPage RestFull";
/// One key press makes a pane this much bigger or smaller.
const SPLIT_STEP: f32 = 40.0;
const MIN_PANE: f32 = 120.0;
/// History lines shown under the open file.
const HISTORY_SHOWN: usize = 10;

struct Bound;
impl Global for Bound {}

fn bind(cx: &mut App) {
    if cx.has_global::<Bound>() {
        return;
    }
    cx.set_global(Bound);
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new(SEND_KEYS, Send, c),
        KeyBinding::new(SAVE_KEYS, Save, c),
        KeyBinding::new(NEW_REQUEST_KEYS, NewRequest, c),
        KeyBinding::new(NEW_FILE_KEYS, NewFile, c),
        KeyBinding::new(RENAME_KEYS, Rename, c),
        KeyBinding::new(DISCARD_KEYS, Discard, c),
        KeyBinding::new(LIST_KEYS, FocusList, c),
        KeyBinding::new("j", ListDown, Some(LIST)),
        KeyBinding::new("down", ListDown, Some(LIST)),
        KeyBinding::new("k", ListUp, Some(LIST)),
        KeyBinding::new("up", ListUp, Some(LIST)),
        KeyBinding::new("g g", ListFirst, Some(LIST)),
        KeyBinding::new("shift-g", ListLast, Some(LIST)),
        KeyBinding::new("ctrl-d", HalfPageDown, Some(LIST)),
        KeyBinding::new("ctrl-u", HalfPageUp, Some(LIST)),
        KeyBinding::new("enter", ListOpen, Some(LIST)),
        KeyBinding::new("l", ListShow, Some(LIST)),
        KeyBinding::new(SUGGEST_KEYS, Suggest, c),
        KeyBinding::new(VARIABLE_KEYS, ShowVariable, c),
        KeyBinding::new(MAKE_SECRET_KEYS, MakeSecret, c),
        KeyBinding::new(ENV_KEYS, NextEnv, c),
        KeyBinding::new(FILE_KEYS, NextFile, c),
        KeyBinding::new(RAW_KEYS, ToggleRaw, c),
        KeyBinding::new(HEADERS_KEYS, ToggleHeaders, c),
        KeyBinding::new(COPY_BODY_KEYS, CopyBody, c),
        KeyBinding::new(SIDE_KEYS, ToggleSide, c),
        KeyBinding::new("delete", Discard, Some(LIST)),
        KeyBinding::new("escape", LeaveFull, Some("RestFull > Input")),
        KeyBinding::new("escape", LeaveFull, Some("RestFull > RestHeaders")),
        KeyBinding::new("alt-shift-right", WidenPanel, Some("RestEditor > Input")),
        KeyBinding::new("alt-shift-left", NarrowPanel, Some("RestEditor > Input")),
        KeyBinding::new("escape", CancelInput, Some(INPUT_CONTEXT)),
    ]);

    cx.bind_keys(crate::keymap::half_bindings(LIST));
    cx.bind_keys(crate::reading_cursor::bindings(HEADERS));
    cx.bind_keys(crate::reading_cursor::page_bindings(HEADERS));
}

fn hint(keys: &str) -> impl IntoElement + use<> {
    crate::keymap::key_hint(&crate::keymap::display_keys(keys))
}

/// The file open in the editor.
struct Open {
    name: String,
    editor: Entity<EditorState>,
    /// The text on disk when last read or written, to tell unsaved edits and changes by others.
    /// `None`: there was no file.
    saved: Option<String>,
    /// Texts a reload took away, which undo can bring back, also past a save.
    replaced: Vec<String>,
    /// Undo did, so the text may lack a change made on disk: saving it asks.
    undone: bool,
    endings: LineEndings,
    _sub: Subscription,
}

/// One line of the list on the left that the cursor can be on, in the order drawn.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Item {
    File(String),
    /// A request, or a past send of one: its line, unless the file no longer has it.
    Request(Option<usize>),
}

/// What the list's cursor is on, to find again once the list has changed.
enum Place {
    File(String),
    Row(usize, RequestRow),
    Sent(Sent),
}

/// The page's own panes, left to right then down.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pane {
    List,
    Editor,
    Response,
}

/// The file whose name is being changed, in place in the list.
struct Renaming {
    from: String,
    input: Entity<InputState>,
    error: Option<String>,
    /// Started from the list, which gets the keys back.
    from_list: bool,
    _sub: Subscription,
}

pub struct RestPage {
    engine: EngineHandle,
    pub(crate) dir: PathBuf,
    pub(crate) files: Vec<String>,
    pub(crate) envs: Vec<String>,
    env_error: Option<String>,
    pub(crate) env: Option<String>,
    open: Option<Open>,
    /// Unsaved text of files that are not open, by name.
    drafts: HashMap<String, disk::Draft>,
    watcher: Option<pabrica_config::DirWatcher>,
    /// When the watched folder was made, to notice one that was deleted and made again.
    watched: Option<std::time::SystemTime>,
    _watching: Option<gpui::Task<()>>,
    /// Tries the last save again.
    _retry: Option<gpui::Task<()>>,
    /// That save was for "Save all", which goes on after it.
    saving_all: bool,
    pub(crate) rows: Vec<RequestRow>,
    parse_error: Option<String>,
    pub(crate) busy: bool,
    /// The file the request being sent came from; a rename keeps it right.
    sending: Option<String>,
    pub(crate) response: Option<RestResponse>,
    pub(crate) error: Option<String>,
    body_view: Option<Entity<EditorState>>,
    pub(crate) raw: bool,
    pub(crate) show_headers: bool,
    headers_focus: FocusHandle,
    headers_scroll: ScrollHandle,
    headers_at: crate::reading_cursor::ReadingCursor,
    /// The body gets the keys once it is drawn again.
    body_keys: bool,
    /// The response fills the page.
    pub(crate) full: bool,
    /// Where the response is and its size, from `ui.rest`.
    split: pabrica_config::RestUiConfig,
    below: Entity<ResizableState>,
    beside: Entity<ResizableState>,
    _save_split: Option<gpui::Task<()>>,
    /// The response had the keys when the page was last drawn.
    pub(crate) in_response: bool,
    new_file: Option<(Entity<InputState>, Subscription)>,
    /// For the new file's box and a secret's.
    leave: crate::kept::Leave,
    renaming: Option<Renaming>,
    /// The file name last clicked, for a double-click to rename.
    clicked: Option<String>,
    pub(crate) list_focus: FocusHandle,
    list_scroll: ScrollHandle,
    /// The [`Item`] under the list's cursor. It follows the editor unless `in_list`.
    pub(crate) cursor: usize,
    /// The list had the keys later than the editor, so Send means its cursor's request. It holds
    /// while something else has them, such as the palette.
    in_list: bool,
    /// The environment's keystore keys and whether each is set.
    pub(crate) secrets: Vec<(String, bool)>,
    /// The key being set and its masked box.
    secret_input: Option<(String, Entity<InputState>, Subscription)>,
    /// Where each file's send history is kept; none in tests.
    pub(crate) history_dir: Option<PathBuf>,
    /// The open file's sends, newest first.
    pub(crate) history: Vec<Sent>,
    note: Option<String>,
    /// Secrets in plain text in the open file, as marked in the editor.
    warnings: Vec<pabrica_http::Warning>,
    /// A value is on its way to the keystore.
    moving: bool,
    /// Answers the editor's suggestions and hover.
    assist: Assist,
    /// Vim keys in the editor, when `Config::editor_vim` says so.
    vim: Option<Vim>,
    _vim_keys: Option<Subscription>,
    focus: FocusHandle,
}

impl Focusable for RestPage {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.open {
            // The keys come back to the pane they left.
            _ if self.in_list => self.list_focus.clone(),
            Some(o) => o.editor.read(cx).focus_handle(cx),
            None => self.focus.clone(),
        }
    }
}

impl RestPage {
    pub fn new(
        engine: EngineHandle,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        bind(cx);
        let me = cx.entity().downgrade();
        let leave = crate::kept::Leave::new(cx.focus_handle(), move |window, cx| {
            let _ = me.update(cx, |p, cx| p.send_box(window, cx));
        });
        let mut page = Self {
            engine,
            dir,
            files: Vec::new(),
            envs: Vec::new(),
            env_error: None,
            env: None,
            open: None,
            drafts: HashMap::new(),
            watcher: None,
            watched: None,
            _watching: None,
            _retry: None,
            saving_all: false,
            rows: Vec::new(),
            parse_error: None,
            busy: false,
            sending: None,
            response: None,
            error: None,
            body_view: None,
            raw: false,
            show_headers: false,
            headers_focus: cx.focus_handle(),
            headers_scroll: ScrollHandle::new(),
            headers_at: Default::default(),
            body_keys: false,
            full: false,
            split: Default::default(),
            below: cx.new(|_| Default::default()),
            beside: cx.new(|_| Default::default()),
            _save_split: None,
            in_response: false,
            new_file: None,
            leave,
            renaming: None,
            clicked: None,
            list_focus: cx.focus_handle(),
            list_scroll: ScrollHandle::new(),
            cursor: 0,
            in_list: false,
            secrets: Vec::new(),
            secret_input: None,
            // Tests set their own folder, so they never write to the real data folder.
            history_dir: (!cfg!(test)).then(|| {
                pabrica_config::Paths::from_system()
                    .data_dir
                    .join("rest-history")
            }),
            history: Vec::new(),
            note: None,
            warnings: Vec::new(),
            moving: false,
            assist: Assist::default(),
            vim: None,
            _vim_keys: None,
            focus: cx.focus_handle(),
        };
        page.reload(window, cx);
        let me = cx.entity();
        crate::unsaved::watch(&me, cx, Self::unsaved, Self::save_all);
        crate::recovery::keep(&me, cx, Self::lost);
        crate::recovery::put_back(disk::KIND, &me, cx, Self::take_back);
        page
    }

    /// Follows `Config::editor_vim`; the editor starts in normal mode.
    pub fn set_vim(&mut self, on: bool, cx: &mut Context<Self>) {
        if on == self.vim.is_some() {
            return;
        }
        self.vim = on.then(Vim::default);
        let this = cx.entity().downgrade();
        self._vim_keys = on.then(|| {
            cx.intercept_keystrokes(move |ev, window, cx| {
                let _ = this.update(cx, |p, cx| p.vim_key(&ev.keystroke, window, cx));
            })
        });
        cx.notify();
    }

    fn vim_key(&mut self, ks: &gpui::Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(vim), Some(open)) = (self.vim.as_mut(), self.open.as_ref()) else {
            return;
        };
        let editor = open.editor.clone();
        let Some(out) = vim_editor::press(vim, &editor, ks, "REST > Vim", window, cx) else {
            return;
        };
        let save = out.save || out.close == Some(Close::Save);
        let hover = out.ask == Some(Ask::Hover);
        if matches!(out.close, Some(Close::Ask | Close::Drop)) {
            self.note = Some("A file is always open here. Pick another one in the list.".into());
        } else if let Some(c) = &out.unknown {
            self.note = Some(vim_editor::unknown(c));
        }
        open.endings.hold(cx);
        // `u` sets the whole text, which sends no change event.
        if vim_editor::carry_out(out, &editor, true, window, cx) {
            self.parse(cx);
        }
        if save {
            self.save(window, cx);
        }
        if hover {
            self.show_variable(window, cx);
        }
        cx.notify();
    }

    /// Re-reads the folder and env names, keeping the open file when it is still there.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Tests start it themselves.
        if !cfg!(test) {
            self.keep_watching(window, cx);
        }
        let place = self.place();
        let changed = self.follow_disk(window, cx);
        self.files = self.all_files(cx);
        match env_names(&self.dir) {
            Ok(names) => {
                self.env_error = None;
                if !self.env.as_ref().is_some_and(|e| names.contains(e)) {
                    self.env = names.first().cloned();
                }
                self.envs = names;
            }
            Err(e) => self.env_error = Some(e),
        }
        let keep = self.open.as_ref().map(|o| o.name.clone());
        match keep.filter(|n| n == ENV_FILE || self.files.contains(n)) {
            Some(_) => {}
            None => match self.files.first().cloned() {
                Some(f) => self.open_file(&f, window, cx),
                None => self.open = None,
            },
        }
        if changed.is_some() {
            self.note = changed;
        }
        self.hold(place);
        self.refresh_secrets(cx);
        cx.notify();
    }

    pub(crate) fn open_name(&self) -> Option<&str> {
        self.open.as_ref().map(|o| o.name.as_str())
    }

    pub(crate) fn text(&self, cx: &App) -> Option<String> {
        self.open
            .as_ref()
            .map(|o| o.editor.read(cx).value().to_string())
    }

    fn dirty(&self, cx: &App) -> bool {
        self.open.as_ref().is_some_and(|o| {
            o.editor.read(cx).value().as_ref() != o.saved.as_deref().unwrap_or_default()
        })
    }

    /// Opens `name` from the folder; the env file opens with a template when it is missing.
    /// Unsaved edits in the file it replaces are kept for when that one is opened again.
    pub(crate) fn open_file(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.dir.join(name);
        let disk = match disk::read(&path) {
            Ok(d) => d,
            Err(e) => {
                self.note = Some(e);
                return;
            }
        };
        if disk.is_none() && name != ENV_FILE && !self.drafts.contains_key(name) {
            self.note = Some(format!("{name} was deleted on disk."));
            return;
        }
        self.renaming = None;
        if self.dirty(cx)
            && let Some(o) = &self.open
        {
            let edits = disk::Draft {
                text: o.editor.read(cx).value().to_string(),
                saved: o.saved.clone(),
                replaced: o.replaced.clone(),
                undone: o.undone,
            };
            self.drafts.insert(o.name.clone(), edits);
        }
        let draft = self.drafts.remove(name).unwrap_or_else(|| disk::Draft {
            text: disk.clone().unwrap_or_else(|| NEW_ENV.to_owned()),
            saved: disk,
            replaced: Vec::new(),
            undone: false,
        });
        let text = draft.text;
        let http = name != ENV_FILE;
        let lang = if http { highlight::LANGUAGE } else { "json" };
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(lang)
                .soft_wrap(false)
                .default_value(text)
        });
        if http {
            editor.update(cx, |e, cx| {
                e.set_highlighter_factory(highlight::factory(), cx);
                let hooks = Rc::new(self.assist.clone());
                e.lsp_mut().completion_provider = Some(hooks.clone());
                e.lsp_mut().hover_provider = Some(hooks);
                assist::set_up_list(e.lsp_mut());
            });
        }
        let sub = cx.subscribe(&editor, |this: &mut Self, _, ev: &InputEvent, cx| {
            if let InputEvent::Change = ev {
                this.parse(cx);
                cx.notify();
            }
        });
        if let Some(v) = &mut self.vim {
            v.change_text();
        }
        self.open = Some(Open {
            name: name.to_owned(),
            endings: LineEndings::watch(&editor, window, cx),
            editor,
            saved: draft.saved,
            replaced: draft.replaced,
            undone: draft.undone,
            _sub: sub,
        });
        self.history = self
            .history_dir
            .as_ref()
            .map(|d| load_history(d, name))
            .unwrap_or_default();
        self.note = self.follow_disk(window, cx);
        self.parse(cx);
        cx.notify();
    }

    fn parse(&mut self, cx: &mut App) {
        self.note_undone(cx);
        let Some(text) = self.text(cx) else {
            self.rows.clear();
            self.warnings.clear();
            return;
        };
        self.mark_secrets(&text, cx);
        if self.open_name() == Some(ENV_FILE) {
            self.rows.clear();
            self.parse_error = pabrica_http::parse_env(&text).err().map(|e| e.to_string());
            return;
        }
        match requests(&text) {
            Ok((_, rows)) => {
                let place = self.place();
                self.rows = rows;
                self.hold(place);
                self.parse_error = None;
            }
            Err(e) => self.parse_error = Some(e),
        }
    }

    /// Notes which of the list and the editor has the keys. Neither changes nothing.
    fn track_pane(&mut self, window: &Window, cx: &App) {
        let editor = self.open.as_ref().map(|o| o.editor.focus_handle(cx));
        if self.list_focus.is_focused(window) {
            self.in_list = true;
        } else if editor.is_some_and(|e| e.is_focused(window)) {
            self.in_list = false;
        }
    }

    /// The line of the request under the list's cursor, or why there is none to send.
    fn listed_line(&self) -> Result<usize, String> {
        match self.items().into_iter().nth(self.cursor) {
            Some(Item::Request(Some(line))) => Ok(line),
            Some(Item::File(name)) => Err(format!(
                "The list is on {name}, not on a request, so nothing was sent."
            )),
            _ => Err("That request is gone from the file, or two there have its name, so nothing was sent.".into()),
        }
    }

    /// Ctrl+Enter, the Send button or the palette.
    fn send_here(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.track_pane(window, cx);
        self.send(cx);
    }

    /// Sends the highlighted request, with the editor's text as it stands: the one under the
    /// list's cursor when the list was last in use, else the one under the editor's.
    pub(crate) fn send(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            self.note = Some("Still waiting for the last send, so nothing was sent.".into());
            cx.notify();
            return;
        }
        let listed = match self.in_list.then(|| self.listed_line()).transpose() {
            Ok(l) => l,
            Err(why) => {
                self.note = Some(why);
                cx.notify();
                return;
            }
        };
        let Some(open) = &self.open else {
            return;
        };
        if open.name == ENV_FILE {
            self.note = Some("Pick a .http file to send a request.".into());
            cx.notify();
            return;
        }
        let text = open.editor.read(cx).value().to_string();
        let line = open.editor.read(cx).cursor_position().line as usize;
        let file = match pabrica_http::parse_http(&text) {
            Ok(f) => f,
            Err(e) => {
                self.error = Some(e.to_string());
                cx.notify();
                return;
            }
        };
        let request = match listed {
            Some(line) => file.requests.iter().position(|r| r.line == line + 1),
            None => request_for_cursor(&text, &file, line),
        };
        let Some(request) = request else {
            let why = match file.requests.is_empty() {
                true => "This file has no request to send.",
                false => "The cursor is not in a request, so nothing was sent.",
            };
            self.note = Some(why.into());
            cx.notify();
            return;
        };
        let cmd = Command::RestSend(RestSend {
            file: open.name.clone(),
            text: Some(text),
            request,
            name: None,
            env: self.env.clone(),
        });
        self.busy = true;
        self.sending = Some(open.name.clone());
        self.note = None;
        self.error = None;
        cx.notify();
        let engine = self.engine.clone();
        let env = self.env.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(cmd).await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                let file = this.sending.take();
                match got {
                    Ok(Reply::Rest(r)) => {
                        if let Some(file) = file {
                            this.remember_send(&file, env, &r);
                        }
                        this.response = Some(*r);
                        this.body_view = None;
                        this.body_keys = this.in_response && !this.show_headers;
                    }
                    Ok(other) => this.error = Some(format!("Unexpected reply: {other:?}")),
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Adds a send to `file`'s history: when, which request, status, time and size only.
    fn remember_send(&mut self, file: &str, env: Option<String>, r: &RestResponse) {
        let Some(dir) = &self.history_dir else {
            return;
        };
        let sent = Sent {
            at_ms: chrono::Utc::now().timestamp_millis(),
            request: r.request.clone(),
            env,
            status: r.status,
            elapsed_ms: r.elapsed_ms,
            size: r.size,
        };
        match record_send(dir, file, sent) {
            Ok(all) if self.open_name() == Some(file) => {
                let place = self.place();
                self.history = all;
                self.hold(place);
            }
            Ok(_) => {}
            Err(e) => self.note = Some(format!("Could not keep the send history: {e}")),
        }
    }

    /// Copies the body as it shows.
    pub(crate) fn copy_body(&mut self, cx: &mut Context<Self>) {
        // A body that is not text was decoded lossily, so a copy would be wrong.
        let Some(r) = self.response.as_ref().filter(|r| !r.binary) else {
            return;
        };
        let text = shown_body(&r.body, self.raw).0;
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.note = Some("Copied the body".into());
        cx.notify();
    }

    /// Ctrl+S: writes the editor's text back to its file, making the folder if needed.
    pub(crate) fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.saving_all = false;
        self.save_or_retry(5, window, cx);
    }

    /// A virus scanner or OneDrive can lock the file for a moment, so a failed save is tried
    /// `more` times, 40 ms apart.
    fn save_or_retry(&mut self, more: u32, window: &mut Window, cx: &mut Context<Self>) {
        self._retry = None;
        let Some(open) = &mut self.open else {
            return;
        };
        let text = open.editor.read(cx).value().to_string();
        let path = self.dir.join(&open.name);
        let on_disk = match disk::read(&path) {
            Ok(d) if d.as_ref() == Some(&text) => d,
            Ok(d) if d != open.saved || open.undone => {
                self.ask_which(d, window, cx);
                return;
            }
            Ok(d) => d,
            Err(e) => {
                self.note = Some(format!("Could not save. {e}"));
                self.retry_save(more, window, cx);
                cx.notify();
                return;
            }
        };
        let same = || disk::read(&path).as_ref() == Ok(&on_disk);
        match pabrica_config::try_write_atomic_if(&path, &text, same) {
            // It changed in the moment since it was read, or could not be read.
            Ok(false) => match disk::read(&path) {
                Ok(d) if d != on_disk => return self.ask_which(d, window, cx),
                read => {
                    let why = read.err().unwrap_or("The file was locked.".into());
                    self.note = Some(format!("Could not save. {why}"));
                    self.retry_save(more, window, cx);
                }
            },
            Ok(true) => {
                open.replaced.retain(|t| *t != text);
                open.undone = false;
                open.saved = Some(text);
                self.note = Some(format!("Saved {}", path.display()));
                // The env file may have new environments.
                self.reload(window, cx);
            }
            Err(e) => {
                self.note = Some(format!("Could not save {}: {e}", path.display()));
                self.retry_save(more, window, cx);
            }
        }
        cx.notify();
    }

    fn retry_save(&mut self, more: u32, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(name), 1..) = (self.open_name().map(str::to_owned), more) else {
            return;
        };
        self._retry = Some(cx.spawn_in(window, async move |this, cx| {
            let wait = std::time::Duration::from_millis(40);
            cx.background_executor().timer(wait).await;
            let _ = this.update_in(cx, |p, window, cx| {
                // With another file open, this one is still listed as unsaved.
                if p.open_name() == Some(&*name) && p.dirty(cx) {
                    p.save_or_retry(more - 1, window, cx);
                    if p.saving_all && !p.dirty(cx) {
                        p.save_all(window, cx);
                    }
                }
            });
        }));
    }

    /// Alt+N: a new request at the end of the open file, with the cursor on it.
    pub(crate) fn new_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        if open.name == ENV_FILE {
            return;
        }
        let text = open.editor.read(cx).value().to_string();
        if let Some(v) = &mut self.vim {
            v.snapshot(&text, open.editor.read(cx).cursor());
        }
        let (text, line) = add_request(&text, self.rows.len() + 1);
        open.endings.hold(cx);
        open.editor.update(cx, |e, cx| {
            e.set_value(text, window, cx);
            e.set_cursor_position(
                gpui_component::input::Position::new(line as u32, 4),
                window,
                cx,
            );
        });
        self.parse(cx);
        cx.notify();
    }

    fn start_new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("File name, such as cc api"));
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, input, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    let typed = input.read(cx).value().to_string();
                    this.create_file(&typed, window, cx);
                }
            },
        );
        input.update(cx, |s, cx| s.focus(window, cx));
        crate::unsaved::watch_text(&input, "a file name", cx);
        crate::kept::keep_text("rest file", &input, window, cx);
        self.new_file = Some((input, sub));
        cx.notify();
    }

    /// Makes `<typed>.http` with a sample request and opens it.
    pub(crate) fn create_file(&mut self, typed: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = match file_name(typed) {
            Ok(n) => n,
            Err(e) => {
                self.note = Some(e);
                cx.notify();
                return;
            }
        };
        let path = self.dir.join(&name);
        if path.exists() || self.has_unsaved(&name, cx) {
            self.note = Some(format!("{name} already exists."));
            cx.notify();
            return;
        }
        let made = std::fs::create_dir_all(&self.dir).and_then(|_| std::fs::write(&path, NEW_FILE));
        if let Err(e) = made {
            self.note = Some(format!("Could not make {}: {e}", path.display()));
            cx.notify();
            return;
        }
        self.new_file = None;
        crate::kept::sent("rest file", cx);
        self.files = list_files(&self.dir);
        self.open_file(&name, window, cx);
        if let Some(o) = &self.open {
            o.editor.update(cx, |e, cx| e.focus(window, cx));
        }
    }

    /// The file a key acts on: on the list, the one under the cursor, else the open one.
    fn keyed_file(&self, window: &Window) -> Option<String> {
        let item = self.items().get(self.cursor).cloned();
        match item.filter(|_| self.list_focus.is_focused(window)) {
            Some(Item::File(name)) => Some(name),
            _ => self.open_name().map(str::to_owned),
        }
    }

    /// F2, a double-click or the right-click menu: a box over `name` in the list.
    fn start_rename(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if name == ENV_FILE {
            self.note = Some(format!(
                "{ENV_FILE} keeps its name: other tools look for it."
            ));
            cx.notify();
            return;
        }
        let from_list = self.list_focus.is_focused(window);
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name.to_owned()));
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, input, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    let typed = input.read(cx).value().to_string();
                    this.finish_rename(&typed, window, cx);
                }
            },
        );
        input.update(cx, |s, cx| {
            s.focus(window, cx);
            s.set_selected_range(0..name.len() - EXT.len(), cx);
        });
        crate::unsaved::watch_text(&input, "a file name", cx);
        self.renaming = Some(Renaming {
            from: name.to_owned(),
            input,
            error: None,
            from_list,
            _sub: sub,
        });
        cx.notify();
    }

    /// Renames the file on disk; the editor, its edits and the send history stay with it.
    pub(crate) fn finish_rename(
        &mut self,
        typed: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(from) = self.renaming.as_ref().map(|r| r.from.clone()) else {
            return;
        };
        let taken =
            file_name(typed).is_ok_and(|to| !same_name(&to, &from) && self.has_unsaved(&to, cx));
        let Some(r) = &mut self.renaming else {
            return;
        };
        cx.notify();
        let to = match file_name(typed).and_then(|to| {
            if taken {
                return Err(format!("{to} has unsaved edits here. Pick another name."));
            }
            rename_file(&self.dir, &from, &to)?;
            Ok(to)
        }) {
            Ok(to) => to,
            Err(e) => {
                r.error = Some(e);
                return;
            }
        };
        let from_list = r.from_list;
        self.renaming = None;
        let now = to.clone();
        if to != from {
            self.note = Some(format!("Renamed {from} to {to}"));
            if let Some(d) = &self.history_dir
                && let Err(e) = rename_history(d, &from, &to)
            {
                self.note = Some(format!("Renamed to {to}, but its history stayed: {e}"));
            }
            if let Some(o) = self.open.as_mut().filter(|o| o.name == from) {
                o.name = to.clone();
            }
            if self.sending.as_ref() == Some(&from) {
                self.sending = Some(to.clone());
            }
            if let Some(edits) = self.drafts.remove(&from) {
                self.drafts.insert(to, edits);
            }
            self.files = self.all_files(cx);
        }
        self.leave_rename(from_list, &now, window, cx);
    }

    /// Gives the keys back to where the rename started: the list, on `name`, or the editor.
    fn leave_rename(
        &mut self,
        from_list: bool,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !from_list {
            return self.focus_editor(window, cx);
        }
        self.cursor_to_file(name);
        window.focus(&self.list_focus, cx);
    }

    fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(r) = self.renaming.take() {
            self.leave_rename(r.from_list, &r.from, window, cx);
        }
        cx.notify();
    }

    fn rename_box(&self, r: &Renaming, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        v_flex()
            .key_context(INPUT_CONTEXT)
            .on_action(cx.listener(|this, _: &CancelInput, w, cx| this.cancel_rename(w, cx)))
            .child(Input::new(&r.input).small())
            .children(r.error.clone().map(|e| {
                div()
                    .px_2()
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(e)
            }))
    }

    fn next_env(&mut self, cx: &mut Context<Self>) {
        if self.envs.is_empty() {
            return;
        }
        let at = self
            .env
            .as_ref()
            .and_then(|e| self.envs.iter().position(|n| n == e));
        let next = self.envs[at.map_or(0, |i| (i + 1) % self.envs.len())].clone();
        self.set_env(next, cx);
    }

    fn set_env(&mut self, env: String, cx: &mut Context<Self>) {
        let typed = self.secret_input.as_ref();
        if let Some((key, _, _)) = typed.filter(|(_, i, _)| !i.read(cx).value().is_empty()) {
            self.note = Some(format!("Store or cancel the value for {key} first."));
            return cx.notify();
        }
        self.env = Some(env);
        self.secret_input = None;
        self.refresh_secrets(cx);
        cx.notify();
    }

    /// Asks the keystore which of the environment's secrets are set; never their values.
    fn refresh_secrets(&mut self, cx: &mut Context<Self>) {
        let keys = self
            .env
            .as_deref()
            .map(|e| secret_keys(&self.dir, e))
            .unwrap_or_default();
        // Shown once the keystore answers, so a guess is never on screen.
        self.secrets.clear();
        self.tell_assist();
        if keys.is_empty() {
            return;
        }
        let cmd = Command::SecretStatus {
            keys: keys.into_iter().map(SecretKey).collect(),
        };
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let Ok(Reply::Secrets(states)) = engine.call(cmd).await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.secrets = states.into_iter().map(|s| (s.key.0, s.set)).collect();
                this.tell_assist();
                cx.notify();
            });
        })
        .detach();
    }

    /// Keeps the editor's suggestions in step with the picked environment.
    fn tell_assist(&self) {
        *self.assist.0.borrow_mut() = assist::Known {
            dir: self.dir.clone(),
            env: self.env.clone(),
            secrets: self.secrets.clone(),
        };
    }

    /// Alt+Q, or `K` in vim's normal mode: what the variable at the cursor is.
    fn show_variable(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(o) = &self.open {
            o.editor.update(cx, |e, cx| e.show_hover(window, cx));
        }
    }

    /// Ctrl+Space: suggestions at the cursor, without typing.
    fn suggest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(o) = &self.open {
            o.editor.update(cx, |e, cx| e.show_completions(window, cx));
        }
    }

    /// Enter from outside the box that is open.
    fn send_box(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((key, input, _)) = &self.secret_input {
            let (key, value) = (key.clone(), input.read(cx).value().to_string());
            self.set_secret(key, value, window, cx);
        } else if let Some((input, _)) = &self.new_file {
            let typed = input.read(cx).value().to_string();
            self.create_file(&typed, window, cx);
        }
    }

    /// Closes the box for a secret, then runs `then`. A typed value is kept nowhere, so it asks.
    fn leave_secret(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let typed = self.secret_input.as_ref();
        let typed = typed.filter(|(_, i, _)| !i.read(cx).value().is_empty());
        let Some(key) = typed.map(|(k, _, _)| k.clone()) else {
            self.secret_input = None;
            then(self, window, cx);
            return cx.notify();
        };
        let (page, then) = (cx.entity().downgrade(), Rc::new(then));
        use gpui_component::WindowExt as _;
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (page, then) = (page.clone(), then.clone());
            let alert = alert
                .title("Drop the value?")
                .description(format!("The value you typed for {key} is not stored."));
            crate::ask::one_act(alert, "Drop it", 'd', "Cancel", move |window, cx| {
                let _ = page.update(cx, |p, cx| {
                    p.secret_input = None;
                    then(p, window, cx);
                    cx.notify();
                });
            })
        });
    }

    fn start_secret(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
        match &self.secret_input {
            Some((open, input, _)) if *open == key => {
                return input.clone().update(cx, |s, cx| s.focus(window, cx));
            }
            Some(_) => {
                return self.leave_secret(window, cx, move |p, window, cx| {
                    p.start_secret(key.clone(), window, cx)
                });
            }
            None => {}
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(format!("Value for {key}"))
        });
        let k = key.clone();
        let sub = cx.subscribe_in(
            &input,
            window,
            move |this, input, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    let value = input.read(cx).value().to_string();
                    this.set_secret(k.clone(), value, window, cx);
                }
            },
        );
        input.update(cx, |s, cx| s.focus(window, cx));
        crate::unsaved::watch_secret(&input, cx);
        self.secret_input = Some((key, input, sub));
        cx.notify();
    }

    /// Stores a secret through `secret.set`. The box comes back when it was refused.
    fn set_secret(
        &mut self,
        key: String,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut sent = self.secret_input.take();
        self.focus_editor(window, cx);
        let engine = self.engine.clone();
        let short = secrets::short_note(&value);
        cx.spawn(async move |this, cx| {
            let got = engine
                .call(Command::SecretSet {
                    key: SecretKey(key.clone()),
                    value,
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if got.is_err() && this.secret_input.is_none() {
                    this.secret_input = sent.take();
                }
                this.note = Some(match got {
                    Ok(_) => format!("Stored {key} in the keystore.{short}"),
                    Err(e) => format!("Could not store {key}: {}", e.message),
                });
                this.refresh_secrets(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Alt+F: the next file, the env file last.
    fn next_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut all = self.files.clone();
        all.push(ENV_FILE.to_owned());
        let at = self
            .open_name()
            .and_then(|n| all.iter().position(|f| f == n));
        let next = all[at.map_or(0, |i| (i + 1) % all.len())].clone();
        self.open_file(&next, window, cx);
        self.focus_editor(window, cx);
    }

    pub(crate) fn focus_editor(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(o) = &self.open {
            o.editor.update(cx, |e, cx| e.focus(window, cx));
        }
    }

    fn jump_to(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(o) = &self.open {
            o.editor.update(cx, |e, cx| {
                e.set_cursor_position(
                    gpui_component::input::Position::new(line as u32, 0),
                    window,
                    cx,
                )
            });
        }
    }

    /// A click on a request or a past send. The second half of a double-click may only be here
    /// because the list moved, so it does nothing.
    fn click_line(
        &mut self,
        ev: &gpui::ClickEvent,
        line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ev.click_count() == 1 {
            self.clicked = None;
            self.jump_to(line, window, cx);
        }
    }

    /// What the list shows, top to bottom.
    pub(crate) fn items(&self) -> Vec<Item> {
        let mut out = Vec::new();
        for name in self.files.iter().map(String::as_str).chain([ENV_FILE]) {
            out.push(Item::File(name.to_owned()));
            if self.open_name() == Some(name) {
                out.extend(self.rows.iter().map(|r| Item::Request(Some(r.line))));
                out.extend(
                    self.history
                        .iter()
                        .take(HISTORY_SHOWN)
                        .map(|s| Item::Request(s.row(&self.rows).map(|i| self.rows[i].line))),
                );
            }
        }
        out
    }

    fn place(&self) -> Option<Place> {
        let files = self.files.iter().map(String::as_str).chain([ENV_FILE]);
        let mut at = self.cursor;
        for name in files {
            if at == 0 {
                return Some(Place::File(name.to_owned()));
            }
            at -= 1;
            if self.open_name() != Some(name) {
                continue;
            }
            if let Some(r) = self.rows.get(at) {
                return Some(Place::Row(at, r.clone()));
            }
            at -= self.rows.len();
            let shown = self.history.len().min(HISTORY_SHOWN);
            if let Some(s) = self.history[..shown].get(at) {
                return Some(Place::Sent(s.clone()));
            }
            at -= shown;
        }
        None
    }

    /// Puts the list's cursor back on `place` after the list changed. When it is gone, the cursor
    /// goes to the open file, which sends nothing.
    fn hold(&mut self, place: Option<Place>) {
        if !self.in_list {
            return;
        }
        let first = {
            let open = self.open_name().unwrap_or(ENV_FILE);
            let at = self.files.iter().position(|f| f == open);
            at.unwrap_or(self.files.len()) + 1
        };
        let sent = self.history.iter().take(HISTORY_SHOWN);
        let at = match place {
            Some(Place::File(name)) => {
                self.cursor_to_file(&name);
                return;
            }
            // An edit may move a request, so the nearest one with its method and name.
            Some(Place::Row(was, r)) => (0..self.rows.len())
                .filter(|i| self.rows[*i].method == r.method && self.rows[*i].label == r.label)
                .min_by_key(|i| i.abs_diff(was)),
            Some(Place::Sent(s)) => sent
                .enumerate()
                .find(|(_, x)| **x == s)
                .map(|(i, _)| self.rows.len() + i),
            None => None,
        };
        self.cursor = at.map_or(first - 1, |i| first + i);
    }

    /// The request the editor's cursor is in.
    fn current_request(&self, cx: &App) -> Option<usize> {
        let line = self.open.as_ref()?.editor.read(cx).cursor_position().line as usize;
        let text = self.text(cx)?;
        let file = pabrica_http::parse_http(&text).ok()?;
        request_for_cursor(&text, &file, line)
    }

    fn cursor_to_file(&mut self, name: &str) {
        let at = |i: &Item| matches!(i, Item::File(f) if f == name);
        self.cursor = self.items().iter().position(at).unwrap_or(0);
    }

    fn list_go(&mut self, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.items();
        self.cursor = to.min(items.len().saturating_sub(1));
        // The History heading is a child of the list but not an item.
        let open = self.files.iter().position(|f| self.open_name() == Some(f));
        let heading = open
            .map(|i| i + self.rows.len())
            .filter(|_| !self.history.is_empty());
        self.list_scroll
            .scroll_to_item(self.cursor + usize::from(heading.is_some_and(|h| self.cursor > h)));
        // The editor follows, so Ctrl+Enter here sends the request the cursor is on.
        if let Some(Item::Request(Some(line))) = items.get(self.cursor) {
            self.jump_to(*line, window, cx);
            // Setting the cursor also takes the focus.
            window.focus(&self.list_focus, cx);
        }
        cx.notify();
    }

    /// Enter opens the file or request and moves to the editor; `l` shows it and stays.
    fn list_open(&mut self, stay: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Item::File(name)) = self.items().get(self.cursor).cloned() {
            if self.open_name() != Some(name.as_str()) {
                self.open_file(&name, window, cx);
            }
            // The file open before it may have shut above it.
            self.cursor_to_file(&name);
        }
        if !stay {
            self.focus_editor(window, cx);
        }
        cx.notify();
    }

    fn panes(&self) -> Vec<Pane> {
        let mut out = vec![Pane::List];
        out.extend(self.open.is_some().then_some(Pane::Editor));
        let shown = self.response.is_some() && self.error.is_none();
        let some = self.show_headers || self.body_view.is_some();
        out.extend((shown && some).then_some(Pane::Response));
        out
    }

    /// Where the response goes, from the config; a change of mine not saved yet wins.
    pub(crate) fn set_split(
        &mut self,
        split: pabrica_config::RestUiConfig,
        cx: &mut Context<Self>,
    ) {
        if self._save_split.is_none() && self.split != split {
            self.split = split;
            // Each keeps the size it was first drawn with.
            self.below = cx.new(|_| Default::default());
            self.beside = cx.new(|_| Default::default());
            cx.notify();
        }
    }

    fn save_split(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        self._save_split = Some(cx.spawn(async move |this, cx| {
            let wait = std::time::Duration::from_millis(500);
            cx.background_executor().timer(wait).await;
            let Ok(split) = this.update(cx, |p, _| p.split) else {
                return;
            };
            let patch = serde_json::json!({ "ui": { "rest": split } });
            let _ = engine.call(Command::ConfigPatch { patch }).await;
            let _ = this.update(cx, |p, _| p._save_split = None);
        }));
        cx.notify();
    }

    fn toggle_side(&mut self, cx: &mut Context<Self>) {
        self.split.right = !self.split.right;
        self.save_split(cx);
    }

    /// Keeps the response's size after a drag or a key.
    fn note_split(&mut self, cx: &mut Context<Self>) {
        let state = if self.split.right {
            &self.beside
        } else {
            &self.below
        };
        let Some(size) = state.read(cx).sizes().get(1).copied() else {
            return;
        };
        let size = Some(f32::from(size).round());
        match self.split.right {
            true => self.split.width = size,
            false => self.split.height = size,
        }
        self.save_split(cx);
    }

    /// Makes the pane with the keys bigger (`by` 1) or smaller (-1). From the list, the key is the
    /// side panel's, and this is false.
    pub(crate) fn resize_pane(
        &mut self,
        by: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let by = match self.pane(window, cx) {
            Pane::Editor if !self.full => -by,
            Pane::Response if !self.full => by,
            _ => {
                cx.propagate();
                return false;
            }
        };
        let state = if self.split.right {
            &self.beside
        } else {
            &self.below
        };
        state.clone().update(cx, |s, cx| {
            if let Some(size) = s.sizes().get(1).copied() {
                s.resize_panel(1, size + px(by * SPLIT_STEP), window, cx);
            }
        });
        self.note_split(cx);
        true
    }

    /// Puts the keys in the response.
    fn focus_response(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.body_view {
            _ if self.show_headers => window.focus(&self.headers_focus, cx),
            Some(b) => b.clone().update(cx, |b, cx| b.focus(window, cx)),
            None => self.body_keys = true,
        }
    }

    /// Whether the keys are anywhere in the page.
    pub(crate) fn has_keys(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    /// The response over the whole page, or back. False when there is no response to show.
    pub(crate) fn toggle_full(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.response.is_none() || self.error.is_some() {
            cx.propagate();
            return false;
        }
        self.full = !self.full;
        self.focus_response(window, cx);
        cx.notify();
        true
    }

    /// Whether the response still fills the page: going to another part of the page ends it.
    fn still_full(&self, window: &Window, cx: &App) -> bool {
        let editor = self.open.as_ref().map(|o| o.editor.focus_handle(cx));
        let away = self.list_focus.contains_focused(window, cx)
            || editor.is_some_and(|e| e.is_focused(window))
            || self.new_file.is_some()
            || self.secret_input.is_some()
            || self.renaming.is_some();
        self.full && self.response.is_some() && self.error.is_none() && (!away || self.body_keys)
    }

    /// `change` shows the response in another way, and the keys in it stay in it.
    fn show_response(
        &mut self,
        change: fn(&mut Self),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keyed = self.pane(window, cx) == Pane::Response;
        change(self);
        if keyed && self.show_headers {
            window.focus(&self.headers_focus, cx);
        }
        self.body_keys = keyed && !self.show_headers;
        cx.notify();
    }

    fn flip_raw(&mut self) {
        self.raw = !self.raw;
        self.body_view = None;
    }

    fn pane(&self, window: &Window, cx: &App) -> Pane {
        let body = self.body_view.as_ref();
        if self.list_focus.contains_focused(window, cx) {
            Pane::List
        } else if body.is_some_and(|b| b.focus_handle(cx).is_focused(window))
            || self.headers_focus.is_focused(window)
        {
            Pane::Response
        } else {
            Pane::Editor
        }
    }

    /// Ctrl+H/J/K/L inside the page. Past its first or last pane the shell takes over.
    fn pane_key(&mut self, step: PaneStep, window: &mut Window, cx: &mut Context<Self>) {
        let panes = self.panes();
        let here = self.pane(window, cx);
        let at = panes.iter().position(|p| *p == here);
        let to = match step {
            _ if self.full => None,
            PaneStep::Left if here == Pane::Response && self.split.right => Some(Pane::Editor),
            PaneStep::Left if here != Pane::List => Some(Pane::List),
            PaneStep::Right if here == Pane::List => panes.get(1).copied(),
            PaneStep::Right if here == Pane::Editor && self.split.right => {
                panes.iter().copied().find(|p| *p == Pane::Response)
            }
            PaneStep::Next => at.and_then(|i| panes.get(i + 1).copied()),
            PaneStep::Prev => at.and_then(|i| panes.get(i.checked_sub(1)?).copied()),
            _ => None,
        };
        match to {
            Some(Pane::List) => window.focus(&self.list_focus, cx),
            Some(Pane::Response) => self.focus_response(window, cx),
            Some(Pane::Editor) => self.focus_editor(window, cx),
            None => return cx.propagate(),
        }
        cx.notify();
    }

    fn file_list(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let current = self.current_request(cx);
        let keyed = self.list_focus.is_focused(window);
        let cursor = self.cursor;
        let mut at = 0;
        // Draws the cursor on the next item in line.
        let mut mark = move |d: gpui::Stateful<gpui::Div>, cx: &Context<Self>| {
            at += 1;
            let here = at - 1 == cursor;
            crate::theme::keyboard_cursor(d, here, keyed, cx)
                .children(here.then(|| crate::item_menu::here(cx)))
        };
        let mut list = v_flex()
            .id("rest-files")
            // On the list, not the row: the first click opens the file, which can move its row away.
            .on_click(cx.listener(|this, ev: &gpui::ClickEvent, window, cx| {
                if ev.click_count() == 2
                    && let Some(name) = this.clicked.take()
                {
                    this.start_rename(&name, window, cx);
                }
            }))
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.list_scroll)
            .p_2()
            .gap_0p5();
        let mut names = self.files.clone();
        names.push(ENV_FILE.to_owned());
        for (i, name) in names.into_iter().enumerate() {
            let open = self.open_name() == Some(name.as_str());
            let renaming = self.renaming.as_ref().filter(|r| r.from == name);
            let unsaved = self.drafts.contains_key(&name);
            let (env, discard) = (name == ENV_FILE, self.only_here(&name, cx));
            let (n, menu_name, page) = (name.clone(), name.clone(), cx.entity().downgrade());
            let row = match renaming {
                Some(r) => {
                    let _ = mark(div().id("rest-renaming"), cx);
                    self.rename_box(r, cx).into_any_element()
                }
                None => div()
                    .id(("rest-file", i))
                    .debug_selector(|| format!("rest-file-{name}"))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .text_sm()
                    .truncate()
                    .when(name == ENV_FILE, |d| {
                        d.mt_2().text_color(theme.muted_foreground)
                    })
                    .when(open, |d| {
                        d.bg(theme.secondary)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                    })
                    .hover(|d| d.bg(theme.secondary))
                    .map(|d| mark(d, cx))
                    .child(format!(
                        "{}{}",
                        if name == ENV_FILE {
                            "Environments"
                        } else {
                            &name
                        },
                        if unsaved { " *" } else { "" }
                    ))
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                        if ev.click_count() > 1 {
                            return;
                        }
                        this.clicked = (n != ENV_FILE).then(|| n.clone());
                        // A click on the open file only moves the keys there: its edits stay.
                        if this.open_name() != Some(n.as_str()) {
                            this.open_file(&n, window, cx);
                        }
                        this.focus_editor(window, cx);
                    }))
                    .when(name != ENV_FILE, |d| {
                        d.tooltip(|window, cx| {
                            let tip = format!(
                                "Double-click to rename ({}). {} moves the keys to this list",
                                crate::keymap::display_keys(RENAME_KEYS),
                                crate::keymap::display_keys(LIST_KEYS)
                            );
                            gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                        })
                    })
                    .map(|d| match env && !discard {
                        true => d.into_any_element(),
                        false => d
                            .context_menu(move |menu, _, _| {
                                let (page, name) = (page.clone(), menu_name.clone());
                                let (page_, name_) = (page.clone(), name.clone());
                                let rename = PopupMenuItem::new("Rename")
                                    .action(Box::new(Rename))
                                    .on_click(move |_, window, cx| {
                                        let _ = page
                                            .update(cx, |p, cx| p.start_rename(&name, window, cx));
                                    });
                                let label = if discard { "Discard" } else { "Delete" };
                                let drop = PopupMenuItem::new(label)
                                    .action(Box::new(Discard))
                                    .on_click(move |_, window, cx| {
                                        let _ = page_
                                            .update(cx, |p, cx| p.ask_delete(&name_, window, cx));
                                    });
                                menu.when(!env, |m| m.item(rename)).item(drop)
                            })
                            .into_any_element(),
                    }),
            };
            list = list.child(row);
            if open {
                for (j, r) in self.rows.iter().enumerate() {
                    let line = r.line;
                    list = list.child(
                        h_flex()
                            .id(("rest-request", j))
                            .pl_5()
                            .pr_2()
                            .py_0p5()
                            .gap_2()
                            .rounded_md()
                            .text_xs()
                            .when(current == Some(j), |d| d.bg(theme.secondary))
                            .hover(|d| d.bg(theme.secondary))
                            .map(|d| mark(d, cx))
                            .child(
                                div()
                                    .w(px(52.0))
                                    .flex_none()
                                    .text_color(theme.muted_foreground)
                                    .child(r.method.clone()),
                            )
                            .child(div().min_w_0().truncate().child(r.label.clone()))
                            .on_click(cx.listener(move |this, ev, window, cx| {
                                this.click_line(ev, line, window, cx)
                            })),
                    );
                }
                if !self.history.is_empty() {
                    list = list.child(
                        div()
                            .pl_5()
                            .pt_2()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("History"),
                    );
                }
                for (j, s) in self.history.iter().take(HISTORY_SHOWN).enumerate() {
                    let line = s.row(&self.rows).map(|i| self.rows[i].line);
                    let when = chrono::DateTime::from_timestamp_millis(s.at_ms)
                        .map(|t| {
                            t.with_timezone(&chrono::Local)
                                .format("%d %b %H:%M")
                                .to_string()
                        })
                        .unwrap_or_default();
                    let ok = (200..300).contains(&s.status);
                    list = list.child(
                        h_flex()
                            .id(("rest-sent", j))
                            .pl_5()
                            .pr_2()
                            .py_0p5()
                            .gap_2()
                            .rounded_md()
                            .text_xs()
                            .hover(|d| d.bg(theme.secondary))
                            .map(|d| mark(d, cx))
                            .tooltip({
                                let tip = format!(
                                    "{} · {} · {} ms · {}{}",
                                    s.request,
                                    status_label(s.status),
                                    s.elapsed_ms,
                                    size_label(s.size),
                                    s.env
                                        .as_ref()
                                        .map(|e| format!(" · {e}"))
                                        .unwrap_or_default()
                                );
                                move |window, cx| {
                                    gpui_component::tooltip::Tooltip::new(tip.clone())
                                        .build(window, cx)
                                }
                            })
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(if ok { theme.success } else { theme.danger })
                                    .child(s.status.to_string()),
                            )
                            .child(div().min_w_0().flex_1().truncate().child(s.request.clone()))
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(theme.muted_foreground)
                                    .child(when),
                            )
                            .when_some(line, |d, line| {
                                d.on_click(cx.listener(move |this, ev, window, cx| {
                                    this.click_line(ev, line, window, cx)
                                }))
                            }),
                    );
                }
            }
        }
        div()
            .w(px(240.0))
            .flex_none()
            .h_full()
            .relative()
            .border_r_1()
            .border_color(theme.border)
            .key_context("RestList")
            .track_focus(&self.list_focus)
            .on_action(
                cx.listener(|this, _: &ListDown, w, cx| this.list_go(this.cursor + 1, w, cx)),
            )
            .on_action(cx.listener(|this, _: &ListUp, w, cx| {
                this.list_go(this.cursor.saturating_sub(1), w, cx)
            }))
            .on_action(cx.listener(|this, _: &ListFirst, w, cx| this.list_go(0, w, cx)))
            .on_action(cx.listener(|this, _: &ListLast, w, cx| this.list_go(usize::MAX, w, cx)))
            .map(|d| {
                crate::keymap::on_jumps(d, cx, |this: &mut Self, j, w, cx| {
                    this.list_go(j.from(this.cursor, this.items().len()), w, cx)
                })
            })
            .on_action(cx.listener(|this, _: &ListOpen, w, cx| this.list_open(false, w, cx)))
            .on_action(cx.listener(|this, _: &ListShow, w, cx| this.list_open(true, w, cx)))
            .child(list)
            .child(crate::theme::focus_ring(keyed, cx))
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let dirty = self.dirty(cx);
        let discard = self.open_name().filter(|n| self.only_here(n, cx));
        let discard = discard.map(str::to_owned);
        let muted = |id: &'static str, text: String, tip: String| {
            div()
                .id(id)
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
        };
        let dir = self.dir.display().to_string();
        let copies = [("Copy path", dir.clone())];
        let mut left = h_flex().min_w_0().flex_wrap().gap_2().child(
            muted("rest-dir", short_path(&self.dir), dir)
                .context_menu(move |menu, _, _| crate::copy::menu(menu, &copies)),
        );
        if self.envs.is_empty() {
            left = left.child(match &self.env_error {
                Some(e) => muted("rest-no-env", e.clone(), e.clone()).max_w(px(260.0)),
                None => muted(
                    "rest-no-env",
                    "No environments".into(),
                    "Open Environments in the list to add some".into(),
                ),
            });
        } else {
            left = left.child(hint(ENV_KEYS));
            for (i, name) in self.envs.iter().enumerate() {
                let n = name.clone();
                left = left.child(
                    Button::new(("rest-env", i))
                        .label(name.clone())
                        .small()
                        .selected(self.env.as_ref() == Some(name))
                        .on_click(cx.listener(move |this, _, _, cx| this.set_env(n.clone(), cx))),
                );
            }
        }
        let buttons = h_flex()
            .debug_selector(|| "rest-buttons".into())
            .max_w_full()
            .flex_wrap()
            .gap_2()
            .child(
                Button::new("rest-new-file")
                    .label("New file")
                    .small()
                    .ghost()
                    .child(hint(NEW_FILE_KEYS))
                    .on_click(cx.listener(|this, _, window, cx| this.start_new_file(window, cx))),
            )
            .child(
                Button::new("rest-new-request")
                    .label("New request")
                    .small()
                    .ghost()
                    .child(hint(NEW_REQUEST_KEYS))
                    .on_click(cx.listener(|this, _, window, cx| this.new_request(window, cx))),
            )
            .when_some(discard, |d, name| {
                d.child(
                    Button::new("rest-discard")
                        .debug_selector(|| "rest-discard".into())
                        .label("Discard")
                        .tooltip("Drop this unsaved text: there is no such file on disk")
                        .small()
                        .ghost()
                        .child(hint(DISCARD_KEYS))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.ask_delete(&name, window, cx)
                        })),
                )
            })
            .child(
                Button::new("rest-save")
                    .label(if dirty { "Save *" } else { "Save" })
                    .small()
                    .ghost()
                    .child(hint(SAVE_KEYS))
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            )
            .child(
                Button::new("rest-send")
                    .label(if self.busy { "Sending..." } else { "Send" })
                    .small()
                    .primary()
                    .child(hint(SEND_KEYS))
                    .on_click(cx.listener(|this, _, window, cx| this.send_here(window, cx))),
            );
        // Too narrow for one line, the buttons take a second one rather than run off the edge.
        h_flex()
            .flex_none()
            .flex_wrap()
            .px_3()
            .py_2()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(left)
            .child(div().flex_1())
            .child(buttons)
    }

    fn response_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme().clone();
        if let Some(e) = &self.error {
            return div()
                .p_3()
                .text_sm()
                .text_color(theme.danger)
                .child(e.clone())
                .into_any_element();
        }
        let Some(r) = &self.response else {
            return div()
                .p_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Put the cursor in a request and press Ctrl+Enter to send it.")
                .into_any_element();
        };
        let ok = (200..300).contains(&r.status);
        let summary = h_flex()
            .flex_none()
            .flex_wrap()
            .px_3()
            .py_1()
            .gap_x_3()
            .text_sm()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(if ok { theme.success } else { theme.danger })
                    .child(status_label(r.status)),
            )
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .child(format!("{} ms", r.elapsed_ms)),
            )
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .child(size_label(r.size)),
            )
            .child(
                div()
                    .min_w_0()
                    .max_w_full()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(r.request.clone()),
            )
            .child(div().flex_1());
        let buttons = h_flex()
            .debug_selector(|| "rest-response-buttons".into())
            .max_w_full()
            .flex_wrap()
            .gap_1()
            .child(
                Button::new("rest-copy-body")
                    .label("Copy body")
                    .small()
                    .ghost()
                    .disabled(r.binary)
                    .tooltip(if r.binary {
                        "The body is not text, so a copy would not be right"
                    } else {
                        "Copy the body as it shows here"
                    })
                    .child(hint(COPY_BODY_KEYS))
                    .on_click(cx.listener(|this, _, _, cx| this.copy_body(cx))),
            )
            .child(
                Button::new("rest-headers")
                    .label("Headers")
                    .small()
                    .ghost()
                    .selected(self.show_headers)
                    .child(hint(HEADERS_KEYS))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.show_response(|p| p.show_headers = !p.show_headers, window, cx)
                    })),
            )
            .child(
                Button::new("rest-raw")
                    .label("Pretty")
                    .tooltip("JSON with one field on each line, or as it was received")
                    .small()
                    .ghost()
                    .selected(!self.raw)
                    .child(hint(RAW_KEYS))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.show_response(Self::flip_raw, window, cx)
                    })),
            )
            .child(
                Button::new("rest-side")
                    .icon(match self.split.right {
                        true => IconName::PanelBottom,
                        false => IconName::PanelRight,
                    })
                    .tooltip(match self.split.right {
                        true => "Show the response below the editor",
                        false => "Show the response to the right of the editor",
                    })
                    .small()
                    .ghost()
                    .child(hint(SIDE_KEYS))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_side(cx))),
            )
            .child(
                Button::new("rest-full")
                    .icon(match self.full {
                        true => IconName::Minimize2,
                        false => IconName::Maximize2,
                    })
                    .tooltip(match self.full {
                        true => "Back to the editor (Esc)",
                        false => "Only the response, on the whole page",
                    })
                    .small()
                    .ghost()
                    .children(
                        ActiveKeys::get(cx)
                            .label(&ToggleModalDetail)
                            .map(|k| crate::keymap::key_hint(&k)),
                    )
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.toggle_full(w, cx);
                    })),
            );
        let summary = summary.child(buttons);
        let body: gpui::AnyElement = if self.show_headers {
            let keyed = self.headers_focus.is_focused(window);
            let mut list = v_flex().relative().p_3().gap_1().text_sm();
            if keyed {
                list = list.child(self.headers_at.band(window.line_height(), true, cx));
            }
            let title = |t: &'static str| div().font_weight(gpui::FontWeight::SEMIBOLD).child(t);
            let own = r.request_headers.iter().map(Some);
            let sent = [None].into_iter().chain(own);
            let came = [None].into_iter().chain(r.headers.iter().map(Some));
            for (i, line) in sent.chain(came).enumerate() {
                let Some((k, v)) = line else {
                    list = list.child(title(if i == 0 { "Request" } else { "Response" }));
                    continue;
                };
                list = list.child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .text_color(theme.muted_foreground)
                                .child(format!("{k}:")),
                        )
                        .child(SelectableText::new(("rest-h", i), v.clone())),
                );
            }
            let list = list.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Host, User-Agent, Accept and Content-Length are added to a request that does not set them."),
            );
            let pane = div()
                .id("rest-resp-headers")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.headers_scroll)
                .track_focus(&self.headers_focus)
                .key_context(HEADERS);
            crate::reading_cursor::on_moves(pane, cx, |p: &mut Self, m, window, cx| {
                p.headers_at.go(m, window.line_height(), &p.headers_scroll);
                cx.notify();
            })
            .child(list)
            .into_any_element()
        } else {
            let (text, lang) = shown_body(&r.body, self.raw);
            let view = self.body_view.get_or_insert_with(|| {
                cx.new(|cx| {
                    EditorState::new(window, cx)
                        .language(lang)
                        .soft_wrap(true)
                        .default_value(text)
                })
            });
            if std::mem::take(&mut self.body_keys) {
                view.update(cx, |b, cx| b.focus(window, cx));
            }
            Editor::new(view)
                .readonly(true)
                .bordered(false)
                .h_full()
                .into_any_element()
        };
        v_flex()
            .size_full()
            .child(summary)
            .when(r.binary, |d| {
                d.child(
                    div()
                        .px_3()
                        .text_xs()
                        .text_color(theme.warning)
                        .child("The body is not text; shown as best it can be."),
                )
            })
            .when(r.hidden, |d| {
                d.child(
                    div()
                        .px_3()
                        .text_xs()
                        .text_color(theme.warning)
                        .child("The server sent back a secret from the keystore. It shows as ••••••, also in what you copy."),
                )
            })
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }
}

impl RestPage {
    /// The editor and the response with a line between them to drag.
    fn split_view(
        &self,
        editor: impl IntoElement,
        response: impl IntoElement,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let room = window.viewport_size();
        let (group, size) = match self.split.right {
            true => (
                h_resizable("rest-split-right").with_state(&self.beside),
                // About half of what the sidebar and the list leave.
                (self.split.width).unwrap_or((f32::from(room.width) - 500.0) / 2.0),
            ),
            false => (
                v_resizable("rest-split-below").with_state(&self.below),
                self.split.height.unwrap_or(f32::from(room.height) * 0.4),
            ),
        };
        let page = cx.weak_entity();
        let range = px(MIN_PANE)..px(4000.0);
        let group = group
            .on_resize(move |_, _, cx| {
                let _ = page.update(cx, |p, cx| p.note_split(cx));
            })
            .child(resizable_panel().size_range(range.clone()).child(editor))
            .child(
                resizable_panel()
                    .size(px(size.max(MIN_PANE)))
                    .size_range(range)
                    .child(response),
            );
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(group)
            .into_any_element()
    }

    /// The environment's keystore keys: set ones muted, missing ones with a Set button.
    fn secrets_row(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let open = self.secret_input.as_ref().map(|(k, _, _)| k);
        // A box I typed in shows until I close it, also when its key left the list.
        let left = open.filter(|k| !self.secrets.iter().any(|(s, _)| s == *k));
        let all: Vec<_> = (self.secrets.iter().cloned())
            .chain(left.map(|k| (k.clone(), false)))
            .collect();
        if all.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let row = match &self.secret_input {
            Some(_) => self.leave.around(h_flex()).track_focus(self.leave.form()),
            None => h_flex(),
        };
        let mut row = row
            .key_context(INPUT_CONTEXT)
            .on_action(cx.listener(|this, _: &CancelInput, window, cx| {
                this.leave_secret(window, cx, |p, window, cx| p.focus_editor(window, cx))
            }))
            .px_3()
            .py_1()
            .gap_2()
            .text_xs()
            .border_b_1()
            .border_color(theme.border)
            .child(div().text_color(theme.muted_foreground).child("Keystore:"));
        for (i, (key, set)) in all.iter().enumerate() {
            if let Some((k, input, _)) = &self.secret_input
                && k == key
            {
                row = row
                    .child(div().w(px(260.0)).child(Input::new(input).small()))
                    .child(
                        div().text_color(theme.muted_foreground).child(
                            self.leave
                                .hint("Enter stores it, Esc leaves the box", window),
                        ),
                    );
                continue;
            }
            row = row.child(
                div()
                    .text_color(if *set {
                        theme.muted_foreground
                    } else {
                        theme.warning
                    })
                    .child(if *set {
                        format!("{key} set")
                    } else {
                        format!("{key} missing")
                    }),
            );
            let k = key.clone();
            row = row.child(
                Button::new(("rest-secret", i))
                    .label(if *set { "Replace" } else { "Set" })
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_secret(k.clone(), window, cx)
                    })),
            );
        }
        Some(row)
    }
}

impl Render for RestPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        self.track_pane(window, cx);
        if !self.in_list {
            let open = self.open_name().map(str::to_owned);
            self.cursor_to_file(open.as_deref().unwrap_or_default());
            self.cursor += self.current_request(cx).map_or(0, |i| i + 1);
        }
        self.cursor = self.cursor.min(self.items().len() - 1);
        self.full = self.still_full(window, cx);
        let toolbar = self.toolbar(cx);
        let files = self.file_list(window, cx);
        let block = (self.open.as_ref())
            .filter(|_| vim_editor::holds_keys(self.vim.as_ref()))
            .map(|o| vim_editor::block(&o.editor));
        let editor: gpui::AnyElement = match &self.open {
            Some(o) => {
                let editor = Editor::new(&o.editor)
                    .readonly(vim_editor::holds_keys(self.vim.as_ref()))
                    .bordered(false)
                    .context_menu({
                        let editor = o.editor.clone();
                        move |menu, _, cx| {
                            let menu = menu.menu("Make secret", Box::new(MakeSecret)).separator();
                            let can = editor.read(cx).context_menu_capabilities();
                            gpui_component::input::default_context_menu(menu, can)
                        }
                    })
                    .h_full();
                let around = o.endings.around(div().size_full());
                around.child(editor).into_any_element()
            }
            None => div()
                .p_4()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(format!(
                    "No collections yet. Press Ctrl+Alt+N for a new .http file in {}. Secrets go in the keystore: write {{ \"keystore\": \"rest:dev\" }} in Environments, then set its value in the Keystore row.",
                    self.dir.display()
                ))
                .into_any_element(),
        };
        // What does not fit beside the mode goes on a line below, never past the edge.
        let mut status = h_flex()
            .debug_selector(|| "rest-status".into())
            .flex_none()
            .flex_wrap()
            .px_3()
            .py_1()
            .gap_x_3()
            .text_xs()
            .text_color(theme.muted_foreground);
        if let Some(v) = self.vim.as_ref().filter(|_| self.open.is_some()) {
            status = status.child(
                div()
                    .flex_none()
                    .font_family(theme.mono_font_family.clone())
                    .child(v.label()),
            );
        }
        if let Some(e) = &self.parse_error {
            status = status.child(div().max_w_full().text_color(theme.danger).child(e.clone()));
        }
        if let Some(n) = &self.note {
            status = status.child(
                div()
                    .debug_selector(|| "rest-note".into())
                    .max_w_full()
                    .child(n.clone()),
            );
        }
        let response = self.response_pane(window, cx);
        let new_file = self.new_file.as_ref().map(|(input, _)| {
            let bar = match &self.secret_input {
                Some(_) => h_flex(),
                None => self.leave.around(h_flex()).track_focus(self.leave.form()),
            };
            bar.key_context(INPUT_CONTEXT)
                .on_action(cx.listener(|this, _: &CancelInput, window, cx| {
                    this.new_file = None;
                    this.focus_editor(window, cx);
                    cx.notify();
                }))
                .px_3()
                .py_2()
                .gap_2()
                .border_b_1()
                .border_color(theme.border)
                .child(div().text_sm().child("New file"))
                .child(div().w(px(320.0)).child(Input::new(input).small()))
                .child(
                    div().text_xs().text_color(theme.muted_foreground).child(
                        self.leave
                            .hint("Enter makes it, Esc leaves the box", window),
                    ),
                )
        });
        let secrets = self.secrets_row(window, cx);
        let warnings = self.warnings_row(cx);
        // The error has no text to move in.
        if self.in_response && self.error.is_some() {
            self.focus_editor(window, cx);
        }
        self.in_response = self.pane(window, cx) == Pane::Response;
        let editor_keyed = self.focus_handle(cx).is_focused(window) && self.open.is_some();
        let pane = self.pane(window, cx);
        let ring = |p: Pane| pane == p && (p != Pane::Editor || editor_keyed);
        let response = div()
            .size_full()
            .relative()
            // It takes no typing, so the leader key works in it too.
            .key_context(match self.vim.is_some() {
                true => EDITOR_NORMAL,
                false => EDITOR_CONTEXT,
            })
            .debug_selector(|| "rest-response".into())
            .child(response)
            .child(crate::zoom::on_wheel())
            .child(crate::theme::focus_ring(ring(Pane::Response), cx));
        let editor = v_flex()
            .size_full()
            .min_w_0()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .key_context(match vim_editor::holds_keys(self.vim.as_ref()) {
                        true => EDITOR_NORMAL,
                        false => EDITOR_CONTEXT,
                    })
                    .debug_selector(|| "rest-editor".into())
                    .child(editor)
                    .child(crate::zoom::on_wheel())
                    .children(block)
                    .child(crate::theme::focus_ring(ring(Pane::Editor), cx)),
            )
            .child(status);
        // Full screen shows the response alone.
        let (response, split) = match self.full {
            true => (Some(div().flex_1().min_h_0().child(response)), None),
            false => (None, Some(self.split_view(editor, response, window, cx))),
        };
        v_flex()
            .size_full()
            .key_context(if self.full { FULL_BOTH } else { CONTEXT })
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Send, window, cx| this.send_here(window, cx)))
            .on_action(cx.listener(|this, _: &Save, window, cx| this.save(window, cx)))
            .on_action(cx.listener(|this, _: &CopyBody, _, cx| this.copy_body(cx)))
            .on_action(cx.listener(|this, _: &ToggleSide, _, cx| this.toggle_side(cx)))
            .on_action(cx.listener(|this, _: &ToggleModalDetail, w, cx| {
                this.toggle_full(w, cx);
            }))
            .on_action(cx.listener(|this, _: &LeaveFull, w, cx| {
                // In the find box of the response, Esc closes the box.
                match this.full && this.pane(w, cx) == Pane::Response {
                    true => {
                        this.toggle_full(w, cx);
                    }
                    false => cx.propagate(),
                }
            }))
            .on_action(cx.listener(|this, _: &WidenPanel, w, cx| {
                this.resize_pane(1.0, w, cx);
            }))
            .on_action(cx.listener(|this, _: &NarrowPanel, w, cx| {
                this.resize_pane(-1.0, w, cx);
            }))
            .on_action(cx.listener(|this, _: &NewRequest, window, cx| this.new_request(window, cx)))
            .on_action(cx.listener(|this, _: &NewFile, window, cx| this.start_new_file(window, cx)))
            .on_action(cx.listener(|this, _: &Rename, window, cx| {
                if let Some(name) = this.keyed_file(window) {
                    this.start_rename(&name, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Discard, window, cx| {
                if let Some(name) = this.keyed_file(window) {
                    this.ask_delete(&name, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FocusList, window, cx| {
                window.focus(&this.list_focus, cx);
                cx.notify();
            }))
            .on_action(
                cx.listener(|this, _: &FocusPaneLeft, w, cx| this.pane_key(PaneStep::Left, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &FocusPaneRight, w, cx| {
                    this.pane_key(PaneStep::Right, w, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &FocusPaneNext, w, cx| this.pane_key(PaneStep::Next, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &FocusPanePrev, w, cx| this.pane_key(PaneStep::Prev, w, cx)),
            )
            .on_action(cx.listener(|this, _: &Suggest, w, cx| this.suggest(w, cx)))
            .on_action(cx.listener(|this, _: &ShowVariable, w, cx| this.show_variable(w, cx)))
            .on_action(cx.listener(|this, _: &MakeSecret, w, cx| this.make_secret(w, cx)))
            .on_action(cx.listener(|this, _: &NextEnv, _, cx| this.next_env(cx)))
            .on_action(cx.listener(|this, _: &NextFile, window, cx| this.next_file(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleRaw, window, cx| {
                this.show_response(Self::flip_raw, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleHeaders, window, cx| {
                this.show_response(|p| p.show_headers = !p.show_headers, window, cx)
            }))
            .map(|d| match response {
                Some(only) => d.child(only),
                None => d
                    .child(toolbar)
                    .children(new_file)
                    .children(secrets)
                    .children(warnings)
                    .child(h_flex().flex_1().min_h_0().child(files).children(split)),
            })
    }
}

#[cfg(test)]
mod tests;
