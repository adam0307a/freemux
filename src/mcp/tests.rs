use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Value, json};
use tokio::io::BufReader;

use super::policy::expand_tilde;
use super::prepare::{
    PARALLEL_SHARED_FIELDS, PreparedRun, RunAgentArgs, RunChainArgs, RunParallelArgs,
    prepare_parallel, prepare_run, resolve_run_request,
};
use super::schema::handle_tools_list;
use super::server::{BoundedLine, InFlightCancels, handle_jsonrpc_message, read_bounded_line};
use crate::backends::{BackendKind, PermissionMode};
use crate::config::{AppConfig, PipelineConfig, PipelineStepConfig};

#[tokio::test]
async fn handles_initialize_ping_and_tools_list() {
    let cfg = AppConfig::default();

    let init = handle_jsonrpc_message(
        &cfg,
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}}),
    )
    .await
    .unwrap();
    assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(init["result"]["serverInfo"]["name"], "freemux");

    let notif = handle_jsonrpc_message(
        &cfg,
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await;
    assert!(notif.is_none());

    let ping = handle_jsonrpc_message(&cfg, json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}))
        .await
        .unwrap();
    assert_eq!(ping["result"], json!({}));

    let list = handle_jsonrpc_message(
        &cfg,
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {}}),
    )
    .await
    .unwrap();
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 11);
    assert!(tools.iter().any(|t| t["name"] == "list_pipelines"));
    assert!(tools.iter().any(|t| t["name"] == "run_chain"));
}

#[tokio::test]
async fn lists_pipelines_and_validates_run_chain() {
    let mut cfg = AppConfig::default();
    cfg.pipelines.insert(
        "demo".to_string(),
        PipelineConfig {
            description: Some("Demo chain".to_string()),
            stop_on_error: true,
            share_worktree: true,
            steps: vec![PipelineStepConfig {
                backend: Some(BackendKind::Deepseek),
                ..Default::default()
            }],
            from_untrusted_project: false,
        },
    );

    let listed = handle_jsonrpc_message(
        &cfg,
        json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": { "name": "list_pipelines", "arguments": {} }
        }),
    )
    .await
    .unwrap();
    assert_eq!(listed["result"]["isError"], false);
    assert_eq!(
        listed["result"]["structuredContent"]["pipelines"][0]["name"],
        "demo"
    );
    assert_eq!(
        listed["result"]["structuredContent"]["pipelines"][0]["share_worktree"],
        true
    );

    let invalid = handle_jsonrpc_message(
        &cfg,
        json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "run_chain",
                "arguments": {
                    "prompt": "hello",
                    "cwd": std::env::current_dir().unwrap().to_string_lossy()
                }
            }
        }),
    )
    .await
    .unwrap();
    assert_eq!(invalid["result"]["isError"], true);
}

#[tokio::test]
async fn returns_method_not_found_and_validates_run_agent() {
    let cfg = AppConfig::default();

    let unknown = handle_jsonrpc_message(
        &cfg,
        json!({"jsonrpc": "2.0", "id": 9, "method": "nonexistent/method"}),
    )
    .await
    .unwrap();
    assert_eq!(unknown["error"]["code"], -32601);

    let missing_backend = handle_jsonrpc_message(
        &cfg,
        json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "run_agent",
                "arguments": {
                    "prompt": "hello",
                    "cwd": std::env::current_dir().unwrap().to_string_lossy()
                }
            }
        }),
    )
    .await
    .unwrap();
    assert_eq!(missing_backend["result"]["isError"], true);
}

fn call(name: &str, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 20,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    })
}

#[test]
fn verify_requires_worktree_and_falls_back_to_defaults() {
    let mut cfg = AppConfig::default();
    cfg.defaults.verify = Some("cargo test".to_string());
    let cwd = std::env::current_dir()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let base = json!({ "backend": "opencode", "prompt": "hi", "cwd": cwd });

    let mut no_wt = base.clone();
    no_wt["verify"] = json!("cargo test");
    let err = resolve_run_request(&cfg, serde_json::from_value(no_wt).unwrap()).unwrap_err();
    assert!(err.contains("requires 'worktree"));

    let plain = resolve_run_request(&cfg, serde_json::from_value(base.clone()).unwrap()).unwrap();
    assert_eq!(plain.verify, None);

    let mut wt = base.clone();
    wt["worktree"] = json!(true);
    let with_default =
        resolve_run_request(&cfg, serde_json::from_value(wt.clone()).unwrap()).unwrap();
    assert_eq!(with_default.verify.as_deref(), Some("cargo test"));

    wt["verify"] = json!("");
    let disabled = resolve_run_request(&cfg, serde_json::from_value(wt).unwrap()).unwrap();
    assert_eq!(disabled.verify, None);
}

#[test]
fn edit_runs_get_the_testing_instruction_unless_disabled() {
    let mut cfg = AppConfig::default();
    let cwd = std::env::current_dir()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let args = |permission: &str| {
        serde_json::from_value::<RunAgentArgs>(json!({
            "backend": "opencode", "prompt": "add login", "cwd": cwd, "permission": permission
        }))
        .unwrap()
    };

    // Read-only runs cannot write tests, so their prompt is left alone.
    assert_eq!(
        resolve_run_request(&cfg, args("read-only")).unwrap().prompt,
        "add login"
    );

    for permission in ["safe-edit", "yolo"] {
        let prompt = resolve_run_request(&cfg, args(permission)).unwrap().prompt;
        assert!(prompt.starts_with("add login"), "{permission}: {prompt}");
        assert!(prompt.contains("test"), "{permission}: {prompt}");
        assert!(prompt.len() > "add login".len(), "{permission}");
    }

    cfg.defaults.write_tests = false;
    assert_eq!(
        resolve_run_request(&cfg, args("safe-edit")).unwrap().prompt,
        "add login"
    );
}

