use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch};

use super::jobs::JOBS;
use super::policy::{validate_mcp_cwd, validate_mcp_worktree_action};
use super::prepare::{PreparedRun, prepare_run};
use super::schema::handle_tools_list;
use crate::backends::{BackendKind, detect_all_backends, execute_backend};
use crate::config::AppConfig;
use crate::parallel::execute_parallel;
use crate::pipeline::execute_pipeline;
use crate::worktree;

#[cfg(feature = "tui")]
pub use super::prepare::fallback_for;
pub use super::prepare::{RunAgentArgs, resolve_run_request};

const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
pub(crate) const MAX_JSONRPC_LINE_BYTES: usize = 4 * 1024 * 1024;
const MAX_CONCURRENT_REQUESTS: usize = 32;
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Default, Clone)]
pub(super) struct InFlightCancels {
    inner: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
}

impl InFlightCancels {
    pub(super) fn register(&self, id: &Value) -> (String, watch::Receiver<bool>) {
        let key = serde_json::to_string(id).unwrap_or_default();
        let (tx, rx) = watch::channel(false);
        if let Ok(mut guard) = self.inner.lock() {
            guard.insert(key.clone(), tx);
        }
        (key, rx)
    }

    pub(super) fn cancel(&self, id: &Value) -> bool {
        let key = serde_json::to_string(id).unwrap_or_default();
        if let Ok(guard) = self.inner.lock()
            && let Some(tx) = guard.get(&key)
        {
            let _ = tx.send(true);
            return true;
        }
        false
    }

    pub(super) fn remove(&self, key: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.remove(key);
        }
    }

    pub(super) fn cancel_all(&self) {
        if let Ok(guard) = self.inner.lock() {
            for tx in guard.values() {
                let _ = tx.send(true);
            }
        }
    }
}

struct InFlightGuard {
    registry: InFlightCancels,
    key: String,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.registry.remove(&self.key);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum BoundedLine {
    Eof,
    Line(String),
    TooLong,
    InvalidUtf8,
}

pub(super) async fn read_bounded_line<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<BoundedLine> {
    let mut buf = Vec::new();
    let mut oversized = false;
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            if buf.is_empty() && !oversized {
                return Ok(BoundedLine::Eof);
            }
            break;
        }
        if let Some(nl) = chunk.iter().position(|&b| b == b'\n') {
            if !oversized {
                if buf.len().saturating_add(nl) > max_bytes {
                    oversized = true;
                    buf.clear();
                } else {
                    buf.extend_from_slice(&chunk[..nl]);
                }
            }
            reader.consume(nl + 1);
            break;
        }
        let len = chunk.len();
        if !oversized {
            if buf.len().saturating_add(len) > max_bytes {
                oversized = true;
                buf.clear();
            } else {
                buf.extend_from_slice(chunk);
            }
        }
        reader.consume(len);
    }
    if oversized {
        return Ok(BoundedLine::TooLong);
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    match String::from_utf8(buf) {
        Ok(line) => Ok(BoundedLine::Line(line)),
        Err(_) => Ok(BoundedLine::InvalidUtf8),
    }
}

