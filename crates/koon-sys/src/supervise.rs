//! Long downloads (`bootc upgrade`, `flatpak update`) as jobs that can be
//! paused, resumed and cancelled.
//!
//! The command runs in its own process group. Pausing sends `SIGSTOP` to the
//! group and to descendants that left it, resuming sends `SIGCONT`, and
//! cancelling sends `SIGTERM` (then `SIGKILL` if it does not exit). Nothing is
//! deleted on cancel: ostree and Flatpak guard their repositories with
//! `flock`, which the kernel drops with the process, and they keep finished
//! layers for the next run.
//!
//! Servers close connections that are silent for long. When a job that was
//! paused fails afterwards, or stays silent in the middle of a download, the
//! same command starts again and continues with the layers it already has.

use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::time::Duration;

use futures::Stream;
use rustix::process::{Pid, Signal, kill_process, kill_process_group};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::Instant;
use tracing::{debug, warn};

use crate::cmd::{CommandSpec, OutputStream, SysError};

/// Restarts after a connection was lost to a pause.
pub const MAX_RESTARTS: u32 = 3;
const RESTART_DELAY: Duration = Duration::from_secs(2);
/// Output still in the pipes after the command exited.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
/// Longer "lines" are cut; progress bars without line ends stay bounded.
const MAX_SEGMENT: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    Pause,
    Resume,
    Cancel,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Looking for updates, or reading what to fetch.
    #[default]
    Preparing,
    Downloading,
    /// Everything is here; it is being unpacked and deployed.
    Applying,
}

/// What one line of output says about the download. Unknown fields stay
/// `None`; the receiver keeps what it knew.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub phase: Phase,
    /// Bytes fetched so far by this run.
    pub bytes: Option<u64>,
    /// Bytes this run has to fetch.
    pub total: Option<u64>,
    /// Current and total layers or packages.
    pub steps: Option<(u64, u64)>,
    /// Progress within the current step.
    pub percent: Option<u8>,
}

/// What to do with one line of output.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parsed {
    pub progress: Option<Progress>,
    /// Keep the line out of the log: it only repeats the progress.
    pub hide: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobEvent {
    /// The command runs (once per job, also if it is restarted).
    Started,
    Line(OutputStream, String),
    Progress(Progress),
    Paused,
    Resumed,
    /// The connection did not survive a pause; the command runs again.
    Restarting(u32),
    /// Terminal: the exit code (`-1` if killed by a signal).
    Exited(i32),
    /// Terminal: stopped by [`Control::Cancel`].
    Cancelled,
    /// Terminal: the command could not be started.
    SpawnFailed(String),
}

impl JobEvent {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Exited(_) | Self::Cancelled | Self::SpawnFailed(_))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// From `SIGTERM` to `SIGKILL`.
    pub grace: Duration,
    /// A pause this long may have cost the connection ...
    pub long_pause: Duration,
    /// ... so this much silence afterwards counts as a lost one.
    pub stall: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            grace: Duration::from_secs(10),
            long_pause: Duration::from_secs(30),
            stall: Duration::from_secs(60),
        }
    }
}

/// One supervised command.
#[derive(Debug, Clone)]
pub struct JobSpec {
    pub command: CommandSpec,
    pub parse: fn(&str) -> Parsed,
    /// A systemd service that does the work on the command's behalf
    /// (`rpm-ostreed.service`). It is paused along with the command.
    pub service: Option<&'static str>,
    /// Run on cancel, for work that outlives the command (`rpm-ostree cancel`).
    pub on_cancel: Option<CommandSpec>,
    pub timing: Timing,
}

impl JobSpec {
    pub fn new(command: CommandSpec, parse: fn(&str) -> Parsed) -> Self {
        Self { command, parse, service: None, on_cancel: None, timing: Timing::default() }
    }
}

/// Starts `spec` once the stream is first polled (inside a tokio runtime).
/// The stream ends after one terminal event. Dropping it cancels the job.
pub fn supervise(
    spec: JobSpec,
    control: UnboundedReceiver<Control>,
) -> impl Stream<Item = JobEvent> + Send + 'static {
    enum State {
        Start(Box<JobSpec>, UnboundedReceiver<Control>),
        Running(UnboundedReceiver<JobEvent>),
    }
    futures::stream::unfold(State::Start(Box::new(spec), control), |state| async move {
        let mut events = match state {
            State::Start(spec, control) => {
                let (out, events) = unbounded_channel();
                tokio::spawn(
                    async move { Supervisor { spec: *spec, control, out, started: false }.run().await },
                );
                events
            }
            State::Running(events) => events,
        };
        let event = events.recv().await?;
        Some((event, State::Running(events)))
    })
}

