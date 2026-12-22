# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

## [0.5.3] - 2026-12-22

### Added
- `--idle-timeout <seconds>` (`idle_timeout_sec` over MCP, in roles, pipeline steps and `[defaults]`) stops a run that has printed nothing for that long. Off by default.
- Fallback chains return `attempt_failures` (backend, status, reason, elapsed time), and the CLI and the retry notice show the reason.
- MCP tools `apply_worktree` and `discard_worktree`, and `freemux worktree list|apply|discard`, so a worktree run can be finished without the TUI. Hosts were told to `git apply` the returned diff, which is redacted and may be truncated. `[mcp] require_worktree = true` refuses `apply_worktree`.
- `F6` lists every worktree change waiting in the current project, not only the last run's (`Tab` / `←→` or a click switches). Before, starting another run or closing `fmx` put unapplied changes out of its reach.
- The chat says why a backend was given up (`codex (error, 3.2s): usage limit reached`) under the fallback line.
- `Ctrl+C` and `SIGTERM` cancel running workers and remove their temporary worktrees (exit code 130); before, workers kept running on Linux and macOS.

### Changed
- Codex runs use `--sandbox workspace-write` instead of `--full-auto`, and `read-only` / `safe-edit` never wait for an approval.
- `model`, `cli_agent`, `variant`, `session_id` and `files` values starting with `-` are rejected (write `./-name` for such a file).
- Background processes that a finished worker left holding its output are stopped after two seconds.

### Fixed
- `--timeout` and cancellation had no effect once the worker had exited while a process it started kept its output open; the run hung until that process ended.
- On Windows, workers kept running when `freemux` was killed. Each one now lives in a Job Object that ends with `freemux`, which also makes timeouts reach processes whose parent has already exited.
- A prompt starting with `-` was parsed as an option by backends that take it as an argument.
- The chat no longer calls a fallback "auto-recovered" when the replacement backend failed too.
- TUI: panes no longer scroll past their end, and wrapped lines are counted by their real width.

### Security
- Flag-like option values (`variant: "--file=/x/.env"`, `cli_agent: "--dir=/x"`) could attach files and leave the working directory behind `[mcp] block_sensitive_files` and `allowed_roots`.
- A worker without shell access could have commands run by the git calls `freemux` makes in its worktree: through a redirected `.git` link, a nested repository's config, or hooks in the tree when `core.hooksPath` is relative.

## [0.5.2] - 2026-12-15

### Added
- Focused multi-turn Chat UI as the default `fmx` / `freemux tui` launch view (`Tab::Run` with collapsible `F5` / `Ctrl+P` Run Options drawer persisted to `~/.freemux/run_options`, clickable `F5 Options ▸` pill, and chronological `▸ You` / `◆ <backend>` conversation stream).
- OpenCode-style `/` slash command autocomplete popup above `Prompt` (`/backend`, `/backend <name>`, `/options`, `/session`, `/theme`, `/wallpaper`, `/worktree`, `/new`, `/clear`) and centered searchable `Select backend` modal grouped into `Ready` / `Not installed` with live quota badges, active `●` indicator, keyboard (`↑↓`, `Ctrl+P`/`Ctrl+N`, `Enter`, `Esc`), and mouse support.
- Temporary-by-default Windows Terminal appearance lifecycle for `F10` transparency and `F12` wallpaper: automatically restores the user's pre-`fmx` terminal profile when the last `fmx` window exits (tracked via OS-locked `TuiSessionGuard` in `~/.freemux/tui_sessions/`) while remembering preferences for the next launch, plus an opt-in `On Exit` (`Ctrl+K`) toggle inside `F12` (`Restore terminal (fmx only)` vs. `Keep in terminal`).

