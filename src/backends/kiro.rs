use std::time::Duration;

use anyhow::{Result, anyhow};
use serde_json::Value;

use crate::backends::{
    BackendKind, PermissionMode, RunRequest, RunResult, excerpt_stderr, format_prompt_with_files,
    format_timeout_message, prompt_argument, resolve_cli_or_install_dir,
};
use crate::process::{SpawnSpec, run_process};
use crate::resolver::ResolvedCommand;

const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
/// Read-only tools trusted in every mode; anything else is refused in non-interactive runs.
const READ_TOOLS: &str = "fs_read,grep,glob";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ParsedKiroOutput {
    pub text: String,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub status: Option<String>,
}

/// Locate the Kiro CLI (`kiro-cli`, not the `kiro` IDE launcher): `PATH`, then `KIRO_CLI_PATH`,
/// then the default per-user install (`%LOCALAPPDATA%\Kiro-Cli\kiro-cli.exe` on Windows,
/// `~/.local/bin/kiro-cli` elsewhere).
pub fn resolve_kiro_cli() -> Option<ResolvedCommand> {
    resolve_cli_or_install_dir(
        BackendKind::Kiro,
        "KIRO_CLI_PATH",
        &[
            &["Kiro-Cli", "kiro-cli.exe"],
            &[".local", "bin", "kiro-cli"],
        ],
    )
}

pub async fn run(req: RunRequest) -> Result<RunResult> {
    let resolved = resolve_kiro_cli()
        .ok_or_else(|| anyhow!("CLI for backend 'kiro' (kiro-cli) not found on PATH"))?;

    let args = build_kiro_args(&req);

    let output = run_process(SpawnSpec {
        command: resolved,
        args,
        cwd: req.cwd,
        env: Vec::new(),
        timeout: Duration::from_secs(req.timeout_sec),
        idle_timeout: Duration::from_secs(req.idle_timeout_sec),
        max_output_bytes: MAX_OUTPUT_BYTES,
        stdin: None,
        events: req.events.clone(),
        cancel: req.cancel.clone(),
    })
    .await?;

    let parsed = parse_kiro_stream(&output.stdout);
    let stderr_excerpt = excerpt_stderr(&output.stderr);
    let model = req.model.or(parsed.model);
    let session_id = parsed.session_id.or(req.session_id);

    if output.timed_out {
        let result =
            format_timeout_message(req.timeout_sec, req.idle_timeout_sec, &output, &parsed.text);
        return Ok(RunResult {
            status: "timeout".to_string(),
            backend: BackendKind::Kiro,
            agent: req.agent_name,
            model,
            result,
            session_id,
            exit_code: output.exit_code,
            execution_time_ms: output.elapsed_ms,
            stderr_excerpt,
            fallback_from: None,
            attempted_backends: Vec::new(),
            attempt_failures: Vec::new(),
            worktree: None,
        });
    }

    let succeeded = output.exit_code == Some(0) && parsed.status.as_deref() == Some("success");
    let result_text = if !parsed.text.is_empty() {
        parsed.text
    } else if let Some(ref err_tail) = stderr_excerpt {
        err_tail.clone()
    } else {
        format!(
            "Process exited with code {:?} (run status: {})",
            output.exit_code.unwrap_or(-1),
            parsed.status.as_deref().unwrap_or("unknown")
        )
    };

    Ok(RunResult {
        status: if succeeded { "success" } else { "error" }.to_string(),
        backend: BackendKind::Kiro,
        agent: req.agent_name,
        model,
        result: result_text,
        session_id,
        exit_code: output.exit_code,
        execution_time_ms: output.elapsed_ms,
        stderr_excerpt,
        fallback_from: None,
        attempted_backends: Vec::new(),
        attempt_failures: Vec::new(),
        worktree: None,
    })
}

/// Build `kiro-cli chat` arguments for a non-interactive JSON Lines run on the v3 engine
/// (the v2 engine that headless runs default to does not use workspace tools reliably).
pub fn build_kiro_args(req: &RunRequest) -> Vec<String> {
    let formatted_prompt = prompt_argument(format_prompt_with_files(
        req.system_prompt.as_deref(),
        &req.prompt,
        &req.files,
    ));

    let mut args = vec![
        "chat".to_string(),
        "--output-format".to_string(),
        "stream-json".to_string(),
        "--agent-engine".to_string(),
        "v3".to_string(),
        // Headless runs cannot answer the "Trust this workspace?" prompt (fresh worktrees).
        "--trust-workspace".to_string(),
    ];
    match req.permission {
        PermissionMode::ReadOnly => args.push(format!("--trust-tools={READ_TOOLS}")),
        PermissionMode::SafeEdit => args.push(format!("--trust-tools={READ_TOOLS},fs_write")),
        PermissionMode::Yolo => args.push("--trust-all-tools".to_string()),
    }
    if let Some(model) = &req.model {
        args.push("--model".to_string());
        args.push(model.clone());
    }
    if let Some(variant) = &req.variant {
        args.push("--effort".to_string());
        args.push(variant.clone());
    }
    if let Some(agent) = &req.cli_agent {
        args.push("--agent".to_string());
        args.push(agent.clone());
    }
    if let Some(session_id) = &req.session_id {
        args.push("--resume-id".to_string());
        args.push(session_id.clone());
    }
    args.push(formatted_prompt);
    args
}

