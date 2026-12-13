//! In-memory registry of background MCP jobs (`background: true` on run tools).
//!
//! A job wraps one `run_agent` / `run_chain` / `run_parallel` call in a tokio task so the
//! host gets a `job_id` back immediately and polls `job_status` / `job_result` instead of
//! holding a tool call open for minutes. Jobs live only as long as the MCP server process.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::watch;
use uuid::Uuid;

/// Finished jobs kept for `job_result`; the oldest finished ones are evicted beyond this.
const MAX_FINISHED_JOBS: usize = 100;
/// Jobs allowed to run at once; further `background: true` calls are refused until one finishes.
pub const MAX_RUNNING_JOBS: usize = 32;
/// Upper bound for `job_result.wait_sec` so one poll cannot outlive typical host tool timeouts.
pub const MAX_WAIT_SEC: u64 = 300;

/// Process-wide job registry shared by every MCP request handler.
pub static JOBS: LazyLock<JobStore> = LazyLock::new(JobStore::default);

#[derive(Default)]
pub struct JobStore {
    inner: Mutex<BTreeMap<String, JobEntry>>,
    /// Monotonic counter for start order (`seq`) and finish order (`finished_seq`).
    counter: AtomicU64,
}

struct JobEntry {
    tool: String,
    label: String,
    seq: u64,
    /// Set when the job finishes; eviction drops the earliest-finished jobs first.
    finished_seq: Option<u64>,
    started: Instant,
    elapsed_ms: Option<u128>,
    status: &'static str,
    /// Full MCP tool response (`content` / `structuredContent` / `isError`) once finished.
    response: Option<Value>,
    cancel_tx: watch::Sender<bool>,
    done_rx: watch::Receiver<bool>,
}

impl JobEntry {
    fn snapshot(&self, id: &str) -> Value {
        json!({
            "job_id": id,
            "tool": self.tool,
            "label": self.label,
            "status": self.status,
            "elapsed_ms": self
                .elapsed_ms
                .unwrap_or_else(|| self.started.elapsed().as_millis()),
        })
    }
}