### Changed
- Synced `skills/freemux/SKILL.md`, `docs/reference.md`, and `README.md` capability matrix (`stdin` prompt streaming, shared chain worktrees, wallpaper & persistence docs) and removed obsolete `docs/superpowers/plans/` artifacts.
- Restored `F9 mascot`, `/ cmd`, and `F8 thinking` hints to the Run footer bar.

### Fixed
- Fixed mascot visibility after completed runs and `F9` (`Small` / `Normal` / `Large`) sizing on standard 25-row terminals.
- Discarded stale `*_original` snapshots when exiting in `Keep in terminal` mode so subsequent temporary sessions capture and restore the terminal's actual pre-`fmx` appearance.
- Logged background-thread panics to `~/.freemux/panic.log` without corrupting TUI raw mode, and surfaced `[worktree]` warnings when untracked file snapshot caps are exceeded.

## [0.5.1] - 2026-12-14

### Added
- Shared chain worktrees (`share_worktree`, per-step checkpoints, and `--no-share-worktree` CLI flag) so multi-step chains carry forward worker edits instead of running against independent copies of `HEAD`.
- Stdin prompt streaming (`claude`, `codex`, `devin`), `-f` prompt spill (`opencode`, `kilo`), bounded/spilled chain handoffs, and explicit OS argv length guards across `SpawnSpec`.
- Native background wallpaper support in the TUI (`F12` / `Ctrl+B` configurator modal, `--wallpaper <PATH|desktop|none>` CLI flag, live Windows Terminal profile sync + original-setting restore, and transparent `Prompt` / `System prompt` cards).
- Modularized MCP server (`src/mcp/{schema.rs, policy.rs, prepare.rs, server.rs, tests.rs}`) with bidirectional schema ↔ serde drift tests, JSON-RPC 2.0 envelope validation, and `notifications/cancelled` cancellation.
- Single-retry `429` `Retry-After` backoff and shared pooled `ureq::Agent` in `src/quota/http.rs` with loopback mock HTTP tests.
- CI `cargo-llvm-cov` LCOV coverage job, `.github/dependabot.yml`, release version-tag verification (`verify` job), `linux-x86_64-musl` + `windows-aarch64` release builds with build provenance attestation, and musl/ARM64 support in `scripts/install.{sh,ps1}`.

### Changed
- Moved blocking git/worktree operations out of async contexts with process-tree timeouts and converted `F6` diff apply/discard into non-blocking TUI actions.
- Reset isolated worktrees before retrying fallback backends and coalesced up to 64 queued TUI `RunEvent` chunks per redraw.
- Made `freemux skill install --all` install across all known targets (consistent with `remove --all`), replaced `std::process::exit` in `run`/`chain`/`parallel` with `std::process::ExitCode`, and removed unused promo `.mp4` files from `docs/media/`.

### Fixed
- Fixed multi-byte UTF-8 boundary panic in `src/sessions/redact.rs` during `Ctrl+G` session scans, scoped the TUI panic hook to the main UI thread, and guarded background session scans with `catch_unwind`.
- Added two-stage conflict-safe `git apply` checks so failed three-way applies never leave conflict markers in the main repository.
- Emitted a one-time notice in `read_capped` when output exceeds the capture limit, surfaced broken `freemux.toml` warnings in `freemux doctor`, avoided double `detect_all_backends()` in MCP `list_backends`, and added RAII sidecar file locks for concurrent `~/.freemux/threads/*.jsonl` writes.

## [0.5.0] - 2026-12-13

