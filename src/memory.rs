//! Persistent local `freemux` conversation threads and optional project memory.
//!
//! Enables **cross-CLI continuity**: ask Turn 1 on `opencode`, switch to
//! `deepseek` or `cline` on Turn 2 (or recover via automatic fallback), and
//! keep the exact same conversation memory — all locally on disk with zero LLM
//! calls and automatic API-key redaction.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::claude_context::ClaudeContext;
use crate::config::home_dir;
use crate::sessions::redact_secrets;

const MAX_THREAD_CONTEXT_CHARS: usize = 48 * 1024;
const MAX_PROJECT_MEMORY_CHARS: usize = 16 * 1024;
const MAX_TURN_PROMPT_CHARS: usize = 4_000;
const MAX_TURN_RESULT_CHARS: usize = 8_000;
/// Only the most recent hard failures are kept in the rendered context, each one short.
const MAX_FAILED_ATTEMPTS: usize = 5;
const MAX_FAILED_PROMPT_CHARS: usize = 300;
const MAX_FAILED_RESULT_CHARS: usize = 500;

/// Controls which `freemux`-owned memory layers are injected into a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MemoryMode {
    /// Do not inject `freemux` thread or project memory.
    Off,
    /// Inject and persist the active cross-CLI `freemux` thread (default).
    #[default]
    Thread,
    /// Inject the active `freemux` thread plus `<cwd>/.freemux/memory.md` if present.
    ThreadAndProject,
}

impl MemoryMode {
    pub const ALL: [MemoryMode; 3] = [
        MemoryMode::Thread,
        MemoryMode::ThreadAndProject,
        MemoryMode::Off,
    ];

    pub fn from_index(idx: usize) -> Self {
        Self::ALL.get(idx).copied().unwrap_or(MemoryMode::Thread)
    }

    pub fn to_index(self) -> usize {
        Self::ALL.iter().position(|m| *m == self).unwrap_or(0)
    }

    /// Name used to remember the choice across launches.
    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    pub fn slug(self) -> &'static str {
        match self {
            MemoryMode::Off => "off",
            MemoryMode::Thread => "thread",
            MemoryMode::ThreadAndProject => "project",
        }
    }

    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    pub fn from_slug(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.slug() == raw.trim())
    }
}

/// One completed turn recorded inside an `freemux` conversation thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadTurn {
    pub ts_unix: u64,
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub status: String,
    pub prompt: String,
    pub result: String,
}

/// Clean redacted snapshot of an external IDE session fused as base context into a thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedSessionSnapshot {
    pub ide_label: String,
    pub short_id: String,
    pub title: String,
    pub mode_label: String,
    pub markdown: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ThreadRecord {
    Thread {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        title: String,
        created_unix: u64,
    },
    BaseSession(ImportedSessionSnapshot),
    Turn(ThreadTurn),
}

/// Active `freemux` cross-CLI conversation thread backed by `~/.freemux/threads/<id>.jsonl`.
#[derive(Debug, Clone)]
pub struct FreemuxThread {
    pub id: String,
    pub cwd: Option<String>,
    pub title: String,
    pub created_unix: u64,
    pub base_session: Option<ImportedSessionSnapshot>,
    pub turns: Vec<ThreadTurn>,
    /// Set for a thread taken in Full history: it is rendered without any cap. Not persisted.
    pub uncut: bool,
    persisted_header: bool,
    persisted_base_session: bool,
}

impl FreemuxThread {
    pub fn new(cwd: Option<String>) -> Self {
        let short = &Uuid::new_v4().simple().to_string()[..8];
        Self {
            id: format!("mux_{short}"),
            cwd,
            title: String::new(),
            created_unix: now_unix(),
            base_session: None,
            turns: Vec::new(),
            uncut: false,
            persisted_header: false,
            persisted_base_session: false,
        }
    }

