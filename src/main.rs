// Release builds open no console window; the CLI attaches to the terminal it was run from.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use clap::{Parser, Subcommand};
use pabrica_config::{Paths, Profile};

#[derive(Parser)]
#[command(name = "pabrica", version, about)]
struct Cli {
    /// Run on the in-memory demo engine instead of your real board.
    #[arg(long, global = true)]
    fake: bool,
    /// Run the real engine on a separate demo profile (`pabrica-demo` folders, socket and keystore).
    #[arg(long, global = true, conflicts_with = "fake")]
    demo: bool,
    /// With `--demo`: delete the demo profile first, then start fresh.
    #[arg(long, requires = "demo")]
    reset: bool,
    /// Set by the login entry; with `app.start_minimised` the window starts minimised.
    #[arg(long, hide = true)]
    at_login: bool,
    /// Set by Restart now: wait for the old window to exit before starting.
    #[arg(long, hide = true)]
    restarted: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Open the desktop app (the default).
    Gui,
    /// Call the running app's control API, e.g. `pabrica api board.get '{"filter":{"blocked":true}}'`.
    Api {
        /// Method name, e.g. `row.create`. See `--list`.
        method: Option<String>,
        /// JSON params, or `-` to read them from stdin.
        params: Option<String>,
        /// Print every method with a one-line description.
        #[arg(long)]
        list: bool,
        /// Indent the JSON output.
        #[arg(long)]
        pretty: bool,
    },
}

#[cfg(feature = "demo")]
fn run_fake() -> anyhow::Result<()> {
    pabrica_ui::run(pabrica_core::fixtures::FakeEngine::start(), None);
    Ok(())
}

#[cfg(not(feature = "demo"))]
fn run_fake() -> anyhow::Result<()> {
    anyhow::bail!("this build has no --fake: build it with the demo feature")
}

fn main() -> anyhow::Result<()> {
    // kube-rs hides the console of a kubeconfig sign-in command (`aws eks get-token`) only when
    // asked; without it every token refresh flashes a window over the app.
    #[cfg(windows)]
    // SAFETY: the first line of main, before any other thread exists.
    unsafe {
        std::env::set_var("KUBE_RS_UNSTABLE_CREATE_NO_WINDOW", "1")
    };
    if std::env::args().len() > 1 {
        attach_console();
    }
    let cli = Cli::parse();
    pabrica_ui::set_commit(env!("PABRICA_GIT_SHA"));
    pabrica_ui::set_version(env!("PABRICA_VERSION"));
    // Before anything reads a path or the keystore: every later lookup follows the profile.
    // `--fake` too: it must not write to my own folders.
    if cli.demo || cli.fake {
        pabrica_config::set_profile(Profile::Demo);
    }
    let mut paths = Paths::from_system();
    // The normal profile keeps its long-standing socket rules; the demo one has its own name.
    let socket = if cli.demo {
        paths.socket.clone()
    } else {
        pabrica_api::default_socket()
    };
    // Agents get the socket the app really serves on, so their `pabrica api` calls reach it.
    paths.socket = socket.clone();
    match cli.command.unwrap_or(Command::Gui) {
        Command::Gui => {
            if cli.reset {
                pabrica_orchestrator::demo::reset(&paths)?;
                eprintln!(
                    "reset the demo profile: {} and {}",
                    paths.config_dir.display(),
                    paths.data_dir.display()
                );
            }
            if cli.restarted {
                // Up to 30 s for the old app to let go of its socket.
                for _ in 0..120 {
                    if pabrica_api::ApiClient::connect(&socket).is_err() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
            }
            // One app per profile: a second launch brings the first one forward.
            if !cli.fake && pabrica_api::focus_running_app(&socket) {
                return Ok(());
            }
            if cli.fake {
                return run_fake();
            }
            // Keep `app` alive until the UI exits: dropping it stops the engine.
            let app = pabrica_orchestrator::start_app(&paths)?;
            pabrica_ui::import_timesheet_rules(&paths);
            let engine = app.handle.clone();
            pabrica_api::spawn_server(engine.clone(), &socket)?;
            // Only agents in dev containers use it; without it they cannot report back.
            if let Err(e) = pabrica_api::spawn_container_server(engine.clone()) {
                eprintln!("pabrica: no API port for dev containers: {e}");
            }
            // The browser extension's endpoint, only when `extension.enabled` is on.
            if let Err(e) =
                pabrica_api::spawn_extension_server(engine.clone(), paths.data_dir.clone())
            {
                eprintln!("pabrica: no browser extension endpoint: {e}");
            }
            // Handed to the window alone: the engine and the API never see it.
            let transfer = pabrica_transfer::Transfer::new(
                &paths.config_dir,
                &paths.data_dir,
                app.config.clone(),
                pabrica_config::SystemEnv,
                // Not `system_secret_store`: a secret from an environment variable is not pabrica's.
                pabrica_transfer::Vault::new(
                    pabrica_config::OsKeyring::default(),
                    pabrica_transfer::SystemHello,
                ),
            );
            pabrica_ui::run(engine, Some(std::sync::Arc::new(transfer)));
            drop(app);
        }
        Command::Api {
            method,
            params,
            list,
            pretty,
        } => {
            let code = pabrica_api::run_cli_on(
                pabrica_api::ApiArgs {
                    method,
                    params,
                    list,
                    pretty,
                },
                &socket,
                &mut std::io::stdin().lock(),
                &mut std::io::stdout().lock(),
                &mut std::io::stderr().lock(),
            );
            std::process::exit(code);
        }
    }
    Ok(())
}

/// With the GUI subsystem there is no console: print to the terminal that ran us, unless output
/// is already going somewhere (a pipe or a file), which must be left alone.
#[cfg(windows)]
fn attach_console() {
    unsafe extern "system" {
        fn AttachConsole(pid: u32) -> i32;
        fn GetStdHandle(which: u32) -> isize;
    }
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    // SAFETY: plain Win32 calls with constant arguments.
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE) == 0 {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(not(windows))]
fn attach_console() {}

#[cfg(test)]
mod tests {
    use clap::CommandFactory as _;

    /// Export and import must stay in the window (docs/specs/config-and-secrets.md).
    #[test]
    fn the_cli_has_no_export_or_import() {
        let cli = super::Cli::command();
        let subs: Vec<_> = cli.get_subcommands().map(|c| c.get_name()).collect();
        assert_eq!(subs, ["gui", "api"]);
        let flags: Vec<_> = cli.get_arguments().map(|a| a.get_id().as_str()).collect();
        assert_eq!(flags, ["fake", "demo", "reset", "at_login", "restarted"]);
    }
}
