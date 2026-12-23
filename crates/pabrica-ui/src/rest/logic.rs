//! The REST page's pure parts: the collection folder, request rows, pretty bodies. No gpui here.

use std::path::Path;

use pabrica_http::{HttpFile, parse_env, parse_http};

use crate::detail::files::line_endings::like;

/// The env file beside the collections; listed after them so it can be edited too.
pub const ENV_FILE: &str = "http-client.env.json";

/// Every collection file ends with this.
pub const EXT: &str = ".http";

/// Written into a new collection, so the format explains itself.
pub const NEW_FILE: &str = "@host = https://example.com

### Example
GET {{host}}/
Accept: application/json
";

/// Written into a missing env file: a plain value and a keystore secret.
pub const NEW_ENV: &str = r#"{
  "$shared": {},
  "dev": {
    "host": "https://example.com",
    "token": { "keystore": "rest:dev" }
  }
}
"#;

/// `*.http` files in `dir`, by name; an unreadable or missing folder has none.
pub fn list_files(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(EXT))
        .collect();
    out.sort_by_key(|n| n.to_lowercase());
    out
}

/// A long folder path as its last two folders: `…\pabrica\rest`.
pub fn short_path(path: &Path) -> String {
    let parts: Vec<_> = path.iter().map(|p| p.to_string_lossy()).collect();
    match parts.as_slice() {
        [_, _, .., a, b] => {
            let sep = std::path::MAIN_SEPARATOR;
            format!("…{sep}{a}{sep}{b}")
        }
        _ => path.display().to_string(),
    }
}

/// The environment names in `dir`'s env file. No file means none; a broken one says why.
pub fn env_names(dir: &Path) -> Result<Vec<String>, String> {
    match std::fs::read_to_string(dir.join(ENV_FILE)) {
        Ok(t) => parse_env(&t)
            .map(|e| e.names().into_iter().map(str::to_owned).collect())
            .map_err(|e| e.to_string()),
        Err(_) => Ok(Vec::new()),
    }
}

/// The keystore keys `env` names in `dir`'s env file, `$shared` included.
pub fn secret_keys(dir: &Path, env: &str) -> Vec<String> {
    let Ok(t) = std::fs::read_to_string(dir.join(ENV_FILE)) else {
        return Vec::new();
    };
    let Some(vars) = parse_env(&t).ok().and_then(|e| e.vars(env)) else {
        return Vec::new();
    };
    vars.values()
        .filter_map(|v| match v {
            pabrica_http::EnvValue::Secret { keystore } => Some(keystore.clone()),
            _ => None,
        })
        .collect()
}

/// A typed name as a collection file name: `cc api` becomes `cc api.http`.
pub fn file_name(typed: &str) -> Result<String, String> {
    let mut t = typed.trim();
    while let Some(cut) = t.len().checked_sub(EXT.len())
        && t.get(cut..).is_some_and(|e| e.eq_ignore_ascii_case(EXT))
    {
        t = t[..cut].trim_end();
    }
    if t.is_empty() {
        return Err("Type a name for the file.".into());
    }
    if t.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || t.contains(char::is_control)
        || t.starts_with('.')
        || reserved(t)
    {
        return Err(format!("{t} cannot be a file name."));
    }
    Ok(format!("{t}{EXT}"))
}

/// Windows keeps these names for devices, whatever comes after the first dot.
fn reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let stem = stem.to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9']))
}

/// Renames a collection in `dir`, never over another file. Same name is a no-op.
pub fn rename_file(dir: &Path, from: &str, to: &str) -> Result<(), String> {
    if from == to {
        return Ok(());
    }
    let (old, new) = (dir.join(from), dir.join(to));
    // On Windows a new name that differs only in case is the file itself, not one in the way.
    let itself = from.to_lowercase() == to.to_lowercase()
        && matches!((old.canonicalize(), new.canonicalize()), (Ok(a), Ok(b)) if a == b);
    if new.symlink_metadata().is_ok() && !itself {
        return Err(format!("{to} already exists."));
    }
    std::fs::rename(&old, &new).map_err(|e| format!("Could not rename {from}: {e}"))
}

