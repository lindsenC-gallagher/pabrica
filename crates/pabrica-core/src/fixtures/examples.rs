//! One example of every command, for docs and round-trip tests.

use chrono::{TimeZone, Utc};

use crate::board::BoardFilter;
use crate::history::HistoryFilter;
use crate::ids::*;
use crate::integration::*;
use crate::model::*;
use crate::protocol::*;
use crate::refs::*;
use crate::screen::*;
use crate::search::SearchQuery;
use crate::todo::*;

use super::sample;

/// Every `Command` variant once, in `Command::METHODS` order.
pub fn examples() -> Vec<Command> {
    use Command::*;
    let at = Utc
        .with_ymd_and_hms(2026, 12, 18, 15, 0, 0)
        .single()
        .unwrap_or_default();
    let row = || RowId::from("row_feature");
    let task = || TaskId::from("task_3");
    let todo = || TodoId::from("todo_kpis");
    let ses = || SessionId::from("ses_develop");
    let chat = || ChatId::from("chat_1");
    let term = TerminalId(1);
    let size = PtySize {
        rows: 40,
        cols: 120,
    };
    vec![
        BoardGet {
            filter: BoardFilter {
                blocked: true,
                ..Default::default()
            },
        },
        RowGet { id: row() },
        RowFolder { id: row() },
        RowCreate(NewRow::new(RowKind::Bug, "Crash on empty config")),
        RowUpdate {
            id: row(),
            patch: RowPatch {
                hold: Some(true),
                ..Default::default()
            },
        },
        RowMove {
            id: row(),
            before: Some(RowId::from("row_bug")),
        },
        RowClose { id: row() },
        RowReopen { id: row() },
        RowSplit { id: row() },
        TaskGet { id: task() },
        TaskCreate(NewTask::manual(row(), "Check the docs")),
        TaskUpdate {
            id: task(),
            patch: TaskPatch {
                assignee: Some(Some(AgentId::me())),
                ..Default::default()
            },
        },
        TaskClose {
            id: task(),
            resolution: Resolution::Done,
            note: None,
        },
        TaskReopen {
            id: task(),
            note: Some("Tests fail on Linux".into()),
        },
        TaskComplete {
            id: task(),
            summary: "Added the editor".into(),
            artifacts: vec![NewArtifact {
                row_id: None,
                task_id: None,
                kind: ArtifactKind::Plan,
                title: "Plan".into(),
                content_md: "1. Do it".into(),
                path: None,
            }],
            verdict: None,
        },
        TaskBlock {
            id: task(),
            question: "Two choices before I plan".into(),
            questions: vec![
                QuestionItem {
                    question: "Which auth library? A. the existing one, B. a new one".into(),
                    recommended: Some("A".into()),
                },
                QuestionItem {
                    question: "Keep the old login page?".into(),
                    recommended: None,
                },
            ],
        },
        TaskFail {
            id: task(),
            findings: "The crash still happens on save".into(),
        },
        TaskReply {
            id: task(),
            text: "Use the existing one".into(),
        },
        TaskRetry {
            id: task(),
            note: Some("The registry was down; it is back".into()),
            fresh: false,
        },
        TaskStart { id: task() },
        TaskSnooze {
            id: task(),
            until: chrono::DateTime::UNIX_EPOCH,
        },
        TaskDropNote { id: task() },
        TaskAssign {
            id: task(),
            agent: Some("developer".into()),
        },
        TaskMove {
            id: task(),
            to: TaskStatus::Waiting,
        },
        TaskTriage {
            id: task(),
            fix: true,
            note: Some("Keep the 404".into()),
        },
        PlanApprove {
            id: task(),
            note: Some("Ship it behind the flag".into()),
        },
        AgentList,
        SessionList { task: Some(task()) },
        SessionTranscript {
            id: ses(),
            after: Some(10),
        },
        SessionPermission {
            id: ses(),
            request_id: "req_1".into(),
            allow: true,
            note: None,
        },
        SessionStop { ids: vec![ses()] },
        SessionHandBack { id: ses() },
        ArtifactAdd(NewArtifact {
            row_id: Some(row()),
            task_id: None,
            kind: ArtifactKind::Link,
            title: "Design doc".into(),
            content_md: "https://example.com/doc".into(),
            path: None,
        }),
        ArtifactList { row: row() },
        DecisionAdd(NewDecision {
            row_id: row(),
            question: "RRULE or slots?".into(),
            choice: "Slots".into(),
            why: "Firmware".into(),
            made_by: None,
            task_id: None,
            yolo: OnBehalf::default(),
        }),
        DecisionList { row: row() },
        DecisionReview {
            id: DecisionId::from("dec_1"),
            accept: false,
            note: Some("Use RRULE after all".into()),
        },
        TodoList {
            filter: TodoFilter::default(),
        },
        TodoCreate(NewTodo {
            title: "Send KPIs".into(),
            body_md: String::new(),
            due_at: Some(at),
            links: vec![],
            reminders: vec![ReminderWhen::BeforeDue { minutes: 60 }],
        }),
        TodoUpdate {
            id: todo(),
            patch: TodoPatch {
                due_at: Some(None),
                ..Default::default()
            },
        },
        TodoDone {
            id: todo(),
            done: true,
        },
        TodoDelete { id: todo() },
        TodoPromote { id: todo() },
        ReminderSet {
            todo: todo(),
            when: ReminderWhen::At { at },
        },
        ReminderSnooze {
            id: ReminderId::from("rem_kpis"),
            until: at,
        },
        ReminderDelete {
            id: ReminderId::from("rem_kpis"),
        },
        AttachmentAdd {
            todo: todo(),
            name: "chart.png".into(),
            bytes: vec![137, 80, 78, 71],
        },
        Search(SearchQuery {
            text: "merg conf".into(),
            kinds: vec![],
            limit: 20,
        }),
        SearchRemote {
            text: "retry".into(),
            providers: vec![],
        },
        HistoryRecord {
            target: EntityRef::Pr(sample::pr(57)),
        },
        HistoryList {
            filter: HistoryFilter::default(),
        },
        HistoryRecent { limit: 15 },
        HistoryPin {
            target: EntityRef::Row(row()),
            pinned: true,
        },
        HistoryClear { before: Some(at) },
        PrGet {
            pr: sample::pr(42),
            fresh: false,
        },
        PrRefresh { pr: sample::pr(42) },
        PrRefreshAll,
        RowUpdateBranch { id: row() },
        PrMarkReady { pr: sample::pr(42) },
        PrMerge {
            pr: sample::pr(42),
            method: MergeMethod::Squash,
        },
        PrDiff { pr: sample::pr(42) },
        PrReply {
            pr: sample::pr(42),
            thread_id: "PRRT_kwDOthread".into(),
            body: "Good catch, fixed in the next push.".into(),
        },
        PrSkill {
            pr: sample::pr(42),
            skill: crate::ghplus::PrSkillKind::Review,
        },
        PrFindings { pr: sample::pr(42) },
        PrPage { pr: sample::pr(42) },
        WorkItemGet {
            wi: sample::work_item(1234),
            fresh: true,
        },
        WorkItemChecks,
        WorkItemFix {
            key: "estimate-1234".into(),
            size: Some(3.0),
        },
        WorkItemChange {
            items: vec![crate::WorkItemChange {
                wi: sample::work_item(1234),
                fields: [("System.State".to_owned(), "Active".to_owned())].into(),
                comment: Some("The fix is in review.".into()),
            }],
        },
        InboxGet,
        InboxRows {
            prs: vec![sample::pr(42)],
        },
        RobotJobs,
        ImageGet {
            provider: sample::ado(),
            url: format!("{}0d5e7a10-1234?fileName=schedule.png", sample::IMAGE_BASE),
        },
        WebIcon {
            url: "https://example.com/favicon.ico".into(),
        },
        WebTitle {
            url: "https://example.com/".into(),
        },
        IntegrationStatus,
        IntegrationTest {
            draft: IntegrationDraft::Github {
                host: "github.com".into(),
                token: "ghp_example".into(),
            },
        },
        ConfigGet,
        ConfigPatch {
            patch: serde_json::json!({"orchestrator": {"max_parallel_agents": 2}}),
        },
        ConfigProblems,
        SecretSet {
            key: SecretKey::from("github:github.com"),
            value: "ghp_example".into(),
        },
        SecretDelete {
            key: SecretKey::from("github:github.com"),
        },
        SecretStatus {
            keys: vec![SecretKey::from("github:github.com")],
        },
        ThemeList,
        ThemeGet { name: None },
        ThemeSet {
            name: "Harbour Night".into(),
        },
        ThemeSave(Box::new(crate::theme::Theme {
            name: "Harbour Night".into(),
            appearance: crate::theme::Appearance::Dark,
            extends: Some("pabrica-dark".into()),
            font: crate::theme::FontSpec {
                ui: "Inter".into(),
                mono: "JetBrains Mono".into(),
                size: 14.0,
            },
            colors: crate::theme::BaseColors {
                background: "#0f1419".into(),
                surface: "#161c24".into(),
                border: "#263040".into(),
                text: "#d6dde6".into(),
                text_muted: "#8a96a6".into(),
                accent: "#4aa8ff".into(),
                selection: "#1d3a5c".into(),
            },
            status: crate::theme::StatusColors {
                waiting: "#8a96a6".into(),
                in_progress: "#4aa8ff".into(),
                blocked: "#ff5c5c".into(),
                closed: "#5fbf7a".into(),
            },
            pr: crate::theme::PrColors {
                draft: "#8a96a6".into(),
                open: "#5fbf7a".into(),
                approved: "#4aa8ff".into(),
                changes_requested: "#ffb454".into(),
                merged: "#b48cff".into(),
                checks_failed: "#ff5c5c".into(),
            },
            terminal: crate::theme::TerminalColors {
                foreground: "#d6dde6".into(),
                background: "#0f1419".into(),
                ansi: vec![],
            },
        })),
        AutostartGet,
        AutostartSet { enabled: true },
        BackupList,
        BackupNow,
        BackupRestore {
            name: "2026-12-21".into(),
            config_only: false,
        },
        BackupOffer,
        CacheClear,
        TrashRestore {
            item: crate::Trashed::Todo { id: todo() },
        },
        TrashDrop {
            item: crate::Trashed::Secret {
                key: SecretKey::from("github:github.com"),
            },
        },
        UsageSummary {
            range: crate::usage::UsageRange::Month,
        },
        ActionsList(crate::actions::ActionFilter {
            actor: Some("agent".into()),
            limit: 50,
            ..Default::default()
        }),
        ActionsRecord {
            kind: crate::actions::ActionKind::UiAction,
            name: "pabrica::ShowBoard".into(),
            target: None,
            payload: serde_json::Value::Null,
        },
        ActionsRecordMany {
            items: vec![crate::actions::ActionLogItem {
                at: None,
                kind: crate::actions::ActionKind::UiEvent,
                name: "window.focus".into(),
                target: None,
                error: None,
                payload: serde_json::Value::Null,
            }],
        },
        DevopsPods {
            filter: crate::devops::PodFilter {
                env: Some("staging".into()),
                namespace: Some("doors".into()),
                ..Default::default()
            },
        },
        DevopsPod {
            context: "dev".into(),
            namespace: "doors".into(),
            name: "doors-api-1".into(),
            tail: 100,
        },
        DevopsLogsQuery(crate::devops::LogQuery {
            filter: "ERROR".into(),
            ..Default::default()
        }),
        DevopsTrace {
            id: "1-6765a1b2-0123456789abcdef01234567".into(),
            query: Default::default(),
        },
        DevopsAws {
            env: "staging".into(),
        },
        DevopsCanary {
            env: "staging".into(),
            name: "checkout".into(),
        },
        DevopsLogGroups {
            env: "integration".into(),
        },
        MetricsQuery(crate::devops::MetricsQuery {
            env: "integration".into(),
            query: "count(up)".into(),
            range_secs: 3600,
            step_secs: 0,
            end: None,
        }),
        DevopsResources {
            kind: crate::devops::KubeKind::Services,
            filter: crate::devops::PodFilter {
                env: Some("staging".into()),
                ..Default::default()
            },
        },
        DevopsPodLogs {
            context: "dev".into(),
            namespace: "doors".into(),
            name: "doors-api-1".into(),
            container: None,
            since: None,
            tail: 100,
        },
        DevopsShowPod {
            context: "dev".into(),
            namespace: "doors".into(),
            name: "doors-api-1".into(),
        },
        LogsSetView(crate::devops::LogsView {
            env: Some("integration".into()),
            minutes: Some(5),
            ..Default::default()
        }),
        LogsS3List(crate::devops::S3List {
            env: "integration".into(),
            bucket: "doors-logs".into(),
            prefix: "cloudfront/".into(),
            ..Default::default()
        }),
        LogsS3Read(crate::devops::S3Read {
            env: "integration".into(),
            bucket: "doors-logs".into(),
            keys: vec!["cloudfront/E2ABC.2026-12-22-09.1a2b3c.gz".into()],
        }),
        IncidentList,
        IncidentOnCall,
        IncidentSetStatus {
            id: "Q1SAMPLE".into(),
            status: crate::incident::IncidentStatus::Acknowledged,
        },
        RestSend(crate::rest::RestSend {
            file: "cc.http".into(),
            name: Some("List cardholders".into()),
            env: Some("dev".into()),
            ..Default::default()
        }),
        PagerdutyTest { token: None },
        OrchestratorStatus,
        OrchestratorPause,
        OrchestratorResume,
        NotificationList {
            unread_only: true,
            limit: 50,
        },
        NotificationRead {
            ids: vec![NotificationId::from("ntf_mention")],
        },
        NotificationDismiss {
            id: NotificationId::from("ntf_mention"),
        },
        NotificationSnooze {
            id: NotificationId::from("ntf_mention"),
            until: at,
        },
        Notify {
            title: "Build finished".into(),
            body: String::new(),
            target: None,
        },
        DndSet { until: Some(at) },
        ChatList,
        ChatCreate,
        ChatGet { id: chat() },
        ChatSend {
            chat: chat(),
            text: "What is blocked on me?".into(),
            context: Some(ScreenContext::page_only(Page::Board)),
        },
        ChatConfirm {
            chat: chat(),
            call_id: "call_1".into(),
            allow: false,
        },
        ChatStop { chat: chat() },
        ChatDelete { id: chat() },
        ChatSetAllowWrites {
            chat: chat(),
            allow: true,
        },
        ChatFor {
            target: EntityRef::Pr(sample::pr(42)),
            fresh: false,
        },
        ChatApprove {
            chat: chat(),
            message: MessageId::from("msg_1"),
            proposal: "p1".into(),
            approve: true,
            body: Some("Thanks, fixed in the next commit.".into()),
        },
        TerminalOpen {
            target: TerminalTarget::Shell { row: row() },
            size,
        },
        TerminalInput {
            id: term,
            bytes: b"git status\r".to_vec(),
        },
        TerminalResize { id: term, size },
        TerminalClose { id: term },
        AppFocus,
        AppNavigate {
            route: Route::Entity(EntityRef::Row(row())),
        },
        AppAction {
            name: "pabrica::ShowTodo".into(),
        },
        AppScreen,
        AppSetActions {
            names: vec!["pabrica::ShowTodo".into()],
        },
        AppScreenSet {
            context: ScreenContext::page_only(Page::Todo),
        },
        AppBoardFilter,
        AppBoardFilterSet {
            filter: BoardFilter {
                text: Some("login".into()),
                ..Default::default()
            },
        },
        AppRepoRanking,
        AppConfirm {
            id: "confirm_1".into(),
            allow: true,
            for_connection: false,
        },
        EventsSubscribe {
            topics: Topics::of(&[Topic::Board]),
        },
        LspOpen {
            row: row(),
            path: "C:/Dev/shop/src/cart.ts".into(),
            text: "export const total = 1;".into(),
        },
        LspChange {
            row: row(),
            path: "C:/Dev/shop/src/cart.ts".into(),
            version: 2,
            text: "export const total = 2;".into(),
        },
        LspClose {
            row: row(),
            path: "C:/Dev/shop/src/cart.ts".into(),
        },
        LspRequest {
            row: row(),
            path: "C:/Dev/shop/src/cart.ts".into(),
            method: "textDocument/hover".into(),
            params: serde_json::json!({
                "textDocument": {"uri": "file:///C:/Dev/shop/src/cart.ts"},
                "position": {"line": 0, "character": 14}
            }),
        },
        LspStop { row: row() },
        Version,
        Demo(crate::demo::DemoCommand::Event {
            row: RowId::from("row_feature"),
            kind: EventKind::CiFailed {
                head_sha: "demo1".into(),
                checks: vec!["build".into()],
            },
        }),
    ]
}
