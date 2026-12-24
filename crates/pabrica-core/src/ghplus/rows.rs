//! What a row of GitHub's PR inbox says on the PRs page: what the PR needs next, and the facts
//! behind it. Works for PRs on the board and for ones pabrica only glanced at.

use serde::{Deserialize, Serialize};

use super::{MAIN_BRANCHES, ab_ids};
use crate::{
    BlockReason, CheckRollup, Mergeable, MyReviewState, PrRef, PrSnapshot, PrState, ReviewDecision,
    RowKind, RowView, Task, TaskId, TaskKind, TaskStatus, WorkItemSnapshot,
};

/// The most PRs one `inbox.rows` call answers.
pub const MAX_INBOX_ROWS: usize = 100;

/// The next step on a PR, from my point of view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrNeed {
    // My move.
    FixChecks,
    FixConflict,
    AddressChanges,
    AnswerComments,
    UpdateBranch,
    Merge,
    Review,
    /// One of my teams is asked, not me by name.
    TeamReview,
    ReviewAgain,
    ReadReplies,
    // Someone else's move, or nobody's.
    FinishDraft,
    WaitForChecks,
    WaitForReview,
    WaitForAuthor,
    IApproved,
    TheirDraft,
    InQueue,
    Nothing,
    Merged,
    Closed,
}

/// Whose review a PR waits for. `Nobody` also stands for a request the token cannot see.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Asked {
    #[default]
    Nobody,
    Team,
    Me,
}

/// A PR pabrica does not track, read cheaply: no threads, comments or check list.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrGlance {
    pub snapshot: PrSnapshot,
    pub mine: bool,
    pub asked: Asked,
    /// Opened by a bot, such as Renovate, Crowdin or Snyk.
    #[serde(default)]
    pub bot: bool,
    /// The author replied, or pushed, after my last comment or review.
    #[serde(default)]
    pub replied: bool,
    #[serde(default)]
    pub pushed: bool,
}

/// What happened on someone else's PR since I looked at it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrNews {
    /// I approved it, and that approval no longer counts.
    Reset,
    /// The author replied or pushed after my last comment.
    Responded,
}

/// The news of a PR and the reason in words, by the rules of gh-plus.
fn news(p: &PrSnapshot, replied: bool, pushed: bool) -> Option<(PrNews, &'static str)> {
    let my = p.my_review.as_ref();
    match my.map(|m| m.state) {
        Some(MyReviewState::Dismissed) => {
            return Some((PrNews::Reset, "Your approval was dismissed."));
        }
        Some(MyReviewState::Approved) if my?.commit.as_ref().is_some_and(|c| *c != p.head_sha) => {
            return Some((PrNews::Reset, "New commits since your approval."));
        }
        _ => {}
    }
    let why = match (replied, pushed) {
        (true, true) => "The author replied and pushed since your last comment.",
        (true, false) => "The author replied since your last comment.",
        (false, true) => "The author pushed since your last comment.",
        (false, false) => return None,
    };
    Some((PrNews::Responded, why))
}

/// The work item a PR is for. Only the id is known when pabrica does not follow the item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InboxWorkItem {
    pub id: u64,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InboxRow {
    pub pr: PrRef,
    /// I wrote it.
    #[serde(default)]
    pub mine: bool,
    pub need: PrNeed,
    pub state: PrState,
    pub checks: CheckRollup,
    pub review: ReviewDecision,
    pub mergeable: Mergeable,
    pub base_branch: String,
    /// The base is another PR's branch, not a main one.
    pub stacked: bool,
    pub open_threads: u32,
    #[serde(default)]
    pub work_item: Option<InboxWorkItem>,
    #[serde(default)]
    pub bot: bool,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub news: Option<PrNews>,
    /// `news` in words.
    #[serde(default)]
    pub why: Option<String>,
    /// Claude's review of it on the board; `None` when there is none.
    #[serde(default)]
    pub claude: Option<ClaudeReview>,
}

/// How far Claude's review of a PR is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ClaudeReview {
    Queued,
    Running,
    /// `task` is the one to retry.
    Failed {
        task: TaskId,
    },
    /// `findings` is `None` when the report does not list them.
    Done {
        findings: Option<u32>,
    },
}

