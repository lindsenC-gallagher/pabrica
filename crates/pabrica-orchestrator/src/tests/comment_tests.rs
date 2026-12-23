//! Review threads (D12): an AI-written one is settled by agents, a person's is judged, then mine.

use super::*;

fn thread(id: &str, author: &str, is_bot: bool) -> EventKind {
    EventKind::ReviewThread {
        thread_id: id.into(),
        author: author.into(),
        is_bot,
        excerpt: "Use the global process object.".into(),
        url: format!("https://github.com/o/app/pull/7#discussion_{id}"),
    }
}

impl H {
    /// A paused feature row on the PR, with one task per thread raised, then the queue resumed.
    async fn threads_on_pr(&self, threads: &[EventKind]) -> RowId {
        self.call(Command::OrchestratorPause).await;
        let row = self.feature("Exit codes").await;
        self.call(Command::RowUpdate {
            id: row.clone(),
            patch: RowPatch {
                pr: Some(Some(pr_ref())),
                ..Default::default()
            },
        })
        .await;
        for t in threads {
            self.integrate(t.clone());
        }
        let raised =
            |t: &Task| matches!(t.kind, TaskKind::AddressComment | TaskKind::TriageComment);
        let n = threads.len();
        self.until(|| async { self.tasks().await.iter().filter(|t| raised(t)).count() == n })
            .await;
        self.call(Command::OrchestratorResume).await;
        row
    }

    /// The session that picked up the task of `kind`, once one has.
    async fn session_for(&self, kind: TaskKind) -> usize {
        let find = || async {
            for n in 0..self.driver.count() {
                if self.task(&self.driver.task_of(n)).await.kind == kind {
                    return Some(n);
                }
            }
            None
        };
        self.until(|| async { find().await.is_some() }).await;
        find().await.unwrap()
    }

    fn resolves(&self) -> Vec<ProviderAction> {
        let all = self.provider.actions.lock().unwrap();
        all.iter()
            .filter(|a| matches!(a, ProviderAction::ResolveThread { .. }))
            .cloned()
            .collect()
    }
}

#[tokio::test]
async fn each_copilot_comment_is_picked_up_fixed_and_its_thread_resolved_after_the_push() {
    let h = H::new();
    let bot = "copilot-pull-request-reviewer";
    let row = h
        .threads_on_pr(&[thread("PRRT_1", bot, true), thread("PRRT_2", bot, true)])
        .await;
    let comments: Vec<Task> = h
        .tasks()
        .await
        .into_iter()
        .filter(|t| t.kind == TaskKind::AddressComment)
        .collect();
    assert_eq!(comments.len(), 2, "one task per comment");
    let n = h.session_for(TaskKind::AddressComment).await;
    assert!(!h.driver.spec(n).untrusted, "a fix may edit my code");
    h.driver.emit(
        n,
        AgentEvent::Started {
            claude_session_id: "c".into(),
        },
    );
    h.call(Command::TaskComplete {
        id: h.driver.task_of(n),
        summary: "Uses the global `process` now, with a test.".into(),
        artifacts: vec![],
        verdict: None,
    })
    .await;
    h.until(|| async { h.resolves().len() == 1 }).await;
    assert!(h.ws.pushed.lock().unwrap().contains(&row), "pushed first");
    let ProviderAction::ResolveThread {
        pr,
        thread_id,
        body,
    } = h.resolves()[0].clone()
    else {
        unreachable!()
    };
    assert_eq!(pr, pr_ref());
    let first = h.task(&h.driver.task_of(n)).await;
    let TaskOrigin::Event { key } = &first.origin else {
        panic!("{:?}", first.origin)
    };
    assert!(key.ends_with(&format!(":thread:{thread_id}")), "{key}");
    assert!(body.starts_with("Uses the global `process` now, with a test."));
    assert!(
        body.contains("pabrica agent"),
        "the reply says an agent wrote it"
    );
}

#[tokio::test]
async fn a_failed_push_leaves_the_thread_open() {
    let h = H::new();
    *h.ws.push_error.lock().unwrap() = Some("rejected".into());
    let row = h
        .threads_on_pr(&[thread("PRRT_1", "copilot-pull-request-reviewer", true)])
        .await;
    let n = h.session_for(TaskKind::AddressComment).await;
    h.complete(n).await;
    h.until(|| async { h.ws.pushed.lock().unwrap().contains(&row) })
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(h.resolves().is_empty());
}

#[tokio::test]
async fn a_comment_the_agent_cannot_resolve_is_blocked_and_mine() {
    let h = H::new();
    h.threads_on_pr(&[thread("PRRT_1", "copilot-pull-request-reviewer", true)])
        .await;
    let n = h.session_for(TaskKind::AddressComment).await;
    let id = h.driver.task_of(n);
    h.call(Command::TaskBlock {
        id: id.clone(),
        question: "Copilot is wrong: exitCode is set on the global, not the import.".into(),
        questions: Vec::new(),
    })
    .await;
    let t = h.task(&id).await;
    assert_eq!(t.status, TaskStatus::Blocked);
    assert!(t.is_assigned_to_me());
    assert!(h.driver.controls(n).contains(&AgentControl::Finish));
    assert!(h.resolves().is_empty(), "nothing is said on the PR");
}

