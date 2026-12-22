# freemux Reference: TUI, CLI, MCP & Configuration

## Terminal UI

| Tab | What it shows |
| --- | --- |
| **`F1` Backends** | All ten CLIs with `ready`/`missing` status, a live **Quota** column (5h/7d usage bars, credit balance, `exhausted`/`low` levels and reset times), how each npm/Desktop shim was resolved, skill status, and the exact command. `r` re-detects and refreshes quota, `Q` toggles quota lookups on/off (`~/.freemux/quota`), `s` opens the interactive Skill Manager (`SKILL.md` installer), `Enter` sends the backend straight to the Run form. |
| **`F2` Roles** | Optional reusable roles from `freemux.toml` plus a scrollable detail pane. `Enter` loads into Run, `n` creates a role, `t` adds from built-in templates, `i` imports `.md` agent files/folders, `e` edits, `d` deletes. |
| **`F3` Run** | Focused multi-turn **Chat** opened by default on startup, showing all turns in the active `[MUX]` thread (`▸ You` + `◆ <backend>`), live **Activity** during runs, a large `Prompt` input, and a collapsible left-hand **Run Options** drawer (`F5` / `Ctrl+P` / clickable `F5 Options ▸` pill) for `Role`, `Backend`, `Chain`, `Model`, `Permission`, `Worktree`, `Cwd`, `Files`, `Session`, `IDE Ctx`, and `Memory`. |
| **`F4` History** | Every run in the session with status, elapsed time, and `session_id`. `s` continues the conversation in Run, `w` exports the result to Markdown. |

### Key Bindings

