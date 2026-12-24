//! The `--demo` profile (U6): first-run seeding and `--reset`.

use std::path::Path;
use std::sync::Arc;

use anyhow::Context;
use pabrica_config::{
    ConfigApi, ConfigStore, Env, OsKeyring, Paths, Profile, SecretStore, SystemEnv, secret_key_for,
};
use pabrica_core::TaskKind;
#[cfg(feature = "demo")]
use pabrica_core::{AgentId, TaskStatus};
use pabrica_store::Store;

#[cfg(all(test, feature = "demo"))]
mod flow_tests;
#[cfg(feature = "demo")]
pub mod hosts;
#[cfg(feature = "demo")]
pub mod repo;
#[cfg(feature = "demo")]
pub mod server;

/// The only model demo agents use.
pub const DEMO_MODEL: &str = "opus";

/// Kinds whose built-in model is not opus; the demo config pins each to opus.
const NON_OPUS_KINDS: [TaskKind; 6] = [
    TaskKind::Research,
    TaskKind::Plan,
    TaskKind::Split,
    TaskKind::Review,
    TaskKind::CodeReview,
    TaskKind::Investigate,
];

/// Refuses any folder that is not a demo profile folder, so seeding and reset never touch real data.
fn check_demo_dir(dir: &Path) -> anyhow::Result<()> {
    // The real profile's default folders: the PABRICA_* overrides would make both profiles agree.
    let normal = Paths::resolve_for(&WithoutOverrides(SystemEnv), Profile::Normal);
    let named = dir.file_name().is_some_and(|n| n == Profile::Demo.name());
    let overlaps = [&normal.config_dir, &normal.data_dir]
        .iter()
        .any(|n| dir.starts_with(n) || n.starts_with(dir));
    anyhow::ensure!(
        named && !overlaps,
        "{} is not a demo profile folder; refusing to touch it",
        dir.display()
    );
    Ok(())
}

/// The environment minus `PABRICA_*`, to find the real profile's own folders.
struct WithoutOverrides<E>(E);

impl<E: Env> Env for WithoutOverrides<E> {
    fn var(&self, key: &str) -> Option<String> {
        (!key.starts_with("PABRICA_"))
            .then(|| self.0.var(key))
            .flatten()
    }

    fn home_dir(&self) -> Option<std::path::PathBuf> {
        self.0.home_dir()
    }
}

/// Writes the demo config and sample board the first time `paths` is used. Returns whether it seeded.
pub fn seed_if_empty(paths: &Paths) -> anyhow::Result<bool> {
    check_demo_dir(&paths.config_dir)?;
    check_demo_dir(&paths.data_dir)?;
    let db = paths.data_dir.join("pabrica.db");
    if paths.config_file().exists() || db.exists() {
        return Ok(false);
    }
    // Left by a first run that was cut short. Nothing was seeded, so nothing in them is mine.
    for f in std::fs::read_dir(&paths.config_dir)
        .into_iter()
        .flatten()
        .flatten()
    {
        if (f.file_name().to_str()).is_some_and(|n| pabrica_config::temp_writer(n).is_some()) {
            std::fs::remove_file(f.path()).context("clearing the demo folder")?;
        }
    }
    let config = ConfigStore::open(paths.config_file()).context("writing the demo config")?;
    futures::executor::block_on(config.patch(demo_config_patch()))
        .context("writing the demo config")?;
    seed_board(&Store::open(&db).context("opening the demo database")?)?;
    Ok(true)
}

/// The queue starts paused, every agent runs opus, and there are no accounts.
pub fn demo_config_patch() -> serde_json::Value {
    let models: serde_json::Map<_, _> = NON_OPUS_KINDS
        .iter()
        .filter_map(|k| serde_json::to_value(k).ok()?.as_str().map(str::to_owned))
        .map(|k| (k, DEMO_MODEL.into()))
        .collect();
    serde_json::json!({
        "orchestrator": { "auto_start": false },
        "agents": { "chat_model": DEMO_MODEL, "models": models },
        "features": { "runbooks": true },
        // Answered by `Devops::demo`, never a real cluster or AWS account.
        "devops": {
            "environments": [{
                "name": "demo",
                "kube": { "context": "demo" },
                "aws": { "profile": "demo", "region": "ap-southeast-2" },
                "log_groups": ["/ecs/doors-api", "/ecs/alarms-api"],
            }],
            "log_stars": { "demo": ["/ecs/doors-api", "/ecs/alarms-api"] },
            "s3_logs": { "demo": ["demo-logs/cloudfront/", "demo-logs/exports/doors-api/"] },
        },
    })
}

