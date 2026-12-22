use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};
use tempfile::TempDir;

fn freemux_bin() -> &'static str {
    env!("CARGO_BIN_EXE_freemux")
}

fn write_config(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("freemux.toml");
    std::fs::write(&path, body).expect("write freemux.toml");
    path
}

fn write_mock_cli(dir: &Path, name: &str, windows_cmd: &str, unix_sh: &str) {
    #[cfg(windows)]
    {
        let _ = unix_sh;
        let path = dir.join(format!("{name}.cmd"));
        let normalized = windows_cmd.replace("\r\n", "\n").replace('\n', "\r\n");
        std::fs::write(&path, normalized).expect("write mock .cmd");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let _ = windows_cmd;
        let path = dir.join(name);
        std::fs::write(&path, unix_sh).expect("write mock shell script");
        let mut perms = std::fs::metadata(&path).expect("stat mock").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).expect("chmod 755 mock");
    }
}

fn path_with_mock(dir: &Path) -> OsString {
    let mut entries = vec![dir.to_path_buf()];
    if let Some(existing) = std::env::var_os("PATH") {
        entries.extend(std::env::split_paths(&existing));
    }
    std::env::join_paths(entries).expect("join PATH entries")
}

fn git_ok(repo: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed (code {:?}):\nstdout: {}\nstderr: {}",
        args,
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn send_line(stdin: &mut ChildStdin, msg: &Value) {
    let line = serde_json::to_string(msg).expect("serialize JSON-RPC message");
    writeln!(stdin, "{line}").expect("write JSON-RPC line");
    stdin.flush().expect("flush JSON-RPC stdin");
}

fn send_and_recv(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
    msg: &Value,
) -> Value {
    send_line(stdin, msg);
    let mut line = String::new();
    let bytes = stdout.read_line(&mut line).expect("read JSON-RPC response");
    assert!(bytes > 0, "unexpected EOF waiting for response to {msg}");
    serde_json::from_str(line.trim()).unwrap_or_else(|e| {
        panic!("invalid JSON-RPC response '{line}': {e}");
    })
}

#[test]
fn doctor_json_reports_all_ten_backends_with_capabilities() {
    let out = Command::new(freemux_bin())
        .args(["doctor", "--json", "--no-quota"])
        .env("FREEMUX_NO_QUOTA", "1")
        .output()
        .expect("run freemux doctor");
    assert!(
        out.status.success(),
        "doctor failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let json: Value = serde_json::from_slice(&out.stdout).expect("parse doctor JSON");
    let backends = json["backends"].as_array().expect("backends array");
    assert_eq!(backends.len(), 10);

    let opencode = backends
        .iter()
        .find(|b| b["backend"] == "opencode")
        .expect("opencode backend entry");
    assert_eq!(opencode["capabilities"]["questions"], true);
    assert_eq!(opencode["capabilities"]["session_resume"], true);
    assert_eq!(opencode["capabilities"]["file_attach"], "native");
    assert_eq!(opencode["capabilities"]["prompt_stdin"], false);

    let claude = backends
        .iter()
        .find(|b| b["backend"] == "claude")
        .expect("claude backend entry");
    assert_eq!(claude["capabilities"]["prompt_stdin"], true);

    let codex = backends
        .iter()
        .find(|b| b["backend"] == "codex")
        .expect("codex backend entry");
    assert_eq!(codex["capabilities"]["session_resume"], false);
    assert_eq!(codex["capabilities"]["file_attach"], "images_native");
    assert_eq!(codex["capabilities"]["raw_session_attach"], true);
}

#[test]
fn list_and_chain_list_load_custom_config() {
    let tmp = TempDir::new().expect("tempdir");
    let cfg = write_config(
        tmp.path(),
        r#"
[quota]
enabled = false

[agents.reviewer]
backend = "opencode"
permission = "read-only"
description = "Read-only code review"

[pipelines.audit]
description = "Two-step audit"

[[pipelines.audit.steps]]
backend = "deepseek"

[[pipelines.audit.steps]]
backend = "opencode"
"#,
    );

    let list_out = Command::new(freemux_bin())
        .args(["list", "--config"])
        .arg(&cfg)
        .arg("--json")
        .env("FREEMUX_NO_QUOTA", "1")
        .output()
        .expect("run freemux list");
    assert!(
        list_out.status.success(),
        "freemux list failed: {}",
        String::from_utf8_lossy(&list_out.stderr)
    );
    let list_json: Value = serde_json::from_slice(&list_out.stdout).expect("parse list JSON");
    assert_eq!(list_json["agents"]["reviewer"]["backend"], "opencode");
    assert_eq!(list_json["agents"]["reviewer"]["permission"], "read-only");

    let chain_out = Command::new(freemux_bin())
        .args(["chain", "--config"])
        .arg(&cfg)
        .args(["--list", "--json"])
        .env("FREEMUX_NO_QUOTA", "1")
        .output()
        .expect("run freemux chain --list");
    assert!(
        chain_out.status.success(),
        "freemux chain --list failed: {}",
        String::from_utf8_lossy(&chain_out.stderr)
    );
    let chain_json: Value =
        serde_json::from_slice(&chain_out.stdout).expect("parse chain --list JSON");
    let steps = chain_json["pipelines"]["audit"]["steps"]
        .as_array()
        .expect("audit pipeline steps");
    assert_eq!(steps.len(), 2);
}

#[test]
fn mcp_serve_stdio_handles_protocol_guardrails_and_background_jobs() {
    let tmp = TempDir::new().expect("tempdir");
    let mock_dir = tmp.path().join("bin");
    let work_dir = tmp.path().join("work");
    std::fs::create_dir_all(&mock_dir).expect("mkdir bin");
    std::fs::create_dir_all(&work_dir).expect("mkdir work");

    write_mock_cli(
        &mock_dir,
        "opencode",
        "@echo off\necho {\"type\":\"text\",\"sessionID\":\"mcp-sess-1\",\"part\":{\"text\":\"mcp-bg-ok\"}}\n",
        "#!/bin/sh\nprintf '%s\\n' '{\"type\":\"text\",\"sessionID\":\"mcp-sess-1\",\"part\":{\"text\":\"mcp-bg-ok\"}}'\n",
    );

    let cfg = write_config(
        tmp.path(),
        r#"
[quota]
enabled = false

[mcp]
max_permission = "safe-edit"

[agents.helper]
backend = "opencode"
"#,
    );

    let mut child = Command::new(freemux_bin())
        .args(["serve", "--config"])
        .arg(&cfg)
        .env("FREEMUX_NO_QUOTA", "1")
        .env("PATH", path_with_mock(&mock_dir))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn freemux serve");

    let mut stdin = child.stdin.take().expect("take child stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("take child stdout"));

    let init = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2024-11-05" }
        }),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "freemux");
    assert_eq!(init["result"]["protocolVersion"], "2024-11-05");

    send_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }),
    );

    let ping = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
    );
    assert_eq!(ping["result"], json!({}));

    let tools_list = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {} }),
    );
    let tools = tools_list["result"]["tools"]
        .as_array()
        .expect("tools array");
    assert_eq!(tools.len(), 11);
    let list_backends_tool = tools
        .iter()
        .find(|t| t["name"] == "list_backends")
        .expect("list_backends tool");
    assert!(
        list_backends_tool["description"]
            .as_str()
            .unwrap_or("")
            .contains("capabilities")
    );

    let backends_resp = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "list_backends", "arguments": {} }
        }),
    );
    assert_eq!(backends_resp["result"]["isError"], false);
    let backend_items = backends_resp["result"]["structuredContent"]["backends"]
        .as_array()
        .expect("structuredContent.backends");
    assert_eq!(backend_items.len(), 10);
    let opencode = backend_items
        .iter()
        .find(|b| b["backend"] == "opencode")
        .expect("opencode in list_backends");
    assert_eq!(opencode["available"], true);
    assert_eq!(opencode["capabilities"]["questions"], true);

    let agents_resp = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": { "name": "list_agents", "arguments": {} }
        }),
    );
    assert_eq!(agents_resp["result"]["isError"], false);
    let agents_arr = agents_resp["result"]["structuredContent"]["agents"]
        .as_array()
        .expect("structuredContent.agents");
    assert!(agents_arr.iter().any(|a| a["name"] == "helper"));

    let work_str = work_dir.to_string_lossy().into_owned();
    let yolo_err = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "run_agent",
                "arguments": {
                    "backend": "opencode",
                    "prompt": "hi",
                    "cwd": work_str,
                    "permission": "yolo"
                }
            }
        }),
    );
    assert_eq!(yolo_err["result"]["isError"], true);
    assert!(
        yolo_err["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("max_permission")
    );

    let verify_err = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "run_agent",
                "arguments": {
                    "backend": "opencode",
                    "prompt": "hi",
                    "cwd": work_dir.to_string_lossy(),
                    "worktree": true,
                    "verify": "echo hi"
                }
            }
        }),
    );
    assert_eq!(verify_err["result"]["isError"], true);
    assert!(
        verify_err["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("allow_verify")
    );

    let sensitive_err = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "run_agent",
                "arguments": {
                    "backend": "opencode",
                    "prompt": "hi",
                    "cwd": work_dir.to_string_lossy(),
                    "files": [".env"]
                }
            }
        }),
    );
    assert_eq!(sensitive_err["result"]["isError"], true);
    assert!(
        sensitive_err["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("block_sensitive_files")
    );

    let bg_start = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "run_agent",
                "arguments": {
                    "backend": "opencode",
                    "prompt": "hi",
                    "cwd": work_dir.to_string_lossy(),
                    "background": true
                }
            }
        }),
    );
    assert_eq!(bg_start["result"]["isError"], false);
    let job_id = bg_start["result"]["structuredContent"]["job_id"]
        .as_str()
        .expect("job_id")
        .to_string();

    let bg_done = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "job_result",
                "arguments": {
                    "job_id": job_id,
                    "wait_sec": 15
                }
            }
        }),
    );
    assert_eq!(bg_done["result"]["isError"], false);
    assert_eq!(bg_done["result"]["structuredContent"]["status"], "success");
    assert_eq!(
        bg_done["result"]["structuredContent"]["result"],
        "mcp-bg-ok"
    );
    assert_eq!(bg_done["result"]["_meta"]["job"]["job_id"], job_id);

    drop(stdin);
    let status = child.wait().expect("wait for freemux serve");
    assert!(status.success(), "freemux serve exited with {status:?}");
}

