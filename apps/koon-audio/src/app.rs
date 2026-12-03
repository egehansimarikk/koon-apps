//! koon-audio: device/format telemetry, per-app volume and the system-wide EQ.

use std::fmt;
use std::time::{Duration, Instant};

use futures::{Stream, StreamExt};
use iced::widget::{
    button, column, container, pick_list, row, scrollable, slider, space, text, text_input, vertical_slider,
};
use iced::{Alignment, Element, Length, Subscription, Task, Theme};
use koon_ipc::{AudioHandle, AudioRequest, AudioState, ServiceEvent};
use koon_sys::{CmdEvent, CommandSpec, stream_command};
use koon_ui::theme::{self, spacing};
use koon_ui::typography::{body, caption, mono, title};
use koon_ui::{
    BadgeKind, LogBuffer, LogStream, accent_button, banner, ghost_button, glass_card_with, log_viewer,
    segmented, spinner, status_badge, toggle_row,
};

use crate::backend::{self, Source, Tools};
use crate::eq::{self, BANDS, EqConfig, GAIN_RANGE, PREAMP_RANGE, Preset};
use crate::parsers::{AudioNode, Graph, format_label};

const REFRESH_INTERVAL: Duration = Duration::from_secs(2);
const LIVE_DEBOUNCE: Duration = Duration::from_millis(150);
const SPINNER_INTERVAL: Duration = Duration::from_millis(90);
/// Grace period for PipeWire to come back after a restart.
const RESTART_SETTLE: Duration = Duration::from_millis(1500);

/// What a volume slider controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeTarget {
    Node(u32),
}

/// A sink entry for pick lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinkChoice {
    id: u32,
    name: String,
    label: String,
}

impl fmt::Display for SinkChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

impl SinkChoice {
    fn from_node(n: &AudioNode) -> Self {
        Self { id: n.id, name: n.name.clone(), label: n.description.clone() }
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    /// The Kōon accent palette changed (koon-wall).
    Accent(koon_ui::ThemePalette),
    Ipc(ServiceEvent<AudioHandle, AudioRequest>),
    Tick,
    Snapshot(Result<(Graph, Source), String>),
    SettingsLoaded(EqConfig),
    SelectDefault(SinkChoice),
    Volume(VolumeTarget, u32),
    VolumeRelease,
    Mute(VolumeTarget, bool),
    ActionDone(Result<(), String>),
    // EQ
    Preset(Preset),
    Preamp(f32),
    Gain(usize, f32),
    FreqInput(usize, String),
    QInput(usize, String),
    CycleKind(usize),
    SetOutput(SinkChoice),
    SetEnabled(bool),
    SetBypass(bool),
    Apply,
    LiveFlush,
    Written(EqConfig, bool, Result<(), String>),
    LiveApplied(EqConfig, Result<(), String>),
    Job((u64, CmdEvent)),
    ToggleLog,
    ClearLog,
    DismissNotice,
    Spin,
    Published,
}

struct Job {
    id: u64,
    spec: CommandSpec,
    /// Config being loaded by this restart.
    cfg: EqConfig,
}

pub struct App {
    accent: koon_ui::Accent,
    tools: Tools,
    ipc: AudioHandle,
    graph: Option<Graph>,
    source: Option<Source>,
    graph_error: Option<String>,
    refreshing: bool,
    /// Slider value being dragged (committed on release).
    drag: Option<(VolumeTarget, u32)>,
    eq: EqConfig,
    /// Configuration currently loaded in PipeWire, if known.
    applied: Option<EqConfig>,
    settings_loaded: bool,
    freq_inputs: [String; BANDS],
    q_inputs: [String; BANDS],
    live_dirty: Option<Instant>,
    job: Option<Job>,
    next_job: u64,
    /// After a restart: point the default sink at the EQ once it appears.
    route_to_eq: bool,
    log: LogBuffer,
    log_open: bool,
    notice: Option<(BadgeKind, String)>,
    spin: usize,
}

impl App {
    pub fn new() -> (Self, Task<Message>) {
        let tools = Tools::detect();
        let eq = EqConfig::default();
        let app = Self {
            accent: koon_ui::Accent::load(),
            tools,
            ipc: AudioHandle::disabled(),
            graph: None,
            source: None,
            graph_error: None,
            refreshing: true,
            drag: None,
            freq_inputs: eq.bands.map(|b| fmt_freq(b.freq)),
            q_inputs: eq.bands.map(|b| format!("{:.2}", b.q)),
            eq,
            applied: None,
            settings_loaded: false,
            live_dirty: None,
            job: None,
            next_job: 0,
            route_to_eq: false,
            log: LogBuffer::default(),
            log_open: false,
            notice: None,
            spin: 0,
        };
        let boot = Task::batch([
            Task::run(AudioHandle::serve_stream(AudioState::default()), Message::Ipc),
            Task::perform(backend::load_settings(), Message::SettingsLoaded),
            Task::perform(backend::snapshot(tools), Message::Snapshot),
        ]);
        (app, boot)
    }

