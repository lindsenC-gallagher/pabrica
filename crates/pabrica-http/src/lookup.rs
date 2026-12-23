//! Where a `{{name}}` comes from and what it fills in to, with every secret left out. It uses
//! `resolve`'s own rules, so what the editor says and what is sent never disagree.

use crate::resolve::{Found, Scope, find};
use crate::{Dynamic, EnvValue, EnvVars, Environments, ResolveError, SHARED};

/// Shown in place of a secret.
pub const HIDDEN: &str = "••••••";

/// Where a variable gets its value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Made when sent, such as `$guid`.
    Dynamic,
    File,
    /// The environment that sets it, `$shared` included.
    Env(String),
    Keystore {
        env: String,
        key: String,
        /// Unknown until the keystore has answered.
        set: Option<bool>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Explained {
    pub origin: Origin,
    /// Filled in as a send would, with [`HIDDEN`] for each secret. An error is why a send fails.
    pub value: Result<String, ResolveError>,
    /// A plain value that looks like a secret, so `value` hides it too.
    pub plain_secret: bool,
}

/// What the editor knows about variables: the file's own, the environments and the one picked.
pub struct Variables<'a> {
    pub file: &'a [(String, String)],
    pub envs: &'a Environments,
    pub env: Option<&'a str>,
    /// Whether a keystore key is set, when known.
    pub is_set: &'a dyn Fn(&str) -> Option<bool>,
}

impl Variables<'_> {
    fn env_vars(&self) -> EnvVars {
        self.env.and_then(|e| self.envs.vars(e)).unwrap_or_default()
    }

    fn origin(&self, name: &str, vars: &EnvVars) -> Option<Origin> {
        Some(match find(name, self.file, vars)? {
            Found::Dynamic => Origin::Dynamic,
            Found::File(_) => Origin::File,
            Found::Env(v) => {
                let env = self.env.unwrap_or(SHARED);
                let own = self.envs.0.get(env).is_some_and(|e| e.contains_key(name));
                let env = if own { env } else { SHARED }.to_owned();
                match v {
                    EnvValue::Secret { keystore } => Origin::Keystore {
                        env,
                        key: keystore.clone(),
                        set: (self.is_set)(keystore),
                    },
                    _ => Origin::Env(env),
                }
            }
        })
    }

    /// What `{{name}}` is; `None` when nothing defines it.
    pub fn explain(&self, name: &str, dynamic: &Dynamic) -> Option<Explained> {
        let mut env = self.env_vars();
        let origin = self.origin(name, &env)?;
        let plain_secret = match find(name, self.file, &env)? {
            Found::File(v) => looks_secret(name, v),
            Found::Env(EnvValue::Text(v)) => looks_secret(name, v),
            _ => false,
        };
        // Hidden before anything is filled in, so one inside another value stays hidden too.
        let mut file = self.file.to_vec();
        for (n, v) in &mut file {
            if looks_secret(n, v) {
                *v = HIDDEN.to_owned();
            }
        }
        for (n, v) in &mut env {
            if matches!(v, EnvValue::Text(t) if looks_secret(n, t)) {
                *v = EnvValue::Text(HIDDEN.to_owned());
            }
        }
        let secret = |k: &str| ((self.is_set)(k) != Some(false)).then(|| HIDDEN.to_owned());
        let mut scope = Scope::new(&file, &env, &secret, dynamic);
        let value = match scope.value(name, 0) {
            Err(e) => Err(e),
            Ok(_) if !scope.unknown.is_empty() => Err(ResolveError::Unknown(scope.unknown)),
            Ok(None) => return None,
            Ok(Some(v)) => Ok(v),
        };
        Some(Explained {
            origin,
            value,
            plain_secret,
        })
    }

    /// Every name the file and the environment define, with where a send would take it from.
    pub fn names(&self) -> Vec<(String, Origin)> {
        let vars = self.env_vars();
        let mut names: Vec<&String> = Vec::new();
        for n in self.file.iter().map(|(n, _)| n).chain(vars.keys()) {
            if !names.contains(&n) {
                names.push(n);
            }
        }
        names
            .into_iter()
            .filter_map(|n| Some((n.clone(), self.origin(n, &vars)?)))
            .collect()
    }
}

/// Whether a plain value looks like a secret, by its name or its own form. `{{name}}` parts are
/// left out first, so `Bearer {{token}}` is not one.
pub fn looks_secret(name: &str, value: &str) -> bool {
    let mut own = String::new();
    let mut from = 0;
    for (r, _) in crate::placeholders(value) {
        own.push_str(&value[from..r.start]);
        from = r.end;
    }
    own.push_str(&value[from..]);
    let own = own.trim();
    let (scheme, token) = match own.split_once(' ') {
        Some((s, t)) if s.eq_ignore_ascii_case("bearer") || s.eq_ignore_ascii_case("basic") => {
            (true, t.trim())
        }
        _ => (false, own),
    };
    if token.is_empty()
        || ["bearer", "basic"]
            .iter()
            .any(|s| own.eq_ignore_ascii_case(s))
        || token == HIDDEN
    {
        return false;
    }
    if scheme || pabrica_core::secret_value(token) {
        return true;
    }
    if let Some((_, rest)) = token.split_once("://") {
        // `https://user:password@host`.
        let host = rest.split(['/', '?']).next().unwrap_or(rest);
        return host.split_once('@').is_some_and(|(u, _)| u.contains(':'));
    }
    let words = words(name);
    let last = words.last().map_or("", String::as_str);
    match last {
        "token" | "password" | "passwd" | "pwd" | "secret" | "apikey" | "passphrase" => true,
        "key" => !words.iter().any(|w| w == "public"),
        _ => false,
    }
}

