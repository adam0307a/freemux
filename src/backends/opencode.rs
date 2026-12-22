use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, anyhow};
use serde_json::Value;
use tokio::sync::watch;
use uuid::Uuid;

use crate::backends::opencode_bridge::{FinalTurn, ServeBridge, server_auth_env, watch_questions};
use crate::backends::{
    BackendKind, PermissionMode, RunRequest, RunResult, excerpt_stderr, format_prompt,
    format_timeout_message, prompt_argument,
};
use crate::config::home_dir;
use crate::process::{ProcessEvent, ProcessOutput, SpawnSpec, run_process};
use crate::resolver::{ResolutionKind, ResolvedCommand, resolve_cli};

const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
const OPENCODE_PROMPT_SPILL_BYTES: usize = if cfg!(windows) { 20 * 1024 } else { 96 * 1024 };
const OPENCODE_CMD_FALLBACK_SPILL_BYTES: usize = 4 * 1024;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ParsedOpenCodeOutput {
    pub text: String,
    pub error: Option<String>,
    pub session_id: Option<String>,
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub async fn run(req: RunRequest) -> Result<RunResult> {
    let resolved = resolve_cli(req.backend.binary_candidates()).ok_or_else(|| {
        anyhow!(
            "CLI for backend '{}' not found on PATH (searched: {})",
            req.backend,
            req.backend.binary_candidates().join(", ")
        )
    })?;

    if let Some(sink) = req.questions.clone() {
        let (env, guard) = backend_env(&req, true)?;
        match ServeBridge::start(&resolved, &req.cwd, &env, req.session_id.as_deref()).await {
            Ok(bridge) => {
                let outcome = run_attached(&req, resolved, &bridge, sink).await;
                bridge.shutdown().await;
                drop(guard);
                return outcome;
            }
            Err(err) => {
                drop(guard);
                if let Some(events) = &req.events {
                    let _ = events.send(ProcessEvent::Stderr(format!(
                        "[freemux] question bridge unavailable ({err:#}); running without it\n"
                    )));
                }
            }
        }
    }

    run_direct(req, resolved).await
}

/// Model/agent/variant flags plus the JSON output flags shared by both run modes.
fn common_args(req: &RunRequest, args: &mut Vec<String>) {
    if let Some(model) = &req.model {
        args.push("-m".to_string());
        args.push(model.clone());
    }
    if let Some(cli_agent) = &req.cli_agent {
        args.push("--agent".to_string());
        args.push(cli_agent.clone());
    }
    if let Some(variant) = &req.variant {
        args.push("--variant".to_string());
        args.push(variant.clone());
    }
}

/// Output flags, prompt (inline or spilled to `-f` when large) and attached files (always last).
fn append_tail_args(
    req: &RunRequest,
    resolution_kind: ResolutionKind,
    args: &mut Vec<String>,
) -> Result<Option<TempFileGuard>> {
    args.push("--format".to_string());
    args.push("json".to_string());
    // Emit `reasoning` events so the TUI can show the model's thinking.
    args.push("--thinking".to_string());
    args.push("--auto".to_string());
    // Prompt MUST precede `-f` because yargs treats `-f` as a variadic array.
    let formatted = format_prompt(req.system_prompt.as_deref(), &req.prompt);
    let should_spill = formatted.len() > OPENCODE_PROMPT_SPILL_BYTES
        || (resolution_kind == ResolutionKind::WindowsCmdFallback
            && (formatted.len() > OPENCODE_CMD_FALLBACK_SPILL_BYTES
                || formatted.contains(['\r', '\n'])));

    let guard = if should_spill {
        let raw_path = crate::config::private_temp_dir("prompts")?
            .join(format!("freemux-prompt-{}.md", Uuid::new_v4().simple()));
        let prompt_path = crate::config::strip_verbatim_prefix(raw_path);
        crate::config::write_private_file(&prompt_path, formatted.as_bytes())?;
        args.push("Follow the complete task instructions in the attached prompt file.".to_string());
        args.push("-f".to_string());
        args.push(prompt_path.to_string_lossy().into_owned());
        Some(TempFileGuard(prompt_path))
    } else {
        args.push(prompt_argument(formatted));
        None
    };

    for file in &req.files {
        args.push("-f".to_string());
        args.push(file.clone());
    }
    Ok(guard)
}

/// Environment variables plus the guard that removes an isolated state dir.
type BackendEnv = (Vec<(String, String)>, Option<TempDirGuard>);

/// Environment for the process that owns the agent's state (`run` or `serve`).
fn backend_env(req: &RunRequest, allow_question: bool) -> Result<BackendEnv> {
    let mut env = vec![
        ("PWD".to_string(), req.cwd.to_string_lossy().into_owned()),
        (
            "OPENCODE_PERMISSION".to_string(),
            permission_json(req.permission, allow_question),
        ),
    ];
    let guard = if req.isolate_state && req.backend == BackendKind::Opencode {
        prepare_isolated_opencode_env(&mut env)?
    } else {
        None
    };
    Ok((env, guard))
}

async fn run_direct(req: RunRequest, resolved: ResolvedCommand) -> Result<RunResult> {
    let mut args = vec!["run".to_string()];
    common_args(&req, &mut args);
    if let Some(session_id) = &req.session_id {
        args.push("--session".to_string());
        args.push(session_id.clone());
    }
    let _prompt_guard = append_tail_args(&req, resolved.resolution_kind, &mut args)?;

    let (env, _isolation_guard) = backend_env(&req, false)?;

    let output = run_process(SpawnSpec {
        command: resolved,
        args,
        cwd: req.cwd.clone(),
        env,
        timeout: Duration::from_secs(req.timeout_sec),
        idle_timeout: Duration::from_secs(req.idle_timeout_sec),
        max_output_bytes: MAX_OUTPUT_BYTES,
        stdin: None,
        events: req.events.clone(),
        cancel: req.cancel.clone(),
    })
    .await?;

    Ok(build_result(&req, req.session_id.clone(), output, None))
}

/// `opencode run --attach` against the bridge's server, answering questions meanwhile.
async fn run_attached(
    req: &RunRequest,
    resolved: ResolvedCommand,
    bridge: &ServeBridge,
    sink: crate::question::QuestionSink,
) -> Result<RunResult> {
    let cwd = req.cwd.to_string_lossy().into_owned();
    let mut args = vec![
        "run".to_string(),
        "--attach".to_string(),
        bridge.client.base_url().to_string(),
        "--dir".to_string(),
        cwd.clone(),
        "--session".to_string(),
        bridge.session_id.clone(),
    ];
    common_args(req, &mut args);
    let _prompt_guard = append_tail_args(req, resolved.resolution_kind, &mut args)?;

    let mut env = vec![("PWD".to_string(), cwd)];
    env.extend(server_auth_env(&bridge.password));

    let (proc_cancel_tx, proc_cancel_rx) = watch::channel(false);
    let (stop_tx, stop_rx) = watch::channel(false);
    let watcher = tokio::spawn(watch_questions(
        bridge.client.clone(),
        req.backend,
        sink,
        req.cancel.clone(),
        Duration::from_secs(req.timeout_sec),
        proc_cancel_tx,
        stop_rx,
    ));

    // The watcher owns the time budget, so the wait for an answer is not counted.
    let output = run_process(SpawnSpec {
        command: resolved,
        args,
        cwd: req.cwd.clone(),
        env,
        timeout: Duration::ZERO,
        idle_timeout: Duration::ZERO,
        max_output_bytes: MAX_OUTPUT_BYTES,
        stdin: None,
        events: req.events.clone(),
        cancel: Some(proc_cancel_rx),
    })
    .await;
    let _ = stop_tx.send(true);
    let budget_spent = watcher.await.unwrap_or(false);

    let mut output = output?;
    output.timed_out |= budget_spent;

    let client = bridge.client.clone();
    let sid = bridge.session_id.clone();
    let final_turn = tokio::task::spawn_blocking(move || client.final_turn(&sid))
        .await
        .ok()
        .and_then(Result::ok);
    Ok(build_result(
        req,
        Some(bridge.session_id.clone()),
        output,
        final_turn,
    ))
}

fn build_result(
    req: &RunRequest,
    session_id: Option<String>,
    output: ProcessOutput,
    final_turn: Option<FinalTurn>,
) -> RunResult {
    let mut parsed = parse_opencode_json_output(&output.stdout);
    // The server's copy of the last turn is complete; the attached run's stdout may not be.
    if let Some(turn) = final_turn {
        if !turn.text.trim().is_empty() {
            parsed.text = turn.text;
        }
        if parsed.error.is_none() {
            parsed.error = turn.error;
        }
    }
    let stderr_excerpt = excerpt_stderr(&output.stderr);

    if output.timed_out {
        let msg =
            format_timeout_message(req.timeout_sec, req.idle_timeout_sec, &output, &parsed.text);
        return RunResult {
            status: "timeout".to_string(),
            backend: req.backend,
            agent: req.agent_name.clone(),
            model: req.model.clone(),
            result: msg,
            session_id: parsed.session_id.or(session_id),
            exit_code: output.exit_code,
            execution_time_ms: output.elapsed_ms,
            stderr_excerpt,
            fallback_from: None,
            attempted_backends: Vec::new(),
            attempt_failures: Vec::new(),
            worktree: None,
        };
    }

    let succeeded = output.exit_code == Some(0) && parsed.error.is_none();
    let result_text = if let Some(err) = parsed.error {
        err
    } else if !parsed.text.is_empty() {
        parsed.text
    } else if !output.stdout.trim().is_empty() {
        output.stdout.trim().to_string()
    } else if let Some(ref err_tail) = stderr_excerpt {
        err_tail.clone()
    } else {
        format!(
            "Process exited with code {:?}",
            output.exit_code.unwrap_or(-1)
        )
    };

    RunResult {
        status: if succeeded { "success" } else { "error" }.to_string(),
        backend: req.backend,
        agent: req.agent_name.clone(),
        model: req.model.clone(),
        result: result_text,
        session_id: parsed.session_id.or(session_id),
        exit_code: output.exit_code,
        execution_time_ms: output.elapsed_ms,
        stderr_excerpt,
        fallback_from: None,
        attempted_backends: Vec::new(),
        attempt_failures: Vec::new(),
        worktree: None,
    }
}

/// `OPENCODE_PERMISSION` for a mode. Without a question bridge nobody can answer the
/// `question` tool, so it is denied (an allowed question would block the run forever).
fn permission_json(mode: PermissionMode, allow_question: bool) -> String {
    let question = if allow_question { "allow" } else { "deny" };
    match mode {
        PermissionMode::ReadOnly => format!(
            r#"{{"edit":"deny","bash":"deny","task":"deny","external_directory":"deny","question":"{question}"}}"#
        ),
        PermissionMode::SafeEdit => format!(
            r#"{{"edit":"allow","bash":"deny","task":"deny","external_directory":"deny","question":"{question}"}}"#
        ),
        PermissionMode::Yolo => format!(r#"{{"*":"allow","question":"{question}"}}"#),
    }
}

fn prepare_isolated_opencode_env(env: &mut Vec<(String, String)>) -> Result<Option<TempDirGuard>> {
    let root = crate::config::private_temp_dir("opencode")?.join(format!("run-{}", Uuid::new_v4()));
    let data_home = root.join("data");
    let state_home = root.join("state");
    let isolated_data = data_home.join("opencode");
    let isolated_state = state_home.join("opencode");

    crate::config::ensure_private_dir(&root)?;
    crate::config::ensure_private_dir(&data_home)?;
    crate::config::ensure_private_dir(&state_home)?;
    crate::config::ensure_private_dir(&isolated_data)?;
    crate::config::ensure_private_dir(&isolated_state)?;

    if let Some(base_data) = default_xdg_dir("XDG_DATA_HOME", ".local/share") {
        copy_if_exists(
            &base_data.join("opencode").join("auth.json"),
            &isolated_data.join("auth.json"),
        );
    }
    if let Some(base_state) = default_xdg_dir("XDG_STATE_HOME", ".local/state") {
        copy_if_exists(
            &base_state.join("opencode").join("model.json"),
            &isolated_state.join("model.json"),
        );
    }

    env.push((
        "XDG_DATA_HOME".to_string(),
        data_home.to_string_lossy().into_owned(),
    ));
    env.push((
        "XDG_STATE_HOME".to_string(),
        state_home.to_string_lossy().into_owned(),
    ));

    Ok(Some(TempDirGuard(root)))
}

fn default_xdg_dir(env_key: &str, relative_home: &str) -> Option<PathBuf> {
    if let Some(val) = std::env::var_os(env_key)
        && !val.is_empty()
    {
        return Some(PathBuf::from(val));
    }
    let home = home_dir()?;
    let mut path = home;
    for seg in relative_home.split('/') {
        path.push(seg);
    }
    Some(path)
}

fn copy_if_exists(src: &Path, dst: &Path) {
    if src.is_file()
        && let Ok(bytes) = std::fs::read(src)
    {
        let _ = crate::config::write_private_file(dst, &bytes);
    }
}

/// Parse newline-delimited JSON events emitted by `opencode run --format json` / `kilo run --format json`.
pub fn parse_opencode_json_output(stdout: &str) -> ParsedOpenCodeOutput {
    let mut parsed = ParsedOpenCodeOutput::default();
    let mut texts = Vec::new();
    let mut errors = Vec::new();

    for line in stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        if parsed.session_id.is_none() {
            parsed.session_id = val
                .get("sessionID")
                .or_else(|| val.get("session_id"))
                .or_else(|| val.get("part").and_then(|p| p.get("sessionID")))
                .and_then(Value::as_str)
                .map(str::to_string);
        }

        match val.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(t) = val
                    .get("part")
                    .and_then(|p| p.get("text"))
                    .and_then(Value::as_str)
                {
                    texts.push(t.to_string());
                }
            }
            Some("error") => {
                if let Some(msg) = extract_error_message(&val) {
                    errors.push(msg);
                }
            }
            _ => {}
        }
    }

    parsed.text = texts.concat();
    if !errors.is_empty() {
        parsed.error = Some(errors.join("\n"));
    }
    parsed
}

