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

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ParsedAgyOutput {
    pub text: String,
    pub session_id: Option<String>,
    pub status: Option<String>,
}

/// Locate the Antigravity CLI (`agy`): `PATH`, then `AGY_CLI_PATH`, then the default per-user
/// install (`%LOCALAPPDATA%\agy\bin\agy.exe` on Windows, `~/.local/bin/agy` elsewhere); the
/// installer does not add it to `PATH`.
pub fn resolve_agy_cli() -> Option<ResolvedCommand> {
    resolve_cli_or_install_dir(
        BackendKind::Agy,
        "AGY_CLI_PATH",
        &[&["agy", "bin", "agy.exe"], &[".local", "bin", "agy"]],
    )
}

pub async fn run(req: RunRequest) -> Result<RunResult> {
    let resolved = resolve_agy_cli()
        .ok_or_else(|| anyhow!("CLI for backend 'agy' (Antigravity CLI) not found on PATH"))?;

    let args = build_agy_args(&req);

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

    let parsed = parse_agy_output(&output.stdout);
    let stderr_excerpt = excerpt_stderr(&output.stderr);
    let model = req.model;
    let session_id = parsed.session_id.or(req.session_id);

    if output.timed_out {
        let result =
            format_timeout_message(req.timeout_sec, req.idle_timeout_sec, &output, &parsed.text);
        return Ok(RunResult {
            status: "timeout".to_string(),
            backend: BackendKind::Agy,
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

    let succeeded = output.exit_code == Some(0)
        && parsed
            .status
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("SUCCESS"));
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
        backend: BackendKind::Agy,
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

/// Build `agy -p` arguments for a non-interactive run with a single JSON result object.
pub fn build_agy_args(req: &RunRequest) -> Vec<String> {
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
        // No `--disable-slash-commands`: agy then ignores `--mode plan` (verified on agy 1.5.27),
        // which would turn read-only runs into editing runs.
    ];
    match req.permission {
        PermissionMode::ReadOnly => {
            args.push("--mode".to_string());
            args.push("plan".to_string());
        }
        PermissionMode::SafeEdit => {
            args.push("--mode".to_string());
            args.push("accept-edits".to_string());
        }
        PermissionMode::Yolo => args.push("--dangerously-skip-permissions".to_string()),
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
        args.push("--conversation".to_string());
        args.push(session_id.clone());
    }
    args
}

/// Parse the JSON object `agy -p --output-format json` prints (last matching line wins).
pub fn parse_agy_output(stdout: &str) -> ParsedAgyOutput {
    let found = stdout
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with('{'))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .rfind(|v| v.get("response").is_some() || v.get("status").is_some())
        // Pretty-printed output spans several lines; try the whole stdout as one object.
        .or_else(|| {
            serde_json::from_str::<Value>(stdout.trim())
                .ok()
                .filter(|v| v.get("response").is_some() || v.get("status").is_some())
        });
    let Some(val) = found else {
        return ParsedAgyOutput::default();
    };
    ParsedAgyOutput {
        text: val
            .get("response")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string(),
        session_id: val
            .get("conversation_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        status: val
            .get("status")
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn sample_req(permission: PermissionMode) -> RunRequest {
        RunRequest {
            backend: BackendKind::Agy,
            agent_name: None,
            system_prompt: None,
            prompt: "Check Cargo.toml".to_string(),
            cwd: PathBuf::from("E:/freemux"),
            model: None,
            cli_agent: None,
            variant: None,
            permission,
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
        }
    }

    #[test]
    fn builds_agy_args_for_all_permission_modes() {
        let ro = build_agy_args(&sample_req(PermissionMode::ReadOnly));
        assert_eq!(ro[0], "-p");
        assert_eq!(ro[1], "Check Cargo.toml");
        assert!(ro.windows(2).any(|w| w == ["--output-format", "json"]));
        assert!(!ro.contains(&"--disable-slash-commands".to_string()));
        assert!(ro.windows(2).any(|w| w == ["--mode", "plan"]));
        assert!(!ro.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(!ro.contains(&"--model".to_string()));
        assert!(!ro.contains(&"--effort".to_string()));
        assert!(!ro.contains(&"--agent".to_string()));
        assert!(!ro.contains(&"--conversation".to_string()));

        let edit = build_agy_args(&sample_req(PermissionMode::SafeEdit));
        assert!(edit.windows(2).any(|w| w == ["--mode", "accept-edits"]));

        let yolo = build_agy_args(&sample_req(PermissionMode::Yolo));
        assert!(yolo.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(!yolo.contains(&"--mode".to_string()));
    }

    #[test]
    fn builds_agy_args_with_optional_flags() {
        let mut req = sample_req(PermissionMode::ReadOnly);
        req.model = Some("gemini-4-neon-high".to_string());
        req.variant = Some("high".to_string());
        req.cli_agent = Some("reviewer".to_string());
        req.session_id = Some("conv-1".to_string());
        let args = build_agy_args(&req);
        assert!(
            args.windows(2)
                .any(|w| w == ["--model", "gemini-4-neon-high"])
        );
        assert!(args.windows(2).any(|w| w == ["--effort", "high"]));
        assert!(args.windows(2).any(|w| w == ["--agent", "reviewer"]));
        assert!(args.windows(2).any(|w| w == ["--conversation", "conv-1"]));
        assert_eq!(args[0], "-p");
    }

    #[test]
    fn parses_success_object() {
        let out = r#"{"conversation_id":"5f7a3063-3699-4c65-82ba-8ea9e3bc9539","status":"SUCCESS","response":"OK\n","duration_seconds":4.29,"num_turns":1}"#;
        let p = parse_agy_output(out);
        assert_eq!(p.text, "OK");
        assert_eq!(
            p.session_id.as_deref(),
            Some("5f7a3063-3699-4c65-82ba-8ea9e3bc9539")
        );
        assert_eq!(p.status.as_deref(), Some("SUCCESS"));
    }

    #[test]
    fn parses_error_status_and_empty_conversation_id() {
        let p = parse_agy_output(r#"{"conversation_id":"","status":"ERROR","response":"boom"}"#);
        assert_eq!(p.status.as_deref(), Some("ERROR"));
        assert_eq!(p.text, "boom");
        assert_eq!(p.session_id, None);
    }

    #[test]
    fn tolerates_noise_before_json() {
        let out = "warning: something\nnot json {\n{\"conversation_id\":\"c1\",\"status\":\"SUCCESS\",\"response\":\"hi\"}\n";
        let p = parse_agy_output(out);
        assert_eq!(p.text, "hi");
        assert_eq!(p.session_id.as_deref(), Some("c1"));
    }

    #[test]
    fn empty_output_yields_default() {
        assert_eq!(parse_agy_output(""), ParsedAgyOutput::default());
        assert_eq!(parse_agy_output("garbage\n"), ParsedAgyOutput::default());
    }
}
