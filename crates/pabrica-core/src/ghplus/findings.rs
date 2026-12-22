//! Review findings from a Code review task, for the PR pane's review panel (gh-plus findings).

use serde::{Deserialize, Serialize};

use crate::{RowId, TaskId, Timestamp};

/// What a Code review task's report ends with, so pabrica can list its findings.
pub const FINDINGS_NOTE: &str = "End your report with a ```json block holding \
`{\"findings\":[{\"severity\":\"High\",\"title\":\"...\",\"location\":\"path:line\",\"problem\":\"...\",\
\"recommendation\":\"...\",\"effort\":\"trivial|easy|involved\"}]}`, one entry per finding, \
severity one of Critical, High, Medium, Low or Info. Use an empty list when you found nothing.";

const SEVERITIES: [&str; 5] = ["Critical", "High", "Medium", "Low", "Info"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub severity: String,
    pub title: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub problem: String,
    #[serde(default)]
    pub recommendation: String,
    #[serde(default)]
    pub effort: String,
}

/// The newest review's findings on a PR (`pr.findings`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrFindings {
    pub row: RowId,
    pub task: TaskId,
    pub at: Timestamp,
    pub items: Vec<Finding>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Payload {
    Wrapped { findings: Vec<Finding> },
    List(Vec<Finding>),
}

/// The findings in a report's last parsable ```json block, worst first. `None` when it has none.
pub fn parse_findings(md: &str) -> Option<Vec<Finding>> {
    let mut items = md
        .split("```json")
        .skip(1)
        .filter_map(|b| b.split("```").next())
        .filter_map(|b| serde_json::from_str::<Payload>(b.trim()).ok())
        .last()
        .map(|p| match p {
            Payload::Wrapped { findings } | Payload::List(findings) => findings,
        })?;
    for f in &mut items {
        let known = SEVERITIES
            .iter()
            .find(|s| s.eq_ignore_ascii_case(f.severity.trim()));
        f.severity = known.copied().unwrap_or("Info").to_owned();
    }
    items.sort_by_key(|f| SEVERITIES.iter().position(|s| *s == f.severity));
    Some(items)
}

impl Finding {
    /// What to ask Claude so it drafts a comment for this finding on someone else's PR.
    pub fn comment_prompt(&self) -> String {
        format!(
            "Draft a short review comment for this finding, as one `pabrica-reply` block. Check the \
             code first; if the finding is wrong, say so and propose nothing.\n\n\
             {sev}: {title} ({loc})\nProblem: {problem}\nRecommendation: {rec}",
            sev = self.severity,
            title = self.title,
            loc = self.location,
            problem = self.problem,
            rec = self.recommendation,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_json_block_gives_the_findings_worst_first() {
        let md = "Report.\n\n```json\n{\"nope\":1}\n```\n\n```json\n{\"findings\":[\
            {\"severity\":\"low\",\"title\":\"Typo\"},\
            {\"severity\":\"High\",\"title\":\"Null deref\",\"location\":\"a.rs:3\"},\
            {\"severity\":\"weird\",\"title\":\"Hmm\"}]}\n```\n";
        let f = parse_findings(md).unwrap();
        let got: Vec<(&str, &str)> = f
            .iter()
            .map(|f| (f.severity.as_str(), f.title.as_str()))
            .collect();
        assert_eq!(
            got,
            [("High", "Null deref"), ("Low", "Typo"), ("Info", "Hmm")]
        );
        assert!(parse_findings("no block").is_none());
        assert_eq!(parse_findings("```json\n[]\n```").unwrap(), vec![]);
        assert!(
            f[0].comment_prompt().contains("pabrica-reply") && FINDINGS_NOTE.contains("findings")
        );
    }
}
