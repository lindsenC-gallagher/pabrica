//! Checks on a PR pane: Claude's description and work item checks (sent to the PR's chat), and
//! small ones that need no Claude.

use pabrica_core::{PrDetail, WorkItemRef};

/// What the Check description button asks in the PR's chat.
pub const DESCRIPTION_PROMPT: &str = "Check this PR's description against its code. Read the PR with `pr.get` \
and the diff with `pr.diff`. Out of date means: it misses a change a reviewer needs to know about, describes \
something the code no longer does, or names files, APIs or behaviour that changed. Small omissions and style \
do not count. Say in at most three short bullets what is missing or wrong. If it is out of date, propose a new \
description as one `pabrica-description` block that keeps its headings, links, `AB#` references and any \
checklists. If it is still right, say so and propose nothing.";

/// The work items a PR names: the title's `AB#`s, else the branch's, else the description's.
/// A description often names follow-ups too, so it is the last resort.
pub fn ab_ids(title: &str, branch: &str, body: &str) -> Vec<u64> {
    [title, branch, body]
        .into_iter()
        .map(ids_in)
        .find(|ids| !ids.is_empty())
        .unwrap_or_default()
}

fn ids_in(text: &str) -> Vec<u64> {
    let mut out = Vec::new();
    let upper = text.to_uppercase();
    for (i, m) in upper.match_indices("AB#") {
        let digits: String = upper[i + m.len()..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if let Ok(id) = digits.parse::<u64>()
            && !out.contains(&id)
        {
            out.push(id);
        }
    }
    out
}

/// What the Check work item button asks in the PR's chat: a verdict per acceptance criterion.
pub fn work_item_prompt(wi: &WorkItemRef) -> String {
    let read = serde_json::json!({ "wi": wi }).to_string();
    format!(
        "Check this PR against work item AB#{id}, which it links. Read the work item with \
         `pabrica api workitem.get '{read}'` and the diff with `pr.diff`. Then give a table with one \
         row per acceptance criterion: the criterion in a few words, a verdict (met, partly, not met, \
         or can't tell) and why, citing the file. If the work item has no acceptance criteria, judge \
         its description instead. End with one line: does the PR do what the work item asks?",
        id = wi.id
    )
}

/// Over this many changed lines, or files, a PR is hard to review well (as gh-plus had it).
const BIG_LINES: u32 = 500;
const BIG_FILES: u32 = 25;

/// Warnings that need no Claude: a big PR, PRs on the board that look like the same work, and a
/// ready PR no team is asked to review.
pub fn warnings(d: &PrDetail, others: &[OtherPr]) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(s) = &d.size
        && (s.additions + s.deletions > BIG_LINES || s.changed_files > BIG_FILES)
    {
        out.push(format!(
            "Big PR: {} lines in {} files. Think about splitting it so it can be reviewed well.",
            s.additions + s.deletions,
            s.changed_files
        ));
    }
    let snap = &d.snapshot;
    let mine = ab_ids(&snap.title, &snap.head_branch, &d.body_md);
    for o in others
        .iter()
        .filter(|o| o.number != snap.pr.number || o.repo != snap.pr.repo)
    {
        let why = if o.repo == snap.pr.repo && o.branch == snap.head_branch {
            Some(format!("the same branch `{}`", o.branch))
        } else {
            o.work_items
                .iter()
                .find(|id| mine.contains(id))
                .map(|id| format!("the same work item AB#{id}"))
        };
        if let Some(why) = why {
            out.push(format!(
                "Maybe a duplicate: {}#{} \"{}\" has {why}.",
                o.repo, o.number, o.title
            ));
        }
    }
    // GitHub drops a team's request once a member reviews, so a PR with approvals is fine.
    if !snap.draft
        && snap.state == pabrica_core::PrState::Open
        && snap.approvers.is_empty()
        && d.team_reviewers.as_ref().is_some_and(Vec::is_empty)
    {
        out.push("No team is asked to review this PR.".into());
    }
    out
}

/// Another open PR on the board, as the duplicate check needs it.
#[derive(Clone, Debug, PartialEq)]
pub struct OtherPr {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub branch: String,
    pub work_items: Vec<u64>,
}