    pub fn theme(&self) -> Theme {
        self.accent.theme()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![iced::time::every(REFRESH_INTERVAL).map(|_| Message::Tick)];
        if self.live_dirty.is_some() {
            subs.push(iced::time::every(LIVE_DEBOUNCE / 3).map(|_| Message::LiveFlush));
        }
        if let Some(job) = &self.job {
            subs.push(Subscription::run_with((job.id, job.spec.clone()), job_stream).map(Message::Job));
            subs.push(iced::time::every(SPINNER_INTERVAL).map(|_| Message::Spin));
        }
        subs.push(koon_ui::accent_subscription().map(Message::Accent));
        Subscription::batch(subs)
    }

    fn eq_node(&self) -> Option<&AudioNode> {
        self.graph.as_ref()?.eq_sink()
    }

    fn refresh(&mut self) -> Task<Message> {
        if self.refreshing {
            return Task::none();
        }
        self.refreshing = true;
        Task::perform(backend::snapshot(self.tools), Message::Snapshot)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Accent(palette) => {
                self.accent.apply(palette);
                Task::none()
            }
            Message::Ipc(ServiceEvent::Ready(handle)) => {
                self.ipc = handle;
                self.publish()
            }
            Message::Ipc(ServiceEvent::Request(req)) => match req {
                AudioRequest::SetVolume(pct) => {
                    Task::perform(backend::set_default_sink_volume(pct), Message::ActionDone)
                }
                AudioRequest::SetMuted(muted) => {
                    Task::perform(backend::set_default_sink_mute(muted), Message::ActionDone)
                }
                AudioRequest::SetEqEnabled(on) if on && !self.eq.enabled => {
                    self.update(Message::SetEnabled(true))
                }
                AudioRequest::SetEqEnabled(on) => self.update(Message::SetBypass(!on)),
            },
            Message::Tick => self.refresh(),
            Message::Snapshot(result) => {
                self.refreshing = false;
                match result {
                    Ok((graph, source)) => {
                        self.graph = Some(graph);
                        self.source = Some(source);
                        self.graph_error = None;
                    }
                    Err(err) => self.graph_error = Some(err),
                }
                let mut tasks = vec![self.publish()];
                if self.route_to_eq
                    && let Some(graph) = &self.graph
                    && let Some(eq) = graph.eq_sink()
                {
                    if graph.default_sink.as_deref() != Some(eq.name.as_str()) {
                        tasks.push(Task::perform(backend::set_default(eq.id), Message::ActionDone));
                    }
                    self.route_to_eq = false;
                }
                Task::batch(tasks)
            }
            Message::SettingsLoaded(cfg) => {
                self.settings_loaded = true;
                // Assume an existing drop-in matches the saved settings.
                self.applied = cfg.enabled.then(|| cfg.clone());
                self.set_eq(cfg);
                self.publish()
            }
            Message::SelectDefault(choice) => {
                Task::perform(backend::set_default(choice.id), Message::ActionDone)
            }
            Message::Volume(target, pct) => {
                self.drag = Some((target, pct));
                Task::none()
            }
            Message::VolumeRelease => {
                let Some((VolumeTarget::Node(id), pct)) = self.drag else { return Task::none() };
                Task::perform(backend::set_volume(id, pct), Message::ActionDone)
            }
            Message::Mute(VolumeTarget::Node(id), muted) => {
                Task::perform(backend::set_mute(id, muted), Message::ActionDone)
            }
            Message::ActionDone(result) => {
                if let Err(err) = result {
                    self.notice = Some((BadgeKind::Err, err));
                }
                self.drag = None;
                self.refreshing = false;
                self.refresh()
            }

            // ----------------------------------------------------------- EQ
            Message::Preset(p) => {
                self.eq.apply_preset(p);
                self.sync_inputs();
                self.mark_dirty()
            }
            Message::Preamp(db) => {
                self.eq.preamp_db = db;
                self.mark_dirty()
            }
            Message::Gain(i, db) => {
                self.eq.bands[i].gain_db = db;
                self.mark_dirty()
            }
            Message::FreqInput(i, raw) => {
                if let Ok(v) = raw.trim().trim_end_matches(['k', 'K']).parse::<f32>() {
                    let hz = if raw.trim().ends_with(['k', 'K']) { v * 1000.0 } else { v };
                    if (eq::FREQ_RANGE.0..=eq::FREQ_RANGE.1).contains(&hz) {
                        self.eq.bands[i].freq = hz;
                        self.live_dirty = Some(Instant::now());
                    }
                }
                self.freq_inputs[i] = raw;
                Task::none()
            }
            Message::QInput(i, raw) => {
                if let Ok(q) = raw.trim().parse::<f32>()
                    && (eq::Q_RANGE.0..=eq::Q_RANGE.1).contains(&q)
                {
                    self.eq.bands[i].q = q;
                    self.live_dirty = Some(Instant::now());
                }
                self.q_inputs[i] = raw;
                Task::none()
            }
            Message::CycleKind(i) => {
                self.eq.bands[i].kind = self.eq.bands[i].kind.next();
                Task::none()
            }
            Message::SetOutput(choice) => {
                self.eq.output = Some(choice.name);
                Task::none()
            }
            Message::SetEnabled(on) => {
                self.eq.enabled = on;
                if on && self.eq.output.is_none() {
                    // Play into whatever the user is listening on right now.
                    self.eq.output = self
                        .graph
                        .as_ref()
                        .and_then(Graph::default_sink_node)
                        .filter(|n| !n.is_eq() && !n.name.starts_with('#'))
                        .map(|n| n.name.clone());
                }
                self.update(Message::Apply)
            }
            Message::SetBypass(bypass) => {
                if !self.eq.enabled {
                    return Task::none();
                }
                self.eq.bypass = bypass;
                self.update(Message::Apply)
            }
            Message::LiveFlush => {
                let Some(since) = self.live_dirty else { return Task::none() };
                if since.elapsed() < LIVE_DEBOUNCE {
                    return Task::none();
                }
                self.live_dirty = None;
                // Only auto-apply edits that do not need a restart.
                if self.eq.enabled && self.job.is_none() && !self.restart_needed() {
                    self.update(Message::Apply)
                } else {
                    Task::none()
                }
            }
            Message::Apply => {
                if self.job.is_some() {
                    return Task::none();
                }
                self.live_dirty = None;
                let cfg = self.eq.clamped();
                let restart = self.restart_needed();
                if restart && !self.tools.systemctl {
                    self.notice = Some((BadgeKind::Err, "systemctl is required to reload PipeWire".into()));
                    return Task::none();
                }
                Task::perform(backend::write_eq(cfg.clone()), move |r| {
                    Message::Written(cfg.clone(), restart, r)
                })
            }
            Message::Written(cfg, restart, result) => {
                if let Err(err) = result {
                    self.notice = Some((BadgeKind::Err, format!("Couldn't write EQ config: {err}")));
                    return Task::none();
                }
                if restart {
                    let spec = backend::restart_command();
                    self.log.info(format!(
                        "$ {}  # {} {}",
                        spec.display(),
                        if cfg.enabled { "load" } else { "unload" },
                        backend::eq_conf_path().display()
                    ));
                    self.log_open = true;
                    self.next_job += 1;
                    self.job = Some(Job { id: self.next_job, spec, cfg });
                    return Task::none();
                }
                match self.eq_node().map(|n| n.id) {
                    Some(id) if cfg.enabled && self.tools.pw_cli => {
                        Task::perform(backend::apply_live(id, cfg.clone()), move |r| {
                            Message::LiveApplied(cfg.clone(), r)
                        })
                    }
                    _ => {
                        self.applied = cfg.enabled.then_some(cfg);
                        self.publish()
                    }
                }
            }
            Message::LiveApplied(cfg, result) => {
                match result {
                    Ok(()) => self.applied = Some(cfg),
                    Err(err) => {
                        self.log.push(LogStream::Stderr, &err);
                        self.notice = Some((BadgeKind::Err, err));
                    }
                }
                self.publish()
            }
            Message::Job((id, event)) => {
                let Some(job) = self.job.as_ref().filter(|j| j.id == id) else { return Task::none() };
                let code = match event {
                    CmdEvent::Line(stream, line) => {
                        self.log.push(stream.into(), line);
                        return Task::none();
                    }
                    CmdEvent::Exited(code) => code,
                    CmdEvent::SpawnFailed(err) => {
                        self.log.push(LogStream::Stderr, err);
                        -1
                    }
                };
                let cfg = job.cfg.clone();
                self.job = None;
                if code == 0 {
                    self.log.info("PipeWire restarted");
                    self.applied = cfg.enabled.then(|| cfg.clone());
                    self.route_to_eq = cfg.enabled;
                    self.notice = Some((
                        BadgeKind::Ok,
                        if cfg.enabled { "Equalizer loaded".into() } else { "Equalizer removed".into() },
                    ));
                } else {
                    self.log.info(format!("Finished with exit code {code}"));
                    self.notice = Some((BadgeKind::Err, "Restarting PipeWire failed — see the log".into()));
                }
                Task::perform(tokio::time::sleep(RESTART_SETTLE), |()| Message::Tick)
            }
            Message::ToggleLog => {
                self.log_open = !self.log_open;
                Task::none()
            }
            Message::ClearLog => {
                self.log.clear();
                Task::none()
            }
            Message::DismissNotice => {
                self.notice = None;
                Task::none()
            }
            Message::Spin => {
                self.spin = self.spin.wrapping_add(1);
                Task::none()
            }
            Message::Published => Task::none(),
        }
    }

