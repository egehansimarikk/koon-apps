//! Downloads the user can watch, pause and cancel: `bootc upgrade` (or
//! `rpm-ostree upgrade`) and `flatpak update`.
//!
//! * The parsers turn the tools' output into [`Progress`].
//! * [`Meter`] turns progress and received network bytes into an amount, a
//!   smoothed speed and a fraction.
//! * [`run`] runs the job. The system upgrade needs root, and a user's process
//!   may not signal root's: `koon-hub --system-upgrade ENGINE` therefore runs
//!   through `pkexec` as the job's supervisor. It takes `pause`, `resume` and
//!   `cancel` on standard input (its end means cancel) and prints one
//!   [`JobEvent`] per line as JSON.

use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::process::Stdio;
use std::time::{Duration, Instant};

use futures::stream::BoxStream;
use futures::{Stream, StreamExt};
use koon_sys::supervise::{Control, JobEvent, JobSpec, Parsed, Phase, Progress, supervise};
use koon_sys::{CommandSpec, OutputStream};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::bootc::{self, Engine};

pub const HELPER_FLAG: &str = "--system-upgrade";
/// How often the speed is measured.
pub const TICK: Duration = Duration::from_millis(500);
/// Weight of the newest sample in the shown speed.
const SMOOTHING: f64 = 0.3;

// --- Parsers -------------------------------------------------------------------

/// Parses a size such as `1.4 GB` or `22.1\u{a0}MB` (SI units).
pub fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ','))?;
    let number: f64 = text[..split].replace(',', ".").parse().ok()?;
    let scale = match text[split..].trim() {
        "B" | "byte" | "bytes" => 1.0,
        "kB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return None,
    };
    Some((number * scale) as u64)
}

/// One line of `bootc upgrade --progress-fd`.
#[derive(Deserialize)]
#[serde(tag = "type")]
enum BootcEvent {
    #[serde(rename_all = "camelCase")]
    ProgressBytes { bytes: u64, bytes_total: u64, steps: u64, steps_total: u64 },
    #[serde(rename_all = "camelCase")]
    ProgressSteps { steps: u64, steps_total: u64 },
    #[serde(other)]
    Other,
}

fn parse_bootc(line: &str) -> Parsed {
    let Ok(event) = serde_json::from_str::<BootcEvent>(line.trim()) else { return parse_ostree(line) };
    let known = |n: u64| (n > 0).then_some(n);
    let progress = match event {
        BootcEvent::ProgressBytes { bytes, bytes_total, steps, steps_total } => Some(Progress {
            phase: Phase::Downloading,
            bytes: Some(bytes),
            total: known(bytes_total),
            steps: known(steps_total).map(|t| (steps, t)),
            percent: None,
        }),
        BootcEvent::ProgressSteps { steps, steps_total } => Some(Progress {
            phase: Phase::Applying,
            steps: known(steps_total).map(|t| (steps, t)),
            ..Progress::default()
        }),
        BootcEvent::Other => None,
    };
    Parsed { progress, hide: true }
}

/// The size in the last parentheses of `line`.
fn size_in_parentheses(line: &str) -> Option<u64> {
    let (_, rest) = line.rsplit_once('(')?;
    parse_size(rest.split(')').next()?)
}

/// The text both image tools print: `layers needed: 5 (412.3 MB)` and
/// `[3/15] Fetching ostree chunk … (22.1 MB)...done`.
fn parse_ostree(line: &str) -> Parsed {
    let line = line.trim();
    let progress = if line.contains("layers needed:") {
        Some(Progress { phase: Phase::Downloading, total: size_in_parentheses(line), ..Progress::default() })
    } else if let Some((counter, rest)) = line.strip_prefix('[').and_then(|l| l.split_once(']')) {
        let steps = counter.split_once('/').and_then(|(n, total)| {
            Some((n.trim().parse::<u64>().ok()?.saturating_sub(1), total.trim().parse().ok()?))
        });
        (steps.is_some() && rest.trim_start().starts_with("Fetching")).then(|| Progress {
            phase: Phase::Downloading,
            steps,
            ..Progress::default()
        })
    } else if ["Importing", "Writing", "Staging", "Checking out", "Deploying", "Queued for next boot"]
        .iter()
        .any(|w| line.starts_with(w))
    {
        Some(Progress { phase: Phase::Applying, ..Progress::default() })
    } else {
        None
    };
    Parsed { progress, hide: false }
}

