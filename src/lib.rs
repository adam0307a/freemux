mod backends;
// Only the TUI attaches memory; headless builds still compile the reader.
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
mod claude_context;
mod config;
mod mcp;
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
mod memory;
mod parallel;
mod pipeline;
mod process;
mod process_tree;
// Only the TUI answers questions; headless builds still compile the bridge types.
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
mod question;
mod quota;
mod resolver;
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
mod roles;
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
mod sessions;
mod setup;
mod shutdown;
mod skills;
#[cfg(feature = "tui")]
mod tui;
mod worktree;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use serde_json::json;
use tokio::sync::mpsc;
use tracing_subscriber::EnvFilter;

use crate::backends::{BackendKind, PermissionMode, detect_all_backends, execute_backend};
use crate::config::AppConfig;
use crate::mcp::server::{RunAgentArgs, resolve_run_request, serve_stdio};
use crate::parallel::{
    DEFAULT_MAX_CONCURRENCY, MAX_PARALLEL_TASKS, ParallelRequest, ParallelTask, execute_parallel,
};
use crate::pipeline::{PipelineRequest, execute_pipeline, parse_chain_spec, parse_step_spec};
use crate::process::ProcessEvent;
use crate::sessions::{
    ContextMode, IdeKind, discover_sessions, format_relative_age, format_size_kb,
};
#[cfg(feature = "tui")]
use crate::sessions::{export_session_context, find_session};
use crate::setup::{SetupOptions, SetupTarget, format_human_report, run_setup};
use crate::skills::{
    EMBEDDED_SKILL_MD, SkillTargetKind, discover_all_skill_targets, install_skill_to,
    project_skill_path, remove_skill_at, status_for_path,
};

#[derive(Parser, Debug)]
#[command(
    name = "freemux",
    version,
    about = "Single-binary Rust MCP orchestrator for external coding CLI subagents"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

/// Session import depth picked by the `--full` and `--history` flags (Chat only without either).
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
fn context_mode(full: bool, history: bool) -> ContextMode {
    if history {
        ContextMode::FullHistory
    } else if full {
        ContextMode::FullTrace
    } else {
        ContextMode::ChatOnly
    }
}

