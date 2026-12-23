//! Builds the real engine for the desktop app: config, store, providers, driver, then the loop.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use pabrica_agents::{AgentDriver, ClaudeDriver};
use pabrica_config::{ConfigApi, ConfigStore, Paths, SecretStore, ThemeStore, system_secret_store};
use pabrica_core::EngineHandle;
use pabrica_store::Store;

use crate::*;

/// The engine and the runtime it runs on; drop it to stop both.
pub struct App {
    pub handle: EngineHandle,
    /// The live config, for the window's export and import.
    pub config: ConfigStore,
    _runtime: tokio::runtime::Runtime,
    _lock: std::fs::File,
}

/// The real engine with the folders from the environment, for `main`.
pub fn start_from_system() -> anyhow::Result<App> {
    start(&Paths::from_system())
}

/// Opens everything under `paths` and starts the engine on its own worker threads.
pub fn start(paths: &Paths) -> anyhow::Result<App> {
    std::fs::create_dir_all(&paths.data_dir).context("creating the data folder")?;
    let lock = lock_data_dir(&paths.data_dir)?;
    let demo = pabrica_config::profile().is_demo();
    if demo && crate::demo::seed_if_empty(paths)? {
        tracing::info!("seeded the demo profile at {}", paths.config_dir.display());
    }
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    match crate::backup::apply_pending_restore(&paths.data_dir, &paths.config_dir, &stamp) {
        Ok(Some(name)) => tracing::info!("restored the backup {name}"),
        Ok(None) => {}
        Err(e) => tracing::error!("the staged restore failed: {e:#}"),
    }
    crate::rest::remove_leftovers(&paths.rest_dir(), crate::rest::running_pabricas);
    let config = ConfigStore::open(paths.config_file()).context("reading the config")?;
    config.keep_copies_in(paths.data_dir.join("backups").join("config"));
    // A broken watcher only costs live reload.
    if let Err(e) = config.watch_file() {
        tracing::warn!("config reload is off: {e}");
    }
    let themes = ThemeStore::open(paths.themes_dir()).context("opening the themes folder")?;
    if let Err(e) = themes.watch_dir() {
        tracing::warn!("theme reload is off: {e}");
    }
    let db = paths.data_dir.join("pabrica.db");
    let (store, recovered) = match Store::open(&db) {
        Ok(s) => (s, None),
        Err(e) => {
            tracing::error!("the database will not open: {e:#}");
            let Some(offer) =
                crate::backup::recover_unopenable(&paths.data_dir, &stamp, &e.to_string())?
            else {
                return Err(anyhow::Error::new(e).context("opening the database"));
            };
            let store = Store::open(&db).context("opening the restored database")?;
            (store, Some(offer))
        }
    };
    install_panic_hook(db);
    let restore_offer = recovered.or_else(|| check_at_start(&store, &config, paths));
    start_backups(
        &store,
        paths,
        restore_offer
            .as_ref()
            .is_some_and(|o| !o.config_only && !o.restored),
    )?;
    let secrets: Arc<dyn SecretStore> = Arc::new(system_secret_store());
    let cfg = config.current();
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);

    let (usage_tx, usage_rx) = flume::unbounded();
    let (limits_tx, limits_rx) = flume::unbounded();
    let driver: Arc<dyn AgentDriver> = match ClaudeDriver::locate(cfg.agents.claude_path.clone()) {
        Ok(d) => Arc::new(
            d.with_usage_sink(usage_tx)
                .with_limit_sink(limits_tx)
                .with_baselines(Arc::new(crate::usage::StoreBaselines(store.clone()))),
        ),
        // Without `claude` the board still works; agent tasks fail with a clear reason.
        Err(e) => {
            tracing::warn!("claude not found: {e}");
            Arc::new(MissingDriver(e.to_string()))
        }
    };
    // The demo profile must never change the real app's login entry.
    let autostart: Arc<dyn Autostart> = match OsAutostart::for_current_exe() {
        _ if demo => Arc::new(MemoryAutostart::default()),
        Ok(a) => Arc::new(a),
        Err(e) => {
            tracing::warn!("launch at login is unavailable: {e}");
            Arc::new(MemoryAutostart::default())
        }
    };
    // The demo profile starts on scripted agents and a clock the demo window can move (U6).
    let kit = demo.then(|| {
        Arc::new(crate::sim::DemoKit {
            agents: crate::sim::SimAgents::new(driver.clone()),
            clock: Arc::new(OffsetClock::new(clock.clone())),
        })
    });
    let (driver, clock): (Arc<dyn AgentDriver>, Arc<dyn Clock>) = match &kit {
        Some(k) => (k.agents.clone(), k.clock.clone()),
        None => (driver, clock),
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("pabrica-engine")
        .build()
        .context("starting the engine runtime")?;
    let live_config = config.clone();
    let config: Arc<dyn pabrica_config::ConfigApi> = Arc::new(config);
    let accounts: Arc<dyn ProviderFactory> = Arc::new(StoreProviders(store.clone()));
    let mut deps = EngineDeps {
        store: Arc::new(SqliteEngineStore::new(store, clock.clone())),
        config: config.clone(),
        providers: Vec::new(),
        accounts: Some(accounts),
        driver,
        workspaces: Arc::new(GitWorkspaces::new(&paths.data_dir).with_config(config.clone())),
        clock,
        notifier: Arc::new(DesktopNotifier),
        autostart,
        secrets: Some(secrets),
        themes: Some(Arc::new(themes)),
        ptys: Arc::new(OsPtys),
        connector: Arc::new(HttpConnector),
        containers: Arc::new(crate::DevContainers),
        // The demo profile never reads the real kubeconfig or AWS profile.
        devops: if demo {
            Arc::new(pabrica_integrations::devops::Devops::demo())
        } else {
            Default::default()
        },
        usage: Some(usage_rx),
        limits: Some(limits_rx),
        options: EngineOptions {
            tick: Duration::from_secs(5),
            poll_every: Some(Duration::from_secs(60)),
            data_dir: paths.data_dir.clone(),
            config_dir: paths.config_dir.clone(),
            agent_env: vec![("PABRICA_SOCKET".into(), paths.socket.clone())],
            restore_offer,
        },
        demo: kit.clone(),
    };
    let handle = runtime.block_on(async {
        if demo {
            crate::demo::go_offline(&mut deps, paths).await;
        }
        Engine::start(deps)
    });
    if let Some(k) = &kit {
        k.agents.attach(handle.clone());
    }
    Ok(App {
        handle,
        config: live_config,
        _runtime: runtime,
        _lock: lock,
    })
}

