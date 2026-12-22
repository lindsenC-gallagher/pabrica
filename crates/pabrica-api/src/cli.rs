//! `pabrica api <method> [json]`. Owned by stream S9.

use std::io::{Read, Write};

use pabrica_core::{Command, ErrorCode};

use crate::{API_DOCS, ApiClient, ApiError, Response, default_socket, method_help, method_table};

/// Arguments of the `api` subcommand, parsed by `src/main.rs`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApiArgs {
    pub method: Option<String>,
    /// JSON params, or `-` to read them from stdin.
    pub params: Option<String>,
    pub list: bool,
    pub pretty: bool,
}

/// Exit codes of `pabrica api`.
pub const EXIT_OK: i32 = 0;
pub const EXIT_API_ERROR: i32 = 1;
pub const EXIT_NOT_RUNNING: i32 = 2;

const USAGE: &str = "usage: pabrica api <method> [json|-] [--pretty]
       pabrica api --list | docs | help <method> | subscribe [topic,topic...]";

/// Runs one API call against the default socket and returns the exit code:
/// 0 ok, 1 API or usage error, 2 app not running.
pub fn run_cli(args: ApiArgs) -> i32 {
    run_cli_on(
        args,
        &default_socket(),
        &mut std::io::stdin().lock(),
        &mut std::io::stdout().lock(),
        &mut std::io::stderr().lock(),
    )
}

/// [`run_cli`] with the socket and streams passed in, for tests.
pub fn run_cli_on(
    args: ApiArgs,
    socket: &str,
    stdin: &mut dyn Read,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    // Output to a closed pipe is not worth reporting.
    let say = |w: &mut dyn Write, s: &str| {
        let _ = writeln!(w, "{s}");
    };
    if args.list {
        for m in method_table() {
            let rw = if m.writes { "write" } else { "read " };
            say(out, &format!("{:<24} {rw}  {}", m.name, m.help));
        }
        return EXIT_OK;
    }
    let Some(method) = args.method else {
        say(err, USAGE);
        return EXIT_API_ERROR;
    };
    match method.as_str() {
        "docs" => {
            say(out, API_DOCS);
            return EXIT_OK;
        }
        "help" => {
            return match args.params.as_deref().map(method_help) {
                Some(Some(h)) => {
                    say(out, &h);
                    EXIT_OK
                }
                Some(None) => {
                    say(err, "unknown method; see `pabrica api --list`");
                    EXIT_API_ERROR
                }
                None => {
                    say(out, USAGE);
                    EXIT_OK
                }
            };
        }
        _ => {}
    }

    let (method, params) = if method == "subscribe" {
        let topics: Vec<&str> = args
            .params
            .as_deref()
            .unwrap_or("")
            .split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect();
        (
            "events.subscribe".to_owned(),
            serde_json::json!({ "topics": topics }),
        )
    } else {
        match read_params(args.params.as_deref(), stdin) {
            Ok(p) => (method, p),
            Err(e) => {
                print_response(out, &e, args.pretty);
                return EXIT_API_ERROR;
            }
        }
    };
    // `actions.export` is `actions.list` printed one action per line, for analysis tools.
    let (method, params, export) = match export_format(&method, params) {
        Ok((params, Some(format))) => ("actions.list".to_owned(), params, Some(format)),
        Ok((params, None)) => (method, params, None),
        Err(e) => {
            print_response(
                out,
                &Response::err(0, ErrorCode::InvalidParams, e),
                args.pretty,
            );
            return EXIT_API_ERROR;
        }
    };
    // Check locally first, so a typo fails fast even when the app is not running.
    if let Err(e) = Command::from_method(&method, params.clone()) {
        print_response(out, &Response::from_engine(0, e), args.pretty);
        return EXIT_API_ERROR;
    }

    let client = match ApiClient::connect(socket) {
        Ok(c) => c,
        Err(ApiError::NotRunning(_)) => {
            say(
                err,
                &format!(
                    "pabrica is not running: nothing listens on {socket}. Start it with `pabrica`."
                ),
            );
            return EXIT_NOT_RUNNING;
        }
        Err(e) => {
            say(err, &format!("could not connect to {socket}: {e}"));
            return EXIT_NOT_RUNNING;
        }
    };

    if method == "events.subscribe" {
        return match client.stream(&method, params) {
            Ok(events) => {
                for ev in events {
                    if writeln!(out, "{}", to_json(&ev, args.pretty)).is_err()
                        || out.flush().is_err()
                    {
                        break;
                    }
                }
                EXIT_OK
            }
            Err(e) => report(out, err, e, args.pretty),
        };
    }

    let mut client = client;
    match client.request(&method, params) {
        Ok(r) if r.ok && export.is_some() => {
            let rows = r
                .result
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            write_export(out, rows, export == Some(Export::Csv));
            EXIT_OK
        }
        Ok(r) => {
            let code = if r.ok { EXIT_OK } else { EXIT_API_ERROR };
            print_response(out, &r, args.pretty);
            code
        }
        Err(e) => report(out, err, e, args.pretty),
    }
}