/// Makes the demo engine offline: in-memory GitHub and Azure DevOps instead of real accounts,
/// a real git repo with a bare origin, and a local server for the REST and dashboard samples.
/// Runs on every demo start, so older demo folders get what they lack.
pub async fn go_offline(deps: &mut crate::EngineDeps, paths: &Paths) {
    // Real accounts are never built, whatever the config or keystore holds.
    deps.accounts = None;
    deps.connector = Arc::new(OfflineConnector);
    deps.options.poll_every = Some(std::time::Duration::from_secs(10));
    #[cfg(feature = "demo")]
    {
        let repo = repo::DemoRepo::under(&paths.data_dir);
        let have_repo = match repo.ensure() {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("the demo repo is off: {e:#}");
                false
            }
        };
        if let Err(e) = seed_files(paths) {
            tracing::warn!("could not write the demo REST and dashboard samples: {e:#}");
        }
        if let Err(e) = deps
            .config
            .patch(extras_patch(
                &deps.config.current(),
                have_repo.then_some(&repo),
            ))
            .await
        {
            tracing::warn!("could not add the demo repo and accounts to the config: {e}");
        }
        let origins = have_repo
            .then(|| (repo::SLUG.to_owned(), repo.origin.clone()))
            .into_iter()
            .collect();
        let highest = match deps.store.load().await {
            Ok(l) => highest_pr(&l),
            Err(e) => {
                tracing::warn!("could not read the demo's PR numbers: {e}");
                0
            }
        };
        deps.providers = vec![
            Arc::new(hosts::DemoGithub::new(deps.clock.clone(), origins, highest)),
            Arc::new(hosts::DemoAdo::new(deps.clock.clone())),
        ];
        deps.workspaces = Arc::new(DemoWorkspaces(deps.workspaces.clone(), Default::default()));
        server::spawn();
    }
    #[cfg(not(feature = "demo"))]
    {
        let _ = paths;
        deps.providers.clear();
    }
}

/// The highest PR number the demo has on record, so a restart never gives one out twice.
#[cfg(feature = "demo")]
fn highest_pr(l: &crate::Loaded) -> u64 {
    let rows = l.rows.iter().filter_map(|r| r.pr.as_ref());
    let prs = rows.chain(l.prs.iter().map(|p| &p.pr));
    prs.map(|p| p.number).max().unwrap_or(0)
}

/// What an older demo config lacks: the demo repo, the demo accounts and the dashboard source.
#[cfg(feature = "demo")]
fn extras_patch(cfg: &pabrica_config::Config, repo: Option<&repo::DemoRepo>) -> serde_json::Value {
    let mut patch = serde_json::Map::new();
    let id = pabrica_core::RepoId::from(repo::REPO_ID);
    if let Some(r) = repo.filter(|_| cfg.repo(&id).is_none()) {
        let mut repos = serde_json::to_value(&cfg.repos).unwrap_or_default();
        if let Some(list) = repos.as_array_mut() {
            list.push(serde_json::json!({
                "id": repo::REPO_ID,
                "path": r.work,
                "default_branch": "main",
            }));
        }
        patch.insert("repos".into(), repos);
    }
    let i = &cfg.integrations;
    if i.github.is_empty() && i.ado.is_empty() && i.gitlab.is_empty() {
        let gh = pabrica_core::fixtures::sample::github().0;
        let ado = pabrica_core::fixtures::sample::ado().0;
        patch.insert(
            "integrations".into(),
            serde_json::json!({
                "github": [{ "id": gh, "host": "github.com" }],
                "ado": [{
                    "id": ado,
                    "base_url": "https://tfs.example.com/tfs/DefaultCollection",
                    "project": "Doors",
                }],
            }),
        );
    }
    let envs = &cfg.devops.environments;
    if envs
        .iter()
        .any(|e| e.name == "demo" && e.prometheus_url.is_none())
    {
        let mut envs = envs.clone();
        for e in envs.iter_mut().filter(|e| e.name == "demo") {
            e.prometheus_url = Some(server::BASE.into());
        }
        patch.insert("devops".into(), serde_json::json!({ "environments": envs }));
    }
    serde_json::Value::Object(patch)
}

