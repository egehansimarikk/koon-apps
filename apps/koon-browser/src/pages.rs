//! The browser's own `koon://` pages: new tab, settings and about.
//!
//! They are rendered here in the user's language, without JavaScript.
//! Settings change through plain form posts that carry a random token only
//! these pages know; the scheme is also display-isolated, so web pages can
//! neither link to nor frame them.

use std::fmt::Write;
use std::path::PathBuf;

use koon_i18n::{Choice, Lang};
use koon_sys::hidraw::{self, DeviceId};

use crate::options::Options;
use crate::paths::Paths;
use crate::updates::{self, Update};
use crate::{locale, theme, webhid};

pub const SCHEME: &str = "koon";

/// Sent with every page. `frame-ancestors` only works as a header.
pub const CONTENT_POLICY: &str =
    "default-src 'none'; style-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";

const STYLE: &str = include_str!("../ui/koon.css");
/// Where settings forms post.
const SETTINGS: &str = "koon://settings/";
const SOURCE_URL: &str = "https://github.com/egehansimarikk/koon-apps";
/// The pinned CEF runtime that ships with the browser.
const CEF_ENV: &str = include_str!("../cef.env");

/// What page requests need.
#[derive(Debug, Clone)]
pub struct Context {
    pub paths: Paths,
    /// Proves a form post came from a `koon://` page of this run.
    pub token: String,
}

impl Context {
    pub fn new(paths: Paths) -> std::io::Result<Self> {
        let mut bytes = [0u8; 16];
        std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut bytes)?;
        let token = bytes.iter().fold(String::new(), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        });
        Ok(Self { paths, token })
    }

    fn widevine_root(&self) -> PathBuf {
        self.paths.profile.join("WidevineCdm")
    }
}

/// One response for a `koon://` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub status: i32,
    pub mime: &'static str,
    pub body: Vec<u8>,
}

fn html(status: i32, body: String) -> Page {
    Page { status, mime: "text/html", body: body.into_bytes() }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    NewTab,
    Settings,
    About,
    Style,
    NotFound,
}

/// `koon://<host>/<path>`; query and fragment are ignored.
fn route(url: &str) -> Route {
    let Some(rest) = url.strip_prefix("koon://") else {
        return Route::NotFound;
    };
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.to_ascii_lowercase();
    match (host.as_str(), path) {
        (_, "koon.css") => Route::Style,
        ("newtab", "" | "index.html") => Route::NewTab,
        ("settings", "") => Route::Settings,
        ("about", "") => Route::About,
        _ => Route::NotFound,
    }
}

/// Answers one request. `form` is the body of a `POST`.
pub fn handle(context: &Context, method: &str, url: &str, form: &[u8]) -> Page {
    let route = route(url);
    if route == Route::Style {
        let css = STYLE.replace(
            &format!("--accent: {};", theme::hex(theme::DEFAULT_ACCENT)),
            &format!("--accent: {};", theme::hex(theme::accent())),
        );
        return Page { status: 200, mime: "text/css", body: css.into_bytes() };
    }
    let post = method == "POST";
    let message = (route == Route::Settings && post).then(|| act(context, form)).flatten();
    // The new tab page has one button: the update card's.
    if route == Route::NewTab && post && parse_action(&context.token, form) == Some(Action::Maintenance) {
        updates::open_maintenance();
    }
    // After the action, so a new language applies to this response.
    let lang = locale::current();
    match route {
        Route::NewTab => html(200, new_tab(lang, updates::current().as_ref(), &context.token)),
        Route::Settings => html(200, settings(&SettingsView::gather(context, lang, message))),
        Route::About => html(200, about(lang, &context.paths)),
        Route::Style | Route::NotFound => html(404, not_found(lang)),
    }
}

// --- Actions ---

#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    Language(Choice),
    Gpu(bool),
    UpdateCheck(bool),
    Maintenance,
    Grant(DeviceId),
    OpenHub,
}

/// What an action reports back: `Ok` is a note, `Err` a failure.
type Message = Result<MessageKey, String>;
type MessageKey = &'static str;

/// Parses a settings form; `None` without the right token or a known action.
fn parse_action(token: &str, form: &[u8]) -> Option<Action> {
    let fields = parse_form(std::str::from_utf8(form).ok()?);
    let get = |name: &str| fields.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
    if token.is_empty() || get("token") != Some(token) {
        return None;
    }
    let value = get("value").unwrap_or_default();
    let on_off = match value {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    };
    match get("action")? {
        "language" if value == "auto" => Some(Action::Language(Choice::Auto)),
        "language" => Lang::from_code(value).map(|l| Action::Language(Choice::Lang(l))),
        "gpu" => on_off.map(Action::Gpu),
        "updates" => on_off.map(Action::UpdateCheck),
        "maintenance" => Some(Action::Maintenance),
        "grant" => DeviceId::parse(value).map(Action::Grant),
        "hub" => Some(Action::OpenHub),
        _ => None,
    }
}

