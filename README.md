# freemux

**The orchestration & shared-memory layer above your coding CLIs — not another coding agent.**

Download one ~12 MB Rust binary, run `fmx` (short for `freemux tui`), and orchestrate **10 coding CLI agents** (**OpenCode**, **Kilo**, **Claude Code**, **Codex**, **Cline**, **DeepSeek Harness**, **GitHub Copilot CLI**, **Devin CLI**, **Kiro CLI**, and **Antigravity CLI**) from a single terminal UI — with **no MCP or config files required**. Pull your current IDE chat locally with **`Ctrl+G`** (**0 IDE credits**, automatic secret redaction) and keep working without burning premium quota.

## Highlights

- **Claude Code's memory, on other CLIs:** set `Memory` to `proj` on the `F3 Run` tab and `freemux` attaches the project's `CLAUDE.md` and the auto memory Claude Code writes for that repository, read fresh on every run. Your OpenCode, Codex or Kilo worker starts with what Claude already learned. Read-only. These notes go to the backend you pick.
- **Secrets are redacted before context is shared:** in what `freemux` builds from your sessions, threads and notes, known API keys and tokens (`sk-` keys such as OpenAI and Anthropic, GitHub, Google, Slack, GitLab, Stripe, npm, Hugging Face, AWS access key ids), private key blocks and passwords inside connection URLs become `[REDACTED]`. It is a safety net, not a guarantee: plain `password=` or `.env` values, AWS secret keys and JWTs get through, and your prompt, attached files and `attach --raw` logs are sent as they are.
- **Continue an IDE chat for 0 credits (`Ctrl+G`):** attach a recent Antigravity, Claude Code, Codex or agent CLI session straight from local disk, with no LLM calls.
- **One conversation across CLIs:** start on one backend and continue on another in the same `[MUX]` thread. Failed attempts are noted so the next worker does not repeat them.
- **You approve edits first:** run in an isolated `git worktree`, review the diff with `F6`, and optionally have your test command checked and failures handed back to the worker.
- **Keep going when a free tier runs out:** automatic fallback chains, a live quota column per CLI, parallel second opinions and agent pipelines.

<img width="1917" height="1013" alt="image" src="https://github.com/user-attachments/assets/00ecd6b6-667d-4c7b-bf24-491bd324d2b3" />
*`freemux tui` (`Cyberpunk Obsidian` theme — press `F7` or `Ctrl+T` to cycle 22 built-in themes).*

### Philosophy: Why `freemux` Is Not Another Coding Agent

- **Don't replace your agents — multiplex them:** Claude Code, Codex, OpenCode, Kilo, Cline, DeepSeek Harness, GitHub Copilot CLI, Devin CLI, Kiro CLI, and Antigravity CLI already excel on their own. `freemux` is the ~12 MB Rust control plane *above* them — zero vendor lock-in, using the CLIs and subscriptions you already have.
- **Shared memory across IDEs and CLIs:** Pull live **Antigravity**, **Claude Code**, or **Codex** sessions straight from local disk with `Ctrl+G` (**0 IDE credits**, automatic `[REDACTED]` secret scrubbing), and use persistent `[MUX]` cross-CLI threads so you can start on one CLI/model and continue on another without losing context.
- **Spend premium credits on thinking, not boilerplate:** Keep your Manager IDE focused on architecture and hard debugging while free/low-cost CLIs handle Q&A, reviews, docs, tests, and scoped edits — with automatic fallback chains when free tiers hit rate limits.
- **Safe by default, zero config to start:** Run edits inside isolated `git worktree` sandboxes and review diffs with `F6` (`a` Apply / `x` Discard) before touching your working tree. **MCP (`freemux serve`) is 100% optional** — start immediately with `freemux tui` or `freemux run`.

### Demo Videos

**50s Feature Demo — Zero-Credit `Ctrl+G` IDE Session Bridge, Free TUI Q&A (No MCP), & 7 CLI Workers:**

https://github.com/user-attachments/assets/c5c97afc-8b25-4b47-bae2-16e06173ca92

**Overview Demo:**

https://github.com/user-attachments/assets/ad7d42f1-98bb-4c5c-b5d9-1a0c66260a18



