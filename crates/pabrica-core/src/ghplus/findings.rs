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

/// A report with each findings block as a list to read, worst first.
pub fn readable(md: &str) -> std::borrow::Cow<'_, str> {
    if parse_findings(md).is_none() {
        return md.into();
    }
    let mut parts = md.split("```json");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let block = format!("```json{part}");
        let list = parse_findings(&block);
        match (list, part.split_once("```")) {
            (Some(items), Some((_, rest))) => {
                match items.is_empty() {
                    true => out.push_str("No findings.\n"),
                    false => items.iter().for_each(|f| out.push_str(&f.line())),
                }
                out.push_str(rest);
            }
            _ => out.push_str(&block),
        }
    }
    out.into()
}

/// What to ask Claude so it drafts a comment for each finding I picked.
pub fn comments_prompt(picked: &[&Finding]) -> String {
    let list: Vec<String> = picked.iter().map(|f| f.text()).collect();
    format!(
        "Draft a short review comment for each finding below, and for no other. Give each its own \
         `pabrica-comment` block on the file and line it is about. Check the code first. If a finding \
         is wrong, say so and propose nothing for it.\n\n{}",
        list.join("\n\n")
    )
}

impl Finding {
    /// One list item in Markdown.
    fn line(&self) -> String {
        let mut line = format!("- **{}:** {}", self.severity, self.title);
        if !self.location.is_empty() {
            line.push_str(&format!(" (`{}`)", self.location));
        }
        for more in [&self.problem, &self.recommendation] {
            if !more.is_empty() {
                line.push_str(&format!("\n  - {}", more.replace('\n', " ")));
            }
        }
        line + "\n"
    }

    /// [`comments_prompt`] for this finding alone.
    pub fn comment_prompt(&self) -> String {
        comments_prompt(&[self])
    }

    fn text(&self) -> String {
        format!(
            "{sev}: {title} ({loc})\nProblem: {problem}\nRecommendation: {rec}",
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
            f[0].comment_prompt().contains("pabrica-comment") && FINDINGS_NOTE.contains("findings")
        );
        let two = comments_prompt(&[&f[0], &f[2]]);
        assert!(two.contains("(a.rs:3)") && two.contains("Hmm"), "{two}");
        assert!(!two.contains("Typo"), "only what I picked");
    }

    #[test]
    fn a_report_shows_its_findings_as_a_list() {
        let md = "Two things.\n\n```json\n{\"findings\":[{\"severity\":\"low\",\"title\":\"B\"},{\"severity\":\"high\",\"title\":\"A\",\"location\":\"a.rs:3\",\"problem\":\"Leaks\"}]}\n```\nEnd";
        assert_eq!(
            readable(md),
            "Two things.\n\n- **High:** A (`a.rs:3`)\n  - Leaks\n- **Low:** B\n\nEnd"
        );
        assert_eq!(readable("```json\n[]\n```"), "No findings.\n");
        for same in ["plain", "```json\n{\"a\":1}\n```"] {
            assert_eq!(readable(same), same);
        }
    }
}