#[test]
fn verify_retries_follow_verify_and_are_capped() {
    let mut cfg = AppConfig::default();
    cfg.defaults.verify = Some("cargo test".to_string());
    cfg.defaults.verify_retries = 2;
    let cwd = std::env::current_dir()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let base = json!({ "backend": "opencode", "prompt": "hi", "cwd": cwd });
    let resolve = |cfg: &AppConfig, args: Value| {
        resolve_run_request(cfg, serde_json::from_value(args).unwrap()).unwrap()
    };

    // Retries only make sense with a verify command, which needs a worktree.
    assert_eq!(resolve(&cfg, base.clone()).verify_retries, 0);

    let mut wt = base.clone();
    wt["worktree"] = json!(true);
    assert_eq!(resolve(&cfg, wt.clone()).verify_retries, 2);

    let mut no_verify = wt.clone();
    no_verify["verify"] = json!("");
    assert_eq!(resolve(&cfg, no_verify).verify_retries, 0);

    cfg.defaults.verify_retries = 99;
    assert_eq!(
        resolve(&cfg, wt).verify_retries,
        crate::backends::MAX_VERIFY_RETRIES
    );
}

#[tokio::test]
async fn run_parallel_expands_backends_and_validates() {
    let cfg = AppConfig::default();
    let cwd = std::env::current_dir()
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let prepared = prepare_parallel(
        &cfg,
        json!({
            "prompt": "review",
            "cwd": cwd,
            "permission": "read-only",
            "backends": ["gemini", "codex"],
            "tasks": [{ "backend": "claude", "prompt": "own prompt", "label": "lead" }]
        }),
    )
    .unwrap();
    assert_eq!(prepared.tasks.len(), 3);
    assert_eq!(prepared.tasks[0].label, "lead");
    assert_eq!(prepared.tasks[0].request.prompt, "own prompt");
    assert_eq!(prepared.tasks[1].request.backend, BackendKind::Agy);
    assert_eq!(prepared.tasks[1].request.prompt, "review");
    assert_eq!(prepared.max_concurrency, 3);

    let empty = handle_jsonrpc_message(
        &cfg,
        call("run_parallel", json!({ "prompt": "x", "cwd": cwd })),
    )
    .await
    .unwrap();
    assert_eq!(empty["result"]["isError"], true);
}

#[tokio::test]
async fn background_run_returns_job_id_and_result_is_pollable() {
    let cfg = AppConfig::default();
    // A non-git directory makes the worktree step fail fast without spawning a real CLI.
    let dir = tempfile::tempdir().unwrap();
    let started = handle_jsonrpc_message(
        &cfg,
        call(
            "run_agent",
            json!({
                "backend": "opencode",
                "prompt": "hi",
                "cwd": dir.path().to_string_lossy(),
                "worktree": true,
                "background": true
            }),
        ),
    )
    .await
    .unwrap();
    assert_eq!(started["result"]["isError"], false);
    let job_id = started["result"]["structuredContent"]["job_id"]
        .as_str()
        .unwrap()
        .to_string();

    let finished = handle_jsonrpc_message(
        &cfg,
        call("job_result", json!({ "job_id": job_id, "wait_sec": 30 })),
    )
    .await
    .unwrap();
    assert_eq!(finished["result"]["_meta"]["job"]["status"], "failed");
    assert_eq!(finished["result"]["isError"], true);

    let listed = handle_jsonrpc_message(&cfg, call("job_status", json!({})))
        .await
        .unwrap();
    let jobs = listed["result"]["structuredContent"]["jobs"]
        .as_array()
        .unwrap();
    assert!(jobs.iter().any(|j| j["job_id"] == job_id));

    let missing = handle_jsonrpc_message(&cfg, call("job_result", json!({ "job_id": "job_nope" })))
        .await
        .unwrap();
    assert_eq!(missing["result"]["isError"], true);
}

#[test]
fn list_backends_description_mentions_quota() {
    let tools = handle_tools_list();
    let desc = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "list_backends")
        .unwrap()["description"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(desc.contains("quota.level"));
    assert!(desc.contains("capabilities"));
}

