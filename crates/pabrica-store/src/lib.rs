//! pabrica-store: SQLite, migrations, FTS5 search and the HTTP cache.
//!
//! Owned by stream S1. See `docs/specs/store-and-search.md`.

mod actions;
mod api;
mod board;
mod http_cache;
mod migrations;
mod personal;
mod remote;
mod search;
mod sqlite;
mod task_status;
mod usage;

pub use api::{StoreApi, StoreError};
pub use board::{BoardData, agent_target};
pub use http_cache::{CacheEntry, HttpCache, IMAGE_CACHE_BYTES, IMAGE_KEY_PREFIX};
pub use migrations::SCHEMA_VERSION;
pub use sqlite::{PruneReport, Retention, Store};