### Added
- Trusted global vs. untrusted project config isolation in `src/config.rs`: implicit `./freemux.toml` files can no longer override `[mcp]`, `[quota]`, `[defaults].verify`, or escalate permissions past `read-only`, and `prompt_file` paths are canonicalized inside their config directory.
- `[mcp] allowed_roots`, `[mcp] require_worktree`, default `[mcp] allow_verify = false`, canonicalized symlink/path/ADS checking in `validate_mcp_files` & `is_sensitive_file_path`, and `redact_secrets` scrubbing on worktree `verify` `output_tail`.
- `BackendCapabilities::safe_edit_allows_shell` (`cline`, `deepseek`) enforcement in MCP `safe-edit`, `F1 Backends` `Q` quota toggle persisted to `~/.freemux/quota`, lazy MCP startup quota behavior, and updated `SECURITY.md` backend permission & isolation matrix.
- One-command host IDE setup (`freemux setup <antigravity|claude-desktop|claude-code|cursor>`) in `src/setup.rs`: safely merges or removes the `freemux serve` MCP server entry with one-time backups, installs/updates the embedded `SKILL.md` where applicable, supports `--dry-run` / `--config` / `--mcp-path` / `--no-skill` / `--remove` / `--json`, and checks `git` worktree and backend readiness.
- `[mcp] block_sensitive_files` guardrail (`true` by default) and `is_sensitive_file_path` helper blocking `.env`, private keys, SSH/AWS credentials, and secret config files over MCP while allowing `.env.example` templates and source files.
- `deny.toml` and a `cargo-deny` supply-chain audit job in `.github/workflows/ci.yml` checking advisories, SPDX licenses, wildcard bans, and crate sources.
- End-to-end black-box integration tests in `tests/integration.rs` covering CLI subcommands (`doctor`, `list`, `chain --list`, `run` with `--worktree` + `--verify` + `--fallback`, `chain`, `parallel`), dirty worktree diff isolation, and the MCP stdio JSON-RPC server (`[mcp]` guardrails and background `job_result`).
- GitHub issue & PR templates (`.github/ISSUE_TEMPLATE/`, `.github/PULL_REQUEST_TEMPLATE.md`), `CODE_OF_CONDUCT.md`, headless `cargo test --no-default-features --locked` CI execution, and release binary size reporting to `$GITHUB_STEP_SUMMARY`.
- Dirty worktree snapshot support in `src/worktree.rs`: uncommitted tracked edits and non-ignored untracked files are committed as a detached baseline inside temporary worktrees so workers see current local edits while diffing/applying only the worker's delta.
- Formal `BackendCapabilities` matrix (`src/backends/mod.rs`) exposed on `BackendInfo` (`freemux doctor --json`, MCP `list_backends`), displayed in the `F1 Backends` detail pane, and reused by `export_session_context` for `attach --raw` eligibility.
- `[mcp]` guardrails in `freemux.toml`: `max_permission` (defaults to `"safe-edit"`) and `allow_verify` (defaults to `false`; opt in with `[mcp] allow_verify = true`) enforced across `run_agent`, `run_chain`, and `run_parallel` without restricting local CLI or TUI runs.
- `[quota] enabled = false` config option and `FREEMUX_NO_QUOTA=1` environment variable to disable all quota lookups.
- Expanded secret redaction in `src/sessions/redact.rs` covering 3-segment JWTs, `Bearer <token>`, `.env` / `key=value` / JSON labeled secrets, and `AWS_SECRET_ACCESS_KEY`.
- `rust-toolchain.toml` (`1.100.0`), MSRV (`rust-version = "1.89"`), `[profile.release]` (`lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`), and CI `cargo fmt --check` + default/headless `cargo clippy -- -D warnings` gates.
- `SECURITY.md`, `CONTRIBUTING.md`, `CHANGELOG.md`, `docs/remote.md`, and `docs/reference.md`.

### Changed
- Aligned `opencode` / `kilo` `SafeEdit` permission mode (`OPENCODE_PERMISSION`) to `"bash":"deny"` so safe-edit no longer permits unrestricted shell execution.
- Split `src/tui/app.rs` and `src/tui/ui.rs` into focused submodules under `src/tui/app/` and `src/tui/ui/`.
- Made TUI tests hermetic under `cfg!(test)` so `cargo test` does not depend on host-installed CLIs.
- Streamlined `README.md` with a 10-backend capability matrix and linked reference/remote guides under `docs/`.