fn read_params(raw: Option<&str>, stdin: &mut dyn Read) -> Result<serde_json::Value, Response> {
    let raw = match raw {
        Some("-") => {
            let mut s = String::new();
            stdin.read_to_string(&mut s).map_err(|e| {
                Response::err(
                    0,
                    ErrorCode::InvalidParams,
                    format!("Could not read stdin: {e}"),
                )
            })?;
            s
        }
        Some(s) => s.to_owned(),
        None => String::new(),
    };
    if raw.trim().is_empty() {
        return Ok(serde_json::Value::Null);
    }
    serde_json::from_str(&raw).map_err(|e| {
        Response::err(
            0,
            ErrorCode::InvalidParams,
            format!("Params are not valid JSON: {e}"),
        )
    })
}

fn report(out: &mut dyn Write, err: &mut dyn Write, e: ApiError, pretty: bool) -> i32 {
    match e {
        ApiError::Remote(code, message) => {
            print_response(out, &Response::err(0, code, message), pretty);
            EXIT_API_ERROR
        }
        ApiError::Closed | ApiError::NotRunning(_) => {
            let _ = writeln!(err, "pabrica closed the connection: {e}");
            EXIT_NOT_RUNNING
        }
        e => {
            let _ = writeln!(err, "{e}");
            EXIT_API_ERROR
        }
    }
}

/// Prints `{"ok":..,"result"|"error":..}`; the request id means nothing to a shell user.
fn print_response(out: &mut dyn Write, r: &Response, pretty: bool) {
    let mut v = serde_json::json!({ "ok": r.ok });
    if let Some(res) = &r.result {
        v["result"] = res.clone();
    }
    if let Some(e) = &r.error {
        v["error"] = serde_json::to_value(e).unwrap_or_default();
    }
    let _ = writeln!(out, "{}", to_json(&v, pretty));
}

fn to_json(v: &serde_json::Value, pretty: bool) -> String {
    let s = if pretty {
        serde_json::to_string_pretty(v)
    } else {
        serde_json::to_string(v)
    };
    s.unwrap_or_default()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Export {
    Jsonl,
    Csv,
}

/// For `actions.export`: the `actions.list` params and the format; any other method gets its params back.
fn export_format(
    method: &str,
    mut params: serde_json::Value,
) -> Result<(serde_json::Value, Option<Export>), String> {
    if method != "actions.export" {
        return Ok((params, None));
    }
    let format = params
        .as_object_mut()
        .and_then(|o| o.remove("format"))
        .and_then(|f| f.as_str().map(str::to_owned));
    let format = match format.as_deref() {
        Some("csv") => Export::Csv,
        None | Some("jsonl") => Export::Jsonl,
        Some(f) => return Err(format!("format must be jsonl or csv, not {f}")),
    };
    Ok((params, Some(format)))
}

const CSV_COLUMNS: [&str; 9] = [
    "id", "at", "actor", "actor_id", "kind", "name", "target", "error", "payload",
];

/// Oldest first, one action per line.
fn write_export(out: &mut dyn Write, rows: Vec<serde_json::Value>, csv: bool) {
    if csv {
        let _ = writeln!(out, "{}", CSV_COLUMNS.join(","));
    }
    for a in rows.iter().rev() {
        let line = if csv {
            csv_line(a)
        } else {
            serde_json::to_string(a).unwrap_or_default()
        };
        if writeln!(out, "{line}").is_err() {
            return;
        }
    }
}

fn csv_line(a: &serde_json::Value) -> String {
    let text = |v: Option<&serde_json::Value>| match v {
        None | Some(serde_json::Value::Null) => String::new(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    };
    let actor = a.get("actor");
    // The agent, chat, provider or connection behind the actor, joined when there are two.
    let actor_id = actor
        .and_then(|x| x.as_object())
        .map(|o| {
            o.iter()
                .filter(|(k, _)| k.as_str() != "type")
                .map(|(_, v)| text(Some(v)))
                .collect::<Vec<_>>()
                .join("/")
        })
        .unwrap_or_default();
    let cells = [
        text(a.get("id")),
        text(a.get("at")),
        text(actor.and_then(|x| x.get("type"))),
        actor_id,
        text(a.get("kind")),
        text(a.get("name")),
        text(a.get("target")),
        text(a.get("error")),
        text(a.get("payload")),
    ];
    cells
        .iter()
        .map(|c| csv_cell(c))
        .collect::<Vec<_>>()
        .join(",")
}

fn csv_cell(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_owned()
    }
}

#[cfg(test)]
mod export_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn export_takes_the_format_out_and_lists_instead() {
        let (p, f) = export_format("actions.export", json!({"format": "csv", "limit": 0})).unwrap();
        assert_eq!((p, f), (json!({"limit": 0}), Some(Export::Csv)));
        assert_eq!(
            export_format("actions.export", json!(null)).unwrap().1,
            Some(Export::Jsonl)
        );
        assert!(export_format("actions.export", json!({"format": "xml"})).is_err());
        assert_eq!(export_format("board.get", json!({})).unwrap().1, None);
    }

    #[test]
    fn csv_is_oldest_first_and_quoted() {
        let rows = vec![
            json!({"id": 2, "at": "t2", "actor": {"type": "agent", "agent": "developer", "session": "s1"},
                   "kind": "command", "name": "task.complete", "target": "T1", "payload": {"summary": "a, b"}}),
            json!({"id": 1, "at": "t1", "actor": {"type": "me"}, "kind": "navigation",
                   "name": "app.screen_set", "error": "nope", "payload": null}),
        ];
        let mut out = Vec::new();
        write_export(&mut out, rows, true);
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], CSV_COLUMNS.join(","));
        assert_eq!(lines[1], "1,t1,me,,navigation,app.screen_set,,nope,");
        assert_eq!(
            lines[2],
            r#"2,t2,agent,developer/s1,command,task.complete,T1,,"{""summary"":""a, b""}""#
        );
    }
}

