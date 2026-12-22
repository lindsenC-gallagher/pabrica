//! pabrica-integrations: GitHub, Azure DevOps and GitLab providers.
//!
//! `provider.rs`, `http.rs`, `diff.rs`, `poller.rs` and `github/` belong to stream S3, `ado/`
//! to S4, `gitlab/` to S5. See `docs/specs/integrations-*.md`.

pub mod ado;
pub mod devops;
pub mod diff;
pub mod github;
pub mod gitlab;
mod http;
pub mod pagerduty;
pub mod poller;
pub mod prometheus;
mod provider;
pub mod web;

pub use http::*;
pub use provider::*;