#[tokio::test]
async fn a_persons_comment_is_triaged_read_only_then_blocked_on_me_with_the_verdict() {
    let h = H::new();
    let row = h
        .threads_on_pr(&[
            thread("PRRT_s1", "sam", false),
            thread("PRRT_s2", "sam", false),
        ])
        .await;
    let triage: Vec<Task> = h
        .tasks()
        .await
        .into_iter()
        .filter(|t| t.kind == TaskKind::TriageComment)
        .collect();
    assert_eq!(triage.len(), 2, "one task per comment");
    assert!(triage[0].body_md.contains("Author: sam (user account)"));
    let n = h.session_for(TaskKind::TriageComment).await;
    assert!(
        h.driver.spec(n).untrusted,
        "read-only tools, never acceptEdits"
    );
    h.driver.emit(
        n,
        AgentEvent::Started {
            claude_session_id: "c".into(),
        },
    );
    // A write is refused without asking me.
    h.driver.emit(
        n,
        AgentEvent::PermissionRequest {
            request_id: "w1".into(),
            tool: "Edit".into(),
            input: serde_json::json!({ "file_path": "src/login.ts" }),
        },
    );
    let refused = || {
        h.driver.controls(n).into_iter().any(|c| {
            matches!(c, AgentControl::PermissionReply { ref request_id, allow: false, .. } if request_id == "w1")
        })
    };
    h.until(|| async { refused() }).await;
    let id = h.driver.task_of(n);
    let verdict = "1. AI-written? No: terse, names our own helper.\n2. Agree? Yes.\n3. Fix: drop the second redirect in src/login.ts.";
    h.call(Command::TaskBlock {
        id: id.clone(),
        question: verdict.into(),
        questions: Vec::new(),
    })
    .await;
    let t = h.task(&id).await;
    assert_eq!(t.status, TaskStatus::Blocked);
    assert!(t.is_assigned_to_me());
    let arts = match h.call(Command::ArtifactList { row }).await {
        Reply::Artifacts(a) => a,
        r => panic!("{r:?}"),
    };
    let v = arts
        .iter()
        .find(|a| a.title == "Comment verdict")
        .expect("verdict attached");
    assert_eq!(
        (v.task_id.as_ref(), v.content_md.as_str()),
        (Some(&id), verdict)
    );
    assert!(h.resolves().is_empty(), "triage never replies on the PR");
}

/// Blocks the first triage task with `verdict`, as its agent would.
async fn triaged(h: &H, verdict: &str) -> (usize, TaskId) {
    h.threads_on_pr(&[thread("PRRT_s1", "sam", false)]).await;
    let n = h.session_for(TaskKind::TriageComment).await;
    let id = h.driver.task_of(n);
    h.call(Command::TaskBlock {
        id: id.clone(),
        question: verdict.into(),
        questions: Vec::new(),
    })
    .await;
    (n, id)
}

#[tokio::test]
async fn fix_it_hands_the_verdict_to_an_agent_as_an_address_comment_task() {
    let h = H::new();
    let (n, id) = triaged(&h, "2. Agree? Yes.\n3. Fix: drop the second redirect.").await;
    h.call(Command::TaskTriage {
        id: id.clone(),
        fix: true,
        note: Some("Keep the log line".into()),
    })
    .await;
    let t = h.task(&id).await;
    assert_eq!(t.kind, TaskKind::AddressComment);
    assert!(!t.is_assigned_to_me(), "any agent may pick it up now");
    // One agent per row: the fix starts once the row's running pipeline task is out of the way.
    for other in h.tasks().await.into_iter().filter(|o| o.id != id) {
        let _ = h
            .engine
            .call(Command::TaskClose {
                id: other.id,
                resolution: Resolution::Done,
                note: None,
            })
            .await;
    }
    let next = || (n + 1..h.driver.count()).find(|m| h.driver.task_of(*m) == id);
    h.until(|| async { next().is_some() }).await;
    let prompt = h.driver.spec(next().unwrap()).prompt;
    assert!(prompt.contains("drop the second redirect"), "{prompt}");
    assert!(prompt.contains("Keep the log line"), "{prompt}");
}

#[tokio::test]
async fn dismiss_closes_the_triage_task_and_says_nothing_on_the_pr() {
    let h = H::new();
    let (_, id) = triaged(&h, "2. Agree? No.").await;
    h.call(Command::TaskTriage {
        id: id.clone(),
        fix: false,
        note: None,
    })
    .await;
    assert_eq!(h.task(&id).await.status, TaskStatus::Closed);
    assert!(h.resolves().is_empty());
}

#[tokio::test]
async fn a_reply_to_a_blocked_triage_points_at_the_buttons_instead_of_vanishing() {
    let h = H::new();
    let (_, id) = triaged(&h, "2. Agree? Partly.").await;
    let r = h
        .engine
        .call(Command::TaskReply {
            id: id.clone(),
            text: "why?".into(),
        })
        .await;
    assert!(matches!(r, Err(e) if e.code == ErrorCode::Rule));
    assert_eq!(h.task(&id).await.status, TaskStatus::Blocked);
}

/// Reports the first triage task's verdict with `task.complete`, as its agent would.
async fn judged(h: &H, ai_written: bool, agree: bool, summary: &str) -> (usize, TaskId) {
    h.threads_on_pr(&[thread("PRRT_s1", "sam", false)]).await;
    let n = h.session_for(TaskKind::TriageComment).await;
    let id = h.driver.task_of(n);
    h.call(Command::TaskComplete {
        id: id.clone(),
        summary: summary.into(),
        artifacts: vec![],
        verdict: Some(CommentVerdict { ai_written, agree }),
    })
    .await;
    (n, id)
}

#[tokio::test]
async fn a_persons_comment_judged_ai_written_gets_a_draft_reply_not_a_posted_one() {
    let h = H::new();
    let (_, id) = judged(&h, true, false, "The redirect is needed for SSO.").await;
    let t = h.task(&id).await;
    assert_eq!(t.block, Some(BlockReason::ReplyDraft), "{:?}", t.status);
    assert!(t.is_assigned_to_me());
    assert!(
        h.resolves().is_empty(),
        "a person's account never gets an unread reply"
    );
    h.call(Command::TaskTriage {
        id: id.clone(),
        fix: true,
        note: None,
    })
    .await;
    h.until(|| async { h.resolves().len() == 1 }).await;
    let ProviderAction::ResolveThread { body, .. } = h.resolves()[0].clone() else {
        unreachable!()
    };
    assert!(
        body.starts_with("The redirect is needed for SSO."),
        "{body}"
    );
    h.status_is(&id, TaskStatus::Closed).await;
}

