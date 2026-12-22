//! pabrica-core: domain types, pure rules and the engine protocol. No IO lives here.
//!
//! See `docs/specs/data-model.md`. Only stream S0 edits this crate.

pub mod actions;
pub mod agent_procs;
pub mod base64;
pub mod board;
pub mod demo;
pub mod devops;
pub mod ghplus;
pub mod history;
pub mod ids;
pub mod incident;
pub mod integration;
pub mod limits;
pub mod model;
pub mod notify;
pub mod proposal;
pub mod protocol;
pub mod refs;
pub mod rest;
pub mod rules;
pub mod screen;
pub mod search;
pub mod short_ref;
pub mod theme;
pub mod todo;
pub mod usage;
pub mod verify;

#[cfg(any(test, feature = "fixtures"))]
pub mod fixtures;

pub use actions::*;
pub use agent_procs::*;
pub use board::*;
pub use demo::*;
pub use devops::*;
pub use history::*;
pub use ids::*;
pub use incident::*;
pub use integration::*;
pub use limits::*;
pub use model::*;
pub use notify::*;
pub use proposal::*;
pub use protocol::*;
pub use refs::*;
pub use rest::*;
pub use rules::*;
pub use screen::*;
pub use search::*;
pub use short_ref::*;
pub use theme::*;
pub use todo::*;
pub use usage::*;
pub use verify::*;
