//! The welcome window: state, messages and how the window shows them.

use std::cell::RefCell;
use std::rc::Rc;

use koon_i18n::Lang;
use koon_ipc::ThemePalette;
use koon_m3::appearance::{Colors, Shared};
use koon_m3::task::WindowCommand;
use koon_m3::{Dispatch, Kind, LogBuffer, LogModel, LogStream, Task, sync_model};
use koon_sys::cmd::{CmdEvent, CommandSpec, OutputStream, spawn_detached, stream_command};
use slint::{ComponentHandle, VecModel};

use crate::checks::{Checks, SecureBoot, WebHid, run_checks};
use crate::startup::Paths;
use crate::system::{self, Facts, GpuState, Tools};
use crate::{Act, ButtonStyle, Item, LogRow, LogView, Welcome, WelcomeWindow, bind_shared, sync_shared};

/// The project on the web, in the footer.
pub const LINKS: [(&str, &str); 3] = [
    ("GitHub", "https://github.com/egehansimarikk/koon-os"),
    ("Kreosus", "https://kreosus.com/egehansimarikk"),
    ("Ko-fi", "https://ko-fi.com/egehansimarikk"),
];

/// Exit status of `pkexec` when the password prompt is closed.
const PKEXEC_DISMISSED: i32 = 126;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Card {
    Dsp,
    Gaming,
    Gpu,
    SecureBoot,
    WebHid,
    /// Opens Prism, where bookmarks, passwords and history are imported.
    Prism,
    Dev,
    Updates,
}

impl Card {
    const ALL: [Self; 8] = [
        Self::Dsp,
        Self::Gaming,
        Self::Gpu,
        Self::SecureBoot,
        Self::WebHid,
        Self::Prism,
        Self::Dev,
        Self::Updates,
    ];

