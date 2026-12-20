//! Verify matrix: test environments × screen sizes, and the verdicts a `VerifyMatrix` task reports.

use serde::{Deserialize, Serialize};

use crate::{Artifact, ArtifactKind, SecretKey};

/// One place to check a change on: a product version, cloud or on-prem, and the screen sizes to try.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VerifyEnvironment {
    pub name: String,
    /// The product version it runs, e.g. a Command Centre version.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub product_version: String,
    pub deployment: Deployment,
    /// The web client or server address.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// The login name, when it needs one. Its password is in the keystore, see [`verify_secret_key`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// Anything the agent needs to know: how to log on, what to avoid.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub viewports: Vec<Viewport>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Deployment {
    Cloud,
    #[default]
    Onprem,
}

impl Deployment {
    pub fn label(self) -> &'static str {
        match self {
            Deployment::Cloud => "cloud",
            Deployment::Onprem => "on-prem",
        }
    }
}

/// A device or screen size, in CSS pixels.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Viewport {
    pub name: String,
    pub width: u32,
    pub height: u32,
}

impl Viewport {
    pub fn new(name: &str, width: u32, height: u32) -> Self {
        Self {
            name: name.into(),
            width,
            height,
        }
    }
}

/// What an environment checks when it lists no sizes: a phone, a laptop and a 4K screen.
pub fn default_viewports() -> Vec<Viewport> {
    vec![
        Viewport::new("Phone", 390, 844),
        Viewport::new("Laptop", 1366, 768),
        Viewport::new("4K", 3840, 2160),
    ]
}

impl VerifyEnvironment {
    pub fn viewports_or_default(&self) -> Vec<Viewport> {
        match self.viewports.is_empty() {
            true => default_viewports(),
            false => self.viewports.clone(),
        }
    }
}

/// The keystore name of an environment's password: `verify:<name>`.
pub fn verify_secret_key(env: &str) -> SecretKey {
    SecretKey(format!("verify:{env}"))
}

/// The variable a VerifyMatrix session reads the password from, e.g. `PABRICA_VERIFY_SECRET_CC_9_30`.
pub fn verify_secret_var(env: &str) -> String {
    let slug: String = env
        .chars()
        .map(|c| match c.is_ascii_alphanumeric() {
            true => c.to_ascii_uppercase(),
            false => '_',
        })
        .collect();
    format!("PABRICA_VERIFY_SECRET_{slug}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Fail,
    /// Could not be checked: the environment was down, the login failed.
    Blocked,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Verdict::Pass => "pass",
            Verdict::Fail => "fail",
            Verdict::Blocked => "blocked",
        }
    }
}

/// One cell's result, carried in a `verdict` artifact as a ```json block.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerdictReport {
    pub environment: String,
    pub viewport: String,
    pub verdict: Verdict,
    #[serde(default)]
    pub note: String,
}

impl VerdictReport {
    /// The last ```json block in `md` that parses as a verdict.
    pub fn from_markdown(md: &str) -> Option<Self> {
        md.split("```json")
            .skip(1)
            .filter_map(|rest| rest.split("```").next())
            .filter_map(|block| serde_json::from_str::<Self>(block.trim()).ok())
            .last()
    }
}

/// One cell of the matrix: the verdict, its note and the screenshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatrixCell {
    pub verdict: Verdict,
    pub note: String,
    pub screenshot: Option<std::path::PathBuf>,
}

/// Environments down, screen sizes across, in the order the verdicts first named them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VerifyMatrix {
    pub environments: Vec<String>,
    pub viewports: Vec<String>,
    /// `cells[env][viewport]`; `None` where nothing was reported.
    pub cells: Vec<Vec<Option<MatrixCell>>>,
}

impl VerifyMatrix {
    /// Builds the matrix from `verdict` artifacts, oldest first; a later report for a cell wins.
    pub fn from_artifacts(artifacts: &[Artifact]) -> Self {
        let mut m = Self::default();
        let mut sorted: Vec<&Artifact> = artifacts
            .iter()
            .filter(|a| a.kind == ArtifactKind::Verdict)
            .collect();
        sorted.sort_by_key(|a| a.created_at);
        for a in sorted {
            let Some(r) = VerdictReport::from_markdown(&a.content_md) else {
                continue;
            };
            let e = index_of(&mut m.environments, &r.environment);
            let v = index_of(&mut m.viewports, &r.viewport);
            m.cells.resize_with(m.environments.len(), Vec::new);
            for row in &mut m.cells {
                row.resize(m.viewports.len(), None);
            }
            m.cells[e][v] = Some(MatrixCell {
                verdict: r.verdict,
                note: r.note,
                screenshot: a.path.clone(),
            });
        }
        m
    }

    pub fn is_empty(&self) -> bool {
        self.environments.is_empty()
    }

