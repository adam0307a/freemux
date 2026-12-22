//! Concurrent fan-out of independent subagent runs (`run_parallel` / `freemux parallel`).
//!
//! Each task is a fully resolved [`RunRequest`]; tasks run at the same time
//! (bounded by `max_concurrency`), each in its own worktree when requested, and
//! results come back in the original task order.

use std::sync::Arc;
use std::time::Instant;

use serde::Serialize;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;

use crate::backends::{RunRequest, RunResult, execute_backend};

/// Hard upper bound on tasks per call, to keep one request from spawning a swarm of CLIs.
pub const MAX_PARALLEL_TASKS: usize = 16;
/// Default number of tasks running at once when the caller does not set `max_concurrency`.
pub const DEFAULT_MAX_CONCURRENCY: usize = 4;

/// One labelled task inside a parallel fan-out.
#[derive(Debug, Clone)]
pub struct ParallelTask {
    pub label: String,
    pub request: RunRequest,
}

/// Normalized parallel execution request.
#[derive(Debug, Clone)]
pub struct ParallelRequest {
    pub tasks: Vec<ParallelTask>,
    pub max_concurrency: usize,
    pub cancel: Option<watch::Receiver<bool>>,
}

/// Outcome of one task inside a parallel fan-out.
#[derive(Debug, Clone, Serialize)]
pub struct ParallelTaskResult {
    pub index: usize,
    pub label: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<RunResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Aggregated result of a parallel fan-out, in original task order.
#[derive(Debug, Clone, Serialize)]
pub struct ParallelResult {
    /// `success` when every task succeeded, `partial` when some did, `error` when none did.
    pub status: String,
    pub succeeded: usize,
    pub failed: usize,
    pub total_elapsed_ms: u128,
    pub results: Vec<ParallelTaskResult>,
}

/// Run all tasks concurrently (at most `max_concurrency` at a time) and collect their results.
pub async fn execute_parallel(req: ParallelRequest) -> ParallelResult {
    let start = Instant::now();
    let total = req.tasks.len();
    let limit = req.max_concurrency.clamp(1, MAX_PARALLEL_TASKS);
    let semaphore = Arc::new(Semaphore::new(limit));
    let mut set = JoinSet::new();

    for (index, task) in req.tasks.into_iter().enumerate() {
        let semaphore = Arc::clone(&semaphore);
        let cancel = req.cancel.clone();
        set.spawn(async move {
            let Ok(_permit) = semaphore.acquire_owned().await else {
                return failed_task(
                    index,
                    task.label,
                    "cancelled",
                    "Semaphore closed".to_string(),
                );
            };
            if cancel.as_ref().is_some_and(|c| *c.borrow()) {
                return failed_task(
                    index,
                    task.label,
                    "cancelled",
                    "Cancelled before start".to_string(),
                );
            }
            let mut run_req = task.request;
            run_req.cancel = cancel;
            match execute_backend(run_req).await {
                Ok(res) => ParallelTaskResult {
                    index,
                    label: task.label,
                    status: res.status.clone(),
                    run: Some(res),
                    error: None,
                },
                Err(e) => failed_task(index, task.label, "error", format!("Execution failed: {e}")),
            }
        });
    }

    let mut results: Vec<Option<ParallelTaskResult>> = vec![None; total];
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(res) => {
                let idx = res.index;
                results[idx] = Some(res);
            }
            Err(e) => tracing::warn!("parallel task panicked: {e}"),
        }
    }

    let results: Vec<ParallelTaskResult> = results
        .into_iter()
        .enumerate()
        .map(|(index, r)| {
            r.unwrap_or_else(|| {
                failed_task(
                    index,
                    format!("task-{}", index + 1),
                    "error",
                    "Task panicked".to_string(),
                )
            })
        })
        .collect();

    let succeeded = results.iter().filter(|r| r.status == "success").count();
    let failed = results.len() - succeeded;
    let status = if failed == 0 {
        "success"
    } else if succeeded > 0 {
        "partial"
    } else {
        "error"
    };

    ParallelResult {
        status: status.to_string(),
        succeeded,
        failed,
        total_elapsed_ms: start.elapsed().as_millis(),
        results,
    }
}

