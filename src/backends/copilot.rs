use std::time::Duration;

use anyhow::{Result, anyhow};
use serde_json::Value;

use crate::backends::{
    BackendKind, PermissionMode, RunRequest, RunResult, excerpt_stderr, format_prompt_with_files,
    format_timeout_message, prompt_argument,
};
use crate::process::{SpawnSpec, run_process};
use crate::resolver::resolve_cli;

const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ParsedCopilotOutput {
    pub text: String,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
}

pub async fn run(req: RunRequest) -> Result<RunResult> {
    let resolved = resolve_cli(BackendKind::Copilot.binary_candidates())
        .ok_or_else(|| anyhow!("CLI for backend 'copilot' not found on PATH"))?;

    let args = build_copilot_args(&req);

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

    let parsed = parse_copilot_jsonl(&output.stdout);
    let stderr_excerpt = excerpt_stderr(&output.stderr);
    let model = req.model.or(parsed.model);

    if output.timed_out {
        let result =
            format_timeout_message(req.timeout_sec, req.idle_timeout_sec, &output, &parsed.text);
        return Ok(RunResult {
            status: "timeout".to_string(),
            backend: BackendKind::Copilot,
            agent: req.agent_name,
            model,
            result,
            session_id: parsed.session_id.or(req.session_id),
            exit_code: output.exit_code,
            execution_time_ms: output.elapsed_ms,
            stderr_excerpt,
            fallback_from: None,
            attempted_backends: Vec::new(),
            attempt_failures: Vec::new(),
            worktree: None,
        });
    }

    let exit_code = output.exit_code.or(parsed.exit_code);
    let succeeded = exit_code == Some(0) && parsed.error.is_none();
    let result_text = if let Some(err) = parsed.error {
        err
    } else if !parsed.text.is_empty() {
        parsed.text
    } else if let Some(ref err_tail) = stderr_excerpt {
        err_tail.clone()
    } else {
        format!("Process exited with code {:?}", exit_code.unwrap_or(-1))
    };

    Ok(RunResult {
        status: if succeeded { "success" } else { "error" }.to_string(),
        backend: BackendKind::Copilot,
        agent: req.agent_name,
        model,
        result: result_text,
        session_id: parsed.session_id.or(req.session_id),
        exit_code,
        execution_time_ms: output.elapsed_ms,
        stderr_excerpt,
        fallback_from: None,
        attempted_backends: Vec::new(),
        attempt_failures: Vec::new(),
        worktree: None,
    })
}

/// Build `copilot -p` arguments for a non-interactive JSONL run.
pub fn build_copilot_args(req: &RunRequest) -> Vec<String> {
    let formatted_prompt = prompt_argument(format_prompt_with_files(
        req.system_prompt.as_deref(),
        &req.prompt,
        &req.files,
    ));

    let mut args = vec![
        "-p".to_string(),
        formatted_prompt,
        "--output-format".to_string(),
        "json".to_string(),
        "--no-color".to_string(),
        "--no-ask-user".to_string(),
        "--no-auto-update".to_string(),
    ];
    if let Some(model) = &req.model {
        args.push("--model".to_string());
        args.push(model.clone());
    }
    if let Some(variant) = &req.variant {
        args.push("--reasoning-effort".to_string());
        args.push(variant.clone());
    }
    if let Some(agent) = &req.cli_agent {
        args.push("--agent".to_string());
        args.push(agent.clone());
    }
    // Non-interactive mode denies any request no rule approves; read-only shell commands
    // and file views are always allowed.
    match req.permission {
        PermissionMode::ReadOnly => {
            args.push("--deny-tool".to_string());
            args.push("write".to_string());
        }
        PermissionMode::SafeEdit => {
            args.push("--allow-tool".to_string());
            args.push("write".to_string());
        }
        PermissionMode::Yolo => {
            args.push("--allow-all".to_string());
        }
    }
    if let Some(session_id) = &req.session_id {
        args.push("--resume".to_string());
        args.push(session_id.clone());
    }
    args
}