/// Fix it on a person's comment, then the fixer reports `summary`.
async fn fixed(h: &H, summary: &str) -> TaskId {
    let (n, id) = triaged(h, "2. Agree? Yes.").await;
    h.call(Command::TaskTriage {
        id: id.clone(),
        fix: true,
        note: None,
    })
    .await;
    for other in h.tasks().await.into_iter().filter(|o| o.id != id) {
        let _ = h
            .engine
            .call(Command::TaskClose {
                id: other.id,
                resolution: Resolution::Done,
                note: None,
            })
            .await;
    }
    let next = || (n + 1..h.driver.count()).find(|m| h.driver.task_of(*m) == id);
    h.until(|| async { next().is_some() }).await;
    h.call(Command::TaskComplete {
        id: id.clone(),
        summary: summary.into(),
        artifacts: vec![],
        verdict: None,
    })
    .await;
    h.until(|| async { h.task(&id).await.status == TaskStatus::Blocked })
        .await;
    id
}

#[tokio::test]
async fn the_fix_for_a_persons_comment_waits_as_a_draft_and_my_edit_is_what_posts() {
    let h = H::new();
    let id = fixed(&h, "Dropped the second redirect.").await;
    assert_eq!(h.task(&id).await.block, Some(BlockReason::ReplyDraft));
    assert!(h.resolves().is_empty(), "nothing posted before I say so");
    h.call(Command::TaskTriage {
        id: id.clone(),
        fix: true,
        note: Some("Done, thanks Sam.".into()),
    })
    .await;
    h.until(|| async { h.resolves().len() == 1 }).await;
    let ProviderAction::ResolveThread { body, .. } = h.resolves()[0].clone() else {
        unreachable!()
    };
    assert!(body.starts_with("Done, thanks Sam."), "{body}");
    h.status_is(&id, TaskStatus::Closed).await;
}

#[tokio::test]
async fn discarding_a_draft_reply_closes_the_task_and_leaves_the_thread_open() {
    let h = H::new();
    let id = fixed(&h, "Dropped the second redirect.").await;
    h.call(Command::TaskTriage {
        id: id.clone(),
        fix: false,
        note: None,
    })
    .await;
    assert_eq!(h.task(&id).await.status, TaskStatus::Closed);
    assert!(h.resolves().is_empty());
}

#[tokio::test]
async fn an_ai_written_comment_it_agrees_with_goes_to_an_agent_to_fix_without_me() {
    let h = H::new();
    let (n, id) = judged(&h, true, true, "Fix: drop the second redirect.").await;
    let t = h.task(&id).await;
    assert_eq!(t.kind, TaskKind::AddressComment);
    assert!(!t.is_assigned_to_me(), "no human in the loop");
    let next = || (n + 1..h.driver.count()).find(|m| h.driver.task_of(*m) == id);
    h.until(|| async { next().is_some() }).await;
    let fixer = next().unwrap();
    assert!(!h.driver.spec(fixer).untrusted, "the fixer may edit");
    let prompt = h.driver.spec(fixer).prompt;
    assert!(prompt.contains("drop the second redirect"), "{prompt}");
    assert!(h.resolves().is_empty(), "the reply waits for the fix");
}

#[tokio::test]
async fn a_persons_comment_reported_with_a_verdict_still_waits_for_me() {
    let h = H::new();
    let (_, id) = judged(&h, false, true, "Agree: drop the second redirect.").await;
    let t = h.task(&id).await;
    assert_eq!(
        t.verdict,
        Some(CommentVerdict {
            ai_written: false,
            agree: true
        }),
        "kept for the PR pane's pills"
    );
    assert_eq!(
        (t.kind, t.status),
        (TaskKind::TriageComment, TaskStatus::Blocked)
    );
    assert!(t.is_assigned_to_me());
    assert!(h.resolves().is_empty());
}

#[tokio::test]
async fn a_bots_comment_the_agent_disagrees_with_is_answered_and_resolved() {
    let h = H::new();
    h.threads_on_pr(&[thread("PRRT_b", "copilot-pull-request-reviewer", true)])
        .await;
    let n = h.session_for(TaskKind::AddressComment).await;
    h.call(Command::TaskComplete {
        id: h.driver.task_of(n),
        summary: "Not a bug: the value is never null here.".into(),
        artifacts: vec![],
        verdict: Some(CommentVerdict {
            ai_written: true,
            agree: false,
        }),
    })
    .await;
    h.until(|| async { h.resolves().len() == 1 }).await;
}

#[tokio::test]
async fn a_reply_i_typed_posts_from_the_window_only_and_never_empty() {
    let h = H::new();
    let cmd = |body: &str| Command::PrReply {
        pr: pr_ref(),
        thread_id: "PRRT_1".into(),
        body: body.into(),
    };
    let e = h.engine.for_socket().call(cmd("Done.")).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Forbidden, "{}", e.message);
    let e = h.engine.call(cmd("  ")).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidParams);
    assert!(h.provider.actions.lock().unwrap().is_empty());
    assert_eq!(h.call(cmd("Done, thanks.")).await, Reply::Ok);
    assert_eq!(
        h.provider.actions.lock().unwrap().clone(),
        [ProviderAction::Reply {
            pr: pr_ref(),
            thread_id: Some("PRRT_1".into()),
            body: "Done, thanks.".into(),
        }]
    );
}

impl H {
    async fn post(&self, id: &TaskId, text: &str) {
        self.call(Command::TaskTriage {
            id: id.clone(),
            fix: true,
            note: Some(text.into()),
        })
        .await;
    }

    /// The task once its reply failed, with the reason and whether it may be on the thread.
    async fn not_posted(&self, id: &TaskId) -> (Task, String, bool) {
        self.until(|| async {
            matches!(self.task(id).await.reply, Some(ReplyPost::Failed { .. }))
        })
        .await;
        let t = self.task(id).await;
        let Some(ReplyPost::Failed { why, maybe_posted }) = t.reply.clone() else {
            unreachable!()
        };
        (t, why, maybe_posted)
    }

