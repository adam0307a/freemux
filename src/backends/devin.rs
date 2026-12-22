use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, anyhow};
use serde_json::Value;
use uuid::Uuid;

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

use crate::backends::{
    BackendKind, PermissionMode, RunRequest, RunResult, excerpt_stderr, format_prompt_with_files,
    format_timeout_message, resolve_cli_or_install_dir,
};
use crate::process::{SpawnSpec, run_process};
use crate::resolver::ResolvedCommand;

const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;

/// Session metadata read from the `--export` conversation file (ATIF JSON).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DevinExportMeta {
    pub session_id: Option<String>,
    pub model: Option<String>,
}

/// Locate the Devin CLI: `PATH`, then `DEVIN_CLI_PATH`, then the default per-user install
/// (`%LOCALAPPDATA%\devin\cli\bin\devin.exe` on Windows, `~/.local/bin/devin` elsewhere),
/// which the installer does not always add to `PATH`.
pub fn resolve_devin_cli() -> Option<ResolvedCommand> {
    resolve_cli_or_install_dir(
        BackendKind::Devin,
        "DEVIN_CLI_PATH",
        &[
            &["devin", "cli", "bin", "devin.exe"],
            &[".local", "bin", "devin"],
        ],
    )
}

pub async fn run(req: RunRequest) -> Result<RunResult> {
    let resolved =
        resolve_devin_cli().ok_or_else(|| anyhow!("CLI for backend 'devin' not found on PATH"))?;

    // `devin -p` prints only the answer; session id and model come from the export file.
    let export_path = crate::config::private_temp_dir("devin")?
        .join(format!("freemux-devin-{}.json", Uuid::new_v4().simple()));
    let _export_guard = TempFileGuard(export_path.clone());
    let (args, stdin_prompt) = build_devin_invocation(&req, &export_path.to_string_lossy());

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

    let meta = std::fs::read_to_string(&export_path)
        .map(|raw| parse_devin_export(&raw))
        .unwrap_or_default();

    let text = output.stdout.trim().to_string();
    let stderr_excerpt = excerpt_stderr(&output.stderr);
    let model = req.model.or(meta.model);
    let session_id = meta.session_id.or(req.session_id);

    if output.timed_out {
        let result = format_timeout_message(req.timeout_sec, req.idle_timeout_sec, &output, &text);
        return Ok(RunResult {
            status: "timeout".to_string(),
            backend: BackendKind::Devin,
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

    let succeeded = output.exit_code == Some(0) && !text.is_empty();
    let result_text = if !text.is_empty() {
        text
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
        backend: BackendKind::Devin,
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

/// Build `devin -p` arguments and the prompt sent over `stdin`.
pub fn build_devin_invocation(req: &RunRequest, export_path: &str) -> (Vec<String>, String) {
    let formatted_prompt =
        format_prompt_with_files(req.system_prompt.as_deref(), &req.prompt, &req.files);

    let mut args = vec![
        "--permission-mode".to_string(),
        match req.permission {
            // Non-interactive mode rejects any tool call that would need confirmation.
            PermissionMode::ReadOnly => "normal",
            PermissionMode::SafeEdit => "accept-edits",
            PermissionMode::Yolo => "dangerous",
        }
        .to_string(),
        // Print mode cannot show the trust prompt and would fail in fresh worktrees.
        "--respect-workspace-trust".to_string(),
        "false".to_string(),
        // Keep the agent inside this process so timeouts and cancellation kill it cleanly.
        "--process-model".to_string(),
        "in-process".to_string(),
        "--export".to_string(),
        export_path.to_string(),
    ];
    if let Some(model) = &req.model {
        args.push("--model".to_string());
        args.push(model.clone());
    }
    if let Some(session_id) = &req.session_id {
        args.push("--resume".to_string());
        args.push(session_id.clone());
    }
    // Without an inline prompt after `-p`, Devin reads the prompt from piped stdin.
    args.push("-p".to_string());
    (args, formatted_prompt)
}

/// Read `session_id` and `agent.model_name` from a `devin --export` conversation file.
pub fn parse_devin_export(raw: &str) -> DevinExportMeta {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return DevinExportMeta::default();
    };
    DevinExportMeta {
        session_id: val
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        model: val
            .get("agent")
            .and_then(|a| a.get("model_name"))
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
            backend: BackendKind::Devin,
            agent_name: None,
            system_prompt: None,
            prompt: "Check Cargo.toml".to_string(),
            cwd: PathBuf::from("E:/freemux"),
            model: None,
            cli_agent: None,
            variant: None,
            permission,
            files: Vec::new(),
            session_id: Some("quill-honesty".to_string()),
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
    fn builds_devin_args_for_all_permission_modes() {
        let (ro, stdin) =
            build_devin_invocation(&sample_req(PermissionMode::ReadOnly), "C:/tmp/x.json");
        assert_eq!(ro.last().map(String::as_str), Some("-p"));
        assert!(!ro.iter().any(|a| a.contains("Check Cargo.toml")));
        assert_eq!(stdin, "Check Cargo.toml");
        assert!(ro.windows(2).any(|w| w == ["--permission-mode", "normal"]));
        assert!(ro.windows(2).any(|w| w == ["--export", "C:/tmp/x.json"]));
        assert!(ro.windows(2).any(|w| w == ["--resume", "quill-honesty"]));

        let (edit, _) = build_devin_invocation(&sample_req(PermissionMode::SafeEdit), "x");
        assert!(
            edit.windows(2)
                .any(|w| w == ["--permission-mode", "accept-edits"])
        );

        let (yolo, _) = build_devin_invocation(&sample_req(PermissionMode::Yolo), "x");
        assert!(
            yolo.windows(2)
                .any(|w| w == ["--permission-mode", "dangerous"])
        );
    }

    #[test]
    fn parses_devin_export_session_and_model() {
        let raw = r#"{"schema_version":"ATIF-v1.7","session_id":"quill-honesty","agent":{"name":"devin","model_name":"SWE-2 Flash Medium"}}"#;
        let meta = parse_devin_export(raw);
        assert_eq!(meta.session_id.as_deref(), Some("quill-honesty"));
        assert_eq!(meta.model.as_deref(), Some("SWE-2 Flash Medium"));
        assert_eq!(parse_devin_export("not json"), DevinExportMeta::default());
    }
}