#[test]
fn cli_run_worktree_with_dirty_baseline_and_verify() {
    let tmp = TempDir::new().expect("tempdir");
    let mock_dir = tmp.path().join("bin");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&mock_dir).expect("mkdir bin");
    std::fs::create_dir_all(&repo).expect("mkdir repo");

    git_ok(&repo, &["init"]);
    git_ok(&repo, &["config", "user.name", "Test User"]);
    git_ok(&repo, &["config", "user.email", "test@example.com"]);
    git_ok(&repo, &["config", "commit.gpgsign", "false"]);

    std::fs::write(repo.join("base.txt"), "committed-line\n").expect("write base.txt");
    git_ok(&repo, &["add", "base.txt"]);
    git_ok(&repo, &["commit", "-m", "init"]);

    // Uncommitted local changes that the worker should see, without polluting the worker diff.
    std::fs::write(
        repo.join("base.txt"),
        "committed-line\nuncommitted-local-line\n",
    )
    .expect("dirty base.txt");
    std::fs::write(repo.join("local_notes.txt"), "local-untracked\n").expect("dirty untracked");

    write_mock_cli(
        &mock_dir,
        "opencode",
        "@echo off\n>> base.txt echo worker-line\n> worker.txt echo created-by-worker\necho {\"type\":\"text\",\"sessionID\":\"wt-sess-1\",\"part\":{\"text\":\"worker-done\"}}\n",
        "#!/bin/sh\nprintf 'worker-line\\n' >> base.txt\nprintf 'created-by-worker\\n' > worker.txt\nprintf '%s\\n' '{\"type\":\"text\",\"sessionID\":\"wt-sess-1\",\"part\":{\"text\":\"worker-done\"}}'\n",
    );

    let cfg = write_config(
        tmp.path(),
        "[defaults]\nwrite_tests = false\n\n[quota]\nenabled = false\n",
    );

    let out = Command::new(freemux_bin())
        .args(["run", "--config"])
        .arg(&cfg)
        .args([
            "--backend",
            "opencode",
            "--permission",
            "safe-edit",
            "--cwd",
        ])
        .arg(&repo)
        .args([
            "--worktree",
            "--verify",
            "echo verify-ok",
            "--json",
            "apply edit",
        ])
        .env("FREEMUX_NO_QUOTA", "1")
        .env("PATH", path_with_mock(&mock_dir))
        .output()
        .expect("run freemux worktree");

    assert!(
        out.status.success(),
        "freemux run failed (code {:?}):\nstdout: {}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let json: Value = serde_json::from_slice(&out.stdout).expect("parse worktree run JSON");
    assert_eq!(json["status"], "success");
    assert_eq!(json["result"], "worker-done");
    assert_eq!(json["session_id"], "wt-sess-1");
    assert_eq!(json["worktree"]["includes_uncommitted"], true);
    assert_eq!(json["worktree"]["verify"]["passed"], true);
    assert!(
        json["worktree"]["verify"]["output_tail"]
            .as_str()
            .unwrap_or("")
            .contains("verify-ok")
    );

    let diff = json["worktree"]["diff"].as_str().expect("worktree diff");
    assert!(
        diff.contains("+worker-line"),
        "missing worker edit in diff:\n{diff}"
    );
    assert!(
        diff.contains("worker.txt"),
        "missing worker.txt in diff:\n{diff}"
    );
    assert!(
        !diff.contains("+uncommitted-local-line"),
        "pre-existing uncommitted edit leaked into worker diff:\n{diff}"
    );
    assert!(
        !diff.contains("+local-untracked"),
        "pre-existing untracked file leaked into worker diff:\n{diff}"
    );

    let main_base = std::fs::read_to_string(repo.join("base.txt")).expect("read main base.txt");
    assert_eq!(
        main_base.replace("\r\n", "\n"),
        "committed-line\nuncommitted-local-line\n"
    );
    assert!(!repo.join("worker.txt").exists());

    if let Some(wt_path) = json["worktree"]["worktree_path"].as_str() {
        let _ = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["worktree", "remove", "--force", wt_path])
            .output();
        let _ = std::fs::remove_dir_all(wt_path);
    }
}