/// The sample `.http` collection and dashboard, unless a file of that name is there.
#[cfg(feature = "demo")]
fn seed_files(paths: &Paths) -> anyhow::Result<()> {
    check_demo_dir(&paths.config_dir)?;
    let files = [
        (paths.rest_dir().join("demo.http"), REST_SAMPLE),
        (
            paths.dashboards_dir().join("doors-api.yaml"),
            DASHBOARD_SAMPLE,
        ),
        (
            paths.config_dir.join("runbooks/alarms-worker.md"),
            RUNBOOK_SAMPLE,
        ),
    ];
    for (path, text) in files {
        if path.exists() {
            continue;
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, text.replace("{base}", server::BASE))
            .with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}

#[cfg(feature = "demo")]
const RUNBOOK_SAMPLE: &str = r#"---
title: alarms-worker keeps restarting
match:
  - title: alarms-worker
environment: demo
range: 1h
---
Look at the pods first. A worker that restarts every few minutes is nearly always out of memory.

```pods
namespace: demo
```

```logs
filter: error
```

The canary signs in and raises a test alarm.

```canary
name: alarms-worker
```

```ask
Why is the worker restarting, and what do I check next?
```
"#;

#[cfg(feature = "demo")]
const REST_SAMPLE: &str = r#"# Requests to the demo's own server on this PC: nothing leaves the machine.
@host = {base}
@api = {{host}}/api

### List cardholders
GET {{api}}/cardholders
    ?top=2
Accept: application/json

###
# @name create
POST {{api}}/cardholders
Content-Type: application/json

{ "firstName": "Sam", "lastName": "Example" }

### Echo
POST {{host}}/echo?from=pabrica
Content-Type: application/json

{ "hello": "world" }
"#;

#[cfg(feature = "demo")]
const DASHBOARD_SAMPLE: &str = r#"# Answered by the demo's own server with made-up lines.
title: Doors API
environment: demo
range: 1h
refresh_secs: 30
panels:
  - title: Requests per second
    query: sum by (service) (rate(http_requests_total[5m]))
    unit: req/s
  - title: Error rate
    query: sum by (service) (rate(http_requests_total{code=~"5.."}[5m]))
    unit: "%"
  - title: Ready pods
    type: stat
    query: sum(kube_pod_status_ready{condition="true"})
  - title: p95 latency
    type: table
    query: histogram_quantile(0.95, sum by (le, service) (rate(http_request_duration_seconds_bucket[5m])))
    unit: s
"#;

/// The real worktrees, but `origin` reads as the demo GitHub repo, so Raise draft PR finds its host.
#[cfg(feature = "demo")]
struct DemoWorkspaces(Arc<dyn crate::Workspaces>, tokio::sync::Mutex<()>);

#[cfg(feature = "demo")]
#[async_trait::async_trait]
impl crate::Workspaces for DemoWorkspaces {
    async fn ensure(
        &self,
        row: &pabrica_core::Row,
        repo: Option<&pabrica_config::RepoConfig>,
        untrusted: bool,
        clone: Option<&Path>,
    ) -> Result<crate::Workspace, crate::WorkspaceError> {
        self.0.ensure(row, repo, untrusted, clone).await
    }
    async fn undo_removal(
        &self,
        row: &pabrica_core::Row,
        repo: Option<&pabrica_config::RepoConfig>,
        untrusted: bool,
    ) -> Result<(), crate::WorkspaceError> {
        self.0.undo_removal(row, repo, untrusted).await
    }
    async fn check_removal(
        &self,
        row: &pabrica_core::Row,
        repo: Option<&pabrica_config::RepoConfig>,
        pr_head: Option<&str>,
        untrusted: bool,
    ) -> Result<Vec<String>, crate::WorkspaceError> {
        (self.0.check_removal(row, repo, pr_head, untrusted)).await
    }
    async fn remove(
        &self,
        row: &pabrica_core::Row,
        repo: Option<&pabrica_config::RepoConfig>,
        saved: &[String],
        untrusted: bool,
    ) -> Result<(), crate::WorkspaceError> {
        self.0.remove(row, repo, saved, untrusted).await
    }
    fn note_unsaved(&self, files: &[std::path::PathBuf]) {
        self.0.note_unsaved(files);
    }
    async fn delete_removed(
        &self,
        row: &pabrica_core::Row,
        repo: Option<&pabrica_config::RepoConfig>,
        untrusted: bool,
    ) -> Result<(), crate::WorkspaceError> {
        self.0.delete_removed(row, repo, untrusted).await
    }
    async fn push(
        &self,
        row: &pabrica_core::Row,
        repo: Option<&pabrica_config::RepoConfig>,
        untrusted: bool,
    ) -> Result<crate::PushOutcome, crate::WorkspaceError> {
        // Develop's push and Raise draft PR's can overlap; a local origin refuses the second ref lock.
        let _one = self.1.lock().await;
        self.0.push(row, repo, untrusted).await
    }
    async fn merge_base(
        &self,
        row: &pabrica_core::Row,
        repo: Option<&pabrica_config::RepoConfig>,
        untrusted: bool,
    ) -> Result<crate::MergeOutcome, crate::WorkspaceError> {
        self.0.merge_base(row, repo, untrusted).await
    }
    async fn pr_target(
        &self,
        row: &pabrica_core::Row,
        repo: Option<&pabrica_config::RepoConfig>,
        untrusted: bool,
    ) -> Result<Option<crate::PrTarget>, crate::WorkspaceError> {
        let t = self.0.pr_target(row, repo, untrusted).await?;
        let demo = repo.is_some_and(|r| r.id.0 == repo::REPO_ID);
        Ok(t.map(|t| match demo {
            true => crate::PrTarget {
                origin: repo::REMOTE.into(),
                ..t
            },
            false => t,
        }))
    }
    fn pool(
        &self,
        repo: &pabrica_config::RepoConfig,
        open: &std::collections::HashSet<pabrica_core::RowId>,
    ) -> Option<crate::PoolSlots> {
        self.0.pool(repo, open)
    }
}

/// Refuses every real host: the demo's "Test" on an account, and PagerDuty, stay offline.
struct OfflineConnector;

impl crate::Connector for OfflineConnector {
    fn connect(
        &self,
        _id: pabrica_core::ProviderId,
        _draft: &pabrica_core::IntegrationDraft,
        _token: &str,
        _proxy: Option<&str>,
    ) -> Result<Arc<dyn pabrica_integrations::Provider>, pabrica_integrations::ProviderError> {
        Err(pabrica_integrations::ProviderError::Other(
            "the demo profile never signs in to a real host".into(),
        ))
    }

    fn pagerduty(
        &self,
        _api_url: &str,
        _token: &str,
        _proxy: Option<&str>,
    ) -> Result<
        Arc<dyn pabrica_integrations::pagerduty::IncidentSource>,
        pabrica_integrations::pagerduty::PdError,
    > {
        Err(pabrica_integrations::pagerduty::PdError::Other(
            "the demo profile never calls PagerDuty".into(),
        ))
    }
}

/// Without the `demo` feature there is no sample board: the demo profile starts empty and paused.
#[cfg(not(feature = "demo"))]
fn seed_board(store: &Store) -> anyhow::Result<()> {
    store.kv_set("orchestrator.paused", &true)?;
    Ok(())
}

/// The sample board, minus live sessions: nothing looks like it is running until you un-pause.
#[cfg(feature = "demo")]
fn seed_board(store: &Store) -> anyhow::Result<()> {
    let s = pabrica_core::fixtures::FakeState::sample();
    let me = AgentId::from("me");
    for r in &s.rows {
        store.upsert_row(r)?;
    }
    for mut t in s.tasks {
        t.session = None;
        if t.assignee.as_ref() != Some(&me) {
            t.assignee = None;
        }
        if t.status == TaskStatus::InProgress {
            t.status = TaskStatus::Waiting;
        }
        store.upsert_task(&t)?;
    }
    for a in &s.artifacts {
        store.upsert_artifact(a)?;
    }
    for d in &s.decisions {
        store.upsert_decision(d)?;
    }
    for t in &s.todos {
        store.upsert_todo(t)?;
    }
    for p in &s.prs {
        store.put_pr_snapshot(p)?;
    }
    for w in &s.work_items {
        store.put_work_item_snapshot(w)?;
    }
    store.kv_set("orchestrator.paused", &true)?;
    let inc = seeded_incident(chrono::Utc::now());
    let open = crate::pagerduty::Incidents::from([(inc.id.clone(), inc)]);
    store.kv_set(crate::pagerduty::KV, &open)?;
    Ok(())
}

/// Tells the same story as the demo cluster: the alarms worker cannot reach its queue.
#[cfg(feature = "demo")]
fn seeded_incident(now: pabrica_core::Timestamp) -> pabrica_core::Incident {
    pabrica_core::Incident {
        id: "QDEMOSEED".into(),
        number: 1042,
        title: "alarms-worker is crash looping".into(),
        status: pabrica_core::IncidentStatus::Triggered,
        urgency: pabrica_core::IncidentUrgency::High,
        service: pabrica_core::IncidentService {
            id: "PDEMO2".into(),
            name: "alarms-worker".into(),
        },
        url: "https://example.pagerduty.com/incidents/QDEMOSEED".into(),
        created_at: now - chrono::Duration::minutes(40),
        assignees: vec!["Me (demo)".into()],
    }
}

/// Deletes the demo folders and the demo keystore entries; nothing else. Fails while a demo app runs.
pub fn reset(paths: &Paths) -> anyhow::Result<()> {
    reset_with(paths, &OsKeyring::for_profile(Profile::Demo))
}

fn reset_with(paths: &Paths, secrets: &dyn SecretStore) -> anyhow::Result<()> {
    check_demo_dir(&paths.config_dir)?;
    check_demo_dir(&paths.data_dir)?;
    if paths.config_file().exists() {
        let config = ConfigStore::open(paths.config_file()).context("reading the demo config")?;
        for id in config.current().integrations.ids() {
            if let Err(e) = secrets.delete(&secret_key_for(&id)) {
                tracing::warn!("could not delete the demo token for {id}: {e}");
            }
        }
    }
    if paths.data_dir.exists() {
        // Holding the lock proves no demo app is running on these files.
        let lock = crate::app::lock_data_dir(&paths.data_dir)?;
        drop(lock);
        std::fs::remove_dir_all(&paths.data_dir)
            .with_context(|| format!("deleting {}", paths.data_dir.display()))?;
    }
    if paths.config_dir.exists() {
        std::fs::remove_dir_all(&paths.config_dir)
            .with_context(|| format!("deleting {}", paths.config_dir.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_config::{Config, MapEnv, MemorySecretStore};
    use pabrica_core::SecretKey;

    fn demo_paths(root: &Path) -> Paths {
        let env = MapEnv::new(root)
            .with("XDG_CONFIG_HOME", root.join("cfg").to_string_lossy())
            .with("XDG_DATA_HOME", root.join("data").to_string_lossy());
        Paths::resolve_for(&env, Profile::Demo)
    }

    #[cfg(feature = "demo")]
    #[tokio::test]
    async fn a_pr_after_a_restart_never_takes_the_number_of_an_older_one() {
        use pabrica_integrations::Provider;
        let mut row = pabrica_core::fixtures::FakeState::sample().rows.remove(0);
        row.pr = Some(pabrica_core::PrRef {
            number: 104,
            ..row.pr.clone().expect("the sample row has a PR")
        });
        let before = crate::Loaded {
            rows: vec![row],
            ..Default::default()
        };
        let clock = Arc::new(crate::FakeClock::new(chrono::Utc::now()));
        let gh = hosts::DemoGithub::new(clock, Default::default(), highest_pr(&before));
        let new = pabrica_integrations::NewPr {
            repo: "example/doors".into(),
            head: "pabrica/x".into(),
            base: "main".into(),
            title: "X".into(),
            body: String::new(),
            draft: true,
        };
        assert_eq!(gh.create_pr(&new).await.unwrap().number, 105);
        assert_eq!(highest_pr(&Default::default()), 0);
    }

    #[test]
    fn first_run_seeds_a_paused_opus_only_board_once() {
        let dir = tempfile::tempdir().unwrap();
        let p = demo_paths(dir.path());
        assert!(seed_if_empty(&p).unwrap());
        let cfg: Config = ConfigStore::open(p.config_file())
            .unwrap()
            .current()
            .as_ref()
            .clone();
        assert!(!cfg.orchestrator.auto_start);
        assert!(cfg.integrations.ids().is_empty());
        assert_eq!(cfg.agents.chat_model, DEMO_MODEL);
        assert_eq!(cfg.devops.environments[0].kube.context, "demo");
        for k in
            NON_OPUS_KINDS
                .into_iter()
                .chain([TaskKind::Develop, TaskKind::Fix, TaskKind::Test])
        {
            assert_eq!(cfg.agents.model_for(k), DEMO_MODEL, "{k:?}");
        }
        let store = Store::open(&p.data_dir.join("pabrica.db")).unwrap();
        assert!(store.rows(false).unwrap().len() >= 3);
        let open: crate::pagerduty::Incidents =
            store.kv_get(crate::pagerduty::KV).unwrap().unwrap();
        assert_eq!(open.len(), 1, "one incident to look into");
        assert_eq!(
            cfg.devops.log_stars["demo"],
            cfg.devops.environments[0].log_groups
        );
        assert_eq!(
            store.kv_get::<bool>("orchestrator.paused").unwrap(),
            Some(true)
        );
        drop(store);
        assert!(!seed_if_empty(&p).unwrap(), "a second run must not reseed");
    }

    #[test]
    fn a_first_run_cut_short_is_seeded_again() {
        let dir = tempfile::tempdir().unwrap();
        let p = demo_paths(dir.path());
        std::fs::create_dir_all(&p.config_dir).unwrap();
        let kept = p.config_dir.join(".config.yaml.41.pabrica-tmp");
        let mine = p.config_dir.join("notes.txt");
        std::fs::write(&kept, "half").unwrap();
        std::fs::write(&mine, "keep").unwrap();
        assert!(seed_if_empty(&p).unwrap());
        assert!(p.config_file().exists() && !kept.exists() && mine.exists());
    }

    #[test]
    fn reset_deletes_only_the_demo_folders_and_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let p = demo_paths(dir.path());
        seed_if_empty(&p).unwrap();
        let neighbour = dir.path().join("cfg").join("pabrica");
        std::fs::create_dir_all(&neighbour).unwrap();
        std::fs::write(neighbour.join("config.yaml"), "keep").unwrap();
        std::fs::write(
            p.config_file(),
            "integrations:\n  github:\n    - id: github:demo\n      host: github.com\n",
        )
        .unwrap();
        let secrets = MemorySecretStore::new();
        let key = SecretKey("github:demo".into());
        secrets.set(&key, "tok").unwrap();

        reset_with(&p, &secrets).unwrap();
        assert!(!p.config_dir.exists() && !p.data_dir.exists());
        assert_eq!(secrets.get(&key).unwrap(), None);
        assert_eq!(
            std::fs::read_to_string(neighbour.join("config.yaml")).unwrap(),
            "keep"
        );
    }

    #[test]
    fn reset_and_seed_refuse_folders_that_are_not_demo_ones() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = demo_paths(dir.path());
        p.data_dir = dir.path().join("data").join("pabrica");
        assert!(reset_with(&p, &MemorySecretStore::new()).is_err());
        assert!(seed_if_empty(&p).is_err());
    }

    #[test]
    fn reset_refuses_while_a_demo_app_holds_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let p = demo_paths(dir.path());
        seed_if_empty(&p).unwrap();
        let held = crate::app::lock_data_dir(&p.data_dir).unwrap();
        assert!(reset_with(&p, &MemorySecretStore::new()).is_err());
        drop(held);
    }
}
