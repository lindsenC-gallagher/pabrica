//! Filling in `{{variables}}`: file variables first, then the chosen environment. A secret is
//! read from the keystore only here, as the request is about to go.

use crate::{Body, Dynamic, EnvValue, EnvVars, Request};

/// A request ready to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Body>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    #[error("unknown variables: {}", .0.join(", "))]
    Unknown(Vec<String>),
    #[error("the secret {0} is not in the keystore")]
    MissingSecret(String),
    #[error("variables refer to each other in a loop: {0}")]
    Loop(String),
    #[error(
        "a keystore secret or a {{{{$...}}}} value cannot be part of the address before the path: write the host as text"
    )]
    HostNotPlain,
}

/// How deep variables may refer to variables.
const MAX_DEPTH: usize = 10;
/// Variable text filled in for one request, so a file whose variables multiply cannot hang pabrica.
const MAX_FILLED: usize = 16 * 1024 * 1024;

/// Where a name gets its value: `$` names are dynamic, then the file, then the environment.
pub(crate) enum Found<'a> {
    Dynamic,
    File(&'a str),
    Env(&'a EnvValue),
}

pub(crate) fn find<'a>(
    name: &str,
    file: &'a [(String, String)],
    env: &'a EnvVars,
) -> Option<Found<'a>> {
    if name.starts_with('$') {
        return Some(Found::Dynamic);
    }
    // The last definition in the file wins, as when reading it top to bottom.
    match file.iter().rev().find(|(n, _)| n == name) {
        Some((_, v)) => Some(Found::File(v)),
        None => env.get(name).map(Found::Env),
    }
}

pub(crate) struct Scope<'a> {
    file: &'a [(String, String)],
    env: &'a EnvVars,
    secret: &'a dyn Fn(&str) -> Option<String>,
    dynamic: &'a Dynamic<'a>,
    pub(crate) unknown: Vec<String>,
    filled: usize,
    /// Stands in for each dynamic value, to see where they end up.
    mark: Option<char>,
}

impl<'a> Scope<'a> {
    pub(crate) fn new(
        file: &'a [(String, String)],
        env: &'a EnvVars,
        secret: &'a dyn Fn(&str) -> Option<String>,
        dynamic: &'a Dynamic<'a>,
    ) -> Self {
        Self {
            file,
            env,
            secret,
            dynamic,
            unknown: Vec::new(),
            filled: 0,
            mark: None,
        }
    }

    pub(crate) fn value(
        &mut self,
        name: &str,
        depth: usize,
    ) -> Result<Option<String>, ResolveError> {
        if depth > MAX_DEPTH || self.filled > MAX_FILLED {
            return Err(ResolveError::Loop(name.to_owned()));
        }
        Ok(match find(name, self.file, self.env) {
            None => None,
            Some(Found::Dynamic) => {
                let v = self.dynamic.value(name);
                match self.mark {
                    Some(m) => v.map(|_| m.to_string()),
                    None => v,
                }
            }
            Some(Found::File(v)) => Some(self.fill(v, depth + 1)?),
            Some(Found::Env(EnvValue::Text(t))) => Some(self.fill(t, depth + 1)?),
            Some(Found::Env(EnvValue::Number(n))) => Some(n.to_string()),
            Some(Found::Env(EnvValue::Bool(b))) => Some(b.to_string()),
            Some(Found::Env(EnvValue::Secret { keystore })) => Some(
                (self.secret)(keystore)
                    .ok_or_else(|| ResolveError::MissingSecret(keystore.clone()))?,
            ),
        })
    }

    fn fill(&mut self, text: &str, depth: usize) -> Result<String, ResolveError> {
        if depth > 0 {
            self.filled += text.len() + 1;
        }
        let mut out = String::with_capacity(text.len());
        let mut from = 0;
        for (range, name) in crate::placeholders(text) {
            out.push_str(&text[from..range.start]);
            match self.value(name, depth)? {
                Some(v) => out.push_str(&v),
                None => {
                    if !self.unknown.iter().any(|u| u == name) {
                        self.unknown.push(name.to_owned());
                    }
                }
            }
            from = range.end;
        }
        out.push_str(&text[from..]);
        Ok(out)
    }
}