impl OtherPr {
    /// The open PRs on the board, with the work items their row or title and branch name.
    pub fn from_board(b: &pabrica_core::BoardSnapshot) -> Vec<Self> {
        b.rows
            .iter()
            .filter_map(|r| {
                let p =
                    r.pr.as_ref()
                        .filter(|p| p.state == pabrica_core::PrState::Open)?;
                let mut work_items = ab_ids(&p.title, &p.head_branch, "");
                work_items.extend(r.row.work_item.as_ref().map(|w| w.id));
                Some(Self {
                    repo: p.pr.repo.clone(),
                    number: p.pr.number,
                    title: p.title.clone(),
                    branch: p.head_branch.clone(),
                    work_items,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_items_come_from_the_title_then_the_branch_then_the_body() {
        assert_eq!(ab_ids("feat: login AB#12", "ab#13-x", "AB#14"), vec![12]);
        assert_eq!(ab_ids("feat: login", "user/AB#13-x", "AB#14"), vec![13]);
        assert_eq!(
            ab_ids("feat", "main", "Fixes AB#14 and ab#15, AB#14"),
            vec![14, 15]
        );
        assert!(ab_ids("feat", "main", "AB# none").is_empty());
    }

    fn detail(lines: u32, files: u32, teams: Option<Vec<String>>) -> PrDetail {
        let mut snapshot = pabrica_core::fixtures::FakeState::sample().prs[0].clone();
        snapshot.title = "Login fix AB#77".into();
        snapshot.head_branch = "fix-login".into();
        snapshot.state = pabrica_core::PrState::Open;
        snapshot.draft = false;
        snapshot.approvers.clear();
        PrDetail {
            snapshot,
            author: "sam".into(),
            body_md: String::new(),
            checks: vec![],
            threads: vec![],
            comments: vec![],
            labels: vec![],
            from_cache: false,
            fetched_at: None,
            size: Some(pabrica_core::PrSize {
                additions: lines,
                deletions: 0,
                changed_files: files,
            }),
            team_reviewers: teams,
        }
    }

    #[test]
    fn small_checks_warn_about_size_duplicates_and_missing_teams() {
        let teams = Some(vec!["web".to_owned()]);
        assert!(warnings(&detail(500, 25, teams.clone()), &[]).is_empty());
        assert!(warnings(&detail(501, 1, teams.clone()), &[])[0].starts_with("Big PR: 501 lines"));
        assert_eq!(warnings(&detail(10, 26, teams.clone()), &[]).len(), 1);
        assert_eq!(
            warnings(&detail(10, 1, Some(vec![])), &[]),
            vec!["No team is asked to review this PR."]
        );
        assert!(
            warnings(&detail(10, 1, None), &[]).is_empty(),
            "a host with no teams"
        );

        let d = detail(10, 1, teams);
        let other = |number, branch: &str, work_items| OtherPr {
            repo: d.snapshot.pr.repo.clone(),
            number,
            title: "Other".into(),
            branch: branch.into(),
            work_items,
        };
        let me = other(d.snapshot.pr.number, "fix-login", vec![77]);
        let w = warnings(
            &d,
            &[
                me,
                other(901, "fix-login", vec![]),
                other(902, "x", vec![77]),
                other(903, "y", vec![8]),
            ],
        );
        assert_eq!(w.len(), 2, "{w:?}");
        assert!(w[0].contains("#901") && w[0].contains("the same branch"));
        assert!(w[1].contains("#902") && w[1].contains("AB#77"));
    }

    #[test]
    fn prompts_say_how_to_read_and_what_to_return() {
        let wi = WorkItemRef {
            provider: "ado:work".into(),
            project: "Doors".into(),
            id: 42,
        };
        let p = work_item_prompt(&wi);
        assert!(p.contains("AB#42") && p.contains(r#"workitem.get '{"wi":"#));
        assert!(p.contains("acceptance criterion"));
        assert!(DESCRIPTION_PROMPT.contains("pabrica-description"));
    }
}