/// What the small `pabrica-cli` binary does with its command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FastCli {
    /// `[--demo] api …`: run it here, without loading the app.
    Api { demo: bool, args: ApiArgs },
    /// Anything else, including `--help` and bad flags: the app binary handles it.
    App,
}

/// Reads `pabrica`'s own command line (program name left out) the way `src/main.rs` does for `api`.
pub fn fast_cli(args: &[String]) -> FastCli {
    let demo = args.iter().any(|a| a == "--demo");
    let mut rest = args.iter().filter(|a| *a != "--demo");
    if rest.next().map(String::as_str) != Some("api") {
        return FastCli::App;
    }
    let mut api = ApiArgs::default();
    let mut positional = Vec::new();
    for a in rest {
        match a.as_str() {
            "--list" => api.list = true,
            "--pretty" => api.pretty = true,
            "-" => positional.push(a.clone()),
            f if f.starts_with('-') => return FastCli::App,
            _ => positional.push(a.clone()),
        }
    }
    if positional.len() > 2 {
        return FastCli::App;
    }
    let mut p = positional.into_iter();
    api.method = p.next();
    api.params = p.next();
    FastCli::Api { demo, args: api }
}

/// The app binary beside `pabrica-cli`, or one folder up from the `cli` copy agents run.
pub fn app_exe(cli: &std::path::Path) -> std::path::PathBuf {
    let dir = cli.parent().unwrap_or(std::path::Path::new("."));
    let dir = match dir.file_name() {
        Some(n) if n == "cli" => dir.parent().unwrap_or(dir),
        _ => dir,
    };
    dir.join(format!("pabrica{}", std::env::consts::EXE_SUFFIX))
}

#[cfg(test)]
mod fast_cli_tests {
    use super::*;

    fn args(s: &[&str]) -> Vec<String> {
        s.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn api_calls_run_here_and_everything_else_goes_to_the_app() {
        let call = fast_cli(&args(&["api", "board.get", r#"{"filter":{}}"#, "--pretty"]));
        let want = ApiArgs {
            method: Some("board.get".into()),
            params: Some(r#"{"filter":{}}"#.into()),
            list: false,
            pretty: true,
        };
        assert_eq!(
            call,
            FastCli::Api {
                demo: false,
                args: want
            }
        );
        let demo = fast_cli(&args(&["--demo", "api", "row.create", "-"]));
        assert!(
            matches!(demo, FastCli::Api { demo: true, ref args } if args.params.as_deref() == Some("-"))
        );
        let list = fast_cli(&args(&["api", "--list"]));
        assert!(
            matches!(list, FastCli::Api { ref args, .. } if args.list && args.method.is_none())
        );
        for other in [
            &[][..],
            &["--version"],
            &["api", "--help"],
            &["api", "a", "b", "c"],
            &["gui"],
        ] {
            assert_eq!(fast_cli(&args(other)), FastCli::App, "{other:?}");
        }
    }

    #[test]
    fn the_app_sits_beside_the_cli_or_above_its_cli_folder() {
        let exe = format!("pabrica{}", std::env::consts::EXE_SUFFIX);
        let d = std::path::Path::new("target").join("debug");
        assert_eq!(app_exe(&d.join("pabrica-cli.exe")), d.join(&exe));
        assert_eq!(app_exe(&d.join("cli").join("pabrica.exe")), d.join(&exe));
    }
}
