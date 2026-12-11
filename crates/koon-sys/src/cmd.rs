//! Async process execution.
//!
//! Short queries are captured with [`run`] / [`run_ok`]. Long-running jobs
//! (`rpm-ostree upgrade`, `systemctl --user restart pipewire`, …) are exposed
//! as a [`Stream`] of [`CmdEvent`]s via [`stream_command`] so output can be
//! shown line-by-line.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use futures::Stream;
use tokio::io::{AsyncBufReadExt, BufReader, Lines};
use tokio::process::{Child, ChildStderr, ChildStdout, Command};
use tracing::debug;

/// Returns the full path of `program` if it is an executable file, either
/// given as a path (contains `/`) or found on `$PATH`.
pub fn which(program: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    let is_exec =
        |p: &Path| p.metadata().map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false);
    if program.contains('/') {
        let p = PathBuf::from(program);
        return is_exec(&p).then_some(p);
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|dir| dir.join(program)).find(|p| is_exec(p))
}

/// Why a command could not produce a usable result.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SysError {
    #[error("`{0}` is not installed")]
    NotFound(String),
    #[error("`{0}` timed out")]
    Timeout(String),
    #[error("failed to run `{program}`: {message}")]
    Spawn { program: String, message: String },
    #[error("`{program}` failed ({code}): {stderr}")]
    Failed { program: String, code: i32, stderr: String },
}

impl SysError {
    fn from_io(program: &str, err: &std::io::Error) -> Self {
        match err.kind() {
            std::io::ErrorKind::NotFound => Self::NotFound(program.to_owned()),
            _ => Self::Spawn { program: program.to_owned(), message: err.to_string() },
        }
    }
}

/// Output of a finished command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn success(&self) -> bool {
        self.code == 0
    }

    /// stderr if non-empty, otherwise stdout (trimmed) — the most useful
    /// detail for an error message.
    pub fn detail(&self) -> &str {
        let err = self.stderr.trim();
        if err.is_empty() { self.stdout.trim() } else { err }
    }
}

fn base_command(program: &str, args: &[impl AsRef<std::ffi::OsStr>]) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(args).env("LC_ALL", "C").stdin(Stdio::null()).kill_on_drop(true);
    cmd
}

/// Runs a command to completion, capturing output. Non-zero exit codes are
/// *not* errors here; only failing to spawn or timing out is.
pub async fn run(program: &str, args: &[&str], timeout: Duration) -> Result<Output, SysError> {
    debug!("running {program} {}", args.join(" "));
    let child = base_command(program, args).output();
    let output = tokio::time::timeout(timeout, child)
        .await
        .map_err(|_| SysError::Timeout(program.to_owned()))?
        .map_err(|err| SysError::from_io(program, &err))?;
    Ok(Output {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// Like [`run`] but treats non-zero exit codes as [`SysError::Failed`],
/// returning stdout on success.
pub async fn run_ok(program: &str, args: &[&str], timeout: Duration) -> Result<String, SysError> {
    let out = run(program, args, timeout).await?;
    if out.success() {
        Ok(out.stdout)
    } else {
        Err(SysError::Failed { program: program.to_owned(), code: out.code, stderr: out.detail().to_owned() })
    }
}

/// Runs a command and returns its raw stdout (e.g. image data). Non-zero
/// exit codes are [`SysError::Failed`].
pub async fn run_bytes(program: &str, args: &[&str], timeout: Duration) -> Result<Vec<u8>, SysError> {
    debug!("running {program} {} (binary)", args.join(" "));
    let child = base_command(program, args).output();
    let output = tokio::time::timeout(timeout, child)
        .await
        .map_err(|_| SysError::Timeout(program.to_owned()))?
        .map_err(|err| SysError::from_io(program, &err))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(SysError::Failed {
            program: program.to_owned(),
            code: output.status.code().unwrap_or(-1),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        })
    }
}

/// Runs a command feeding `input` on stdin and waits for it to exit.
///
/// stdout/stderr go to `/dev/null`: tools such as `wl-copy` fork a background
/// server that inherits the pipes, so capturing them would block until that
/// server exits.
pub async fn run_with_stdin(
    program: &str,
    args: &[&str],
    input: &[u8],
    timeout: Duration,
) -> Result<(), SysError> {
    use tokio::io::AsyncWriteExt;

    debug!("running {program} {} (stdin: {} bytes)", args.join(" "), input.len());
    let job = async {
        let mut child = base_command(program, args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| SysError::from_io(program, &err))?;
        if let Some(mut stdin) = child.stdin.take() {
            // A program may exit without reading everything; that is not our error.
            let _ = stdin.write_all(input).await;
            // Dropping closes the pipe so the program sees EOF.
        }
        let status = child.wait().await.map_err(|err| SysError::from_io(program, &err))?;
        if status.success() {
            Ok(())
        } else {
            let code = status.code().unwrap_or(-1);
            Err(SysError::Failed {
                program: program.to_owned(),
                code,
                stderr: format!("exited with status {code}"),
            })
        }
    };
    tokio::time::timeout(timeout, job).await.map_err(|_| SysError::Timeout(program.to_owned()))?
}

/// Starts a long-lived background process (a wallpaper daemon, a popup
/// window) that must outlive the caller. Its output is discarded and it is
/// not killed when the handle is dropped. Returns the child's PID.
pub fn spawn_detached(program: &str, args: &[&str]) -> Result<u32, SysError> {
    debug!("spawning detached {program} {}", args.join(" "));
    let child = std::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| SysError::from_io(program, &err))?;
    let pid = child.id();
    // Reap it in the background so it never lingers as a zombie.
    std::thread::spawn(move || {
        let mut child = child;
        let _ = child.wait();
    });
    Ok(pid)
}

/// A command to run as a streamed job.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
}