struct Supervisor {
    spec: JobSpec,
    control: UnboundedReceiver<Control>,
    out: UnboundedSender<JobEvent>,
    started: bool,
}

/// How one run of the command ended.
enum End {
    Exited(i32),
    Cancelled,
    /// Silent after a long pause; already killed.
    Stalled,
    SpawnFailed(String),
}

impl Supervisor {
    fn send(&self, event: JobEvent) {
        let _ = self.out.send(event);
    }

    async fn run(mut self) {
        let (mut was_paused, mut restarts) = (false, 0);
        let last = loop {
            let end = self.run_once(&mut was_paused).await;
            let lost = match &end {
                End::Stalled => true,
                // 126 and 127: not started at all. Trying again changes nothing.
                End::Exited(code) => was_paused && !matches!(code, 0 | 126 | 127),
                End::Cancelled | End::SpawnFailed(_) => false,
            };
            if lost && restarts < MAX_RESTARTS {
                restarts += 1;
                self.send(JobEvent::Restarting(restarts));
                if self.cancelled_within(RESTART_DELAY).await {
                    break JobEvent::Cancelled;
                }
                continue;
            }
            break match end {
                End::Exited(code) => JobEvent::Exited(code),
                End::Stalled => JobEvent::Exited(-1),
                End::Cancelled => JobEvent::Cancelled,
                End::SpawnFailed(err) => JobEvent::SpawnFailed(err),
            };
        };
        self.send(last);
    }