fn failed_task(index: usize, label: String, status: &str, error: String) -> ParallelTaskResult {
    ParallelTaskResult {
        index,
        label,
        status: status.to_string(),
        run: None,
        error: Some(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::{BackendKind, PermissionMode};

    /// A worktree request in a directory that is not a git repo: it fails fast and
    /// deterministically without spawning a real CLI.
    fn non_git_req(backend: BackendKind, dir: &std::path::Path) -> RunRequest {
        RunRequest {
            backend,
            agent_name: None,
            system_prompt: None,
            prompt: "hello".to_string(),
            cwd: dir.to_path_buf(),
            model: None,
            cli_agent: None,
            variant: None,
            permission: PermissionMode::ReadOnly,
            files: Vec::new(),
            session_id: None,
            timeout_sec: 5,
            idle_timeout_sec: 0,
            isolate_state: true,
            fallback: Vec::new(),
            worktree: true,
            verify: None,
            verify_retries: 0,
            events: None,
            cancel: None,
            questions: None,
        }
    }

    #[tokio::test]
    async fn keeps_task_order_and_reports_failures() {
        let dir = tempfile::tempdir().unwrap();
        let res = execute_parallel(ParallelRequest {
            tasks: vec![
                ParallelTask {
                    label: "first".to_string(),
                    request: non_git_req(BackendKind::Opencode, dir.path()),
                },
                ParallelTask {
                    label: "second".to_string(),
                    request: non_git_req(BackendKind::Codex, dir.path()),
                },
            ],
            max_concurrency: 2,
            cancel: None,
        })
        .await;

        assert_eq!(res.status, "error");
        assert_eq!(res.succeeded, 0);
        assert_eq!(res.failed, 2);
        assert_eq!(res.results[0].label, "first");
        assert_eq!(res.results[1].label, "second");
        assert!(res.results.iter().all(|r| r.error.is_some()));
    }

    #[tokio::test]
    async fn cancelled_before_start_skips_execution() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = watch::channel(true);
        let res = execute_parallel(ParallelRequest {
            tasks: vec![ParallelTask {
                label: "only".to_string(),
                request: non_git_req(BackendKind::Claude, dir.path()),
            }],
            max_concurrency: 1,
            cancel: Some(rx),
        })
        .await;
        drop(tx);
        assert_eq!(res.results[0].status, "cancelled");
    }

    #[tokio::test]
    async fn empty_task_list_returns_success() {
        let res = execute_parallel(ParallelRequest {
            tasks: Vec::new(),
            max_concurrency: 4,
            cancel: None,
        })
        .await;

        assert_eq!(res.status, "success");
        assert_eq!(res.succeeded, 0);
        assert_eq!(res.failed, 0);
        assert!(res.results.is_empty());
    }

    #[tokio::test]
    async fn max_concurrency_zero_clamps_and_preserves_order() {
        let dir = tempfile::tempdir().unwrap();
        let res = execute_parallel(ParallelRequest {
            tasks: vec![
                ParallelTask {
                    label: "a".to_string(),
                    request: non_git_req(BackendKind::Opencode, dir.path()),
                },
                ParallelTask {
                    label: "b".to_string(),
                    request: non_git_req(BackendKind::Codex, dir.path()),
                },
                ParallelTask {
                    label: "c".to_string(),
                    request: non_git_req(BackendKind::Deepseek, dir.path()),
                },
            ],
            max_concurrency: 0,
            cancel: None,
        })
        .await;

        assert_eq!(res.status, "error");
        assert_eq!(res.succeeded, 0);
        assert_eq!(res.failed, 3);
        let labels: Vec<&str> = res.results.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, vec!["a", "b", "c"]);
        let indices: Vec<usize> = res.results.iter().map(|r| r.index).collect();
        assert_eq!(indices, vec![0, 1, 2]);
    }
}
