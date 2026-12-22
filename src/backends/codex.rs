use std::time::Duration;

use anyhow::{Result, anyhow};
use serde_json::Value;

use crate::backends::{
    BackendKind, PermissionMode, RunRequest, RunResult, excerpt_stderr, format_prompt_with_files,
    format_timeout_message, is_image_path,
};
use crate::process::{SpawnSpec, run_process};
use crate::resolver::resolve_cli;

const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ParsedCodexOutput {
    pub text: String,
    pub session_id: Option<String>,
    pub error: Option<String>,
}

/// Build CLI args for `codex exec --json -` plus the prompt sent on `stdin`.
pub fn build_codex_invocation(req: &RunRequest) -> (Vec<String>, String) {
    let (image_files, other_files): (Vec<String>, Vec<String>) =
        req.files.iter().cloned().partition(|f| is_image_path(f));
    let formatted_prompt =
        format_prompt_with_files(req.system_prompt.as_deref(), &req.prompt, &other_files);

    let mut args = vec!["exec".to_string()];
    if let Some(model) = &req.model {
        args.push("--model".to_string());
        args.push(model.clone());
    }
    for img in &image_files {
        args.push("-i".to_string());
        args.push(img.clone());
    }
    match req.permission {
        PermissionMode::ReadOnly => {
            args.push("--sandbox".to_string());
            args.push("read-only".to_string());
            args.push("-c".to_string());
            args.push("approval_policy=\"never\"".to_string());
        }
        PermissionMode::SafeEdit => {
            args.push("--sandbox".to_string());
            args.push("workspace-write".to_string());
            args.push("-c".to_string());
            args.push("approval_policy=\"never\"".to_string());
        }
        PermissionMode::Yolo => {
            args.push("--dangerously-bypass-approvals-and-sandbox".to_string());
        }
    }
    args.push("--json".to_string());
    args.push("--skip-git-repo-check".to_string());
    args.push("-".to_string());
    (args, formatted_prompt)
}

pub async fn run(req: RunRequest) -> Result<RunResult> {
    let resolved = resolve_cli(BackendKind::Codex.binary_candidates())
        .ok_or_else(|| anyhow!("CLI for backend 'codex' not found on PATH"))?;

    let (args, stdin_prompt) = build_codex_invocation(&req);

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

    let parsed = parse_codex_jsonl(&output.stdout);
    let stderr_excerpt = excerpt_stderr(&output.stderr);

    if output.timed_out {
        let result =
            format_timeout_message(req.timeout_sec, req.idle_timeout_sec, &output, &parsed.text);
        return Ok(RunResult {
            status: "timeout".to_string(),
            backend: BackendKind::Codex,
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
        backend: BackendKind::Codex,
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

/// Parse JSONL events emitted by `codex exec --json`.
pub fn parse_codex_jsonl(stdout: &str) -> ParsedCodexOutput {
    let mut parsed = ParsedCodexOutput::default();
    let mut messages = Vec::new();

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
                .get("thread_id")
                .and_then(Value::as_str)
                .map(str::to_string);
        }

        match val.get("type").and_then(Value::as_str) {
            Some("item.completed") => {
                if let Some(item) = val.get("item")
                    && item.get("type").and_then(Value::as_str) == Some("agent_message")
                    && let Some(t) = item.get("text").and_then(Value::as_str)
                {
                    messages.push(t.to_string());
                }
            }
            Some("error") => {
                if let Some(msg) = val.get("message").and_then(Value::as_str) {
                    parsed.error = Some(msg.to_string());
                }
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

    #[test]
    fn builds_codex_invocation_using_stdin_dash() {
        let req = RunRequest {
            backend: BackendKind::Codex,
            agent_name: None,
            system_prompt: None,
            prompt: "Audit lib.rs".to_string(),
            cwd: PathBuf::from("E:/freemux"),
            model: Some("gpt-5".to_string()),
            cli_agent: None,
            variant: None,
            permission: PermissionMode::SafeEdit,
            files: vec!["shot.png".to_string(), "src/lib.rs".to_string()],
            session_id: None,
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
        };
        let (args, stdin) = build_codex_invocation(&req);
        assert_eq!(args.last().map(String::as_str), Some("-"));
        assert!(args.windows(2).any(|w| w == ["-i", "shot.png"]));
        assert!(
            args.windows(2)
                .any(|w| w == ["--sandbox", "workspace-write"])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["-c", "approval_policy=\"never\""])
        );
        assert!(!args.contains(&"--full-auto".to_string()));
        assert!(!args.iter().any(|a| a.contains("Audit lib.rs")));
        assert!(stdin.contains("Audit lib.rs"));
        assert!(stdin.contains("src/lib.rs"));
        assert!(!stdin.contains("shot.png"));
    }

    #[test]
    fn builds_codex_read_only_invocation_with_never_approval() {
        let req = RunRequest {
            backend: BackendKind::Codex,
            agent_name: None,
            system_prompt: None,
            prompt: "Inspect code".to_string(),
            cwd: PathBuf::from("E:/freemux"),
            model: None,
            cli_agent: None,
            variant: None,
            permission: PermissionMode::ReadOnly,
            files: Vec::new(),
            session_id: None,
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
        };
        let (args, _) = build_codex_invocation(&req);
        assert!(args.windows(2).any(|w| w == ["--sandbox", "read-only"]));
        assert!(
            args.windows(2)
                .any(|w| w == ["-c", "approval_policy=\"never\""])
        );
    }

    #[test]
    fn parses_codex_thread_and_agent_message() {
        let jsonl = r#"{"type":"thread.started","thread_id":"thr_99"}
{"type":"item.completed","item":{"type":"agent_message","text":"All checks pass."}}"#;
        let parsed = parse_codex_jsonl(jsonl);
        assert_eq!(parsed.session_id.as_deref(), Some("thr_99"));
        assert_eq!(parsed.text, "All checks pass.");
    }
}