    /// What its main button runs, for the cards that run something here.
    fn command(self) -> Option<CommandSpec> {
        match self {
            Self::Dsp => Some(CommandSpec::new("koon-hub", &["--install-pick", "koondsp"])),
            Self::Gaming => Some(CommandSpec::new("ujust", &["setup-gaming"])),
            // Asks for the password through polkit when there is no terminal.
            Self::SecureBoot => Some(CommandSpec::new("ujust", &["koon-secureboot"])),
            Self::Dev => Some(CommandSpec::new("ujust", &["koon-dev"])),
            Self::Gpu | Self::WebHid | Self::Prism | Self::Updates => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    Palette(ThemePalette),
    SetLang(Lang),
    NextAppearance,
    Saved,
    FactsLoaded(Facts),
    ToolsLoaded(Tools),
    ChecksLoaded(Checks),
    /// Checks Secure Boot and the WebHID rules again.
    Recheck,
    Run(Card),
    Open(Card),
    Opened(Result<(), String>),
    /// Opens the link at this index of [`LINKS`] in the browser.
    OpenLink(usize),
    Job(u64, CmdEvent),
    ToggleStartup,
    StartupSaved(bool, Result<(), String>),
    ToggleLog,
    ClearLog,
    CloseNotice,
    /// Another `koon-welcome` asked this window to come forward.
    Activated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Done,
    Failed(i32),
    Cancelled,
}

pub struct App {
    shared: Shared,
    pub(crate) facts: Option<Facts>,
    pub(crate) tools: Tools,
    pub(crate) checks: Option<Checks>,
    startup: Paths,
    show_on_startup: bool,
    job: Option<(u64, Card)>,
    next_job: u64,
    outcomes: Vec<(Card, Outcome)>,
    log: LogBuffer,
    log_open: bool,
    notice: Option<(Kind, String)>,
    /// What the window's buttons stand for, by id.
    acts: Rc<RefCell<Vec<Message>>>,
    cards: Rc<VecModel<Item>>,
    links: Rc<VecModel<Act>>,
    lines: LogModel<LogRow>,
}

impl App {
    pub fn new(shared: Shared, startup: Paths) -> (Self, Task<Message>) {
        let show_on_startup = startup.show_on_startup();
        let app = Self {
            shared,
            facts: None,
            tools: Tools::default(),
            checks: None,
            startup,
            show_on_startup,
            job: None,
            next_job: 0,
            outcomes: Vec::new(),
            log: LogBuffer::default(),
            log_open: false,
            notice: None,
            acts: Rc::default(),
            cards: Rc::default(),
            links: Rc::default(),
            lines: LogModel::default(),
        };
        let boot = Task::batch([
            Task::perform(system::facts(), Message::FactsLoaded),
            Task::perform(async { Tools::detect() }, Message::ToolsLoaded),
            Task::perform(run_checks(), Message::ChecksLoaded),
            Task::run(koon_ipc::palette::updates(), Message::Palette),
            Task::run(crate::instance::serve(), |()| Message::Activated),
        ]);
        (app, boot)
    }

    fn lang(&self) -> Lang {
        self.shared.lang()
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Palette(palette) => self.shared.colors = Colors::new(&palette),
            Message::SetLang(lang) => self.shared.lang.set(lang),
            Message::NextAppearance => {
                self.shared.mode = self.shared.mode.next();
                return Task::perform(self.shared.mode.save(), |_| Message::Saved);
            }
            Message::Saved => {}
            Message::FactsLoaded(facts) => self.facts = Some(facts),
            Message::ToolsLoaded(tools) => self.tools = tools,
            Message::ChecksLoaded(checks) => self.checks = Some(checks),
            Message::Recheck => {
                self.checks = None;
                return Task::perform(run_checks(), Message::ChecksLoaded);
            }
            Message::OpenLink(index) => {
                let Some((_, url)) = LINKS.get(index) else { return Task::none() };
                return Task::perform(
                    async move {
                        spawn_detached("xdg-open", &[url]).map(|_| ()).map_err(|e| format!("xdg-open: {e}"))
                    },
                    Message::Opened,
                );
            }
            Message::Run(card) => return self.run(card),
            Message::Open(card) => return self.open(card),
            Message::Opened(Ok(())) => {}
            Message::Opened(Err(err)) => self.notice = Some((Kind::Err, err)),
            Message::Job(id, event) => return self.job_event(id, event),
            Message::ToggleStartup => {
                let (paths, show) = (self.startup.clone(), !self.show_on_startup);
                return Task::perform(async move { paths.set_show_on_startup(show) }, move |result| {
                    Message::StartupSaved(show, result)
                });
            }
            Message::StartupSaved(show, Ok(())) => self.show_on_startup = show,
            Message::StartupSaved(_, Err(error)) => {
                let text = self.lang().tf("welcome.startup_error", &[("error", &error)]);
                self.notice = Some((Kind::Err, text));
            }
            Message::ToggleLog => self.log_open = !self.log_open,
            Message::ClearLog => self.log.clear(),
            Message::CloseNotice => self.notice = None,
            Message::Activated => return Task::window(WindowCommand::Attention),
        }
        Task::none()
    }

    fn run(&mut self, card: Card) -> Task<Message> {
        let Some(spec) = card.command() else { return Task::none() };
        if self.job.is_some() {
            return Task::none();
        }
        self.next_job += 1;
        let id = self.next_job;
        self.job = Some((id, card));
        self.outcomes.retain(|(c, _)| *c != card);
        self.log.info(format!("$ {}", spec.display()));
        self.log_open = true;
        Task::run(stream_command(spec), move |event| Message::Job(id, event))
    }

    fn open(&mut self, card: Card) -> Task<Message> {
        let launch = |program: String, args: &'static [&'static str]| {
            Task::perform(
                async move { spawn_detached(&program, args).map(|_| ()).map_err(|e| format!("{program}: {e}")) },
                Message::Opened,
            )
        };
        match card {
            Card::Dsp => match &self.tools.dsp {
                Some(path) => launch(path.to_string_lossy().into_owned(), &[]),
                None => Task::none(),
            },
            Card::Gpu => launch("koon-hub".into(), &["--tab", "tools"]),
            // Prism has no import switch on its command line: it opens, and
            // the import is in its settings or first-run setup.
            Card::Prism => match &self.tools.prism {
                Some(path) => launch(path.to_string_lossy().into_owned(), &[]),
                None => Task::none(),
            },
            Card::Updates => launch("koon-hub".into(), &["--tab", "updates"]),
            Card::Gaming | Card::SecureBoot | Card::WebHid | Card::Dev => Task::none(),
        }
    }

