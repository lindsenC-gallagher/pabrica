//! The Todo page: list, editor, reminders. Owned by stream S12. See `docs/specs/todo.md`.

pub mod logic;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use gpui::{
    App, AppContext, ClickEvent, ClipboardEntry, Context, Entity, EventEmitter, ExternalPaths,
    FocusHandle, Focusable, Global, InteractiveElement, IntoElement, KeyBinding, MouseButton,
    ParentElement, Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Task, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputEvent, InputState, Paste, Textarea, TextareaState};
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{ActiveTheme, Sizable, WindowExt as _, h_flex, v_flex};
use pabrica_core::{
    Command, EngineHandle, EntityRef, NewTodo, ReminderId, Reply, TodoId, TodoPatch, TodoSection,
    TodoView, Topic, Topics, Trashed, parse_quick_add, todo_section,
};

use logic::{parse_link, parse_reminder};

use crate::ask::{self, Answer};
use crate::history::{OpenEntity, local_tz};
use crate::markdown::{MarkdownPane, MermaidRenderer, default_renderer};

gpui::actions!(
    todo,
    [
        SelectPrev,
        SelectNext,
        DropDate,
        AddTodo,
        Edit,
        ToggleDone,
        SetDue,
        AddReminder,
        Snooze,
        AddLink,
        OpenLink,
        CopyTitle,
        Delete,
        Undo,
        Filter,
        ClearFilter,
        Promote,
        MoveUp,
        MoveDown,
        ToggleDoneSection,
        Cancel,
        CloseEditor,
        Save,
        ToggleView,
        FocusTitle,
        Chips,
        ChipNext,
        ChipPrev,
        ChipOpen,
        ChipRemove,
        ChipLeave,
        PickLink,
    ]
);

/// A todo being dragged: its place in the whole list, and its title.
#[derive(Clone)]
struct DragTodo(TodoId, usize, SharedString);

/// One chip under the editor title, in the order they show.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Chip {
    Due,
    AddReminder,
    Reminder(pabrica_core::ReminderId),
    Link(EntityRef),
}

fn chips_of(t: &TodoView) -> Vec<Chip> {
    let reminders = t.reminders.iter().map(|r| Chip::Reminder(r.id.clone()));
    let links = t.todo.links.iter().map(|l| Chip::Link(l.clone()));
    [Chip::Due, Chip::AddReminder]
        .into_iter()
        .chain(reminders)
        .chain(links)
        .collect()
}

/// What `u` reverses when no undo toast is open: the last promote.
enum UndoStep {
    Promoted {
        todo: TodoId,
        row: pabrica_core::RowId,
    },
}

const LIST: &str = "TodoList";
const PROMPT: &str = "TodoPrompt";
const EDITOR: &str = "TodoEditor";
/// The editor's due, reminder and link chips with the keys.
const CHIPS: &str = "TodoChips";

struct Bound;
impl Global for Bound {}

fn bind(cx: &mut App) {
    if cx.has_global::<Bound>() {
        return;
    }
    cx.set_global(Bound);
    let l = Some(LIST);
    cx.bind_keys([
        KeyBinding::new("up", SelectPrev, l),
        KeyBinding::new("k", SelectPrev, l),
        KeyBinding::new("down", SelectNext, l),
        KeyBinding::new("j", SelectNext, l),
        KeyBinding::new("n", AddTodo, l),
        KeyBinding::new("e", Edit, l),
        KeyBinding::new("enter", Edit, l),
        KeyBinding::new("x", ToggleDone, l),
        KeyBinding::new("space", ToggleDone, l),
        KeyBinding::new("d", SetDue, l),
        KeyBinding::new("r", AddReminder, l),
        KeyBinding::new("s", Snooze, l),
        KeyBinding::new("l", AddLink, l),
        KeyBinding::new("o", OpenLink, l),
        KeyBinding::new("y", CopyTitle, l),
        KeyBinding::new("delete", Delete, l),
        KeyBinding::new("ctrl-z", Undo, l),
        KeyBinding::new("u", Undo, l),
        KeyBinding::new("/", Filter, l),
        KeyBinding::new("p", Promote, l),
        KeyBinding::new("alt-up", MoveUp, l),
        KeyBinding::new("alt-down", MoveDown, l),
        // As for a pin and a row.
        KeyBinding::new("alt-k", MoveUp, l),
        KeyBinding::new("alt-j", MoveDown, l),
        KeyBinding::new("shift-d", ToggleDoneSection, l),
        KeyBinding::new("escape", CloseEditor, l),
        KeyBinding::new("escape", Cancel, Some(PROMPT)),
        KeyBinding::new("alt-x", DropDate, Some(PROMPT)),
        KeyBinding::new("escape", CloseEditor, Some(EDITOR)),
        KeyBinding::new("ctrl-s", Save, Some(EDITOR)),
        KeyBinding::new("ctrl-e", ToggleView, Some(EDITOR)),
        KeyBinding::new("ctrl-shift-t", FocusTitle, Some(EDITOR)),
        KeyBinding::new("c", Chips, l),
        KeyBinding::new("g x", PickLink, l),
        KeyBinding::new("l", ChipNext, Some(CHIPS)),
        KeyBinding::new("right", ChipNext, Some(CHIPS)),
        KeyBinding::new("h", ChipPrev, Some(CHIPS)),
        KeyBinding::new("left", ChipPrev, Some(CHIPS)),
        KeyBinding::new("enter", ChipOpen, Some(CHIPS)),
        KeyBinding::new("x", ChipRemove, Some(CHIPS)),
        KeyBinding::new("delete", ChipRemove, Some(CHIPS)),
        KeyBinding::new("escape", ChipLeave, Some(CHIPS)),
    ]);
    cx.bind_keys(crate::keymap::jump_bindings(LIST));
}

#[derive(Clone, Debug, PartialEq)]
enum PromptKind {
    New,
    Due(TodoId),
    Reminder(TodoId),
    Link(TodoId),
    Filter,
}

impl PromptKind {
    /// Which text of a closed box it gets back.
    fn id(&self) -> String {
        match self {
            Self::New => "new todo".into(),
            Self::Due(id) => format!("due {id}"),
            Self::Reminder(id) => format!("reminder {id}"),
            Self::Link(id) => format!("link {id}"),
            Self::Filter => "todo filter".into(),
        }
    }
}

struct Prompt {
    kind: PromptKind,
    input: Entity<InputState>,
    leave: crate::kept::Leave,
    _sub: Subscription,
    /// Quick add: the user removed the parsed date chip, so the text stays as typed.
    drop_date: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewMode {
    Both,
    Source,
    Preview,
}

pub(crate) struct Editor {
    pub(crate) id: TodoId,
    pub(crate) title: Entity<InputState>,
    pub(crate) body: Entity<TextareaState>,
    preview: SharedString,
    mode: ViewMode,
    dirty: bool,
    /// The text the edits started from.
    base: Text,
    _subs: Vec<Subscription>,
}

/// A todo's title and notes.
type Text = (String, String);

fn put_text(todo: &mut pabrica_core::Todo, patch: &TodoPatch) {
    if let Some(t) = &patch.title {
        todo.title.clone_from(t);
    }
    if let Some(b) = &patch.body_md {
        todo.body_md.clone_from(b);
    }
}

/// `base` with the edits of `patch`.
fn with(base: &Text, patch: &TodoPatch) -> Text {
    let pick = |new: &Option<String>, old: &String| new.as_ref().unwrap_or(old).clone();
    (pick(&patch.title, &base.0), pick(&patch.body_md, &base.1))
}

struct Saving {
    patch: TodoPatch,
    /// Not saved: it failed, or the todo changed elsewhere and I have not picked one yet.
    failed: bool,
    base: Text,
}

pub struct TodoPage {
    engine: EngineHandle,
    todos: Vec<TodoView>,
    /// `R11` or `T42` for each linked row and task.
    pub(crate) refs: HashMap<EntityRef, String>,
    pub(crate) sel: Option<TodoId>,
    done_open: bool,
    filter: String,
    prompt: Option<Prompt>,
    /// To select once the list has it.
    go_to: Option<TodoId>,
    /// The last todo I marked done or deleted, which an undo selects again.
    changed: Option<TodoId>,
    pub(crate) editor: Option<Editor>,
    /// Text sent to the engine and not saved yet, or that failed after its editor closed.
    saving: HashMap<TodoId, Saving>,
    /// The last deleted todo, so `u` or Ctrl+Z can bring it back.
    undo: Option<UndoStep>,
    status: Option<String>,
    error: Option<String>,
    focus: FocusHandle,
    /// The editor's chips when they have the keys (`c`), and the chip under the cursor.
    chips_focus: FocusHandle,
    chip: usize,
    scroll: ScrollHandle,
    refocus: bool,
    mermaid: Arc<dyn MermaidRenderer>,
    _watch: Task<()>,
    _tick: Task<()>,
}

impl EventEmitter<OpenEntity> for TodoPage {}

impl Focusable for TodoPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TodoPage {
    /// A todo's title, for the Ask Claude chip.
    pub fn title_of(&self, id: &TodoId) -> Option<String> {
        self.todos
            .iter()
            .find(|t| &t.todo.id == id)
            .map(|t| t.todo.title.clone())
    }

