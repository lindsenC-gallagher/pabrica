//! Realistic sample data: every row kind and every task status.

use chrono::Duration;

use crate::history::*;
use crate::ids::*;
use crate::integration::*;
use crate::model::*;
use crate::notify::*;
use crate::refs::*;
use crate::todo::*;

use super::FakeState;

pub fn github() -> ProviderId {
    ProviderId::from("github:github.com")
}

pub fn ado() -> ProviderId {
    ProviderId::from("ado:work")
}

pub fn pr(number: u64) -> PrRef {
    PrRef {
        provider: github(),
        repo: "example/doors".into(),
        number,
    }
}

pub fn work_item(id: u64) -> WorkItemRef {
    WorkItemRef {
        provider: ado(),
        project: "Doors".into(),
        id,
    }
}

/// Architect, Developer, Reviewer and me.
pub fn agents() -> Vec<Agent> {
    use Skill::*;
    let a = |id: &str, name: &str, role, model: &str, skills: &[Skill]| Agent {
        id: AgentId::from(id),
        name: name.into(),
        role,
        model: ModelPolicy::from(model.to_owned()),
        enabled: true,
        skills: skills.iter().copied().collect(),
    };
    vec![
        a(
            "architect",
            "Architect",
            AgentRole::Architect,
            "fable",
            &[Plan],
        ),
        a(
            "developer",
            "Developer",
            AgentRole::Developer,
            "opus",
            &[Develop, Chore],
        ),
        a(
            "reviewer",
            "Reviewer",
            AgentRole::Reviewer,
            "fable",
            &[Review],
        ),
        a("me", "Me", AgentRole::Human, "dynamic", &[]),
    ]
}

/// Builds tasks in order, chaining pipeline tasks within a row.
struct Builder {
    now: Timestamp,
    tasks: Vec<Task>,
}

impl Builder {
    fn add(
        &mut self,
        row: &str,
        kind: TaskKind,
        title: &str,
        status: TaskStatus,
        who: Option<&str>,
        origin: TaskOrigin,
    ) -> TaskId {
        let n = self.tasks.len() as i64 + 1;
        let id = TaskId(format!("task_{n}"));
        let row_id = RowId::from(row);
        let pipeline = origin == TaskOrigin::Pipeline;
        let depends_on = self
            .tasks
            .iter()
            .rev()
            .find(|t| t.row_id == row_id && t.origin == TaskOrigin::Pipeline)
            .filter(|_| pipeline && kind != TaskKind::CodeReview)
            .map(|t| vec![t.id.clone()])
            .unwrap_or_default();
        let order = self.tasks.iter().filter(|t| t.row_id == row_id).count() as i64 + 1;
        self.tasks.push(Task {
            id: id.clone(),
            row_id,
            kind,
            title: title.into(),
            body_md: String::new(),
            status,
            block: None,
            resolution: (status == TaskStatus::Closed).then_some(Resolution::Done),
            assignee: who.map(AgentId::from),
            depends_on,
            origin,
            session: None,
            order,
            url: None,
            created_at: self.now - Duration::hours(48) + Duration::minutes(n),
            answer: None,
            verdict: None,
            seq: self.tasks.len() as u64 + 1,
            from_bot: false,
            reply: None,
            waits: None,
        });
        id
    }

    fn pipe(&mut self, row: &str, kind: TaskKind, status: TaskStatus, who: Option<&str>) -> TaskId {
        self.add(row, kind, kind.label(), status, who, TaskOrigin::Pipeline)
    }

    fn manual(&mut self, row: &str, title: &str, status: TaskStatus, who: &str) -> TaskId {
        self.add(
            row,
            TaskKind::Manual,
            title,
            status,
            Some(who),
            TaskOrigin::Manual,
        )
    }

    fn get(&mut self, id: &TaskId) -> &mut Task {
        let i = self.tasks.iter().position(|t| &t.id == id).unwrap_or(0);
        &mut self.tasks[i]
    }
}

fn row(id: &str, kind: RowKind, title: &str, rank: i64, now: Timestamp) -> Row {
    Row {
        id: RowId::from(id),
        kind,
        title: title.into(),
        body_md: String::new(),
        state: RowState::Open,
        rank,
        hold: false,
        yolo: false,
        parent: None,
        depends_on: vec![],
        repo: None,
        branch: None,
        pr: None,
        work_item: None,
        agent: None,
        created_at: now - Duration::days(3) + Duration::minutes(rank),
        closed_at: None,
        seq: 0,
    }
}

