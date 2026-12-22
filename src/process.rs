use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::process_tree::ProcessTree;
use crate::resolver::ResolvedCommand;

/// How often the child process is polled for exit, timeout and cancellation.
const POLL_INTERVAL: Duration = Duration::from_millis(100);
/// Upper bound for a carried-over incomplete UTF-8 sequence.
const MAX_PENDING_BYTES: usize = 16;
/// Conservative Windows `CreateProcessW` command-line budget (OS limit is 32,767 UTF-16 code units).
const MAX_WINDOWS_CMDLINE_UTF16: usize = 30_000;
/// Conservative `cmd.exe` command-line budget for `.cmd` fallbacks (OS limit is ~8,191 chars).
const MAX_WINDOWS_CMD_FALLBACK_UTF16: usize = 7_500;
/// Conservative single-argument byte budget for Unix `MAX_ARG_STRLEN` (Linux limit is 128 KiB).
const MAX_UNIX_SINGLE_ARG_BYTES: usize = 120 * 1024;
/// Conservative total argv byte budget for Unix `ARG_MAX` (macOS limit is 256 KiB shared with env).
const MAX_UNIX_TOTAL_ARGS_BYTES: usize = 200 * 1024;
const STDIN_DRAIN_GRACE: Duration = Duration::from_secs(2);
/// How long the output pipes may stay open once the child is gone.
const PIPE_DRAIN_GRACE: Duration = Duration::from_secs(2);

/// Live output chunk emitted while a backend process is running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessEvent {
    Stdout(String),
    Stderr(String),
}

/// Specification for spawning an external CLI process cleanly without a shell.
#[derive(Debug, Clone)]
pub struct SpawnSpec {
    pub command: ResolvedCommand,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub timeout: Duration,
    /// Optional inactivity timeout (`Duration::ZERO` disables). Resets whenever stdout/stderr emits bytes.
    pub idle_timeout: Duration,
    pub max_output_bytes: usize,
    /// Optional UTF-8 payload streamed to the child's `stdin` before EOF.
    pub stdin: Option<String>,
    /// Optional sink for live stdout/stderr chunks (used by the TUI).
    pub events: Option<mpsc::UnboundedSender<ProcessEvent>>,
    /// Optional cancellation channel; send `true` to terminate the process tree.
    pub cancel: Option<watch::Receiver<bool>>,
}

/// Result captured from an external CLI process.
#[derive(Debug, Clone)]
pub struct ProcessOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub idle_timed_out: bool,
    pub elapsed_ms: u64,
}

fn estimate_windows_cmdline_utf16(
    program: &std::path::Path,
    prefix_args: &[String],
    args: &[String],
) -> usize {
    let arg_units = |s: &str| {
        s.encode_utf16().count() + 3 + s.chars().filter(|&c| c == '"' || c == '\\').count()
    };
    let prog = program.to_string_lossy();
    let mut total = arg_units(&prog);
    for a in prefix_args.iter().chain(args.iter()) {
        total = total.saturating_add(arg_units(a));
    }
    total
}

