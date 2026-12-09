//! Kōon Hub — system updates and maintenance, setup recipes, game launchers,
//! gaming stack and error alerts.
//!
//! * `koon-hub` opens the hub window.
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
mod health;
mod launchers;
mod parsers;
mod recipes;
#[cfg(test)]
mod test_support;
mod watch;
mod webhid;
mod widevine;

use std::process::ExitCode;

use app::App;
use cli::Mode;
use koon_i18n::Lang;
use tracing_subscriber::EnvFilter;

const EXIT_FAILURE: u8 = 1;
const EXIT_USAGE: u8 = 2;

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                EnvFilter::new("info,wgpu=error,wgpu_hal=error,wgpu_core=warn,naga=warn,iced_wgpu=warn,iced_winit=warn,cosmic_text=warn")
            }),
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
        Mode::Gui => report(run_gui()),
        Mode::Alert(source) => match alert::load(source) {
            Ok(payload) => report(run_alert(payload, args.dry_run)),
            Err(err) => {
                eprintln!("koon-hub: {err}");
                ExitCode::from(EXIT_USAGE)
            }
        },
        Mode::WebhidAccess(id) => report(run_webhid_access(id)),
        Mode::WebhidApply(id) => report(webhid::apply(id)),
        Mode::Watch => report(
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| format!("cannot start the tokio runtime: {e}"))
                .and_then(|rt| rt.block_on(watch::run_watcher(args.dry_run))),
        ),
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

fn window_settings(size: iced::Size, min_size: iced::Size) -> iced::window::Settings {
    iced::window::Settings {
        size,
        min_size: Some(min_size),
        platform_specific: iced::window::settings::PlatformSpecific {
            application_id: "org.koon.Hub".into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn run_gui() -> iced::Result {
    iced::application(App::new, App::update, App::view)
        .title("Kōon Hub")
        .theme(App::theme)
        .style(|_, theme| koon_ui::app_style(theme))
        .subscription(App::subscription)
        .window(iced::window::Settings {
            // `App` decides: hand over to the tray service, or exit.
            exit_on_close_request: false,
            ..window_settings(iced::Size::new(960.0, 900.0), iced::Size::new(720.0, 560.0))
        })
        .antialiasing(true)
        .run()
}

fn run_webhid_access(id: koon_sys::hidraw::DeviceId) -> iced::Result {
    use webhid::App as Access;

    let lang = Lang::detect();
    iced::application(move || Access::new(id, lang), Access::update, Access::view)
        .title(Access::window_title)
        .theme(Access::theme)
        .style(|_, theme| koon_ui::app_style(theme))
        .subscription(Access::subscription)
        .window(window_settings(iced::Size::new(560.0, 420.0), iced::Size::new(460.0, 360.0)))
        .antialiasing(true)
        .run()
}

fn run_alert(payload: alert::Payload, dry_run: bool) -> iced::Result {
    use alert::app::App as Alert;

    let lang = Lang::detect();
    let settings = iced::window::Settings {
        // Wayland compositors may ignore this; the notification covers that.
        level: iced::window::Level::AlwaysOnTop,
        ..window_settings(iced::Size::new(640.0, 600.0), iced::Size::new(520.0, 420.0))
    };
    iced::application(move || Alert::new(payload.clone(), lang, dry_run), Alert::update, Alert::view)
        .title(Alert::window_title)
        .theme(Alert::theme)
        .style(|_, theme| koon_ui::app_style(theme))
        .subscription(Alert::subscription)
        .window(settings)
        .antialiasing(true)
        .run()
}
