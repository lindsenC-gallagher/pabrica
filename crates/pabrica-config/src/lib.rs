//! pabrica-config: YAML config, theme files, folders and the OS keystore.
//!
//! Owned by stream S2. See `docs/specs/config-and-secrets.md` and `docs/specs/theming.md`.

mod config;
mod paths;
mod profile;
mod secrets;
mod store;
mod theme;
mod watch;

pub use config::*;
pub use paths::*;
pub use profile::*;
pub use secrets::*;
pub use store::*;
pub use theme::*;