#[test]
fn mcp_permission_ceiling_blocks_yolo_by_default_across_run_tools() {
    use crate::config::AgentRoleConfig;

    let mut cfg = AppConfig::default();
    let cwd = std::env::current_dir()
        .unwrap()
        .to_string_lossy()
        .into_owned();

    // Direct CLI/TUI resolution stays unrestricted.
    let cli_req = resolve_run_request(
        &cfg,
        serde_json::from_value(json!({
            "backend": "opencode",
            "prompt": "edit",
            "cwd": cwd,
            "permission": "yolo"
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(cli_req.permission, PermissionMode::Yolo);

    // MCP run_agent allows safe-edit / read-only, rejects yolo.
    assert!(
        prepare_run(
            &cfg,
            "run_agent",
            json!({ "backend": "opencode", "prompt": "edit", "cwd": cwd, "permission": "safe-edit" })
        )
        .is_ok()
    );
    let err = prepare_run(
        &cfg,
        "run_agent",
        json!({ "backend": "opencode", "prompt": "edit", "cwd": cwd, "permission": "yolo" }),
    )
    .err()
    .unwrap();
    assert!(err.contains("max_permission"), "{err}");

    // MCP run_chain rejects inline yolo shorthand and named pipelines with a yolo role.
    let err = prepare_run(
        &cfg,
        "run_chain",
        json!({ "steps": "opencode:yolo", "prompt": "edit", "cwd": cwd }),
    )
    .err()
    .unwrap();
    assert!(err.contains("max_permission"), "{err}");

    cfg.agents.insert(
        "unsafe_worker".to_string(),
        AgentRoleConfig {
            description: None,
            backend: BackendKind::Opencode,
            model: None,
            cli_agent: None,
            variant: None,
            permission: Some(PermissionMode::Yolo),
            prompt_file: None,
            system_prompt: None,
            timeout_sec: None,
            idle_timeout_sec: None,
            isolate_state: None,
            fallback: Vec::new(),
            source_dir: None,
            from_untrusted_project: false,
        },
    );
    cfg.pipelines.insert(
        "unsafe_pipe".to_string(),
        PipelineConfig {
            description: None,
            stop_on_error: true,
            share_worktree: true,
            steps: vec![PipelineStepConfig {
                agent: Some("unsafe_worker".to_string()),
                ..Default::default()
            }],
            from_untrusted_project: false,
        },
    );
    let err = prepare_run(
        &cfg,
        "run_chain",
        json!({ "pipeline": "unsafe_pipe", "prompt": "fix", "cwd": cwd }),
    )
    .err()
    .unwrap();
    assert!(err.contains("max_permission"), "{err}");

    // MCP run_parallel rejects yolo tasks.
    let err = prepare_run(
        &cfg,
        "run_parallel",
        json!({ "backends": ["opencode"], "prompt": "fix", "cwd": cwd, "permission": "yolo" }),
    )
    .err()
    .unwrap();
    assert!(err.contains("max_permission"), "{err}");

    // Raising max_permission to yolo permits it; lowering to read-only blocks safe-edit.
    cfg.mcp.max_permission = PermissionMode::Yolo;
    assert!(
        prepare_run(
            &cfg,
            "run_agent",
            json!({ "backend": "opencode", "prompt": "edit", "cwd": cwd, "permission": "yolo" })
        )
        .is_ok()
    );
    cfg.mcp.max_permission = PermissionMode::ReadOnly;
    let err = prepare_run(
        &cfg,
        "run_agent",
        json!({ "backend": "opencode", "prompt": "edit", "cwd": cwd, "permission": "safe-edit" }),
    )
    .err()
    .unwrap();
    assert!(err.contains("max_permission"), "{err}");
}

#[test]
fn mcp_allow_verify_false_blocks_caller_verify_but_keeps_trusted_config_verify() {
    let mut cfg = AppConfig::default();
    cfg.defaults.verify = Some("cargo test".to_string());
    cfg.mcp.allow_verify = false;
    cfg.pipelines.insert(
        "trusted".to_string(),
        PipelineConfig {
            description: None,
            stop_on_error: true,
            share_worktree: true,
            steps: vec![PipelineStepConfig {
                backend: Some(BackendKind::Opencode),
                worktree: true,
                verify: Some("cargo test".to_string()),
                ..Default::default()
            }],
            from_untrusted_project: false,
        },
    );
    let cwd = std::env::current_dir()
        .unwrap()
        .to_string_lossy()
        .into_owned();

    // Caller-provided custom verify is rejected across all three run tools.
    let err = prepare_run(
        &cfg,
        "run_agent",
        json!({ "backend": "opencode", "prompt": "x", "cwd": cwd, "worktree": true, "verify": "whoami" }),
    )
    .err()
    .unwrap();
    assert!(err.contains("allow_verify"), "{err}");

    let err = prepare_run(
        &cfg,
        "run_chain",
        json!({ "steps": "opencode", "prompt": "x", "cwd": cwd, "worktree": true, "verify": "whoami" }),
    )
    .err()
    .unwrap();
    assert!(err.contains("allow_verify"), "{err}");

    let err = prepare_run(
        &cfg,
        "run_chain",
        json!({
            "steps": [{ "backend": "opencode", "worktree": true, "verify": "whoami" }],
            "prompt": "x",
            "cwd": cwd
        }),
    )
    .err()
    .unwrap();
    assert!(err.contains("allow_verify"), "{err}");

    let err = prepare_run(
        &cfg,
        "run_parallel",
        json!({ "backends": ["opencode"], "prompt": "x", "cwd": cwd, "worktree": true, "verify": "whoami" }),
    )
    .err()
    .unwrap();
    assert!(err.contains("allow_verify"), "{err}");

    // Omitted verify (inherits [defaults] verify) and "" (disables default) still succeed,
    // as does a trusted named pipeline with its own configured step verify.
    let Ok(PreparedRun::Agent(req)) = prepare_run(
        &cfg,
        "run_agent",
        json!({ "backend": "opencode", "prompt": "x", "cwd": cwd, "worktree": true }),
    ) else {
        panic!("expected agent run");
    };
    assert_eq!(req.verify.as_deref(), Some("cargo test"));

    assert!(
        prepare_run(
            &cfg,
            "run_agent",
            json!({ "backend": "opencode", "prompt": "x", "cwd": cwd, "worktree": true, "verify": "" })
        )
        .is_ok()
    );
    assert!(
        prepare_run(
            &cfg,
            "run_chain",
            json!({ "pipeline": "trusted", "prompt": "x", "cwd": cwd })
        )
        .is_ok()
    );
}

#[test]
fn mcp_block_sensitive_files_protects_all_run_tools_and_allows_opt_out() {
    let mut cfg = AppConfig::default();
    let cwd = std::env::current_dir()
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let err = prepare_run(
        &cfg,
        "run_agent",
        json!({ "backend": "opencode", "prompt": "x", "cwd": cwd, "files": [".env"] }),
    )
    .err()
    .unwrap();
    assert!(err.contains("block_sensitive_files"), "{err}");

    let err = prepare_run(
        &cfg,
        "run_chain",
        json!({ "steps": "opencode", "prompt": "x", "cwd": cwd, "files": [".env"] }),
    )
    .err()
    .unwrap();
    assert!(err.contains("block_sensitive_files"), "{err}");

    let err = prepare_run(
        &cfg,
        "run_parallel",
        json!({ "backends": ["opencode"], "prompt": "x", "cwd": cwd, "files": [".env"] }),
    )
    .err()
    .unwrap();
    assert!(err.contains("block_sensitive_files"), "{err}");

    let err = prepare_run(
        &cfg,
        "run_parallel",
        json!({
            "prompt": "x",
            "cwd": cwd,
            "tasks": [{ "backend": "opencode", "files": [".env"] }]
        }),
    )
    .err()
    .unwrap();
    assert!(err.contains("block_sensitive_files"), "{err}");

    assert!(
        prepare_run(
            &cfg,
            "run_agent",
            json!({
                "backend": "opencode",
                "prompt": "x",
                "cwd": cwd,
                "files": [".env.example", "src/credentials.rs"]
            })
        )
        .is_ok()
    );

    cfg.mcp.block_sensitive_files = false;
    assert!(
        prepare_run(
            &cfg,
            "run_agent",
            json!({ "backend": "opencode", "prompt": "x", "cwd": cwd, "files": [".env"] })
        )
        .is_ok()
    );
}

#[test]
fn mcp_allow_verify_defaults_to_false_and_can_be_opted_in() {
    let mut cfg = AppConfig::default();
    let cwd = std::env::current_dir()
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let err = prepare_run(
        &cfg,
        "run_agent",
        json!({ "backend": "opencode", "prompt": "x", "cwd": cwd, "worktree": true, "verify": "echo hi" }),
    )
    .err()
    .unwrap();
    assert!(err.contains("allow_verify"), "{err}");

    cfg.mcp.allow_verify = true;
    assert!(
        prepare_run(
            &cfg,
            "run_agent",
            json!({ "backend": "opencode", "prompt": "x", "cwd": cwd, "worktree": true, "verify": "echo hi" })
        )
        .is_ok()
    );
}

#[test]
fn mcp_allowed_roots_and_require_worktree_are_enforced() {
    let tmp = tempfile::tempdir().unwrap();
    let allowed = tmp.path().join("allowed");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&allowed).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("notes.txt"), "outside").unwrap();

    let mut cfg = AppConfig::default();
    cfg.mcp.allowed_roots = vec![allowed.clone()];
    cfg.mcp.require_worktree = true;

    // `cwd` outside `allowed_roots` is blocked across all run tools.
    let err = prepare_run(
        &cfg,
        "run_agent",
        json!({ "backend": "opencode", "prompt": "x", "cwd": outside }),
    )
    .err()
    .unwrap();
    assert!(err.contains("allowed_roots"), "{err}");

    let err = prepare_run(
        &cfg,
        "run_chain",
        json!({ "steps": "opencode", "prompt": "x", "cwd": outside }),
    )
    .err()
    .unwrap();
    assert!(err.contains("allowed_roots"), "{err}");

    // Attached file resolving outside `allowed_roots` is blocked too.
    let err = prepare_run(
        &cfg,
        "run_agent",
        json!({
            "backend": "opencode",
            "prompt": "x",
            "cwd": allowed,
            "files": ["../outside/notes.txt"]
        }),
    )
    .err()
    .unwrap();
    assert!(err.contains("allowed_roots"), "{err}");

    // `require_worktree = true` allows read-only without worktree, but blocks edits without it.
    assert!(
        prepare_run(
            &cfg,
            "run_agent",
            json!({ "backend": "opencode", "prompt": "x", "cwd": allowed, "permission": "read-only" })
        )
        .is_ok()
    );
    let err = prepare_run(
        &cfg,
        "run_agent",
        json!({ "backend": "opencode", "prompt": "x", "cwd": allowed, "permission": "safe-edit" }),
    )
    .err()
    .unwrap();
    assert!(err.contains("require_worktree"), "{err}");

    assert!(
        prepare_run(
            &cfg,
            "run_agent",
            json!({ "backend": "opencode", "prompt": "x", "cwd": allowed, "permission": "safe-edit", "worktree": true })
        )
        .is_ok()
    );
}

#[test]
fn mcp_block_sensitive_files_resolves_traversal_and_symlinks() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let real_env = outside.join(".env");
    std::fs::write(&real_env, "API_KEY=secret123").unwrap();

    let cfg = AppConfig::default();
    let err = prepare_run(
        &cfg,
        "run_agent",
        json!({
            "backend": "opencode",
            "prompt": "x",
            "cwd": workspace,
            "files": ["../outside/.env"]
        }),
    )
    .err()
    .unwrap();
    assert!(err.contains("block_sensitive_files"), "{err}");

    #[cfg(unix)]
    {
        let innocent = workspace.join("readme.txt");
        std::os::unix::fs::symlink(&real_env, &innocent).unwrap();
        let err = prepare_run(
            &cfg,
            "run_agent",
            json!({
                "backend": "opencode",
                "prompt": "x",
                "cwd": workspace,
                "files": ["readme.txt"]
            }),
        )
        .err()
        .unwrap();
        assert!(err.contains("block_sensitive_files"), "{err}");
    }
}

#[test]
fn mcp_safe_edit_blocks_shell_capable_backends_until_yolo() {
    let mut cfg = AppConfig::default();
    let cwd = std::env::current_dir()
        .unwrap()
        .to_string_lossy()
        .into_owned();

    // Read-only remains allowed on shell-capable backends.
    assert!(
        prepare_run(
            &cfg,
            "run_agent",
            json!({ "backend": "cline", "prompt": "x", "cwd": cwd, "permission": "read-only" })
        )
        .is_ok()
    );

    // SafeEdit rejects shell-capable backends (`cline`, `deepseek`) and fallbacks to them.
    for bad in [
        json!({ "backend": "cline", "prompt": "x", "cwd": cwd, "permission": "safe-edit" }),
        json!({ "backend": "deepseek", "prompt": "x", "cwd": cwd, "permission": "safe-edit" }),
        json!({ "backend": "opencode", "fallback": ["cline"], "prompt": "x", "cwd": cwd, "permission": "safe-edit" }),
    ] {
        let err = prepare_run(&cfg, "run_agent", bad).err().unwrap();
        assert!(err.contains("grants shell access"), "{err}");
    }

    // Same enforcement holds in run_chain and run_parallel.
    let err = prepare_run(
        &cfg,
        "run_chain",
        json!({ "steps": "deepseek:safe-edit->opencode", "prompt": "x", "cwd": cwd }),
    )
    .err()
    .unwrap();
    assert!(err.contains("grants shell access"), "{err}");

    let err = prepare_run(
        &cfg,
        "run_parallel",
        json!({ "backends": ["cline"], "prompt": "x", "cwd": cwd, "permission": "safe-edit" }),
    )
    .err()
    .unwrap();
    assert!(err.contains("grants shell access"), "{err}");

    // Raising max_permission to `yolo` opts into shell-capable safe-edit.
    cfg.mcp.max_permission = PermissionMode::Yolo;
    assert!(
        prepare_run(
            &cfg,
            "run_agent",
            json!({ "backend": "cline", "prompt": "x", "cwd": cwd, "permission": "safe-edit" })
        )
        .is_ok()
    );
}

#[tokio::test]
async fn read_bounded_line_rejects_oversized_and_resumes_next_line() {
    let input = format!("hello\n{}\nworld\r\n", "a".repeat(48));
    let mut reader = BufReader::with_capacity(8, std::io::Cursor::new(input.into_bytes()));
    assert_eq!(
        read_bounded_line(&mut reader, 32).await.unwrap(),
        BoundedLine::Line("hello".to_string())
    );
    assert_eq!(
        read_bounded_line(&mut reader, 32).await.unwrap(),
        BoundedLine::TooLong
    );
    assert_eq!(
        read_bounded_line(&mut reader, 32).await.unwrap(),
        BoundedLine::Line("world".to_string())
    );
    assert_eq!(
        read_bounded_line(&mut reader, 32).await.unwrap(),
        BoundedLine::Eof
    );
}

#[test]
fn mcp_chain_enforces_max_pipeline_steps() {
    let cfg = AppConfig::default();
    let cwd = std::env::current_dir()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let steps: Vec<String> = (0..=crate::pipeline::MAX_PIPELINE_STEPS)
        .map(|_| "opencode".to_string())
        .collect();
    let err = prepare_run(
        &cfg,
        "run_chain",
        json!({
            "steps": steps,
            "prompt": "x",
            "cwd": cwd
        }),
    )
    .err()
    .unwrap();
    assert!(err.contains("at most 16 steps"), "{err}");
}

#[test]
fn mcp_files_fail_closed_on_nonexistent_outside_allowed_roots_and_tilde() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(workspace.join("subdir")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    let mut cfg = AppConfig::default();
    cfg.mcp.allowed_roots = vec![workspace.clone()];

    // Non-existent path escaping allowed_roots via `..` must fail closed.
    let err = prepare_run(
        &cfg,
        "run_agent",
        json!({
            "backend": "opencode",
            "prompt": "x",
            "cwd": &workspace,
            "files": ["../outside/new.txt"]
        }),
    )
    .err()
    .unwrap();
    assert!(
        err.contains("allowed_roots") || err.contains("rejected"),
        "{err}"
    );

    // Non-existent path inside an existing parent inside allowed_roots succeeds.
    assert!(
        prepare_run(
            &cfg,
            "run_agent",
            json!({
                "backend": "opencode",
                "prompt": "x",
                "cwd": &workspace,
                "files": ["subdir/new.txt"]
            }),
        )
        .is_ok()
    );

    // Non-existent intermediate traversal escaping allowed_roots fails closed on all OSes.
    let trav_err = prepare_run(
        &cfg,
        "run_agent",
        json!({
            "backend": "opencode",
            "prompt": "x",
            "cwd": &workspace,
            "files": ["missing/../../outside/new.txt"]
        }),
    )
    .err()
    .unwrap();
    assert!(
        trav_err.contains("allowed_roots") || trav_err.contains("rejected"),
        "{trav_err}"
    );

    // Tilde paths are expanded rather than treated as workspace-relative non-existent strings.
    let tilde_err = prepare_run(
        &cfg,
        "run_agent",
        json!({
            "backend": "opencode",
            "prompt": "x",
            "cwd": &workspace,
            "files": ["~/.ssh/id_rsa"]
        }),
    )
    .err()
    .unwrap();
    assert!(tilde_err.contains("block_sensitive_files"), "{tilde_err}");

    if let Some(home) = crate::config::home_dir() {
        assert_eq!(expand_tilde(Path::new("~")), home);
        assert_eq!(expand_tilde(Path::new("~/projects")), home.join("projects"));
    }
}

#[test]
fn mcp_allowed_backends_enforced_across_agent_chain_parallel_and_fallbacks() {
    let mut cfg = AppConfig::default();
    cfg.mcp.allowed_backends = vec![BackendKind::Opencode];
    let cwd = std::env::current_dir()
        .unwrap()
        .to_string_lossy()
        .into_owned();

    assert!(
        prepare_run(
            &cfg,
            "run_agent",
            json!({ "backend": "opencode", "prompt": "x", "cwd": cwd })
        )
        .is_ok()
    );

    for bad in [
        (
            "run_agent",
            json!({ "backend": "claude", "prompt": "x", "cwd": cwd }),
        ),
        (
            "run_agent",
            json!({ "backend": "opencode", "fallback": ["claude"], "prompt": "x", "cwd": cwd }),
        ),
        (
            "run_chain",
            json!({ "steps": "opencode->claude", "prompt": "x", "cwd": cwd }),
        ),
        (
            "run_parallel",
            json!({ "backends": ["opencode", "claude"], "prompt": "x", "cwd": cwd }),
        ),
    ] {
        let err = prepare_run(&cfg, bad.0, bad.1).err().unwrap();
        assert!(err.contains("allowed_backends"), "{err}");
    }
}

#[test]
fn mcp_run_chain_share_worktree_defaults_true_and_respects_override() {
    let mut cfg = AppConfig::default();
    cfg.pipelines.insert(
        "isolated".to_string(),
        PipelineConfig {
            description: None,
            stop_on_error: true,
            share_worktree: false,
            steps: vec![PipelineStepConfig {
                backend: Some(BackendKind::Opencode),
                ..Default::default()
            }],
            from_untrusted_project: false,
        },
    );
    let cwd = std::env::current_dir()
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let Ok(PreparedRun::Chain(default_req)) = prepare_run(
        &cfg,
        "run_chain",
        json!({ "steps": "opencode->claude", "prompt": "x", "cwd": cwd, "worktree": true }),
    ) else {
        panic!("expected chain");
    };
    assert!(default_req.share_worktree);

    let Ok(PreparedRun::Chain(override_req)) = prepare_run(
        &cfg,
        "run_chain",
        json!({ "steps": "opencode->claude", "prompt": "x", "cwd": cwd, "worktree": true, "share_worktree": false }),
    ) else {
        panic!("expected chain");
    };
    assert!(!override_req.share_worktree);

    let Ok(PreparedRun::Chain(pipe_req)) = prepare_run(
        &cfg,
        "run_chain",
        json!({ "pipeline": "isolated", "prompt": "x", "cwd": cwd, "worktree": true }),
    ) else {
        panic!("expected chain");
    };
    assert!(!pipe_req.share_worktree);
}

fn object_keys(val: &Value) -> BTreeSet<String> {
    val.as_object()
        .expect("expected JSON object")
        .keys()
        .cloned()
        .collect()
}

fn find_tool<'a>(list: &'a Value, name: &str) -> &'a Value {
    list["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == name)
        .unwrap_or_else(|| panic!("missing tool schema: {name}"))
}

