//! A note I send reaches an agent's prompt, or is refused so its text is kept.
use chrono::{TimeZone, Utc};
use pabrica_agents::AgentEvent;
use pabrica_config::Config;

use super::*;

const NOTE: &str = "look at the blue door";

fn now() -> Timestamp {
    Utc.with_ymd_and_hms(2026, 12, 23, 8, 0, 0).unwrap()
}

fn kinds() -> Vec<TaskKind> {
    use TaskKind::*;
    let mine = [
        HumanReview,
        Signoff,
        Mention,
        Merge,
        ClaudeMention,
        ReReview,
    ];
    let rest = [
        AwaitAuthor,
        CheckReply,
        Reproduce,
        FillTfs,
        Validate,
        RaiseDraftPr,
        MarkReady,
    ];
    CLAUDE_KINDS.into_iter().chain(mine).chain(rest).collect()
}

fn blocks() -> Vec<BlockReason> {
    use BlockReason::*;
    let all = vec![
        PermissionRequest {
            tool: "Bash".into(),
            detail: "ls".into(),
        },
        Question {
            text: "Which door?".into(),
            questions: vec![],
        },
        HumanReview,
        Signoff,
        MergeDecision,
        Mention { url: String::new() },
        AgentFailed {
            error: "it stopped".into(),
        },
        Manual,
        PlanReview,
        WorkItemDraft,
        ReplyDraft,
    ];
    // A new reason does not compile here until it is in the list above.
    for b in &all {
        match b {
            PermissionRequest { .. }
            | Question { .. }
            | HumanReview
            | Signoff
            | MergeDecision
            | Mention { .. }
            | AgentFailed { .. }
            | Manual
            | PlanReview
            | WorkItemDraft
            | ReplyDraft => {}
        }
    }
    all
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ran {
    Never,
    /// Its process runs and waits for an answer.
    Waits,
    /// It reported; the process may still be exiting.
    Finished {
        exiting: bool,
    },
}

const RAN: [Ran; 4] = [
    Ran::Never,
    Ran::Waits,
    Ran::Finished { exiting: false },
    Ran::Finished { exiting: true },
];

fn world(
    kind: TaskKind,
    status: TaskStatus,
    block: Option<BlockReason>,
    ran: Ran,
    who: Option<AgentId>,
) -> (State, TaskId) {
    let mut s = State::new(Default::default(), &Config::default(), now());
    s.verify_envs = vec![Default::default()];
    let mut row = NewRow::new(RowKind::Personal, "Doors");
    row.work_item = Some(WorkItemRef {
        provider: "ado:h".into(),
        project: "P".into(),
        id: 7,
    });
    let row = s.create_row(row, now());
    let mut new = NewTask::manual(row, "Do it");
    new.kind = kind;
    let id = s.add_tasks(vec![new], now()).remove(0);
    let i = s.task_index(&id).unwrap();
    if ran != Ran::Never {
        let agent = s.agents.iter().find(|a| !a.is_human()).unwrap().id.clone();
        let a = Assignment {
            task: id.clone(),
            agent,
            model: "opus".into(),
            session: SessionPlan::Fresh,
        };
        let mut session = s.new_session(&s.tasks[i].clone(), &a, now());
        session.claude_session_id = Some("claude-1".into());
        session.state = match ran {
            Ran::Waits => SessionState::WaitingHuman,
            _ => SessionState::Ended,
        };
        // The engine leaves an ended session in `live`.
        s.live.insert(session.id.clone());
        if ran == (Ran::Finished { exiting: true }) {
            s.finishing.insert(session.id.clone());
        }
        s.tasks[i].session = Some(session.id.clone());
        s.sessions.push(session);
    }
    let t = &mut s.tasks[i];
    (t.status, t.block, t.assignee) = (status, block, who);
    s.out = Default::default();
    (s, id)
}

/// What an agent is told next about the task: on its running session, or as it starts.
fn heard(s: &mut State, id: &TaskId) -> String {
    let told = s.out.effects.iter().find_map(|e| match e {
        Effect::Control(_, AgentControl::UserMessage(t)) => Some(t.clone()),
        Effect::Control(_, AgentControl::Answer { text, .. }) => Some(text.clone()),
        Effect::Control(_, AgentControl::PermissionReply { note, .. }) => note.clone(),
        _ => None,
    });
    if let Some(t) = told {
        return t;
    }
    // The process of the last run has exited by then.
    s.finishing.clear();
    let (picked, _) = s.plan_explained();
    let a = picked.into_iter().find(|a| &a.task == id);
    a.and_then(|a| s.begin(&a, now()))
        .map(|l| l.prompt)
        .unwrap_or_default()
}

/// Every task kind, status, block reason, session and assignee.
fn every(test: impl Fn(&str, State, TaskId)) {
    let mut at = vec![(TaskStatus::Waiting, None), (TaskStatus::InProgress, None)];
    at.push((TaskStatus::Closed, None));
    at.extend(blocks().into_iter().map(|b| (TaskStatus::Blocked, Some(b))));
    for kind in kinds() {
        for (status, block) in &at {
            for ran in RAN {
                // Going back to the queue or closing ends the session first, and a failed one is dead.
                let ended = matches!(status, TaskStatus::Waiting | TaskStatus::Closed)
                    || matches!(block, Some(BlockReason::AgentFailed { .. }));
                if ran == Ran::Waits && ended {
                    continue;
                }
                for who in [None, Some(AgentId::me()), Some(AgentId::from("agent-1"))] {
                    let what = format!("{kind:?} {status:?} {block:?} {ran:?} {who:?}");
                    let (s, id) = world(kind, *status, block.clone(), ran, who);
                    test(&what, s, id);
                }
            }
        }
    }
}

fn sent_or_refused(what: &str, mut s: State, id: TaskId, cmd: Command) {
    let before = s.task(&id).unwrap().clone();
    match s.handle(cmd, now()) {
        Ok(_) => {
            let heard = heard(&mut s, &id);
            assert!(
                heard.contains(NOTE),
                "{what}: lost, the agent hears {heard:?}"
            );
        }
        Err(e) => {
            let after = s.task(&id).unwrap();
            assert_eq!(after, &before, "{what}: refused with {}", e.message);
            assert!(!e.message.is_empty(), "{what}");
        }
    }
}

#[test]
fn a_reply_reaches_an_agent_or_is_refused() {
    every(|what, s, id| {
        let text = NOTE.to_owned();
        sent_or_refused(what, s, id.clone(), Command::TaskReply { id, text });
    });
}

#[test]
fn a_note_on_try_again_or_send_back_reaches_an_agent_or_is_refused() {
    every(|what, s, id| {
        let note = Some(NOTE.to_owned());
        sent_or_refused(what, s, id.clone(), Command::TaskReopen { id, note });
    });
    for fresh in [false, true] {
        every(|what, s, id| {
            let note = Some(NOTE.to_owned());
            sent_or_refused(what, s, id.clone(), Command::TaskRetry { id, note, fresh });
        });
    }
}

#[test]
fn a_task_no_agent_works_on_says_what_to_do_instead() {
    let refusal = |kind, block| {
        let me = Some(AgentId::me());
        let (mut s, id) = world(kind, TaskStatus::Blocked, Some(block), Ran::Never, me);
        s.handle(
            Command::TaskReply {
                id,
                text: NOTE.into(),
            },
            now(),
        )
        .unwrap_err()
        .message
    };
    let human = refusal(TaskKind::HumanReview, BlockReason::HumanReview);
    assert!(human.contains("Send back"), "{human}");
    let again = refusal(TaskKind::ReReview, BlockReason::HumanReview);
    assert!(again.contains("Ask Claude"), "{again}");
    let manual = refusal(TaskKind::Manual, BlockReason::Manual);
    assert!(manual.contains("Assign it to an agent"), "{manual}");
}

#[test]
fn a_follow_up_goes_to_the_session_that_wrote_the_review_and_the_review_is_kept() {
    let me = Some(AgentId::me());
    let ran = Ran::Finished { exiting: false };
    let block = Some(BlockReason::HumanReview);
    let (mut s, id) = world(TaskKind::CodeReview, TaskStatus::Blocked, block, ran, me);
    let row = s.row_index(&s.task(&id).unwrap().row_id.clone()).unwrap();
    s.rows[row].kind = RowKind::PrReview;
    let session = s.task(&id).unwrap().session.clone();
    let summary = |text: &str| Command::TaskComplete {
        id: id.clone(),
        summary: text.into(),
        artifacts: vec![],
        verdict: None,
    };
    let review = NewArtifact {
        row_id: None,
        task_id: None,
        kind: ArtifactKind::Summary,
        title: "Summary".into(),
        content_md: "Two findings.".into(),
        path: None,
    };
    s.put_artifact(s.rows[row].id.clone(), Some(id.clone()), review, now());
    let ask = |text: &str| Command::TaskReply {
        id: id.clone(),
        text: text.into(),
    };
    for n in ["Is the first one new?", "And the second?"] {
        s.handle(ask(n), now()).unwrap();
        let (picked, _) = s.plan_explained();
        let l = s.begin(&picked[0], now()).unwrap();
        assert_eq!(Some(&l.session.id), session.as_ref());
        assert_eq!(l.resume.as_deref(), Some("claude-1"));
        assert!(l.prompt.contains(n), "{}", l.prompt);
        s.handle(summary(&format!("Yes: {n}")), now()).unwrap();
        let t = s.task(&id).unwrap();
        assert_eq!(t.block, Some(BlockReason::HumanReview));
        assert!(t.is_assigned_to_me());
    }
    let of = |s: &State| {
        let mut all: Vec<_> = s.artifacts.iter().map(|a| a.content_md.clone()).collect();
        all.sort();
        all
    };
    let all = of(&s);
    assert_eq!(all.len(), 3, "{all:?}");
    assert!(all.contains(&"Two findings.".to_owned()), "{all:?}");
    assert!(
        all.iter()
            .any(|a| a.contains("And the second?") && a.contains("Yes: And")),
        "{all:?}"
    );
}

#[test]
fn a_follow_up_is_not_dropped_when_the_pr_is_approved() {
    let me = Some(AgentId::me());
    let ran = Ran::Finished { exiting: false };
    let block = Some(BlockReason::HumanReview);
    let (mut s, id) = world(TaskKind::CodeReview, TaskStatus::Blocked, block, ran, me);
    let row = s.task(&id).unwrap().row_id.clone();
    let i = s.row_index(&row).unwrap();
    let pr = PrRef {
        provider: "github:github.com".into(),
        repo: "o/r".into(),
        number: 4,
    };
    (s.rows[i].kind, s.rows[i].pr) = (RowKind::PrReview, Some(pr.clone()));
    let snap = serde_json::json!({ "pr": pr, "title": "", "state": "open", "draft": false,
        "mergeable": "mergeable", "review": "approved", "checks": "success", "head_sha": "a",
        "head_branch": "h", "base_branch": "m", "open_threads": 0, "updated_at": now(), "url": "" });
    s.prs.push(serde_json::from_value(snap).unwrap());
    s.handle(
        Command::TaskReply {
            id: id.clone(),
            text: NOTE.into(),
        },
        now(),
    )
    .unwrap();
    s.skip_if_approved(&row, now());
    assert!(heard(&mut s, &id).contains(NOTE));
}

#[test]
fn a_running_review_is_for_the_commit_it_started_on() {
    let (mut s, id) = world(
        TaskKind::CodeReview,
        TaskStatus::Waiting,
        None,
        Ran::Never,
        None,
    );
    let pr = PrRef {
        provider: "github:github.com".into(),
        repo: "o/r".into(),
        number: 4,
    };
    let i = s.row_index(&s.task(&id).unwrap().row_id.clone()).unwrap();
    s.rows[i].pr = Some(pr.clone());
    let snap = serde_json::json!({ "pr": pr, "title": "", "state": "open", "draft": false,
        "mergeable": "mergeable", "review": "none", "checks": "success", "head_sha": "a",
        "head_branch": "h", "base_branch": "m", "open_threads": 0, "updated_at": now(), "url": "" });
    s.prs.push(serde_json::from_value(snap).unwrap());
    let (picked, _) = s.plan_explained();
    s.begin(&picked[0], now()).unwrap();
    let kind = TaskKind::CodeReview;
    assert_eq!(s.skill_running(&pr, kind), Some(id.clone()));
    s.prs[0].head_sha = "b".into();
    assert_eq!(
        s.skill_running(&pr, kind),
        None,
        "new commits need a new review"
    );
}

#[test]
fn a_task_that_blocks_again_for_the_same_reason_does_not_notify_twice() {
    let me = Some(AgentId::me());
    let (mut s, id) = world(
        TaskKind::ReReview,
        TaskStatus::Waiting,
        None,
        Ran::Never,
        me,
    );
    s.settle_all(now());
    let told = |s: &State| {
        let is = |e: &&Event| matches!(e, Event::Notified { .. });
        s.out.events.iter().filter(is).count()
    };
    assert_eq!(told(&s), 1);
    s.handle(
        Command::TaskMove {
            id: id.clone(),
            to: TaskStatus::Waiting,
        },
        now(),
    )
    .unwrap();
    assert_eq!(s.task(&id).unwrap().status, TaskStatus::Blocked);
    assert_eq!(told(&s), 1);
    assert!(
        s.notifications.iter().all(|n| n.resolved_at.is_none()),
        "it still waits on me"
    );
}

/// A task whose agent writes its handoff while it waits for my answer.
fn in_handoff() -> (State, TaskId, SessionId) {
    let block = BlockReason::Question {
        text: "Which door?".into(),
        questions: vec![],
    };
    let (mut s, id) = world(
        TaskKind::Develop,
        TaskStatus::Blocked,
        Some(block),
        Ran::Waits,
        None,
    );
    let session = s.task(&id).unwrap().session.clone().unwrap();
    s.handoffs.insert(session.clone());
    for text in [NOTE, "and the red one"] {
        let id = id.clone();
        let text = text.into();
        s.handle(Command::TaskReply { id, text }, now()).unwrap();
    }
    (s, id, session)
}

#[test]
fn answers_during_a_handoff_all_reach_the_next_session() {
    let turn = AgentEvent::TurnEnded {
        is_error: false,
        last_text: "Saved.".into(),
    };
    let done = |s: &mut State, id: &SessionId| s.on_agent_event(id, turn.clone(), now());
    let dies = |s: &mut State, id: &SessionId| s.session_gone(id, Some(1), now());
    let restarts = |s: &mut State, _: &SessionId| {
        s.live.clear();
        s.handoffs.clear();
        s.recover(now());
    };
    type End<'a> = &'a dyn Fn(&mut State, &SessionId);
    let ends: [End; 3] = [&done, &dies, &restarts];
    for (n, end) in ends.iter().enumerate() {
        let (mut s, id, session) = in_handoff();
        s.out = Default::default();
        end(&mut s, &session);
        assert!(!s.handoffs.contains(&session));
        s.out = Default::default();
        let heard = heard(&mut s, &id);
        assert!(
            heard.contains(NOTE) && heard.contains("the red one"),
            "{n}: {heard:?}"
        );
    }
}

fn reply(s: &mut State, id: &TaskId, text: &str) -> Result<Reply, EngineError> {
    let (id, text) = (id.clone(), text.to_owned());
    s.handle(Command::TaskReply { id, text }, now())
}

#[test]
fn a_closed_review_takes_a_follow_up_and_keeps_its_report() {
    for kind in [TaskKind::PrSummary, TaskKind::CodeReview] {
        let ran = Ran::Finished { exiting: false };
        let (mut s, id) = world(kind, TaskStatus::Closed, None, ran, None);
        let i = s.task_index(&id).unwrap();
        s.tasks[i].resolution = Some(Resolution::Done);
        let row = s.tasks[i].row_id.clone();
        let report = NewArtifact {
            row_id: None,
            task_id: None,
            kind: ArtifactKind::Summary,
            title: "Summary".into(),
            content_md: "Two findings.".into(),
            path: None,
        };
        s.put_artifact(row.clone(), Some(id.clone()), report, now());
        reply(&mut s, &id, NOTE).unwrap();
        // One more before the answer: the kept question has both.
        reply(&mut s, &id, "and the red one").unwrap();
        let heard = heard(&mut s, &id);
        assert!(
            heard.contains(NOTE) && heard.contains("the red one"),
            "{heard}"
        );
        let done = Command::TaskComplete {
            id: id.clone(),
            summary: "It is new.".into(),
            artifacts: vec![],
            verdict: None,
        };
        s.handle(done, now()).unwrap();
        let all: Vec<_> = s.artifacts.iter().map(|a| a.content_md.as_str()).collect();
        assert_eq!(all.len(), 2, "{all:?}");
        assert!(all.contains(&"Two findings."), "{all:?}");
        let qa = |a: &&str| {
            [NOTE, "the red one", "It is new."]
                .iter()
                .all(|t| a.contains(t))
        };
        assert!(all.iter().any(qa), "{all:?}");
        let t = s.task(&id).unwrap();
        assert_eq!(t.block, Some(BlockReason::HumanReview), "it comes to me");

        let i = s.row_index(&row).unwrap();
        s.rows[i].state = RowState::Closed;
        let i = s.task_index(&id).unwrap();
        (s.tasks[i].status, s.tasks[i].block) = (TaskStatus::Closed, None);
        s.tasks[i].resolution = Some(Resolution::Done);
        let e = reply(&mut s, &id, NOTE).unwrap_err();
        assert!(e.message.contains("row is closed"), "{}", e.message);
    }
}

#[test]
fn a_verify_task_without_environments_takes_no_note_and_starts_once_there_are_some() {
    let (mut s, id) = world(
        TaskKind::VerifyMatrix,
        TaskStatus::Waiting,
        None,
        Ran::Never,
        None,
    );
    let envs = std::mem::take(&mut s.verify_envs);
    let task = s.task(&id).unwrap().clone();
    assert!(s.block_verify_without_envs(&task, now()));
    assert!(pabrica_core::check_reply(s.task(&id).unwrap()).is_err());
    s.wake_tasks(now());
    assert_eq!(s.task(&id).unwrap().status, TaskStatus::Blocked);
    s.verify_envs = envs;
    s.wake_tasks(now());
    assert_eq!(s.task(&id).unwrap().status, TaskStatus::Waiting);
}
