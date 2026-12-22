//! The REST page, like Postman: `.http` collections in `<config>/rest/`, an environment from
//! `http-client.env.json`, an editor for the file and the response below. Sending goes through
//! `rest.send`, so keystore secrets fill in inside the engine. See `docs/specs/rest.md`.

mod logic;

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, Global, InteractiveElement,
    IntoElement, KeyBinding, ParentElement, Render, Styled, Subscription, Window, div, prelude::*,
    px,
};
use gpui_base::SelectableText;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_component::{ActiveTheme, Disableable, Selectable, Sizable, h_flex, v_flex};
use pabrica_core::rest::{RestResponse, RestSend};
use pabrica_core::{Command, EngineHandle, Reply, SecretKey};

use crate::detail::files::{vim::Vim, vim_editor};
pub use logic::*;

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
        SaveResponse,
        CancelInput,
    ]
);

pub const CONTEXT: &str = "RestPage";
/// The new file name, rename and secret boxes: Esc closes them.
const INPUT_CONTEXT: &str = "RestInput";
// Every key has a modifier or is a function key, so typing in the editor is never taken.
const SEND_KEYS: &str = "ctrl-enter";
const SAVE_KEYS: &str = "ctrl-s";
const NEW_REQUEST_KEYS: &str = "alt-n";
const NEW_FILE_KEYS: &str = "ctrl-alt-n";
const RENAME_KEYS: &str = "f2";
const ENV_KEYS: &str = "alt-e";
const FILE_KEYS: &str = "alt-f";
const RAW_KEYS: &str = "alt-r";
const HEADERS_KEYS: &str = "alt-v";
const SAVE_RESPONSE_KEYS: &str = "ctrl-shift-s";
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
        KeyBinding::new(ENV_KEYS, NextEnv, c),
        KeyBinding::new(FILE_KEYS, NextFile, c),
        KeyBinding::new(RAW_KEYS, ToggleRaw, c),
        KeyBinding::new(HEADERS_KEYS, ToggleHeaders, c),
        KeyBinding::new(SAVE_RESPONSE_KEYS, SaveResponse, c),
        KeyBinding::new("escape", CancelInput, Some(INPUT_CONTEXT)),
    ]);
}

fn hint(keys: &str) -> impl IntoElement + use<> {
    crate::keymap::key_hint(&crate::keymap::display_keys(keys))
}

/// The file open in the editor.
struct Open {
    name: String,
    editor: Entity<EditorState>,
    /// The text on disk, to tell unsaved edits.
    saved: String,
    _sub: Subscription,
}

/// The file whose name is being changed, in place in the list.
struct Renaming {
    from: String,
    input: Entity<InputState>,
    error: Option<String>,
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
    drafts: HashMap<String, String>,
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
    new_file: Option<(Entity<InputState>, Subscription)>,
    renaming: Option<Renaming>,
    /// The file name last clicked, for a double-click to rename.
    clicked: Option<String>,
    /// The environment's keystore keys and whether each is set.
    pub(crate) secrets: Vec<(String, bool)>,
    /// The key being set and its masked box.
    secret_input: Option<(String, Entity<InputState>, Subscription)>,
    /// Where each file's send history is kept; none in tests.
    pub(crate) history_dir: Option<PathBuf>,
    /// The open file's sends, newest first.
    pub(crate) history: Vec<Sent>,
    note: Option<String>,
    /// Vim keys in the editor, when `Config::editor_vim` says so.
    vim: Option<Vim>,
    _vim_keys: Option<Subscription>,
    focus: FocusHandle,
}

impl Focusable for RestPage {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.open {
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
        let mut page = Self {
            engine,
            dir,
            files: Vec::new(),
            envs: Vec::new(),
            env_error: None,
            env: None,
            open: None,
            drafts: HashMap::new(),
            rows: Vec::new(),
            parse_error: None,
            busy: false,
            sending: None,
            response: None,
            error: None,
            body_view: None,
            raw: false,
            show_headers: false,
            new_file: None,
            renaming: None,
            clicked: None,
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
            vim: None,
            _vim_keys: None,
            focus: cx.focus_handle(),
        };
        page.reload(window, cx);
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
        let save = out.save;
        // `u` sets the whole text, which sends no change event.
        if vim_editor::carry_out(out, &editor, true, window, cx) {
            self.parse(cx);
        }
        if save {
            self.save(window, cx);
        }
        cx.notify();
    }

