//! Kōon Hub — system updates and maintenance, setup recipes, game launchers,
//! gaming stack and error alerts.
//!
//! * `koon-hub [--tab updates|apps|tools]` opens the hub window.
//! * `koon-hub --install-pick ID` installs one of Kōon's own apps (Kōon DSP,
//!   Neiro, Nocturne) without a window.
//! * `koon-hub --system-upgrade bootc|rpm-ostree` is the privileged half of the
//!   OS update: it runs the updater, reports progress as JSON lines and obeys
//!   `pause`, `resume` and `cancel` on its standard input.
//! * `koon-hub --background` lives in the system tray, with no window, and
//!   notifies about OS and Flatpak updates.
//! * `koon-hub --alert …` shows the dialog for one failure.
//! * `koon-hub --watch-errors` watches critical services, disk space and
//!   health, the NVIDIA driver, temperatures and memory, and raises alerts.
//! * `koon-hub --webhid-access VVVV:PPPP` asks to give the session access to a
//!   WebHID device; `--webhid-apply` is its privileged half.

mod alert;
mod app;
mod archive;
mod backend;
mod background;
mod bootc;
mod certs;
mod cli;
mod github;
mod graphics;
mod health;
mod launchers;
mod media;
mod parsers;
mod recipes;
mod transfer;
mod watch;
mod webhid;

use std::process::ExitCode;

use cli::Mode;
use koon_m3::appearance::Shared;
use tracing_subscriber::EnvFilter;

slint::include_modules!();
koon_m3::ui_bindings!();

/// Desktop file and Wayland app ID.
pub const APP_ID: &str = "org.koon.Hub";

const EXIT_FAILURE: u8 = 1;
const EXIT_USAGE: u8 = 2;

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,winit=warn,zbus=warn")),
        )
        .with_writer(std::io::stderr)
        .init();

    let args = match cli::parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(err) => {
            eprintln!("koon-hub: {err}\n\n{}", cli::USAGE);
            return ExitCode::from(EXIT_USAGE);
        }
    };

    match args.mode {
        Mode::Help => {
            println!("{}", cli::USAGE);
            ExitCode::SUCCESS
        }
        Mode::Version => {
            println!("koon-hub {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Mode::Gui(tab) => report(run_gui(tab)),
        Mode::InstallPick(id) => match block_on(async move { github::install_pick(&id).await }) {
            Ok(Ok(done)) => {
                println!("{done}");
                ExitCode::SUCCESS
            }
            Ok(Err(err)) | Err(err) => report(Err::<(), _>(err)),
        },
        Mode::SystemUpgrade(engine) => report(block_on(transfer::serve(engine)).and_then(|r| r)),
        Mode::Alert(source) => match alert::load(source) {
            Ok(payload) => report(run_alert(payload, args.dry_run)),
            Err(err) => {
                eprintln!("koon-hub: {err}");
                ExitCode::from(EXIT_USAGE)
            }
        },
        Mode::WebhidAccess(id) => report(run_webhid_access(id)),
        Mode::WebhidApply(id) => report(webhid::apply(id)),
        Mode::Watch => report(block_on(watch::run_watcher(args.dry_run)).and_then(|r| r)),
        Mode::Background => report(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .map_err(|e| format!("cannot start the tokio runtime: {e}"))
                .and_then(|rt| rt.block_on(background::run())),
        ),
    }
}

fn report<E: std::fmt::Display>(result: Result<(), E>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("koon-hub: {err}");
            ExitCode::from(EXIT_FAILURE)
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

fn run_gui(tab: cli::Tab) -> Result<(), String> {
    let (app, boot) = app::App::new(Shared::load(), tab);
    koon_m3::run(APP_ID, app, boot, app::window)
}

fn run_webhid_access(id: koon_sys::hidraw::DeviceId) -> Result<(), String> {
    let (app, boot) = webhid::App::new(id, Shared::load());
    koon_m3::run(APP_ID, app, boot, webhid::window)
}

fn run_alert(payload: alert::Payload, dry_run: bool) -> Result<(), String> {
    let (app, boot) = alert::app::App::new(payload, Shared::load(), dry_run);
    koon_m3::run(APP_ID, app, boot, alert::app::window)
}
