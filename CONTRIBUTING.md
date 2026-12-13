# Contributing to freemux

Contributions are very welcome — especially fixes for external CLI flag/output changes, session format updates, quota parsers, and test coverage.

## Prerequisites & Toolchain

- Rust toolchain pinned in `rust-toolchain.toml` (`1.100.0`, MSRV `1.89` in `Cargo.toml`) with `rustfmt` and `clippy`.
- `git` on `PATH` (required by worktree tests).

## Local Checks (Required Before Opening a PR)

Run the exact CI checks locally before pushing:

```bash
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo clippy --no-default-features --all-targets --locked -- -D warnings
cargo test --locked
cargo test --no-default-features --locked
```

## Repository Layout

- `src/backends/` — Per-CLI adapters (`opencode`, `kilo`, `claude`, `codex`, `cline`, `deepseek`, `copilot`, `devin`, `kiro`, `agy`) and `BackendKind` dispatch
- `src/quota/` — Credential readers (`creds.rs`), per-provider usage parsers, and `QuotaStore`
- `src/sessions/` — Local IDE/CLI session discovery and `redact.rs` secret scrubbing
- `src/mcp/` — MCP stdio server (`server.rs`) and in-memory background jobs (`jobs.rs`)
- `src/tui/app/` — TUI state, input handling, modals, roles, and run orchestration
- `src/tui/ui/` — `ratatui` rendering modules and UI snapshot tests
- `src/process.rs`, `src/resolver.rs`, `src/worktree.rs`, `src/pipeline.rs`, `src/parallel.rs` — Process execution, Windows `.cmd` shim resolution, git worktree isolation, pipelines, and fan-out

## Adding or Fixing a CLI Adapter

1. **Backend execution (`src/backends/<name>.rs`):** Map `PermissionMode` (`read-only`, `safe-edit`, `yolo`), `--model`, `--session`, and JSON/NDJSON output parsing. Add unit tests for argument building and sample output parsing (no real CLI binary required).
2. **Session bridge (`src/sessions/cli.rs` or `src/sessions.rs`):** Parse local session files read-only and pass extracted text through `redact_secrets`.
3. **Quota parser (`src/quota/<name>.rs`):** Parse quota/balance from fixture JSON or CLI output and keep credentials out of `QuotaStatus`.
4. **Update docs:** Keep the backend capability matrix in `README.md` and credential table in `SECURITY.md` accurate.

## Coding & PR Guidelines

- **Zero `unsafe` blocks.** Keep `unsafe` out of `src/`.
- **Hermetic unit tests:** Tests must never assume external CLIs are installed or touch real `~/.freemux` / network endpoints.
- **Conventional commits:** Keep the subject line concise (<= 72 characters) and put details in the commit body.
- **Keep TUI modules focused:** Place new state/input/rendering logic in the appropriate submodule under `src/tui/app/` or `src/tui/ui/` rather than growing a single monolith.
