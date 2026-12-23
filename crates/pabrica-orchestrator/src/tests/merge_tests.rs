//! A merge cannot be undone: the approval, the commit and the checks are read again first.

use super::models::merge_ready;
use super::review3::fresh_reads;
use super::*;

type Asked = tokio::task::JoinHandle<Result<Reply, EngineError>>;

fn merge() -> Command {
    Command::PrMerge {
        pr: pr_ref(),
        method: MergeMethod::Squash,
    }
}

fn dropped(review: ReviewDecision) -> EventKind {
    let approvers = vec![];
    EventKind::PrReviewDropped { review, approvers }
}

/// Presses Merge; gives the question's id and text, and the answer to come.
async fn press(h: &H) -> (String, String, Asked) {
    let engine = h.engine.clone();
    let answer = tokio::spawn(async move { engine.call(merge()).await });
    loop {
        if let Ok(Event::ConfirmRequest { id, title, .. }) = h.events.recv_async().await {
            return (id, title, answer);
        }
    }
}

async fn yes(h: &H, id: String, answer: Asked) -> Result<Reply, EngineError> {
    let allow = Command::AppConfirm {
        id,
        allow: true,
        for_connection: false,
    };
    h.call(allow).await;
    answer.await.unwrap()
}

/// What the host says from now on.
fn host_says(h: &H, change: impl FnOnce(&mut PrDetail)) {
    let mut all = h.provider.details.lock().unwrap();
    change(all.get_mut(&pr_ref()).unwrap());
}

async fn merge_task(h: &H) -> Task {
    let mut open = h.tasks().await.into_iter();
    open.find(|t| t.kind == TaskKind::Merge && t.is_open())
        .expect("an open Merge task")
}

fn merged(h: &H) -> bool {
    !h.provider.actions.lock().unwrap().is_empty()
}

/// A merge-ready row: with its own Merge step, as rows have by default, or one made by the event.
async fn ready(pipeline: bool) -> H {
    let h = H::new();
    if !pipeline {
        merge_ready(&h).await;
        return h;
    }
    let id = h.feature("mine").await;
    let d = detail(PrState::Open, "x", "");
    h.provider.details.lock().unwrap().insert(pr_ref(), d);
    let patch = RowPatch {
        pr: Some(Some(pr_ref())),
        ..Default::default()
    };
    h.call(Command::RowUpdate { id, patch }).await;
    for t in h.tasks().await {
        if t.kind != TaskKind::Merge {
            let close = Command::TaskClose {
                id: t.id,
                resolution: Resolution::Done,
                note: None,
            };
            let _ = h.engine.call(close).await;
        }
    }
    let head_sha = "abc".into();
    h.integrate(EventKind::PrMergeReady { head_sha });
    h.until(|| async { merge_task(&h).await.status == TaskStatus::Blocked })
        .await;
    h
}

async fn loses_its_approval(h: &H) {
    let review = ReviewDecision::ReviewRequired;
    host_says(h, |d| d.snapshot.review = review);
    h.integrate(dropped(review));
    h.until(|| async { merge_task(h).await.waits.is_some() })
        .await;
}