    pub fn cell(&self, env: usize, viewport: usize) -> Option<&MatrixCell> {
        self.cells.get(env)?.get(viewport)?.as_ref()
    }

    /// How many cells hold each verdict: (pass, fail, blocked).
    pub fn counts(&self) -> (usize, usize, usize) {
        let all = self.cells.iter().flatten().flatten();
        all.fold((0, 0, 0), |(p, f, b), c| match c.verdict {
            Verdict::Pass => (p + 1, f, b),
            Verdict::Fail => (p, f + 1, b),
            Verdict::Blocked => (p, f, b + 1),
        })
    }

    /// A Markdown table for the PR body, or nothing when no verdicts came in.
    pub fn to_markdown(&self) -> String {
        if self.is_empty() {
            return String::new();
        }
        let mut out = format!("| Environment | {} |\n", self.viewports.join(" | "));
        out.push_str(&format!("|---|{}\n", "---|".repeat(self.viewports.len())));
        for (e, name) in self.environments.iter().enumerate() {
            let cells: Vec<String> = (0..self.viewports.len())
                .map(|v| match self.cell(e, v) {
                    Some(c) if c.note.trim().is_empty() => c.verdict.label().to_owned(),
                    Some(c) => format!("{}: {}", c.verdict.label(), c.note.replace('|', "/")),
                    None => "not run".to_owned(),
                })
                .collect();
            out.push_str(&format!("| {name} | {} |\n", cells.join(" | ")));
        }
        out
    }
}

fn index_of(list: &mut Vec<String>, name: &str) -> usize {
    match list.iter().position(|n| n == name) {
        Some(i) => i,
        None => {
            list.push(name.to_owned());
            list.len() - 1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ArtifactId, RowId};

    fn verdict(env: &str, vp: &str, v: &str, secs: i64) -> Artifact {
        Artifact {
            id: ArtifactId::new(),
            row_id: RowId("R1".into()),
            task_id: None,
            kind: ArtifactKind::Verdict,
            title: format!("{env} / {vp}"),
            content_md: format!(
                "Checked.\n\n```json\n{{\"environment\":\"{env}\",\"viewport\":\"{vp}\",\"verdict\":\"{v}\",\"note\":\"n{secs}\"}}\n```"
            ),
            path: Some(format!("{env}-{vp}.png").into()),
            created_at: chrono::DateTime::from_timestamp(secs, 0).unwrap_or_default(),
        }
    }

    #[test]
    fn verdicts_parse_from_the_last_json_block() {
        let md = "x\n```json\n{\"environment\":\"A\",\"viewport\":\"Phone\",\"verdict\":\"blocked\"}\n```";
        let r = VerdictReport::from_markdown(md).unwrap();
        assert_eq!((r.verdict, r.note.as_str()), (Verdict::Blocked, ""));
        assert!(VerdictReport::from_markdown("```json\n{\"verdict\":\"maybe\"}\n```").is_none());
        assert!(VerdictReport::from_markdown("no block").is_none());
    }

    #[test]
    fn the_matrix_has_environments_down_and_sizes_across_and_the_latest_report_wins() {
        let arts = vec![
            verdict("CC 9.30 on-prem", "Phone", "fail", 3),
            verdict("CC 9.30 on-prem", "Phone", "pass", 1),
            verdict("CC 9.40 cloud", "Laptop", "blocked", 2),
        ];
        let m = VerifyMatrix::from_artifacts(&arts);
        assert_eq!(m.environments, ["CC 9.30 on-prem", "CC 9.40 cloud"]);
        assert_eq!(m.viewports, ["Phone", "Laptop"]);
        let c = m.cell(0, 0).unwrap();
        assert_eq!((c.verdict, c.note.as_str()), (Verdict::Fail, "n3"));
        assert_eq!(
            c.screenshot.as_deref(),
            Some(std::path::Path::new("CC 9.30 on-prem-Phone.png"))
        );
        assert!(m.cell(0, 1).is_none());
        assert_eq!(m.counts(), (0, 1, 1));
        assert_eq!(
            m.to_markdown(),
            "| Environment | Phone | Laptop |\n|---|---|---|\n\
             | CC 9.30 on-prem | fail: n3 | not run |\n\
             | CC 9.40 cloud | not run | blocked: n2 |\n"
        );
    }

    #[test]
    fn other_artifacts_make_no_matrix() {
        let mut a = verdict("A", "Phone", "pass", 1);
        a.kind = ArtifactKind::Evidence;
        assert!(VerifyMatrix::from_artifacts(&[a]).is_empty());
        assert_eq!(VerifyMatrix::default().to_markdown(), "");
    }

    #[test]
    fn secrets_are_keyed_by_environment_name() {
        assert_eq!(verify_secret_key("CC 9.30").0, "verify:CC 9.30");
        assert_eq!(
            verify_secret_var("CC 9.30"),
            "PABRICA_VERIFY_SECRET_CC_9_30"
        );
    }
}