    fn mark_dirty(&mut self) -> Task<Message> {
        self.live_dirty = Some(Instant::now());
        Task::none()
    }

    fn set_eq(&mut self, cfg: EqConfig) {
        self.eq = cfg;
        self.sync_inputs();
    }

    fn sync_inputs(&mut self) {
        self.freq_inputs = self.eq.bands.map(|b| fmt_freq(b.freq));
        self.q_inputs = self.eq.bands.map(|b| format!("{:.2}", b.q));
    }

    /// Whether applying the edited config needs a PipeWire restart.
    fn restart_needed(&self) -> bool {
        let present = self.eq_node().is_some();
        if !self.eq.enabled {
            return present || self.applied.is_some();
        }
        eq::needs_restart(self.applied.as_ref(), &self.eq.clamped(), present)
    }

    fn audio_state(&self) -> AudioState {
        let Some(graph) = &self.graph else { return AudioState::default() };
        let Some(sink) = graph.default_sink_node() else { return AudioState::default() };
        // When routed through the EQ, report the real device's name.
        let name = if sink.is_eq() {
            self.eq
                .output
                .as_deref()
                .and_then(|o| graph.sinks.iter().find(|n| n.name == o))
                .map_or_else(|| sink.description.clone(), |n| n.description.clone())
        } else {
            sink.description.clone()
        };
        AudioState {
            sink_name: name,
            volume_percent: sink.volume_percent.unwrap_or(0),
            muted: sink.muted,
            eq_enabled: self.eq.is_active() && graph.eq_sink().is_some(),
        }
    }