fn act(context: &Context, form: &[u8]) -> Option<Message> {
    let result = match parse_action(&context.token, form)? {
        Action::Language(choice) => koon_i18n::set_choice(choice).map(|()| None),
        Action::Gpu(on) => change_options(context, |o| o.hardware_acceleration = on),
        Action::UpdateCheck(on) => {
            change_options(context, |o| o.update_check = on).inspect(|_| updates::wake())
        }
        Action::Maintenance => {
            updates::open_maintenance();
            Ok(None)
        }
        Action::Grant(id) => webhid::grant(id).map(|()| Some("browser.settings.grant_started")),
        Action::OpenHub => locale::spawn_in_session("koon-hub", &[]).map(|()| None),
    };
    match result {
        Ok(note) => note.map(Ok),
        Err(err) => Some(Err(err.to_string())),
    }
}

fn change_options(
    context: &Context,
    change: impl FnOnce(&mut Options),
) -> std::io::Result<Option<MessageKey>> {
    let mut options = Options::load(&context.paths.options_file);
    change(&mut options);
    options.save(&context.paths.options_file).map(|()| None)
}

/// `application/x-www-form-urlencoded` pairs.
fn parse_form(body: &str) -> Vec<(String, String)> {
    body.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(name), percent_decode(value))
        })
        .collect()
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |at: usize| bytes.get(at).and_then(|b| char::from(*b).to_digit(16));
        match (bytes[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                i += 3;
                continue;
            }
            (b'+', ..) => out.push(b' '),
            (byte, ..) => out.push(byte),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// --- Rendering ---

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn document(lang: Lang, title: &str, class: &str, body: &str) -> String {
    // The accent is part of the stylesheet's address: Chromium reuses a
    // stylesheet it already loaded, `no-store` or not.
    format!(
        "<!doctype html>\n<html lang=\"{}\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width\">\n<title>{}</title>\n\
         <link rel=\"stylesheet\" href=\"koon.css?accent={:06x}\">\n</head>\n<body class=\"{class}\">\n<main>\n{body}</main>\n</body>\n</html>\n",
        lang.code(),
        escape(title),
        theme::accent(),
    )
}

/// The new tab page's card for a waiting update.
fn update_card(lang: Lang, update: &Update, token: &str) -> String {
    let (title, text) = updates::describe(update, lang);
    let button = button("open", lang.t("browser.settings.open_hub"), false);
    section(
        &title,
        &format!("<p>{}</p>\n{}", escape(&text), form("koon://newtab/", token, "maintenance", &button)),
    )
}

fn new_tab(lang: Lang, update: Option<&Update>, token: &str) -> String {
    let t = |key| escape(lang.t(key));
    let card = update.map(|u| update_card(lang, u, token)).unwrap_or_default();
    let body = format!(
        "<h1>Kōon</h1>\n<p>{}</p>\n{card}<nav><a href=\"koon://settings/\">{}</a> · <a href=\"koon://about/\">{}</a></nav>\n",
        t("browser.newtab.hint"),
        t("browser.newtab.settings_link"),
        t("browser.newtab.about_link"),
    );
    document(lang, lang.t("browser.newtab.title"), "center", &body)
}

fn not_found(lang: Lang) -> String {
    let body = format!("<h1>Kōon</h1>\n<p>{}</p>\n", escape(lang.t("browser.not_found.text")));
    document(lang, lang.t("browser.not_found.title"), "center", &body)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Device {
    id: DeviceId,
    name: String,
    accessible: bool,
}

/// One entry per device; accessible when any of its nodes is.
fn group_devices(nodes: impl IntoIterator<Item = (DeviceId, String, bool)>) -> Vec<Device> {
    let mut devices: Vec<Device> = Vec::new();
    for (id, name, accessible) in nodes {
        match devices.iter_mut().find(|d| d.id == id) {
            Some(device) => {
                device.accessible |= accessible;
                if device.name.is_empty() {
                    device.name = name;
                }
            }
            None => devices.push(Device { id, name, accessible }),
        }
    }
    devices.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    devices
}

#[derive(Debug)]
struct SettingsView {
    lang: Lang,
    system: Lang,
    choice: Choice,
    accent: u32,
    gpu: bool,
    update_check: bool,
    update: Option<Update>,
    devices: Vec<Device>,
    widevine: Option<String>,
    message: Option<Message>,
    token: String,
}

impl SettingsView {
    fn gather(context: &Context, lang: Lang, message: Option<Message>) -> Self {
        let nodes = hidraw::scan(std::path::Path::new(hidraw::SYS_CLASS_HIDRAW));
        let options = Options::load(&context.paths.options_file);
        Self {
            lang,
            system: locale::system(),
            choice: koon_i18n::choice(),
            accent: theme::accent(),
            gpu: options.hardware_acceleration,
            update_check: options.update_check,
            update: updates::current(),
            devices: group_devices(nodes.into_iter().map(|n| (n.id, n.name, hidraw::is_accessible(&n.node)))),
            widevine: koon_sys::widevine::latest(&context.widevine_root()).map(|c| c.version.to_string()),
            message,
            token: context.token.clone(),
        }
    }
}

/// A form posting `action`, containing `buttons`.
fn form(target: &str, token: &str, action: &str, buttons: &str) -> String {
    format!(
        "<form method=\"post\" action=\"{target}\">\
         <input type=\"hidden\" name=\"token\" value=\"{token}\">\
         <input type=\"hidden\" name=\"action\" value=\"{action}\">{buttons}</form>"
    )
}

fn button(value: &str, label: &str, selected: bool) -> String {
    let class = if selected { " class=\"selected\" aria-current=\"true\"" } else { "" };
    format!("<button name=\"value\" value=\"{value}\"{class}>{}</button>", escape(label))
}

fn section(title: &str, content: &str) -> String {
    format!("<section>\n<h2>{}</h2>\n{content}</section>\n", escape(title))
}

fn note(text: &str) -> String {
    format!("<p class=\"note\">{}</p>\n", escape(text))
}

fn settings(view: &SettingsView) -> String {
    let lang = view.lang;
    let t = |key| lang.t(key);
    let mut body = format!(
        "<header><h1>{}</h1>\n<p>{}</p></header>\n",
        escape(t("browser.settings.title")),
        escape(t("browser.settings.intro"))
    );
    match &view.message {
        Some(Ok(key)) => {
            let _ = writeln!(body, "<p class=\"message\" role=\"status\">{}</p>", escape(t(key)));
        }
        Some(Err(error)) => {
            let text = lang.tf("browser.settings.failed", &[("error", error)]);
            let _ = writeln!(body, "<p class=\"message error\" role=\"alert\">{}</p>", escape(&text));
        }
        None => {}
    }

    let auto = lang.tf("browser.settings.language_auto", &[("name", view.system.native_name())]);
    let mut languages = button("auto", &auto, view.choice == Choice::Auto);
    for option in Lang::ALL {
        languages.push_str(&button(option.code(), option.native_name(), view.choice == Choice::Lang(option)));
    }
    body.push_str(&section(
        t("browser.settings.language"),
        &(form(SETTINGS, &view.token, "language", &languages) + &note(t("browser.settings.language_note"))),
    ));

    body.push_str(&section(
        t("browser.settings.accent"),
        &format!(
            "<p><span class=\"swatch\"></span> <code id=\"accent\">{}</code></p>\n{}",
            theme::hex(view.accent),
            note(t("browser.settings.accent_note"))
        ),
    ));

    let gpu = button("on", t("common.on"), view.gpu) + &button("off", t("common.off"), !view.gpu);
    body.push_str(&section(
        t("browser.settings.graphics"),
        &format!(
            "<p>{}</p>\n{}{}",
            escape(t("browser.settings.gpu")),
            form(SETTINGS, &view.token, "gpu", &gpu),
            note(t("browser.settings.gpu_note"))
        ),
    ));

    let mut devices = note(t("browser.settings.devices_note"));
    if view.devices.is_empty() {
        devices.push_str(&note(t("browser.settings.devices_none")));
    } else {
        devices.push_str("<ul>\n");
        for device in &view.devices {
            let name = if device.name.is_empty() { device.id.to_string() } else { device.name.clone() };
            let _ = write!(
                devices,
                "<li><span><strong>{}</strong> <code>{}</code></span>",
                escape(&name),
                device.id
            );
            if device.accessible {
                let _ =
                    write!(devices, "<span class=\"ok\">{}</span>", escape(t("browser.settings.device_ok")));
            } else {
                let _ = write!(
                    devices,
                    "<span class=\"denied\">{}</span>{}",
                    escape(t("browser.settings.device_denied")),
                    form(
                        SETTINGS,
                        &view.token,
                        "grant",
                        &button(&device.id.to_string(), t("browser.settings.grant"), false)
                    )
                );
            }
            devices.push_str("</li>\n");
        }
        devices.push_str("</ul>\n");
    }
    body.push_str(&section(t("browser.settings.devices"), &devices));

    let widevine = match &view.widevine {
        Some(version) => lang.tf("browser.settings.drm_installed", &[("version", version)]),
        None => t("browser.settings.drm_missing").to_owned(),
    };
    body.push_str(&section(
        t("browser.settings.drm"),
        &format!(
            "<p>{}</p>\n{}{}",
            escape(&widevine),
            note(t("browser.settings.drm_note")),
            form(SETTINGS, &view.token, "hub", &button("open", t("browser.settings.open_hub"), false))
        ),
    ));

    let toggle =
        button("on", t("common.on"), view.update_check) + &button("off", t("common.off"), !view.update_check);
    let status = match &view.update {
        Some(update) => updates::describe(update, lang).0,
        None => t("browser.update.none").to_owned(),
    };
    let status = if view.update_check { format!("<p>{}</p>\n", escape(&status)) } else { String::new() };
    body.push_str(&section(
        t("browser.update.heading"),
        &format!(
            "<p>{}</p>\n{}{status}{}{}",
            escape(t("browser.update.setting")),
            form(SETTINGS, &view.token, "updates", &toggle),
            form(
                SETTINGS,
                &view.token,
                "maintenance",
                &button("open", t("browser.settings.open_hub"), false)
            ),
            note(t("browser.update.note"))
        ),
    ));

    let _ =
        writeln!(body, "<nav><a href=\"koon://about/\">{}</a></nav>", escape(t("browser.newtab.about_link")));
    document(lang, t("browser.settings.title"), "page", &body)
}

/// `(CEF version, Chromium version)` from `CEF_RUNTIME_VERSION`
/// (`158.0.7+g8900448+chromium-158.0.8127.108`).
fn engine_versions(env: &str) -> (&str, &str) {
    let full = env.lines().find_map(|l| l.strip_prefix("CEF_RUNTIME_VERSION=")).unwrap_or_default();
    let cef = full.split('+').next().unwrap_or_default();
    let chromium = full.split_once("+chromium-").map_or("", |(_, v)| v);
    (cef, chromium.trim())
}

fn about(lang: Lang, paths: &Paths) -> String {
    let t = |key| escape(lang.t(key));
    let (cef, chromium) = engine_versions(CEF_ENV);
    let version = lang.tf("browser.about.version", &[("version", env!("CARGO_PKG_VERSION"))]);
    let engine = lang.tf("browser.about.engine", &[("chromium", chromium), ("cef", cef)]);
    let licenses =
        lang.tf("browser.about.licenses", &[("path", &paths.licenses_dir().display().to_string())]);
    let body = format!(
        "<header><h1>{}</h1>\n<p>{}<br>{}</p></header>\n\
         <section><p>{}</p>\n<p>{}</p>\n<p><a href=\"{SOURCE_URL}\">{}</a></p></section>\n\
         <section><p>{}</p>\n<p>{}</p></section>\n\
         <nav><a href=\"koon://settings/\">{}</a></nav>\n",
        t("browser.about.title"),
        escape(&version),
        escape(&engine),
        t("browser.about.license"),
        escape(&licenses),
        t("browser.about.source"),
        t("browser.about.safe_browsing"),
        t("browser.about.codecs"),
        t("browser.newtab.settings_link"),
    );
    document(lang, lang.t("browser.about.title"), "page", &body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn paths() -> Paths {
        Paths::from_dirs(
            Path::new("/d"),
            Path::new("/c"),
            Path::new("/f"),
            PathBuf::from("/usr/lib/koon-browser"),
        )
    }

    fn view(lang: Lang) -> SettingsView {
        SettingsView {
            lang,
            system: Lang::Tr,
            choice: Choice::Lang(Lang::De),
            accent: 0xa855f7,
            gpu: true,
            update_check: true,
            update: None,
            devices: group_devices([
                (DeviceId::new(1, 2), "<b>Pad</b>".into(), false),
                (DeviceId::new(3, 4), String::new(), false),
                (DeviceId::new(3, 4), "Keys".into(), true),
            ]),
            widevine: None,
            message: None,
            token: "secret".into(),
        }
    }

    #[test]
    fn routing() {
        assert_eq!(route("koon://newtab/"), Route::NewTab);
        assert_eq!(route("koon://NewTab"), Route::NewTab);
        assert_eq!(route("koon://newtab/?q=1#x"), Route::NewTab);
        assert_eq!(route("koon://settings/"), Route::Settings);
        assert_eq!(route("koon://about"), Route::About);
        assert_eq!(route("koon://settings/koon.css"), Route::Style);
        assert_eq!(route("koon://nope/"), Route::NotFound);
        assert_eq!(route("koon://newtab/../etc/passwd"), Route::NotFound);
        assert_eq!(route("https://settings/"), Route::NotFound);
    }

    #[test]
    fn actions_need_the_token() {
        let parse = |body: &str| parse_action("t0k", body.as_bytes());
        assert_eq!(parse("token=t0k&action=gpu&value=off"), Some(Action::Gpu(false)));
        assert_eq!(
            parse("token=t0k&action=language&value=ja"),
            Some(Action::Language(Choice::Lang(Lang::Ja)))
        );
        assert_eq!(parse("token=t0k&action=language&value=auto"), Some(Action::Language(Choice::Auto)));
        assert_eq!(
            parse("token=t0k&action=grant&value=28e9%3A3256"),
            Some(Action::Grant(DeviceId::new(0x28e9, 0x3256)))
        );
        assert_eq!(parse("token=t0k&action=hub&value=open"), Some(Action::OpenHub));
        for bad in [
            "action=gpu&value=off",
            "token=nope&action=gpu&value=off",
            "token=t0k&action=gpu&value=maybe",
            "token=t0k&action=grant&value=1%3A2+--x",
            "token=t0k&action=language&value=it",
            "token=t0k&action=rm",
            "",
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
        assert_eq!(parse_action("", b"token=&action=hub"), None);
        assert_eq!(percent_decode("a+b%20c%3a%zz%"), "a b c:%zz%");
    }

    #[test]
    fn settings_page() {
        let html = settings(&view(Lang::De));
        assert!(html.contains("<html lang=\"de\">"));
        assert!(html.contains("Kōon-Einstellungen"));
        // Device names come from hardware: always escaped.
        assert!(html.contains("&lt;b&gt;Pad&lt;/b&gt;") && !html.contains("<b>Pad"));
        // Only the inaccessible device offers a grant.
        assert!(html.contains("value=\"0001:0002\"") && !html.contains("value=\"0003:0004\""));
        assert!(html.contains("value=\"de\" class=\"selected\""));
        assert!(html.contains("Türkçe"));
        assert!(html.contains("value=\"secret\""));
        assert!(!html.contains("<script"));
        assert!(html.contains("href=\"koon.css?accent="));

        let mut failed = view(Lang::En);
        failed.message = Some(Err("no <koon-hub>".into()));
        assert!(settings(&failed).contains("That did not work: no &lt;koon-hub&gt;"));
    }

    #[test]
    fn every_language_renders_without_missing_keys() {
        for lang in Lang::ALL {
            let release = Update::Release { version: "9.0.0".into() };
            let restart = Update::Restart { id: "abc".into() };
            for html in [
                new_tab(lang, Some(&release), "t"),
                new_tab(lang, Some(&restart), "t"),
                not_found(lang),
                about(lang, &paths()),
                settings(&view(lang)),
            ] {
                // The keys themselves, which `Lang::t` returns when missing.
                for prefix in [
                    "browser.settings.",
                    "browser.about.",
                    "browser.newtab.",
                    "browser.update.",
                    "browser.not_found.",
                    "common.",
                ] {
                    assert!(!html.contains(prefix), "{} lacks a {prefix} key", lang.code());
                }
                assert!(!html.contains('{'), "{} has an unfilled placeholder", lang.code());
            }
        }
    }

    #[test]
    fn update_card_only_when_waiting() {
        assert!(!new_tab(Lang::En, None, "t0k").contains("<form"));
        let html = new_tab(Lang::En, Some(&Update::Release { version: "0.2.0".into() }), "t0k");
        assert!(html.contains("0.2.0") && html.contains("action=\"koon://newtab/\""));
        assert!(html.contains("value=\"t0k\"") && html.contains("value=\"maintenance\""));
        assert_eq!(
            parse_action("t0k", b"token=t0k&action=updates&value=off"),
            Some(Action::UpdateCheck(false))
        );
    }

    #[test]
    fn about_page() {
        let (cef, chromium) = engine_versions(CEF_ENV);
        let major = |v: &str| v.split('.').next().and_then(|n| n.parse::<u32>().ok());
        assert!(major(cef).is_some() && major(cef) == major(chromium), "{cef} {chromium}");
        let html = about(Lang::En, &paths());
        assert!(html.contains(chromium) && html.contains("/usr/share/licenses/koon-browser"));
    }

    #[test]
    fn style_follows_the_accent_variable() {
        assert!(STYLE.contains(&format!("--accent: {};", theme::hex(theme::DEFAULT_ACCENT))));
    }
}
