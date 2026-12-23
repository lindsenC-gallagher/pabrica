//! A merge cannot be undone: the approval, the commit and the checks are read again first.

use super::models::merge_ready;
use super::review3::fresh_reads;
use super::*;

type Asked = tokio::task::JoinHandle<Result<Reply, EngineError>>;

fn merge_cmd() -> Command {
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
    let answer = tokio::spawn(async move { engine.call(merge_cmd()).await });
    let (id, title) = question(h).await;
    (id, title, answer)
}

/// The next question about a merge.
async fn question(h: &H) -> (String, String) {
    loop {
        let next = tokio::time::timeout(Duration::from_secs(5), h.events.recv_async());
        if let Ok(Event::ConfirmRequest { id, title, .. }) = next.await.expect("a question") {
            return (id, title);
        }
    }
}

async fn answer(h: &H, id: String, allow: bool) {
    let answer = Command::AppConfirm {
        id,
        allow,
        for_connection: false,
    };
    h.call(answer).await;
}

fn fails(d: &mut PrDetail, name: &str) {
    check(d, name, CheckRollup::Failure);
}

fn check(d: &mut PrDetail, name: &str, state: CheckRollup) {
    d.snapshot.checks = state;
    d.checks.push(CheckRun {
        name: name.into(),
        state,
        url: None,
        summary: None,
    });
}

/// What the host says about whether check `name` must pass.
fn must_pass(h: &H, name: &str, required: bool) {
    let mut all = h.provider.required.lock().unwrap();
    all.insert(name.into(), required);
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
    if !pipeline {
        let h = H::new();
        merge_ready(&h).await;
        return h;
    }
    offered(with_merge_step().await).await
}

async fn offered(h: H) -> H {
    let head_sha = "abc".into();
    h.integrate(EventKind::PrMergeReady { head_sha });
    h.until(|| async { merge_task(&h).await.status == TaskStatus::Blocked })
        .await;
    h
}

/// A row whose only open task is its own Merge step, not offered yet.
async fn with_merge_step() -> H {
    with_merge_step_on(H::new()).await
}

