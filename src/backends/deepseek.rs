use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, anyhow};
use serde_json::Value;
use uuid::Uuid;

use crate::backends::{
    BackendKind, PermissionMode, RunRequest, RunResult, excerpt_stderr, format_prompt_with_files,
    format_timeout_message, prompt_argument,
};
use crate::config::home_dir;
use crate::process::{SpawnSpec, run_process};
use crate::resolver::{ResolutionKind, ResolvedCommand, resolve_cli};

const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
const DESKTOP_CLI_REL_WIN: &str =
    r"resources\app.asar\dsh\node_modules\@deepseek-ai\dsh-desktop-host\lib\cli.js";
const DESKTOP_CLI_REL_UNIX: &str =
    "resources/app.asar/dsh/node_modules/@deepseek-ai/dsh-desktop-host/lib/cli.js";
const KNOWN_PROVIDERS: &[&str] = &[
    "openrouter",
    "deepseek-official",
    "deepseek-account",
    "deepseek",
    "openai",
    "anthropic",
    "google",
    "gemini",
];

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ParsedDeepseekOutput {
    pub text: String,
    pub session_id: Option<String>,
    pub error: Option<String>,
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Resolve `dsh` from `PATH`, env override (`DEEPSEEK_HARNESS_PATH` / `DSH_DESKTOP_EXE`),
/// or standard DeepSeek Harness Desktop installation paths.
pub fn resolve_deepseek_cli() -> Option<ResolvedCommand> {
    if let Some(cmd) = resolve_cli(BackendKind::Deepseek.binary_candidates()) {
        return Some(cmd);
    }

    for env_key in ["DEEPSEEK_HARNESS_PATH", "DSH_DESKTOP_EXE"] {
        if let Some(raw) = std::env::var_os(env_key) {
            let p = PathBuf::from(raw);
            if let Some(cmd) = resolve_from_desktop_path(&p) {
                return Some(cmd);
            }
        }
    }

    for dir in desktop_candidate_dirs() {
        if let Some(cmd) = resolve_from_desktop_dir(&dir) {
            return Some(cmd);
        }
    }

    None
}

fn resolve_from_desktop_path(path: &Path) -> Option<ResolvedCommand> {
    if path.is_file() {
        let dir = path.parent()?;
        return resolve_from_desktop_exe(path, dir);
    }
    if path.is_dir() {
        return resolve_from_desktop_dir(path);
    }
    None
}

fn resolve_from_desktop_dir(dir: &Path) -> Option<ResolvedCommand> {
    #[cfg(windows)]
    {
        for exe_name in ["DeepSeek Harness.exe", "DeepSeek_Harness.exe"] {
            let exe = dir.join(exe_name);
            if let Some(cmd) = resolve_from_desktop_exe(&exe, dir) {
                return Some(cmd);
            }
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        let exe = dir.join("Contents/MacOS/DeepSeek Harness");
        let asar = dir.join("Contents/Resources/app.asar");
        if exe.is_file() && asar.is_file() {
            let cli_js = dir
                .join("Contents/Resources/app.asar/dsh/node_modules/@deepseek-ai/dsh-desktop-host/lib/cli.js");
            return Some(ResolvedCommand {
                program: exe,
                prefix_args: vec![
                    "--expose-internals".to_string(),
                    cli_js.to_string_lossy().into_owned(),
                ],
                resolution_kind: ResolutionKind::DirectBinary,
            });
        }
        None
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for exe_name in ["deepseek-harness", "DeepSeek Harness"] {
            let exe = dir.join(exe_name);
            if let Some(cmd) = resolve_from_desktop_exe(&exe, dir) {
                return Some(cmd);
            }
        }
        None
    }
}

fn resolve_from_desktop_exe(exe: &Path, install_dir: &Path) -> Option<ResolvedCommand> {
    if !exe.is_file() {
        return None;
    }
    let asar = install_dir.join("resources").join("app.asar");
    if !asar.is_file() {
        return None;
    }
    let cli_rel = if cfg!(windows) {
        DESKTOP_CLI_REL_WIN
    } else {
        DESKTOP_CLI_REL_UNIX
    };
    let cli_js = install_dir.join(cli_rel);
    Some(ResolvedCommand {
        program: exe.to_path_buf(),
        prefix_args: vec![
            "--expose-internals".to_string(),
            cli_js.to_string_lossy().into_owned(),
        ],
        resolution_kind: ResolutionKind::DirectBinary,
    })
}

fn desktop_candidate_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let base = PathBuf::from(local).join("Programs");
            dirs.push(base.join("DeepSeek Harness"));
            dirs.push(base.join("deepseek-harness"));
        }
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            let base = PathBuf::from(pf);
            dirs.push(base.join("DeepSeek Harness"));
            dirs.push(base.join("deepseek-harness"));
        }
        for drive in ["C:", "D:", "E:", "F:"] {
            dirs.push(PathBuf::from(format!("{drive}\\dsh")));
            dirs.push(PathBuf::from(format!("{drive}\\DeepSeek Harness")));
        }
    }
    #[cfg(target_os = "macos")]
    {
        dirs.push(PathBuf::from("/Applications/DeepSeek Harness.app"));
        if let Some(home) = home_dir() {
            dirs.push(home.join("Applications/DeepSeek Harness.app"));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        dirs.push(PathBuf::from("/opt/DeepSeek Harness"));
        dirs.push(PathBuf::from("/opt/deepseek-harness"));
        if let Some(home) = home_dir() {
            dirs.push(home.join(".local/share/deepseek-harness"));
        }
    }
    dirs
}