#[derive(Subcommand, Debug)]
// `Run` carries every CLI flag inline; boxing it would only complicate the clap derive.
#[allow(clippy::large_enum_variant)]
enum Commands {
    /// Start the MCP stdio server (default when no subcommand is given)
    Serve {
        /// Path to freemux.toml / agents.toml
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Probe installed external CLI backends and show Windows shim resolution
    Doctor {
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
        /// Skip quota lookups (no network calls)
        #[arg(long)]
        no_quota: bool,
    },
    /// List configured agent roles
    List {
        /// Path to freemux.toml / agents.toml
        #[arg(long)]
        config: Option<PathBuf>,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Execute a single subagent task directly from the CLI
    Run {
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        backend: Option<BackendKind>,
        #[arg(short, long)]
        model: Option<String>,
        #[arg(long)]
        cli_agent: Option<String>,
        #[arg(long)]
        variant: Option<String>,
        #[arg(long)]
        permission: Option<PermissionMode>,
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(short = 'f', long = "file")]
        files: Vec<String>,
        #[arg(long)]
        session: Option<String>,
        /// Optional execution timeout in seconds (0 = no timeout, default)
        #[arg(long)]
        timeout: Option<u64>,
        /// Optional inactivity timeout in seconds (0 = disabled, default; resets on output)
        #[arg(long)]
        idle_timeout: Option<u64>,
        #[arg(long)]
        no_isolate: bool,
        /// Ordered fallback backends tried automatically on failure (comma-separated or repeatable)
        #[arg(long, value_delimiter = ',')]
        fallback: Vec<BackendKind>,
        /// Run in an isolated temporary git worktree and print the unified diff without touching cwd
        #[arg(long)]
        worktree: bool,
        /// Shell command run inside the worktree after the worker finishes (e.g. "cargo test"); requires --worktree
        #[arg(long, requires = "worktree")]
        verify: Option<String>,
        #[arg(long)]
        json: bool,
        #[arg(required = true)]
        prompt: Vec<String>,
    },
    /// Run a multi-agent output->input pipeline from config or shorthand (`a->b`)
    Chain {
        #[arg(long)]
        config: Option<PathBuf>,
        /// Named pipeline from [pipelines.<name>] in freemux.toml
        #[arg(short = 'p', long)]
        pipeline: Option<String>,
        /// Inline step chain shorthand, e.g. "deepseek->opencode:safe-edit->claude"
        #[arg(long)]
        steps: Option<String>,
        /// Repeatable individual step spec: <target>[@model][:permission][=<prompt>]
        #[arg(short = 's', long = "step")]
        step: Vec<String>,
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(short = 'f', long = "file")]
        files: Vec<String>,
        /// Run steps in isolated git worktrees
        #[arg(long)]
        worktree: bool,
        /// Use a separate fresh worktree per step instead of sharing one worktree across the chain
        #[arg(long)]
        no_share_worktree: bool,
        /// Shell command run inside each worktree step after it finishes (e.g. "cargo test")
        #[arg(long)]
        verify: Option<String>,
        /// Continue executing later steps even if an earlier step fails
        #[arg(long)]
        continue_on_error: bool,
        /// List configured pipelines from freemux.toml
        #[arg(long)]
        list: bool,
        #[arg(long)]
        json: bool,
        #[arg(required = false)]
        prompt: Vec<String>,
    },
    /// Run the same prompt on several backends/roles at once and print every result
    Parallel {
        #[arg(long)]
        config: Option<PathBuf>,
        /// Backends to fan out to (comma-separated or repeatable)
        #[arg(short = 'b', long = "backend", value_delimiter = ',')]
        backends: Vec<BackendKind>,
        /// Configured agent roles to fan out to (comma-separated or repeatable)
        #[arg(short = 'a', long = "agent", value_delimiter = ',')]
        agents: Vec<String>,
        #[arg(long)]
        permission: Option<PermissionMode>,
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(short = 'f', long = "file")]
        files: Vec<String>,
        /// Optional per-task timeout in seconds (0 = no timeout, default)
        #[arg(long)]
        timeout: Option<u64>,
        /// Optional per-task inactivity timeout in seconds (0 = disabled, default; resets on output)
        #[arg(long)]
        idle_timeout: Option<u64>,
        /// Run every task in its own isolated git worktree
        #[arg(long)]
        worktree: bool,
        /// Shell command run inside each task's worktree after it finishes; requires --worktree
        #[arg(long, requires = "worktree")]
        verify: Option<String>,
        /// How many tasks run at once (default 4, max 16)
        #[arg(long)]
        max_concurrency: Option<usize>,
        #[arg(long)]
        json: bool,
        #[arg(required = true)]
        prompt: Vec<String>,
    },
    /// List, apply or discard what `--worktree` runs left behind
    Worktree {
        #[command(subcommand)]
        action: Option<WorktreeAction>,
    },
    /// Launch the interactive terminal UI
    Tui {
        /// Path to freemux.toml / agents.toml
        #[arg(long)]
        config: Option<PathBuf>,
        /// Optional source whose session context to attach on startup (antigravity|claude|codex|
        /// freemux|opencode|kilo|cline|copilot|devin|kiro|deepseek)
        #[arg(long)]
        attach: Option<IdeKind>,
        /// Optional session ID or prefix when using --attach (defaults to latest)
        #[arg(long)]
        session: Option<String>,
        /// Optional working directory override for the Run form
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Include tool calls and condensed tool outputs (Full trace) instead of Chat only
        #[arg(long)]
        full: bool,
        /// Like --full with nothing cut (Full history); the context can be very large
        #[arg(long, conflicts_with = "full")]
        history: bool,
        /// Attach the untouched raw session log file instead of clean Markdown
        #[arg(long)]
        raw: bool,
        /// Background wallpaper image path, "desktop", or "none" to clear
        #[arg(long, value_name = "PATH|desktop|none")]
        wallpaper: Option<String>,
    },
    /// Attach a local IDE or agent CLI session and open the TUI on Run
    Attach {
        /// Source IDE (antigravity | claude | codex)
        ide: IdeKind,
        /// Optional session ID, ID prefix, or "latest" (defaults to latest)
        session: Option<String>,
        /// Path to freemux.toml / agents.toml
        #[arg(long)]
        config: Option<PathBuf>,
        /// Optional working directory override for the Run form
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Include tool calls and condensed tool outputs (Full trace) instead of Chat only
        #[arg(long)]
        full: bool,
        /// Like --full with nothing cut (Full history); the context can be very large
        #[arg(long, conflicts_with = "full")]
        history: bool,
        /// Attach the untouched raw transcript file instead of clean Markdown
        #[arg(long)]
        raw: bool,
        /// List recent sessions for this IDE instead of launching the TUI
        #[arg(long)]
        list: bool,
        /// Output machine-readable JSON (with --list)
        #[arg(long)]
        json: bool,
        /// Background wallpaper image path, "desktop", or "none" to clear
        #[arg(long, value_name = "PATH|desktop|none")]
        wallpaper: Option<String>,
    },
    /// List recent local IDE and agent CLI sessions
    Sessions {
        /// Optional IDE filter (antigravity | claude | codex)
        ide: Option<IdeKind>,
        /// Maximum number of sessions to show
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Inspect, install, update, or remove the built-in `freemux` skill across CLIs and IDEs
    Skill {
        #[command(subcommand)]
        action: Option<SkillAction>,
    },
    /// Configure freemux as an MCP server (and install its skill) in a Manager IDE
    Setup {
        /// Target host IDE (antigravity | claude-desktop | claude-code | cursor)
        target: SetupTarget,
        /// Optional freemux.toml path forwarded to `freemux serve --config <path>`
        #[arg(long)]
        config: Option<PathBuf>,
        /// Override the target MCP config file path
        #[arg(long)]
        mcp_path: Option<PathBuf>,
        /// Skip installing/removing the built-in `freemux` SKILL.md
        #[arg(long)]
        no_skill: bool,
        /// Remove `freemux` from the host MCP config (and remove its skill unless --no-skill)
        #[arg(long)]
        remove: bool,
        /// Show planned changes without writing any files
        #[arg(long)]
        dry_run: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
enum WorktreeAction {
    /// Show every worktree that was neither applied nor discarded
    List {
        #[arg(long)]
        json: bool,
    },
    /// Apply a worktree's changes to the repository, then remove the worktree
    Apply {
        /// Worktree id (wt-...) or path
        worktree: String,
        /// Repository to apply to (defaults to the current directory)
        #[arg(long)]
        cwd: Option<PathBuf>,
    },
    /// Delete worktrees without applying them (their changes are lost)
    Discard {
        /// Worktree ids (wt-...) or paths
        #[arg(required = true)]
        worktrees: Vec<String>,
        /// Repository they were made from (defaults to the current directory)
        #[arg(long)]
        cwd: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
enum SkillAction {
    /// Show skill install status across all supported CLI & IDE skill directories
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Install or update `SKILL.md` for detected CLIs/IDEs or explicit targets
    Install {
        /// Optional target IDs (agents, antigravity, claude, codex, gemini, opencode, kilo, cline, deepseek, copilot, kiro)
        targets: Vec<String>,
        /// Install/update into all known CLI & IDE skill directories (even if not detected)
        #[arg(long)]
        all: bool,
        /// Install project-locally into <DIR>/.agents/skills/freemux/SKILL.md
        #[arg(long)]
        project: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Remove the installed `freemux` skill from targets or a project folder
    Remove {
        targets: Vec<String>,
        #[arg(long)]
        all: bool,
        #[arg(long)]
        project: Option<PathBuf>,
    },
    /// Print the embedded `freemux` SKILL.md to stdout
    Print,
}

/// Which binary is running: they share every subcommand and differ only in
/// what bare arguments mean.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    /// `freemux`: no subcommand starts the MCP stdio server.
    Freemux,
    /// `fmx`: shortcut for `freemux tui`; every argument goes to the TUI.
    Fmx,
}

/// How long the process may take to wind down after its work is done.
const EXIT_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// Shared entry point of the `freemux` and `fmx` binaries.
pub fn start(entry: Entry) -> Result<std::process::ExitCode> {
    let runtime = tokio::runtime::Runtime::new()?;
    let outcome = runtime.block_on(run(entry));
    // Dropping the runtime would wait without limit for blocking reads that can no longer
    // finish, such as stdin when the server was told to stop by a signal.
    runtime.shutdown_timeout(EXIT_GRACE);
    outcome
}

async fn run(entry: Entry) -> Result<std::process::ExitCode> {
    init_tracing();
    let cli = match entry {
        Entry::Freemux => Cli::parse(),
        Entry::Fmx => Cli::parse_from(fmx_args(std::env::args_os())),
    };

    match cli.command {
        None => {
            let cfg = AppConfig::load(None)?;
            serve_stdio(cfg).await?;
        }
        Some(Commands::Serve { config }) => {
            let cfg = AppConfig::load(config.as_deref())?;
            serve_stdio(cfg).await?;
        }
        Some(Commands::Doctor {
            json: as_json,
            no_quota,
        }) => {
            let mut backends = detect_all_backends();
            let (cfg_quota_enabled, config_warning) = match AppConfig::load(None) {
                Ok(c) => (c.quota.enabled, None),
                Err(err) => (true, Some(err.to_string())),
            };
            let quota_enabled = !no_quota && cfg_quota_enabled && crate::quota::is_enabled();
            if quota_enabled {
                let ready: Vec<BackendKind> = backends
                    .iter()
                    .filter(|b| b.available)
                    .map(|b| b.backend)
                    .collect();
                crate::quota::refresh_many(&ready).await;
                let now = crate::quota::now_unix();
                for b in &mut backends {
                    b.quota = crate::quota::STORE.current(b.backend, now);
                }
            }
            if as_json {
                let mut payload = json!({ "backends": backends });
                if let Some(warn) = config_warning {
                    payload["config_warning"] = json!(warn);
                }
                println!("{}", serde_json::to_string_pretty(&payload)?);
            } else {
                if let Some(warn) = config_warning {
                    eprintln!(
                        "[freemux doctor] warning: failed to load config (using defaults): {warn}"
                    );
                }
                let now = crate::quota::now_unix();
                println!(
                    "{:<10} {:<10} {:<22} {:<24} COMMAND",
                    "BACKEND", "STATUS", "QUOTA", "RESOLUTION"
                );
                for b in backends {
                    let status = if b.available { "ready" } else { "missing" };
                    let quota = crate::quota::display::doctor_cell(b.quota.as_ref(), now);
                    let res = b
                        .resolution_kind
                        .map(|r| format!("{r:?}"))
                        .unwrap_or_else(|| "-".to_string());
                    let cmd = match (&b.program, b.prefix_args.is_empty()) {
                        (Some(p), true) => p.clone(),
                        (Some(p), false) => format!("{p} {}", b.prefix_args.join(" ")),
                        (None, _) => "-".to_string(),
                    };
                    println!(
                        "{:<10} {:<10} {:<22} {:<24} {}",
                        b.backend.to_string(),
                        status,
                        quota,
                        res,
                        cmd
                    );
                }
            }
        }
        Some(Commands::List {
            config,
            json: as_json,
        }) => {
            let cfg = AppConfig::load(config.as_deref())?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&cfg)?);
            } else if cfg.agents.is_empty() {
                println!(
                    "No agent roles configured. Pass --backend directly or create freemux.toml."
                );
            } else {
                println!(
                    "{:<16} {:<10} {:<28} DESCRIPTION",
                    "ROLE", "BACKEND", "MODEL"
                );
                for (name, role) in &cfg.agents {
                    println!(
                        "{:<16} {:<10} {:<28} {}",
                        name,
                        role.backend,
                        role.model.as_deref().unwrap_or("(default)"),
                        role.description.as_deref().unwrap_or("")
                    );
                }
            }
        }
        Some(Commands::Run {
            config,
            agent,
            backend,
            model,
            cli_agent,
            variant,
            permission,
            cwd,
            files,
            session,
            timeout,
            idle_timeout,
            no_isolate,
            fallback,
            worktree,
            verify,
            json: as_json,
            prompt,
        }) => {
            let cfg = AppConfig::load(config.as_deref())?;
            let resolved_cwd = match cwd {
                Some(p) => p,
                None => std::env::current_dir()?,
            };
            let mut req = resolve_run_request(
                &cfg,
                RunAgentArgs {
                    agent,
                    backend,
                    prompt: prompt.join(" "),
                    cwd: resolved_cwd.to_string_lossy().into_owned(),
                    model,
                    cli_agent,
                    variant,
                    permission,
                    files,
                    session_id: session,
                    timeout_sec: timeout,
                    idle_timeout_sec: idle_timeout,
                    isolate_state: if no_isolate { Some(false) } else { None },
                    fallback,
                    worktree,
                    verify,
                },
            )
            .map_err(anyhow::Error::msg)?;

            let (outcome, interrupted) = shutdown::cancellable(|cancel| {
                req.cancel = Some(cancel);
                execute_backend(req)
            })
            .await;
            let result = match outcome {
                Err(_) if interrupted => return Ok(shutdown::INTERRUPTED.into()),
                outcome => outcome?,
            };
            if as_json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!("{}", result.result);
                if let Some(wt) = &result.worktree {
                    eprintln!(
                        "\n[freemux worktree] {} file(s) changed (+{} -{}) at {}",
                        wt.files_changed, wt.insertions, wt.deletions, wt.worktree_path
                    );
                    print_worktree_hint(&wt.worktree_path);
                    if !wt.stat.is_empty() {
                        eprintln!("{}", wt.stat);
                    }
                    if let Some(v) = &wt.verify {
                        eprintln!(
                            "[freemux verify] `{}` {} ({} ms)",
                            v.command,
                            if v.passed { "passed" } else { "FAILED" },
                            v.elapsed_ms
                        );
                        if !v.passed {
                            eprintln!("{}", v.output_tail);
                        }
                    }
                }
                if let Some(orig) = result.fallback_from {
                    eprintln!("[freemux] fallback: {} -> {}", orig, result.backend);
                    for failure in &result.attempt_failures {
                        eprintln!(
                            "[freemux]   {} ({}, {} ms): {}",
                            failure.backend, failure.status, failure.elapsed_ms, failure.reason
                        );
                    }
                }
                if let Some(sid) = result.session_id {
                    eprintln!(
                        "[freemux] status={} session_id={} elapsed_ms={}",
                        result.status, sid, result.execution_time_ms
                    );
                }
            }
            if interrupted {
                return Ok(shutdown::INTERRUPTED.into());
            }
            if result.status != "success" {
                // A non-success status (e.g. `verify_failed`) can carry a worker exit code of 0.
                return Ok(exit_code_from_i32(
                    result.exit_code.filter(|c| *c != 0).unwrap_or(1),
                ));
            }
        }
        Some(Commands::Parallel {
            config,
            backends,
            agents,
            permission,
            cwd,
            files,
            timeout,
            idle_timeout,
            worktree,
            verify,
            max_concurrency,
            json: as_json,
            prompt,
        }) => {
            let cfg = AppConfig::load(config.as_deref())?;
            let resolved_cwd = match cwd {
                Some(p) => p,
                None => std::env::current_dir()?,
            };
            let targets: Vec<(Option<String>, Option<BackendKind>)> = agents
                .into_iter()
                .map(|a| (Some(a), None))
                .chain(backends.into_iter().map(|b| (None, Some(b))))
                .collect();
            if targets.is_empty() {
                anyhow::bail!("Specify at least one --backend or --agent.");
            }
            if targets.len() > MAX_PARALLEL_TASKS {
                anyhow::bail!("At most {MAX_PARALLEL_TASKS} parallel tasks are supported.");
            }

            let prompt = prompt.join(" ");
            let mut tasks = Vec::with_capacity(targets.len());
            for (idx, (agent, backend)) in targets.into_iter().enumerate() {
                let label = agent
                    .clone()
                    .or_else(|| backend.map(|b| b.to_string()))
                    .unwrap_or_default();
                let request = resolve_run_request(
                    &cfg,
                    RunAgentArgs {
                        agent,
                        backend,
                        prompt: prompt.clone(),
                        cwd: resolved_cwd.to_string_lossy().into_owned(),
                        model: None,
                        cli_agent: None,
                        variant: None,
                        permission,
                        files: files.clone(),
                        session_id: None,
                        timeout_sec: timeout,
                        idle_timeout_sec: idle_timeout,
                        isolate_state: None,
                        fallback: Vec::new(),
                        worktree,
                        verify: verify.clone(),
                    },
                )
                .map_err(anyhow::Error::msg)?;
                tasks.push(ParallelTask {
                    label: format!("{}:{label}", idx + 1),
                    request,
                });
            }

            let max_concurrency = max_concurrency
                .unwrap_or(DEFAULT_MAX_CONCURRENCY)
                .min(tasks.len());
            let (res, interrupted) = shutdown::cancellable(|cancel| {
                execute_parallel(ParallelRequest {
                    tasks,
                    max_concurrency,
                    cancel: Some(cancel),
                })
            })
            .await;

            if as_json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                for task in &res.results {
                    println!("===== [{}] {} =====", task.label, task.status);
                    if let Some(run) = &task.run {
                        println!("{}", run.result);
                        if let Some(wt) = &run.worktree {
                            eprintln!(
                                "[freemux worktree] {} file(s) changed (+{} -{}) at {}",
                                wt.files_changed, wt.insertions, wt.deletions, wt.worktree_path
                            );
                            print_worktree_hint(&wt.worktree_path);
                            if let Some(v) = &wt.verify {
                                eprintln!(
                                    "[freemux verify] `{}` {}",
                                    v.command,
                                    if v.passed { "passed" } else { "FAILED" }
                                );
                            }
                        }
                    }
                    if let Some(err) = &task.error {
                        println!("{err}");
                    }
                    println!();
                }
                eprintln!(
                    "[freemux parallel] status={} succeeded={} failed={} elapsed_ms={}",
                    res.status, res.succeeded, res.failed, res.total_elapsed_ms
                );
            }
            if interrupted {
                return Ok(shutdown::INTERRUPTED.into());
            }
            if res.status != "success" {
                return Ok(std::process::ExitCode::FAILURE);
            }
        }
        Some(Commands::Tui {
            config,
            attach,
            session,
            cwd,
            full,
            history,
            raw,
            wallpaper,
        }) => {
            #[cfg(feature = "tui")]
            {
                let cfg = AppConfig::load(config.as_deref())?;
                let mode = context_mode(full, history);
                let initial = if let Some(ide) = attach {
                    let found = find_session(ide, session.as_deref())?;
                    let ctx_path = export_session_context(&found, mode, raw)?;
                    Some(crate::tui::StartupAttach {
                        ide_label: found.ide.label().to_string(),
                        short_id: found.short_id,
                        title: found.title,
                        mode_label: if raw {
                            "raw".to_string()
                        } else {
                            mode.label().to_string()
                        },
                        context_file: ctx_path,
                        cwd: cwd.or_else(|| found.cwd.map(PathBuf::from)),
                    })
                } else {
                    cwd.map(|c| crate::tui::StartupAttach {
                        ide_label: String::new(),
                        short_id: String::new(),
                        title: String::new(),
                        mode_label: String::new(),
                        context_file: PathBuf::new(),
                        cwd: Some(c),
                    })
                };
                crate::tui::run(cfg, initial, wallpaper).await?;
            }
            #[cfg(not(feature = "tui"))]
            {
                let _ = (config, attach, session, cwd, full, history, raw, wallpaper);
                anyhow::bail!(
                    "This build was compiled without the `tui` feature. Rebuild with: cargo build --features tui"
                );
            }
        }
        Some(Commands::Attach {
            ide,
            session,
            config,
            cwd,
            full,
            history,
            raw,
            list,
            json: as_json,
            wallpaper,
        }) => {
            if list {
                let items = discover_sessions(Some(ide), 25);
                print_sessions(&items, as_json)?;
                return Ok(std::process::ExitCode::SUCCESS);
            }
            #[cfg(feature = "tui")]
            {
                let cfg = AppConfig::load(config.as_deref())?;
                let mode = context_mode(full, history);
                let found = find_session(ide, session.as_deref())?;
                let ctx_path = export_session_context(&found, mode, raw)?;
                let initial = crate::tui::StartupAttach {
                    ide_label: found.ide.label().to_string(),
                    short_id: found.short_id,
                    title: found.title,
                    mode_label: if raw {
                        "raw".to_string()
                    } else {
                        mode.label().to_string()
                    },
                    context_file: ctx_path,
                    cwd: cwd.or_else(|| found.cwd.map(PathBuf::from)),
                };
                crate::tui::run(cfg, Some(initial), wallpaper).await?;
            }
            #[cfg(not(feature = "tui"))]
            {
                let _ = (ide, session, config, cwd, full, history, raw, wallpaper);
                anyhow::bail!(
                    "This build was compiled without the `tui` feature. Rebuild with: cargo build --features tui"
                );
            }
        }
        Some(Commands::Sessions {
            ide,
            limit,
            json: as_json,
        }) => {
            let items = discover_sessions(ide, limit);
            print_sessions(&items, as_json)?;
        }
        Some(Commands::Worktree { action }) => {
            handle_worktree_command(action.unwrap_or(WorktreeAction::List { json: false })).await?;
        }
        Some(Commands::Skill { action }) => {
            handle_skill_command(action.unwrap_or(SkillAction::Status { json: false }))?;
        }
        Some(Commands::Chain {
            config,
            pipeline,
            steps,
            step,
            cwd,
            files,
            worktree,
            no_share_worktree,
            verify,
            continue_on_error,
            list,
            json: as_json,
            prompt,
        }) => {
            let cfg = AppConfig::load(config.as_deref())?;
            if list {
                if as_json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({ "pipelines": cfg.pipelines }))?
                    );
                } else if cfg.pipelines.is_empty() {
                    println!(
                        "No pipelines configured. Pass --steps \"a->b\" or define [pipelines.<name>] in freemux.toml."
                    );
                } else {
                    println!("{:<20} {:<6} DESCRIPTION", "PIPELINE", "STEPS");
                    for (name, pipe) in &cfg.pipelines {
                        println!(
                            "{:<20} {:<6} {}",
                            name,
                            pipe.steps.len(),
                            pipe.description.as_deref().unwrap_or("")
                        );
                    }
                }
                return Ok(std::process::ExitCode::SUCCESS);
            }

            let initial_prompt = prompt.join(" ");
            if initial_prompt.trim().is_empty() {
                anyhow::bail!("Prompt is required (unless --list is specified).");
            }
            let resolved_cwd = match cwd {
                Some(p) => p,
                None => std::env::current_dir()?,
            };

            let (pipeline_name, resolved_steps, mut stop_on_error, default_share_worktree) =
                if let Some(name) = pipeline {
                    let pipe = cfg.pipelines.get(&name).ok_or_else(|| {
                        anyhow::anyhow!("Pipeline '{name}' not found in configuration.")
                    })?;
                    (
                        Some(name),
                        pipe.steps.clone(),
                        pipe.stop_on_error,
                        pipe.share_worktree,
                    )
                } else if let Some(spec) = steps {
                    (
                        Some(spec.clone()),
                        parse_chain_spec(&cfg, &spec).map_err(anyhow::Error::msg)?,
                        true,
                        true,
                    )
                } else if !step.is_empty() {
                    let mut parsed = Vec::with_capacity(step.len());
                    for s in &step {
                        parsed.push(parse_step_spec(&cfg, s).map_err(anyhow::Error::msg)?);
                    }
                    (None, parsed, true, true)
                } else {
                    anyhow::bail!(
                        "Specify --pipeline <name>, --steps \"a->b\", or --step <spec> (or pass --list)."
                    );
                };
            if continue_on_error {
                stop_on_error = false;
            }
            let share_worktree = !no_share_worktree && default_share_worktree;

            let (event_tx, mut event_rx) = mpsc::unbounded_channel::<ProcessEvent>();
            let printer = if !as_json {
                Some(tokio::spawn(async move {
                    while let Some(ev) = event_rx.recv().await {
                        if let ProcessEvent::Stdout(chunk) = ev {
                            for line in chunk.lines() {
                                if line.starts_with("[chain") {
                                    eprintln!("{line}");
                                }
                            }
                        }
                    }
                }))
            } else {
                drop(event_rx);
                None
            };

            let (outcome, interrupted) = shutdown::cancellable(|cancel| {
                execute_pipeline(
                    &cfg,
                    PipelineRequest {
                        pipeline_name,
                        steps: resolved_steps,
                        initial_prompt,
                        cwd: resolved_cwd,
                        files,
                        stop_on_error,
                        default_worktree: worktree,
                        share_worktree,
                        default_verify: verify,
                        events: if as_json { None } else { Some(event_tx) },
                        cancel: Some(cancel),
                        questions: None,
                    },
                )
            })
            .await;
            let res = match outcome {
                Err(_) if interrupted => return Ok(shutdown::INTERRUPTED.into()),
                outcome => outcome?,
            };

            if let Some(handle) = printer {
                let _ = handle.await;
            }

            if as_json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!("{}", res.final_output);
                if let Some(wt) = &res.worktree {
                    eprintln!(
                        "\n[freemux worktree] {} file(s) changed (+{} -{}) at {}",
                        wt.files_changed, wt.insertions, wt.deletions, wt.worktree_path
                    );
                    print_worktree_hint(&wt.worktree_path);
                    if !wt.stat.is_empty() {
                        eprintln!("{}", wt.stat);
                    }
                    if let Some(v) = &wt.verify {
                        eprintln!(
                            "[freemux verify] `{}` {} ({} ms)",
                            v.command,
                            if v.passed { "passed" } else { "FAILED" },
                            v.elapsed_ms
                        );
                        if !v.passed {
                            eprintln!("{}", v.output_tail);
                        }
                    }
                } else {
                    for st in &res.steps {
                        if let Some(wt) = &st.worktree {
                            eprintln!(
                                "\n[freemux worktree step {} ({})] {} file(s) changed (+{} -{}) at {}",
                                st.index,
                                st.name,
                                wt.files_changed,
                                wt.insertions,
                                wt.deletions,
                                wt.worktree_path
                            );
                        }
                    }
                }
                eprintln!(
                    "[freemux chain] status={} steps={} elapsed_ms={}",
                    res.status,
                    res.steps.len(),
                    res.total_elapsed_ms
                );
            }
            if interrupted {
                return Ok(shutdown::INTERRUPTED.into());
            }
            if res.status != "success" {
                return Ok(std::process::ExitCode::FAILURE);
            }
        }
        Some(Commands::Setup {
            target,
            config,
            mcp_path,
            no_skill,
            remove,
            dry_run,
            json: as_json,
        }) => {
            let exe_path = crate::config::strip_verbatim_prefix(std::env::current_exe()?);
            let report = run_setup(SetupOptions {
                target,
                exe_path,
                config_path: config,
                mcp_path_override: mcp_path,
                home_override: None,
                install_skill: !no_skill,
                remove,
                dry_run,
            })?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("{}", format_human_report(&report));
            }
        }
    }

    Ok(std::process::ExitCode::SUCCESS)
}