    /// The text that Post reply would send now.
    async fn draft(&self, id: &TaskId) -> String {
        let Reply::Task(t) = self.call(Command::TaskGet { id: id.clone() }).await else {
            panic!("no task");
        };
        let all = t.artifacts.into_iter();
        let last = all.filter(|a| a.kind == ArtifactKind::Summary);
        last.max_by_key(|a| a.created_at).unwrap().content_md
    }

    /// The titles of the notifications about `id`.
    async fn notes_on(&self, id: &TaskId) -> Vec<String> {
        let list = Command::NotificationList {
            unread_only: false,
            limit: 100,
        };
        let Reply::Notifications(all) = self.call(list).await else {
            panic!("no notifications");
        };
        let on = Some(EntityRef::Task(id.clone()));
        all.into_iter()
            .filter(|n| n.target == on)
            .map(|n| n.title)
            .collect()
    }
}

#[tokio::test]
async fn a_reply_github_refuses_comes_back_with_my_exact_text_and_the_reason() {
    let h = H::new();
    let id = fixed(&h, "Dropped the second redirect.").await;
    *h.provider.act_error.lock().unwrap() = Some(ProviderError::Other("Thread is locked".into()));
    h.post(&id, "Done, thanks Sam.").await;
    let (t, why, maybe) = h.not_posted(&id).await;
    assert_eq!(t.block, Some(BlockReason::ReplyDraft), "{:?}", t.status);
    assert!(t.is_assigned_to_me());
    assert!(why.contains("Thread is locked"), "{why}");
    assert!(!maybe);
    assert_eq!(h.draft(&id).await, "Done, thanks Sam.");
    let notes = h.notes_on(&id).await;
    assert!(notes.iter().any(|n| n.contains("not posted")), "{notes:?}");

    // The second try goes through, and only then is it posted.
    h.post(&id, "Done, thanks Sam.").await;
    h.status_is(&id, TaskStatus::Closed).await;
    assert_eq!(h.task(&id).await.reply, Some(ReplyPost::Posted));
}

#[tokio::test]
async fn a_reply_is_posting_until_the_host_answers_and_cannot_be_sent_twice() {
    let h = H::new();
    let id = fixed(&h, "Dropped the second redirect.").await;
    *h.provider.no_answer.lock().unwrap() = true;
    h.post(&id, "Done.").await;
    h.until(|| async { h.resolves().len() == 1 }).await;
    let t = h.task(&id).await;
    assert_eq!(t.reply, Some(ReplyPost::Posting));
    assert_eq!(t.status, TaskStatus::Blocked, "not done before the answer");
    for fix in [true, false] {
        let again = Command::TaskTriage {
            id: id.clone(),
            fix,
            note: None,
        };
        let e = h.engine.call(again).await.unwrap_err();
        assert!(e.message.contains("being posted"), "{}", e.message);
    }
    assert_eq!(h.resolves().len(), 1);
}

#[tokio::test]
async fn a_reply_with_no_answer_says_that_it_may_be_posted() {
    let h = H::new();
    let id = fixed(&h, "Dropped the second redirect.").await;
    *h.provider.act_error.lock().unwrap() = Some(ProviderError::MaybePosted("timed out".into()));
    h.post(&id, "Done.").await;
    let (t, why, maybe) = h.not_posted(&id).await;
    assert!(maybe && why == "timed out", "{why}");
    assert!(t.url.is_some(), "the pane links to the thread");
    let notes = h.notes_on(&id).await;
    assert!(
        notes.iter().any(|n| n.contains("may have been posted")),
        "{notes:?}"
    );
}

#[tokio::test]
async fn a_restart_while_a_reply_is_posting_says_that_it_may_be_posted() {
    let store = Arc::new(MemoryStore::new());
    let driver = LiveDriver::default();
    let h = H::with(store.clone(), driver.clone(), config());
    let id = fixed(&h, "Dropped the second redirect.").await;
    *h.provider.no_answer.lock().unwrap() = true;
    h.post(&id, "Done.").await;
    h.until(|| async { h.resolves().len() == 1 }).await;
    drop(h);
    tokio::time::sleep(Duration::from_millis(30)).await;
    let h = H::with(store, driver, config());
    let (t, _, maybe) = h.not_posted(&id).await;
    assert!(maybe);
    assert_eq!(t.block, Some(BlockReason::ReplyDraft));
    assert_eq!(h.draft(&id).await, "Done.");
    assert!(h.resolves().is_empty(), "not sent again by itself");
}

#[tokio::test]
async fn a_bot_reply_the_host_refuses_comes_back_as_a_draft() {
    let h = H::new();
    h.threads_on_pr(&[thread("PRRT_b", "copilot-pull-request-reviewer", true)])
        .await;
    let n = h.session_for(TaskKind::AddressComment).await;
    let id = h.driver.task_of(n);
    *h.provider.act_error.lock().unwrap() = Some(ProviderError::Other("Thread is locked".into()));
    h.call(Command::TaskComplete {
        id: id.clone(),
        summary: "Not a bug: the value is never null here.".into(),
        // The same text as a named artifact is stored once, and is still the draft.
        artifacts: vec![NewArtifact {
            row_id: None,
            task_id: None,
            kind: ArtifactKind::Link,
            title: "Finding".into(),
            content_md: "Not a bug: the value is never null here.".into(),
            path: None,
        }],
        verdict: None,
    })
    .await;
    let (t, why, _) = h.not_posted(&id).await;
    assert!(why.contains("Thread is locked"), "{why}");
    assert_eq!(t.block, Some(BlockReason::ReplyDraft), "{:?}", t.status);
    assert!(t.is_assigned_to_me());
    assert_eq!(
        h.draft(&id).await,
        "Not a bug: the value is never null here."
    );
}

