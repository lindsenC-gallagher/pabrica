//! The Settings page. Owned by stream S13. See `docs/specs/settings.md`.
//!
//! The page keeps no config of its own: it renders the engine's `config.get` answer and sends
//! `config.patch` for every edit, so the page, the file and the API always agree.

mod devops;
mod form;
mod import;
mod pagerduty;
mod sections;
mod transfer;
mod usage;
mod verification;
mod web_keys;

use std::collections::{BTreeMap, HashMap};

use crate::keymap::Jump;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Task, Window, div, px,
};
use gpui_component::input::{Input, InputEvent, InputState, TextareaState};
use gpui_component::{ActiveTheme, Sizable, WindowExt, h_flex, v_flex};
use pabrica_config::{Config, Paths, lookup, secret_key_for};
use pabrica_core::{
    Command, ConfigProblem, EngineError, EngineHandle, IntegrationHealth, Page, ProviderId, Reply,
    ScreenContext, SecretKey, ThemeInfo, Topic, Topics, UsageRange, UsageSummary,
};
use serde_json::Value;

pub use transfer::Transfers;

pub use form::{FieldKind, OPERATION_MODELS, Provider, Section};

pub use crate::history::OpenEntity;

gpui::actions!(settings, [FocusFilter]);

const CONTEXT: &str = "SettingsPage";

struct Bound;
impl gpui::Global for Bound {}

fn bind(cx: &mut gpui::App) {
    if cx.has_global::<Bound>() {
        return;
    }
    cx.set_global(Bound);
    // The form's boxes keep their letters.
    let c = "SettingsPage && !Input";
    cx.bind_keys(crate::keymap::jump_bindings(c));
    cx.bind_keys(crate::keymap::half_bindings(c));
}

/// A text field bound to one dotted config path.
struct Field {
    state: FieldState,
    kind: FieldKind,
    _sub: Subscription,
}

/// A one-line input, or a multi-line box for long text such as prompts.
enum FieldState {
    Line(Entity<InputState>),
    Area(Entity<TextareaState>),
}

impl FieldState {
    fn text(&self, cx: &gpui::App) -> SharedString {
        match self {
            FieldState::Line(s) => s.read(cx).value(),
            FieldState::Area(s) => s.read(cx).value(),
        }
    }
}

/// The result of the last "Test" press for an account.
#[derive(Clone, Debug, PartialEq)]
enum TestResult {
    Running,
    Ok(String),
    Failed(String),
}

/// Positions a paint records for the next key.
type Marks<T> = std::rc::Rc<std::cell::RefCell<Vec<T>>>;

pub struct SettingsPage {
    engine: EngineHandle,
    section: Section,
    filter: Entity<InputState>,
    /// The engine's config as JSON, the base every patch is built from.
    value: Value,
    config: Config,
    problems: Vec<ConfigProblem>,
    /// Set when the engine could not give us the config.
    notice: Option<String>,
    /// What the last repo scan added or changed.
    scan_note: Option<String>,
    /// The repo whose settings are open on the Repositories page.
    pub(super) open_repo: Option<usize>,
    secrets: BTreeMap<String, bool>,
    health: Vec<IntegrationHealth>,
    tests: BTreeMap<String, TestResult>,
    themes: Vec<ThemeInfo>,
    /// A theme shown but not yet saved.
    preview: Option<String>,
    autostart: Option<bool>,
    fields: HashMap<String, Field>,
    /// The field being typed in; a config refresh leaves it alone.
    editing: Option<String>,
    /// Changes sent to the engine and not answered yet.
    pending: usize,
    errors: BTreeMap<String, String>,
    paths: Paths,
    /// What the last dashboard delete did, under the DevOps dashboards list.
    dashboard_note: Option<String>,
    pub(crate) usage: Option<UsageSummary>,
    /// Data → Backups, newest first.
    backups: Vec<pabrica_core::BackupInfo>,
    usage_range: UsageRange,
    /// Why there is no summary: loading, or an engine without usage.
    usage_note: Option<String>,
    focus: FocusHandle,
    /// The section body, so Tab, j and k stay among its controls.
    body: FocusHandle,
    scroll: gpui::ScrollHandle,
    /// Of the section list.
    sections: gpui::ScrollHandle,
    /// Focus containers around rows, by config path, so a row reached by key scrolls into view.
    stops: std::cell::RefCell<HashMap<String, FocusHandle>>,
    /// Set by a key move; the row holding focus scrolls into view on the next paint.
    reveal: std::rc::Rc<std::cell::Cell<bool>>,
    /// The control that was last brought into view.
    revealed: std::rc::Rc<std::cell::RefCell<Option<FocusHandle>>>,
    /// Last paint.s group headings and rows, by window y, for `}` and `{`.
    heads: Marks<gpui::Pixels>,
    rows: Marks<(gpui::Pixels, FocusHandle)>,
    _subs: Vec<Subscription>,
    _events: Task<()>,
}

impl EventEmitter<OpenEntity> for SettingsPage {}

impl Focusable for SettingsPage {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SettingsPage {
    pub fn new(engine: EngineHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind(cx);
        crate::recovery::keep(&cx.entity(), cx, Self::lost);
        crate::unsaved::watch(&cx.entity(), cx, Self::unsaved, |s, _, cx| {
            s.save_changed(cx)
        });
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter settings  /"));
        let subs = vec![cx.subscribe(&filter, |this, _, ev: &InputEvent, cx| {
            if let InputEvent::Change = ev {
                this.follow_filter(cx);
            }
        })];
        let events = engine.subscribe(Topics::of(&[
            Topic::Config,
            Topic::Integrations,
            Topic::Theme,
            Topic::Usage,
        ]));
        let watch = cx.spawn(async move |this, cx| {
            while let Ok(ev) = events.recv_async().await {
                let topic = ev.topic();
                if this.update(cx, |this, cx| this.refresh(topic, cx)).is_err() {
                    break;
                }
            }
        });
        let config = Config::default();
        let mut page = Self {
            engine,
            section: Section::General,
            filter,
            value: serde_json::to_value(&config).unwrap_or_default(),
            config,
            problems: Vec::new(),
            notice: None,
            scan_note: None,
            open_repo: None,
            secrets: BTreeMap::new(),
            health: Vec::new(),
            tests: BTreeMap::new(),
            themes: Vec::new(),
            preview: None,
            autostart: None,
            fields: HashMap::new(),
            editing: None,
            pending: 0,
            errors: BTreeMap::new(),
            paths: Paths::from_system(),
            dashboard_note: None,
            usage: None,
            backups: Vec::new(),
            usage_range: UsageRange::default(),
            usage_note: None,
            focus: cx.focus_handle(),
            body: cx.focus_handle(),
            scroll: gpui::ScrollHandle::new(),
            sections: gpui::ScrollHandle::new(),
            stops: Default::default(),
            reveal: Default::default(),
            revealed: Default::default(),
            heads: Default::default(),
            rows: Default::default(),
            _subs: subs,
            _events: watch,
        };
        page.load(cx);
        page
    }