fn validate_spawn_limits(spec: &SpawnSpec, is_windows: bool) -> Result<()> {
    if spec.command.resolution_kind == crate::resolver::ResolutionKind::WindowsCmdFallback {
        for arg in spec.command.prefix_args.iter().chain(spec.args.iter()) {
            if arg.contains(['\r', '\n', '\0']) {
                anyhow::bail!(
                    "Windows .cmd fallback shim '{}' cannot safely accept multi-line arguments; install the CLI's native binary or standard npm Node shim instead.",
                    spec.command.program.display()
                );
            }
        }
    }

    if is_windows {
        let est = estimate_windows_cmdline_utf16(
            &spec.command.program,
            &spec.command.prefix_args,
            &spec.args,
        );
        if spec.command.resolution_kind == crate::resolver::ResolutionKind::WindowsCmdFallback
            && est > MAX_WINDOWS_CMD_FALLBACK_UTF16
        {
            anyhow::bail!(
                "Command line (~{est} chars) exceeds the Windows .cmd fallback limit (8,191 chars). Attach large context via files (-f), install a native binary/Node shim, or use a stdin-streaming backend (claude, codex, devin)."
            );
        }
        if est > MAX_WINDOWS_CMDLINE_UTF16 {
            anyhow::bail!(
                "Command line (~{est} UTF-16 chars) exceeds the Windows CreateProcess limit (32,767 chars). Attach large context via files (-f) or use a stdin-streaming backend (claude, codex, devin)."
            );
        }
    } else {
        let mut total_bytes = spec
            .command
            .program
            .as_os_str()
            .as_encoded_bytes()
            .len()
            .saturating_add(1);
        for arg in spec.command.prefix_args.iter().chain(spec.args.iter()) {
            if arg.len() > MAX_UNIX_SINGLE_ARG_BYTES {
                anyhow::bail!(
                    "Single argument ({} KiB) exceeds Unix MAX_ARG_STRLEN safety limit (128 KiB). Attach large context via files (-f) or use a stdin-streaming backend (claude, codex, devin).",
                    arg.len() / 1024
                );
            }
            total_bytes = total_bytes.saturating_add(arg.len()).saturating_add(1);
        }
        if total_bytes > MAX_UNIX_TOTAL_ARGS_BYTES {
            anyhow::bail!(
                "Combined command-line arguments ({} KiB) exceed Unix ARG_MAX safety limit. Attach large context via files (-f) or use a stdin-streaming backend (claude, codex, devin).",
                total_bytes / 1024
            );
        }
    }

    Ok(())
}

