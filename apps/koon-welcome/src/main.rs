//! Kōon Welcome — the first window after installing Kōon OS: a system
//! overview and quick setup (Kōon DSP, gaming tools, graphics check).
//!
//! * `koon-welcome` opens the window, or brings an open one forward.
//! * `koon-welcome --autostart` does so at login, if "Show on startup" is on.
//! * `koon-welcome --status` prints the overview to the terminal.

mod app;
mod checks;
mod instance;
mod startup;
mod system;

use std::process::ExitCode;

use koon_i18n::Lang;
use koon_m3::appearance::Shared;
use tracing_subscriber::EnvFilter;

slint::include_modules!();
koon_m3::ui_bindings!();

/// Desktop file and Wayland app ID.
pub const APP_ID: &str = "org.koon.Welcome";

const USAGE: &str = "Usage: koon-welcome [--autostart | --status | --help | --version]";

#[derive(Debug, PartialEq, Eq)]
enum Mode {
    Window { autostart: bool },
    Status,
    Help,
    Version,
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Mode, String> {
    let args: Vec<String> = args.into_iter().collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [] => Ok(Mode::Window { autostart: false }),
        ["--autostart"] => Ok(Mode::Window { autostart: true }),
        ["--status"] => Ok(Mode::Status),
        ["-h" | "--help"] => Ok(Mode::Help),
        ["-V" | "--version"] => Ok(Mode::Version),
        _ => Err(format!("unexpected arguments: {}", args.join(" "))),
    }
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,winit=warn,zbus=warn")),
        )
        .with_writer(std::io::stderr)
        .init();

    let mode = match parse_args(std::env::args().skip(1)) {
        Ok(mode) => mode,
        Err(err) => {
            eprintln!("koon-welcome: {err}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let result = match mode {
        Mode::Help => {
            println!("{USAGE}");
            Ok(())
        }
        Mode::Version => {
            println!("koon-welcome {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Mode::Status => block_on(status()),
        Mode::Window { autostart } => {
            if autostart && !startup::Paths::user().show_on_startup() {
                return ExitCode::SUCCESS;
            }
            match block_on(instance::activate_running()) {
                Ok(true) => Ok(()),
                _ => run_window(),
            }
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("koon-welcome: {err}");
            ExitCode::FAILURE
        }
    }
}

fn block_on<T>(future: impl Future<Output = T>) -> Result<T, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start the tokio runtime: {e}"))
        .map(|rt| rt.block_on(future))
}

fn run_window() -> Result<(), String> {
    let (app, boot) = app::App::new(Shared::load(), startup::Paths::user());
    koon_m3::run(APP_ID, app, boot, app::window)
}

async fn status() {
    let lang = Lang::detect();
    let facts = system::facts().await;
    let unknown = lang.t("welcome.unknown").to_owned();
    let gpus = Some(facts.gpus.join(" + ")).filter(|g| !g.is_empty());
    for (key, value) in [
        ("welcome.os", &facts.os),
        ("welcome.kernel", &facts.kernel),
        ("welcome.cpu", &facts.cpu),
        ("welcome.gpu", &gpus),
        ("welcome.memory", &facts.memory),
    ] {
        println!("{}: {}", lang.t(key), value.as_deref().unwrap_or(&unknown));
    }
    println!("{}: {}", lang.t("welcome.gpu_title"), lang.t(facts.gpu.text_key()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Mode, String> {
        parse_args(args.iter().map(|a| (*a).to_owned()))
    }

    #[test]
    fn modes() {
        assert_eq!(parse(&[]), Ok(Mode::Window { autostart: false }));
        assert_eq!(parse(&["--autostart"]), Ok(Mode::Window { autostart: true }));
        assert_eq!(parse(&["--status"]), Ok(Mode::Status));
        assert_eq!(parse(&["--version"]), Ok(Mode::Version));
        assert!(parse(&["--status", "--autostart"]).is_err());
        assert!(parse(&["--nope"]).is_err());
    }
}