    fn publish(&self) -> Task<Message> {
        let (ipc, state) = (self.ipc.clone(), self.audio_state());
        Task::perform(async move { ipc.publish_state(state).await }, |()| Message::Published)
    }

    // -----------------------------------------------------------------------
    // View
    // -----------------------------------------------------------------------

    pub fn view(&self) -> Element<'_, Message> {
        let mut badges = row![].spacing(spacing::SM).align_y(Alignment::Center);
        for (present, name) in
            [(self.tools.pw_dump, "pw-dump"), (self.tools.wpctl, "wpctl"), (self.tools.pactl, "pactl")]
        {
            if !present {
                badges = badges.push(status_badge(BadgeKind::Warn, format!("{name} missing")));
            }
        }
        if self.source == Some(Source::Wpctl) {
            badges = badges.push(status_badge(BadgeKind::Warn, "wpctl fallback"));
        }
        badges = badges.push(if self.ipc.is_active() {
            status_badge(BadgeKind::Ok, "Panel link")
        } else {
            status_badge(BadgeKind::Idle, "IPC offline")
        });

        let header = row![
            column![title("Audio"), caption("Devices, app volumes and system-wide parametric EQ")].spacing(2),
            space::horizontal(),
            badges,
        ]
        .align_y(Alignment::Center);

