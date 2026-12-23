//! What an import would change, for the dialog. Built from what pabrica will read afterwards, not
//! from the file's own words, so the two cannot differ.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use pabrica_config::{Config, pagerduty_secret, prometheus_secret, secret_key_for};
use pabrica_core::{SecretKey, verify_secret_key};
use pabrica_http::{Dynamic, Environments, parse_env, parse_http, resolve};
use serde_json::Value;
use similar::{Algorithm, ChangeTag, TextDiff};

use crate::TransferError;
use crate::files::REST_ENV;

/// More than anyone can read, or the window can draw.
const MAX_ROWS: usize = 3000;
const MAX_TEXT: usize = 2_000_000;
/// Requests times environments worked through for [`Preview::sends`].
const MAX_SENDS: usize = 20_000;

/// One setting that would change, with its value now and after. `None`: not set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyChange {
    pub key: String,
    pub old: Option<String>,
    pub new: Option<String>,
    /// Why to look twice: it changes commands, hosts, links or keys.
    pub care: Option<&'static str>,
    /// Kept in the file, but this pabrica does not act on it.
    pub unused: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    /// Not on this PC yet; otherwise it replaces one that is.
    pub new: bool,
    /// The REST environments file: its variables.
    pub keys: Vec<KeyChange>,
    /// Any other file: each line that goes (`-`) or comes (`+`), in order.
    pub lines: Vec<(char, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretChange {
    pub name: String,
    /// The keystore has one already, so importing it replaces that one.
    pub exists: bool,
}

/// What the dialog shows. Secret names only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preview {
    /// Where secrets stored here would newly be sent. Each must be ticked before the import.
    pub sends: Vec<String>,
    pub config: Vec<KeyChange>,
    pub files: Vec<FileChange>,
    pub secrets: Vec<SecretChange>,
}

fn refuse<T>(why: &str) -> Result<T, TransferError> {
    Err(TransferError::Refused(why.into()))
}

/// Text from the file made safe to show: no control or direction marks that could disguise it.
pub(crate) fn safe_text(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\n' | '\t' => ' ',
            '\u{ad}'
            | '\u{61c}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{e0000}'..='\u{e007f}' => '\u{fffd}',
            c if c.is_control() => '\u{fffd}',
            c => c,
        })
        .collect()
}

/// A config file as pabrica reads it, and as written.
pub(crate) struct Settings<'a> {
    pub config: &'a Config,
    pub raw: &'a Value,
}

type Leaves = BTreeMap<Vec<String>, Value>;

/// Every value by its path. Keys stay apart, so one with a dot in it is not a nested one.
fn leaves(v: &Value, path: &mut Vec<String>, out: &mut Leaves) {
    let mut under = |k: String, v: &Value| {
        path.push(k);
        leaves(v, path, out);
        path.pop();
    };
    match v {
        Value::Object(m) if !m.is_empty() => m.iter().for_each(|(k, v)| under(k.clone(), v)),
        Value::Array(a) if !a.is_empty() => {
            (a.iter().enumerate()).for_each(|(i, v)| under(i.to_string(), v));
        }
        Value::Null => {}
        v => {
            out.insert(path.clone(), v.clone());
        }
    }
}

/// The parts of `raw` that are not in `typed`, which is what pabrica reads.
fn unused(raw: &Value, typed: &Value, path: &mut Vec<String>, out: &mut Leaves) {
    let mut each = |k: String, raw: &Value, typed: Option<&Value>| {
        path.push(k);
        match typed {
            Some(t) => unused(raw, t, path, out),
            None => leaves(raw, path, out),
        }
        path.pop();
    };
    match (raw, typed) {
        (Value::Object(r), Value::Object(t)) => {
            r.iter().for_each(|(k, v)| each(k.clone(), v, t.get(k)));
        }
        (Value::Array(r), Value::Array(t)) => {
            (r.iter().enumerate()).for_each(|(i, v)| each(i.to_string(), v, t.get(i)));
        }
        _ => {}
    }
}

fn key_text(path: &[String]) -> String {
    let plain = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_-:/$".contains(c))
    };
    let part = |s: &String| {
        if plain(s) {
            s.clone()
        } else {
            format!("\"{}\"", safe_text(s).replace('"', "\\\""))
        }
    };
    path.iter().map(part).collect::<Vec<_>>().join(".")
}

fn changes(
    old: &Leaves,
    new: &Leaves,
    care: impl Fn(&[String]) -> Option<&'static str>,
    unused: bool,
) -> Vec<KeyChange> {
    let text = |v: &Value| match v {
        Value::String(s) => safe_text(s),
        v => v.to_string(),
    };
    let paths: BTreeSet<_> = old.keys().chain(new.keys()).collect();
    paths
        .into_iter()
        // Compared as read: two values may look the same once made safe to show.
        .filter(|p| old.get(*p) != new.get(*p))
        .map(|p| KeyChange {
            key: key_text(p),
            old: old.get(p).map(text),
            new: new.get(p).map(text),
            care: care(p),
            unused,
        })
        .collect()
}