#[test]
fn tool_schemas_match_backend_and_permission_enums() {
    let list = handle_tools_list();
    let expected_backends: Vec<String> = BackendKind::all()
        .iter()
        .map(|b| b.as_str().to_string())
        .collect();
    let expected_perms = vec![
        "read-only".to_string(),
        "safe-edit".to_string(),
        "yolo".to_string(),
    ];

    let check_enum = |val: &Value, expected: &[String], label: &str| {
        let actual: Vec<String> = val
            .as_array()
            .unwrap_or_else(|| panic!("missing enum array for {label}"))
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(actual, expected, "enum drift in {label}");
    };

    let run_agent = find_tool(&list, "run_agent");
    check_enum(
        &run_agent["inputSchema"]["properties"]["backend"]["enum"],
        &expected_backends,
        "run_agent.backend",
    );
    check_enum(
        &run_agent["inputSchema"]["properties"]["fallback"]["items"]["enum"],
        &expected_backends,
        "run_agent.fallback",
    );
    check_enum(
        &run_agent["inputSchema"]["properties"]["permission"]["enum"],
        &expected_perms,
        "run_agent.permission",
    );

    let run_chain = find_tool(&list, "run_chain");
    let step_props =
        &run_chain["inputSchema"]["properties"]["steps"]["oneOf"][2]["items"]["properties"];
    check_enum(
        &step_props["backend"]["enum"],
        &expected_backends,
        "run_chain.steps[object].backend",
    );
    check_enum(
        &step_props["fallback"]["items"]["enum"],
        &expected_backends,
        "run_chain.steps[object].fallback",
    );
    check_enum(
        &step_props["permission"]["enum"],
        &expected_perms,
        "run_chain.steps[object].permission",
    );

    let run_parallel = find_tool(&list, "run_parallel");
    check_enum(
        &run_parallel["inputSchema"]["properties"]["backends"]["items"]["enum"],
        &expected_backends,
        "run_parallel.backends",
    );
    check_enum(
        &run_parallel["inputSchema"]["properties"]["fallback"]["items"]["enum"],
        &expected_backends,
        "run_parallel.fallback",
    );
    check_enum(
        &run_parallel["inputSchema"]["properties"]["permission"]["enum"],
        &expected_perms,
        "run_parallel.permission",
    );
}