fn exit_code_from_i32(code: i32) -> std::process::ExitCode {
    u8::try_from(code)
        .ok()
        .filter(|&c| c != 0)
        .map(std::process::ExitCode::from)
        .unwrap_or(std::process::ExitCode::FAILURE)
}

async fn handle_worktree_command(action: WorktreeAction) -> Result<()> {
    let or_current = |cwd: Option<PathBuf>| cwd.map_or_else(std::env::current_dir, Ok);
    match action {
        WorktreeAction::List { json: as_json } => {
            let stored = worktree::stored_worktrees();
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({ "worktrees": stored }))?
                );
            } else if stored.is_empty() {
                println!("No worktrees left over.");
            } else {
                println!("{:<15} {:<12} REPOSITORY", "ID", "CHANGED");
                for w in &stored {
                    println!(
                        "{:<15} {:<12} {}{}",
                        w.id,
                        format_relative_age(w.modified_unix),
                        w.repo.as_deref().unwrap_or("(unknown)"),
                        match (w.running, w.repo_exists) {
                            (true, _) => " (running)",
                            (false, true) => "",
                            (false, false) => " (deleted)",
                        }
                    );
                }
            }
        }
        WorktreeAction::Apply { worktree: id, cwd } => {
            let path = worktree::locate_worktree(&id)?;
            let repo_root = worktree::repo_root_of(&or_current(cwd)?).await?;
            let summary = worktree::apply_worktree_changes(&repo_root, &path).await?;
            println!("{summary}");
        }
        WorktreeAction::Discard { worktrees, cwd } => {
            let cwd = or_current(cwd)?;
            for id in &worktrees {
                let path = worktree::locate_worktree(id)?;
                worktree::discard_worktree(&cwd, &path).await?;
                println!("Discarded {}", path.display());
            }
        }
    }
    Ok(())
}