    /// Attach or replace the imported IDE session snapshot fused into this thread.
    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    pub fn attach_base_session(&mut self, mut snapshot: ImportedSessionSnapshot) {
        snapshot.markdown = redact_secrets(snapshot.markdown.trim());
        self.base_session = Some(snapshot);
        self.persisted_base_session = false;
        if self.persisted_header
            && !cfg!(test)
            && let Some(dir) = threads_dir()
        {
            let _ = self.persist_base_session_to_dir(&dir);
        }
    }

    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    pub(crate) fn persist_base_session_to_dir(&mut self, dir: &Path) -> Result<()> {
        let Some(base) = &self.base_session else {
            return Ok(());
        };
        if self.persisted_base_session {
            return Ok(());
        }
        anyhow::ensure!(
            is_valid_thread_id(&self.id),
            "Refusing to write thread with invalid id '{}'",
            self.id
        );
        fs::create_dir_all(dir)
            .with_context(|| format!("Failed to create threads dir {}", dir.display()))?;
        let path = dir.join(format!("{}.jsonl", self.id));
        let _lock = lock_thread_exclusive(&path)?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("Failed to open thread file {}", path.display()))?;
        if !self.persisted_header {
            let header = ThreadRecord::Thread {
                id: self.id.clone(),
                cwd: self.cwd.clone(),
                title: self.title.clone(),
                created_unix: self.created_unix,
            };
            writeln!(file, "{}", serde_json::to_string(&header)?)?;
            self.persisted_header = true;
        }
        let rec = ThreadRecord::BaseSession(base.clone());
        writeln!(file, "{}", serde_json::to_string(&rec)?)?;
        file.flush()?;
        self.persisted_base_session = true;
        Ok(())
    }

    /// Append a completed turn (redacting secrets) and persist it under `~/.freemux/threads/`.
    pub fn record_turn(
        &mut self,
        backend: &str,
        model: Option<String>,
        status: &str,
        prompt: &str,
        result: &str,
        cwd: Option<&str>,
    ) -> Result<PathBuf> {
        let clean_prompt = redact_secrets(prompt.trim());
        let clean_result = redact_secrets(result.trim());
        if self.title.is_empty() {
            self.title = first_line_title(&clean_prompt);
        }
        if self.cwd.is_none()
            && let Some(c) = cwd
            && !c.trim().is_empty()
        {
            self.cwd = Some(c.trim().to_string());
        }

        let turn = ThreadTurn {
            ts_unix: now_unix(),
            backend: backend.to_string(),
            model,
            status: status.to_string(),
            prompt: clean_prompt,
            result: clean_result,
        };
        self.turns.push(turn.clone());

        let dir = write_threads_dir()
            .ok_or_else(|| anyhow::anyhow!("Could not resolve home directory"))?;
        self.append_turn_to_dir(&dir, &turn)
    }

    fn append_turn_to_dir(&mut self, dir: &Path, turn: &ThreadTurn) -> Result<PathBuf> {
        anyhow::ensure!(
            is_valid_thread_id(&self.id),
            "Invalid thread id '{}'",
            self.id
        );
        fs::create_dir_all(dir)
            .with_context(|| format!("Failed to create threads dir {}", dir.display()))?;
        let path = dir.join(format!("{}.jsonl", self.id));
        let _lock = lock_thread_exclusive(&path)?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("Failed to open thread file {}", path.display()))?;

        if !self.persisted_header {
            let header = ThreadRecord::Thread {
                id: self.id.clone(),
                cwd: self.cwd.clone(),
                title: self.title.clone(),
                created_unix: self.created_unix,
            };
            writeln!(file, "{}", serde_json::to_string(&header)?)?;
            self.persisted_header = true;
        }
        if let Some(base) = &self.base_session
            && !self.persisted_base_session
        {
            let rec = ThreadRecord::BaseSession(base.clone());
            writeln!(file, "{}", serde_json::to_string(&rec)?)?;
            self.persisted_base_session = true;
        }

        let rec = ThreadRecord::Turn(turn.clone());
        writeln!(file, "{}", serde_json::to_string(&rec)?)?;
        file.flush()?;
        Ok(path)
    }

    /// Load an existing persisted `freemux` thread from its `.jsonl` file.
    pub fn load_from_file(path: &Path) -> Result<Self> {
        let _lock = lock_thread_shared(path)?;
        let raw = fs::read_to_string(path)
            .with_context(|| format!("Failed to read freemux thread {}", path.display()))?;
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| is_valid_thread_id(s))
            .unwrap_or("mux_thread");
        let mut id = stem.to_string();
        let mut cwd = None;
        let mut title = String::new();
        let mut created_unix = 0u64;
        let mut base_session = None;
        let mut turns = Vec::new();

        for line in raw.lines() {
            let trimmed = line.trim();
            if !trimmed.starts_with('{') {
                continue;
            }
            let Ok(rec) = serde_json::from_str::<ThreadRecord>(trimmed) else {
                continue;
            };
            match rec {
                ThreadRecord::Thread {
                    id: h_id,
                    cwd: h_cwd,
                    title: h_title,
                    created_unix: h_ts,
                } => {
                    id = sanitize_thread_id(&h_id, stem);
                    cwd = h_cwd;
                    title = h_title;
                    created_unix = h_ts;
                }
                ThreadRecord::BaseSession(base) => {
                    base_session = Some(base);
                }
                ThreadRecord::Turn(turn) => {
                    if title.is_empty() {
                        title = first_line_title(&turn.prompt);
                    }
                    turns.push(turn);
                }
            }
        }

        let has_base = base_session.is_some();
        Ok(Self {
            id,
            cwd,
            title,
            created_unix,
            base_session,
            turns,
            uncut: false,
            persisted_header: true,
            persisted_base_session: has_base,
        })
    }
}

