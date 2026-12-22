# Security Policy

## Supported Versions

Security fixes are applied to the `main` branch and released on the current `0.4.x` line.

| Version | Supported |
| ------- | --------- |
| 0.4.x   | Yes       |
| < 0.4.0 | No        |

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Report vulnerabilities privately via GitHub Security Advisories:
https://github.com/adam0307a/freemux/security/advisories/new

Include reproduction steps, the affected version/commit, and impact if known.

---

## Execution & Installation Guardrails

- **Least-privilege defaults:** Runs default to `read-only`. `safe-edit` and `yolo` must be requested explicitly.
- **Isolated `git worktree` execution (workspace isolation — not an OS/process sandbox):** `--worktree` / `worktree: true` / TUI `Worktree: on` runs edits inside a temporary detached worktree so your main checkout stays untouched until you review and apply the diff (`F6`). Because `git worktree` only isolates the git working copy rather than OS filesystem/network namespaces, do not treat `--worktree` alone as an untrusted code sandbox.
- **Trusted global vs. untrusted project configs:** Implicit `./freemux.toml` / `./agents.toml` files in a cloned repository cannot override `[mcp]`, `[quota]`, `[defaults].verify`, or escalate role/pipeline permissions past `read-only`, and `prompt_file` paths are canonicalized and confined to their config directory. Only your global user config or explicit `--config` / `FREEMUX_CONFIG` overrides can relax policy.
- **MCP caller limits (`freemux serve`):** Host agents calling `run_agent`, `run_chain`, or `run_parallel` over MCP are capped by `[mcp]` in your trusted config:
  - `max_permission = "safe-edit"` by default (rejects `yolo`, and also rejects `safe-edit` on shell-capable backends like `cline` / `deepseek` unless raised to `"yolo"`). Local CLI and TUI runs remain unrestricted.
  - `allow_verify = false` by default (rejects caller-supplied `verify` shell commands unless set to `true`; configured `[defaults] verify` and trusted named pipeline `verify` commands remain active and their output is scrubbed with `redact_secrets`).
  - `block_sensitive_files = true` by default; best-effort attachment guardrail that expands leading `~`, resolves symlinks and non-existent parent traversals fail-closed when `allowed_roots` is configured, strips Windows ADS suffixes, and blocks `.env`, `*.pem`, `*.key`, `~/.ssh/*`, `~/.aws/*`, `~/.config/gcloud` (`application_default_credentials.json`, `credentials.db`), `~/.kube/config`, `~/.docker/config.json`, `~/.config/gh/hosts.yml`, `~/.gnupg/*`, `.claude.json`, `.git/config`, `providers.json`, `terraform.tfstate`, etc. (allows templates such as `.env.example` and source files). It does **not** confine an unrestricted backend's shell/filesystem tools.
  - `allowed_roots = [...]` (optional; supports leading `~` expansion): restricts MCP `cwd` and canonicalized attached `files` (and uncreated paths resolved against their nearest existing ancestor) to approved workspace directories.
  - `allowed_backends = [...]` (optional): restricts MCP calls (`run_agent`, `run_chain`, `run_parallel`, and fallbacks) to approved backends.
  - `require_worktree = true` (optional): requires `worktree: true` for any non-read-only MCP call (`safe-edit` / `yolo`), and refuses `apply_worktree`, so no MCP call writes to your checkout; apply with `F6` or `freemux worktree apply <id>`.
  - `apply_worktree` / `discard_worktree` need `max_permission` of at least `safe-edit`, respect `allowed_roots`, and only accept worktrees `freemux` created for that repository whose run is over. With the default policy a host agent can apply a worker's changes by itself; set `require_worktree = true` to keep that step for you.
  - Values passed on to a worker CLI (`model`, `cli_agent`, `variant`, `session_id`, `files`, also from roles) must not start with `-`, so they cannot add options such as `--file` or `--dir` behind the guardrails.
- **Git in worker-edited directories:** the git commands `freemux` runs in a worktree ignore hooks and never look inside nested repositories, and it refuses to run git there at all when the worktree's `.git` link was changed. Otherwise a worker without shell access could have git run commands for it.
- **Fail-closed installer verification:** `scripts/install.ps1` and `scripts/install.sh` download `SHA256SUMS.txt` from the release and abort immediately if checksums cannot be downloaded, matched, or verified.

