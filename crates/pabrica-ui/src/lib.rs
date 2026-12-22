//! pabrica-ui: every GPUI view. See `docs/specs/board.md` and friends.
//!
//! Ownership: S10 app, shell, sidebar, keymap, theme, palette, toast; S11 board and detail;
//! S7 terminal; S12 todo, history, markdown; S13 settings and chat.

mod app;
mod assets;
mod board;
mod chat;
mod copy;
mod detail;
mod devops;
mod history;
mod hover_scroll;
pub mod inbox;
mod key_sheet;
mod keymap;
mod leader;
mod lightbox;
mod logs;
mod limits;
mod link_picker;
mod markdown;
mod palette;
mod panel;
mod prs;
mod reading_cursor;
mod rest;
mod restore;
mod settings;
mod shell;
mod sidebar;
mod snooze_picker;
mod telemetry;
mod terminal;
mod theme;
mod timesheet;
mod toast;
mod voice;
mod todo;
mod undo;
mod webview;
mod zoom;

pub use app::{run, set_commit, set_version};
pub use board::BoardView;
pub use shell::Workspace;
