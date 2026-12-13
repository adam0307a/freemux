use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch};

use super::jobs::JOBS;
use crate::backends::{
    BackendKind, PermissionMode, RunRequest, detect_all_backends, execute_backend,
    with_testing_instruction,
};
use crate::config::{AgentRoleConfig, AppConfig, PipelineStepConfig};
use crate::parallel::{
    DEFAULT_MAX_CONCURRENCY, MAX_PARALLEL_TASKS, ParallelRequest, ParallelTask, execute_parallel,
};
use crate::pipeline::{PipelineRequest, execute_pipeline, parse_chain_spec, parse_step_spec};

const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
pub(crate) const MAX_JSONRPC_LINE_BYTES: usize = 4 * 1024 * 1024;
const MAX_CONCURRENT_REQUESTS: usize = 32;
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Normalized input parameters shared by MCP `run_agent` and CLI `freemux run`.
#[derive(Debug, Clone, Deserialize)]
pub struct RunAgentArgs {
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub backend: Option<BackendKind>,
    pub prompt: String,
    pub cwd: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub cli_agent: Option<String>,
    #[serde(default)]
    pub variant: Option<String>,
    #[serde(default)]
    pub permission: Option<PermissionMode>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub timeout_sec: Option<u64>,
    #[serde(default)]
    pub isolate_state: Option<bool>,
    #[serde(default)]
    pub fallback: Vec<BackendKind>,
    #[serde(default)]
    pub worktree: bool,
    /// Shell command run inside the worktree after the worker finishes; requires `worktree`.
    /// An empty string disables `[defaults] verify` for this run.
    #[serde(default)]
    pub verify: Option<String>,
}

/// Backends tried after the primary one: the caller's list, else the role's, else the default.
pub fn fallback_for(
    cfg: &AppConfig,
    role: Option<&AgentRoleConfig>,
    explicit: &[BackendKind],
) -> Vec<BackendKind> {
    if !explicit.is_empty() {
        return explicit.to_vec();
    }
    match role {
        Some(r) if !r.fallback.is_empty() => r.fallback.clone(),
        _ => cfg.defaults.fallback.clone(),
    }
}

/// Resolve an MCP/CLI invocation against `AppConfig` and validate `cwd`.
pub fn resolve_run_request(
    cfg: &AppConfig,
    args: RunAgentArgs,
) -> std::result::Result<RunRequest, String> {
    if args.prompt.trim().is_empty() {
        return Err("Parameter 'prompt' must not be empty.".to_string());
    }

    let cwd_path = PathBuf::from(&args.cwd);
    if !cwd_path.is_dir() {
        return Err(format!(
            "Working directory does not exist or is not a directory: {}",
            args.cwd
        ));
    }

    let role = match args.agent.as_deref() {
        Some(name) => {
            let found = cfg.agents.get(name).ok_or_else(|| {
                let known: Vec<&str> = cfg.agents.keys().map(String::as_str).collect();
                if known.is_empty() {
                    format!(
                        "Agent role '{name}' not found (no agent roles configured; pass 'backend' directly or provide an freemux.toml)."
                    )
                } else {
                    format!(
                        "Agent role '{name}' not found. Configured roles: {}",
                        known.join(", ")
                    )
                }
            })?;
            Some(found)
        }
        None => None,
    };

    let backend = match (args.backend, role) {
        (Some(b), _) => b,
        (None, Some(r)) => r.backend,
        (None, None) => {
            return Err("Either 'agent' or 'backend' must be provided.".to_string());
        }
    };

    let verify = if args.worktree {
        args.verify
            .or_else(|| cfg.defaults.verify.clone())
            .filter(|cmd| !cmd.trim().is_empty())
    } else if args
        .verify
        .as_deref()
        .is_some_and(|cmd| !cmd.trim().is_empty())
    {
        return Err("Parameter 'verify' requires 'worktree: true'.".to_string());
    } else {
        None
    };
    // Retries feed a failing verify back to the worker, so they only exist alongside a verify.
    let verify_retries = if verify.is_some() {
        cfg.defaults
            .verify_retries
            .min(crate::backends::MAX_VERIFY_RETRIES)
    } else {
        0
    };

    let system_prompt = match role {
        Some(r) => cfg
            .resolve_role_prompt(r)
            .map_err(|e| format!("Failed to load role prompt: {e}"))?,
        None => None,
    };

    let permission = args
        .permission
        .or_else(|| role.and_then(|r| r.permission))
        .unwrap_or(cfg.defaults.permission);
    // Workers that can edit are asked to cover their change with tests and run them, so broken
    // code gets fixed on the cheap model instead of landing on a premium reviewer.
    let prompt = if cfg.defaults.write_tests && permission != PermissionMode::ReadOnly {
        with_testing_instruction(&args.prompt)
    } else {
        args.prompt
    };

    Ok(RunRequest {
        backend,
        agent_name: args.agent,
        system_prompt,
        prompt,
        cwd: cwd_path,
        model: args.model.or_else(|| role.and_then(|r| r.model.clone())),
        cli_agent: args
            .cli_agent
            .or_else(|| role.and_then(|r| r.cli_agent.clone())),
        variant: args
            .variant
            .or_else(|| role.and_then(|r| r.variant.clone())),
        permission,
        files: args.files,
        session_id: args.session_id,
        timeout_sec: args
            .timeout_sec
            .or_else(|| role.and_then(|r| r.timeout_sec))
            .unwrap_or(cfg.defaults.timeout_sec),
        isolate_state: args
            .isolate_state
            .or_else(|| role.and_then(|r| r.isolate_state))
            .unwrap_or(cfg.defaults.isolate_state),
        fallback: fallback_for(cfg, role, &args.fallback),
        worktree: args.worktree,
        verify,
        verify_retries,
        events: None,
        cancel: None,
        questions: None,
    })
}

#[derive(Debug, PartialEq, Eq)]
enum BoundedLine {
    Eof,
    Line(String),
    TooLong,
    InvalidUtf8,
}

async fn read_bounded_line<R: AsyncBufReadExt + Unpin>(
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
    let mut in_flight = tokio::task::JoinSet::new();

    loop {
        while in_flight.try_join_next().is_some() {}
        let line = match read_bounded_line(&mut reader, MAX_JSONRPC_LINE_BYTES).await? {
            BoundedLine::Eof => break,
            BoundedLine::TooLong => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {
                        "code": -32600,
                        "message": format!(
                            "Invalid Request: line exceeds maximum size of {MAX_JSONRPC_LINE_BYTES} bytes"
                        )
                    }
                });
                let _ = tx.send(err.to_string()).await;
                continue;
            }
            BoundedLine::InvalidUtf8 => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": "Parse error" }
                });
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
            let err = json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": "Parse error" }
            });
            let _ = tx.send(err.to_string()).await;
            continue;
        };

        let Ok(permit) = sem.clone().try_acquire_owned() else {
            if let Some(id) = req.get("id").cloned().filter(|v| !v.is_null()) {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32001,
                        "message": format!(
                            "Server busy: too many concurrent MCP requests (limit {MAX_CONCURRENT_REQUESTS}); retry or use background: true."
                        )
                    }
                });
                let _ = tx.send(err.to_string()).await;
            }
            continue;
        };

        let cfg_clone = Arc::clone(&cfg);
        let tx_clone = tx.clone();
        let cancel_rx = shutdown_rx.clone();
        in_flight.spawn(async move {
            let _permit = permit;
            if let Some(resp) =
                handle_jsonrpc_message_with_cancel(&cfg_clone, req, Some(cancel_rx)).await
            {
                let _ = tx_clone.send(resp.to_string()).await;
            }
        });
    }

    let _ = shutdown_tx.send(true);
    let _ = JOBS.cancel_all_and_wait(SHUTDOWN_GRACE).await;
    let _ = tokio::time::timeout(SHUTDOWN_GRACE, async {
        while in_flight.join_next().await.is_some() {}
    })
    .await;

    drop(tx);
    let _ = writer_task.await;
    Ok(())
}