| Key | Action |
| --- | --- |
| `F1`–`F4` / `Alt+1`–`Alt+4` | Switch tab |
| `Tab` / `Shift+Tab` / `↑` `↓` | Move between fields (inside multi-line `Prompt`, `↑` `↓` move the cursor) |
| `Tab` / `Shift+Tab` (on `F2 Roles`, `F4 History`) | Switch between the list and detail panes |
| `←` `→` or `Space` | Cycle selector fields (`Role`, `Backend`, `Permission`, `Memory`) |
| `/` (in `Prompt`) | Open slash commands autocomplete (`/backend`, `/backend <name>`, `/options`, `/session`, `/theme`, `/wallpaper`, `/worktree`, `/new`, `/clear`); `/backend` opens a centered searchable `Select backend` modal |
| `@` (in `Files` or `Prompt`) | Open fuzzy file & image picker for `Cwd` (`[IMG]` badges, `↑` `↓` / mouse scroll, `Enter`/`Tab` attach) |
| `Ctrl+G` | Open **Attach IDE Session** picker (IDE, `freemux` and agent CLI sessions; only sources found on this machine are listed) — `F2` filter source, `F3`/`Ctrl+O` cycle `Chat only` → `Full trace` → `Full history` (nothing cut; can be very large — CLI: `--history`), `F4` toggle grouping by project vs newest first, `Enter` attach with 0 IDE credits |
| `Ctrl+N` | Start a fresh `[MUX]` thread |
| Drag & drop / `Alt+V` (`Ctrl+V`) | Drop files/images or paste a clipboard screenshot (`Win+Shift+S`) as a PNG attachment |
| `Enter` (in `Prompt`) / `Ctrl+R` | Start a run (auto-clears `Prompt`; use `Shift+Enter` or `Ctrl+J` for a newline, `Alt+↑` to recall last prompt) |
| `F5` / `Ctrl+P` (or click `F5 Options ▸`) | Show / hide the left-hand **Run Options** drawer (`~/.freemux/run_options`; `Esc` inside drawer fields also closes it) |
| `F6` / `Ctrl+Y` | Open Worktree Diff Review (`a` Apply, `x` Discard, `c` copy path, `o` open folder) / copy worktree path. It also lists the changes that earlier runs, or other `freemux` processes, left in this project: `Tab` / `←→` or a click switches between them |
| `s` (on `F1 Backends`) | Open **Skill Manager** (`Enter`/`i` install, `a` install all detected, `x` remove `skills/freemux/SKILL.md`) |
| `F8` | Show / hide agent **thinking** (dim italic `∴` lines in Activity — OpenCode/Kilo, Claude Code, Cline, Codex, DeepSeek) |
| `F7` / `Ctrl+T` | Open **Theme Picker** across **22 themes** (`↑↓`/wheel live preview, `Enter` apply & save to `~/.freemux/theme`, `Esc` revert) |
| `F10` / `Shift+F10` | **Transparency** in 10% steps (0–100%, saved to `~/.freemux/transparency`). Under Windows Terminal freemux updates the profile's `opacity` while `fmx` is open and automatically restores the original value when the last `fmx` exits (backup: `settings.json.freemux-backup`; re-applied automatically on next launch, or opt into keeping it permanently via `On Exit` / `Ctrl+K` in `F12`). |
| `F12` / `Ctrl+B` (`F11` alias) | Open **Wallpaper & Terminal Persistence** configurator (`~/.freemux/wallpaper`): paste/drop an image path, pick from recent images, adjust opacity (5–100%), stretch mode, Windows Desktop wallpaper (`desktopWallpaper`), or **`On Exit`** (`Ctrl+K` — **Restore terminal (fmx only)** by default, or **Keep in terminal** to stay permanently after exit). Under Windows Terminal updates `backgroundImage` keys live and restores originals automatically when the last `fmx` closes (unless set to Keep). |
| `Ctrl+X` / `Esc` × 2 | Cancel the active run (terminates the full process tree) |
| Agent questions | When an **OpenCode / Kilo** agent calls its `question` tool, a panel opens over the TUI: `Tab`/`←→` switch questions, `↑↓` or `1-9` pick, `Enter` confirm, `Esc` dismiss. Waiting for your answer does not count toward the run timeout. |
| `Ctrl+A` / `Ctrl+D` / `Ctrl+Backspace` | Select all / clear field / delete word backwards |
| `Ctrl+L` | Clear activity log and result |
| `Ctrl+Q` / `q` | Quit (`q` works everywhere outside text inputs) |
| Mouse wheel / touchpad | Scroll Activity, Result, Session Picker (`Recent Sessions` & `Preview`), and `@` File Picker |
| Mouse drag | Select text inside any pane and **auto-copy to clipboard on release** |

---

## CLI Commands

| Command | Purpose |
| --- | --- |
| `freemux tui [--attach antigravity] [--wallpaper <PATH\|desktop\|none>]` | Interactive terminal UI (recommended starting point — no config required) |
| `fmx [--attach antigravity] [--wallpaper <PATH\|desktop\|none>]` | Shortcut for `freemux tui`, installed next to `freemux`; every flag goes to the TUI |
| `freemux attach <antigravity\|claude\|codex\|opencode\|kilo\|cline\|copilot\|devin\|kiro\|deepseek> [id\|latest]` | Extract a clean redacted local session snapshot (0 IDE credits) and open the TUI ready for follow-up questions (`--full` / `--history` / `--raw` / `--wallpaper`) |
| `freemux run --backend <name> [--fallback a,b] [--worktree [--verify "<cmd>"]] "<prompt>"` | One-shot subagent run or quick Q&A from the shell (`-f <file>`, `--permission`, `--model`, `--timeout`) |
| `freemux chain --steps "deepseek->opencode:safe-edit" "<prompt>"` | Sequential output → input multi-agent pipeline (`--pipeline <name>`, `-s <step>`, `--worktree`, `--no-share-worktree`, `--verify "<cmd>"`, `--list`) |
| `freemux parallel -b agy,codex,opencode "<prompt>"` | Same prompt on several backends/roles at once (`-a <role>`, `--worktree`, `--verify "<cmd>"`, `--max-concurrency N`) |
| `freemux worktree [list\|apply <id>\|discard <id>...]` | Show, apply or delete what `--worktree` runs left behind (`--cwd <repo>`, `list --json`). A worktree whose run is still going on is marked `(running)` and refused. `apply` uses the exact changes, changes nothing on a conflict, and removes the worktree afterwards |
| `freemux skill [status\|install --all\|remove\|print]` | Install or manage the built-in `freemux` skill across detected CLI & IDE skill folders (`install --all` installs to all known targets even if not yet detected) |
| `freemux setup <antigravity\|claude-desktop\|claude-code\|cursor> [--dry-run] [--remove] [--config <path>]` | One-command host IDE setup: configures `freemux serve` MCP entry (with backup) and installs the built-in skill |
| `freemux doctor [--json] [--no-quota]` | Detect installed CLI backends with live quota/usage (`--no-quota` skips network/CLI quota lookups) |
| `freemux sessions [source] [--json]` | List recent local IDE and agent CLI sessions with short IDs and titles |
| `freemux list [--json]` | List configured roles (if using `freemux.toml`) |
| `freemux serve [--config <path>]` *(optional)* | Run as an MCP stdio server for Manager IDE integration |