struct SessionSpec<'a> {
    id: &'a str,
    task: &'a TaskId,
    agent: &'a str,
    model: &'a str,
    state: SessionState,
    tokens: u64,
    action: &'a str,
}

fn session(s: SessionSpec<'_>, now: Timestamp) -> Session {
    Session {
        id: SessionId::from(s.id),
        claude_session_id: Some(format!("claude-{}", s.id)),
        task_id: Some(s.task.clone()),
        agent_id: AgentId::from(s.agent),
        cwd: "worktrees/doors".into(),
        model: s.model.into(),
        effort: None,
        state: s.state,
        context_tokens: s.tokens,
        context_limit: 200_000,
        cost_usd: s.tokens as f64 / 100_000.0,
        last_action: Some(s.action.into()),
        updated_at: now,
    }
}

/// Where the sample work items' inline images live; the fake engine serves [`IMAGE_SVG`] for them.
pub const IMAGE_BASE: &str = "https://tfs.example.com/tfs/DefaultCollection/_apis/wit/attachments/";

/// A made-up door schedule sketch, small enough to keep in source.
pub const IMAGE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="360" height="140" viewBox="0 0 360 140"><rect width="360" height="140" rx="8" fill="#eef2f7"/><text x="16" y="28" font-family="sans-serif" font-size="15" fill="#1f2937">Front door schedule</text><rect x="16" y="44" width="80" height="28" rx="4" fill="#60a5fa"/><rect x="104" y="44" width="120" height="28" rx="4" fill="#60a5fa"/><rect x="232" y="44" width="112" height="28" rx="4" fill="none" stroke="#ef4444" stroke-width="2" stroke-dasharray="6 4"/><text x="240" y="100" font-family="sans-serif" font-size="13" fill="#ef4444">last slot missing</text></svg>"##;

/// The detail pane's view of a sample work item: area path, links and an inline image.
pub fn work_item_detail(snapshot: WorkItemSnapshot, now: Timestamp) -> WorkItemDetail {
    let id = snapshot.wi.id;
    let web = "https://tfs.example.com/tfs/DefaultCollection/Doors/_workitems/edit";
    let parent = work_item(1200);
    let related = work_item(5678);
    WorkItemDetail {
        description_md: format!(
            "The schedule editor drops the last time slot after a save.\n\n\
             ![Schedule after save]({IMAGE_BASE}0d5e7a10-{id}?fileName=schedule.png)\n\n\
             Seen on the **Front door** schedule."
        ),
        acceptance_md: "- Every slot survives a save\n- The editor warns when slots overlap".into(),
        comments: vec![Comment {
            id: format!("{id}-c1"),
            author: "Sam Example".into(),
            is_bot: false,
            body_md: "Reproduced on build 9.40.1. Screenshot is in the description.".into(),
            created_at: now - Duration::hours(5),
            url: None,
        }],
        parent: Some(parent.clone()),
        children: vec![],
        from_cache: false,
        fetched_at: Some(now),
        area: Some("Doors\\Schedules".into()),
        links: vec![
            WorkItemLink {
                name: "Parent".into(),
                url: format!("{web}/{}", parent.id),
                target: Some(EntityRef::WorkItem(parent)),
            },
            WorkItemLink {
                name: "Related".into(),
                url: format!("{web}/{}", related.id),
                target: Some(EntityRef::WorkItem(related)),
            },
            WorkItemLink {
                name: "GitHub Pull Request".into(),
                url: "https://github.com/example/doors/pull/42".into(),
                target: Some(EntityRef::Pr(pr(42))),
            },
            WorkItemLink {
                name: "Hyperlink".into(),
                url: "https://wiki.example.com/doors/schedules".into(),
                target: None,
            },
        ],
        reason: Some("Approved".into()),
        repro_md: "1. Open the **Front door** schedule\n2. Add a slot at 18:00\n3. Save".into(),
        system_info_md: "Command Centre 9.40.1 on Windows Server 2022".into(),
        details: [
            ("Priority", "2"),
            ("Severity", "2 - High"),
            ("Remaining Work", "6"),
            ("Tags", "schedules; regression"),
            ("Found In", "9.40.1"),
        ]
        .into_iter()
        .map(|(label, value)| WorkItemField {
            label: label.into(),
            value: value.into(),
        })
        .collect(),
        snapshot,
    }
}

