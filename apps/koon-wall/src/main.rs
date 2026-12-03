//! Kōon Wall — wallpaper gallery and dynamic accent palette engine.
//!
//! Applying a wallpaper extracts its dominant and accent colours, saves them
//! to `~/.config/koon/theme.json` and broadcasts `org.koon.Wall.ThemeUpdated`
//! so `koon-shell` and every Kōon app re-theme live.

mod app;
mod cli;
mod config;
mod gallery;
mod palette;
mod setter;

use std::path::Path;
use std::process::ExitCode;

use app::App;
use cli::Mode;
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
            eprintln!("koon-wall: {err}\n\n{}", cli::USAGE);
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
            println!("koon-wall {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        headless => {
            let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(err) => {
                    eprintln!("koon-wall: cannot start runtime: {err}");
                    return ExitCode::from(EXIT_FAILURE);
                }
            };
            ExitCode::from(runtime.block_on(run_headless(headless)))
        }
    }
}

fn run_gui() -> ExitCode {
    let result = iced::application(App::new, App::update, App::view)
        .title("Kōon Wallpapers")
        .theme(App::theme)
        .style(|_, theme| koon_ui::app_style(theme))
        .subscription(App::subscription)
        .window(iced::window::Settings {
            size: iced::Size::new(1180.0, 760.0),
            min_size: Some(iced::Size::new(760.0, 520.0)),
            platform_specific: iced::window::settings::PlatformSpecific {
                application_id: "org.koon.Wall".into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .antialiasing(true)
        .run();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("koon-wall: {err}");
            ExitCode::from(EXIT_FAILURE)
        }
    }
}

fn fail(msg: impl std::fmt::Display) -> u8 {
    eprintln!("koon-wall: {msg}");
    EXIT_FAILURE
}

async fn set(path: &Path) -> u8 {
    match config::apply_wallpaper(path, setter::Backend::detect()).await {
        Ok(applied) => {
            if let Some(w) = &applied.warning {
                eprintln!("koon-wall: {w}");
            }
            println!("Accent {} applied from {}", applied.palette.accent_hex, path.display());
            config::broadcast(applied.palette).await;
            0
        }
        Err(err) => fail(err),
    }
}

async fn run_headless(mode: Mode) -> u8 {
    match mode {
        Mode::Set(path) => set(&path).await,
        Mode::Restore => match config::load() {
            Some(palette) if !palette.wallpaper.is_empty() && Path::new(&palette.wallpaper).is_file() => {
                let path = palette.wallpaper.clone();
                match setter::Backend::detect() {
                    Some(backend) => {
                        if let Err(err) = setter::apply(backend, Path::new(&path)).await {
                            eprintln!("koon-wall: {}: {err}", backend.name());
                        }
                    }
                    None => eprintln!("koon-wall: {}", setter::MISSING),
                }
                config::broadcast(palette).await;
                0
            }
            Some(palette) => {
                config::broadcast(palette).await;
                0
            }
            None => {
                println!("Nothing to restore (no ~/.config/koon/theme.json)");
                0
            }
        },
        Mode::Reset => {
            let palette = config::reset_palette(config::load().as_ref());
            match config::save(&palette).await {
                Ok(()) => {
                    println!("Accent reset to Kōon Sky Blue ({})", palette.accent_hex);
                    config::broadcast(palette).await;
                    0
                }
                Err(err) => fail(err),
            }
        }
        Mode::Palette(path) => match config::extract(path).await {
            Ok(palette) => {
                print!("{}", config::to_json(&palette));
                0
            }
            Err(err) => fail(err),
        },
        Mode::Gui | Mode::Help | Mode::Version => unreachable!("handled before starting the runtime"),
    }
}
