//! The `--demo` profile (U6): first-run seeding and `--reset`.

use std::path::Path;

use anyhow::Context;
use pabrica_config::{
    ConfigApi, ConfigStore, Env, OsKeyring, Paths, Profile, SecretStore, SystemEnv, secret_key_for,
};
use pabrica_core::TaskKind;
#[cfg(feature = "demo")]
use pabrica_core::{AgentId, TaskStatus};
use pabrica_store::Store;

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
        // Answered by `Devops::demo`, never a real cluster or AWS account.
        "devops": {
            "environments": [{
                "name": "demo",
                "kube": { "context": "demo" },
                "aws": { "profile": "demo", "region": "ap-southeast-2" },
                "log_groups": ["/ecs/doors-api", "/ecs/alarms-api"],
            }],
            "s3_logs": { "demo": ["demo-logs/cloudfront/", "demo-logs/exports/doors-api/"] },
        },
    })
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
    Ok(())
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
        assert_eq!(
            store.kv_get::<bool>("orchestrator.paused").unwrap(),
            Some(true)
        );
        drop(store);
        assert!(!seed_if_empty(&p).unwrap(), "a second run must not reseed");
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
