//! A small `pabrica api` client. The app binary is about 130 MB and takes roughly half a second
//! just to start, so agents and scripts run this instead; anything but `api` goes to the app.

use pabrica_api::FastCli;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match pabrica_api::fast_cli(&args) {
        FastCli::Api { demo, args } => {
            // The same socket `src/main.rs` picks.
            let socket = if demo {
                pabrica_config::set_profile(pabrica_config::Profile::Demo);
                pabrica_config::Paths::from_system().socket
            } else {
                pabrica_api::default_socket()
            };
            pabrica_api::run_cli_on(
                args,
                &socket,
                &mut std::io::stdin().lock(),
                &mut std::io::stdout().lock(),
                &mut std::io::stderr().lock(),
            )
        }
        FastCli::App => {
            let me = std::env::current_exe().unwrap_or_default();
            let app = pabrica_api::app_exe(&me);
            match std::process::Command::new(&app).args(&args).status() {
                Ok(s) => s.code().unwrap_or(1),
                Err(e) => {
                    eprintln!("pabrica: could not start {}: {e}", app.display());
                    1
                }
            }
        }
    };
    std::process::exit(code);
}