    /// Waits between two runs; `true` if the user gave up meanwhile.
    async fn cancelled_within(&mut self, delay: Duration) -> bool {
        let sleep = tokio::time::sleep(delay);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                () = &mut sleep => return false,
                () = self.out.closed() => return true,
                control = self.control.recv() => match control {
                    Some(Control::Cancel) => return true,
                    Some(_) => {}
                    None => { (&mut sleep).await; return false; }
                },
            }
        }
    }

    async fn run_once(&mut self, was_paused: &mut bool) -> End {
        let spec = self.spec.command.clone();
        debug!("supervising {}", spec.display());
        let spawned = Command::new(&spec.program)
            .args(&spec.args)
            // UTF-8, or tools replace the "…" their progress lines contain.
            .env("LC_ALL", "C.UTF-8")
            .env("TERM", "dumb")
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return End::SpawnFailed(SysError::NotFound(spec.program.clone()).to_string());
            }
            Err(err) => return End::SpawnFailed(format!("failed to start `{}`: {err}", spec.program)),
        };
        let Some(pid) = child.id() else { return End::SpawnFailed("the process has no PID".into()) };
        if !std::mem::replace(&mut self.started, true) {
            self.send(JobEvent::Started);
        }

        let (lines_tx, mut lines) = unbounded_channel();
        if let Some(pipe) = child.stdout.take() {
            tokio::spawn(read_segments(pipe, OutputStream::Stdout, lines_tx.clone()));
        }
        if let Some(pipe) = child.stderr.take() {
            tokio::spawn(read_segments(pipe, OutputStream::Stderr, lines_tx));
        }

        let timing = self.spec.timing;
        let mut paused_at: Option<Instant> = None;
        let mut kill_at: Option<Instant> = None;
        let mut stalled_at: Option<Instant> = None;
        let (mut cancelled, mut stalled) = (false, false);
        // Silence only means something for tools that report their progress.
        let mut downloading = false;
        let mut control_open = true;

        let status = loop {
            let mut command = None;
            tokio::select! {
                status = child.wait() => break status,
                Some((stream, text)) = lines.recv() => {
                    stalled_at = None;
                    if let Some(now) = self.output(stream, text) {
                        downloading = now;
                    }
                }
                control = self.control.recv(), if control_open => {
                    command = control;
                    control_open = control.is_some();
                }
                // Nobody listens any more.
                () = self.out.closed(), if !cancelled => command = Some(Control::Cancel),
                () = sleep_until(kill_at), if kill_at.is_some() => {
                    warn!("`{}` ignored SIGTERM", self.spec.command.program);
                    self.signal(pid, Signal::KILL).await;
                    kill_at = None;
                }
                () = sleep_until(stalled_at), if stalled_at.is_some() => {
                    stalled_at = None;
                    stalled = true;
                    self.signal(pid, Signal::TERM).await;
                    kill_at = Some(Instant::now() + timing.grace);
                }
            }
            match command {
                Some(Control::Pause) if paused_at.is_none() && !cancelled && !stalled => {
                    self.signal(pid, Signal::STOP).await;
                    (paused_at, stalled_at) = (Some(Instant::now()), None);
                    *was_paused = true;
                    self.send(JobEvent::Paused);
                }
                Some(Control::Resume) => {
                    if let Some(since) = paused_at.take() {
                        self.signal(pid, Signal::CONT).await;
                        if downloading && since.elapsed() >= timing.long_pause {
                            stalled_at = Some(Instant::now() + timing.stall);
                        }
                        self.send(JobEvent::Resumed);
                    }
                }
                Some(Control::Cancel) if !cancelled => {
                    cancelled = true;
                    (paused_at, stalled_at) = (None, None);
                    // A stopped process only sees SIGTERM once it continues.
                    self.signal(pid, Signal::TERM).await;
                    self.signal(pid, Signal::CONT).await;
                    if let Some(command) = &self.spec.on_cancel {
                        let args: Vec<&str> = command.args.iter().map(String::as_str).collect();
                        let _ = crate::run(&command.program, &args, timing.grace).await;
                    }
                    kill_at = Some(Instant::now() + timing.grace);
                }
                _ => {}
            }
        };

        let drain = async {
            while let Some((stream, text)) = lines.recv().await {
                self.output(stream, text);
            }
        };
        let _ = tokio::time::timeout(DRAIN_TIMEOUT, drain).await;

        let code = status.ok().and_then(|s| s.code()).unwrap_or(-1);
        match code {
            // It finished before the signal arrived.
            0 => End::Exited(0),
            _ if cancelled => {
                // Helpers that ignored SIGTERM must not outlive the job.
                let _ = Pid::from_raw(pid.cast_signed()).map(|g| kill_process_group(g, Signal::KILL));
                End::Cancelled
            }
            _ if stalled => End::Stalled,
            code => End::Exited(code),
        }
    }

    /// Forwards one line. Returns whether a download with known progress is
    /// under way, if the line says so.
    fn output(&self, stream: OutputStream, text: String) -> Option<bool> {
        let parsed = (self.spec.parse)(&text);
        if !parsed.hide && !text.trim().is_empty() {
            self.send(JobEvent::Line(stream, text));
        }
        let progress = parsed.progress?;
        let known = progress.bytes.is_some() || progress.percent.is_some();
        let downloading = progress.phase == Phase::Downloading && known;
        self.send(JobEvent::Progress(progress));
        Some(downloading)
    }

    /// Signals the job's process group, its descendants in other groups and
    /// the service that works for it. The service is never terminated.
    async fn signal(&self, pid: u32, signal: Signal) {
        let Some(group) = Pid::from_raw(pid.cast_signed()) else { return };
        if let Err(err) = kill_process_group(group, signal) {
            warn!("cannot signal process group {pid}: {err}");
        }
        let mut others = descendants(pid);
        if let Some(service) = self.spec.service
            && matches!(signal, Signal::STOP | Signal::CONT)
            && let Some(main) = main_pid(service).await
        {
            others.push(main);
            others.extend(descendants(main));
        }
        for pid in others.into_iter().filter_map(|p| Pid::from_raw(p.cast_signed())) {
            // Those in the group already got it; a second one changes nothing.
            let _ = kill_process(pid, signal);
        }
    }
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

async fn main_pid(service: &str) -> Option<u32> {
    let args = ["show", "--property=MainPID", "--value", service];
    let out = crate::run("systemctl", &args, Duration::from_secs(5)).await.ok()?;
    out.stdout.trim().parse().ok().filter(|pid| *pid > 1)
}

/// The parent PID in `/proc/<pid>/stat`, whose second field may hold anything.
fn parse_ppid(stat: &str) -> Option<u32> {
    stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
}

/// All processes below `root`, without `root` itself.
fn descendants(root: u32) -> Vec<u32> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let stat = std::fs::read_to_string(entry.path().join("stat")).unwrap_or_default();
        if let Some(parent) = parse_ppid(&stat) {
            children.entry(parent).or_default().push(pid);
        }
    }
    let (mut found, mut seen, mut next) = (Vec::new(), HashSet::from([root]), vec![root]);
    while let Some(pid) = next.pop() {
        for &child in children.get(&pid).into_iter().flatten() {
            if seen.insert(child) {
                found.push(child);
                next.push(child);
            }
        }
    }
    found
}

