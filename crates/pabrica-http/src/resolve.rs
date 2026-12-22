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
}

/// How deep variables may refer to variables.
const MAX_DEPTH: usize = 10;

struct Scope<'a> {
    file: &'a [(String, String)],
    env: &'a EnvVars,
    secret: &'a dyn Fn(&str) -> Option<String>,
    dynamic: &'a Dynamic<'a>,
    unknown: Vec<String>,
}

impl Scope<'_> {
    fn value(&mut self, name: &str, depth: usize) -> Result<Option<String>, ResolveError> {
        if depth > MAX_DEPTH {
            return Err(ResolveError::Loop(name.to_owned()));
        }
        if name.starts_with('$') {
            return Ok(self.dynamic.value(name));
        }
        // The last definition in the file wins, as when reading it top to bottom.
        if let Some((_, v)) = self.file.iter().rev().find(|(n, _)| n == name) {
            return self.fill(v, depth + 1).map(Some);
        }
        Ok(match self.env.get(name) {
            None => None,
            Some(EnvValue::Text(t)) => Some(self.fill(t, depth + 1)?),
            Some(EnvValue::Number(n)) => Some(n.to_string()),
            Some(EnvValue::Bool(b)) => Some(b.to_string()),
            Some(EnvValue::Secret { keystore }) => Some(
                (self.secret)(keystore)
                    .ok_or_else(|| ResolveError::MissingSecret(keystore.clone()))?,
            ),
        })
    }

    fn fill(&mut self, text: &str, depth: usize) -> Result<String, ResolveError> {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(start) = rest.find("{{") {
            let Some(len) = rest[start + 2..].find("}}") else {
                break;
            };
            out.push_str(&rest[..start]);
            let name = rest[start + 2..start + 2 + len].trim();
            match self.value(name, depth)? {
                Some(v) => out.push_str(&v),
                None => {
                    if !self.unknown.iter().any(|u| u == name) {
                        self.unknown.push(name.to_owned());
                    }
                }
            }
            rest = &rest[start + 2 + len + 2..];
        }
        out.push_str(rest);
        Ok(out)
    }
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
    let mut s = Scope {
        file: file_vars,
        env,
        secret,
        dynamic,
        unknown: Vec::new(),
    };
    let url = s.fill(&req.url, 0)?;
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
    fn unclosed_braces_stay_as_written() {
        let f = parse_http("GET https://x/{{oops\n").unwrap();
        let r = resolve(&f.requests[0], &[], &EnvVars::new(), &keystore, &dy()).unwrap();
        assert_eq!(r.url, "https://x/{{oops");
    }
}
