//! Reading a `.http` file: `###` between requests, `@name = value` variables, `#` and `//`
//! comments, a request line, headers, a blank line, then the body.

/// The methods a request line may start with; anything else is read as a bare URL (GET).
pub(crate) const METHODS: [&str; 9] = [
    "GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE", "CONNECT",
];

/// A request's body: inline text, or `< path` to a file beside the `.http` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Text(String),
    File(String),
}

/// One request as written, before any `{{variable}}` is filled in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// From `# @name x`, else the text after `###`.
    pub name: Option<String>,
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Body>,
    /// 1-based line of the request line, to jump to it.
    pub line: usize,
}

impl Request {
    /// The name, else "GET /path".
    pub fn label(&self) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| format!("{} {}", self.method, self.url))
    }
}

/// A whole `.http` file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HttpFile {
    /// `@name = value` lines, in file order.
    pub variables: Vec<(String, String)>,
    pub requests: Vec<Request>,
}

/// A line the parser could not read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("line {line}: {message}")]
pub struct ParseError {
    pub line: usize,
    pub message: String,
}

#[derive(Default)]
struct Block {
    name: Option<String>,
    lines: Vec<(usize, String)>,
}

/// Reads a `.http` file. A block with no request line (only comments or variables) is skipped.
pub fn parse_http(text: &str) -> Result<HttpFile, ParseError> {
    let mut file = HttpFile::default();
    let mut blocks = vec![Block::default()];
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("###") {
            let name = rest.trim();
            blocks.push(Block {
                name: (!name.is_empty()).then(|| name.to_owned()),
                lines: Vec::new(),
            });
        } else if let Some(b) = blocks.last_mut() {
            b.lines.push((i + 1, line.to_owned()));
        }
    }
    for block in blocks {
        if let Some(r) = request(block, &mut file.variables)? {
            file.requests.push(r);
        }
    }
    Ok(file)
}

/// The request in the `###` block holding 1-based `line`, as an index into `file.requests`.
/// `file` must be `text` parsed. `None` when that block has no request.
pub fn request_at(text: &str, file: &HttpFile, line: usize) -> Option<usize> {
    let starts: Vec<usize> = text
        .lines()
        .enumerate()
        .filter(|(_, l)| l.starts_with("###"))
        .map(|(i, _)| i + 1)
        .collect();
    let block = |n: usize| starts.iter().filter(|s| **s <= n).count();
    file.requests
        .iter()
        .position(|r| block(r.line) == block(line))
}

pub(crate) fn variable(line: &str) -> Option<(String, String)> {
    let (name, value) = line.strip_prefix('@')?.split_once('=')?;
    let name = name.trim();
    let ok = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '.');
    ok.then(|| (name.to_owned(), value.trim().to_owned()))
}

pub(crate) fn comment(line: &str) -> Option<&str> {
    let t = line.trim_start();
    t.strip_prefix('#').or_else(|| t.strip_prefix("//"))
}