    pub fn new(engine: EngineHandle, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind(cx);
        let names = |p: &Self, _: &App| {
            let dirty = p.editor.as_ref().is_some_and(|e| e.dirty);
            (dirty || !p.saving.is_empty())
                .then(|| "a todo".to_owned())
                .into_iter()
                .collect()
        };
        crate::unsaved::watch(&cx.entity(), cx, names, |p, window, cx| {
            // One question at a time.
            if !p.save_editor(window, cx) {
                p.send_failed(window, cx);
            }
        });
        crate::recovery::keep(&cx.entity(), cx, Self::lost);
        crate::recovery::put_back("todo", &cx.entity(), cx, Self::take_back);
        let events = engine.subscribe(Topics::of(&[Topic::Todo]));
        let watch = cx.spawn(async move |this, cx| {
            while events.recv_async().await.is_ok() {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                while events.try_recv().is_ok() {}
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
            }
        });
        // Sections move with the clock: today's todo turns overdue without any event.
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(30))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        let mut page = Self {
            engine,
            todos: Vec::new(),
            refs: HashMap::new(),
            sel: None,
            done_open: false,
            filter: String::new(),
            prompt: None,
            go_to: None,
            changed: None,
            editor: None,
            saving: HashMap::new(),
            undo: None,
            status: None,
            error: None,
            focus: cx.focus_handle(),
            chips_focus: cx.focus_handle(),
            chip: 0,
            scroll: ScrollHandle::new(),
            refocus: true,
            mermaid: default_renderer(),
            _watch: watch,
            _tick: tick,
        };
        page.refresh(cx);
        page
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let filter = pabrica_core::TodoFilter {
                include_done: true,
                ..Default::default()
            };
            let result = engine.call(Command::TodoList { filter }).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Reply::Todos(list)) => {
                        this.todos = list;
                        // One that is new or came back is the one my next key is about.
                        if this
                            .go_to
                            .as_ref()
                            .is_some_and(|id| this.order().contains(id))
                        {
                            this.sel = this.go_to.take();
                        }
                        this.normalize_sel();
                        this.error = None;
                        this.look_up_refs(cx);
                    }
                    Ok(other) => this.error = Some(format!("Unexpected reply: {other:?}")),
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks for the short refs of linked rows and tasks not looked up yet. They never change.
    fn look_up_refs(&mut self, cx: &mut Context<Self>) {
        let links = self.todos.iter().flat_map(|t| &t.todo.links);
        let new: HashSet<EntityRef> = links
            .filter(|l| !self.refs.contains_key(l))
            .cloned()
            .collect();
        for link in new {
            let cmd = match &link {
                EntityRef::Row(id) => Command::RowGet { id: id.clone() },
                EntityRef::Task(id) => Command::TaskGet { id: id.clone() },
                _ => continue,
            };
            let engine = self.engine.clone();
            cx.spawn(async move |this, cx| {
                let short = match engine.call(cmd).await {
                    Ok(Reply::Row(d)) => d.view.row.short_ref(),
                    Ok(Reply::Task(d)) => d.view.task.short_ref(),
                    _ => return,
                };
                let _ = this.update(cx, |this, cx| {
                    this.refs.insert(link, short);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// Sends commands in order; the engine's events trigger the refetch.
    fn send(&mut self, cmds: Vec<Command>, done: impl Into<String>, cx: &mut Context<Self>) {
        self.send_or(cmds, done, |_, _| {}, cx)
    }

    /// `refused` runs when a command failed, with the error already set.
    fn send_or(
        &mut self,
        cmds: Vec<Command>,
        done: impl Into<String>,
        refused: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let engine = self.engine.clone();
        let done = done.into();
        cx.spawn(async move |this, cx| {
            let (mut failed, mut made) = (None, None);
            for cmd in cmds {
                match engine.call(cmd).await {
                    Ok(Reply::Created { id }) => made = Some(TodoId::from(id)),
                    Ok(_) => {}
                    Err(e) => {
                        failed = Some(e.to_string());
                        break;
                    }
                }
            }
            let _ = this.update(cx, |this, cx| {
                match failed {
                    Some(e) => {
                        this.error = Some(e);
                        refused(this, cx);
                    }
                    None => {
                        this.error = None;
                        this.status = Some(done);
                        if made.is_some() {
                            this.go_to = made;
                            this.refresh(cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    #[cfg(test)]
    pub(crate) fn selected_title(&self) -> Option<String> {
        Some(self.selected()?.todo.title.clone())
    }

    #[cfg(test)]
    pub(crate) fn order_for_test(&self) -> Vec<String> {
        self.order().into_iter().map(|id| id.0).collect()
    }

    fn order(&self) -> Vec<TodoId> {
        let groups = logic::group(&self.todos, &self.filter, Utc::now(), local_tz());
        logic::nav_order(&groups, self.done_open)
    }

    fn normalize_sel(&mut self) {
        let order = self.order();
        if !self.sel.as_ref().is_some_and(|s| order.contains(s)) {
            self.sel = order.first().cloned();
        }
    }

    fn view(&self, id: &TodoId) -> Option<&TodoView> {
        self.todos.iter().find(|t| &t.todo.id == id)
    }

    fn selected(&self) -> Option<&TodoView> {
        self.view(self.sel.as_ref()?)
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let order = self.order();
        self.sel = logic::step(&order, self.sel.as_ref(), delta);
        if let Some(i) = self.sel.as_ref().and_then(|s| self.child_index(s)) {
            // The first todo brings the title of its group along.
            self.scroll.scroll_to_item(if i == 1 { 0 } else { i });
        }
        cx.notify();
    }

    /// `}` and `{`: the first todo of the next group, or back to the start of this one.
    fn jump_group(&mut self, forward: bool, _: &mut Window, cx: &mut Context<Self>) {
        let groups = logic::group(&self.todos, &self.filter, Utc::now(), local_tz());
        let order = logic::nav_order(&groups, self.done_open);
        let at_of = |id: &TodoId| order.iter().position(|o| o == id);
        let starts: Vec<usize> = groups
            .iter()
            .filter_map(|g| at_of(&g.items.first()?.todo.id))
            .collect();
        let at = self.sel.as_ref().and_then(at_of).unwrap_or(0);
        if let Some(to) = crate::reading_cursor::section_jump(&starts, at, forward) {
            self.step(to as isize - at as isize, cx);
        }
    }

    /// Index of a todo's line among the list's children, counting section headers.
    fn child_index(&self, id: &TodoId) -> Option<usize> {
        let groups = logic::group(&self.todos, &self.filter, Utc::now(), local_tz());
        let mut i = 0;
        for g in &groups {
            i += 1;
            if g.section == TodoSection::Done && !self.done_open {
                continue;
            }
            for t in &g.items {
                if &t.todo.id == id {
                    return Some(i);
                }
                i += 1;
            }
        }
        None
    }

    // ---- actions ----

    fn toggle_done(&mut self, id: Option<TodoId>, cx: &mut Context<Self>) {
        let Some(t) = id
            .or_else(|| self.sel.clone())
            .and_then(|i| self.view(&i).cloned())
        else {
            return;
        };
        let done = !t.todo.is_done();
        // Keep the cursor near: move it to the next line before the todo jumps section.
        if self.sel.as_ref() == Some(&t.todo.id) {
            let order = self.order();
            self.sel = logic::step(&order, self.sel.as_ref(), 1)
                .filter(|n| n != &t.todo.id)
                .or_else(|| logic::step(&order, self.sel.as_ref(), -1));
        }
        let msg = if done { "Done" } else { "Reopened" };
        let (engine, todo) = (self.engine.clone(), t.todo.id.clone());
        self.changed = Some(todo.clone());
        crate::undo::push(
            format!("{msg}: {}", crate::undo::quoted(&t.todo.title)),
            move |cx| {
                let back = Command::TodoDone {
                    id: todo,
                    done: !done,
                };
                cx.background_spawn(async move {
                    if let Err(e) = engine.call(back).await {
                        eprintln!("pabrica: undo failed: {e}");
                    }
                })
                .detach();
            },
            cx,
        );
        self.send(
            vec![Command::TodoDone {
                id: t.todo.id.clone(),
                done,
            }],
            format!("{msg}: {}", t.todo.title),
            cx,
        );
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.selected().cloned() else {
            return;
        };
        if self.editor.as_ref().is_some_and(|e| e.id == t.todo.id) {
            self.editor = None;
        }
        self.step(1, cx);
        let label = format!("Deleted todo {}", crate::undo::quoted(&t.todo.title));
        let item = Trashed::Todo {
            id: t.todo.id.clone(),
        };
        crate::undo::push_trash(label.clone(), &self.engine, item, cx);
        self.changed = Some(t.todo.id.clone());
        self.send(vec![Command::TodoDelete { id: t.todo.id }], label, cx);
    }

    /// `u` and Ctrl+Z: the newest undo toast, else the last promote.
    fn undo_delete(&mut self, cx: &mut Context<Self>) {
        if crate::undo::undo_last(cx) {
            self.status = Some("Undone".into());
            self.go_to = self.changed.take();
            return cx.notify();
        }
        if let Some(UndoStep::Promoted { todo, row }) = self.undo.take() {
            self.undo_promote(todo, row, cx);
        }
    }

    /// Closes the new row and drops the todo's link to it, unless the row has tasks: it starts with none.
    fn undo_promote(&mut self, todo: TodoId, row: pabrica_core::RowId, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let got = engine.call(Command::RowGet { id: row.clone() }).await;
            let _ = this.update(cx, |this, cx| {
                match got {
                    Ok(Reply::Row(d)) if !d.view.tasks.is_empty() => {
                        this.status = Some(
                            "Undo left the promoted row open: it has tasks now. Close it on the board."
                                .into(),
                        );
                    }
                    Ok(_) => {
                        let close = Command::RowClose { id: row.clone() };
                        this.send(vec![close], "Promote undone", cx);
                        this.remove_link(todo, EntityRef::Row(row), cx);
                    }
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `s`: asks how long, then moves the due date there.
    fn snooze(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.selected() else {
            return;
        };
        let (id, this) = (t.todo.id.clone(), cx.entity().downgrade());
        crate::snooze_picker::open(
            "Snooze todo",
            &t.todo.id.0.clone(),
            move |until, _, cx| {
                let patch = TodoPatch {
                    due_at: Some(Some(until)),
                    ..Default::default()
                };
                let label = format!(
                    "Snoozed to {}",
                    logic::due_label(until, Utc::now(), local_tz())
                );
                let cmd = Command::TodoUpdate {
                    id: id.clone(),
                    patch,
                };
                let _ = this.update(cx, |t, cx| t.send(vec![cmd], label, cx));
            },
            window,
            cx,
        );
    }

    fn promote(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.sel.clone() else {
            return;
        };
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let todo = id.clone();
            let result = engine.call(Command::TodoPromote { id }).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Reply::RowCreated { id }) => {
                        this.undo = Some(UndoStep::Promoted {
                            todo: todo.clone(),
                            row: id.clone(),
                        });
                        this.status =
                            Some("Promoted to a personal row. Press u on Todo to undo.".into());
                        cx.emit(OpenEntity(EntityRef::Row(id)));
                    }
                    Ok(other) => this.error = Some(format!("Unexpected reply: {other:?}")),
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// One place up or down in its section.
    fn reorder(&mut self, up: bool, cx: &mut Context<Self>) {
        let Some(id) = self.sel.clone() else {
            return;
        };
        let groups = logic::group(&self.todos, &self.filter, Utc::now(), local_tz());
        let to = groups.iter().find_map(|g| {
            let i = g.items.iter().position(|t| t.todo.id == id)?;
            let to = if up { i.checked_sub(1) } else { Some(i + 1) };
            to.and_then(|to| g.items.get(to)).map(|t| t.todo.id.clone())
        });
        if let Some(to) = to {
            self.move_to(id, &to, cx);
        }
    }

    /// Puts `id` where `target` is, in the same section.
    fn move_to(&mut self, id: TodoId, target: &TodoId, cx: &mut Context<Self>) {
        if id == *target {
            return;
        }
        let groups = logic::group(&self.todos, &self.filter, Utc::now(), local_tz());
        let moves = groups.iter().find_map(|g| {
            let to = g.items.iter().position(|t| t.todo.id == *target)?;
            (g.section != TodoSection::Done).then(|| logic::place(&g.items, &id, to))?
        });
        self.sel = Some(id);
        let Some(moves) = moves else {
            self.status = Some("The due date decides the order here".into());
            return cx.notify();
        };
        // At once, so a second quick press goes on from here.
        for t in &mut self.todos {
            if let Some((_, order)) = moves.iter().find(|(id, _)| *id == t.todo.id) {
                t.todo.order = *order;
            }
        }
        cx.notify();
        let cmds = moves
            .into_iter()
            .map(|(id, order)| Command::TodoUpdate {
                id,
                patch: TodoPatch {
                    order: Some(order),
                    ..Default::default()
                },
            })
            .collect();
        self.send(cmds, "Moved", cx);
    }

    /// Opens a link chip: URLs in the browser, todos here, the rest through the shell.
    fn open_link(&mut self, target: EntityRef, window: &mut Window, cx: &mut Context<Self>) {
        match target {
            EntityRef::Url(u) => crate::webview::open(&u, cx),
            EntityRef::Todo(id) => self.open_todo(id, window, cx),
            other => cx.emit(OpenEntity(other)),
        }
    }

    fn remove_link(&mut self, id: TodoId, link: EntityRef, cx: &mut Context<Self>) {
        let Some(t) = self.view(&id) else {
            return;
        };
        let old = t.todo.links.clone();
        let label = format!("Removed a link from {}", crate::undo::quoted(&t.todo.title));
        let links = old.iter().filter(|l| **l != link).cloned().collect();
        let (engine, tid) = (self.engine.clone(), id.clone());
        crate::undo::push(
            label.clone(),
            move |cx| {
                let patch = TodoPatch {
                    links: Some(old),
                    ..Default::default()
                };
                let cmd = Command::TodoUpdate { id: tid, patch };
                cx.background_spawn(async move { engine.call(cmd).await })
                    .detach();
            },
            cx,
        );
        self.send(
            vec![Command::TodoUpdate {
                id,
                patch: TodoPatch {
                    links: Some(links),
                    ..Default::default()
                },
            }],
            label,
            cx,
        );
    }

    /// Deletes a reminder, with an undo toast that puts it back.
    fn delete_reminder(&mut self, rid: ReminderId, cx: &mut Context<Self>) {
        let title = self
            .todos
            .iter()
            .find(|t| t.reminders.iter().any(|r| r.id == rid))
            .map(|t| t.todo.title.clone())
            .unwrap_or_default();
        let label = format!("Deleted a reminder on {}", crate::undo::quoted(&title));
        let item = Trashed::Reminder { id: rid.clone() };
        crate::undo::push_trash(label.clone(), &self.engine, item, cx);
        self.send(vec![Command::ReminderDelete { id: rid }], label, cx);
    }

    // ---- prompt bar ----

    fn open_prompt(&mut self, kind: PromptKind, window: &mut Window, cx: &mut Context<Self>) {
        if kind != PromptKind::New && kind != PromptKind::Filter && self.sel.is_none() {
            return;
        }
        let placeholder = match &kind {
            PromptKind::New => "New todo, such as \"Send KPIs fri 3pm\"",
            PromptKind::Due(_) => "Due: today, tomorrow 3pm, fri, in 2 days, 2027-01-05, or none",
            PromptKind::Reminder(_) => "Remind: 1h before, 30m before, fri 9am, in 2 hours",
            PromptKind::Link(_) => {
                "Link: paste a PR or work item URL, a row_/task_/todo_ id, or any URL"
            }
            PromptKind::Filter => "Filter todos",
        };
        let initial = (kind == PromptKind::Filter).then(|| self.filter.clone());
        let id = kind.id();
        let kept = crate::kept::form::<InputState>(&id, cx);
        let first = kept.is_none();
        let input = kept.unwrap_or_else(|| {
            cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder(placeholder);
                if let Some(v) = initial {
                    s.set_value(v, window, cx);
                }
                s
            })
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, input, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => this.submit_prompt(window, cx),
                InputEvent::Change => {
                    if this
                        .prompt
                        .as_ref()
                        .is_some_and(|p| p.kind == PromptKind::Filter)
                    {
                        this.filter = input.read(cx).value().to_string();
                        this.normalize_sel();
                    }
                    cx.notify();
                }
                _ => {}
            },
        );
        input.update(cx, |s, cx| s.focus(window, cx));
        if kind != PromptKind::Filter && first {
            crate::unsaved::watch_text(&input, "a todo", cx);
        }
        match kind {
            PromptKind::New => crate::kept::keep(&id, &input, cx),
            PromptKind::Filter => {}
            _ => crate::kept::keep_text(&id, &input, window, cx),
        }
        let me = cx.entity().downgrade();
        let leave = crate::kept::Leave::new(cx.focus_handle(), move |window, cx| {
            let _ = me.update(cx, |p, cx| p.submit_prompt(window, cx));
        });
        self.prompt = Some(Prompt {
            kind,
            input,
            leave,
            _sub: sub,
            drop_date: false,
        });
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn prompt_text(&self, cx: &App) -> Option<String> {
        Some(self.prompt.as_ref()?.input.read(cx).value().to_string())
    }

    /// The date read from the text is not one.
    fn drop_date(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.prompt {
            p.drop_date = true;
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn date_dropped(&self) -> bool {
        self.prompt.as_ref().is_some_and(|p| p.drop_date)
    }

    fn close_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn submit_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((kind, input, drop_date)) = self
            .prompt
            .as_ref()
            .map(|p| (p.kind.clone(), p.input.clone(), p.drop_date))
        else {
            return;
        };
        let text = input.read(cx).value().to_string();
        let (now, tz) = (Utc::now(), local_tz());
        let cmd = match &kind {
            PromptKind::Filter => {
                return self.close_prompt(window, cx);
            }
            PromptKind::New => {
                if text.trim().is_empty() {
                    return self.close_prompt(window, cx);
                }
                let (title, due) = if drop_date {
                    (text.trim().to_string(), None)
                } else {
                    parse_quick_add(&text, now, tz)
                };
                let cmd = Command::TodoCreate(NewTodo {
                    title,
                    body_md: String::new(),
                    due_at: due,
                    links: Vec::new(),
                    reminders: Vec::new(),
                });
                // Stay in the bar for the next one, as quick add usually comes in bursts.
                input.update(cx, |s, cx| s.set_value("", window, cx));
                if let Some(p) = &mut self.prompt {
                    p.drop_date = false;
                }
                let refused = move |this: &mut Self, cx: &mut Context<Self>| {
                    if !input.read(cx).value().is_empty() {
                        // A newer one is in the box.
                        let why = this.error.take().unwrap_or_default();
                        this.error = Some(format!("\"{text}\" was not added: {why}"));
                        return;
                    }
                    let id = cx.entity_id();
                    cx.defer(move |cx| {
                        cx.with_window(id, |w, cx| {
                            input.update(cx, |s, cx| s.set_value(text, w, cx));
                        });
                    });
                };
                return self.send_or(vec![cmd], "Added", refused, cx);
            }
            PromptKind::Due(id) => {
                let t = text.trim().to_lowercase();
                let due = if t.is_empty() || t == "none" || t == "clear" {
                    None
                } else {
                    match parse_quick_add(&text, now, tz).1 {
                        Some(d) => Some(d),
                        None => {
                            self.error = Some(format!("Could not read a date from \"{text}\""));
                            return cx.notify();
                        }
                    }
                };
                Command::TodoUpdate {
                    id: id.clone(),
                    patch: TodoPatch {
                        due_at: Some(due),
                        ..Default::default()
                    },
                }
            }
            PromptKind::Reminder(id) => match parse_reminder(&text, now, tz) {
                Some(when) => Command::ReminderSet {
                    todo: id.clone(),
                    when,
                },
                None => {
                    self.error = Some(format!("Could not read a reminder from \"{text}\""));
                    return cx.notify();
                }
            },
            PromptKind::Link(id) => {
                let (Some(link), Some(t)) = (parse_link(&text), self.view(id)) else {
                    self.error = Some(format!("\"{text}\" is not a link pabrica knows"));
                    return cx.notify();
                };
                let mut links = t.todo.links.clone();
                if !links.contains(&link) {
                    links.push(link);
                }
                Command::TodoUpdate {
                    id: id.clone(),
                    patch: TodoPatch {
                        links: Some(links),
                        ..Default::default()
                    },
                }
            }
        };
        crate::kept::sent(&kind.id(), cx);
        let refused = move |_: &mut Self, cx: &mut Context<Self>| {
            crate::kept::put_back(&kind.id(), text, cx);
        };
        self.send_or(vec![cmd], "Saved", refused, cx);
        self.close_prompt(window, cx);
    }

    // ---- editor ----

    /// Opens a todo in the editor and records the visit. The shell calls this for `Route::Entity(Todo)`.
    pub fn open_todo(&mut self, id: TodoId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(e) = self.editor.as_ref().filter(|e| e.id == id && e.dirty) {
            self.sel = Some(id);
            e.body.update(cx, |s, cx| s.focus(window, cx));
            return cx.notify();
        }
        self.save_editor(window, cx);
        let Some(t) = self.view(&id).cloned() else {
            self.error = Some(format!("Todo {id} is gone"));
            return cx.notify();
        };
        let mut t = t;
        // The list may be older than the last save. If that failed, the text is unsaved again.
        let mut failed = false;
        let mut base = None;
        if let Some(s) = self.saving.get(&id) {
            failed = s.failed;
            base = failed.then(|| s.base.clone());
            put_text(&mut t.todo, &s.patch);
        }
        let base = base.unwrap_or_else(|| (t.todo.title.clone(), t.todo.body_md.clone()));
        if failed {
            self.saving.remove(&id);
        }
        self.sel = Some(id.clone());
        // Nothing new to show, so the undo, the cursor and the view are kept.
        let same = |e: &&Editor| {
            e.id == id
                && e.title.read(cx).value().trim() == t.todo.title.trim()
                && e.body.read(cx).value().as_ref() == t.todo.body_md
        };
        if self.editor.as_ref().is_some_and(|e| same(&e))
            && let Some(e) = &mut self.editor
        {
            e.dirty = failed;
            e.base = base;
            e.body.update(cx, |s, cx| s.focus(window, cx));
            return cx.notify();
        }
        let title = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            s.set_value(t.todo.title.clone(), window, cx);
            s
        });
        let body = cx.new(|cx| {
            let mut s = TextareaState::new(window, cx).placeholder("Markdown, or paste an image");
            s.set_value(t.todo.body_md.clone(), window, cx);
            s
        });
        let subs = vec![
            cx.subscribe_in(&title, window, |this, _, ev: &InputEvent, window, cx| {
                // Enter in the title goes on to the body.
                if matches!(ev, InputEvent::PressEnter { .. })
                    && let Some(e) = &this.editor
                {
                    e.body.update(cx, |s, cx| s.focus(window, cx));
                }
                if matches!(ev, InputEvent::Change)
                    && let Some(e) = &mut this.editor
                {
                    e.dirty = true;
                }
                cx.notify();
            }),
            cx.subscribe_in(&body, window, |this, body, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change)
                    && let Some(e) = &mut this.editor
                {
                    e.preview = body.read(cx).value();
                    e.dirty = true;
                    cx.notify();
                }
            }),
        ];
        body.update(cx, |s, cx| s.focus(window, cx));
        self.editor = Some(Editor {
            id: id.clone(),
            title,
            body,
            preview: t.todo.body_md.clone().into(),
            mode: ViewMode::Both,
            dirty: failed,
            base,
            _subs: subs,
        });
        self.send(
            vec![Command::HistoryRecord {
                target: EntityRef::Todo(id),
            }],
            "",
            cx,
        );
        cx.notify();
    }

    /// True when it asks. Until I answer, the editor is still unsaved and has its old base.
    fn save_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(e) = self.editor.as_ref().filter(|e| e.dirty) else {
            return false;
        };
        let title = e.title.read(cx).value().trim().to_string();
        let patch = TodoPatch {
            title: (!title.is_empty()).then_some(title),
            body_md: Some(e.body.read(cx).value().to_string()),
            ..Default::default()
        };
        let (id, base) = (e.id.clone(), e.base.clone());
        let mine = with(&base, &patch);
        let asks = self.save_or_ask(id.clone(), patch, base, window, cx);
        if !asks {
            self.editor_saved(&id, mine);
        }
        asks
    }

    /// The open editor's text is on its way to the engine.
    fn editor_saved(&mut self, id: &TodoId, text: Text) {
        if let Some(e) = self.editor.as_mut().filter(|e| e.id == *id) {
            e.dirty = false;
            e.base = text;
        }
    }

    /// Saves, unless something else changed the todo since `base`. True when it asks.
    fn save_or_ask(
        &mut self,
        id: TodoId,
        patch: TodoPatch,
        base: Text,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // While a save of mine is under way, the list still has the text from before it.
        let sent = self.saving.get(&id).is_some_and(|s| !s.failed);
        let now = self.view(&id).filter(|_| !sent);
        let changed = now.is_some_and(|t| {
            let now = (t.todo.title.clone(), t.todo.body_md.clone());
            now != base && now != with(&base, &patch)
        });
        if !changed {
            self.save_patch(id, patch, base, cx);
            return false;
        }
        let failed = true;
        let kept = Saving {
            patch,
            failed,
            base,
        };
        self.saving.insert(id.clone(), kept);
        self.ask_which(id, window, cx);
        true
    }

    fn ask_which(&mut self, id: TodoId, window: &mut Window, cx: &mut Context<Self>) {
        crate::unsaved::save_asked(cx);
        let title = self.title_of(&id).unwrap_or_default();
        self.error = Some(format!(
            "\"{title}\" changed elsewhere, so nothing was saved yet."
        ));
        let me = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (theirs, mine) = (me.clone(), me.clone());
            let (id, id_) = (id.clone(), id.clone());
            let alert = alert
                .title(format!("\"{title}\" changed elsewhere"))
                .description("Something else changed this todo after you opened it. Using the newer text drops your unsaved edits; overwriting drops the other change. If you cancel, your text is there when you open the todo again.");
            let buttons = vec![
                Answer::cancel("todo-changed-cancel"),
                Answer::new(
                    "todo-changed-theirs",
                    "Use the newer text",
                    'n',
                    move |window, cx| {
                        window.close_dialog(cx);
                        let _ = theirs.update(cx, |p, cx| p.keep_theirs(id.clone(), window, cx));
                    },
                ),
                Answer::new(
                    "todo-changed-mine",
                    "Overwrite with mine",
                    'o',
                    move |window, cx| {
                        window.close_dialog(cx);
                        let _ = mine.update(cx, |p, cx| p.keep_mine(&id_, cx));
                    },
                )
                .danger(),
            ];
            ask::answers(alert, buttons)
        });
        cx.notify();
    }

    fn keep_theirs(&mut self, id: TodoId, window: &mut Window, cx: &mut Context<Self>) {
        self.saving.remove(&id);
        self.error = None;
        if self.editor.take_if(|e| e.id == id).is_some() {
            self.open_todo(id, window, cx);
        }
        cx.notify();
    }

    fn keep_mine(&mut self, id: &TodoId, cx: &mut Context<Self>) {
        self.error = None;
        if let Some(s) = self.saving.remove(id) {
            self.editor_saved(id, with(&s.base, &s.patch));
            self.save_patch(id.clone(), s.patch, s.base, cx);
        }
    }

    /// As a save that failed: opening the todo shows the text. Newer text here wins.
    fn take_back(
        &mut self,
        lost: crate::recovery::Lost,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let id = TodoId::from(lost.name);
        // No list yet means it is still being read, not that the todo is gone.
        let gone = !self.todos.is_empty() && self.view(&id).is_none();
        let Some((title, body)) = lost.text.split_once('\n').filter(|_| !gone) else {
            return false;
        };
        let newer = self.editor.as_ref().is_some_and(|e| e.id == id && e.dirty);
        if newer || self.saving.contains_key(&id) {
            return false;
        }
        let patch = TodoPatch {
            title: (!title.is_empty()).then(|| title.to_owned()),
            body_md: Some(body.to_owned()),
            ..Default::default()
        };
        let base = lost.base.unwrap_or_default();
        let (title, body) = base.split_once('\n').unwrap_or_default();
        let base = (title.to_owned(), body.to_owned());
        let failed = true;
        let kept = Saving {
            patch,
            failed,
            base,
        };
        self.saving.insert(id, kept);
        cx.notify();
        true
    }

    /// The unsaved text of each todo, its title on the first line, for the recovery file.
    fn lost(&self, cx: &App) -> Vec<crate::recovery::Lost> {
        let lost = |id: &TodoId, title: &str, body: &str, base: &Text| crate::recovery::Lost {
            kind: "todo".into(),
            name: id.to_string(),
            text: format!("{title}\n{body}"),
            base: Some(format!("{}\n{}", base.0, base.1)),
        };
        let open = self.editor.as_ref().filter(|e| e.dirty);
        let newer = open.map(|e| &e.id);
        let saving = self.saving.iter().filter(|(id, _)| Some(*id) != newer);
        let saving = saving.filter_map(|(id, s)| {
            let title = s.patch.title.as_deref().unwrap_or_default();
            Some(lost(id, title, s.patch.body_md.as_ref()?, &s.base))
        });
        let open = open.map(|e| {
            lost(
                &e.id,
                &e.title.read(cx).value(),
                &e.body.read(cx).value(),
                &e.base,
            )
        });
        open.into_iter().chain(saving).collect()
    }

    /// Saves again what is not saved and has no editor, up to one that asks.
    fn send_failed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let failed = self.saving.iter().filter(|(_, s)| s.failed);
        let failed: Vec<_> = failed
            .map(|(id, s)| (id.clone(), s.patch.clone(), s.base.clone()))
            .collect();
        for (id, patch, base) in failed {
            if self.save_or_ask(id, patch, base, window, cx) {
                return;
            }
        }
    }

    fn save_patch(&mut self, id: TodoId, patch: TodoPatch, base: Text, cx: &mut Context<Self>) {
        let saving = Saving {
            patch: patch.clone(),
            failed: false,
            base: base.clone(),
        };
        self.saving.insert(id.clone(), saving);
        cx.notify();
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let update = Command::TodoUpdate {
                id: id.clone(),
                patch: patch.clone(),
            };
            let result = engine.call(update).await;
            let _ = this.update(cx, |this, cx| {
                // A newer save of the same todo answers for both.
                let last = this.saving.get(&id).is_some_and(|s| s.patch == patch);
                match result {
                    Ok(_) => {
                        this.error = None;
                        this.status = Some("Saved".into());
                        if last {
                            this.saving.remove(&id);
                        }
                        let old = this.todos.iter_mut().find(|t| t.todo.id == id);
                        if let Some(t) = old {
                            put_text(&mut t.todo, &patch);
                        }
                    }
                    Err(e) => {
                        this.error = Some(e.to_string());
                        let gone = e.code == pabrica_core::ErrorCode::NotFound;
                        let open = this.editor.as_mut().filter(|x| x.id == id);
                        if last && (gone || open.is_some()) {
                            this.saving.remove(&id);
                        } else if last && let Some(s) = this.saving.get_mut(&id) {
                            s.failed = true;
                        }
                        if !gone && let Some(x) = open {
                            x.dirty = true;
                            x.base = base;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `g x`: the selected todo's links and diagrams, to pick by key.
    fn pick_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.selected().cloned() else {
            return;
        };
        let mut items = crate::markdown::picks(&t.todo.body_md, self.mermaid.clone(), cx);
        let me = cx.entity().downgrade();
        for l in t.todo.links {
            let me = me.clone();
            items.push(crate::link_picker::Item {
                label: logic::link_label(&l, &self.refs),
                does: std::rc::Rc::new(move |window, cx| {
                    let _ = me.update(cx, |p, cx| p.open_link(l.clone(), window, cx));
                }),
            });
        }
        crate::link_picker::open(items, window, cx);
    }

    /// `c`: the chips under the editor title get the keys, opening the editor first.
    fn focus_chips(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.sel.clone() else {
            return;
        };
        if self.editor.as_ref().is_none_or(|e| e.id != id) {
            self.open_todo(id, window, cx);
        }
        self.chip = 0;
        window.focus(&self.chips_focus, cx);
        cx.notify();
    }

    pub(crate) fn editor_chips(&self) -> Vec<Chip> {
        let t = self.editor.as_ref().and_then(|e| self.view(&e.id));
        t.map(chips_of).unwrap_or_default()
    }

    fn step_chip(&mut self, by: isize, cx: &mut Context<Self>) {
        let last = self.editor_chips().len().saturating_sub(1);
        self.chip = self.chip.saturating_add_signed(by).min(last);
        cx.notify();
    }

    /// Enter on a chip does what a click on it does.
    fn open_chip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.editor.as_ref().map(|e| e.id.clone()) else {
            return;
        };
        match self.editor_chips().get(self.chip).cloned() {
            Some(Chip::Due) => self.open_prompt(PromptKind::Due(id), window, cx),
            Some(Chip::AddReminder) => self.open_prompt(PromptKind::Reminder(id), window, cx),
            Some(Chip::Link(l)) => self.open_link(l, window, cx),
            Some(Chip::Reminder(_)) | None => {}
        }
    }

    /// `x` on a reminder or link chip removes it, as its × does.
    fn remove_chip(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.editor.as_ref().map(|e| e.id.clone()) else {
            return;
        };
        match self.editor_chips().get(self.chip).cloned() {
            Some(Chip::Reminder(rid)) => self.delete_reminder(rid, cx),
            Some(Chip::Link(l)) => self.remove_link(id, l, cx),
            _ => {}
        }
        self.chip = self.chip.saturating_sub(1);
    }

    /// Ctrl+Shift+T: the title box, or back to the body from it.
    fn focus_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(e) = &self.editor {
            if e.title.read(cx).focus_handle(cx).is_focused(window) {
                e.body.update(cx, |s, cx| s.focus(window, cx));
            } else {
                e.title.update(cx, |s, cx| s.focus(window, cx));
            }
        }
    }

    fn close_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // First, so a question the save asks keeps the keys.
        window.focus(&self.focus, cx);
        self.save_editor(window, cx);
        self.editor = None;
        cx.notify();
    }

    fn toggle_view(&mut self, cx: &mut Context<Self>) {
        if let Some(e) = &mut self.editor {
            e.mode = match e.mode {
                ViewMode::Both => ViewMode::Source,
                ViewMode::Source => ViewMode::Preview,
                ViewMode::Preview => ViewMode::Both,
            };
            cx.notify();
        }
    }

    /// Pasting an image stores it as an attachment; text paste goes on to the editor.
    fn paste_image(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        let Some(image) = item.entries().iter().find_map(|e| match e {
            ClipboardEntry::Image(i) => Some(i.clone()),
            _ => None,
        }) else {
            return false;
        };
        let name = format!(
            "pasted-{}.{}",
            Utc::now().format("%Y%m%d-%H%M%S"),
            image_ext(image.format())
        );
        self.add_attachment(name, image.bytes().to_vec(), window, cx);
        true
    }

    fn drop_files(&mut self, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        for p in paths.paths() {
            let name = p
                .file_name()
                .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
            match std::fs::read(p) {
                Ok(bytes) => self.add_attachment(name, bytes, window, cx),
                Err(e) => self.error = Some(format!("Could not read {}: {e}", p.display())),
            }
        }
        cx.notify();
    }

    fn add_attachment(
        &mut self,
        name: String,
        bytes: Vec<u8>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(todo) = self.editor.as_ref().map(|e| e.id.clone()) else {
            return;
        };
        let engine = self.engine.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = engine
                .call(Command::AttachmentAdd {
                    todo,
                    name: name.clone(),
                    bytes,
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(Reply::Attachment { url }) => {
                        if let Some(e) = &mut this.editor {
                            let md = format!("![{name}]({url})");
                            e.body.update(cx, |s, cx| s.insert(md, window, cx));
                            e.preview = e.body.read(cx).value();
                            e.dirty = true;
                        }
                    }
                    Ok(other) => this.error = Some(format!("Unexpected reply: {other:?}")),
                    Err(e) => this.error = Some(format!("Could not attach {name}: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn image_ext(f: gpui::ImageFormat) -> &'static str {
    use gpui::ImageFormat::*;
    match f {
        Png => "png",
        Jpeg => "jpg",
        Webp => "webp",
        Gif => "gif",
        Svg => "svg",
        Bmp => "bmp",
        Tiff => "tiff",
        Ico => "ico",
        Pnm => "pnm",
    }
}

// ---- rendering ----

fn chip(id: SharedString, text: String, cx: &App) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme();
    div()
        .id(id)
        .px_1p5()
        .rounded_sm()
        .border_1()
        .border_color(theme.border)
        .text_xs()
        .text_color(theme.link)
        .cursor_pointer()
        .hover(|d| d.bg(theme.secondary))
        .child(text)
}

impl TodoPage {
    fn render_prompt(&self, window: &Window, cx: &Context<Self>) -> Option<impl IntoElement> {
        let p = self.prompt.as_ref()?;
        let theme = cx.theme();
        let label = match &p.kind {
            PromptKind::New => "New",
            PromptKind::Due(_) => "Due",
            PromptKind::Reminder(_) => "Remind",
            PromptKind::Link(_) => "Link",
            PromptKind::Filter => "Filter",
        };
        let text = p.input.read(cx).value();
        let mut preview = h_flex().gap_1();
        if p.kind == PromptKind::New && !p.drop_date {
            let (_, due) = parse_quick_add(&text, Utc::now(), local_tz());
            if let Some(d) = due {
                preview = preview.child(
                    chip(
                        "todo-parsed-date".into(),
                        format!("Due {} ×", logic::due_label(d, Utc::now(), local_tz())),
                        cx,
                    )
                    .child(crate::keymap::key_hint("Alt+X"))
                    .on_click(cx.listener(|this, _, _, cx| this.drop_date(cx))),
                );
            }
        }
        // The filter keeps its text on the page, so one Esc is enough there.
        let bar = match p.kind {
            PromptKind::Filter => h_flex(),
            _ => p.leave.around(h_flex()).track_focus(p.leave.form()),
        };
        Some(
            bar.key_context(PROMPT)
                .relative()
                .child(crate::theme::focus_ring(
                    p.leave.form().is_focused(window),
                    cx,
                ))
                .on_action(
                    cx.listener(|this, _: &Cancel, window, cx| this.close_prompt(window, cx)),
                )
                .on_action(cx.listener(|this, _: &DropDate, _, cx| this.drop_date(cx)))
                .px_3()
                .py_2()
                .gap_2()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .w(px(52.0))
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(div().flex_1().child(Input::new(&p.input).small()))
                .child(preview)
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(p.leave.hint("Enter saves · Esc leaves the box", window)),
                ),
        )
    }

    /// `at` is its place in the whole list.
    fn render_line(
        &self,
        t: &TodoView,
        at: usize,
        keyed: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (now, tz) = (Utc::now(), local_tz());
        let id = t.todo.id.clone();
        let selected = self.sel.as_ref() == Some(&id);
        let section = todo_section(&t.todo, now, tz);
        let due = t.todo.due_at.map(|d| {
            let color = if section == TodoSection::Overdue {
                theme.danger
            } else if logic::is_due_soon(&t.todo, now) {
                theme.warning
            } else {
                theme.muted_foreground
            };
            div()
                .text_xs()
                .text_color(color)
                .child(logic::due_label(d, now, tz))
        });
        let mut chips = h_flex().gap_1();
        for (i, link) in t.todo.links.iter().enumerate() {
            let target = link.clone();
            chips = chips.child(
                chip(
                    format!("{}-link-{i}", id.as_str()).into(),
                    logic::link_label(link, &self.refs),
                    cx,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_link(target.clone(), window, cx)
                })),
            );
        }
        let (click_id, done_id) = (id.clone(), id.clone());
        let group = SharedString::from(format!("todo-line-{}", id.as_str()));
        let copies = logic::copy_items(&t.todo);
        let name = group.clone();
        h_flex()
            .id(group.clone())
            .debug_selector(move || name.to_string())
            .group(group.clone())
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .map(|d| crate::theme::keyboard_cursor(d, selected, keyed, cx))
            .children(selected.then(|| crate::item_menu::here(cx)))
            .when(section == TodoSection::Overdue, |d| {
                d.border_l_2().border_color(theme.danger)
            })
            .hover(|d| d.bg(theme.secondary))
            .when(section != TodoSection::Done, |d| {
                let drag = DragTodo(id.clone(), at, t.todo.title.clone().into());
                let target = id.clone();
                d.on_drag(drag, |d, _, _, cx| {
                    cx.new(|_| crate::sidebar::PinGhost(d.2.clone()))
                })
                // The line shows where it lands: above when moving up, below when down.
                .drag_over::<DragTodo>(move |s, d, _, cx| {
                    let s = s.border_color(cx.theme().primary);
                    if d.1 > at {
                        s.border_t_2()
                    } else {
                        s.border_b_2()
                    }
                })
                .on_drop(cx.listener(move |this, d: &DragTodo, _, cx| {
                    this.move_to(d.0.clone(), &target, cx)
                }))
            })
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                this.sel = Some(click_id.clone());
                window.focus(&this.focus, cx);
                if ev.click_count() >= 2 {
                    this.open_todo(click_id.clone(), window, cx);
                }
                cx.notify();
            }))
            .child(
                Checkbox::new(SharedString::from(format!("todo-check-{}", id.as_str())))
                    .checked(t.todo.is_done())
                    .on_click(cx.listener(move |this, _: &bool, _, cx| {
                        this.toggle_done(Some(done_id.clone()), cx)
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(t.todo.is_done(), |d| {
                        d.line_through().text_color(theme.muted_foreground)
                    })
                    .child(t.todo.title.clone()),
            )
            .child(crate::copy::hover_button(
                SharedString::from(format!("todo-copy-{}", id.as_str())),
                group,
                t.todo.title.clone(),
            ))
            .child(chips)
            .when(!t.reminders.is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("◷{}", t.reminders.len())),
                )
            })
            .children(due)
            .context_menu(move |menu, _, _| crate::copy::menu(menu, &copies))
    }

    fn render_list(&self, keyed: bool, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let todos = self.todos.clone();
        let groups = logic::group(&todos, &self.filter, Utc::now(), local_tz());
        let mut list = v_flex()
            .id("todo-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px_3()
            .pb_3();
        if groups.is_empty() {
            list = list.child(div().pt_6().text_color(theme.muted_foreground).child(
                if self.filter.is_empty() {
                    "Nothing to do. Press n to add a todo."
                } else {
                    "Nothing matches the filter."
                },
            ));
        }
        let mut at = 0;
        for g in &groups {
            let is_done = g.section == TodoSection::Done;
            let open = !is_done || self.done_open;
            let color = if g.section == TodoSection::Overdue {
                theme.danger
            } else {
                theme.muted_foreground
            };
            list = list.child(
                div()
                    .id(SharedString::from(format!("todo-sec-{:?}", g.section)))
                    .pt_3()
                    .pb_1()
                    .text_xs()
                    .text_color(color)
                    .when(is_done, |d| {
                        d.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                            this.done_open = !this.done_open;
                            this.normalize_sel();
                            cx.notify();
                        }))
                    })
                    .child(format!(
                        "{}{} · {}",
                        if is_done {
                            if open { "▾ " } else { "▸ " }
                        } else {
                            ""
                        },
                        logic::section_label(g.section),
                        g.items.len()
                    )),
            );
            if open {
                for t in &g.items {
                    list = list.child(self.render_line(t, at, keyed, cx));
                    at += 1;
                }
            }
        }
        // Last, as `scroll_to_item` counts it among the lines.
        list.vertical_scrollbar(&self.scroll)
    }

    fn render_editor(&self, e: &Editor, keyed: bool, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        // The chip under the `c` cursor, counted in the order `chips_of` lists them.
        let on = |i: usize| keyed && i == self.chip;
        let (now, tz) = (Utc::now(), local_tz());
        let t = self.view(&e.id).cloned();
        let mut meta = h_flex().gap_2().flex_wrap().text_xs();
        if let Some(t) = &t {
            // Clickable, because `d` and `r` type into the editor's boxes.
            let id = t.todo.id.clone();
            let due = t.todo.due_at.map_or_else(
                || "+ Due date".to_string(),
                |d| format!("Due {}", logic::due_label(d, now, tz)),
            );
            meta = meta.child(
                crate::theme::keyboard_cursor(chip("ed-due".into(), due, cx), on(0), true, cx)
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |this, _, window, cx| {
                            this.open_prompt(PromptKind::Due(id.clone()), window, cx)
                        }
                    })),
            );
            meta = meta.child(
                crate::theme::keyboard_cursor(
                    chip("ed-remind".into(), "+ Reminder".into(), cx),
                    on(1),
                    true,
                    cx,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_prompt(PromptKind::Reminder(id.clone()), window, cx)
                })),
            );
            for (k, r) in t.reminders.iter().enumerate() {
                let rid = r.id.clone();
                let c = chip(
                    format!("rem-{}", r.id.as_str()).into(),
                    format!("◷ {} ×", logic::reminder_label(&t.todo, r, now, tz)),
                    cx,
                );
                meta = meta.child(
                    crate::theme::keyboard_cursor(c, on(2 + k), true, cx).on_click(
                        cx.listener(move |this, _, _, cx| this.delete_reminder(rid.clone(), cx)),
                    ),
                );
            }
            for (i, link) in t.todo.links.iter().enumerate() {
                let (open, remove, tid) = (link.clone(), link.clone(), t.todo.id.clone());
                meta = meta
                    .child(
                        crate::theme::keyboard_cursor(
                            chip(
                                format!("ed-link-{i}").into(),
                                logic::link_label(link, &self.refs),
                                cx,
                            ),
                            on(2 + t.reminders.len() + i),
                            true,
                            cx,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.open_link(open.clone(), window, cx),
                        )),
                    )
                    .child(
                        chip(format!("ed-unlink-{i}").into(), "×".into(), cx).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.remove_link(tid.clone(), remove.clone(), cx)
                            }),
                        ),
                    );
            }
        }
        let source = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .capture_action(cx.listener(|this, _: &Paste, window, cx| {
                if this.paste_image(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.drop_files(paths, window, cx)
            }))
            .child(Textarea::new(&e.body).h_full());
        let preview_body = div().p_2().child(if e.preview.trim().is_empty() {
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Nothing written yet.")
                .into_any_element()
        } else {
            MarkdownPane::new(format!("todo-md-{}", e.id.as_str()), e.preview.clone())
                .owner(e.id.as_str())
                .mermaid(self.mermaid.clone())
                .into_any_element()
        });
        let preview = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(crate::hover_scroll::HoverScroll::new(
                "todo-preview",
                preview_body,
            ));
        let body = match e.mode {
            ViewMode::Both => h_flex().gap_2().child(source).child(preview),
            ViewMode::Source => h_flex().child(source),
            ViewMode::Preview => h_flex().child(preview),
        };
        let mode = match e.mode {
            ViewMode::Both => "Source + preview",
            ViewMode::Source => "Source",
            ViewMode::Preview => "Preview",
        };
        v_flex()
            .key_context(EDITOR)
            .on_action(
                cx.listener(|this, _: &CloseEditor, window, cx| this.close_editor(window, cx)),
            )
            .on_action(cx.listener(|this, _: &Save, window, cx| {
                this.save_editor(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleView, _, cx| this.toggle_view(cx)))
            .on_action(cx.listener(|this, _: &FocusTitle, w, cx| this.focus_title(w, cx)))
            .w(gpui::relative(0.6))
            .h_full()
            .p_3()
            .gap_2()
            .border_l_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    // On a narrow page the buttons wrap; the title keeps its width.
                    .flex_wrap()
                    .child(div().flex_1().min_w(px(240.)).child(Input::new(&e.title)))
                    .child(
                        Button::new("todo-view-mode")
                            .label(mode)
                            .small()
                            .ghost()
                            .child(crate::keymap::key_hint("Ctrl+E"))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_view(cx))),
                    )
                    .child(
                        Button::new("todo-promote")
                            .label("Promote to row")
                            .small()
                            .ghost()
                            .child(crate::keymap::key_hint("P"))
                            .on_click(cx.listener(|this, _, _, cx| this.promote(cx))),
                    )
                    .child(
                        Button::new("todo-close")
                            .label("Close")
                            .small()
                            .ghost()
                            .tooltip("Saves and closes")
                            .child(crate::keymap::key_hint("Esc"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.close_editor(window, cx)),
                            ),
                    ),
            )
            .child(
                meta.track_focus(&self.chips_focus)
                    .key_context(CHIPS)
                    .on_action(cx.listener(|this, _: &ChipNext, _, cx| this.step_chip(1, cx)))
                    .on_action(cx.listener(|this, _: &ChipPrev, _, cx| this.step_chip(-1, cx)))
                    .on_action(cx.listener(|this, _: &ChipOpen, w, cx| this.open_chip(w, cx)))
                    .on_action(cx.listener(|this, _: &ChipRemove, _, cx| this.remove_chip(cx)))
                    .on_action(cx.listener(|this, _: &ChipLeave, w, cx| w.focus(&this.focus, cx))),
            )
            .child(body.flex_1().min_h_0())
    }
}