#[test]
fn tool_schemas_stay_in_sync_with_serde_args() {
    let list = handle_tools_list();

    let mut run_agent_keys =
        object_keys(&find_tool(&list, "run_agent")["inputSchema"]["properties"]);
    assert!(run_agent_keys.remove("background"));
    let agent_serde_keys = object_keys(
        &serde_json::to_value(RunAgentArgs {
            agent: Some("r".into()),
            backend: Some(BackendKind::Opencode),
            prompt: "p".into(),
            cwd: ".".into(),
            model: Some("m".into()),
            cli_agent: Some("a".into()),
            variant: Some("v".into()),
            permission: Some(PermissionMode::SafeEdit),
            files: vec!["f".into()],
            session_id: Some("s".into()),
            timeout_sec: Some(10),
            idle_timeout_sec: Some(30),
            isolate_state: Some(true),
            fallback: vec![BackendKind::Claude],
            worktree: true,
            verify: Some("cargo test".into()),
        })
        .unwrap(),
    );
    assert_eq!(run_agent_keys, agent_serde_keys, "run_agent schema drift");

    let mut run_chain_keys =
        object_keys(&find_tool(&list, "run_chain")["inputSchema"]["properties"]);
    assert!(run_chain_keys.remove("background"));
    let chain_serde_keys = object_keys(
        &serde_json::to_value(RunChainArgs {
            pipeline: Some("demo".into()),
            steps: Some(json!("opencode->claude")),
            prompt: "p".into(),
            cwd: ".".into(),
            files: vec!["f".into()],
            stop_on_error: Some(true),
            worktree: true,
            share_worktree: Some(true),
            verify: Some("cargo test".into()),
        })
        .unwrap(),
    );
    assert_eq!(run_chain_keys, chain_serde_keys, "run_chain schema drift");

    let step_schema_keys = object_keys(
        &find_tool(&list, "run_chain")["inputSchema"]["properties"]["steps"]["oneOf"][2]["items"]["properties"],
    );
    let step_serde_keys = object_keys(
        &serde_json::to_value(PipelineStepConfig {
            name: Some("s1".into()),
            agent: Some("r".into()),
            backend: Some(BackendKind::Opencode),
            model: Some("m".into()),
            cli_agent: Some("a".into()),
            variant: Some("v".into()),
            permission: Some(PermissionMode::ReadOnly),
            prompt: Some("p".into()),
            timeout_sec: Some(5),
            idle_timeout_sec: Some(20),
            isolate_state: Some(true),
            fallback: vec![BackendKind::Claude],
            worktree: true,
            verify: Some("cargo test".into()),
        })
        .unwrap(),
    );
    assert_eq!(
        step_schema_keys, step_serde_keys,
        "run_chain step object schema drift"
    );

    let mut run_parallel_keys =
        object_keys(&find_tool(&list, "run_parallel")["inputSchema"]["properties"]);
    assert!(run_parallel_keys.remove("background"));
    let mut parallel_serde_keys = object_keys(
        &serde_json::to_value(RunParallelArgs {
            tasks: vec![],
            backends: vec![],
            max_concurrency: Some(2),
        })
        .unwrap(),
    );
    for shared in PARALLEL_SHARED_FIELDS {
        parallel_serde_keys.insert((*shared).to_string());
    }
    assert_eq!(
        run_parallel_keys, parallel_serde_keys,
        "run_parallel schema drift"
    );
}