/// `Updating 2/5…  ███▌  45%  2.3 MB/s  00:10` from `flatpak update` without
/// a terminal; with a single operation the counter is missing.
fn parse_flatpak(line: &str) -> Parsed {
    let line = line.trim();
    let Some(rest) = ["Updating", "Installing"].iter().find_map(|w| line.strip_prefix(w)) else {
        return Parsed::default();
    };
    let mut words = rest.split_whitespace().peekable();
    let steps = words
        .peek()
        .and_then(|w| w.trim_end_matches(['…', '.']).split_once('/'))
        .and_then(|(n, total)| Some((n.parse::<u64>().ok()?.saturating_sub(1), total.parse().ok()?)));
    let percent = words.find_map(|w| w.strip_suffix('%')?.parse::<u8>().ok()).map(|p| p.min(100));
    if steps.is_none() && percent.is_none() {
        return Parsed::default();
    }
    let progress =
        Progress { phase: Phase::Downloading, steps: steps.or(Some((0, 1))), percent, ..Progress::default() };
    Parsed { progress: Some(progress), hide: percent.is_some() }
}

// --- Jobs ----------------------------------------------------------------------

/// Old bootc versions have no `--progress-fd`; the JSON goes to standard error
/// and is told apart by its form.
const BOOTC_SCRIPT: &str = "\
if bootc upgrade --progress-fd 3 --help >/dev/null 2>&1; then
  exec bootc upgrade --progress-fd 3 3>&2
fi
exec bootc upgrade";

pub fn engine_name(engine: Engine) -> &'static str {
    match engine {
        Engine::Bootc => "bootc",
        Engine::RpmOstree => "rpm-ostree",
    }
}

/// The names [`HELPER_FLAG`] accepts.
pub fn parse_engine(name: &str) -> Option<Engine> {
    [Engine::Bootc, Engine::RpmOstree].into_iter().find(|e| engine_name(*e) == name)
}