/// Where new turns are persisted. Unit tests finish TUI runs through the real `record_turn`, so
/// they never get the user's actual thread directory (same rule as `attach_base_session`).
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
fn write_threads_dir() -> Option<PathBuf> {
    if cfg!(test) { None } else { threads_dir() }
}

fn lock_thread_exclusive(thread_path: &Path) -> Result<Option<File>> {
    let lock_path = thread_path.with_extension("lock");
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("Failed to open thread lock {}", lock_path.display()))?;
    match file.lock() {
        Ok(()) => Ok(Some(file)),
        Err(err) if err.kind() == std::io::ErrorKind::Unsupported => Ok(None),
        Err(err) => Err(err).with_context(|| format!("Failed to lock {}", lock_path.display())),
    }
}

fn lock_thread_shared(thread_path: &Path) -> Result<Option<File>> {
    let lock_path = thread_path.with_extension("lock");
    let file = match File::open(&lock_path) {
        Ok(f) => f,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("Failed to open thread lock {}", lock_path.display()));
        }
    };
    match file.lock_shared() {
        Ok(()) => Ok(Some(file)),
        Err(err) if err.kind() == std::io::ErrorKind::Unsupported => Ok(None),
        Err(err) => Err(err).with_context(|| format!("Failed to lock {}", lock_path.display())),
    }
}

/// Directory storing persisted `freemux` cross-CLI conversation threads (`~/.freemux/threads`).
pub fn threads_dir() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("FREEMUX_HOME") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed).join("threads"));
        }
    }
    home_dir().map(|h| h.join(".freemux").join("threads"))
}

/// Optional per-repository persistent notes file (`<cwd>/.freemux/memory.md`).
pub fn project_memory_path(cwd: &Path) -> PathBuf {
    cwd.join(".freemux").join("memory.md")
}

/// Render the active `freemux` thread + optional project memory into a clean,
/// secret-redacted Markdown snapshot ready to attach to any CLI backend.
pub fn render_memory_markdown(
    thread: &FreemuxThread,
    project_memory: Option<&str>,
    mode: MemoryMode,
) -> Option<String> {
    render_with_claude(thread, project_memory, None, mode)
}

