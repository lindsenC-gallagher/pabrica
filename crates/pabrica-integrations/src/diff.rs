//! Snapshot diffing shared by the GitHub and GitLab providers. Owned by stream S3.

use pabrica_core::{
    CheckRollup, EntityRef, EventKind, Identity, IntegrationEvent, Mergeable, MyReviewState,
    PrSnapshot, PrState, ReviewDecision, Timestamp, comment_wants_change,
};
use regex::Regex;

/// The default `test_check_pattern`: a failed check whose name matches is a test failure.
pub fn default_test_pattern() -> Regex {
    Regex::new("(?i)test").expect("constant regex")
}

pub use pabrica_core::is_merge_ready;

/// Splits failed check names into (tests, other CI).
pub fn split_failures(failed: &[String], tests: &Regex) -> (Vec<String>, Vec<String>) {
    failed.iter().cloned().partition(|n| tests.is_match(n))
}

/// The events between two snapshots of one PR. `prev` is `None` the first time a PR is seen:
/// then only standing conditions fire (failures, conflict, merge-ready, merged), never
/// transitions like draft to ready. Events use `next.updated_at` as their time so keys stay
/// stable across restarts.
pub fn diff_pr(
    prev: Option<&PrSnapshot>,
    next: &PrSnapshot,
    failed_checks: &[String],
    tests: &Regex,
) -> Vec<IntegrationEvent> {
    let target = EntityRef::Pr(next.pr.clone());
    let at = next.updated_at;
    let mut out = Vec::new();
    let mut push = |kind| out.push(IntegrationEvent::new(target.clone(), kind, at));

    let was_open = prev.is_none_or(|p| p.state == PrState::Open);
    match next.state {
        PrState::Merged if was_open => return vec![ev(&target, EventKind::PrMerged, at)],
        PrState::Closed if was_open => return vec![ev(&target, EventKind::PrClosed, at)],
        PrState::Merged | PrState::Closed => return Vec::new(),
        PrState::Open => {}
    }

    let same_sha = prev.is_some_and(|p| p.head_sha == next.head_sha);
    if let Some(p) = prev {
        if p.state != PrState::Open {
            push(EventKind::PrOpened { draft: next.draft });
        }
        if p.in_merge_queue && !next.in_merge_queue {
            push(EventKind::MergeQueueLeft);
        }
        match (p.draft, next.draft) {
            (true, false) => push(EventKind::PrReady),
            (false, true) => push(EventKind::PrDraft),
            _ => {}
        }
        let new = p.review != next.review;
        let gone = p.approvers.iter().any(|a| !next.approvers.contains(a));
        let approvers = next.approvers.clone();
        match next.review {
            ReviewDecision::Approved if new => push(EventKind::PrApproved { approvers }),
            ReviewDecision::ChangesRequested if new => {
                push(EventKind::PrChangesRequested { approvers })
            }
            review if new || gone => push(EventKind::PrReviewDropped { review, approvers }),
            _ => {}
        }
        // Providers fill `my_review` only on others' PRs, so this never fires on mine.
        match (approved_by_me(p), approved_by_me(next)) {
            (true, false) => push(EventKind::MyApprovalReset {
                head_sha: next.head_sha.clone(),
            }),
            (false, true) => push(EventKind::MyApproved {
                head_sha: next.head_sha.clone(),
            }),
            _ => {}
        }
    }

    let sha = || next.head_sha.clone();
    let changed = |was: bool| !(same_sha && was);
    match next.checks {
        CheckRollup::Failure if changed(prev.is_some_and(|p| p.checks == CheckRollup::Failure)) => {
            let (tests_failed, ci_failed) = split_failures(failed_checks, tests);
            if !tests_failed.is_empty() {
                push(EventKind::TestsFailed {
                    head_sha: sha(),
                    checks: tests_failed,
                });
            }
            if !ci_failed.is_empty() || failed_checks.is_empty() {
                push(EventKind::CiFailed {
                    head_sha: sha(),
                    checks: ci_failed,
                });
            }
        }
        CheckRollup::Success
            if prev.is_some()
                && changed(prev.is_some_and(|p| p.checks == CheckRollup::Success)) =>
        {
            push(EventKind::CiPassed { head_sha: sha() });
        }
        _ => {}
    }
    match next.mergeable {
        Mergeable::Conflict
            if changed(prev.is_some_and(|p| p.mergeable == Mergeable::Conflict)) =>
        {
            push(EventKind::MergeConflict { head_sha: sha() })
        }
        Mergeable::Behind if changed(prev.is_some_and(|p| p.mergeable == Mergeable::Behind)) => {
            push(EventKind::BranchBehind { head_sha: sha() })
        }
        _ => {}
    }
    if is_merge_ready(next) && changed(prev.is_some_and(is_merge_ready)) {
        push(EventKind::PrMergeReady { head_sha: sha() });
    }
    out
}