/// Moves `from`'s send history to `to`; a file never sent from has none to move.
pub fn rename_history(dir: &Path, from: &str, to: &str) -> std::io::Result<()> {
    match std::fs::rename(history_path(dir, from), history_path(dir, to)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// One request as the list shows it: its label and 0-based line, for jumping to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestRow {
    pub label: String,
    pub method: String,
    pub line: usize,
}

/// The requests of a collection's text, or the parse error to show.
pub fn requests(text: &str) -> Result<(HttpFile, Vec<RequestRow>), String> {
    let file = parse_http(text).map_err(|e| e.to_string())?;
    let rows = file
        .requests
        .iter()
        .map(|r| RequestRow {
            label: r.name.clone().unwrap_or_else(|| r.url.clone()),
            method: r.method.clone(),
            line: r.line.saturating_sub(1),
        })
        .collect();
    Ok((file, rows))
}

/// Which request Send uses: the one in the cursor's `###` block, or the file's only one.
pub fn request_for_cursor(text: &str, file: &HttpFile, line0: usize) -> Option<usize> {
    pabrica_http::request_at(text, file, line0 + 1).or((file.requests.len() == 1).then_some(0))
}

/// Appends a new request block, returning the text and the 0-based line of its request line.
pub fn add_request(text: &str, n: usize) -> (String, usize) {
    let mut t = text.trim_end().to_owned();
    if !t.is_empty() {
        t.push_str(&like(text, "\n\n"));
    }
    t.push_str(&like(text, &format!("### New request {n}\n")));
    let line = t.lines().count();
    t.push_str(&like(text, "GET https://example.com/\n"));
    (t, line)
}

/// The body to show and its editor language: JSON pretty-printed unless `raw`.
pub fn shown_body(body: &str, raw: bool) -> (String, &'static str) {
    match serde_json::from_str::<serde_json::Value>(body) {
        Ok(v) if !raw => (
            serde_json::to_string_pretty(&v).unwrap_or_else(|_| body.to_owned()),
            "json",
        ),
        Ok(_) => (body.to_owned(), "json"),
        Err(_) => (body.to_owned(), "text"),
    }
}

/// `1.2 KB`, `3.4 MB`.
pub fn size_label(bytes: u64) -> String {
    match bytes {
        b if b < 1024 => format!("{b} B"),
        b if b < 1024 * 1024 => format!("{:.1} KB", b as f64 / 1024.0),
        b => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
    }
}

/// `200 OK`; the code alone when the reason is not a common one.
pub fn status_label(status: u16) -> String {
    let reason = match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "",
    };
    format!("{status} {reason}").trim_end().to_owned()
}

/// Sends kept per collection file.
pub const HISTORY_KEEP: usize = 50;

/// One send as the history keeps it. No URL, headers or body, so no secret lands on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sent {
    /// Milliseconds since 1970 UTC.
    pub at_ms: i64,
    /// The request's label as written in the file, unfilled.
    pub request: String,
    pub env: Option<String>,
    pub status: u16,
    pub elapsed_ms: u64,
    pub size: u64,
}

impl Sent {
    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "at_ms": self.at_ms,
            "request": self.request,
            "env": self.env,
            "status": self.status,
            "elapsed_ms": self.elapsed_ms,
            "size": self.size,
        })
    }

    fn from_json(v: &serde_json::Value) -> Option<Self> {
        Some(Self {
            at_ms: v.get("at_ms")?.as_i64()?,
            request: v.get("request")?.as_str()?.to_owned(),
            env: v.get("env").and_then(|e| e.as_str()).map(str::to_owned),
            status: u16::try_from(v.get("status")?.as_u64()?).ok()?,
            elapsed_ms: v.get("elapsed_ms")?.as_u64()?,
            size: v.get("size")?.as_u64()?,
        })
    }

    /// The row this send came from: its label is the name, or the method and URL. None when two
    /// rows fit, as picking one could send the wrong request.
    pub fn row(&self, rows: &[RequestRow]) -> Option<usize> {
        let mut fit = rows.iter().enumerate().filter(|(_, r)| {
            // The engine leaves out a secret typed into the URL.
            let label = pabrica_http::hide_plain(&r.label);
            label == self.request || format!("{} {label}", r.method) == self.request
        });
        let (i, _) = fit.next()?;
        fit.next().is_none().then_some(i)
    }
}