/// Build the CLI arguments for a headless `dsh --profile headless --json` invocation.
pub fn build_deepseek_args(req: &RunRequest, patch_path: Option<&Path>) -> Vec<String> {
    let formatted_prompt = prompt_argument(format_prompt_with_files(
        req.system_prompt.as_deref(),
        &req.prompt,
        &req.files,
    ));

    let mut args = vec!["--profile".to_string(), "headless".to_string()];

    if let Some(patch) = patch_path {
        args.push("--patch".to_string());
        args.push(patch.to_string_lossy().into_owned());
    }

    args.push("--json".to_string());

    let preset = match req.permission {
        PermissionMode::ReadOnly => "read-only",
        PermissionMode::SafeEdit => "workspace-write",
        PermissionMode::Yolo => "danger-full-access",
    };
    args.push("--permission-mode".to_string());
    args.push(preset.to_string());
    args.push("--approval-policy".to_string());
    args.push("never".to_string());

    if let Some(session_id) = &req.session_id
        && !session_id.trim().is_empty()
    {
        args.push("--session-id".to_string());
        args.push(session_id.clone());
    }

    args.push(formatted_prompt);
    args
}

pub async fn run(req: RunRequest) -> Result<RunResult> {
    let resolved = resolve_deepseek_cli().ok_or_else(|| {
        anyhow!(
            "CLI for backend 'deepseek' not found on PATH or standard DeepSeek Harness install paths (install `@deepseek-ai/dsh` or set DEEPSEEK_HARNESS_PATH)"
        )
    })?;

    let (_patch_guard, patch_path) = prepare_runtime_patch(req.model.as_deref())?;
    let args = build_deepseek_args(&req, patch_path.as_deref());

    let mut env = Vec::new();
    if needs_electron_run_as_node(&resolved) {
        env.push(("ELECTRON_RUN_AS_NODE".to_string(), "1".to_string()));
    }

    let output = run_process(SpawnSpec {
        command: resolved,
        args,
        cwd: req.cwd,
        env,
        timeout: Duration::from_secs(req.timeout_sec),
        idle_timeout: Duration::from_secs(req.idle_timeout_sec),
        max_output_bytes: MAX_OUTPUT_BYTES,
        stdin: None,
        events: req.events.clone(),
        cancel: req.cancel.clone(),
    })
    .await?;

    let parsed = parse_deepseek_ndjson(&output.stdout);
    let stderr_excerpt = excerpt_stderr(&output.stderr);

    if output.timed_out {
        let result =
            format_timeout_message(req.timeout_sec, req.idle_timeout_sec, &output, &parsed.text);
        return Ok(RunResult {
            status: "timeout".to_string(),
            backend: BackendKind::Deepseek,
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
        backend: BackendKind::Deepseek,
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

fn needs_electron_run_as_node(cmd: &ResolvedCommand) -> bool {
    if cmd.prefix_args.iter().any(|a| a == "--expose-internals") {
        return true;
    }
    let prog = cmd.program.to_string_lossy().to_ascii_lowercase();
    prog.contains("deepseek") && prog.ends_with(".exe")
}

/// Return the active DeepSeek Harness model configured in `headless` or `desktop` profile patches,
/// used as a helpful placeholder hint in the TUI `Model` field.
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub fn detect_active_model_label() -> Option<String> {
    let dsh_home = std::env::var_os("DSH_HOME")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|h| h.join(".dsh")))?;
    let desktop = std::fs::read_to_string(dsh_home.join("profiles/desktop/cordis.patch.yml")).ok();
    let headless =
        std::fs::read_to_string(dsh_home.join("profiles/headless/cordis.patch.yml")).ok();
    detect_active_model_from_patches(desktop.as_deref(), headless.as_deref())
}

/// Pure helper extracting the active model label from headless/desktop Cordis patches.
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub fn detect_active_model_from_patches(
    desktop_patch: Option<&str>,
    headless_patch: Option<&str>,
) -> Option<String> {
    for src in [headless_patch, desktop_patch].into_iter().flatten() {
        for (id, block) in extract_cordis_entries(src) {
            if id == "agent-default-model"
                && let Some(model) = extract_yaml_scalar(&block, "model")
            {
                return Some(model);
            }
        }
    }
    None
}

/// If the user configured a model/provider in DeepSeek Harness Desktop (`desktop/cordis.patch.yml`)
/// while `headless/cordis.patch.yml` is still empty — or passed an explicit `--model` — build a
/// temporary Cordis patch file containing only the non-UI LLM provider/model entries.
fn prepare_runtime_patch(
    explicit_model: Option<&str>,
) -> Result<(Option<TempFileGuard>, Option<PathBuf>)> {
    let dsh_home = std::env::var_os("DSH_HOME")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|h| h.join(".dsh")));

    let (desktop_yaml, headless_yaml) = match dsh_home {
        Some(base) => {
            let desktop =
                std::fs::read_to_string(base.join("profiles/desktop/cordis.patch.yml")).ok();
            let headless =
                std::fs::read_to_string(base.join("profiles/headless/cordis.patch.yml")).ok();
            (desktop, headless)
        }
        None => (None, None),
    };

    let Some(yaml) = build_model_patch_yaml(
        desktop_yaml.as_deref(),
        headless_yaml.as_deref(),
        explicit_model,
    ) else {
        return Ok((None, None));
    };

    let tmp_path = crate::config::private_temp_dir("deepseek")?
        .join(format!("freemux-dsh-patch-{}.yml", Uuid::new_v4()));
    crate::config::write_private_file(&tmp_path, yaml.as_bytes())?;
    Ok((Some(TempFileGuard(tmp_path.clone())), Some(tmp_path)))
}

