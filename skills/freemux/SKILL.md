---
name: freemux
description: Delegate work to external coding CLI subagents (OpenCode, Kilo, Claude Code, Codex, Cline, DeepSeek Harness, GitHub Copilot CLI, Devin CLI, Kiro CLI, Antigravity CLI), run them in parallel or in the background, and chain output->input pipelines via freemux. Use for a second opinion or review from one or several other model families, parallel or isolated git worktree edits checked by a test command, codebase exploration, tests, docs, multi-agent chains (investigate -> implement -> review), offloading well-scoped work to free or cheaper models, or checking which backends, roles and pipelines are installed.
---

# freemux — Multi-Agent Orchestration & Shared Memory

`freemux` is the orchestration and shared-memory control plane above coding CLIs — not another coding agent. Keep your primary session focused on architecture, tough debugging, and final synthesis while offloading well-scoped tasks or chained workflows to other CLI workers.

## When to Delegate via `freemux`

Delegate when a task is self-contained, parallelizable, repetitive, or better served by a different model family:
- Independent code reviews, security audits, or second opinions from another model family
- Scoped edits, tests, docstrings, migrations, or refactors inside isolated `git worktree` sandboxes (`worktree: true` / `--worktree`), several in parallel if they touch different files
- The same question to several model families at once, or independent edits side by side (`run_parallel` / `freemux parallel`)
- Codebase investigation, dependency tracing, or root-cause scans (`permission: "read-only"`)
- Multi-step output→input pipelines where one agent investigates, another implements, and a third reviews (`run_chain` / `freemux chain`)
- Bulk or repetitive work where a free or cheaper backend is good enough

Do **not** delegate tiny 1-file checks that take less time to read directly than to spawn a subprocess.

## 1. Discovery (Run First)

If the `freemux` MCP server is connected, prefer MCP tools; otherwise use the `freemux` CLI:

- **Available CLIs:** MCP `list_backends` or `freemux doctor --json`
- **Configured roles (`[agents.*]`):** MCP `list_agents` or `freemux list --json`
- **Configured pipelines (`[pipelines.*]`):** MCP `list_pipelines` or `freemux chain --list --json`

Only pick a backend with `"available": true` in the JSON (plain `freemux doctor` shows it as `ready`; `missing` means not installed). Leave `model` empty to use that CLI's configured default unless a specific model is needed. Prefer a configured role (`agent`) over a raw `backend` when one fits the task.

### Choosing a backend

Rough guidance only — the user's own accounts, plans and `freemux.toml` roles take precedence:

