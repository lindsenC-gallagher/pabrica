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

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    // Before anything reads a path or the keystore: every later lookup follows the profile.
    if cli.demo {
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
            // One app per profile: a second launch brings the first one forward.
            if !cli.fake && pabrica_api::focus_running_app(&socket) {
                return Ok(());
            }
            if cli.fake {
                pabrica_ui::run(pabrica_core::fixtures::FakeEngine::start());
                return Ok(());
            }
            // Keep `app` alive until the UI exits: dropping it stops the engine.
            let app = pabrica_orchestrator::start_app(&paths)?;
            let engine = app.handle.clone();
            pabrica_api::spawn_server(engine.clone(), &socket)?;
            pabrica_ui::run(engine);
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