/// Pure, testable helper constructing a minimal Cordis patch overlay for `dsh --profile headless`.
pub fn build_model_patch_yaml(
    desktop_patch: Option<&str>,
    headless_patch: Option<&str>,
    explicit_model: Option<&str>,
) -> Option<String> {
    let explicit = explicit_model.map(str::trim).filter(|s| !s.is_empty());
    let headless_has_model = headless_patch
        .map(|s| {
            let entries = extract_cordis_entries(s);
            entries
                .iter()
                .any(|(id, _)| id == "agent-default-model" || id == "llm-pi-ai")
        })
        .unwrap_or(false);

    let desktop_entries = desktop_patch
        .map(extract_cordis_entries)
        .unwrap_or_default();

    let mut out_blocks: Vec<String> = Vec::new();
    let mut inherited_provider: Option<String> = None;

    if !headless_has_model {
        for (id, block) in &desktop_entries {
            if id == "llm-pi-ai" || id.starts_with("llm-deepseek") {
                out_blocks.push(block.clone());
            } else if id == "agent-default-model" {
                inherited_provider = extract_yaml_scalar(block, "provider");
                if explicit.is_none() {
                    out_blocks.push(block.clone());
                }
            }
        }
    } else if explicit.is_some() {
        for (id, block) in &desktop_entries {
            if id == "agent-default-model" {
                inherited_provider = extract_yaml_scalar(block, "provider");
            }
        }
    }

    if let Some(model_spec) = explicit {
        let custom_providers = desktop_entries
            .iter()
            .filter(|(id, _)| id == "llm-pi-ai")
            .flat_map(|(_, block)| extract_pi_ai_providers(block))
            .collect::<Vec<_>>();
        let (provider, model) =
            split_provider_and_model(model_spec, inherited_provider.as_deref(), &custom_providers);
        let mut entry = String::from(
            "- id: agent-default-model\n  name: \"@deepseek-ai/dsh-agent-default-model\"\n  config:\n",
        );
        if let Some(p) = provider {
            entry.push_str(&format!("    provider: {}\n", yaml_quote(&p)));
        }
        entry.push_str(&format!("    model: {}\n", yaml_quote(&model)));
        out_blocks.push(entry);
    }

    if out_blocks.is_empty() {
        None
    } else {
        Some(out_blocks.join("\n"))
    }
}