/// Process one JSON-RPC message. Returns `None` for notifications (requests without `id`).
#[cfg(test)]
async fn handle_jsonrpc_message(cfg: &AppConfig, req: Value) -> Option<Value> {
    handle_jsonrpc_message_with_cancel(cfg, req, None).await
}

async fn handle_jsonrpc_message_with_cancel(
    cfg: &AppConfig,
    req: Value,
    cancel: Option<watch::Receiver<bool>>,
) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or(Value::Null);

    // Notifications carry no `id` and must not receive a response.
    let id = match id {
        Some(v) if !v.is_null() => v,
        _ => return None,
    };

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
            "id": id,
            "result": res
        }),
        Err((code, message)) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        }),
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

fn handle_tools_list() -> Value {
    json!({
        "tools": [
            {
                "name": "list_backends",
                "description": "Detect installed external coding CLI backends (opencode, kilo, claude, codex, cline, deepseek, copilot, devin, kiro, agy) and show how Windows shims/binaries are resolved. Each entry includes a `capabilities` matrix (`streaming`, `session_resume`, `variant`, `cli_agent`, `file_attach`, `questions`, `thinking_output`, `raw_session_attach`, etc.) and a `quota` object; avoid backends whose quota.level is \"exhausted\".",
                "inputSchema": {
                    "type": "object",
                    "properties": {}
                }
            },
            {
                "name": "list_agents",
                "description": "List configured reusable subagent roles from freemux.toml / agents.toml along with their backends and defaults.",
                "inputSchema": {
                    "type": "object",
                    "properties": {}
                }
            },
            {
                "name": "run_agent",
                "description": "Delegate a task to an external coding CLI subagent (opencode, kilo, claude, codex, cline, deepseek, copilot, devin, kiro, or agy) via a configured role (`agent`) and/or explicit `backend`. Supports multi-turn continuation via `session_id`.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "background": {
                            "type": "boolean",
                            "description": "Return a job_id immediately and run in the background; poll with job_status / job_result. Use for anything that may take more than ~1 minute."
                        },
                        "agent": {
                            "type": "string",
                            "description": "Configured role name from list_agents (optional if backend is provided)."
                        },
                        "backend": {
                            "type": "string",
                            "enum": ["opencode", "kilo", "claude", "codex", "cline", "deepseek", "copilot", "devin", "kiro", "agy"],
                            "description": "External CLI backend to run (required if agent is omitted, or overrides the role's backend)."
                        },
                        "prompt": {
                            "type": "string",
                            "description": "Task instructions for the external subagent."
                        },
                        "cwd": {
                            "type": "string",
                            "description": "Absolute path to the working directory."
                        },
                        "model": {
                            "type": "string",
                            "description": "Model identifier passed to the backend (e.g. opencode/big-pickle, kilo/~anthropic/claude-sonnet-latest)."
                        },
                        "cli_agent": {
                            "type": "string",
                            "description": "Backend-native agent name (for opencode/kilo --agent)."
                        },
                        "variant": {
                            "type": "string",
                            "description": "Reasoning effort variant (for opencode/kilo --variant or cline --thinking)."
                        },
                        "permission": {
                            "type": "string",
                            "enum": ["read-only", "safe-edit", "yolo"],
                            "description": "Permission mode for the run (defaults to role/global config, usually read-only; capped by [mcp] max_permission in freemux.toml, safe-edit by default)."
                        },
                        "files": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Optional file paths to attach (passed via -f on opencode/kilo)."
                        },
                        "session_id": {
                            "type": "string",
                            "description": "Optional session ID from a previous run_agent call to continue the same conversation."
                        },
                        "timeout_sec": {
                            "type": "integer",
                            "minimum": 0,
                            "description": "Optional execution timeout in seconds (0 = no timeout, default)."
                        },
                        "isolate_state": {
                            "type": "boolean",
                            "description": "Isolate OpenCode XDG data/state directories to avoid DB locks with running desktop instances."
                        },
                        "fallback": {
                            "type": "array",
                            "items": {
                                "type": "string",
                                "enum": ["opencode", "kilo", "claude", "codex", "cline", "deepseek", "copilot", "devin", "kiro", "agy"]
                            },
                            "description": "Optional ordered fallback backends tried automatically if the primary backend fails or hits rate limits."
                        },
                        "worktree": {
                            "type": "boolean",
                            "description": "Run the subagent inside a detached temporary git worktree and return the extracted unified diff without modifying the working tree."
                        },
                        "verify": {
                            "type": "string",
                            "description": "Shell command (e.g. \"cargo test\") run inside the worktree after the worker finishes, only when it produced a diff. Result is returned in worktree.verify; a failing check sets status to \"verify_failed\". Requires worktree: true (disabled for callers by default unless [mcp] allow_verify = true is set). Defaults to [defaults] verify; pass \"\" to skip it. With [defaults] verify_retries set, a failing check is handed back to the same worker to fix that many times before the run is reported. The worktree is a fresh checkout: include dependency install steps if needed."
                        }
                    },
                    "required": ["prompt", "cwd"]
                }
            },
            {
                "name": "list_pipelines",
                "description": "List configured multi-agent pipelines ([pipelines.<name>]) from freemux.toml / agents.toml along with their step sequences.",
                "inputSchema": {
                    "type": "object",
                    "properties": {}
                }
            },
            {
                "name": "run_chain",
                "description": "Execute a sequential output->input multi-agent pipeline where each step receives the prior step's output (and worktree diff). Use a configured `pipeline` name or inline `steps` (e.g. \"deepseek->opencode\" or step objects).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "background": {
                            "type": "boolean",
                            "description": "Return a job_id immediately and run in the background; poll with job_status / job_result. Use for anything that may take more than ~1 minute."
                        },
                        "pipeline": {
                            "type": "string",
                            "description": "Named pipeline from list_pipelines (optional if `steps` is provided)."
                        },
                        "steps": {
                            "description": "Inline chain shorthand string (e.g. \"deepseek->opencode:safe-edit\"), array of shorthand strings, or array of step config objects.",
                            "oneOf": [
                                { "type": "string" },
                                {
                                    "type": "array",
                                    "items": { "type": "string" }
                                },
                                {
                                    "type": "array",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "name": { "type": "string" },
                                            "agent": { "type": "string" },
                                            "backend": {
                                                "type": "string",
                                                "enum": ["opencode", "kilo", "claude", "codex", "cline", "deepseek", "copilot", "devin", "kiro", "agy"]
                                            },
                                            "model": { "type": "string" },
                                            "permission": {
                                                "type": "string",
                                                "enum": ["read-only", "safe-edit", "yolo"]
                                            },
                                            "prompt": {
                                                "type": "string",
                                                "description": "Optional template with {{input}}, {{prev}}, {{prev_diff}}, {{step.N}}, {{steps.<name>}}."
                                            },
                                            "worktree": { "type": "boolean" },
                                            "verify": { "type": "string" }
                                        }
                                    }
                                }
                            ]
                        },
                        "prompt": {
                            "type": "string",
                            "description": "Initial task prompt passed to step 1 and available via {{input}}."
                        },
                        "cwd": {
                            "type": "string",
                            "description": "Absolute path to the working directory."
                        },
                        "files": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Optional shared file paths attached to steps."
                        },
                        "stop_on_error": {
                            "type": "boolean",
                            "description": "Stop the chain immediately if any step fails (defaults to pipeline setting or true)."
                        },
                        "worktree": {
                            "type": "boolean",
                            "description": "Run steps inside isolated git worktrees by default."
                        },
                        "verify": {
                            "type": "string",
                            "description": "Default shell command run inside every worktree step that produced a diff (a step object's own `verify` wins). A failing check marks the step \"verify_failed\"."
                        }
                    },
                    "required": ["prompt", "cwd"]
                }
            },
            {
                "name": "run_parallel",
                "description": "Run several independent subagent tasks at the same time and return all results in task order. Use for second opinions from several model families (same prompt, `backends` list) or for independent edits in separate worktrees (`tasks`). Top-level prompt/cwd/permission/files/timeout_sec/fallback/worktree/verify are inherited by tasks that omit them (a task that sets worktree: false while a shared verify is set is rejected, since verify needs a worktree).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "background": {
                            "type": "boolean",
                            "description": "Return a job_id immediately and run in the background; poll with job_status / job_result. Use for anything that may take more than ~1 minute."
                        },
                        "tasks": {
                            "type": "array",
                            "description": "Task objects with the same fields as run_agent (agent, backend, prompt, model, permission, worktree, verify, ...) plus an optional `label`.",
                            "items": { "type": "object" }
                        },
                        "backends": {
                            "type": "array",
                            "items": { "type": "string", "enum": ["opencode", "kilo", "claude", "codex", "cline", "deepseek", "copilot", "devin", "kiro", "agy"] },
                            "description": "Shorthand: one task per backend, all using the top-level prompt."
                        },
                        "prompt": { "type": "string", "description": "Shared prompt for tasks that omit their own." },
                        "cwd": { "type": "string", "description": "Shared absolute working directory for tasks that omit their own." },
                        "permission": { "type": "string", "enum": ["read-only", "safe-edit", "yolo"] },
                        "files": { "type": "array", "items": { "type": "string" } },
                        "timeout_sec": { "type": "integer", "minimum": 0 },
                        "worktree": { "type": "boolean", "description": "Run each task in its own isolated worktree (recommended for parallel edits)." },
                        "verify": { "type": "string", "description": "Shell command run inside each task's worktree after it finishes (requires worktree)." },
                        "max_concurrency": { "type": "integer", "minimum": 1, "description": "How many tasks run at once (default 4, max 16)." }
                    }
                }
            },
            {
                "name": "job_status",
                "description": "Status of a background job (running / completed / failed / cancelled), or of all jobs when job_id is omitted. Jobs live in memory only while this MCP server runs.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "job_id": { "type": "string" }
                    }
                }
            },
            {
                "name": "job_result",
                "description": "Wait up to wait_sec (default 0, max 300) for a background job, then return its status and, once finished, the full result of the original run tool.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "job_id": { "type": "string" },
                        "wait_sec": { "type": "integer", "minimum": 0 }
                    },
                    "required": ["job_id"]
                }
            },
            {
                "name": "cancel_job",
                "description": "Cancel a running background job: its CLI processes are terminated and the temporary worktrees of cancelled runs are removed (no diff is returned for them).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "job_id": { "type": "string" }
                    },
                    "required": ["job_id"]
                }
            }
        ]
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
            if crate::quota::is_enabled() {
                let now = crate::quota::now_unix();
                let due: Vec<BackendKind> = detect_all_backends()
                    .into_iter()
                    .filter(|b| {
                        b.available && crate::quota::STORE.needs_refresh(b.backend, now, 60)
                    })
                    .map(|b| b.backend)
                    .collect();
                crate::quota::refresh_many(&due).await;
            }
            let backends = detect_all_backends();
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
        other => tool_error(format!("Unknown tool: {other}")),
    }
}