/// The sample board, timed relative to `now`.
pub fn state(now: Timestamp) -> FakeState {
    use TaskKind::*;
    use TaskStatus::*;
    let mut b = Builder {
        now,
        tasks: Vec::new(),
    };

    // 1. A feature mid-development, with a blocked review-comment task.
    let mut feature = row(
        "row_feature",
        RowKind::Feature,
        "Door schedule editor",
        1,
        now,
    );
    feature.body_md = "Let operators edit door schedules from the web client.".into();
    feature.repo = Some(RepoId::from("doors"));
    feature.branch = Some("pabrica/door-schedule-editor".into());
    feature.pr = Some(pr(42));
    feature.work_item = Some(work_item(1234));
    b.pipe("row_feature", Research, Closed, Some("architect"));
    b.pipe("row_feature", Plan, Closed, Some("architect"));
    let develop = b.pipe("row_feature", Develop, InProgress, Some("developer"));
    b.pipe("row_feature", Review, Waiting, None);
    b.pipe("row_feature", Test, Waiting, None);
    b.pipe("row_feature", HumanReview, Waiting, Some("me"));
    let comment = b.add(
        "row_feature",
        AddressComment,
        "Comment from sam: Should this return 404 or an empty list?",
        Blocked,
        Some("developer"),
        TaskOrigin::Event {
            key: "github:github.com/example/doors#42:thread:PRRT_1".into(),
        },
    );
    {
        let t = b.get(&comment);
        t.url = Some("https://github.com/example/doors/pull/42#discussion_r1".into());
        t.block = Some(BlockReason::Question {
            text: "Sam asks whether GET /schedules/{id} should return 404 or an empty list. Which do you want?".into(),
            questions: Vec::new(),
        });
        t.session = Some(SessionId::from("ses_comment"));
    }
    b.get(&develop).session = Some(SessionId::from("ses_develop"));

    // 2. A bug being investigated.
    let bug = row(
        "row_bug",
        RowKind::Bug,
        "Login fails after token refresh",
        2,
        now,
    );
    let investigate = b.pipe("row_bug", Investigate, InProgress, Some("architect"));
    b.get(&investigate).session = Some(SessionId::from("ses_investigate"));
    b.pipe("row_bug", Fix, Waiting, None);
    b.pipe("row_bug", Review, Waiting, None);
    b.pipe("row_bug", Test, Waiting, None);
    b.pipe("row_bug", HumanReview, Waiting, Some("me"));

    // 3. Reviewing someone else's PR, with a mention for me.
    let mut review = row(
        "row_review",
        RowKind::PrReview,
        "Review: add retry policy (#57)",
        3,
        now,
    );
    review.pr = Some(pr(57));
    review.repo = Some(RepoId::from("doors"));
    b.pipe("row_review", PrSummary, Closed, Some("reviewer"));
    let code_review = b.pipe("row_review", CodeReview, InProgress, Some("reviewer"));
    b.get(&code_review).session = Some(SessionId::from("ses_review"));
    let mention_url = "https://github.com/example/doors/pull/57#issuecomment-9";
    let mention = b.add(
        "row_review",
        Mention,
        "sam mentioned you: @octo-me can you check the backoff numbers?",
        Blocked,
        Some("me"),
        TaskOrigin::Event {
            key: format!("github:github.com/example/doors#57:mention:{mention_url}"),
        },
    );
    {
        let t = b.get(&mention);
        t.url = Some(mention_url.into());
        t.block = Some(BlockReason::Mention {
            url: mention_url.into(),
        });
    }
    // My approval was dismissed by a push, and one of my comments waits on sam.
    let again = b.add(
        "row_review",
        ReReview,
        "Review again: your approval was reset",
        Blocked,
        Some("me"),
        TaskOrigin::Event {
            key: "github:github.com/example/doors#57:approval_reset@9f8e7d6:0".into(),
        },
    );
    b.get(&again).block = Some(BlockReason::HumanReview);
    let waiting = b.add(
        "row_review",
        AwaitAuthor,
        "Waiting on author: Cap the backoff at 30 seconds",
        Waiting,
        None,
        TaskOrigin::Event {
            key: "github:github.com/example/doors#57:my_comment:PRRT_9".into(),
        },
    );
    {
        let t = b.get(&waiting);
        t.url = Some("https://github.com/example/doors/pull/57#discussion_r9".into());
        t.body_md = "My review comment:\n\n> Cap the backoff at 30 seconds".into();
    }

    // 4. An ADO work item with my own follow-ups.
    let mut wi_row = row(
        "row_workitem",
        RowKind::WorkItem,
        "5678 Update controller firmware notes",
        4,
        now,
    );
    wi_row.work_item = Some(work_item(5678));
    b.manual("row_workitem", "Attend the design meeting", Closed, "me");
    b.manual("row_workitem", "Follow up with Sam in Teams", Waiting, "me");
    b.manual("row_workitem", "Draft release notes", Waiting, "developer");

    // 5. A personal row.
    let personal = row(
        "row_personal",
        RowKind::Personal,
        "Write the KPI doc",
        5,
        now,
    );
    b.manual(
        "row_personal",
        "Collect last quarter's numbers",
        Closed,
        "me",
    );
    b.manual("row_personal", "Draft the outline", Waiting, "me");

    // 6. A held feature that has not started.
    let mut held = row(
        "row_backlog",
        RowKind::Feature,
        "Dark mode for the board",
        6,
        now,
    );
    held.hold = true;
    for k in [Research, Plan, Develop, Review, Test] {
        b.pipe("row_backlog", k, Waiting, None);
    }
    b.pipe("row_backlog", HumanReview, Waiting, Some("me"));

    // Added last so earlier task ids stay put: Claude answered my @claude on the feature PR.
    let ask_url = "https://github.com/example/doors/pull/42#issuecomment-21";
    let ask = b.add(
        "row_feature",
        ClaudeMention,
        "@claude from octo-me: @claude why does the schedule list flicker?",
        Answered,
        Some("me"),
        TaskOrigin::Event {
            key: "github:github.com/example/doors#42:claude_mention:IC_21".into(),
        },
    );
    {
        let t = b.get(&ask);
        t.url = Some(ask_url.into());
        t.body_md = "@claude why does the schedule list flicker?".into();
        t.answer = Some(ClaudeAnswer {
            author: "claude[bot]".into(),
            excerpt: "The list re-sorts on every poll. Sorting by id keeps it stable.".into(),
            url: "https://github.com/example/doors/pull/42#issuecomment-22".into(),
            body: String::new(),
            at: now,
        });
    }

    // 7. A finished feature, for the board's graveyard. Added after the others to keep task ids.
    let mut done = row("row_done", RowKind::Feature, "CSV import", 7, now);
    done.state = RowState::Closed;
    done.closed_at = Some(now - Duration::days(1));
    for k in [Research, Plan, Develop, Review, Test, HumanReview] {
        b.pipe("row_done", k, Closed, None);
    }

    // 8. A prompt from Ask Claude: its planner is done and queued the tasks it made. Added last to keep task ids.
    let prompt_text = "Add a copy button to each code block in the chat";
    let mut prompt = row("row_prompt", RowKind::Prompt, prompt_text, 8, now);
    prompt.body_md = prompt_text.into();
    let plan = b.add(
        "row_prompt",
        Plan,
        "Break down the prompt",
        Closed,
        None,
        TaskOrigin::Pipeline,
    );
    let build = b.add(
        "row_prompt",
        Develop,
        "Add the copy button",
        Waiting,
        None,
        TaskOrigin::Agent,
    );
    b.get(&build).depends_on = vec![plan.clone()];
    let check = b.add(
        "row_prompt",
        Test,
        "Check copying in light and dark themes",
        Waiting,
        None,
        TaskOrigin::Agent,
    );
    b.get(&check).depends_on = vec![plan.clone(), build];
    let human = b.add(
        "row_prompt",
        HumanReview,
        "Human review",
        Waiting,
        Some("me"),
        TaskOrigin::Agent,
    );
    b.get(&human).depends_on = vec![plan, check];

    let sessions = vec![
        session(
            SessionSpec {
                id: "ses_develop",
                task: &develop,
                agent: "developer",
                model: "opus",
                state: SessionState::Running,
                tokens: 92_000,
                action: "Edit src/schedule/editor.rs",
            },
            now,
        ),
        session(
            SessionSpec {
                id: "ses_comment",
                task: &comment,
                agent: "developer",
                model: "opus",
                state: SessionState::WaitingHuman,
                tokens: 31_000,
                action: "Asked a question",
            },
            now,
        ),
        session(
            SessionSpec {
                id: "ses_investigate",
                task: &investigate,
                agent: "architect",
                model: "fable",
                state: SessionState::Running,
                tokens: 54_000,
                action: "Read auth/refresh.rs",
            },
            now,
        ),
        session(
            SessionSpec {
                id: "ses_review",
                task: &code_review,
                agent: "reviewer",
                model: "fable",
                state: SessionState::Running,
                tokens: 120_000,
                action: "Read src/retry.rs",
            },
            now,
        ),
    ];

    let prs = vec![
        PrSnapshot {
            host: Default::default(),
            pr: pr(42),
            title: "Door schedule editor".into(),
            state: PrState::Open,
            draft: true,
            mergeable: Mergeable::Mergeable,
            review: ReviewDecision::ReviewRequired,
            checks: CheckRollup::Pending,
            head_sha: "a1b2c3d".into(),
            head_branch: "pabrica/door-schedule-editor".into(),
            base_branch: "main".into(),
            open_threads: 1,
            updated_at: now - Duration::minutes(20),
            url: "https://github.com/example/doors/pull/42".into(),
            approvers: Vec::new(),
            in_merge_queue: false,
            my_review: None,
        },
        PrSnapshot {
            host: Default::default(),
            pr: pr(57),
            title: "Add retry policy".into(),
            state: PrState::Open,
            draft: false,
            mergeable: Mergeable::Mergeable,
            review: ReviewDecision::ReviewRequired,
            checks: CheckRollup::Success,
            head_sha: "9f8e7d6".into(),
            head_branch: "sam/retry".into(),
            base_branch: "main".into(),
            open_threads: 3,
            updated_at: now - Duration::hours(2),
            url: "https://github.com/example/doors/pull/57".into(),
            approvers: Vec::new(),
            in_merge_queue: false,
            my_review: Some(MyReview {
                state: MyReviewState::Dismissed,
                commit: Some("1a2b3c4".into()),
            }),
        },
    ];

    let wi = |id: u64, title: &str, kind: &str| WorkItemSnapshot {
        wi: work_item(id),
        rev: 7,
        title: title.into(),
        kind: kind.into(),
        state: "Active".into(),
        assigned_to: Some("Me".into()),
        iteration: Some("Doors\\Sprint 42".into()),
        url: format!("https://tfs.example.com/tfs/DefaultCollection/Doors/_workitems/edit/{id}"),
        updated_at: now - Duration::days(1),
        parent: None,
    };
    let work_items = vec![
        wi(1234, "Door schedule editor", "Feature Backlog"),
        WorkItemSnapshot {
            parent: Some(crate::WorkItemParent {
                wi: work_item(1234),
                title: "Door schedule editor".into(),
                kind: "Feature Backlog".into(),
                url: "https://tfs.example.com/tfs/DefaultCollection/Doors/_workitems/edit/1234"
                    .into(),
            }),
            ..wi(5678, "Update controller firmware notes", "Task")
        },
    ];

    let todo = |id: &str, title: &str, due: Option<Timestamp>, done: bool, order: i64| Todo {
        id: TodoId::from(id),
        title: title.into(),
        body_md: String::new(),
        due_at: due,
        done_at: done.then_some(now - Duration::hours(3)),
        links: vec![],
        order,
        created_at: now - Duration::days(2),
        updated_at: now - Duration::days(1),
    };
    let mut kpis = todo(
        "todo_kpis",
        "Send KPIs",
        Some(now + Duration::hours(4)),
        false,
        1,
    );
    kpis.links = vec![EntityRef::Row(RowId::from("row_personal"))];
    let todos = vec![
        kpis,
        todo(
            "todo_cert",
            "Renew the test certificate",
            Some(now - Duration::days(1)),
            false,
            2,
        ),
        todo(
            "todo_flights",
            "Book flights for the offsite",
            None,
            false,
            3,
        ),
        todo("todo_done", "Reply to Sam", None, true, 4),
    ];
    let reminders = vec![Reminder {
        id: ReminderId::from("rem_kpis"),
        todo_id: TodoId::from("todo_kpis"),
        when: ReminderWhen::BeforeDue { minutes: 60 },
        fired_at: None,
        snoozed_until: None,
    }];

    let history = vec![
        HistoryEntry {
            id: HistoryId::from("hist_1"),
            target: EntityRef::Row(RowId::from("row_feature")),
            title: "Door schedule editor".into(),
            subtitle: Some("doors".into()),
            visited_at: now - Duration::minutes(5),
        },
        HistoryEntry {
            id: HistoryId::from("hist_2"),
            target: EntityRef::Pr(pr(57)),
            title: "#57 Add retry policy".into(),
            subtitle: Some("example/doors".into()),
            visited_at: now - Duration::minutes(30),
        },
    ];

    let notifications = vec![Notification {
        id: NotificationId::from("ntf_mention"),
        kind: NotificationKind::Mention,
        level: Level::Action,
        title: "sam mentioned you on #57".into(),
        body: "@octo-me can you check the backoff numbers?".into(),
        target: Some(EntityRef::Task(mention.clone())),
        actions: vec![],
        dedupe_key: format!("mention:{mention}"),
        created_at: now - Duration::minutes(10),
        read_at: None,
        resolved_at: None,
    }];

    FakeState {
        rows: vec![feature, bug, review, wi_row, personal, held, done, prompt],
        tasks: b.tasks,
        agents: agents(),
        sessions,
        notes: Default::default(),
        artifacts: vec![Artifact {
            id: ArtifactId::from("art_plan"),
            row_id: RowId::from("row_feature"),
            task_id: None,
            kind: ArtifactKind::Plan,
            title: "Plan".into(),
            content_md: "1. Contracts\n2. Backend\n3. Frontend".into(),
            path: None,
            created_at: now - Duration::days(1),
        }],
        decisions: vec![Decision {
            id: DecisionId::from("dec_1"),
            row_id: RowId::from("row_feature"),
            question: "Store schedules as RRULE or explicit slots?".into(),
            choice: "Explicit slots".into(),
            why: "The controller firmware only understands slots.".into(),
            made_by: AgentId::from("architect"),
            at: now - Duration::days(1),
            task_id: None,
            yolo: OnBehalf::default(),
        }],
        todos,
        reminders,
        history,
        notifications,
        prs,
        work_items,
        ..FakeState::empty(now)
    }
}