## 30-Second Quick Start (No MCP, No Config Files)

### 1. One-line install (Windows, macOS & Linux)

**Windows (PowerShell):**
```powershell
irm https://raw.githubusercontent.com/adam0307a/freemux/main/scripts/install.ps1 | iex
```

**macOS / Linux:**
```bash
curl -fsSL https://raw.githubusercontent.com/adam0307a/freemux/main/scripts/install.sh | sh
```

Or download a prebuilt binary (~12 MB) manually from [GitHub Releases](https://github.com/adam0307a/freemux/releases/latest), or build from source:

```bash
cargo build --release
```

### 2. Launch the Terminal UI

```bash
fmx            # shortcut for `freemux tui`
```

`fmx` takes the same flags as `freemux tui` (`fmx --attach antigravity`, `fmx --cwd <dir>`). That's it — **no JSON config, no TOML file, no MCP setup needed.** `freemux` auto-detects every coding CLI installed on your machine and lets you start immediately:

> **Agent can't run a command or edit a file?** Runs start `read-only`. Set `Permission` to `safe-edit` on the `F3 Run` tab (`yolo` removes all limits, use with care). The TUI shows what the selected mode allows and remembers your choice; CLI and MCP defaults are unchanged.

- **Free / low-cost Q&A & coding tasks:** Pick any installed CLI (including free-tier models via **OpenCode**, **Kilo**, **Cline**, **DeepSeek Harness**, **GitHub Copilot CLI**, **Devin CLI**, **Kiro CLI**, or **Antigravity CLI**), leave `Model` blank to use its automatic default, type a prompt, and press `Enter`.
- **Continue any chat with 0 credits (`Ctrl+G`):** Attach a recent session from **Antigravity**, **Claude Code**, **Codex**, **OpenCode**, **Kilo**, **Cline**, **Copilot**, **Devin**, **Kiro**, or **DeepSeek Harness** directly from local disk — no LLM calls, automatic API-key redaction (`[REDACTED]`), toggleable `Chat only` / `Full trace` / `Full history` preview — then ask follow-up questions or delegate edits to cheaper/free workers.
- **Attach files & screenshots effortlessly:** Type `@` inside `Prompt` or `Files` for fuzzy file/image autocomplete, drag-and-drop paths, or press `Alt+V` / `Ctrl+V` to paste a clipboard screenshot (`Win+Shift+S`).
- **One-shot CLI without even opening the TUI:**
  ```bash
  # Ask a quick question or delegate a task directly from your shell
  freemux run --backend opencode "Explain how auth middleware works in this repo"

  # Or attach your latest Antigravity / Claude Code / Codex session and open the TUI
  freemux attach antigravity latest
  ```

## The Core Idea: Save Premium Credits Where It Counts

Top-tier AI IDEs like **Antigravity**, **Claude Desktop**, **Claude Code**, **Codex**, and **Cursor** shine at architecture, planning, and complex multi-file engineering — but burning their premium quotas on routine questions, code reviews, boilerplate edits, docs, or unit tests drains credits fast.

| Layer | How you use it | What it handles | Why |
| --- | --- | --- | --- |
| **Manager IDE** *(heavy thinking)* | **Antigravity**, **Claude Desktop**, **Codex**, **Claude Code**, **Cursor** | Architecture, planning, core features, tricky debugging | Save premium credits for hard problems |
| **Free / Low-Cost Q&A & Tasks** *(standalone TUI/CLI — no MCP)* | `freemux tui` / `freemux run` + `Ctrl+G` IDE session bridge | *"Explain this function"*, *"Where is auth handled?"*, follow-up questions on your IDE chat, scoped edits, tests, docs | **0 setup, 0 IDE credits** — use free/cheap CLI models right from a ~12 MB terminal UI |
| **Automated Subagents** *(optional MCP)* | `freemux serve` connected to your IDE | IDE automatically calls `run_agent` on roles (`qa`, `reviewer`, `investigator`, `test-writer`, etc.) | Hands-free delegation when you want it |

## Feature Highlights

- **Zero-config start:** Works out of the box with `freemux tui` — MCP and `freemux.toml` are completely optional.
- **Dual Memory (IDE Session Bridge + Cross-CLI Thread Memory):** Combine `Ctrl+G` local IDE context (**Antigravity**, **Claude Code**, **Codex**) with `freemux`'s own persistent cross-CLI thread memory (`~/.freemux/threads/`) and, in the TUI's project memory mode, your notes (`.freemux/memory.md`), the project's `CLAUDE.md` and Claude Code's auto memory for the repository (read-only) — start on `opencode`, continue on `deepseek` or `cline` with zero lost context, and resume old `[MUX]` threads anytime via `Ctrl+G` (`Ctrl+N` starts a fresh thread). Project mode is remembered once chosen and sends those notes to whichever backend you run; only known secret formats are redacted.
- **Safe `git worktree` isolation + TUI Diff Review (`F6`):** Toggle `Worktree: on` (or `--worktree` / MCP `worktree: true`) to run edit tasks in a detached temporary worktree, inspect the color-coded unified diff in the TUI, and press **`a` Apply** or **`x` Discard** — your main working copy is never touched until you approve.
- **Parallel fan-out (`freemux parallel` / MCP `run_parallel`):** Send one prompt to several backends at once for independent second opinions, or run independent edits side by side, each in its own worktree. Results come back together in task order.
- **Verified worktree diffs (`--verify` / MCP `verify` / `[defaults] verify`):** After a worker edits inside its worktree, `freemux` runs your check (e.g. `cargo test`) there. The result is attached to the diff, and a failing check turns the run into `verify_failed`, so broken patches never look like successes. With a `verify` command set, a failing check is handed back to the same worker, with the check's output, for up to `[defaults] verify_retries` fix attempts (default 2, max 5; `0` turns it off) before the run is reported as `verify_failed`. A check that could not start at all (missing toolchain) is never retried. The fixing stays on the cheap model instead of landing on your premium one; each retry uses that backend's quota again and can take up to `timeout_sec` plus a verify run.
- **Background jobs over MCP (`background: true`):** `run_agent`, `run_chain` and `run_parallel` can return a `job_id` immediately; poll with `job_status` / `job_result` (with `wait_sec`) and stop with `cancel_job`, so long runs never hit the host's tool-call timeout.
- **Automatic fallback chains:** Configure `fallback = ["kilo", "cline", "deepseek"]` in `freemux.toml` (or `--fallback kilo,cline`) so if a free-tier model hits a rate limit or fails, `freemux` automatically retries on the next installed CLI with zero interruption.
- **Quota & usage visibility:** `F1 Backends` (and `freemux doctor`) shows a live **Quota** column per CLI — 5h/7d usage bars with reset times, prepaid balances (Kilo, DeepSeek, Cline, Devin), OpenCode message counts per model, and an overall `ok`/`low`/`exhausted`/`unknown` level, so you can route away from a rate-limited backend before a run fails.
- **Agent Pipelines (`freemux chain` / `Chain` field / `run_chain`):** Feed the output (and `git worktree` diff) of Agent A directly into Agent B using shorthand (`deepseek->opencode:safe-edit->claude`), reusable `[[pipelines.<name>.steps]]` in `freemux.toml` with `{{input}}`, `{{prev}}`, `{{prev_diff}}`, `{{step.N}}`, `{{steps.<name>}}`, the TUI `Chain` row, or MCP `run_chain`.
- **Built-in `freemux` Skill Installer (`freemux skill` / `F1` → `s`):** Ships an embedded [skills/freemux/SKILL.md](skills/freemux/SKILL.md) teaching any host agent (Antigravity, Claude Code, Codex, OpenCode, Kilo, Cline, DeepSeek) when and how to orchestrate workers and pipelines — installable in one keypress inside the TUI or via `freemux skill install --all`.
- **10 CLI backends in one ~12 MB Rust binary:** Route tasks to `opencode`, `kilo`, `claude`, `codex`, `cline`, `deepseek` (`dsh`), `copilot` (GitHub Copilot CLI), `devin` (Devin CLI), `kiro` (Kiro CLI, `kiro-cli`), or `agy` (Antigravity CLI). Google sunset Gemini CLI, so `gemini` is accepted as an alias for `agy` in configs, `--backend` and MCP calls; Devin, Kiro and Antigravity are also found in their default install folders under `%LOCALAPPDATA%` when not on `PATH` with zero Node/Python wrapper overhead.
- **Pure-Rust `ratatui` TUI (~3 MB RAM idle, ~15 MB while running; agent CLI processes not included):** Backends status, built-in role templates (`qa`, `reviewer`, `investigator`, `implementer`, `security-auditor`, `test-writer`, `architect`, `refactorer`, `doc-writer`), `.md` role import, live JSON activity stream, and session history — works over SSH on Windows, macOS, and Linux.
- **Use it away from your desk:** Leave the PC on and drive `fmx` from your phone over Tailscale + SSH (Termius), or through AnyDesk / RustDesk remote desktop — no `freemux` server or open ports needed. See [Use freemux From Your Phone, Away From Home](#use-freemux-from-your-phone-away-from-home).
- <img width="1281" height="304" alt="image" src="https://github.com/user-attachments/assets/edca20f5-9de0-42cf-9246-fb32c9343489" />
- <img width="1237" height="216" alt="image" src="https://github.com/user-attachments/assets/2df7288f-d96d-412c-9b31-e1075a488a5c" />

- **Windows-first reliability:** Unwraps npm/Desktop `.cmd` shims directly to native executables or `node.exe <script>` without spawning `cmd.exe`, closes `stdin = null` to prevent pipe deadlocks, kills full process trees on timeout/cancel, and isolates OpenCode state per run to avoid desktop DB locks.

## Your CLI Sessions Show Up Too

`Ctrl+G` lists the chats you had directly in each agent CLI, next to the IDE ones. The stores are read in parallel, so each source appears in the list as soon as it has been read; they are opened read-only and nothing is cached.

- **OpenCode, Kilo, Devin** keep sessions in SQLite databases; **Cline, Copilot, Kiro** in JSON files; **DeepSeek Harness** in compressed logs. Antigravity CLI (`agy`) sessions appear under Antigravity.
- **OpenCode runs started by `freemux`** write to a temporary state folder, so they show as `[MUX]` threads rather than OpenCode sessions.
- **`attach --raw`** is not available for OpenCode, Kilo, Devin and DeepSeek, which have no per-session text log.

## Your Skills Come With You

`freemux` doesn't replace your agents. It runs the CLI you already installed (`opencode`, `kilo`, and the others) as the backend, under your own user account and with your own config. So a skill that is installed and active in that CLI is active through `freemux` too. The same goes for its plugins, MCP servers and rule files such as `AGENTS.md`. There is nothing to set up a second time.

For example, if OpenCode is configured to always answer in a terse "caveman" style, it answers that way when you run it from `freemux`.

- **It is per CLI.** A skill you added to OpenCode is not copied to Kilo, Claude Code or any other backend.
- **It has to be in the config.** Something you only switched on inside an open chat (for example by typing a slash command) stays in that chat, because `freemux` starts its own session.
- **Worktree runs only see committed project files.** Global skills still load, but project-level skills or rules that are untracked or ignored by git are not in the temporary worktree.
- **DeepSeek runs with its `headless` profile,** so its setup can differ from your interactive one.

## Use freemux From Your Phone, Away From Home

`freemux` is a terminal UI, so you do not have to be sitting at your computer to use it. Leave the PC on at home, connect to it from your phone — from mobile data, another Wi-Fi network, or anywhere else — and drive the same `fmx` you use locally. This needs no `freemux` server, no open modem port, and no new code; you are reusing connection tools that already exist.

### 1. Lightweight and recommended: Tailscale + SSH (Termius)

Tailscale puts your PC and phone on one private, encrypted network wherever they are. The PC gets a private `100.x.x.x` address, so there is no router port forwarding and no need for a public IP or for both devices to share a network. If a direct path is impossible, Tailscale relays the traffic for you.

1. Install **Tailscale** on the PC and on the phone, and sign in with the same account on both.
2. Enable the SSH server on the PC and set it to start automatically — the built-in OpenSSH Server optional feature on Windows, the SSH server on macOS/Linux.
3. Install **Termius** (or any SSH app) on the phone and add a host: the PC's Tailscale IP, port `22`, and your PC username with a password or SSH key.
4. Connect, `cd` into your project, and run `fmx`. Rotate the phone to landscape.

Phone SSH apps provide an extra key row for `Ctrl`, `Esc`, `Tab`, arrow and `F` keys, which the TUI needs; the bottom of each screen shows the keys for that screen. For a quick one-off job you can skip the TUI forms entirely:

```bash
freemux run --backend opencode "run the tests and summarize the failures"
```

> **Connect as the account that has your agents.** Normally that is your main PC user — the one under which `freemux`, OpenCode, Kilo, Codex and the other backends are installed, logged in, and on `PATH`. A brand-new SSH-only user starts with an empty profile: `fmx` may not even be found, and every backend shows as missing. If you really want a dedicated remote user, install `freemux` and every CLI under that profile too, with their own logins.
>
> Before you leave, check in the Tailscale admin console that the PC's key will not expire while you are away, and test once with Wi-Fi off, on mobile data.

### 2. Visual and simplest: AnyDesk or RustDesk

If SSH and Tailscale feel unfamiliar, remote desktop does the same job with a picture: install **AnyDesk** or **RustDesk** on the PC and on the phone, connect by the PC's ID, and you see the actual desktop. Open a terminal there and run `fmx` exactly as you would at home — no SSH concepts needed, and you can also drive your IDE or other GUI apps the same way.

The trade-off is weight: the whole desktop is streamed to a small phone screen, so pinching and zooming come with it. For terminal-only work SSH is lighter and easier to type in; remote desktop is better when you need the GUI too.

There is also an indirect route worth knowing: if your Manager IDE (Antigravity, Claude, …) offers remote control, the agent running on your PC can call `freemux` itself — through its MCP tools (`run_agent`, …) or by running `freemux run` in its terminal. You type the instruction in the IDE app, and `freemux` still executes on the PC with your installed backends. The TUI screen itself does not stream there; you drive it by asking the agent.

### Security and limits

Anyone who can open this terminal can run commands as that user and use your installed agents and their subscriptions — treat the connection like handing over your keyboard.

- **Never port-forward SSH (port 22) to the internet.** Reach the PC only through the Tailscale private network, or through a trusted remote-desktop account.
- Prefer an SSH key over a password; if you use a password, make it long and unique. Turn on two-factor authentication for your Tailscale and remote-desktop accounts.
- Leave runs `read-only` and raise the permission to `safe-edit` or `yolo` only when the task needs it.
- The PC must stay powered on and awake: disable sleep, and let Tailscale and SSH start with Windows. None of these tools can wake a sleeping or switched-off PC, or survive a power cut.
- A dropped connection ends the SSH session and the TUI/run inside it — there is no detached session waiting on the PC side. Keep the phone app in the foreground during a run, and start long jobs from the desk when you can.
- **macOS/Linux hosts: use `tmux` or `screen`** to keep long chains and parallel runs alive through a dropped connection. Start `tmux new -s fmx`, run `fmx` (the TUI) or a one-shot `freemux run` / `chain` / `parallel` command inside it, and after reconnecting run `tmux attach -t fmx` (with `screen`: `screen -S fmx`, then `screen -r fmx`). Neither ships with native Windows, and neither survives the host sleeping or rebooting.

## Terminal UI

| Tab | What it shows |
| --- | --- |
| **`F1` Backends** | All ten CLIs with `ready`/`missing` status, a live **Quota** column (5h/7d usage bars, credit balance, `exhausted`/`low` levels and reset times), how each npm/Desktop shim was resolved, skill status, and the exact command. `r` re-detects and refreshes quota, `s` opens the interactive Skill Manager (`SKILL.md` installer), `Enter` sends the backend straight to the Run form. |
| **`F2` Roles** | Optional reusable roles from `freemux.toml` plus a scrollable detail pane. `Enter` loads into Run, `n` creates a role, `t` adds from built-in templates, `i` imports `.md` agent files/folders, `e` edits, `d` deletes. |
| **`F3` Run** | Form (`Role`, `Backend`, `Chain`, `Model` with auto-default hint, `Permission`, `Cwd`, `Files` with `@` picker, `Session`, `IDE Ctx` with `Ctrl+G`, multi-line `Prompt`) next to a live **Activity** log and scrollable **Result** pane. |
| **`F4` History** | Every run in the session with status, elapsed time, and `session_id`. `s` continues the conversation in Run, `w` exports the result to Markdown. |

### Key Bindings

| Key | Action |
| --- | --- |
| `F1`–`F4` / `Alt+1`–`Alt+4` | Switch tab |
| `Tab` / `Shift+Tab` / `↑` `↓` | Move between fields (inside multi-line `Prompt`, `↑` `↓` move the cursor) |
| `Tab` / `Shift+Tab` (on `F2 Roles`, `F4 History`) | Switch between the list and detail panes |
| `←` `→` or `Space` | Cycle selector fields (`Role`, `Backend`, `Permission`) |
| `@` (in `Files` or `Prompt`) | Open fuzzy file & image picker for `Cwd` (`[IMG]` badges, `↑` `↓` / mouse scroll, `Enter`/`Tab` attach) |
| `Ctrl+G` | Open **Attach IDE Session** picker (IDE, `freemux` and agent CLI sessions; only sources found on this machine are listed) — `F2` filter source, `F3`/`Ctrl+O` cycle `Chat only` → `Full trace` → `Full history` (nothing cut; can be very large — CLI: `--history`), `F4` toggle grouping by project vs newest first, `Enter` attach with 0 IDE credits |
| Drag & drop / `Alt+V` (`Ctrl+V`) | Drop files/images or paste a clipboard screenshot (`Win+Shift+S`) as a PNG attachment |
| `Enter` (in `Prompt`) / `Ctrl+R` / `F5` | Start a run (auto-clears `Prompt`; use `Shift+Enter` or `Ctrl+J` for a newline, `Alt+↑` to recall last prompt) |
| `F6` / `Ctrl+Y` | Open Worktree Diff Review (`a` Apply, `x` Discard, `c` copy path, `o` open folder) / copy worktree path |
| `s` (on `F1 Backends`) | Open **Skill Manager** (`Enter`/`i` install, `a` install all detected, `x` remove `skills/freemux/SKILL.md`) |
| `F8` | Show / hide agent **thinking** (dim italic `∴` lines in Activity — OpenCode/Kilo, Claude Code, Cline, Codex, DeepSeek) |
| `F7` / `Ctrl+T` | Open **Theme Picker** across **22 themes** (`↑↓`/wheel live preview, `Enter` apply & save to `~/.freemux/theme`, `Esc` revert) |
| `F10` / `Shift+F10` | **Transparency** in 10% steps (0–100%, saved to `~/.freemux/transparency`). The background is left unpainted; under Windows Terminal freemux also writes the profile's `opacity` to `settings.json` (backup: `settings.json.freemux-backup`, restored at 0%; other tabs of that profile change too). Elsewhere set the opacity in your terminal |
| `Ctrl+X` | Cancel the active run (terminates the full process tree) |
| Agent questions | When an **OpenCode / Kilo** agent calls its `question` tool, a panel opens over the TUI: `Tab`/`←→` switch questions, `↑↓` or `1-9` pick, `Enter` confirm (the last option types your own answer), `Esc` dismiss. Waiting for your answer does not count toward the run timeout. |
| `Ctrl+A` / `Ctrl+D` / `Ctrl+Backspace` | Select all / clear field / delete word backwards |
| `Ctrl+L` | Clear activity log and result |
| `Ctrl+Q` / `q` | Quit (`q` works everywhere outside text inputs) |
| Mouse wheel / touchpad | Scroll Activity, Result, Session Picker (`Recent Sessions` & `Preview`), and `@` File Picker |
| Mouse drag | Select text inside any pane (bounded cleanly without borders) and **auto-copy to clipboard on release** (no `Ctrl+C` needed) |

## CLI Commands

| Command | Purpose |
| --- | --- |
| `freemux tui [--attach antigravity]` | Interactive terminal UI (recommended starting point — no config required) |
| `fmx [--attach antigravity]` | Shortcut for `freemux tui`, installed next to `freemux`; every flag goes to the TUI |
| `freemux attach <antigravity\|claude\|codex\|opencode\|kilo\|cline\|copilot\|devin\|kiro\|deepseek> [id\|latest]` | Extract a clean redacted local session snapshot (0 IDE credits) and open the TUI ready for follow-up questions |
| `freemux run --backend <name> [--fallback a,b] [--worktree [--verify "<cmd>"]] "<prompt>"` | One-shot subagent run or quick Q&A from the shell (`-f <file>`, automatic fallback chain, isolated `git worktree` diff checked by `--verify`) |
| `freemux chain --steps "deepseek->opencode:safe-edit" "<prompt>"` | Sequential output → input multi-agent pipeline (`--pipeline <name>`, `-s <step>`, `--worktree`, `--verify "<cmd>"`, `--list`) |
| `freemux parallel -b agy,codex,opencode "<prompt>"` | Same prompt on several backends/roles at once (`-a <role>`, `--worktree`, `--verify "<cmd>"`, `--max-concurrency N`) |
| `freemux skill [status\|install --all\|remove\|print]` | Install or manage the built-in `freemux` skill across detected CLI & IDE skill folders |
| `freemux doctor [--json] [--no-quota]` | Detect installed CLI backends (`opencode`, `kilo`, `claude`, `codex`, `cline`, `deepseek`, `copilot`, `devin`, `kiro`, `agy`) with live quota/usage (`--no-quota` skips network lookups) |
| `freemux sessions [source] [--json]` | List recent local IDE and agent CLI sessions with short IDs and titles |
| `freemux list [--json]` | List configured roles (if using `freemux.toml`) |
| `freemux serve` *(optional)* | Run as an MCP stdio server for Manager IDE integration |

---

## Optional: Connect to Your Manager IDE Over MCP

> **Skip this section if you only want the TUI or CLI.** Connect MCP only when you want Antigravity, Claude Desktop, or Claude Code to delegate tasks to worker agents automatically via `run_agent`.

<details>
<summary><strong>Antigravity / Claude Desktop JSON snippet</strong></summary>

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

</details>

<details>
<summary><strong>Claude Code one-liner</strong></summary>

```bash
claude mcp add freemux -- /path/to/freemux serve
```

</details>

<details>
<summary><strong>Optional <code>freemux.toml</code> reusable roles</strong></summary>

You can create and edit roles visually inside `freemux tui` (`F2 Roles` → `t` for built-in templates or `n` for new role), or copy `agents.example.toml` to `freemux.toml`:

```toml
[defaults]
permission = "read-only"
timeout_sec = 0 # 0 = no timeout
isolate_state = true
# verify = "cargo test" # checked inside every worktree diff
# verify_retries = 2 # hand a failing check back to the same worker up to 2 times (default)
# write_tests = true # edit-capable runs are asked to add tests and run them (default; false disables)

[agents.reviewer]
description = "Read-only senior code reviewer"
backend = "opencode"
# model = "opencode/big-pickle"
permission = "read-only"
prompt_file = "examples/agents/reviewer.md"
```

Even without `freemux.toml`, MCP `run_agent` works out of the box when your IDE passes `backend` directly.

**MCP Tools exposed by `freemux serve`:**
- `list_backends` — Detects installed CLI backends and how each binary/shim is resolved.
- `list_agents` — Lists configured worker roles from `freemux.toml`.
- `run_agent` — Delegates a task to a configured `agent` role and/or explicit `backend` (`model`, `permission`: `read-only` / `safe-edit` / `yolo`, `files`, `session_id`, `fallback`, `worktree`, `verify`, `timeout_sec`, `background`).
- `list_pipelines` / `run_chain` — Lists and runs sequential output → input pipelines (`steps`, `pipeline`, `worktree`, `verify`, `background`).
- `run_parallel` — Runs independent tasks concurrently (`tasks` and/or `backends` shorthand, shared `prompt`/`cwd`/`permission`/`worktree`/`verify`, `max_concurrency`, `background`).
- `job_status` / `job_result` / `cancel_job` — Track, collect (`wait_sec` up to 300) and cancel background jobs. Jobs live in memory only while `freemux serve` runs.

</details>

> For a headless MCP-only binary without TUI dependencies, build with `cargo build --release --no-default-features`.

## Roadmap

- `freemux setup <antigravity|claude-desktop|claude-code|cursor>` one-command host installer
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