fn typed(config: &Config) -> Result<Value, TransferError> {
    let v = serde_json::to_value(config).unwrap_or_default();
    if serde_json::from_value::<Config>(v.clone()).ok().as_ref() != Some(config) {
        return refuse("pabrica cannot show everything its config.yaml would change.");
    }
    Ok(v)
}

/// Every setting that differs, the ones to look twice at first.
pub(crate) fn config_changes(
    old: &Settings,
    new: &Settings,
) -> Result<Vec<KeyChange>, TransferError> {
    let read = |s: &Settings| -> Result<(Leaves, Leaves), TransferError> {
        let v = typed(s.config)?;
        let (mut used, mut rest) = (Leaves::new(), Leaves::new());
        leaves(&v, &mut Vec::new(), &mut used);
        unused(s.raw, &v, &mut Vec::new(), &mut rest);
        Ok((used, rest))
    };
    let ((a, a_rest), (b, b_rest)) = (read(old)?, read(new)?);
    let mut out = changes(&a, &b, care, false);
    out.sort_by_key(|c| c.care.is_none());
    out.extend(changes(&a_rest, &b_rest, |_| None, true));
    Ok(out)
}

fn care(path: &[String]) -> Option<&'static str> {
    let any = |ps: &[&str]| {
        ps.iter().any(|p| {
            p.split('.')
                .enumerate()
                .all(|(i, k)| path.get(i).is_some_and(|x| x == k))
        })
    };
    if any(&[
        "agents.claude_path",
        "agents.allowed_tools",
        "agents.permission_mode",
        "agents.skills",
        "agents.instructions",
        "orchestrator.auto_start",
        "pipelines",
        "repos",
        "app.launch_at_login",
    ]) {
        Some("commands and what agents may do")
    } else if any(&[
        "agents.web_hosts",
        "ui.pins",
        "ui.webview",
        "ui.web_keys",
        "ui.pr_inbox_url",
    ]) {
        Some("links and web pages")
    } else if any(&[
        "integrations",
        "network",
        "devops",
        "pagerduty",
        "verification",
        "extension",
    ]) {
        Some("hosts pabrica talks to")
    } else if any(&["keymap"]) {
        Some("what a key does")
    } else {
        None
    }
}

/// What `new` does to the file at `path`, other than `config.yaml`.
pub(crate) fn file_change(
    path: &str,
    old: Option<&str>,
    new: &str,
) -> Result<FileChange, TransferError> {
    let mut out = FileChange {
        path: path.into(),
        new: old.is_none(),
        keys: Vec::new(),
        lines: Vec::new(),
    };
    if path == REST_ENV {
        let read = |e: &Environments| {
            let mut l = Leaves::new();
            let v = serde_json::to_value(e).unwrap_or_default();
            leaves(&v, &mut Vec::new(), &mut l);
            l
        };
        let was = old.and_then(|t| parse_env(t).ok()).unwrap_or_default();
        let Ok(now) = parse_env(new) else {
            return refuse("Its REST environments file does not read.");
        };
        let why = |_: &[String]| Some("what REST requests send, and where");
        out.keys = changes(&read(&was), &read(&now), why, false);
        return Ok(out);
    }
    // Split only where pabrica does; a stray `\r` stays inside its line and shows.
    let split = |t: &'_ str| -> Vec<String> {
        t.lines()
            .map(|l| l.trim_end_matches('\r').to_owned())
            .collect()
    };
    let (a, b) = (split(old.unwrap_or("")), split(new));
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let b: Vec<&str> = b.iter().map(String::as_str).collect();
    let diff = TextDiff::configure()
        .algorithm(Algorithm::Myers)
        .timeout(Duration::from_secs(2))
        .diff_slices(&a, &b);
    out.lines = diff
        .iter_all_changes()
        .filter_map(|c| {
            let sign = match c.tag() {
                ChangeTag::Delete => '-',
                ChangeTag::Insert => '+',
                ChangeTag::Equal => return None,
            };
            Some((sign, safe_text(c.value())))
        })
        .collect();
    Ok(out)
}

/// What a host is sent.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Held {
    Secret(String),
    /// A `gh` login, whose token pabrica asks `gh` for.
    Gh(String),
}

/// `scheme://host:port` as the HTTP client reads `url`, so `https://ok@evil` is `evil`.
fn origin(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(u) if u.has_host() => {
            let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
            format!("{}://{}{port}", u.scheme(), u.host_str().unwrap_or(""))
        }
        _ => safe_text(url),
    }
}