    fn job_event(&mut self, id: u64, event: CmdEvent) -> Task<Message> {
        let Some((running, card)) = self.job else { return Task::none() };
        if running != id {
            return Task::none();
        }
        let outcome = match event {
            CmdEvent::Line(stream, line) => {
                let stream = match stream {
                    OutputStream::Stdout => LogStream::Stdout,
                    OutputStream::Stderr => LogStream::Stderr,
                };
                self.log.push(stream, line);
                return Task::none();
            }
            CmdEvent::Exited(0) => Outcome::Done,
            CmdEvent::Exited(PKEXEC_DISMISSED) => Outcome::Cancelled,
            CmdEvent::Exited(code) => Outcome::Failed(code),
            CmdEvent::SpawnFailed(err) => {
                self.log.push(LogStream::Stderr, err);
                Outcome::Failed(-1)
            }
        };
        self.job = None;
        self.outcomes.push((card, outcome));
        // Kōon DSP may be installed now, or the key queued.
        Task::batch([
            Task::perform(async { Tools::detect() }, Message::ToolsLoaded),
            Task::perform(run_checks(), Message::ChecksLoaded),
        ])
    }

    fn outcome(&self, card: Card) -> Option<Outcome> {
        self.outcomes.iter().rev().find(|(c, _)| *c == card).map(|(_, o)| *o)
    }

    fn card(&self, card: Card, acts: &mut Vec<Message>) -> Item {
        let lang = self.lang();
        let mut act = |label: &str, style: ButtonStyle, message: Option<Message>, busy: bool| {
            let id = message.clone().map_or(-1, |m| {
                acts.push(m);
                i32::try_from(acts.len() - 1).unwrap_or(-1)
            });
            Act { label: label.into(), id, style, enabled: message.is_some(), busy }
        };
        let idle = self.job.is_none();
        let running = self.job.is_some_and(|(_, c)| c == card);
        let missing = |name: &str| lang.tf("welcome.missing", &[("name", name)]);
        let mut item = Item::default();
        let (name, detail, icon) = match card {
            Card::Dsp => ("welcome.dsp_title", lang.t("welcome.dsp_text").to_owned(), "headphones"),
            Card::Gaming => ("welcome.gaming_title", lang.t("welcome.gaming_text").to_owned(), "game"),
            Card::Gpu => ("welcome.gpu_title", self.gpu_text(), "chip"),
            Card::SecureBoot => {
                ("welcome.sb_title", self.check_text(|c| c.secure_boot.text_key().into()), "key")
            }
            Card::WebHid => {
                ("welcome.webhid_title", self.check_text(|c| webhid_text(&c.webhid, lang)), "usb")
            }
            Card::Prism => ("welcome.prism_title", lang.t("welcome.prism_text").to_owned(), "video"),
            Card::Dev => ("welcome.dev_title", lang.t("welcome.dev_text").to_owned(), "tools"),
            Card::Updates => ("welcome.updates_title", lang.t("welcome.updates_text").to_owned(), "system"),
        };
        (item.name, item.detail, item.icon) = (lang.t(name).into(), detail.into(), icon.into());
        let need = |ok: bool, tool: &str| (!ok).then(|| missing(tool));
        let lacking = match card {
            Card::Dsp if self.tools.dsp.is_none() => need(self.tools.koon_hub, "koon-hub"),
            Card::Gaming | Card::Dev => need(self.tools.ujust, "ujust"),
            Card::SecureBoot if self.secure_boot() == Some(SecureBoot::Missing) => {
                need(self.tools.ujust, "ujust")
            }
            Card::Gpu | Card::Updates => need(self.tools.koon_hub, "koon-hub"),
            Card::Prism => need(self.tools.prism.is_some(), "prism"),
            Card::Dsp | Card::SecureBoot | Card::WebHid => None,
        };
        let main = match card {
            Card::Dsp if self.tools.dsp.is_some() => {
                act(lang.t("welcome.open"), ButtonStyle::Tonal, Some(Message::Open(card)), false)
            }
            Card::Dsp => act(
                lang.t("welcome.install"),
                ButtonStyle::Filled,
                (idle && lacking.is_none()).then_some(Message::Run(card)),
                running,
            ),
            Card::Gaming => act(
                lang.t("welcome.set_up"),
                ButtonStyle::Filled,
                (idle && lacking.is_none()).then_some(Message::Run(card)),
                running,
            ),
            Card::SecureBoot if self.secure_boot() == Some(SecureBoot::Missing) || running => act(
                lang.t("welcome.sb_enroll"),
                ButtonStyle::Filled,
                (idle && lacking.is_none()).then_some(Message::Run(card)),
                running,
            ),
            // Nothing to do: the key is there, queued or not needed.
            Card::SecureBoot => Act::default(),
            Card::WebHid => act(
                lang.t("welcome.recheck"),
                ButtonStyle::Outlined,
                self.checks.is_some().then_some(Message::Recheck),
                self.checks.is_none(),
            ),
            Card::Prism => act(
                lang.t("welcome.prism_button"),
                ButtonStyle::Tonal,
                lacking.is_none().then_some(Message::Open(card)),
                false,
            ),
            Card::Dev => act(
                lang.t("welcome.dev_button"),
                ButtonStyle::Tonal,
                (idle && lacking.is_none()).then_some(Message::Run(card)),
                running,
            ),
            Card::Gpu => act(
                lang.t("welcome.check"),
                ButtonStyle::Outlined,
                lacking.is_none().then_some(Message::Open(card)),
                false,
            ),
            Card::Updates => act(
                lang.t("welcome.open"),
                ButtonStyle::Tonal,
                lacking.is_none().then_some(Message::Open(card)),
                false,
            ),
        };
        item.a = main;
        if card == Card::Gpu
            && let Some(facts) = &self.facts
        {
            let (badge, kind) = match facts.gpu {
                GpuState::Nvidia | GpuState::Mesa => ("✓", Kind::Ok),
                GpuState::Legacy | GpuState::Unloaded => ("!", Kind::Warn),
                GpuState::Nouveau | GpuState::None => ("i", Kind::Info),
            };
            (item.badge, item.badge_kind) = (badge.into(), kind.into());
        }
        let check_badge = match (card, &self.checks) {
            (Card::SecureBoot, Some(c)) => match c.secure_boot {
                SecureBoot::Enrolled | SecureBoot::Off => Some(("✓", Kind::Ok)),
                SecureBoot::Missing => Some(("!", Kind::Warn)),
                SecureBoot::Bios | SecureBoot::Unknown | SecureBoot::Queued => Some(("i", Kind::Info)),
            },
            (Card::WebHid, Some(c)) => match c.webhid {
                WebHid::Devices(_) => Some(("✓", Kind::Ok)),
                WebHid::None => Some(("i", Kind::Info)),
                WebHid::Missing | WebHid::Open => Some(("!", Kind::Warn)),
            },
            _ => None,
        };
        if let Some((badge, kind)) = check_badge {
            (item.badge, item.badge_kind) = (badge.into(), kind.into());
        }
        let (extra, kind) = match (lacking, self.outcome(card)) {
            _ if running => (String::new(), Kind::Idle),
            (_, Some(Outcome::Done)) => (lang.t("welcome.done").to_owned(), Kind::Ok),
            (_, Some(Outcome::Failed(code))) => {
                (lang.tf("welcome.failed", &[("code", &code.to_string())]), Kind::Err)
            }
            (_, Some(Outcome::Cancelled)) => (lang.t("welcome.cancelled").to_owned(), Kind::Idle),
            (Some(missing), None) => (missing, Kind::Warn),
            (None, None) => (String::new(), Kind::Idle),
        };
        (item.extra, item.extra_kind) = (extra.into(), kind.into());
        item
    }

