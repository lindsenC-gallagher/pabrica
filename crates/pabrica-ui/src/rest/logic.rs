//! The REST page's pure parts: the collection folder, request rows, pretty bodies. No gpui here.

use std::path::Path;

use pabrica_http::{HttpFile, parse_env, parse_http};

/// The env file beside the collections; listed after them so it can be edited too.
pub const ENV_FILE: &str = "http-client.env.json";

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
        .filter(|n| n.ends_with(".http"))
        .collect();
    out.sort_by_key(|n| n.to_lowercase());
    out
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
    let t = typed.trim().trim_end_matches(".http").trim();
    if t.is_empty() {
        return Err("Type a name for the file.".into());
    }
    if t.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) || t.starts_with('.') {
        return Err(format!("{t} cannot be a file name."));
    }
    Ok(format!("{t}.http"))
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

/// Which request Send uses: the one in the cursor's `###` block, else the first.
pub fn request_for_cursor(text: &str, file: &HttpFile, line0: usize) -> Option<usize> {
    pabrica_http::request_at(text, file, line0 + 1).or((!file.requests.is_empty()).then_some(0))
}

/// Appends a new request block, returning the text and the 0-based line of its request line.
pub fn add_request(text: &str, n: usize) -> (String, usize) {
    let mut t = text.trim_end().to_owned();
    if !t.is_empty() {
        t.push_str("\n\n");
    }
    t.push_str(&format!("### New request {n}\n"));
    let line = t.lines().count();
    t.push_str("GET https://example.com/\n");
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
            Some(0),
            "the first when outside any"
        );
        assert_eq!(add_request("", 1).1, 1);
        assert!(requests("GET https://x\nbad header\n").is_err());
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
}