fn request(block: Block, vars: &mut Vec<(String, String)>) -> Result<Option<Request>, ParseError> {
    let mut name = block.name;
    let mut lines = block.lines.into_iter().peekable();
    // Before the request line: blank lines, comments (`# @name x` names it) and variables.
    let (line, first) = loop {
        let Some((n, l)) = lines.next() else {
            return Ok(None);
        };
        if l.trim().is_empty() {
            continue;
        }
        if let Some(c) = comment(&l) {
            if let Some(n) = c.trim().strip_prefix("@name") {
                let n = n.trim().trim_start_matches('=').trim();
                if !n.is_empty() {
                    name = Some(n.to_owned());
                }
            }
            continue;
        }
        if let Some(v) = variable(&l) {
            vars.push(v);
            continue;
        }
        break (n, l);
    };
    // The URL runs to the end of the line, less any HTTP version, so `{{$randomInt 1 9}}` stays whole.
    let first = first.trim();
    let first = match first.rsplit_once(char::is_whitespace) {
        Some((rest, v)) if v.starts_with("HTTP/") => rest.trim_end(),
        _ => first,
    };
    let (head, tail) = first.split_once(char::is_whitespace).unwrap_or((first, ""));
    let (method, mut url) = if METHODS.contains(&head.to_ascii_uppercase().as_str()) {
        let url = tail.trim();
        if url.is_empty() {
            return Err(ParseError {
                line,
                message: format!("{head} has no URL"),
            });
        }
        (head.to_ascii_uppercase(), url.to_owned())
    } else {
        ("GET".to_owned(), first.to_owned())
    };
    // A long query may go on over lines that start with `?` or `&`.
    while let Some((_, l)) = lines.peek() {
        let t = l.trim_start();
        if !(t.starts_with('?') || t.starts_with('&')) {
            break;
        }
        url.push_str(t.trim_end());
        lines.next();
    }
    let mut headers = Vec::new();
    for (n, l) in lines.by_ref() {
        if l.trim().is_empty() {
            break;
        }
        if comment(&l).is_some() {
            continue;
        }
        let (k, v) = l.split_once(':').ok_or_else(|| ParseError {
            line: n,
            // The line itself stays out, as it may hold a secret and errors are logged.
            message: "expected a header (Name: value)".into(),
        })?;
        headers.push((k.trim().to_owned(), v.trim().to_owned()));
    }
    let rest: Vec<String> = lines.map(|(_, l)| l).collect();
    let text = rest.join("\n");
    let text = text.trim_matches(|c| c == '\n' || c == '\r');
    let body = if text.trim().is_empty() {
        None
    } else if let Some(path) = text.trim().strip_prefix("< ").filter(|p| !p.contains('\n')) {
        Some(Body::File(path.trim().to_owned()))
    } else {
        Some(Body::Text(text.to_owned()))
    };
    Ok(Some(Request {
        name,
        method,
        url,
        headers,
        body,
        line,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "@host = https://cc.local
@api = {{host}}/api

### List cardholders
GET {{api}}/cardholders
    ?top=10
    &sort=name
Authorization: GGL-API-KEY {{token}}
Accept: application/json

###
# @name create
POST {{api}}/cardholders HTTP/1.1
Content-Type: application/json
// a comment line among the headers

{
  \"firstName\": \"Sam\"
}

### Upload
PUT {{api}}/photo
Content-Type: image/png

< ./photo.png

### only a comment
# nothing to send here
";

    #[test]
    fn a_collection_reads_names_variables_headers_and_bodies() {
        let f = parse_http(SAMPLE).unwrap();
        assert_eq!(
            f.variables,
            [
                ("host".to_owned(), "https://cc.local".to_owned()),
                ("api".to_owned(), "{{host}}/api".to_owned())
            ]
        );
        assert_eq!(f.requests.len(), 3);
        let list = &f.requests[0];
        assert_eq!(list.label(), "List cardholders");
        assert_eq!(list.method, "GET");
        assert_eq!(list.url, "{{api}}/cardholders?top=10&sort=name");
        assert_eq!(list.headers.len(), 2);
        assert_eq!(
            list.headers[0],
            ("Authorization".into(), "GGL-API-KEY {{token}}".into())
        );
        assert_eq!(list.body, None);
        assert_eq!(list.line, 5);
        let create = &f.requests[1];
        assert_eq!(create.name.as_deref(), Some("create"));
        assert_eq!(create.url, "{{api}}/cardholders");
        assert_eq!(
            create.headers,
            [("Content-Type".into(), "application/json".into())]
        );
        assert_eq!(
            create.body,
            Some(Body::Text("{\n  \"firstName\": \"Sam\"\n}".into()))
        );
        assert_eq!(f.requests[2].body, Some(Body::File("./photo.png".into())));
    }

    #[test]
    fn a_bare_url_is_a_get_and_crlf_files_read_the_same() {
        let f = parse_http("https://example.com/health\r\n").unwrap();
        assert_eq!(f.requests[0].method, "GET");
        assert_eq!(f.requests[0].url, "https://example.com/health");
        assert_eq!(f.requests[0].label(), "GET https://example.com/health");
        let lower = parse_http("post https://example.com/x\r\nA: b\r\n\r\nhi\r\n").unwrap();
        assert_eq!(lower.requests[0].method, "POST");
        assert_eq!(lower.requests[0].body, Some(Body::Text("hi".into())));
    }

    #[test]
    fn the_cursor_picks_the_request_of_its_block() {
        let f = parse_http(SAMPLE).unwrap();
        let at = |line| request_at(SAMPLE, &f, line);
        // Lines 1-3 are the variables before any `###`: no request there.
        assert_eq!(at(1), None);
        assert_eq!((at(4), at(9), at(10)), (Some(0), Some(0), Some(0)));
        assert_eq!((at(11), at(19)), (Some(1), Some(1)));
        assert_eq!(at(21), Some(2));
        assert_eq!(at(27), None);
    }

    #[test]
    fn broken_lines_name_their_line() {
        let e = parse_http("GET https://x\nnot a header\n").unwrap_err();
        assert_eq!(e.line, 2);
        assert!(e.to_string().starts_with("line 2: expected a header"));
        assert_eq!(parse_http("###\nDELETE\n").unwrap_err().line, 2);
        assert!(parse_http("").unwrap().requests.is_empty());
    }
}
