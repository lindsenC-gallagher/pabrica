//! pabrica-ui: every GPUI view. See `docs/specs/board.md` and friends.
//!
//! Ownership: S10 app, shell, sidebar, keymap, theme, palette, toast; S11 board and detail;
//! S7 terminal; S12 todo, history, markdown; S13 settings and chat.

mod app;
mod ask;
mod assets;
mod board;
mod chat;
mod copy;
#[cfg(test)]
mod cursor_walk;
mod detail;
mod devops;
mod form_frame;
mod history;
mod hover_scroll;
mod kept;
mod item_menu;
mod key_sheet;
mod keymap;
mod leader;
mod lightbox;
mod limits;
mod link_picker;
mod logs;
mod markdown;
mod middle_click;
mod palette;
mod panel;
mod prs;
mod reading_cursor;
mod recovery;
mod rest;
mod restore;
mod running;
mod settings;
mod shell;
mod sidebar;
mod snooze_picker;
mod stray;
mod tab_scroll;
mod tab_strip;
mod telemetry;
mod terminal;
mod theme;
mod timesheet;
mod toast;
mod todo;
mod undo;
mod unsaved;
mod voice;
mod webview;
mod zoom;

/// A stored (UTC) time on this PC's clock. Every time on screen goes through a local zone.
pub(crate) fn local_time(t: pabrica_core::Timestamp, format: &str) -> String {
    t.with_timezone(&chrono::Local).format(format).to_string()
}

pub use app::{run, set_commit, set_version};
pub use board::BoardView;
pub use shell::Workspace;
pub use timesheet::import_timesheet_rules;