/// Parse ACP JSON Lines emitted by `kiro-cli chat --output-format stream-json`.
pub fn parse_kiro_stream(stdout: &str) -> ParsedKiroOutput {
    let mut parsed = ParsedKiroOutput::default();
    let mut chunks = String::new();
    let mut final_text: Option<String> = None;

    for line in stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let Some(data) = val.get("data") else {
            continue;
        };
        if let Some(sid) = data.get("sessionId").and_then(Value::as_str) {
            parsed.session_id = Some(sid.to_string());
        }

        match val.get("type").and_then(Value::as_str) {
            Some("sessionUpdate") => {
                let Some(update) = data.get("update") else {
                    continue;
                };
                match update.get("sessionUpdate").and_then(Value::as_str) {
                    Some("agent_message_chunk") => {
                        if let Some(t) = update
                            .get("content")
                            .and_then(|c| c.get("text"))
                            .and_then(Value::as_str)
                        {
                            chunks.push_str(t);
                        }
                    }
                    Some("config_option_update") => {
                        let model = update
                            .get("configOptions")
                            .and_then(Value::as_array)
                            .and_then(|opts| {
                                opts.iter()
                                    .find(|o| o.get("id").and_then(Value::as_str) == Some("model"))
                            })
                            .and_then(|o| o.get("currentValue"))
                            .and_then(Value::as_str);
                        if let Some(m) = model {
                            parsed.model = Some(m.to_string());
                        }
                    }
                    _ => {}
                }
            }
            Some("runFinished") => {
                parsed.status = data
                    .get("status")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                final_text = data
                    .get("finalText")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
            _ => {}
        }
    }

    parsed.text = final_text
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(chunks)
        .trim()
        .to_string();
    parsed
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn sample_req(permission: PermissionMode) -> RunRequest {
        RunRequest {
            backend: BackendKind::Kiro,
            agent_name: None,
            system_prompt: None,
            prompt: "Check Cargo.toml".to_string(),
            cwd: PathBuf::from("E:/freemux"),
            model: Some("auto".to_string()),
            cli_agent: None,
            variant: Some("high".to_string()),
            permission,
            files: Vec::new(),
            session_id: Some("sess_1".to_string()),
            timeout_sec: 60,
            idle_timeout_sec: 0,
            isolate_state: false,
            fallback: Vec::new(),
            worktree: false,
            verify: None,
            verify_retries: 0,
            events: None,
            cancel: None,
            questions: None,
        }
    }

    #[test]
    fn builds_kiro_args_for_all_permission_modes() {
        let ro = build_kiro_args(&sample_req(PermissionMode::ReadOnly));
        assert_eq!(ro[0], "chat");
        assert!(ro.contains(&"--trust-tools=fs_read,grep,glob".to_string()));
        assert!(ro.windows(2).any(|w| w == ["--resume-id", "sess_1"]));
        assert!(ro.windows(2).any(|w| w == ["--effort", "high"]));
        assert_eq!(ro.last().map(String::as_str), Some("Check Cargo.toml"));

        let edit = build_kiro_args(&sample_req(PermissionMode::SafeEdit));
        assert!(edit.contains(&"--trust-tools=fs_read,grep,glob,fs_write".to_string()));

        let yolo = build_kiro_args(&sample_req(PermissionMode::Yolo));
        assert!(yolo.contains(&"--trust-all-tools".to_string()));
    }

    #[test]
    fn parses_kiro_stream_final_text_session_and_model() {
        let jsonl = r#"{"type":"runStarted","data":{"engine":"v3"}}
{"type":"sessionUpdate","data":{"sessionId":"sess_47","update":{"sessionUpdate":"config_option_update","configOptions":[{"id":"mode","currentValue":"vibe"},{"id":"model","currentValue":"auto"}]}}}
{"type":"sessionUpdate","data":{"sessionId":"sess_47","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"se"}}}}
{"type":"runFinished","data":{"sessionId":"sess_47","status":"success","finalText":"seed"}}"#;
        let parsed = parse_kiro_stream(jsonl);
        assert_eq!(parsed.session_id.as_deref(), Some("sess_47"));
        assert_eq!(parsed.model.as_deref(), Some("auto"));
        assert_eq!(parsed.status.as_deref(), Some("success"));
        assert_eq!(parsed.text, "seed");

        let no_final = parse_kiro_stream(
            r#"{"type":"sessionUpdate","data":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"partial"}}}}"#,
        );
        assert_eq!(no_final.text, "partial");
        assert_eq!(no_final.status, None);
    }
}
