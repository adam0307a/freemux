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
const VALID_THINKING_LEVELS: &[&str] = &["none", "low", "medium", "high", "xhigh"];

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ParsedClineOutput {
    pub text: String,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub error: Option<String>,
}

/// Build the CLI arguments for a headless `cline --json` invocation.
pub fn build_cline_args(req: &RunRequest) -> Vec<String> {
    let formatted_prompt = prompt_argument(format_prompt_with_files(
        req.system_prompt.as_deref(),
        &req.prompt,
        &req.files,
    ));

    let mut args = vec![
        "--json".to_string(),
        "-c".to_string(),
        req.cwd.to_string_lossy().into_owned(),
    ];

    if let Some(model) = &req.model
        && !model.trim().is_empty()
    {
        args.push("-m".to_string());
        args.push(model.clone());
    }

    if let Some(variant) = &req.variant {
        let level = variant.trim().to_ascii_lowercase();
        if VALID_THINKING_LEVELS.contains(&level.as_str()) {
            args.push("--thinking".to_string());
            args.push(level);
        }
    }

    if let Some(session_id) = &req.session_id
        && !session_id.trim().is_empty()
    {
        args.push("--id".to_string());
        args.push(session_id.clone());
    }

    match req.permission {
        PermissionMode::ReadOnly => {
            args.push("--plan".to_string());
        }
        PermissionMode::SafeEdit => {
            // Unsupervised single-turn mode with Cline's limited toolset (spawn/team disabled).
            args.push("--yolo".to_string());
        }
        PermissionMode::Yolo => {
            // Full Act toolset with all tool approvals enabled.
            args.push("--act".to_string());
            args.push("--auto-approve".to_string());
            args.push("true".to_string());
        }
    }

    if req.timeout_sec > 0 {
        args.push("-t".to_string());
        args.push(req.timeout_sec.to_string());
    }

    args.push(formatted_prompt);
    args
}