    fn secure_boot(&self) -> Option<SecureBoot> {
        self.checks.as_ref().map(|c| c.secure_boot)
    }

    /// `text` of the checks, once they are read.
    fn check_text(&self, text: impl Fn(&Checks) -> String) -> String {
        match &self.checks {
            Some(checks) => {
                let text = text(checks);
                // Keys come back translated; other text as it is.
                if text.starts_with("welcome.") { self.lang().t(&text).to_owned() } else { text }
            }
            None => "…".into(),
        }
    }

    fn gpu_text(&self) -> String {
        let lang = self.lang();
        let Some(facts) = &self.facts else { return "…".into() };
        lang.t(facts.gpu.text_key()).to_owned()
    }

    fn log_view(&self, toggle: i32, clear: i32) -> LogView {
        let (lang, log) = (self.lang(), &self.log);
        let summary = match log.len() {
            0 => lang.t("hub.log.output").to_owned(),
            n => lang.plural("hub.log.output_lines", n as u64, &[]),
        };
        let hidden = if log.hidden() > 0 && self.log_open {
            lang.plural("hub.log.hidden_lines", log.hidden() as u64, &[])
        } else {
            String::new()
        };
        LogView {
            summary: summary.into(),
            hidden_note: hidden.into(),
            last_line: log.last().map(|l| l.text.as_str()).unwrap_or_default().into(),
            open: self.log_open,
            toggle,
            clear,
        }
    }
}

