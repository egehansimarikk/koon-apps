//! Kōon Performance — system monitor, power profiles and GPU mode switcher.

mod app;
mod backend;
mod parsers;
mod telemetry;

use app::App;
use tracing_subscriber::EnvFilter;

fn main() -> iced::Result {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                EnvFilter::new("info,wgpu=error,wgpu_hal=error,wgpu_core=warn,naga=warn,iced_wgpu=warn,iced_winit=warn,cosmic_text=warn")
            }),
        )
        .init();

    iced::application(App::new, App::update, App::view)
        .title("Kōon Performance")
        .theme(App::theme)
        .style(|_, theme| koon_ui::app_style(theme))
        .subscription(App::subscription)
        .window(iced::window::Settings {
            size: iced::Size::new(1040.0, 820.0),
            min_size: Some(iced::Size::new(760.0, 560.0)),
            platform_specific: iced::window::settings::PlatformSpecific {
                application_id: "org.koon.Perf".into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .antialiasing(true)
        .run()
}
