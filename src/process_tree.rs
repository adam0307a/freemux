//! Ownership of a spawned process together with everything it starts.
//!
//! A worker CLI starts helpers of its own (shells, language servers, dev servers). Killing only
//! the worker leaves those behind, and so does freemux dying before it could kill anything.
//! [`ProcessTree`] ties the whole tree to one value: dropping it ends the tree.
//!
//! * Windows: the tree lives in a Job Object that the OS ends when its last handle closes, so it
//!   also ends when freemux itself is killed.
//! * Unix: the child leads its own process group (spawn it with `process_group(0)`), which is
//!   killed on terminate and on drop. A `SIGKILL` of freemux itself cannot be observed there.

use std::process::Stdio;
use std::time::Duration;

use tokio::process::{Child, Command};
#[cfg(windows)]
use win32job::{ExtendedLimitInfo, Job};

/// How long to wait for a killed child to be reaped.
const REAP_GRACE: Duration = Duration::from_secs(2);

/// A child process and its descendants. Ends them when dropped, unless [`release`]d.
///
/// [`release`]: ProcessTree::release
pub(crate) struct ProcessTree {
    pid: Option<u32>,
    #[cfg(windows)]
    job: Option<Job>,
    #[cfg(unix)]
    armed: bool,
}

impl ProcessTree {
    /// Take ownership of a child's tree. Call it right after spawning the child.
    pub(crate) fn attach(child: &Child) -> Self {
        Self {
            pid: child.id(),
            #[cfg(windows)]
            job: job_containing(child),
            #[cfg(unix)]
            armed: true,
        }
    }

    /// Kill the child and all of its descendants, then reap the child.
    pub(crate) async fn terminate(&mut self, child: &mut Child) {
        self.kill_all().await;
        let _ = child.kill().await;
        let _ = tokio::time::timeout(REAP_GRACE, child.wait()).await;
    }

    /// Kill every process of the tree that is still running. Also works once the child itself
    /// has exited and only processes it left behind remain.
    pub(crate) async fn kill_all(&mut self) {
        // Once killed, the id may be given to an unrelated process: never signal it again.
        let pid = self.pid.take();
        #[cfg(windows)]
        if self.job.take().is_none()
            && let Some(pid) = pid
        {
            // No job (the OS refused one): fall back to walking the parent links.
            let _ = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
        }
        #[cfg(unix)]
        if let Some(pid) = pid {
            for args in kill_group_args(pid) {
                let status = Command::new("kill")
                    .args(args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .await;
                if matches!(status, Ok(s) if s.success()) {
                    break;
                }
            }
        }
    }

    /// Give up ownership after a clean end: a process that was deliberately detached (its output
    /// redirected elsewhere) may keep running.
    pub(crate) fn release(mut self) {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            // Without its limits, closing the job no longer ends what is still in it.
            let _ = job.set_extended_limit_info(&ExtendedLimitInfo::new());
        }
        #[cfg(unix)]
        {
            self.armed = false;
        }
    }
}

#[cfg(unix)]
impl Drop for ProcessTree {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let Some(pid) = self.pid else { return };
        for args in kill_group_args(pid) {
            let status = std::process::Command::new("kill")
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if matches!(status, Ok(s) if s.success()) {
                break;
            }
        }
    }
}

/// Argument lists for `kill` that address the process group led by `pid`, in the order to try
/// them: BSD `kill` does not accept the `--` that GNU `kill` wants before a negative id.
#[cfg(unix)]
fn kill_group_args(pid: u32) -> Vec<Vec<String>> {
    let group = format!("-{pid}");
    let plain = vec!["-KILL".to_string(), group.clone()];
    if cfg!(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )) {
        vec![plain]
    } else {
        vec![vec!["-KILL".to_string(), "--".to_string(), group], plain]
    }
}

/// A job holding the child and all it starts, which the OS ends when the job is dropped or
/// freemux exits in any way. `None` when the OS refuses.
#[cfg(windows)]
fn job_containing(child: &Child) -> Option<Job> {
    let mut limits = ExtendedLimitInfo::new();
    // Breakaway stays allowed: without it, a tool that detaches a daemon with
    // `CREATE_BREAKAWAY_FROM_JOB` would fail to start it at all.
    limits.limit_kill_on_job_close().limit_breakaway_ok();
    let job = Job::create_with_limit_info(&limits).ok()?;
    job.assign_process(child.raw_handle()? as isize).ok()?;
    Some(job)
}
