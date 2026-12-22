use std::path::PathBuf;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::policy::{
    validate_mcp_backend, validate_mcp_cwd, validate_mcp_files, validate_mcp_permission,
    validate_mcp_verify, validate_mcp_worktree,
};
use crate::backends::{BackendKind, PermissionMode, RunRequest, with_testing_instruction};
use crate::config::{AgentRoleConfig, AppConfig, PipelineStepConfig};
use crate::parallel::{DEFAULT_MAX_CONCURRENCY, MAX_PARALLEL_TASKS, ParallelRequest, ParallelTask};
use crate::pipeline::{PipelineRequest, parse_chain_spec, parse_step_spec};

/// Normalized input parameters shared by MCP `run_agent` and CLI `freemux run`.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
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
    pub idle_timeout_sec: Option<u64>,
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

/// Refuse a value the worker CLI would parse as an option of its own. Every one of these becomes
/// a separate argument, so `variant: "--file=/x/.env"` would attach a file (and `--dir=/x` leave
/// the working directory) without any `[mcp]` guardrail having seen it.
fn reject_flag_like(field: &str, value: Option<&str>) -> Result<(), String> {
    match value {
        Some(v) if v.starts_with('-') => Err(format!(
            "Parameter '{field}' must not start with '-' (got '{v}'): the worker CLI would read it as an option."
        )),
        _ => Ok(()),
    }
}

fn reject_flag_like_files(files: &[String]) -> Result<(), String> {
    match files.iter().find(|f| f.starts_with('-')) {
        Some(f) => Err(format!(
            "Parameter 'files' must not contain a path starting with '-' (got '{f}'): the worker CLI would read it as an option. Write './{f}' instead."
        )),
        None => Ok(()),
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

    let model = args.model.or_else(|| role.and_then(|r| r.model.clone()));
    let cli_agent = args
        .cli_agent
        .or_else(|| role.and_then(|r| r.cli_agent.clone()));
    let variant = args
        .variant
        .or_else(|| role.and_then(|r| r.variant.clone()));
    reject_flag_like("model", model.as_deref())?;
    reject_flag_like("cli_agent", cli_agent.as_deref())?;
    reject_flag_like("variant", variant.as_deref())?;
    reject_flag_like("session_id", args.session_id.as_deref())?;
    reject_flag_like_files(&args.files)?;

    Ok(RunRequest {
        backend,
        agent_name: args.agent,
        system_prompt,
        prompt,
        cwd: cwd_path,
        model,
        cli_agent,
        variant,
        permission,
        files: args.files,
        session_id: args.session_id,
        timeout_sec: args
            .timeout_sec
            .or_else(|| role.and_then(|r| r.timeout_sec))
            .unwrap_or(cfg.defaults.timeout_sec),
        idle_timeout_sec: args
            .idle_timeout_sec
            .or_else(|| role.and_then(|r| r.idle_timeout_sec))
            .unwrap_or(cfg.defaults.idle_timeout_sec),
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

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
pub(super) struct RunChainArgs {
    #[serde(default)]
    pub(super) pipeline: Option<String>,
    #[serde(default)]
    pub(super) steps: Option<Value>,
    pub(super) prompt: String,
    pub(super) cwd: String,
    #[serde(default)]
    pub(super) files: Vec<String>,
    #[serde(default)]
    pub(super) stop_on_error: Option<bool>,
    #[serde(default)]
    pub(super) worktree: bool,
    #[serde(default)]
    pub(super) share_worktree: Option<bool>,
    #[serde(default)]
    pub(super) verify: Option<String>,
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
    reject_flag_like_files(&args.files)?;
    validate_mcp_files(cfg, &cwd_path, &args.files, "run_chain")?;

    let (pipeline_name, resolved_steps, default_stop, default_share_worktree) = match (
        args.pipeline,
        args.steps,
    ) {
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
            (
                Some(name),
                pipe.steps.clone(),
                pipe.stop_on_error,
                pipe.share_worktree,
            )
        }
        (None, Some(Value::String(spec))) => {
            let parsed = parse_chain_spec(cfg, &spec)?;
            (Some(spec), parsed, true, true)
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
            (None, out, true, true)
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
        for (field, own, from_role) in [
            ("model", &step.model, role.and_then(|r| r.model.as_ref())),
            (
                "cli_agent",
                &step.cli_agent,
                role.and_then(|r| r.cli_agent.as_ref()),
            ),
            (
                "variant",
                &step.variant,
                role.and_then(|r| r.variant.as_ref()),
            ),
        ] {
            let value = own.as_ref().or(from_role).map(String::as_str);
            reject_flag_like(field, value).map_err(|e| format!("{step_ctx}: {e}"))?;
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
        share_worktree: args.share_worktree.unwrap_or(default_share_worktree),
        default_verify: args.verify,
        events: None,
        cancel: None,
        questions: None,
    })
}

/// Fields copied from the top level of `run_parallel` into every task that omits them.
pub(super) const PARALLEL_SHARED_FIELDS: &[&str] = &[
    "prompt",
    "cwd",
    "permission",
    "files",
    "timeout_sec",
    "idle_timeout_sec",
    "isolate_state",
    "fallback",
    "worktree",
    "verify",
];

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
pub(super) struct RunParallelArgs {
    #[serde(default)]
    pub(super) tasks: Vec<Value>,
    #[serde(default)]
    pub(super) backends: Vec<BackendKind>,
    #[serde(default)]
    pub(super) max_concurrency: Option<usize>,
}

pub(super) fn prepare_parallel(
    cfg: &AppConfig,
    raw_args: Value,
) -> Result<ParallelRequest, String> {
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
pub(super) enum PreparedRun {
    Agent(Box<RunRequest>),
    Chain(Box<PipelineRequest>),
    Parallel(ParallelRequest),
}

impl PreparedRun {
    pub(super) fn label(&self) -> String {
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

    pub(super) fn set_cancel(&mut self, cancel: watch::Receiver<bool>) {
        match self {
            PreparedRun::Agent(req) => req.cancel = Some(cancel),
            PreparedRun::Chain(req) => req.cancel = Some(cancel),
            PreparedRun::Parallel(req) => req.cancel = Some(cancel),
        }
    }
}

pub(super) fn prepare_run(
    cfg: &AppConfig,
    tool: &str,
    raw_args: Value,
) -> Result<PreparedRun, String> {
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
