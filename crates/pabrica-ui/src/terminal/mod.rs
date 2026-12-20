//! The embedded terminal view (alacritty_terminal). Owned by stream S7. See `docs/specs/terminal.md`.

mod grid;
mod keys;
mod view;

pub(crate) use view::TERMINAL_FONTS;
pub use view::{TerminalEvent, TerminalView};
