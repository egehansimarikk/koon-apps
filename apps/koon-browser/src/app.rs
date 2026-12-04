//! The CEF application: command line, the `koon://` scheme and the browser
//! process callbacks.

use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;

use cef::wrapper::stream_resource_handler::StreamResourceHandler;
use cef::*;

use crate::cli::{self, Launch};
use crate::client::KoonClient;
use crate::flags::Switch;
use crate::webhid::KoonRenderProcess;
use crate::{pages, tabs};

/// Kōon Sky, the accent until theme syncing lands.
const ACCENT: u32 = 0x38bdf8;

/// What the browser process was started with. Subprocesses have none.
#[derive(Debug)]
pub struct Config {
    pub launch: Launch,
    pub switches: Vec<Switch>,
}

wrap_app! {
    pub struct KoonApp {
        config: Option<Arc<Config>>,
    }

    impl App {
        fn on_before_command_line_processing(
            &self,
            process_type: Option<&CefString>,
            command_line: Option<&mut CommandLine>,
        ) {
            let is_browser = process_type.is_none_or(|t| t.to_string().is_empty());
            let (Some(config), Some(command_line), true) = (&self.config, command_line, is_browser) else {
                return;
            };
            for switch in &config.switches {
                let name = CefString::from(switch.name.as_str());
                match &switch.value {
                    Some(value) => command_line.append_switch_with_value(Some(&name), Some(&CefString::from(value.as_str()))),
                    None => command_line.append_switch(Some(&name)),
                }
            }
        }

        // Called in every process, so the renderers know the scheme too.
        fn on_register_custom_schemes(&self, registrar: Option<&mut SchemeRegistrar>) {
            let Some(registrar) = registrar else { return };
            let options = [
                SchemeOptions::STANDARD,
                SchemeOptions::SECURE,
                SchemeOptions::CORS_ENABLED,
                SchemeOptions::FETCH_ENABLED,
            ]
            .iter()
            .fold(0, |acc, option| acc | *option.as_ref() as i32);
            registrar.add_custom_scheme(Some(&CefString::from(pages::SCHEME)), options);
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            let config = self.config.clone()?;
            Some(KoonBrowserProcess::new(config, RefCell::new(None)))
        }

        fn render_process_handler(&self) -> Option<RenderProcessHandler> {
            Some(KoonRenderProcess::new())
        }
    }
}

wrap_browser_process_handler! {
    struct KoonBrowserProcess {
        config: Arc<Config>,
        client: RefCell<Option<Client>>,
    }

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            *self.client.borrow_mut() = Some(KoonClient::new());

            let mut factory = KoonSchemeFactory::new();
            if register_scheme_handler_factory(Some(&CefString::from(pages::SCHEME)), None, Some(&mut factory)) != 1 {
                tracing::error!("could not register the koon:// scheme");
            }
            if let Some(context) = request_context_get_global_context() {
                context.set_chrome_color_scheme(ColorVariant::DARK, 0xff00_0000 | ACCENT);
            }

            let cwd = std::env::current_dir().unwrap_or_else(|_| koon_sys::home_dir());
            let urls = resolve_targets(&self.config.launch.targets, &cwd);
            tabs::open(urls, self.config.launch.new_window, self.default_client());
        }

        // A second `koon-browser` start hands its arguments to this process.
        fn on_already_running_app_relaunch(
            &self,
            command_line: Option<&mut CommandLine>,
            current_directory: Option<&CefString>,
        ) -> i32 {
            let Some(command_line) = command_line else { return 0 };
            let mut arguments = CefStringList::default();
            command_line.arguments(Some(&mut arguments));
            let targets: Vec<String> = arguments.into_iter().map(|a| a.to_string()).collect();
            let new_window = command_line.has_switch(Some(&CefString::from("new-window"))) == 1;
            let cwd = current_directory
                .map(|d| std::path::PathBuf::from(d.to_string()))
                .filter(|d| d.is_absolute())
                .unwrap_or_else(koon_sys::home_dir);
            tabs::open(resolve_targets(&targets, &cwd), new_window, self.default_client());
            1
        }

        fn default_client(&self) -> Option<Client> {
            self.client.borrow().clone()
        }
    }
}

fn resolve_targets(targets: &[String], cwd: &Path) -> Vec<String> {
    targets
        .iter()
        .filter_map(|arg| {
            let url = cli::target_url(arg, cwd, Path::exists);
            if url.is_none() {
                tracing::warn!("ignoring '{arg}': not a URL or an existing file");
            }
            url
        })
        .collect()
}

wrap_scheme_handler_factory! {
    struct KoonSchemeFactory;

    impl SchemeHandlerFactory {
        fn create(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _scheme_name: Option<&CefString>,
            request: Option<&mut Request>,
        ) -> Option<ResourceHandler> {
            let url = request.map(|r| CefString::from(&r.url()).to_string()).unwrap_or_default();
            let page = pages::resolve(&url);
            // The body is static, so the reader may point into it.
            let stream = stream_reader_create_for_data(page.body.as_ptr().cast_mut(), page.body.len())?;
            let status_text = if page.status == 200 { "OK" } else { "Not Found" };
            Some(StreamResourceHandler::new(page.status, status_text.into(), page.mime.into(), None, Some(stream)))
        }
    }
}