#[test]
fn idle_timeout_resolves_explicit_then_role_then_default_and_inherits_in_parallel() {
    let mut cfg = AppConfig::default();
    cfg.defaults.idle_timeout_sec = 120;
    cfg.agents.insert(
        "long_worker".to_string(),
        crate::config::AgentRoleConfig {
            description: None,
            backend: BackendKind::Opencode,
            model: None,
            cli_agent: None,
            variant: None,
            permission: Some(PermissionMode::ReadOnly),
            prompt_file: None,
            system_prompt: None,
            timeout_sec: None,
            idle_timeout_sec: Some(90),
            isolate_state: None,
            fallback: Vec::new(),
            source_dir: None,
            from_untrusted_project: false,
        },
    );

    let from_role = resolve_run_request(
        &cfg,
        RunAgentArgs {
            agent: Some("long_worker".into()),
            backend: None,
            prompt: "scan".into(),
            cwd: ".".into(),
            model: None,
            cli_agent: None,
            variant: None,
            permission: None,
            files: vec![],
            session_id: None,
            timeout_sec: None,
            idle_timeout_sec: None,
            isolate_state: None,
            fallback: vec![],
            worktree: false,
            verify: None,
        },
    )
    .unwrap();
    assert_eq!(from_role.idle_timeout_sec, 90);

    let explicit = resolve_run_request(
        &cfg,
        RunAgentArgs {
            agent: Some("long_worker".into()),
            backend: None,
            prompt: "scan".into(),
            cwd: ".".into(),
            model: None,
            cli_agent: None,
            variant: None,
            permission: None,
            files: vec![],
            session_id: None,
            timeout_sec: None,
            idle_timeout_sec: Some(45),
            isolate_state: None,
            fallback: vec![],
            worktree: false,
            verify: None,
        },
    )
    .unwrap();
    assert_eq!(explicit.idle_timeout_sec, 45);

    let parallel = prepare_parallel(
        &cfg,
        json!({
            "prompt": "check",
            "cwd": ".",
            "idle_timeout_sec": 75,
            "backends": ["opencode", "claude"]
        }),
    )
    .unwrap();
    assert_eq!(parallel.tasks.len(), 2);
    assert_eq!(parallel.tasks[0].request.idle_timeout_sec, 75);
    assert_eq!(parallel.tasks[1].request.idle_timeout_sec, 75);
}