---

## Backend Permission Modes (`read-only` / `safe-edit` / `yolo`)

Enforcement depends on the underlying CLI backend's own permission engine (only `codex` provides a built-in OS sandbox in `read-only` / `safe-edit`):

| Backend | `read-only` | `safe-edit` | `yolo` | Shell under `safe-edit`? |
| ------- | ----------- | ----------- | ------ | ------------------------ |
| `opencode` / `kilo` | `OPENCODE_PERMISSION`: edit & bash denied | `edit: allow`, `bash: deny`, `external_directory: deny` | `*: allow` | No |
| `claude` | `--permission-mode plan` | `--permission-mode acceptEdits` | `--dangerously-skip-permissions` | No |
| `codex` | `--sandbox read-only` | `--full-auto` (workspace OS sandbox) | `--dangerously-bypass-approvals-and-sandbox` | Sandboxed workspace |
| `cline` | `--plan` | `--yolo` (limited toolset, allows bash) | `--act --auto-approve true` | **Yes** (MCP requires `max_permission = "yolo"`) |
| `deepseek` | `--permission-mode read-only` | `--permission-mode workspace-write --approval-policy never` | `--permission-mode danger-full-access --approval-policy never` | **Yes** (MCP requires `max_permission = "yolo"`) |
| `copilot` | `--deny-tool write` | `--allow-tool write` | `--allow-all` | Read-only shell tools per Copilot CLI |
| `devin` | `--permission-mode normal` | `--permission-mode accept-edits` | `--permission-mode dangerous` | No |
| `kiro` | `--trust-tools=fs_read,grep,glob` | `--trust-tools=fs_read,grep,glob,fs_write` | `--trust-all-tools` | No |
| `agy` | `--mode plan` | `--mode accept-edits` | `--dangerously-skip-permissions` | No |

### Untrusted Repositories & External CLI Loaders

- Permission modes (`read-only` / `safe-edit`) regulate **LLM tool calls** inside each CLI, not operating-system namespaces. When you run a worker CLI inside a cloned untrusted repository, the underlying CLI may still load repository-local extensions or config files on startup (for example `.opencode/plugins/` or `opencode.json` in OpenCode, or `.claude/settings.json` / `.mcp.json` in Claude Code). Inspect unfamiliar repositories or run inside a container/VM when reviewing untrusted code; for OpenCode, setting `OPENCODE_DISABLE_PROJECT_CONFIG=true` instructs OpenCode to skip repository-local configs and plugins while keeping user-global settings.
- **Windows `.cmd` fallback shims:** Shims that cannot be unwrapped to a Node entrypoint or `.exe` are invoked directly via Rust's stdlib command quoting (`WindowsCmdFallback`) with multi-line arguments rejected (preventing `cmd.exe /C` metacharacter injection), though Windows batch `%VAR%` expansion and `%*` argument re-parsing remain an OS batch-interpreter limitation.

---

## Secret Redaction Scope & Limits

Before `freemux` shares IDE session snapshots (`Ctrl+G`, `freemux attach`), `[MUX]` thread history, project memory notes (`CLAUDE.md`, `.freemux/memory.md`), or worktree diff/verify previews (`WorktreeDiff.diff`, `WorktreeDiff.stat`, `VerifyResult.output_tail`) with another model or MCP host, `src/sessions/redact.rs` replaces known secret patterns with `[REDACTED]` before truncating tails (`apply_worktree_changes` continues reading unredacted local edits directly from git in the worktree so approved local patches apply intact).