fn validate_mcp_permission(
    cfg: &AppConfig,
    backend: BackendKind,
    permission: PermissionMode,
    context: &str,
) -> std::result::Result<(), String> {
    if permission > cfg.mcp.max_permission {
        return Err(format!(
            "{context}: permission '{permission}' exceeds [mcp] max_permission '{}' in freemux.toml.",
            cfg.mcp.max_permission
        ));
    }
    if permission == PermissionMode::SafeEdit
        && cfg.mcp.max_permission < PermissionMode::Yolo
        && backend.capabilities().safe_edit_allows_shell
    {
        return Err(format!(
            "{context}: backend '{backend}' grants shell access in 'safe-edit' mode, which requires [mcp] max_permission = \"yolo\" in freemux.toml (use 'read-only' or a non-shell safe-edit backend)."
        ));
    }
    Ok(())
}

fn validate_mcp_verify(
    cfg: &AppConfig,
    caller_verify: Option<&str>,
    context: &str,
) -> std::result::Result<(), String> {
    if !cfg.mcp.allow_verify && caller_verify.is_some_and(|cmd| !cmd.trim().is_empty()) {
        return Err(format!(
            "{context}: custom 'verify' commands are disabled by [mcp] allow_verify = false in freemux.toml."
        ));
    }
    Ok(())
}

fn expand_tilde(raw: &Path) -> PathBuf {
    let s = raw.to_string_lossy();
    if s == "~" {
        return crate::config::home_dir().unwrap_or_else(|| raw.to_path_buf());
    }
    if let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\"))
        && let Some(home) = crate::config::home_dir()
    {
        return home.join(rest);
    }
    raw.to_path_buf()
}

fn canonicalize_existing(path: &Path) -> std::result::Result<PathBuf, String> {
    std::fs::canonicalize(path)
        .map(crate::config::strip_verbatim_prefix)
        .map_err(|e| format!("Failed to resolve path '{}': {e}", path.display()))
}

fn resolve_path_for_policy(path: &Path) -> std::result::Result<PathBuf, String> {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return Ok(crate::config::strip_verbatim_prefix(canon));
    }
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = path;
    loop {
        if std::fs::symlink_metadata(cur).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(format!(
                "Path '{}' contains a dangling or unresolvable symlink.",
                path.display()
            ));
        }
        let Some(comp) = cur.components().next_back() else {
            return Err(format!(
                "Failed to resolve path '{}': no existing ancestor directory.",
                path.display()
            ));
        };
        match comp {
            std::path::Component::Normal(seg) => tail.push(seg.to_os_string()),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                return Err(format!(
                    "Path '{}' uses '..' across a non-existent directory.",
                    path.display()
                ));
            }
            std::path::Component::RootDir | std::path::Component::Prefix(_) => {
                return Err(format!(
                    "Failed to resolve path '{}': root directory does not exist.",
                    path.display()
                ));
            }
        }
        let Some(parent) = cur.parent() else {
            return Err(format!(
                "Failed to resolve path '{}': no existing ancestor directory.",
                path.display()
            ));
        };
        if parent.as_os_str().is_empty() {
            return Err(format!(
                "Failed to resolve path '{}': no existing ancestor directory.",
                path.display()
            ));
        }
        if let Ok(canon) = std::fs::canonicalize(parent) {
            let mut resolved = crate::config::strip_verbatim_prefix(canon);
            for seg in tail.into_iter().rev() {
                resolved.push(seg);
            }
            return Ok(resolved);
        }
        cur = parent;
    }
}

fn is_within_allowed_roots(canon_target: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| {
        let expanded = expand_tilde(root);
        std::fs::canonicalize(expanded)
            .map(crate::config::strip_verbatim_prefix)
            .is_ok_and(|canon_root| canon_target.starts_with(&canon_root))
    })
}

fn validate_mcp_cwd(cfg: &AppConfig, cwd: &Path, context: &str) -> std::result::Result<(), String> {
    if cfg.mcp.allowed_roots.is_empty() {
        return Ok(());
    }
    let canon_cwd = canonicalize_existing(cwd)?;
    if !is_within_allowed_roots(&canon_cwd, &cfg.mcp.allowed_roots) {
        return Err(format!(
            "{context}: working directory '{}' is outside [mcp] allowed_roots in freemux.toml.",
            cwd.display()
        ));
    }
    Ok(())
}

fn validate_mcp_backend(
    cfg: &AppConfig,
    backend: BackendKind,
    context: &str,
) -> std::result::Result<(), String> {
    if !cfg.mcp.allowed_backends.is_empty() && !cfg.mcp.allowed_backends.contains(&backend) {
        return Err(format!(
            "{context}: backend '{backend}' is not in [mcp] allowed_backends in freemux.toml."
        ));
    }
    Ok(())
}

fn validate_mcp_worktree(
    cfg: &AppConfig,
    permission: PermissionMode,
    worktree: bool,
    context: &str,
) -> std::result::Result<(), String> {
    if cfg.mcp.require_worktree && permission != PermissionMode::ReadOnly && !worktree {
        return Err(format!(
            "{context}: non-read-only permission '{permission}' requires worktree: true when [mcp] require_worktree = true in freemux.toml."
        ));
    }
    Ok(())
}

