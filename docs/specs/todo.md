# Todo page

## What it does

The Todo page is your personal list. A todo has a title, a markdown body that can hold images and mermaid diagrams, an optional due date, reminders, and links to anything else in pabrica. It is separate from the board: todos are quick notes to yourself, and rows are work with tasks (decision D17).

## Behaviour the user sees

**The list**

- **Sections**: Overdue, Today, Upcoming, No date, Done (collapsed).
- **Each line** shows a checkbox, the title, the due date, a bell when a reminder is set, and chips for its links.
- **Quick add** (`n`): type a title and press `Enter`. Natural dates in the title set the due date: "Send KPIs fri 3pm" is due Friday at 15:00. The parsed date shows as a chip you can remove.
- **Keys**: `x` done, `e` edit, `d` set due date, `r` add reminder, `s` snooze, `l` add link, `Delete` remove (with undo), `/` filter.
- **The sidebar shows a count** of overdue and due-today todos next to "Todo".

**The editor**

- **Split view**: markdown source on the left, rendered preview on the right. `Ctrl+E` toggles source only, preview only, or both.
- **Markdown**: headings, lists, task lists, tables, code blocks and links, rendered by gpui-component's markdown view.
- **Images**: paste from the clipboard or drop a file. The image is copied to `<data>/attachments/<todo-id>/` and inserted as `![](attachment://<file>)`.
- **Mermaid**: a fenced `mermaid` block renders as a diagram in the preview. If rendering fails, the code block shows with the error and an "Open rendered in browser" button (decision D23).
- **Diagrams and images open in a lightbox** on click: drag to pan, wheel to zoom, `Esc` to close.

**Links**

- A todo can link to a row, a task, a PR, a work item, another todo or a URL.
- **Add a link** with `l`, which opens the search palette in pick mode, or by pasting a PR or work item URL.
- **Links work both ways**: a row's Overview tab lists the todos that link to it.
- **"Promote to row"** turns a todo into a personal row and links the two.

**Reminders**

- A todo can have several reminders. Each is a date and time, or an offset before the due date ("1 hour before").
- **When a reminder fires** you get an OS notification and an in-app one. Its actions are Open, Done and Snooze (10 minutes, 1 hour, tomorrow 9:00).
- **Reminders missed while the app was closed** fire once at the next start, marked "missed".
- **An overdue todo** is highlighted and counted in the sidebar until done or rescheduled.

## Key types

```rust
// core
pub struct Todo {
    pub id: TodoId,
    pub title: String,
    pub body_md: String,
    pub due_at: Option<Timestamp>,
    pub done_at: Option<Timestamp>,
    pub links: Vec<EntityRef>,
    pub order: i64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

pub struct Reminder {
    pub id: ReminderId,
    pub todo_id: TodoId,
    pub when: ReminderWhen,
    pub fired_at: Option<Timestamp>,
    pub snoozed_until: Option<Timestamp>,
}
pub enum ReminderWhen { At(Timestamp), BeforeDue { minutes: u32 } }

/// Reminders that should fire now. Pure, so it is easy to test with a fake clock.
pub fn due_reminders(todos: &[Todo], reminders: &[Reminder], now: Timestamp) -> Vec<ReminderId>;

/// Pulls a date out of quick-add text. Returns the cleaned title and the date.
pub fn parse_quick_add(text: &str, now: Timestamp, tz: Tz) -> (String, Option<Timestamp>);

// protocol
pub enum Command {
    TodoList { filter: TodoFilter }, TodoCreate(NewTodo), TodoUpdate { id: TodoId, patch: TodoPatch },
    TodoDone { id: TodoId, done: bool }, TodoDelete { id: TodoId },
    TodoPromote { id: TodoId },
    ReminderSet { todo: TodoId, when: ReminderWhen }, ReminderSnooze { id: ReminderId, until: Timestamp },
    ReminderDelete { id: ReminderId },
    AttachmentAdd { todo: TodoId, name: String, bytes: Vec<u8> },
    // ...
}
```

```rust
// pabrica-ui/src/markdown.rs
pub trait MermaidRenderer: Send + Sync {
    fn render_svg(&self, source: &str, theme: &Theme) -> Result<String, MermaidError>;
}
pub struct MarkdownPane { /* wraps gpui-component markdown; resolves attachment:// and mermaid blocks */ }
```

The engine checks `due_reminders` on a 30 second timer and after any todo change. A fired reminder becomes a `Notification` (see `notifications.md`). Todo titles and bodies are in the search index.

`MarkdownPane` is shared: the board's detail pane, PR pane and chat use it too.

## Acceptance criteria

1. Create, edit, complete, reorder and delete work from the keyboard, and delete can be undone.
2. `parse_quick_add` handles: "today", "tomorrow", weekday names, "fri 3pm", "in 2 days", an ISO date, and text with no date.
3. A pasted image is stored under the attachments folder and shows in the preview after a restart.
4. A valid mermaid flowchart renders; an invalid one shows the fallback without crashing.
5. `due_reminders` is tested for: exact time, before-due offset, snooze, already fired, and missed while closed.
6. A link to a row shows on the todo and on the row.
7. `pabrica api todo.create` with a due date and reminder produces the same result as the UI.
8. Deleting a todo deletes its reminders and attachments.

## Status

UI side built by S12 (`pabrica-ui/src/todo/`, `markdown.rs`). Wired into the shell (UI integration): `Route::Entity(Todo)` opens the todo in the editor, the page takes focus when shown, the sidebar badge uses `logic::badge_count`, and the shell top bar holds the page title.

