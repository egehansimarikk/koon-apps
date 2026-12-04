//! koon-perf: live telemetry, power profiles and GPU mode switching.

use std::time::Duration;

use iced::widget::{column, container, progress_bar, row, scrollable, space, text};
use iced::{Alignment, Element, Length, Subscription, Task, Theme};
use koon_ipc::{GpuMode, PerfHandle, PerfState, PowerProfile};
use koon_ui::theme::{self, spacing};
use koon_ui::typography::{body, caption, metric, title};
use koon_ui::{BadgeKind, banner, glass_card_with, segmented, sparkline, spinner, status_badge};

use crate::backend::{self, BackendError, GpuInfo, PowerInfo, PowerSource, Tools};
use crate::telemetry::{GpuTelemetry, HISTORY_LEN, History, Sampler, Snapshot};

const SAMPLE_INTERVAL: Duration = Duration::from_millis(1500);
const CONTROLS_INTERVAL: Duration = Duration::from_secs(10);
const SPINNER_INTERVAL: Duration = Duration::from_millis(90);
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

#[derive(Debug, Clone)]
enum Load<T> {
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> Load<T> {
    fn ready(&self) -> Option<&T> {
        match self {
            Self::Ready(v) => Some(v),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    /// The Kōon accent palette changed (koon-wall).
    Accent(koon_ui::ThemePalette),
    IpcReady(PerfHandle),
    Tick,
    Sampled(Box<Snapshot>),
    RefreshControls,
    PowerLoaded(Result<PowerInfo, BackendError>),
    SetProfile(PowerProfile),
    ProfileSet(Result<PowerInfo, BackendError>),
    GpuLoaded(Result<GpuInfo, BackendError>),
    SetGpuMode(GpuMode),
    GpuModeSet(Result<GpuInfo, BackendError>),
    DismissGpuBanner,
    DismissError,
    Spin,
    Published,
}

pub struct App {
    accent: koon_ui::Accent,
    ipc: PerfHandle,
    tools: Tools,
    sampler: Sampler,
    sampling: bool,
    snapshot: Option<Snapshot>,
    cpu_history: History,
    mem_history: History,
    gpu_history: History,
    power: Load<PowerInfo>,
    power_switching: Option<PowerProfile>,
    gpu: Load<GpuInfo>,
    gpu_switching: Option<GpuMode>,
    gpu_banner_dismissed: bool,
    error: Option<String>,
    spin: usize,
}

impl App {
    pub fn new() -> (Self, Task<Message>) {
        let tools = Tools::detect();
        let sampler = Sampler::new(tools.nvidia_smi);
        let app = Self {
            accent: koon_ui::Accent::load(),
            ipc: PerfHandle::disabled(),
            tools,
            sampler: sampler.clone(),
            sampling: true,
            snapshot: None,
            cpu_history: History::default(),
            mem_history: History::default(),
            gpu_history: History::default(),
            power: Load::Loading,
            power_switching: None,
            gpu: if tools.supergfxctl {
                Load::Loading
            } else {
                Load::Failed("supergfxctl is not installed".into())
            },
            gpu_switching: None,
            gpu_banner_dismissed: false,
            error: None,
            spin: 0,
        };

        let mut boot = vec![
            Task::perform(PerfHandle::serve(PerfState::default()), Message::IpcReady),
            Task::perform(sampler.sample(), |s| Message::Sampled(Box::new(s))),
            Task::perform(backend::power_state(), Message::PowerLoaded),
        ];
        if tools.supergfxctl {
            boot.push(Task::perform(backend::gpu_state(), Message::GpuLoaded));
        }
        (app, Task::batch(boot))
    }

    pub fn theme(&self) -> Theme {
        self.accent.theme()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![
            iced::time::every(SAMPLE_INTERVAL).map(|_| Message::Tick),
            iced::time::every(CONTROLS_INTERVAL).map(|_| Message::RefreshControls),
        ];
        if self.power_switching.is_some() || self.gpu_switching.is_some() {
            subs.push(iced::time::every(SPINNER_INTERVAL).map(|_| Message::Spin));
        }
        subs.push(koon_ui::accent_subscription().map(Message::Accent));
        Subscription::batch(subs)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Accent(palette) => {
                self.accent.apply(palette);
                Task::none()
            }
            Message::IpcReady(handle) => {
                self.ipc = handle;
                Task::batch([self.publish_profile(), self.publish_gpu()])
            }
            Message::Tick => {
                if self.sampling {
                    return Task::none();
                }
                self.sampling = true;
                Task::perform(self.sampler.clone().sample(), |s| Message::Sampled(Box::new(s)))
            }
            Message::Sampled(snapshot) => {
                self.sampling = false;
                self.cpu_history.push(snapshot.cpu_usage);
                self.mem_history.push(snapshot.mem_percent());
                let gpu_util = match &snapshot.gpu {
                    GpuTelemetry::Ready(gpus) => gpus.first().and_then(|g| g.utilization),
                    _ => None,
                };
                self.gpu_history.push(gpu_util.unwrap_or(0.0));
                self.snapshot = Some(*snapshot);
                Task::none()
            }
            Message::RefreshControls => {
                let mut tasks = Vec::new();
                if self.power_switching.is_none() {
                    tasks.push(Task::perform(backend::power_state(), Message::PowerLoaded));
                }
                if self.tools.supergfxctl && self.gpu_switching.is_none() {
                    tasks.push(Task::perform(backend::gpu_state(), Message::GpuLoaded));
                }
                Task::batch(tasks)
            }
            Message::PowerLoaded(result) => {
                if self.power_switching.is_some() {
                    return Task::none();
                }
                self.power = match result {
                    Ok(info) => Load::Ready(info),
                    Err(err) => Load::Failed(err.to_string()),
                };
                self.publish_profile()
            }
            Message::SetProfile(profile) => {
                if let Load::Ready(info) = &mut self.power {
                    // Optimistic update; confirmed or reverted by ProfileSet.
                    info.active = profile;
                }
                self.power_switching = Some(profile);
                Task::perform(backend::set_power_profile(profile), Message::ProfileSet)
            }
            Message::ProfileSet(result) => {
                self.power_switching = None;
                match result {
                    Ok(info) => {
                        self.power = Load::Ready(info);
                        self.publish_profile()
                    }
                    Err(err) => {
                        self.error = Some(format!("Couldn't change power profile: {err}"));
                        Task::perform(backend::power_state(), Message::PowerLoaded)
                    }
                }
            }
            Message::GpuLoaded(result) => {
                if self.gpu_switching.is_some() {
                    return Task::none();
                }
                self.set_gpu(result.map_err(|e| e.to_string()));
                self.publish_gpu()
            }
            Message::SetGpuMode(mode) => {
                self.gpu_switching = Some(mode);
                Task::perform(backend::set_gpu_mode(mode), Message::GpuModeSet)
            }
            Message::GpuModeSet(result) => {
                self.gpu_switching = None;
                match result {
                    Ok(info) => {
                        self.gpu_banner_dismissed = false;
                        self.set_gpu(Ok(info));
                        self.publish_gpu()
                    }
                    Err(err) => {
                        self.error = Some(format!("Couldn't switch GPU mode: {err}"));
                        Task::perform(backend::gpu_state(), Message::GpuLoaded)
                    }
                }
            }
            Message::DismissGpuBanner => {
                self.gpu_banner_dismissed = true;
                Task::none()
            }
            Message::DismissError => {
                self.error = None;
                Task::none()
            }
            Message::Spin => {
                self.spin = self.spin.wrapping_add(1);
                Task::none()
            }
            Message::Published => Task::none(),
        }
    }

    fn set_gpu(&mut self, result: Result<GpuInfo, String>) {
        // Re-show the banner whenever the required action changes.
        if let (Some(old), Ok(new)) = (self.gpu.ready(), &result)
            && old.pending_action != new.pending_action
        {
            self.gpu_banner_dismissed = false;
        }
        self.gpu = match result {
            Ok(info) => Load::Ready(info),
            Err(err) => Load::Failed(err),
        };
    }

    fn publish_profile(&self) -> Task<Message> {
        let Some(info) = self.power.ready() else { return Task::none() };
        let (ipc, profile) = (self.ipc.clone(), info.active);
        Task::perform(async move { ipc.publish_profile(profile).await }, |()| Message::Published)
    }

    fn publish_gpu(&self) -> Task<Message> {
        let Some(info) = self.gpu.ready() else { return Task::none() };
        let (ipc, mode, required) = (self.ipc.clone(), info.target_mode(), info.pending_action.is_required());
        Task::perform(async move { ipc.publish_gpu_mode(mode, required).await }, |()| Message::Published)
    }

    // -----------------------------------------------------------------------
    // View
    // -----------------------------------------------------------------------

    pub fn view(&self) -> Element<'_, Message> {
        let ipc_badge = if self.ipc.is_active() {
            status_badge(BadgeKind::Ok, "Panel link")
        } else {
            status_badge(BadgeKind::Idle, "IPC offline")
        };
        let header = row![
            column![title("Performance"), caption("Telemetry, power profiles and graphics mode")].spacing(2),
            space::horizontal(),
            ipc_badge,
        ]
        .align_y(Alignment::Center);

        let mut page = column![header].spacing(spacing::LG);

        if let Some(err) = &self.error {
            page = page.push(banner(BadgeKind::Err, err.as_str(), Some(Message::DismissError)));
        }
        if let Some(info) = self.gpu.ready()
            && info.pending_action.is_required()
            && !self.gpu_banner_dismissed
        {
            page = page.push(banner(
                BadgeKind::Warn,
                info.pending_action.message(info.target_mode()),
                Some(Message::DismissGpuBanner),
            ));
        }

        page = page
            .push(
                row![self.cpu_card(), self.memory_card(), self.gpu_card()]
                    .spacing(spacing::LG)
                    .height(Length::Shrink),
            )
            .push(row![self.power_card(), self.gpu_mode_card()].spacing(spacing::LG));

        scrollable(container(page).padding(spacing::XL).width(Length::Fill))
            .style(theme::scrollbar)
            .height(Length::Fill)
            .into()
    }

    fn cpu_card(&self) -> Element<'_, Message> {
        let Some(s) = &self.snapshot else { return loading_card("CPU") };
        let usage = s.cpu_usage;
        let temp = s.cpu_temp_c.map_or("— °C".to_owned(), |t| format!("{t:.0} °C"));
        let content = column![
            caption(if s.cpu_brand.is_empty() { "Processor" } else { s.cpu_brand.as_str() }),
            row![metric(format!("{usage:.0}%")), space::horizontal(), body(temp)].align_y(Alignment::Center),
            meter(usage),
            row![
                caption(format!("{:.2} GHz avg", s.cpu_freq_mhz as f64 / 1000.0)),
                space::horizontal(),
                caption(format!("{} threads", s.per_core.len())),
            ],
            sparkline(self.cpu_history.values(), 100.0, HISTORY_LEN, None),
        ]
        .spacing(spacing::SM);
        glass_card_with("CPU", Some(load_badge(usage)), content)
    }