---

## Optional: Connect to Your Manager IDE Over MCP

Connect MCP only when you want Antigravity, Claude Desktop, Claude Code, or Cursor to delegate tasks to worker agents automatically.

### One-Command Setup

```bash
freemux setup antigravity      # Configures ~/.gemini/config/mcp_config.json + skill
freemux setup claude-desktop   # Configures Claude Desktop MCP JSON
freemux setup claude-code      # Configures ~/.claude.json + Claude Code skill
freemux setup cursor           # Configures ~/.cursor/mcp.json + shared .agents skill
# Preview without writing (`--dry-run`) or cleanly uninstall (`--remove`):
freemux setup cursor --dry-run
freemux setup cursor --remove
```

Existing MCP servers and top-level JSON keys are preserved, and a `<config>.freemux-backup` file is created before modifying an existing config.

### Antigravity / Claude Desktop JSON snippet

Add to `~/.gemini/config/mcp_config.json` (Antigravity) or `claude_desktop_config.json` (Claude Desktop):

```json
{
  "mcpServers": {
    "freemux": {
      "command": "/path/to/freemux",
      "args": ["serve"]
    }
  }
}
```

### Claude Code one-liner

```bash
claude mcp add freemux -- /path/to/freemux serve
```

### MCP Tools Exposed by `freemux serve`

- `list_backends` — Detects installed CLI backends, capabilities (`prompt_stdin`, `files`, `worktree`, etc.), binary/shim resolution, and live `quota` status.
- `list_agents` — Lists configured worker roles from `freemux.toml`.
- `run_agent` — Delegates a task to a configured `agent` role and/or explicit `backend` (`model`, `permission`: `read-only` / `safe-edit` / `yolo`, `files`, `session_id`, `fallback`, `worktree`, `verify`, `timeout_sec`, `idle_timeout_sec`, `background`). Backends with `prompt_stdin` receive prompts over `stdin` (`opencode`/`kilo` spill oversized prompts to temp `-f` files).
- `list_pipelines` / `run_chain` — Lists and runs sequential output → input pipelines (`steps`, `pipeline`, `worktree`, `share_worktree` defaulting to `true`, `verify`, `background`).
- `run_parallel` — Runs independent tasks concurrently (`tasks` and/or `backends` shorthand, shared `prompt`/`cwd`/`permission`/`worktree`/`verify`, `max_concurrency`, `background`).
- `apply_worktree` / `discard_worktree` — Finish a `worktree: true` run (`cwd`, `worktree_path` from its result): apply its exact changes to the repository, or delete them. The returned `diff` is for review only, since it is redacted and may be truncated.
- `job_status` / `job_result` / `cancel_job` — Track, collect (`wait_sec` up to 300) and cancel background jobs; standard MCP `notifications/cancelled` also cancels in-flight synchronous tool requests, and JSON-RPC 2.0 envelopes are strictly validated. Jobs live in memory only while `freemux serve` runs.