    /// Shows a section by its route name, e.g. `agents` from `Route::Settings(Some("agents"))`.
    pub fn show_section(&mut self, slug: Option<&str>, cx: &mut Context<Self>) {
        self.section = match slug.map(Section::resolve) {
            Some(Ok(s)) => s,
            Some(Err(why)) => {
                self.notice = Some(why);
                Section::General
            }
            None => Section::General,
        };
        let shown = Section::matching(&self.filter.read(cx).value());
        if let Some(at) = shown.iter().position(|s| *s == self.section) {
            self.sections.scroll_to_item(at);
        }
        cx.notify();
    }

    /// What Ask Claude sees on this page. Holds config values, never tokens.
    pub fn screen_context(&self) -> ScreenContext {
        screen_context(self.section, &self.value)
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.load_config(cx);
        self.load_integrations(cx);
        self.load_themes(cx);
        self.load_usage(cx);
        self.load_backups(cx);
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(Reply::Autostart { enabled }) = engine.call(Command::AutostartGet).await {
                let _ = this.update(cx, |this, cx| {
                    this.autostart = Some(enabled);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn refresh(&mut self, topic: Topic, cx: &mut Context<Self>) {
        match topic {
            Topic::Config => self.load_config(cx),
            Topic::Integrations => self.load_integrations(cx),
            Topic::Theme => self.load_themes(cx),
            Topic::Usage => self.load_usage(cx),
            _ => {}
        }
    }

    fn load_config(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let config = engine.call(Command::ConfigGet).await;
            let problems = engine.call(Command::ConfigProblems).await;
            let _ = this.update(cx, |this, cx| {
                match config {
                    Ok(Reply::Config(v)) => {
                        this.notice = None;
                        this.apply_config(v, cx);
                    }
                    other => {
                        this.notice = Some(format!(
                            "Showing default settings, because the engine could not load yours: {}",
                            describe(other)
                        ))
                    }
                }
                if let Ok(Reply::ConfigProblems(p)) = problems {
                    this.problems = p;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The keystore names of the sites and environments in the config.
    fn token_ids(&self) -> Vec<SecretKey> {
        let c = &self.config;
        let sites = c.integrations.ids();
        let envs = verification::secret_keys(&c.verification.environments);
        sites.iter().map(secret_key_for).chain(envs).collect()
    }

    /// Takes a new config from the engine and drops fields whose text is now stale.
    fn apply_config(&mut self, value: Value, cx: &mut Context<Self>) {
        let mut removed = self.token_ids();
        match serde_json::from_value::<Config>(value.clone()) {
            Ok(c) => self.config = c,
            Err(e) => self.notice = Some(format!("The engine's config does not parse here: {e}")),
        }
        self.value = value;
        // No box shows a removed site's token any more, so it must not count as unsaved.
        let now = self.token_ids();
        removed.retain(|id| !now.contains(id));
        for id in removed {
            let key = format!("token:{}", id.0);
            self.fields.remove(&key);
            self.errors.remove(&key);
        }
        let stale: Vec<String> = self
            .fields
            .iter()
            .filter(|(path, f)| {
                Some(*path) != self.editing.as_ref()
                    && !path.starts_with("token:")
                    // Refused, so only its box has the text.
                    && !self.errors.contains_key(*path)
                    && f.state.text(cx).as_ref() != text_at(&self.value, path)
            })
            .map(|(p, _)| p.clone())
            .collect();
        for p in stale {
            self.fields.remove(&p);
        }
        self.load_integrations(cx);
        cx.notify();
    }

    fn load_integrations(&mut self, cx: &mut Context<Self>) {
        let keys = self.token_ids();
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let secrets = engine.call(Command::SecretStatus { keys }).await;
            let health = engine.call(Command::IntegrationStatus).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(Reply::Secrets(s)) = secrets {
                    this.secrets = s.into_iter().map(|s| (s.key.0, s.set)).collect();
                }
                if let Ok(Reply::Integrations(h)) = health {
                    this.health = h;
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn load_backups(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(Reply::Backups(b)) = engine.call(Command::BackupList).await {
                let _ = this.update(cx, |this, cx| {
                    this.backups = b;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Backs up now, or stages backup `restore` for the next start; then lists them again.
    pub(super) fn backup_action(&mut self, restore: Option<String>, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        let done = match &restore {
            Some(name) => {
                format!("{name} goes back when pabrica next starts. Restart to do it now.")
            }
            None => "Backed up.".to_owned(),
        };
        let cmd = match restore {
            Some(name) => Command::BackupRestore {
                name,
                config_only: false,
            },
            None => Command::BackupNow,
        };
        self.errors.insert("backups".into(), "Working...".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let reply = engine.call(cmd).await;
            let _ = this.update(cx, |this, cx| {
                let note = match reply {
                    Ok(_) => done,
                    Err(e) => e.message,
                };
                this.errors.insert("backups".into(), note);
                this.load_backups(cx);
            });
        })
        .detach();
    }

    fn load_usage(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        let range = self.usage_range;
        cx.spawn(async move |this, cx| {
            let reply = engine.call(Command::UsageSummary { range }).await;
            let _ = this.update(cx, |this, cx| {
                // A late answer for a range no longer shown is dropped.
                if this.usage_range != range {
                    return;
                }
                match usage::summary_or_note(reply) {
                    Ok(s) => {
                        this.usage = Some(s);
                        this.usage_note = None;
                    }
                    Err(note) => {
                        this.usage = None;
                        this.usage_note = Some(note);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_themes(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(Reply::Themes(t)) = engine.call(Command::ThemeList).await {
                let _ = this.update(cx, |this, cx| {
                    this.themes = t;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// The input bound to `path`, made on first use with the config's current value.
    fn field(
        &mut self,
        path: &str,
        kind: FieldKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(Field {
            state: FieldState::Line(s),
            ..
        }) = self.fields.get(path)
        {
            return s.clone();
        }
        let masked = path.starts_with("token:");
        let text = if masked {
            String::new()
        } else {
            text_at(&self.value, path)
        };
        let state = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(masked)
                .default_value(text)
        });
        let key = path.to_owned();
        let sub = cx.subscribe_in(&state, window, move |this, _, ev: &InputEvent, _, cx| {
            this.on_input(&key, ev, false, cx)
        });
        self.bind(path, FieldState::Line(state.clone()), kind, sub);
        state
    }

    /// A multi-line box bound to `path` that grows with its text. Saves on blur or Ctrl+Enter.
    fn area_state(
        &mut self,
        path: &str,
        kind: FieldKind,
        min_rows: usize,
        placeholder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        if let Some(Field {
            state: FieldState::Area(s),
            ..
        }) = self.fields.get(path)
        {
            return s.clone();
        }
        let text = text_at(&self.value, path);
        let state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(min_rows, 16)
                .placeholder(placeholder.to_owned())
                .default_value(text)
        });
        let key = path.to_owned();
        let sub = cx.subscribe_in(&state, window, move |this, _, ev: &InputEvent, _, cx| {
            this.on_input(&key, ev, true, cx)
        });
        self.bind(path, FieldState::Area(state.clone()), kind, sub);
        state
    }

    fn bind(&mut self, path: &str, state: FieldState, kind: FieldKind, sub: Subscription) {
        self.fields.insert(
            path.to_owned(),
            Field {
                state,
                kind,
                _sub: sub,
            },
        );
    }

    /// Enter saves a one-line field; in a multi-line box Enter is a new line, so only Ctrl+Enter saves.
    fn on_input(&mut self, key: &str, ev: &InputEvent, multi: bool, cx: &mut Context<Self>) {
        match ev {
            InputEvent::Focus => self.editing = Some(key.to_owned()),
            InputEvent::Change => cx.notify(),
            InputEvent::Blur if crate::unsaved::asking(cx) => {}
            InputEvent::Blur => {
                self.editing = None;
                self.commit(key, cx);
            }
            InputEvent::PressEnter { secondary, .. } if *secondary || !multi => {
                self.commit(key, cx)
            }
            _ => {}
        }
    }

    /// The field being typed in, one with a value that was refused, or one still being saved.
    /// The fields whose text is not in the config, with that text.
    fn changed(&self, cx: &gpui::App) -> Vec<(&String, SharedString)> {
        let open = self.editing.iter().chain(self.errors.keys());
        open.filter_map(|k| Some((k, self.fields.get(k)?.state.text(cx))))
            .filter(|(k, text)| text.trim() != text_at(&self.value, k).trim())
            .collect()
    }

    /// Tries every field again that is not saved.
    fn save_changed(&mut self, cx: &mut Context<Self>) {
        let keys: Vec<_> = self
            .changed(cx)
            .into_iter()
            .map(|(k, _)| k.clone())
            .collect();
        for k in keys {
            self.commit(&k, cx);
        }
    }

    /// For the recovery file, so never a token.
    fn lost(&self, cx: &gpui::App) -> Vec<crate::recovery::Lost> {
        let changed = self.changed(cx).into_iter();
        changed
            .filter(|(k, _)| !k.starts_with("token:"))
            .map(|(k, text)| crate::recovery::Lost {
                kind: crate::recovery::BOX.into(),
                name: format!("the setting {k}"),
                text: text.to_string(),
                base: None,
            })
            .collect()
    }

    fn unsaved(&self, cx: &gpui::App) -> Vec<String> {
        let any = !self.changed(cx).is_empty() || self.pending > 0;
        any.then(|| "a setting".to_owned()).into_iter().collect()
    }

    /// Validates the field's text and, if it changed, sends the patch.
    fn commit(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(f) = self.fields.get(path) else {
            return;
        };
        let raw = f.state.text(cx).to_string();
        if let Some(id) = path.strip_prefix("token:") {
            if !raw.trim().is_empty() {
                self.save_token(id.to_owned(), cx);
            }
            return;
        }
        match form::parse_field(f.kind, &raw) {
            Ok(v) => self.set(path, v, cx),
            Err(e) => {
                self.errors.insert(path.to_owned(), e);
                cx.notify();
            }
        }
    }

    /// Writes `value` at `path` through `config.patch`, after the same checks the engine runs.
    fn set(&mut self, path: &str, value: Value, cx: &mut Context<Self>) {
        let unchanged = match lookup(&self.value, path) {
            Some(cur) => *cur == value,
            None => value.is_null(),
        };
        if unchanged {
            self.errors.remove(path);
            cx.notify();
            return;
        }
        match form::edit(&self.value, path, value) {
            Ok(patch) => self.patch(path.to_owned(), patch, cx),
            Err(e) => {
                self.errors.insert(path.to_owned(), e);
                cx.notify();
            }
        }
    }

    /// Replaces the list at `path`, e.g. after adding or removing an agent.
    fn set_list(&mut self, path: &str, items: Vec<Value>, cx: &mut Context<Self>) {
        // A shorter list is a delete: offer to put the old one back.
        let old = list_at(&self.value, path);
        if items.len() < old.len() {
            let label = removed_label(old, &items, path);
            let (this, path, old) = (cx.entity().downgrade(), path.to_owned(), old.to_vec());
            crate::undo::push(
                label,
                move |cx| {
                    let _ = this.update(cx, |p, cx| p.set_list(&path, old, cx));
                },
                cx,
            );
        }
        match form::list_patch(&self.value, path, items) {
            Ok(patch) => {
                // Indexes shift, so every field inside the list is rebuilt.
                self.fields
                    .retain(|p, _| !p.starts_with(&format!("{path}.")));
                self.patch(path.to_owned(), patch, cx);
            }
            Err(e) => {
                self.errors.insert(path.to_owned(), e);
                cx.notify();
            }
        }
    }

    fn patch(&mut self, path: String, patch: Value, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        self.pending += 1;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let reply = engine.call(Command::ConfigPatch { patch }).await;
            let _ = this.update(cx, |this, cx| {
                this.pending -= 1;
                match reply {
                    Ok(Reply::Config(v)) => {
                        this.errors.remove(&path);
                        this.apply_config(v, cx);
                    }
                    Ok(_) => {
                        this.errors.remove(&path);
                        this.load_config(cx);
                    }
                    Err(e) => {
                        this.errors.insert(path, e.message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_token(&mut self, id: String, cx: &mut Context<Self>) {
        let key = format!("token:{id}");
        let Some(f) = self.fields.get(&key) else {
            return;
        };
        let value = f.state.text(cx).trim().to_owned();
        let sent = value.clone();
        let engine = self.engine.clone();
        self.pending += 1;
        cx.spawn(async move |this, cx| {
            let reply = engine
                .call(Command::SecretSet {
                    key: SecretKey(id.clone()),
                    value,
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.pending -= 1;
                match reply {
                    Ok(_) => {
                        this.errors.remove(&key);
                        this.secrets.insert(id, true);
                        // The keyring has it, unless I typed on meanwhile.
                        let f = this.fields.get(&key);
                        if f.is_some_and(|f| f.state.text(cx).trim() == sent) {
                            this.fields.remove(&key);
                        }
                    }
                    Err(e) => {
                        this.errors.insert(key, e.message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn remove_token(&mut self, id: String, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        if self.secrets.get(&id).copied().unwrap_or(false) {
            let item = pabrica_core::Trashed::Secret {
                key: SecretKey(id.clone()),
            };
            let (undo_engine, this) = (engine.clone(), cx.entity().downgrade());
            let (drop_engine, drop_item, undo_id) = (engine.clone(), item.clone(), id.clone());
            crate::undo::push_with(
                format!("Removed the token for {id}"),
                move |cx| {
                    crate::undo::restore(&undo_engine, item, cx);
                    let _ = this.update(cx, |p, cx| {
                        p.secrets.insert(undo_id, true);
                        cx.notify();
                    });
                },
                // The old value leaves the engine's memory as soon as the toast closes.
                Some(move |cx: &mut gpui::App| {
                    let cmd = Command::TrashDrop { item: drop_item };
                    gpui::AppContext::background_spawn(
                        cx,
                        async move { drop_engine.call(cmd).await },
                    )
                    .detach();
                }),
                cx,
            );
        }
        cx.spawn(async move |this, cx| {
            let reply = engine
                .call(Command::SecretDelete {
                    key: SecretKey(id.clone()),
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match reply {
                    Ok(_) => {
                        this.secrets.insert(id, false);
                    }
                    Err(e) => {
                        this.errors.insert(format!("token:{id}"), e.message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Tests the account with the token typed so far, without saving either.
    fn test_account(&mut self, provider: Provider, index: usize, cx: &mut Context<Self>) {
        let Some(id) = form::account_ids(&self.config, provider)
            .get(index)
            .cloned()
        else {
            return;
        };
        let typed = self
            .fields
            .get(&format!("token:{id}"))
            .map(|f| f.state.text(cx).to_string())
            .unwrap_or_default();
        let Some(draft) = form::draft(&self.config, provider, index, &typed) else {
            return;
        };
        self.tests.insert(id.clone(), TestResult::Running);
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let reply = engine.call(Command::IntegrationTest { draft }).await;
            let _ = this.update(cx, |this, cx| {
                let result = match reply {
                    Ok(Reply::Identity(who)) => TestResult::Ok(match who.display_name {
                        Some(d) => format!("Signed in as {} ({d})", who.login),
                        None => format!("Signed in as {}", who.login),
                    }),
                    other => TestResult::Failed(describe(other)),
                };
                this.tests.insert(id, result);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Asks before removing an account, then drops it and its token.
    fn remove_account(
        &mut self,
        provider: Provider,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = form::account_ids(&self.config, provider)
            .get(index)
            .cloned()
        else {
            return;
        };
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, id) = (this.clone(), id.clone());
            let alert = alert.title(format!("Remove {id}?")).description(
                "Its token is removed from the keystore too. Tracked PRs stop updating.",
            );
            crate::ask::one_act(alert, "Remove", 'r', "Keep", move |_, cx| {
                let _ = this.update(cx, |p, cx| {
                    let path = provider.list_path();
                    let items = form::without(&p.value, path, index);
                    p.set_list(path, items, cx);
                    p.remove_token(id.clone(), cx);
                });
            })
        });
    }

    /// Asks before removing a list item such as an agent or a repo.
    fn confirm_remove(
        &mut self,
        path: &'static str,
        index: usize,
        what: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            let alert = alert
                .title(format!("Remove {what}?"))
                .description("A running session keeps going; nothing new starts for it.");
            crate::ask::one_act(alert, "Remove", 'r', "Keep", move |_, cx| {
                let _ = this.update(cx, |p, cx| {
                    let items = form::without(&p.value, path, index);
                    p.set_list(path, items, cx);
                });
            })
        });
    }

    fn add(&mut self, path: &str, item: Value, cx: &mut Context<Self>) {
        let items = form::with(&self.value, path, item);
        self.set_list(path, items, cx);
    }

    /// Adds the clones under `root` to `repos`, off the UI thread.
    fn scan_repos(&mut self, root: std::path::PathBuf, cx: &mut Context<Self>) {
        let existing = self.config.repos.clone();
        self.scan_note = Some(format!("Scanning {}…", root.display()));
        cx.spawn(async move |this, cx| {
            let report = cx
                .background_executor()
                .spawn(async move { pabrica_config::scan_repos(&root, &existing) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.scan_note = Some(form::scan_note(&report));
                if !report.added.is_empty() || !report.updated.is_empty() {
                    let items = report
                        .repos
                        .iter()
                        .filter_map(|r| serde_json::to_value(r).ok())
                        .collect();
                    this.set_list("repos", items, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn set_autostart(&mut self, on: bool, cx: &mut Context<Self>) {
        self.autostart = Some(on);
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let reply = engine.call(Command::AutostartSet { enabled: on }).await;
            let _ = this.update(cx, |this, cx| {
                match reply {
                    Ok(_) => {
                        this.errors.remove("app.launch_at_login");
                        this.set("app.launch_at_login", Value::Bool(on), cx);
                    }
                    Err(e) => {
                        this.autostart = Some(!on);
                        this.errors.insert("app.launch_at_login".into(), e.message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Shows a theme without saving it.
    fn preview_theme(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        self.preview = name.clone();
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let reply = engine.call(Command::ThemeGet { name }).await;
            let _ = this.update(cx, |this, cx| {
                match reply {
                    Ok(Reply::Theme(t)) => {
                        this.errors.remove("app.theme");
                        crate::theme::apply_theme(&t, cx);
                    }
                    other => {
                        this.errors.insert("app.theme".into(), describe(other));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn use_theme(&mut self, name: String, cx: &mut Context<Self>) {
        self.preview = None;
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            if let Err(e) = engine.call(Command::ThemeSet { name }).await {
                let _ = this.update(cx, |this, cx| {
                    this.errors.insert("app.theme".into(), e.message);
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    fn clear_cache(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let reply = engine.call(Command::CacheClear).await;
            let _ = this.update(cx, |this, cx| {
                match reply {
                    Ok(_) => this.errors.insert("cache".into(), "Cache cleared.".into()),
                    Err(e) => this.errors.insert("cache".into(), e.message),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn follow_filter(&mut self, cx: &mut Context<Self>) {
        let q = self.filter.read(cx).value().to_string();
        let hits = Section::matching(&q);
        if !hits.contains(&self.section)
            && let Some(first) = hits.first()
        {
            self.section = *first;
        }
        cx.notify();
    }

    /// Esc: ends a theme preview, else leaves a text box or control for the section list.
    /// False when there was nothing to leave.
    pub fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.preview.is_some() {
            self.preview_theme(None, cx);
            return true;
        }
        if self.focus.is_focused(window) || !self.focus.contains_focused(window, cx) {
            return false;
        }
        window.focus(&self.focus, cx);
        cx.notify();
        true
    }

    /// The next or previous control in the section body, wrapping inside it.
    fn step_control(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        for _ in 0..500 {
            if forward {
                window.focus_next(cx);
            } else {
                window.focus_prev(cx);
            }
            if self.body.contains_focused(window, cx) && !self.body.is_focused(window) {
                self.reveal.set(true);
                cx.notify();
                return;
            }
        }
        // A section with no controls, such as About.
        window.focus(&self.focus, cx);
    }

    /// `h` `j` `k` `l` on a control in the body: rows down and up, controls along a row, and
    /// `h` on a row's first control back to the section list ([`pane_step`]).
    fn pane_move(&mut self, dir: Dir, window: &mut Window, cx: &mut Context<Self>) {
        let was = window.focused(cx);
        // Walk the window's tab order once round to learn the body's controls and their rows.
        let mut lap: Vec<(FocusHandle, Option<Option<usize>>)> = Vec::new();
        for _ in 0..2000 {
            window.focus_next(cx);
            let Some(f) = window.focused(cx) else { break };
            if lap.first().is_some_and(|(c, _)| *c == f) {
                break;
            }
            let inside = self.body.contains_focused(window, cx) && !self.body.is_focused(window);
            let rows = self.rows.borrow();
            let row = rows
                .iter()
                .position(|(_, h)| h.contains_focused(window, cx));
            lap.push((f, inside.then_some(row)));
        }
        // The lap starts mid-body; rotate it to start where the body does.
        let start = (0..lap.len())
            .find(|&i| lap[i].1.is_some() && lap[(i + lap.len() - 1) % lap.len()].1.is_none())
            .unwrap_or(0);
        lap.rotate_left(start);
        let controls: Vec<(FocusHandle, Option<usize>)> = lap
            .into_iter()
            .filter_map(|(f, row)| Some((f, row?)))
            .collect();
        let at = was
            .as_ref()
            .and_then(|w| controls.iter().position(|(c, _)| c == w));
        let rows: Vec<_> = controls.iter().map(|c| c.1).collect();
        match pane_step(&rows, at, dir) {
            PaneStep::To(i) => window.focus(&controls[i].0, cx),
            PaneStep::Leave => window.focus(&self.focus, cx),
            PaneStep::Stay => match &was {
                Some(w) => window.focus(w, cx),
                None => window.focus(&self.focus, cx),
            },
        }
        self.reveal.set(true);
        cx.notify();
    }

    /// A focus handle kept per `key`; a tab stop when `tab`.
    pub(super) fn stop(&self, key: &str, tab: bool, cx: &gpui::App) -> FocusHandle {
        self.stops
            .borrow_mut()
            .entry(key.to_owned())
            .or_insert_with(|| cx.focus_handle().tab_stop(tab))
            .clone()
    }

    /// `el` scrolled into view when a key moves focus into it.
    pub(super) fn revealing(&self, key: &str, el: gpui::Div, cx: &gpui::App) -> gpui::Div {
        let (handle, reveal, scroll, rows) = (
            self.stop(key, false, cx),
            self.reveal.clone(),
            self.scroll.clone(),
            self.rows.clone(),
        );
        let last = self.revealed.clone();
        let (_, edge) = crate::theme::cursor_colors(true, cx);
        let ring = handle.clone();
        el.relative().track_focus(&handle).child(
            gpui::canvas(
                move |b, window, cx| {
                    rows.borrow_mut().push((b.top(), handle.clone()));
                    if !handle.contains_focused(window, cx) {
                        return;
                    }
                    // Tab out of a text box is the kit's own, so it sets no `reveal`.
                    let now = window.focused(cx);
                    let tabbed = window.last_input_was_keyboard() && *last.borrow() != now;
                    *last.borrow_mut() = now;
                    if reveal.get() || tabbed {
                        reveal.set(false);
                        let view = scroll.bounds();
                        let mut dy = gpui::px(0.);
                        if b.bottom() > view.bottom() {
                            dy = view.bottom() - b.bottom();
                        }
                        if b.top() + dy < view.top() {
                            dy = view.top() - b.top();
                        }
                        let mut off = scroll.offset();
                        off.y += dy;
                        scroll.set_offset(off);
                        window.refresh();
                    }
                },
                // A control in the row reached by Tab gets the keyboard cursor's frame; a click does not.
                move |b, _, window, cx| {
                    if window.last_input_was_keyboard() && ring.contains_focused(window, cx) {
                        window.paint_quad(gpui::outline(b, edge, gpui::BorderStyle::Solid));
                    }
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
    }

    /// A mark at a group heading, so `}` and `{` know where groups start.
    pub(super) fn heading_mark(&self) -> impl IntoElement + use<> {
        let heads = self.heads.clone();
        gpui::canvas(
            move |b, _, _| heads.borrow_mut().push(b.top()),
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }

    /// `}` and `{`: the first control of the next group, or back to the start of this one.
    fn jump_group(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let heads = self.heads.borrow().clone();
        let mut rows = self.rows.borrow().clone();
        rows.sort_by(|a, b| f32::from(a.0).total_cmp(&f32::from(b.0)));
        let group = |y: gpui::Pixels| heads.iter().filter(|h| **h <= y).count();
        let starts: Vec<usize> = (0..rows.len())
            .filter(|&i| i == 0 || group(rows[i].0) != group(rows[i - 1].0))
            .collect();
        let at = rows
            .iter()
            .position(|(_, h)| h.contains_focused(window, cx));
        let to = match at {
            Some(at) => crate::reading_cursor::section_jump(&starts, at, forward),
            None => starts.first().copied().filter(|_| forward),
        };
        let Some(to) = to else { return };
        let target = rows[to].1.clone();
        let ahead = at.is_none_or(|at| to > at);
        for _ in 0..500 {
            if target.contains_focused(window, cx) && !target.is_focused(window) {
                break;
            }
            if ahead {
                window.focus_next(cx);
            } else {
                window.focus_prev(cx);
            }
        }
        self.reveal.set(true);
        cx.notify();
    }

    /// Half a page scrolls the form. The ends are those of what has the keys: the form or the sections.
    fn jump(&mut self, to: Jump, window: &mut Window, cx: &mut Context<Self>) {
        let half = self.scroll.bounds().size.height / 2.;
        let mut off = self.scroll.offset();
        let in_body = self.body.contains_focused(window, cx);
        match to {
            Jump::HalfDown => off.y -= half,
            Jump::HalfUp => off.y += half,
            Jump::First if in_body => off.y = px(0.),
            Jump::Last if in_body => off.y = -self.scroll.max_offset().y,
            Jump::First | Jump::Last => {
                let shown = Section::matching(&self.filter.read(cx).value());
                let at = to.from(0, shown.len());
                if let Some(s) = shown.get(at) {
                    self.section = *s;
                    self.sections.scroll_to_item(at);
                }
            }
        }
        self.scroll.set_offset(off);
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let typing =
            self.editing.is_some() || self.filter.read(cx).focus_handle(cx).is_focused(window);
        let k = &ev.keystroke;
        let in_body = self.body.contains_focused(window, cx);
        let plain = !k.modifiers.control && !k.modifiers.alt;
        match k.key.as_str() {
            "tab" if plain && (in_body || !typing) => {
                self.step_control(!k.modifiers.shift, window, cx)
            }

            _ if typing || !plain => return,
            "j" | "down" if in_body => self.pane_move(Dir::Down, window, cx),
            "k" | "up" if in_body => self.pane_move(Dir::Up, window, cx),
            "h" | "left" if in_body => self.pane_move(Dir::Left, window, cx),
            "l" | "right" if in_body => self.pane_move(Dir::Right, window, cx),
            // A text box takes these as text, so the `}` binding never fires there.
            _ if matches!(k.key_char.as_deref(), Some("}" | "{")) => {
                self.jump_group(k.key_char.as_deref() == Some("}"), window, cx)
            }
            "l" | "right" | "enter" if !in_body => self.step_control(true, window, cx),
            _ => return self.on_list_key(ev, window, cx),
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Keys on the section list.
    fn on_list_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let shown = Section::matching(&self.filter.read(cx).value());
        let at = shown.iter().position(|s| *s == self.section).unwrap_or(0);
        match k.key.as_str() {
            "/" => self.filter.update(cx, |s, cx| s.focus(window, cx)),
            "s" if self.section == Section::Repositories => {
                self.scan_repos(pabrica_config::default_scan_root(), cx)
            }
            "o" if self.section == Section::Usage => self.pick_usage_row(window, cx),
            "e" if self.section == Section::Data => transfer::open_export(window, cx),
            "i" if self.section == Section::Data => import::open_import(window, cx),
            "t" if self.section == Section::Pagerduty => self.test_pagerduty(cx),
            "t" if account_section(self.section).is_some() => {
                if let Some(p) = account_section(self.section) {
                    for i in 0..form::account_ids(&self.config, p).len() {
                        self.test_account(p, i, cx);
                    }
                }
            }
            "down" | "j" if at + 1 < shown.len() => {
                self.section = shown[at + 1];
                self.sections.scroll_to_item(at + 1);
            }
            "up" | "k" if at > 0 => {
                self.section = shown[at - 1];
                self.sections.scroll_to_item(at - 1);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn section_list(&self, keyed: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let q = self.filter.read(cx).value().to_string();
        let mut list = v_flex().gap_0p5();
        for s in Section::matching(&q) {
            let selected = s == self.section;
            list = list.child(
                div()
                    .id(SharedString::from(format!("section-{}", s.slug())))
                    .px_3()
                    .py_1p5()
                    .rounded_md()
                    .text_sm()
                    .cursor_pointer()
                    .map(|d| crate::theme::keyboard_cursor(d, selected, keyed, cx))
                    .when(selected, |d| d.font_weight(gpui::FontWeight::SEMIBOLD))
                    .hover(|d| d.bg(theme.secondary_hover))
                    .child(s.title())
                    .on_click(cx.listener(move |p, _, _, cx| {
                        p.section = s;
                        cx.notify();
                    })),
            );
        }
        v_flex()
            .w(px(220.0))
            .flex_none()
            .h_full()
            .p_3()
            .gap_3()
            .border_r_1()
            .border_color(theme.border)
            .child(Input::new(&self.filter).small().cleanable(true))
            .child(crate::hover_scroll::hover_scroll_list(
                "settings-sections",
                &self.sections,
                list,
            ))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("J K sections · L or Tab to the form · Enter clicks · Esc back"),
            )
    }
}

/// The screen context for `section`: its part of the config, which never holds tokens.
fn screen_context(section: Section, value: &Value) -> ScreenContext {
    let keys: &[&str] = match section {
        Section::General => &["app", "orchestrator"],
        Section::Agents => &["agents", "orchestrator"],
        Section::Pipeline => &[
            "agents.models",
            "agents.effort",
            "agents.clean_session",
            "agents.chat_model",
            "agents.chat_effort",
        ],
        Section::Verification => &["verification"],
        Section::Usage => &[],
        Section::Repositories => &["repos", "app.default_repo"],
        Section::Notifications => &["notifications"],
        Section::Github => &["integrations.github"],
        Section::Ado => &["integrations.ado"],
        Section::Gitlab => &["integrations.gitlab"],
        Section::Pagerduty => &["pagerduty"],
        Section::Devops => &["devops"],
        Section::Network => &["network"],
        Section::Microphone => &["voice"],
        Section::Appearance => &["app.theme", "appearance", "ui.webview", "ui.undo_secs"],
        Section::Pinned => &["ui.pins"],
        Section::WebKeys => &["ui.web_keys"],
        Section::Keyboard => &["keymap"],
        Section::Data => &["data"],
        Section::About => &[],
    };
    let detail: serde_json::Map<String, Value> = keys
        .iter()
        .filter_map(|k| Some(((*k).to_owned(), lookup(value, k)?.clone())))
        .collect();
    let mut ctx = ScreenContext::page_only(Page::Settings);
    ctx.summary = format!("Settings, {} section", section.title());
    ctx.detail = Some(Value::Object(detail));
    ctx
}

/// The text a field shows for the config value at `path`.
fn text_at(value: &Value, path: &str) -> String {
    if let Some(t) = lookup(value, path).and_then(form::list_text) {
        return t;
    }
    match lookup(value, path) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(v) => v.to_string(),
    }
}

/// The list at `path`, empty when unset.
fn list_at<'a>(value: &'a Value, path: &str) -> &'a [Value] {
    lookup(value, path)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// "Removed staging from devops.environments": the first item `new` lacks, by its name or id.
fn removed_label(old: &[Value], new: &[Value], path: &str) -> String {
    let gone = old.iter().find(|v| !new.contains(v));
    let name = gone.and_then(|v| match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => ["name", "id", "title", "url", "path"]
            .iter()
            .find_map(|k| o.get(*k).and_then(Value::as_str).map(str::to_owned)),
        _ => None,
    });
    match name {
        Some(n) => format!("Removed {} from {path}", crate::undo::quoted(&n)),
        None => format!("Removed an item from {path}"),
    }
}

fn describe(reply: Result<Reply, EngineError>) -> String {
    match reply {
        Ok(other) => format!("unexpected answer {other:?}"),
        Err(e) => e.message,
    }
}

fn health_of<'a>(health: &'a [IntegrationHealth], id: &str) -> Option<&'a IntegrationHealth> {
    health.iter().find(|h| h.id == ProviderId(id.to_owned()))
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        self.heads.borrow_mut().clear();
        self.rows.borrow_mut().clear();
        let mut body = v_flex().gap_4().p_6().max_w(px(860.0));
        if let Some(n) = &self.notice {
            body = body.child(sections::banner(n.clone(), theme.warning));
        }
        let broken: Vec<String> = self
            .problems
            .iter()
            .map(|p| match (&p.key, p.line) {
                (Some(k), Some(l)) => format!("config.yaml line {l}, {k}: {}", p.message),
                (Some(k), None) => format!("{k}: {}", p.message),
                (None, Some(l)) => format!("config.yaml line {l}: {}", p.message),
                (None, None) => p.message.clone(),
            })
            .collect();
        if !broken.is_empty() {
            body = body.child(sections::banner(broken.join("\n"), theme.danger));
        }
        body = body.child(
            div()
                .text_xl()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(self.section.title()),
        );
        body = body.child(self.render_section(window, cx));
        let (list_keyed, keyed) = (
            self.focus.is_focused(window),
            self.focus.contains_focused(window, cx),
        );
        let list = self.section_list(list_keyed, cx);
        h_flex()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(
                cx.listener(|s, _: &FocusFilter, w, cx| {
                    s.filter.update(cx, |f, cx| f.focus(w, cx))
                }),
            )
            .key_context(CONTEXT)
            .map(|d| crate::reading_cursor::on_sections(d, cx, Self::jump_group))
            .map(|d| crate::keymap::on_jumps(d, cx, Self::jump))
            .relative()
            .bg(theme.background)
            .child(list)
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .track_focus(&self.body)
                    .child(crate::hover_scroll::hover_scroll(
                        "settings-body",
                        &self.scroll,
                        body,
                    )),
            )
            .child(crate::theme::focus_ring(keyed, cx))
    }
}

/// A vim move between a pane's controls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, PartialEq)]
pub enum PaneStep {
    To(usize),
    /// Off the row's left edge: back to the pane on the left.
    Leave,
    Stay,
}

/// Where `dir` goes from control `at`. `rows` are the pane's controls in tab order (top to
/// bottom, then left to right) with the row each sits in; `None` is a row of its own.
/// `j`/`k` go to the first control of the next or previous row, `l`/`h` along the row.
pub fn pane_step(rows: &[Option<usize>], at: Option<usize>, dir: Dir) -> PaneStep {
    let same = |a: usize, b: usize| rows[a].is_some() && rows[a] == rows[b];
    let Some(at) = at else {
        return match dir {
            Dir::Left => PaneStep::Leave,
            _ if rows.is_empty() => PaneStep::Stay,
            _ => PaneStep::To(0),
        };
    };
    let first_of = |mut i: usize| {
        while i > 0 && same(i - 1, i) {
            i -= 1;
        }
        i
    };
    match dir {
        Dir::Down => (at + 1..rows.len())
            .find(|&i| !same(i, at))
            .map_or(PaneStep::Stay, PaneStep::To),
        Dir::Up => (0..at)
            .rev()
            .find(|&i| !same(i, at))
            .map_or(PaneStep::Stay, |i| PaneStep::To(first_of(i))),
        Dir::Right if at + 1 < rows.len() && same(at + 1, at) => PaneStep::To(at + 1),
        Dir::Right => PaneStep::Stay,
        Dir::Left if at > 0 && same(at - 1, at) => PaneStep::To(at - 1),
        Dir::Left => PaneStep::Leave,
    }
}

/// The provider whose accounts a section lists, for `t` (test every account there).
fn account_section(s: Section) -> Option<Provider> {
    match s {
        Section::Github => Some(Provider::Github),
        Section::Ado => Some(Provider::Ado),
        Section::Gitlab => Some(Provider::Gitlab),
        _ => None,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fields_show_the_config_value_as_text() {
        let v = json!({"a": {"n": 3, "s": "opus", "none": null, "f": 0.6}});
        assert_eq!(text_at(&v, "a.n"), "3");
        assert_eq!(text_at(&v, "a.s"), "opus");
        assert_eq!(text_at(&v, "a.none"), "");
        assert_eq!(text_at(&v, "a.missing"), "");
        assert_eq!(text_at(&v, "a.f"), "0.6");
    }

    #[test]
    fn the_screen_context_is_the_section_and_its_config() {
        let mut c = Config::default();
        c.integrations.github.push(pabrica_config::GithubAccount {
            gh_user: None,
            id: "github:github.com".into(),
            host: "github.com".into(),
            auto_track_review_requests: true,
            ignore_bot_comments: false,
            test_check_pattern: "test".into(),
            claude_bot: "claude[bot]".into(),
        });
        let v = serde_json::to_value(&c).unwrap();
        let ctx = screen_context(Section::Agents, &v);
        assert_eq!(ctx.page, Page::Settings);
        assert_eq!(ctx.summary, "Settings, Agents section");
        let d = ctx.detail.unwrap();
        assert_eq!(d["orchestrator"]["max_parallel_agents"], 3);
        assert_eq!(d["agents"]["chat_model"], "opus");

        let gh = screen_context(Section::Github, &v).detail.unwrap();
        assert_eq!(gh["integrations.github"][0]["host"], "github.com");
        assert!(!gh.to_string().contains("token"));
    }

    #[test]
    fn hjkl_go_down_rows_and_along_them() {
        use PaneStep::*;
        // Row 0 has three controls, then a loose button, then row 1 with two.
        let rows = [Some(0), Some(0), Some(0), None, Some(1), Some(1)];
        let go = |at, d| pane_step(&rows, Some(at), d);
        assert_eq!(go(1, Dir::Down), To(3), "j leaves the row");
        assert_eq!(go(3, Dir::Down), To(4));
        assert_eq!(go(5, Dir::Down), Stay, "the last row");
        assert_eq!(go(5, Dir::Up), To(3));
        assert_eq!(go(3, Dir::Up), To(0), "k lands on the row's first control");
        assert_eq!(go(0, Dir::Up), Stay);
        assert_eq!(go(0, Dir::Right), To(1));
        assert_eq!(go(2, Dir::Right), Stay, "l stops at the row's end");
        assert_eq!(go(2, Dir::Left), To(1));
        assert_eq!(go(0, Dir::Left), Leave, "h off the edge leaves the pane");
        assert_eq!(go(3, Dir::Left), Leave);
        assert_eq!(pane_step(&rows, None, Dir::Down), To(0));
        assert_eq!(pane_step(&[], None, Dir::Down), Stay);
    }

    impl SettingsPage {
        pub fn section_slug(&self) -> &'static str {
            self.section.slug()
        }

        pub fn scroll_y(&self) -> f32 {
            f32::from(self.scroll.offset().y)
        }

        /// The config paths an edit was sent for and came back with an error.
        pub fn error_paths(&self) -> Vec<String> {
            self.errors.keys().cloned().collect()
        }
    }
}

#[cfg(test)]
mod unsaved_tests {
    use gpui::VisualTestContext;
    use serde_json::json;

    use super::*;

    const KEY: &str = "ui.pr_inbox_url";

    /// The keyring can refuse a token, and the config can change while a field is wrong.
    #[test]
    fn a_refused_token_and_a_refused_value_keep_their_text() {
        let mut app = gpui::TestAppContext::single();
        app.update(gpui_component::init);
        let (engine, inbox) = EngineHandle::channel();
        let answers = std::sync::Arc::new(std::sync::Mutex::new(vec![
            Ok(Reply::Ok),
            Err(pabrica_core::EngineError::new(
                pabrica_core::ErrorCode::Internal,
                "the keyring is locked",
            )),
        ]));
        std::thread::spawn(move || {
            while let Ok(r) = inbox.requests.recv() {
                let a = match r.command {
                    Command::SecretSet { .. } => answers.lock().unwrap().pop().unwrap(),
                    _ => Ok(Reply::Ok),
                };
                let _ = r.reply.send(a);
            }
        });
        let mut page = None;
        let (_, cx) = app.add_window_view(|window, cx| {
            let p = cx.new(|cx| SettingsPage::new(engine, window, cx));
            page = Some(p.clone());
            gpui_component::Root::new(p, window, cx)
        });
        let page = page.unwrap();
        cx.run_until_parked();
        let token = "token:github:github.com";
        page.update_in(cx, |p, window, cx| {
            for (key, kind) in [(token, FieldKind::Text), (KEY, FieldKind::Url)] {
                let f = p.field(key, kind, window, cx);
                f.update(cx, |f, cx| f.set_value("hunter2", window, cx));
                p.on_input(key, &InputEvent::Focus, false, cx);
                p.on_input(key, &InputEvent::Blur, false, cx);
            }
        });
        let sent = |cx: &mut VisualTestContext| {
            for _ in 0..200 {
                cx.run_until_parked();
                if page.read_with(cx, |p, _| p.pending == 0) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("no answer");
        };
        sent(cx);
        let text = |key: &str, cx: &mut VisualTestContext| {
            page.read_with(cx, |p, cx| {
                p.fields.get(key).map(|f| f.state.text(cx).to_string())
            })
        };
        assert_eq!(text(token, cx).as_deref(), Some("hunter2"));
        page.update(cx, |p, cx| {
            assert!(!p.errors[token].contains("hunter2"));
            let v = serde_json::to_value(Config::default()).unwrap();
            p.apply_config(v, cx);
        });
        assert_eq!(text(KEY, cx).as_deref(), Some("hunter2"));
        assert_eq!(cx.update(|_, cx| crate::unsaved::names(cx)), ["a setting"]);
        // Save all sends the token again, and it goes once the keyring has it.
        cx.update(|window, cx| {
            crate::unsaved::save_all(std::rc::Rc::new(|_: &mut gpui::App| {}), window, cx)
        });
        sent(cx);
        assert_eq!(text(token, cx), None);
    }

    #[test]
    fn a_refused_token_goes_with_its_site() {
        let mut app = gpui::TestAppContext::single();
        app.update(gpui_component::init);
        let (engine, _inbox) = EngineHandle::channel();
        let (page, cx) = app.add_window_view(|window, cx| SettingsPage::new(engine, window, cx));
        let key = "token:github:github.com";
        let none = serde_json::to_value(Config::default()).unwrap();
        let mut one = none.clone();
        one["integrations"]["github"] =
            json!([{ "id": "github:github.com", "host": "github.com" }]);
        page.update_in(cx, |p, window, cx| {
            p.apply_config(one.clone(), cx);
            assert_eq!(p.config.integrations.github.len(), 1);
            let f = p.field(key, FieldKind::Optional, window, cx);
            f.update(cx, |f, cx| f.set_value("hunter2", window, cx));
            p.errors.insert(key.into(), "the keyring is locked".into());
            p.apply_config(one, cx);
            assert_eq!(p.unsaved(cx), ["a setting"]);
            p.apply_config(none, cx);
            assert!(p.unsaved(cx).is_empty());
            assert!(!p.fields.contains_key(key) && !p.errors.contains_key(key));
        });
    }

    #[test]
    fn a_field_counts_until_it_is_saved_and_the_question_saves_nothing() {
        let mut app = gpui::TestAppContext::single();
        app.update(gpui_component::init);
        // Nobody answers, so a save stays under way.
        let (engine, _inbox) = EngineHandle::channel();
        let mut page = None;
        let (_, cx) = app.add_window_view(|window, cx| {
            let p = cx.new(|cx| SettingsPage::new(engine, window, cx));
            page = Some(p.clone());
            gpui_component::Root::new(p, window, cx)
        });
        let page = page.unwrap();
        cx.update(crate::unsaved::guard);
        let unsaved = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|_, cx| crate::unsaved::names(cx))
        };
        let type_in = |text: &'static str, cx: &mut VisualTestContext| {
            page.update_in(cx, |p, window, cx| {
                p.value = json!({ "ui": { "pr_inbox_url": "https://old.example" } });
                let f = p.field(KEY, FieldKind::Url, window, cx);
                p.on_input(KEY, &InputEvent::Focus, false, cx);
                f.update(cx, |f, cx| f.set_value(text, window, cx));
            });
        };
        let blur = |cx: &mut VisualTestContext| {
            page.update(cx, |p, cx| p.on_input(KEY, &InputEvent::Blur, false, cx));
        };
        assert!(unsaved(cx).is_empty());
        type_in("https://new.example", cx);
        assert_eq!(unsaved(cx), ["a setting"]);

        // A token counts too, but never goes to the recovery file.
        page.update_in(cx, |p, window, cx| {
            assert_eq!(p.lost(cx).len(), 1);
            let key = "token:github:github.com";
            let f = p.field(key, FieldKind::Text, window, cx);
            p.on_input(key, &InputEvent::Focus, false, cx);
            f.update(cx, |f, cx| f.set_value("hunter2", window, cx));
            assert!(p.lost(cx).is_empty());
            assert_eq!(p.unsaved(cx), ["a setting"]);
        });
        type_in("https://new.example", cx);

        // The question takes the keys. That must not save what I may still want to drop.
        cx.update(|_, cx| crate::unsaved::quit(cx));
        cx.run_until_parked();
        blur(cx);
        assert_eq!(page.read_with(cx, |p, _| p.pending), 0);
        assert_eq!(unsaved(cx), ["a setting"]);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| crate::unsaved::asking(cx)));

        // A refused value is kept and still counts; a good one counts until the engine has it.
        type_in("not a url", cx);
        blur(cx);
        assert!(page.read_with(cx, |p, _| p.pending == 0 && p.errors.contains_key(KEY)));
        assert_eq!(unsaved(cx), ["a setting"]);
        type_in("https://new.example", cx);
        blur(cx);
        assert_eq!(page.read_with(cx, |p, _| p.pending), 1);
        assert_eq!(unsaved(cx), ["a setting"]);
    }
}
