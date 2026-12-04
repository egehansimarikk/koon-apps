//! Kōon Browser: Chromium, through CEF, with Kōon OS's look, WebHID and
//! on-demand Widevine.
//!
//! One binary runs every Chromium process. Subprocesses carry `--type=...` and
//! go straight to CEF; only the browser process reads the arguments below,
//! picks the user's directories and opens windows.

mod app;
mod cli;
mod client;
mod flags;
mod locale;
mod options;
mod pages;
mod paths;
mod tabs;
mod theme;
mod updates;
mod webhid;
mod widevine;

use std::process::ExitCode;
use std::sync::Arc;

use cef::*;
use tracing_subscriber::EnvFilter;

use app::{Config, KoonApp};
use cli::Mode;
use options::Options;
use paths::Paths;

/// Kōon Sky over the Kōon base, painted before a page draws.
const BACKGROUND: u32 = 0xff0b_0e17;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let is_subprocess = args.iter().any(|a| a.starts_with("--type="));

    let launch = if is_subprocess {
        None
    } else {
        match cli::parse(args) {
            Mode::Help => {
                println!("{}", cli::USAGE);
                return ExitCode::SUCCESS;
            }
            Mode::Version => {
                println!("koon-browser {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            Mode::Browse(launch) => Some(launch),
        }
    };

    // Before any other CEF call, in every process.
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    let main_args = args::Args::new();

    // Subprocesses run here and exit; the browser process gets -1 back. Nothing
    // may start threads before this.
    let mut sub_app = KoonApp::new(None);
    let code = execute_process(Some(main_args.as_main_args()), Some(&mut sub_app), std::ptr::null_mut());
    let Some(launch) = launch else {
        return ExitCode::from(u8::try_from(code).unwrap_or(1));
    };

    // May replace this process, so before any thread or log.
    locale::apply();

    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with_writer(std::io::stderr)
        .init();

    let paths = Paths::from_env();
    for dir in [&paths.profile, &paths.cache] {
        if let Err(err) = std::fs::create_dir_all(dir) {
            eprintln!("koon-browser: cannot create {}: {err}", dir.display());
            return ExitCode::from(1);
        }
    }
    let user_switches = match std::fs::read_to_string(&paths.flags_file) {
        Ok(text) => {
            let (switches, ignored) = flags::parse_flags_file(&text);
            for token in ignored {
                tracing::warn!("{}: '{token}' is not a --switch; ignored", paths.flags_file.display());
            }
            switches
        }
        Err(_) => Vec::new(),
    };
    widevine::prepare(&paths.profile.join("WidevineCdm"));
    let ozone = std::env::var("KOON_BROWSER_OZONE").ok();
    let options = Options::load(&paths.options_file);
    let switches = flags::browser_switches(&paths, options, ozone.as_deref(), user_switches);
    let pages = match pages::Context::new(paths.clone()) {
        Ok(context) => Arc::new(context),
        Err(err) => {
            eprintln!("koon-browser: cannot read /dev/urandom: {err}");
            return ExitCode::from(1);
        }
    };

    let profile = CefString::from(paths.profile.to_string_lossy().as_ref());
    let settings = Settings {
        root_cache_path: profile.clone(),
        cache_path: profile,
        chrome_policy_id: paths
            .policy_dir()
            .map(|dir| CefString::from(dir.to_string_lossy().as_ref()))
            .unwrap_or_default(),
        log_file: CefString::from(paths.cache.join("chromium.log").to_string_lossy().as_ref()),
        log_severity: LogSeverity::WARNING,
        background_color: BACKGROUND,
        accept_language_list: CefString::from(locale::current().accept_languages()),
        ..Default::default()
    };

    let mut app = KoonApp::new(Some(Arc::new(Config { launch, switches, pages })));
    if initialize(Some(main_args.as_main_args()), Some(&settings), Some(&mut app), std::ptr::null_mut()) != 1
    {
        // Most often another koon-browser owns the profile and got our
        // arguments through OnAlreadyRunningAppRelaunch.
        tracing::info!("handed over to the running browser");
        return ExitCode::SUCCESS;
    }
    run_message_loop();
    shutdown();
    ExitCode::SUCCESS
}
