//! pabrica-http: the request files behind the REST API page. Collections are `.http` files
//! (the format VS Code REST Client and JetBrains HTTP Client read) and environments are
//! `http-client.env.json`, so both work in other tools. Secrets are keystore references, never
//! values. No I/O and no sending here; see `docs/specs/rest.md`.

mod dynamic;
mod env;
mod parse;
mod resolve;
mod scan;

pub use dynamic::*;
pub use env::*;
pub use parse::*;
pub use resolve::*;
pub use scan::*;
