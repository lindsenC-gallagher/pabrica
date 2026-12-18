//! Setup presets: the shareable part of a config (how work flows, not who you are) saved as a
//! YAML file another person can load and tweak. Tokens never live in config, so none leak.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// The top-level keys a preset carries.
pub const PRESET_KEYS: [&str; 5] = [
    "orchestrator",
    "agents",
    "pipelines",
    "repos",
    "notifications",
];

/// The preset part of `config` (a `config.get` value). Drops your own `claude` path.
pub fn preset_of(config: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for key in PRESET_KEYS {
        if let Some(v) = config.get(key) {
            out.insert(key.to_owned(), v.clone());
        }
    }
    if let Some(Value::Object(agents)) = out.get_mut("agents") {
        agents.remove("claude_path");
    }
    Value::Object(out)
}

/// `config`'s preset as YAML, ready to save.
pub fn preset_yaml(config: &Value) -> String {
    serde_saphyr::to_string(&preset_of(config)).unwrap_or_default()
}

/// The `config.patch` that loads a preset file: only its preset keys, merged over yours.
pub fn preset_patch(yaml: &str) -> Result<Value, String> {
    let raw: Value = serde_saphyr::from_str(yaml).map_err(|e| format!("Not a preset file: {e}"))?;
    let patch = preset_of(&raw);
    if patch.as_object().is_none_or(|m| m.is_empty()) {
        return Err(
            "The file has none of: orchestrator, agents, pipelines, repos, notifications.".into(),
        );
    }
    Ok(patch)
}

/// The `.yaml` files in `dir`, sorted by name; none when it does not exist.
pub fn list_presets(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "yaml" || x == "yml"))
        .collect();
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_preset_keeps_how_work_flows_and_leaves_out_who_you_are() {
        let config = json!({
            "app": { "theme": "pabrica-dark" },
            "integrations": { "github": [{ "id": "gh", "host": "github.com" }] },
            "agents": { "chat_model": "opus", "claude_path": "C:/me/claude.exe" },
            "pipelines": { "feature": ["develop"] },
            "repos": [{ "id": "app", "path": "C:/Dev/app" }],
        });
        let p = preset_of(&config);
        assert_eq!(p["agents"], json!({ "chat_model": "opus" }));
        assert!(p.get("app").is_none() && p.get("integrations").is_none());

        let yaml = preset_yaml(&config);
        let patch = preset_patch(&format!("{yaml}\nui: {{ x: 1 }}\n")).unwrap();
        assert_eq!(patch, p, "round trip, extra keys dropped");
        assert!(preset_patch("app: { theme: x }\n").is_err());
        assert!(preset_patch("{ not yaml").is_err());
    }

    #[test]
    fn presets_are_the_yaml_files_in_the_folder() {
        let dir = std::env::temp_dir().join(format!("pabrica-presets-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["b.yaml", "a.yml", "notes.txt"] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        let names: Vec<String> = list_presets(&dir)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a.yml", "b.yaml"]);
        assert!(list_presets(&dir.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