/// [`render_memory_markdown`] plus what Claude Code knows about the project, which only
/// project mode carries.
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub fn render_with_claude(
    thread: &FreemuxThread,
    project_memory: Option<&str>,
    claude: Option<&ClaudeContext>,
    mode: MemoryMode,
) -> Option<String> {
    if mode == MemoryMode::Off {
        return None;
    }

    let proj = if mode == MemoryMode::ThreadAndProject {
        project_memory
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(&redact_secrets(s), MAX_PROJECT_MEMORY_CHARS))
    } else {
        None
    };

    let claude = claude.filter(|c| mode == MemoryMode::ThreadAndProject && !c.is_empty());

    if thread.base_session.is_none()
        && thread.turns.is_empty()
        && proj.is_none()
        && claude.is_none()
    {
        return None;
    }

    let mut out = String::new();
    out.push_str("# freemux Memory Context (local · 0 IDE credits · secrets redacted)\n\n");
    out.push_str(
        "Use this shared conversation history across backends to continue seamlessly without asking the user to repeat themselves.\n\n",
    );

    let cap = |limit: usize| if thread.uncut { usize::MAX } else { limit };
    if thread.uncut {
        out.push_str(
            "Nothing is cut, so this file can be large: the latest entries are at the END.\n\n",
        );
    }

    if let Some(notes) = proj {
        out.push_str("## Project Memory (`.freemux/memory.md`)\n\n");
        out.push_str(&notes);
        out.push_str("\n\n---\n\n");
    }

    if let Some(claude) = claude {
        claude.push_markdown(&mut out);
    }

    if let Some(base) = &thread.base_session
        && !base.markdown.trim().is_empty()
    {
        out.push_str(&format!(
            "## Imported IDE Session ({} · {} · {})\n\n",
            base.ide_label, base.short_id, base.mode_label
        ));
        out.push_str(redact_secrets(&base.markdown).trim());
        out.push_str("\n\n---\n\n");
    }

    // Only successful turns are real conversation; anything else is a recorded dead end.
    let ok_turns: Vec<&ThreadTurn> = thread
        .turns
        .iter()
        .filter(|t| t.status == "success")
        .collect();
    let failed_turns: Vec<&ThreadTurn> = thread
        .turns
        .iter()
        .filter(|t| t.status != "success")
        .collect();

    if !ok_turns.is_empty() {
        out.push_str(&format!(
            "## Active freemux Thread (`{}` · {} turn(s))\n\n",
            thread.id,
            ok_turns.len()
        ));

        // Format every turn cleanly, then keep Turn #1 + as many latest turns as fit in budget.
        let formatted: Vec<String> = ok_turns
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let model_part = t
                    .model
                    .as_deref()
                    .filter(|m| !m.trim().is_empty())
                    .map(|m| format!(" · {m}"))
                    .unwrap_or_default();
                // Scrubbed again: a thread on disk may predate a secret type.
                let p = truncate_chars(&redact_secrets(&t.prompt), cap(MAX_TURN_PROMPT_CHARS));
                let r = truncate_chars(&redact_secrets(&t.result), cap(MAX_TURN_RESULT_CHARS));
                format!(
                    "### Turn #{} ({}{})\n**User:**\n{}\n\n**Assistant ({}):**\n{}\n",
                    i + 1,
                    t.backend,
                    model_part,
                    p,
                    t.backend,
                    r
                )
            })
            .collect();

        let total_chars: usize = formatted.iter().map(String::len).sum();
        if total_chars <= cap(MAX_THREAD_CONTEXT_CHARS) {
            out.push_str(&formatted.join("\n"));
        } else {
            // Keep Turn #1 for initial goal + as many recent turns as fit.
            let first = &formatted[0];
            let mut budget = MAX_THREAD_CONTEXT_CHARS.saturating_sub(first.len() + 120);
            let mut tail_indices = Vec::new();
            for i in (1..formatted.len()).rev() {
                if formatted[i].len() <= budget {
                    budget -= formatted[i].len();
                    tail_indices.push(i);
                } else {
                    break;
                }
            }
            tail_indices.reverse();
            out.push_str(first);
            let omitted = formatted.len().saturating_sub(1 + tail_indices.len());
            if omitted > 0 {
                out.push_str(&format!(
                    "\n*... ({omitted} middle turn(s) omitted to stay within context budget) ...*\n\n"
                ));
            }
            for idx in tail_indices {
                out.push_str(&formatted[idx]);
                out.push('\n');
            }
        }
    }

    if !failed_turns.is_empty() {
        out.push_str("\n## Failed attempts (do not retry as-is)\n\n");
        let skip = failed_turns.len().saturating_sub(cap(MAX_FAILED_ATTEMPTS));
        for t in &failed_turns[skip..] {
            let model_part = t
                .model
                .as_deref()
                .filter(|m| !m.trim().is_empty())
                .map(|m| format!(" · {m}"))
                .unwrap_or_default();
            out.push_str(&format!(
                "- **{}{}** — {}\n  - Prompt: {}\n  - Output: {}\n",
                t.backend,
                model_part,
                t.status,
                one_line(&redact_secrets(&t.prompt), cap(MAX_FAILED_PROMPT_CHARS)),
                one_line(&redact_secrets(&t.result), cap(MAX_FAILED_RESULT_CHARS)),
            ));
        }
    }

    Some(out)
}

/// Export the active memory snapshot to a temp Markdown file so every CLI backend
/// receives it cleanly via existing file-attachment wiring.
/// Fast in-memory estimator of the exported memory context size in bytes (capped cleanly).
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub fn estimate_memory_bytes(thread: &FreemuxThread, cwd: &Path, mode: MemoryMode) -> u64 {
    if mode == MemoryMode::Off {
        return 0;
    }
    let base_bytes: u64 = thread
        .base_session
        .as_ref()
        .map(|b| b.markdown.len() as u64)
        .unwrap_or(0);
    let thread_bytes: u64 = if thread.turns.is_empty() {
        0
    } else {
        let sum: u64 = thread
            .turns
            .iter()
            .map(|t| (t.prompt.len() + t.result.len() + 80) as u64)
            .sum();
        if thread.uncut {
            sum
        } else {
            sum.min(MAX_THREAD_CONTEXT_CHARS as u64)
        }
    };
    let proj_bytes: u64 = if mode == MemoryMode::ThreadAndProject {
        resolve_project_memory_safe(cwd)
            .and_then(|p| fs::metadata(p).ok())
            .map(|m| m.len().min(MAX_PROJECT_MEMORY_CHARS as u64))
            .unwrap_or(0)
    } else {
        0
    };
    base_bytes + thread_bytes + proj_bytes
}

/// Safe identifier check for persisted thread IDs (`[A-Za-z0-9_-]`, 1..=128 chars).
pub fn is_valid_thread_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn sanitize_thread_id(raw: &str, fallback_stem: &str) -> String {
    if is_valid_thread_id(raw) {
        return raw.to_string();
    }
    if is_valid_thread_id(fallback_stem) {
        return fallback_stem.to_string();
    }
    format!("mux_{}", &Uuid::new_v4().simple().to_string()[..12])
}

/// Resolve `.freemux/memory.md` only if it stays inside `cwd` after symlink resolution.
fn resolve_project_memory_safe(cwd: &Path) -> Option<PathBuf> {
    let mem = project_memory_path(cwd);
    let canon_root = crate::config::strip_verbatim_prefix(fs::canonicalize(cwd).ok()?);
    let canon_mem = crate::config::strip_verbatim_prefix(fs::canonicalize(&mem).ok()?);
    canon_mem.starts_with(&canon_root).then_some(canon_mem)
}