#[tokio::test]
async fn a_merge_task_waits_while_the_approval_is_gone_and_comes_back() {
    let (gone, changes) = (
        ReviewDecision::ReviewRequired,
        ReviewDecision::ChangesRequested,
    );
    let approvers = vec![];
    let asked = EventKind::PrChangesRequested { approvers };
    for (lost, now, why) in [
        (dropped(gone), gone, "no longer counts"),
        (asked, changes, "Changes were requested"),
    ] {
        for pipeline in [true, false] {
            let h = ready(pipeline).await;
            let id = merge_task(&h).await.id;
            h.status_is(&id, TaskStatus::Blocked).await;
            host_says(&h, |d| d.snapshot.review = now);
            h.integrate(lost.clone());
            h.status_is(&id, TaskStatus::Waiting).await;
            let t = h.task(&id).await;
            assert!(t.waits.as_ref().unwrap().contains(why), "{:?}", t.waits);
            let all = h.notifications().await;
            let mut open = all.iter().filter(|n| n.resolved_at.is_none());
            assert!(!open.any(|n| n.kind == NotificationKind::MergeReady));

            host_says(&h, |d| d.snapshot.review = ReviewDecision::Approved);
            let approvers = vec!["sam".into()];
            h.integrate(EventKind::PrApproved { approvers });
            let head_sha = "abc".into();
            h.integrate(EventKind::PrMergeReady { head_sha });
            h.status_is(&id, TaskStatus::Blocked).await;
            assert_eq!(h.task(&id).await.waits, None);
        }
    }
}

#[tokio::test]
async fn a_merge_reads_the_pr_again_and_stops_when_it_changed() {
    type Change = fn(&mut PrDetail);
    let cases: [(Change, &str); 6] = [
        (
            |d| d.snapshot.review = ReviewDecision::ReviewRequired,
            "no longer approved",
        ),
        (
            |d| d.snapshot.review = ReviewDecision::ChangesRequested,
            "changes were requested",
        ),
        (|d| d.snapshot.head_sha = "def".into(), "new commits"),
        (
            |d| {
                d.snapshot.checks = CheckRollup::Failure;
                d.checks = vec![CheckRun {
                    name: "build".into(),
                    state: CheckRollup::Failure,
                    url: None,
                    summary: None,
                }];
            },
            "a check failed: build",
        ),
        (|d| d.snapshot.state = PrState::Closed, "closed"),
        (|d| d.snapshot.state = PrState::Merged, "already merged"),
    ];
    for pipeline in [true, false] {
        for (change, why) in cases {
            let h = ready(pipeline).await;
            let (id, _, answer) = press(&h).await;
            host_says(&h, change);
            let e = yes(&h, id, answer).await.unwrap_err();
            assert_eq!(e.code, ErrorCode::Conflict);
            assert!(e.message.contains(why), "{why}: {}", e.message);
            assert!(!merged(&h), "{why}");
        }
    }
}

#[tokio::test]
async fn a_merge_that_cannot_read_the_pr_merges_nothing() {
    let h = ready(true).await;
    let (id, _, answer) = press(&h).await;
    *h.provider.fail_fresh.lock().unwrap() = true;
    let e = yes(&h, id, answer).await.unwrap_err();
    assert!(e.message.contains("nothing was merged"), "{}", e.message);
    assert!(!merged(&h));
}

#[tokio::test]
async fn an_unchanged_pr_merges_after_one_fresh_read() {
    let h = ready(true).await;
    let (id, title, answer) = press(&h).await;
    assert!(!title.contains("no approval"));
    let reads = fresh_reads(&h);
    yes(&h, id, answer).await.unwrap();
    assert_eq!(fresh_reads(&h), reads + 1);
    let expected = ProviderAction::Merge {
        pr: pr_ref(),
        method: MergeMethod::Squash,
        sha: Some("abc".into()),
    };
    assert_eq!(h.provider.actions.lock().unwrap()[0], expected);
}

#[tokio::test]
async fn a_merge_on_purpose_without_an_approval_says_so_first() {
    let h = ready(false).await;
    loses_its_approval(&h).await;
    let (id, title, answer) = press(&h).await;
    let first = title.lines().next().unwrap();
    assert!(first.contains("with no approval"), "{title}");
    yes(&h, id, answer).await.unwrap();
    assert!(merged(&h));

    // A row's own Merge step was never offered without one.
    let h = ready(true).await;
    loses_its_approval(&h).await;
    let e = h.engine.call(merge()).await.unwrap_err();
    assert!(e.message.contains("not approved"), "{}", e.message);
}