async fn with_merge_step_on(h: H) -> H {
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
        (|d| fails(d, "build"), "a required check failed: build"),
        (|d| d.snapshot.state = PrState::Closed, "closed"),
        (|d| d.snapshot.state = PrState::Merged, "already merged"),
    ];
    for pipeline in [true, false] {
        for (change, why) in cases {
            let h = ready(pipeline).await;
            must_pass(&h, "build", true);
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
    let e = h.engine.call(merge_cmd()).await.unwrap_err();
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

#[tokio::test]
async fn a_check_that_failed_since_the_question_is_asked_about_again() {
    for pipeline in [true, false] {
        for (says, line) in [
            (Some(false), "lint-docs failed, not required"),
            (None, "lint-docs failed, and pabrica cannot tell"),
        ] {
            for allow in [true, false] {
                let h = ready(pipeline).await;
                if let Some(required) = says {
                    must_pass(&h, "lint-docs", required);
                }
                let (id, title, merge) = press(&h).await;
                assert!(!title.contains("lint-docs"));
                host_says(&h, |d| fails(d, "lint-docs"));
                answer(&h, id, true).await;
                let (id, title) = question(&h).await;
                assert!(title.contains(line), "{title}");
                assert!(!merged(&h), "not before I say yes to this");
                answer(&h, id, allow).await;
                assert_eq!(merge.await.unwrap().is_ok(), allow, "{line}");
                assert_eq!(merged(&h), allow);
            }
        }
    }
}

#[tokio::test]
async fn a_check_that_already_failed_is_named_in_the_first_question() {
    let h = ready(false).await;
    must_pass(&h, "lint-docs", false);
    host_says(&h, |d| fails(d, "lint-docs"));
    h.call(Command::PrGet {
        pr: pr_ref(),
        fresh: true,
    })
    .await;
    let (id, title, merge) = press(&h).await;
    assert!(title.contains("lint-docs failed, not required"), "{title}");
    yes(&h, id, merge).await.unwrap();
    assert!(merged(&h), "one question is enough");

    // Another one failed as well: that is new.
    let h = ready(false).await;
    for name in ["lint-docs", "links"] {
        must_pass(&h, name, false);
    }
    let (id, _, merge) = press(&h).await;
    host_says(&h, |d| fails(d, "lint-docs"));
    answer(&h, id, true).await;
    let (id, _) = question(&h).await;
    host_says(&h, |d| fails(d, "links"));
    answer(&h, id, true).await;
    let (id, title) = question(&h).await;
    assert!(title.contains("links failed"), "{title}");
    assert!(!merged(&h));
    yes(&h, id, merge).await.unwrap();
    assert!(merged(&h));
}

/// An optional check that always fails: the PR is never merge-ready, so its Merge step was never
/// offered, and I can still merge it on purpose.
#[tokio::test]
async fn a_pr_with_an_optional_failure_from_the_start_merges_on_purpose() {
    let rows = |review, required| async move {
        let h = with_merge_step().await;
        must_pass(&h, "lint-docs", required);
        host_says(&h, |d| {
            fails(d, "lint-docs");
            d.snapshot.review = review;
        });
        h.call(Command::PrGet {
            pr: pr_ref(),
            fresh: true,
        })
        .await;
        h
    };
    let approved = ReviewDecision::Approved;
    let h = rows(approved, false).await;
    let (id, title, asked) = press(&h).await;
    assert!(title.contains("lint-docs failed, not required"), "{title}");
    yes(&h, id, asked).await.unwrap();
    assert!(merged(&h));

    for (review, required, why) in [
        (approved, true, "a required check failed: lint-docs"),
        (ReviewDecision::ReviewRequired, false, "not approved"),
    ] {
        let h = rows(review, required).await;
        let e = h.engine.call(merge_cmd()).await.unwrap_err();
        assert!(e.message.contains(why), "{}", e.message);
        assert!(!merged(&h));
    }
}

#[tokio::test]
async fn a_check_that_still_runs_is_named_and_a_required_one_stops_the_merge() {
    for (says, line) in [
        (Some(false), "docs is still running, not required"),
        (None, "docs is still running, and pabrica cannot tell"),
    ] {
        let h = ready(false).await;
        if let Some(required) = says {
            must_pass(&h, "docs", required);
        }
        let (id, _, merge) = press(&h).await;
        host_says(&h, |d| check(d, "docs", CheckRollup::Pending));
        answer(&h, id, true).await;
        let (id, title) = question(&h).await;
        assert!(title.contains(line), "{title}");
        assert!(!merged(&h), "not before I say yes to this");
        yes(&h, id, merge).await.unwrap();
        assert!(merged(&h));
    }
    let h = ready(false).await;
    must_pass(&h, "docs", true);
    let (id, _, merge) = press(&h).await;
    host_says(&h, |d| check(d, "docs", CheckRollup::Pending));
    let e = yes(&h, id, merge).await.unwrap_err();
    let want = "a required check is still running: docs";
    assert!(e.message.contains(want), "{}", e.message);
    assert!(!merged(&h));
}

#[tokio::test]
async fn a_merge_says_when_not_all_checks_could_be_read() {
    let h = ready(false).await;
    let (id, _, merge) = press(&h).await;
    host_says(&h, |d| d.checks_cut = true);
    answer(&h, id, true).await;
    let (id, title) = question(&h).await;
    assert!(title.contains("could not read all checks"), "{title}");
    yes(&h, id, merge).await.unwrap();
    assert!(merged(&h));
}

#[tokio::test]
async fn a_merge_the_host_refuses_says_why_and_is_still_offered() {
    for pipeline in [true, false] {
        let h = ready(pipeline).await;
        let (id, _, merge) = press(&h).await;
        host_says(&h, |d| {
            d.snapshot.host = HostMerge::Refuses("some threads are not resolved".into());
        });
        let e = yes(&h, id, merge).await.unwrap_err();
        let want = "does not merge this PR yet: some threads are not resolved";
        assert!(e.message.contains(want), "{}", e.message);
        assert!(!merged(&h));
        host_says(&h, |d| d.snapshot.host = HostMerge::Allows);
        let (id, _, merge) = press(&h).await;
        yes(&h, id, merge).await.unwrap();
        assert!(merged(&h));
    }
}

/// GitHub says UNKNOWN for a while after another PR in the repo merged.
#[tokio::test]
async fn a_merge_waits_while_the_host_works_out_if_it_can_merge() {
    for pipeline in [true, false] {
        let h = ready(pipeline).await;
        let (id, _, merge) = press(&h).await;
        *h.provider.unknown_reads.lock().unwrap() = 3;
        yes(&h, id, merge).await.unwrap();
        assert!(merged(&h));

        // The saved copy says unknown already, and the host takes too long.
        let h = ready(pipeline).await;
        host_says(&h, |d| d.snapshot.mergeable = Mergeable::Unknown);
        let fresh = Command::PrGet {
            pr: pr_ref(),
            fresh: true,
        };
        h.call(fresh).await;
        let id = merge_task(&h).await.id;
        let e = h.engine.call(merge_cmd()).await.unwrap_err();
        let want = "GitHub is still checking";
        assert!(e.message.contains(want), "{}", e.message);
        assert!(!merged(&h));
        assert_eq!(
            h.task(&id).await.status,
            TaskStatus::Blocked,
            "still offered"
        );
        let mut labels = Vec::new();
        while let Ok(ev) = h.events.try_recv() {
            if let Event::Activity { activities } = ev {
                labels.push(activities.into_iter().map(|a| a.label).collect::<Vec<_>>());
            }
        }
        let asking = |l: &Vec<String>| {
            l.iter()
                .any(|l| l.starts_with("Asking GitHub if it can merge"))
        };
        assert!(labels.iter().any(asking), "{labels:?}");
        assert!(!asking(labels.last().unwrap()), "and it ends");

        // Once the host knows, the same press gets the question.
        host_says(&h, |d| d.snapshot.mergeable = Mergeable::Mergeable);
        let (id, _, merge) = press(&h).await;
        yes(&h, id, merge).await.unwrap();
        assert!(merged(&h));
    }
}

/// The read was asked before the dismissal, so it still says approved.
#[tokio::test]
async fn a_dismissal_told_while_the_read_runs_stops_the_merge() {
    for pipeline in [true, false] {
        let h = ready(pipeline).await;
        let (id, _, merge) = press(&h).await;
        let before = h.clock.now() - chrono::Duration::seconds(5);
        host_says(&h, |d| d.fetched_at = Some(before));
        h.integrate(dropped(ReviewDecision::ReviewRequired));
        h.until(|| async { merge_task(&h).await.waits.is_some() })
            .await;
        let e = yes(&h, id, merge).await.unwrap_err();
        assert!(e.message.contains("no longer approved"), "{}", e.message);
        assert!(!merged(&h));
    }
}

/// A detail read saw the drop. The approval came back before the next poll, whose own copy then
/// shows no change, so it sends no event.
#[tokio::test]
async fn a_poll_that_sees_no_change_still_ends_a_wait_for_approval() {
    let every = Some(Duration::from_millis(20));
    let (store, provider) = (Arc::new(MemoryStore::new()), FakeProvider::default());
    let h = H::build(store, LiveDriver::default(), config(), provider, every);
    let h = offered(with_merge_step_on(h).await).await;
    let id = merge_task(&h).await.id;
    host_says(&h, |d| d.snapshot.review = ReviewDecision::ReviewRequired);
    let fresh = Command::PrGet {
        pr: pr_ref(),
        fresh: true,
    };
    h.call(fresh).await;
    h.until(|| async { h.task(&id).await.waits.is_some() })
        .await;

    host_says(&h, |d| d.snapshot.review = ReviewDecision::Approved);
    let seen = detail(PrState::Open, "x", "").snapshot;
    let at = h.clock.now() + chrono::Duration::seconds(1);
    h.provider.polled.lock().unwrap().push((at, seen));
    h.call(Command::PrRefreshAll).await;
    h.status_is(&id, TaskStatus::Blocked).await;
    assert_eq!(h.task(&id).await.waits, None);
}

#[test]
fn a_poll_asked_before_a_read_does_not_undo_it() {
    use crate::state::State;
    let at = |secs| t0() + chrono::Duration::seconds(secs);
    let mut s = State::new(Default::default(), &Config::default(), t0());
    let mut d = detail(PrState::Open, "x", "");
    d.snapshot.review = ReviewDecision::ReviewRequired;
    d.fetched_at = Some(at(5));
    s.on_pr_detail(d, at(6));
    let polled = detail(PrState::Open, "x", "").snapshot;
    let review = |s: &State| s.pr_snapshot(&pr_ref()).unwrap().review;
    s.on_pr_polled(polled.clone(), at(4), at(7));
    assert_eq!(review(&s), ReviewDecision::ReviewRequired);
    s.on_pr_polled(polled, at(8), at(9));
    assert_eq!(review(&s), ReviewDecision::Approved);
}

#[tokio::test]
async fn a_closed_row_stops_the_poll_of_its_pr_and_drops_the_polls_copy() {
    let h = ready(true).await;
    let row = merge_task(&h).await.row_id;
    let dropped = || async {
        let filter = serde_json::from_value(serde_json::json!({ "name": "pr.polled" })).unwrap();
        matches!(h.call(Command::ActionsList(filter)).await, Reply::Actions(a) if !a.is_empty())
    };
    assert!(!dropped().await);
    let close = serde_json::json!({ "method": "row.close", "params": { "id": row } });
    h.call(serde_json::from_value(close).unwrap()).await;
    h.until(dropped).await;
}

async fn merge_waits(h: &H) -> Option<String> {
    let id = merge_task(h).await.id;
    match h.call(Command::TaskGet { id }).await {
        Reply::Task(t) => t.merge_waits,
        r => panic!("{r:?}"),
    }
}

/// A row still on "Mark PR ready": Merge says so, and never blames new commits.
#[tokio::test]
async fn a_merge_that_is_not_ready_says_what_it_waits_for() {
    let h = H::new();
    let id = h.feature("mine").await;
    assert_eq!(
        merge_waits(&h).await.as_deref(),
        Some("This row has no PR to merge yet.")
    );
    let mut d = detail(PrState::Open, "x", "");
    d.snapshot.draft = true;
    h.provider.details.lock().unwrap().insert(pr_ref(), d);
    let patch = RowPatch {
        pr: Some(Some(pr_ref())),
        ..Default::default()
    };
    h.call(Command::RowUpdate { id, patch }).await;
    let fresh = Command::PrGet {
        pr: pr_ref(),
        fresh: true,
    };
    h.call(fresh.clone()).await;
    let why = merge_waits(&h).await.unwrap();
    let start = "This PR is not ready to merge: it is a draft. To do first: ";
    assert!(why.starts_with(start), "{why}");
    assert!(why.contains("Mark PR ready"), "{why}");
    let e = h.engine.call(merge_cmd()).await.unwrap_err();
    assert_eq!(e.message, why, "the key says the same");

    // Ready on the host, and pabrica read that before the event came: I can merge.
    host_says(&h, |d| d.snapshot.draft = false);
    h.call(fresh).await;
    assert_eq!(merge_waits(&h).await, None);
    let (id, _, asked) = press(&h).await;
    yes(&h, id, asked).await.unwrap();
    assert!(merged(&h));
}

#[tokio::test]
async fn a_merge_question_ends_when_it_needs_no_answer() {
    let events = [
        (Some(EventKind::PrMerged), "already merged"),
        (Some(EventKind::PrClosed), "was closed"),
        (None, "not confirmed in time"),
    ];
    for (event, why) in events {
        for pipeline in [true, false] {
            let h = ready(pipeline).await;
            let (id, _, asked) = press(&h).await;
            match event.clone() {
                Some(e) => h.integrate(e),
                None => {
                    h.clock.advance(chrono::Duration::minutes(11));
                    h.tasks().await;
                }
            }
            let e = asked.await.unwrap().unwrap_err();
            assert!(e.message.contains(why), "{}", e.message);
            let ended = loop {
                let next = tokio::time::timeout(Duration::from_secs(5), h.events.recv_async());
                if let Ok(Event::ConfirmEnded { id, why }) = next.await.expect("it ends") {
                    break (id, why);
                }
            };
            assert_eq!(ended, (id, e.message));
            assert!(!merged(&h));
        }
    }
}