**Process lifetime:** a run ends when its worker exits. Background processes the worker leaves holding its output (a dev server, a watcher) are stopped about two seconds later; ones it fully detached keep running. `Ctrl+C` or `SIGTERM` cancels running workers, removes their temporary worktrees and exits with code 130 (`Ctrl+C` again quits at once). On Windows workers also end when `freemux` itself is killed; on Linux and macOS a `SIGKILL` cannot be caught, so they may keep running.

> For a headless MCP-only binary without TUI dependencies, build with `cargo build --release --no-default-features`.

---

## Optional `freemux.toml` Configuration

Create roles visually inside `freemux tui` (`F2 Roles` → `t` for built-in templates or `n` for new role), or copy `agents.example.toml` to `freemux.toml`:

```toml
[defaults]
permission = "read-only"
timeout_sec = 0 # 0 = no timeout
idle_timeout_sec = 0 # 0 = disabled; resets on stdout/stderr activity
isolate_state = true
# fallback = ["kilo", "cline", "deepseek"]
# verify = "cargo test" # checked inside every worktree diff
# verify_retries = 2 # hand a failing check back to the same worker up to 2 times (default, max 5, 0 = off)
# write_tests = true # edit-capable runs are asked to add tests and run them (default; false disables)

[mcp]
max_permission = "safe-edit" # ceiling enforced on incoming MCP calls: read-only | safe-edit | yolo
allow_verify = false # true lets MCP callers supply custom `verify` shell commands (default false)
block_sensitive_files = true # canonicalized guardrail against .env, private keys, and credential files
# allowed_roots = ["~/projects"] # optional cwd + file canonical root allowlist (supports ~)
# allowed_backends = ["opencode", "codex"] # optional backend allowlist for MCP calls and fallbacks
# require_worktree = false # true requires worktree: true for safe-edit / yolo MCP calls and refuses apply_worktree

[quota]
enabled = true # set false (or FREEMUX_NO_QUOTA=1) to disable all quota network/CLI lookups

[agents.reviewer]
description = "Read-only senior code reviewer"
backend = "opencode"
# model = "opencode/big-pickle"
permission = "read-only"
prompt_file = "examples/agents/reviewer.md"

[pipelines.review-and-fix]
description = "Investigate root cause, apply fix in a worktree, then review the diff"
# share_worktree = true # share one isolated worktree across chain steps (default true)

[[pipelines.review-and-fix.steps]]
name = "investigate"
backend = "deepseek"
permission = "read-only"

[[pipelines.review-and-fix.steps]]
name = "implement"
backend = "opencode"
permission = "safe-edit"
worktree = true
prompt = "Fix:\n{{input}}\n\nFindings:\n{{prev}}"
```

Pipeline templates support `{{input}}`, `{{prev}}`, `{{prev_name}}`, `{{prev_diff}}`, `{{step.N}}`, and `{{steps.<name>}}`.

---

## Local Session & Skill Notes

- **OpenCode, Kilo, Devin** keep sessions in SQLite databases; **Cline, Copilot, Kiro** in JSON files; **DeepSeek Harness** in compressed logs. Antigravity CLI (`agy`) sessions appear under Antigravity.
- **OpenCode runs started by `freemux`** write to a temporary state folder, so they show as `[MUX]` threads rather than OpenCode sessions.
- **`attach --raw`** is not available for OpenCode, Kilo, Devin and DeepSeek, which have no per-session text log.
- **Skills come with you per CLI:** Skills, plugins, MCP servers, and rule files configured in a CLI remain active when `freemux` invokes it (note: DeepSeek runs with `--profile headless`, and worktree runs snapshot uncommitted tracked and non-ignored untracked files as a temporary baseline while still skipping gitignored paths like `node_modules` and `target`, diffing and applying only the worker's changes).
