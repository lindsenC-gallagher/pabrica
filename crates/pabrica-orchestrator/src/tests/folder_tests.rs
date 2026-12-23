//! When the engine gives up a closed row's folder, and what it does when that fails.

use super::*;

const EXITED: AgentEvent = AgentEvent::Exited { code: Some(0) };

fn close(id: TaskId) -> Command {
    Command::TaskClose {
        id,
        resolution: Resolution::Cancelled,
        note: None,
    }
}

impl H {
    /// A row whose tasks are all closed while its first agent has not ended yet.
    async fn row_with_an_ending_agent(&self) -> RowId {
        let row = self.feature("Done").await;
        self.sessions(1).await;
        let first = self.driver.task_of(0);
        let mut tasks: Vec<_> = self.tasks().await.into_iter().map(|t| t.id).collect();
        tasks.sort_by_key(|t| *t == first);
        for task in tasks {
            self.call(close(task)).await;
        }
        self.until(|| async { !self.board().await.rows[0].row.is_open() })
            .await;
        row
    }

    fn tried(&self) -> usize {
        self.ws.pr_heads.lock().unwrap().len()
    }

    fn gone(&self) -> usize {
        self.ws.removed.lock().unwrap().len()
    }

    async fn told(&self, what: &str) -> usize {
        let all = self.notifications().await;
        all.iter().filter(|n| n.title.contains(what)).count()
    }
}

async fn a_moment() {
    tokio::time::sleep(Duration::from_millis(100)).await;
}

#[tokio::test]
async fn a_folder_is_kept_until_the_agent_in_it_has_ended() {
    let h = H::new();
    h.row_with_an_ending_agent().await;
    a_moment().await;
    assert_eq!(h.tried(), 0, "the agent still works there");
    h.driver.emit(0, EXITED);
    h.until(|| async { h.gone() == 1 }).await;
}

#[tokio::test]
async fn a_folder_that_could_not_be_removed_is_tried_again_and_i_hear_of_it_once() {
    let store = Arc::new(MemoryStore::new());
    let fails = |h: &H| {
        let e = WorkspaceError::Stuck {
            path: "/ws/done".into(),
            why: "a program may still use it".into(),
        };
        *h.ws.remove_error.lock().unwrap() = Some(e);
    };
    let h = H::with(store.clone(), LiveDriver::default(), config());
    fails(&h);
    h.row_with_an_ending_agent().await;
    h.driver.emit(0, EXITED);
    h.until(|| async { h.told("is still there").await == 1 })
        .await;
    a_moment().await;
    h.board().await;
    assert_eq!(h.tried(), 1, "not again at once");
    fails(&h);
    h.clock.advance(chrono::Duration::minutes(11));
    h.board().await;
    h.until(|| async { h.tried() == 2 }).await;
    a_moment().await;
    assert_eq!(h.told("is still there").await, 1);
    assert_eq!(h.gone(), 0);
    drop(h);
    // Also after a restart.
    let h = H::with(store, LiveDriver::default(), config());
    h.until(|| async { h.gone() == 1 }).await;
}

#[tokio::test]
async fn a_folder_with_work_in_it_is_mine_to_look_at_and_is_not_tried_again() {
    let h = H::new();
    let kept = WorkspaceError::Kept {
        path: "/ws/done".into(),
        why: "it has a stash".into(),
    };
    *h.ws.remove_error.lock().unwrap() = Some(kept);
    h.row_with_an_ending_agent().await;
    h.driver.emit(0, EXITED);
    h.until(|| async { h.told("it has a stash").await == 1 })
        .await;
    h.clock.advance(chrono::Duration::hours(2));
    h.board().await;
    a_moment().await;
    assert_eq!(h.tried(), 1);
}

#[tokio::test]
async fn a_removal_pabrica_quit_in_starts_again_at_the_next_start() {
    let store = Arc::new(MemoryStore::new());
    let h = H::with(store.clone(), LiveDriver::default(), config());
    *h.ws.remove_delay.lock().unwrap() = Duration::from_secs(60);
    let row = h.row_with_an_ending_agent().await;
    h.driver.emit(0, EXITED);
    a_moment().await;
    // Meanwhile nothing makes the folder again.
    for c in [
        Command::RowFolder { id: row.clone() },
        Command::LspOpen {
            row: row.clone(),
            path: "/ws/done/a.rs".into(),
            text: String::new(),
        },
    ] {
        let e = h.engine.call(c).await.unwrap_err();
        assert!(e.message.contains("being removed"), "{e}");
    }
    assert_eq!(h.tried(), 0);
    drop(h);
    let h = H::with(store, LiveDriver::default(), config());
    h.until(|| async { h.gone() == 1 }).await;
}

#[tokio::test]
async fn a_removal_and_a_folder_that_is_made_wait_for_each_other() {
    let h = H::new();
    let other = h.feature("Other").await;
    h.sessions(1).await;
    *h.ws.delay.lock().unwrap() = Duration::from_millis(500);
    let engine = h.engine.clone();
    let folder = Command::RowFolder { id: other };
    let making = tokio::spawn(async move { engine.call(folder).await });
    a_moment().await;
    let row = h.board().await.rows[0].row.id.clone();
    let tasks = h.tasks().await;
    for t in tasks.iter().filter(|t| t.row_id == row) {
        let _ = h.engine.call(close(t.id.clone())).await;
    }
    h.driver.emit(0, EXITED);
    a_moment().await;
    assert_eq!(h.tried(), 0, "git still makes the other folder");
    assert!(making.await.unwrap().is_ok());
    h.until(|| async { h.gone() == 1 }).await;
}