/// Run the newline-delimited JSON-RPC 2.0 MCP server over stdio.
pub async fn serve_stdio(cfg: AppConfig) -> Result<()> {
    crate::quota::set_enabled(cfg.quota.enabled);
    let cfg = Arc::new(cfg);
    // Keep MCP startup free of unsolicited credential reads or network traffic;
    // quota refreshes run lazily when `list_backends` is called (if enabled).
    if crate::quota::is_enabled() {
        crate::quota::enable_background_refresh();
    }
    let stdin = tokio::io::stdin();
    let mut reader = BufReader::new(stdin);

    let (tx, mut rx) = mpsc::channel::<String>(64);
    let writer_task = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(msg) = rx.recv().await {
            if stdout.write_all(msg.as_bytes()).await.is_err() {
                break;
            }
            if stdout.write_all(b"\n").await.is_err() {
                break;
            }
            if stdout.flush().await.is_err() {
                break;
            }
        }
    });

    let sem = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_REQUESTS));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let cancels = InFlightCancels::default();
    let mut in_flight = tokio::task::JoinSet::new();
    let stop = crate::shutdown::requested();
    tokio::pin!(stop);

    loop {
        while in_flight.try_join_next().is_some() {}
        let next = tokio::select! {
            next = read_bounded_line(&mut reader, MAX_JSONRPC_LINE_BYTES) => next?,
            // Same cleanup as a closed stdin; the half-read line no longer matters.
            () = &mut stop => break,
        };
        let line = match next {
            BoundedLine::Eof => break,
            BoundedLine::TooLong => {
                let err = jsonrpc_error(
                    Value::Null,
                    -32600,
                    &format!(
                        "Invalid Request: line exceeds maximum size of {MAX_JSONRPC_LINE_BYTES} bytes"
                    ),
                );
                let _ = tx.send(err.to_string()).await;
                continue;
            }
            BoundedLine::InvalidUtf8 => {
                let err = jsonrpc_error(Value::Null, -32700, "Parse error");
                let _ = tx.send(err.to_string()).await;
                continue;
            }
            BoundedLine::Line(line) => line,
        };

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
            let err = jsonrpc_error(Value::Null, -32700, "Parse error");
            let _ = tx.send(err.to_string()).await;
            continue;
        };

        // Handle cancellation notifications immediately without consuming a request slot.
        let is_cancel_notification = req.is_object()
            && req.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
            && req.get("id").is_none_or(Value::is_null)
            && req.get("method").and_then(Value::as_str) == Some("notifications/cancelled");
        if is_cancel_notification {
            if let Some(target_id) = req
                .get("params")
                .and_then(|p| p.get("requestId"))
                .filter(|v| !v.is_null())
            {
                cancels.cancel(target_id);
            }
            continue;
        }

        let Ok(permit) = sem.clone().try_acquire_owned() else {
            if let Some(id) = req.get("id").cloned().filter(|v| !v.is_null()) {
                let err = jsonrpc_error(
                    id,
                    -32001,
                    &format!(
                        "Server busy: too many concurrent MCP requests (limit {MAX_CONCURRENT_REQUESTS}); retry or use background: true."
                    ),
                );
                let _ = tx.send(err.to_string()).await;
            }
            continue;
        };

        let cfg_clone = Arc::clone(&cfg);
        let tx_clone = tx.clone();
        let maybe_req_guard = req
            .get("id")
            .filter(|v| !v.is_null())
            .map(|id| cancels.register(id));
        let (cancel_rx, guard) = match maybe_req_guard {
            Some((key, rx)) => (
                rx,
                Some(InFlightGuard {
                    registry: cancels.clone(),
                    key,
                }),
            ),
            None => (shutdown_rx.clone(), None),
        };
        in_flight.spawn(async move {
            let _permit = permit;
            let _guard = guard;
            if let Some(resp) =
                handle_jsonrpc_message_with_cancel(&cfg_clone, req, Some(cancel_rx.clone())).await
                && !*cancel_rx.borrow()
            {
                let _ = tx_clone.send(resp.to_string()).await;
            }
        });
    }

    let _ = shutdown_tx.send(true);
    cancels.cancel_all();
    let _ = JOBS.cancel_all_and_wait(SHUTDOWN_GRACE).await;
    let _ = tokio::time::timeout(SHUTDOWN_GRACE, async {
        while in_flight.join_next().await.is_some() {}
    })
    .await;

    drop(tx);
    let _ = writer_task.await;
    Ok(())
}

fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

/// Process one JSON-RPC message. Returns `None` for notifications (requests without `id`).
#[cfg(test)]
pub(super) async fn handle_jsonrpc_message(cfg: &AppConfig, req: Value) -> Option<Value> {
    handle_jsonrpc_message_with_cancel(cfg, req, None).await
}

async fn handle_jsonrpc_message_with_cancel(
    cfg: &AppConfig,
    req: Value,
    cancel: Option<watch::Receiver<bool>>,
) -> Option<Value> {
    if !req.is_object() {
        return Some(jsonrpc_error(
            Value::Null,
            -32600,
            "Invalid Request: expected JSON object",
        ));
    }

    let raw_id = req.get("id").cloned().unwrap_or(Value::Null);
    if req.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(jsonrpc_error(
            raw_id,
            -32600,
            "Invalid Request: missing or unsupported jsonrpc version (expected \"2.0\")",
        ));
    }

    let Some(method) = req
        .get("method")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
    else {
        return Some(jsonrpc_error(
            raw_id,
            -32600,
            "Invalid Request: missing string 'method'",
        ));
    };

    // Notifications carry no `id` and must not receive a response.
    if raw_id.is_null() {
        return None;
    }

    let params = req.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => Ok(handle_initialize(&params)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(handle_tools_list()),
        "tools/call" => Ok(handle_tools_call_with_cancel(cfg, &params, cancel).await),
        _ => Err((-32601, format!("Method not found: {method}"))),
    };

    Some(match result {
        Ok(res) => json!({
            "jsonrpc": "2.0",
            "id": raw_id,
            "result": res
        }),
        Err((code, message)) => jsonrpc_error(raw_id, code, &message),
    })
}

