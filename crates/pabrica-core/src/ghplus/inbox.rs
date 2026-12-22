//! The PR inbox: every PR on the board, coloured from my point of view (gh-plus inbox colours).

use serde::{Deserialize, Serialize};

use crate::{
    Mergeable, MyReviewState, PrRef, PrState, RowId, RowKind, RowView, TaskKind, TaskStatus,
};

/// A row colour, worst first. The UI and the extension map each to a theme colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxColour {
    /// Someone else's PR: my approval was reset by a push.
    Reset,
    /// Someone else's PR: its author answered my comments.
    Responded,
    /// Someone else's PR waiting for my review.
    Waiting,
    /// My PR: checks fail.
    Failing,
    /// My PR: it conflicts with its base.
    Conflict,
    /// My PR: a reviewer asked for changes.
    Changes,
    /// My PR: approved.
    Approved,
    /// Someone else's PR I approved and nothing changed since.
    Done,
    /// Nothing for me to do.
    Quiet,
}

impl InboxColour {
    pub fn label(self) -> &'static str {
        match self {
            InboxColour::Reset => "Approval reset",
            InboxColour::Responded => "Author responded",
            InboxColour::Waiting => "Needs my review",
            InboxColour::Failing => "Checks fail",
            InboxColour::Conflict => "Conflict",
            InboxColour::Changes => "Changes requested",
            InboxColour::Approved => "Approved",
            InboxColour::Done => "I approved",
            InboxColour::Quiet => "Waiting on others",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InboxPr {
    pub pr: PrRef,
    pub title: String,
    pub url: String,
    pub row: RowId,
    /// I wrote it (a feature or bug row), else I review it.
    pub mine: bool,
    pub colour: InboxColour,
    pub draft: bool,
    /// The branch it targets when that is not a main branch: it is stacked on another PR.
    #[serde(default)]
    pub stacked_on: Option<String>,
}

pub(super) const MAIN_BRANCHES: [&str; 4] = ["main", "master", "develop", "trunk"];

/// One inbox line per open PR on an open row, worst colour first. Pure.
pub fn inbox(rows: &[RowView]) -> Vec<InboxPr> {
    let mut out: Vec<InboxPr> = rows
        .iter()
        .filter(|r| r.row.is_open())
        .filter_map(|r| {
            let p = r.pr.as_ref().filter(|p| p.state == PrState::Open)?;
            let mine = matches!(r.row.kind, RowKind::Feature | RowKind::Bug);
            Some(InboxPr {
                pr: p.pr.clone(),
                title: p.title.clone(),
                url: p.url.clone(),
                row: r.row.id.clone(),
                mine,
                colour: colour(r, mine),
                draft: p.draft,
                stacked_on: (!MAIN_BRANCHES.contains(&p.base_branch.as_str()))
                    .then(|| p.base_branch.clone()),
            })
        })
        .collect();
    out.sort_by_key(|p| p.colour);
    out
}

fn colour(r: &RowView, mine: bool) -> InboxColour {
    let Some(p) = &r.pr else {
        return InboxColour::Quiet;
    };
    if mine {
        return match (p.checks, p.mergeable, p.review) {
            (crate::CheckRollup::Failure, _, _) => InboxColour::Failing,
            (_, Mergeable::Conflict, _) => InboxColour::Conflict,
            (_, _, crate::ReviewDecision::ChangesRequested) => InboxColour::Changes,
            (_, _, crate::ReviewDecision::Approved) => InboxColour::Approved,
            _ => InboxColour::Quiet,
        };
    }
    let replied = r
        .tasks
        .iter()
        .any(|t| t.task.kind == TaskKind::CheckReply && t.task.status != TaskStatus::Closed);
    match p.my_review.as_ref().map(|m| m.state) {
        Some(MyReviewState::Dismissed) => InboxColour::Reset,
        _ if replied => InboxColour::Responded,
        Some(MyReviewState::Approved) => InboxColour::Done,
        Some(MyReviewState::ChangesRequested | MyReviewState::Commented) => InboxColour::Quiet,
        None => InboxColour::Waiting,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::FakeState;
    use crate::{BoardFilter, MyReview};

    #[test]
    fn my_prs_and_reviews_get_their_colours_worst_first() {
        let s = FakeState::sample();
        let mut rows = s.board(&BoardFilter::default()).rows;
        let with_pr: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].pr.is_some()).collect();
        assert!(with_pr.len() >= 2, "the sample has PRs");
        let (a, b) = (with_pr[0], with_pr[1]);
        for i in [a, b] {
            let p = rows[i].pr.as_mut().unwrap();
            p.state = PrState::Open;
            p.base_branch = "main".into();
            p.checks = crate::CheckRollup::Success;
            p.mergeable = Mergeable::Mergeable;
            p.review = crate::ReviewDecision::None;
            rows[i].row.state = crate::RowState::Open;
            rows[i].tasks.clear();
        }
        rows[a].row.kind = RowKind::Feature;
        rows[a].pr.as_mut().unwrap().checks = crate::CheckRollup::Failure;
        rows[b].row.kind = RowKind::PrReview;
        rows[b].pr.as_mut().unwrap().base_branch = "feature/base".into();
        rows[b].pr.as_mut().unwrap().my_review = Some(MyReview {
            state: MyReviewState::Dismissed,
            commit: None,
        });
        let got = inbox(&[rows[a].clone(), rows[b].clone()]);
        assert_eq!(got[0].colour, InboxColour::Reset);
        assert_eq!(got[0].stacked_on.as_deref(), Some("feature/base"));
        assert!(!got[0].mine);
        assert_eq!(got[1].colour, InboxColour::Failing);
        assert!(got[1].mine);

        rows[b].pr.as_mut().unwrap().my_review = None;
        assert_eq!(colour(&rows[b], false), InboxColour::Waiting);
    }
}
