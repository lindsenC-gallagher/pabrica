//! The embedded terminal view (alacritty_terminal). Owned by stream S7. See `docs/specs/terminal.md`.

mod grid;
mod keys;
mod view;

pub(crate) use view::TERMINAL_FONTS;
#[cfg(test)]
pub(crate) use view::for_app;
pub use view::{TerminalEvent, TerminalView};
