use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

use crate::resolver::ResolvedCommand;

/// How often the child process is polled for exit, timeout and cancellation.
const POLL_INTERVAL: Duration = Duration::from_millis(100);
/// Upper bound for a carried-over incomplete UTF-8 sequence.
const MAX_PENDING_BYTES: usize = 16;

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
    pub max_output_bytes: usize,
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
    pub elapsed_ms: u64,
}

/// Spawn a process with `stdin = null`, bounded concurrent stdout/stderr readers,
/// and deterministic timeout, cancellation and process-tree termination.
pub async fn run_process(spec: SpawnSpec) -> Result<ProcessOutput> {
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

    let start = Instant::now();
    let mut cmd = Command::new(&spec.command.program);
    cmd.args(&spec.command.prefix_args)
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .stdin(Stdio::null())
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

    let stdout_pipe = child.stdout.take().context("Missing stdout pipe")?;
    let stderr_pipe = child.stderr.take().context("Missing stderr pipe")?;

    let cap = spec.max_output_bytes;
    let stdout_task = tokio::spawn(read_capped(stdout_pipe, cap, spec.events.clone(), false));
    let stderr_task = tokio::spawn(read_capped(stderr_pipe, cap, spec.events.clone(), true));

    let pid = child.id();
    let deadline = (!spec.timeout.is_zero()).then(|| tokio::time::Instant::now() + spec.timeout);
    let cancel = spec.cancel.clone();
    let mut timed_out = false;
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
        terminate_process_tree(&mut child, pid).await;
    }

    let stdout_bytes = stdout_task.await.unwrap_or_default();
    let stderr_bytes = stderr_task.await.unwrap_or_default();

    Ok(ProcessOutput {
        exit_code,
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        timed_out,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}

async fn read_capped<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    max_bytes: usize,
    sink: Option<mpsc::UnboundedSender<ProcessEvent>>,
    is_stderr: bool,
) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut pending: Vec<u8> = Vec::new();

    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                let mut data = std::mem::take(&mut pending);
                data.extend_from_slice(&chunk[..n]);

                if buf.len() < max_bytes {
                    let remaining = max_bytes - buf.len();
                    let take = remaining.min(data.len());
                    buf.extend_from_slice(&data[..take]);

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
                }
            }
            Err(_) => break,
        }
    }
    buf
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

pub(crate) async fn terminate_process_tree(child: &mut tokio::process::Child, pid: Option<u32>) {
    #[cfg(windows)]
    if let Some(pid_val) = pid {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid_val.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
    #[cfg(unix)]
    if let Some(pid_val) = pid
        && pid_val > 0
    {
        let pgid = format!("-{pid_val}");
        #[cfg(any(
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd"
        ))]
        let _ = Command::new("kill")
            .args(["-KILL", &pgid])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;

        #[cfg(not(any(
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd"
        )))]
        {
            let status = Command::new("kill")
                .args(["-KILL", "--", &pgid])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
            if !matches!(status, Ok(s) if s.success()) {
                let _ = Command::new("kill")
                    .args(["-KILL", &pgid])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .await;
            }
        }
    }
    #[cfg(not(any(windows, unix)))]
    let _ = pid;

    let _ = child.kill().await;
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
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
            max_output_bytes: 1024,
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
            max_output_bytes: 4096,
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
            max_output_bytes: 4096,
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
            max_output_bytes: 4096,
            events: None,
            cancel: None,
        })
        .await
        .unwrap_err();
        assert!(multiline_err.to_string().contains("multi-line"));
    }
}
