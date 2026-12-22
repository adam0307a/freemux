# freemux

<img src="icon.png" width="128" alt="freemux octopus mascot drinking coffee">

**The orchestration & shared-memory layer above your coding CLIs — not another coding agent.**

[![CI](https://github.com/adam0307a/freemux/actions/workflows/ci.yml/badge.svg)](https://github.com/adam0307a/freemux/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/adam0307a/freemux)](https://github.com/adam0307a/freemux/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

Download one ~12 MB Rust binary, run `fmx` (short for `freemux tui`), and orchestrate **10 coding CLI agents** (**OpenCode**, **Kilo**, **Claude Code**, **Codex**, **Cline**, **DeepSeek Harness**, **GitHub Copilot CLI**, **Devin CLI**, **Kiro CLI**, and **Antigravity CLI**) from a single terminal UI — with **no MCP or config files required**.

<img width="1917" height="1013" alt="image" src="https://github.com/user-attachments/assets/00ecd6b6-667d-4c7b-bf24-491bd324d2b3" />
*`freemux tui` opens directly into multi-turn **Chat** (press `F5` / `Ctrl+P` for Run Options, `F7` / `Ctrl+T` for 22 themes, `F10` for transparency, or `F12` / `Ctrl+B` / `--wallpaper` for background images).*

---

## 30-Second Quick Start (No MCP, No Config Files)

**Windows (PowerShell):**
```powershell
irm https://raw.githubusercontent.com/adam0307a/freemux/main/scripts/install.ps1 | iex
```

**macOS / Linux:**
```bash
curl -fsSL https://raw.githubusercontent.com/adam0307a/freemux/main/scripts/install.sh | sh
```

*(Both installers verify release archives against `SHA256SUMS.txt` fail-closed. You can also download binaries from [GitHub Releases](https://github.com/adam0307a/freemux/releases/latest) or build with `cargo build --release`.)*

Launch the terminal UI or run one-shot commands directly from your shell:

```bash
fmx                                                       # Launch TUI (shortcut for `freemux tui`)
freemux attach antigravity latest                         # Pull local IDE session (0 credits) into TUI
freemux run --backend opencode "Explain auth middleware"  # One-shot read-only CLI run
freemux chain --steps "deepseek->opencode:safe-edit" --worktree "Fix stale cache bug"
```

---

## Why `freemux`

1. **Run any coding CLI from one interface:** Route routine Q&A, reviews, tests, and scoped edits to free or cheaper CLIs while saving premium IDE quotas (**Antigravity**, **Claude Desktop**, **Claude Code**, **Codex**, **Cursor**) for architecture and hard debugging.
2. **Move sessions between agents with 0 IDE credits (`Ctrl+G`):** Read local Antigravity, Claude Code, Codex, and CLI sessions straight from disk (no LLM calls), combine them with `[MUX]` cross-CLI threads (`~/.freemux/threads/`) and read-only repository `CLAUDE.md` / Claude auto-memory (`Memory: proj`), and continue on another backend with automatic secret redaction.
3. **Isolate and verify edits first:** Run edits in a detached `git worktree` (`Worktree: on` / `--worktree` / `worktree: true`). Temporary worktrees automatically snapshot your uncommitted tracked and untracked (non-ignored) changes as a baseline while extracting and applying **only the worker's delta** — inspect the diff in `F6` (`a` Apply / `x` Discard; `freemux worktree apply|discard <id>` or the MCP tools `apply_worktree` / `discard_worktree` do the same) and automatically run `--verify` (handing failures back to the worker up to `[defaults] verify_retries` times).
4. **Chain, parallelize, and fall back automatically:** Build sequential `A -> B -> C` pipelines (`run_chain`), fan out second opinions across model families (`run_parallel`), monitor live quotas on `F1 Backends`, and configure automatic `fallback` chains when a free tier rate-limits.

### How It Fits Together

| Layer | How you use it | What it handles |
| --- | --- | --- |
| **Manager IDE** *(heavy thinking)* | **Antigravity**, **Claude Desktop**, **Codex**, **Claude Code**, **Cursor** | Architecture, planning, core features, tricky debugging |
| **Standalone TUI / CLI** *(0 setup)* | `fmx` / `freemux run` + `Ctrl+G` session bridge | Local Q&A, reviews, follow-ups on IDE chats, isolated worktree edits |
| **Automated Subagents** *(optional MCP)* | `freemux setup antigravity` (or `claude-desktop`, `claude-code`, `cursor`) / `freemux serve` | Hands-free delegation via `run_agent`, `run_chain`, `run_parallel`, and background `job_id`s |

### Security, Redaction & Quota Transparency

- **Default `read-only` + MCP guardrails:** Runs default to `read-only`, and implicit `./freemux.toml` files in cloned repos cannot elevate `[mcp]`, `[quota]`, or `verify` rules. Incoming MCP tool calls (`freemux serve`) default to `max_permission = "safe-edit"`, `allow_verify = false`, and `block_sensitive_files = true` (with optional `allowed_roots` and `require_worktree`).
- **Automatic secret redaction (`src/sessions/redact.rs`):** Known API key prefixes, 3-segment JWTs (`eyJ...`), `Bearer` tokens, labeled `.env` / `key=value` / JSON secrets (including `AWS_SECRET_ACCESS_KEY`), PEM private key blocks, and URL passwords become `[REDACTED]` before context leaves disk. It is a safety net, not a guarantee — see [SECURITY.md](SECURITY.md) for limits.
- **Quota opt-out:** Live quota checks start lazy in `freemux serve`, can be toggled anytime in the TUI (`F1 Backends` → **`Q`**), or disabled globally via `[quota] enabled = false`, `FREEMUX_NO_QUOTA=1`, or `freemux doctor --no-quota`. See [SECURITY.md](SECURITY.md) for the full table of credential paths and endpoints used per backend.

---

## 10-Backend Capability Matrix

Google moved consumer/individual Gemini CLI access to Antigravity CLI (enterprise access remains supported), so `gemini` is accepted as an alias for `agy` in configs, `--backend`, and MCP calls.

| Backend | CLI Binary | Prompt | Resume | Streaming | Files | Session Bridge (`Ctrl+G`) | `attach --raw` | Questions | Quota Source |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `opencode` | `opencode` | `argv` / `-f` spill | Yes | Yes | `-f` native | SQLite | No | Yes | `opencode stats` (local CLI) |
| `kilo` | `kilo` / `kilocode` | `argv` / `-f` spill | Yes | Yes | `-f` native | SQLite | No | Yes | `api.kilo.ai` balance |
| `claude` | `claude` | `stdin` | Yes | Yes | Prompt inline | JSONL | Yes | No | Anthropic OAuth usage |
| `codex` | `codex` | `stdin` | No | Yes | `-i` images | JSONL | Yes | No | ChatGPT usage API |
| `cline` | `cline` | `argv` | Yes | Yes | Prompt inline | JSON | Yes | No | `api.cline.bot` balance |
| `deepseek` | `dsh` / `deepseek-harness` | `argv` | Yes | Yes | Prompt inline | Compressed logs | No | No | `api.deepseek.com` balance |
| `copilot` | `copilot` | `argv` | Yes | Yes | Prompt inline | JSON | Yes | No | GitHub Copilot usage |
| `devin` | `devin` | `stdin` | Yes | No | Prompt inline | SQLite | No | No | Windsurf `GetUserStatus` |
| `kiro` | `kiro-cli` | `argv` | Yes | Yes | Prompt inline | JSON | Yes | No | `kiro-cli /usage` |
| `agy` | `agy` (`gemini` alias) | `argv` | Yes | No | Prompt inline | Antigravity IDE/CLI | Yes | No | `agy usage --json` |

---

## Demo Videos

**50s Feature Demo — Zero-Credit `Ctrl+G` IDE Session Bridge, Free TUI Q&A (No MCP), & CLI Workers:**

https://github.com/user-attachments/assets/c5c97afc-8b25-4b47-bae2-16e06173ca92

**Overview Demo:**

https://github.com/user-attachments/assets/ad7d42f1-98bb-4c5c-b5d9-1a0c66260a18

---

## Documentation

- **[Full Reference (docs/reference.md)](docs/reference.md)** — TUI tabs & key bindings, CLI subcommands, MCP setup & tool schemas, and complete `freemux.toml` configuration (`[defaults]`, `[mcp]`, `[quota]`, `[agents.*]`, `[pipelines.*]`).
- **[Use freemux From Your Phone (docs/remote.md)](docs/remote.md)** — Drive `fmx` remotely over Tailscale + SSH (Termius), AnyDesk / RustDesk, and `tmux` / `screen`.
- **[Security Policy (SECURITY.md)](SECURITY.md)** — Vulnerability reporting, MCP/worktree guardrails, redaction coverage & limits, and quota credential transparency table.
- **[Contributing (CONTRIBUTING.md)](CONTRIBUTING.md)** — Local CI checks, repository layout, and backend adapter guide.
- **[Changelog (CHANGELOG.md)](CHANGELOG.md)** — Release history from `v0.1.0` to `v0.5.3` and `[Unreleased]`.

## Roadmap

- Persistent ACP (`opencode acp` / `kilo acp`) worker pool
- Per-model quota history and smarter backend routing based on remaining quota

## License

MIT

## Star History

<a href="https://www.star-history.com/?type=date&repos=adam0307a%2Ffreemux">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=adam0307a/freemux&type=date&theme=dark&legend=top-left" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=adam0307a/freemux&type=date&legend=top-left" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=adam0307a/freemux&type=date&legend=top-left" />
 </picture>
</a>