impl CommandSpec {
    pub fn new(program: &str, args: &[&str]) -> Self {
        Self { program: program.to_owned(), args: args.iter().map(|a| (*a).to_owned()).collect() }
    }

    /// Shell-like rendering for log headers.
    pub fn display(&self) -> String {
        std::iter::once(self.program.as_str())
            .chain(self.args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Which pipe a line of output came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputStream {
    Stdout,
    Stderr,
}

/// Progress of a streamed job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CmdEvent {
    Line(OutputStream, String),
    /// The process exited with this code (`-1` if killed by a signal).
    Exited(i32),
    /// The process could not be started.
    SpawnFailed(String),
}

struct Running {
    child: Child,
    stdout: Option<Lines<BufReader<ChildStdout>>>,
    stderr: Option<Lines<BufReader<ChildStderr>>>,
}

enum StreamState {
    Start(CommandSpec),
    Running(Box<Running>),
    Done,
}

/// Spawns `spec` and streams its stdout/stderr lines followed by exactly one
/// terminal [`CmdEvent::Exited`] or [`CmdEvent::SpawnFailed`].
///
/// Dropping the stream kills the child process.
pub fn stream_command(spec: CommandSpec) -> impl Stream<Item = CmdEvent> + Send + 'static {
    futures::stream::unfold(StreamState::Start(spec), |mut state| async move {
        loop {
            state = match state {
                StreamState::Start(spec) => {
                    debug!("streaming {}", spec.display());
                    let spawned = base_command(&spec.program, &spec.args)
                        // Ask tools for plain, line-oriented output.
                        .env("TERM", "dumb")
                        .env("NO_COLOR", "1")
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .spawn();
                    match spawned {
                        Ok(mut child) => {
                            let stdout = child.stdout.take().map(|s| BufReader::new(s).lines());
                            let stderr = child.stderr.take().map(|s| BufReader::new(s).lines());
                            StreamState::Running(Box::new(Running { child, stdout, stderr }))
                        }
                        Err(err) => {
                            let msg = match SysError::from_io(&spec.program, &err) {
                                e @ SysError::NotFound(_) => e.to_string(),
                                _ => format!("failed to start `{}`: {err}", spec.program),
                            };
                            return Some((CmdEvent::SpawnFailed(msg), StreamState::Done));
                        }
                    }
                }
                StreamState::Running(running) => {
                    let Running { mut child, mut stdout, mut stderr } = *running;
                    if stdout.is_none() && stderr.is_none() {
                        let code = child.wait().await.ok().and_then(|s| s.code()).unwrap_or(-1);
                        return Some((CmdEvent::Exited(code), StreamState::Done));
                    }
                    let event = tokio::select! {
                        line = next_line(&mut stdout), if stdout.is_some() => match line {
                            Some(line) => Some(CmdEvent::Line(OutputStream::Stdout, line)),
                            None => { stdout = None; None }
                        },
                        line = next_line(&mut stderr), if stderr.is_some() => match line {
                            Some(line) => Some(CmdEvent::Line(OutputStream::Stderr, line)),
                            None => { stderr = None; None }
                        },
                    };
                    let next = StreamState::Running(Box::new(Running { child, stdout, stderr }));
                    match event {
                        Some(event) => return Some((event, next)),
                        None => next,
                    }
                }
                StreamState::Done => return None,
            };
        }
    })
}

async fn next_line<R: tokio::io::AsyncBufRead + Unpin>(lines: &mut Option<Lines<R>>) -> Option<String> {
    match lines {
        Some(lines) => lines.next_line().await.ok().flatten(),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;

    const T: Duration = Duration::from_secs(10);

    #[test]
    fn which_finds_shell() {
        assert!(which("sh").is_some());
        assert!(which("definitely-not-a-real-binary-koon").is_none());
        let sh = which("sh").unwrap();
        assert_eq!(which(sh.to_str().unwrap()), Some(sh));
        assert!(which("/definitely/not/here").is_none());
    }

    #[tokio::test]
    async fn run_reports_missing_binary() {
        let err = run("definitely-not-a-real-binary-koon", &[], T).await.unwrap_err();
        assert_eq!(err, SysError::NotFound("definitely-not-a-real-binary-koon".into()));
        assert_eq!(err.to_string(), "`definitely-not-a-real-binary-koon` is not installed");
    }

    #[tokio::test]
    async fn run_captures_nonzero_without_error() {
        let out = run("sh", &["-c", "echo a; echo b >&2; exit 5"], T).await.unwrap();
        assert_eq!(out, Output { code: 5, stdout: "a\n".into(), stderr: "b\n".into() });
        assert!(!out.success());
        assert_eq!(out.detail(), "b");
    }

    #[tokio::test]
    async fn run_ok_maps_failures_and_timeouts() {
        assert_eq!(run_ok("sh", &["-c", "echo hi"], T).await.unwrap(), "hi\n");
        let err = run_ok("sh", &["-c", "echo boom >&2; exit 3"], T).await.unwrap_err();
        assert_eq!(err, SysError::Failed { program: "sh".into(), code: 3, stderr: "boom".into() });
        let err = run_ok("sh", &["-c", "echo only-out; exit 2"], T).await.unwrap_err();
        assert!(matches!(err, SysError::Failed { ref stderr, .. } if stderr == "only-out"));
        let err = run("sh", &["-c", "sleep 5"], Duration::from_millis(50)).await.unwrap_err();
        assert_eq!(err, SysError::Timeout("sh".into()));
    }

    #[tokio::test]
    async fn streams_both_outputs_then_exit() {
        let spec = CommandSpec::new("sh", &["-c", "echo out1; echo err1 >&2; echo out2; exit 4"]);
        let events: Vec<CmdEvent> = stream_command(spec).collect().await;
        assert_eq!(events.last(), Some(&CmdEvent::Exited(4)));
        let out: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                CmdEvent::Line(OutputStream::Stdout, l) => Some(l.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(out, ["out1", "out2"]);
        assert!(events.contains(&CmdEvent::Line(OutputStream::Stderr, "err1".into())));
        assert_eq!(events.iter().filter(|e| matches!(e, CmdEvent::Exited(_))).count(), 1);
    }

    #[tokio::test]
    async fn stream_reports_spawn_failure() {
        let events: Vec<CmdEvent> =
            stream_command(CommandSpec::new("definitely-not-a-real-binary-koon", &[])).collect().await;
        assert!(matches!(events.as_slice(), [CmdEvent::SpawnFailed(msg)] if msg.contains("not installed")));
    }

    #[tokio::test]
    async fn dropping_stream_stops_waiting() {
        // A silent long-running child must not keep the stream alive after drop.
        let mut stream = Box::pin(stream_command(CommandSpec::new("sh", &["-c", "echo ready; sleep 30"])));
        assert_eq!(stream.next().await, Some(CmdEvent::Line(OutputStream::Stdout, "ready".into())));
        drop(stream);
    }

    #[tokio::test]
    async fn run_bytes_keeps_binary_output() {
        let out = run_bytes("printf", &["\\000\\377ok"], T).await.unwrap();
        assert_eq!(out, b"\0\xffok");
        let err = run_bytes("sh", &["-c", "echo nope >&2; exit 2"], T).await.unwrap_err();
        assert_eq!(err, SysError::Failed { program: "sh".into(), code: 2, stderr: "nope".into() });
    }

    #[tokio::test]
    async fn run_with_stdin_feeds_input() {
        run_with_stdin("sh", &["-c", "test \"$(cat)\" = hello"], b"hello", T).await.unwrap();
        // A forked child holding inherited stdout/stderr must not block us.
        run_with_stdin("sh", &["-c", "cat >/dev/null; (sleep 5 &) ; exit 0"], b"x", Duration::from_secs(2))
            .await
            .unwrap();
        let err = run_with_stdin("sh", &["-c", "cat >/dev/null; exit 1"], b"x", T).await.unwrap_err();
        assert!(matches!(err, SysError::Failed { code: 1, .. }));
        let err = run_with_stdin("definitely-not-a-real-binary-koon", &[], b"", T).await.unwrap_err();
        assert!(matches!(err, SysError::NotFound(_)));
    }

    #[test]
    fn spawn_detached_reports_missing_binary() {
        assert!(spawn_detached("true", &[]).unwrap() > 0);
        assert!(matches!(
            spawn_detached("definitely-not-a-real-binary-koon", &[]),
            Err(SysError::NotFound(_))
        ));
    }

    #[test]
    fn command_display() {
        assert_eq!(CommandSpec::new("flatpak", &["update", "-y"]).display(), "flatpak update -y");
    }
}