**What is redacted:**
- Known API key prefixes (`sk-` including OpenAI/Anthropic/OpenRouter, `gho_`/`ghp_`/`ghs_`/`ghu_`/`ghr_`/`github_pat_`, `AIza`, `xoxb-`/`xoxp-`, `glpat-`, `sk_live_`/`sk_test_`/`rk_live_`/`rk_test_`/`whsec_`, `npm_`, `hf_`, `AKIA`/`ASIA`)
- Three-segment JWTs (`eyJ<header>.<payload>.<signature>`)
- `Authorization: Bearer <token>` (20+ chars) and `Authorization: Basic <base64>` (12+ chars) header values
- Labeled secrets in `.env`, `key=value`, YAML (including lowercase keys/values), or JSON (`password`, `passwd`, `passphrase`, `pwd`, `PGPASSWORD`, `MYSQL_PWD`, `db_pass`, `secret`, `api_key`, `private_key`, `client_secret`, `aws_secret_access_key`, `AWS_SECRET_*`, `*_token`, and uppercase `TOKEN` assignments)
- Query-string secret parameters in URLs (`token`, `access_token`, `api_key`, `X-Amz-Signature`, `password`, etc.) and Slack/Discord/Zapier webhook URL tails
- PEM private key blocks (`-----BEGIN ... PRIVATE KEY-----`)
- Passwords embedded in connection URLs (`scheme://user:password@host`)

**Known limits (safety net, not a guarantee):**
- Unlabeled bare tokens from unrecognized providers or custom formats are not detected.
- Short values (< 6 characters) and obfuscated or split secrets are not caught.
- Your typed prompt, explicitly attached files (`-f` / `files`), and `freemux attach --raw` logs are passed through as-is.

---

## Quota Lookup Transparency

When quota lookups are enabled (`F1 Backends`, `freemux doctor`, `freemux serve`), `freemux` inspects local CLI credentials/commands to display remaining usage and rate-limit windows. Credentials are never logged, stored in `QuotaStatus`, or returned in JSON/MCP output.

| Backend | Local credential / command read | Destination / action |
| ------- | ------------------------------- | -------------------- |
| `claude` | `~/.claude/.credentials.json` (`claudeAiOauth.accessToken`) | `GET https://api.anthropic.com/api/oauth/usage` (`Bearer`) |
| `codex` | `~/.codex/auth.json` (`tokens.access_token`, `tokens.account_id`) | `GET https://chatgpt.com/backend-api/wham/usage` (`Bearer`) |
| `copilot` | Env `COPILOT_GITHUB_TOKEN`, `GH_TOKEN`, `GITHUB_TOKEN`, or `gh auth token --hostname github.com` | `GET https://api.github.com/copilot_internal/user` (`Bearer`) |
| `kilo` | `~/.local/share/kilo/auth.json` (`kilo.access`) | `GET https://api.kilo.ai/api/profile/balance` (or `$KILO_API_URL`, `Bearer`) |
| `cline` | `~/.cline/data/settings/providers.json` (`providers.cline.settings.auth`) | `GET https://api.cline.bot/api/v1/users/<accountId>/balance` (`Bearer`) |
| `deepseek` | Env `DEEPSEEK_API_KEY` | `GET https://api.deepseek.com/user/balance` (`Bearer`) |
| `devin` | `devin/credentials.toml` in `%APPDATA%`, `$XDG_CONFIG_HOME`, `~/.config`, or `~/Library/Application Support` (`windsurf_api_key`) | `POST https://server.codeium.com/exa.seat_management_pb.SeatManagementService/GetUserStatus` (or `api_server_url` if `https://`) |
| `agy` | None read by `freemux` | Runs local `agy usage --json` |
| `kiro` | None read by `freemux` | Runs local `kiro-cli chat --no-interactive /usage` |
| `opencode` | None read by `freemux` | Runs local `opencode stats` |

> **Note:** Several provider HTTP endpoints above (`claude`, `codex`, `copilot`, `devin`) are internal CLI usage endpoints rather than stable public APIs.

### Disabling Quota Lookups

To prevent all external quota requests and CLI usage probes (`freemux serve` starts lazy and only checks quota when `list_backends` is called):
- **In the TUI (`F1 Backends`):** Press **`Q`** to toggle quota lookups on/off persistently (saved to `~/.freemux/quota`).
- **Config (`freemux.toml`):**
  ```toml
  [quota]
  enabled = false
  ```
- **Environment variable:** `FREEMUX_NO_QUOTA=1`
- **One-shot CLI flag:** `freemux doctor --no-quota`