fn history_path(dir: &Path, file: &str) -> std::path::PathBuf {
    dir.join(format!("{file}.json"))
}

/// `file`'s sends in `dir`, newest first; a missing or broken file has none.
pub fn load_history(dir: &Path, file: &str) -> Vec<Sent> {
    std::fs::read_to_string(history_path(dir, file))
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<serde_json::Value>>(&t).ok())
        .map(|v| v.iter().filter_map(Sent::from_json).collect())
        .unwrap_or_default()
}

/// Puts `sent` first in `file`'s history, keeping the newest `HISTORY_KEEP`.
pub fn record_send(dir: &Path, file: &str, sent: Sent) -> std::io::Result<Vec<Sent>> {
    let mut all = load_history(dir, file);
    all.insert(0, sent);
    all.truncate(HISTORY_KEEP);
    let json: Vec<_> = all.iter().map(Sent::to_json).collect();
    std::fs::create_dir_all(dir)?;
    std::fs::write(
        history_path(dir, file),
        serde_json::to_string_pretty(&json).unwrap_or_default(),
    )?;
    Ok(all)
}

/// A name to save a response body as: `<request>.json` for JSON, else `.txt`.
pub fn response_file_name(request: &str, body: &str) -> String {
    let stem = request
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let stem = if stem.is_empty() { "response" } else { &stem };
    let stem: String = stem.chars().take(60).collect();
    let ext = if serde_json::from_str::<serde_json::Value>(body).is_ok() {
        "json"
    } else {
        "txt"
    };
    format!("{stem}.{ext}")
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_lists_http_files_and_environments() {
        let d = tempfile::tempdir().unwrap();
        assert!(list_files(&d.path().join("missing")).is_empty());
        std::fs::write(d.path().join("b.http"), "").unwrap();
        std::fs::write(d.path().join("A.http"), "").unwrap();
        std::fs::write(d.path().join("notes.txt"), "").unwrap();
        assert_eq!(list_files(d.path()), ["A.http", "b.http"]);
        assert_eq!(env_names(d.path()), Ok(vec![]));
        std::fs::write(d.path().join(ENV_FILE), NEW_ENV).unwrap();
        assert_eq!(env_names(d.path()), Ok(vec!["dev".to_owned()]));
        assert_eq!(secret_keys(d.path(), "dev"), ["rest:dev"]);
        std::fs::write(d.path().join(ENV_FILE), "[").unwrap();
        assert!(env_names(d.path()).is_err());
    }

    #[test]
    fn new_files_and_requests_parse_and_the_cursor_picks_its_request() {
        assert_eq!(file_name(" cc api "), Ok("cc api.http".into()));
        assert_eq!(file_name("x.http"), Ok("x.http".into()));
        assert!(file_name("../x").is_err() && file_name("  ").is_err());
        let (text, line) = add_request(NEW_FILE, 2);
        let (file, rows) = requests(&text).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].line, line);
        assert_eq!(rows[1].label, "New request 2");
        assert_eq!(request_for_cursor(&text, &file, line), Some(1));
        assert_eq!(
            request_for_cursor(&text, &file, 0),
            None,
            "outside any, with two to pick from"
        );
        assert_eq!(add_request("", 1).1, 1);
        assert!(requests("GET https://x\nbad header\n").is_err());
    }

    #[test]
    fn a_long_path_shows_its_last_two_folders() {
        let long: std::path::PathBuf = ["home", "me", ".config", "pabrica", "rest"]
            .iter()
            .collect();
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(short_path(&long), format!("…{sep}pabrica{sep}rest"));
        assert_eq!(short_path(Path::new("rest")), "rest");
    }

    #[test]
    fn typed_names_get_one_extension_and_device_names_are_refused() {
        assert_eq!(file_name("Orders.HTTP"), Ok("Orders.http".into()));
        assert_eq!(file_name("x.http.http"), Ok("x.http".into()));
        assert_eq!(file_name("caf\u{e9}"), Ok("caf\u{e9}.http".into()));
        for bad in [".http", "con", "Nul.old", "com1", "a\tb", "a|b"] {
            assert!(file_name(bad).is_err(), "{bad}");
        }
        assert!(file_name("console").is_ok() && file_name("com10").is_ok());
    }

    #[test]
    fn a_rename_never_overwrites_and_can_change_only_the_case() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.http"), "a").unwrap();
        std::fs::write(d.path().join("b.http"), "b").unwrap();
        assert!(rename_file(d.path(), "a.http", "b.http").is_err());
        let b = std::fs::read_to_string(d.path().join("b.http")).unwrap();
        assert_eq!(b, "b", "the file in the way is left alone");
        #[cfg(windows)]
        assert!(
            rename_file(d.path(), "a.http", "B.http").is_err(),
            "b.http is in the way in any case"
        );
        rename_file(d.path(), "a.http", "A.http").unwrap();
        assert_eq!(list_files(d.path()), ["A.http", "b.http"]);
        rename_file(d.path(), "A.http", "A.http").unwrap();
        assert!(rename_file(d.path(), "gone.http", "c.http").is_err());
        assert_eq!(list_files(d.path()), ["A.http", "b.http"]);
        rename_history(&d.path().join("none"), "a.http", "b.http").unwrap();
    }

    #[test]
    fn bodies_pretty_print_json_unless_raw() {
        assert_eq!(
            shown_body(r#"{"a":1}"#, false),
            ("{\n  \"a\": 1\n}".into(), "json")
        );
        assert_eq!(
            shown_body(r#"{"a":1}"#, true),
            (r#"{"a":1}"#.into(), "json")
        );
        assert_eq!(shown_body("<html>", false), ("<html>".into(), "text"));
        assert_eq!(size_label(8), "8 B");
        assert_eq!(size_label(2048), "2.0 KB");
        assert_eq!(status_label(201), "201 Created");
        assert_eq!(status_label(299), "299");
    }

    fn sent(n: i64, request: &str) -> Sent {
        Sent {
            at_ms: n,
            request: request.into(),
            env: Some("dev".into()),
            status: 200,
            elapsed_ms: 12,
            size: 34,
        }
    }

    #[test]
    fn history_keeps_the_newest_sends_per_file_and_finds_their_rows() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("rest-history");
        assert!(load_history(&dir, "cc.http").is_empty());
        for n in 0..(HISTORY_KEEP as i64 + 5) {
            record_send(&dir, "cc.http", sent(n, "List")).unwrap();
        }
        let all = record_send(&dir, "cc.http", sent(999, "GET https://x/{{id}}")).unwrap();
        assert_eq!(all.len(), HISTORY_KEEP);
        assert_eq!(
            load_history(&dir, "cc.http"),
            all,
            "it reads back as written"
        );
        assert_eq!(all[0].at_ms, 999, "newest first");
        assert!(load_history(&dir, "other.http").is_empty(), "per file");
        let rows = requests("### List\nGET https://x/a\n\n###\nGET https://x/{{id}}\n")
            .unwrap()
            .1;
        assert_eq!(
            all[0].row(&rows),
            Some(1),
            "an unnamed request by method and URL"
        );
        assert_eq!(all[1].row(&rows), Some(0));
        assert_eq!(sent(0, "gone").row(&rows), None);
        let twice = [rows[0].clone(), rows[0].clone()];
        assert_eq!(all[1].row(&twice), None, "either could be the one");
        let rows = requests("GET https://x/a?token=abc\n").unwrap().1;
        assert_eq!(sent(0, "GET https://x/a?token=••••••").row(&rows), Some(0));
        std::fs::write(dir.join("cc.http.json"), "not json").unwrap();
        assert!(load_history(&dir, "cc.http").is_empty());
    }

    #[test]
    fn a_saved_response_is_named_after_its_request() {
        assert_eq!(
            response_file_name("List cardholders", "{}"),
            "List-cardholders.json"
        );
        assert_eq!(
            response_file_name("GET {{api}}/x", "<html>"),
            "GET-api-x.txt"
        );
        assert_eq!(response_file_name("///", ""), "response.txt");
    }
}