### Fixed
- Confined `.freemux/memory.md` loading via `canonicalize()`, validated persisted `[MUX]` `thread.id` values against path traversal (`[A-Za-z0-9_-]`), and hardened Windows `.cmd` fallback shims (`WindowsCmdFallback`) to run directly without `cmd.exe /C` (with multi-line arg rejection).
- Eliminated the remaining 4 non-test `.unwrap()` calls in `src/sessions.rs` (zero non-test `.unwrap()` calls across `src/`), and expanded unit test coverage in `src/parallel.rs`, `src/pipeline.rs`, and `src/worktree.rs`.
- Made SHA256 checksum verification fail-closed in `scripts/install.ps1` (removed warning-only `catch` swallow) and `scripts/install.sh`.
- Added Unix process-group termination (`process_group(0)` + `kill -KILL -<pgid>`) in `src/process.rs` and `src/backends/opencode_bridge.rs`.
- Resolved all default, `--no-default-features`, and cross-platform Clippy warnings.
- Track worktree baseline commit SHAs (`WorktreeHandle.base_commit` and `<git_dir>/freemux-base-commit`) so `collect_worktree_diff` and `apply_worktree_changes` capture worker commits alongside uncommitted changes.
- Rewrote `expand_template` in `src/pipeline.rs` as a single-pass scanner and delimited untrusted pipeline step and verify outputs (`<untrusted_step_output>`, `<untrusted_verify_output>`).
- Added private `0o700`/`0o600` temp file helpers (`private_temp_dir`, `write_private_file`, `write_file_atomic`) used across `setup.rs`, `devin.rs` (with RAII `TempFileGuard`), `deepseek.rs`, `opencode.rs`, `memory.rs`, `sessions.rs`, `worktree.rs`, and TUI clipboard PNGs.
- Expanded `redact_secrets` (`Authorization: Basic`, `PGPASSWORD`/`MYSQL_PWD`/lowercase `*_token`, YAML lowercase values, query-string secret parameters, Slack/Discord/Zapier webhook URLs), required HTTPS on `KILO_API_URL`, eliminated the `run_with_timeout` 64 KB stdout pipe deadlock, and escaped `\n`/`\r`/`\t` in `deepseek::yaml_quote`.
- Added MCP server DoS protections (`MAX_JSONRPC_LINE_BYTES` 4 MiB bounded stdin reader, `MAX_CONCURRENT_REQUESTS` = 32 concurrency cap, `MAX_PIPELINE_STEPS` = 16 for `run_chain`) and graceful stdin-EOF shutdown cancelling in-flight requests and background jobs (`JobStore::cancel_all_and_wait`).
- Hardened GitHub Actions workflows (least-privilege permissions on `release.yml`, `env:`-passed release tag validation, and an explicit MSRV 1.89 check job in `ci.yml`), made `timeout_kills_entire_process_tree_on_unix` zombie-aware, replaced the `render_freemux_logo` index loop with iterators, and added black-box integration tests for untrusted project configs and oversized MCP requests.
- Unconditionally clamped all untrusted project roles and pipeline steps to `Some(ReadOnly)` (preventing `permission = None` from inheriting trusted global `yolo` roles), prevented project configs from lowering global `[defaults].permission`, and isolated TUI `persist_config()` away from untrusted project entries/files with atomic writes.
- Made `validate_mcp_files` fail-closed on non-existent traversal paths and dangling symlinks when `allowed_roots` is configured, added leading `~` expansion for `allowed_roots` and MCP file paths, added optional `[mcp] allowed_backends`, and added `~/.config/gcloud` credentials to `is_sensitive_file_path`.
- Scrubbed `WorktreeDiff.diff`/`stat` with `redact_secrets` before truncation (while preserving exact local edits during `apply_worktree_changes`), fixed `run_verify` to redact before slicing `output_tail`, moved temporary worktrees into `private_temp_dir("worktrees")`, randomized the fallback temp root atomically, and enforced `is_valid_thread_id` in `persist_base_session_to_dir`.

