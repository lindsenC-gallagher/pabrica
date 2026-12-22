//! pabrica-agents: the Claude Code session driver, context and model policy, and the PTY.
//!
//! `pty.rs` belongs to stream S7; every other file to S6. See `docs/specs/agents-claude.md`
//! and `docs/specs/terminal.md`.

/// Process groups now live in their own crate, so the UI need not depend on this one (review A2).
pub use pabrica_contain as contain;
mod context;
pub mod devcontainer;
mod driver;
mod model;
mod prompt;
mod pty;
mod session;
mod skills;
pub mod stream;
mod verify;

pub use context::*;
pub use driver::*;
pub use model::*;
pub use prompt::*;
pub use pty::*;
pub use session::*;
pub use skills::*;
pub use verify::*;