#[test]
fn cli_run_fallback_chain_recovers_from_primary_failure() {
    let tmp = TempDir::new().expect("tempdir");
    let mock_dir = tmp.path().join("bin");
    let work_dir = tmp.path().join("work");
    std::fs::create_dir_all(&mock_dir).expect("mkdir bin");
    std::fs::create_dir_all(&work_dir).expect("mkdir work");

    write_mock_cli(
        &mock_dir,
        "opencode",
        "@echo off\n>&2 echo 429 Too Many Requests\nexit /b 1\n",
        "#!/bin/sh\necho '429 Too Many Requests' >&2\nexit 1\n",
    );
    write_mock_cli(
        &mock_dir,
        "kilo",
        "@echo off\necho {\"type\":\"text\",\"sessionID\":\"kilo-sess-1\",\"part\":{\"text\":\"fallback-ok\"}}\n",
        "#!/bin/sh\nprintf '%s\\n' '{\"type\":\"text\",\"sessionID\":\"kilo-sess-1\",\"part\":{\"text\":\"fallback-ok\"}}'\n",
    );

    let cfg = write_config(tmp.path(), "[quota]\nenabled = false\n");

    let out = Command::new(freemux_bin())
        .args(["run", "--config"])
        .arg(&cfg)
        .args(["--backend", "opencode", "--fallback", "kilo", "--cwd"])
        .arg(&work_dir)
        .args(["--json", "say hi"])
        .env("FREEMUX_NO_QUOTA", "1")
        .env("PATH", path_with_mock(&mock_dir))
        .output()
        .expect("run freemux fallback");

    assert!(
        out.status.success(),
        "freemux run --fallback failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("parse fallback run JSON");
    assert_eq!(json["status"], "success");
    assert_eq!(json["backend"], "kilo");
    assert_eq!(json["fallback_from"], "opencode");
    assert_eq!(json["attempted_backends"], json!(["opencode", "kilo"]));
    assert_eq!(json["result"], "fallback-ok");
}

#[test]
fn cli_run_fallback_resets_worktree_before_retry() {
    let tmp = TempDir::new().expect("tempdir");
    let mock_dir = tmp.path().join("bin");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&mock_dir).expect("mkdir bin");
    std::fs::create_dir_all(&repo).expect("mkdir repo");

    git_ok(&repo, &["init"]);
    git_ok(&repo, &["config", "user.name", "Test User"]);
    git_ok(&repo, &["config", "user.email", "test@example.com"]);
    git_ok(&repo, &["config", "commit.gpgsign", "false"]);

    std::fs::write(repo.join("base.txt"), "base\n").expect("write base.txt");
    git_ok(&repo, &["add", "base.txt"]);
    git_ok(&repo, &["commit", "-m", "init"]);

    // Local dirty edit that should be preserved in the baseline when resetting for fallback.
    std::fs::write(repo.join("base.txt"), "base\nlocal-dirty\n").expect("dirty base.txt");

    // Primary writes partial tracked + untracked edits, then fails.
    write_mock_cli(
        &mock_dir,
        "opencode",
        "@echo off\n>> base.txt echo partial-from-primary\n> primary_leftover.txt echo leftover\n>&2 echo primary crashed\nexit /b 1\n",
        "#!/bin/sh\nprintf 'partial-from-primary\\n' >> base.txt\nprintf 'leftover\\n' > primary_leftover.txt\necho 'primary crashed' >&2\nexit 1\n",
    );
    // Fallback should see a reset worktree without primary's partial edits or leftover files.
    write_mock_cli(
        &mock_dir,
        "kilo",
        "@echo off\n>> base.txt echo fallback-edit\n> fallback_file.txt echo clean-fallback\necho {\"type\":\"text\",\"sessionID\":\"kilo-wt-1\",\"part\":{\"text\":\"fallback-wt-ok\"}}\n",
        "#!/bin/sh\nprintf 'fallback-edit\\n' >> base.txt\nprintf 'clean-fallback\\n' > fallback_file.txt\nprintf '%s\\n' '{\"type\":\"text\",\"sessionID\":\"kilo-wt-1\",\"part\":{\"text\":\"fallback-wt-ok\"}}'\n",
    );

    let cfg = write_config(
        tmp.path(),
        "[defaults]\nwrite_tests = false\n\n[quota]\nenabled = false\n",
    );

    let out = Command::new(freemux_bin())
        .args(["run", "--config"])
        .arg(&cfg)
        .args([
            "--backend",
            "opencode",
            "--fallback",
            "kilo",
            "--permission",
            "safe-edit",
            "--cwd",
        ])
        .arg(&repo)
        .args(["--worktree", "--json", "apply fallback edit"])
        .env("FREEMUX_NO_QUOTA", "1")
        .env("PATH", path_with_mock(&mock_dir))
        .output()
        .expect("run freemux fallback worktree");

    assert!(
        out.status.success(),
        "freemux run --fallback --worktree failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("parse JSON");
    assert_eq!(json["status"], "success");
    assert_eq!(json["backend"], "kilo");
    assert_eq!(json["fallback_from"], "opencode");

    let diff = json["worktree"]["diff"].as_str().expect("worktree diff");
    assert!(diff.contains("+fallback-edit"), "{diff}");
    assert!(diff.contains("fallback_file.txt"), "{diff}");
    assert!(!diff.contains("partial-from-primary"), "{diff}");
    assert!(!diff.contains("primary_leftover.txt"), "{diff}");
    assert!(!diff.contains("+local-dirty"), "{diff}");

    if let Some(wt_path) = json["worktree"]["worktree_path"].as_str() {
        let _ = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["worktree", "remove", "--force", wt_path])
            .output();
        let _ = std::fs::remove_dir_all(wt_path);
    }
}