/// Writes a panic to `crash.log` and the action log before the default hook prints it and the app exits.
fn install_panic_hook(db: std::path::PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()));
        let thread = std::thread::current().name().map(str::to_owned);
        let now = chrono::Utc::now();
        // The file first: the app is launched without a console, so stderr is lost.
        if let Some(dir) = db.parent() {
            let _ = append_crash(
                dir,
                &crash_entry(now, thread.as_deref(), location.as_deref(), &message),
            );
        }
        let a = crate::actions::system(
            pabrica_core::ActionKind::Lifecycle,
            "app.panic",
            thread,
            serde_json::json!({
                "message": message,
                "location": location,
                "version": env!("CARGO_PKG_VERSION"),
            }),
            now,
        );
        let _ = Store::append_action_to(&db, &a);
        previous(info);
    }));
}

/// One panic as text for `crash.log`, with a backtrace.
pub(crate) fn crash_entry(
    at: chrono::DateTime<chrono::Utc>,
    thread: Option<&str>,
    location: Option<&str>,
    message: &str,
) -> String {
    format!(
        "=== panic at {} (pabrica {}) ===\nthread: {}\nlocation: {}\nmessage: {}\nbacktrace:\n{}\n\n",
        at.to_rfc3339(),
        env!("CARGO_PKG_VERSION"),
        thread.unwrap_or("<unnamed>"),
        location.unwrap_or("<unknown>"),
        message,
        std::backtrace::Backtrace::force_capture(),
    )
}