impl Render for TodoPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.refocus && self.prompt.is_none() && self.editor.is_none() {
            self.refocus = false;
            window.focus(&self.focus, cx);
        }
        // Built before the borrows below: gg, G, Ctrl+D and Ctrl+U on the list.
        let list_pane =
            crate::keymap::on_jumps(v_flex(), cx, |this, j, _, cx| this.step(j.delta(), cx));
        let list_pane = crate::reading_cursor::on_sections(list_pane, cx, Self::jump_group);
        let theme = cx.theme().clone();
        let prompt = self.render_prompt(window, cx);
        let keyed = self.focus.is_focused(window);
        let list = self.render_list(keyed, cx);
        let editor = self
            .editor
            .as_ref()
            .map(|e| self.render_editor(e, self.chips_focus.is_focused(window), cx));

        let overdue = logic::badge_count(
            &self
                .todos
                .iter()
                .map(|t| t.todo.clone())
                .collect::<Vec<_>>(),
            Utc::now(),
            local_tz(),
        );
        let mut footer = h_flex()
            .px_3()
            .py_1()
            .gap_3()
            .text_xs()
            .border_t_1()
            .border_color(theme.border);
        if let Some(e) = &self.error {
            footer = footer.child(div().text_color(theme.danger).child(e.clone()));
        } else if let Some(s) = self.status.as_ref().filter(|s| !s.is_empty()) {
            footer = footer.child(div().text_color(theme.muted_foreground).child(s.clone()));
        }
        footer = footer.child(div().flex_1()).child(
            div().min_w_0().text_color(theme.muted_foreground).child(
                "n new · e edit · x done · d due · r remind · s snooze · l link · p promote · Del delete · / filter",
            ),
        );

        let header = h_flex()
            .px_3()
            .py_2()
            .gap_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("{overdue} due today or overdue")),
            )
            .when(!self.filter.is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.link)
                        .child(format!("Filter: {}", self.filter)),
                )
            })
            .child(div().flex_1())
            .child(
                Button::new("todo-new")
                    .label("New todo")
                    .small()
                    .child(crate::keymap::key_hint("N"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_prompt(PromptKind::New, window, cx)
                    })),
            );

        let list_pane = list_pane
            .id("todo-list-pane")
            .flex_1()
            .min_w_0()
            .h_full()
            .key_context(LIST)
            .track_focus(&self.focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)),
            )
            .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &AddTodo, window, cx| {
                this.open_prompt(PromptKind::New, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Edit, window, cx| {
                if let Some(id) = this.sel.clone() {
                    this.open_todo(id, window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleDone, _, cx| this.toggle_done(None, cx)))
            .on_action(cx.listener(|this, _: &SetDue, window, cx| {
                if let Some(id) = this.sel.clone() {
                    this.open_prompt(PromptKind::Due(id), window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &AddReminder, window, cx| {
                if let Some(id) = this.sel.clone() {
                    this.open_prompt(PromptKind::Reminder(id), window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &AddLink, window, cx| {
                if let Some(id) = this.sel.clone() {
                    this.open_prompt(PromptKind::Link(id), window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &CopyTitle, _, cx| {
                if let Some(t) = this.selected() {
                    let title = t.todo.title.clone();
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(title));
                }
            }))
            .on_action(cx.listener(|this, _: &OpenLink, window, cx| {
                if let Some(link) = this.selected().and_then(|t| t.todo.links.first().cloned()) {
                    this.open_link(link, window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &Snooze, w, cx| this.snooze(w, cx)))
            .on_action(cx.listener(|this, _: &Delete, _, cx| this.delete(cx)))
            .on_action(cx.listener(|this, _: &Undo, _, cx| this.undo_delete(cx)))
            .on_action(cx.listener(|this, _: &Filter, window, cx| {
                this.open_prompt(PromptKind::Filter, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ClearFilter, _, cx| {
                this.filter.clear();
                this.normalize_sel();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Promote, _, cx| this.promote(cx)))
            .on_action(cx.listener(|this, _: &Chips, w, cx| this.focus_chips(w, cx)))
            .on_action(cx.listener(|this, _: &PickLink, w, cx| this.pick_link(w, cx)))
            .on_action(cx.listener(|this, _: &MoveUp, _, cx| this.reorder(true, cx)))
            .on_action(cx.listener(|this, _: &MoveDown, _, cx| this.reorder(false, cx)))
            .on_action(cx.listener(|this, _: &ToggleDoneSection, _, cx| {
                this.done_open = !this.done_open;
                this.normalize_sel();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &CloseEditor, window, cx| {
                if this.editor.is_some() {
                    this.close_editor(window, cx)
                } else if !this.filter.is_empty() {
                    this.filter.clear();
                    this.normalize_sel();
                    cx.notify();
                }
            }))
            .relative()
            .child(list)
            .child(crate::theme::focus_ring(keyed, cx));

        v_flex()
            .size_full()
            .child(header)
            .children(prompt)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(list_pane)
                    .children(editor),
            )
            .child(footer)
    }
}

#[cfg(test)]
mod save_tests {
    use std::sync::Mutex;

    use gpui::{Entity, TestAppContext, VisualTestContext};
    use pabrica_core::EngineError;

    use super::*;

    type Held = Arc<Mutex<Vec<flume::Sender<Result<Reply, EngineError>>>>>;

    /// The page on one todo, and its saves, which wait until a test answers them.
    fn page(app: &mut TestAppContext) -> (Entity<TodoPage>, Held, &mut VisualTestContext) {
        app.update(gpui_component::init);
        let (engine, inbox) = EngineHandle::channel();
        let held = Held::default();
        let saves = held.clone();
        std::thread::spawn(move || {
            while let Ok(r) = inbox.requests.recv() {
                match r.command {
                    Command::TodoUpdate { .. } => saves.lock().unwrap().push(r.reply),
                    _ => drop(r.reply.send(Ok(Reply::Ok))),
                }
            }
        });
        let mut page = None;
        let (_, cx) = app.add_window_view(|window, cx| {
            let p = cx.new(|cx| TodoPage::new(engine, window, cx));
            page = Some(p.clone());
            gpui_component::Root::new(p, window, cx)
        });
        let page = page.unwrap();
        cx.run_until_parked();
        page.update_in(cx, |p, window, cx| {
            let todo: TodoView = serde_json::from_value(serde_json::json!({
                "todo": { "id": "todo_1", "title": "Call", "body_md": "old", "order": 0, "created_at": "2026-12-23T00:00:00Z", "updated_at": "2026-12-23T00:00:00Z" },
                "reminders": []
            }))
            .unwrap();
            let id = todo.todo.id.clone();
            p.todos = vec![todo];
            p.open_todo(id, window, cx);
            type_body(p, "new text", window, cx);
        });
        (page, held, cx)
    }

    fn type_body(p: &mut TodoPage, text: &str, window: &mut Window, cx: &mut Context<TodoPage>) {
        let e = p.editor.as_mut().unwrap();
        let text = text.to_owned();
        e.body.update(cx, |b, cx| b.set_value(text, window, cx));
        e.dirty = true;
    }

    fn unsaved(cx: &mut VisualTestContext) -> bool {
        cx.run_until_parked();
        cx.update(|_, cx| !crate::unsaved::names(cx).is_empty())
    }

    fn answer(held: &Held, with: Result<Reply, EngineError>, cx: &mut VisualTestContext) {
        let reply = (0..500).find_map(|_| {
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
            held.lock().unwrap().pop()
        });
        reply.expect("a save was sent").send(with).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        cx.run_until_parked();
    }

    #[test]
    fn a_todo_counts_as_unsaved_until_the_engine_has_it() {
        let mut app = TestAppContext::single();
        let (page, held, cx) = page(&mut app);
        assert!(unsaved(cx));
        page.update_in(cx, |p, window, cx| p.save_editor(window, cx));
        assert!(unsaved(cx), "sent, but not saved yet");
        answer(
            &held,
            Err(EngineError::new(
                pabrica_core::ErrorCode::Internal,
                "disk full",
            )),
            cx,
        );
        assert!(unsaved(cx), "it failed");
        assert!(page.read_with(cx, |p, _| p.editor.as_ref().unwrap().dirty));
        page.update_in(cx, |p, window, cx| p.save_editor(window, cx));
        answer(&held, Ok(Reply::Ok), cx);
        assert!(!unsaved(cx));
    }

    #[test]
    fn opening_a_todo_again_shows_what_i_typed() {
        let mut app = TestAppContext::single();
        let (page, held, cx) = page(&mut app);
        let id = page.read_with(cx, |p, _| p.todos[0].todo.id.clone());
        let body = |cx: &mut VisualTestContext| {
            page.read_with(cx, |p, cx| p.editor.as_ref().unwrap().body.read(cx).value())
        };
        // Already open: nothing is saved or replaced.
        page.update_in(cx, |p, window, cx| p.open_todo(id.clone(), window, cx));
        assert_eq!(body(cx).as_ref(), "new text");
        assert!(page.read_with(cx, |p, _| p.editor.as_ref().unwrap().dirty));
        // Closed and opened before the engine has answered, then before the list is read again.
        page.update_in(cx, |p, window, cx| {
            p.close_editor(window, cx);
            p.open_todo(id.clone(), window, cx);
        });
        assert_eq!(body(cx).as_ref(), "new text");
        answer(&held, Ok(Reply::Ok), cx);
        page.update_in(cx, |p, window, cx| {
            p.close_editor(window, cx);
            p.open_todo(id, window, cx);
        });
        assert_eq!(body(cx).as_ref(), "new text");
        assert!(!unsaved(cx));
    }

    #[test]
    fn opening_the_open_todo_again_selects_it_and_shows_a_newer_text() {
        let mut app = TestAppContext::single();
        let (page, held, cx) = page(&mut app);
        let id = page.read_with(cx, |p, _| p.todos[0].todo.id.clone());
        page.update_in(cx, |p, window, cx| {
            p.sel = Some("todo_2".into());
            p.open_todo(id.clone(), window, cx);
            assert_eq!(p.sel, Some(id.clone()));
            p.save_editor(window, cx);
        });
        answer(&held, Ok(Reply::Ok), cx);
        // Nothing new: the box is kept, with its undo and cursor.
        page.update_in(cx, |p, window, cx| {
            let body = p.editor.as_ref().unwrap().body.entity_id();
            p.open_todo(id.clone(), window, cx);
            assert_eq!(p.editor.as_ref().unwrap().body.entity_id(), body);
        });
        // `todo.update` from elsewhere, with nothing unsaved here.
        let body = page.update_in(cx, |p, window, cx| {
            p.todos[0].todo.body_md = "newer".into();
            p.open_todo(id, window, cx);
            p.editor.as_ref().unwrap().body.read(cx).value()
        });
        assert_eq!(body.as_ref(), "newer");
    }

    #[test]
    fn unsaved_text_comes_back_from_the_recovery_file() {
        let mut app = TestAppContext::single();
        let (page, _held, cx) = page(&mut app);
        let id = page.read_with(cx, |p, _| p.todos[0].todo.id.clone());
        let lost = page.read_with(cx, |p, cx| p.lost(cx));
        assert_eq!(lost.len(), 1);
        page.update_in(cx, |p, window, cx| {
            p.editor = None;
            let mut gone = lost[0].clone();
            gone.name = "todo_9".into();
            assert!(!p.take_back(gone, window, cx));
            assert!(p.take_back(lost[0].clone(), window, cx));
            assert!(
                !p.take_back(lost[0].clone(), window, cx),
                "it has text already"
            );
            assert_eq!(p.lost(cx), lost);
            p.open_todo(id, window, cx);
        });
        let body = page.read_with(cx, |p, cx| p.editor.as_ref().unwrap().body.read(cx).value());
        assert_eq!(body.as_ref(), "new text");
        assert!(unsaved(cx));
    }

    #[test]
    fn a_todo_changed_elsewhere_asks_which_text_to_keep() {
        let asks = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.has_active_dialog(cx))
        };
        for mine in [true, false] {
            let mut app = TestAppContext::single();
            let (page, held, cx) = page(&mut app);
            let id = page.read_with(cx, |p, _| p.todos[0].todo.id.clone());
            page.update_in(cx, |p, window, cx| {
                p.todos[0].todo.body_md = "theirs".into();
                p.close_editor(window, cx);
            });
            assert!(asks(cx) && unsaved(cx));
            assert!(held.lock().unwrap().is_empty(), "nothing was sent");
            // Cancelled: my text is still there, and saving it asks again.
            cx.update(|window, cx| window.close_all_dialogs(cx));
            let body = |cx: &mut VisualTestContext| {
                page.read_with(cx, |p, cx| p.editor.as_ref().unwrap().body.read(cx).value())
            };
            page.update_in(cx, |p, window, cx| p.open_todo(id.clone(), window, cx));
            assert_eq!(body(cx).as_ref(), "new text");
            page.update_in(cx, |p, window, cx| p.save_editor(window, cx));
            assert!(asks(cx));
            page.update_in(cx, |p, window, cx| match mine {
                true => p.keep_mine(&id, cx),
                false => p.keep_theirs(id.clone(), window, cx),
            });
            if mine {
                answer(&held, Ok(Reply::Ok), cx);
            }
            let want = if mine { "new text" } else { "theirs" };
            assert_eq!(body(cx).as_ref(), want);
            assert!(!unsaved(cx) && held.lock().unwrap().is_empty());
            // My next edit starts from that text, so it asks nothing.
            cx.update(|window, cx| window.close_all_dialogs(cx));
            page.update_in(cx, |p, window, cx| {
                type_body(p, "more", window, cx);
                p.save_editor(window, cx);
            });
            assert!(!asks(cx));
            answer(&held, Ok(Reply::Ok), cx);
            assert!(!unsaved(cx));
        }
    }

    /// Cancelling must not make the text look saved.
    #[test]
    fn cancelling_the_question_keeps_the_open_todo_unsaved() {
        let mut app = TestAppContext::single();
        let (page, held, cx) = page(&mut app);
        let id = page.read_with(cx, |p, _| p.todos[0].todo.id.clone());
        let asks = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.has_active_dialog(cx))
        };
        let cancel = |cx: &mut VisualTestContext| cx.update(|w, cx| w.close_all_dialogs(cx));
        page.update(cx, |p, _| p.todos[0].todo.body_md = "theirs".into());
        for _ in 0..2 {
            page.update_in(cx, |p, window, cx| p.save_editor(window, cx));
            assert!(asks(cx) && unsaved(cx));
            cancel(cx);
        }
        // Opened again and closed: it asks too.
        page.update_in(cx, |p, window, cx| {
            p.open_todo(id.clone(), window, cx);
            p.close_editor(window, cx);
        });
        assert!(asks(cx) && unsaved(cx));
        cancel(cx);
        page.update_in(cx, |p, window, cx| {
            p.open_todo(id.clone(), window, cx);
            p.save_editor(window, cx);
            p.keep_mine(&id, cx);
        });
        cancel(cx);
        answer(&held, Ok(Reply::Ok), cx);
        assert!(!unsaved(cx) && held.lock().unwrap().is_empty());
    }

    #[test]
    fn save_all_asks_once_about_a_todo_changed_elsewhere() {
        let mut app = TestAppContext::single();
        let (page, held, cx) = page(&mut app);
        page.update(cx, |p, _| p.todos[0].todo.body_md = "theirs".into());
        cx.update(|w, cx| crate::unsaved::save_all(std::rc::Rc::new(|_: &mut App| {}), w, cx));
        cx.run_until_parked();
        assert!(cx.update(|w, cx| w.has_active_dialog(cx)));
        cx.update(|w, cx| w.close_dialog(cx));
        cx.run_until_parked();
        assert!(!cx.update(|w, cx| w.has_active_dialog(cx)), "one question");
        assert!(unsaved(cx) && held.lock().unwrap().is_empty());
    }

    #[test]
    fn restored_text_that_the_open_todo_already_shows_is_unsaved() {
        let mut app = TestAppContext::single();
        let (page, held, cx) = page(&mut app);
        let lost = page.read_with(cx, |p, cx| p.lost(cx))[0].clone();
        page.update_in(cx, |p, window, cx| p.save_editor(window, cx));
        answer(&held, Ok(Reply::Ok), cx);
        page.update_in(cx, |p, window, cx| {
            p.todos[0].todo.body_md = "theirs".into();
            assert!(p.take_back(lost, window, cx));
            let id = p.todos[0].todo.id.clone();
            p.open_todo(id, window, cx);
            assert!(p.editor.as_ref().unwrap().dirty);
            p.close_editor(window, cx);
        });
        cx.run_until_parked();
        assert!(cx.update(|w, cx| w.has_active_dialog(cx)) && unsaved(cx));
    }

    #[test]
    fn a_save_that_fails_after_the_editor_closed_keeps_the_text() {
        let mut app = TestAppContext::single();
        let (page, held, cx) = page(&mut app);
        page.update_in(cx, |p, window, cx| p.close_editor(window, cx));
        answer(
            &held,
            Err(EngineError::new(
                pabrica_core::ErrorCode::Internal,
                "disk full",
            )),
            cx,
        );
        assert!(unsaved(cx));
        page.update_in(cx, |p, window, cx| {
            let id = p.todos[0].todo.id.clone();
            p.open_todo(id, window, cx);
            let e = p.editor.as_ref().unwrap();
            assert_eq!(e.body.read(cx).value().as_ref(), "new text");
            assert!(e.dirty);
            p.save_editor(window, cx);
        });
        answer(&held, Ok(Reply::Ok), cx);
        assert!(!unsaved(cx));
    }
}