pub fn export_memory_context(
    thread: &FreemuxThread,
    cwd: &Path,
    claude: Option<&ClaudeContext>,
    mode: MemoryMode,
) -> Result<Option<PathBuf>> {
    if mode == MemoryMode::Off {
        return Ok(None);
    }
    anyhow::ensure!(
        is_valid_thread_id(&thread.id),
        "Invalid thread id '{}'",
        thread.id
    );
    let proj_raw = if mode == MemoryMode::ThreadAndProject {
        resolve_project_memory_safe(cwd).and_then(|p| fs::read_to_string(p).ok())
    } else {
        None
    };

    let Some(md) = render_with_claude(thread, proj_raw.as_deref(), claude, mode) else {
        return Ok(None);
    };

    let out_dir = crate::config::private_temp_dir("memory")?;
    let out_path = out_dir.join(format!("{}.md", thread.id));
    crate::config::write_private_file(&out_path, md.as_bytes())?;
    Ok(Some(out_path))
}

/// Whether a finished run is a dead end worth remembering: a hard failure, but not a timeout,
/// a cancellation or a quota problem (those say nothing about whether the approach was wrong).
pub fn is_recordable_failure(status: &str, output: &str) -> bool {
    !matches!(status, "success" | "timeout" | "cancelled")
        && !crate::quota::looks_rate_limited(output)
}

#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub fn should_record_turn(mode: MemoryMode, status: &str, prompt: &str, output: &str) -> bool {
    mode != MemoryMode::Off
        && !prompt.trim().is_empty()
        && (status == "success" || is_recordable_failure(status, output))
}

/// Collapse whitespace so a multi-line prompt or error fits one Markdown list line.
fn one_line(s: &str, max: usize) -> String {
    truncate_chars(&s.split_whitespace().collect::<Vec<_>>().join(" "), max)
}

