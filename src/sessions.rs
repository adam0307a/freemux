//! Local IDE session discovery and zero-LLM context extraction.
//!
//! Discovers recent sessions from Antigravity, Claude Code, and Codex on disk,
//! extracts clean User/Assistant conversation turns locally in Rust (zero LLM
//! calls, zero credits), and redacts common API keys/tokens before attaching
//! the resulting Markdown context file to an `freemux` worker run.

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use serde_json::Value;

mod cli;
mod redact;

use crate::config::home_dir;
pub use redact::{is_sensitive_file_path, redact_secrets};

/// Manager IDEs and agent CLIs whose local session logs `freemux` can attach.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum IdeKind {
    Antigravity,
    Claude,
    Codex,
    Freemux,
    Opencode,
    Kilo,
    Cline,
    Copilot,
    Devin,
    Kiro,
    Deepseek,
}

impl IdeKind {
    pub const fn all() -> &'static [IdeKind] {
        &[
            IdeKind::Antigravity,
            IdeKind::Claude,
            IdeKind::Codex,
            IdeKind::Freemux,
            IdeKind::Opencode,
            IdeKind::Kilo,
            IdeKind::Cline,
            IdeKind::Copilot,
            IdeKind::Devin,
            IdeKind::Kiro,
            IdeKind::Deepseek,
        ]
    }

    pub const fn label(self) -> &'static str {
        match self {
            IdeKind::Antigravity => "Antigravity",
            IdeKind::Claude => "Claude Code",
            IdeKind::Codex => "Codex",
            IdeKind::Freemux => "freemux",
            IdeKind::Opencode => "OpenCode",
            IdeKind::Kilo => "Kilo",
            IdeKind::Cline => "Cline",
            IdeKind::Copilot => "Copilot",
            IdeKind::Devin => "Devin",
            IdeKind::Kiro => "Kiro",
            IdeKind::Deepseek => "DeepSeek",
        }
    }

    /// Three-letter badge shown in the session list.
    pub const fn tag(self) -> &'static str {
        match self {
            IdeKind::Antigravity => "AGY",
            IdeKind::Claude => "CLD",
            IdeKind::Codex => "CDX",
            IdeKind::Freemux => "MUX",
            IdeKind::Opencode => "OPC",
            IdeKind::Kilo => "KLO",
            IdeKind::Cline => "CLN",
            IdeKind::Copilot => "COP",
            IdeKind::Devin => "DVN",
            IdeKind::Kiro => "KRO",
            IdeKind::Deepseek => "DSK",
        }
    }

    /// Worker CLIs are read by the `cli` submodule instead of the IDE log parsers.
    const fn is_worker_cli(self) -> bool {
        !matches!(
            self,
            IdeKind::Antigravity | IdeKind::Claude | IdeKind::Codex | IdeKind::Freemux
        )
    }

    pub const fn slug(self) -> &'static str {
        match self {
            IdeKind::Antigravity => "antigravity",
            IdeKind::Claude => "claude",
            IdeKind::Codex => "codex",
            IdeKind::Freemux => "freemux",
            IdeKind::Opencode => "opencode",
            IdeKind::Kilo => "kilo",
            IdeKind::Cline => "cline",
            IdeKind::Copilot => "copilot",
            IdeKind::Devin => "devin",
            IdeKind::Kiro => "kiro",
            IdeKind::Deepseek => "deepseek",
        }
    }

    /// Corresponding execution backend, or `None` for freemux's own `[MUX]` threads.
    pub const fn backend(self) -> Option<crate::backends::BackendKind> {
        use crate::backends::BackendKind;
        match self {
            IdeKind::Antigravity => Some(BackendKind::Agy),
            IdeKind::Claude => Some(BackendKind::Claude),
            IdeKind::Codex => Some(BackendKind::Codex),
            IdeKind::Freemux => None,
            IdeKind::Opencode => Some(BackendKind::Opencode),
            IdeKind::Kilo => Some(BackendKind::Kilo),
            IdeKind::Cline => Some(BackendKind::Cline),
            IdeKind::Copilot => Some(BackendKind::Copilot),
            IdeKind::Devin => Some(BackendKind::Devin),
            IdeKind::Kiro => Some(BackendKind::Kiro),
            IdeKind::Deepseek => Some(BackendKind::Deepseek),
        }
    }
}

impl fmt::Display for IdeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.slug())
    }
}

impl FromStr for IdeKind {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "antigravity" | "agy" | "ag" => Ok(IdeKind::Antigravity),
            "claude" | "claude-code" | "claudecode" | "cc" => Ok(IdeKind::Claude),
            "codex" | "cx" => Ok(IdeKind::Codex),
            "freemux" | "mux" => Ok(IdeKind::Freemux),
            "opencode" | "oc" => Ok(IdeKind::Opencode),
            "kilo" | "kilo-code" | "kilocode" => Ok(IdeKind::Kilo),
            "cline" => Ok(IdeKind::Cline),
            "copilot" => Ok(IdeKind::Copilot),
            "devin" => Ok(IdeKind::Devin),
            "kiro" | "kiro-cli" => Ok(IdeKind::Kiro),
            "deepseek" | "dsh" => Ok(IdeKind::Deepseek),
            other => Err(anyhow!(
                "Unknown source '{other}'. Expected one of: {}",
                IdeKind::all()
                    .iter()
                    .map(|k| k.slug())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }
}

/// Summary of a discovered local IDE conversation session.
#[derive(Debug, Clone, Serialize)]
pub struct IdeSession {
    pub ide: IdeKind,
    pub id: String,
    pub short_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub source_path: PathBuf,
    pub modified_unix: u64,
    pub size_bytes: u64,
}

/// One cleaned conversation turn extracted from a local JSONL transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub role: &'static str,
    pub text: String,
}

/// How much of an IDE session to include in the extracted clean Markdown context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContextMode {
    /// Only User and Assistant conversation messages (compact, fast, default).
    #[default]
    ChatOnly,
    /// User and Assistant messages PLUS tool calls and condensed tool outputs (still clean & redacted).
    FullTrace,
    /// Everything `FullTrace` holds with nothing cut: no per-entry cap and no total budget.
    FullHistory,
}

impl ContextMode {
    pub const fn label(self) -> &'static str {
        match self {
            ContextMode::ChatOnly => "Chat only",
            ContextMode::FullTrace => "Full trace",
            ContextMode::FullHistory => "Full history",
        }
    }

    pub const fn short_tag(self) -> &'static str {
        match self {
            ContextMode::ChatOnly => "chat",
            ContextMode::FullTrace => "full",
            ContextMode::FullHistory => "history",
        }
    }

    pub const fn toggle(self) -> Self {
        match self {
            ContextMode::ChatOnly => ContextMode::FullTrace,
            ContextMode::FullTrace => ContextMode::FullHistory,
            ContextMode::FullHistory => ContextMode::ChatOnly,
        }
    }

    pub const fn default_max_chars(self) -> usize {
        match self {
            ContextMode::ChatOnly => DEFAULT_CONTEXT_MAX_CHARS,
            ContextMode::FullTrace => FULL_TRACE_MAX_CHARS,
            ContextMode::FullHistory => usize::MAX,
        }
    }

    /// Cap for a single entry: `limit` characters, or none in `FullHistory`.
    pub const fn entry_cap(self, limit: usize) -> usize {
        match self {
            ContextMode::FullHistory => usize::MAX,
            _ => limit,
        }
    }
}