impl ClaudeReview {
    /// From the tasks of the PR's rows and what its newest review found. `review_row`: an open
    /// PR review row is there.
    pub fn of<'a>(
        tasks: impl Iterator<Item = &'a Task>,
        findings: Option<u32>,
        review_row: bool,
    ) -> Option<Self> {
        let reviews: Vec<&Task> = tasks.filter(|t| t.kind == TaskKind::CodeReview).collect();
        let failed = |t: &&&Task| matches!(t.block, Some(BlockReason::AgentFailed { .. }));
        let on = |s: TaskStatus| reviews.iter().any(|t| t.status == s);
        if let Some(t) = reviews.iter().find(failed) {
            return Some(Self::Failed { task: t.id.clone() });
        }
        if on(TaskStatus::InProgress) || on(TaskStatus::Blocked) {
            return Some(Self::Running);
        }
        if findings.is_some() || on(TaskStatus::Closed) {
            return Some(Self::Done { findings });
        }
        (review_row || !reviews.is_empty()).then_some(Self::Queued)
    }
}

impl InboxRow {
    /// From an open board row; `None` when it has no PR snapshot yet.
    pub fn from_board(r: &RowView, items: &[WorkItemSnapshot]) -> Option<Self> {
        let pr = r.pr.as_ref()?;
        let mine = matches!(r.row.kind, RowKind::Feature | RowKind::Bug);
        let replied = r
            .tasks
            .iter()
            .any(|t| t.task.kind == TaskKind::CheckReply && t.task.status != TaskStatus::Closed);
        let need = match mine {
            true => my_need(pr),
            // A review row is on the board because it is mine to review, whoever was asked.
            false => match their_need(pr, Asked::Team, replied) {
                PrNeed::TeamReview => PrNeed::Review,
                n => n,
            },
        };
        Some(Self::new(pr, mine, need, r.work_item.as_ref(), items))
    }

    pub fn from_glance(g: &PrGlance, items: &[WorkItemSnapshot]) -> Self {
        let need = match g.mine {
            true => my_need(&g.snapshot),
            false => their_need(&g.snapshot, g.asked, false),
        };
        let mut row = Self::new(&g.snapshot, g.mine, need, None, items);
        row.take_news(g);
        row
    }

    /// What only a glance knows, for a row of the board too.
    pub fn take_news(&mut self, g: &PrGlance) {
        self.bot = g.bot;
        let news = news(&g.snapshot, g.replied, g.pushed).filter(|_| !g.mine);
        self.news = news.map(|n| n.0);
        self.why = news.map(|n| n.1.to_owned());
    }

    fn new(
        p: &PrSnapshot,
        mine: bool,
        need: PrNeed,
        linked: Option<&WorkItemSnapshot>,
        items: &[WorkItemSnapshot],
    ) -> Self {
        let named = ab_ids(&p.title, &p.head_branch, "").first().copied();
        let known = linked.or_else(|| items.iter().find(|w| Some(w.wi.id) == named));
        let work_item = match (known, named) {
            (Some(w), _) => Some(InboxWorkItem {
                id: w.wi.id,
                kind: Some(w.kind.clone()),
                state: Some(w.state.clone()),
                url: Some(w.url.clone()),
            }),
            (None, Some(id)) => Some(InboxWorkItem {
                id,
                kind: None,
                state: None,
                url: None,
            }),
            (None, None) => None,
        };
        Self {
            pr: p.pr.clone(),
            mine,
            need,
            state: p.state,
            checks: p.checks,
            review: p.review,
            mergeable: p.mergeable,
            base_branch: p.base_branch.clone(),
            stacked: !MAIN_BRANCHES.contains(&p.base_branch.as_str()),
            open_threads: p.open_threads,
            work_item,
            bot: false,
            draft: p.draft,
            news: None,
            why: None,
            claude: None,
        }
    }
}

fn over(p: &PrSnapshot) -> Option<PrNeed> {
    match p.state {
        PrState::Merged => Some(PrNeed::Merged),
        PrState::Closed => Some(PrNeed::Closed),
        PrState::Open => p.in_merge_queue.then_some(PrNeed::InQueue),
    }
}

