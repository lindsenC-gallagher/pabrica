//! The matrix part of a Verify matrix task's prompt: one line per environment and screen size.

use std::fmt::Write;
use std::path::Path;

use pabrica_core::{VerifyEnvironment, verify_secret_var};

/// Lists every environment × screen size cell, where its screenshot goes and how to report it.
pub fn with_verify_matrix(prompt: String, envs: &[VerifyEnvironment], dir: &Path) -> String {
    let mut p = prompt;
    let _ = writeln!(p, "\n## Verify matrix\n");
    for env in envs {
        let version = match env.product_version.trim() {
            "" => String::new(),
            v => format!(", version {v}"),
        };
        let _ = writeln!(
            p,
            "### {} ({}{version})\n",
            env.name,
            env.deployment.label()
        );
        if !env.url.trim().is_empty() {
            let _ = writeln!(p, "- Address: {}", env.url.trim());
        }
        if let Some(user) = env.username.as_deref().filter(|u| !u.trim().is_empty()) {
            let _ = writeln!(p, "- Log on as: {}", user.trim());
            let _ = writeln!(
                p,
                "- Password: in the `{}` environment variable. Never print, log or save it.",
                verify_secret_var(&env.name)
            );
        }
        if let Some(notes) = env.notes.as_deref().filter(|n| !n.trim().is_empty()) {
            let _ = writeln!(p, "- Notes: {}", notes.trim());
        }
        for vp in env.viewports_or_default() {
            let shot = dir.join(format!(
                "{}--{}.png",
                file_part(&env.name),
                file_part(&vp.name)
            ));
            let _ = writeln!(
                p,
                "- [ ] {} at {}×{}: screenshot to `{}`",
                vp.name,
                vp.width,
                vp.height,
                shot.display()
            );
        }
        let _ = writeln!(p);
    }
    let _ = write!(
        p,
        "Save every file in `{}`, creating it if needed. It is the one place outside your working folder you may write to.\n\n\
         For each cell, add an `artifact.add` with `\"kind\":\"verdict\"`, a title like `<environment> / <size>: pass`, \
         `path` set to the screenshot, and `content_md` holding a one-line note and then this block:\n\n\
         ```json\n{{\"environment\":\"<environment name>\",\"viewport\":\"<size name>\",\"verdict\":\"pass\",\"note\":\"<what you saw>\"}}\n```\n\n\
         `verdict` is `pass`, `fail` or `blocked`. Use the names exactly as written above.\n",
        dir.display()
    );
    p
}

/// A name made safe for a file name: letters, digits, `.` and `-`; the rest become `_`.
fn file_part(name: &str) -> String {
    name.chars()
        .map(
            |c| match c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                true => c,
                false => '_',
            },
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_core::{Deployment, Viewport};

    fn envs() -> Vec<VerifyEnvironment> {
        vec![
            VerifyEnvironment {
                name: "CC 9.30".into(),
                product_version: "9.30".into(),
                deployment: Deployment::Onprem,
                url: "https://cc930.local".into(),
                username: Some("tester".into()),
                notes: Some("Use the Doors site.".into()),
                viewports: vec![
                    Viewport::new("Phone", 390, 844),
                    Viewport::new("4K", 3840, 2160),
                ],
            },
            VerifyEnvironment {
                name: "Cloud".into(),
                deployment: Deployment::Cloud,
                url: "https://cloud.example".into(),
                ..Default::default()
            },
        ]
    }

    #[test]
    fn every_environment_and_size_gets_a_cell_with_its_screenshot() {
        let dir = Path::new("data").join("evidence").join("R1").join("verify");
        let p = with_verify_matrix("# Task".into(), &envs(), &dir);
        assert!(p.contains("### CC 9.30 (on-prem, version 9.30)"), "{p}");
        assert!(p.contains("- Address: https://cc930.local"), "{p}");
        assert!(p.contains("- Log on as: tester"), "{p}");
        assert!(p.contains("PABRICA_VERIFY_SECRET_CC_9_30"), "{p}");
        assert!(p.contains("- Notes: Use the Doors site."), "{p}");
        let shot = dir.join("CC_9.30--Phone.png").display().to_string();
        assert!(
            p.contains(&format!("- [ ] Phone at 390×844: screenshot to `{shot}`")),
            "{p}"
        );
        assert!(p.contains("- [ ] 4K at 3840×2160"), "{p}");
        // Cloud lists no sizes, so it gets the three defaults, and has no password.
        let cloud = p.split("### Cloud").nth(1).unwrap_or_default();
        assert!(cloud.starts_with(" (cloud)"), "{cloud}");
        assert_eq!(cloud.matches("- [ ] ").count(), 3, "{cloud}");
        assert!(!cloud.contains("Password"), "{cloud}");
        assert!(p.contains("\"kind\":\"verdict\""), "{p}");
        assert!(p.contains(&dir.display().to_string()), "{p}");
    }

    #[test]
    fn the_verify_brief_asks_for_one_verdict_per_cell() {
        let b = crate::kind_brief(pabrica_core::TaskKind::VerifyMatrix).unwrap_or_default();
        assert!(b.contains("one `verdict` artifact per cell"), "{b}");
        assert!(b.contains("`blocked`"), "{b}");
    }
}