fn ev(target: &EntityRef, kind: EventKind, at: pabrica_core::Timestamp) -> IntegrationEvent {
    IntegrationEvent::new(target.clone(), kind, at)
}

fn approved_by_me(s: &PrSnapshot) -> bool {
    s.my_review
        .as_ref()
        .is_some_and(|r| r.state == MyReviewState::Approved)
}

/// A review thread as the my-comment scan needs it. Providers leave out bots' replies.
#[derive(Clone, Debug)]
pub struct SeenThread {
    pub id: String,
    pub resolved: bool,
    /// The code under the thread changed since it was written.
    pub outdated: bool,
    pub notes: Vec<Remark>,
}

/// Events for threads I started on someone else's PR: `MyReviewComment` while open, with
/// `MyCommentAnswered` once a reply follows my last note or the code under it changed, and
/// `MyCommentResolved` once resolved. Keys follow the thread and reply, so repeats dedupe.
pub fn my_thread_events(
    target: &EntityRef,
    threads: &[SeenThread],
    me: &Identity,
) -> Vec<IntegrationEvent> {
    let mut out = Vec::new();
    for t in threads {
        let mut notes: Vec<&Remark> = t.notes.iter().collect();
        notes.sort_by_key(|n| n.at);
        let Some(first) = notes.first().filter(|n| me.is(&n.author)) else {
            continue;
        };
        if t.resolved {
            let kind = EventKind::MyCommentResolved {
                thread_id: t.id.clone(),
            };
            out.push(ev(target, kind, first.at));
            continue;
        }
        let kind = EventKind::MyReviewComment {
            thread_id: t.id.clone(),
            excerpt: excerpt(&first.body),
            url: first.url.clone(),
            wants_change: comment_wants_change(&first.body),
        };
        out.push(ev(target, kind, first.at));
        let last_mine = notes.iter().rposition(|n| me.is(&n.author)).unwrap_or(0);
        let kind = match notes[last_mine + 1..].last() {
            Some(r) => EventKind::MyCommentAnswered {
                thread_id: t.id.clone(),
                reply_id: r.id.clone(),
                author: r.author.clone(),
                excerpt: excerpt(&r.body),
                url: r.url.clone(),
            },
            None if t.outdated => EventKind::MyCommentAnswered {
                thread_id: t.id.clone(),
                reply_id: "outdated".into(),
                author: String::new(),
                excerpt: String::new(),
                url: first.url.clone(),
            },
            None => continue,
        };
        let at = notes.last().map_or(first.at, |n| n.at);
        out.push(ev(target, kind, at));
    }
    out
}

/// The first 200 characters of a comment, on one line.
pub fn excerpt(body: &str) -> String {
    let flat = body.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(200) {
        Some((i, _)) => format!("{}...", &flat[..i]),
        None => flat,
    }
}