#[tokio::test]
async fn a_slow_host_does_not_hold_up_agents_and_switching_it_off_then_stops_the_removal() {
    let mut cfg = config();
    let h = H::with(
        Arc::new(MemoryStore::new()),
        LiveDriver::default(),
        cfg.clone(),
    );
    *h.ws.check_delay.lock().unwrap() = Duration::from_secs(1);
    h.row_with_an_ending_agent().await;
    let other = h.feature("Other").await;
    h.driver.emit(0, EXITED);
    h.until(|| async { h.ws.put_back.lock().unwrap().len() == 1 })
        .await;
    let folder = h.engine.call(Command::RowFolder { id: other });
    let folder = tokio::time::timeout(Duration::from_millis(700), folder).await;
    assert!(folder.expect("not until the host has answered").is_ok());
    cfg.orchestrator.remove_folders = false;
    h.config.set(cfg);
    h.board().await;
    tokio::time::sleep(Duration::from_millis(1300)).await;
    assert_eq!(h.tried(), 0);
}

#[tokio::test]
async fn i_hear_of_a_folder_that_could_not_be_put_back() {
    let mut cfg = config();
    cfg.orchestrator.remove_folders = false;
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    *h.ws.undo_error.lock().unwrap() = Some(WorkspaceError::Stuck {
        path: "/ws/~abc123".into(),
        why: "a program may still use it".into(),
    });
    h.row_with_an_ending_agent().await;
    h.driver.emit(0, EXITED);
    h.until(|| async { h.told("is still there").await == 1 })
        .await;
    h.clock.advance(chrono::Duration::minutes(11));
    h.board().await;
    h.until(|| async { h.ws.put_back.lock().unwrap().len() == 2 })
        .await;
}

#[tokio::test]
async fn with_the_setting_off_folders_are_kept_and_a_clone_is_still_freed() {
    let mut cfg = config();
    cfg.orchestrator = Default::default();
    let h = H::with(
        Arc::new(MemoryStore::new()),
        LiveDriver::default(),
        cfg.clone(),
    );
    h.row_with_an_ending_agent().await;
    h.driver.emit(0, EXITED);
    let undone = |h: &H| h.ws.put_back.lock().unwrap().len();
    h.until(|| async { undone(&h) == 1 }).await;
    h.board().await;
    a_moment().await;
    // It only looked for a cut-off removal, once.
    assert_eq!((h.tried(), undone(&h)), (0, 1));
    cfg.orchestrator.remove_folders = true;
    h.config.set(cfg.clone());
    h.until(|| async { h.gone() == 1 }).await;

    cfg.orchestrator.remove_folders = false;
    cfg.repos[0].pool = vec!["/clones/1".into()];
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    h.row_with_an_ending_agent().await;
    h.driver.emit(0, EXITED);
    h.until(|| async { h.gone() == 1 }).await;
}

/// The row's mark on its clone goes with the last look at the pool that does not name the row.
#[tokio::test]
async fn a_clone_is_not_free_while_it_goes_back_to_its_main_branch() {
    let mut cfg = config();
    cfg.repos[0].pool = vec!["/clones/1".into()];
    let h = H::with(Arc::new(MemoryStore::new()), LiveDriver::default(), cfg);
    *h.ws.remove_delay.lock().unwrap() = Duration::from_millis(400);
    let row = h.row_with_an_ending_agent().await;
    h.driver.emit(0, EXITED);
    let last = |h: &H| {
        let all = h.ws.pool_open.lock().unwrap();
        all.last().unwrap().contains(&row)
    };
    a_moment().await;
    h.board().await;
    assert_eq!(h.tried(), 0, "the clone is still on its way back");
    assert!(last(&h));
    h.until(|| async { h.gone() == 1 }).await;
    h.until(|| async { !last(&h) }).await;
}

#[tokio::test]
async fn a_removal_is_told_the_head_of_the_rows_pr() {
    let h = H::new();
    let pr = detail(PrState::Open, "fix", "");
    h.provider.details.lock().unwrap().insert(pr_ref(), pr);
    let row = h.feature("With a PR").await;
    h.call(Command::RowUpdate {
        id: row,
        patch: RowPatch {
            pr: Some(Some(pr_ref())),
            ..Default::default()
        },
    })
    .await;
    h.sessions(1).await;
    let want = detail(PrState::Open, "fix", "").snapshot.head_sha;
    h.until(|| async { h.board().await.rows[0].pr.is_some() })
        .await;
    let merged = detail(PrState::Merged, "fix", "");
    (h.provider.details.lock().unwrap()).insert(pr_ref(), merged);
    h.integrate(EventKind::PrMerged);
    h.until(|| async {
        for t in h.tasks().await.into_iter().filter(Task::is_open) {
            let _ = h.engine.call(close(t.id)).await;
        }
        !h.board().await.rows[0].row.is_open()
    })
    .await;
    for n in 0..h.driver.count() {
        h.driver.emit(n, EXITED);
    }
    h.until(|| async { h.gone() == 1 }).await;
    assert_eq!(h.ws.pr_heads.lock().unwrap()[0], Some(want));
}