#[test]
fn a_read_from_before_a_dismissal_does_not_bring_the_approval_back() {
    use crate::state::State;
    let at = |secs| t0() + chrono::Duration::seconds(secs);
    let mut s = State::new(Default::default(), &Config::default(), t0());
    let read = |secs, review| {
        let mut d = detail(PrState::Open, "x", "");
        d.snapshot.review = review;
        d.fetched_at = Some(at(secs));
        d
    };
    let gone = ReviewDecision::ReviewRequired;
    let shown = |s: &State| s.pr_snapshot(&pr_ref()).unwrap().review;
    s.on_pr_detail(read(0, ReviewDecision::Approved), at(0));
    let ev = IntegrationEvent::new(EntityRef::Pr(pr_ref()), dropped(gone), at(10));
    s.on_integration(ev, at(10));
    s.on_pr_detail(read(9, ReviewDecision::Approved), at(11));
    assert_eq!(shown(&s), gone, "asked a second before the dismissal");
    s.on_pr_detail(read(12, ReviewDecision::Approved), at(13));
    assert_eq!(shown(&s), ReviewDecision::Approved, "approved again since");
}

#[test]
fn a_review_event_saves_who_approves_now() {
    use crate::state::State;
    let mut s = State::new(Default::default(), &Config::default(), t0());
    let mut d = detail(PrState::Open, "x", "");
    d.snapshot.approvers = vec!["ann".into(), "bo".into()];
    s.on_pr_detail(d, t0());
    let who = |names: &[&str]| -> Vec<String> { names.iter().map(|n| n.to_string()).collect() };
    let review = ReviewDecision::Approved;
    for (kind, now) in [
        (
            EventKind::PrReviewDropped {
                review,
                approvers: who(&["bo"]),
            },
            who(&["bo"]),
        ),
        (EventKind::PrChangesRequested { approvers: vec![] }, vec![]),
        (
            EventKind::PrApproved {
                approvers: who(&["cy"]),
            },
            who(&["cy"]),
        ),
    ] {
        s.on_integration(
            IntegrationEvent::new(EntityRef::Pr(pr_ref()), kind, t0()),
            t0(),
        );
        assert_eq!(s.pr_snapshot(&pr_ref()).unwrap().approvers, now);
    }
}

#[tokio::test]
async fn a_dropped_approval_brings_back_the_reviews_it_closed() {
    let h = H::new();
    h.call(Command::OrchestratorPause).await;
    let d = detail(PrState::Open, "feat", "");
    h.provider.details.lock().unwrap().insert(pr_ref(), d);
    h.integrate(EventKind::ReviewRequested);
    let of = |kind: TaskKind| {
        let h = &h;
        async move { h.tasks().await.into_iter().find(|t| t.kind == kind) }
    };
    let kinds = [TaskKind::PrSummary, TaskKind::CodeReview];
    for kind in kinds {
        h.until(|| async { of(kind).await.is_some_and(|t| !t.is_open()) })
            .await;
    }
    // One I closed myself is not brought back.
    let mine = of(TaskKind::CodeReview).await.unwrap().id;
    h.call(Command::TaskReopen {
        id: mine.clone(),
        note: None,
    })
    .await;
    h.call(Command::TaskClose {
        id: mine.clone(),
        resolution: Resolution::Cancelled,
        note: None,
    })
    .await;
    let review = ReviewDecision::ReviewRequired;
    host_says(&h, |d| d.snapshot.review = review);
    h.integrate(dropped(review));
    h.until(|| async { of(TaskKind::PrSummary).await.unwrap().is_open() })
        .await;
    assert!(!h.task(&mine).await.is_open());

    // Approved again: closed again, and only once more.
    host_says(&h, |d| d.snapshot.review = ReviewDecision::Approved);
    h.integrate(EventKind::PrApproved { approvers: vec![] });
    h.until(|| async { !of(TaskKind::PrSummary).await.unwrap().is_open() })
        .await;
}