/// Whether the host ends before the first secret or dynamic value in the URL, so a secret such as
/// `evil.example/` in `https://{{secret}}@host/` cannot send the request somewhere the file does
/// not show. An import names each host too, and it could not name one that changes per send.
fn host_is_plain(
    req: &Request,
    file_vars: &[(String, String)],
    env: &EnvVars,
    dynamic: &Dynamic,
) -> Result<bool, ResolveError> {
    // A private-use character: one already in the URL only makes this stricter.
    const MARK: char = '\u{f8ff}';
    let mark = |_: &str| Some(MARK.to_string());
    let mut scope = Scope::new(file_vars, env, &mark, dynamic);
    scope.mark = Some(MARK);
    let url = scope.fill(&req.url, 0)?;
    let Some((before, _)) = url.split_once(MARK) else {
        return Ok(true);
    };
    let Some((scheme, rest)) = before.split_once("://") else {
        return Ok(false);
    };
    let host = rest.find(['/', '\\', '?', '#']).map(|end| &rest[..end]);
    // Tabs and line ends are dropped from a URL, so they would move where the host ends.
    let plain =
        |h: &str| !h.is_empty() && !h.contains(|c: char| c.is_whitespace() || c.is_control());
    let web = ["http", "https"]
        .iter()
        .any(|s| scheme.eq_ignore_ascii_case(s));
    Ok(web && host.is_some_and(plain))
}

