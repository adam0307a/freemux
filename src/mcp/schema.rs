use serde_json::{Value, json};

fn backend_enum() -> Vec<&'static str> {
    crate::backends::BackendKind::all()
        .iter()
        .map(|b| b.as_str())
        .collect()
}

pub(super) fn handle_tools_list() -> Value {
    let tools = vec![
        json!({
            "name": "list_backends",
            "description": "Detect installed external coding CLI backends (opencode, kilo, claude, codex, cline, deepseek, copilot, devin, kiro, agy) and show how Windows shims/binaries are resolved. Each entry includes a `capabilities` matrix (`streaming`, `session_resume`, `variant`, `cli_agent`, `file_attach`, `questions`, `thinking_output`, `raw_session_attach`, `prompt_stdin`, etc.) and a `quota` object; avoid backends whose quota.level is \"exhausted\".",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        json!({
            "name": "list_agents",
            "description": "List configured reusable subagent roles from freemux.toml / agents.toml along with their backends and defaults.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        run_agent_schema(),
        json!({
            "name": "list_pipelines",
            "description": "List configured multi-agent pipelines ([pipelines.<name>]) from freemux.toml / agents.toml along with their step sequences.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        run_chain_schema(),
        run_parallel_schema(),
        json!({
            "name": "job_status",
            "description": "Status of a background job (running / completed / failed / cancelled), or of all jobs when job_id is omitted. Jobs live in memory only while this MCP server runs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "job_id": { "type": "string" }
                }
            }
        }),
        json!({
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
        }),
        json!({
            "name": "cancel_job",
            "description": "Cancel a running background job: its CLI processes are terminated and the temporary worktrees of cancelled runs are removed (no diff is returned for them).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "job_id": { "type": "string" }
                },
                "required": ["job_id"]
            }
        }),
        worktree_action_schema(
            "apply_worktree",
            "Apply the changes of a finished worktree run to the repository, then remove the worktree. Use this instead of saving the returned diff: that text is redacted and may be truncated. Nothing is changed when the patch conflicts. Review the diff first.",
        ),
        worktree_action_schema(
            "discard_worktree",
            "Delete the worktree of a finished run without applying it. Its changes are lost. Use it for results you reject, so worktrees do not pile up.",
        ),
    ];
    json!({ "tools": tools })
}

fn worktree_action_schema(name: &str, description: &str) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": {
                "cwd": {
                    "type": "string",
                    "description": "Absolute path of the repository the run was started in."
                },
                "worktree_path": {
                    "type": "string",
                    "description": "worktree.worktree_path from the run's result (or just its wt-... id)."
                }
            },
            "required": ["cwd", "worktree_path"]
        }
    })
}

fn run_agent_schema() -> Value {
    let backends = backend_enum();
    json!({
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
                    "enum": backends.clone(),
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
                "idle_timeout_sec": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Optional inactivity timeout in seconds (0 = disabled, default). Resets whenever stdout/stderr emits output."
                },
                "isolate_state": {
                    "type": "boolean",
                    "description": "Isolate OpenCode XDG data/state directories to avoid DB locks with running desktop instances."
                },
                "fallback": {
                    "type": "array",
                    "items": {
                        "type": "string",
                        "enum": backends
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
    })
}

fn run_chain_schema() -> Value {
    let backends = backend_enum();
    json!({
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
                                        "enum": backends.clone()
                                    },
                                    "model": { "type": "string" },
                                    "cli_agent": { "type": "string" },
                                    "variant": { "type": "string" },
                                    "permission": {
                                        "type": "string",
                                        "enum": ["read-only", "safe-edit", "yolo"]
                                    },
                                    "prompt": {
                                        "type": "string",
                                        "description": "Optional template with {{input}}, {{prev}}, {{prev_diff}}, {{step.N}}, {{steps.<name>}}."
                                    },
                                    "timeout_sec": { "type": "integer", "minimum": 0 },
                                    "idle_timeout_sec": { "type": "integer", "minimum": 0 },
                                    "isolate_state": { "type": "boolean" },
                                    "fallback": {
                                        "type": "array",
                                        "items": {
                                            "type": "string",
                                            "enum": backends
                                        }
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
                    "description": "Run steps inside isolated git worktrees by default (shared across steps unless share_worktree is false)."
                },
                "share_worktree": {
                    "type": "boolean",
                    "description": "Reuse one shared git worktree across worktree-enabled steps so later steps see earlier edits on disk and produce a single combined diff (default: true). Set false for independent worktrees per step."
                },
                "verify": {
                    "type": "string",
                    "description": "Default shell command run inside every worktree step that produced a diff (a step object's own `verify` wins). A failing check marks the step \"verify_failed\"."
                }
            },
            "required": ["prompt", "cwd"]
        }
    })
}

fn run_parallel_schema() -> Value {
    let backends = backend_enum();
    json!({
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
                    "items": { "type": "string", "enum": backends.clone() },
                    "description": "Shorthand: one task per backend, all using the top-level prompt."
                },
                "prompt": { "type": "string", "description": "Shared prompt for tasks that omit their own." },
                "cwd": { "type": "string", "description": "Shared absolute working directory for tasks that omit their own." },
                "permission": { "type": "string", "enum": ["read-only", "safe-edit", "yolo"] },
                "files": { "type": "array", "items": { "type": "string" } },
                "timeout_sec": { "type": "integer", "minimum": 0 },
                "idle_timeout_sec": { "type": "integer", "minimum": 0 },
                "isolate_state": { "type": "boolean", "description": "Isolate OpenCode XDG data/state directories across tasks." },
                "fallback": {
                    "type": "array",
                    "items": { "type": "string", "enum": backends },
                    "description": "Shared ordered fallback backends for tasks that omit their own."
                },
                "worktree": { "type": "boolean", "description": "Run each task in its own isolated worktree (recommended for parallel edits)." },
                "verify": { "type": "string", "description": "Shell command run inside each task's worktree after it finishes (requires worktree)." },
                "max_concurrency": { "type": "integer", "minimum": 1, "description": "How many tasks run at once (default 4, max 16)." }
            }
        }
    })
}