**Done**

- **List**: Overdue, Today, Upcoming, No date and Done (collapsed) sections, filter, due-soon colouring (within 2 hours), reminder count, link chips that open their target.
- **Keys**: `n` quick add with a removable parsed-date chip, `e`/`Enter` edit, `x` done, `d` due, `r` reminder, `s` snooze (asks how long, see notifications spec), `l` link, `o` open first link, `p` promote, `Delete` with `u`/`Ctrl+Z` undo, `Alt+↑↓` reorder, `/` filter, `Shift+D` show Done.
- **Editor**: title, markdown source and preview, `Ctrl+E` view mode, `Ctrl+S` and `Esc` save. Reminders and links show as removable chips. Pasting or dropping an image calls `attachment.add` and inserts the link.
- **Markdown pane** (`MarkdownPane`): gpui-component markdown, `attachment://` images, mermaid blocks behind `MermaidRenderer`.
- **Opening a todo records a history visit.**
- **Unit tests**: grouping, filtering, navigation, badge count, labels, reminder and link parsing, reorder, markdown splitting.

**Left**

- **Mermaid drawn in app**: done. `markdown::InApp` calls `mermaid-rs-renderer` 0.3.1 (dark or modern theme) inside `catch_unwind`. A diagram it rejects shows as code with "Open rendered in browser".
- **Lightbox (done 2026-12-17)**: a click on a drawn diagram opens `lightbox::Lightbox` in a dialog that fills the window. It starts fitted and centred. The mouse wheel or a pinch zooms at the pointer, drag pans, and buttons zoom out, in and fit. Esc, the close button or a click on the backdrop closes it. Debug builds can open one with `PABRICA_UI_DEMO=lightbox:<mermaid>`. Keys (2026-12-21): `+` or `=` zooms in, `-` out, `0` or `f` fits; the lightbox takes focus when it opens.
- **`l` uses a text prompt**, not the palette's pick mode. ADO work item URLs become plain URL links.
- **Engine side**: `attachment.add`, and deleting attachments with the todo (S8).
- **Dates in the editor, undo promote (2026-12-18):** the editor's "+ Due date" (or "Due …") and "+ Reminder" chips open the due and reminder prompts, since `d` and `r` type into its boxes. A reminder takes a time ("fri 9am", "2027-01-05 9am") or an offset ("1h before"). `u` (`Space m u`, "Todo: Undo") now also undoes the last promote: it closes the new row and drops the todo's link to it. A promoted row starts with no tasks. Once it has one, `u` leaves the row and the link alone and says so (2026-12-23).
- **Order by drag or key (2026-12-24):** drag a todo onto another in its section, and a line shows where it lands. `Alt+J`/`Alt+K` (and `Alt+↓`/`Alt+↑`) move it one place, as for a pin. A due date comes first in the order, so between two dates nothing moves and the status bar says why. `logic::place`. Tests: `a_todo_is_moved_by_mouse_and_by_key_among_those_with_no_date`, `a_todo_is_placed_among_those_with_its_due_date`.
- **List jumps (2026-12-21):** on the Todo list `g g` and `G` go to the first and last todo, `Ctrl+D`/`Ctrl+U` ten down or up (`keymap::Jump`). Test: `todo_and_the_palette_jump_with_gg_g_and_half_pages`.
- **Groups by key (2026-12-21, K8):** `}` moves the cursor to the first todo of the next group (Overdue, Today, and so on), `{` back to the start of this group, then the one before.
- **Editor by key (2026-12-21):** `c` on the list (or `Space m c`) opens the editor and puts the keys on its chips (context `TodoChips`): `h`/`l` move across due, + Reminder, each reminder and each link; `Enter` does what a click does (opens a link, any of them, or the due and reminder prompts); `x` or Delete removes a reminder or a link; `Esc` goes back to the list. `Ctrl+Shift+T` in the editor moves between the body and the title, and `Enter` in the title goes on to the body. Before, the title, the second link onwards and every × were click-only. Test: `todo_chips_and_title_are_reached_by_key`.
- **Links and diagrams by key (2026-12-21):** `g x` on the list (or `Space m g`) lists the selected todo's links and its mermaid diagrams; `Enter` or a number opens one, and a diagram opens in the lightbox, where `h` `j` `k` `l` pan, `+` `-` zoom, `0` fits and `Esc` closes. Tests: `g_x_on_a_todo_opens_its_diagram_in_the_lightbox_which_esc_closes`, `keys_pan_and_zoom`.
- **Undo toast (2026-12-22):** deleting a todo, a reminder or a link shows the undo toast (notifications spec). Undo puts the todo back under the same id, with its reminders and attachments (`trash.restore`), where it used to make a new todo. `u` and `Ctrl+Z` on the list run the newest undo toast, else undo the last promote.
- **Link chips (2026-12-23):** a link to a row or task shows its short ref (`R11`, `T42`), looked up once with `row.get` or `task.get`. Until it is known, or when the row is gone, the chip says `row` or `task`, never a raw id. Test: `a_todo_link_to_a_row_shows_its_short_ref`.
- **`u` undoes Done too (2026-12-24):** marking a todo done, or reopening it, shows the undo toast, so `u` and `Ctrl+Z` put it back.
- **The cursor follows the change (2026-12-24):** a new todo is selected once the list has it, and `u` selects the todo it brought back and says "Undone".