/// One comment on a PR or MR, in any thread, as the `@claude` scan needs it.
#[derive(Clone, Debug)]
pub struct Remark {
    pub id: String,
    /// A GitHub app shows as `name[bot]`, so it never matches a person called `name`.
    pub author: String,
    pub body: String,
    pub url: String,
    pub at: Timestamp,
}

/// True when the text says `@claude` as a whole word, in any case. Code and quotes count too.
pub fn mentions_claude(body: &str) -> bool {
    static RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)(?:^|[^\w@./-])@claude(?:$|[^\w-])").expect("constant regex")
    });
    RE.is_match(body)
}

/// A reply Claude Code posted under my account: it carries the robot marker, e.g. "🤖 **Claude Code**".
fn is_ai_reply(body: &str) -> bool {
    body.contains('🤖') && body.to_lowercase().contains("claude")
}

/// The Claude app first posts a "working" comment, then edits it into the answer.
fn is_progress(body: &str) -> bool {
    let b = body.to_lowercase();
    b.contains("claude code is working") || b.contains("claude is working")
}

/// `ClaudeMention` for each of my comments that says `@claude`, and `ClaudeAnswered` once the
/// bot replies to it. My mentions take bot replies in order: each gets the first reply after
/// it that no earlier one took. Others' mentions are ignored. On first sight of a PR,
/// mentions already answered are history and make nothing.
pub fn claude_events(
    target: &EntityRef,
    remarks: &[Remark],
    me: &Identity,
    bot: &str,
    first_sight: bool,
) -> Vec<IntegrationEvent> {
    let mut sorted: Vec<&Remark> = remarks.iter().collect();
    sorted.sort_by_key(|r| r.at);
    let is_bot = |r: &Remark| {
        r.author.eq_ignore_ascii_case(bot) || (me.is(&r.author) && is_ai_reply(&r.body))
    };
    let mut taken = vec![false; sorted.len()];
    let mut out = Vec::new();
    for (i, m) in sorted.iter().enumerate() {
        if is_bot(m) || !me.is(&m.author) || !mentions_claude(&m.body) {
            continue;
        }
        let answer = (i + 1..sorted.len())
            .find(|&j| !taken[j] && is_bot(sorted[j]) && !is_progress(&sorted[j].body));
        if let Some(j) = answer {
            taken[j] = true;
        }
        if first_sight && answer.is_some() {
            continue;
        }
        let kind = EventKind::ClaudeMention {
            comment_id: m.id.clone(),
            author: m.author.clone(),
            excerpt: excerpt(&m.body),
            url: m.url.clone(),
        };
        out.push(ev(target, kind, m.at));
        if let Some(a) = answer.map(|j| sorted[j]) {
            let kind = EventKind::ClaudeAnswered {
                comment_id: m.id.clone(),
                author: a.author.clone(),
                excerpt: excerpt(&a.body),
                url: a.url.clone(),
                body: a.body.clone(),
            };
            out.push(ev(target, kind, a.at));
        }
    }
    out
}