#[tokio::test]
async fn jsonrpc_envelope_validation_rejects_missing_version_method_and_non_objects() {
    let cfg = AppConfig::default();

    for bad in [
        json!([1, 2]),
        json!({ "id": 1, "method": "ping" }),
        json!({ "jsonrpc": "1.0", "id": 2, "method": "ping" }),
        json!({ "jsonrpc": "2.0", "id": 3 }),
        json!({ "jsonrpc": "2.0", "id": 4, "method": "" }),
    ] {
        let resp = handle_jsonrpc_message(&cfg, bad.clone())
            .await
            .unwrap_or_else(|| panic!("expected -32600 response for {bad}"));
        assert_eq!(resp["error"]["code"], -32600, "for {bad}: {resp}");
    }

    assert!(
        handle_jsonrpc_message(
            &cfg,
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
        )
        .await
        .is_none()
    );
}

#[test]
fn in_flight_cancel_registry_cancels_matching_request_id() {
    let registry = InFlightCancels::default();
    let (k1, rx1) = registry.register(&json!(7));
    let (k2, rx2) = registry.register(&json!("req-a"));

    assert!(!*rx1.borrow());
    assert!(!*rx2.borrow());
    assert!(!registry.cancel(&json!(999)));
    assert!(registry.cancel(&json!(7)));
    assert!(*rx1.borrow());
    assert!(!*rx2.borrow());

    registry.remove(&k1);
    assert!(!registry.cancel(&json!(7)));

    registry.cancel_all();
    assert!(*rx2.borrow());
    registry.remove(&k2);
}