        let mut page = column![header].spacing(spacing::LG);
        if let Some((kind, msg)) = &self.notice {
            page = page.push(banner(*kind, msg.as_str(), Some(Message::DismissNotice)));
        }
        if let Some(err) = &self.graph_error {
            page = page.push(banner(BadgeKind::Err, format!("Couldn't read PipeWire graph: {err}"), None));
        }
        page =
            page.push(row![self.device_card(), self.apps_card()].spacing(spacing::LG)).push(self.eq_card());

        scrollable(container(page).padding(spacing::XL).width(Length::Fill))
            .style(theme::scrollbar)
            .height(Length::Fill)
            .into()
    }

    fn volume_value(&self, node: &AudioNode) -> u32 {
        match self.drag {
            Some((VolumeTarget::Node(id), pct)) if id == node.id => pct,
            _ => node.volume_percent.unwrap_or(0),
        }
    }

    fn volume_row<'a>(&self, node: &'a AudioNode) -> Element<'a, Message> {
        let target = VolumeTarget::Node(node.id);
        let pct = self.volume_value(node);
        let mute = button(text(if node.muted { "🔇" } else { "🔊" }).size(16))
            .style(theme::link_button)
            .on_press(Message::Mute(target, !node.muted));
        row![
            mute,
            slider(0..=150, pct, move |v| Message::Volume(target, v))
                .on_release(Message::VolumeRelease)
                .width(Length::Fill),
            mono(format!("{pct:>3}%")).width(48),
        ]
        .spacing(spacing::SM)
        .align_y(Alignment::Center)
        .into()
    }

    fn device_card(&self) -> Element<'_, Message> {
        let Some(graph) = &self.graph else {
            return glass_card_with(
                "Output",
                Some(status_badge(BadgeKind::Idle, "Loading…")),
                caption("Reading PipeWire graph…"),
            );
        };
        let Some(sink) = graph.default_sink_node() else {
            return glass_card_with(
                "Output",
                Some(status_badge(BadgeKind::Warn, "No sink")),
                caption("No default audio output."),
            );
        };
        let format_badge = match sink.format {
            Some(f) if f.active => status_badge(BadgeKind::Ok, format_label(&f)),
            Some(f) => status_badge(BadgeKind::Idle, format_label(&f)),
            None => status_badge(BadgeKind::Idle, "Format unknown"),
        };
        let choices: Vec<SinkChoice> = graph.sinks.iter().map(SinkChoice::from_node).collect();
        let selected = choices.iter().find(|c| c.id == sink.id).cloned();

        let mut content = column![
            caption("Default output"),
            pick_list(choices, selected, Message::SelectDefault).width(Length::Fill),
            self.volume_row(sink),
        ]
        .spacing(spacing::SM);

        if sink.is_eq()
            && let Some(out) =
                self.eq.output.as_deref().and_then(|o| graph.sinks.iter().find(|n| n.name == o))
        {
            let fmt = out.format.map_or_else(|| "format unknown".into(), |f| format_label(&f));
            content = content.push(caption(format!("Through Kōon EQ → {} · {fmt}", out.description)));
        }
        if let Some(src) = graph.default_source_node() {
            let fmt = src.format.map_or_else(|| "format unknown".into(), |f| format_label(&f));
            content = content
                .push(space::vertical().height(spacing::SM))
                .push(caption("Default input"))
                .push(body(src.description.as_str()))
                .push(caption(fmt));
        }
        glass_card_with("Output", Some(format_badge), content)
    }

    fn apps_card(&self) -> Element<'_, Message> {
        let streams = self.graph.as_ref().map(|g| g.streams.as_slice()).unwrap_or_default();
        let content: Element<'_, Message> = if streams.is_empty() {
            caption("No applications are playing audio.").into()
        } else {
            column(streams.iter().map(|s| {
                column![body(s.description.as_str()), self.volume_row(s)].spacing(spacing::XS).into()
            }))
            .spacing(spacing::MD)
            .into()
        };
        let count = status_badge(BadgeKind::Info, format!("{} active", streams.len()));
        glass_card_with("Applications", Some(count), content)
    }

    fn eq_card(&self) -> Element<'_, Message> {
        let busy = self.job.is_some();
        let present = self.eq_node().is_some();
        let restart = self.restart_needed();
        let badge = if busy {
            status_badge(BadgeKind::Info, format!("{} Reloading", spinner(self.spin)))
        } else if !self.eq.enabled {
            status_badge(BadgeKind::Idle, "Off")
        } else if !present {
            status_badge(BadgeKind::Warn, "Not loaded")
        } else if self.eq.bypass {
            status_badge(BadgeKind::Warn, "Bypassed")
        } else {
            status_badge(BadgeKind::Ok, "Active")
        };

        let can_edit = self.settings_loaded && !busy;
        let enable = toggle_row(
            "System-wide equalizer",
            format!("Filter-chain sink in {}", backend::eq_conf_path().display()),
            [],
            self.eq.enabled,
            can_edit.then_some(Message::SetEnabled),
        );
        let bypass = toggle_row(
            "Bypass",
            "Instantly pass audio through unchanged (no restart)",
            [],
            self.eq.bypass,
            (can_edit && self.eq.enabled).then_some(Message::SetBypass),
        );

        let presets: Vec<(Preset, &str)> = Preset::ALL.iter().map(|&p| (p, p.label())).collect();
        let preset_row = segmented(&presets, self.eq.matching_preset(), can_edit, Message::Preset);

        let hardware: Vec<SinkChoice> = self
            .graph
            .as_ref()
            .map(|g| {
                g.hardware_sinks().filter(|n| !n.name.starts_with('#')).map(SinkChoice::from_node).collect()
            })
            .unwrap_or_default();
        let current_out =
            self.eq.output.as_deref().and_then(|o| hardware.iter().find(|c| c.name == o)).cloned();
        let output_row = row![
            body("EQ output"),
            space::horizontal(),
            pick_list(hardware, current_out, Message::SetOutput).placeholder("Default device").width(320),
        ]
        .spacing(spacing::MD)
        .align_y(Alignment::Center);

        let preamp_row = row![
            body("Preamp"),
            slider(PREAMP_RANGE.0..=PREAMP_RANGE.1, self.eq.preamp_db, Message::Preamp)
                .step(0.5_f32)
                .width(Length::Fill),
            mono(format!("{:+.1} dB", self.eq.preamp_db)).width(72),
        ]
        .spacing(spacing::MD)
        .align_y(Alignment::Center);

        let bands = row((0..BANDS).map(|i| self.band_column(i))).spacing(spacing::SM).width(Length::Fill);

        let apply_label = if !self.eq.enabled {
            "Save"
        } else if restart {
            "Apply · restarts PipeWire"
        } else {
            "Apply"
        };
        let apply: Element<'_, Message> = if busy {
            ghost_button("Reloading", None, Some(self.spin)).into()
        } else {
            accent_button(apply_label, can_edit.then_some(Message::Apply)).into()
        };
        let hint = if self.eq.enabled && restart && present {
            caption("Filter types or output changed — applying will briefly restart audio.")
        } else if self.eq.enabled {
            caption("Gain, frequency and Q changes apply live.")
        } else {
            caption("Enable the equalizer to load it into PipeWire.")
        };

        let content = column![
            enable,
            bypass,
            preset_row,
            output_row,
            preamp_row,
            bands,
            row![hint, space::horizontal(), apply].align_y(Alignment::Center),
            log_viewer(&self.log, self.log_open, Message::ToggleLog, Some(Message::ClearLog)),
        ]
        .spacing(spacing::MD);
        glass_card_with("Parametric EQ", Some(badge), content)
    }

    fn band_column(&self, i: usize) -> Element<'_, Message> {
        let band = self.eq.bands[i];
        let input = |value: &str, f: fn(usize, String) -> Message| {
            text_input("", value).on_input(move |s| f(i, s)).size(12).padding(4).style(theme::input)
        };
        let kind = button(text(band.kind.short_label()).size(11).center())
            .style(theme::ghost_button)
            .padding([2, 6])
            .width(Length::Fill)
            .on_press(Message::CycleKind(i));
        container(
            column![
                mono(format!("{:+.1}", band.gain_db)),
                vertical_slider(GAIN_RANGE.0..=GAIN_RANGE.1, band.gain_db, move |v| Message::Gain(i, v))
                    .step(0.5_f32)
                    .height(150),
                caption("Hz"),
                input(&self.freq_inputs[i], Message::FreqInput),
                caption("Q"),
                input(&self.q_inputs[i], Message::QInput),
                kind,
            ]
            .spacing(spacing::XS)
            .align_x(Alignment::Center),
        )
        .padding(spacing::SM)
        .width(Length::FillPortion(1))
        .style(theme::panel)
        .into()
    }
}

/// `1000` → `"1k"`, `62` → `"62"`, `12500` → `"12.5k"`.
fn fmt_freq(hz: f32) -> String {
    if hz >= 1000.0 {
        let k = hz / 1000.0;
        if (k - k.round()).abs() < 0.05 { format!("{:.0}k", k) } else { format!("{k:.1}k") }
    } else {
        format!("{hz:.0}")
    }
}

/// Subscription builder: streams a job's output tagged with its id.
fn job_stream(data: &(u64, CommandSpec)) -> impl Stream<Item = (u64, CmdEvent)> + use<> {
    let (id, spec) = data.clone();
    stream_command(spec).map(move |event| (id, event))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freq_formatting() {
        assert_eq!(fmt_freq(31.0), "31");
        assert_eq!(fmt_freq(1000.0), "1k");
        assert_eq!(fmt_freq(16000.0), "16k");
        assert_eq!(fmt_freq(12500.0), "12.5k");
    }
}
