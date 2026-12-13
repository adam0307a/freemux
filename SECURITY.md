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
- **Isolated `git worktree` sandboxes:** `--worktree` / `worktree: true` / TUI `Worktree: on` executes edits inside a temporary detached worktree so your main working copy is untouched until you review and apply the diff (`F6`).
- **MCP caller limits (`freemux serve`):** Host agents calling `run_agent`, `run_chain`, or `run_parallel` over MCP are capped by `[mcp]` in `freemux.toml`:
  - `max_permission = "safe-edit"` by default (rejects `yolo` from MCP callers unless raised explicitly; set `"read-only"` to lock MCP down further). Local CLI and TUI runs remain unrestricted.
  - `allow_verify = true` by default; set `allow_verify = false` to reject caller-supplied `verify` shell commands over MCP while keeping trusted `[defaults] verify` and named `[pipelines.<name>]` `verify` commands working.
  - `block_sensitive_files = true` by default; blocks MCP callers from attaching obvious secret/credential files (`.env`, `*.pem`, `*.key`, `~/.ssh/*`, `~/.aws/credentials`, `credentials.*`, etc.) while still allowing safe templates such as `.env.example` and source files. Set `false` to opt out.
- **Fail-closed installer verification:** `scripts/install.ps1` and `scripts/install.sh` download `SHA256SUMS.txt` from the release and abort immediately if checksums cannot be downloaded, matched, or verified.

---

## Secret Redaction Scope & Limits

Before `freemux` shares IDE session snapshots (`Ctrl+G`, `freemux attach`), `[MUX]` thread history, or project memory notes (`CLAUDE.md`, `.freemux/memory.md`) with another model, `src/sessions/redact.rs` replaces known secret patterns with `[REDACTED]`.

**What is redacted:**
- Known API key prefixes (`sk-` including OpenAI/Anthropic/OpenRouter, `gho_`/`ghp_`/`ghs_`/`ghu_`/`ghr_`/`github_pat_`, `AIza`, `xoxb-`/`xoxp-`, `glpat-`, `sk_live_`/`sk_test_`/`rk_live_`/`rk_test_`/`whsec_`, `npm_`, `hf_`, `AKIA`/`ASIA`)
- Three-segment JWTs (`eyJ<header>.<payload>.<signature>`)
- `Bearer <token>` authorization values (20+ chars)
- Labeled secrets in `.env`, `key=value`, YAML, or JSON (`password`, `passwd`, `passphrase`, `db_pass`, `secret`, `api_key`, `private_key`, `client_secret`, `aws_secret_access_key`, `AWS_SECRET_*`, and uppercase `*_TOKEN` / `TOKEN` assignments)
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

To prevent all external quota requests and CLI usage probes:
- **Config (`freemux.toml`):**
  ```toml
  [quota]
  enabled = false
  ```
- **Environment variable:** `FREEMUX_NO_QUOTA=1`
- **One-shot CLI flag:** `freemux doctor --no-quota`
