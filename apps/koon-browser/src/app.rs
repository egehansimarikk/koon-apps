//! The CEF application: command line, the `koon://` scheme and the browser
//! process callbacks.

use std::cell::RefCell;
use std::path::Path;
use std::sync::{Arc, Mutex};

use cef::wrapper::byte_read_handler::{ByteReadHandler, ByteStream};
use cef::wrapper::stream_resource_handler::StreamResourceHandler;
use cef::*;

use crate::cli::{self, Launch};
use crate::client::KoonClient;
use crate::flags::Switch;
use crate::webhid::KoonRenderProcess;
use crate::{pages, tabs, theme};

/// What the browser process was started with. Subprocesses have none.
#[derive(Debug)]
pub struct Config {
    pub launch: Launch,
    pub switches: Vec<Switch>,
    pub pages: Arc<pages::Context>,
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
                // Only koon:// pages may display or link to koon:// pages.
                SchemeOptions::DISPLAY_ISOLATED,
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

            let mut factory = KoonSchemeFactory::new(self.config.pages.clone());
            if register_scheme_handler_factory(Some(&CefString::from(pages::SCHEME)), None, Some(&mut factory)) != 1 {
                tracing::error!("could not register the koon:// scheme");
            }
            theme::load();
            theme::apply();
            theme::watch();
            crate::updates::start(self.config.pages.paths.clone());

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
    struct KoonSchemeFactory {
        context: Arc<pages::Context>,
    }

    impl SchemeHandlerFactory {
        // Called on CEF's IO thread.
        fn create(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _scheme_name: Option<&CefString>,
            request: Option<&mut Request>,
        ) -> Option<ResourceHandler> {
            let request = request?;
            let url = CefString::from(&request.url()).to_string();
            let method = CefString::from(&request.method()).to_string();
            let form = request.post_data().map(|data| post_bytes(&data)).unwrap_or_default();
            respond(pages::handle(&self.context, &method, &url, &form))
        }
    }
}

/// A posted body, up to what a settings form can need.
fn post_bytes(data: &PostData) -> Vec<u8> {
    const LIMIT: usize = 4096;
    let mut elements = vec![None; data.element_count()];
    data.elements(Some(&mut elements));
    let mut out = Vec::new();
    for element in elements.into_iter().flatten() {
        let length = element.bytes_count().min(LIMIT.saturating_sub(out.len()));
        if length > 0 {
            let start = out.len();
            out.resize(start + length, 0);
            let copied = element.bytes(length, out[start..].as_mut_ptr());
            out.truncate(start + copied.min(length));
        }
    }
    out
}

fn respond(page: pages::Page) -> Option<ResourceHandler> {
    let mut reader = ByteReadHandler::new(Arc::new(Mutex::new(ByteStream::new(page.body))));
    let stream = stream_reader_create_for_handler(Some(&mut reader))?;
    let mut headers = CefStringMultimap::new();
    headers.append("Content-Security-Policy", pages::CONTENT_POLICY);
    headers.append("X-Frame-Options", "DENY");
    headers.append("Cache-Control", "no-store");
    let status_text = if page.status == 200 { "OK" } else { "Not Found" };
    Some(StreamResourceHandler::new(
        page.status,
        status_text.into(),
        page.mime.into(),
        Some(headers),
        Some(stream),
    ))
}