fn webhid_text(webhid: &WebHid, lang: Lang) -> String {
    match webhid {
        WebHid::Missing => lang.t("welcome.webhid_missing").to_owned(),
        WebHid::Open => lang.t("welcome.webhid_open").to_owned(),
        WebHid::Devices(names) => lang.tf("welcome.webhid_devices", &[("names", &names.join(", "))]),
        WebHid::None => lang.t("welcome.webhid_none").to_owned(),
    }
}

impl koon_m3::App for App {
    type Message = Message;
    type Window = WelcomeWindow;

    fn update(&mut self, message: Message) -> Task<Message> {
        App::update(self, message)
    }

    fn sync(&self, ui: &WelcomeWindow) {
        sync_shared(ui, &self.shared);
        let lang = self.lang();
        let welcome = ui.global::<Welcome>();
        let unknown = lang.t("welcome.unknown");
        let fact = |value: Option<&String>| match (&self.facts, value) {
            (None, _) => "…".to_owned(),
            (Some(_), Some(value)) => value.clone(),
            (Some(_), None) => unknown.to_owned(),
        };
        let facts = self.facts.as_ref();
        welcome.set_os(fact(facts.and_then(|f| f.os.as_ref())).into());
        welcome.set_kernel(fact(facts.and_then(|f| f.kernel.as_ref())).into());
        welcome.set_cpu(fact(facts.and_then(|f| f.cpu.as_ref())).into());
        welcome.set_memory(fact(facts.and_then(|f| f.memory.as_ref())).into());
        let gpus = facts.map(|f| f.gpus.join(" + ")).filter(|g| !g.is_empty());
        welcome.set_gpu(fact(gpus.as_ref()).into());

        let mut acts = self.acts.borrow_mut();
        acts.clear();
        let mut push = |message: Message| {
            acts.push(message);
            i32::try_from(acts.len() - 1).unwrap_or(-1)
        };
        let startup = push(Message::ToggleStartup);
        let (toggle, clear, close) =
            (push(Message::ToggleLog), push(Message::ClearLog), push(Message::CloseNotice));
        let cards = Card::ALL.map(|card| self.card(card, &mut acts)).to_vec();
        sync_model(&self.cards, cards);
        let links = LINKS
            .iter()
            .enumerate()
            .map(|(index, (name, _))| {
                acts.push(Message::OpenLink(index));
                let id = i32::try_from(acts.len() - 1).unwrap_or(-1);
                Act { label: (*name).into(), id, style: ButtonStyle::Plain, enabled: true, busy: false }
            })
            .collect();
        sync_model(&self.links, links);
        welcome.set_support(lang.t("welcome.support").into());

        let label = lang.t("welcome.show_on_startup");
        welcome.set_startup(Act {
            label: label.into(),
            id: startup,
            style: ButtonStyle::Plain,
            enabled: true,
            busy: false,
        });
        welcome.set_show_on_startup(self.show_on_startup);
        let (kind, notice) = self.notice.clone().unwrap_or((Kind::Idle, String::new()));
        welcome.set_notice(notice.into());
        welcome.set_notice_kind(kind.into());
        welcome.set_notice_close(close);
        welcome.set_has_log(!self.log.is_empty());
        welcome.set_log(self.log_view(toggle, clear));
        self.lines
            .sync(&self.log, self.log_open, |text, kind| LogRow { text: text.into(), kind: kind.into() });
    }
}

pub fn window(app: &App, dispatch: Dispatch<Message>) -> Result<WelcomeWindow, slint::PlatformError> {
    let ui = WelcomeWindow::new()?;
    let welcome = ui.global::<Welcome>();
    welcome.set_cards(app.cards.clone().into());
    welcome.set_links(app.links.clone().into());
    welcome.set_lines(app.lines.model());
    let (acts, send) = (app.acts.clone(), dispatch.clone());
    welcome.on_act(move |id| {
        let message = usize::try_from(id).ok().and_then(|i| acts.borrow().get(i).cloned());
        if let Some(message) = message {
            send.send(message);
        }
    });
    let (language, appearance) = (dispatch.clone(), dispatch);
    bind_shared(
        &ui,
        &app.shared,
        move |lang| language.send(Message::SetLang(lang)),
        move || appearance.send(Message::NextAppearance),
    );
    Ok(ui)
}

#[cfg(test)]
mod tests;