    /// Re-reads the folder and env names, keeping the open file when it is still there.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.files = list_files(&self.dir);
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
        self.open
            .as_ref()
            .is_some_and(|o| o.editor.read(cx).value().as_ref() != o.saved.as_str())
    }

    /// Opens `name` from the folder; the env file opens with a template when it is missing.
    /// Unsaved edits in the file it replaces are kept for when that one is opened again.
    pub(crate) fn open_file(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.dir.join(name);
        let (text, saved) = match std::fs::read_to_string(&path) {
            Ok(t) => (t.clone(), t),
            Err(_) if name == ENV_FILE => (NEW_ENV.to_owned(), String::new()),
            Err(e) => {
                self.note = Some(format!("{}: {e}", path.display()));
                return;
            }
        };
        self.renaming = None;
        if self.dirty(cx)
            && let Some(o) = &self.open
        {
            let edits = o.editor.read(cx).value().to_string();
            self.drafts.insert(o.name.clone(), edits);
        }
        let text = self.drafts.remove(name).unwrap_or(text);
        let lang = if name == ENV_FILE { "json" } else { "text" };
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(lang)
                .soft_wrap(false)
                .default_value(text)
        });
        let sub = cx.subscribe(
            &editor,
            |this: &mut Self, _, ev: &InputEvent, cx| match ev {
                InputEvent::Change => {
                    this.parse(cx);
                    cx.notify();
                }
                // Ctrl+Enter in the editor: it does not insert a line, it sends.
                InputEvent::PressEnter {
                    secondary: true, ..
                } => this.send(cx),
                _ => {}
            },
        );
        if let Some(v) = &mut self.vim {
            v.change_text();
        }
        self.open = Some(Open {
            name: name.to_owned(),
            editor,
            saved,
            _sub: sub,
        });
        self.history = self
            .history_dir
            .as_ref()
            .map(|d| load_history(d, name))
            .unwrap_or_default();
        self.note = None;
        self.parse(cx);
        cx.notify();
    }

    fn parse(&mut self, cx: &App) {
        let Some(text) = self.text(cx) else {
            self.rows.clear();
            return;
        };
        if self.open_name() == Some(ENV_FILE) {
            self.rows.clear();
            self.parse_error = pabrica_http::parse_env(&text).err().map(|e| e.to_string());
            return;
        }
        match requests(&text) {
            Ok((_, rows)) => {
                self.rows = rows;
                self.parse_error = None;
            }
            Err(e) => self.parse_error = Some(e),
        }
    }

    /// Ctrl+Enter: the request under the cursor, with the editor's text as it stands.
    pub(crate) fn send(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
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
        let Some(request) = request_for_cursor(&text, &file, line) else {
            self.error = Some("This file has no request to send.".into());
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
            Ok(all) if self.open_name() == Some(file) => self.history = all,
            Ok(_) => {}
            Err(e) => self.note = Some(format!("Could not keep the send history: {e}")),
        }
    }

    /// Saves the response body to a file the user picks.
    pub(crate) fn save_response(&mut self, cx: &mut Context<Self>) {
        // A body that is not text was decoded lossily, so a saved copy would be wrong.
        let Some(r) = self.response.as_ref().filter(|r| !r.binary) else {
            return;
        };
        let body = r.body.clone();
        let name = response_file_name(&r.request, &body);
        let start = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
            .unwrap_or_else(|| self.dir.clone());
        let rx = cx.prompt_for_new_path(&start, Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else {
                return;
            };
            let note = match std::fs::write(&path, body) {
                Ok(()) => format!("Saved the response to {}", path.display()),
                Err(e) => format!("Could not save {}: {e}", path.display()),
            };
            let _ = this.update(cx, |this, cx| {
                this.note = Some(note);
                cx.notify();
            });
        })
        .detach();
    }

    /// Ctrl+S: writes the editor's text back to its file, making the folder if needed.
    pub(crate) fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let text = open.editor.read(cx).value().to_string();
        let path = self.dir.join(&open.name);
        let wrote = std::fs::create_dir_all(&self.dir).and_then(|_| std::fs::write(&path, &text));
        match wrote {
            Ok(()) => {
                open.saved = text;
                self.note = Some(format!("Saved {}", path.display()));
                // The env file may have new environments.
                self.reload(window, cx);
            }
            Err(e) => self.note = Some(format!("Could not save {}: {e}", path.display())),
        }
        cx.notify();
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
        if path.exists() {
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
        self.files = list_files(&self.dir);
        self.open_file(&name, window, cx);
        if let Some(o) = &self.open {
            o.editor.update(cx, |e, cx| e.focus(window, cx));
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
        self.renaming = Some(Renaming {
            from: name.to_owned(),
            input,
            error: None,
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
        let Some(r) = &mut self.renaming else {
            return;
        };
        cx.notify();
        let from = r.from.clone();
        let to = match file_name(typed).and_then(|to| {
            rename_file(&self.dir, &from, &to)?;
            Ok(to)
        }) {
            Ok(to) => to,
            Err(e) => {
                r.error = Some(e);
                return;
            }
        };
        self.renaming = None;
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
            self.files = list_files(&self.dir);
        }
        self.focus_editor(window, cx);
    }

    fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.renaming = None;
        self.focus_editor(window, cx);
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
                cx.notify();
            });
        })
        .detach();
    }

    fn start_secret(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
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
        self.secret_input = Some((key, input, sub));
        cx.notify();
    }

    /// Stores a secret through `secret.set`; the page keeps no copy.
    fn set_secret(
        &mut self,
        key: String,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.secret_input = None;
        self.focus_editor(window, cx);
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine
                .call(Command::SecretSet {
                    key: SecretKey(key.clone()),
                    value,
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.note = Some(match got {
                    Ok(_) => format!("Stored {key} in the keystore."),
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

    fn focus_editor(&self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn file_list(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let cursor_line = self
            .open
            .as_ref()
            .map(|o| o.editor.read(cx).cursor_position().line as usize);
        let current = self.text(cx).and_then(|t| {
            let f = pabrica_http::parse_http(&t).ok()?;
            request_for_cursor(&t, &f, cursor_line?)
        });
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
            .w(px(240.0))
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(theme.border)
            .p_2()
            .gap_0p5();
        let mut names = self.files.clone();
        names.push(ENV_FILE.to_owned());
        for (i, name) in names.into_iter().enumerate() {
            let open = self.open_name() == Some(name.as_str());
            let renaming = self.renaming.as_ref().filter(|r| r.from == name);
            let unsaved = self.drafts.contains_key(&name);
            let (n, menu_name, page) = (name.clone(), name.clone(), cx.entity().downgrade());
            let row = match renaming {
                Some(r) => self.rename_box(r, cx).into_any_element(),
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
                                "Double-click to rename ({})",
                                crate::keymap::display_keys(RENAME_KEYS)
                            );
                            gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                        })
                    })
                    .map(|d| match name == ENV_FILE {
                        true => d.into_any_element(),
                        false => d
                            .context_menu(move |menu, _, _| {
                                let (page, name) = (page.clone(), menu_name.clone());
                                menu.item(
                                    PopupMenuItem::new("Rename")
                                        .action(Box::new(Rename))
                                        .on_click(move |_, window, cx| {
                                            let _ = page.update(cx, |p, cx| {
                                                p.start_rename(&name, window, cx)
                                            });
                                        }),
                                )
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
        let _ = window;
        list
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let dirty = self.dirty(cx);
        let mut bar =
            h_flex()
                .px_3()
                .py_2()
                .gap_2()
                .border_b_1()
                .border_color(theme.border)
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("REST"))
                .child(div().text_xs().text_color(theme.muted_foreground).child(
                    SelectableText::new("rest-dir", self.dir.display().to_string()),
                ))
                .child(div().flex_1());
        if self.envs.is_empty() {
            bar = bar.child(div().text_xs().text_color(theme.muted_foreground).child(
                match &self.env_error {
                    Some(e) => e.clone(),
                    None => "No environments: open Environments to add some".into(),
                },
            ));
        } else {
            bar = bar.child(hint(ENV_KEYS));
            for (i, name) in self.envs.iter().enumerate() {
                let n = name.clone();
                bar = bar.child(
                    Button::new(("rest-env", i))
                        .label(name.clone())
                        .small()
                        .selected(self.env.as_ref() == Some(name))
                        .on_click(cx.listener(move |this, _, _, cx| this.set_env(n.clone(), cx))),
                );
            }
        }
        bar.child(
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
                .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
        )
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
            .px_3()
            .py_1()
            .gap_3()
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
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(r.request.clone()),
            )
            .child(div().flex_1())
            .child(
                Button::new("rest-save-response")
                    .label("Save body")
                    .small()
                    .ghost()
                    .disabled(r.binary)
                    .tooltip(if r.binary {
                        "The body is not text, so it cannot be saved as received"
                    } else {
                        "Save the response body to a file"
                    })
                    .child(hint(SAVE_RESPONSE_KEYS))
                    .on_click(cx.listener(|this, _, _, cx| this.save_response(cx))),
            )
            .child(
                Button::new("rest-headers")
                    .label(format!("Headers ({})", r.headers.len()))
                    .small()
                    .ghost()
                    .selected(self.show_headers)
                    .child(hint(HEADERS_KEYS))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_headers = !this.show_headers;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("rest-raw")
                    .label("Raw")
                    .small()
                    .ghost()
                    .selected(self.raw)
                    .child(hint(RAW_KEYS))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.raw = !this.raw;
                        this.body_view = None;
                        cx.notify();
                    })),
            );
        let body: gpui::AnyElement = if self.show_headers {
            let mut list = v_flex()
                .id("rest-resp-headers")
                .p_3()
                .gap_1()
                .overflow_y_scroll()
                .text_sm();
            for (i, (k, v)) in r.headers.iter().enumerate() {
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
            list.into_any_element()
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
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }
}

impl RestPage {
    /// The environment's keystore keys: set ones muted, missing ones with a Set button.
    fn secrets_row(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if self.secrets.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let mut row = h_flex()
            .key_context(INPUT_CONTEXT)
            .on_action(cx.listener(|this, _: &CancelInput, window, cx| {
                this.secret_input = None;
                this.focus_editor(window, cx);
                cx.notify();
            }))
            .px_3()
            .py_1()
            .gap_2()
            .text_xs()
            .border_b_1()
            .border_color(theme.border)
            .child(div().text_color(theme.muted_foreground).child("Keystore:"));
        for (i, (key, set)) in self.secrets.iter().enumerate() {
            if let Some((k, input, _)) = &self.secret_input
                && k == key
            {
                row = row
                    .child(div().w(px(260.0)).child(Input::new(input).small()))
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child("Enter stores it, Esc cancels"),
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
        let toolbar = self.toolbar(cx);
        let files = self.file_list(window, cx);
        let editor: gpui::AnyElement = match &self.open {
            Some(o) => Editor::new(&o.editor)
                .readonly(vim_editor::holds_keys(self.vim.as_ref()))
                .bordered(false)
                .h_full()
                .into_any_element(),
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
        let mut status = h_flex()
            .px_3()
            .py_1()
            .gap_3()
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
            status = status.child(div().text_color(theme.danger).child(e.clone()));
        }
        if let Some(n) = &self.note {
            status = status.child(n.clone());
        }
        let response = self.response_pane(window, cx);
        let new_file = self.new_file.as_ref().map(|(input, _)| {
            h_flex()
                .key_context(INPUT_CONTEXT)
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
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Enter makes it, Esc cancels"),
                )
        });
        let secrets = self.secrets_row(cx);
        v_flex()
            .size_full()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Send, _, cx| this.send(cx)))
            .on_action(cx.listener(|this, _: &Save, window, cx| this.save(window, cx)))
            .on_action(cx.listener(|this, _: &SaveResponse, _, cx| this.save_response(cx)))
            .on_action(cx.listener(|this, _: &NewRequest, window, cx| this.new_request(window, cx)))
            .on_action(cx.listener(|this, _: &NewFile, window, cx| this.start_new_file(window, cx)))
            .on_action(cx.listener(|this, _: &Rename, window, cx| {
                if let Some(name) = this.open_name().map(str::to_owned) {
                    this.start_rename(&name, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NextEnv, _, cx| this.next_env(cx)))
            .on_action(cx.listener(|this, _: &NextFile, window, cx| this.next_file(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleRaw, _, cx| {
                this.raw = !this.raw;
                this.body_view = None;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleHeaders, _, cx| {
                this.show_headers = !this.show_headers;
                cx.notify();
            }))
            .child(toolbar)
            .children(new_file)
            .children(secrets)
            .child(
                h_flex().flex_1().min_h_0().child(files).child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(div().flex_1().min_h_0().child(editor))
                        .child(status)
                        .child(
                            div()
                                .h(gpui::relative(0.45))
                                .min_h_0()
                                .border_t_1()
                                .border_color(theme.border)
                                .child(response),
                        ),
                ),
            )
    }
}

#[cfg(test)]
mod tests;