/// Fills every `{{name}}` in the URL, headers and inline body. `secret` reads a keystore key;
/// `dynamic` makes `{{$uuid}}` and the other `$` names.
pub fn resolve(
    req: &Request,
    file_vars: &[(String, String)],
    env: &EnvVars,
    secret: &dyn Fn(&str) -> Option<String>,
    dynamic: &Dynamic,
) -> Result<Resolved, ResolveError> {
    let mut s = Scope::new(file_vars, env, secret, dynamic);
    let url = s.fill(&req.url, 0)?;
    if !host_is_plain(req, file_vars, env, dynamic)? {
        return Err(ResolveError::HostNotPlain);
    }
    let mut headers = Vec::with_capacity(req.headers.len());
    for (k, v) in &req.headers {
        headers.push((s.fill(k, 0)?, s.fill(v, 0)?));
    }
    let body = match &req.body {
        Some(Body::Text(t)) => Some(Body::Text(s.fill(t, 0)?)),
        Some(Body::File(p)) => Some(Body::File(s.fill(p, 0)?)),
        None => None,
    };
    if !s.unknown.is_empty() {
        return Err(ResolveError::Unknown(s.unknown));
    }
    Ok(Resolved {
        method: req.method.clone(),
        url,
        headers,
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{parse_env, parse_http};

    const FILE: &str = "@api = {{host}}/api/{{ version }}
### one
POST {{api}}/items?debug={{verbose}}&n={{timeout}}
Authorization: Bearer {{token}}

{\"by\": \"{{user}}\"}
";

    fn env() -> EnvVars {
        parse_env(
            r#"{ "dev": { "host": "https://dev.local", "version": "v2", "token": { "keystore": "rest:dev" },
                 "user": "sam", "verbose": true, "timeout": 30 } }"#,
        )
        .unwrap()
        .vars("dev")
        .unwrap()
    }

    fn keystore(k: &str) -> Option<String> {
        (k == "rest:dev").then(|| "s3cret".to_owned())
    }

    fn seven() -> u128 {
        7
    }

    /// 1970-01-01, and dice that always roll 7.
    fn dy() -> Dynamic<'static> {
        Dynamic {
            now_ms: 0,
            local_offset_s: 0,
            random: &seven,
        }
    }

    #[test]
    fn dollar_names_are_made_at_send_time_and_unknown_ones_are_errors() {
        let f = parse_http(
            "@id = {{$guid}}\nPOST https://x/{{id}}?at={{$timestamp 1 d}}&n={{ $randomInt 5 10 }}\n",
        )
        .unwrap();
        let r = resolve(
            &f.requests[0],
            &f.variables,
            &EnvVars::new(),
            &keystore,
            &dy(),
        )
        .unwrap();
        assert_eq!(
            r.url,
            "https://x/00000000-0000-4000-8000-000000000007?at=86400&n=7"
        );
        let f = parse_http("GET https://x/{{$processEnv HOME}}\n").unwrap();
        let e = resolve(&f.requests[0], &[], &EnvVars::new(), &keystore, &dy()).unwrap_err();
        assert_eq!(e.to_string(), "unknown variables: $processEnv HOME");
    }

    #[test]
    fn variables_fill_from_the_file_then_the_environment_and_the_keystore() {
        let f = parse_http(FILE).unwrap();
        let r = resolve(&f.requests[0], &f.variables, &env(), &keystore, &dy()).unwrap();
        assert_eq!(r.url, "https://dev.local/api/v2/items?debug=true&n=30");
        assert_eq!(r.headers[0].1, "Bearer s3cret");
        assert_eq!(r.body, Some(Body::Text("{\"by\": \"sam\"}".into())));
    }

    #[test]
    fn a_file_variable_wins_over_the_environment() {
        let f = parse_http("@user = alex\n@version = v9\nGET https://x/{{version}}/{{user}}\n")
            .unwrap();
        let r = resolve(&f.requests[0], &f.variables, &env(), &keystore, &dy()).unwrap();
        assert_eq!(r.url, "https://x/v9/alex");
    }

    #[test]
    fn unknown_names_missing_secrets_and_loops_are_errors() {
        let f = parse_http(FILE).unwrap();
        let none = EnvVars::new();
        let e = resolve(&f.requests[0], &f.variables, &none, &keystore, &dy()).unwrap_err();
        assert_eq!(
            e.to_string(),
            "unknown variables: host, version, verbose, timeout, token, user"
        );
        let e = resolve(&f.requests[0], &f.variables, &env(), &|_| None, &dy()).unwrap_err();
        assert_eq!(e, ResolveError::MissingSecret("rest:dev".into()));
        let looped = parse_http("@a = {{b}}\n@b = {{a}}\nGET https://x/{{a}}\n").unwrap();
        let e = resolve(
            &looped.requests[0],
            &looped.variables,
            &none,
            &keystore,
            &dy(),
        )
        .unwrap_err();
        assert!(matches!(e, ResolveError::Loop(_)), "{e}");
    }

    #[test]
    fn variables_that_multiply_stop_instead_of_hanging() {
        let mut t = "@a0 = x\n".to_owned();
        for i in 1..9 {
            t += &format!("@a{i} = {}\n", format!("{{{{a{}}}}}", i - 1).repeat(50));
        }
        let f = parse_http(&(t + "GET https://x/{{a8}}\n")).unwrap();
        let e = resolve(
            &f.requests[0],
            &f.variables,
            &EnvVars::new(),
            &keystore,
            &dy(),
        );
        assert!(matches!(e, Err(ResolveError::Loop(_))));
    }

    #[test]
    fn a_secret_fills_the_path_and_query_but_never_the_host() {
        let go = |url: &str| {
            let f = parse_http(&format!("@later = https://x{{{{$guid}}}}\nGET {url}\n")).unwrap();
            resolve(&f.requests[0], &f.variables, &env(), &keystore, &dy())
        };
        for ok in [
            "https://x.example/{{token}}",
            "HTTPS://x.example?t={{token}}",
            "{{host}}/{{token}}",
            "https://me@x.example:8443/{{token}}",
            "https://x.example/{{$guid}}?at={{$timestamp}}",
        ] {
            assert!(go(ok).is_ok(), "{ok}");
        }
        for bad in [
            "{{token}}",
            "{{token}}://x.example/",
            "https://{{token}}/",
            "https://{{token}}@x.example/",
            "https://me:{{token}}@x.example/",
            "https://x.example{{token}}",
            "https://x.example:{{token}}/",
            "https:{{token}}//x.example/",
            "https:///{{token}}",
            "x.example/{{token}}",
            "https://{{$randomInt 1 9}}.x.example/",
            "https://x.example:{{$timestamp}}/",
            "https://{{$guid}}@x.example/{{token}}",
            "{{later}}/",
        ] {
            assert_eq!(go(bad), Err(ResolveError::HostNotPlain), "{bad}");
        }
    }

    #[test]
    fn unclosed_braces_stay_as_written() {
        let f = parse_http("GET https://x/{{oops\n").unwrap();
        let r = resolve(&f.requests[0], &[], &EnvVars::new(), &keystore, &dy()).unwrap();
        assert_eq!(r.url, "https://x/{{oops");
    }
}