fn first_line_title(prompt: &str) -> String {
    let line = prompt
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("freemux thread");
    truncate_chars(line, 96)
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let kept: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{kept}…")
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_redacts_and_reloads_cross_cli_thread() {
        let dir = tempfile::tempdir().unwrap();
        let mut thread = FreemuxThread::new(Some("E:/freemux".to_string()));
        let turn1 = ThreadTurn {
            ts_unix: 100,
            backend: "opencode".to_string(),
            model: Some("opencode/big-pickle".to_string()),
            status: "success".to_string(),
            prompt: redact_secrets(
                "Use key sk-or-v1-1234567890abcdef1234567890abcdef to check auth",
            ),
            result: "Auth lives in src/auth.rs".to_string(),
        };
        thread.title = first_line_title(&turn1.prompt);
        thread.turns.push(turn1.clone());
        let file = thread.append_turn_to_dir(dir.path(), &turn1).unwrap();

        let turn2 = ThreadTurn {
            ts_unix: 110,
            backend: "deepseek".to_string(),
            model: Some("nvidia/nemotron-3.5-super-vl:free".to_string()),
            status: "success".to_string(),
            prompt: "Now write a test for it".to_string(),
            result: "Added test in src/auth.rs".to_string(),
        };
        thread.turns.push(turn2.clone());
        thread.append_turn_to_dir(dir.path(), &turn2).unwrap();

        let loaded = FreemuxThread::load_from_file(&file).unwrap();
        assert_eq!(loaded.id, thread.id);
        assert_eq!(loaded.turns.len(), 2);
        assert_eq!(loaded.turns[0].backend, "opencode");
        assert_eq!(loaded.turns[1].backend, "deepseek");
        assert!(loaded.turns[0].prompt.contains("[REDACTED]"));
        assert!(!loaded.turns[0].prompt.contains("1234567890abcdef"));

        let md = render_memory_markdown(
            &loaded,
            Some("Always run cargo test --offline."),
            MemoryMode::ThreadAndProject,
        )
        .unwrap();
        assert!(md.contains("Project Memory"));
        assert!(md.contains("cargo test --offline"));
        assert!(md.contains("Turn #1 (opencode"));
        assert!(md.contains("Turn #2 (deepseek"));

        assert!(render_memory_markdown(&loaded, Some("notes"), MemoryMode::Off).is_none());
    }

    #[test]
    fn threads_saved_before_a_secret_type_was_known_are_redacted_when_rendered() {
        // Put straight into the thread, the way an older build would have written them to disk.
        let url = "postgres://admin:Zq9vLm2Rt7@db/app";
        let mut thread = FreemuxThread::new(None);
        thread.base_session = Some(ImportedSessionSnapshot {
            ide_label: "Antigravity".to_string(),
            short_id: "0e27640e".to_string(),
            title: "t".to_string(),
            mode_label: "Chat only".to_string(),
            markdown: format!("base {url}"),
        });
        thread.turns.push(ThreadTurn {
            ts_unix: 1,
            backend: "opencode".to_string(),
            model: None,
            status: "success".to_string(),
            prompt: format!("prompt {url}"),
            result: format!("result {url}"),
        });

        let md = render_memory_markdown(&thread, None, MemoryMode::Thread).expect("rendered");
        assert!(!md.contains("Zq9vLm2Rt7"), "{md}");
        assert_eq!(
            md.matches("postgres://admin:[REDACTED]@db/app").count(),
            3,
            "{md}"
        );
    }

    #[test]
    fn claude_context_is_rendered_in_project_mode_only() {
        let thread = FreemuxThread::new(None);
        let claude = ClaudeContext {
            claude_md: Some("Run cargo test.".to_string()),
            notes: vec![("MEMORY.md".to_string(), "- [Port](port.md)".to_string())],
            notes_total: 1,
        };
        let project = MemoryMode::ThreadAndProject;
        let md = render_with_claude(&thread, None, Some(&claude), project).unwrap();
        assert!(md.contains("## Project Instructions (`CLAUDE.md`)"), "{md}");
        assert!(md.contains("## Claude Code Memory"), "{md}");
        assert!(render_with_claude(&thread, None, Some(&claude), MemoryMode::Thread).is_none());
        let empty = ClaudeContext::default();
        assert!(render_with_claude(&thread, None, Some(&empty), project).is_none());
    }

    #[test]
    fn memory_mode_slugs_round_trip() {
        for mode in MemoryMode::ALL {
            assert_eq!(MemoryMode::from_slug(mode.slug()), Some(mode));
        }
        assert_eq!(
            MemoryMode::from_slug("project\n"),
            Some(MemoryMode::ThreadAndProject)
        );
        assert_eq!(MemoryMode::from_slug("bogus"), None);
    }

    #[test]
    fn estimates_memory_bytes_by_mode() {
        let dir = tempfile::tempdir().unwrap();
        let proj = project_memory_path(dir.path());
        std::fs::create_dir_all(proj.parent().unwrap()).unwrap();
        std::fs::write(&proj, "Always verify edge cases.\n").unwrap();

        let mut thread = FreemuxThread::new(None);
        thread.turns.push(ThreadTurn {
            ts_unix: 1,
            backend: "opencode".to_string(),
            model: None,
            status: "success".to_string(),
            prompt: "hello".to_string(),
            result: "world".to_string(),
        });

        assert_eq!(
            estimate_memory_bytes(&thread, dir.path(), MemoryMode::Off),
            0
        );
        let t_only = estimate_memory_bytes(&thread, dir.path(), MemoryMode::Thread);
        assert!(t_only > 10);
        let t_proj = estimate_memory_bytes(&thread, dir.path(), MemoryMode::ThreadAndProject);
        assert!(t_proj > t_only);
    }

    #[test]
    fn fuses_imported_session_and_turns_and_persists_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let mut thread = FreemuxThread::new(Some("E:/freemux".to_string()));
        thread.attach_base_session(ImportedSessionSnapshot {
            ide_label: "Antigravity".to_string(),
            short_id: "0e27640e".to_string(),
            title: "Unified memory chat".to_string(),
            mode_label: "Chat only".to_string(),
            markdown: "### 1. User\nBuild unified memory sk-or-v1-aaaaaaaaaaaaaaaaaaaa".to_string(),
        });

        let md_before_turn =
            render_memory_markdown(&thread, None, MemoryMode::Thread).expect("rendered");
        assert!(
            md_before_turn.contains("## Imported IDE Session (Antigravity · 0e27640e · Chat only)")
        );
        assert!(md_before_turn.contains("[REDACTED]"));
        assert!(estimate_memory_bytes(&thread, dir.path(), MemoryMode::Thread) > 20);

        let turn1 = ThreadTurn {
            ts_unix: 100,
            backend: "opencode".to_string(),
            model: None,
            status: "success".to_string(),
            prompt: "Continue from Antigravity chat".to_string(),
            result: "Done wiring step 1.".to_string(),
        };
        thread.turns.push(turn1.clone());
        let file = thread.append_turn_to_dir(dir.path(), &turn1).unwrap();

        // Switching to Full trace on an already persisted thread replaces the base snapshot on reload.
        thread.attach_base_session(ImportedSessionSnapshot {
            ide_label: "Antigravity".to_string(),
            short_id: "0e27640e".to_string(),
            title: "Unified memory chat".to_string(),
            mode_label: "Full trace".to_string(),
            markdown: "### 1. User\nFull trace tool outputs included".to_string(),
        });
        thread.persist_base_session_to_dir(dir.path()).unwrap();

        let reloaded = FreemuxThread::load_from_file(&file).unwrap();
        let base = reloaded
            .base_session
            .as_ref()
            .expect("base_session persisted");
        assert_eq!(base.mode_label, "Full trace");
        assert_eq!(reloaded.turns.len(), 1);

        let fused = render_memory_markdown(&reloaded, None, MemoryMode::Thread).unwrap();
        assert!(fused.contains("## Imported IDE Session (Antigravity · 0e27640e · Full trace)"));
        assert!(fused.contains("Full trace tool outputs included"));
        assert!(fused.contains("## Active freemux Thread"));
        assert!(fused.contains("Continue from Antigravity chat"));
    }

    fn turn(backend: &str, status: &str, prompt: &str, result: &str) -> ThreadTurn {
        ThreadTurn {
            ts_unix: 1,
            backend: backend.to_string(),
            model: None,
            status: status.to_string(),
            prompt: prompt.to_string(),
            result: result.to_string(),
        }
    }

    #[test]
    fn failed_turns_render_in_their_own_section_and_survive_reload() {
        let dir = tempfile::tempdir().unwrap();
        let mut thread = FreemuxThread::new(None);
        let turns = [
            turn(
                "opencode",
                "success",
                "find the login bug",
                "bug is in auth.rs",
            ),
            turn(
                "cline",
                "verify_failed",
                "patch it with a regex",
                "tests still red",
            ),
            turn("deepseek", "success", "try a parser instead", "fixed"),
        ];
        let mut file = None;
        for t in &turns {
            thread.turns.push(t.clone());
            file = Some(thread.append_turn_to_dir(dir.path(), t).unwrap());
        }

        let loaded = FreemuxThread::load_from_file(&file.unwrap()).unwrap();
        assert_eq!(loaded.turns[1].status, "verify_failed");

        let md = render_memory_markdown(&loaded, None, MemoryMode::Thread).unwrap();
        let (turns_part, failed_part) = md
            .split_once("## Failed attempts (do not retry as-is)")
            .expect("failed attempts section");
        // Failed turn is not numbered as a normal turn and does not shift numbering.
        assert!(turns_part.contains("Turn #1 (opencode"));
        assert!(turns_part.contains("Turn #2 (deepseek"));
        assert!(!md.contains("Turn #3"));
        assert!(!turns_part.contains("patch it with a regex"));
        assert!(failed_part.contains("cline"));
        assert!(failed_part.contains("verify_failed"));
        assert!(failed_part.contains("patch it with a regex"));
        assert!(failed_part.contains("tests still red"));
    }

    #[test]
    fn failed_attempts_section_keeps_only_the_most_recent_failures() {
        let mut thread = FreemuxThread::new(None);
        thread.turns.push(turn("opencode", "success", "goal", "ok"));
        for i in 1..=7 {
            thread
                .turns
                .push(turn("cline", "error", &format!("attempt-{i}"), "boom"));
        }

        let md = render_memory_markdown(&thread, None, MemoryMode::Thread).unwrap();
        assert!(!md.contains("attempt-1"));
        assert!(!md.contains("attempt-2"));
        for i in 3..=7 {
            assert!(md.contains(&format!("attempt-{i}")), "missing attempt-{i}");
        }
    }

    #[test]
    fn thread_with_only_failures_has_no_empty_turn_list() {
        let mut thread = FreemuxThread::new(None);
        thread
            .turns
            .push(turn("cline", "error", "first try", "boom"));

        let md = render_memory_markdown(&thread, None, MemoryMode::Thread).unwrap();
        assert!(md.contains("## Failed attempts (do not retry as-is)"));
        assert!(!md.contains("## Active freemux Thread"));
        assert!(!md.contains("Turn #1"));
    }

    #[test]
    fn should_record_turn_covers_success_hard_failures_and_opt_out() {
        let on = MemoryMode::Thread;
        assert!(should_record_turn(on, "success", "do x", "done"));
        assert!(should_record_turn(on, "verify_failed", "do x", "tests red"));
        assert!(should_record_turn(
            on,
            "error",
            "do x",
            "compile error in main.rs"
        ));
        assert!(!should_record_turn(on, "timeout", "do x", "partial"));
        assert!(!should_record_turn(
            on,
            "error",
            "do x",
            "429 Too Many Requests"
        ));
        assert!(!should_record_turn(on, "success", "   ", "done"));
        assert!(!should_record_turn(
            MemoryMode::Off,
            "success",
            "do x",
            "done"
        ));
        assert!(!should_record_turn(
            MemoryMode::Off,
            "error",
            "do x",
            "boom"
        ));
    }

    #[test]
    fn record_turn_leaves_the_real_threads_dir_alone_under_test() {
        // TUI tests finish runs through the real `record_turn`; they must not litter the
        // user's actual `~/.freemux/threads`.
        let marker = format!("leak-marker-{}", Uuid::new_v4());
        let mut thread = FreemuxThread::new(None);
        let _ = thread.record_turn("opencode", None, "success", &marker, "ok", None);
        assert_eq!(thread.turns.len(), 1, "the turn is still kept in memory");

        if let Some(dir) = threads_dir() {
            let leaked = fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .any(|e| fs::read_to_string(e.path()).is_ok_and(|text| text.contains(&marker)));
            assert!(!leaked, "record_turn wrote into the real threads dir");
        }
    }

    #[test]
    fn only_hard_failures_are_recordable() {
        assert!(!is_recordable_failure("success", "fine"));
        assert!(!is_recordable_failure("timeout", "partial output"));
        assert!(!is_recordable_failure("cancelled", ""));
        assert!(is_recordable_failure("verify_failed", "tests still red"));
        assert!(is_recordable_failure("error", "compile error in main.rs"));
        // Quota problems say nothing about whether the approach was wrong.
        assert!(!is_recordable_failure(
            "error",
            "HTTP 429 Too Many Requests"
        ));
    }

    #[test]
    fn thread_id_rejects_path_traversal_on_load_and_export() {
        let dir = tempfile::tempdir().unwrap();
        let malicious_path = dir.path().join("safe_stem.jsonl");
        fs::write(
            &malicious_path,
            r#"{"type":"thread","id":"../../etc/cron.d/pwn","cwd":null,"title":"x","created_unix":1}
{"type":"turn","ts_unix":2,"backend":"opencode","model":null,"status":"success","prompt":"hi","result":"ok"}
"#,
        )
        .unwrap();

        let loaded = FreemuxThread::load_from_file(&malicious_path).unwrap();
        assert_eq!(loaded.id, "safe_stem");
        assert!(is_valid_thread_id(&loaded.id));

        let mut bad_thread = FreemuxThread::new(None);
        bad_thread.id = "../escape".to_string();
        let turn = ThreadTurn {
            ts_unix: 1,
            backend: "opencode".to_string(),
            model: None,
            status: "success".to_string(),
            prompt: "hi".to_string(),
            result: "ok".to_string(),
        };
        assert!(bad_thread.append_turn_to_dir(dir.path(), &turn).is_err());
        bad_thread.attach_base_session(ImportedSessionSnapshot {
            ide_label: "codex".to_string(),
            short_id: "sess-1".to_string(),
            title: "demo".to_string(),
            mode_label: "recent".to_string(),
            markdown: "ctx".to_string(),
        });
        assert!(bad_thread.persist_base_session_to_dir(dir.path()).is_err());
        bad_thread.turns.push(turn);
        assert!(export_memory_context(&bad_thread, dir.path(), None, MemoryMode::Thread).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn project_memory_ignores_symlinks_escaping_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let outside = tmp.path().join("outside");
        fs::create_dir_all(repo.join(".freemux")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let secret = outside.join("secret.md");
        fs::write(&secret, "TOP_SECRET_MEMORY").unwrap();
        std::os::unix::fs::symlink(&secret, repo.join(".freemux").join("memory.md")).unwrap();

        assert!(resolve_project_memory_safe(&repo).is_none());

        let mut thread = FreemuxThread::new(None);
        thread.turns.push(ThreadTurn {
            ts_unix: 1,
            backend: "opencode".to_string(),
            model: None,
            status: "success".to_string(),
            prompt: "hi".to_string(),
            result: "ok".to_string(),
        });
        let exported = export_memory_context(&thread, &repo, None, MemoryMode::ThreadAndProject)
            .unwrap()
            .expect("thread memory exported");
        let body = fs::read_to_string(&exported).unwrap();
        let _ = fs::remove_file(&exported);
        assert!(!body.contains("TOP_SECRET_MEMORY"));
    }

    #[test]
    fn concurrent_thread_appends_preserve_every_turn_without_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let thread_id = "mux_locked_race";
        let handles: Vec<_> = (0..4)
            .map(|worker| {
                let d = dir.path().to_path_buf();
                std::thread::spawn(move || {
                    for i in 0..5 {
                        let mut thread = FreemuxThread::new(None);
                        thread.id = thread_id.to_string();
                        thread.persisted_header = true;
                        let turn = ThreadTurn {
                            ts_unix: (worker * 10 + i) as u64,
                            backend: "opencode".to_string(),
                            model: None,
                            status: "success".to_string(),
                            prompt: format!("worker {worker} step {i}"),
                            result: "ok".to_string(),
                        };
                        thread.append_turn_to_dir(&d, &turn).unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }

        let loaded =
            FreemuxThread::load_from_file(&dir.path().join(format!("{thread_id}.jsonl"))).unwrap();
        assert_eq!(loaded.turns.len(), 20);
    }
}