## [0.4.4] - 2026-12-13

### Added
- Project memory mode in the TUI attaches repository `CLAUDE.md` and Claude Code auto-memory (read-only, redacted) alongside `.freemux/memory.md`, and explains in plain words what memory each run attaches.
- Expanded `src/sessions/redact.rs` coverage to 20 token-prefix rules, PEM private key blocks, and URL passwords, and documented redaction limits in `README.md`.

## [0.4.3] - 2026-12-12

### Added
- `Full history` context mode (`--history` / TUI toggle) and pane focus hints (`Tab`).
- Default test-writing instruction for edit-capable runs (`[defaults] write_tests = true`) and automatic `verify_retries` loop handing failing worktree `verify` checks back to the worker.
- Cross-CLI `[MUX]` thread memory records failed attempts as dead ends so subsequent workers avoid repeating them.

## [0.4.2] - 2026-12-11

### Added
- Session picker grouping by project (`F4`), incremental per-source streaming results, and terminal transparency (`F10` / `Shift+F10`).
- Remote usage guide for driving `fmx` from a phone via Tailscale + SSH or remote desktop.

## [0.4.1] - 2026-12-10

### Added
- Agent CLI session discovery inside `Ctrl+G` (`OpenCode`, `Kilo`, `Cline`, `Copilot`, `Devin`, `Kiro`, `DeepSeek`), interactive TUI mascot, and 22 built-in themes (`F7` / `Ctrl+T`).

## [0.4.0] - 2026-12-10

### Changed
- **BREAKING:** Renamed the project from `agentmux` to `freemux` (binary `freemux`, config `freemux.toml`, threads directory `~/.freemux/threads/`).

### Added
- `fmx` shortcut binary for `freemux tui`.
- Live OpenCode / Kilo `question` tool bridge allowing interactive user answers mid-run in the TUI.

## [0.3.5] - 2026-12-10

### Added
- Live **Quota** column across 10 CLI backends (`opencode`, `kilo`, `claude`, `codex`, `cline`, `deepseek`, `copilot`, `devin`, `kiro`, `agy`).
- Windows paste-burst detection and 12 TUI themes.

## [0.3.4] - 2026-12-08

### Added
- Multi-agent output-to-input pipelines (`freemux chain`, MCP `run_chain`, `[[pipelines.<name>.steps]]`).
- Embedded `SKILL.md` installer (`freemux skill` / `F1` -> `s`), mouse drag-selection auto-copy, and `F7` Theme Picker.

## [0.3.3] - 2026-12-08

### Added
- Midnight Indigo TUI redesign, live agent thinking stream (`F8`), and 6 switchable themes.

## [0.3.2] - 2026-12-08

### Added
- Dual Memory: cross-CLI persistent `[MUX]` threads (`Ctrl+G` / `Ctrl+N`) and per-project notes (`.freemux/memory.md`).

## [0.3.1] - 2026-12-08

### Added
- `Enter` to submit in `Prompt` (`Shift+Enter` / `Ctrl+J` newline), `Alt+Up` prompt recall, and `c` / `Ctrl+Y` / `o` worktree path actions.

## [0.3.0] - 2026-12-08

### Added
- Isolated `git worktree` execution with `F6` TUI diff review (`a` Apply / `x` Discard), automatic backend fallback chains, and one-line Windows/macOS/Linux installers.

## [0.2.0] - 2026-12-08

### Added
- Cline and DeepSeek Harness (`dsh`) backends, mouse/touchpad scrolling, and prompt auto-clear.

## [0.1.0] - 2026-12-08

### Added
- Initial release (`agentmux`): single-binary Rust MCP server, CLI, and `ratatui` TUI orchestrator with Windows `.cmd` shim resolution and `Ctrl+G` IDE session bridge.
