//! Kōon Clip — Wayland clipboard history with a Super+V popup and a Quick
//! Notes scratchpad.
//!
//! * `koon-clip --daemon` records history and owns `org.koon.Clip`.
//! * `koon-clip --toggle` opens/closes the popup (single instance).
//! * `koon-clip` opens the popup (focusing an existing one).

mod app;
mod cli;
mod daemon;
mod recorder;
mod sensitive;
mod store;
mod watcher;

use std::process::ExitCode;

use app::App;
use cli::Mode;
use koon_ipc::{CLIP_POPUP_BUS_NAME, ClipRequest, ServiceError};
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

    let mode = match cli::parse_args(std::env::args().skip(1)) {
        Ok(mode) => mode,
        Err(err) => {
            eprintln!("koon-clip: {err}\n\n{}", cli::USAGE);
            return ExitCode::from(EXIT_USAGE);
        }
    };

    match mode {
        Mode::Help => {
            println!("{}", cli::USAGE);
            ExitCode::SUCCESS
        }
        Mode::Version => {
            println!("koon-clip {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Mode::Gui => {
            // Single instance: focus an open popup instead of opening another.
            if block_on(focus_existing_popup()) {
                return ExitCode::SUCCESS;
            }
            run_gui()
        }
        headless => ExitCode::from(block_on(run_headless(headless))),
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("cannot start the tokio runtime")
        .block_on(future)
}

async fn focus_existing_popup() -> bool {
    koon_ipc::name_has_owner(CLIP_POPUP_BUS_NAME).await
        && koon_ipc::request_clip_at(CLIP_POPUP_BUS_NAME, ClipRequest::Show).await.is_ok()
}

fn run_gui() -> ExitCode {
    let result = iced::application(App::new, App::update, App::view)
        .title("Kōon Clipboard")
        .theme(App::theme)
        .style(|_, theme| koon_ui::app_style(theme))
        .subscription(App::subscription)
        .window(iced::window::Settings {
            size: iced::Size::new(480.0, 620.0),
            min_size: Some(iced::Size::new(380.0, 420.0)),
            decorations: false,
            level: iced::window::Level::AlwaysOnTop,
            exit_on_close_request: false,
            platform_specific: iced::window::settings::PlatformSpecific {
                application_id: "org.koon.Clip".into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .antialiasing(true)
        .run();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("koon-clip: {err}");
            ExitCode::from(EXIT_FAILURE)
        }
    }
}

fn fail(msg: impl std::fmt::Display) -> u8 {
    eprintln!("koon-clip: {msg}");
    EXIT_FAILURE
}

async fn run_headless(mode: Mode) -> u8 {
    match mode {
        Mode::Daemon => daemon::run().await as u8,
        Mode::Toggle | Mode::Show => {
            let request = if mode == Mode::Toggle { ClipRequest::Toggle } else { ClipRequest::Show };
            match koon_ipc::request_clip(request).await {
                Ok(()) => 0,
                Err(ServiceError::Failed(msg)) => fail(msg),
                // No daemon: close an open popup or start one.
                Err(ServiceError::Unavailable) => {
                    if request == ClipRequest::Toggle && koon_ipc::name_has_owner(CLIP_POPUP_BUS_NAME).await {
                        let _ = koon_ipc::request_clip_at(CLIP_POPUP_BUS_NAME, ClipRequest::Hide).await;
                        0
                    } else {
                        match daemon::spawn_popup() {
                            Ok(()) => 0,
                            Err(err) => fail(err),
                        }
                    }
                }
            }
        }
        Mode::Hide => match koon_ipc::request_clip(ClipRequest::Hide).await {
            Ok(()) => 0,
            Err(ServiceError::Unavailable) => {
                let _ = koon_ipc::request_clip_at(CLIP_POPUP_BUS_NAME, ClipRequest::Hide).await;
                0
            }
            Err(ServiceError::Failed(msg)) => fail(msg),
        },
        Mode::Clear { keep_pinned } => match store::Store::open_default().clear(keep_pinned) {
            Ok(n) => {
                println!("Removed {n} entries");
                0
            }
            Err(err) => fail(err),
        },
        Mode::Gui | Mode::Help | Mode::Version => unreachable!("handled before starting the runtime"),
    }
}