fn extract_cordis_entries(yaml: &str) -> Vec<(String, String)> {
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut current_id: Option<String> = None;
    let mut current_lines: Vec<&str> = Vec::new();

    for line in yaml.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "[]" {
            if current_id.is_some() && !trimmed.starts_with('#') && trimmed != "[]" {
                current_lines.push(line);
            }
            continue;
        }
        if line.starts_with("- ") {
            if let Some(id) = current_id.take() {
                entries.push((id, current_lines.join("\n")));
                current_lines.clear();
            }
            let after_dash = line.trim_start_matches("- ").trim();
            if let Some(rest) = after_dash.strip_prefix("id:") {
                let id = rest.trim().trim_matches(['"', '\'']).to_string();
                current_id = Some(id);
                current_lines.push(line);
            }
        } else if current_id.is_some() {
            current_lines.push(line);
        }
    }

    if let Some(id) = current_id {
        entries.push((id, current_lines.join("\n")));
    }
    entries
}

fn extract_yaml_scalar(block: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}:");
    for line in block.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(&prefix) {
            let val = rest.trim().trim_matches(['"', '\'']);
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn extract_pi_ai_providers(block: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_providers = false;
    let mut provider_indent: Option<usize> = None;
    for line in block.lines() {
        let indent = line.len() - line.trim_start().len();
        let trimmed = line.trim();
        if trimmed == "providers:" {
            in_providers = true;
            provider_indent = None;
            continue;
        }
        if !in_providers || trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(pi) = provider_indent {
            if indent < pi {
                break;
            }
            if indent == pi
                && let Some(name) = trimmed.strip_suffix(':')
            {
                out.push(name.trim().trim_matches(['"', '\'']).to_string());
            }
        } else if let Some(name) = trimmed.strip_suffix(':') {
            provider_indent = Some(indent);
            out.push(name.trim().trim_matches(['"', '\'']).to_string());
        }
    }
    out
}

fn split_provider_and_model(
    spec: &str,
    default_provider: Option<&str>,
    custom_providers: &[String],
) -> (Option<String>, String) {
    // Support explicit `provider::model` or `provider/model` when the prefix is a known/configured provider.
    if let Some((prefix, rest)) = spec.split_once("::")
        && !prefix.is_empty()
        && !rest.is_empty()
    {
        return (Some(prefix.to_string()), rest.to_string());
    }
    if let Some((prefix, rest)) = spec.split_once('/')
        && !prefix.is_empty()
        && !rest.is_empty()
        && (KNOWN_PROVIDERS
            .iter()
            .any(|p| p.eq_ignore_ascii_case(prefix))
            || custom_providers
                .iter()
                .any(|p| p.eq_ignore_ascii_case(prefix)))
    {
        return (Some(prefix.to_string()), rest.to_string());
    }
    (default_provider.map(str::to_string), spec.to_string())
}

fn yaml_quote(s: &str) -> String {
    let escaped = s
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t");
    format!("\"{escaped}\"")
}

/// Parse NDJSON events emitted by `dsh --profile headless --json`.
pub fn parse_deepseek_ndjson(stdout: &str) -> ParsedDeepseekOutput {
    let mut parsed = ParsedDeepseekOutput::default();
    let mut text_parts = Vec::new();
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
            parsed.session_id = val
                .get("sessionId")
                .or_else(|| val.get("session_id"))
                .or_else(|| val.get("id"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string);
        }

        match val.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(t) = val
                    .get("text")
                    .or_else(|| val.get("delta"))
                    .and_then(Value::as_str)
                    && !t.is_empty()
                {
                    text_parts.push(t.to_string());
                }
            }
            Some("final") | Some("result") | Some("done") => {
                if let Some(t) = val.get("text").and_then(Value::as_str)
                    && !t.trim().is_empty()
                {
                    final_text = Some(t.to_string());
                }
                if let Some(err) = extract_reason_error(&val) {
                    parsed.error = Some(err);
                }
            }
            Some("status") => {
                if let Some(err) = extract_reason_error(&val) {
                    parsed.error = Some(err);
                }
            }
            Some("error") => {
                let msg = val
                    .get("message")
                    .or_else(|| val.get("error").and_then(|e| e.get("message")))
                    .or_else(|| val.get("error"))
                    .and_then(Value::as_str)
                    .unwrap_or("DeepSeek Harness error");
                parsed.error = Some(msg.to_string());
            }
            _ => {}
        }
    }

    parsed.text = final_text.unwrap_or_else(|| text_parts.join(""));
    parsed
}

