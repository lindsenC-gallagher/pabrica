//! Which changed files of a PR are specs, and which are translations nobody reads.

use serde::{Deserialize, Serialize};

/// One file's part of a unified diff.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffFile {
    pub path: String,
    pub added: u32,
    pub removed: u32,
    /// Its hunks, as the diff has them.
    pub text: String,
}

/// A unified diff split per file.
pub fn diff_files(diff: &str) -> Vec<DiffFile> {
    let mut out: Vec<DiffFile> = Vec::new();
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let path = rest.rsplit_once(" b/").map_or(rest, |(_, b)| b).to_owned();
            out.push(DiffFile {
                path,
                added: 0,
                removed: 0,
                text: String::new(),
            });
            continue;
        }
        let Some(f) = out.last_mut() else { continue };
        if line.starts_with("+++") || line.starts_with("---") {
            continue;
        }
        if line.starts_with('+') {
            f.added += 1;
        } else if line.starts_with('-') {
            f.removed += 1;
        }
        f.text.push_str(line);
        f.text.push('\n');
    }
    out
}

/// A spec the PR changes: docs and specs folders, ADRs, OpenAPI files, feature files and
/// spec-kit's `specs/<feature>/` files.
pub fn is_spec_file(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    let name = p.rsplit('/').next().unwrap_or(&p);
    let in_dir = |d: &str| p.starts_with(&format!("{d}/")) || p.contains(&format!("/{d}/"));
    let doc = name.ends_with(".md")
        && (in_dir("docs")
            || in_dir("specs")
            || in_dir("adr")
            || in_dir("adrs")
            || in_dir("decisions"));
    let api = (name.starts_with("openapi") || name.starts_with("swagger"))
        && [".yaml", ".yml", ".json"].iter().any(|e| name.ends_with(e));
    doc || api || name.ends_with(".feature") || in_dir("specs") && name == "spec.md"
}

/// The file's locale from its path, for a `.po` file: `fr` in `locales/fr/messages.po` or
/// `messages.fr.po`. `None` for a source catalogue.
pub fn po_locale(path: &str) -> Option<String> {
    if !path.to_ascii_lowercase().ends_with(".po") {
        return None;
    }
    let parts: Vec<&str> = path.split('/').collect();
    let file = parts.last()?;
    let stem = &file[..file.len() - 3];
    let last = stem.rsplit('.').next().unwrap_or(stem);
    let named = ["messages", "strings", "default"];
    if is_locale(last) && !named.contains(&last.to_ascii_lowercase().as_str()) {
        return Some(last.to_owned());
    }
    let n = parts.len();
    let dir = parts.get(n.checked_sub(2)?)?;
    let above = n
        .checked_sub(3)
        .and_then(|i| parts.get(i))
        .map(|s| s.to_ascii_lowercase());
    let locale_dirs = [
        "locale",
        "locales",
        "i18n",
        "translation",
        "translations",
        "lang",
        "languages",
    ];
    (is_locale(dir) && above.is_some_and(|a| locale_dirs.contains(&a.as_str())))
        .then(|| (*dir).to_owned())
}

fn is_locale(s: &str) -> bool {
    let mut parts = s.split(['-', '_']);
    let lang = parts.next().unwrap_or_default();
    (2..=3).contains(&lang.len())
        && lang.chars().all(|c| c.is_ascii_alphabetic())
        && parts.all(|p| (2..=8).contains(&p.len()) && p.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// A translation nobody reviews: a non-English `.po`, or a pseudo-locale generated from the source.
pub fn is_foreign_po(path: &str) -> bool {
    po_locale(path).is_some_and(|l| {
        let l = l.to_ascii_lowercase().replace('_', "-");
        let pseudo = ["en-xa", "en-xb", "ar-xb"].contains(&l.as_str()) || l.starts_with("qps-ploc");
        !(l == "en" || l.starts_with("en-")) || pseudo
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_diff_splits_per_file_with_counts() {
        let d = "diff --git a/docs/a.md b/docs/a.md\n--- a/docs/a.md\n+++ b/docs/a.md\n@@ -1 +1,2 @@\n-old\n+new\n+more\ndiff --git a/src/x.rs b/src/x.rs\n+++ b/src/x.rs\n+fn x() {}\n";
        let f = diff_files(d);
        assert_eq!(f.len(), 2);
        assert_eq!(
            (f[0].path.as_str(), f[0].added, f[0].removed),
            ("docs/a.md", 2, 1)
        );
        assert!(f[0].text.starts_with("@@"));
        assert_eq!(f[1].path, "src/x.rs");
    }

    #[test]
    fn spec_files_are_docs_specs_openapi_and_features() {
        for p in [
            "docs/specs/chat.md",
            "specs/login/spec.md",
            "api/openapi.yaml",
            "e2e/login.feature",
            "x/docs/adr/0001.md",
        ] {
            assert!(is_spec_file(p), "{p}");
        }
        for p in ["README.md", "src/docs.rs", "package.json"] {
            assert!(!is_spec_file(p), "{p}");
        }
    }

    #[test]
    fn foreign_po_files_are_found_by_name_or_folder() {
        assert_eq!(po_locale("locales/fr/messages.po").as_deref(), Some("fr"));
        assert_eq!(po_locale("src/messages.de-DE.po").as_deref(), Some("de-DE"));
        assert_eq!(po_locale("src/messages.po"), None);
        assert!(is_foreign_po("locales/fr/messages.po"));
        assert!(is_foreign_po("i18n/en-XA/strings.po"), "pseudo-locale");
        assert!(!is_foreign_po("locales/en/messages.po"));
        assert!(!is_foreign_po("src/fr.rs"));
    }
}