/// Spawn a process with optional piped `stdin` or `stdin = null`, bounded concurrent stdout/stderr readers,
/// and deterministic timeout, cancellation and process-tree termination.
pub async fn run_process(mut spec: SpawnSpec) -> Result<ProcessOutput> {
    validate_spawn_limits(&spec, cfg!(windows))?;

    let start = Instant::now();
    let stdin_payload = spec.stdin.take();
    let mut cmd = Command::new(&spec.command.program);
    cmd.args(&spec.command.prefix_args)
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .stdin(if stdin_payload.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(unix)]
    cmd.process_group(0);

    for (k, v) in &spec.env {
        cmd.env(k, v);
    }

    let mut child = cmd.spawn().with_context(|| {
        format!(
            "Failed to spawn command: {}",
            spec.command.program.display()
        )
    })?;
    let mut tree = ProcessTree::attach(&child);

    let stdin_task = if let Some(payload) = stdin_payload {
        let mut stdin_pipe = child.stdin.take().context("Missing stdin pipe")?;
        Some(tokio::spawn(async move {
            let _ = stdin_pipe.write_all(payload.as_bytes()).await;
            let _ = stdin_pipe.shutdown().await;
        }))
    } else {
        None
    };

    let last_activity_ms = Arc::new(AtomicU64::new(0));
    let output = OutputReaders::spawn(
        &mut child,
        spec.max_output_bytes,
        spec.events.clone(),
        Some((start, Arc::clone(&last_activity_ms))),
    )?;

    let deadline = (!spec.timeout.is_zero()).then(|| tokio::time::Instant::now() + spec.timeout);
    let idle_limit_ms = (!spec.idle_timeout.is_zero())
        .then(|| spec.idle_timeout.as_millis().min(u128::from(u64::MAX)) as u64);
    let cancel = spec.cancel.clone();
    let mut timed_out = false;
    let mut idle_timed_out = false;
    let mut cancelled = false;
    let mut wait_failed = false;

    // `Child::wait` is cancel-safe, so polling it in short slices keeps timeout
    // and cancellation checks responsive without racing the process handle.
    let exit_code = loop {
        if let Some(rx) = cancel.as_ref()
            && *rx.borrow()
        {
            cancelled = true;
            break None;
        }
        if let Some(deadline) = deadline
            && tokio::time::Instant::now() >= deadline
        {
            timed_out = true;
            break None;
        }
        if let Some(limit_ms) = idle_limit_ms {
            let now_ms = start.elapsed().as_millis() as u64;
            let last_ms = last_activity_ms.load(Ordering::Relaxed);
            if now_ms.saturating_sub(last_ms) >= limit_ms {
                timed_out = true;
                idle_timed_out = true;
                break None;
            }
        }

        match tokio::time::timeout(POLL_INTERVAL, child.wait()).await {
            Ok(Ok(status)) => break status.code(),
            Ok(Err(_)) => {
                wait_failed = true;
                break None;
            }
            Err(_) => continue,
        }
    };

    if timed_out || cancelled || wait_failed {
        if let Some(task) = stdin_task.as_ref() {
            task.abort();
        }
        tree.terminate(&mut child).await;
    }

    if let Some(mut task) = stdin_task
        && tokio::time::timeout(STDIN_DRAIN_GRACE, &mut task)
            .await
            .is_err()
    {
        task.abort();
    }

    let (stdout_bytes, stderr_bytes) = output.finish(tree).await;

    Ok(ProcessOutput {
        exit_code,
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        timed_out,
        idle_timed_out,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}

type SharedBytes = Arc<Mutex<Vec<u8>>>;

/// Background readers for a child's stdout and stderr. What they have read so far stays
/// available even when a pipe never reaches EOF and a reader has to be abandoned.
pub(crate) struct OutputReaders {
    task: JoinHandle<()>,
    stdout: SharedBytes,
    stderr: SharedBytes,
}

impl OutputReaders {
    pub(crate) fn spawn(
        child: &mut Child,
        max_bytes: usize,
        events: Option<mpsc::UnboundedSender<ProcessEvent>>,
        activity: Option<(Instant, Arc<AtomicU64>)>,
    ) -> Result<Self> {
        let stdout_pipe = child.stdout.take().context("Missing stdout pipe")?;
        let stderr_pipe = child.stderr.take().context("Missing stderr pipe")?;
        let (stdout, stderr) = (SharedBytes::default(), SharedBytes::default());
        let (out, err) = (Arc::clone(&stdout), Arc::clone(&stderr));
        let task = tokio::spawn(async move {
            tokio::join!(
                read_capped(
                    stdout_pipe,
                    max_bytes,
                    events.clone(),
                    false,
                    activity.clone(),
                    &out
                ),
                read_capped(stderr_pipe, max_bytes, events, true, activity, &err),
            );
        });
        Ok(Self {
            task,
            stdout,
            stderr,
        })
    }

    /// Collect the remaining output of a child that has exited or was killed.
    ///
    /// Normally both pipes close with it. When something it started still holds them open, that
    /// process is ended after a short grace period, so it can never keep the caller waiting.
    pub(crate) async fn finish(mut self, mut tree: ProcessTree) -> (Vec<u8>, Vec<u8>) {
        if self.reached_eof().await {
            tree.release();
        } else {
            tree.kill_all().await;
            if !self.reached_eof().await {
                self.task.abort();
            }
        }
        (take_bytes(&self.stdout), take_bytes(&self.stderr))
    }

    async fn reached_eof(&mut self) -> bool {
        tokio::time::timeout(PIPE_DRAIN_GRACE, &mut self.task)
            .await
            .is_ok()
    }
}

fn take_bytes(shared: &SharedBytes) -> Vec<u8> {
    std::mem::take(&mut *shared.lock().unwrap_or_else(PoisonError::into_inner))
}

async fn read_capped<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    max_bytes: usize,
    sink: Option<mpsc::UnboundedSender<ProcessEvent>>,
    is_stderr: bool,
    activity: Option<(Instant, Arc<AtomicU64>)>,
    collected: &Mutex<Vec<u8>>,
) {
    let mut chunk = [0u8; 8192];
    let mut pending: Vec<u8> = Vec::new();
    let mut truncated_notified = false;

    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                if let Some((start, ref atomic)) = activity {
                    atomic.store(start.elapsed().as_millis() as u64, Ordering::Relaxed);
                }
                let mut data = std::mem::take(&mut pending);
                data.extend_from_slice(&chunk[..n]);

                let (room, take) = {
                    let mut buf = collected.lock().unwrap_or_else(PoisonError::into_inner);
                    let room = max_bytes.saturating_sub(buf.len());
                    let take = room.min(data.len());
                    buf.extend_from_slice(&data[..take]);
                    (room, take)
                };

                if room > 0 {
                    if let Some(tx) = &sink {
                        let text = decode_utf8_prefix(&data[..take], &mut pending);
                        if !text.is_empty() {
                            let event = if is_stderr {
                                ProcessEvent::Stderr(text)
                            } else {
                                ProcessEvent::Stdout(text)
                            };
                            // A dropped receiver only means the UI is gone; keep draining.
                            let _ = tx.send(event);
                        }
                    }

                    if data.len() > take && !truncated_notified {
                        truncated_notified = true;
                        notify_truncated(sink.as_ref(), is_stderr, max_bytes);
                    }
                } else if !truncated_notified {
                    truncated_notified = true;
                    notify_truncated(sink.as_ref(), is_stderr, max_bytes);
                }
            }
            Err(_) => break,
        }
    }
}