fn validate_mcp_files(
    cfg: &AppConfig,
    cwd: &Path,
    files: &[String],
    context: &str,
) -> std::result::Result<(), String> {
    for file in files {
        let expanded = expand_tilde(Path::new(file));
        if cfg.mcp.block_sensitive_files
            && (crate::sessions::is_sensitive_file_path(file)
                || crate::sessions::is_sensitive_file_path(&expanded.to_string_lossy()))
        {
            return Err(format!(
                "{context}: attaching sensitive file '{file}' is blocked by [mcp] block_sensitive_files = true in freemux.toml."
            ));
        }
        let joined = if expanded.is_absolute() {
            expanded
        } else {
            cwd.join(&expanded)
        };
        match resolve_path_for_policy(&joined) {
            Ok(resolved) => {
                if cfg.mcp.block_sensitive_files
                    && crate::sessions::is_sensitive_file_path(&resolved.to_string_lossy())
                {
                    return Err(format!(
                        "{context}: attaching sensitive file '{file}' (resolves to '{}') is blocked by [mcp] block_sensitive_files = true in freemux.toml.",
                        resolved.display()
                    ));
                }
                if !cfg.mcp.allowed_roots.is_empty()
                    && !is_within_allowed_roots(&resolved, &cfg.mcp.allowed_roots)
                {
                    return Err(format!(
                        "{context}: attached file '{file}' resolves outside [mcp] allowed_roots in freemux.toml."
                    ));
                }
            }
            Err(reason) if !cfg.mcp.allowed_roots.is_empty() => {
                return Err(format!(
                    "{context}: attached file '{file}' rejected: {reason}"
                ));
            }
            Err(_) => {}
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct RunChainArgs {
    #[serde(default)]
    pipeline: Option<String>,
    #[serde(default)]
    steps: Option<Value>,
    prompt: String,
    cwd: String,
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    stop_on_error: Option<bool>,
    #[serde(default)]
    worktree: bool,
    #[serde(default)]
    verify: Option<String>,
}

fn prepare_chain(cfg: &AppConfig, raw_args: Value) -> Result<PipelineRequest, String> {
    let args: RunChainArgs = serde_json::from_value(raw_args)
        .map_err(|e| format!("Invalid arguments for run_chain: {e}"))?;
    if args.prompt.trim().is_empty() {
        return Err("Parameter 'prompt' must not be empty.".to_string());
    }
    let cwd_path = PathBuf::from(&args.cwd);
    if !cwd_path.is_dir() {
        return Err(format!(
            "Working directory does not exist or is not a directory: {}",
            args.cwd
        ));
    }
    validate_mcp_cwd(cfg, &cwd_path, "run_chain")?;
    validate_mcp_verify(cfg, args.verify.as_deref(), "run_chain")?;
    validate_mcp_files(cfg, &cwd_path, &args.files, "run_chain")?;

    let (pipeline_name, resolved_steps, default_stop) = match (args.pipeline, args.steps) {
        (Some(name), _) => {
            let Some(pipe) = cfg.pipelines.get(&name) else {
                let known: Vec<&str> = cfg.pipelines.keys().map(String::as_str).collect();
                let msg = if known.is_empty() {
                    format!(
                        "Pipeline '{name}' not found (no pipelines configured; pass 'steps' instead)."
                    )
                } else {
                    format!(
                        "Pipeline '{name}' not found. Configured: {}",
                        known.join(", ")
                    )
                };
                return Err(msg);
            };
            (Some(name), pipe.steps.clone(), pipe.stop_on_error)
        }
        (None, Some(Value::String(spec))) => {
            let parsed = parse_chain_spec(cfg, &spec)?;
            (Some(spec), parsed, true)
        }
        (None, Some(Value::Array(arr))) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                match item {
                    Value::String(s) => out.push(parse_step_spec(cfg, &s)?),
                    other @ Value::Object(_) => {
                        match serde_json::from_value::<PipelineStepConfig>(other) {
                            Ok(step) => {
                                validate_mcp_verify(
                                    cfg,
                                    step.verify.as_deref(),
                                    &format!("Step {}", out.len() + 1),
                                )?;
                                out.push(step);
                            }
                            Err(e) => return Err(format!("Invalid pipeline step object: {e}")),
                        }
                    }
                    _ => {
                        return Err("Each item in 'steps' must be a string spec or step object."
                            .to_string());
                    }
                }
            }
            if out.is_empty() {
                return Err("Parameter 'steps' must contain at least one step.".to_string());
            }
            (None, out, true)
        }
        (None, Some(_)) => {
            return Err("Parameter 'steps' must be a string shorthand or an array.".to_string());
        }
        (None, None) => {
            return Err("Either 'pipeline' or 'steps' must be provided.".to_string());
        }
    };

    if resolved_steps.len() > crate::pipeline::MAX_PIPELINE_STEPS {
        return Err(format!(
            "run_chain accepts at most {} steps (got {}).",
            crate::pipeline::MAX_PIPELINE_STEPS,
            resolved_steps.len()
        ));
    }

    for (idx, step) in resolved_steps.iter().enumerate() {
        let role = step.agent.as_deref().and_then(|name| cfg.agents.get(name));
        let Some(effective_backend) = step.backend.or_else(|| role.map(|r| r.backend)) else {
            return Err(format!(
                "Step {}: missing backend or known agent role.",
                idx + 1
            ));
        };
        let effective_perm = step
            .permission
            .or_else(|| role.and_then(|r| r.permission))
            .unwrap_or(cfg.defaults.permission);
        let step_ctx = format!("Step {}", idx + 1);
        validate_mcp_backend(cfg, effective_backend, &step_ctx)?;
        validate_mcp_permission(cfg, effective_backend, effective_perm, &step_ctx)?;
        for fb in fallback_for(cfg, role, &step.fallback) {
            let fb_ctx = format!("{step_ctx} fallback");
            validate_mcp_backend(cfg, fb, &fb_ctx)?;
            validate_mcp_permission(cfg, fb, effective_perm, &fb_ctx)?;
        }
        let effective_worktree = step.worktree || args.worktree;
        validate_mcp_worktree(cfg, effective_perm, effective_worktree, &step_ctx)?;
    }

    Ok(PipelineRequest {
        pipeline_name,
        steps: resolved_steps,
        initial_prompt: args.prompt,
        cwd: cwd_path,
        files: args.files,
        stop_on_error: args.stop_on_error.unwrap_or(default_stop),
        default_worktree: args.worktree,
        default_verify: args.verify,
        events: None,
        cancel: None,
        questions: None,
    })
}

/// Fields copied from the top level of `run_parallel` into every task that omits them.
const PARALLEL_SHARED_FIELDS: &[&str] = &[
    "prompt",
    "cwd",
    "permission",
    "files",
    "timeout_sec",
    "isolate_state",
    "fallback",
    "worktree",
    "verify",
];

#[derive(Debug, Deserialize)]
struct RunParallelArgs {
    #[serde(default)]
    tasks: Vec<Value>,
    #[serde(default)]
    backends: Vec<BackendKind>,
    #[serde(default)]
    max_concurrency: Option<usize>,
}

fn prepare_parallel(cfg: &AppConfig, raw_args: Value) -> Result<ParallelRequest, String> {
    let args: RunParallelArgs = serde_json::from_value(raw_args.clone())
        .map_err(|e| format!("Invalid arguments for run_parallel: {e}"))?;

    let mut task_values = args.tasks;
    task_values.extend(args.backends.iter().map(|b| json!({ "backend": b })));
    if task_values.is_empty() {
        return Err("Provide 'tasks' and/or 'backends' for run_parallel.".to_string());
    }
    if task_values.len() > MAX_PARALLEL_TASKS {
        return Err(format!(
            "run_parallel accepts at most {MAX_PARALLEL_TASKS} tasks (got {}).",
            task_values.len()
        ));
    }

    let mut tasks = Vec::with_capacity(task_values.len());
    for (idx, mut task) in task_values.into_iter().enumerate() {
        let Some(obj) = task.as_object_mut() else {
            return Err(format!("Task {} must be an object.", idx + 1));
        };
        for field in PARALLEL_SHARED_FIELDS {
            if !obj.contains_key(*field)
                && let Some(shared) = raw_args.get(*field)
            {
                obj.insert((*field).to_string(), shared.clone());
            }
        }
        let explicit_label = obj.get("label").and_then(Value::as_str).map(str::to_string);
        let run_args: RunAgentArgs =
            serde_json::from_value(task).map_err(|e| format!("Invalid task {}: {e}", idx + 1))?;
        let task_ctx = format!("Task {}", idx + 1);
        validate_mcp_verify(cfg, run_args.verify.as_deref(), &task_ctx)?;
        let request =
            resolve_run_request(cfg, run_args).map_err(|e| format!("Task {}: {e}", idx + 1))?;
        validate_mcp_cwd(cfg, &request.cwd, &task_ctx)?;
        validate_mcp_files(cfg, &request.cwd, &request.files, &task_ctx)?;
        validate_mcp_backend(cfg, request.backend, &task_ctx)?;
        validate_mcp_permission(cfg, request.backend, request.permission, &task_ctx)?;
        for &fb in &request.fallback {
            let fb_ctx = format!("{task_ctx} fallback");
            validate_mcp_backend(cfg, fb, &fb_ctx)?;
            validate_mcp_permission(cfg, fb, request.permission, &fb_ctx)?;
        }
        validate_mcp_worktree(cfg, request.permission, request.worktree, &task_ctx)?;
        let label = explicit_label.unwrap_or_else(|| match &request.agent_name {
            Some(agent) => format!("{}:{agent}", idx + 1),
            None => format!("{}:{}", idx + 1, request.backend),
        });
        tasks.push(ParallelTask { label, request });
    }

    let max_concurrency = args
        .max_concurrency
        .unwrap_or(DEFAULT_MAX_CONCURRENCY)
        .min(tasks.len());
    Ok(ParallelRequest {
        tasks,
        max_concurrency,
        cancel: None,
    })
}

/// A validated run tool call, ready to execute in the foreground or as a background job.
enum PreparedRun {
    Agent(Box<RunRequest>),
    Chain(Box<PipelineRequest>),
    Parallel(ParallelRequest),
}

impl PreparedRun {
    fn label(&self) -> String {
        match self {
            PreparedRun::Agent(req) => req
                .agent_name
                .clone()
                .unwrap_or_else(|| req.backend.to_string()),
            PreparedRun::Chain(req) => req
                .pipeline_name
                .clone()
                .unwrap_or_else(|| format!("{} steps", req.steps.len())),
            PreparedRun::Parallel(req) => format!("{} tasks", req.tasks.len()),
        }
    }

    fn set_cancel(&mut self, cancel: watch::Receiver<bool>) {
        match self {
            PreparedRun::Agent(req) => req.cancel = Some(cancel),
            PreparedRun::Chain(req) => req.cancel = Some(cancel),
            PreparedRun::Parallel(req) => req.cancel = Some(cancel),
        }
    }
}

fn prepare_run(cfg: &AppConfig, tool: &str, raw_args: Value) -> Result<PreparedRun, String> {
    match tool {
        "run_agent" => {
            let parsed: RunAgentArgs = serde_json::from_value(raw_args)
                .map_err(|e| format!("Invalid arguments for run_agent: {e}"))?;
            validate_mcp_verify(cfg, parsed.verify.as_deref(), "run_agent")?;
            let req = resolve_run_request(cfg, parsed)?;
            validate_mcp_cwd(cfg, &req.cwd, "run_agent")?;
            validate_mcp_files(cfg, &req.cwd, &req.files, "run_agent")?;
            validate_mcp_backend(cfg, req.backend, "run_agent")?;
            validate_mcp_permission(cfg, req.backend, req.permission, "run_agent")?;
            for &fb in &req.fallback {
                validate_mcp_backend(cfg, fb, "run_agent fallback")?;
                validate_mcp_permission(cfg, fb, req.permission, "run_agent fallback")?;
            }
            validate_mcp_worktree(cfg, req.permission, req.worktree, "run_agent")?;
            Ok(PreparedRun::Agent(Box::new(req)))
        }
        "run_chain" => Ok(PreparedRun::Chain(Box::new(prepare_chain(cfg, raw_args)?))),
        "run_parallel" => Ok(PreparedRun::Parallel(prepare_parallel(cfg, raw_args)?)),
        other => Err(format!("Unknown run tool: {other}")),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn handles_initialize_ping_and_tools_list() {
        let cfg = AppConfig::default();

        let init = handle_jsonrpc_message(
            &cfg,
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}}),
        )
        .await
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(init["result"]["serverInfo"]["name"], "freemux");

        let notif = handle_jsonrpc_message(
            &cfg,
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        )
        .await;
        assert!(notif.is_none());

        let ping =
            handle_jsonrpc_message(&cfg, json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}))
                .await
                .unwrap();
        assert_eq!(ping["result"], json!({}));

        let list = handle_jsonrpc_message(
            &cfg,
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {}}),
        )
        .await
        .unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 9);
        assert!(tools.iter().any(|t| t["name"] == "list_pipelines"));
        assert!(tools.iter().any(|t| t["name"] == "run_chain"));
    }

    #[tokio::test]
    async fn lists_pipelines_and_validates_run_chain() {
        use crate::config::PipelineConfig;
        let mut cfg = AppConfig::default();
        cfg.pipelines.insert(
            "demo".to_string(),
            PipelineConfig {
                description: Some("Demo chain".to_string()),
                stop_on_error: true,
                steps: vec![PipelineStepConfig {
                    backend: Some(BackendKind::Deepseek),
                    ..Default::default()
                }],
                from_untrusted_project: false,
            },
        );

        let listed = handle_jsonrpc_message(
            &cfg,
            json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": { "name": "list_pipelines", "arguments": {} }
            }),
        )
        .await
        .unwrap();
        assert_eq!(listed["result"]["isError"], false);
        assert_eq!(
            listed["result"]["structuredContent"]["pipelines"][0]["name"],
            "demo"
        );

        let invalid = handle_jsonrpc_message(
            &cfg,
            json!({
                "jsonrpc": "2.0",
                "id": 12,
                "method": "tools/call",
                "params": {
                    "name": "run_chain",
                    "arguments": {
                        "prompt": "hello",
                        "cwd": std::env::current_dir().unwrap().to_string_lossy()
                    }
                }
            }),
        )
        .await
        .unwrap();
        assert_eq!(invalid["result"]["isError"], true);
    }

    #[tokio::test]
    async fn returns_method_not_found_and_validates_run_agent() {
        let cfg = AppConfig::default();

        let unknown = handle_jsonrpc_message(
            &cfg,
            json!({"jsonrpc": "2.0", "id": 9, "method": "nonexistent/method"}),
        )
        .await
        .unwrap();
        assert_eq!(unknown["error"]["code"], -32601);

        let missing_backend = handle_jsonrpc_message(
            &cfg,
            json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": {
                    "name": "run_agent",
                    "arguments": {
                        "prompt": "hello",
                        "cwd": std::env::current_dir().unwrap().to_string_lossy()
                    }
                }
            }),
        )
        .await
        .unwrap();
        assert_eq!(missing_backend["result"]["isError"], true);
    }

    fn call(name: &str, arguments: Value) -> Value {
        json!({
            "jsonrpc": "2.0",
            "id": 20,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        })
    }

    #[test]
    fn verify_requires_worktree_and_falls_back_to_defaults() {
        let mut cfg = AppConfig::default();
        cfg.defaults.verify = Some("cargo test".to_string());
        let cwd = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let base = json!({ "backend": "opencode", "prompt": "hi", "cwd": cwd });

        let mut no_wt = base.clone();
        no_wt["verify"] = json!("cargo test");
        let err = resolve_run_request(&cfg, serde_json::from_value(no_wt).unwrap()).unwrap_err();
        assert!(err.contains("requires 'worktree"));

        let plain =
            resolve_run_request(&cfg, serde_json::from_value(base.clone()).unwrap()).unwrap();
        assert_eq!(plain.verify, None);

        let mut wt = base.clone();
        wt["worktree"] = json!(true);
        let with_default =
            resolve_run_request(&cfg, serde_json::from_value(wt.clone()).unwrap()).unwrap();
        assert_eq!(with_default.verify.as_deref(), Some("cargo test"));

        wt["verify"] = json!("");
        let disabled = resolve_run_request(&cfg, serde_json::from_value(wt).unwrap()).unwrap();
        assert_eq!(disabled.verify, None);
    }

    #[test]
    fn edit_runs_get_the_testing_instruction_unless_disabled() {
        let mut cfg = AppConfig::default();
        let cwd = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let args = |permission: &str| {
            serde_json::from_value::<RunAgentArgs>(json!({
                "backend": "opencode", "prompt": "add login", "cwd": cwd, "permission": permission
            }))
            .unwrap()
        };

        // Read-only runs cannot write tests, so their prompt is left alone.
        assert_eq!(
            resolve_run_request(&cfg, args("read-only")).unwrap().prompt,
            "add login"
        );

        for permission in ["safe-edit", "yolo"] {
            let prompt = resolve_run_request(&cfg, args(permission)).unwrap().prompt;
            assert!(prompt.starts_with("add login"), "{permission}: {prompt}");
            assert!(prompt.contains("test"), "{permission}: {prompt}");
            assert!(prompt.len() > "add login".len(), "{permission}");
        }

        cfg.defaults.write_tests = false;
        assert_eq!(
            resolve_run_request(&cfg, args("safe-edit")).unwrap().prompt,
            "add login"
        );
    }

    #[test]
    fn verify_retries_follow_verify_and_are_capped() {
        let mut cfg = AppConfig::default();
        cfg.defaults.verify = Some("cargo test".to_string());
        cfg.defaults.verify_retries = 2;
        let cwd = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let base = json!({ "backend": "opencode", "prompt": "hi", "cwd": cwd });
        let resolve = |cfg: &AppConfig, args: Value| {
            resolve_run_request(cfg, serde_json::from_value(args).unwrap()).unwrap()
        };

        // Retries only make sense with a verify command, which needs a worktree.
        assert_eq!(resolve(&cfg, base.clone()).verify_retries, 0);

        let mut wt = base.clone();
        wt["worktree"] = json!(true);
        assert_eq!(resolve(&cfg, wt.clone()).verify_retries, 2);

        let mut no_verify = wt.clone();
        no_verify["verify"] = json!("");
        assert_eq!(resolve(&cfg, no_verify).verify_retries, 0);

        cfg.defaults.verify_retries = 99;
        assert_eq!(
            resolve(&cfg, wt).verify_retries,
            crate::backends::MAX_VERIFY_RETRIES
        );
    }

    #[tokio::test]
    async fn run_parallel_expands_backends_and_validates() {
        let cfg = AppConfig::default();
        let cwd = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();

        let prepared = prepare_parallel(
            &cfg,
            json!({
                "prompt": "review",
                "cwd": cwd,
                "permission": "read-only",
                "backends": ["gemini", "codex"],
                "tasks": [{ "backend": "claude", "prompt": "own prompt", "label": "lead" }]
            }),
        )
        .unwrap();
        assert_eq!(prepared.tasks.len(), 3);
        assert_eq!(prepared.tasks[0].label, "lead");
        assert_eq!(prepared.tasks[0].request.prompt, "own prompt");
        assert_eq!(prepared.tasks[1].request.backend, BackendKind::Agy);
        assert_eq!(prepared.tasks[1].request.prompt, "review");
        assert_eq!(prepared.max_concurrency, 3);

        let empty = handle_jsonrpc_message(
            &cfg,
            call("run_parallel", json!({ "prompt": "x", "cwd": cwd })),
        )
        .await
        .unwrap();
        assert_eq!(empty["result"]["isError"], true);
    }

    #[tokio::test]
    async fn background_run_returns_job_id_and_result_is_pollable() {
        let cfg = AppConfig::default();
        // A non-git directory makes the worktree step fail fast without spawning a real CLI.
        let dir = tempfile::tempdir().unwrap();
        let started = handle_jsonrpc_message(
            &cfg,
            call(
                "run_agent",
                json!({
                    "backend": "opencode",
                    "prompt": "hi",
                    "cwd": dir.path().to_string_lossy(),
                    "worktree": true,
                    "background": true
                }),
            ),
        )
        .await
        .unwrap();
        assert_eq!(started["result"]["isError"], false);
        let job_id = started["result"]["structuredContent"]["job_id"]
            .as_str()
            .unwrap()
            .to_string();

        let finished = handle_jsonrpc_message(
            &cfg,
            call("job_result", json!({ "job_id": job_id, "wait_sec": 30 })),
        )
        .await
        .unwrap();
        assert_eq!(finished["result"]["_meta"]["job"]["status"], "failed");
        assert_eq!(finished["result"]["isError"], true);

        let listed = handle_jsonrpc_message(&cfg, call("job_status", json!({})))
            .await
            .unwrap();
        let jobs = listed["result"]["structuredContent"]["jobs"]
            .as_array()
            .unwrap();
        assert!(jobs.iter().any(|j| j["job_id"] == job_id));

        let missing =
            handle_jsonrpc_message(&cfg, call("job_result", json!({ "job_id": "job_nope" })))
                .await
                .unwrap();
        assert_eq!(missing["result"]["isError"], true);
    }

    #[test]
    fn list_backends_description_mentions_quota() {
        let tools = handle_tools_list();
        let desc = tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "list_backends")
            .unwrap()["description"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(desc.contains("quota.level"));
        assert!(desc.contains("capabilities"));
    }

    #[test]
    fn mcp_permission_ceiling_blocks_yolo_by_default_across_run_tools() {
        use crate::config::{AgentRoleConfig, PipelineConfig};

        let mut cfg = AppConfig::default();
        let cwd = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();

        // Direct CLI/TUI resolution stays unrestricted.
        let cli_req = resolve_run_request(
            &cfg,
            serde_json::from_value(json!({
                "backend": "opencode",
                "prompt": "edit",
                "cwd": cwd,
                "permission": "yolo"
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(cli_req.permission, PermissionMode::Yolo);

        // MCP run_agent allows safe-edit / read-only, rejects yolo.
        assert!(
            prepare_run(
                &cfg,
                "run_agent",
                json!({ "backend": "opencode", "prompt": "edit", "cwd": cwd, "permission": "safe-edit" })
            )
            .is_ok()
        );
        let err = prepare_run(
            &cfg,
            "run_agent",
            json!({ "backend": "opencode", "prompt": "edit", "cwd": cwd, "permission": "yolo" }),
        )
        .err()
        .unwrap();
        assert!(err.contains("max_permission"), "{err}");

        // MCP run_chain rejects inline yolo shorthand and named pipelines with a yolo role.
        let err = prepare_run(
            &cfg,
            "run_chain",
            json!({ "steps": "deepseek->opencode:yolo", "prompt": "fix", "cwd": cwd }),
        )
        .err()
        .unwrap();
        assert!(err.contains("max_permission"), "{err}");

        cfg.agents.insert(
            "unsafe_worker".to_string(),
            AgentRoleConfig {
                description: None,
                backend: BackendKind::Opencode,
                model: None,
                cli_agent: None,
                variant: None,
                permission: Some(PermissionMode::Yolo),
                prompt_file: None,
                system_prompt: None,
                timeout_sec: None,
                isolate_state: None,
                fallback: Vec::new(),
                source_dir: None,
                from_untrusted_project: false,
            },
        );
        cfg.pipelines.insert(
            "unsafe_pipe".to_string(),
            PipelineConfig {
                description: None,
                stop_on_error: true,
                steps: vec![PipelineStepConfig {
                    agent: Some("unsafe_worker".to_string()),
                    ..Default::default()
                }],
                from_untrusted_project: false,
            },
        );
        let err = prepare_run(
            &cfg,
            "run_chain",
            json!({ "pipeline": "unsafe_pipe", "prompt": "fix", "cwd": cwd }),
        )
        .err()
        .unwrap();
        assert!(err.contains("max_permission"), "{err}");

        // MCP run_parallel rejects yolo tasks.
        let err = prepare_run(
            &cfg,
            "run_parallel",
            json!({ "backends": ["opencode"], "prompt": "fix", "cwd": cwd, "permission": "yolo" }),
        )
        .err()
        .unwrap();
        assert!(err.contains("max_permission"), "{err}");

        // Raising max_permission to yolo permits it; lowering to read-only blocks safe-edit.
        cfg.mcp.max_permission = PermissionMode::Yolo;
        assert!(
            prepare_run(
                &cfg,
                "run_agent",
                json!({ "backend": "opencode", "prompt": "edit", "cwd": cwd, "permission": "yolo" })
            )
            .is_ok()
        );
        cfg.mcp.max_permission = PermissionMode::ReadOnly;
        let err = prepare_run(
            &cfg,
            "run_agent",
            json!({ "backend": "opencode", "prompt": "edit", "cwd": cwd, "permission": "safe-edit" }),
        )
        .err()
        .unwrap();
        assert!(err.contains("max_permission"), "{err}");
    }

    #[test]
    fn mcp_allow_verify_false_blocks_caller_verify_but_keeps_trusted_config_verify() {
        use crate::config::PipelineConfig;

        let mut cfg = AppConfig::default();
        cfg.defaults.verify = Some("cargo test".to_string());
        cfg.mcp.allow_verify = false;
        cfg.pipelines.insert(
            "trusted".to_string(),
            PipelineConfig {
                description: None,
                stop_on_error: true,
                steps: vec![PipelineStepConfig {
                    backend: Some(BackendKind::Opencode),
                    worktree: true,
                    verify: Some("cargo test".to_string()),
                    ..Default::default()
                }],
                from_untrusted_project: false,
            },
        );
        let cwd = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();

        // Caller-provided custom verify is rejected across all three run tools.
        let err = prepare_run(
            &cfg,
            "run_agent",
            json!({ "backend": "opencode", "prompt": "x", "cwd": cwd, "worktree": true, "verify": "whoami" }),
        )
        .err()
        .unwrap();
        assert!(err.contains("allow_verify"), "{err}");

        let err = prepare_run(
            &cfg,
            "run_chain",
            json!({ "steps": "opencode", "prompt": "x", "cwd": cwd, "worktree": true, "verify": "whoami" }),
        )
        .err()
        .unwrap();
        assert!(err.contains("allow_verify"), "{err}");

        let err = prepare_run(
            &cfg,
            "run_chain",
            json!({
                "steps": [{ "backend": "opencode", "worktree": true, "verify": "whoami" }],
                "prompt": "x",
                "cwd": cwd
            }),
        )
        .err()
        .unwrap();
        assert!(err.contains("allow_verify"), "{err}");

        let err = prepare_run(
            &cfg,
            "run_parallel",
            json!({ "backends": ["opencode"], "prompt": "x", "cwd": cwd, "worktree": true, "verify": "whoami" }),
        )
        .err()
        .unwrap();
        assert!(err.contains("allow_verify"), "{err}");

        // Omitted verify (inherits [defaults] verify) and "" (disables default) still succeed,
        // as does a trusted named pipeline with its own configured step verify.
        let Ok(PreparedRun::Agent(req)) = prepare_run(
            &cfg,
            "run_agent",
            json!({ "backend": "opencode", "prompt": "x", "cwd": cwd, "worktree": true }),
        ) else {
            panic!("expected agent run");
        };
        assert_eq!(req.verify.as_deref(), Some("cargo test"));

        assert!(
            prepare_run(
                &cfg,
                "run_agent",
                json!({ "backend": "opencode", "prompt": "x", "cwd": cwd, "worktree": true, "verify": "" })
            )
            .is_ok()
        );
        assert!(
            prepare_run(
                &cfg,
                "run_chain",
                json!({ "pipeline": "trusted", "prompt": "x", "cwd": cwd })
            )
            .is_ok()
        );
    }

    #[test]
    fn mcp_block_sensitive_files_protects_all_run_tools_and_allows_opt_out() {
        let mut cfg = AppConfig::default();
        let cwd = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();

        let err = prepare_run(
            &cfg,
            "run_agent",
            json!({ "backend": "opencode", "prompt": "x", "cwd": cwd, "files": [".env"] }),
        )
        .err()
        .unwrap();
        assert!(err.contains("block_sensitive_files"), "{err}");

        let err = prepare_run(
            &cfg,
            "run_chain",
            json!({ "steps": "opencode", "prompt": "x", "cwd": cwd, "files": [".env"] }),
        )
        .err()
        .unwrap();
        assert!(err.contains("block_sensitive_files"), "{err}");

        let err = prepare_run(
            &cfg,
            "run_parallel",
            json!({ "backends": ["opencode"], "prompt": "x", "cwd": cwd, "files": [".env"] }),
        )
        .err()
        .unwrap();
        assert!(err.contains("block_sensitive_files"), "{err}");

        let err = prepare_run(
            &cfg,
            "run_parallel",
            json!({
                "prompt": "x",
                "cwd": cwd,
                "tasks": [{ "backend": "opencode", "files": [".env"] }]
            }),
        )
        .err()
        .unwrap();
        assert!(err.contains("block_sensitive_files"), "{err}");

        assert!(
            prepare_run(
                &cfg,
                "run_agent",
                json!({
                    "backend": "opencode",
                    "prompt": "x",
                    "cwd": cwd,
                    "files": [".env.example", "src/credentials.rs"]
                })
            )
            .is_ok()
        );

        cfg.mcp.block_sensitive_files = false;
        assert!(
            prepare_run(
                &cfg,
                "run_agent",
                json!({ "backend": "opencode", "prompt": "x", "cwd": cwd, "files": [".env"] })
            )
            .is_ok()
        );
    }

    #[test]
    fn mcp_allow_verify_defaults_to_false_and_can_be_opted_in() {
        let mut cfg = AppConfig::default();
        let cwd = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();

        let err = prepare_run(
            &cfg,
            "run_agent",
            json!({ "backend": "opencode", "prompt": "x", "cwd": cwd, "worktree": true, "verify": "echo hi" }),
        )
        .err()
        .unwrap();
        assert!(err.contains("allow_verify"), "{err}");

        cfg.mcp.allow_verify = true;
        assert!(
            prepare_run(
                &cfg,
                "run_agent",
                json!({ "backend": "opencode", "prompt": "x", "cwd": cwd, "worktree": true, "verify": "echo hi" })
            )
            .is_ok()
        );
    }

    #[test]
    fn mcp_allowed_roots_and_require_worktree_are_enforced() {
        let tmp = tempfile::tempdir().unwrap();
        let allowed = tmp.path().join("allowed");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&allowed).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("notes.txt"), "outside").unwrap();

        let mut cfg = AppConfig::default();
        cfg.mcp.allowed_roots = vec![allowed.clone()];
        cfg.mcp.require_worktree = true;

        // `cwd` outside `allowed_roots` is blocked across all run tools.
        let err = prepare_run(
            &cfg,
            "run_agent",
            json!({ "backend": "opencode", "prompt": "x", "cwd": outside }),
        )
        .err()
        .unwrap();
        assert!(err.contains("allowed_roots"), "{err}");

        let err = prepare_run(
            &cfg,
            "run_chain",
            json!({ "steps": "opencode", "prompt": "x", "cwd": outside }),
        )
        .err()
        .unwrap();
        assert!(err.contains("allowed_roots"), "{err}");

        // Attached file resolving outside `allowed_roots` is blocked too.
        let err = prepare_run(
            &cfg,
            "run_agent",
            json!({
                "backend": "opencode",
                "prompt": "x",
                "cwd": allowed,
                "files": ["../outside/notes.txt"]
            }),
        )
        .err()
        .unwrap();
        assert!(err.contains("allowed_roots"), "{err}");

        // `require_worktree = true` allows read-only without worktree, but blocks edits without it.
        assert!(
            prepare_run(
                &cfg,
                "run_agent",
                json!({ "backend": "opencode", "prompt": "x", "cwd": allowed, "permission": "read-only" })
            )
            .is_ok()
        );
        let err = prepare_run(
            &cfg,
            "run_agent",
            json!({ "backend": "opencode", "prompt": "x", "cwd": allowed, "permission": "safe-edit" }),
        )
        .err()
        .unwrap();
        assert!(err.contains("require_worktree"), "{err}");

        assert!(
            prepare_run(
                &cfg,
                "run_agent",
                json!({ "backend": "opencode", "prompt": "x", "cwd": allowed, "permission": "safe-edit", "worktree": true })
            )
            .is_ok()
        );
    }

    #[test]
    fn mcp_block_sensitive_files_resolves_traversal_and_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("workspace");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let real_env = outside.join(".env");
        std::fs::write(&real_env, "API_KEY=secret123").unwrap();

        let cfg = AppConfig::default();
        let err = prepare_run(
            &cfg,
            "run_agent",
            json!({
                "backend": "opencode",
                "prompt": "x",
                "cwd": workspace,
                "files": ["../outside/.env"]
            }),
        )
        .err()
        .unwrap();
        assert!(err.contains("block_sensitive_files"), "{err}");

        #[cfg(unix)]
        {
            let innocent = workspace.join("readme.txt");
            std::os::unix::fs::symlink(&real_env, &innocent).unwrap();
            let err = prepare_run(
                &cfg,
                "run_agent",
                json!({
                    "backend": "opencode",
                    "prompt": "x",
                    "cwd": workspace,
                    "files": ["readme.txt"]
                }),
            )
            .err()
            .unwrap();
            assert!(err.contains("block_sensitive_files"), "{err}");
        }
    }

    #[test]
    fn mcp_safe_edit_blocks_shell_capable_backends_until_yolo() {
        let mut cfg = AppConfig::default();
        let cwd = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();

        // Read-only remains allowed on shell-capable backends.
        assert!(
            prepare_run(
                &cfg,
                "run_agent",
                json!({ "backend": "cline", "prompt": "x", "cwd": cwd, "permission": "read-only" })
            )
            .is_ok()
        );

        // SafeEdit rejects shell-capable backends (`cline`, `deepseek`) and fallbacks to them.
        for bad in [
            json!({ "backend": "cline", "prompt": "x", "cwd": cwd, "permission": "safe-edit" }),
            json!({ "backend": "deepseek", "prompt": "x", "cwd": cwd, "permission": "safe-edit" }),
            json!({ "backend": "opencode", "fallback": ["cline"], "prompt": "x", "cwd": cwd, "permission": "safe-edit" }),
        ] {
            let err = prepare_run(&cfg, "run_agent", bad).err().unwrap();
            assert!(err.contains("grants shell access"), "{err}");
        }

        // Same enforcement holds in run_chain and run_parallel.
        let err = prepare_run(
            &cfg,
            "run_chain",
            json!({ "steps": "deepseek:safe-edit->opencode", "prompt": "x", "cwd": cwd }),
        )
        .err()
        .unwrap();
        assert!(err.contains("grants shell access"), "{err}");

        let err = prepare_run(
            &cfg,
            "run_parallel",
            json!({ "backends": ["cline"], "prompt": "x", "cwd": cwd, "permission": "safe-edit" }),
        )
        .err()
        .unwrap();
        assert!(err.contains("grants shell access"), "{err}");

        // Raising max_permission to `yolo` opts into shell-capable safe-edit.
        cfg.mcp.max_permission = PermissionMode::Yolo;
        assert!(
            prepare_run(
                &cfg,
                "run_agent",
                json!({ "backend": "cline", "prompt": "x", "cwd": cwd, "permission": "safe-edit" })
            )
            .is_ok()
        );
    }

    #[tokio::test]
    async fn read_bounded_line_rejects_oversized_and_resumes_next_line() {
        let input = format!("hello\n{}\nworld\r\n", "a".repeat(48));
        let mut reader = BufReader::with_capacity(8, std::io::Cursor::new(input.into_bytes()));
        assert_eq!(
            read_bounded_line(&mut reader, 32).await.unwrap(),
            BoundedLine::Line("hello".to_string())
        );
        assert_eq!(
            read_bounded_line(&mut reader, 32).await.unwrap(),
            BoundedLine::TooLong
        );
        assert_eq!(
            read_bounded_line(&mut reader, 32).await.unwrap(),
            BoundedLine::Line("world".to_string())
        );
        assert_eq!(
            read_bounded_line(&mut reader, 32).await.unwrap(),
            BoundedLine::Eof
        );
    }

    #[test]
    fn mcp_chain_enforces_max_pipeline_steps() {
        let cfg = AppConfig::default();
        let cwd = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let steps: Vec<String> = (0..=crate::pipeline::MAX_PIPELINE_STEPS)
            .map(|_| "opencode".to_string())
            .collect();
        let err = prepare_run(
            &cfg,
            "run_chain",
            json!({
                "steps": steps,
                "prompt": "x",
                "cwd": cwd
            }),
        )
        .err()
        .unwrap();
        assert!(err.contains("at most 16 steps"), "{err}");
    }

    #[test]
    fn mcp_files_fail_closed_on_nonexistent_outside_allowed_roots_and_tilde() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("workspace");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(workspace.join("subdir")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let mut cfg = AppConfig::default();
        cfg.mcp.allowed_roots = vec![workspace.clone()];

        // Non-existent path escaping allowed_roots via `..` must fail closed.
        let err = prepare_run(
            &cfg,
            "run_agent",
            json!({
                "backend": "opencode",
                "prompt": "x",
                "cwd": &workspace,
                "files": ["../outside/new.txt"]
            }),
        )
        .err()
        .unwrap();
        assert!(
            err.contains("allowed_roots") || err.contains("rejected"),
            "{err}"
        );

        // Non-existent path inside an existing parent inside allowed_roots succeeds.
        assert!(
            prepare_run(
                &cfg,
                "run_agent",
                json!({
                    "backend": "opencode",
                    "prompt": "x",
                    "cwd": &workspace,
                    "files": ["subdir/new.txt"]
                }),
            )
            .is_ok()
        );

        // Non-existent intermediate traversal escaping allowed_roots fails closed on all OSes.
        let trav_err = prepare_run(
            &cfg,
            "run_agent",
            json!({
                "backend": "opencode",
                "prompt": "x",
                "cwd": &workspace,
                "files": ["missing/../../outside/new.txt"]
            }),
        )
        .err()
        .unwrap();
        assert!(
            trav_err.contains("allowed_roots") || trav_err.contains("rejected"),
            "{trav_err}"
        );

        // Tilde paths are expanded rather than treated as workspace-relative non-existent strings.
        let tilde_err = prepare_run(
            &cfg,
            "run_agent",
            json!({
                "backend": "opencode",
                "prompt": "x",
                "cwd": &workspace,
                "files": ["~/.ssh/id_rsa"]
            }),
        )
        .err()
        .unwrap();
        assert!(tilde_err.contains("block_sensitive_files"), "{tilde_err}");

        if let Some(home) = crate::config::home_dir() {
            assert_eq!(expand_tilde(Path::new("~")), home);
            assert_eq!(expand_tilde(Path::new("~/projects")), home.join("projects"));
        }
    }

    #[test]
    fn mcp_allowed_backends_enforced_across_agent_chain_parallel_and_fallbacks() {
        let mut cfg = AppConfig::default();
        cfg.mcp.allowed_backends = vec![BackendKind::Opencode];
        let cwd = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();

        assert!(
            prepare_run(
                &cfg,
                "run_agent",
                json!({ "backend": "opencode", "prompt": "x", "cwd": cwd })
            )
            .is_ok()
        );

        for bad in [
            (
                "run_agent",
                json!({ "backend": "claude", "prompt": "x", "cwd": cwd }),
            ),
            (
                "run_agent",
                json!({ "backend": "opencode", "fallback": ["claude"], "prompt": "x", "cwd": cwd }),
            ),
            (
                "run_chain",
                json!({ "steps": "opencode->claude", "prompt": "x", "cwd": cwd }),
            ),
            (
                "run_parallel",
                json!({ "backends": ["opencode", "claude"], "prompt": "x", "cwd": cwd }),
            ),
        ] {
            let err = prepare_run(&cfg, bad.0, bad.1).err().unwrap();
            assert!(err.contains("allowed_backends"), "{err}");
        }
    }
}
