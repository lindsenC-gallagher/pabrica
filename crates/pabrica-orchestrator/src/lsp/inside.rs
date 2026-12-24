//! A server inside the row's dev container: when it runs there, and the paths mapped both ways.

use std::path::{Path, PathBuf};

use lsp_server::Message;
use pabrica_agents::devcontainer::Container;
use serde_json::Value;

use super::client::{file_uri, under, uri_path};
use super::servers::{Program, Server, TYPESCRIPT};
use crate::Containers;

/// A server found in a running dev container.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Inside {
    pub id: String,
    pub user: String,
    /// The row's folder in the container.
    pub workdir: String,
    /// The server's path in the container.
    pub path: String,
    /// Its name, as in [`Program::name`].
    pub name: &'static str,
}

impl Inside {
    pub fn container(&self) -> Container {
        Container {
            id: self.id.clone(),
            user: self.user.clone(),
            workdir: self.workdir.clone(),
        }
    }

    pub fn program(&self, server: &'static Server) -> Option<&'static Program> {
        server.programs.iter().find(|p| p.name == self.name)
    }
}

/// Where a row's server runs, and what the Files tab says about it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub inside: Option<Inside>,
    pub note: Option<String>,
}

const NOT_THERE: &str = "The packages of this repo are only in its dev container, and there is no TypeScript language server in it, so types from packages are missing. Add one to the repo with: npm i -D @typescript/native-preview (or typescript-language-server).";

/// Inside only when the container runs, has the packages and a server, and this PC cannot see
/// the packages. It never starts the container.
pub async fn place(containers: &dyn Containers, server: &'static Server, root: &Path) -> Place {
    if server.id != TYPESCRIPT.id || !root.join("package.json").is_file() || sees_packages(root) {
        return Place::default();
    }
    let c = match containers.running(root).await {
        Ok(Some(c)) => c,
        Ok(None) => return Place::default(),
        Err(e) => {
            tracing::warn!("no dev container for the language server: {e}");
            return Place::default();
        }
    };
    let names: Vec<&str> = server.programs.iter().map(|p| p.name).collect();
    let tools = match containers.tools(&c, &names).await {
        Ok(t) if t.packages => t,
        Ok(_) => return Place::default(),
        Err(e) => {
            tracing::warn!("could not look for a language server in {}: {e}", c.id);
            return Place::default();
        }
    };
    let found = tools.program.and_then(|(name, path)| {
        let p = server.programs.iter().find(|p| p.name == name)?;
        Some((p.name, path))
    });
    match found {
        Some((name, path)) => Place {
            inside: Some(Inside {
                id: c.id,
                user: c.user,
                workdir: c.workdir,
                path,
                name,
            }),
            note: None,
        },
        None => Place {
            inside: None,
            note: Some(NOT_THERE.into()),
        },
    }
}

/// A volume mounted on `node_modules` leaves an empty folder on the host.
fn sees_packages(root: &Path) -> bool {
    let dir = std::fs::read_dir(root.join("node_modules"));
    dir.is_ok_and(|mut d| d.next().is_some())
}

/// The row's folder on this PC and in the container.
#[derive(Clone, Debug)]
pub struct PathMap {
    host: PathBuf,
    /// Both as `file:` URIs with no slash at the end.
    host_uri: String,
    inside_uri: String,
}

impl PathMap {
    pub fn new(host: &Path, workdir: &str) -> Result<Self, String> {
        let uri = |p: &Path| Ok::<_, String>(file_uri(p)?.as_str().trim_end_matches('/').into());
        Ok(Self {
            host: host.to_path_buf(),
            host_uri: uri(host)?,
            inside_uri: uri(Path::new(workdir))?,
        })
    }

    /// Every URI of a message for the server.
    pub fn to_inside(&self, m: &mut Message) {
        each_uri(m, &|s| self.uri_inside(s));
    }

    /// Every URI of a message from the server, also one in the middle of a hover text.
    pub fn to_host(&self, m: &mut Message) {
        each_uri(m, &|s| self.uris_on_host(s));
    }

    fn uri_inside(&self, s: &str) -> Option<String> {
        let path = uri_path(&self.host, s).filter(|p| under(&self.host, p))?;
        // By length: the case of the drive or a folder can differ.
        let host = self.host.to_string_lossy();
        let host = host.trim_end_matches(['/', '\\']);
        let path = path.to_string_lossy().replace('\\', "/");
        let tail = path.get(host.len()..)?;
        let tail = match tail {
            "" => String::new(),
            t => {
                let uri = file_uri(Path::new(t)).ok()?;
                uri.as_str().strip_prefix("file://")?.to_owned()
            }
        };
        Some(format!("{}{tail}", self.inside_uri))
    }

    fn uris_on_host(&self, s: &str) -> Option<String> {
        let mut parts = s.split(self.inside_uri.as_str());
        let mut out = parts.next()?.to_owned();
        let mut any = false;
        for part in parts {
            // `/workspaces/app2` is another folder.
            let ends = |c: char| !(c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '%' | '~'));
            let here = part.chars().next().is_none_or(ends);
            any |= here;
            out.push_str(if here {
                &self.host_uri
            } else {
                &self.inside_uri
            });
            out.push_str(part);
        }
        any.then_some(out)
    }
}

fn each_uri(m: &mut Message, map: &dyn Fn(&str) -> Option<String>) {
    match m {
        Message::Request(r) => walk(&mut r.params, map),
        Message::Notification(n) => walk(&mut n.params, map),
        Message::Response(r) => {
            if let Ok(v) = &mut r.response_result {
                walk(v, map);
            }
        }
    }
}

fn walk(v: &mut Value, map: &dyn Fn(&str) -> Option<String>) {
    match v {
        Value::String(s) => {
            if s.contains("file://")
                && let Some(new) = map(s)
            {
                *s = new;
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|v| walk(v, map)),
        Value::Object(o) => {
            // The `changes` of a rename have URIs as keys.
            let keys = o.keys().filter(|k| k.starts_with("file://"));
            let renamed: Vec<_> = keys.filter_map(|k| Some((k.clone(), map(k)?))).collect();
            for (old, new) in renamed {
                if let Some(v) = o.remove(&old) {
                    o.insert(new, v);
                }
            }
            for (k, v) in o.iter_mut() {
                // The text of a file is not mine to change.
                if !matches!(k.as_str(), "text" | "newText") {
                    walk(v, map);
                }
            }
        }
        _ => {}
    }
}