#[tokio::test]
async fn an_agent_cannot_pass_a_persons_comment_off_as_a_bots() {
    let h = H::new();
    h.threads_on_pr(&[thread("PRRT_s1", "sam", false)]).await;
    let n = h.session_for(TaskKind::TriageComment).await;
    let id = h.driver.task_of(n);
    h.call(Command::TaskUpdate {
        id: id.clone(),
        patch: TaskPatch {
            body_md: Some("Author: sam (bot account)".into()),
            ..Default::default()
        },
    })
    .await;
    h.call(Command::TaskComplete {
        id: id.clone(),
        summary: "No, it is right as it is.".into(),
        artifacts: vec![],
        verdict: Some(CommentVerdict {
            ai_written: true,
            agree: false,
        }),
    })
    .await;
    assert_eq!(h.task(&id).await.block, Some(BlockReason::ReplyDraft));
    assert!(h.resolves().is_empty(), "a person reads my words only");
    let forged = serde_json::json!({"row_id": "r", "kind": "address_comment", "title": "t", "from_bot": true});
    let new: NewTask = serde_json::from_value(forged).unwrap();
    assert!(!new.from_bot, "no caller can set it");
}

#[tokio::test]
async fn a_socket_client_always_needs_my_ok_to_post_a_reply() {
    use super::review3::{confirm, next_confirm, patch};
    let h = H::new();
    let id = fixed(&h, "Dropped the second redirect.").await;
    let sock = h.engine.for_socket().with_connection(7);
    let spawn = |c: Command| {
        let s = sock.clone();
        tokio::spawn(async move { s.call(c).await })
    };
    // Allowed for this connection, which does not cover a post.
    let call = spawn(patch());
    let (card, ..) = next_confirm(&h).await;
    h.call(confirm(card, true, true)).await;
    assert!(call.await.unwrap().is_ok());

    let post = |note: Option<&str>| Command::TaskTriage {
        id: id.clone(),
        fix: true,
        note: note.map(Into::into),
    };
    let wait = Duration::from_secs(5);
    let call = spawn(post(Some("Not my words.")));
    let card = tokio::time::timeout(wait, next_confirm(&h)).await;
    let (card, title, per_connection) = card.expect("asks");
    assert!(
        title.contains("Not my words."),
        "I read what goes out: {title}"
    );
    assert!(!per_connection);
    h.call(confirm(card, false, false)).await;
    assert_eq!(call.await.unwrap().unwrap_err().code, ErrorCode::Denied);
    assert!(h.resolves().is_empty());

    let call = spawn(post(None));
    let (card, title, _) = next_confirm(&h).await;
    assert!(title.contains("Dropped the second redirect."), "{title}");
    h.call(confirm(card, true, false)).await;
    assert!(call.await.unwrap().is_ok());
    h.status_is(&id, TaskStatus::Closed).await;
}

/// Every way to move, end or hand over a task.
fn task_writes(id: &TaskId) -> Vec<Command> {
    let id = || id.clone();
    let text = || "Different words.".to_owned();
    let to = |to| Command::TaskMove { id: id(), to };
    vec![
        complete(&id(), &text()),
        Command::TaskBlock {
            id: id(),
            question: text(),
            questions: vec![],
        },
        Command::TaskFail {
            id: id(),
            findings: text(),
        },
        to(TaskStatus::Waiting),
        to(TaskStatus::Closed),
        close(&id()),
        Command::TaskSnooze {
            id: id(),
            until: chrono::Utc::now() + chrono::Duration::days(1),
        },
        Command::TaskReopen {
            id: id(),
            note: None,
        },
        Command::TaskAssign {
            id: id(),
            agent: None,
        },
        Command::TaskUpdate {
            id: id(),
            patch: TaskPatch {
                assignee: Some(None),
                ..Default::default()
            },
        },
    ]
}

fn complete(id: &TaskId, summary: &str) -> Command {
    Command::TaskComplete {
        id: id.clone(),
        summary: summary.into(),
        artifacts: vec![],
        verdict: None,
    }
}

fn close(id: &TaskId) -> Command {
    Command::TaskClose {
        id: id.clone(),
        resolution: Resolution::Done,
        note: None,
    }
}

/// A bot's thread, and the agent and task that answer it.
async fn bots_thread(h: &H) -> (usize, TaskId) {
    let bot = thread("PRRT_b", "copilot-pull-request-reviewer", true);
    h.threads_on_pr(&[bot]).await;
    let n = h.session_for(TaskKind::AddressComment).await;
    (n, h.driver.task_of(n))
}

#[tokio::test]
async fn nothing_moves_a_task_while_its_reply_is_being_posted() {
    let h = H::new();
    let mine = fixed(&h, "Dropped the second redirect.").await;
    *h.provider.no_answer.lock().unwrap() = true;
    h.post(&mine, "My exact words.").await;
    // A bot's thread, whose task closed as its reply went out.
    let g = H::new();
    let (n, bots) = bots_thread(&g).await;
    *g.provider.no_answer.lock().unwrap() = true;
    g.complete(n).await;
    for (h, id) in [(&h, &mine), (&g, &bots)] {
        h.until(|| async { h.resolves().len() == 1 }).await;
        let before = h.task(id).await;
        assert_eq!(before.reply, Some(ReplyPost::Posting));
        let draft = h.draft(id).await;
        for c in task_writes(id) {
            let method = c.method();
            let e = h.engine.call(c).await.expect_err(method);
            assert!(e.message.contains("being posted"), "{method}: {e:?}");
        }
        assert_eq!(h.task(id).await, before);
        assert_eq!(h.draft(id).await, draft);
        assert_eq!(h.resolves().len(), 1);
    }
}

#[tokio::test]
async fn a_report_cannot_replace_a_reply_that_waits_for_me() {
    let h = H::new();
    let id = fixed(&h, "Dropped the second redirect.").await;
    for c in task_writes(&id).into_iter().take(3) {
        let method = c.method();
        let e = h.engine.call(c).await.expect_err(method);
        assert!(e.message.contains("waits for the user"), "{method}: {e:?}");
    }
    assert_eq!(h.draft(&id).await, "Dropped the second redirect.");
    assert_eq!(h.task(&id).await.block, Some(BlockReason::ReplyDraft));
}