impl JobStore {
    /// Spawn `make(cancel_rx)` as a background job and return its id immediately.
    /// The future must resolve to a full MCP tool response value. A panic inside it is
    /// reported as a failed job instead of leaving the job `running` forever.
    pub fn start<F, Fut>(
        &'static self,
        tool: &str,
        label: String,
        make: F,
    ) -> Result<String, String>
    where
        F: FnOnce(watch::Receiver<bool>) -> Fut,
        Fut: Future<Output = Value> + Send + 'static,
    {
        let id = format!("job_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (done_tx, done_rx) = watch::channel(false);

        {
            let mut jobs = self.lock();
            let running = jobs.values().filter(|j| j.response.is_none()).count();
            if running >= MAX_RUNNING_JOBS {
                return Err(format!(
                    "Too many background jobs running ({running}); wait for one with job_result or stop one with cancel_job."
                ));
            }
            let seq = self.counter.fetch_add(1, Ordering::Relaxed);
            jobs.insert(
                id.clone(),
                JobEntry {
                    tool: tool.to_string(),
                    label,
                    seq,
                    finished_seq: None,
                    started: Instant::now(),
                    elapsed_ms: None,
                    status: "running",
                    response: None,
                    cancel_tx,
                    done_rx,
                },
            );
        }

        let fut = make(cancel_rx);
        let job_id = id.clone();
        tokio::spawn(async move {
            let response = match tokio::spawn(fut).await {
                Ok(response) => response,
                Err(e) => json!({
                    "content": [{ "type": "text", "text": format!("Background job panicked: {e}") }],
                    "isError": true
                }),
            };
            self.finish(&job_id, response);
            let _ = done_tx.send(true);
        });
        Ok(id)
    }

    fn finish(&self, id: &str, response: Value) {
        let mut jobs = self.lock();
        if let Some(job) = jobs.get_mut(id) {
            let is_error = response["isError"].as_bool().unwrap_or(false);
            // A cancel that arrives after a successful run must not relabel it.
            job.status = if !is_error {
                "completed"
            } else if *job.cancel_tx.borrow() {
                "cancelled"
            } else {
                "failed"
            };
            job.finished_seq = Some(self.counter.fetch_add(1, Ordering::Relaxed));
            job.elapsed_ms = Some(job.started.elapsed().as_millis());
            job.response = Some(response);
        }
        evict_finished(&mut jobs);
    }

    /// Status snapshot of one job, or of every known job (newest first) when `id` is `None`.
    pub fn status(&self, id: Option<&str>) -> Result<Value, String> {
        let jobs = self.lock();
        match id {
            Some(id) => jobs
                .get(id)
                .map(|j| j.snapshot(id))
                .ok_or_else(|| unknown_job(id)),
            None => {
                let mut all: Vec<(&String, &JobEntry)> = jobs.iter().collect();
                all.sort_by_key(|(_, j)| std::cmp::Reverse(j.seq));
                Ok(json!({
                    "jobs": all.into_iter().map(|(id, j)| j.snapshot(id)).collect::<Vec<_>>()
                }))
            }
        }
    }

    /// Wait up to `wait_sec` for the job to finish, then return its snapshot plus the
    /// original tool response when done.
    pub async fn result(&self, id: &str, wait_sec: u64) -> Result<(Value, Option<Value>), String> {
        let mut done_rx = {
            let jobs = self.lock();
            jobs.get(id).ok_or_else(|| unknown_job(id))?.done_rx.clone()
        };
        let wait = Duration::from_secs(wait_sec.min(MAX_WAIT_SEC));
        if !wait.is_zero() {
            let _ = tokio::time::timeout(wait, done_rx.wait_for(|done| *done)).await;
        }
        let jobs = self.lock();
        let job = jobs.get(id).ok_or_else(|| unknown_job(id))?;
        Ok((job.snapshot(id), job.response.clone()))
    }

    /// Signal cancellation; running CLI processes are terminated by the backend runner.
    pub fn cancel(&self, id: &str) -> Result<Value, String> {
        let jobs = self.lock();
        let job = jobs.get(id).ok_or_else(|| unknown_job(id))?;
        if job.response.is_none() {
            let _ = job.cancel_tx.send(true);
        }
        Ok(job.snapshot(id))
    }

    /// Cancel all currently running jobs and wait up to `grace` for them to finish cleaning up.
    /// Returns the number of running jobs signalled.
    pub async fn cancel_all_and_wait(&self, grace: Duration) -> usize {
        let waiters: Vec<watch::Receiver<bool>> = {
            let jobs = self.lock();
            jobs.values()
                .filter(|job| job.response.is_none())
                .map(|job| {
                    let _ = job.cancel_tx.send(true);
                    job.done_rx.clone()
                })
                .collect()
        };
        let count = waiters.len();
        if count == 0 {
            return 0;
        }
        let _ = tokio::time::timeout(grace, async {
            for mut rx in waiters {
                let _ = rx.wait_for(|done| *done).await;
            }
        })
        .await;
        count
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, JobEntry>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn evict_finished(jobs: &mut BTreeMap<String, JobEntry>) {
    let mut finished: Vec<(u64, String)> = jobs
        .iter()
        .filter_map(|(id, j)| j.finished_seq.map(|f| (f, id.clone())))
        .collect();
    if finished.len() <= MAX_FINISHED_JOBS {
        return;
    }
    finished.sort();
    let excess = finished.len() - MAX_FINISHED_JOBS;
    for (_, id) in finished.into_iter().take(excess) {
        jobs.remove(&id);
    }
}

fn unknown_job(id: &str) -> String {
    format!("Unknown job_id '{id}' (jobs are kept in memory only while this MCP server runs).")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn job_runs_in_background_and_returns_response() {
        let id = JOBS
            .start("run_agent", "demo".to_string(), |_cancel| async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                json!({ "content": [], "isError": false })
            })
            .unwrap();

        let snap = JOBS.status(Some(&id)).unwrap();
        assert_eq!(snap["status"], "running");

        let (snap, response) = JOBS.result(&id, 5).await.unwrap();
        assert_eq!(snap["status"], "completed");
        assert_eq!(response.unwrap()["isError"], false);
    }

    #[tokio::test]
    async fn cancel_marks_job_cancelled() {
        let id = JOBS
            .start(
                "run_chain",
                "cancel-me".to_string(),
                |mut cancel| async move {
                    let _ = cancel.wait_for(|c| *c).await;
                    json!({ "content": [], "isError": true })
                },
            )
            .unwrap();
        JOBS.cancel(&id).unwrap();
        let (snap, _) = JOBS.result(&id, 5).await.unwrap();
        assert_eq!(snap["status"], "cancelled");
    }

    #[tokio::test]
    async fn panicking_job_is_reported_failed() {
        let id = JOBS
            .start("run_agent", "panics".to_string(), |_cancel| async {
                panic!("boom");
            })
            .unwrap();
        let (snap, response) = JOBS.result(&id, 5).await.unwrap();
        assert_eq!(snap["status"], "failed");
        assert_eq!(response.unwrap()["isError"], true);
    }

    #[test]
    fn unknown_job_is_an_error() {
        assert!(JOBS.status(Some("job_missing")).is_err());
        assert!(JOBS.cancel("job_missing").is_err());
    }

    #[tokio::test]
    async fn cancel_all_and_wait_stops_running_jobs() {
        let store: &'static JobStore = Box::leak(Box::new(JobStore::default()));
        let mut ids = Vec::new();
        for idx in 0..2 {
            let id = store
                .start("run_agent", format!("job-{idx}"), |mut cancel| async move {
                    let _ = cancel.wait_for(|c| *c).await;
                    json!({ "content": [], "isError": true })
                })
                .unwrap();
            ids.push(id);
        }

        let signalled = store.cancel_all_and_wait(Duration::from_secs(5)).await;
        assert_eq!(signalled, 2);
        for id in &ids {
            let snap = store.status(Some(id)).unwrap();
            assert_eq!(snap["status"], "cancelled", "{snap}");
        }
        assert_eq!(store.cancel_all_and_wait(Duration::from_secs(1)).await, 0);
    }
}