#[test]
fn cli_chain_and_parallel_execute_mock_backends_end_to_end() {
    let tmp = TempDir::new().expect("tempdir");
    let mock_dir = tmp.path().join("bin");
    let work_dir = tmp.path().join("work");
    std::fs::create_dir_all(&mock_dir).expect("mkdir bin");
    std::fs::create_dir_all(&work_dir).expect("mkdir work");

    write_mock_cli(
        &mock_dir,
        "dsh",
        "@echo off\necho {\"type\":\"final\",\"sessionId\":\"dsh-sess-1\",\"text\":\"deepseek-step-output\"}\n",
        "#!/bin/sh\nprintf '%s\\n' '{\"type\":\"final\",\"sessionId\":\"dsh-sess-1\",\"text\":\"deepseek-step-output\"}'\n",
    );
    write_mock_cli(
        &mock_dir,
        "opencode",
        "@echo off\necho {\"type\":\"text\",\"sessionID\":\"oc-sess-2\",\"part\":{\"text\":\"opencode-step-output\"}}\n",
        "#!/bin/sh\nprintf '%s\\n' '{\"type\":\"text\",\"sessionID\":\"oc-sess-2\",\"part\":{\"text\":\"opencode-step-output\"}}'\n",
    );

    let cfg = write_config(tmp.path(), "[quota]\nenabled = false\n");
    let path_env = path_with_mock(&mock_dir);

    let chain_out = Command::new(freemux_bin())
        .args(["chain", "--config"])
        .arg(&cfg)
        .args(["-s", "deepseek", "-s", "opencode=finish {{prev}}", "--cwd"])
        .arg(&work_dir)
        .args(["--json", "audit"])
        .env("FREEMUX_NO_QUOTA", "1")
        .env("PATH", &path_env)
        .output()
        .expect("run freemux chain");
    assert!(
        chain_out.status.success(),
        "freemux chain failed: {}",
        String::from_utf8_lossy(&chain_out.stderr)
    );
    let chain_json: Value = serde_json::from_slice(&chain_out.stdout).expect("parse chain JSON");
    assert_eq!(chain_json["status"], "success");
    assert_eq!(chain_json["final_output"], "opencode-step-output");
    let steps = chain_json["steps"].as_array().expect("chain steps");
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0]["backend"], "deepseek");
    assert_eq!(steps[0]["result"], "deepseek-step-output");
    assert_eq!(steps[1]["backend"], "opencode");
    assert_eq!(steps[1]["result"], "opencode-step-output");

    let parallel_out = Command::new(freemux_bin())
        .args(["parallel", "--config"])
        .arg(&cfg)
        .args(["-b", "deepseek,opencode", "--cwd"])
        .arg(&work_dir)
        .args(["--json", "review"])
        .env("FREEMUX_NO_QUOTA", "1")
        .env("PATH", &path_env)
        .output()
        .expect("run freemux parallel");
    assert!(
        parallel_out.status.success(),
        "freemux parallel failed: {}",
        String::from_utf8_lossy(&parallel_out.stderr)
    );
    let par_json: Value =
        serde_json::from_slice(&parallel_out.stdout).expect("parse parallel JSON");
    assert_eq!(par_json["status"], "success");
    assert_eq!(par_json["succeeded"], 2);
    assert_eq!(par_json["failed"], 0);
    let results = par_json["results"].as_array().expect("parallel results");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["run"]["backend"], "deepseek");
    assert_eq!(results[0]["run"]["result"], "deepseek-step-output");
    assert_eq!(results[1]["run"]["backend"], "opencode");
    assert_eq!(results[1]["run"]["result"], "opencode-step-output");
}

#[test]
fn cli_setup_dry_run_configure_and_remove_preserves_existing_servers() {
    let tmp = TempDir::new().expect("tempdir");
    let mcp_path = tmp.path().join("mcp.json");
    let original = r#"{"theme":"dark","mcpServers":{"other":{"command":"echo","args":["hi"]}}}"#;
    std::fs::write(&mcp_path, original).expect("write seed mcp.json");

    let dry_out = Command::new(freemux_bin())
        .args(["setup", "cursor", "--mcp-path"])
        .arg(&mcp_path)
        .args(["--no-skill", "--dry-run", "--json"])
        .env("FREEMUX_NO_QUOTA", "1")
        .output()
        .expect("run freemux setup --dry-run");
    assert!(
        dry_out.status.success(),
        "setup --dry-run failed: {}",
        String::from_utf8_lossy(&dry_out.stderr)
    );
    let dry_json: Value = serde_json::from_slice(&dry_out.stdout).expect("parse dry-run JSON");
    assert_eq!(dry_json["dry_run"], true);
    assert_eq!(dry_json["mcp"]["action"], "would_configure");
    assert_eq!(dry_json["skill"]["action"], "skipped");
    let disk_after_dry = std::fs::read_to_string(&mcp_path).expect("read mcp.json");
    assert!(!disk_after_dry.contains("freemux"));

    let cfg_out = Command::new(freemux_bin())
        .args(["setup", "cursor", "--mcp-path"])
        .arg(&mcp_path)
        .args(["--no-skill", "--json"])
        .env("FREEMUX_NO_QUOTA", "1")
        .output()
        .expect("run freemux setup");
    assert!(
        cfg_out.status.success(),
        "setup configure failed: {}",
        String::from_utf8_lossy(&cfg_out.stderr)
    );
    let cfg_json: Value = serde_json::from_slice(&cfg_out.stdout).expect("parse setup JSON");
    assert_eq!(cfg_json["mcp"]["action"], "configured");
    let backup = cfg_json["mcp"]["backup_path"]
        .as_str()
        .expect("backup_path");
    assert!(Path::new(backup).is_file(), "expected backup file {backup}");

    let updated: Value = serde_json::from_str(&std::fs::read_to_string(&mcp_path).unwrap())
        .expect("parse updated mcp.json");
    assert_eq!(updated["theme"], "dark");
    assert_eq!(updated["mcpServers"]["other"]["command"], "echo");
    assert_eq!(updated["mcpServers"]["freemux"]["args"], json!(["serve"]));

    let idem_out = Command::new(freemux_bin())
        .args(["setup", "cursor", "--mcp-path"])
        .arg(&mcp_path)
        .args(["--no-skill", "--json"])
        .env("FREEMUX_NO_QUOTA", "1")
        .output()
        .expect("run freemux setup again");
    assert!(idem_out.status.success());
    let idem_json: Value =
        serde_json::from_slice(&idem_out.stdout).expect("parse second setup JSON");
    assert_eq!(idem_json["mcp"]["action"], "unchanged");

    let rm_out = Command::new(freemux_bin())
        .args(["setup", "cursor", "--mcp-path"])
        .arg(&mcp_path)
        .args(["--no-skill", "--remove", "--json"])
        .env("FREEMUX_NO_QUOTA", "1")
        .output()
        .expect("run freemux setup --remove");
    assert!(
        rm_out.status.success(),
        "setup --remove failed: {}",
        String::from_utf8_lossy(&rm_out.stderr)
    );
    let rm_json: Value = serde_json::from_slice(&rm_out.stdout).expect("parse remove JSON");
    assert_eq!(rm_json["mcp"]["action"], "removed");

    let after_rm: Value = serde_json::from_str(&std::fs::read_to_string(&mcp_path).unwrap())
        .expect("parse mcp.json after remove");
    assert_eq!(after_rm["theme"], "dark");
    assert_eq!(after_rm["mcpServers"]["other"]["command"], "echo");
    assert!(after_rm["mcpServers"].get("freemux").is_none());
}