fn system_job(engine: Engine) -> JobSpec {
    match engine {
        Engine::Bootc => JobSpec::new(CommandSpec::new("sh", &["-c", BOOTC_SCRIPT]), parse_bootc),
        Engine::RpmOstree => {
            let mut job = JobSpec::new(bootc::upgrade_command(engine), parse_ostree);
            // The daemon downloads, not the command.
            job.service = Some("rpm-ostreed.service");
            job.on_cancel = Some(CommandSpec::new("rpm-ostree", &["cancel"]));
            job
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    System(Engine),
    Apps,
}

impl Transfer {
    /// What the log names as the command.
    pub fn command(self) -> CommandSpec {
        match self {
            Self::System(engine) => koon_sys::elevate(bootc::upgrade_command(engine)),
            Self::Apps => flatpak_update_command(),
        }
    }
}

/// Not `--noninteractive`: that mode prints no progress.
pub fn flatpak_update_command() -> CommandSpec {
    CommandSpec::new("flatpak", &["update", "-y"])
}

/// Starts the job; the stream ends after a terminal event.
fn start(transfer: Transfer, control: UnboundedReceiver<Control>) -> BoxStream<'static, JobEvent> {
    match transfer {
        Transfer::Apps => supervise(JobSpec::new(flatpak_update_command(), parse_flatpak), control).boxed(),
        Transfer::System(engine) => {
            let exe = std::env::current_exe().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
            let helper = CommandSpec::new(&exe, &[HELPER_FLAG, engine_name(engine)]);
            let elevated = koon_sys::elevate(helper.clone());
            if elevated == helper {
                supervise(system_job(engine), control).boxed()
            } else {
                remote(elevated, control).boxed()
            }
        }
    }
}

/// The unprivileged side of the helper: passes controls on and reads events.
fn remote(
    spec: CommandSpec,
    mut control: UnboundedReceiver<Control>,
) -> impl Stream<Item = JobEvent> + Send + 'static {
    let (out, events) = unbounded_channel();
    tokio::spawn(async move {
        let child = tokio::process::Command::new(&spec.program)
            .args(&spec.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(err) => {
                let _ = out.send(JobEvent::SpawnFailed(format!("{}: {err}", spec.program)));
                return;
            }
        };
        let mut stdin = child.stdin.take();
        if let Some(pipe) = child.stderr.take() {
            let out = out.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(pipe).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let _ = out.send(JobEvent::Line(OutputStream::Stderr, line));
                }
            });
        }
        let Some(stdout) = child.stdout.take() else { return };
        let mut lines = BufReader::new(stdout).lines();
        let (mut started, mut cancelled, mut open) = (false, false, true);
        let terminal = loop {
            tokio::select! {
                line = lines.next_line() => {
                    let Ok(Some(line)) = line else { break None };
                    match serde_json::from_str::<JobEvent>(&line) {
                        Ok(event) if event.is_terminal() => break Some(event),
                        Ok(event) => {
                            started = true;
                            let _ = out.send(event);
                        }
                        Err(_) => { let _ = out.send(JobEvent::Line(OutputStream::Stdout, line)); }
                    }
                }
                command = control.recv(), if open => {
                    open = command.is_some();
                    let Some(command) = command else { continue };
                    cancelled |= command == Control::Cancel;
                    if let Some(pipe) = &mut stdin {
                        let _ = pipe.write_all(format!("{}\n", control_word(command)).as_bytes()).await;
                        let _ = pipe.flush().await;
                    }
                    if cancelled && !started {
                        // Still asking for the password: end pkexec itself.
                        terminate(child.id());
                    }
                }
                // Nobody listens any more: closing the pipe cancels the job.
                () = out.closed() => { stdin = None; break None; }
            }
        };
        drop(stdin);
        let event = match terminal {
            Some(event) => event,
            None => {
                let code = child.wait().await.ok().and_then(|s| s.code()).unwrap_or(-1);
                if cancelled { JobEvent::Cancelled } else { JobEvent::Exited(code) }
            }
        };
        let _ = out.send(event);
    });
    futures::stream::unfold(events, |mut events| async move { Some((events.recv().await?, events)) })
}

fn terminate(pid: Option<u32>) {
    use rustix::process::{Pid, Signal, kill_process};
    if let Some(pid) = pid.and_then(|p| Pid::from_raw(p.cast_signed())) {
        let _ = kill_process(pid, Signal::TERM);
    }
}

fn control_word(control: Control) -> &'static str {
    match control {
        Control::Pause => "pause",
        Control::Resume => "resume",
        Control::Cancel => "cancel",
    }
}

fn parse_control(line: &str) -> Option<Control> {
    [Control::Pause, Control::Resume, Control::Cancel].into_iter().find(|c| control_word(*c) == line.trim())
}

/// `--system-upgrade`: supervises the upgrade for the hub, as root.
pub async fn serve(engine: Engine) -> Result<(), String> {
    let (tx, rx) = unbounded_channel();
    // A blocking thread: reading a pipe this way needs no runtime support, and
    // the process does not wait for it at the end.
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if let Some(control) = parse_control(&line) {
                let _ = tx.send(control);
            }
        }
        let _ = tx.send(Control::Cancel);
    });
    let mut events = Box::pin(supervise(system_job(engine), rx));
    while let Some(event) = events.next().await {
        let json = serde_json::to_string(&event).map_err(|e| e.to_string())?;
        let mut out = std::io::stdout().lock();
        // If the hub is gone, standard input has ended as well.
        let _ = writeln!(out, "{json}").and_then(|()| out.flush());
    }
    Ok(())
}