fn extract_error_message(val: &Value) -> Option<String> {
    if let Some(err) = val.get("error") {
        if let Some(msg) = err
            .get("data")
            .and_then(|d| d.get("message"))
            .and_then(Value::as_str)
        {
            return Some(msg.to_string());
        }
        if let Some(msg) = err.get("message").and_then(Value::as_str) {
            return Some(msg.to_string());
        }
        if let Some(s) = err.as_str() {
            return Some(s.to_string());
        }
        return Some(err.to_string());
    }
    val.get("message")
        .and_then(Value::as_str)
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_opencode_text_and_session_id() {
        let jsonl = r#"{"type":"step_start","sessionID":"ses_123"}
{"type":"text","sessionID":"ses_123","part":{"text":"Merhaba "}}
{"type":"text","part":{"sessionID":"ses_123","text":"dünya!"}}
"#;
        let out = parse_opencode_json_output(jsonl);
        assert_eq!(out.session_id.as_deref(), Some("ses_123"));
        assert_eq!(out.text, "Merhaba dünya!");
        assert!(out.error.is_none());
    }

    #[test]
    fn yolo_denies_question_without_bridge() {
        assert_eq!(
            permission_json(PermissionMode::Yolo, false),
            r#"{"*":"allow","question":"deny"}"#
        );
        assert!(permission_json(PermissionMode::ReadOnly, true).contains(r#""question":"allow""#));
        let safe = permission_json(PermissionMode::SafeEdit, false);
        assert!(safe.contains(r#""edit":"allow""#));
        assert!(safe.contains(r#""bash":"deny""#));
        assert!(safe.contains(r#""external_directory":"deny""#));
    }

    /// Live check against a real `opencode` (free model): the agent asks, the sink answers.
    /// Run with `cargo test live_question_bridge -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn live_question_bridge() {
        use crate::question::{QuestionAsk, QuestionReply};
        let dir = std::env::temp_dir().join(format!("freemux-qtest-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (qtx, mut qrx) = tokio::sync::mpsc::unbounded_channel::<QuestionAsk>();
        let answerer = tokio::spawn(async move {
            let ask = qrx.recv().await.expect("agent asked nothing");
            let n = ask.questions.len();
            let _ = ask
                .reply
                .send(QuestionReply::Answers(vec![vec!["Rust".into()]; n]));
            n
        });
        let req = RunRequest {
            backend: if std::env::var("FREEMUX_LIVE_KILO").is_ok() {
                BackendKind::Kilo
            } else {
                BackendKind::Opencode
            },
            agent_name: None,
            system_prompt: None,
            prompt: "Before anything else you MUST call the question tool once with one question:                      header 'Lang', question 'Favorite language?', options Python and Rust.                      Then reply with exactly: ANSWER=<the answer you received>"
                .to_string(),
            cwd: dir.clone(),
            model: Some(std::env::var("FREEMUX_LIVE_MODEL").unwrap_or_else(|_| "opencode/deepseek-v4.1-flash-free".into())),
            cli_agent: None,
            variant: None,
            permission: PermissionMode::ReadOnly,
            files: Vec::new(),
            session_id: None,
            timeout_sec: 180,
            idle_timeout_sec: 0,
            isolate_state: false,
            fallback: Vec::new(),
            worktree: false,
            verify: None,
            verify_retries: 0,
            events: None,
            cancel: None,
            questions: Some(qtx),
        };
        let res = run(req).await.unwrap();
        let asked = answerer.await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        println!("status={} asked={asked} result={}", res.status, res.result);
        assert_eq!(res.status, "success");
        assert!(res.result.contains("ANSWER=Rust"), "{}", res.result);
    }

    #[test]
    fn parses_opencode_error_event() {
        let jsonl = r#"{"type":"error","sessionID":"ses_err","error":{"name":"APIError","data":{"message":"Invalid key"}}}"#;
        let out = parse_opencode_json_output(jsonl);
        assert_eq!(out.session_id.as_deref(), Some("ses_err"));
        assert_eq!(out.error.as_deref(), Some("Invalid key"));
    }

    #[test]
    fn append_tail_args_spills_oversized_or_multiline_cmd_fallback_prompt() {
        let base_req = |prompt: String| RunRequest {
            backend: BackendKind::Opencode,
            agent_name: None,
            system_prompt: None,
            prompt,
            cwd: PathBuf::from("."),
            model: None,
            cli_agent: None,
            variant: None,
            permission: PermissionMode::ReadOnly,
            files: vec!["existing.txt".to_string()],
            session_id: None,
            timeout_sec: 30,
            idle_timeout_sec: 0,
            isolate_state: false,
            fallback: Vec::new(),
            worktree: false,
            verify: None,
            verify_retries: 0,
            events: None,
            cancel: None,
            questions: None,
        };

        let mut short_args = Vec::new();
        let short_guard = append_tail_args(
            &base_req("short prompt".to_string()),
            ResolutionKind::DirectBinary,
            &mut short_args,
        )
        .unwrap();
        assert!(short_guard.is_none());
        assert!(short_args.contains(&"short prompt".to_string()));

        // A task that starts with a dash must not be parsed as an option.
        let mut dash_args = Vec::new();
        append_tail_args(
            &base_req("--help me".to_string()),
            ResolutionKind::DirectBinary,
            &mut dash_args,
        )
        .unwrap();
        assert!(dash_args.contains(&" --help me".to_string()));

        let mut spill_args = Vec::new();
        let multiline = "line one\nline two".to_string();
        let guard = append_tail_args(
            &base_req(multiline.clone()),
            ResolutionKind::WindowsCmdFallback,
            &mut spill_args,
        )
        .unwrap()
        .expect("multiline cmd fallback prompt should spill");
        let path = guard.0.clone();
        assert!(path.is_file());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), multiline);
        let f_pos = spill_args.iter().position(|a| a == "-f").unwrap();
        assert_eq!(spill_args[f_pos + 1], path.to_string_lossy().as_ref());
        assert!(spill_args.windows(2).any(|w| w == ["-f", "existing.txt"]));
        drop(guard);
        assert!(!path.exists());
    }
}