fn notify_truncated(
    sink: Option<&mpsc::UnboundedSender<ProcessEvent>>,
    is_stderr: bool,
    max_bytes: usize,
) {
    if let Some(tx) = sink {
        let stream = if is_stderr { "stderr" } else { "stdout" };
        let _ = tx.send(ProcessEvent::Stderr(format!(
            "\n[freemux] {stream} output reached {max_bytes} bytes cap; further live output truncated.\n"
        )));
    }
}

/// Decode as much of `data` as is valid UTF-8, carrying an incomplete trailing
/// sequence over to the next chunk so multi-byte characters are not garbled.
fn decode_utf8_prefix(data: &[u8], pending: &mut Vec<u8>) -> String {
    match std::str::from_utf8(data) {
        Ok(text) => {
            pending.clear();
            text.to_string()
        }
        Err(err) => {
            let valid = err.valid_up_to();
            if data.len() - valid > MAX_PENDING_BYTES {
                pending.clear();
                return String::from_utf8_lossy(data).into_owned();
            }
            let text = String::from_utf8_lossy(&data[..valid]).into_owned();
            *pending = data[valid..].to_vec();
            text
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_utf8_prefix_carries_incomplete_sequences() {
        let mut pending = Vec::new();
        let text = decode_utf8_prefix("ab".as_bytes(), &mut pending);
        assert_eq!(text, "ab");
        assert!(pending.is_empty());

        // "ş" is 2 bytes; feed only the first one.
        let bytes = "ş".as_bytes();
        let text = decode_utf8_prefix(&bytes[..1], &mut pending);
        assert_eq!(text, "");
        assert_eq!(pending.len(), 1);

        let mut combined = pending.clone();
        combined.extend_from_slice(&bytes[1..]);
        let mut next_pending = Vec::new();
        let text = decode_utf8_prefix(&combined, &mut next_pending);
        assert_eq!(text, "ş");
        assert!(next_pending.is_empty());
    }

    #[tokio::test]
    async fn zero_timeout_disables_deadline() {
        #[cfg(windows)]
        let (program, args) = ("cmd", vec!["/C".into(), "echo ok".into()]);
        #[cfg(not(windows))]
        let (program, args) = ("sh", vec!["-c".into(), "echo ok".into()]);

        let out = run_process(SpawnSpec {
            command: ResolvedCommand {
                program: PathBuf::from(program),
                prefix_args: Vec::new(),
                resolution_kind: crate::resolver::ResolutionKind::DirectBinary,
            },
            args,
            cwd: std::env::current_dir().unwrap(),
            env: Vec::new(),
            timeout: Duration::ZERO,
            idle_timeout: Duration::ZERO,
            max_output_bytes: 1024,
            stdin: None,
            events: None,
            cancel: None,
        })
        .await
        .unwrap();

        assert!(!out.timed_out);
        assert_eq!(out.exit_code, Some(0));
        assert!(out.stdout.contains("ok"));
    }

    #[cfg(unix)]
    fn is_unix_pid_alive_non_zombie(pid: u32) -> bool {
        let alive = std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !alive {
            return false;
        }
        if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            && let Some(rparen) = stat.rfind(')')
        {
            let rest = stat[rparen + 1..].trim_start();
            if rest.starts_with(['Z', 'X']) {
                return false;
            }
        }
        if let Ok(out) = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        {
            let state = String::from_utf8_lossy(&out.stdout);
            let trimmed = state.trim();
            if trimmed.is_empty() || trimmed.starts_with(['Z', 'X']) {
                return false;
            }
        }
        true
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_kills_entire_process_tree_on_unix() {
        let out = run_process(SpawnSpec {
            command: ResolvedCommand {
                program: PathBuf::from("sh"),
                prefix_args: Vec::new(),
                resolution_kind: crate::resolver::ResolutionKind::DirectBinary,
            },
            args: vec!["-c".into(), "sleep 30 & echo $!; wait".into()],
            cwd: std::env::current_dir().unwrap(),
            env: Vec::new(),
            timeout: Duration::from_millis(400),
            idle_timeout: Duration::ZERO,
            max_output_bytes: 4096,
            stdin: None,
            events: None,
            cancel: None,
        })
        .await
        .unwrap();

        assert!(out.timed_out);
        assert!(
            out.elapsed_ms < 5000,
            "grandchild kept pipe open too long: {}ms",
            out.elapsed_ms
        );
        let child_pid: u32 = out
            .stdout
            .lines()
            .next()
            .expect("missing grandchild pid")
            .trim()
            .parse()
            .expect("invalid grandchild pid");
        let mut alive = is_unix_pid_alive_non_zombie(child_pid);
        for _ in 0..20 {
            if !alive {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
            alive = is_unix_pid_alive_non_zombie(child_pid);
        }
        assert!(!alive, "grandchild process {child_pid} survived timeout");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_cmd_fallback_prevents_shell_injection() {
        let dir = tempfile::tempdir().unwrap();
        let cmd_path = dir.path().join("echo_shim.cmd");
        std::fs::write(&cmd_path, "@echo off\r\necho safe-out\r\n").unwrap();
        let canary = dir.path().join("pwned.txt");

        let out = run_process(SpawnSpec {
            command: ResolvedCommand {
                program: cmd_path.clone(),
                prefix_args: Vec::new(),
                resolution_kind: crate::resolver::ResolutionKind::WindowsCmdFallback,
            },
            args: vec![format!("& echo PWNED > {}", canary.display())],
            cwd: dir.path().to_path_buf(),
            env: Vec::new(),
            timeout: Duration::from_secs(10),
            idle_timeout: Duration::ZERO,
            max_output_bytes: 4096,
            stdin: None,
            events: None,
            cancel: None,
        })
        .await
        .unwrap();

        assert_eq!(out.exit_code, Some(0));
        assert!(out.stdout.contains("safe-out"));
        assert!(
            !canary.exists(),
            "shell metacharacters executed command via .cmd fallback!"
        );

        let multiline_err = run_process(SpawnSpec {
            command: ResolvedCommand {
                program: cmd_path,
                prefix_args: Vec::new(),
                resolution_kind: crate::resolver::ResolutionKind::WindowsCmdFallback,
            },
            args: vec!["line1\n& echo PWNED".to_string()],
            cwd: dir.path().to_path_buf(),
            env: Vec::new(),
            timeout: Duration::from_secs(10),
            idle_timeout: Duration::ZERO,
            max_output_bytes: 4096,
            stdin: None,
            events: None,
            cancel: None,
        })
        .await
        .unwrap_err();
        assert!(multiline_err.to_string().contains("multi-line"));
    }

    #[test]
    fn validate_spawn_limits_enforces_windows_and_unix_bounds() {
        let base_spec = |kind, arg: String| SpawnSpec {
            command: ResolvedCommand {
                program: PathBuf::from("agent"),
                prefix_args: Vec::new(),
                resolution_kind: kind,
            },
            args: vec![arg],
            cwd: PathBuf::from("."),
            env: Vec::new(),
            timeout: Duration::from_secs(10),
            idle_timeout: Duration::ZERO,
            max_output_bytes: 4096,
            stdin: None,
            events: None,
            cancel: None,
        };

        let win_too_long = base_spec(
            crate::resolver::ResolutionKind::DirectBinary,
            "a".repeat(31_000),
        );
        let err = validate_spawn_limits(&win_too_long, true)
            .unwrap_err()
            .to_string();
        assert!(err.contains("CreateProcess"), "{err}");

        let win_cmd_too_long = base_spec(
            crate::resolver::ResolutionKind::WindowsCmdFallback,
            "a".repeat(8_000),
        );
        let err = validate_spawn_limits(&win_cmd_too_long, true)
            .unwrap_err()
            .to_string();
        assert!(err.contains(".cmd fallback"), "{err}");

        let unix_single_too_long = base_spec(
            crate::resolver::ResolutionKind::DirectBinary,
            "a".repeat(121 * 1024),
        );
        let err = validate_spawn_limits(&unix_single_too_long, false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("MAX_ARG_STRLEN"), "{err}");

        let unix_total_too_long = SpawnSpec {
            args: vec!["a".repeat(105 * 1024), "b".repeat(105 * 1024)],
            ..base_spec(crate::resolver::ResolutionKind::DirectBinary, String::new())
        };
        let err = validate_spawn_limits(&unix_total_too_long, false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("ARG_MAX"), "{err}");
    }

    #[tokio::test]
    async fn pipes_large_stdin_without_deadlock() {
        #[cfg(windows)]
        let (_dir, program, args) = {
            let dir = tempfile::tempdir().unwrap();
            let script = dir.path().join("count_lines.cmd");
            std::fs::write(
                &script,
                "@echo off\r\n%SystemRoot%\\System32\\find.exe /c /v \"\"\r\n",
            )
            .unwrap();
            (
                dir,
                script.to_string_lossy().into_owned(),
                Vec::<String>::new(),
            )
        };
        #[cfg(not(windows))]
        let (_dir, program, args) = (
            tempfile::tempdir().unwrap(),
            "sh".to_string(),
            vec!["-c".to_string(), "wc -l".to_string()],
        );

        let line = format!("{}\n", "x".repeat(80));
        let payload = line.repeat(2000);
        let out = run_process(SpawnSpec {
            command: ResolvedCommand {
                program: PathBuf::from(program),
                prefix_args: Vec::new(),
                resolution_kind: crate::resolver::ResolutionKind::DirectBinary,
            },
            args,
            cwd: std::env::current_dir().unwrap(),
            env: Vec::new(),
            timeout: Duration::from_secs(15),
            idle_timeout: Duration::ZERO,
            max_output_bytes: 16 * 1024,
            stdin: Some(payload),
            events: None,
            cancel: None,
        })
        .await
        .unwrap();

        assert_eq!(out.exit_code, Some(0));
        assert!(out.stdout.contains("2000"), "stdout: {}", out.stdout);
    }

    #[tokio::test]
    async fn child_exiting_early_ignores_broken_stdin_pipe() {
        #[cfg(windows)]
        let (program, args) = ("cmd", vec!["/C".into(), "echo done".into()]);
        #[cfg(not(windows))]
        let (program, args) = ("sh", vec!["-c".into(), "echo done".into()]);

        let payload = "x".repeat(160 * 1024);
        let out = run_process(SpawnSpec {
            command: ResolvedCommand {
                program: PathBuf::from(program),
                prefix_args: Vec::new(),
                resolution_kind: crate::resolver::ResolutionKind::DirectBinary,
            },
            args,
            cwd: std::env::current_dir().unwrap(),
            env: Vec::new(),
            timeout: Duration::from_secs(10),
            idle_timeout: Duration::ZERO,
            max_output_bytes: 4096,
            stdin: Some(payload),
            events: None,
            cancel: None,
        })
        .await
        .unwrap();

        assert_eq!(out.exit_code, Some(0));
        assert!(out.stdout.contains("done"), "stdout: {}", out.stdout);
    }

    #[tokio::test]
    async fn read_capped_notifies_once_when_output_exceeds_cap() {
        let payload = b"0123456789abcdefghijklmnopqrstuvwxyz".to_vec();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let out = SharedBytes::default();
        read_capped(
            std::io::Cursor::new(payload),
            16,
            Some(tx),
            false,
            None,
            &out,
        )
        .await;

        assert_eq!(take_bytes(&out), b"0123456789abcdef");
        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }
        let notices: Vec<_> = events
            .iter()
            .filter(|ev| matches!(ev, ProcessEvent::Stderr(msg) if msg.contains("further live output truncated")))
            .collect();
        assert_eq!(notices.len(), 1, "events={events:?}");
    }

    #[tokio::test]
    async fn idle_timeout_kills_silent_process() {
        #[cfg(windows)]
        let (program, args) = ("cmd", vec!["/C".into(), "ping -n 5 127.0.0.1 >nul".into()]);
        #[cfg(not(windows))]
        let (program, args) = ("sh", vec!["-c".into(), "sleep 4".into()]);

        let out = run_process(SpawnSpec {
            command: ResolvedCommand {
                program: PathBuf::from(program),
                prefix_args: Vec::new(),
                resolution_kind: crate::resolver::ResolutionKind::DirectBinary,
            },
            args,
            cwd: std::env::current_dir().unwrap(),
            env: Vec::new(),
            timeout: Duration::from_secs(15),
            idle_timeout: Duration::from_millis(400),
            max_output_bytes: 4096,
            stdin: None,
            events: None,
            cancel: None,
        })
        .await
        .unwrap();

        assert!(out.timed_out, "expected timed_out");
        assert!(out.idle_timed_out, "expected idle_timed_out");
        assert!(out.elapsed_ms < 3000, "elapsed_ms={}", out.elapsed_ms);
    }

    #[tokio::test]
    async fn idle_timeout_resets_when_output_arrives() {
        #[cfg(windows)]
        let (program, args) = (
            "cmd",
            vec![
                "/C".into(),
                "echo 1 & ping -n 2 127.0.0.1 >nul & echo 2 & ping -n 2 127.0.0.1 >nul & echo 3"
                    .into(),
            ],
        );
        #[cfg(not(windows))]
        let (program, args) = (
            "sh",
            vec![
                "-c".into(),
                "for i in 1 2 3; do echo $i; sleep 0.6; done".into(),
            ],
        );

        let out = run_process(SpawnSpec {
            command: ResolvedCommand {
                program: PathBuf::from(program),
                prefix_args: Vec::new(),
                resolution_kind: crate::resolver::ResolutionKind::DirectBinary,
            },
            args,
            cwd: std::env::current_dir().unwrap(),
            env: Vec::new(),
            timeout: Duration::from_secs(15),
            idle_timeout: Duration::from_millis(1600),
            max_output_bytes: 4096,
            stdin: None,
            events: None,
            cancel: None,
        })
        .await
        .unwrap();

        assert!(!out.timed_out, "unexpected timeout: {out:?}");
        assert!(!out.idle_timed_out, "unexpected idle timeout: {out:?}");
        assert_eq!(out.exit_code, Some(0));
    }

    /// A worker that starts a background process (a dev server, a file watcher) and exits must
    /// not keep the run open for as long as that process lives.
    #[tokio::test]
    async fn background_process_holding_the_pipes_does_not_outlive_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("still-alive.txt");
        #[cfg(windows)]
        let (program, args) = {
            std::fs::write(
                dir.path().join("background.cmd"),
                "@echo off\r\necho x > background-started.txt\r\nping -n 7 127.0.0.1 >nul\r\necho x > still-alive.txt\r\n",
            )
            .unwrap();
            let script = dir.path().join("worker.cmd");
            std::fs::write(
                &script,
                "@echo off\r\nstart /b cmd /c .\\background.cmd\r\necho done\r\n",
            )
            .unwrap();
            (script, Vec::<String>::new())
        };
        #[cfg(not(windows))]
        let (program, args) = (
            PathBuf::from("sh"),
            vec![
                "-c".to_string(),
                "(echo x > background-started.txt; sleep 6; echo x > still-alive.txt) & echo done"
                    .to_string(),
            ],
        );

        let out = run_process(SpawnSpec {
            command: ResolvedCommand {
                program,
                prefix_args: Vec::new(),
                resolution_kind: crate::resolver::ResolutionKind::DirectBinary,
            },
            args,
            cwd: dir.path().to_path_buf(),
            env: Vec::new(),
            timeout: Duration::ZERO,
            idle_timeout: Duration::ZERO,
            max_output_bytes: 4096,
            stdin: None,
            events: None,
            cancel: None,
        })
        .await
        .unwrap();

        assert!(out.elapsed_ms < 5000, "run hung for {} ms", out.elapsed_ms);
        assert_eq!(out.exit_code, Some(0));
        assert!(!out.timed_out);
        assert!(out.stdout.contains("done"), "stdout: {}", out.stdout);

        tokio::time::sleep(Duration::from_millis(
            7500u64.saturating_sub(out.elapsed_ms),
        ))
        .await;
        assert!(dir.path().join("background-started.txt").exists());
        assert!(!marker.exists(), "background process survived the run");
    }
}