/// Splits output at line feeds and carriage returns: progress bars redraw
/// their line without ever ending it.
async fn read_segments(
    mut pipe: impl AsyncRead + Unpin,
    stream: OutputStream,
    out: UnboundedSender<(OutputStream, String)>,
) {
    let (mut pending, mut chunk) = (Vec::new(), [0_u8; 8192]);
    let emit = |bytes: &[u8]| {
        bytes.is_empty() || out.send((stream, String::from_utf8_lossy(bytes).into_owned())).is_ok()
    };
    loop {
        let read = pipe.read(&mut chunk).await.unwrap_or(0);
        if read == 0 {
            emit(&pending);
            return;
        }
        for &byte in &chunk[..read] {
            if matches!(byte, b'\n' | b'\r') || pending.len() >= MAX_SEGMENT {
                if !emit(&pending) {
                    return;
                }
                pending.clear();
            }
            if !matches!(byte, b'\n' | b'\r') {
                pending.push(byte);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use std::path::{Path, PathBuf};

    fn percent(line: &str) -> Parsed {
        let progress = line.strip_prefix("at ").and_then(|n| n.parse().ok()).map(|n| Progress {
            phase: Phase::Downloading,
            percent: Some(n),
            ..Progress::default()
        });
        Parsed { hide: progress.is_some(), progress }
    }

    fn job(script: &str) -> JobSpec {
        let mut spec = JobSpec::new(CommandSpec::new("bash", &["-c", script]), percent);
        spec.timing.grace = Duration::from_millis(500);
        spec
    }

    /// Runs `spec`; `react` answers each event with a control.
    async fn drive(spec: JobSpec, mut react: impl FnMut(&JobEvent) -> Option<Control>) -> Vec<JobEvent> {
        let (tx, rx) = unbounded_channel();
        let mut stream = Box::pin(supervise(spec, rx));
        let mut events = Vec::new();
        let all = async {
            while let Some(event) = stream.next().await {
                if let Some(control) = react(&event) {
                    tx.send(control).unwrap();
                }
                events.push(event);
            }
        };
        tokio::time::timeout(Duration::from_secs(30), all).await.expect("the job ends");
        events
    }

    fn temp(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("koon-supervise-{name}-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }

    fn state(pid: u32) -> Option<char> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        stat.rsplit_once(')')?.1.trim_start().chars().next()
    }

    #[tokio::test]
    async fn splits_progress_bars_and_hides_progress() {
        let events = drive(job(r"printf 'at 10\rat 20\rhello\nat 30'; exit 4"), |_| None).await;
        let percents: Vec<u8> = events
            .iter()
            .filter_map(|e| if let JobEvent::Progress(p) = e { p.percent } else { None })
            .collect();
        assert_eq!(percents, [10, 20, 30]);
        let lines = events.iter().filter(|e| matches!(e, JobEvent::Line(..))).count();
        assert_eq!(lines, 1);
        assert_eq!(events.last(), Some(&JobEvent::Exited(4)));
    }

    /// The whole tree stops, including a helper in a session of its own, and
    /// continues where it was.
    #[tokio::test]
    async fn pause_stops_every_process_until_resumed() {
        let file = temp("pause");
        let script = format!(
            "setsid bash -c 'echo $$ > {0}; for i in $(seq 40); do echo tick >> {0}.ticks; sleep 0.05; done' & \
             while [ ! -s {0} ]; do sleep 0.01; done; echo ready; wait; echo finished",
            file.display()
        );
        let (tx, rx) = unbounded_channel();
        let mut stream = Box::pin(supervise(job(&script), rx));
        assert_eq!(stream.next().await, Some(JobEvent::Started));
        assert!(matches!(stream.next().await, Some(JobEvent::Line(_, l)) if l == "ready"));
        let helper: u32 = std::fs::read_to_string(&file).unwrap().trim().parse().unwrap();

        tx.send(Control::Pause).unwrap();
        assert_eq!(stream.next().await, Some(JobEvent::Paused));
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(state(helper), Some('T'));
        let frozen = ticks_of(&file);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(ticks_of(&file), frozen, "nothing runs while paused");

        tx.send(Control::Resume).unwrap();
        assert_eq!(stream.next().await, Some(JobEvent::Resumed));
        assert!(matches!(stream.next().await, Some(JobEvent::Line(_, l)) if l == "finished"));
        assert_eq!(stream.next().await, Some(JobEvent::Exited(0)));
        assert!(ticks_of(&file) > frozen);
        let _ = std::fs::remove_file(format!("{}.ticks", file.display()));
        let _ = std::fs::remove_file(&file);
    }

    fn ticks_of(file: &Path) -> usize {
        std::fs::read_to_string(format!("{}.ticks", file.display())).map_or(0, |s| s.len())
    }

    /// Cancelling works while paused and leaves the lock free.
    #[tokio::test]
    async fn cancel_while_paused_releases_the_lock() {
        let lock = temp("lock");
        let script = format!("exec 9>{}; flock -n 9 || exit 9; echo locked; sleep 60 & wait", lock.display());
        let events = drive(job(&script), |e| match e {
            JobEvent::Line(..) => Some(Control::Pause),
            JobEvent::Paused => Some(Control::Cancel),
            _ => None,
        })
        .await;
        assert_eq!(events.last(), Some(&JobEvent::Cancelled));
        // The same lock can be taken at once: no process holds it any more.
        let events =
            drive(job(&script), |e| matches!(e, JobEvent::Line(..)).then_some(Control::Cancel)).await;
        assert!(events.iter().any(|e| matches!(e, JobEvent::Line(_, l) if l == "locked")), "{events:?}");
        std::fs::remove_file(lock).unwrap();
    }

    #[tokio::test]
    async fn cancel_kills_what_ignores_sigterm() {
        let events = drive(job("trap '' TERM; echo up; while :; do sleep 0.1; done"), |e| {
            matches!(e, JobEvent::Line(..)).then_some(Control::Cancel)
        })
        .await;
        assert_eq!(events.last(), Some(&JobEvent::Cancelled));
    }

    #[tokio::test]
    async fn dropping_the_stream_ends_the_process() {
        let (_tx, rx) = unbounded_channel();
        let mut stream = Box::pin(supervise(job("echo $$; sleep 60"), rx));
        assert_eq!(stream.next().await, Some(JobEvent::Started));
        let Some(JobEvent::Line(_, pid)) = stream.next().await else { panic!("no pid") };
        drop(stream);
        let pid: u32 = pid.parse().unwrap();
        for _ in 0..50 {
            if state(pid).is_none_or(|s| s == 'Z') {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("process {pid} still runs");
    }

    /// Fails once after a pause, as a tool whose server hung up does.
    #[tokio::test]
    async fn restarts_after_a_pause_lost_the_connection() {
        let marker = temp("retry");
        let script = format!(
            "if [ -e {0} ]; then echo continued; exit 0; fi; touch {0}; echo first; sleep 0.3; exit 1",
            marker.display()
        );
        let events = drive(job(&script), |e| match e {
            JobEvent::Line(_, l) if l == "first" => Some(Control::Pause),
            JobEvent::Paused => Some(Control::Resume),
            _ => None,
        })
        .await;
        std::fs::remove_file(marker).unwrap();
        assert!(events.contains(&JobEvent::Restarting(1)), "{events:?}");
        assert_eq!(events.last(), Some(&JobEvent::Exited(0)));
    }

    #[tokio::test]
    async fn failures_without_a_pause_are_final() {
        let events = drive(job("exit 1"), |_| None).await;
        assert_eq!(events, [JobEvent::Started, JobEvent::Exited(1)]);
    }

    /// Silent in the middle of a download after a long pause: start over.
    #[tokio::test]
    async fn restarts_a_silent_download() {
        let marker = temp("stall");
        let script =
            format!("if [ -e {0} ]; then exit 0; fi; touch {0}; echo at 40; sleep 60", marker.display());
        let mut spec = job(&script);
        spec.timing.long_pause = Duration::ZERO;
        spec.timing.stall = Duration::from_millis(200);
        let events = drive(spec, |e| match e {
            JobEvent::Progress(_) => Some(Control::Pause),
            JobEvent::Paused => Some(Control::Resume),
            _ => None,
        })
        .await;
        std::fs::remove_file(marker).unwrap();
        assert!(events.contains(&JobEvent::Restarting(1)), "{events:?}");
        assert_eq!(events.last(), Some(&JobEvent::Exited(0)));
    }

    #[tokio::test]
    async fn reports_a_missing_program() {
        let spec = JobSpec::new(CommandSpec::new("definitely-not-a-real-binary-koon", &[]), percent);
        let events = drive(spec, |_| None).await;
        assert!(matches!(events.as_slice(), [JobEvent::SpawnFailed(e)] if e.contains("not installed")));
    }

    #[test]
    fn stat_with_odd_names() {
        assert_eq!(parse_ppid("42 (a) b) S 7 42 42 0"), Some(7));
        assert_eq!(parse_ppid(""), None);
    }
}