/// `clientSecret`, `client_secret` and `client-secret` as `client`, `secret`.
fn words(name: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut lower = false;
    for c in name.chars() {
        let new = !c.is_alphanumeric() || (lower && c.is_uppercase());
        if new && out.last().is_some_and(|w| !w.is_empty()) {
            out.push(String::new());
        }
        lower = c.is_lowercase() || c.is_numeric();
        if c.is_alphanumeric()
            && let Some(w) = out.last_mut()
        {
            w.extend(c.to_lowercase());
        }
    }
    out.retain(|w| !w.is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{parse_env, variables};

    const ENVS: &str = r#"{
        "$shared": { "version": "v2", "host": "https://shared" },
        "dev": { "host": "https://dev", "token": { "keystore": "rest:dev" },
                 "old": { "keystore": "rest:gone" }, "password": "hunter2", "n": 3 }
    }"#;
    const FILE: &str = "@api = {{host}}/{{version}}
@version = v3
@auth = Bearer {{token}}
@login = sam:{{password}}
@bad = {{nope}}
@gone = {{old}}
@loop = {{loop}}
";

    fn seven() -> u128 {
        7
    }

    fn explain(name: &str) -> Option<Explained> {
        let (file, envs) = (variables(FILE), parse_env(ENVS).unwrap());
        let v = Variables {
            file: &file,
            envs: &envs,
            env: Some("dev"),
            is_set: &|k| Some(k == "rest:dev"),
        };
        let dynamic = Dynamic {
            now_ms: 0,
            local_offset_s: 0,
            random: &seven,
        };
        v.explain(name, &dynamic)
    }

    #[test]
    fn a_variable_says_where_it_is_from_and_what_a_send_would_use() {
        let e = explain("api").unwrap();
        assert_eq!(e.origin, Origin::File);
        assert_eq!(
            e.value,
            Ok("https://dev/v3".into()),
            "the file's version wins"
        );
        assert_eq!(explain("host").unwrap().origin, Origin::Env("dev".into()));
        assert_eq!(explain("n").unwrap().value, Ok("3".into()));
        assert_eq!(explain("$timestamp").unwrap().value, Ok("0".into()));
        assert_eq!(explain("nope"), None);
        assert_eq!(explain("$nope"), None);
        assert_eq!(
            explain("bad").unwrap().value,
            Err(ResolveError::Unknown(vec!["nope".into()]))
        );
        assert!(matches!(
            explain("loop").unwrap().value,
            Err(ResolveError::Loop(_))
        ));
    }

    #[test]
    fn a_secret_only_says_whether_it_is_set_even_inside_another_value() {
        let e = explain("token").unwrap();
        let set = |env: &str, key: &str, set| Origin::Keystore {
            env: env.into(),
            key: key.into(),
            set: Some(set),
        };
        assert_eq!(e.origin, set("dev", "rest:dev", true));
        assert_eq!(e.value, Ok(HIDDEN.into()));
        assert_eq!(
            explain("auth").unwrap().value,
            Ok(format!("Bearer {HIDDEN}"))
        );
        assert_eq!(
            explain("old").unwrap().origin,
            set("dev", "rest:gone", false)
        );
        let missing = Err(ResolveError::MissingSecret("rest:gone".into()));
        assert_eq!(explain("gone").unwrap().value, missing);
        // One written in plain text is hidden too.
        let plain = explain("password").unwrap();
        assert!(plain.plain_secret);
        for name in ["password", "login"] {
            assert!(!format!("{:?}", explain(name)).contains("hunter2"));
        }
    }

    #[test]
    fn a_plain_value_is_a_secret_by_its_name_or_its_form() {
        for (n, v) in [
            ("token", "abc"),
            ("clientSecret", "abc"),
            ("api_key", "abc"),
            ("API-KEY", "abc"),
            ("x", "ghp_abcdefgh"),
            ("x", "Bearer abc"),
            ("x", "eyJhbGciOiJI.eyJzdWIi.c2ln"),
            ("x", "https://sam:pw@host/a"),
        ] {
            assert!(looks_secret(n, v), "{n}={v}");
        }
        for (n, v) in [
            ("token", ""),
            ("token", "{{other}}"),
            ("auth", "Bearer {{token}}"),
            ("tokenUrl", "https://x/token"),
            ("token_url", "abc"),
            ("publicKey", "abc"),
            ("keyboard", "abc"),
            ("host", "https://x/a@b:c"),
        ] {
            assert!(!looks_secret(n, v), "{n}={v}");
        }
    }
}
