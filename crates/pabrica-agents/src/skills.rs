//! A one-session Claude plugin holding a task's skill, for sessions in someone else's code.
//!
//! Those run `--restricted`, which loads none of my skills. Passing just the one skill (and the
//! skills it names) with `--plugin-dir` lets the agent run it without opening up anything else.

use std::path::{Path, PathBuf};

/// The plugin's name: its skills are `pabrica:<skill>`.
pub const SKILL_PLUGIN: &str = "pabrica";

/// My Claude skills folder: `$CLAUDE_CONFIG_DIR/skills`, else `~/.claude/skills`.
pub fn skills_root() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        return Some(PathBuf::from(dir).join("skills"));
    }
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|h| PathBuf::from(h).join(".claude").join("skills"))
}

/// Which of `names` the text refers to as `` `name` `` or `/name`.
pub fn named_skills<'a>(text: &str, names: &'a [String]) -> Vec<&'a String> {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    names
        .iter()
        .filter(|n| {
            [format!("`{n}`"), format!("/{n}")].iter().any(|pat| {
                text.match_indices(pat.as_str())
                    .any(|(i, m)| m.ends_with('`') || !text[i + m.len()..].starts_with(word))
            })
        })
        .collect()
}

/// Used when the setting is blank or names a skill that is not there.
const COMMENT_RULES: &str = "Be kind and brief. Say the main point first. When a comment for GitHub is \
longer than 8 lines, put a one-line answer first and the rest inside \
`<details><summary>...</summary>`, with an empty line after the summary.";

/// What Ask Claude is told about writing comments: the text of the skill `setting` names (`/name`),
/// or `setting` itself. The text goes in as it is, as a skill that runs may switch the model.
pub fn comment_rules(setting: &str, root: Option<&Path>) -> String {
    let set = setting.trim();
    let rules = match set.strip_prefix('/') {
        Some(name) => root
            .filter(|_| !name.contains(['/', '\\', '.']))
            .and_then(|r| std::fs::read_to_string(r.join(name).join("SKILL.md")).ok())
            .map(|md| without_frontmatter(&md).trim().to_owned()),
        None => Some(set.to_owned()),
    };
    let rules = rules.filter(|r| !r.is_empty());
    let rules = rules.as_deref().unwrap_or(COMMENT_RULES);
    format!(
        "\n\nHow the person wants comments written. Use this for the wording, length and layout of every \
         draft. Leave out its steps about tools, posting and permission, and the AI footer: pabrica \
         does those.\n<comment-rules>\n{rules}\n</comment-rules>"
    )
}

fn without_frontmatter(md: &str) -> &str {
    let Some(rest) = md.strip_prefix("---") else {
        return md;
    };
    rest.split_once("\n---").map_or(md, |(_, body)| body)
}

/// Builds the plugin in `out`: `skill` plus the skills its own files name directly (not theirs in
/// turn, which would pull in nearly every skill). `None` when `root` has no such skill.
pub fn build_skill_plugin(
    root: &Path,
    skill: &str,
    out: &Path,
) -> std::io::Result<Option<PathBuf>> {
    let skill = skill.trim().trim_start_matches('/');
    let main = root.join(skill);
    if skill.is_empty() || !main.join("SKILL.md").is_file() {
        return Ok(None);
    }
    let others: Vec<String> = std::fs::read_dir(root)?
        .filter_map(Result::ok)
        .filter(|e| e.path().join("SKILL.md").is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n != skill)
        .collect();
    let text: String = std::fs::read_dir(&main)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .collect::<Vec<_>>()
        .join("\n");
    let _ = std::fs::remove_dir_all(out);
    std::fs::create_dir_all(out.join(".claude-plugin"))?;
    std::fs::write(
        out.join(".claude-plugin").join("plugin.json"),
        format!(r#"{{"name":"{SKILL_PLUGIN}","version":"0.0.0"}}"#),
    )?;
    for name in std::iter::once(&skill.to_owned()).chain(named_skills(&text, &others)) {
        copy_dir(&root.join(name), &out.join("skills").join(name))?;
    }
    Ok(Some(out.to_owned()))
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else {
            std::fs::copy(e.path(), target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comment_rules_come_from_a_skill_a_prompt_or_the_built_in_text() {
        let dir = std::env::temp_dir().join(format!("pabrica-rules-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("my-comments")).unwrap();
        let md = "---\nname: my-comments\nmodel: haiku\n---\n\n## Tone\nFold long answers.\n";
        std::fs::write(dir.join("my-comments").join("SKILL.md"), md).unwrap();
        let of = |s: &str| comment_rules(s, Some(&dir));
        assert!(of("/my-comments").contains("<comment-rules>\n## Tone\nFold long answers.\n<"));
        assert!(!of("/my-comments").contains("haiku"));
        assert!(of("Two lines at most.").contains("\nTwo lines at most.\n"));
        for none in ["", "/not-there", "/../my-comments"] {
            assert!(of(none).contains("<details>"), "{none}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_skill_names_others_in_backticks_or_as_a_slash_command() {
        let names: Vec<String> = [
            "show-me",
            "humanizer",
            "pr-review",
            "pr-review-reminder",
            "todo",
        ]
        .map(String::from)
        .into();
        let text =
            "Use a `show-me` visual. Run /humanizer first. See /pr-review-reminder. A todo list.";
        let found: Vec<&str> = named_skills(text, &names)
            .into_iter()
            .map(String::as_str)
            .collect();
        assert_eq!(found, ["show-me", "humanizer", "pr-review-reminder"]);
    }

    #[test]
    fn the_plugin_holds_the_skill_and_the_skills_it_names_but_not_theirs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("skills");
        let skill = |name: &str, body: &str| {
            std::fs::create_dir_all(root.join(name)).unwrap();
            std::fs::write(root.join(name).join("SKILL.md"), body).unwrap();
        };
        skill("pr-summarise", "Apply `humanizer`.");
        std::fs::write(
            root.join("pr-summarise").join("video.md"),
            "A `show-me` diagram.",
        )
        .unwrap();
        skill("humanizer", "See `deep`.");
        skill("show-me", "x");
        skill("deep", "x");
        skill("unrelated", "x");
        let out = dir.path().join("plugin");
        assert_eq!(
            build_skill_plugin(&root, "/pr-summarise", &out).unwrap(),
            Some(out.clone())
        );
        let mut got: Vec<String> = std::fs::read_dir(out.join("skills"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        got.sort();
        assert_eq!(got, ["humanizer", "pr-summarise", "show-me"]);
        assert!(out.join("skills/pr-summarise/video.md").is_file());
        assert!(out.join(".claude-plugin/plugin.json").is_file());
        assert_eq!(build_skill_plugin(&root, "missing", &out).unwrap(), None);
    }
}