/// Where each secret would go, with the config, `.http` files and environments given.
pub(crate) fn destinations(
    config: &Config,
    http: &BTreeMap<String, String>,
    env: Option<&str>,
) -> Result<BTreeSet<(Held, String)>, TransferError> {
    let mut out = BTreeSet::new();
    let secret = |k: SecretKey| Held::Secret(k.0);
    // Another certificate authority lets someone else answer for the same host.
    let trusting = |url: &str, ca: &Option<std::path::PathBuf>| match ca {
        Some(p) => format!(
            "{} (trusting {})",
            origin(url),
            safe_text(&p.to_string_lossy())
        ),
        None => origin(url),
    };
    let i = &config.integrations;
    for (id, a) in i.github.iter().map(|a| (a.id.clone(), a)) {
        let host = a.host.trim_end_matches('/');
        let to = match host {
            "github.com" => "https://api.github.com".to_owned(),
            h if h.contains("://") => origin(h),
            h => origin(&format!("https://{h}")),
        };
        out.insert(match &a.gh_user {
            Some(u) => (Held::Gh(u.clone()), to),
            None => (secret(secret_key_for(&pabrica_core::ProviderId(id))), to),
        });
    }
    let ado = (i.ado.iter()).map(|a| (a.id.clone(), trusting(&a.base_url, &a.tls_ca_file)));
    let gitlab = (i.gitlab.iter()).map(|a| (a.id.clone(), trusting(&a.base_url, &a.tls_ca_file)));
    for (id, to) in ado.chain(gitlab) {
        out.insert((secret(secret_key_for(&pabrica_core::ProviderId(id))), to));
    }
    out.insert((
        secret(pagerduty_secret()),
        origin(&config.pagerduty.api_url),
    ));
    for e in &config.devops.environments {
        if let Some(u) = &e.prometheus_url {
            out.insert((secret(prometheus_secret(&e.name)), origin(u)));
        }
        for r in &e.regions {
            if let Some(u) = r.prometheus_url.as_ref().or(e.prometheus_url.as_ref()) {
                let target = format!("{}/{}", e.name, r.name);
                // The region's own token, else the environment's.
                out.insert((secret(prometheus_secret(&target)), origin(u)));
                out.insert((secret(prometheus_secret(&e.name)), origin(u)));
            }
        }
    }
    for e in config
        .verification
        .environments
        .iter()
        .filter(|e| !e.url.is_empty())
    {
        out.insert((secret(verify_secret_key(&e.name)), origin(&e.url)));
    }

    // REST: each request filled in with each environment, by the code that sends it.
    let envs = env.and_then(|t| parse_env(t).ok()).unwrap_or_default();
    let files: Vec<_> = http.values().filter_map(|t| parse_http(t).ok()).collect();
    let requests: usize = files.iter().map(|f| f.requests.len()).sum();
    if requests * envs.0.len() > MAX_SENDS {
        return refuse("There are too many REST requests to check where they send secrets.");
    }
    let dice = || 0;
    let dynamic = Dynamic {
        now_ms: 0,
        local_offset_s: 0,
        random: &dice,
    };
    for vars in envs.0.keys().filter_map(|n| envs.vars(n)) {
        for f in &files {
            for r in &f.requests {
                let used = std::cell::RefCell::new(BTreeSet::new());
                let note = |name: &str| {
                    used.borrow_mut().insert(name.to_owned());
                    Some("secret".to_owned())
                };
                // One that cannot be filled in cannot be sent either.
                if let Ok(sent) = resolve(r, &f.variables, &vars, &note, &dynamic) {
                    let to = origin(&sent.url);
                    out.extend(
                        used.take()
                            .into_iter()
                            .map(|n| (Held::Secret(n), to.clone())),
                    );
                }
            }
        }
    }
    Ok(out)
}

/// The proxy everything would newly go through, if any.
pub(crate) fn new_proxy(old: &Config, new: &Config) -> Option<String> {
    let of = |c: &Config| c.network.proxy.as_deref().map(origin);
    of(new).filter(|p| of(old).as_ref() != Some(p))
}

/// Refuses a preview too long to read, so nothing can hide in its length.
pub(crate) fn check_size(p: &Preview) -> Result<(), TransferError> {
    let keys = || p.config.iter().chain(p.files.iter().flat_map(|f| &f.keys));
    let len = |s: &Option<String>| s.as_ref().map_or(0, String::len);
    let text: usize = keys()
        .map(|k| k.key.len() + len(&k.old) + len(&k.new))
        .chain(
            p.files
                .iter()
                .flat_map(|f| &f.lines)
                .map(|(_, l)| l.len() + 1),
        )
        .sum();
    if keys().count() + p.files.len() + p.secrets.len() + p.sends.len() > MAX_ROWS
        || text > MAX_TEXT
    {
        return refuse("It would change more than pabrica can show you, so it is not imported.");
    }
    Ok(())
}