fn handle_initialize(params: &Value) -> Value {
    let requested = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or("2024-11-05");
    let negotiated = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
        requested
    } else {
        "2024-11-05"
    };

    json!({
        "protocolVersion": negotiated,
        "capabilities": {
            "tools": {}
        },
        "serverInfo": {
            "name": "freemux",
            "version": env!("CARGO_PKG_VERSION")
        }
    })
}

async fn handle_tools_call_with_cancel(
    cfg: &AppConfig,
    params: &Value,
    cancel: Option<watch::Receiver<bool>>,
) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let raw_args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    match name {
        "list_backends" => {
            let mut backends = detect_all_backends();
            if crate::quota::is_enabled() {
                let now = crate::quota::now_unix();
                let due: Vec<BackendKind> = backends
                    .iter()
                    .filter(|b| {
                        b.available && crate::quota::STORE.needs_refresh(b.backend, now, 60)
                    })
                    .map(|b| b.backend)
                    .collect();
                if !due.is_empty() {
                    crate::quota::refresh_many(&due).await;
                    let refreshed_now = crate::quota::now_unix();
                    for b in &mut backends {
                        b.quota = crate::quota::STORE.current(b.backend, refreshed_now);
                    }
                }
            }
            let payload = json!({ "backends": backends });
            let text = serde_json::to_string_pretty(&payload).unwrap_or_default();
            json!({
                "content": [{ "type": "text", "text": text }],
                "structuredContent": payload,
                "isError": false
            })
        }
        "list_agents" => {
            let agents: Vec<Value> = cfg
                .agents
                .iter()
                .map(|(role_name, role)| {
                    json!({
                        "name": role_name,
                        "description": role.description,
                        "backend": role.backend,
                        "model": role.model,
                        "permission": role.permission.unwrap_or(cfg.defaults.permission),
                    })
                })
                .collect();
            let payload = json!({
                "loaded_from": cfg.loaded_from,
                "defaults": cfg.defaults,
                "agents": agents
            });
            let text = serde_json::to_string_pretty(&payload).unwrap_or_default();
            json!({
                "content": [{ "type": "text", "text": text }],
                "structuredContent": payload,
                "isError": false
            })
        }
        "run_agent" | "run_chain" | "run_parallel" => {
            let background = raw_args
                .get("background")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut prepared = match prepare_run(cfg, name, raw_args) {
                Ok(p) => p,
                Err(msg) => return tool_error(msg),
            };
            if background {
                start_background_job(cfg, name, prepared)
            } else {
                if let Some(rx) = cancel {
                    prepared.set_cancel(rx);
                }
                execute_prepared(cfg, prepared).await
            }
        }
        "list_pipelines" => {
            let pipelines: Vec<Value> = cfg
                .pipelines
                .iter()
                .map(|(pname, pipe)| {
                    json!({
                        "name": pname,
                        "description": pipe.description,
                        "stop_on_error": pipe.stop_on_error,
                        "share_worktree": pipe.share_worktree,
                        "steps": pipe.steps,
                    })
                })
                .collect();
            let payload = json!({
                "loaded_from": cfg.loaded_from,
                "pipelines": pipelines,
            });
            let text = serde_json::to_string_pretty(&payload).unwrap_or_default();
            json!({
                "content": [{ "type": "text", "text": text }],
                "structuredContent": payload,
                "isError": false
            })
        }
        "job_status" => {
            let job_id = raw_args.get("job_id").and_then(Value::as_str);
            match JOBS.status(job_id) {
                Ok(payload) => tool_ok(payload),
                Err(msg) => tool_error(msg),
            }
        }
        "job_result" => {
            let Some(job_id) = raw_args.get("job_id").and_then(Value::as_str) else {
                return tool_error("Parameter 'job_id' is required.".to_string());
            };
            let wait_sec = raw_args
                .get("wait_sec")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            match JOBS.result(job_id, wait_sec).await {
                Ok((snapshot, Some(mut response))) => {
                    response["_meta"]["job"] = snapshot;
                    response
                }
                Ok((snapshot, None)) => tool_ok(snapshot),
                Err(msg) => tool_error(msg),
            }
        }
        "cancel_job" => {
            let Some(job_id) = raw_args.get("job_id").and_then(Value::as_str) else {
                return tool_error("Parameter 'job_id' is required.".to_string());
            };
            match JOBS.cancel(job_id) {
                Ok(payload) => tool_ok(payload),
                Err(msg) => tool_error(msg),
            }
        }
        "apply_worktree" | "discard_worktree" => match finish_worktree(cfg, name, raw_args).await {
            Ok(payload) => tool_ok(payload),
            Err(msg) => tool_error(msg),
        },
        other => tool_error(format!("Unknown tool: {other}")),
    }
}