    fn memory_card(&self) -> Element<'_, Message> {
        let Some(s) = &self.snapshot else { return loading_card("Memory") };
        let pct = s.mem_percent();
        let swap = if s.swap_total > 0 {
            format!("Swap {:.1} / {:.1} GiB", s.swap_used as f64 / GIB, s.swap_total as f64 / GIB)
        } else {
            "No swap".to_owned()
        };
        let content = column![
            caption("RAM in use"),
            metric(format!("{:.1} / {:.1} GiB", s.mem_used as f64 / GIB, s.mem_total as f64 / GIB)),
            meter(pct),
            row![caption(swap), space::horizontal(), caption(format!("{pct:.0}%"))],
            sparkline(self.mem_history.values(), 100.0, HISTORY_LEN, theme::SUCCESS),
        ]
        .spacing(spacing::SM);
        glass_card_with("Memory", Some(load_badge(pct)), content)
    }

    fn gpu_card(&self) -> Element<'_, Message> {
        let Some(s) = &self.snapshot else { return loading_card("GPU") };
        let (badge, content): (Element<'_, Message>, Element<'_, Message>) = match &s.gpu {
            GpuTelemetry::NotPresent => (
                status_badge(BadgeKind::Idle, "N/A"),
                caption("No NVIDIA GPU detected (nvidia-smi not found).").into(),
            ),
            GpuTelemetry::Sleeping => (
                status_badge(BadgeKind::Ok, "Sleeping"),
                column![
                    caption("NVIDIA dGPU"),
                    metric("Idle"),
                    caption("The dGPU is runtime-suspended; polling paused to save power."),
                ]
                .spacing(spacing::SM)
                .into(),
            ),
            GpuTelemetry::Error(err) => {
                (status_badge(BadgeKind::Warn, "Unavailable"), caption(err.as_str()).into())
            }
            GpuTelemetry::Ready(gpus) => {
                let primary_util = gpus.first().and_then(|g| g.utilization).unwrap_or(0.0);
                let mut col = column![].spacing(spacing::SM);
                for gpu in gpus {
                    let util = gpu.utilization.unwrap_or(0.0);
                    let temp = gpu.temperature_c.map_or("— °C".to_owned(), |t| format!("{t:.0} °C"));
                    let vram = match (gpu.memory_used_mib, gpu.memory_total_mib) {
                        (Some(u), Some(t)) => format!("VRAM {:.1} / {:.1} GiB", u / 1024.0, t / 1024.0),
                        _ => "VRAM —".to_owned(),
                    };
                    col = col
                        .push(caption(gpu.name.as_str()))
                        .push(
                            row![metric(format!("{util:.0}%")), space::horizontal(), body(temp)]
                                .align_y(Alignment::Center),
                        )
                        .push(meter(util))
                        .push(caption(vram))
                        .push(meter(gpu.memory_percent().unwrap_or(0.0)));
                }
                col = col.push(sparkline(self.gpu_history.values(), 100.0, HISTORY_LEN, theme::WARNING));
                (load_badge(primary_util), col.into())
            }
        };
        glass_card_with("GPU", Some(badge), content)
    }

    fn power_card(&self) -> Element<'_, Message> {
        let (badge, content): (Element<'_, Message>, Element<'_, Message>) = match &self.power {
            Load::Loading => {
                (status_badge(BadgeKind::Idle, "Loading"), caption("Reading power profile…").into())
            }
            Load::Failed(err) => (
                status_badge(BadgeKind::Err, "Unavailable"),
                column![
                    body("Power profiles are not available."),
                    caption(err.as_str()),
                    caption("Install power-profiles-daemon or tuned-ppd."),
                ]
                .spacing(spacing::XS)
                .into(),
            ),
            Load::Ready(info) => {
                let options: Vec<(PowerProfile, &'static str)> =
                    info.available.iter().map(|p| (*p, p.label())).collect();
                let mut col = column![segmented(
                    &options,
                    Some(info.active),
                    self.power_switching.is_none(),
                    Message::SetProfile,
                )]
                .spacing(spacing::SM);

                let description = match self.power_switching {
                    Some(p) => format!("{} Switching to {}…", spinner(self.spin), p.label()),
                    None => profile_description(info.active).to_owned(),
                };
                col = col.push(caption(description));
                if let Some(reason) = &info.degraded {
                    col = col.push(
                        text(format!("Performance is degraded: {reason}")).size(12).color(theme::WARNING),
                    );
                }
                let source = match info.source {
                    PowerSource::DBus => "via D-Bus",
                    PowerSource::Cli => "via powerprofilesctl",
                };
                (status_badge(BadgeKind::Info, format!("{} · {source}", info.active.label())), col.into())
            }
        };
        glass_card_with("Power Profile", Some(badge), content)
    }

    fn gpu_mode_card(&self) -> Element<'_, Message> {
        let (badge, content): (Element<'_, Message>, Element<'_, Message>) = match &self.gpu {
            Load::Loading => {
                (status_badge(BadgeKind::Idle, "Loading"), caption("Reading graphics mode…").into())
            }
            Load::Failed(err) => (
                status_badge(BadgeKind::Idle, "Unavailable"),
                column![
                    body("GPU mode switching is not available."),
                    caption(err.as_str()),
                    caption("Requires supergfxctl / supergfxd on hybrid-graphics laptops."),
                ]
                .spacing(spacing::XS)
                .into(),
            ),
            Load::Ready(info) => {
                let options: Vec<(GpuMode, &'static str)> =
                    info.supported.iter().map(|m| (*m, m.label())).collect();
                let selected = self.gpu_switching.unwrap_or(info.target_mode());
                let status = match self.gpu_switching {
                    Some(m) => format!(
                        "{} Switching to {} — this can take a few seconds…",
                        spinner(self.spin),
                        m.label()
                    ),
                    None if info.pending_action.is_required() => {
                        info.pending_action.message(info.target_mode())
                    }
                    None => gpu_mode_description(info.mode).to_owned(),
                };
                let content = column![
                    segmented(&options, Some(selected), self.gpu_switching.is_none(), Message::SetGpuMode),
                    caption(status),
                ]
                .spacing(spacing::SM);
                let badge = if info.pending_action.is_required() {
                    status_badge(BadgeKind::Warn, format!("{} · pending", info.target_mode().label()))
                } else {
                    status_badge(BadgeKind::Ok, info.mode.label())
                };
                (badge, content.into())
            }
        };
        glass_card_with("Graphics Mode", Some(badge), content)
    }
}