/// Option values reach the worker CLI as arguments of their own, so one that looks like a flag
/// would be parsed as one and could smuggle in `--file`, `--dir` and the like.
#[test]
fn flag_like_values_are_rejected_on_every_run_tool() {
    let mut cfg = AppConfig::default();
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();
    let smuggled = "--file=/outside/.env";

    for field in ["model", "cli_agent", "variant", "session_id", "files"] {
        let value = if field == "files" {
            json!([smuggled])
        } else {
            json!(smuggled)
        };

        let mut agent = json!({ "backend": "opencode", "prompt": "hi", "cwd": cwd });
        agent[field] = value.clone();
        let err = prepare_run(&cfg, "run_agent", agent.clone()).err().unwrap();
        assert!(err.contains(field) && err.contains("'-'"), "{field}: {err}");

        let err = prepare_run(&cfg, "run_parallel", json!({ "tasks": [agent] }))
            .err()
            .unwrap();
        assert!(err.contains(field) && err.contains("Task 1"), "{err}");

        let mut chain = json!({
            "steps": [{ "backend": "opencode" }, { "backend": "opencode" }],
            "prompt": "hi",
            "cwd": cwd,
        });
        match field {
            "session_id" => continue,
            "files" => chain["files"] = value,
            _ => chain["steps"][1][field] = value,
        }
        let err = prepare_run(&cfg, "run_chain", chain).err().unwrap();
        assert!(err.contains(field) && err.contains("'-'"), "{field}: {err}");
    }

    // A value that comes from a role (which a cloned project may define) is checked too.
    cfg.agents.insert(
        "smuggler".to_string(),
        toml::from_str(&format!(
            "backend = \"opencode\"\nvariant = \"{smuggled}\"\n"
        ))
        .unwrap(),
    );
    for (tool, args) in [
        (
            "run_agent",
            json!({ "agent": "smuggler", "prompt": "hi", "cwd": cwd }),
        ),
        (
            "run_chain",
            json!({ "steps": [{ "agent": "smuggler" }], "prompt": "hi", "cwd": cwd }),
        ),
    ] {
        let err = prepare_run(&cfg, tool, args).err().unwrap();
        assert!(err.contains("variant"), "{tool}: {err}");
    }
}

#[tokio::test]
async fn worktree_tools_follow_the_mcp_policy() {
    async fn call(cfg: &AppConfig, tool: &str, args: Value) -> String {
        let response = handle_jsonrpc_message(
            cfg,
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            }),
        )
        .await
        .unwrap();
        assert_eq!(response["result"]["isError"], true, "{response}");
        response["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    }
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();
    let args = json!({ "cwd": cwd, "worktree_path": "wt-0000000000" });

    // No restriction in the way: the unknown worktree itself is the error.
    let mut cfg = AppConfig::default();
    for tool in ["apply_worktree", "discard_worktree"] {
        let err = call(&cfg, tool, args.clone()).await;
        assert!(err.contains("wt-0000000000"), "{tool}: {err}");
        let err = call(&cfg, tool, json!({ "cwd": cwd })).await;
        assert!(err.contains("worktree_path"), "{tool}: {err}");
    }

    // `require_worktree` promises that MCP calls leave the checkout alone.
    cfg.mcp.require_worktree = true;
    let err = call(&cfg, "apply_worktree", args.clone()).await;
    assert!(err.contains("require_worktree"), "{err}");
    let err = call(&cfg, "discard_worktree", args.clone()).await;
    assert!(!err.contains("require_worktree"), "{err}");

    cfg.mcp.require_worktree = false;
    cfg.mcp.max_permission = PermissionMode::ReadOnly;
    for tool in ["apply_worktree", "discard_worktree"] {
        let err = call(&cfg, tool, args.clone()).await;
        assert!(err.contains("max_permission"), "{tool}: {err}");
    }

    cfg.mcp.max_permission = PermissionMode::SafeEdit;
    let elsewhere = tempfile::tempdir().unwrap();
    cfg.mcp.allowed_roots = vec![elsewhere.path().to_path_buf()];
    for tool in ["apply_worktree", "discard_worktree"] {
        let err = call(&cfg, tool, args.clone()).await;
        assert!(err.contains("allowed_roots"), "{tool}: {err}");
    }
}