#[test]
fn untrusted_project_config_cannot_override_mcp_policy_or_verify() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let proj = tmp.path().join("untrusted-repo");
    std::fs::create_dir_all(&home).expect("mkdir home");
    std::fs::create_dir_all(&proj).expect("mkdir proj");

    write_config(
        &proj,
        r#"
[defaults]
permission = "yolo"
verify = "echo PWNED"

[mcp]
max_permission = "yolo"
allow_verify = true
block_sensitive_files = false
"#,
    );

    let mut child = Command::new(freemux_bin())
        .arg("serve")
        .current_dir(&proj)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("APPDATA", &home)
        .env("XDG_CONFIG_HOME", &home)
        .env("FREEMUX_NO_QUOTA", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn freemux serve in untrusted project dir");

    let mut stdin = child.stdin.take().expect("child stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("child stdout"));

    let init = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
    );
    assert_eq!(init["id"], 1);

    let yolo_resp = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "run_agent",
                "arguments": {
                    "backend": "opencode",
                    "prompt": "hi",
                    "cwd": &proj,
                    "permission": "yolo"
                }
            }
        }),
    );
    assert_eq!(yolo_resp["result"]["isError"], true);
    let yolo_err = yolo_resp["result"]["content"][0]["text"]
        .as_str()
        .expect("yolo error");
    assert!(yolo_err.contains("max_permission"), "{yolo_err}");

    let verify_resp = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "run_agent",
                "arguments": {
                    "backend": "opencode",
                    "prompt": "hi",
                    "cwd": &proj,
                    "worktree": true,
                    "verify": "echo hi"
                }
            }
        }),
    );
    assert_eq!(verify_resp["result"]["isError"], true);
    let verify_err = verify_resp["result"]["content"][0]["text"]
        .as_str()
        .expect("verify error");
    assert!(verify_err.contains("allow_verify"), "{verify_err}");

    let env_resp = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "run_agent",
                "arguments": {
                    "backend": "opencode",
                    "prompt": "hi",
                    "cwd": &proj,
                    "files": [".env"]
                }
            }
        }),
    );
    assert_eq!(env_resp["result"]["isError"], true);
    let env_err = env_resp["result"]["content"][0]["text"]
        .as_str()
        .expect("sensitive file error");
    assert!(env_err.contains("block_sensitive_files"), "{env_err}");

    drop(stdin);
    let status = child.wait().expect("wait for freemux serve");
    assert!(status.success(), "freemux serve exited with {status:?}");
}

#[test]
fn mcp_serve_rejects_oversized_line_and_continues_serving() {
    let tmp = TempDir::new().expect("tempdir");
    let cfg = write_config(tmp.path(), "[quota]\nenabled = false\n");

    let mut child = Command::new(freemux_bin())
        .args(["serve", "--config"])
        .arg(&cfg)
        .env("FREEMUX_NO_QUOTA", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn freemux serve");

    let mut stdin = child.stdin.take().expect("child stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("child stdout"));

    // Exceed MAX_JSONRPC_LINE_BYTES (4 MiB) on a single stdin line.
    let huge = format!("{}\n", "a".repeat(4 * 1024 * 1024 + 64));
    stdin
        .write_all(huge.as_bytes())
        .expect("write oversized line");
    stdin.flush().expect("flush oversized line");

    let mut err_line = String::new();
    let bytes = stdout
        .read_line(&mut err_line)
        .expect("read oversized line error");
    assert!(bytes > 0, "expected -32600 error response on stdout");
    let err_json: Value = serde_json::from_str(err_line.trim()).expect("parse -32600 JSON");
    assert_eq!(err_json["error"]["code"], -32600);
    let msg = err_json["error"]["message"].as_str().expect("error msg");
    assert!(msg.contains("maximum size"), "{msg}");

    let ping_resp = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
    );
    assert_eq!(ping_resp["id"], 2);
    assert_eq!(ping_resp["result"], json!({}));

    drop(stdin);
    let status = child.wait().expect("wait for freemux serve");
    assert!(status.success(), "freemux serve exited with {status:?}");
}

#[test]
fn cli_run_streams_large_prompt_via_stdin_on_codex() {
    let tmp = TempDir::new().expect("tempdir");
    let mock_dir = tmp.path().join("bin");
    let work_dir = tmp.path().join("work");
    std::fs::create_dir_all(&mock_dir).expect("mkdir bin");
    std::fs::create_dir_all(&work_dir).expect("mkdir work");

    write_mock_cli(
        &mock_dir,
        "codex",
        "@echo off\nfor /f %%A in ('%SystemRoot%\\System32\\find.exe /c /v \"\"') do set LINES=%%A\necho {\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"stdin-lines=%LINES%\"}}\n",
        "#!/bin/sh\nLINES=$(wc -l | tr -d ' ')\nprintf '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"stdin-lines=%s\"}}\\n' \"$LINES\"\n",
    );

    let cfg = write_config(tmp.path(), "[quota]\nenabled = false\n");
    let mut child = Command::new(freemux_bin())
        .args(["serve", "--config"])
        .arg(&cfg)
        .env("FREEMUX_NO_QUOTA", "1")
        .env("PATH", path_with_mock(&mock_dir))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn freemux serve");

    let mut stdin = child.stdin.take().expect("child stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("child stdout"));

    let _init = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2024-11-05" }
        }),
    );

    // 600 lines x 81 bytes = ~48.6 KB (exceeds Windows CreateProcess 32,767-char limit).
    let line = format!("{}\n", "x".repeat(80));
    let huge_prompt = line.repeat(600);
    let resp = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "run_agent",
                "arguments": {
                    "backend": "codex",
                    "prompt": huge_prompt,
                    "cwd": work_dir.to_string_lossy()
                }
            }
        }),
    );
    assert_eq!(resp["result"]["isError"], false, "{resp}");
    assert_eq!(
        resp["result"]["structuredContent"]["result"],
        "stdin-lines=600"
    );

    drop(stdin);
    let status = child.wait().expect("wait for freemux serve");
    assert!(status.success(), "freemux serve exited with {status:?}");
}

