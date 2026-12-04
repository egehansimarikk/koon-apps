//! Open windows and tabs. Everything here runs on CEF's UI thread.
//!
//! Each tab is a CEF browser. Tabs that Chromium creates itself (Ctrl+T, links
//! opened in a new tab, restored tabs) reach [`created`] through the default
//! client too.

use std::cell::RefCell;

use cef::*;

/// What a new tab or window shows; the shipped policy maps it to
/// `koon://newtab/` and keeps the address bar empty.
pub const NEW_TAB_URL: &str = "chrome://newtab/";

#[derive(Default)]
struct State {
    browsers: Vec<Browser>,
    /// URL for the tab that the running `IDC_NEW_TAB` command creates.
    next_tab_url: Option<String>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// Opens `urls` as tabs of the most recent window, or in a new window when
/// there is none or `new_window` is set. No URLs means one new tab.
pub fn open(urls: Vec<String>, new_window: bool, client: Option<Client>) {
    let mut urls = urls;
    if urls.is_empty() {
        urls.push(NEW_TAB_URL.to_owned());
    }
    let last = STATE.with(|s| s.borrow().browsers.last().cloned());
    let (window_browser, tab_urls) = match last {
        Some(browser) if !new_window => (Some(browser), urls),
        _ => {
            let first = urls.remove(0);
            (create_window(&first, client), urls)
        }
    };
    let Some(browser) = window_browser else {
        return;
    };
    for url in tab_urls {
        open_tab(&browser, url);
    }
}

fn create_window(url: &str, client: Option<Client>) -> Option<Browser> {
    let window_info = WindowInfo { runtime_style: RuntimeStyle::CHROME, ..Default::default() };
    let mut client = client;
    let browser = browser_host_create_browser_sync(
        Some(&window_info),
        client.as_mut(),
        Some(&CefString::from(url)),
        Some(&BrowserSettings::default()),
        None,
        None,
    );
    if browser.is_none() {
        tracing::error!("could not create a browser window for {url}");
    }
    browser
}

/// Opens `url` in a new tab next to `browser`. Chromium creates the tab
/// synchronously inside the command, and [`created`] loads the URL in it.
fn open_tab(browser: &Browser, url: String) {
    let Some(host) = browser.host() else { return };
    STATE.with(|s| s.borrow_mut().next_tab_url = Some(url));
    host.execute_chrome_command(sys::IDC_NEW_TAB, WindowOpenDisposition::NEW_FOREGROUND_TAB);
    if let Some(url) = STATE.with(|s| s.borrow_mut().next_tab_url.take()) {
        tracing::warn!("no tab was created for {url}; loading it in the current tab");
        if let Some(frame) = browser.main_frame() {
            frame.load_url(Some(&CefString::from(url.as_str())));
        }
    }
}

/// Calls `f` for every open tab.
pub fn for_each(f: impl Fn(&Browser)) {
    let browsers = STATE.with(|s| s.borrow().browsers.clone());
    browsers.iter().for_each(f);
}

/// `CefLifeSpanHandler::OnAfterCreated`.
pub fn created(browser: &Browser) {
    let url = STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.browsers.push(browser.clone());
        s.next_tab_url.take()
    });
    if let (Some(url), Some(frame)) = (url, browser.main_frame()) {
        frame.load_url(Some(&CefString::from(url.as_str())));
    }
}

/// `CefLifeSpanHandler::OnBeforeClose`. Quits when the last browser closed.
pub fn closed(browser: &Browser) {
    let id = browser.identifier();
    let empty = STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.browsers.retain(|b| b.identifier() != id);
        s.browsers.is_empty()
    });
    if empty {
        tracing::debug!("last browser closed; quitting");
        quit_message_loop();
    }
}
