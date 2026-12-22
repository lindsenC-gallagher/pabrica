//! The demo walkthrough's feature row, end to end on the offline demo: simulated agents, the real
//! demo git repo and the in-memory GitHub, from a new row to a merged PR and a closed row.

use std::sync::Arc;
use std::time::Duration;

use pabrica_agents::{AgentDriver, AgentError, SessionHandle, SessionSpec};
use pabrica_config::{ConfigApi, ConfigStore, MapEnv, Paths, Profile};
use pabrica_core::*;

use super::repo::{DemoRepo, git};
use crate::*;

/// Chats would use it; the feature flow only runs simulated agents.
struct NoClaude;

#[async_trait::async_trait]
impl AgentDriver for NoClaude {
    async fn start(&self, _spec: SessionSpec) -> Result<SessionHandle, AgentError> {
        Err(AgentError::NotFound("no claude in tests".into()))
    }
}

fn have_git() -> bool {
    std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

async fn board(engine: &EngineHandle) -> BoardSnapshot {
    let filter = BoardFilter {
        include_closed: true,
        ..Default::default()
    };
    match engine.call(Command::BoardGet { filter }).await {
        Ok(Reply::Board(b)) => b,
        r => panic!("{r:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_demo_feature_row_runs_from_research_through_merge_and_cleanup() {
    if !have_git() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let env = MapEnv::new(dir.path())
        .with("XDG_CONFIG_HOME", dir.path().join("cfg").to_string_lossy())
        .with("XDG_DATA_HOME", dir.path().join("data").to_string_lossy());
    let paths = Paths::resolve_for(&env, Profile::Demo);
    std::fs::create_dir_all(&paths.data_dir).unwrap();
    let config: Arc<dyn ConfigApi> = Arc::new(ConfigStore::open(paths.config_file()).unwrap());
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let kit = Arc::new(crate::sim::DemoKit {
        agents: crate::sim::SimAgents::new(Arc::new(NoClaude)),
        clock: Arc::new(OffsetClock::new(clock.clone())),
    });
    let mut deps = EngineDeps {
        store: Arc::new(MemoryStore::new()),
        config: config.clone(),
        providers: Vec::new(),
        accounts: None,
        driver: kit.agents.clone(),
        workspaces: Arc::new(GitWorkspaces::new(&paths.data_dir).with_config(config.clone())),
        clock: kit.clock.clone(),
        notifier: Arc::new(RecordingNotifier::default()),
        autostart: Arc::new(MemoryAutostart::default()),
        secrets: None,
        themes: None,
        ptys: Arc::new(OsPtys),
        connector: Arc::new(HttpConnector),
        containers: Arc::new(crate::DevContainers),
        devops: Default::default(),
        usage: None,
        limits: None,
        options: EngineOptions {
            tick: Duration::from_secs(3600),
            data_dir: paths.data_dir.clone(),
            config_dir: paths.config_dir.clone(),
            ..Default::default()
        },
        demo: Some(kit.clone()),
    };
    super::go_offline(&mut deps, &paths).await;
    assert!(deps.accounts.is_none());
    // Fast polls stand in for the minutes a real host takes.
    deps.options.poll_every = Some(Duration::from_millis(100));
    let engine = Engine::start(deps);
    kit.agents.attach(engine.clone());

    let mut new = NewRow::new(RowKind::Feature, "Export door schedules to CSV");
    new.repo = Some(RepoId::from(super::repo::REPO_ID));
    let row = match engine.call(Command::RowCreate(new)).await {
        Ok(Reply::Created { id }) => RowId(id),
        r => panic!("{r:?}"),
    };

    let mut acted = std::collections::HashSet::new();
    let mut decided = std::collections::HashSet::new();
    let mut merging = None;
    let deadline = std::time::Instant::now() + Duration::from_secs(90);
    let closed = loop {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out: {:?}",
            board(&engine)
                .await
                .rows
                .iter()
                .find(|r| r.row.id == row)
                .map(|r| r
                    .tasks
                    .iter()
                    .map(|t| (
                        t.task.kind,
                        t.task.status,
                        t.task.resolution,
                        t.task.block.clone()
                    ))
                    .collect::<Vec<_>>())
        );
        let b = board(&engine).await;
        let r = b.rows.into_iter().find(|r| r.row.id == row).unwrap();
        if !r.row.is_open() {
            break r;
        }
        for t in r.tasks.iter().map(|t| &t.task) {
            if t.status == TaskStatus::InProgress
                && kit.agents.runs(&t.id)
                && acted.insert(t.id.clone())
            {
                let done = DemoAct::Complete {
                    summary: format!("(simulated) {} done", t.title),
                };
                kit.agents.act(&t.id, done).unwrap();
            }
            if t.status != TaskStatus::Blocked || !decided.insert(t.id.clone()) {
                continue;
            }
            match (&t.kind, &t.block) {
                (TaskKind::Plan, Some(BlockReason::PlanReview)) => {
                    let approve = Command::TaskTriage {
                        id: t.id.clone(),
                        fix: true,
                        note: None,
                    };
                    engine.call(approve).await.unwrap();
                }
                (TaskKind::HumanReview, _) => {
                    let close = Command::TaskClose {
                        id: t.id.clone(),
                        resolution: Resolution::Done,
                        note: None,
                    };
                    engine.call(close).await.unwrap();
                }
                (TaskKind::Merge, Some(BlockReason::MergeDecision)) => {
                    let pr = r.row.pr.clone().expect("a merge-ready row has its PR");
                    // A fresh subscription: an old one may have filled up and dropped events.
                    let events = engine.subscribe(Topics::all());
                    let e = engine.clone();
                    merging = Some(tokio::spawn(async move {
                        e.call(Command::PrMerge {
                            pr,
                            method: MergeMethod::Merge,
                        })
                        .await
                    }));
                    let wait = async {
                        loop {
                            if let Ok(Event::ConfirmRequest { id, .. }) = events.recv_async().await
                            {
                                break id;
                            }
                        }
                    };
                    let Ok(id) = tokio::time::timeout(Duration::from_secs(10), wait).await else {
                        let r = match merging.take() {
                            Some(m) if m.is_finished() => format!("{:?}", m.await),
                            _ => "still waiting".into(),
                        };
                        let origin = DemoRepo::under(&paths.data_dir).origin;
                        let log = git(&origin, &["log", "--all", "--format=%h %s %D"]).unwrap();
                        panic!(
                            "no merge confirmation; the merge call: {r}\n{log}\n{:?}",
                            t.block
                        );
                    };
                    let yes = Command::AppConfirm {
                        id,
                        allow: true,
                        for_connection: false,
                    };
                    engine.call(yes).await.unwrap();
                }
                other => panic!(
                    "nothing in the demo should block here: {other:?} on {}",
                    t.title
                ),
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };

    merging
        .expect("the row merged through the Merge task")
        .await
        .unwrap()
        .unwrap();
    let pr = closed.row.pr.clone().expect("the row raised a PR");
    assert!(pr.number > 100, "a new demo PR, not a seeded one: {pr}");
    let kinds: Vec<(TaskKind, Option<Resolution>)> = closed
        .tasks
        .iter()
        .map(|t| (t.task.kind, t.task.resolution))
        .collect();
    for k in [
        TaskKind::RaiseDraftPr,
        TaskKind::MarkReady,
        TaskKind::Merge,
        TaskKind::CleanupMerged,
    ] {
        assert!(
            kinds.contains(&(k, Some(Resolution::Done))),
            "{k:?} did not close as done: {kinds:?}"
        );
    }
    // The merge landed in the bare origin, with the simulated Develop commit in it.
    let origin = DemoRepo::under(&paths.data_dir).origin;
    let log = git(&origin, &["log", "--format=%s", "main"]).unwrap();
    assert!(
        log.contains(&format!("Merge pull request #{}", pr.number)),
        "{log}"
    );
    assert!(log.contains("(simulated)"), "{log}");
}