#[derive(serde::Deserialize)]
struct WorktreeActionArgs {
    cwd: String,
    worktree_path: String,
}

/// Apply or discard what a worktree run left behind.
async fn finish_worktree(cfg: &AppConfig, tool: &str, raw_args: Value) -> Result<Value, String> {
    let args: WorktreeActionArgs = serde_json::from_value(raw_args)
        .map_err(|e| format!("Invalid arguments for {tool}: {e}"))?;
    let applies = tool == "apply_worktree";
    let cwd = Path::new(&args.cwd);
    validate_mcp_worktree_action(cfg, applies, tool)?;
    validate_mcp_cwd(cfg, cwd, tool)?;
    let path = worktree::locate_worktree(&args.worktree_path).map_err(|e| format!("{e:#}"))?;

    let (status, summary) = if applies {
        let repo_root = worktree::repo_root_of(cwd)
            .await
            .map_err(|e| format!("{e:#}"))?;
        // The patch covers the whole repository, which may reach above `cwd`.
        validate_mcp_cwd(cfg, &repo_root, tool)?;
        let summary = worktree::apply_worktree_changes(&repo_root, &path)
            .await
            .map_err(|e| format!("{e:#}"))?;
        ("applied", summary)
    } else {
        worktree::discard_worktree(cwd, &path)
            .await
            .map_err(|e| format!("{e:#}"))?;
        ("discarded", "Worktree removed.".to_string())
    };
    Ok(json!({
        "status": status,
        "summary": summary,
        "worktree_path": path.to_string_lossy(),
    }))
}

async fn execute_prepared(cfg: &AppConfig, prepared: PreparedRun) -> Value {
    match prepared {
        PreparedRun::Agent(req) => match execute_backend(*req).await {
            Ok(res) => {
                let session_id = res.session_id.clone();
                let mut response = tool_result(&res, res.status != "success");
                if let Some(sid) = session_id {
                    response["_meta"] = json!({ "session_id": sid });
                }
                response
            }
            Err(e) => tool_error(format!("Execution failed: {e}")),
        },
        PreparedRun::Chain(req) => match execute_pipeline(cfg, *req).await {
            Ok(res) => tool_result(&res, res.status != "success"),
            Err(e) => tool_error(format!("Chain execution failed: {e}")),
        },
        PreparedRun::Parallel(req) => {
            let res = execute_parallel(req).await;
            tool_result(&res, res.status != "success")
        }
    }
}

fn start_background_job(cfg: &AppConfig, tool: &str, mut prepared: PreparedRun) -> Value {
    let cfg = Arc::new(cfg.clone());
    let label = prepared.label();
    let started = JOBS.start(tool, label.clone(), move |cancel| {
        prepared.set_cancel(cancel);
        async move { execute_prepared(&cfg, prepared).await }
    });
    let job_id = match started {
        Ok(id) => id,
        Err(msg) => return tool_error(msg),
    };
    tool_ok(json!({
        "job_id": job_id,
        "tool": tool,
        "label": label,
        "status": "running",
        "next": "Poll job_status / job_result (with wait_sec) using this job_id; cancel_job stops it."
    }))
}

fn tool_result<T: serde::Serialize>(res: &T, is_error: bool) -> Value {
    let structured = serde_json::to_value(res).unwrap_or_else(|_| json!({}));
    let text = serde_json::to_string_pretty(&structured).unwrap_or_default();
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": structured,
        "isError": is_error
    })
}

fn tool_ok(payload: Value) -> Value {
    tool_result(&payload, false)
}

fn tool_error(message: String) -> Value {
    json!({
        "content": [{ "type": "text", "text": message }],
        "isError": true
    })
}
