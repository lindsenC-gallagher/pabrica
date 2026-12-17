//! pabrica-ui: every GPUI view. See `docs/specs/board.md` and friends.
//!
//! Ownership: S10 app, shell, sidebar, keymap, theme, palette, toast; S11 board and detail;
//! S7 terminal; S12 todo, history, markdown; S13 settings and chat.

mod app;
mod assets;
mod board;
mod chat;
mod detail;
mod history;
mod keymap;
mod lightbox;
mod markdown;
mod palette;
mod panel;
mod settings;
mod shell;
mod sidebar;
mod terminal;
mod theme;
mod toast;
mod todo;
mod webview;
mod zoom;

pub use app::run;
pub use board::BoardView;
pub use shell::Workspace;
