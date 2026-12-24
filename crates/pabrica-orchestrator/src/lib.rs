//! pabrica-orchestrator: the engine loop, scheduler, workspaces and event-to-task wiring.
//!
//! Owned by stream S8. See `docs/specs/orchestrator.md`, `notifications.md` and `history.md`.

mod action_sink;
mod actions;
mod app;
mod autostart;
pub mod backup;
mod canary;
mod chat;
mod clock;
mod clones;
mod connect;
pub mod demo;
mod devops;
mod engine;
mod events;
mod idle_stop;
pub mod lsp;
mod notifications;
mod notifier;
mod outside;
mod pagerduty;
mod persist;
mod pipeline;
mod providers;
mod raise;
mod removal;
mod rest;
mod scheduler;
mod shell;
mod short_refs;
pub mod sim;
mod sqlite;
mod state;
mod temp;
mod terminal;
mod tfs_routes;
mod timesheet;
mod usage;
mod verify;
mod workspace;
mod yolo;

pub use app::{App, start as start_app, start_from_system};
pub use autostart::*;
pub use clock::*;
pub use connect::{Connector, HttpConnector};
pub use engine::*;
pub use idle_stop::{Containers, DevContainers};
pub use notifier::*;
pub use persist::*;
pub use providers::{Account, ProviderFactory, StoreProviders, accounts};
pub use scheduler::*;
pub use sqlite::*;
pub use terminal::{OsPtys, Ptys};
pub use workspace::*;

#[cfg(test)]
mod tests;