/// Appends `entry` to `<dir>/crash.log`.
pub(crate) fn append_crash(dir: &std::path::Path, entry: &str) -> std::io::Result<()> {
    use std::io::Write;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("crash.log"))?
        .write_all(entry.as_bytes())
}

/// One engine per data folder: two on one database would fight over it. The OS frees the lock on exit.
pub(crate) fn lock_data_dir(dir: &std::path::Path) -> anyhow::Result<std::fs::File> {
    let file = std::fs::File::create(dir.join("pabrica.lock")).context("creating the lock file")?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => {
            anyhow::bail!("pabrica is already running on {}", dir.display())
        }
        Err(std::fs::TryLockError::Error(e)) => Err(e).context("locking the data folder"),
    }
}

/// Stands in when `claude` is not installed, so every start fails with the reason.
struct MissingDriver(String);

#[async_trait::async_trait]
impl AgentDriver for MissingDriver {
    async fn start(
        &self,
        _spec: pabrica_agents::SessionSpec,
    ) -> Result<pabrica_agents::SessionHandle, pabrica_agents::AgentError> {
        Err(pabrica_agents::AgentError::NotFound(self.0.clone()))
    }
}

#[cfg(test)]
mod lock_tests {
    #[test]
    fn a_second_engine_on_the_same_data_folder_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let first = super::lock_data_dir(dir.path()).unwrap();
        let second = super::lock_data_dir(dir.path()).unwrap_err();
        assert!(second.to_string().contains("already running"), "{second}");
        drop(first);
        assert!(super::lock_data_dir(dir.path()).is_ok());
    }
}

#[cfg(test)]
mod crash_tests {
    #[test]
    fn a_panic_is_appended_to_crash_log_with_its_place_and_a_backtrace() {
        let dir = tempfile::tempdir().unwrap();
        let at = chrono::Utc::now();
        for msg in ["first", "second"] {
            let e = super::crash_entry(at, Some("main"), Some("src/x.rs:9"), msg);
            super::append_crash(dir.path(), &e).unwrap();
        }
        let log = std::fs::read_to_string(dir.path().join("crash.log")).unwrap();
        assert_eq!(log.matches("=== panic at").count(), 2, "{log}");
        assert!(log.contains("message: first") && log.contains("message: second"));
        assert!(log.contains("location: src/x.rs:9") && log.contains("thread: main"));
        assert!(log.contains("backtrace:"));
    }
}

/// Today's backup now, then a check every hour, so an app left running still backs up daily.
/// Checks the database and config; a damaged one gets an offer to put the newest good backup back.
fn check_at_start(
    store: &Store,
    config: &ConfigStore,
    paths: &Paths,
) -> Option<pabrica_core::RestoreOffer> {
    let db = store.integrity_problems().unwrap_or_else(|e| {
        tracing::warn!("integrity check did not run: {e}");
        Vec::new()
    });
    if !db.is_empty() {
        tracing::error!("the database fails its integrity check: {}", db.join("; "));
    }
    let config_problem = config.is_broken().then(|| {
        let p = config.problems();
        p.first().map_or_else(String::new, |p| p.message.clone())
    });
    crate::backup::restore_offer(&paths.data_dir, &db, config_problem.as_deref())
}

fn start_backups(store: &Store, paths: &Paths, damaged: bool) -> anyhow::Result<()> {
    let (store, data, config) = (
        store.clone(),
        paths.data_dir.clone(),
        paths.config_dir.clone(),
    );
    std::thread::Builder::new()
        .name("pabrica-backup".into())
        .spawn(move || {
            // A damaged database must not push the good copies out of the rotation.
            if damaged {
                tracing::error!(
                    "no backups this run; good copies are in {}",
                    data.join("backups").display()
                );
                return;
            }
            loop {
                let today = chrono::Local::now().date_naive();
                match crate::backup::daily(&store, &data, &config, today) {
                    Ok(Some(dir)) => tracing::info!("backed up to {}", dir.display()),
                    Ok(None) => {}
                    Err(e) => tracing::warn!("backup failed: {e:#}"),
                }
                std::thread::sleep(Duration::from_secs(60 * 60));
            }
        })
        .context("starting the backup thread")?;
    Ok(())
}