/// Claude usage over the last two weeks: agent turns on the sample rows and some chat.
pub fn usage(now: Timestamp) -> Vec<crate::usage::UsageRecord> {
    use crate::usage::{CHAT_OPERATION, UsageRecord, UsageTokens};
    // (days ago, hour, row, operation, model, output tokens, cost)
    type Turn<'a> = (i64, i64, Option<&'a str>, &'a str, &'a str, u64, f64);
    let turns: [Turn; 14] = [
        (
            13,
            2,
            Some("row_feature"),
            "research",
            "claude-fable-5",
            3_100,
            0.42,
        ),
        (
            12,
            3,
            Some("row_feature"),
            "plan",
            "claude-fable-5",
            4_800,
            0.61,
        ),
        (
            9,
            1,
            Some("row_feature"),
            "develop",
            "claude-opus-5-5",
            9_200,
            1.84,
        ),
        (
            8,
            4,
            Some("row_feature"),
            "develop",
            "claude-opus-5-5",
            7_400,
            1.37,
        ),
        (
            6,
            2,
            Some("row_bug"),
            "investigate",
            "claude-fable-5",
            2_600,
            0.38,
        ),
        (5, 5, None, CHAT_OPERATION, "claude-opus-5-5", 900, 0.12),
        (
            4,
            3,
            Some("row_review"),
            "code_review",
            "claude-fable-5",
            5_300,
            0.74,
        ),
        (
            3,
            1,
            Some("row_feature"),
            "address_comment",
            "claude-opus-5-5",
            3_900,
            0.66,
        ),
        (
            2,
            6,
            Some("row_bug"),
            "investigate",
            "claude-fable-5",
            1_800,
            0.27,
        ),
        (2, 2, None, CHAT_OPERATION, "claude-opus-5-5", 1_200, 0.15),
        (
            1,
            3,
            Some("row_feature"),
            "develop",
            "claude-opus-5-5",
            11_000,
            2.21,
        ),
        (
            1,
            1,
            Some("row_feature"),
            "fix_ci",
            "claude-opus-5-5",
            2_400,
            0.48,
        ),
        (
            0,
            1,
            Some("row_bug"),
            "investigate",
            "claude-fable-5",
            2_100,
            0.31,
        ),
        (0, 0, None, CHAT_OPERATION, "claude-opus-5-5", 700, 0.09),
    ];
    turns
        .into_iter()
        .map(|(days, hours, row, op, model, output, cost)| UsageRecord {
            at: now - Duration::days(days) - Duration::hours(hours),
            session: None,
            chat: None,
            task: None,
            row: row.map(RowId::from),
            agent: None,
            operation: op.into(),
            model: model.into(),
            tokens: UsageTokens {
                input: output / 20,
                output,
                cache_read: output * 40,
                cache_creation: output * 6,
            },
            cost_usd: cost,
        })
        .collect()
}