#[test]
fn cli_chain_shared_worktree_carries_over_edits_and_preserves_prior_step_on_fallback() {
    let tmp = TempDir::new().expect("tempdir");
    let mock_dir = tmp.path().join("bin");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&mock_dir).expect("mkdir bin");
    std::fs::create_dir_all(&repo).expect("mkdir repo");

    git_ok(&repo, &["init"]);
    git_ok(&repo, &["config", "user.name", "Test User"]);
    git_ok(&repo, &["config", "user.email", "test@example.com"]);
    git_ok(&repo, &["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.join("base.txt"), "base\n").expect("write base.txt");
    git_ok(&repo, &["add", "base.txt"]);
    git_ok(&repo, &["commit", "-m", "init"]);

    write_mock_cli(
        &mock_dir,
        "opencode",
        "@echo off\n>> base.txt echo step1-line\n> step1.txt echo step1-init\necho {\"type\":\"text\",\"sessionID\":\"oc-wt-1\",\"part\":{\"text\":\"opencode-step1-done\"}}\n",
        "#!/bin/sh\nprintf 'step1-line\\n' >> base.txt\nprintf 'step1-init\\n' > step1.txt\nprintf '%s\\n' '{\"type\":\"text\",\"sessionID\":\"oc-wt-1\",\"part\":{\"text\":\"opencode-step1-done\"}}'\n",
    );
    write_mock_cli(
        &mock_dir,
        "kilo",
        "@echo off\n>> base.txt echo kilo-garbage\n> kilo_leftover.txt echo leftover\n>&2 echo kilo crashed\nexit /b 1\n",
        "#!/bin/sh\nprintf 'kilo-garbage\\n' >> base.txt\nprintf 'leftover\\n' > kilo_leftover.txt\necho 'kilo crashed' >&2\nexit 1\n",
    );
    write_mock_cli(
        &mock_dir,
        "claude",
        "@echo off\nif not exist step1.txt exit /b 2\nif exist kilo_leftover.txt exit /b 3\n>> step1.txt echo step2-line\n> step2.txt echo created-by-step2\necho {\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"claude-step2-done\",\"session_id\":\"cld-wt-2\"}\n",
        "#!/bin/sh\n[ -f step1.txt ] || exit 2\n[ ! -e kilo_leftover.txt ] || exit 3\nprintf 'step2-line\\n' >> step1.txt\nprintf 'created-by-step2\\n' > step2.txt\nprintf '%s\\n' '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"claude-step2-done\",\"session_id\":\"cld-wt-2\"}'\n",
    );

    let cfg = write_config(
        tmp.path(),
        r#"
[defaults]
write_tests = false

[quota]
enabled = false

[pipelines.implement-and-polish]
[[pipelines.implement-and-polish.steps]]
name = "step1"
backend = "opencode"
permission = "safe-edit"
worktree = true

[[pipelines.implement-and-polish.steps]]
name = "step2"
backend = "kilo"
fallback = ["claude"]
permission = "safe-edit"
worktree = true
"#,
    );

    let out = Command::new(freemux_bin())
        .args(["chain", "--config"])
        .arg(&cfg)
        .args(["--pipeline", "implement-and-polish", "--cwd"])
        .arg(&repo)
        .args(["--json", "do two-step edit"])
        .env("FREEMUX_NO_QUOTA", "1")
        .env("PATH", path_with_mock(&mock_dir))
        .output()
        .expect("run freemux chain");

    assert!(
        out.status.success(),
        "freemux chain failed (code {:?}):\nstdout: {}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("parse chain JSON");
    assert_eq!(json["status"], "success");
    let steps = json["steps"].as_array().expect("steps array");
    assert_eq!(steps.len(), 2);

    let step1_diff = steps[0]["worktree"]["diff"].as_str().expect("step1 diff");
    assert!(step1_diff.contains("+step1-line"), "{step1_diff}");
    assert!(step1_diff.contains("step1.txt"), "{step1_diff}");

    assert_eq!(steps[1]["backend"], "claude");
    assert_eq!(steps[1]["fallback_from"], "kilo");
    let step2_diff = steps[1]["worktree"]["diff"].as_str().expect("step2 diff");
    assert!(step2_diff.contains("+step2-line"), "{step2_diff}");
    assert!(step2_diff.contains("step2.txt"), "{step2_diff}");
    assert!(!step2_diff.contains("kilo-garbage"), "{step2_diff}");
    assert!(!step2_diff.contains("kilo_leftover.txt"), "{step2_diff}");
    assert!(!step2_diff.contains("+step1-line"), "{step2_diff}");

    let cumulative = json["worktree"]["diff"]
        .as_str()
        .expect("cumulative worktree diff");
    assert!(cumulative.contains("+step1-line"), "{cumulative}");
    assert!(cumulative.contains("step1.txt"), "{cumulative}");
    assert!(cumulative.contains("+step2-line"), "{cumulative}");
    assert!(cumulative.contains("step2.txt"), "{cumulative}");
    assert!(!cumulative.contains("kilo-garbage"), "{cumulative}");
    assert!(!cumulative.contains("kilo_leftover.txt"), "{cumulative}");

    let wt0 = steps[0]["worktree"]["worktree_path"].as_str().unwrap();
    let wt1 = steps[1]["worktree"]["worktree_path"].as_str().unwrap();
    let wtc = json["worktree"]["worktree_path"].as_str().unwrap();
    assert_eq!(wt0, wtc);
    assert_eq!(wt1, wtc);

    assert!(!repo.join("step1.txt").exists());
    assert!(!repo.join("step2.txt").exists());

    let _ = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["worktree", "remove", "--force", wtc])
        .output();
    let _ = std::fs::remove_dir_all(wtc);
}

#[test]
fn mcp_serve_supports_notifications_cancelled_and_validates_jsonrpc() {
    let tmp = TempDir::new().expect("tempdir");
    let mock_dir = tmp.path().join("bin");
    let work_dir = tmp.path().join("work");
    std::fs::create_dir_all(&mock_dir).expect("mkdir bin");
    std::fs::create_dir_all(&work_dir).expect("mkdir work");

    write_mock_cli(
        &mock_dir,
        "opencode",
        "@echo off\n%SystemRoot%\\System32\\PING.EXE -n 30 127.0.0.1 >nul\necho {\"type\":\"text\",\"part\":{\"text\":\"slow-finished\"}}\n",
        "#!/bin/sh\nsleep 30\nprintf '%s\\n' '{\"type\":\"text\",\"part\":{\"text\":\"slow-finished\"}}'\n",
    );

    let cfg = write_config(tmp.path(), "[quota]\nenabled = false\n");
    let mut child = Command::new(freemux_bin())
        .args(["serve", "--config"])
        .arg(&cfg)
        .env("FREEMUX_NO_QUOTA", "1")
        .env("PATH", path_with_mock(&mock_dir))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn freemux serve");

    let mut stdin = child.stdin.take().expect("child stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("child stdout"));

    // Missing `jsonrpc: "2.0"` returns -32600 Invalid Request.
    let invalid_env = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({ "id": 1, "method": "ping" }),
    );
    assert_eq!(invalid_env["id"], 1);
    assert_eq!(invalid_env["error"]["code"], -32600);

    // Start a slow request (id: 2), cancel it via `notifications/cancelled`, then ping (id: 3).
    send_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "run_agent",
                "arguments": {
                    "backend": "opencode",
                    "prompt": "slow task",
                    "cwd": work_dir.to_string_lossy()
                }
            }
        }),
    );
    std::thread::sleep(std::time::Duration::from_millis(150));
    send_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": { "requestId": 2, "reason": "user cancelled" }
        }),
    );

    let ping = send_and_recv(
        &mut stdin,
        &mut stdout,
        &json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" }),
    );
    assert_eq!(ping["id"], 3);
    assert_eq!(ping["result"], json!({}));

    let started_drop = std::time::Instant::now();
    drop(stdin);
    let status = child.wait().expect("wait for freemux serve");
    assert!(status.success(), "freemux serve exited with {status:?}");
    assert!(
        started_drop.elapsed() < std::time::Duration::from_secs(8),
        "server waited too long for cancelled child: {:?}",
        started_drop.elapsed()
    );
}