/// My PR: the first thing that blocks its merge.
fn my_need(p: &PrSnapshot) -> PrNeed {
    if let Some(done) = over(p) {
        return done;
    }
    if p.checks == CheckRollup::Failure {
        return PrNeed::FixChecks;
    }
    if p.mergeable == Mergeable::Conflict {
        return PrNeed::FixConflict;
    }
    if p.review == ReviewDecision::ChangesRequested {
        return PrNeed::AddressChanges;
    }
    if p.open_threads > 0 {
        return PrNeed::AnswerComments;
    }
    if p.draft {
        return PrNeed::FinishDraft;
    }
    match (p.review, p.checks, p.mergeable) {
        (ReviewDecision::Approved, _, Mergeable::Behind) => PrNeed::UpdateBranch,
        (ReviewDecision::Approved, CheckRollup::Pending, _) => PrNeed::WaitForChecks,
        (ReviewDecision::Approved, _, Mergeable::Mergeable) => PrNeed::Merge,
        // The host has not said yet whether it merges.
        (ReviewDecision::Approved, _, _) => PrNeed::WaitForChecks,
        _ => PrNeed::WaitForReview,
    }
}

/// Someone else's PR: whether it waits for me.
fn their_need(p: &PrSnapshot, asked: Asked, replied: bool) -> PrNeed {
    if let Some(done) = over(p) {
        return done;
    }
    let my = p.my_review.as_ref().map(|m| m.state);
    match my {
        Some(MyReviewState::Dismissed) => PrNeed::ReviewAgain,
        _ if replied => PrNeed::ReadReplies,
        // GitHub drops a request once I review, so one by name now is a new one.
        Some(_) if asked == Asked::Me => PrNeed::ReviewAgain,
        Some(MyReviewState::Approved) => PrNeed::IApproved,
        Some(MyReviewState::ChangesRequested | MyReviewState::Commented) => PrNeed::WaitForAuthor,
        None if p.draft => PrNeed::TheirDraft,
        None if asked == Asked::Nobody => PrNeed::Nothing,
        None if asked == Asked::Team => PrNeed::TeamReview,
        None => PrNeed::Review,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::FakeState;
    use crate::{BoardFilter, MyReview, RowState};

    fn board_row(kind: RowKind) -> RowView {
        let rows = FakeState::sample().board(&BoardFilter::default()).rows;
        let mut r = rows.into_iter().find(|r| r.pr.is_some()).unwrap();
        r.row.kind = kind;
        r.row.state = RowState::Open;
        r.tasks.clear();
        r.work_item = None;
        let p = r.pr.as_mut().unwrap();
        p.title = "Plain".into();
        p.head_branch = "x".into();
        p.base_branch = "main".into();
        p.state = PrState::Open;
        p.draft = false;
        p.in_merge_queue = false;
        p.checks = CheckRollup::Success;
        p.mergeable = Mergeable::Mergeable;
        p.review = ReviewDecision::Approved;
        p.open_threads = 0;
        p.my_review = None;
        r
    }

    fn snap() -> PrSnapshot {
        board_row(RowKind::Feature).pr.unwrap()
    }

    #[test]
    fn my_pr_says_the_first_thing_that_blocks_its_merge() {
        let need = |f: &dyn Fn(&mut PrSnapshot)| {
            let mut p = snap();
            f(&mut p);
            my_need(&p)
        };
        assert_eq!(need(&|_| {}), PrNeed::Merge);
        assert_eq!(
            need(&|p| {
                p.checks = CheckRollup::Failure;
                p.mergeable = Mergeable::Conflict;
            }),
            PrNeed::FixChecks
        );
        assert_eq!(
            need(&|p| p.mergeable = Mergeable::Conflict),
            PrNeed::FixConflict
        );
        assert_eq!(
            need(&|p| p.review = ReviewDecision::ChangesRequested),
            PrNeed::AddressChanges
        );
        assert_eq!(need(&|p| p.open_threads = 2), PrNeed::AnswerComments);
        assert_eq!(need(&|p| p.draft = true), PrNeed::FinishDraft);
        assert_eq!(
            need(&|p| p.mergeable = Mergeable::Behind),
            PrNeed::UpdateBranch
        );
        assert_eq!(
            need(&|p| p.checks = CheckRollup::Pending),
            PrNeed::WaitForChecks
        );
        assert_eq!(
            need(&|p| p.mergeable = Mergeable::Unknown),
            PrNeed::WaitForChecks
        );
        assert_eq!(
            need(&|p| p.review = ReviewDecision::ReviewRequired),
            PrNeed::WaitForReview
        );
        assert_eq!(need(&|p| p.in_merge_queue = true), PrNeed::InQueue);
        // A merged PR needs nothing, whatever its last checks said.
        assert_eq!(
            need(&|p| {
                p.state = PrState::Merged;
                p.checks = CheckRollup::Failure;
            }),
            PrNeed::Merged
        );
    }

    #[test]
    fn someone_elses_pr_says_whether_it_waits_for_me() {
        let need = |my: Option<MyReviewState>, asked, replied, draft| {
            let mut p = snap();
            p.draft = draft;
            p.my_review = my.map(|state| MyReview {
                state,
                commit: None,
            });
            their_need(&p, asked, replied)
        };
        use MyReviewState as M;
        assert_eq!(need(None, Asked::Team, false, false), PrNeed::TeamReview);
        assert_eq!(need(None, Asked::Me, false, false), PrNeed::Review);
        assert_eq!(need(None, Asked::Nobody, false, false), PrNeed::Nothing);
        assert_eq!(need(None, Asked::Me, false, true), PrNeed::TheirDraft);
        assert_eq!(
            need(Some(M::Dismissed), Asked::Nobody, true, false),
            PrNeed::ReviewAgain
        );
        assert_eq!(
            need(Some(M::Commented), Asked::Team, true, false),
            PrNeed::ReadReplies
        );
        assert_eq!(
            need(Some(M::Approved), Asked::Me, false, false),
            PrNeed::ReviewAgain
        );
        assert_eq!(
            need(Some(M::Approved), Asked::Team, false, false),
            PrNeed::IApproved
        );
        assert_eq!(
            need(Some(M::ChangesRequested), Asked::Nobody, false, false),
            PrNeed::WaitForAuthor
        );
    }

    #[test]
    fn a_board_row_kind_picks_the_point_of_view() {
        let mine = InboxRow::from_board(&board_row(RowKind::Bug), &[]).unwrap();
        assert_eq!((mine.need, mine.stacked), (PrNeed::Merge, false));
        let theirs = InboxRow::from_board(&board_row(RowKind::PrReview), &[]).unwrap();
        assert_eq!(theirs.need, PrNeed::Review);
        let mut bare = board_row(RowKind::Bug);
        bare.pr = None;
        assert_eq!(InboxRow::from_board(&bare, &[]), None);
    }

    #[test]
    fn the_work_item_is_the_rows_own_else_the_one_the_pr_names() {
        let item = crate::fixtures::FakeState::sample()
            .board(&BoardFilter::default())
            .rows
            .into_iter()
            .find_map(|r| r.work_item)
            .unwrap();
        let mut g = PrGlance {
            snapshot: snap(),
            mine: true,
            asked: Asked::Nobody,
            bot: false,
            replied: false,
            pushed: false,
        };
        let row = InboxRow::from_glance(&g, std::slice::from_ref(&item));
        assert_eq!(row.work_item, None);
        g.snapshot.title = format!("feat: x AB#{}", item.wi.id);
        let known = InboxRow::from_glance(&g, std::slice::from_ref(&item));
        assert_eq!(known.work_item.unwrap().url, Some(item.url.clone()));
        let unknown = InboxRow::from_glance(&g, &[]).work_item.unwrap();
        assert_eq!((unknown.id, unknown.url), (item.wi.id, None));
        let mut r = board_row(RowKind::Bug);
        r.work_item = Some(item.clone());
        r.pr.as_mut().unwrap().title = "AB#999999".into();
        let own = InboxRow::from_board(&r, &[]).unwrap().work_item.unwrap();
        assert_eq!(own.id, item.wi.id);
    }

    #[test]
    fn the_news_of_a_pr_is_as_in_gh_plus() {
        let of = |state: MyReviewState, commit: &str, replied: bool, pushed: bool, mine: bool| {
            let mut snapshot = snap();
            snapshot.head_sha = "new".into();
            snapshot.my_review = Some(MyReview {
                state,
                commit: Some(commit.into()),
            });
            let g = PrGlance {
                snapshot,
                mine,
                asked: Asked::Team,
                bot: true,
                replied,
                pushed,
            };
            let r = InboxRow::from_glance(&g, &[]);
            assert!(r.bot);
            r.news
        };
        use MyReviewState::*;
        let (reset, responded) = (Some(PrNews::Reset), Some(PrNews::Responded));
        assert_eq!(of(Approved, "old", true, true, false), reset);
        assert_eq!(of(Dismissed, "new", false, false, false), reset);
        assert_eq!(of(Approved, "new", false, false, false), None);
        assert_eq!(of(Approved, "new", true, false, false), responded);
        assert_eq!(of(ChangesRequested, "old", false, true, false), responded);
        assert_eq!(of(Commented, "old", false, false, false), None);
        assert_eq!(of(Approved, "old", true, true, true), None, "my own PR");
    }
}