/// Default character budget for extracted `Chat only` Markdown context (~24k tokens).
/// Fits most full conversations from Turn 1 to the end while staying ~20x smaller than raw JSONL.
pub const DEFAULT_CONTEXT_MAX_CHARS: usize = 96_000;
/// Character budget for `Full trace` Markdown context (~90k tokens; messages + tool calls/outputs).
pub const FULL_TRACE_MAX_CHARS: usize = 360_000;

/// Discover recent local sessions sorted newest-first, at most `limit` in total (`0` = no cap).
pub fn discover_sessions(filter: Option<IdeKind>, limit: usize) -> Vec<IdeSession> {
    let per_source = if limit == 0 { 200 } else { limit.max(60) };
    let mut sessions = discover_per_source(filter, per_source);
    if limit > 0 {
        sessions.truncate(limit);
    }
    sessions
}

/// Up to `per_source` sessions from every source, newest first. The cap is per source, so a
/// busy IDE never pushes the sessions of a rarely used CLI out of the list.
pub fn discover_per_source(filter: Option<IdeKind>, per_source: usize) -> Vec<IdeSession> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    let kinds = match &filter {
        Some(kind) => std::slice::from_ref(kind),
        None => IdeKind::all(),
    };
    scan_sources(&cli::Roots::from_env(home), kinds, per_source)
}

/// Like [`discover_per_source`], but hands over each source's sessions as soon as that source
/// has been read. `on_source` runs on the scanning threads, once per source that has sessions.
pub fn discover_per_source_each(per_source: usize, on_source: impl Fn(Vec<IdeSession>) + Sync) {
    let Some(home) = home_dir() else {
        return;
    };
    scan_sources_each(
        &cli::Roots::from_env(home),
        IdeKind::all(),
        per_source,
        &on_source,
    );
}

/// Scan the given sources side by side, one thread each.
fn scan_sources_each(
    roots: &cli::Roots,
    kinds: &[IdeKind],
    per_source: usize,
    on_source: &(impl Fn(Vec<IdeSession>) + Sync),
) {
    std::thread::scope(|scope| {
        let workers: Vec<_> = kinds
            .iter()
            .map(|&kind| {
                scope.spawn(move || {
                    let found = scan_source(roots, kind, per_source);
                    if !found.is_empty() {
                        on_source(found);
                    }
                })
            })
            .collect();
        // A reader that panics loses its own source, never the whole list.
        for worker in workers {
            let _ = worker.join();
        }
    });
}

/// Every given source's sessions, newest first, once all of them have been read.
fn scan_sources(roots: &cli::Roots, kinds: &[IdeKind], per_source: usize) -> Vec<IdeSession> {
    let found = std::sync::Mutex::new(Vec::new());
    scan_sources_each(roots, kinds, per_source, &|batch: Vec<IdeSession>| {
        found
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(batch);
    });
    let mut sessions = found
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    sort_newest_first(&mut sessions);
    sessions
}