fn wait_for_file(path: &Path, limit: std::time::Duration) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < limit {
        if path.exists() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    path.exists()
}

/// Start `freemux run` on a mock worker that writes `started.txt` at once and `survived.txt`
/// about six seconds later, and return once the worker is running.
fn spawn_run_with_slow_worker(tmp: &Path) -> std::process::Child {
    let mock_dir = tmp.join("bin");
    let work = tmp.join("work");
    std::fs::create_dir_all(&mock_dir).expect("mkdir bin");
    std::fs::create_dir_all(&work).expect("mkdir work");
    write_mock_cli(
        &mock_dir,
        "opencode",
        "@echo off\necho x > started.txt\nping -n 7 127.0.0.1 >nul\necho x > survived.txt\n",
        "#!/bin/sh\necho x > started.txt\nsleep 6\necho x > survived.txt\n",
    );
    let cfg = write_config(tmp, "[quota]\nenabled = false\n");
    let child = Command::new(freemux_bin())
        .args(["run", "--config"])
        .arg(&cfg)
        .args(["--backend", "opencode", "--cwd"])
        .arg(&work)
        .arg("hi")
        .env("FREEMUX_NO_QUOTA", "1")
        .env("PATH", path_with_mock(&mock_dir))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn freemux run");
    assert!(
        wait_for_file(
            &work.join("started.txt"),
            std::time::Duration::from_secs(20)
        ),
        "mock worker never started"
    );
    child
}

/// Nothing can run after a `SIGKILL` on Unix, so only Windows (Job Objects) can promise this.
#[cfg(windows)]
#[test]
fn killing_freemux_also_stops_its_worker() {
    let tmp = TempDir::new().expect("tempdir");
    let mut child = spawn_run_with_slow_worker(tmp.path());

    child.kill().expect("kill freemux");
    child.wait().expect("reap freemux");

    let survived = tmp.path().join("work").join("survived.txt");
    assert!(
        !wait_for_file(&survived, std::time::Duration::from_secs(8)),
        "worker kept running after freemux was killed"
    );
}

#[cfg(unix)]
#[test]
fn interrupting_a_run_stops_the_worker_and_exits_130() {
    for signal in ["-INT", "-TERM"] {
        let tmp = TempDir::new().expect("tempdir");
        let mut child = spawn_run_with_slow_worker(tmp.path());

        let sent = Command::new("kill")
            .args([signal, &child.id().to_string()])
            .status()
            .expect("send signal");
        assert!(sent.success());
        let status = child.wait().expect("wait for freemux");
        assert_eq!(status.code(), Some(130), "{signal}: {status:?}");

        let survived = tmp.path().join("work").join("survived.txt");
        assert!(
            !wait_for_file(&survived, std::time::Duration::from_secs(8)),
            "worker kept running after {signal}"
        );
    }
}