/// Tell the user what to do with a worktree that a run left for review.
fn print_worktree_hint(worktree_path: &str) {
    if let Some(id) = std::path::Path::new(worktree_path).file_name() {
        let id = id.to_string_lossy();
        eprintln!(
            "[freemux worktree] keep it: freemux worktree apply {id} | drop it: freemux worktree discard {id}"
        );
    }
}

fn handle_skill_command(action: SkillAction) -> Result<()> {
    use std::str::FromStr;

    let backends = detect_all_backends();
    match action {
        SkillAction::Status { json: as_json } => {
            let targets = discover_all_skill_targets(&backends);
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({ "targets": targets }))?
                );
            } else {
                println!("{:<14} {:<10} {:<15} PATH", "TARGET", "ENV", "SKILL");
                for t in &targets {
                    println!(
                        "{:<14} {:<10} {:<15} {}",
                        t.id,
                        if t.detected { "detected" } else { "-" },
                        t.status.as_str(),
                        t.skill_path.display()
                    );
                }
            }
        }
        SkillAction::Install {
            targets,
            all,
            project,
            json: as_json,
        } => {
            let mut installed = Vec::new();
            if let Some(proj_dir) = project {
                let path = project_skill_path(&proj_dir);
                install_skill_to(&path)?;
                installed.push(json!({ "target": "project", "path": path }));
            } else {
                let discovered = discover_all_skill_targets(&backends);
                let chosen: Vec<_> = if !targets.is_empty() {
                    let mut parsed = Vec::with_capacity(targets.len());
                    for raw in &targets {
                        let kind = SkillTargetKind::from_str(raw).map_err(anyhow::Error::msg)?;
                        if let Some(info) = discovered.iter().find(|d| d.target == kind) {
                            parsed.push(info.clone());
                        }
                    }
                    parsed
                } else if all {
                    discovered
                } else {
                    discovered.into_iter().filter(|d| d.detected).collect()
                };

                for t in &chosen {
                    install_skill_to(&t.skill_path)?;
                    installed.push(json!({
                        "target": t.id,
                        "label": t.label,
                        "status": status_for_path(&t.skill_path),
                        "path": t.skill_path,
                    }));
                }
            }

            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({ "installed": installed }))?
                );
            } else {
                for item in &installed {
                    println!(
                        "Installed {} skill -> {}",
                        item["target"].as_str().unwrap_or("freemux"),
                        item["path"].as_str().unwrap_or("")
                    );
                }
            }
        }
        SkillAction::Remove {
            targets,
            all,
            project,
        } => {
            if let Some(proj_dir) = project {
                let path = project_skill_path(&proj_dir);
                if remove_skill_at(&path)? {
                    println!("Removed {}", path.display());
                } else {
                    println!("Not installed at {}", path.display());
                }
            } else {
                let discovered = discover_all_skill_targets(&backends);
                let chosen: Vec<_> = if !targets.is_empty() {
                    let mut parsed = Vec::with_capacity(targets.len());
                    for raw in &targets {
                        let kind = SkillTargetKind::from_str(raw).map_err(anyhow::Error::msg)?;
                        if let Some(info) = discovered.iter().find(|d| d.target == kind) {
                            parsed.push(info.clone());
                        }
                    }
                    parsed
                } else if all {
                    discovered
                } else {
                    anyhow::bail!("Specify target ID(s), --all, or --project <dir>.");
                };

                for t in &chosen {
                    if remove_skill_at(&t.skill_path)? {
                        println!("Removed {} ({})", t.id, t.skill_path.display());
                    }
                }
            }
        }
        SkillAction::Print => {
            print!("{EMBEDDED_SKILL_MD}");
        }
    }
    Ok(())
}

