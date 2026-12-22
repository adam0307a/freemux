//! TUI application state, key handling and subagent run orchestration.

mod helpers;
mod input;
mod modals;
mod roles;
mod run;
#[cfg(test)]
mod tests;

pub use helpers::parse_attached_files;
use helpers::*;

pub(in crate::tui::app) use std::cell::RefCell;
pub(in crate::tui::app) use std::collections::{HashMap, HashSet, VecDeque};
pub(in crate::tui::app) use std::path::{Path, PathBuf};
pub(in crate::tui::app) use std::time::{Duration, Instant};

pub(in crate::tui::app) use super::mascot::{Mascot, Reaction, Size};
pub(in crate::tui::app) use super::project::{Project, project_of};
pub(in crate::tui::app) use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
pub(in crate::tui::app) use ratatui::layout::Rect;
pub(in crate::tui::app) use tokio::sync::{mpsc, watch};

pub(in crate::tui::app) use crate::backends::{
    AttemptFailure, BackendInfo, BackendKind, PermissionMode, RunResult, detect_all_backends,
    execute_backend, is_image_path,
};
pub(in crate::tui::app) use crate::claude_context::{self, ClaudeContext, Include};
pub(in crate::tui::app) use crate::config::{AgentRoleConfig, AppConfig};
pub(in crate::tui::app) use crate::mcp::server::{RunAgentArgs, fallback_for, resolve_run_request};
pub(in crate::tui::app) use crate::memory::{
    self, FreemuxThread, ImportedSessionSnapshot, MemoryMode,
};
pub(in crate::tui::app) use crate::process::ProcessEvent;
pub(in crate::tui::app) use crate::roles::parse_permission;
pub(in crate::tui::app) use crate::roles::{
    ImportedRole, RoleTemplate, builtin_templates, load_roles_from_path, unique_role_name,
};
pub(in crate::tui::app) use crate::sessions::{
    ContextMode, IdeKind, IdeSession, discover_per_source_each, export_session_context,
    extract_clean_markdown, format_approx_tokens, format_size_kb, sort_newest_first,
};
pub(in crate::tui::app) use crate::skills::{
    SkillInstallStatus, SkillTargetInfo, SkillTargetKind, discover_all_skill_targets,
    install_skill_to, remove_skill_at, status_for_path,
};
pub(in crate::tui::app) use crate::worktree::{self, PendingWorktree, WorktreeDiff};

pub(in crate::tui::app) use super::StartupAttach;

pub(in crate::tui::app) use super::activity::{
    ActivityKind, summarize_stderr_line, summarize_stdout_line,
};
pub(in crate::tui::app) use super::question::{QuestionOutcome, QuestionPanel};
pub(in crate::tui::app) use super::text::{TextArea, TextInput};
pub(in crate::tui::app) use super::theme::ThemeKind;
pub(in crate::tui::app) use super::transparency::Outcome;
#[cfg(test)]
pub(in crate::tui::app) use super::wallpaper::StretchMode;
pub(in crate::tui::app) use super::wallpaper::{self, WallpaperConfig};
pub(in crate::tui::app) use crate::question::{QuestionAsk, QuestionReply, QuestionSink};

pub(in crate::tui::app) const MAX_ACTIVITY_LINES: usize = 1000;
pub(in crate::tui::app) const ESC_INTERRUPT_WINDOW: Duration = Duration::from_millis(1500);
pub(in crate::tui::app) const CLAUDE_RESCAN: Duration = Duration::from_secs(2);
/// When it was read, for which cwd and sources, and what was found.
pub(in crate::tui::app) type ClaudeCache = (Instant, String, Include, ClaudeContext);
pub(in crate::tui::app) const PERMISSIONS: [PermissionMode; 3] = [
    PermissionMode::ReadOnly,
    PermissionMode::SafeEdit,
    PermissionMode::Yolo,
];
pub(in crate::tui::app) const ISOLATE_OPTIONS: [&str; 3] = ["(default)", "true", "false"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Backends,
    Roles,
    Run,
    History,
}

impl Tab {
    pub fn all() -> &'static [Tab] {
        &[Tab::Backends, Tab::Roles, Tab::Run, Tab::History]
    }

    pub fn title(self) -> &'static str {
        match self {
            Tab::Backends => "Backends",
            Tab::Roles => "Roles",
            Tab::Run => "Run",
            Tab::History => "History",
        }
    }
}

/// Form fields in the Run tab, in tab-order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldId {
    Role,
    Backend,
    Chain,
    Model,
    Permission,
    Worktree,
    Cwd,
    Files,
    Session,
    IdeContext,
    Memory,
    Prompt,
}

impl FieldId {
    pub const ALL: [FieldId; 12] = [
        FieldId::Role,
        FieldId::Backend,
        FieldId::Chain,
        FieldId::Model,
        FieldId::Permission,
        FieldId::Worktree,
        FieldId::Cwd,
        FieldId::Files,
        FieldId::Session,
        FieldId::IdeContext,
        FieldId::Memory,
        FieldId::Prompt,
    ];

    pub fn label(self) -> &'static str {
        match self {
            FieldId::Role => "Role",
            FieldId::Backend => "Backend",
            FieldId::Chain => "Chain",
            FieldId::Model => "Model",
            FieldId::Permission => "Permission",
            FieldId::Worktree => "Worktree",
            FieldId::Cwd => "Cwd",
            FieldId::Files => "Files",
            FieldId::Session => "Session",
            FieldId::IdeContext => "IDE Ctx",
            FieldId::Memory => "Memory",
            FieldId::Prompt => "Prompt",
        }
    }

    pub fn is_selector(self) -> bool {
        matches!(
            self,
            FieldId::Role
                | FieldId::Backend
                | FieldId::Permission
                | FieldId::Worktree
                | FieldId::Memory
        )
    }
}

/// Form fields of the role editor, in tab-order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleField {
    Name,
    Description,
    Backend,
    Model,
    CliAgent,
    Variant,
    Permission,
    Timeout,
    Isolate,
    PromptFile,
    SystemPrompt,
}

impl RoleField {
    pub const ALL: [RoleField; 11] = [
        RoleField::Name,
        RoleField::Description,
        RoleField::Backend,
        RoleField::Model,
        RoleField::CliAgent,
        RoleField::Variant,
        RoleField::Permission,
        RoleField::Timeout,
        RoleField::Isolate,
        RoleField::PromptFile,
        RoleField::SystemPrompt,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RoleField::Name => "Name",
            RoleField::Description => "Description",
            RoleField::Backend => "Backend",
            RoleField::Model => "Model",
            RoleField::CliAgent => "CLI agent",
            RoleField::Variant => "Variant",
            RoleField::Permission => "Permission",
            RoleField::Timeout => "Timeout (s)",
            RoleField::Isolate => "Isolate state",
            RoleField::PromptFile => "Prompt file",
            RoleField::SystemPrompt => "System prompt",
        }
    }

    pub fn is_selector(self) -> bool {
        matches!(
            self,
            RoleField::Backend | RoleField::Permission | RoleField::Isolate
        )
    }

    pub(in crate::tui::app) fn step(self, delta: i32) -> Self {
        let idx = Self::ALL.iter().position(|f| *f == self).unwrap_or(0) as i32;
        let next = (idx + delta).rem_euclid(Self::ALL.len() as i32);
        Self::ALL[next as usize]
    }
}

/// Editable copy of a role; `original` is `None` while creating a new role.
#[derive(Debug)]
pub struct RoleDraft {
    pub original: Option<String>,
    pub name: TextInput,
    pub description: TextInput,
    pub backend_idx: usize,
    pub model: TextInput,
    pub cli_agent: TextInput,
    pub variant: TextInput,
    pub perm_idx: usize,
    pub timeout: TextInput,
    pub isolate_idx: usize,
    pub prompt_file: TextInput,
    pub system_prompt: TextArea,
    pub focus: RoleField,
}

impl RoleDraft {
    pub fn text_field(&self, field: RoleField) -> Option<&TextInput> {
        match field {
            RoleField::Name => Some(&self.name),
            RoleField::Description => Some(&self.description),
            RoleField::Model => Some(&self.model),
            RoleField::CliAgent => Some(&self.cli_agent),
            RoleField::Variant => Some(&self.variant),
            RoleField::Timeout => Some(&self.timeout),
            RoleField::PromptFile => Some(&self.prompt_file),
            _ => None,
        }
    }

    pub(in crate::tui::app) fn text_field_mut(
        &mut self,
        field: RoleField,
    ) -> Option<&mut TextInput> {
        match field {
            RoleField::Name => Some(&mut self.name),
            RoleField::Description => Some(&mut self.description),
            RoleField::Model => Some(&mut self.model),
            RoleField::CliAgent => Some(&mut self.cli_agent),
            RoleField::Variant => Some(&mut self.variant),
            RoleField::Timeout => Some(&mut self.timeout),
            RoleField::PromptFile => Some(&mut self.prompt_file),
            _ => None,
        }
    }

    pub(in crate::tui::app) fn selector_len(field: RoleField) -> usize {
        match field {
            RoleField::Backend => BackendKind::all().len(),
            RoleField::Permission => PERMISSIONS.len() + 1,
            RoleField::Isolate => ISOLATE_OPTIONS.len(),
            _ => 1,
        }
    }

    pub(in crate::tui::app) fn selector_index(&self, field: RoleField) -> usize {
        match field {
            RoleField::Backend => self.backend_idx,
            RoleField::Permission => self.perm_idx,
            RoleField::Isolate => self.isolate_idx,
            _ => 0,
        }
    }

    pub(in crate::tui::app) fn cycle_selector(&mut self, field: RoleField, delta: i32) {
        let total = Self::selector_len(field) as i32;
        if total <= 1 {
            return;
        }
        let next = (self.selector_index(field) as i32 + delta).rem_euclid(total) as usize;
        match field {
            RoleField::Backend => self.backend_idx = next,
            RoleField::Permission => self.perm_idx = next,
            RoleField::Isolate => self.isolate_idx = next,
            _ => {}
        }
    }