/// Parse JSONL events emitted by `copilot -p ... --output-format json`.
pub fn parse_copilot_jsonl(stdout: &str) -> ParsedCopilotOutput {
    let mut parsed = ParsedCopilotOutput::default();
    let mut messages = Vec::new();

    for line in stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let data = val.get("data");

        match val.get("type").and_then(Value::as_str) {
            Some("session.start") => {
                if let Some(sid) = data
                    .and_then(|d| d.get("sessionId"))
                    .and_then(Value::as_str)
                {
                    parsed.session_id = Some(sid.to_string());
                }
            }
            Some("assistant.message") => {
                if let Some(d) = data {
                    if let Some(t) = d.get("content").and_then(Value::as_str)
                        && !t.trim().is_empty()
                    {
                        messages.push(t.to_string());
                    }
                    if let Some(m) = d.get("model").and_then(Value::as_str) {
                        parsed.model = Some(m.to_string());
                    }
                }
            }
            Some("session.error") | Some("error") => {
                let msg = data
                    .and_then(|d| d.get("message"))
                    .or_else(|| val.get("message"))
                    .and_then(Value::as_str);
                if let Some(msg) = msg {
                    parsed.error = Some(msg.to_string());
                }
            }
            Some("result") => {
                if let Some(sid) = val.get("sessionId").and_then(Value::as_str) {
                    parsed.session_id = Some(sid.to_string());
                }
                parsed.exit_code = val
                    .get("exitCode")
                    .and_then(Value::as_i64)
                    .map(|c| c as i32);
            }
            _ => {}
        }
    }

    parsed.text = messages.join("\n");
    parsed
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn sample_req(permission: PermissionMode) -> RunRequest {
        RunRequest {
            backend: BackendKind::Copilot,
            agent_name: None,
            system_prompt: None,
            prompt: "Check Cargo.toml".to_string(),
            cwd: PathBuf::from("E:/freemux"),
            model: Some("auto".to_string()),
            cli_agent: None,
            variant: None,
            permission,
            files: Vec::new(),
            session_id: Some("sess-1".to_string()),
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
    fn builds_copilot_args_for_all_permission_modes() {
        let ro = build_copilot_args(&sample_req(PermissionMode::ReadOnly));
        assert_eq!(
            &ro[..2],
            &["-p".to_string(), "Check Cargo.toml".to_string()]
        );
        assert!(ro.windows(2).any(|w| w == ["--deny-tool", "write"]));
        assert!(ro.windows(2).any(|w| w == ["--resume", "sess-1"]));
        assert!(ro.windows(2).any(|w| w == ["--model", "auto"]));

        let edit = build_copilot_args(&sample_req(PermissionMode::SafeEdit));
        assert!(edit.windows(2).any(|w| w == ["--allow-tool", "write"]));
        assert!(!edit.contains(&"--allow-all".to_string()));

        let yolo = build_copilot_args(&sample_req(PermissionMode::Yolo));
        assert!(yolo.contains(&"--allow-all".to_string()));
    }

    #[test]
    fn parses_copilot_session_message_and_result() {
        let jsonl = r#"{"type":"session.start","data":{"sessionId":"62aae240"}}
{"type":"assistant.message_delta","data":{"deltaContent":"po"}}
{"type":"assistant.message","data":{"model":"mai-code-2-flash","content":"pong","toolRequests":[]}}
{"type":"assistant.message","data":{"model":"mai-code-2-flash","content":"","toolRequests":[{"name":"view"}]}}
{"type":"result","sessionId":"62aae240","exitCode":0}"#;
        let parsed = parse_copilot_jsonl(jsonl);
        assert_eq!(parsed.session_id.as_deref(), Some("62aae240"));
        assert_eq!(parsed.text, "pong");
        assert_eq!(parsed.model.as_deref(), Some("mai-code-2-flash"));
        assert_eq!(parsed.exit_code, Some(0));
        assert!(parsed.error.is_none());
    }
}