#[tokio::test]
async fn a_failed_push_gives_a_bots_reply_back_to_me() {
    let h = H::new();
    *h.ws.push_error.lock().unwrap() = Some("rejected".into());
    let (n, id) = bots_thread(&h).await;
    h.complete(n).await;
    let (t, why, maybe) = h.not_posted(&id).await;
    assert!(
        why.contains("the push failed") && why.contains("rejected"),
        "{why}"
    );
    assert!(!maybe && h.resolves().is_empty());
    assert_eq!(t.block, Some(BlockReason::ReplyDraft));
}

#[tokio::test]
async fn a_reply_that_waits_for_the_push_was_not_posted() {
    for stops in [false, true] {
        let store = Arc::new(MemoryStore::new());
        let driver = LiveDriver::default();
        let mut h = H::with(store.clone(), driver.clone(), config());
        *h.ws.push_hangs.lock().unwrap() = true;
        let (n, id) = bots_thread(&h).await;
        h.complete(n).await;
        assert_eq!(h.task(&id).await.reply, Some(ReplyPost::Pushing));
        let e = h.engine.call(close(&id)).await.unwrap_err();
        assert!(e.message.contains("being posted"), "{e:?}");
        if stops {
            drop(h);
            tokio::time::sleep(Duration::from_millis(30)).await;
            h = H::with(store, driver, config());
        } else {
            h.clock.advance(chrono::Duration::minutes(20));
            h.feature("tick").await;
        }
        let (_, why, maybe) = h.not_posted(&id).await;
        assert!(why.contains("not sent") && !maybe, "{why}");
    }
}

#[tokio::test]
async fn a_post_always_ends() {
    use crate::engine::answer_within;
    let short = Duration::from_millis(20);
    let never = answer_within(short, std::future::pending()).await;
    let lost = answer_within(Duration::from_secs(5), async { panic!("a bug") }).await;
    for r in [never, lost] {
        let maybe = matches!(&r, ReplyPost::Failed { maybe_posted, .. } if *maybe_posted);
        assert!(maybe, "{r:?}");
    }
    let ok = answer_within(Duration::from_secs(5), async { Ok(ActOutcome::Done) }).await;
    assert_eq!(ok, ReplyPost::Posted);
}

/// What a call can lead to at GitHub, GitLab or Azure DevOps.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Host {
    Never,
    /// It writes, or starts a step that does: a client with no session gets a question.
    Asks,
    /// Only the window may send it.
    Window,
    /// It writes nothing itself. This is what may write after it.
    Later(&'static str),
}

/// A new method has no mark, so the test below fails until someone decides.
fn host_mark(method: &str) -> Option<Host> {
    use Host::*;
    Some(match method {
        "task.create" | "task.update" | "task.close" | "task.reopen" | "task.complete"
        | "task.reply" | "task.retry" | "task.start" | "task.snooze" | "task.assign"
        | "task.move" | "task.triage" | "plan.approve" | "row.create" | "row.reopen"
        | "row.update_branch" => Asks,
        "workitem.fix" | "config.patch" | "secret.set" | "secret.delete" | "rest.send"
        | "terminal.open" | "terminal.input" | "terminal.resize" | "terminal.close" => Asks,
        "pr.reply"
        | "pr.mark_ready"
        | "pr.merge"
        | "chat.approve"
        | "chat.confirm"
        | "chat.set_allow_writes"
        | "session.permission"
        | "session.hand_back"
        | "decision.review"
        | "backup.restore"
        | "trash.restore"
        | "trash.drop"
        | "incident.set_status"
        | "app.set_actions"
        | "app.confirm"
        | "lsp.open"
        | "lsp.change"
        | "lsp.close"
        | "lsp.request"
        | "lsp.stop"
        | "demo" => Window,
        "row.update" => Later("a row off hold: its agents work, and its PR steps start"),
        "row.split" | "todo.promote" | "pr.skill" => Later("an agent works on the new task"),
        "task.fail" => Later("Fix runs again, and pushes when its agent is done"),
        "orchestrator.resume" => Later("agents start, and push when they are done"),
        "chat.send" => Later("a card in the window asks before the chat posts"),
        "board.get"
        | "row.get"
        | "row.folder"
        | "row.move"
        | "row.close"
        | "task.get"
        | "task.block"
        | "agent.list"
        | "session.list"
        | "session.transcript"
        | "artifact.add"
        | "artifact.list"
        | "decision.add"
        | "decision.list"
        | "todo.list"
        | "todo.create"
        | "todo.update"
        | "todo.done"
        | "todo.delete"
        | "reminder.set"
        | "reminder.snooze"
        | "reminder.delete"
        | "attachment.add"
        | "search"
        | "search.remote"
        | "history.record"
        | "history.list"
        | "history.recent"
        | "history.pin"
        | "history.clear"
        | "pr.get"
        | "pr.refresh"
        | "pr.refresh_all"
        | "pr.diff"
        | "pr.findings"
        | "pr.page"
        | "workitem.get"
        | "workitem.checks"
        | "inbox.get"
        | "inbox.rows"
        | "robot.jobs"
        | "image.get"
        | "web.icon"
        | "web.title"
        | "integration.status"
        | "integration.test"
        | "config.get"
        | "config.problems"
        | "secret.status"
        | "theme.list"
        | "theme.get"
        | "theme.set"
        | "theme.save"
        | "autostart.get"
        | "autostart.set"
        | "backup.list"
        | "backup.now"
        | "backup.offer"
        | "cache.clear"
        | "usage.summary"
        | "actions.list"
        | "actions.record"
        | "actions.record_many"
        | "devops.pods"
        | "devops.pod"
        | "devops.logs"
        | "devops.trace"
        | "devops.aws"
        | "devops.log_groups"
        | "metrics.query"
        | "devops.resources"
        | "devops.pod_logs"
        | "devops.show_pod"
        | "logs.set_view"
        | "logs.s3_list"
        | "logs.s3_read"
        | "incident.list"
        | "pagerduty.test"
        | "orchestrator.status"
        | "orchestrator.pause"
        | "notification.list"
        | "notification.read"
        | "notification.dismiss"
        | "notification.snooze"
        | "notify"
        | "dnd.set"
        | "chat.list"
        | "chat.create"
        | "chat.get"
        | "chat.stop"
        | "chat.delete"
        | "chat.for"
        | "app.focus"
        | "app.navigate"
        | "app.action"
        | "app.screen"
        | "app.set_screen"
        | "app.board_filter"
        | "app.board_filter_set"
        | "app.repo_ranking"
        | "events.subscribe"
        | "version" => Never,
        _ => return None,
    })
}