fn meter<'a>(percent: f32) -> Element<'a, Message> {
    progress_bar(0.0..=100.0, percent.clamp(0.0, 100.0)).girth(6).style(theme::load_meter(percent)).into()
}

fn load_badge<'a>(percent: f32) -> Element<'a, Message> {
    let kind = if percent >= 90.0 {
        BadgeKind::Err
    } else if percent >= 70.0 {
        BadgeKind::Warn
    } else {
        BadgeKind::Ok
    };
    status_badge(kind, format!("{percent:.0}%"))
}

fn loading_card<'a>(name: &'a str) -> Element<'a, Message> {
    glass_card_with(name, Some(status_badge(BadgeKind::Idle, "…")), caption("Sampling…"))
}

fn profile_description(profile: PowerProfile) -> &'static str {
    match profile {
        PowerProfile::PowerSaver => "Lower clocks and brightness for maximum battery life.",
        PowerProfile::Balanced => "Balances performance and power use. Recommended.",
        PowerProfile::Performance => "Maximum performance; higher power draw and fan noise.",
    }
}

fn gpu_mode_description(mode: GpuMode) -> &'static str {
    match mode {
        GpuMode::Integrated => "dGPU is powered off. Best battery life.",
        GpuMode::Hybrid => "iGPU drives the desktop; dGPU wakes on demand (PRIME offload).",
        GpuMode::Dedicated => "dGPU drives the display through the MUX. Best performance.",
        GpuMode::Vfio => "dGPU is bound to vfio-pci for VM passthrough.",
        GpuMode::AsusEgpu => "External GPU is active.",
        GpuMode::NvidiaNoModeset => "NVIDIA driver loaded without modesetting.",
        GpuMode::Unknown => "Graphics mode could not be determined.",
    }
}