fn print_sessions(items: &[crate::sessions::IdeSession], as_json: bool) -> Result<()> {
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "sessions": items }))?
        );
        return Ok(());
    }
    if items.is_empty() {
        println!("No local sessions found (checked IDE, freemux and agent CLI session stores).");
        return Ok(());
    }
    println!(
        "{:<13} {:<10} {:<9} {:<9} TITLE",
        "IDE", "SESSION", "UPDATED", "SIZE"
    );
    for s in items {
        println!(
            "{:<13} {:<10} {:<9} {:<9} {}",
            s.ide.slug(),
            s.short_id,
            format_relative_age(s.modified_unix),
            format_size_kb(s.size_bytes),
            s.title
        );
    }
    Ok(())
}

/// Rewrite `fmx [ARGS]` into `freemux tui [ARGS]`.
fn fmx_args(args: impl IntoIterator<Item = std::ffi::OsString>) -> Vec<std::ffi::OsString> {
    let mut args = args.into_iter();
    let mut out = vec![args.next().unwrap_or_else(|| "fmx".into()), "tui".into()];
    out.extend(args);
    out
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_fmx(args: &[&str]) -> Cli {
        Cli::try_parse_from(fmx_args(args.iter().map(std::ffi::OsString::from))).unwrap()
    }

    #[test]
    fn fmx_without_args_opens_tui() {
        assert!(matches!(
            parse_fmx(&["fmx"]).command,
            Some(Commands::Tui { .. })
        ));
    }

    #[test]
    fn history_flag_selects_full_history_and_excludes_full() {
        match parse_fmx(&["fmx", "--history"]).command {
            Some(Commands::Tui { full, history, .. }) => {
                assert_eq!(context_mode(full, history), ContextMode::FullHistory);
            }
            other => panic!("expected Tui, got {other:?}"),
        }
        assert_eq!(context_mode(true, false), ContextMode::FullTrace);
        assert_eq!(context_mode(false, false), ContextMode::ChatOnly);
        let both = ["freemux", "attach", "claude", "--full", "--history"];
        assert!(Cli::try_parse_from(both).is_err());
    }

    #[test]
    fn fmx_passes_flags_to_tui() {
        match parse_fmx(&["fmx", "--cwd", "E:/proj", "--full"]).command {
            Some(Commands::Tui { cwd, full, .. }) => {
                assert_eq!(cwd, Some(PathBuf::from("E:/proj")));
                assert!(full);
            }
            other => panic!("expected tui, got {other:?}"),
        }
    }
}
