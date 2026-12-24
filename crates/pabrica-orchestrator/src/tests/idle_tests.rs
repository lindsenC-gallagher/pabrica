//! Idle dev container agents: their container stops after `agents.devcontainer_idle_mins`.

use super::*;

/// The `app` repo in a dev container with one pool clone, so its one clone agent is a dev container agent.
fn in_container(mins: u32) -> (Config, AgentId) {
    let mut cfg = config();
    cfg.repos[0].devcontainer = true;
    cfg.repos[0].pool = vec!["/clones/1".into()];
    cfg.agents.devcontainer_idle_mins = mins;
    let agent = crate::state::clone_agents(&cfg).remove(0).0;
    (cfg, agent)
}

impl H {
    async fn idle_stopped(&self) -> std::collections::BTreeMap<String, Timestamp> {
        match self.call(Command::OrchestratorStatus).await {
            Reply::Orchestrator(o) => o.idle_stopped,
            r => panic!("{r:?}"),
        }
    }

    fn stops(&self) -> Vec<String> {
        self.containers.stopped.lock().unwrap().clone()
    }

    /// Moves the clock on and lets the engine look again.
    async fn wait(&self, by: chrono::Duration) {
        self.clock.advance(by);
        self.call(Command::OrchestratorStatus).await;
    }

    /// Runs the first task of a new row on the clone agent, then pauses so nothing follows it,
    /// until the agent counts as idle.
    async fn one_task_then_idle(&self) {
        self.feature("In a container").await;
        self.sessions(1).await;
        self.call(Command::OrchestratorPause).await;
        self.finish(0).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        // Past the two minutes a finished process may take to exit: the idle clock starts here.
        self.wait(chrono::Duration::minutes(3)).await;
    }
}

#[tokio::test]
async fn an_idle_dev_container_agent_is_stopped_after_five_minutes_and_starts_again_for_new_work() {
    let (cfg, agent) = in_container(5);
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    h.one_task_then_idle().await;
    assert!(
        h.driver.spec(0).container.is_some(),
        "the task ran in the container"
    );
    assert_eq!(
        *h.containers.attached.lock().unwrap(),
        [std::path::PathBuf::from("/clones/1")]
    );

    h.wait(chrono::Duration::minutes(4)).await;
    assert!(h.stops().is_empty(), "four idle minutes are not enough");
    h.wait(chrono::Duration::minutes(1)).await;
    h.until(|| async { !h.idle_stopped().await.is_empty() })
        .await;
    assert_eq!(h.stops(), ["c1"]);
    assert!(h.idle_stopped().await.contains_key(agent.as_str()));
    let filter: ActionFilter =
        serde_json::from_value(serde_json::json!({ "name": "container.idle_stop" })).unwrap();
    let logged = || async {
        match h.call(Command::ActionsList(filter.clone())).await {
            Reply::Actions(a) => a,
            r => panic!("{r:?}"),
        }
    };
    h.until(|| async { !logged().await.is_empty() }).await;
    let line = logged().await.remove(0);
    assert_eq!(line.target.as_deref(), Some(agent.as_str()));
    assert_eq!(line.payload["container"], "c1");
    assert_eq!(line.error, None);

    // New work: the usual launch attaches again, which brings the container back up.
    h.call(Command::OrchestratorResume).await;
    h.sessions(2).await;
    assert_eq!(h.containers.attached.lock().unwrap().len(), 2);
    assert!(
        h.idle_stopped().await.is_empty(),
        "working again, so no longer stopped"
    );
    h.wait(chrono::Duration::minutes(30)).await;
    assert_eq!(h.stops(), ["c1"], "never while it has a task");
}

#[tokio::test]
async fn zero_minutes_never_stops_it() {
    let (cfg, _) = in_container(0);
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    h.one_task_then_idle().await;
    h.wait(chrono::Duration::hours(5)).await;
    assert!(h.stops().is_empty());
}

#[tokio::test]
async fn a_claude_from_elsewhere_keeps_a_container_up_until_it_ends() {
    let (cfg, _) = in_container(5);
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    let claude = |on| {
        let flag = &h.containers.claude;
        flag.store(on, std::sync::atomic::Ordering::SeqCst);
    };
    claude(true);
    h.one_task_then_idle().await;
    h.wait(chrono::Duration::minutes(6)).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(h.stops().is_empty(), "a Claude outside pabrica works in it");
    claude(false);
    h.wait(chrono::Duration::minutes(6)).await;
    h.until(|| async { !h.stops().is_empty() }).await;
    assert_eq!(h.stops(), ["c1"]);
}

#[tokio::test]
async fn a_container_started_outside_pabrica_is_stopped_too_and_each_time() {
    let (cfg, _) = in_container(5);
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    let up = |id: &str| {
        let mut all = h.containers.started.lock().unwrap();
        all.insert("/clones/1".into(), id.into());
    };
    // No task ran, as after a restart of pabrica.
    up("mine");
    h.wait(chrono::Duration::zero()).await;
    h.wait(chrono::Duration::minutes(5)).await;
    h.until(|| async { !h.idle_stopped().await.is_empty() })
        .await;
    assert_eq!(h.stops(), ["mine"]);
    up("again");
    h.wait(chrono::Duration::minutes(6)).await;
    h.until(|| async { h.stops().len() == 2 }).await;
    assert_eq!(h.stops(), ["mine", "again"]);
}

#[tokio::test]
async fn a_shell_does_not_keep_it_up() {
    let (cfg, agent) = in_container(5);
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    h.one_task_then_idle().await;
    let row = h.board().await.rows[0].row.id.clone();
    let open = Command::TerminalOpen {
        target: TerminalTarget::Shell { row },
        size: PtySize { rows: 24, cols: 80 },
    };
    assert!(matches!(h.call(open).await, Reply::Terminal { .. }));
    h.wait(chrono::Duration::minutes(6)).await;
    h.until(|| async { !h.idle_stopped().await.is_empty() })
        .await;
    assert!(h.idle_stopped().await.contains_key(agent.as_str()));
}

#[tokio::test]
async fn a_task_that_waits_for_my_answer_keeps_it_up_until_the_task_ends() {
    let (cfg, _) = in_container(5);
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    h.feature("In a container").await;
    h.sessions(1).await;
    h.call(Command::OrchestratorPause).await;
    let all = h.tasks().await;
    let started = all.iter().find(|t| t.status == TaskStatus::InProgress);
    let task = started.unwrap().id.clone();
    h.call(Command::TaskBlock {
        id: task.clone(),
        question: "Which door?".into(),
        questions: Vec::new(),
    })
    .await;
    h.driver.emit(0, AgentEvent::Exited { code: Some(0) });
    h.wait(chrono::Duration::minutes(3)).await;
    for _ in 0..3 {
        h.wait(chrono::Duration::minutes(20)).await;
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(h.stops().is_empty(), "its task is not finished");
    h.call(Command::TaskMove {
        id: task,
        to: TaskStatus::Closed,
    })
    .await;
    h.wait(chrono::Duration::minutes(3)).await;
    h.wait(chrono::Duration::minutes(6)).await;
    h.until(|| async { !h.stops().is_empty() }).await;
}