/// List order of the session picker and CLI: newest first, ties broken by id.
pub fn sort_newest_first(sessions: &mut [IdeSession]) {
    sessions.sort_by(|a, b| {
        b.modified_unix
            .cmp(&a.modified_unix)
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn scan_source(roots: &cli::Roots, kind: IdeKind, max: usize) -> Vec<IdeSession> {
    match kind {
        IdeKind::Antigravity => scan_antigravity_sessions(&roots.home, max),
        IdeKind::Claude => scan_claude_sessions(&roots.home, max),
        IdeKind::Codex => scan_codex_sessions(&roots.home, max),
        IdeKind::Freemux => scan_freemux_sessions(max),
        _ => cli::scan(kind, roots, max),
    }
}

/// Find a specific IDE session by ID, ID prefix, substring, or `"latest"` (default when omitted).
pub fn find_session(ide: IdeKind, query: Option<&str>) -> Result<IdeSession> {
    let sessions = discover_sessions(Some(ide), 120);
    let Some(latest) = sessions.first().cloned() else {
        return Err(anyhow!(
            "No local {} sessions found on this machine.",
            ide.label()
        ));
    };

    let q = query.map(str::trim).filter(|s| !s.is_empty());
    let Some(q) = q else {
        return Ok(latest);
    };
    if q.eq_ignore_ascii_case("latest") || q.eq_ignore_ascii_case("last") {
        return Ok(latest);
    }

    let q_lower = q.to_ascii_lowercase();
    if let Some(exact) = sessions
        .iter()
        .find(|s| s.id.eq_ignore_ascii_case(&q_lower))
    {
        return Ok(exact.clone());
    }
    if let Some(prefix) = sessions
        .iter()
        .find(|s| s.id.to_ascii_lowercase().starts_with(&q_lower))
    {
        return Ok(prefix.clone());
    }
    if let Some(sub) = sessions
        .iter()
        .find(|s| s.id.to_ascii_lowercase().contains(&q_lower))
    {
        return Ok(sub.clone());
    }

    let examples: Vec<String> = sessions
        .iter()
        .take(5)
        .map(|s| format!("{} ({})", s.short_id, s.title))
        .collect();
    Err(anyhow!(
        "No {} session matching '{q}'. Recent sessions:\n  - {}",
        ide.label(),
        examples.join("\n  - ")
    ))
}

/// Export a clean, redacted Markdown context snapshot in the given [`ContextMode`],
/// or return the untouched raw log file when `raw == true`.
pub fn export_session_context(
    session: &IdeSession,
    mode: ContextMode,
    raw: bool,
) -> Result<PathBuf> {
    if raw {
        // Databases hold every session in one file, and DeepSeek logs are compressed.
        if session
            .ide
            .backend()
            .is_some_and(|b| !b.capabilities().raw_session_attach)
        {
            bail!(
                "--raw is not available for {}: it has no per-session text log. Omit --raw.",
                session.ide.label()
            );
        }
        return Ok(session.source_path.clone());
    }
    let md = extract_clean_markdown(session, mode, mode.default_max_chars())?;
    let filename = format!(
        "freemux-ide-ctx-{}-{}-{}.md",
        session.ide.slug(),
        sanitize_file_part(&session.short_id),
        mode.short_tag()
    );
    let out_dir = crate::config::private_temp_dir("sessions")?;
    let out_path = out_dir.join(filename);
    crate::config::write_private_file(&out_path, md.as_bytes())
        .with_context(|| format!("Failed to write IDE context file {}", out_path.display()))?;
    Ok(out_path)
}

/// Extract clean turns, as much as `mode` asks for, from a session file into Markdown (0 LLM calls).
pub fn extract_clean_markdown(
    session: &IdeSession,
    mode: ContextMode,
    max_chars: usize,
) -> Result<String> {
    if session.ide == IdeKind::Freemux {
        let mut thread = crate::memory::FreemuxThread::load_from_file(&session.source_path)?;
        thread.uncut = mode == ContextMode::FullHistory;
        return Ok(crate::memory::render_memory_markdown(
            &thread,
            None,
            crate::memory::MemoryMode::Thread,
        )
        .unwrap_or_else(|| {
            format!(
                "# freemux Thread ({})\n\n_(empty thread)_\n",
                session.short_id
            )
        }));
    }
    if session.ide.is_worker_cli() {
        let turns = cli::turns(session, mode)?;
        return Ok(format_turns_markdown(session, mode, &turns, max_chars));
    }
    let log = log_to_read(session, mode);
    let content = fs::read_to_string(&log)
        .with_context(|| format!("Failed to read session log {}", log.display()))?;
    let turns = parse_turns_with_mode(session.ide, &content, mode);
    Ok(format_turns_markdown(session, mode, &turns, max_chars))
}

/// Antigravity cuts long entries out of `transcript.jsonl` and keeps them whole in a second
/// log next to it, which `FullHistory` reads when it is there.
fn log_to_read(session: &IdeSession, mode: ContextMode) -> PathBuf {
    if session.ide == IdeKind::Antigravity && mode == ContextMode::FullHistory {
        let whole = session.source_path.with_file_name("transcript_full.jsonl");
        if fs::metadata(&whole).is_ok_and(|m| m.is_file() && m.len() > 0) {
            return whole;
        }
    }
    session.source_path.clone()
}

/// Format a human-friendly relative age string (`just now`, `4m ago`, `2h ago`, `3d ago`).
pub fn format_relative_age(modified_unix: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let diff = now.saturating_sub(modified_unix);
    if diff < 60 {
        "just now".to_string()
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86_400 {
        format!("{}h ago", diff / 3600)
    } else {
        format!("{}d ago", diff / 86_400)
    }
}

/// Format a byte count into a compact human-readable size (`512 B`, `12.4 KB`, `148 KB`, `1.4 MB`).
pub fn format_size_kb(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 100 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 {
        format!("{} KB", (bytes as f64 / 1024.0).round() as u64)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Approximate LLM token count (~4 UTF-8 bytes per token) formatted cleanly (`~350 tok`, `~4.2k tok`).
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub fn format_approx_tokens(bytes: u64) -> String {
    let tok = bytes.div_ceil(4);
    if tok < 1_000 {
        format!("~{tok} tok")
    } else if tok < 100_000 {
        format!("~{:.1}k tok", tok as f64 / 1000.0)
    } else {
        format!("~{}k tok", (tok as f64 / 1000.0).round() as u64)
    }
}

// ----- directory scanners ---------------------------------------------------

fn scan_antigravity_sessions(home: &Path, max_real: usize) -> Vec<IdeSession> {
    let mut candidates: Vec<(u64, u64, String, PathBuf)> = Vec::new();
    // The `agy` CLI writes the same transcripts as the IDE, in a folder of its own.
    let entries = ["antigravity", "antigravity-cli"]
        .iter()
        .filter_map(|app| fs::read_dir(home.join(".gemini").join(app).join("brain")).ok())
        .flatten();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let log = dir
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        if let Ok(meta) = fs::metadata(&log)
            && meta.is_file()
            && meta.len() > 0
        {
            let mtime = file_mtime_unix(&meta);
            let id = entry.file_name().to_string_lossy().into_owned();
            candidates.push((mtime, meta.len(), id, log));
        }
    }
    candidates.sort_by_key(|c| std::cmp::Reverse(c.0));

    let mut workspaces = antigravity_workspaces(home);
    let mut out = Vec::new();
    for (modified_unix, size_bytes, id, source_path) in candidates {
        if out.len() >= max_real {
            break;
        }
        let Some((title, _)) = peek_session_summary(IdeKind::Antigravity, &source_path) else {
            continue;
        };
        // The transcript does not say which folder it ran in.
        let cwd = workspaces.remove(&id);
        let short_id = short_id_of(&id);
        out.push(IdeSession {
            ide: IdeKind::Antigravity,
            id,
            short_id,
            title,
            cwd,
            source_path,
            modified_unix,
            size_bytes,
        });
    }
    out
}

/// Conversation id to workspace folder, from the summary databases next to the transcripts.
/// A missing or unreadable database only means those sessions have no folder.
fn antigravity_workspaces(home: &Path) -> HashMap<String, String> {
    let mut workspaces = HashMap::new();
    for app in ["antigravity", "antigravity-cli"] {
        let db = home
            .join(".gemini")
            .join(app)
            .join("conversation_summaries.db");
        if !db.is_file() {
            continue;
        }
        let mut read = || -> Result<()> {
            let conn = cli::open_db(&db)?;
            let mut query =
                conn.prepare("SELECT conversation_id, workspace_uris FROM conversation_summaries")?;
            let rows = query.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for (id, uris) in rows.flatten() {
                let first = serde_json::from_str::<Vec<String>>(&uris)
                    .ok()
                    .and_then(|uris| uris.into_iter().next());
                if let Some(folder) = first.as_deref().and_then(file_uri_to_path) {
                    workspaces.insert(id, folder);
                }
            }
            Ok(())
        };
        let _ = read();
    }
    workspaces
}

/// `file:///c%3A%5Crepo` or `file:///home/me/repo` as a plain path.
fn file_uri_to_path(uri: &str) -> Option<String> {
    let encoded = uri.strip_prefix("file://")?.as_bytes();
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut at = 0;
    while at < encoded.len() {
        let escaped = (encoded[at] == b'%')
            .then(|| encoded.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(byte) => {
                bytes.push(byte);
                at += 3;
            }
            None => {
                bytes.push(encoded[at]);
                at += 1;
            }
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    // `/C:/repo` is a Windows path with a URI slash in front.
    let path = match path.as_bytes() {
        [b'/', _, b':', ..] => path[1..].to_string(),
        _ => path,
    };
    (!path.is_empty()).then_some(path)
}

fn scan_claude_sessions(home: &Path, max_real: usize) -> Vec<IdeSession> {
    let projects = home.join(".claude").join("projects");
    let Ok(proj_rd) = fs::read_dir(&projects) else {
        return Vec::new();
    };
    let mut candidates: Vec<(u64, u64, String, PathBuf)> = Vec::new();
    for proj in proj_rd.flatten() {
        let pdir = proj.path();
        if !pdir.is_dir() {
            continue;
        }
        let Ok(files) = fs::read_dir(&pdir) else {
            continue;
        };
        for entry in files.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            if let Ok(meta) = fs::metadata(&path)
                && meta.is_file()
                && meta.len() > 0
            {
                let id = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if id.is_empty() {
                    continue;
                }
                candidates.push((file_mtime_unix(&meta), meta.len(), id, path));
            }
        }
    }
    candidates.sort_by_key(|c| std::cmp::Reverse(c.0));

    let mut out = Vec::new();
    for (modified_unix, size_bytes, id, source_path) in candidates {
        if out.len() >= max_real {
            break;
        }
        let Some((title, cwd)) = peek_session_summary(IdeKind::Claude, &source_path) else {
            continue;
        };
        let short_id = short_id_of(&id);
        out.push(IdeSession {
            ide: IdeKind::Claude,
            id,
            short_id,
            title,
            cwd,
            source_path,
            modified_unix,
            size_bytes,
        });
    }
    out
}

fn scan_codex_sessions(home: &Path, max_real: usize) -> Vec<IdeSession> {
    let root = home.join(".codex").join("sessions");
    if !root.is_dir() {
        return Vec::new();
    }
    let mut files = Vec::new();
    collect_jsonl_recursive(&root, 4, &mut files);
    let mut candidates: Vec<(u64, u64, String, PathBuf)> = Vec::new();
    for path in files {
        if let Ok(meta) = fs::metadata(&path)
            && meta.is_file()
            && meta.len() > 0
        {
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let id = extract_codex_id_from_stem(&stem);
            candidates.push((file_mtime_unix(&meta), meta.len(), id, path));
        }
    }
    candidates.sort_by_key(|c| std::cmp::Reverse(c.0));

    let mut out = Vec::new();
    for (modified_unix, size_bytes, id, source_path) in candidates {
        if out.len() >= max_real {
            break;
        }
        let Some((title, cwd)) = peek_session_summary(IdeKind::Codex, &source_path) else {
            continue;
        };
        let short_id = short_id_of(&id);
        out.push(IdeSession {
            ide: IdeKind::Codex,
            id,
            short_id,
            title,
            cwd,
            source_path,
            modified_unix,
            size_bytes,
        });
    }
    out
}

fn scan_freemux_sessions(max_real: usize) -> Vec<IdeSession> {
    let Some(root) = crate::memory::threads_dir() else {
        return Vec::new();
    };
    if !root.is_dir() {
        return Vec::new();
    }
    let mut files = Vec::new();
    collect_jsonl_recursive(&root, 2, &mut files);

    let mut candidates: Vec<(u64, u64, PathBuf)> = files
        .into_iter()
        .filter_map(|p| {
            let meta = fs::metadata(&p).ok()?;
            if meta.len() == 0 {
                return None;
            }
            Some((file_mtime_unix(&meta), meta.len(), p))
        })
        .collect();
    candidates.sort_by_key(|c| std::cmp::Reverse(c.0));

    let mut out = Vec::new();
    for (modified_unix, size_bytes, source_path) in candidates {
        if out.len() >= max_real {
            break;
        }
        let Ok(thread) = crate::memory::FreemuxThread::load_from_file(&source_path) else {
            continue;
        };
        if thread.turns.is_empty() && thread.base_session.is_none() {
            continue;
        }
        let title = if !thread.title.trim().is_empty() {
            single_line_preview(&thread.title, 72)
        } else if let Some(turn0) = thread.turns.first() {
            single_line_preview(&turn0.prompt, 72)
        } else if let Some(base) = &thread.base_session {
            single_line_preview(&base.title, 72)
        } else {
            thread.id.clone()
        };
        let short_id: String = thread.id.chars().take(12).collect();
        out.push(IdeSession {
            ide: IdeKind::Freemux,
            id: thread.id,
            short_id,
            title,
            cwd: thread.cwd,
            source_path,
            modified_unix,
            size_bytes,
        });
    }
    out
}

fn collect_jsonl_recursive(dir: &Path, max_depth: usize, out: &mut Vec<PathBuf>) {
    if max_depth == 0 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_jsonl_recursive(&p, max_depth - 1, out);
        } else if p.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            out.push(p);
        }
    }
}

fn extract_codex_id_from_stem(stem: &str) -> String {
    // Filenames look like `rollout-2026-11-02T19-35-26-01a19d1d-8b90-7641-8b0b-5d9c2b2a1c6c`.
    if stem.len() > 36 {
        let tail = &stem[stem.len() - 36..];
        if tail.chars().filter(|&c| c == '-').count() == 4 {
            return tail.to_string();
        }
    }
    stem.to_string()
}

fn file_mtime_unix(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn short_id_of(id: &str) -> String {
    id.chars().take(8).collect()
}

fn sanitize_file_part(s: &str) -> String {
    let clean: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if clean.is_empty() {
        "session".to_string()
    } else {
        clean
    }
}

// ----- JSONL parsers --------------------------------------------------------

/// Fast streaming scan of a session JSONL returning `Some((title, cwd))` only when
/// at least one real user message is present (skips empty subagent/ghost logs quickly).
fn peek_session_summary(ide: IdeKind, path: &Path) -> Option<(String, Option<String>)> {
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);
    let mut cwd: Option<String> = None;
    let mut first_user: Option<String> = None;
    let mut last_user: Option<String> = None;

    for line in reader.lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Fast string pre-filter avoids expensive JSON parsing of giant tool outputs.
        let relevant = match ide {
            IdeKind::Antigravity => trimmed.contains("\"USER_INPUT\""),
            IdeKind::Claude => {
                trimmed.contains("\"type\":\"user\"")
                    || trimmed.contains("\"type\": \"user\"")
                    || (cwd.is_none() && trimmed.contains("\"cwd\""))
            }
            IdeKind::Codex => {
                trimmed.contains("\"session_meta\"")
                    || (trimmed.contains("\"response_item\"") && trimmed.contains("\"user\""))
            }
            IdeKind::Freemux => {
                trimmed.contains("\"type\":\"thread\"") || trimmed.contains("\"type\":\"turn\"")
            }
            _ => false,
        };
        if !relevant {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if cwd.is_none() {
            cwd = extract_cwd_from_record(ide, &v);
        }
        if let Some(turn) = parse_single_turn(ide, &v)
            && turn.role == "User"
        {
            let clean = single_line_preview(&redact_secrets(&turn.text), 72);
            if !clean.is_empty() {
                if first_user.is_none() {
                    first_user = Some(clean.clone());
                }
                last_user = Some(clean);
            }
        }
    }

    let title = last_user.or(first_user)?;
    Some((title, cwd))
}

#[cfg(test)]
pub fn parse_turns(ide: IdeKind, raw: &str) -> Vec<Turn> {
    parse_turns_with_mode(ide, raw, ContextMode::ChatOnly)
}

pub fn parse_turns_with_mode(ide: IdeKind, raw: &str, mode: ContextMode) -> Vec<Turn> {
    let mut turns = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        match mode {
            ContextMode::ChatOnly => {
                if let Some(turn) = parse_single_turn(ide, &v) {
                    turns.push(turn);
                }
            }
            ContextMode::FullTrace | ContextMode::FullHistory => {
                parse_full_trace_turns(ide, &v, mode, &mut turns);
            }
        }
    }
    turns
}

fn parse_full_trace_turns(ide: IdeKind, v: &Value, mode: ContextMode, out: &mut Vec<Turn>) {
    let input_cap = mode.entry_cap(240);
    let output_cap = mode.entry_cap(900);
    match ide {
        IdeKind::Antigravity => {
            if let Some(turn) = parse_antigravity_turn(v) {
                out.push(turn);
            }
            match v.get("type").and_then(Value::as_str).unwrap_or("") {
                "PLANNER_RESPONSE" => {
                    if let Some(calls) = v.get("tool_calls").and_then(Value::as_array) {
                        let summaries: Vec<String> = calls
                            .iter()
                            .filter_map(|c| {
                                let name = c
                                    .get("name")
                                    .or_else(|| c.get("tool"))
                                    .and_then(Value::as_str)?;
                                let args = c
                                    .get("args")
                                    .or_else(|| c.get("arguments"))
                                    .map(|a| redact_then_cut(&a.to_string(), input_cap))
                                    .unwrap_or_default();
                                if args.is_empty() {
                                    Some(format!("- `{name}`"))
                                } else {
                                    Some(format!("- `{name}` {args}"))
                                }
                            })
                            .collect();
                        if !summaries.is_empty() {
                            out.push(Turn {
                                role: "Tool",
                                text: summaries.join("\n"),
                            });
                        }
                    }
                }
                "GENERIC" => {
                    if let Some(content) = v.get("content").and_then(Value::as_str) {
                        let trimmed = content.trim();
                        if !trimmed.is_empty() {
                            out.push(Turn {
                                role: "Tool Output",
                                text: redact_then_cut(trimmed, output_cap),
                            });
                        }
                    }
                }
                _ => {}
            }
        }
        IdeKind::Claude => {
            if v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
                return;
            }
            if let Some(turn) = parse_claude_turn(v) {
                out.push(turn);
            }
            if let Some(arr) = v
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(Value::as_array)
            {
                for item in arr {
                    match item.get("type").and_then(Value::as_str).unwrap_or("") {
                        "tool_use" => {
                            let name = item.get("name").and_then(Value::as_str).unwrap_or("tool");
                            let input = item
                                .get("input")
                                .map(|i| redact_then_cut(&i.to_string(), input_cap))
                                .unwrap_or_default();
                            out.push(Turn {
                                role: "Tool",
                                text: format!("`{name}` {input}"),
                            });
                        }
                        "tool_result" => {
                            let text = item
                                .get("content")
                                .map(extract_text_from_content_value)
                                .unwrap_or_default();
                            let trimmed = text.trim();
                            if !trimmed.is_empty() {
                                out.push(Turn {
                                    role: "Tool Output",
                                    text: redact_then_cut(trimmed, output_cap),
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        IdeKind::Codex => {
            if let Some(turn) = parse_codex_turn(v) {
                out.push(turn);
                return;
            }
            if v.get("type").and_then(Value::as_str) == Some("response_item")
                && let Some(payload) = v.get("payload")
            {
                match payload.get("type").and_then(Value::as_str).unwrap_or("") {
                    "function_call" | "custom_tool_call" => {
                        let name = payload
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("tool");
                        let args = payload
                            .get("arguments")
                            .or_else(|| payload.get("input"))
                            .and_then(Value::as_str)
                            .map(|s| redact_then_cut(s, input_cap))
                            .unwrap_or_default();
                        out.push(Turn {
                            role: "Tool",
                            text: format!("`{name}` {args}"),
                        });
                    }
                    "function_call_output" | "custom_tool_call_output" => {
                        if let Some(output) = payload.get("output").and_then(Value::as_str) {
                            let trimmed = output.trim();
                            if !trimmed.is_empty() {
                                out.push(Turn {
                                    role: "Tool Output",
                                    text: redact_then_cut(trimmed, output_cap),
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        IdeKind::Freemux if v.get("type").and_then(Value::as_str) == Some("turn") => {
            if let Some(prompt) = v.get("prompt").and_then(Value::as_str) {
                let trimmed = prompt.trim();
                if !trimmed.is_empty() {
                    out.push(Turn {
                        role: "User",
                        text: trimmed.to_string(),
                    });
                }
            }
            if let Some(result) = v.get("result").and_then(Value::as_str) {
                let trimmed = result.trim();
                if !trimmed.is_empty() {
                    let backend = v
                        .get("backend")
                        .and_then(Value::as_str)
                        .unwrap_or("freemux");
                    out.push(Turn {
                        role: "Assistant",
                        text: format!("[{backend}] {trimmed}"),
                    });
                }
            }
        }
        // Worker CLI records are parsed by the `cli` submodule.
        _ => {}
    }
}

fn extract_cwd_from_record(ide: IdeKind, v: &Value) -> Option<String> {
    match ide {
        IdeKind::Claude | IdeKind::Freemux => v
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        IdeKind::Codex => {
            if v.get("type").and_then(Value::as_str) == Some("session_meta") {
                v.get("payload")
                    .and_then(|p| p.get("cwd"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn parse_single_turn(ide: IdeKind, v: &Value) -> Option<Turn> {
    match ide {
        IdeKind::Antigravity => parse_antigravity_turn(v),
        IdeKind::Claude => parse_claude_turn(v),
        IdeKind::Codex => parse_codex_turn(v),
        IdeKind::Freemux => {
            if v.get("type").and_then(Value::as_str) == Some("turn")
                && let Some(p) = v.get("prompt").and_then(Value::as_str)
                && !p.trim().is_empty()
            {
                Some(Turn {
                    role: "User",
                    text: p.trim().to_string(),
                })
            } else {
                None
            }
        }
        _ => None,
    }
}

fn parse_antigravity_turn(v: &Value) -> Option<Turn> {
    let kind = v.get("type").and_then(Value::as_str)?;
    match kind {
        "USER_INPUT" => {
            let content = v.get("content").and_then(Value::as_str)?;
            let cleaned = strip_antigravity_user_wrappers(content);
            if cleaned.is_empty() {
                None
            } else {
                Some(Turn {
                    role: "User",
                    text: cleaned,
                })
            }
        }
        "PLANNER_RESPONSE" => {
            let content = v.get("content").and_then(Value::as_str)?;
            let trimmed = content.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(Turn {
                    role: "Assistant",
                    text: trimmed.to_string(),
                })
            }
        }
        _ => None,
    }
}

fn strip_antigravity_user_wrappers(raw: &str) -> String {
    // Prefer the explicit `<USER_REQUEST>...</USER_REQUEST>` block when present.
    if let Some(start) = raw.find("<USER_REQUEST>") {
        let after = &raw[start + "<USER_REQUEST>".len()..];
        let body = match after.find("</USER_REQUEST>") {
            Some(end) => &after[..end],
            None => after,
        };
        let trimmed = body.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    // Skip pure system/context compaction messages without a user request.
    let trimmed = raw.trim();
    if trimmed.starts_with("<CONTEXT_SUMMARY>")
        || trimmed.starts_with("The following is a <SYSTEM_MESSAGE>")
    {
        return String::new();
    }
    trimmed.to_string()
}

fn parse_claude_turn(v: &Value) -> Option<Turn> {
    if v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let kind = v.get("type").and_then(Value::as_str)?;
    if kind != "user" && kind != "assistant" {
        return None;
    }
    let msg = v.get("message")?;
    let content = msg.get("content")?;
    let text = extract_text_from_content_value(content);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(Turn {
        role: if kind == "user" { "User" } else { "Assistant" },
        text: trimmed.to_string(),
    })
}

fn parse_codex_turn(v: &Value) -> Option<Turn> {
    if v.get("type").and_then(Value::as_str) != Some("response_item") {
        return None;
    }
    let payload = v.get("payload")?;
    if payload.get("type").and_then(Value::as_str) != Some("message") {
        return None;
    }
    let role = payload.get("role").and_then(Value::as_str)?;
    if role != "user" && role != "assistant" {
        return None;
    }
    let text = extract_text_from_content_value(payload.get("content")?);
    let trimmed = text.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("<environment_context>")
        || trimmed.starts_with("<permissions")
        || trimmed.starts_with("# AGENTS.md instructions")
    {
        return None;
    }
    Some(Turn {
        role: if role == "user" { "User" } else { "Assistant" },
        text: trimmed.to_string(),
    })
}

fn extract_text_from_content_value(val: &Value) -> String {
    if let Some(s) = val.as_str() {
        return s.to_string();
    }
    let Some(arr) = val.as_array() else {
        return String::new();
    };
    let mut parts = Vec::new();
    for item in arr {
        let block_type = item.get("type").and_then(Value::as_str).unwrap_or("");
        if matches!(block_type, "text" | "input_text" | "output_text")
            && let Some(t) = item.get("text").and_then(Value::as_str)
            && !t.trim().is_empty()
        {
            parts.push(t.trim().to_string());
        }
    }
    parts.join("\n")
}

// ----- formatting & secret redaction ----------------------------------------

fn format_turns_markdown(
    session: &IdeSession,
    mode: ContextMode,
    turns: &[Turn],
    max_chars: usize,
) -> String {
    const MAX_SINGLE_TURN: usize = 4_000;
    const HEAD_TURNS_ON_TRIM: usize = 4;

    let mut header = format!(
        "# IDE Session Context ({} · {} · {})\n\n\
         - Source IDE: {}\n\
         - Session ID: {}\n\
         - Mode: {}\n",
        session.ide.label(),
        session.short_id,
        mode.label(),
        session.ide.slug(),
        session.id,
        mode.label()
    );
    if let Some(cwd) = &session.cwd {
        header.push_str(&format!("- Workspace: {cwd}\n"));
    }

    if mode == ContextMode::FullHistory {
        header.push_str(
            "- Nothing is cut, so this file can be large: the latest entries are at the END.\n",
        );
    }

    if turns.is_empty() {
        header.push_str("\n(No turns found in this session log.)\n");
        return header;
    }

    let formatted: Vec<String> = turns
        .iter()
        .enumerate()
        .map(|(idx, turn)| {
            let redacted = redact_secrets(&turn.text);
            let body = truncate_chars(&redacted, mode.entry_cap(MAX_SINGLE_TURN));
            format!("## {}. {}\n{}\n\n", idx + 1, turn.role, body)
        })
        .collect();

    let budget = max_chars.saturating_sub(header.len() + 256);
    let total_len: usize = formatted.iter().map(String::len).sum();
    let mode_note = match mode {
        ContextMode::ChatOnly => "messages only; tool outputs stripped; secrets redacted",
        ContextMode::FullTrace => "messages + tool calls & condensed outputs; secrets redacted",
        ContextMode::FullHistory => "messages + tool calls & full outputs; secrets redacted",
    };

    if total_len <= budget {
        header.push_str(&format!(
            "- Entries included: all {} (from #1; {mode_note})\n\n---\n\n",
            turns.len()
        ));
        for block in formatted {
            header.push_str(&block);
        }
        return header;
    }

    // Session exceeds budget: keep the opening turns (original goal) + most recent turns.
    let head_cap = HEAD_TURNS_ON_TRIM.min(formatted.len());
    let mut head_blocks: Vec<&str> = Vec::new();
    let mut used = 0usize;
    let head_budget = budget / 4;
    for block in formatted.iter().take(head_cap) {
        if used + block.len() > head_budget && !head_blocks.is_empty() {
            break;
        }
        used += block.len();
        head_blocks.push(block.as_str());
    }

    let head_count = head_blocks.len();
    let mut tail_rev: Vec<&str> = Vec::new();
    for block in formatted[head_count..].iter().rev() {
        if used + block.len() > budget && !tail_rev.is_empty() {
            break;
        }
        used += block.len();
        tail_rev.push(block.as_str());
    }
    tail_rev.reverse();

    let omitted = turns.len().saturating_sub(head_count + tail_rev.len());
    header.push_str(&format!(
        "- Entries included: first {head_count} + last {} of {} ({mode_note})\n\n---\n\n",
        tail_rev.len(),
        turns.len()
    ));
    for block in head_blocks {
        header.push_str(block);
    }
    if omitted > 0 {
        header.push_str(&format!(
            "---\n\n_({omitted} earlier middle entries omitted to stay concise)_\n\n---\n\n"
        ));
    }
    for block in tail_rev {
        header.push_str(block);
    }
    header
}

/// [`truncate_chars`] for text that has not been scrubbed yet. Cutting first would leave half a
/// secret that no longer matches: a URL password without its `@`, a key too short to count.
fn redact_then_cut(s: &str, max_chars: usize) -> String {
    truncate_chars(&redact_secrets(s), max_chars)
}

fn single_line_preview(s: &str, max_chars: usize) -> String {
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(&collapsed, max_chars)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn session_at(ide: IdeKind, source_path: PathBuf) -> IdeSession {
        IdeSession {
            ide,
            id: "s".into(),
            short_id: "s".into(),
            title: "t".into(),
            cwd: None,
            source_path,
            modified_unix: 0,
            size_bytes: 0,
        }
    }

    #[test]
    fn the_mode_toggle_cycles_through_all_three() {
        let mut mode = ContextMode::ChatOnly;
        let mut seen = Vec::new();
        for _ in 0..4 {
            seen.push(mode.label());
            mode = mode.toggle();
        }
        assert_eq!(
            seen,
            ["Chat only", "Full trace", "Full history", "Chat only"]
        );
    }

    #[test]
    fn full_history_keeps_every_entry_whole_and_still_redacts() {
        // Longer than every per-entry cap (240 arguments, 900 output, 4,000 message) and,
        // with the filler turns, longer than the Full trace total budget.
        let long = |n: usize, end: &str| format!("{}{end}", "x".repeat(n));
        let key = "sk-or-v1-1234567890abcdef1234567890abcdef";
        let mut lines = vec![
            json!({"type":"user","message":{"content": format!("{key} {}", long(5_000, "USER_END"))}}),
            json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","name":"Read","input":{"path": long(500, "ARGS_END")}}]}}),
            json!({"type":"user","message":{"content":[
                {"type":"tool_result","content": long(3_000, "OUTPUT_END")}]}}),
        ];
        for _ in 0..100 {
            lines
                .push(json!({"type":"assistant","message":{"content": long(4_000, "FILLER_END")}}));
        }
        let raw: String = lines.iter().map(|l| format!("{l}\n")).collect();
        let session = session_at(IdeKind::Claude, PathBuf::from("session.jsonl"));
        let render = |mode: ContextMode| {
            let turns = parse_turns_with_mode(IdeKind::Claude, &raw, mode);
            format_turns_markdown(&session, mode, &turns, mode.default_max_chars())
        };

        let history = render(ContextMode::FullHistory);
        for end in ["USER_END", "ARGS_END", "OUTPUT_END"] {
            assert!(history.contains(end), "missing {end}");
        }
        assert_eq!(history.matches("FILLER_END").count(), 100);
        assert!(history.contains("Entries included: all 103"));
        assert!(history.contains("latest entries are at the END"));
        assert!(!history.contains('…'));
        assert!(history.contains("[REDACTED]") && !history.contains(key));

        let trace = render(ContextMode::FullTrace);
        assert!(!trace.contains("ARGS_END") && !trace.contains("OUTPUT_END"));
        assert!(trace.contains("earlier middle entries omitted"));
        assert!(!trace.contains("latest entries are at the END"));
    }

    #[test]
    fn full_history_reads_the_uncut_antigravity_log() {
        let home = tempfile::tempdir().unwrap();
        let logs = home.path().join("logs");
        let short = write_lines(
            logs.join("transcript.jsonl"),
            "{\"type\":\"PLANNER_RESPONSE\",\"content\":\"start <truncated 9 bytes>\"}\n",
        );
        let whole = write_lines(
            logs.join("transcript_full.jsonl"),
            "{\"type\":\"PLANNER_RESPONSE\",\"content\":\"start and the end\"}\n",
        );
        let session = session_at(IdeKind::Antigravity, short);
        let md = |mode: ContextMode| {
            extract_clean_markdown(&session, mode, mode.default_max_chars()).unwrap()
        };

        assert!(md(ContextMode::FullHistory).contains("start and the end"));
        assert!(md(ContextMode::ChatOnly).contains("<truncated 9 bytes>"));
        // Without the full log the short one is still better than nothing.
        fs::remove_file(whole).unwrap();
        assert!(md(ContextMode::FullHistory).contains("<truncated 9 bytes>"));
    }

    #[test]
    fn full_history_of_a_freemux_thread_is_not_cut() {
        let home = tempfile::tempdir().unwrap();
        let mut body = format!(
            "{}\n",
            json!({"type":"thread","id":"mux_long","title":"t","created_unix":1})
        );
        // Over the per-result cap (8,000) and, together, over the thread budget (48k).
        for i in 0..8 {
            let turn = json!({"type":"turn","ts_unix":i,"backend":"codex","status":"success",
                "prompt":"go","result": format!("{}RESULT_END_{i}", "y".repeat(9_000))});
            body.push_str(&format!("{turn}\n"));
        }
        let failed = json!({"type":"turn","ts_unix":9,"backend":"codex","status":"failed",
            "prompt":"go","result": format!("{}FAILED_END", "z".repeat(900))});
        body.push_str(&format!("{failed}\n"));
        let path = write_lines(home.path().join("mux_long.jsonl"), &body);
        let session = session_at(IdeKind::Freemux, path);

        let md = extract_clean_markdown(&session, ContextMode::FullHistory, usize::MAX).unwrap();
        for i in 0..8 {
            assert!(md.contains(&format!("RESULT_END_{i}")), "turn {i} was cut");
        }
        assert!(md.contains("FAILED_END"));
        assert!(!md.contains('…'));

        let chat = extract_clean_markdown(&session, ContextMode::ChatOnly, 10_000).unwrap();
        assert!(chat.contains("omitted to stay within context budget"));
        assert!(!chat.contains("FAILED_END"));
    }

    fn write_lines(path: PathBuf, lines: &str) -> PathBuf {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, lines).unwrap();
        path
    }

    fn copilot_session(home: &Path, id: &str) -> PathBuf {
        write_lines(
            home.join(".copilot")
                .join("session-state")
                .join(id)
                .join("events.jsonl"),
            "{\"type\":\"user.message\",\"data\":{\"content\":\"hello from copilot\"}}
",
        )
    }

    #[test]
    fn markdown_of_a_worker_cli_session_comes_from_its_store() {
        let home = tempfile::tempdir().unwrap();
        copilot_session(home.path(), "c1");
        let found = scan_sources(&cli::Roots::under(home.path()), &[IdeKind::Copilot], 10);
        let md = extract_clean_markdown(&found[0], ContextMode::ChatOnly, 10_000).unwrap();
        assert!(md.contains("Source IDE: copilot"), "{md}");
        assert!(
            md.contains(
                "## 1. User
hello from copilot"
            ),
            "{md}"
        );
    }

    #[test]
    fn raw_export_is_refused_when_there_is_no_text_log() {
        let session = |ide| IdeSession {
            ide,
            id: "s".into(),
            short_id: "s".into(),
            title: "t".into(),
            cwd: None,
            source_path: PathBuf::from("C:/tmp/store"),
            modified_unix: 0,
            size_bytes: 0,
        };
        for ide in [
            IdeKind::Opencode,
            IdeKind::Kilo,
            IdeKind::Devin,
            IdeKind::Deepseek,
        ] {
            let err =
                export_session_context(&session(ide), ContextMode::ChatOnly, true).unwrap_err();
            assert!(err.to_string().contains("--raw"), "{err}");
        }
        let plain = export_session_context(&session(IdeKind::Copilot), ContextMode::ChatOnly, true);
        assert_eq!(plain.unwrap(), PathBuf::from("C:/tmp/store"));
    }

    #[test]
    fn antigravity_cli_sessions_are_listed_with_the_ide_ones() {
        let home = tempfile::tempdir().unwrap();
        for (app, id) in [("antigravity", "from-ide"), ("antigravity-cli", "from-cli")] {
            write_lines(
                home.path()
                    .join(".gemini")
                    .join(app)
                    .join("brain")
                    .join(id)
                    .join(".system_generated")
                    .join("logs")
                    .join("transcript.jsonl"),
                "{\"type\":\"USER_INPUT\",\"content\":\"hi\"}
",
            );
        }
        let found = scan_sources(&cli::Roots::under(home.path()), &[IdeKind::Antigravity], 10);
        let mut ids: Vec<&str> = found.iter().map(|s| s.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["from-cli", "from-ide"]);
    }

    #[test]
    fn antigravity_sessions_take_their_folder_from_the_summary_database() {
        let home = tempfile::tempdir().unwrap();
        let app = home.path().join(".gemini").join("antigravity");
        for id in ["windows", "unix", "unknown"] {
            write_lines(
                app.join("brain")
                    .join(id)
                    .join(".system_generated")
                    .join("logs")
                    .join("transcript.jsonl"),
                "{\"type\":\"USER_INPUT\",\"content\":\"hi\"}\n",
            );
        }
        let db = rusqlite::Connection::open(app.join("conversation_summaries.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE conversation_summaries (conversation_id text, workspace_uris text);
             INSERT INTO conversation_summaries VALUES
               ('windows', '[\"file:///c%3A%5CUsers%5Cme%5Cmy%20repo\"]'),
               ('unix', '[\"file:///home/me/%C3%BCr%C3%BCn\"]'),
               ('unknown', '');",
        )
        .unwrap();
        drop(db);
        let found = scan_sources(&cli::Roots::under(home.path()), &[IdeKind::Antigravity], 10);
        let cwd = |id: &str| found.iter().find(|s| s.id == id).unwrap().cwd.clone();
        assert_eq!(cwd("windows").as_deref(), Some("c:\\Users\\me\\my repo"));
        assert_eq!(cwd("unix").as_deref(), Some("/home/me/ürün"));
        assert_eq!(cwd("unknown"), None);
    }

    #[test]
    fn the_limit_is_per_source_so_quiet_sources_stay_listed() {
        let home = tempfile::tempdir().unwrap();
        copilot_session(home.path(), "c1");
        copilot_session(home.path(), "c2");
        write_lines(
            home.path()
                .join(".claude")
                .join("projects")
                .join("p")
                .join("abc.jsonl"),
            "{\"type\":\"user\",\"message\":{\"content\":\"hi\"}}
",
        );
        let found = scan_sources(
            &cli::Roots::under(home.path()),
            &[IdeKind::Claude, IdeKind::Copilot],
            1,
        );
        let mut kinds: Vec<&str> = found.iter().map(|s| s.ide.slug()).collect();
        kinds.sort_unstable();
        assert_eq!(kinds, ["claude", "copilot"]);
    }

    #[test]
    fn each_source_is_handed_over_on_its_own() {
        let home = tempfile::tempdir().unwrap();
        copilot_session(home.path(), "c1");
        write_lines(
            home.path()
                .join(".claude")
                .join("projects")
                .join("p")
                .join("abc.jsonl"),
            "{\"type\":\"user\",\"message\":{\"content\":\"hi\"}}\n",
        );
        let batches = std::sync::Mutex::new(Vec::new());
        scan_sources_each(
            &cli::Roots::under(home.path()),
            &[IdeKind::Claude, IdeKind::Copilot, IdeKind::Cline],
            10,
            &|batch: Vec<IdeSession>| batches.lock().unwrap().push(batch),
        );
        // Cline has nothing here, so it hands over nothing.
        let mut sources: Vec<&str> = batches
            .into_inner()
            .unwrap()
            .iter()
            .map(|b| b[0].ide.slug())
            .collect();
        sources.sort_unstable();
        assert_eq!(sources, ["claude", "copilot"]);
    }

    #[test]
    fn parses_antigravity_turns_and_redacts_api_keys() {
        let raw = r#"{"step_index":0,"type":"USER_INPUT","content":"<USER_REQUEST>\nUse key sk-or-v1-1234567890abcdef1234567890abcdef please\n</USER_REQUEST>"}
{"step_index":1,"type":"GENERIC","content":"giant raw tool output to skip"}
{"step_index":2,"type":"PLANNER_RESPONSE","thinking":"hidden","content":"Done! Connected everything cleanly."}
"#;
        let turns = parse_turns(IdeKind::Antigravity, raw);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].role, "User");
        assert_eq!(turns[1].role, "Assistant");

        let session = IdeSession {
            ide: IdeKind::Antigravity,
            id: "0e27640e-0923-4bb6-b0b3-f25f188438f2".into(),
            short_id: "0e27640e".into(),
            title: "Use key".into(),
            cwd: None,
            source_path: PathBuf::from("transcript.jsonl"),
            modified_unix: 0,
            size_bytes: 0,
        };
        let md = format_turns_markdown(&session, ContextMode::ChatOnly, &turns, 10_000);
        assert!(md.contains("[REDACTED]"));
        assert!(!md.contains("sk-or-v1-1234567890"));
        assert!(md.contains("Done! Connected everything cleanly."));
        assert!(!md.contains("giant raw tool output"));

        let full_turns = parse_turns_with_mode(IdeKind::Antigravity, raw, ContextMode::FullTrace);
        assert_eq!(full_turns.len(), 3);
        let full_md = format_turns_markdown(&session, ContextMode::FullTrace, &full_turns, 10_000);
        assert!(full_md.contains("Tool Output"));
        assert!(full_md.contains("giant raw tool output"));
        assert!(!full_md.contains("sk-or-v1-1234567890"));
    }

    #[test]
    fn parses_claude_and_codex_turns() {
        let claude = r#"{"type":"user","isSidechain":false,"cwd":"E:/freemux","message":{"role":"user","content":"Review auth.rs"}}
{"type":"assistant","isSidechain":false,"message":{"role":"assistant","content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"Looks solid."}]}}
"#;
        let cl_turns = parse_turns(IdeKind::Claude, claude);
        assert_eq!(cl_turns.len(), 2);
        assert_eq!(cl_turns[0].text, "Review auth.rs");
        assert_eq!(cl_turns[1].text, "Looks solid.");

        let codex = r#"{"type":"session_meta","payload":{"session_id":"abc-123","cwd":"E:/demo"}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>skip</environment_context>"}]}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Explain main.rs"}]}}
{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"main.rs parses CLI flags."}]}}
"#;
        let cx_turns = parse_turns(IdeKind::Codex, codex);
        assert_eq!(cx_turns.len(), 2);
        assert_eq!(cx_turns[0].text, "Explain main.rs");
        assert_eq!(cx_turns[1].text, "main.rs parses CLI flags.");
    }

    #[test]
    fn redacts_multiple_secret_formats() {
        let s =
            "or=sk-or-v1-aaaaaaaaaaaaaaaaaaaa gh=gho_bbbbbbbbbbbbbbbbbbbb g=AIzaSyCCCCCCCCCCCCCCCC";
        let r = redact_secrets(s);
        assert_eq!(r, "or=[REDACTED] gh=[REDACTED] g=[REDACTED]");
    }

    #[test]
    fn tool_text_is_redacted_before_it_is_cut() {
        // Both passwords straddle their entry cap, which would take away the `@` that marks them.
        let pad = "x".repeat(200);
        let long_pad = "y".repeat(860);
        let url = "postgres://admin:Zq9vLm2Rt7Kp4Wx8Nc3Bd6Fh1Js5@db.internal/app";
        let raw = serde_json::json!({"type":"assistant","message":{"role":"assistant","content":[
            {"type":"tool_use","name":"Bash","input":{"command": format!("{pad} {url}")}},
            {"type":"tool_result","content": format!("{long_pad} {url}")},
        ]}})
        .to_string();
        let turns = parse_turns_with_mode(IdeKind::Claude, &raw, ContextMode::FullTrace);
        assert_eq!(turns.len(), 2);
        for turn in turns {
            assert!(!turn.text.contains("Zq9v"), "{}: {}", turn.role, turn.text);
        }
    }

    #[test]
    fn formats_size_kb_and_approx_tokens() {
        assert_eq!(format_size_kb(0), "0 B");
        assert_eq!(format_size_kb(512), "512 B");
        assert_eq!(format_size_kb(12 * 1024 + 410), "12.4 KB");
        assert_eq!(format_size_kb(150 * 1024), "150 KB");
        assert_eq!(format_size_kb(2 * 1024 * 1024 + 512 * 1024), "2.5 MB");

        assert_eq!(format_approx_tokens(0), "~0 tok");
        assert_eq!(format_approx_tokens(1_600), "~400 tok");
        assert_eq!(format_approx_tokens(16_800), "~4.2k tok");
        assert_eq!(format_approx_tokens(480_000), "~120k tok");
    }

    #[test]
    fn extracts_unified_markdown_for_freemux_thread_with_base_session() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mux_1234.jsonl");
        let lines = [
            serde_json::json!({
                "type": "thread",
                "id": "mux_1234",
                "cwd": "E:/freemux",
                "title": "Follow up",
                "created_unix": 100
            }),
            serde_json::json!({
                "type": "base_session",
                "ide_label": "Claude Code",
                "short_id": "cld-99",
                "title": "Base",
                "mode_label": "Chat only",
                "markdown": "Base IDE chat body"
            }),
            serde_json::json!({
                "type": "turn",
                "ts_unix": 101,
                "backend": "opencode",
                "status": "success",
                "prompt": "Now finish step 2",
                "result": "Finished step 2"
            }),
        ];
        let body = lines
            .iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, body).unwrap();

        let sess = IdeSession {
            ide: IdeKind::Freemux,
            id: "mux_1234".to_string(),
            short_id: "mux_1234".to_string(),
            title: "Follow up".to_string(),
            cwd: None,
            source_path: path,
            modified_unix: 101,
            size_bytes: 512,
        };
        let md = extract_clean_markdown(&sess, ContextMode::ChatOnly, 10_000).unwrap();
        assert!(md.contains("## Imported IDE Session (Claude Code · cld-99 · Chat only)"));
        assert!(md.contains("Base IDE chat body"));
        assert!(md.contains("## Active freemux Thread"));
        assert!(md.contains("Now finish step 2"));
    }

    #[test]
    fn full_trace_budget_keeps_a_long_session_whole_while_chat_only_stays_tight() {
        let session = IdeSession {
            ide: IdeKind::Antigravity,
            id: "long-session".into(),
            short_id: "long".into(),
            title: "Long session".into(),
            cwd: None,
            source_path: PathBuf::from("transcript.jsonl"),
            modified_unix: 0,
            size_bytes: 0,
        };
        // ~280k characters: above the old 180k Full trace cap, below the new one.
        let turns: Vec<Turn> = (0..70)
            .map(|i| Turn {
                role: if i % 2 == 0 { "User" } else { "Assistant" },
                text: "x".repeat(4_000),
            })
            .collect();

        assert_eq!(ContextMode::FullTrace.default_max_chars(), 360_000);
        assert_eq!(ContextMode::ChatOnly.default_max_chars(), 96_000);

        let full = format_turns_markdown(
            &session,
            ContextMode::FullTrace,
            &turns,
            ContextMode::FullTrace.default_max_chars(),
        );
        assert!(
            full.contains("Entries included: all 70"),
            "{}",
            &full[..300]
        );

        let chat = format_turns_markdown(
            &session,
            ContextMode::ChatOnly,
            &turns,
            ContextMode::ChatOnly.default_max_chars(),
        );
        assert!(chat.contains("Entries included: first"), "{}", &chat[..300]);
    }

    #[test]
    fn ide_kind_backend_mapping_agrees_with_raw_attach_capability() {
        for &ide in IdeKind::all() {
            match ide {
                IdeKind::Freemux => assert!(ide.backend().is_none()),
                other => {
                    let b = other.backend().expect("mapped backend");
                    let raw_ok = b.capabilities().raw_session_attach;
                    let expected_raw_ok = !matches!(
                        other,
                        IdeKind::Opencode | IdeKind::Kilo | IdeKind::Devin | IdeKind::Deepseek
                    );
                    assert_eq!(raw_ok, expected_raw_ok, "{other:?}");
                }
            }
        }
    }
}