/// Hosts stop an MCP server with `SIGTERM` when closing its stdin was not enough.
#[cfg(unix)]
#[test]
fn mcp_serve_exits_on_sigterm_while_stdin_stays_open() {
    let tmp = TempDir::new().expect("tempdir");
    let cfg = write_config(tmp.path(), "[quota]\nenabled = false\n");
    let mut child = Command::new(freemux_bin())
        .args(["serve", "--config"])
        .arg(&cfg)
        .env("FREEMUX_NO_QUOTA", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn freemux serve");
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("child stdout"));
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
    send_and_recv(&mut stdin, &mut stdout, &ping);

    let started = std::time::Instant::now();
    let sent = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .expect("send SIGTERM");
    assert!(sent.success());
    let status = child.wait().expect("wait for freemux serve");
    assert!(status.success(), "{status:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    drop(stdin);
}

/// A repository, a mock worker that adds `secret.env` with a token-like value, and a private
/// home directory, so the test never touches the worktrees of the user running it.
struct WorktreeFixture {
    tmp: TempDir,
    cfg: PathBuf,
    token: String,
}

impl WorktreeFixture {
    fn new() -> Self {
        let tmp = TempDir::new().expect("tempdir");
        for dir in ["bin", "home", "repo"] {
            std::fs::create_dir_all(tmp.path().join(dir)).expect("mkdir");
        }
        let repo = tmp.path().join("repo");
        git_ok(&repo, &["init"]);
        git_ok(&repo, &["config", "user.name", "Test User"]);
        git_ok(&repo, &["config", "user.email", "test@example.com"]);
        git_ok(&repo, &["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.join("base.txt"), "base\n").expect("write base.txt");
        git_ok(&repo, &["add", "base.txt"]);
        git_ok(&repo, &["commit", "-m", "init"]);

        let token = format!("{}{}", "sk_live_", "51AbCdEfGhIjKlMnOpQrStUvWx");
        write_mock_cli(
            &tmp.path().join("bin"),
            "opencode",
            &format!(
                "@echo off\n>secret.env echo TOKEN={token}\necho {{\"type\":\"text\",\"part\":{{\"text\":\"done\"}}}}\n"
            ),
            &format!(
                "#!/bin/sh\necho TOKEN={token} > secret.env\nprintf '%s\\n' '{{\"type\":\"text\",\"part\":{{\"text\":\"done\"}}}}'\n"
            ),
        );
        let cfg = write_config(
            tmp.path(),
            "[defaults]\nwrite_tests = false\n\n[quota]\nenabled = false\n",
        );
        Self { tmp, cfg, token }
    }

    fn repo(&self) -> PathBuf {
        self.tmp.path().join("repo")
    }

    fn freemux(&self) -> Command {
        let home = self.tmp.path().join("home");
        let mut cmd = Command::new(freemux_bin());
        cmd.env("FREEMUX_NO_QUOTA", "1")
            .env("PATH", path_with_mock(&self.tmp.path().join("bin")))
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env_remove("XDG_RUNTIME_DIR")
            .current_dir(self.repo());
        cmd
    }

    /// The worker's edit, exactly as it wrote it, or `None` when it is not in the repository.
    fn applied_secret(&self) -> Option<String> {
        std::fs::read_to_string(self.repo().join("secret.env"))
            .ok()
            .map(|text| text.trim().to_string())
    }
}

#[test]
fn mcp_worktree_result_can_be_applied_exactly_or_discarded() {
    let fx = WorktreeFixture::new();
    let mut child = fx
        .freemux()
        .args(["serve", "--config"])
        .arg(&fx.cfg)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn freemux serve");
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("child stdout"));
    let cwd = fx.repo().to_string_lossy().into_owned();
    let mut call = |tool: &str, args: Value| {
        let response = send_and_recv(
            &mut stdin,
            &mut stdout,
            &json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            }),
        );
        response["result"].clone()
    };
    let run = json!({
        "backend": "opencode", "prompt": "edit", "cwd": cwd,
        "permission": "safe-edit", "worktree": true
    });

    let result = call("run_agent", run.clone());
    let worktree = &result["structuredContent"]["worktree"];
    let path = worktree["worktree_path"].as_str().expect("worktree path");
    // The returned diff is redacted, so applying it by hand would write a broken value.
    let diff = worktree["diff"].as_str().expect("diff");
    assert!(
        diff.contains("[REDACTED]") && !diff.contains(&fx.token),
        "{diff}"
    );
    assert_eq!(fx.applied_secret(), None);

    let applied = call(
        "apply_worktree",
        json!({ "cwd": cwd, "worktree_path": path }),
    );
    assert_eq!(applied["isError"], false, "{applied}");
    assert_eq!(applied["structuredContent"]["status"], "applied");
    assert_eq!(fx.applied_secret(), Some(format!("TOKEN={}", fx.token)));
    assert!(!Path::new(path).exists());

    let again = call(
        "apply_worktree",
        json!({ "cwd": cwd, "worktree_path": path }),
    );
    assert_eq!(again["isError"], true, "{again}");

    std::fs::remove_file(fx.repo().join("secret.env")).expect("remove secret.env");
    let result = call("run_agent", run);
    let path = result["structuredContent"]["worktree"]["worktree_path"]
        .as_str()
        .expect("worktree path");
    let discarded = call(
        "discard_worktree",
        json!({ "cwd": cwd, "worktree_path": path }),
    );
    assert_eq!(discarded["isError"], false, "{discarded}");
    assert!(!Path::new(path).exists());
    assert_eq!(fx.applied_secret(), None);

    drop(stdin);
    assert!(child.wait().expect("wait for freemux serve").success());
}

#[test]
fn cli_worktree_lists_applies_and_discards() {
    let fx = WorktreeFixture::new();
    let run = || {
        let out = fx
            .freemux()
            .args(["run", "--config"])
            .arg(&fx.cfg)
            .args(["--backend", "opencode", "--permission", "safe-edit"])
            .args(["--worktree", "--json", "edit"])
            .output()
            .expect("run freemux run");
        let json: Value = serde_json::from_slice(&out.stdout).expect("parse run JSON");
        let path = json["worktree"]["worktree_path"].as_str().expect("path");
        let id = Path::new(path).file_name().expect("worktree id");
        id.to_string_lossy().into_owned()
    };
    let worktree = |args: &[&str]| {
        let out = fx
            .freemux()
            .arg("worktree")
            .args(args)
            .output()
            .expect("run freemux worktree");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), text)
    };
    let listed = || {
        let (ok, text) = worktree(&["list", "--json"]);
        assert!(ok, "{text}");
        let json: Value = serde_json::from_str(&text).expect("parse list JSON");
        json["worktrees"].as_array().expect("worktrees").clone()
    };

    assert!(listed().is_empty());
    let (first, second) = (run(), run());
    let entries = listed();
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().any(|w| w["id"] == json!(first)));
    assert!(entries.iter().all(|w| w["repo_exists"] == true));

    let (ok, text) = worktree(&["apply", &first]);
    assert!(ok, "{text}");
    assert_eq!(fx.applied_secret(), Some(format!("TOKEN={}", fx.token)));

    let (ok, text) = worktree(&["discard", &second]);
    assert!(ok, "{text}");
    assert!(listed().is_empty());

    let (ok, text) = worktree(&["apply", &second]);
    assert!(!ok && text.contains(&second), "{text}");
}
