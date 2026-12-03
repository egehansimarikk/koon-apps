//! Kōon Capture — Wayland screenshots and an instant-replay clip buffer.
//!
//! Hotkey-friendly CLI modes (`--region`, `--fullscreen`, `--window`,
//! `--save-replay`, …) run on a bare tokio runtime without opening a window.

mod app;
mod cli;
mod daemon;
mod replay;
mod shot;

use std::process::ExitCode;
use std::time::Duration;

use app::App;
use cli::Mode;
use koon_ipc::{CaptureRequest, SaveReplayError};
use tracing_subscriber::EnvFilter;

const EXIT_FAILURE: u8 = 1;
const EXIT_USAGE: u8 = 2;
const EXIT_CANCELLED: u8 = 130;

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
            eprintln!("koon-capture: {err}\n\n{}", cli::USAGE);
            return ExitCode::from(EXIT_USAGE);
        }
    };

    match mode {
        Mode::Gui => run_gui(),
        Mode::Help => {
            println!("{}", cli::USAGE);
            ExitCode::SUCCESS
        }
        Mode::Version => {
            println!("koon-capture {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        headless => {
            let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(err) => {
                    eprintln!("koon-capture: cannot start runtime: {err}");
                    return ExitCode::from(EXIT_FAILURE);
                }
            };
            ExitCode::from(runtime.block_on(run_headless(headless)))
        }
    }
}

fn run_gui() -> ExitCode {
    let result = iced::application(App::new, App::update, App::view)
        .title("Kōon Capture")
        .theme(App::theme)
        .style(|_, theme| koon_ui::app_style(theme))
        .subscription(App::subscription)
        .window(iced::window::Settings {
            size: iced::Size::new(980.0, 640.0),
            min_size: Some(iced::Size::new(760.0, 480.0)),
            platform_specific: iced::window::settings::PlatformSpecific {
                application_id: "org.koon.Capture".into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .antialiasing(true)
        .run();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("koon-capture: {err}");
            ExitCode::from(EXIT_FAILURE)
        }
    }
}

fn fail(msg: impl std::fmt::Display) -> u8 {
    eprintln!("koon-capture: {msg}");
    EXIT_FAILURE
}

async fn run_headless(mode: Mode) -> u8 {
    match mode {
        Mode::Shot { kind, clipboard } => {
            let tools = shot::Tools::detect();
            match shot::take(kind, clipboard, tools, shot::Compositor::detect()).await {
                Ok(s) => {
                    println!("{}", s.path.display());
                    if let Some(err) = &s.clipboard_error {
                        eprintln!("koon-capture: not copied to clipboard: {err}");
                    }
                    let body = if s.copied {
                        format!("{} (copied)", s.path.display())
                    } else {
                        s.path.display().to_string()
                    };
                    shot::notify(tools, "Screenshot saved", &body).await;
                    0
                }
                Err(shot::ShotError::Cancelled) => EXIT_CANCELLED,
                Err(err) => {
                    shot::notify(tools, "Screenshot failed", &err.to_string()).await;
                    fail(err)
                }
            }
        }
        Mode::SaveReplay => match koon_ipc::request_save_replay().await {
            Ok(()) => {
                println!("Replay save requested");
                0
            }
            Err(SaveReplayError::Failed(msg)) => fail(msg),
            Err(SaveReplayError::Unavailable) => save_replay_by_signal().await,
        },
        Mode::ReplayStart(seconds) => match replay::ensure_started(seconds).await {
            Ok(status) => {
                println!("Replay buffer running ({} s, {})", status.seconds, status.backend);
                0
            }
            Err(err) => fail(err),
        },
        Mode::ReplayStop => match replay::status().await {
            None => {
                println!("Replay buffer is not running");
                0
            }
            Some(_) => match replay::control(CaptureRequest::StopReplay).await {
                Ok(()) => 0,
                Err(err) => fail(err),
            },
        },
        Mode::Daemon(seconds) => daemon::run(seconds).await as u8,
        Mode::Gui | Mode::Help | Mode::Version => unreachable!("handled before starting the runtime"),
    }
}

/// Fallback without D-Bus: signal a daemon or a bare gpu-screen-recorder.
async fn save_replay_by_signal() -> u8 {
    let t = Duration::from_secs(5);
    for (pattern, exact) in [("^[^ ]*koon-capture --daemon", false), ("gpu-screen-recorder", true)] {
        let args: &[&str] = if exact { &["-USR1", "-x", pattern] } else { &["-USR1", "-f", pattern] };
        if koon_sys::run("pkill", args, t).await.is_ok_and(|o| o.success()) {
            println!("Replay save requested (signal)");
            return 0;
        }
    }
    fail("the replay buffer is not running (start it with `koon-capture --replay-start`)")
}