/// What a running transfer reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    Event(JobEvent),
    /// Every [`TICK`] while the job runs and is not paused: bytes received by
    /// the active network interfaces since boot.
    Tick(Option<u64>),
}

/// Runs `transfer` and measures the network next to it.
pub fn run(
    transfer: Transfer,
    control: UnboundedReceiver<Control>,
) -> impl Stream<Item = Update> + Send + 'static {
    // Started on the runtime, when first polled.
    measured(futures::stream::once(async move { start(transfer, control) }).flatten().boxed())
}

fn measured(events: BoxStream<'static, JobEvent>) -> impl Stream<Item = Update> + Send + 'static {
    struct State {
        events: BoxStream<'static, JobEvent>,
        ticks: tokio::time::Interval,
        running: bool,
    }
    futures::stream::once(async {
        let mut ticks = tokio::time::interval(TICK);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        State { events, ticks, running: false }
    })
    .flat_map(|state| {
        futures::stream::unfold(state, |mut s| async move {
            tokio::select! {
                event = s.events.next() => {
                    let event = event?;
                    match event {
                        JobEvent::Started | JobEvent::Resumed => {
                            s.running = true;
                            s.ticks.reset();
                        }
                        JobEvent::Paused => s.running = false,
                        _ => {}
                    }
                    Some((Update::Event(event), s))
                }
                _ = s.ticks.tick(), if s.running => {
                    Some((Update::Tick(koon_sys::net::received_bytes()), s))
                }
            }
        })
    })
}

// --- Meter -----------------------------------------------------------------------

/// Amount, speed and progress of one transfer.
#[derive(Debug, Clone)]
pub struct Meter {
    pub transfer: Transfer,
    pub phase: Phase,
    /// The command runs; before that, a password prompt may be open.
    pub started: bool,
    pub paused: bool,
    pub cancelling: bool,
    /// The restart under way after a lost connection.
    pub reconnecting: Option<u32>,
    pub steps: Option<(u64, u64)>,
    percent: Option<u8>,
    /// The tool's own counter in this run of the command.
    bytes: Option<u64>,
    run_total: Option<u64>,
    /// All there is to download. A restarted command only counts what is left.
    grand_total: Option<u64>,
    /// Sizes seen in text output, one per group of layers.
    text_totals: VecDeque<u64>,
    /// Network bytes while downloading, for tools without a counter.
    received: u64,
    last_rx: Option<u64>,
    last_downloaded: u64,
    last_tick: Option<Instant>,
    /// The last tick measured a download; the first one only sets the baseline.
    measuring: bool,
    rate: Option<f64>,
    fraction: f64,
    elapsed: Duration,
}

impl Meter {
    /// `estimate`: the download size known beforehand, if any.
    pub fn new(transfer: Transfer, estimate: Option<u64>) -> Self {
        Self {
            transfer,
            phase: Phase::Preparing,
            started: false,
            paused: false,
            cancelling: false,
            reconnecting: None,
            steps: None,
            percent: None,
            bytes: None,
            run_total: None,
            grand_total: estimate.filter(|e| *e > 0),
            text_totals: VecDeque::new(),
            received: 0,
            last_rx: None,
            last_downloaded: 0,
            last_tick: None,
            measuring: false,
            rate: None,
            fraction: 0.0,
            elapsed: Duration::ZERO,
        }
    }

    pub fn event(&mut self, event: &JobEvent, now: Instant) {
        match event {
            JobEvent::Started => {
                self.started = true;
                self.last_tick = Some(now);
            }
            JobEvent::Progress(progress) => self.progress(progress),
            JobEvent::Paused => {
                self.elapsed += self.last_tick.take().map_or(Duration::ZERO, |t| now - t);
                (self.paused, self.rate, self.last_rx) = (true, None, None);
                // What arrives around a pause is not a speed: measure afresh.
                self.measuring = false;
            }
            JobEvent::Resumed => {
                (self.paused, self.last_tick) = (false, Some(now));
                self.measuring = false;
            }
            JobEvent::Restarting(attempt) => {
                self.reconnecting = Some(*attempt);
                self.measuring = false;
                (self.bytes, self.run_total, self.rate) = (None, None, None);
                self.text_totals.clear();
                // The command starts over; what it counts does not.
                self.phase = Phase::Preparing;
            }
            JobEvent::Line(..) | JobEvent::Exited(_) | JobEvent::Cancelled | JobEvent::SpawnFailed(_) => {}
        }
    }

    fn progress(&mut self, p: &Progress) {
        self.reconnecting = None;
        self.phase = p.phase;
        if p.phase == Phase::Downloading {
            if let Some(bytes) = p.bytes {
                self.bytes = Some(bytes);
                self.run_total = p.total.or(self.run_total);
                self.grand_total = self.grand_total.max(self.run_total);
            } else if let Some(size) = p.total
                && self.bytes.is_none()
            {
                // `layers needed` is printed once per group of layers.
                self.text_totals.push_back(size);
                self.grand_total = self.grand_total.max(Some(self.text_totals.iter().sum()));
            }
        }
        if p.steps.is_some() {
            self.percent = None;
        }
        self.steps = p.steps.or(self.steps);
        self.percent = p.percent.or(self.percent);
        self.advance();
    }

    /// Takes a measurement; `rx` is the received byte count since boot.
    pub fn tick(&mut self, rx: Option<u64>, now: Instant) {
        let Some(last) = self.last_tick.replace(now) else { return };
        let dt = now - last;
        self.elapsed += dt;
        let delta = match (rx, self.last_rx) {
            // An interface that went away makes the sum smaller.
            (Some(rx), Some(last)) => rx.saturating_sub(last),
            _ => 0,
        };
        self.last_rx = rx;
        let downloading = self.phase == Phase::Downloading && !self.paused;
        if downloading {
            self.received += delta;
        }
        let before = self.last_downloaded;
        self.last_downloaded = self.downloaded();
        let baseline = !self.measuring;
        self.measuring = downloading;
        if !downloading || dt.is_zero() {
            self.rate = None;
            return;
        }
        if baseline {
            // What arrived before the first measurement is not a speed.
            self.advance();
            return;
        }
        let bytes = if self.bytes.is_some() { self.last_downloaded.saturating_sub(before) } else { delta };
        let sample = bytes as f64 / dt.as_secs_f64();
        self.rate = Some(self.rate.map_or(sample, |r| r + SMOOTHING * (sample - r)));
        self.advance();
    }

    fn advance(&mut self) {
        let ratio = |part: f64, all: u64| if all > 0 { part / all as f64 } else { 0.0 };
        let by_steps = self.steps.map_or(0.0, |(done, all)| {
            ratio(done as f64 + self.percent.map_or(0.0, |p| f64::from(p) / 100.0), all)
        });
        let by_bytes = self.total().map_or(0.0, |total| ratio(self.downloaded() as f64, total));
        let now = if self.phase != Phase::Downloading {
            self.fraction
        } else if self.bytes.is_some() && self.total().is_some() {
            by_bytes
        } else if self.percent.is_some() {
            by_steps
        } else {
            by_steps.max(by_bytes)
        };
        // Never backwards, and full only once the job is done.
        self.fraction = self.fraction.max(now.min(0.99));
    }

    pub fn downloaded(&self) -> u64 {
        match (self.bytes, self.run_total, self.grand_total) {
            (Some(bytes), Some(run), Some(grand)) => grand - run.min(grand) + bytes,
            (Some(bytes), ..) => bytes,
            (None, ..) => {
                self.received.max(if self.reconnecting.is_some() { self.last_downloaded } else { 0 })
            }
        }
    }

    /// The size to download. Unknown again once more than that arrived.
    pub fn total(&self) -> Option<u64> {
        self.grand_total.filter(|t| self.downloaded() <= *t)
    }

    /// Bytes per second.
    pub fn speed(&self) -> f64 {
        self.rate.unwrap_or(0.0)
    }

    /// From 0 to 0.99; `None` while nothing is known.
    pub fn fraction(&self) -> Option<f64> {
        (self.fraction > 0.0
            || self.steps.is_some()
            || (self.phase == Phase::Downloading && self.total().is_some()))
        .then_some(self.fraction)
    }

    pub fn elapsed(&self) -> Duration {
        self.elapsed
    }

    /// When the meter last measured; `None` while paused or not started.
    #[cfg(test)]
    pub fn last_tick(&self) -> Option<Instant> {
        self.last_tick
    }
}

/// `4.2 MB`, `418 MB` or `1.42 GB`.
pub fn format_bytes(bytes: u64) -> String {
    let mb = bytes as f64 / 1e6;
    if mb >= 999.5 {
        format!("{:.2} GB", mb / 1e3)
    } else if mb >= 9.95 {
        format!("{mb:.0} MB")
    } else {
        format!("{mb:.1} MB")
    }
}

/// `14.6 MB/s`.
pub fn format_speed(bytes_per_second: f64) -> String {
    format!("{:.1} MB/s", bytes_per_second / 1e6)
}

/// `1:23` or `1:02:03`.
pub fn format_elapsed(elapsed: Duration) -> String {
    let s = elapsed.as_secs();
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1_000_000;

    #[test]
    fn bootc_json() {
        let line = r#"{"type":"ProgressBytes","task":"pulling","description":"Pulling Image: x","id":"x",
            "bytesCached":9,"bytes":418000000,"bytesTotal":1420000000,"stepsCached":3,"steps":12,"stepsTotal":40,
            "subtasks":[{"subtask":"ostree_chunk","description":"a","id":"b","bytesCached":0,"bytes":1,"bytesTotal":2}]}"#
            .replace('\n', "");
        let parsed = parse_bootc(&line);
        assert!(parsed.hide);
        let p = parsed.progress.unwrap();
        assert_eq!((p.phase, p.bytes, p.total), (Phase::Downloading, Some(418 * MB), Some(1420 * MB)));
        assert_eq!(p.steps, Some((12, 40)));

        let staging =
            r#"{"type":"ProgressSteps","task":"staging","description":"Deploying Image","id":"staging",
            "stepsCached":0,"steps":1,"stepsTotal":5,"subtasks":[]}"#
                .replace('\n', "");
        assert_eq!(parse_bootc(&staging).progress.unwrap().phase, Phase::Applying);
        let start = parse_bootc(r#"{"type":"Start","version":"1.0"}"#);
        assert!(start.hide && start.progress.is_none());
        assert!(!parse_bootc("No changes in: docker://ghcr.io/x").hide);
    }

    #[test]
    fn image_text() {
        let p = parse_bootc("layers already present: 60; layers needed: 5 (412.3\u{a0}MB)").progress.unwrap();
        assert_eq!((p.phase, p.total), (Phase::Downloading, Some(412_300_000)));
        let p = parse_ostree("[3/15] Fetching ostree chunk 1a2b (22.1 MB)...done").progress.unwrap();
        assert_eq!(p.steps, Some((2, 15)));
        assert_eq!(parse_ostree("Staging deployment...done").progress.unwrap().phase, Phase::Applying);
        assert_eq!(parse_ostree("[warn] something").progress, None);
    }

    #[test]
    fn flatpak_text() {
        let p = parse_flatpak("Updating 2/5… ████▌                45%  2.3 MB/s  00:10");
        assert!(p.hide);
        let p = p.progress.unwrap();
        assert_eq!((p.steps, p.percent), (Some((1, 5)), Some(45)));
        let p = parse_flatpak("Updating… ██ 7%").progress.unwrap();
        assert_eq!((p.steps, p.percent), (Some((0, 1)), Some(7)));
        for line in ["Looking for updates…", "Updates complete.", "Updating appstream data", ""] {
            assert_eq!(parse_flatpak(line), Parsed::default(), "{line}");
        }
    }

    struct Clock(Meter, Instant, u64);

    impl Clock {
        fn new(transfer: Transfer, estimate: Option<u64>) -> Self {
            let now = Instant::now();
            let mut meter = Meter::new(transfer, estimate);
            meter.event(&JobEvent::Started, now);
            meter.tick(Some(1_000), now);
            Self(meter, now, 1_000)
        }
        fn event(&mut self, event: JobEvent) {
            self.0.event(&event, self.1);
        }
        fn downloading(&mut self, bytes: Option<u64>, total: Option<u64>) {
            let p = Progress { phase: Phase::Downloading, bytes, total, ..Progress::default() };
            self.event(JobEvent::Progress(p));
        }
        /// Half a second passes and `rx` bytes arrive.
        fn tick(&mut self, rx: u64) {
            self.1 += TICK;
            self.2 += rx;
            self.0.tick(Some(self.2), self.1);
        }
    }

    const OS: Transfer = Transfer::System(Engine::Bootc);

    #[test]
    fn meter_smooths_the_tools_counter() {
        let mut c = Clock::new(OS, None);
        c.tick(50 * MB);
        assert_eq!((c.0.downloaded(), c.0.fraction()), (0, None), "other traffic before the download");
        for n in 1..=20 {
            c.downloading(Some(n * 5 * MB), Some(1_000 * MB));
            c.tick(99 * MB);
        }
        assert_eq!(c.0.downloaded(), 100 * MB);
        assert_eq!(c.0.total(), Some(1_000 * MB));
        assert!((c.0.speed() - 10e6).abs() < 1e5, "{}", c.0.speed());
        assert!((c.0.fraction().unwrap() - 0.1).abs() < 1e-9);

        // One slow sample moves the speed, but not all the way.
        c.tick(0);
        assert!(c.0.speed() > 6e6 && c.0.speed() < 8e6);

        c.event(JobEvent::Progress(Progress { phase: Phase::Applying, ..Progress::default() }));
        c.tick(0);
        assert_eq!(c.0.speed(), 0.0);
    }

    #[test]
    fn meter_falls_back_to_the_network() {
        let mut c = Clock::new(Transfer::System(Engine::RpmOstree), None);
        c.downloading(None, Some(300 * MB));
        c.downloading(None, Some(100 * MB));
        for _ in 0..10 {
            c.tick(4 * MB);
        }
        assert_eq!((c.0.downloaded(), c.0.total()), (40 * MB, Some(400 * MB)));
        assert!((c.0.speed() - 8e6).abs() < 1.0);
        // The estimate was too low: show only what arrived.
        c.tick(500 * MB);
        assert_eq!(c.0.total(), None);
    }

    #[test]
    fn pausing_stops_clock_and_speed() {
        let mut c = Clock::new(OS, None);
        c.downloading(Some(5 * MB), Some(100 * MB));
        c.tick(0);
        c.event(JobEvent::Paused);
        assert!(c.0.paused);
        assert_eq!(c.0.speed(), 0.0);
        let elapsed = c.0.elapsed();
        c.1 += Duration::from_secs(600);
        c.event(JobEvent::Resumed);
        assert_eq!(c.0.elapsed(), elapsed);
        // Output held back by the pause arrives at once: not a speed.
        c.downloading(Some(40 * MB), Some(100 * MB));
        c.tick(700 * MB);
        assert_eq!(c.0.elapsed(), elapsed + TICK);
        assert_eq!(c.0.speed(), 0.0, "the first measurement after a pause is the baseline");
        c.downloading(Some(45 * MB), Some(100 * MB));
        c.tick(0);
        assert!((c.0.speed() - 10e6).abs() < 1.0, "{}", c.0.speed());
    }

    #[test]
    fn a_restarted_download_keeps_its_amount() {
        let mut c = Clock::new(OS, None);
        c.downloading(Some(60 * MB), Some(100 * MB));
        c.tick(0);
        c.event(JobEvent::Restarting(1));
        assert_eq!(c.0.reconnecting, Some(1));
        assert_eq!(c.0.downloaded(), 60 * MB);
        // 50 MB of finished layers are kept, 50 MB are left.
        c.downloading(Some(0), Some(50 * MB));
        assert_eq!((c.0.downloaded(), c.0.total()), (50 * MB, Some(100 * MB)));
        assert!((c.0.fraction().unwrap() - 0.6).abs() < 1e-9, "the bar never goes back");
        assert_eq!(c.0.reconnecting, None);
    }

    #[test]
    fn flatpak_progress_is_per_package() {
        let mut c = Clock::new(Transfer::Apps, Some(200 * MB));
        c.event(JobEvent::Progress(parse_flatpak("Updating 2/4… █ 50%").progress.unwrap()));
        c.tick(MB);
        assert!((c.0.fraction().unwrap() - 0.375).abs() < 1e-9);
        assert_eq!((c.0.downloaded(), c.0.total()), (MB, Some(200 * MB)));
        c.event(JobEvent::Progress(parse_flatpak("Updating 3/4…").progress.unwrap()));
        assert!((c.0.fraction().unwrap() - 0.5).abs() < 1e-9);
    }

    #[test]
    fn formats() {
        assert_eq!(format_bytes(0), "0.0 MB");
        assert_eq!(format_bytes(4_230_000), "4.2 MB");
        assert_eq!(format_bytes(418 * MB), "418 MB");
        assert_eq!(format_bytes(999_700_000), "1.00 GB");
        assert_eq!(format_bytes(1_420 * MB), "1.42 GB");
        assert_eq!(format_speed(14.6e6), "14.6 MB/s");
        assert_eq!(format_speed(0.0), "0.0 MB/s");
        assert_eq!(format_elapsed(Duration::from_secs(83)), "1:23");
        assert_eq!(format_elapsed(Duration::from_secs(3723)), "1:02:03");
    }

    #[test]
    fn helper_protocol() {
        for control in [Control::Pause, Control::Resume, Control::Cancel] {
            assert_eq!(parse_control(&format!("{}\n", control_word(control))), Some(control));
        }
        assert_eq!(parse_control("rm"), None);
        assert_eq!(parse_engine("rpm-ostree"), Some(Engine::RpmOstree));
        assert_eq!(parse_engine("bootc; reboot"), None);
    }

    /// A stand-in for the helper: waits for `pause`, `resume`, `cancel`.
    #[tokio::test]
    async fn remote_passes_controls_and_events() {
        let script = r#"echo '"started"'; while read -r c; do case $c in
            pause) echo '"paused"';; resume) echo '"resumed"';; cancel) echo '"cancelled"'; exit 0;; esac; done"#;
        let (tx, rx) = unbounded_channel();
        let mut events = Box::pin(remote(CommandSpec::new("sh", &["-c", script]), rx));
        assert_eq!(events.next().await, Some(JobEvent::Started));
        for (control, event) in [
            (Control::Pause, JobEvent::Paused),
            (Control::Resume, JobEvent::Resumed),
            (Control::Cancel, JobEvent::Cancelled),
        ] {
            tx.send(control).unwrap();
            assert_eq!(events.next().await, Some(event));
        }
        assert_eq!(events.next().await, None);
    }

    #[tokio::test]
    async fn a_closed_password_prompt_is_reported() {
        let (_tx, rx) = unbounded_channel();
        let events: Vec<_> = remote(CommandSpec::new("sh", &["-c", "exit 126"]), rx).collect().await;
        assert_eq!(events, [JobEvent::Exited(126)]);

        // Cancelled while the prompt is open.
        let (tx, rx) = unbounded_channel();
        tx.send(Control::Cancel).unwrap();
        let events: Vec<_> = remote(CommandSpec::new("sleep", &["60"]), rx).collect().await;
        assert_eq!(events, [JobEvent::Cancelled]);
    }
}