pub async fn run(req: RunRequest) -> Result<RunResult> {
    let resolved = resolve_cli(BackendKind::Cline.binary_candidates())
        .ok_or_else(|| anyhow!("CLI for backend 'cline' not found on PATH"))?;

    let args = build_cline_args(&req);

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

    let parsed = parse_cline_ndjson(&output.stdout);
    let stderr_excerpt = excerpt_stderr(&output.stderr);
    let model_used = req.model.or(parsed.model);

    if output.timed_out {
        let result =
            format_timeout_message(req.timeout_sec, req.idle_timeout_sec, &output, &parsed.text);
        return Ok(RunResult {
            status: "timeout".to_string(),
            backend: BackendKind::Cline,
            agent: req.agent_name,
            model: model_used,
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

    Ok(RunResult {
        status: if succeeded { "success" } else { "error" }.to_string(),
        backend: BackendKind::Cline,
        agent: req.agent_name,
        model: model_used,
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

/// Parse NDJSON events emitted by `cline --json`.
pub fn parse_cline_ndjson(stdout: &str) -> ParsedClineOutput {
    let mut parsed = ParsedClineOutput::default();
    let mut text_blocks = Vec::new();
    let mut done_text: Option<String> = None;
    let mut final_text: Option<String> = None;

    for line in stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        if parsed.session_id.is_none() {
            parsed.session_id = extract_session_id(&val);
        }

        match val.get("type").and_then(Value::as_str) {
            Some("run_result") => {
                if parsed.model.is_none() {
                    parsed.model = val
                        .get("model")
                        .and_then(|m| m.get("id").or_else(|| m.get("name")))
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_string);
                }
                if let Some(t) = val.get("text").and_then(Value::as_str)
                    && !t.trim().is_empty()
                {
                    final_text = Some(t.to_string());
                }
                if let Some(reason) = val.get("finishReason").and_then(Value::as_str)
                    && is_failure_reason(reason)
                {
                    parsed.error = Some(
                        extract_error_message(&val)
                            .unwrap_or_else(|| format!("Cline finished with reason: {reason}")),
                    );
                }
            }
            Some("agent_event") => {
                if let Some(ev) = val.get("event") {
                    match ev.get("type").and_then(Value::as_str) {
                        Some("content_end")
                            if ev.get("contentType").and_then(Value::as_str) == Some("text") =>
                        {
                            if let Some(t) = ev.get("text").and_then(Value::as_str)
                                && !t.trim().is_empty()
                            {
                                text_blocks.push(t.to_string());
                            }
                        }
                        Some("done") => {
                            if let Some(t) = ev.get("text").and_then(Value::as_str)
                                && !t.trim().is_empty()
                            {
                                done_text = Some(t.to_string());
                            }
                            if let Some(reason) = ev.get("reason").and_then(Value::as_str)
                                && is_failure_reason(reason)
                            {
                                parsed.error =
                                    Some(extract_error_message(ev).unwrap_or_else(|| {
                                        format!("Cline agent ended with reason: {reason}")
                                    }));
                            }
                        }
                        Some("error") => {
                            parsed.error = Some(
                                extract_error_message(ev)
                                    .unwrap_or_else(|| "Cline agent error".to_string()),
                            );
                        }
                        _ => {}
                    }
                }
            }
            Some("error") => {
                parsed.error = Some(
                    extract_error_message(&val).unwrap_or_else(|| "Cline CLI error".to_string()),
                );
            }
            _ => {}
        }
    }

    parsed.text = final_text
        .or(done_text)
        .unwrap_or_else(|| text_blocks.join("\n"));
    parsed
}

fn extract_session_id(val: &Value) -> Option<String> {
    let direct = val
        .get("taskId")
        .or_else(|| val.get("conversationId"))
        .or_else(|| val.get("sessionId"))
        .or_else(|| val.get("session_id"))
        .and_then(Value::as_str);
    if let Some(id) = direct
        && !id.trim().is_empty()
    {
        return Some(id.to_string());
    }
    val.get("event")
        .and_then(|ev| {
            ev.get("conversationId")
                .or_else(|| ev.get("taskId"))
                .or_else(|| ev.get("sessionId"))
        })
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
}

fn is_failure_reason(reason: &str) -> bool {
    matches!(
        reason.trim().to_ascii_lowercase().as_str(),
        "error" | "failed" | "aborted" | "max_mistakes"
    )
}

fn extract_error_message(val: &Value) -> Option<String> {
    if let Some(err) = val.get("error") {
        if let Some(s) = err.as_str()
            && !s.trim().is_empty()
        {
            return Some(s.to_string());
        }
        if let Some(s) = err.get("message").and_then(Value::as_str)
            && !s.trim().is_empty()
        {
            return Some(s.to_string());
        }
    }
    val.get("message")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn sample_req(permission: PermissionMode) -> RunRequest {
        RunRequest {
            backend: BackendKind::Cline,
            agent_name: Some("reviewer".to_string()),
            system_prompt: Some("Be concise.".to_string()),
            prompt: "Check Cargo.toml".to_string(),
            cwd: PathBuf::from("E:/freemux"),
            model: Some("cline-free/nemotron-3.5-super-vl".to_string()),
            cli_agent: None,
            variant: Some("high".to_string()),
            permission,
            files: vec!["Cargo.toml".to_string()],
            session_id: Some("conv_123".to_string()),
            timeout_sec: 120,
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
    fn builds_cline_args_for_all_permission_modes() {
        let ro = build_cline_args(&sample_req(PermissionMode::ReadOnly));
        assert!(ro.contains(&"--json".to_string()));
        assert!(ro.contains(&"--plan".to_string()));
        assert!(!ro.contains(&"--yolo".to_string()));
        assert!(
            ro.windows(2)
                .any(|w| w == ["-m", "cline-free/nemotron-3.5-super-vl"])
        );
        assert!(ro.windows(2).any(|w| w == ["--thinking", "high"]));
        assert!(ro.windows(2).any(|w| w == ["--id", "conv_123"]));
        assert!(ro.windows(2).any(|w| w == ["-t", "120"]));
        assert!(ro.last().unwrap().contains("[Attached Files / Images]"));

        let safe = build_cline_args(&sample_req(PermissionMode::SafeEdit));
        assert!(safe.contains(&"--yolo".to_string()));
        assert!(!safe.contains(&"--plan".to_string()));

        let yolo = build_cline_args(&sample_req(PermissionMode::Yolo));
        assert!(yolo.contains(&"--act".to_string()));
        assert!(yolo.windows(2).any(|w| w == ["--auto-approve", "true"]));
    }

    #[test]
    fn parses_cline_ndjson_run_result_and_session() {
        let ndjson = r#"{"ts":"2026-12-08T01:23:40Z","type":"hook_event","hookEventName":"agent_start","taskId":"conv_abc123"}
{"ts":"2026-12-08T01:23:42Z","type":"agent_event","event":{"type":"content_end","contentType":"text","text":"0.1.0","conversationId":"conv_abc123"}}
{"ts":"2026-12-08T01:23:44Z","type":"agent_event","event":{"type":"done","reason":"completed","text":"0.1.0","conversationId":"conv_abc123"}}
{"ts":"2026-12-08T01:23:44Z","type":"run_result","finishReason":"completed","text":"0.1.0","model":{"id":"cline-free/nemotron-3.5-super-vl","provider":"cline"}}"#;

        let parsed = parse_cline_ndjson(ndjson);
        assert_eq!(parsed.session_id.as_deref(), Some("conv_abc123"));
        assert_eq!(
            parsed.model.as_deref(),
            Some("cline-free/nemotron-3.5-super-vl")
        );
        assert_eq!(parsed.text, "0.1.0");
        assert!(parsed.error.is_none());
    }

    #[test]
    fn parses_cline_error_event() {
        let ndjson = r#"{"type":"agent_event","event":{"type":"error","message":"Provider auth missing","conversationId":"conv_err"}}"#;
        let parsed = parse_cline_ndjson(ndjson);
        assert_eq!(parsed.session_id.as_deref(), Some("conv_err"));
        assert_eq!(parsed.error.as_deref(), Some("Provider auth missing"));
    }
}