fn extract_reason_error(val: &Value) -> Option<String> {
    let reason = val.get("reason")?;
    let kind = reason.get("kind").and_then(Value::as_str).unwrap_or("");
    if !matches!(kind, "error" | "failed" | "aborted") {
        return None;
    }
    if let Some(msg) = reason
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        && !msg.trim().is_empty()
    {
        return Some(msg.to_string());
    }
    if let Some(msg) = reason.get("message").and_then(Value::as_str)
        && !msg.trim().is_empty()
    {
        return Some(msg.to_string());
    }
    Some(format!("DeepSeek Harness terminated ({kind})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_req(permission: PermissionMode) -> RunRequest {
        RunRequest {
            backend: BackendKind::Deepseek,
            agent_name: Some("reviewer".to_string()),
            system_prompt: Some("Be concise.".to_string()),
            prompt: "Check Cargo.toml".to_string(),
            cwd: PathBuf::from("E:/freemux"),
            model: Some("openrouter/nvidia/nemotron-3.5-super-vl:free".to_string()),
            cli_agent: None,
            variant: None,
            permission,
            files: vec!["Cargo.toml".to_string()],
            session_id: Some("session-123".to_string()),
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
    fn builds_deepseek_args_for_all_permission_modes() {
        let patch = Path::new("C:/tmp/patch.yml");
        let ro = build_deepseek_args(&sample_req(PermissionMode::ReadOnly), Some(patch));
        assert!(ro.windows(2).any(|w| w == ["--profile", "headless"]));
        assert!(ro.windows(2).any(|w| w == ["--patch", "C:/tmp/patch.yml"]));
        assert!(ro.contains(&"--json".to_string()));
        assert!(
            ro.windows(2)
                .any(|w| w == ["--permission-mode", "read-only"])
        );
        assert!(ro.windows(2).any(|w| w == ["--approval-policy", "never"]));
        assert!(ro.windows(2).any(|w| w == ["--session-id", "session-123"]));
        assert!(ro.last().unwrap().contains("[Attached Files / Images]"));

        let safe = build_deepseek_args(&sample_req(PermissionMode::SafeEdit), None);
        assert!(
            safe.windows(2)
                .any(|w| w == ["--permission-mode", "workspace-write"])
        );

        let yolo = build_deepseek_args(&sample_req(PermissionMode::Yolo), None);
        assert!(
            yolo.windows(2)
                .any(|w| w == ["--permission-mode", "danger-full-access"])
        );
    }

    #[test]
    fn parses_deepseek_live_ndjson_success_and_error() {
        let ok_stream = r#"{"type":"session","sessionId":"session-f5705e45","cwd":"E:\\freemux"}
{"type":"status","phase":"turn_start","turn":1}
{"type":"tool_call","callId":"call-1","tool":"read","input":{"file_path":"E:\\freemux\\Cargo.toml"}}
{"type":"text","text":"0.1.0"}
{"type":"final","sessionId":"session-f5705e45","reason":{"kind":"completed"},"text":"0.1.0"}"#;
        let parsed = parse_deepseek_ndjson(ok_stream);
        assert_eq!(parsed.session_id.as_deref(), Some("session-f5705e45"));
        assert_eq!(parsed.text, "0.1.0");
        assert!(parsed.error.is_none());

        let err_stream = r#"{"type":"session","sessionId":"session-err","cwd":"E:\\freemux"}
{"type":"final","sessionId":"session-err","reason":{"kind":"error","error":{"message":"no API key","code":"MISSING_CREDENTIAL"}},"text":""}"#;
        let parsed_err = parse_deepseek_ndjson(err_stream);
        assert_eq!(parsed_err.session_id.as_deref(), Some("session-err"));
        assert_eq!(parsed_err.error.as_deref(), Some("no API key"));
    }

    #[test]
    fn extracts_desktop_model_patch_and_supports_explicit_model() {
        let desktop = r#"# comment
- id: ui-settings
  name: "@deepseek-ai/dsh-client-ui-settings"
  config:
    enabled: true
- id: llm-pi-ai
  name: "@deepseek-ai/dsh-llm-pi-ai"
  config:
    providers:
      openrouter:
        apiKeyEnv: OPENROUTER_API_KEY
- id: agent-default-model
  name: "@deepseek-ai/dsh-agent-default-model"
  config:
    provider: openrouter
    model: nvidia/nemotron-3.5-super-vl:free
"#;
        let inherited = build_model_patch_yaml(Some(desktop), Some("[]"), None).unwrap();
        assert!(inherited.contains("llm-pi-ai"));
        assert!(inherited.contains("agent-default-model"));
        assert!(!inherited.contains("ui-settings"));

        let overridden = build_model_patch_yaml(
            Some(desktop),
            Some("[]"),
            Some("openrouter/deepseek/deepseek-chat"),
        )
        .unwrap();
        assert!(overridden.contains("provider: \"openrouter\""));
        assert!(overridden.contains("model: \"deepseek/deepseek-chat\""));

        let implicit_provider = build_model_patch_yaml(
            Some(desktop),
            Some("[]"),
            Some("nvidia/nemotron-3.5-super-vl:free"),
        )
        .unwrap();
        assert!(implicit_provider.contains("provider: \"openrouter\""));
        assert!(implicit_provider.contains("model: \"nvidia/nemotron-3.5-super-vl:free\""));

        assert_eq!(
            detect_active_model_from_patches(Some(desktop), Some("[]")).as_deref(),
            Some("nvidia/nemotron-3.5-super-vl:free")
        );
    }

    #[test]
    fn yaml_quote_escapes_control_chars_and_quotes() {
        assert_eq!(
            yaml_quote("model\\a\"b\n  injected: true\r\t!"),
            "\"model\\\\a\\\"b\\n  injected: true\\r\\t!\""
        );
    }
}
