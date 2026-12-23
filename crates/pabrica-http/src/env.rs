//! `http-client.env.json`: named environments of variables. `$shared` applies to every one.
//! A secret is written as `{ "keystore": "<key>" }` and read from the OS keystore when sent.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The environment whose variables every other one starts from (JetBrains' convention).
pub const SHARED: &str = "$shared";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EnvValue {
    /// A keystore reference; the value itself never sits in the file.
    Secret {
        keystore: String,
    },
    Text(String),
    Number(serde_json::Number),
    Bool(bool),
}

/// One environment's variables.
pub type EnvVars = BTreeMap<String, EnvValue>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Environments(pub BTreeMap<String, EnvVars>);

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("http-client.env.json: {0}")]
pub struct EnvError(pub String);

/// Reads an env file: `{ "dev": { "host": "...", "token": { "keystore": "rest:dev" } } }`.
pub fn parse_env(json: &str) -> Result<Environments, EnvError> {
    serde_json::from_str(json).map_err(|e| {
        EnvError(match e.classify() {
            // The usual message quotes the value, which may be a secret.
            serde_json::error::Category::Data => format!(
                "every environment is a list of names and plain values, at line {}",
                e.line()
            ),
            _ => e.to_string(),
        })
    })
}

impl Environments {
    /// Environment names to pick from, without `$shared`.
    pub fn names(&self) -> Vec<&str> {
        self.0
            .keys()
            .map(String::as_str)
            .filter(|n| *n != SHARED)
            .collect()
    }

    /// `name`'s variables over `$shared`'s; `None` when there is no such environment.
    pub fn vars(&self, name: &str) -> Option<EnvVars> {
        let own = self.0.get(name)?;
        let mut v = self.0.get(SHARED).cloned().unwrap_or_default();
        v.extend(own.clone());
        Some(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environments_merge_over_shared_and_keep_secrets_as_references() {
        let e = parse_env(
            r#"{
                "$shared": { "version": "v2", "timeout": 30 },
                "dev": { "host": "https://dev.local", "token": { "keystore": "rest:dev" } },
                "prod": { "host": "https://prod", "version": "v3", "verbose": false }
            }"#,
        )
        .unwrap();
        assert_eq!(e.names(), ["dev", "prod"]);
        let dev = e.vars("dev").unwrap();
        assert_eq!(dev["version"], EnvValue::Text("v2".into()));
        assert_eq!(
            dev["token"],
            EnvValue::Secret {
                keystore: "rest:dev".into()
            }
        );
        assert_eq!(
            e.vars("prod").unwrap()["version"],
            EnvValue::Text("v3".into())
        );
        assert!(e.vars("nope").is_none());
    }

    #[test]
    fn a_broken_file_names_itself() {
        let err = parse_env("{ \"dev\": [1] }").unwrap_err().to_string();
        assert!(err.starts_with("http-client.env.json: "), "{err}");
        for bad in [
            r#"{ "dev": "marker-1" }"#,
            r#"{ "dev": { "a": ["marker-1"] } }"#,
        ] {
            let err = parse_env(bad).unwrap_err().to_string();
            assert!(err.contains("line 1") && !err.contains("marker"), "{err}");
        }
    }
}