    /// Human-readable value of a selector field.
    pub fn selector_value(&self, field: RoleField) -> String {
        match field {
            RoleField::Backend => BackendKind::all()
                .get(self.backend_idx)
                .map(|b| b.to_string())
                .unwrap_or_default(),
            RoleField::Permission => {
                if self.perm_idx == 0 {
                    "(default)".to_string()
                } else {
                    PERMISSIONS
                        .get(self.perm_idx - 1)
                        .map(|p| p.to_string())
                        .unwrap_or_default()
                }
            }
            RoleField::Isolate => ISOLATE_OPTIONS
                .get(self.isolate_idx)
                .map(|s| s.to_string())
                .unwrap_or_default(),
            _ => String::new(),
        }
    }
}

/// What currently owns the keyboard inside the Run tab.
/// Built-in role template picker opened from the Roles tab (`t`).
pub struct TemplatePicker {
    pub templates: Vec<RoleTemplate>,
    pub selected: usize,
    pub backend_idx: usize,
    pub detail_focus: bool,
    pub detail_scroll: usize,
}

impl TemplatePicker {
    pub fn backend(&self) -> BackendKind {
        let all = BackendKind::all();
        all[self.backend_idx.min(all.len() - 1)]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportFocus {
    Path,
    Backend,
    List,
    Preview,
}

impl ImportFocus {
    const ALL: [ImportFocus; 4] = [
        ImportFocus::Path,
        ImportFocus::Backend,
        ImportFocus::List,
        ImportFocus::Preview,
    ];

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        let idx = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        Self::ALL[(idx + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

/// Markdown role import modal opened from the Roles tab (`i`).
pub struct ImportModal {
    pub path: TextInput,
    pub backend_idx: usize,
    pub focus: ImportFocus,
    pub candidates: Vec<ImportedRole>,
    pub selected: usize,
    pub preview_scroll: usize,
    pub error: Option<String>,
}

impl ImportModal {
    pub fn backend(&self) -> BackendKind {
        let all = BackendKind::all();
        all[self.backend_idx.min(all.len() - 1)]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallpaperFocus {
    Path,
    Opacity,
    Stretch,
    KeepOnExit,
    Gallery,
}

impl WallpaperFocus {
    pub fn cycle(self, forward: bool, has_gallery: bool) -> Self {
        let stops: &[WallpaperFocus] = if has_gallery {
            &[
                Self::Path,
                Self::Opacity,
                Self::Stretch,
                Self::KeepOnExit,
                Self::Gallery,
            ]
        } else {
            &[Self::Path, Self::Opacity, Self::Stretch, Self::KeepOnExit]
        };
        let idx = stops.iter().position(|f| *f == self).unwrap_or(0);
        let next = if forward {
            (idx + 1) % stops.len()
        } else {
            (idx + stops.len() - 1) % stops.len()
        };
        stops[next]
    }
}

/// Terminal background wallpaper configurator (`F12` / `Ctrl+B`).
#[derive(Debug, Clone)]
pub struct WallpaperModal {
    pub original: WallpaperConfig,
    pub draft: WallpaperConfig,
    pub draft_keep_on_exit: bool,
    pub path_input: TextInput,
    pub focus: WallpaperFocus,
    pub candidates: Vec<PathBuf>,
    pub selected: usize,
    pub scroll: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunFocus {
    Field(FieldId),
    Activity,
    Result,
}

impl RunFocus {
    pub(in crate::tui::app) fn stops() -> [RunFocus; 14] {
        [
            RunFocus::Field(FieldId::Role),
            RunFocus::Field(FieldId::Backend),
            RunFocus::Field(FieldId::Chain),
            RunFocus::Field(FieldId::Model),
            RunFocus::Field(FieldId::Permission),
            RunFocus::Field(FieldId::Worktree),
            RunFocus::Field(FieldId::Cwd),
            RunFocus::Field(FieldId::Files),
            RunFocus::Field(FieldId::Session),
            RunFocus::Field(FieldId::IdeContext),
            RunFocus::Field(FieldId::Memory),
            RunFocus::Field(FieldId::Prompt),
            RunFocus::Activity,
            RunFocus::Result,
        ]
    }

    pub fn next(self) -> Self {
        let stops = Self::stops();
        let idx = stops.iter().position(|s| *s == self).unwrap_or(0);
        stops[(idx + 1) % stops.len()]
    }

    pub fn prev(self) -> Self {
        let stops = Self::stops();
        let idx = stops.iter().position(|s| *s == self).unwrap_or(0);
        stops[(idx + stops.len() - 1) % stops.len()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MsgKind {
    Info,
    Ok,
    Warn,
    Error,
}

#[derive(Debug, Clone)]
pub struct StatusMsg {
    pub text: String,
    pub kind: MsgKind,
}

#[derive(Debug, Clone)]
pub struct ActivityLine {
    pub kind: ActivityKind,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct HistoryEntry {
    pub index: usize,
    pub label: String,
    pub backend: BackendKind,
    pub model: Option<String>,
    pub status: String,
    pub elapsed_ms: u64,
    pub session_id: Option<String>,
    pub prompt: String,
    pub result: String,
}

/// One conversational turn displayed in the multi-turn Chat pane (`Tab::Run`).
#[derive(Debug, Clone)]
pub struct ChatTurn {
    pub prompt: String,
    pub backend: String,
    pub model: Option<String>,
    pub status: String,
    pub elapsed_ms: Option<u64>,
    pub session_id: Option<String>,
    pub fallback_from: Option<BackendKind>,
    pub attempt_failures: Vec<AttemptFailure>,
    pub worktree_summary: Option<String>,
    pub result: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResultSig {
    result_ptr: usize,
    result_len: usize,
    elapsed_ms: u64,
    worktree: Option<(usize, usize)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::tui) struct ResultCacheKey {
    rev: u64,
    theme: ThemeKind,
    base_session: Option<(usize, usize, usize, usize, usize)>,
    chat_turns_len: usize,
    chat_turns_ptr: usize,
    last_turn_sig: Option<(usize, usize, usize, usize, usize)>,
    result_sig: Option<ResultSig>,
    result_prompt_sig: (usize, usize),
    active_sig: Option<(BackendKind, usize, usize)>,
    last_worktree_sig: Option<(usize, usize)>,
}

impl ResultCacheKey {
    pub(in crate::tui) fn from_app(app: &App) -> Self {
        Self {
            rev: app.result_cache.rev,
            theme: app.theme,
            base_session: app.thread.base_session.as_ref().map(|b| {
                (
                    b.ide_label.as_ptr() as usize,
                    b.ide_label.len(),
                    b.short_id.len(),
                    b.title.len(),
                    b.mode_label.len(),
                )
            }),
            chat_turns_len: app.chat_turns.len(),
            chat_turns_ptr: app.chat_turns.as_ptr() as usize,
            last_turn_sig: app.chat_turns.last().map(|t| {
                (
                    t.prompt.as_ptr() as usize,
                    t.prompt.len(),
                    t.result.as_ptr() as usize,
                    t.result.len(),
                    t.status.len(),
                )
            }),
            result_sig: app.result.as_ref().map(|r| ResultSig {
                result_ptr: r.result.as_ptr() as usize,
                result_len: r.result.len(),
                elapsed_ms: r.execution_time_ms,
                worktree: r
                    .worktree
                    .as_ref()
                    .map(|w| (w.worktree_path.as_ptr() as usize, w.worktree_path.len())),
            }),
            result_prompt_sig: (app.result_prompt.as_ptr() as usize, app.result_prompt.len()),
            active_sig: app
                .active
                .as_ref()
                .map(|a| (a.backend, a.label.as_ptr() as usize, a.label.len())),
            last_worktree_sig: app
                .last_worktree_path
                .as_ref()
                .map(|p| (p.as_ptr() as usize, p.len())),
        }
    }
}

#[derive(Debug, Default)]
pub(in crate::tui) struct ResultRenderCache {
    pub rev: u64,
    pub key: Option<ResultCacheKey>,
    pub lines: Vec<ratatui::text::Line<'static>>,
    pub wrapped_width: usize,
    pub row_offsets: Vec<usize>,
    #[cfg(test)]
    pub build_count: usize,
    #[cfg(test)]
    pub wrap_count: usize,
}

#[derive(Debug)]
pub(in crate::tui) struct ScrollLinesCache<K> {
    pub key: Option<K>,
    pub lines: Vec<ratatui::text::Line<'static>>,
    pub wrapped_width: usize,
    pub row_offsets: Vec<usize>,
    #[cfg(test)]
    pub build_count: usize,
    #[cfg(test)]
    pub wrap_count: usize,
}

impl<K> Default for ScrollLinesCache<K> {
    fn default() -> Self {
        Self {
            key: None,
            lines: Vec::new(),
            wrapped_width: 0,
            row_offsets: Vec::new(),
            #[cfg(test)]
            build_count: 0,
            #[cfg(test)]
            wrap_count: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::tui) struct DiffCacheKey {
    pub theme: ThemeKind,
    pub stat_ptr: usize,
    pub stat_len: usize,
    pub diff_ptr: usize,
    pub diff_len: usize,
    pub worktree_path_len: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::tui) struct HistoryEntrySig {
    index: usize,
    prompt_ptr: usize,
    prompt_len: usize,
    result_ptr: usize,
    result_len: usize,
    elapsed_ms: u64,
    status_len: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::tui) struct HistoryCacheKey {
    theme: ThemeKind,
    history_len: usize,
    sel: usize,
    entry_sig: Option<HistoryEntrySig>,
}

impl HistoryCacheKey {
    pub(in crate::tui) fn new(
        theme: ThemeKind,
        history_len: usize,
        sel: usize,
        entry: Option<&HistoryEntry>,
    ) -> Self {
        Self {
            theme,
            history_len,
            sel,
            entry_sig: entry.map(|e| HistoryEntrySig {
                index: e.index,
                prompt_ptr: e.prompt.as_ptr() as usize,
                prompt_len: e.prompt.len(),
                result_ptr: e.result.as_ptr() as usize,
                result_len: e.result.len(),
                elapsed_ms: e.elapsed_ms,
                status_len: e.status.len(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::tui) struct SessionPreviewCacheKey {
    pub theme: ThemeKind,
    pub preview_ptr: usize,
    pub preview_len: usize,
    pub preview_bytes: u64,
}

/// Good enough for picking a tip; a v4 UUID spares a dependency on `rand`.
pub(in crate::tui::app) fn random_number() -> usize {
    uuid::Uuid::new_v4().as_u128() as usize
}

#[derive(Debug)]
pub struct ActiveRun {
    pub label: String,
    pub backend: BackendKind,
    pub prompt: String,
    pub started: Instant,
    pub cancel_requested: bool,
}

/// Events delivered from a running subagent back to the UI loop.
#[derive(Debug)]
pub enum RunEvent {
    Output(ProcessEvent),
    Finished(Box<Result<RunResult, String>>),
    /// Background `Ctrl+G` session scan finished; `load_id` drops results of superseded scans.
    /// One source of a `Ctrl+G` scan has been read.
    SessionsFound {
        load_id: u64,
        sessions: Vec<IdeSession>,
    },
    /// Every source of that scan has been read.
    SessionScanDone {
        load_id: u64,
    },
    /// A backend's quota changed (startup fetch, after a run, `r`, or a rate-limit mark).
    QuotaUpdated(BackendKind, crate::quota::QuotaStatus),
    /// The running agent asked the user a question and waits for the answer.
    Question(QuestionAsk),
    /// Async `apply_worktree_changes` completed for `worktree_path`.
    WorktreeApplied {
        worktree_path: String,
        result: Result<String, String>,
    },
    /// Async `remove_worktree` completed for `worktree_path`.
    WorktreeDiscarded {
        worktree_path: String,
        error: Option<String>,
    },
    /// The `F6` scan came across a worktree that waits for review.
    WorktreeFound {
        scan_id: u64,
        worktree: Box<PendingWorktree>,
    },
    /// That scan is over: how many worktrees wait in other repositories, or why it failed.
    WorktreeScanDone {
        scan_id: u64,
        result: Result<usize, String>,
    },
}

/// Which Run-tab input owns the active `@` file picker popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerTarget {
    Files,
    Prompt { row: usize },
}

/// Interactive `@` file picker state anchored to either `Files` or `Prompt` in the Run tab.
#[derive(Debug, Clone)]
pub struct FilePicker {
    pub target: PickerTarget,
    pub root: PathBuf,
    pub all_files: Vec<String>,
    pub matches: Vec<String>,
    pub selected: usize,
    pub scroll: usize,
    pub query: String,
    /// Character/column index of the active `@` trigger.
    pub at_pos: usize,
}

impl FilePicker {
    pub fn new(target: PickerTarget, root: PathBuf, at_pos: usize, query: String) -> Self {
        let all_files = scan_cwd_files(&root);
        let matches = filter_file_matches(&all_files, &query);
        Self {
            target,
            root,
            all_files,
            matches,
            selected: 0,
            scroll: 0,
            query,
            at_pos,
        }
    }

    pub fn update_query(&mut self, target: PickerTarget, at_pos: usize, query: String) {
        self.target = target;
        self.at_pos = at_pos;
        if self.query != query {
            self.query = query;
            self.matches = filter_file_matches(&self.all_files, &self.query);
            self.selected = 0;
            self.scroll = 0;
        } else if self.selected >= self.matches.len() {
            self.selected = self.matches.len().saturating_sub(1);
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        if self.matches.is_empty() {
            self.selected = 0;
            self.scroll = 0;
            return;
        }
        let max_idx = self.matches.len() - 1;
        let next = (self.selected as isize + delta).clamp(0, max_idx as isize) as usize;
        self.selected = next;
    }

    pub fn ensure_visible(&mut self, height: usize) {
        if height == 0 {
            return;
        }
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + height {
            self.scroll = self.selected + 1 - height;
        }
    }

    pub fn selected_file(&self) -> Option<&str> {
        self.matches.get(self.selected).map(String::as_str)
    }
}

/// Attached local IDE session context shown in its own `IDE Ctx` row (keeping `Files` clean).
#[derive(Debug, Clone)]
pub struct AttachedIdeContext {
    pub ide_label: String,
    pub short_id: String,
    pub title: String,
    pub mode_label: String,
    pub context_path: PathBuf,
    pub size_bytes: u64,
}

/// One line of the picker's session list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListRow {
    /// Heading above the sessions of one project.
    Project { label: String, count: usize },
    /// Position in [`SessionPicker::filtered`].
    Session(usize),
}

/// Built-in `/` commands available from the Run prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashCommand {
    Backend,
    Options,
    Session,
    Theme,
    Wallpaper,
    Worktree,
    NewThread,
    Clear,
}

impl SlashCommand {
    pub const ALL: [SlashCommand; 8] = [
        SlashCommand::Backend,
        SlashCommand::Options,
        SlashCommand::Session,
        SlashCommand::Theme,
        SlashCommand::Wallpaper,
        SlashCommand::Worktree,
        SlashCommand::NewThread,
        SlashCommand::Clear,
    ];

    pub fn command(self) -> &'static str {
        match self {
            SlashCommand::Backend => "/backend",
            SlashCommand::Options => "/options",
            SlashCommand::Session => "/session",
            SlashCommand::Theme => "/theme",
            SlashCommand::Wallpaper => "/wallpaper",
            SlashCommand::Worktree => "/worktree",
            SlashCommand::NewThread => "/new",
            SlashCommand::Clear => "/clear",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            SlashCommand::Backend => "Switch backend",
            SlashCommand::Options => "Toggle run options drawer (F5)",
            SlashCommand::Session => "Attach IDE / [MUX] session (Ctrl+G)",
            SlashCommand::Theme => "Switch color theme (F7)",
            SlashCommand::Wallpaper => "Wallpaper & terminal persistence (F12)",
            SlashCommand::Worktree => "Toggle isolated git worktree",
            SlashCommand::NewThread => "Start a new chat thread (Ctrl+N)",
            SlashCommand::Clear => "Clear chat output (Ctrl+L)",
        }
    }

    pub fn matching(query: &str) -> Vec<SlashCommand> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return Self::ALL.to_vec();
        }
        let mut prefix = Vec::new();
        let mut substr = Vec::new();
        for &cmd in &Self::ALL {
            let name = cmd.command().trim_start_matches('/');
            let desc = cmd.description().to_ascii_lowercase();
            if name.starts_with(&q) {
                prefix.push(cmd);
            } else if name.contains(&q) || desc.contains(&q) {
                substr.push(cmd);
            }
        }
        prefix.extend(substr);
        prefix
    }

    pub fn parse_exact(token: &str) -> Option<SlashCommand> {
        match token.trim().to_ascii_lowercase().as_str() {
            "backend" | "backends" | "b" => Some(SlashCommand::Backend),
            "options" | "opts" => Some(SlashCommand::Options),
            "session" => Some(SlashCommand::Session),
            "theme" => Some(SlashCommand::Theme),
            "wallpaper" => Some(SlashCommand::Wallpaper),
            "worktree" | "wt" => Some(SlashCommand::Worktree),
            "new" => Some(SlashCommand::NewThread),
            "clear" => Some(SlashCommand::Clear),
            _ => None,
        }
    }
}

/// Live `/` slash-command autocomplete menu anchored above the Run prompt.
#[derive(Debug, Clone)]
pub struct SlashMenu {
    pub query: String,
    pub matches: Vec<SlashCommand>,
    pub selected: usize,
}

/// One row of the centered `Select backend` modal list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendPickerRow {
    Heading(&'static str),
    Spacer,
    Backend { backend_idx: usize, item_idx: usize },
}

/// Centered searchable modal for switching the active backend (`/backend`).
#[derive(Debug, Clone)]
pub struct BackendPickerModal {
    pub search: TextInput,
    pub selected: usize,
    pub scroll: usize,
}

/// Build grouped (`Ready` / `Not installed`) rows for [`BackendPickerModal`].
pub(crate) fn build_backend_picker_rows(
    backends: &[BackendInfo],
    query: &str,
) -> Vec<BackendPickerRow> {
    let q = query.trim().to_ascii_lowercase();
    let mut ready = Vec::new();
    let mut missing = Vec::new();
    for (idx, info) in backends.iter().enumerate() {
        let name = info.backend.as_str();
        let prog = info.program.as_deref().unwrap_or("");
        if !q.is_empty()
            && !name.to_ascii_lowercase().contains(&q)
            && !prog.to_ascii_lowercase().contains(&q)
        {
            continue;
        }
        if info.available {
            ready.push(idx);
        } else {
            missing.push(idx);
        }
    }
    let mut rows = Vec::new();
    let mut item_idx = 0usize;
    if !ready.is_empty() {
        rows.push(BackendPickerRow::Heading("Ready"));
        for backend_idx in &ready {
            rows.push(BackendPickerRow::Backend {
                backend_idx: *backend_idx,
                item_idx,
            });
            item_idx += 1;
        }
    }
    if !ready.is_empty() && !missing.is_empty() {
        rows.push(BackendPickerRow::Spacer);
    }
    if !missing.is_empty() {
        rows.push(BackendPickerRow::Heading("Not installed"));
        for backend_idx in &missing {
            rows.push(BackendPickerRow::Backend {
                backend_idx: *backend_idx,
                item_idx,
            });
            item_idx += 1;
        }
    }
    rows
}

/// Longest Full history preview drawn. A whole session can run to megabytes and every frame
/// walks the preview; attaching still writes all of it.
pub(in crate::tui::app) const PREVIEW_MAX_CHARS: usize = 200_000;

/// Interactive `Ctrl+G` modal for searching & picking a local IDE, freemux or agent CLI session.
#[derive(Debug, Clone)]
pub struct SessionPicker {
    pub filter: Option<IdeKind>,
    pub mode: ContextMode,
    pub search: TextInput,
    pub all_sessions: Vec<IdeSession>,
    pub filtered: Vec<usize>,
    pub selected: usize,
    pub list_scroll: usize,
    /// Sessions are listed under their project (`F4`); otherwise strictly newest first.
    pub grouped: bool,
    pub preview_focus: bool,
    pub preview_scroll: usize,
    pub preview_cache_id: Option<String>,
    pub preview_text: String,
    /// Size of the context `Enter` would attach, which a cut preview is smaller than.
    pub preview_bytes: u64,
    /// Set while a background disk scan for sessions is running (drives the loading spinner).
    pub loading_since: Option<Instant>,
    /// Id of the scan whose results this picker is waiting for.
    pub load_id: u64,
    /// The user picked a row, so sessions that arrive later must not move the selection.
    moved: bool,
}

impl SessionPicker {
    /// Empty picker shown immediately while the session scan runs in the background.
    pub fn loading(filter: Option<IdeKind>, load_id: u64) -> Self {
        let mut picker = Self::from_sessions(filter, Vec::new());
        picker.loading_since = Some(Instant::now());
        picker.load_id = load_id;
        picker
    }

    pub fn from_sessions(filter: Option<IdeKind>, all_sessions: Vec<IdeSession>) -> Self {
        let mut picker = Self {
            filter,
            mode: ContextMode::ChatOnly,
            search: TextInput::default(),
            all_sessions,
            filtered: Vec::new(),
            selected: 0,
            list_scroll: 0,
            grouped: true,
            preview_focus: false,
            preview_scroll: 0,
            preview_cache_id: None,
            preview_text: String::new(),
            preview_bytes: 0,
            loading_since: None,
            load_id: 0,
            moved: false,
        };
        picker.rebuild_filtered();
        picker
    }

    pub fn is_loading(&self) -> bool {
        self.loading_since.is_some()
    }

    /// Row of a session in `filtered`.
    pub(in crate::tui::app) fn row_of(&self, ide: IdeKind, id: &str) -> Option<usize> {
        self.filtered.iter().position(|&i| {
            let s = &self.all_sessions[i];
            s.ide == ide && s.id == id
        })
    }

    /// The session list as drawn: the matches, with a heading per project when grouped.
    pub fn list_rows(&self) -> Vec<ListRow> {
        if !self.grouped {
            return (0..self.filtered.len()).map(ListRow::Session).collect();
        }
        let projects: Vec<Project> = self
            .filtered
            .iter()
            .map(|&i| project_of(self.all_sessions[i].cwd.as_deref()))
            .collect();
        let mut folders: HashMap<&str, HashSet<&str>> = HashMap::new();
        for p in &projects {
            folders.entry(&p.name).or_default().insert(&p.key);
        }
        let mut rows = Vec::new();
        let mut start = 0;
        for chunk in projects.chunk_by(|a, b| a.key == b.key) {
            let project = &chunk[0];
            let label = if folders[project.name.as_str()].len() > 1 {
                project.qualified_name()
            } else {
                project.name.clone()
            };
            rows.push(ListRow::Project {
                label,
                count: chunk.len(),
            });
            rows.extend((start..start + chunk.len()).map(ListRow::Session));
            start += chunk.len();
        }
        rows
    }

    /// Line of the selected session in [`Self::list_rows`].
    pub(in crate::tui::app) fn selected_line(&self) -> usize {
        self.list_rows()
            .iter()
            .position(|row| *row == ListRow::Session(self.selected))
            .unwrap_or(0)
    }

    /// Switch between project and time order, keeping the same session selected.
    pub fn toggle_grouping(&mut self) {
        let held = self.selected_session().map(|s| (s.ide, s.id.clone()));
        self.grouped = !self.grouped;
        self.filtered = self.matching_rows();
        self.selected = held
            .and_then(|(ide, id)| self.row_of(ide, &id))
            .unwrap_or(0);
        self.list_scroll = 0;
    }

    pub fn toggle_mode(&mut self) {
        self.mode = self.mode.toggle();
        self.preview_cache_id = None;
        self.preview_scroll = 0;
        self.refresh_preview();
    }

    /// Merge one source's sessions into the list while other sources are still being read.
    /// A row the user has picked stays selected, at the same height on screen; otherwise the
    /// selection follows the newest row.
    pub fn add_sessions(&mut self, sessions: Vec<IdeSession>) {
        let engaged = self.moved || self.preview_focus || self.preview_scroll > 0;
        let held = self
            .selected_session()
            .filter(|_| engaged)
            .map(|s| (s.ide, s.id.clone()));
        let held_line = self.selected_line();
        self.all_sessions.extend(sessions);
        sort_newest_first(&mut self.all_sessions);
        self.filtered = self.matching_rows();
        match held.and_then(|(ide, id)| self.row_of(ide, &id)) {
            Some(row) => {
                self.selected = row;
                self.list_scroll =
                    (self.list_scroll + self.selected_line()).saturating_sub(held_line);
            }
            None => {
                self.selected = 0;
                self.list_scroll = 0;
                self.preview_scroll = 0;
            }
        }
        // Reads the transcript again only if the selected session changed.
        self.refresh_preview();
    }

    /// Every source has been read.
    pub fn finish_loading(&mut self) {
        self.loading_since = None;
    }

    /// The user chose a row, by keyboard or mouse.
    pub fn select(&mut self, row: usize) {
        self.moved = true;
        if row != self.selected {
            self.selected = row;
            self.preview_scroll = 0;
            self.refresh_preview();
        }
    }

    /// `All` plus every source that has a session here (and the active one, even if empty).
    pub fn filter_options(&self) -> Vec<Option<IdeKind>> {
        std::iter::once(None)
            .chain(
                IdeKind::all()
                    .iter()
                    .filter(|&&kind| {
                        self.filter == Some(kind) || self.all_sessions.iter().any(|s| s.ide == kind)
                    })
                    .map(|&kind| Some(kind)),
            )
            .collect()
    }

    pub fn cycle_filter(&mut self, delta: isize) {
        let options = self.filter_options();
        let cur = options.iter().position(|o| *o == self.filter).unwrap_or(0);
        let next = (cur as isize + delta).rem_euclid(options.len() as isize) as usize;
        self.filter = options[next];
        self.rebuild_filtered();
    }

    /// Apply the filter and search afresh, going back to the newest match.
    pub fn rebuild_filtered(&mut self) {
        self.filtered = self.matching_rows();
        self.moved = false;
        self.selected = 0;
        self.list_scroll = 0;
        self.preview_scroll = 0;
        self.refresh_preview();
    }

    /// Indices into `all_sessions` that pass the source filter and the search terms.
    pub(in crate::tui::app) fn matching_rows(&self) -> Vec<usize> {
        let q = self.search.value().trim().to_lowercase();
        let terms: Vec<&str> = q.split_whitespace().collect();
        let rows: Vec<usize> = self
            .all_sessions
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                if !self.filter.is_none_or(|f| s.ide == f) {
                    return false;
                }
                if terms.is_empty() {
                    return true;
                }
                let hay = format!(
                    "{} {} {} {} {}",
                    s.title.to_lowercase(),
                    s.id.to_lowercase(),
                    s.ide.slug(),
                    s.ide.label().to_lowercase(),
                    s.cwd.as_deref().unwrap_or("").to_lowercase()
                );
                terms.iter().all(|t| hay.contains(t))
            })
            .map(|(i, _)| i)
            .collect();
        if !self.grouped {
            return rows;
        }
        // Projects keep the order of their newest session, and sessions stay newest first.
        let mut order: HashMap<String, usize> = HashMap::new();
        let mut ranked: Vec<(usize, usize)> = rows
            .into_iter()
            .map(|i| {
                let key = project_of(self.all_sessions[i].cwd.as_deref()).key;
                let next = order.len();
                (*order.entry(key).or_insert(next), i)
            })
            .collect();
        ranked.sort_by_key(|&(project, _)| project);
        ranked.into_iter().map(|(_, i)| i).collect()
    }

    pub fn selected_session(&self) -> Option<&IdeSession> {
        let idx = *self.filtered.get(self.selected)?;
        self.all_sessions.get(idx)
    }

    pub fn move_selection(&mut self, delta: isize) {
        if self.filtered.is_empty() {
            self.selected = 0;
            return;
        }
        let max_idx = self.filtered.len() - 1;
        let next = (self.selected as isize + delta).clamp(0, max_idx as isize) as usize;
        if next != self.selected {
            self.select(next);
        }
    }

    pub fn ensure_list_visible(&mut self, height: usize) {
        if height == 0 {
            return;
        }
        let rows = self.list_rows();
        let line = rows
            .iter()
            .position(|row| *row == ListRow::Session(self.selected))
            .unwrap_or(0);
        // The first session of a project brings its heading with it.
        let heading = height > 1 && line > 0 && matches!(rows[line - 1], ListRow::Project { .. });
        let top = line - usize::from(heading);
        if top < self.list_scroll {
            self.list_scroll = top;
        } else if line >= self.list_scroll + height {
            self.list_scroll = line + 1 - height;
        }
    }

    pub fn refresh_preview(&mut self) {
        let Some(sess) = self.selected_session().cloned() else {
            self.preview_cache_id = None;
            self.preview_text = "No matching local IDE sessions found.".to_string();
            self.preview_bytes = 0;
            return;
        };
        let key = format!("{}:{}:{}", sess.ide.slug(), sess.id, self.mode.short_tag());
        if self.preview_cache_id.as_deref() == Some(key.as_str()) {
            return;
        }
        self.preview_text =
            match extract_clean_markdown(&sess, self.mode, self.mode.default_max_chars()) {
                Ok(md) => md,
                Err(err) => format!("Failed to preview session: {err}"),
            };
        self.preview_bytes = self.preview_text.len() as u64;
        if self.mode == ContextMode::FullHistory
            && let Some((cut, _)) = self.preview_text.char_indices().nth(PREVIEW_MAX_CHARS)
        {
            self.preview_text.truncate(cut);
            self.preview_text
                .push_str("\n\n_(Preview cut here. Enter attaches the whole file.)_");
        }
        self.preview_cache_id = Some(key);
    }
}

/// `F6` window: worktree changes that wait to be applied or discarded, one of them open.
#[derive(Debug, Clone)]
pub struct DiffModal {
    /// The last run's changes first, if it left any, then the others as the scan finds them.
    pub items: Vec<DiffItem>,
    pub selected: usize,
    pub scroll: usize,
    pub busy: Option<&'static str>,
    /// Events of a scan started for an earlier opening of the window carry another id.
    pub scan_id: u64,
    pub scanning: bool,
    /// Worktrees that wait in other repositories.
    pub elsewhere: usize,
}

#[derive(Debug, Clone)]
pub struct DiffItem {
    pub diff: WorktreeDiff,
    /// `None` for the run that just finished in this window.
    pub modified_unix: Option<u64>,
}

impl DiffModal {
    pub fn current(&self) -> Option<&WorktreeDiff> {
        self.items.get(self.selected).map(|item| &item.diff)
    }

    /// First item to draw in a list `height` rows tall, so that the selected one is visible.
    pub fn list_start(&self, height: usize) -> usize {
        (self.selected + 1).saturating_sub(height)
    }

    fn select(&mut self, idx: usize) {
        if idx < self.items.len() && idx != self.selected {
            self.selected = idx;
            self.scroll = 0;
        }
    }

    /// Go to the next or previous worktree, around the ends.
    fn step(&mut self, forward: bool) {
        let count = self.items.len();
        if count > 1 {
            let offset = if forward { 1 } else { count - 1 };
            self.select((self.selected + offset) % count);
        }
    }

    fn remove(&mut self, worktree_path: &str) {
        let Some(idx) = self
            .items
            .iter()
            .position(|item| item.diff.worktree_path == worktree_path)
        else {
            return;
        };
        self.items.remove(idx);
        if idx == self.selected {
            self.scroll = 0;
        }
        if idx < self.selected || self.selected == self.items.len() {
            self.selected = self.selected.saturating_sub(1);
        }
    }
}

/// Snapshot of the terminal character cells from the last rendered frame.
#[derive(Debug, Clone, Default)]
pub struct ScreenBuffer {
    pub width: u16,
    pub height: u16,
    pub cells: Vec<String>,
}

impl ScreenBuffer {
    pub fn cell(&self, col: u16, row: u16) -> &str {
        if col >= self.width || row >= self.height {
            return "";
        }
        let idx = row as usize * self.width as usize + col as usize;
        self.cells.get(idx).map(String::as_str).unwrap_or("")
    }
}

/// Active or completed mouse text selection clipped strictly inside a single pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseSelection {
    pub anchor: (u16, u16),
    pub current: (u16, u16),
    pub bounds: Rect,
    pub dragging: bool,
    pub active: bool,
}

impl MouseSelection {
    /// Returns `(start, end)` ordered in reading order `(row, col)`.
    pub fn normalized(&self) -> ((u16, u16), (u16, u16)) {
        if (self.anchor.1, self.anchor.0) <= (self.current.1, self.current.0) {
            (self.anchor, self.current)
        } else {
            (self.current, self.anchor)
        }
    }

    pub fn contains(&self, col: u16, row: u16) -> bool {
        if col < self.bounds.x
            || col >= self.bounds.x.saturating_add(self.bounds.width)
            || row < self.bounds.y
            || row >= self.bounds.y.saturating_add(self.bounds.height)
        {
            return false;
        }
        let (start, end) = self.normalized();
        if row < start.1 || row > end.1 {
            return false;
        }
        if start.1 == end.1 {
            return col >= start.0 && col <= end.0;
        }
        if row == start.1 {
            return col >= start.0;
        }
        if row == end.1 {
            return col <= end.0;
        }
        true
    }

    /// Extract selected plain text line-by-line inside `self.bounds` with clean trimming.
    pub fn extract_text(&self, screen: &ScreenBuffer) -> String {
        if self.bounds.width == 0 || self.bounds.height == 0 {
            return String::new();
        }
        let (start, end) = self.normalized();
        let min_x = self.bounds.x;
        let max_x = self.bounds.x.saturating_add(self.bounds.width - 1);
        let min_y = start.1.max(self.bounds.y);
        let max_y = end
            .1
            .min(self.bounds.y.saturating_add(self.bounds.height - 1));

        let mut lines = Vec::new();
        for row in min_y..=max_y {
            let from_x = if row == start.1 {
                start.0.max(min_x)
            } else {
                min_x
            };
            let to_x = if row == end.1 {
                end.0.min(max_x)
            } else {
                max_x
            };
            if from_x > to_x {
                lines.push(String::new());
                continue;
            }
            let mut row_text = String::new();
            for col in from_x..=to_x {
                row_text.push_str(screen.cell(col, row));
            }
            lines.push(row_text.trim_end().to_string());
        }

        while lines.first().is_some_and(String::is_empty) {
            lines.remove(0);
        }
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines.join("\n")
    }
}

/// Rectangles from the last frame, used for mouse wheel, click, and drag-selection hit-testing.
#[derive(Debug, Clone, Default)]
pub struct HitAreas {
    pub activity: Option<Rect>,
    pub result: Option<Rect>,
    pub run_options_toggle: Option<Rect>,
    pub roles_detail: Option<Rect>,
    pub history_detail: Option<Rect>,
    pub session_list: Option<Rect>,
    pub session_preview: Option<Rect>,
    pub file_picker: Option<Rect>,
    pub slash_menu: Option<Rect>,
    pub backend_picker: Option<Rect>,
    pub backend_picker_box: Option<Rect>,
    pub diff_list: Option<Rect>,
    pub diff_view: Option<Rect>,
    pub skill_list: Option<Rect>,
    pub skill_preview: Option<Rect>,
    pub theme_list: Option<Rect>,
    pub selectable_panes: Vec<Rect>,
}

/// Interactive `F7` / `Ctrl+T` theme picker that live-previews on navigation and commits only on `Enter`.
#[derive(Debug, Clone)]
pub struct ThemeModal {
    pub original: ThemeKind,
    pub selected: usize,
    pub list_scroll: usize,
}

/// Interactive skill manager modal opened from `F1 Backends` (`s`).
#[derive(Debug, Clone)]
pub struct SkillModal {
    pub targets: Vec<SkillTargetInfo>,
    pub selected: usize,
    pub preview_focus: bool,
    pub preview_scroll: usize,
}

pub struct App {
    pub cfg: AppConfig,
    pub tab: Tab,
    pub theme: ThemeKind,
    /// See-through background level, 0 (solid) to 100.
    pub transparency: u8,
    /// Native terminal background wallpaper config.
    pub wallpaper: WallpaperConfig,
    /// Keep terminal wallpaper / opacity in Windows Terminal after `fmx` exits (`false` by default).
    pub keep_terminal_on_exit: bool,
    pub wallpaper_modal: Option<WallpaperModal>,
    pub show_thinking: bool,
    pub should_quit: bool,
    pub tick: usize,
    /// The octopus in the Activity panel.
    pub(super) mascot: Mascot,
    /// Tip shown under the activity log; picked at random for each run.
    pub tip_idx: usize,

    pub backends: Vec<BackendInfo>,
    pub backend_sel: usize,
    pub deepseek_default_model: Option<String>,
    pub skill_targets: Vec<SkillTargetInfo>,
    pub skill_modal: Option<SkillModal>,
    pub theme_modal: Option<ThemeModal>,
    /// Question the running agent is waiting on (shown over every tab).
    pub question: Option<QuestionPanel>,
    /// Further questions that arrived while one was already shown.
    question_queue: VecDeque<QuestionAsk>,

    pub roles: Vec<(String, AgentRoleConfig)>,
    pub role_sel: usize,
    pub roles_detail_focus: bool,
    pub roles_detail_scroll: usize,
    pub role_draft: Option<RoleDraft>,
    pub template_picker: Option<TemplatePicker>,
    pub import_modal: Option<ImportModal>,
    pub confirm_delete: Option<String>,

    // Run form.
    pub role_idx: usize,
    pub backend_idx: usize,
    pub perm_idx: usize,
    /// Where the Run form's permission choice is remembered (`None` in tests).
    permission_path: Option<PathBuf>,
    /// The remembered choice; it applies only while no role is selected.
    remembered_perm_idx: usize,
    pub worktree_enabled: bool,
    pub chain: TextInput,
    pub model: TextInput,
    pub cwd: TextInput,
    pub files: TextInput,
    pub file_picker: Option<FilePicker>,
    pub slash_menu: Option<SlashMenu>,
    pub backend_picker: Option<BackendPickerModal>,
    pub session_picker: Option<SessionPicker>,
    pub diff_modal: Option<DiffModal>,
    pub ide_context: Option<AttachedIdeContext>,
    pub memory_mode: MemoryMode,
    memory_mode_path: Option<PathBuf>,
    /// Home directory whose `.claude` is read; `None` in unit tests.
    claude_home: Option<PathBuf>,
    claude_cache: RefCell<Option<ClaudeCache>>,
    pub thread: FreemuxThread,
    pub session: TextInput,
    pub prompt: TextArea,
    pub last_prompt: String,
    pub last_worktree_path: Option<String>,
    pub run_focus: RunFocus,
    /// Whether the left-hand Run Options drawer (`Role`, `Backend`, `Worktree`, ...) is expanded.
    pub run_options_open: bool,

    // Live run state.
    pub active: Option<ActiveRun>,
    pub activity: Vec<ActivityLine>,
    pub activity_back: usize,
    pub result: Option<RunResult>,
    pub result_prompt: String,
    pub result_scroll: usize,
    /// Chronological turns rendered in the Chat stream.
    pub chat_turns: Vec<ChatTurn>,
    pub(in crate::tui) result_cache: ResultRenderCache,
    partial_out: String,
    partial_err: String,
    run_tx: mpsc::UnboundedSender<RunEvent>,
    cancel_tx: Option<watch::Sender<bool>>,
    esc_interrupt_at: Option<Instant>,
    /// Monotonic id of the latest background `Ctrl+G` session scan.
    session_load_seq: u64,
    diff_scan_seq: u64,
    /// Paths applied or discarded here: a scan may still see them while they are being removed.
    finished_worktrees: Vec<String>,

    pub history: Vec<HistoryEntry>,
    pub history_sel: usize,
    pub history_detail_focus: bool,
    pub history_detail_scroll: usize,
    pub(in crate::tui) diff_cache: ScrollLinesCache<DiffCacheKey>,
    pub(in crate::tui) history_cache: ScrollLinesCache<HistoryCacheKey>,
    pub(in crate::tui) session_preview_cache: ScrollLinesCache<SessionPreviewCacheKey>,

    pub status: Option<StatusMsg>,
    pub hits: HitAreas,
    pub screen: ScreenBuffer,
    pub selection: Option<MouseSelection>,
    pub last_copied_text: Option<String>,
}

impl App {
    pub fn new(cfg: AppConfig, run_tx: mpsc::UnboundedSender<RunEvent>) -> Self {
        let backends = if cfg!(test) {
            BackendKind::all()
                .iter()
                .map(|&backend| BackendInfo {
                    backend,
                    available: false,
                    program: None,
                    prefix_args: Vec::new(),
                    resolution_kind: None,
                    capabilities: backend.capabilities(),
                    quota: None,
                })
                .collect()
        } else {
            detect_all_backends()
        };
        let skill_targets = if cfg!(test) {
            Vec::new()
        } else {
            discover_all_skill_targets(&backends)
        };
        let roles: Vec<(String, AgentRoleConfig)> = cfg
            .agents
            .iter()
            .map(|(name, role)| (name.clone(), role.clone()))
            .collect();
        let backend_idx = backends
            .iter()
            .position(|b| b.available)
            .map(|i| i + 1)
            .unwrap_or(1);
        let cwd = std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_default();

        let mut app = Self {
            cfg,
            tab: Tab::Run,
            theme: if cfg!(test) {
                ThemeKind::default()
            } else {
                super::theme::load_saved_theme()
            },
            transparency: if cfg!(test) {
                0
            } else {
                super::transparency::load_saved()
            },
            wallpaper: if cfg!(test) {
                WallpaperConfig::default()
            } else {
                super::wallpaper::load_saved()
            },
            keep_terminal_on_exit: if cfg!(test) {
                false
            } else {
                super::transparency::load_keep_on_exit()
            },
            wallpaper_modal: None,
            show_thinking: true,
            should_quit: false,
            tick: 0,
            mascot: {
                let mut mascot = Mascot::default();
                if !cfg!(test)
                    && let Some(size) = super::theme::load_saved_mascot_size()
                        .and_then(|name| Size::from_name(&name))
                {
                    mascot.set_size(size);
                }
                mascot
            },
            tip_idx: random_number() % super::ui::TIPS.len(),
            backends,
            backend_sel: 0,
            deepseek_default_model: if cfg!(test) {
                None
            } else {
                crate::backends::deepseek::detect_active_model_label()
            },
            skill_targets,
            skill_modal: None,
            theme_modal: None,
            question: None,
            question_queue: VecDeque::new(),
            roles,
            role_sel: 0,
            roles_detail_focus: false,
            roles_detail_scroll: 0,
            role_draft: None,
            template_picker: None,
            import_modal: None,
            confirm_delete: None,
            role_idx: 0,
            backend_idx,
            perm_idx: 0,
            permission_path: None,
            remembered_perm_idx: 0,
            worktree_enabled: false,
            chain: TextInput::default(),
            model: TextInput::default(),
            cwd: TextInput::new(&cwd),
            files: TextInput::default(),
            file_picker: None,
            slash_menu: None,
            backend_picker: None,
            session_picker: None,
            diff_modal: None,
            ide_context: None,
            memory_mode: MemoryMode::Thread,
            memory_mode_path: None,
            claude_home: if cfg!(test) {
                None
            } else {
                crate::config::home_dir()
            },
            claude_cache: RefCell::new(None),
            thread: FreemuxThread::new(if cwd.is_empty() {
                None
            } else {
                Some(cwd.clone())
            }),
            session: TextInput::default(),
            prompt: TextArea::default(),
            last_prompt: String::new(),
            last_worktree_path: None,
            run_focus: RunFocus::Field(FieldId::Prompt),
            run_options_open: if cfg!(test) {
                false
            } else {
                super::theme::load_saved_run_options_open().unwrap_or(false)
            },
            active: None,
            activity: Vec::new(),
            activity_back: 0,
            result: None,
            result_prompt: String::new(),
            result_scroll: 0,
            chat_turns: Vec::new(),
            result_cache: ResultRenderCache::default(),
            partial_out: String::new(),
            partial_err: String::new(),
            run_tx,
            cancel_tx: None,
            esc_interrupt_at: None,
            session_load_seq: 0,
            diff_scan_seq: 0,
            finished_worktrees: Vec::new(),
            history: Vec::new(),
            history_sel: 0,
            history_detail_focus: false,
            history_detail_scroll: 0,
            diff_cache: ScrollLinesCache::default(),
            history_cache: ScrollLinesCache::default(),
            session_preview_cache: ScrollLinesCache::default(),
            status: None,
            hits: HitAreas::default(),
            screen: ScreenBuffer::default(),
            selection: None,
            last_copied_text: None,
        };
        if !cfg!(test)
            && let Some(path) = super::theme::permission_file_path()
        {
            app.restore_permission(path);
        }
        if !cfg!(test)
            && let Some(path) = super::theme::memory_mode_file_path()
        {
            app.restore_memory_mode(path);
        }
        app
    }

    /// Load the remembered memory mode and keep saving later changes there.
    pub fn restore_memory_mode(&mut self, path: PathBuf) {
        if let Some(mode) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| MemoryMode::from_slug(&raw))
        {
            self.memory_mode = mode;
        }
        self.memory_mode_path = Some(path);
    }

    /// Only the user's own choice is saved; errors are ignored like for the theme.
    pub(in crate::tui::app) fn remember_memory_mode(&self) {
        if let Some(path) = &self.memory_mode_path {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(path, format!("{}\n", self.memory_mode.slug()));
        }
    }

    /// Load the remembered permission choice and keep saving later changes there.
    pub fn restore_permission(&mut self, path: PathBuf) {
        self.remembered_perm_idx = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| parse_permission(&raw))
            .and_then(|p| PERMISSIONS.iter().position(|x| *x == p))
            .map(|i| i + 1)
            .unwrap_or(0);
        self.perm_idx = self.remembered_perm_idx;
        self.permission_path = Some(path);
    }

    /// Save the choice the user just made; errors are ignored like for the theme.
    pub(in crate::tui::app) fn remember_permission(&mut self) {
        self.remembered_perm_idx = self.perm_idx;
        if let Some(path) = &self.permission_path {
            let value = self
                .permission_choice()
                .map(|p| p.to_string())
                .unwrap_or_else(|| "default".to_string());
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(path, format!("{value}\n"));
        }
    }

    /// Permission a run would get: the explicit choice, else the role's, else the config default.
    pub fn effective_permission(&self) -> PermissionMode {
        self.permission_choice()
            .or_else(|| {
                self.role_idx
                    .checked_sub(1)
                    .and_then(|i| self.roles.get(i))
                    .and_then(|(_, role)| role.permission)
            })
            .unwrap_or(self.cfg.defaults.permission)
    }

    /// Apply IDE session context or Cwd override supplied via CLI `freemux attach`.
    pub fn apply_startup_attach(&mut self, attach: StartupAttach) {
        if let Some(cwd) = attach.cwd {
            self.cwd.set_value(&cwd.to_string_lossy());
        }
        if !attach.context_file.as_os_str().is_empty() {
            let label = if attach.ide_label.is_empty() {
                "IDE".to_string()
            } else {
                attach.ide_label.clone()
            };
            let mode_label = if attach.mode_label.is_empty() {
                ContextMode::ChatOnly.label().to_string()
            } else {
                attach.mode_label
            };
            let size_bytes = std::fs::metadata(&attach.context_file)
                .map(|m| m.len())
                .unwrap_or(0);
            if let Ok(markdown) = std::fs::read_to_string(&attach.context_file) {
                self.thread.attach_base_session(ImportedSessionSnapshot {
                    ide_label: label.clone(),
                    short_id: attach.short_id.clone(),
                    title: attach.title.clone(),
                    mode_label: mode_label.clone(),
                    markdown,
                });
                self.invalidate_result_cache();
            }
            self.ide_context = Some(AttachedIdeContext {
                ide_label: label.clone(),
                short_id: attach.short_id.clone(),
                title: attach.title,
                mode_label: mode_label.clone(),
                context_path: attach.context_file,
                size_bytes,
            });
            self.set_status(
                format!(
                    "Attached {label} session {} ({mode_label} · {} · {} · fused into memory).",
                    attach.short_id,
                    format_size_kb(size_bytes),
                    format_approx_tokens(size_bytes),
                ),
                MsgKind::Ok,
            );
        }
        self.tab = Tab::Run;
        self.run_focus = RunFocus::Field(FieldId::Prompt);
    }

    /// Re-apply saved terminal transparency/wallpaper on startup and apply `--wallpaper` override.
    pub fn apply_startup_terminal_appearance(&mut self, cli_override: Option<&str>) {
        if !cfg!(test) && self.transparency > 0 {
            let _ = super::transparency::apply(self.transparency);
        }
        self.apply_startup_wallpaper(cli_override);
    }

    /// Apply `--wallpaper` CLI override or re-apply saved wallpaper on startup.
    pub fn apply_startup_wallpaper(&mut self, cli_override: Option<&str>) {
        if let Some(raw) = cli_override {
            match wallpaper::resolve_wallpaper_input(raw, &self.effective_cwd()) {
                Ok(resolved) => {
                    self.wallpaper.path = resolved;
                    let outcome = if cfg!(test) {
                        super::transparency::Outcome::Manual
                    } else {
                        wallpaper::save(&self.wallpaper);
                        wallpaper::apply(&self.wallpaper)
                    };
                    let msg = wallpaper::status_from_outcome(&self.wallpaper, &outcome);
                    let kind = if self.wallpaper.is_active() {
                        MsgKind::Ok
                    } else {
                        MsgKind::Info
                    };
                    self.set_status(msg, kind);
                }
                Err(err) => {
                    self.set_status(format!("Wallpaper error: {err}"), MsgKind::Error);
                }
            }
        } else if !cfg!(test) && self.wallpaper.is_active() {
            let _ = wallpaper::apply(&self.wallpaper);
        }
    }

    // ----- selector helpers -------------------------------------------------

    pub fn role_options(&self) -> Vec<String> {
        let mut opts = vec!["(none)".to_string()];
        opts.extend(self.roles.iter().map(|(name, _)| name.clone()));
        opts
    }

    pub fn backend_options(&self) -> Vec<String> {
        let mut opts = vec!["(from role)".to_string()];
        opts.extend(BackendKind::all().iter().map(|b| b.to_string()));
        opts
    }

    pub fn perm_options(&self) -> Vec<String> {
        let mut opts = vec!["(default)".to_string()];
        opts.extend(PERMISSIONS.iter().map(|p| p.to_string()));
        opts
    }

    pub fn role_name(&self) -> Option<String> {
        self.role_idx
            .checked_sub(1)
            .and_then(|i| self.roles.get(i))
            .map(|(name, _)| name.clone())
    }

    pub fn backend_choice(&self) -> Option<BackendKind> {
        self.backend_idx
            .checked_sub(1)
            .and_then(|i| BackendKind::all().get(i).copied())
    }

    /// Working directory a run would use: the form's, else the process's.
    pub fn run_cwd(&self) -> String {
        let cwd = self.cwd.value();
        if cwd.trim().is_empty() {
            std::env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| ".".to_string())
        } else {
            cwd.trim().to_string()
        }
    }

    /// A chain may visit any backend, so it carries everything.
    pub(in crate::tui::app) fn claude_include(&self) -> Include {
        if !self.chain.value().trim().is_empty() {
            return Include::ALL;
        }
        let role = self
            .role_idx
            .checked_sub(1)
            .and_then(|i| self.roles.get(i))
            .map(|(_, role)| role);
        let mut backends: Vec<BackendKind> = self.effective_backend().into_iter().collect();
        backends.extend(fallback_for(&self.cfg, role, &[]));
        Include::for_run(&backends, self.worktree_enabled)
    }

    /// Project mode leaves Claude's memory out when `claude` is the only backend: it loads it.
    pub fn claude_reads_own_memory(&self) -> bool {
        !self.claude_include().memory
    }

    /// One activity line naming what this run carries besides the prompt.
    pub(in crate::tui::app) fn attached_summary(
        &self,
        claude: &ClaudeContext,
        file_attached: bool,
        cwd: &Path,
    ) -> Option<String> {
        let project = self.memory_mode == MemoryMode::ThreadAndProject;
        let mut parts = Vec::new();
        if file_attached {
            if project && memory::project_memory_path(cwd).is_file() {
                parts.push("notes (.freemux/memory.md)".to_string());
            }
            if claude.claude_md.is_some() {
                parts.push("CLAUDE.md".to_string());
            }
            match claude.notes.len() {
                0 => {}
                1 => parts.push("Claude memory (1 file)".to_string()),
                n => parts.push(format!("Claude memory ({n} files)")),
            }
            if let Some(base) = &self.thread.base_session {
                parts.push(format!("{} session", base.mode_label));
            }
            let turns = self
                .thread
                .turns
                .iter()
                .filter(|t| t.status == "success")
                .count();
            if turns > 0 {
                parts.push(format!("{turns} thread turn(s)"));
            }
        }
        let own = (project && self.claude_reads_own_memory()).then(|| {
            if self.claude_include().claude_md {
                "claude loads its own memory"
            } else {
                "claude loads its own CLAUDE.md and memory"
            }
        });
        match (parts.is_empty(), own) {
            (true, None) => None,
            (true, Some(own)) => Some(format!("memory: {own}")),
            (false, own) => {
                parts.extend(own.map(str::to_string));
                Some(format!("memory attached: {}", parts.join(" · ")))
            }
        }
    }

    /// What the next run would attach, read from disk now.
    pub(in crate::tui::app) fn read_claude_context(&self) -> ClaudeContext {
        match &self.claude_home {
            Some(home) if self.memory_mode == MemoryMode::ThreadAndProject => {
                let cwd = self.run_cwd();
                claude_context::collect(home, Path::new(&cwd), self.claude_include())
            }
            _ => ClaudeContext::default(),
        }
    }

    /// The same for the Memory row, which asks on every frame.
    pub fn claude_context_preview(&self) -> ClaudeContext {
        if self.claude_home.is_none() || self.memory_mode != MemoryMode::ThreadAndProject {
            return ClaudeContext::default();
        }
        let (cwd, include) = (self.run_cwd(), self.claude_include());
        if let Some((at, c, i, context)) = self.claude_cache.borrow().as_ref()
            && *c == cwd
            && *i == include
            && at.elapsed() < CLAUDE_RESCAN
        {
            return context.clone();
        }
        let context = self.read_claude_context();
        *self.claude_cache.borrow_mut() = Some((Instant::now(), cwd, include, context.clone()));
        context
    }

    pub fn permission_choice(&self) -> Option<PermissionMode> {
        self.perm_idx
            .checked_sub(1)
            .and_then(|i| PERMISSIONS.get(i).copied())
    }

    /// Backend that would actually run: explicit choice, else the role's backend.
    pub fn effective_backend(&self) -> Option<BackendKind> {
        self.backend_choice().or_else(|| {
            self.role_idx
                .checked_sub(1)
                .and_then(|i| self.roles.get(i))
                .map(|(_, role)| role.backend)
        })
    }

    /// Context-aware dimmed placeholder shown in the empty `Chain` input row.
    pub fn chain_placeholder(&self) -> String {
        if let Some((first_name, _)) = self.cfg.pipelines.iter().next() {
            format!("(off · {first_name} or a->b)")
        } else {
            "(off · e.g. deepseek->opencode)".to_string()
        }
    }

    /// Context-aware dimmed placeholder shown in the empty `Model` input row.
    pub fn model_placeholder(&self) -> String {
        if let Some((_, role)) = self.role_idx.checked_sub(1).and_then(|i| self.roles.get(i))
            && let Some(ref role_model) = role.model
            && !role_model.trim().is_empty()
        {
            return format!("(role · {role_model})");
        }
        if self.effective_backend() == Some(BackendKind::Deepseek)
            && let Some(ref detected) = self.deepseek_default_model
        {
            return format!("(auto · {detected})");
        }
        "(auto · CLI default)".to_string()
    }

    pub(in crate::tui::app) fn selector_len(&self, field: FieldId) -> usize {
        match field {
            FieldId::Role => self.roles.len() + 1,
            FieldId::Backend => BackendKind::all().len() + 1,
            FieldId::Permission => PERMISSIONS.len() + 1,
            FieldId::Worktree => 2,
            FieldId::Memory => MemoryMode::ALL.len(),
            _ => 1,
        }
    }

    pub(in crate::tui::app) fn selector_index(&self, field: FieldId) -> usize {
        match field {
            FieldId::Role => self.role_idx,
            FieldId::Backend => self.backend_idx,
            FieldId::Permission => self.perm_idx,
            FieldId::Worktree => usize::from(self.worktree_enabled),
            FieldId::Memory => self.memory_mode.to_index(),
            _ => 0,
        }
    }

    pub(in crate::tui::app) fn set_selector_index(&mut self, field: FieldId, idx: usize) {
        match field {
            FieldId::Role => {
                self.role_idx = idx;
                // A role brings its own permission; the remembered one must not widen it.
                if self.perm_idx == self.remembered_perm_idx || idx == 0 {
                    self.perm_idx = if idx == 0 {
                        self.remembered_perm_idx
                    } else {
                        0
                    };
                }
            }
            FieldId::Backend => self.backend_idx = idx,
            FieldId::Permission => {
                self.perm_idx = idx;
                if self.role_idx == 0 {
                    self.remember_permission();
                }
            }
            FieldId::Worktree => self.worktree_enabled = idx != 0,
            FieldId::Memory => {
                self.memory_mode = MemoryMode::from_index(idx);
                self.remember_memory_mode();
            }
            _ => {}
        }
    }

    pub(in crate::tui::app) fn cycle_selector(&mut self, field: FieldId, delta: i32) {
        let total = self.selector_len(field) as i32;
        if total <= 1 {
            return;
        }
        let current = self.selector_index(field) as i32;
        let next = (current + delta).rem_euclid(total);
        self.set_selector_index(field, next as usize);
    }

    pub(in crate::tui::app) fn text_field_mut(&mut self, field: FieldId) -> Option<&mut TextInput> {
        match field {
            FieldId::Chain => Some(&mut self.chain),
            FieldId::Model => Some(&mut self.model),
            FieldId::Cwd => Some(&mut self.cwd),
            FieldId::Files => Some(&mut self.files),
            FieldId::Session => Some(&mut self.session),
            _ => None,
        }
    }

    // ----- status / log -----------------------------------------------------

    pub fn set_status(&mut self, text: impl Into<String>, kind: MsgKind) {
        self.status = Some(StatusMsg {
            text: text.into(),
            kind,
        });
    }

    pub fn push_activity(&mut self, kind: ActivityKind, text: impl Into<String>) {
        self.activity.push(ActivityLine {
            kind,
            text: text.into(),
        });
        if self.activity.len() > MAX_ACTIVITY_LINES {
            let overflow = self.activity.len() - MAX_ACTIVITY_LINES;
            self.activity.drain(..overflow);
        }
    }

    /// Remember the new mascot size and say what happened.
    pub(in crate::tui::app) fn mascot_size_changed(&mut self) {
        let name = self.mascot.size().name();
        if !cfg!(test) {
            super::theme::save_mascot_size(name);
        }
        let note = if self.mascot.size_fits() {
            ""
        } else {
            " (needs a taller terminal)"
        };
        self.set_status(format!("Mascot: {name}{note}"), MsgKind::Info);
    }

    pub fn on_tick(&mut self) {
        self.tick = self.tick.wrapping_add(1);
        self.mascot.on_tick();
        if self
            .esc_interrupt_at
            .is_some_and(|t| t.elapsed() > ESC_INTERRUPT_WINDOW)
        {
            self.esc_interrupt_at = None;
        }
    }

    /// True while a second `Esc` press within the confirmation window will interrupt the active run.
    pub fn is_esc_interrupt_armed(&self) -> bool {
        self.active.is_some()
            && self
                .esc_interrupt_at
                .is_some_and(|t| t.elapsed() <= ESC_INTERRUPT_WINDOW)
    }

    /// Toggle the left-hand Run Options drawer (`F5` / `Ctrl+P` / click pill).
    pub fn toggle_run_options(&mut self) {
        self.run_options_open = !self.run_options_open;
        if !cfg!(test) {
            super::theme::save_run_options_open(self.run_options_open);
        }
        if self.run_options_open {
            if self.run_focus == RunFocus::Field(FieldId::Prompt) {
                self.run_focus = RunFocus::Field(FieldId::Backend);
            }
            self.set_status(
                "Run Options opened — Tab/↑↓ fields, ←→ cycle, F5/Esc close.",
                MsgKind::Info,
            );
        } else {
            if matches!(self.run_focus, RunFocus::Field(f) if f != FieldId::Prompt) {
                self.run_focus = RunFocus::Field(FieldId::Prompt);
            }
            self.set_status(
                "Run Options hidden — press F5 or Ctrl+P anytime to reopen.",
                MsgKind::Info,
            );
        }
    }

    pub(in crate::tui::app) fn invalidate_result_cache(&mut self) {
        self.result_cache.rev = self.result_cache.rev.wrapping_add(1);
    }

    pub(in crate::tui::app) fn sync_chat_turns_from_thread(&mut self) {
        self.chat_turns = self
            .thread
            .turns
            .iter()
            .map(|t| ChatTurn {
                prompt: t.prompt.clone(),
                backend: t.backend.clone(),
                model: t.model.clone(),
                status: t.status.clone(),
                elapsed_ms: None,
                session_id: None,
                fallback_from: None,
                attempt_failures: Vec::new(),
                worktree_summary: None,
                result: t.result.clone(),
            })
            .collect();
        self.invalidate_result_cache();
    }

    pub(in crate::tui::app) fn has_local_esc_target(&self) -> bool {
        if self.backend_picker.is_some() {
            return true;
        }
        match self.tab {
            Tab::Run => {
                self.file_picker.is_some()
                    || self.slash_menu.is_some()
                    || (self.run_options_open
                        && matches!(self.run_focus, RunFocus::Field(f) if f != FieldId::Prompt))
            }
            Tab::Roles => {
                self.role_draft.is_some()
                    || self.template_picker.is_some()
                    || self.import_modal.is_some()
                    || self.confirm_delete.is_some()
            }
            Tab::Backends | Tab::History => false,
        }
    }

    pub(in crate::tui::app) fn handle_active_run_esc(&mut self) {
        let Some(active) = self.active.as_ref() else {
            self.esc_interrupt_at = None;
            return;
        };
        if active.cancel_requested {
            self.esc_interrupt_at = None;
            self.set_status("Already cancelling run…", MsgKind::Warn);
            return;
        }
        if self
            .esc_interrupt_at
            .is_some_and(|t| t.elapsed() <= ESC_INTERRUPT_WINDOW)
        {
            self.esc_interrupt_at = None;
            self.request_cancel();
        } else {
            self.esc_interrupt_at = Some(Instant::now());
            self.set_status(
                "Press Esc again to interrupt run (or Ctrl+X)",
                MsgKind::Warn,
            );
        }
    }

    /// `F10` / `Shift+F10`: step the see-through level, save and apply it.
    pub(in crate::tui::app) fn change_transparency(&mut self, forward: bool) {
        use super::transparency::{self, Outcome};

        self.transparency = transparency::step(self.transparency, forward);
        let level = self.transparency;
        // Tests never touch the user's files.
        let outcome = if cfg!(test) {
            Outcome::Manual
        } else {
            transparency::save(level);
            transparency::apply(level)
        };
        let (text, kind) = match outcome {
            Outcome::Applied => {
                let text = if level == 0 {
                    "Transparency 0% (terminal opacity restored)".to_string()
                } else if self.keep_terminal_on_exit {
                    format!("Transparency {level}% (permanent in terminal · F12 to change)")
                } else {
                    format!("Transparency {level}% (fmx only · restores on exit · F12 to keep)")
                };
                (text, MsgKind::Ok)
            }
            Outcome::Manual => (
                format!("Transparency {level}% — set the opacity in your terminal."),
                MsgKind::Info,
            ),
            Outcome::Failed(err) => (
                format!("Transparency {level}% — opacity not written: {err}"),
                MsgKind::Warn,
            ),
        };
        self.set_status(text, kind);
    }

    /// Open the live-preview theme picker (does not persist until `Enter`).
    pub fn open_theme_modal(&mut self) {
        let selected = ThemeKind::ALL
            .iter()
            .position(|&t| t == self.theme)
            .unwrap_or(0);
        self.theme_modal = Some(ThemeModal {
            original: self.theme,
            selected,
            list_scroll: 0,
        });
        self.set_status(
            format!(
                "Theme picker ({}) — ↑↓/F7 preview, Enter save, Esc revert.",
                self.theme.display_name()
            ),
            MsgKind::Info,
        );
    }

    /// Move selection inside the open theme picker and apply live preview without saving.
    pub(in crate::tui::app) fn step_theme_modal(&mut self, delta: i32) {
        let Some(modal) = self.theme_modal.as_mut() else {
            return;
        };
        let len = ThemeKind::ALL.len() as i32;
        let next = (modal.selected as i32 + delta).rem_euclid(len) as usize;
        modal.selected = next;
        let preview = ThemeKind::ALL[next];
        self.theme = preview;
        self.set_status(
            format!(
                "Preview: {} ({}/{}) — Enter to save, Esc to revert.",
                preview.display_name(),
                next + 1,
                ThemeKind::ALL.len()
            ),
            MsgKind::Info,
        );
    }

    pub(in crate::tui::app) fn select_theme_modal_index(&mut self, idx: usize) {
        if idx >= ThemeKind::ALL.len() {
            return;
        }
        if let Some(modal) = self.theme_modal.as_mut() {
            modal.selected = idx;
            let preview = ThemeKind::ALL[idx];
            self.theme = preview;
            self.set_status(
                format!(
                    "Preview: {} ({}/{}) — Enter to save, Esc to revert.",
                    preview.display_name(),
                    idx + 1,
                    ThemeKind::ALL.len()
                ),
                MsgKind::Info,
            );
        }
    }

    pub(in crate::tui::app) fn commit_theme_modal(&mut self) {
        if let Some(modal) = self.theme_modal.take() {
            let chosen = ThemeKind::ALL[modal.selected];
            self.theme = chosen;
            if !cfg!(test) {
                super::theme::save_theme(chosen);
            }
            self.set_status(
                format!(
                    "Theme saved: {} ({}/{}).",
                    chosen.display_name(),
                    chosen.index_1_based(),
                    ThemeKind::ALL.len()
                ),
                MsgKind::Ok,
            );
        }
    }

    pub(in crate::tui::app) fn cancel_theme_modal(&mut self) {
        if let Some(modal) = self.theme_modal.take() {
            self.theme = modal.original;
            self.set_status(
                format!("Theme unchanged: {}.", modal.original.display_name()),
                MsgKind::Info,
            );
        }
    }

    pub(in crate::tui::app) fn handle_theme_modal_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Enter => self.commit_theme_modal(),
            KeyCode::Esc | KeyCode::Char('q') => self.cancel_theme_modal(),
            KeyCode::Up | KeyCode::Char('k') => self.step_theme_modal(-1),
            KeyCode::Down | KeyCode::Char('j') => self.step_theme_modal(1),
            KeyCode::Home => self.select_theme_modal_index(0),
            KeyCode::End => self.select_theme_modal_index(ThemeKind::ALL.len() - 1),
            KeyCode::F(7) if shift => self.step_theme_modal(-1),
            KeyCode::F(7) => self.step_theme_modal(1),
            KeyCode::Char('t' | 'T') if ctrl => self.step_theme_modal(1),
            _ => {}
        }
    }

    pub fn quit(&mut self) {
        if let Some(tx) = &self.cancel_tx {
            let _ = tx.send(true);
        }
        self.should_quit = true;
    }
}