/// [`claude_events`] for one poll, plus the keys that are history. On a PR's first sight the
/// mentions already answered are history: kept in `snaps`, so no later poll or restart raises
/// them either.
pub fn claude_events_once(
    snaps: &dyn crate::SnapshotStore,
    target: &EntityRef,
    remarks: &[Remark],
    me: &Identity,
    bot: &str,
    first_sight: bool,
) -> (Vec<IntegrationEvent>, Vec<String>) {
    let all = claude_events(target, remarks, me, bot, false);
    if first_sight {
        let kept = claude_events(target, remarks, me, bot, true);
        let history: Vec<String> = all
            .iter()
            .filter(|e| !kept.iter().any(|k| k.key == e.key))
            .map(|e| e.key.clone())
            .collect();
        if let EntityRef::Pr(pr) = target
            && !history.is_empty()
        {
            snaps.add_history(pr, &history);
        }
        return (kept, history);
    }
    let history = match target {
        EntityRef::Pr(pr) => snaps.history(pr),
        _ => Vec::new(),
    };
    let events = all
        .into_iter()
        .filter(|e| !history.contains(&e.key))
        .collect();
    (events, Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_core::PrRef;

    fn base() -> PrSnapshot {
        PrSnapshot {
            host: Default::default(),
            pr: PrRef {
                provider: "github:github.com".into(),
                repo: "o/r".into(),
                number: 7,
            },
            title: "Fix login".into(),
            state: PrState::Open,
            draft: false,
            mergeable: Mergeable::Mergeable,
            review: ReviewDecision::ReviewRequired,
            checks: CheckRollup::Pending,
            head_sha: "aaa".into(),
            head_branch: "fix".into(),
            base_branch: "main".into(),
            open_threads: 0,
            updated_at: chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
            url: "https://github.com/o/r/pull/7".into(),
            approvers: Vec::new(),
            in_merge_queue: false,
            my_review: None,
        }
    }

    fn kinds(prev: &PrSnapshot, next: &PrSnapshot, failed: &[&str]) -> Vec<EventKind> {
        let failed: Vec<String> = failed.iter().map(|s| s.to_string()).collect();
        diff_pr(Some(prev), next, &failed, &default_test_pattern())
            .into_iter()
            .map(|e| e.kind)
            .collect()
    }

    #[test]
    fn identical_snapshots_yield_nothing() {
        let s = base();
        assert!(kinds(&s, &s, &[]).is_empty());
        let mut failing = base();
        failing.checks = CheckRollup::Failure;
        failing.mergeable = Mergeable::Conflict;
        assert!(kinds(&failing, &failing, &["build"]).is_empty());
    }

    #[test]
    fn draft_to_ready() {
        let mut prev = base();
        prev.draft = true;
        assert_eq!(kinds(&prev, &base(), &[]), vec![EventKind::PrReady]);
        assert_eq!(kinds(&base(), &prev, &[]), vec![EventKind::PrDraft]);
    }

    #[test]
    fn approval() {
        let mut next = base();
        next.review = ReviewDecision::Approved;
        assert_eq!(
            kinds(&base(), &next, &[]),
            vec![EventKind::PrApproved { approvers: vec![] }]
        );
        next.review = ReviewDecision::ChangesRequested;
        assert_eq!(
            kinds(&base(), &next, &[]),
            vec![EventKind::PrChangesRequested { approvers: vec![] }]
        );
    }

    #[test]
    fn a_review_that_stops_counting_is_told_once() {
        let with = |review, approvers: &[&str]| {
            let mut s = base();
            s.review = review;
            s.approvers = approvers.iter().map(|a| a.to_string()).collect();
            s
        };
        use ReviewDecision::*;
        for (prev, next) in [
            // Dismissed, or a review was asked for again.
            (with(Approved, &["ann"]), with(ReviewRequired, &["ann"])),
            (with(ChangesRequested, &[]), with(ReviewRequired, &[])),
            (with(ChangesRequested, &[]), with(None, &[])),
            (with(None, &[]), with(ReviewRequired, &[])),
            // One of two approvals is gone, and the decision is the same.
            (with(Approved, &["ann", "bo"]), with(Approved, &["bo"])),
        ] {
            let (review, approvers) = (next.review, next.approvers.clone());
            let told = vec![EventKind::PrReviewDropped { review, approvers }];
            assert_eq!(kinds(&prev, &next, &[]), told);
            assert!(kinds(&next, &next, &[]).is_empty());
        }
        let (a, b) = (
            with(Approved, &["ann", "bo"]),
            with(Approved, &["bo", "ann"]),
        );
        assert!(kinds(&a, &b, &[]).is_empty(), "the order is not news");
    }

    #[test]
    fn failed_checks_split_into_tests_and_ci() {
        let mut next = base();
        next.checks = CheckRollup::Failure;
        assert_eq!(
            kinds(&base(), &next, &["unit-tests", "lint"]),
            vec![
                EventKind::TestsFailed {
                    head_sha: "aaa".into(),
                    checks: vec!["unit-tests".into()]
                },
                EventKind::CiFailed {
                    head_sha: "aaa".into(),
                    checks: vec!["lint".into()]
                },
            ]
        );
    }

    #[test]
    fn new_commit_that_fails_again_fires_again() {
        let mut prev = base();
        prev.checks = CheckRollup::Failure;
        let mut next = prev.clone();
        next.head_sha = "bbb".into();
        assert_eq!(
            kinds(&prev, &next, &["build"]),
            vec![EventKind::CiFailed {
                head_sha: "bbb".into(),
                checks: vec!["build".into()]
            }]
        );
    }

    #[test]
    fn green_after_red_is_ci_passed() {
        let mut prev = base();
        prev.checks = CheckRollup::Failure;
        let mut next = base();
        next.checks = CheckRollup::Success;
        assert_eq!(
            kinds(&prev, &next, &[]),
            vec![EventKind::CiPassed {
                head_sha: "aaa".into()
            }]
        );
    }

    #[test]
    fn conflict_and_behind() {
        let mut next = base();
        next.mergeable = Mergeable::Conflict;
        assert_eq!(
            kinds(&base(), &next, &[]),
            vec![EventKind::MergeConflict {
                head_sha: "aaa".into()
            }]
        );
        next.mergeable = Mergeable::Behind;
        assert_eq!(
            kinds(&base(), &next, &[]),
            vec![EventKind::BranchBehind {
                head_sha: "aaa".into()
            }]
        );
    }

    #[test]
    fn leaving_the_merge_queue_unmerged_fires_once_and_merging_from_it_is_a_merge() {
        let mut queued = base();
        queued.in_merge_queue = true;
        assert_eq!(
            kinds(&queued, &base(), &[]),
            vec![EventKind::MergeQueueLeft]
        );
        assert!(kinds(&base(), &queued, &[]).is_empty());
        let mut merged = base();
        merged.state = PrState::Merged;
        assert_eq!(kinds(&queued, &merged, &[]), vec![EventKind::PrMerged]);
    }

    #[test]
    fn merge_and_close() {
        let mut next = base();
        next.state = PrState::Merged;
        assert_eq!(kinds(&base(), &next, &[]), vec![EventKind::PrMerged]);
        assert!(kinds(&next, &next, &[]).is_empty());
        next.state = PrState::Closed;
        assert_eq!(kinds(&base(), &next, &[]), vec![EventKind::PrClosed]);
    }

    #[test]
    fn merge_ready_fires_once_per_sha() {
        let mut prev = base();
        prev.review = ReviewDecision::Approved;
        let mut next = prev.clone();
        next.checks = CheckRollup::Success;
        assert_eq!(
            kinds(&prev, &next, &[]),
            vec![
                EventKind::CiPassed {
                    head_sha: "aaa".into()
                },
                EventKind::PrMergeReady {
                    head_sha: "aaa".into()
                },
            ]
        );
        assert!(kinds(&next, &next, &[]).is_empty());
        let mut draft = next.clone();
        draft.draft = true;
        assert!(!is_merge_ready(&draft));
    }

    #[test]
    fn first_sight_reports_standing_conditions_only() {
        let mut s = base();
        s.draft = true;
        s.checks = CheckRollup::Failure;
        let evs = diff_pr(None, &s, &["build".into()], &default_test_pattern());
        let kinds: Vec<_> = evs.iter().map(|e| e.kind.clone()).collect();
        assert_eq!(
            kinds,
            vec![EventKind::CiFailed {
                head_sha: "aaa".into(),
                checks: vec!["build".into()]
            }]
        );
        assert_eq!(evs[0].key, "github:github.com/o/r#7:ci_failed@aaa");
        assert!(diff_pr(None, &base(), &[], &default_test_pattern()).is_empty());
    }

    fn mine(state: pabrica_core::MyReviewState) -> PrSnapshot {
        let mut s = base();
        s.my_review = Some(pabrica_core::MyReview {
            state,
            commit: Some("aaa".into()),
        });
        s
    }

    #[test]
    fn my_approval_reset_and_reapproval() {
        use pabrica_core::MyReviewState::*;
        let approved = mine(Approved);
        let mut pushed = mine(Dismissed);
        pushed.head_sha = "bbb".into();
        assert_eq!(
            kinds(&approved, &pushed, &[]),
            vec![EventKind::MyApprovalReset {
                head_sha: "bbb".into()
            }]
        );
        // ADO and GitLab drop the vote or the approval instead of dismissing it.
        assert_eq!(
            kinds(&approved, &base(), &[]),
            vec![EventKind::MyApprovalReset {
                head_sha: "aaa".into()
            }]
        );
        assert_eq!(
            kinds(&pushed, &approved, &[]),
            vec![EventKind::MyApproved {
                head_sha: "aaa".into()
            }]
        );
        assert!(kinds(&approved, &approved, &[]).is_empty());
        assert!(kinds(&mine(Commented), &mine(ChangesRequested), &[]).is_empty());
        assert!(
            diff_pr(None, &approved, &[], &default_test_pattern()).is_empty(),
            "first sight is not a change"
        );
        let mut merged = pushed.clone();
        merged.state = PrState::Merged;
        assert_eq!(kinds(&approved, &merged, &[]), vec![EventKind::PrMerged]);
    }
}

#[cfg(test)]
mod my_thread_tests {
    use super::*;
    use pabrica_core::PrRef;

    fn target() -> EntityRef {
        EntityRef::Pr(PrRef {
            provider: "github:github.com".into(),
            repo: "o/r".into(),
            number: 7,
        })
    }

    fn me() -> Identity {
        Identity {
            provider: "github:github.com".into(),
            login: "octo-me".into(),
            display_name: None,
        }
    }

    fn note(id: &str, author: &str, body: &str, minute: i64) -> Remark {
        Remark {
            id: id.into(),
            author: author.into(),
            body: body.into(),
            url: format!("https://example.test/c/{id}"),
            at: chrono::DateTime::from_timestamp(1_800_000_000 + minute * 60, 0).unwrap(),
        }
    }

    fn thread(id: &str, notes: Vec<Remark>) -> SeenThread {
        SeenThread {
            id: id.into(),
            resolved: false,
            outdated: false,
            notes,
        }
    }

    fn kinds(threads: &[SeenThread]) -> Vec<EventKind> {
        my_thread_events(&target(), threads, &me())
            .into_iter()
            .map(|e| e.kind)
            .collect()
    }

    #[test]
    fn only_threads_i_started_count() {
        let t = thread("T1", vec![note("1", "sam", "Why?", 0)]);
        assert!(kinds(&[t]).is_empty());
    }

    #[test]
    fn my_open_comment_then_the_authors_reply() {
        let waiting = thread(
            "T1",
            vec![note("1", "octo-me", "Cap the backoff at 30s", 0)],
        );
        let got = kinds(std::slice::from_ref(&waiting));
        assert_eq!(got.len(), 1);
        assert!(matches!(
            &got[0],
            EventKind::MyReviewComment { thread_id, wants_change: true, .. } if thread_id == "T1"
        ));
        let mut answered = waiting.clone();
        answered.notes.push(note("2", "sam", "Done", 5));
        let got = kinds(&[answered.clone()]);
        assert!(matches!(
            &got[1],
            EventKind::MyCommentAnswered { reply_id, author, excerpt, .. }
                if reply_id == "2" && author == "sam" && excerpt == "Done"
        ));
        let evs = my_thread_events(&target(), &[answered.clone()], &me());
        assert_eq!(evs[0].key, pabrica_core::my_comment_key(&target(), "T1"));
        // My follow-up puts the ball back with the author.
        answered.notes.push(note("3", "octo-me", "Not quite", 6));
        assert_eq!(kinds(&[answered]).len(), 1);
    }

    #[test]
    fn outdated_counts_as_an_answer_and_resolved_closes() {
        let mut t = thread("T1", vec![note("1", "octo-me", "nit: spacing", 0)]);
        t.outdated = true;
        let got = kinds(std::slice::from_ref(&t));
        assert!(matches!(
            &got[0],
            EventKind::MyReviewComment {
                wants_change: false,
                ..
            }
        ));
        assert!(matches!(
            &got[1],
            EventKind::MyCommentAnswered { reply_id, .. } if reply_id == "outdated"
        ));
        t.resolved = true;
        assert_eq!(
            kinds(&[t]),
            vec![EventKind::MyCommentResolved {
                thread_id: "T1".into()
            }]
        );
    }
}

#[cfg(test)]
mod claude_tests {
    use super::*;
    use pabrica_core::PrRef;

    fn target() -> EntityRef {
        EntityRef::Pr(PrRef {
            provider: "github:github.com".into(),
            repo: "o/r".into(),
            number: 7,
        })
    }

    fn me() -> Identity {
        Identity {
            provider: "github:github.com".into(),
            login: "octo-me".into(),
            display_name: None,
        }
    }

    fn remark(id: &str, author: &str, body: &str, minute: i64) -> Remark {
        Remark {
            id: id.into(),
            author: author.into(),
            body: body.into(),
            url: format!("https://example.test/c/{id}"),
            at: chrono::DateTime::from_timestamp(1_800_000_000 + minute * 60, 0).unwrap(),
        }
    }

    fn kinds(remarks: &[Remark], first_sight: bool) -> Vec<EventKind> {
        claude_events(&target(), remarks, &me(), "claude[bot]", first_sight)
            .into_iter()
            .map(|e| e.kind)
            .collect()
    }

    #[test]
    fn a_claude_code_reply_under_my_name_answers_and_is_no_mention() {
        let remarks = [
            remark("1", "octo-me", "@claude check the canary", 0),
            remark(
                "2",
                "octo-me",
                "> 🤖 **Claude Code**, acting on the `@claude` ask: done.",
                1,
            ),
        ];
        let k = kinds(&remarks, false);
        assert_eq!(k.len(), 2, "{k:?}");
        assert!(matches!(&k[0], EventKind::ClaudeMention { comment_id, .. } if comment_id == "1"));
        assert!(matches!(&k[1], EventKind::ClaudeAnswered { comment_id, .. } if comment_id == "1"));
    }

    #[test]
    fn claude_is_a_whole_word_in_any_case() {
        for yes in [
            "@claude please look",
            "Hey @Claude, why?",
            "ping @CLAUDE.",
            "(@claude)",
            "`@claude` in code still counts",
            "> @claude quoted counts too",
            "line one\n@claude on line two",
        ] {
            assert!(mentions_claude(yes), "{yes}");
        }
        for no in [
            "claude without the at",
            "@claudette",
            "@claude-bot",
            "@claude_code",
            "mail me at x@claude.ai",
            "@someone/claude",
        ] {
            assert!(!mentions_claude(no), "{no}");
        }
    }

    #[test]
    fn only_my_mentions_count_and_a_later_bot_reply_answers_them() {
        let remarks = [
            remark("1", "sam", "@claude what about me?", 0),
            remark("2", "octo-me", "@claude why is the list slow?", 1),
            remark("3", "claude[bot]", "Claude Code is working…", 2),
            remark("4", "claude[bot]", "It re-sorts on every poll.", 3),
        ];
        let got = kinds(&remarks, false);
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(
            matches!(&got[0], EventKind::ClaudeMention { comment_id, .. } if comment_id == "2")
        );
        assert!(matches!(
            &got[1],
            EventKind::ClaudeAnswered { comment_id, excerpt, url, .. }
                if comment_id == "2" && excerpt == "It re-sorts on every poll."
                    && url.ends_with("/c/4")
        ));
    }

    #[test]
    fn a_working_comment_or_an_earlier_reply_is_not_an_answer() {
        let remarks = [
            remark("0", "claude[bot]", "Earlier answer to something else", 0),
            remark("1", "octo-me", "@claude fix the flaky test", 1),
            remark("2", "claude[bot]", "Claude Code is working… ⏳", 2),
            remark("3", "claude", "A person named claude is not the bot", 3),
        ];
        let got = kinds(&remarks, false);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(matches!(&got[0], EventKind::ClaudeMention { .. }));
    }

    #[test]
    fn first_sight_skips_mentions_already_answered() {
        let remarks = [
            remark("1", "octo-me", "@claude old question", 0),
            remark("2", "claude[bot]", "Old answer", 1),
            remark("3", "octo-me", "@claude new question", 2),
        ];
        let got = kinds(&remarks, true);
        assert_eq!(got.len(), 1);
        assert!(
            matches!(&got[0], EventKind::ClaudeMention { comment_id, .. } if comment_id == "3")
        );
        // Keys follow the comment id, so a repeat poll dedupes.
        let evs = claude_events(&target(), &remarks, &me(), "claude[bot]", true);
        assert_eq!(evs[0].key, "github:github.com/o/r#7:claude_mention:3");
    }
}

#[cfg(test)]
mod pairing_tests {
    use super::*;
    use pabrica_core::PrRef;

    fn r(id: &str, author: &str, body: &str, min: i64) -> Remark {
        Remark {
            id: id.into(),
            author: author.into(),
            body: body.into(),
            url: format!("https://github.com/o/r/pull/7#c{id}"),
            at: chrono::DateTime::from_timestamp(1_800_000_000 + min * 60, 0).unwrap(),
        }
    }

    #[test]
    fn one_bot_reply_answers_only_the_first_of_two_mentions() {
        let target = EntityRef::Pr(PrRef {
            provider: "github:github.com".into(),
            repo: "o/r".into(),
            number: 7,
        });
        let me = Identity {
            provider: "github:github.com".into(),
            login: "octo-me".into(),
            display_name: None,
        };
        let remarks = [
            r("1", "octo-me", "@claude first?", 0),
            r("2", "octo-me", "@claude second?", 1),
            r("3", "claude[bot]", "Answer to the first.", 2),
        ];
        let answered: Vec<String> = claude_events(&target, &remarks, &me, "claude[bot]", false)
            .into_iter()
            .filter_map(|e| match e.kind {
                EventKind::ClaudeAnswered { comment_id, .. } => Some(comment_id),
                _ => None,
            })
            .collect();
        assert_eq!(answered, ["1"], "the second mention is still open");
    }

    #[test]
    fn a_mention_answered_before_tracking_stays_history_after_a_restart() {
        let pr = PrRef {
            provider: "github:github.com".into(),
            repo: "o/r".into(),
            number: 7,
        };
        let target = EntityRef::Pr(pr);
        let me = Identity {
            provider: "github:github.com".into(),
            login: "octo-me".into(),
            display_name: None,
        };
        let mut remarks = vec![
            r("1", "octo-me", "@claude old?", 0),
            r("2", "claude[bot]", "Old answer.", 1),
        ];
        let snaps = crate::MemorySnapshots::default();
        let (first, history) =
            claude_events_once(&snaps, &target, &remarks, &me, "claude[bot]", true);
        assert!(first.is_empty());
        assert_eq!(history.len(), 2);
        // A new process: nothing in memory, the snapshot store remembers.
        remarks.push(r("3", "octo-me", "@claude new?", 2));
        let (later, _) = claude_events_once(&snaps, &target, &remarks, &me, "claude[bot]", false);
        let ids: Vec<&str> = later
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::ClaudeMention { comment_id, .. } => Some(comment_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(ids, ["3"]);
        assert_eq!(later.len(), 1);
    }
}
