use std::time::Duration;

use anyhow::{Result, anyhow};
use serde_json::Value;

use crate::backends::{
    BackendKind, PermissionMode, RunRequest, RunResult, excerpt_stderr, format_prompt_with_files,
    format_timeout_message,
};
use crate::process::{SpawnSpec, run_process};
use crate::resolver::resolve_cli;

const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ParsedClaudeOutput {
    pub text: String,
    pub session_id: Option<String>,
    pub is_error: bool,
}

/// Build CLI args for `claude -p --output-format stream-json` plus the prompt sent on `stdin`.
pub fn build_claude_invocation(req: &RunRequest) -> (Vec<String>, String) {
    let formatted_prompt =
        format_prompt_with_files(req.system_prompt.as_deref(), &req.prompt, &req.files);

    let mut args = Vec::new();
    if let Some(model) = &req.model {
        args.push("--model".to_string());
        args.push(model.clone());
    }
    match req.permission {
        PermissionMode::ReadOnly => {
            args.push("--permission-mode".to_string());
            args.push("plan".to_string());
        }
        PermissionMode::SafeEdit => {
            args.push("--permission-mode".to_string());
            args.push("acceptEdits".to_string());
        }
        PermissionMode::Yolo => {
            args.push("--dangerously-skip-permissions".to_string());
        }
    }
    if let Some(session_id) = &req.session_id {
        args.push("--resume".to_string());
        args.push(session_id.clone());
    }
    args.push("--output-format".to_string());
    args.push("stream-json".to_string());
    args.push("--verbose".to_string());
    args.push("-p".to_string());
    (args, formatted_prompt)
}

pub async fn run(req: RunRequest) -> Result<RunResult> {
    let resolved = resolve_cli(BackendKind::Claude.binary_candidates())
        .ok_or_else(|| anyhow!("CLI for backend 'claude' not found on PATH"))?;

    let (args, stdin_prompt) = build_claude_invocation(&req);

    let output = run_process(SpawnSpec {
        command: resolved,
        args,
        cwd: req.cwd,
        env: Vec::new(),
        timeout: Duration::from_secs(req.timeout_sec),
        idle_timeout: Duration::from_secs(req.idle_timeout_sec),
        max_output_bytes: MAX_OUTPUT_BYTES,
        stdin: Some(stdin_prompt),
        events: req.events.clone(),
        cancel: req.cancel.clone(),
    })
    .await?;

    let parsed = parse_claude_stream_json(&output.stdout);
    let stderr_excerpt = excerpt_stderr(&output.stderr);

    if output.timed_out {
        let result =
            format_timeout_message(req.timeout_sec, req.idle_timeout_sec, &output, &parsed.text);
        return Ok(RunResult {
            status: "timeout".to_string(),
            backend: BackendKind::Claude,
            agent: req.agent_name,
            model: req.model,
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

    let succeeded = output.exit_code == Some(0) && !parsed.is_error;
    let result_text = if !parsed.text.is_empty() {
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

    Ok(RunResult {
        status: if succeeded { "success" } else { "error" }.to_string(),
        backend: BackendKind::Claude,
        agent: req.agent_name,
        model: req.model,
        result: result_text,
        session_id: parsed.session_id.or(req.session_id),
        exit_code: output.exit_code,
        execution_time_ms: output.elapsed_ms,
        stderr_excerpt,
        fallback_from: None,
        attempted_backends: Vec::new(),
        attempt_failures: Vec::new(),
        worktree: None,
    })
}

/// Parse stream-json output produced by `claude -p --output-format stream-json --verbose`.
pub fn parse_claude_stream_json(stdout: &str) -> ParsedClaudeOutput {
    let mut parsed = ParsedClaudeOutput::default();
    let mut assistant_parts = Vec::new();
    let mut final_result: Option<String> = None;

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
                .get("session_id")
                .and_then(Value::as_str)
                .map(str::to_string);
        }

        match val.get("type").and_then(Value::as_str) {
            Some("assistant") => {
                if let Some(arr) = val
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(Value::as_array)
                {
                    for item in arr {
                        if item.get("type").and_then(Value::as_str) == Some("text")
                            && let Some(t) = item.get("text").and_then(Value::as_str)
                        {
                            assistant_parts.push(t.to_string());
                        }
                    }
                }
            }
            Some("result") => {
                if val.get("is_error").and_then(Value::as_bool) == Some(true) {
                    parsed.is_error = true;
                }
                if let Some(res) = val.get("result").and_then(Value::as_str) {
                    final_result = Some(res.to_string());
                }
            }
            _ => {}
        }
    }

    parsed.text = final_result.unwrap_or_else(|| assistant_parts.join("\n"));
    parsed
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn sample_req(permission: PermissionMode) -> RunRequest {
        RunRequest {
            backend: BackendKind::Claude,
            agent_name: None,
            system_prompt: Some("Stay focused.".to_string()),
            prompt: "Inspect main".to_string(),
            cwd: PathBuf::from("E:/freemux"),
            model: Some("sonnet".to_string()),
            cli_agent: None,
            variant: None,
            permission,
            files: vec!["src/main.rs".to_string()],
            session_id: Some("cld-1".to_string()),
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
    fn builds_claude_invocation_using_stdin() {
        let (ro, stdin) = build_claude_invocation(&sample_req(PermissionMode::ReadOnly));
        assert_eq!(ro.last().map(String::as_str), Some("-p"));
        assert!(ro.windows(2).any(|w| w == ["--permission-mode", "plan"]));
        assert!(ro.windows(2).any(|w| w == ["--resume", "cld-1"]));
        assert!(!ro.iter().any(|a| a.contains("Inspect main")));
        assert!(stdin.contains("Inspect main"));
        assert!(stdin.contains("src/main.rs"));

        let (safe, _) = build_claude_invocation(&sample_req(PermissionMode::SafeEdit));
        assert!(
            safe.windows(2)
                .any(|w| w == ["--permission-mode", "acceptEdits"])
        );

        let (yolo, _) = build_claude_invocation(&sample_req(PermissionMode::Yolo));
        assert!(yolo.contains(&"--dangerously-skip-permissions".to_string()));
    }

    #[test]
    fn parses_claude_result_and_session() {
        let stream = r#"{"type":"system","subtype":"init","session_id":"cld-1"}
{"type":"assistant","message":{"content":[{"type":"text","text":"draft"}]}}
{"type":"result","subtype":"success","is_error":false,"result":"final answer","session_id":"cld-1"}"#;
        let parsed = parse_claude_stream_json(stream);
        assert_eq!(parsed.session_id.as_deref(), Some("cld-1"));
        assert_eq!(parsed.text, "final answer");
        assert!(!parsed.is_error);
    }
}