| Need | Good first pick | Why |
|------|-----------------|-----|
| Bulk exploration, cheap first pass | `opencode`, `kilo`, `cline`, `deepseek`, `copilot`, `devin`, `kiro`, `agy` | Often run on free or low-cost models (`copilot`, `devin`, `kiro` and `agy` use the signed-in account's plan; `devin` is fast for small tasks); pair with `fallback` |
| Large-context reading across many files | `agy` | Gemini-family long-context models (`gemini` is accepted as an alias for `agy`; Google moved consumer Gemini CLI access to Antigravity CLI) |
| Careful implementation or final review | `claude`, `codex` | Stronger reasoning, usually paid |
| Second opinion on your own work | Any backend from a *different* model family than yours | Catches blind spots you share with yourself |

Free tiers rate-limit: give cheap backends a `fallback` list. Long or uncertain jobs: set `timeout` (seconds; `0` = none).

## 2. Single-Agent Delegation (`run_agent` / `freemux run`)

- **MCP:** Call `run_agent` with `{ backend (or agent), prompt, cwd, permission, files, fallback, worktree, session_id }`.
- **CLI:**
  ```bash
  freemux run --backend opencode --permission read-only --cwd . "Trace how auth tokens are refreshed"
  freemux run --agent reviewer --fallback kilo,deepseek --cwd . "Audit src/auth.rs for edge cases"
  freemux run --backend opencode --permission safe-edit --worktree "Fix null check in src/parser.rs"
  freemux run --backend agy --json --timeout 600 "Summarize the module layout of src/"
  freemux run --backend opencode --permission safe-edit --worktree --verify "cargo test" "Fix the off-by-one in src/range.rs"
  ```

### Key Options
- `permission`: `read-only` for analysis/review; `safe-edit` or `yolo` only for edits, and then prefer `worktree: true`.
- `worktree`: runs in a temporary detached git worktree and returns a unified diff to review; the user's working copy is not touched until you call `apply_worktree` (section 5).
- `verify`: shell command (e.g. `"cargo test"`, `"pnpm lint"`) run inside the worktree after the worker finishes, only if it changed files. Requires `worktree`. The outcome is in `worktree.verify` (`passed`, `exit_code`, `output_tail`), and a failing check turns the status into `verify_failed`. The worktree is a fresh checkout without ignored files such as `node_modules`; include install steps in the command when needed. `[defaults] verify` in `freemux.toml` applies it to every worktree run; pass `""` to skip it. It runs only after a successful worker run and gets its own `timeout_sec`. In a chain, `verify_failed` stops the chain unless `stop_on_error: false`; then the next step sees the failing output and can fix it.
- `background`: return a `job_id` at once instead of waiting (see section 4). Use it for anything that may take longer than about a minute.
- `fallback`: ordered backup backends (e.g. `["kilo", "cline", "deepseek"]`) tried automatically on rate limits or errors. Before retrying a fallback inside an isolated worktree, `freemux` automatically resets the worktree back to its clean baseline (or current chain checkpoint) so partial edits never bleed between attempts.
- `files`: attach relevant file/image paths so workers start grounded instead of searching blindly. `claude`, `codex`, and `devin` stream long prompts over `stdin` (`prompt_stdin: true` in `list_backends`), while `opencode` and `kilo` automatically spill oversized prompts to temp `-f` files so large chain handoffs do not hit OS argv limits.
- `session_id`: MCP responses return it in `_meta.session_id`; pass it back to continue the same worker conversation.

## 3. Output → Input Agent Pipelines (`run_chain` / `freemux chain`)

Use pipelines when Step 1's findings or diff should feed directly into Step 2 (and Step 3):

- **MCP `run_chain`:**
  ```json
  {
    "steps": "deepseek->opencode:safe-edit->claude:read-only",
    "prompt": "Find the bug causing stale cache reads and produce a minimal fix",
    "cwd": ".",
    "worktree": true
  }
  ```
- **CLI `freemux chain`:**
  ```bash
  # Shorthand chain (target[@model][:permission][=prompt template])
  freemux chain --steps "deepseek->opencode:safe-edit->claude:read-only" --worktree "Fix stale cache bug"

  # Detailed steps with templates
  freemux chain \
    -s "deepseek:read-only=Investigate: {{input}}" \
    -s "opencode:safe-edit=Implement a minimal patch using these findings:\n{{prev}}" \
    -s "claude:read-only=Review this diff for regressions:\n{{prev_diff}}\n\nNotes:\n{{prev}}" \
    --worktree "Fix stale cache bug"

  # Named TOML pipeline from freemux.toml ([pipelines.<name>])
  freemux chain --pipeline review-and-fix "Audit and fix src/cache.rs"
  ```

### Pipeline Template Variables
- `{{input}}`: Original task prompt
- `{{prev}}`: Previous step's text output
- `{{prev_name}}`: Previous step's name
- `{{prev_diff}}`: Previous step's unified `git worktree` diff (if any)
- `{{step.N}}` / `{{steps.<name>}}`: Output from a specific earlier step (1-based index or step name)

When no custom `prompt` is given on step `N > 1`, `freemux` automatically injects `{{input}}`, `{{prev}}`, and `{{prev_diff}}` as a structured handoff (large step outputs are automatically bounded/spilled to temp files).

By default, worktree-enabled chains **share one worktree** (`share_worktree: true`, configurable on `run_chain`, `[pipelines.<name>] share_worktree = false`, or CLI `--no-share-worktree`), creating a git checkpoint commit after each step so subsequent steps build on prior edits and return a single cumulative diff. If a fallback runs mid-chain, only the current step is reset to its checkpoint.

## 4. Parallel Runs & Background Jobs

**Parallel (`run_parallel` / `freemux parallel`):** independent tasks run at the same time (default 4 at once, max 16 tasks), results come back in task order with an overall `success` / `partial` / `error`.

- **Same prompt, several model families** (second opinions, consensus):
  ```json
  { "backends": ["agy", "codex", "opencode"], "prompt": "Review this diff for bugs: ...", "cwd": ".", "permission": "read-only" }
  ```
- **Different tasks, each in its own worktree:** top-level `prompt`/`cwd`/`permission`/`files`/`timeout_sec`/`fallback`/`worktree`/`verify` are inherited by tasks that omit them.
  ```json
  { "cwd": ".", "permission": "safe-edit", "worktree": true, "verify": "cargo test",
    "tasks": [ { "backend": "opencode", "label": "parser", "prompt": "Add tests for src/parser.rs" },
               { "backend": "kilo", "label": "docs", "prompt": "Document the public API in src/lib.rs" } ] }
  ```
- CLI: `freemux parallel -b agy,codex -a reviewer --permission read-only "Review src/auth.rs"`

Only run tasks in parallel when they touch different files; otherwise their diffs will conflict when applied.

**Background jobs (MCP only):** add `"background": true` to `run_agent`, `run_chain` or `run_parallel`. The call returns `{ "job_id": ... }` immediately; then:
- `job_result { job_id, wait_sec }` waits up to `wait_sec` (max 300) and returns the original tool result once finished (`_meta.job.status`: `running` / `completed` / `failed` / `cancelled`). Keep `wait_sec` under your host's tool timeout (around 50 is safe) and call again while it is `running`.
- `job_status { job_id? }` gives a quick snapshot (all jobs when `job_id` is omitted). `cancel_job { job_id }` stops a job and its CLI processes.
- Standard MCP `notifications/cancelled` notifications cancel in-flight synchronous `run_agent` / `run_chain` / `run_parallel` requests as well.
- Jobs live in memory only while the `freemux` MCP server runs; do other work while a job runs instead of polling in a tight loop.

## 5. Using the Results

A worker's output is a **report, not proof**. Before telling the user something is done or true:

1. **Read findings critically.** Spot-check cited files and lines yourself; workers on cheap models can hallucinate paths or APIs.
2. **Review every diff.** With `worktree`, the change comes back as a unified diff and is *not* applied. Check `worktree.verify` first: a `verify_failed` diff needs fixing (send the `output_tail` back to the worker via `session_id`, or fix it yourself; `freemux` has already done that for you up to `[defaults] verify_retries` times (default 2), so a diff that is still `verify_failed` has survived those attempts). Workers that can edit (`safe-edit` / `yolo`) are also asked to add tests for their change and run them (`[defaults] write_tests`, on by default), so you rarely need to request tests in the prompt. Then finish every worktree you were given: `apply_worktree { cwd, worktree_path }` for a change you accept, `discard_worktree { cwd, worktree_path }` for one you reject (CLI: `freemux worktree apply <id>` / `freemux worktree discard <id>`, and `freemux worktree list` shows what is left over). Never save the returned diff and `git apply` it: that text has secrets replaced by `[REDACTED]` and is cut off when `truncated` is true. After applying, run the project's tests in the real working copy.
3. **Without `worktree`,** edits land directly in `cwd`: inspect `git diff` before continuing.
4. **On failure,** check which backend actually ran (fallbacks may have kicked in) and whether it timed out, before retrying with a different backend or a narrower prompt.

## 6. Platform Notes

- **Windows:** `verify` commands run through `cmd /D /S /C` (on macOS/Linux `sh -c`). `freemux` resolves npm `.cmd` shims and Node script wrappers to the real executable itself, so backends work from PowerShell, Git Bash or cmd without extra setup. If a backend is `missing`, run `freemux doctor` to see how it was resolved.
- **Shared memory:** project notes live in `.freemux/memory.md`; cross-CLI threads in `~/.freemux/threads/`. Read them for context; write to them only when the user asks. In the TUI's project memory mode, `CLAUDE.md` and Claude Code's auto memory are attached too (read-only).
- Human-facing TUI/CLI features (`freemux tui` / `fmx`, `F12` / `Ctrl+B` or `--wallpaper`, `freemux attach`, `freemux skill install`) are documented in the README and `docs/reference.md`; you rarely need to call them.

## Safety Rules

1. Never pass API keys, tokens, or secrets inside prompts or `--files`.
2. Default to `read-only` unless file modifications are explicitly requested.
3. For unattended multi-file edits, prefer `--worktree` / `worktree: true` so changes can be reviewed before touching the working tree.
4. Never apply a worker's diff or report a worker's result as done without verifying it yourself.