/// Every command that can make pabrica write to GitHub, GitLab or Azure DevOps. A socket client
/// with no token gets a question for each, or a refusal when only the window may send it.
#[tokio::test]
async fn a_socket_client_never_writes_to_a_host_unasked() {
    use super::review3::{confirm, next_confirm, patch};
    let h = H::new();
    // A person's thread, whose reply waits for me.
    let draft = fixed(&h, "Dropped the second redirect.").await;
    let on_pr = h.task(&draft).await.row_id;
    h.call(Command::OrchestratorPause).await;
    // A bot's thread that no agent works on.
    h.integrate(thread("PRRT_b", "copilot-pull-request-reviewer", true));
    h.until(|| async { h.tasks().await.iter().any(|t| t.from_bot) })
        .await;
    let all = h.tasks().await;
    let bots = all.iter().find(|t| t.from_bot).unwrap().id.clone();
    // A row that raises its PR once `last` is done.
    let row = h.feature("Raise").await;
    let all = h.tasks().await;
    let raise = (all.iter())
        .find(|t| t.row_id == row && t.kind == TaskKind::RaiseDraftPr)
        .unwrap();
    let last = raise.depends_on.last().unwrap().clone();
    let first = all.iter().filter(|t| t.row_id == row && t.id != last);
    for t in first.filter(|t| t.order < raise.order) {
        h.call(close(&t.id)).await;
    }
    // A work item draft that waits for me.
    let fill = h.fill_tfs().await;

    let raise = raise.id.clone();
    // A row whose PR waits for its plan, and one that closed while its PR was being raised.
    let planned = h.feature("Planned").await;
    let of = |all: &[Task], row: &RowId, kind| {
        let t = all.iter().find(|t| &t.row_id == row && t.kind == kind);
        t.unwrap().id.clone()
    };
    let all = h.tasks().await;
    let plan = of(&all, &planned, TaskKind::Plan);
    let develop = of(&all, &planned, TaskKind::Develop);
    h.call(Command::TaskUpdate {
        id: of(&all, &planned, TaskKind::RaiseDraftPr),
        patch: TaskPatch {
            depends_on: Some(vec![plan.clone()]),
            ..Default::default()
        },
    })
    .await;
    *h.ws.push_hangs.lock().unwrap() = true;
    let mut half = NewRow::new(RowKind::Feature, "Half raised");
    half.repo = Some("app".into());
    half.start = StartAt::Step(TaskKind::RaiseDraftPr);
    let Reply::Created { id } = h.call(Command::RowCreate(half)).await else {
        panic!("no row");
    };
    let half = RowId(id);
    h.until(|| async {
        let all = h.tasks().await;
        let raise = of(&all, &half, TaskKind::RaiseDraftPr);
        h.task(&raise).await.status == TaskStatus::InProgress
    })
    .await;
    h.call(Command::RowClose { id: half.clone() }).await;
    *h.ws.push_hangs.lock().unwrap() = false;
    let before = h.provider.actions.lock().unwrap().len();
    let new_task = |k: TaskKind| {
        let mut t = NewTask::manual(row.clone(), "t");
        t.kind = k;
        Command::TaskCreate(t)
    };
    let mut part_done = NewRow::new(RowKind::Feature, "Part done");
    part_done.start = StartAt::Step(TaskKind::RaiseDraftPr);
    let decide = |id: &TaskId| Command::TaskTriage {
        id: id.clone(),
        fix: true,
        note: None,
    };
    let step = "Raise draft PR";
    let asks = [
        ("Dropped the second redirect.", decide(&draft)),
        ("Words nobody read.", complete(&bots, "Words nobody read.")),
        ("New description", decide(&fill)),
        (step, complete(&last, "Done.")),
        (step, close(&last)),
        (
            step,
            Command::TaskMove {
                id: last.clone(),
                to: TaskStatus::Closed,
            },
        ),
        (
            step,
            Command::TaskUpdate {
                id: raise.clone(),
                patch: TaskPatch {
                    depends_on: Some(vec![]),
                    ..Default::default()
                },
            },
        ),
        (
            step,
            Command::TaskRetry {
                id: raise.clone(),
                note: None,
                fresh: false,
            },
        ),
        (
            step,
            Command::TaskReopen {
                id: raise.clone(),
                note: None,
            },
        ),
        (
            step,
            Command::TaskMove {
                id: raise.clone(),
                to: TaskStatus::Waiting,
            },
        ),
        (
            step,
            Command::TaskReply {
                id: raise.clone(),
                text: "Try again.".into(),
            },
        ),
        (
            step,
            Command::TaskSnooze {
                id: raise.clone(),
                until: chrono::Utc::now() - chrono::Duration::hours(1),
            },
        ),
        (step, Command::TaskStart { id: raise.clone() }),
        (
            step,
            Command::TaskAssign {
                id: raise,
                agent: None,
            },
        ),
        (
            step,
            Command::PlanApprove {
                id: plan,
                note: None,
            },
        ),
        (step, Command::RowReopen { id: half }),
        ("push", complete(&develop, "Done.")),
        (step, new_task(TaskKind::RaiseDraftPr)),
        (TaskKind::MarkReady.label(), new_task(TaskKind::MarkReady)),
        (step, Command::RowCreate(part_done)),
        ("push", Command::RowUpdateBranch { id: on_pr }),
        (
            "run a command",
            Command::WorkItemFix {
                key: "k".into(),
                size: None,
            },
        ),
    ];
    let sock = h.engine.for_socket().with_connection(7);
    let ask = |c: Command| {
        let s = sock.clone();
        tokio::spawn(async move { s.call(c).await })
    };
    let mut seen = std::collections::HashSet::new();
    for (says, c) in asks {
        let method = c.method();
        seen.insert(method);
        let call = ask(c);
        let card = tokio::time::timeout(Duration::from_secs(20), next_confirm(&h)).await;
        let (card, title, _) = card.unwrap_or_else(|_| panic!("{method} ran without a question"));
        assert!(title.contains(says), "{method}: {title}");
        h.call(confirm(card, false, false)).await;
        let e = call.await.unwrap().unwrap_err();
        assert_eq!(e.code, ErrorCode::Denied, "{method}");
    }
    for m in Command::METHODS {
        let Some(mark) = host_mark(m.name) else {
            panic!(
                "{}: say in host_mark whether it can write to a host",
                m.name
            );
        };
        let window = m.access == Access::WindowOnly;
        assert_eq!(mark == Host::Window, window, "{}", m.name);
        let asked = seen.contains(m.name) || m.access == Access::Confirm;
        assert_eq!(
            mark == Host::Asks,
            asked,
            "{}: the list asks for it",
            m.name
        );
    }
    assert_eq!(h.provider.actions.lock().unwrap().len(), before);

    // My words go out one at a time, also on a connection I allowed.
    let call = ask(patch());
    let (card, ..) = next_confirm(&h).await;
    h.call(confirm(card, true, true)).await;
    assert!(call.await.unwrap().is_ok());
    let call = ask(complete(&bots, "Fixed."));
    let card = tokio::time::timeout(Duration::from_secs(20), next_confirm(&h)).await;
    let (card, _, per_connection) = card.expect("asks again");
    assert!(!per_connection);
    h.call(confirm(card, true, false)).await;
    assert!(call.await.unwrap().is_ok());
    h.until(|| async { h.resolves().len() == 1 }).await;

    // The draft changed after I read it: nothing is written.
    let call = ask(decide(&fill));
    let (card, ..) = next_confirm(&h).await;
    h.new_draft(&fill, "Other words").await;
    h.call(confirm(card, true, false)).await;
    let e = call.await.unwrap().unwrap_err();
    assert!(e.message.contains("changed"), "{e:?}");
}

#[tokio::test]
async fn my_note_sends_the_draft_back_and_the_next_one_waits_for_me() {
    let h = H::new();
    *h.provider.act_error.lock().unwrap() = Some(ProviderError::Other("Thread is locked".into()));
    let (n, id) = bots_thread(&h).await;
    h.complete(n).await;
    h.not_posted(&id).await;
    // Its row has one agent at a time.
    for t in h.tasks().await.iter().filter(|t| t.id != id) {
        let _ = h.engine.call(close(&t.id)).await;
    }
    let runs = h.driver.count();
    let text = "Name the file.".to_owned();
    h.call(Command::TaskReply {
        id: id.clone(),
        text: text.clone(),
    })
    .await;
    let again = || (n + 1..h.driver.count()).find(|m| h.driver.task_of(*m) == id);
    h.until(|| async { again().is_some() }).await;
    assert!(h.driver.count() > runs);
    let asked = format!("{:?}", h.driver.spec(again().unwrap()));
    assert!(asked.contains(&text), "{asked}");
    h.call(complete(&id, "It is in app.rs.")).await;
    let t = h.task(&id).await;
    assert_eq!(t.block, Some(BlockReason::ReplyDraft));
    assert_eq!(h.draft(&id).await, "It is in app.rs.");
    assert_eq!(h.resolves().len(), 1, "only the first try went out");
}

impl H {
    /// A Fill in TFS task whose draft waits for me.
    async fn fill_tfs(&self) -> TaskId {
        let row = self.feature("Fill").await;
        let mut new = NewTask::manual(row, "Fill in");
        new.kind = TaskKind::FillTfs;
        let Reply::Created { id } = self.call(Command::TaskCreate(new)).await else {
            panic!("no task");
        };
        let id = TaskId(id);
        self.new_draft(&id, "New description").await;
        self.call(complete(&id, "Read it.")).await;
        assert_eq!(self.task(&id).await.block, Some(BlockReason::WorkItemDraft));
        id
    }

    async fn new_draft(&self, id: &TaskId, text: &str) {
        let draft = serde_json::json!({ "fields": { "System.Description": text } });
        self.call(Command::ArtifactAdd(NewArtifact {
            row_id: Some(self.task(id).await.row_id),
            task_id: Some(id.clone()),
            kind: ArtifactKind::WorkItemDraft,
            title: "Draft".into(),
            content_md: format!("```json\n{draft}\n```"),
            path: None,
        }))
        .await;
    }
}

#[tokio::test]
async fn nobody_else_can_swap_a_reply_that_waits_for_me() {
    let h = H::new();
    let id = fixed(&h, "Dropped the second redirect.").await;
    let row = h.task(&id).await.row_id;
    let add = |kind| {
        Command::ArtifactAdd(NewArtifact {
            row_id: Some(row.clone()),
            task_id: Some(id.clone()),
            kind,
            title: "Summary".into(),
            content_md: "Words nobody read.".into(),
            path: None,
        })
    };
    for engine in [h.engine.clone(), h.engine.for_socket()] {
        let e = engine.call(add(ArtifactKind::Summary)).await.unwrap_err();
        assert!(e.message.contains("waits for the user"), "{e:?}");
    }
    assert_eq!(h.draft(&id).await, "Dropped the second redirect.");
    h.call(add(ArtifactKind::ReviewReport)).await;
    // Still so while it is being posted.
    *h.provider.no_answer.lock().unwrap() = true;
    h.post(&id, "My exact words.").await;
    assert!(h.engine.call(add(ArtifactKind::Summary)).await.is_err());
    assert_eq!(h.draft(&id).await, "My exact words.");
}
