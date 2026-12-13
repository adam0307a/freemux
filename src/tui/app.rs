//! TUI application state, key handling and subagent run orchestration.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::mascot::{Mascot, Reaction, Size};
use super::project::{Project, project_of};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;
use tokio::sync::{mpsc, watch};

use crate::backends::{
    BackendInfo, BackendKind, PermissionMode, RunResult, detect_all_backends, execute_backend,
    is_image_path,
};
use crate::claude_context::{self, ClaudeContext, Include};
use crate::config::{AgentRoleConfig, AppConfig};
use crate::mcp::server::{RunAgentArgs, fallback_for, resolve_run_request};
use crate::memory::{self, FreemuxThread, ImportedSessionSnapshot, MemoryMode};
use crate::process::ProcessEvent;
use crate::roles::parse_permission;
use crate::roles::{
    ImportedRole, RoleTemplate, builtin_templates, load_roles_from_path, unique_role_name,
};
use crate::sessions::{
    ContextMode, IdeKind, IdeSession, discover_per_source_each, export_session_context,
    extract_clean_markdown, format_approx_tokens, format_size_kb, sort_newest_first,
};
use crate::skills::{
    SkillInstallStatus, SkillTargetInfo, SkillTargetKind, discover_all_skill_targets,
    install_skill_to, remove_skill_at, status_for_path,
};
use crate::worktree::{self, WorktreeDiff};

use super::StartupAttach;

use super::activity::{ActivityKind, summarize_stderr_line, summarize_stdout_line};
use super::question::{QuestionOutcome, QuestionPanel};
use crate::question::{QuestionAsk, QuestionReply, QuestionSink};
use super::text::{TextArea, TextInput};
use super::theme::ThemeKind;

const MAX_ACTIVITY_LINES: usize = 1000;
const ESC_INTERRUPT_WINDOW: Duration = Duration::from_millis(1500);
const CLAUDE_RESCAN: Duration = Duration::from_secs(2);
/// When it was read, for which cwd and sources, and what was found.
type ClaudeCache = (Instant, String, Include, ClaudeContext);
const PERMISSIONS: [PermissionMode; 3] = [
    PermissionMode::ReadOnly,
    PermissionMode::SafeEdit,
    PermissionMode::Yolo,
];
const ISOLATE_OPTIONS: [&str; 3] = ["(default)", "true", "false"];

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

    fn step(self, delta: i32) -> Self {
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

    fn text_field_mut(&mut self, field: RoleField) -> Option<&mut TextInput> {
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

    fn selector_len(field: RoleField) -> usize {
        match field {
            RoleField::Backend => BackendKind::all().len(),
            RoleField::Permission => PERMISSIONS.len() + 1,
            RoleField::Isolate => ISOLATE_OPTIONS.len(),
            _ => 1,
        }
    }

    fn selector_index(&self, field: RoleField) -> usize {
        match field {
            RoleField::Backend => self.backend_idx,
            RoleField::Permission => self.perm_idx,
            RoleField::Isolate => self.isolate_idx,
            _ => 0,
        }
    }

    fn cycle_selector(&mut self, field: RoleField, delta: i32) {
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
pub enum RunFocus {
    Field(FieldId),
    Activity,
    Result,
}

impl RunFocus {
    fn stops() -> [RunFocus; 14] {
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

/// Good enough for picking a tip; a v4 UUID spares a dependency on `rand`.
fn random_number() -> usize {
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
    Finished(Result<RunResult, String>),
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

/// Longest Full history preview drawn. A whole session can run to megabytes and every frame
/// walks the preview; attaching still writes all of it.
const PREVIEW_MAX_CHARS: usize = 200_000;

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
    fn row_of(&self, ide: IdeKind, id: &str) -> Option<usize> {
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
            rows.push(ListRow::Project { label, count: chunk.len() });
            rows.extend((start..start + chunk.len()).map(ListRow::Session));
            start += chunk.len();
        }
        rows
    }

    /// Line of the selected session in [`Self::list_rows`].
    fn selected_line(&self) -> usize {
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
        self.selected = held.and_then(|(ide, id)| self.row_of(ide, &id)).unwrap_or(0);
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
    fn matching_rows(&self) -> Vec<usize> {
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

/// Interactive modal for reviewing, applying, or discarding an isolated git worktree diff.
#[derive(Debug, Clone)]
pub struct DiffModal {
    pub diff: WorktreeDiff,
    pub scroll: usize,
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
            let to_x = if row == end.1 { end.0.min(max_x) } else { max_x };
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
    pub roles_detail: Option<Rect>,
    pub history_detail: Option<Rect>,
    pub session_list: Option<Rect>,
    pub session_preview: Option<Rect>,
    pub file_picker: Option<Rect>,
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

    // Live run state.
    pub active: Option<ActiveRun>,
    pub activity: Vec<ActivityLine>,
    pub activity_back: usize,
    pub result: Option<RunResult>,
    pub result_prompt: String,
    pub result_scroll: usize,
    partial_out: String,
    partial_err: String,
    run_tx: mpsc::UnboundedSender<RunEvent>,
    cancel_tx: Option<watch::Sender<bool>>,
    esc_interrupt_at: Option<Instant>,
    /// Monotonic id of the latest background `Ctrl+G` session scan.
    session_load_seq: u64,

    pub history: Vec<HistoryEntry>,
    pub history_sel: usize,
    pub history_detail_focus: bool,
    pub history_detail_scroll: usize,

    pub status: Option<StatusMsg>,
    pub hits: HitAreas,
    pub screen: ScreenBuffer,
    pub selection: Option<MouseSelection>,
    pub last_copied_text: Option<String>,
}

impl App {
    pub fn new(cfg: AppConfig, run_tx: mpsc::UnboundedSender<RunEvent>) -> Self {
        let backends = detect_all_backends();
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
            tab: Tab::Backends,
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
            deepseek_default_model: crate::backends::deepseek::detect_active_model_label(),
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
            thread: FreemuxThread::new(if cwd.is_empty() { None } else { Some(cwd.clone()) }),
            session: TextInput::default(),
            prompt: TextArea::default(),
            last_prompt: String::new(),
            last_worktree_path: None,
            run_focus: RunFocus::Field(FieldId::Prompt),
            active: None,
            activity: Vec::new(),
            activity_back: 0,
            result: None,
            result_prompt: String::new(),
            result_scroll: 0,
            partial_out: String::new(),
            partial_err: String::new(),
            run_tx,
            cancel_tx: None,
            esc_interrupt_at: None,
            session_load_seq: 0,
            history: Vec::new(),
            history_sel: 0,
            history_detail_focus: false,
            history_detail_scroll: 0,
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
    fn remember_memory_mode(&self) {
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
    fn remember_permission(&mut self) {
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
    fn claude_include(&self) -> Include {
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
    fn attached_summary(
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
            let turns = self.thread.turns.iter().filter(|t| t.status == "success").count();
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
    fn read_claude_context(&self) -> ClaudeContext {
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
        if let Some((_, role)) = self
            .role_idx
            .checked_sub(1)
            .and_then(|i| self.roles.get(i))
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

    fn selector_len(&self, field: FieldId) -> usize {
        match field {
            FieldId::Role => self.roles.len() + 1,
            FieldId::Backend => BackendKind::all().len() + 1,
            FieldId::Permission => PERMISSIONS.len() + 1,
            FieldId::Worktree => 2,
            FieldId::Memory => MemoryMode::ALL.len(),
            _ => 1,
        }
    }

    fn selector_index(&self, field: FieldId) -> usize {
        match field {
            FieldId::Role => self.role_idx,
            FieldId::Backend => self.backend_idx,
            FieldId::Permission => self.perm_idx,
            FieldId::Worktree => usize::from(self.worktree_enabled),
            FieldId::Memory => self.memory_mode.to_index(),
            _ => 0,
        }
    }

    fn set_selector_index(&mut self, field: FieldId, idx: usize) {
        match field {
            FieldId::Role => {
                self.role_idx = idx;
                // A role brings its own permission; the remembered one must not widen it.
                if self.perm_idx == self.remembered_perm_idx || idx == 0 {
                    self.perm_idx = if idx == 0 { self.remembered_perm_idx } else { 0 };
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

    fn cycle_selector(&mut self, field: FieldId, delta: i32) {
        let total = self.selector_len(field) as i32;
        if total <= 1 {
            return;
        }
        let current = self.selector_index(field) as i32;
        let next = (current + delta).rem_euclid(total);
        self.set_selector_index(field, next as usize);
    }

    fn text_field_mut(&mut self, field: FieldId) -> Option<&mut TextInput> {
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
    fn mascot_size_changed(&mut self) {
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

    fn has_local_esc_target(&self) -> bool {
        match self.tab {
            Tab::Run => self.file_picker.is_some(),
            Tab::Roles => {
                self.role_draft.is_some()
                    || self.template_picker.is_some()
                    || self.import_modal.is_some()
                    || self.confirm_delete.is_some()
            }
            Tab::Backends | Tab::History => false,
        }
    }

    fn handle_active_run_esc(&mut self) {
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
    fn change_transparency(&mut self, forward: bool) {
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
            Outcome::Applied => (format!("Transparency {level}%"), MsgKind::Ok),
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
    fn step_theme_modal(&mut self, delta: i32) {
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

    fn select_theme_modal_index(&mut self, idx: usize) {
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

    fn commit_theme_modal(&mut self) {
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

    fn cancel_theme_modal(&mut self) {
        if let Some(modal) = self.theme_modal.take() {
            self.theme = modal.original;
            self.set_status(
                format!("Theme unchanged: {}.", modal.original.display_name()),
                MsgKind::Info,
            );
        }
    }

    fn handle_theme_modal_key(&mut self, key: KeyEvent) {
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

    // ----- input ------------------------------------------------------------

    pub fn handle_event(&mut self, event: Event) {
        match event {
            Event::Key(key)
                if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) =>
            {
                self.handle_key(key)
            }
            Event::Paste(text) => self.handle_paste(&text),
            Event::Mouse(mouse) => self.handle_mouse(mouse),
            _ => {}
        }
    }

    /// Handle every event the terminal had queued at the same moment.
    ///
    /// The Windows console never reports a bracketed paste: pasted text
    /// arrives as one key press per character, so a Tab in it moves focus to
    /// the next field and a newline starts a run. No one types several keys
    /// within the same instant, so a burst made only of typable keys that
    /// carries a Tab or a newline is a paste, and the focused text field
    /// takes it whole.
    pub fn handle_event_burst(&mut self, events: Vec<Event>) {
        if let Some(text) = paste_text_from_key_burst(&events)
            && self.accepts_paste()
        {
            self.handle_paste(&text);
            return;
        }
        for event in events {
            self.handle_event(event);
        }
    }

    /// Whether `handle_paste` would put text into the focused field.
    fn accepts_paste(&self) -> bool {
        if let Some(panel) = self.question.as_ref() {
            return panel.editing;
        }
        if self.theme_modal.is_some() || self.skill_modal.is_some() || self.diff_modal.is_some() {
            return false;
        }
        if self.session_picker.is_some() {
            return true;
        }
        match self.tab {
            Tab::Roles => {
                if let Some(draft) = self.role_draft.as_ref() {
                    draft.focus == RoleField::SystemPrompt
                        || draft.text_field(draft.focus).is_some()
                } else {
                    self.import_modal
                        .as_ref()
                        .is_some_and(|m| m.focus == ImportFocus::Path)
                }
            }
            Tab::Run => matches!(
                self.run_focus,
                RunFocus::Field(
                    FieldId::Prompt
                        | FieldId::Chain
                        | FieldId::Model
                        | FieldId::Cwd
                        | FieldId::Files
                        | FieldId::Session
                )
            ),
            _ => false,
        }
    }

    pub fn handle_paste(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        // Text widgets count one column per char and the renderer drops
        // control chars, so a raw Tab would hide text and shift the cursor.
        let expanded;
        let text = if text.contains('\t') {
            expanded = text.replace('\t', "    ");
            expanded.as_str()
        } else {
            text
        };
        if let Some(panel) = self.question.as_mut() {
            panel.paste(text);
            return;
        }
        if let Some(picker) = self.session_picker.as_mut() {
            picker.search.insert_str(text);
            picker.rebuild_filtered();
            return;
        }
        match self.tab {
            Tab::Roles => {
                if let Some(draft) = self.role_draft.as_mut() {
                    let field = draft.focus;
                    if field == RoleField::SystemPrompt {
                        draft.system_prompt.insert_str(text);
                    } else if let Some(input) = draft.text_field_mut(field) {
                        input.insert_str(text);
                    }
                } else if let Some(modal) = self.import_modal.as_mut()
                    && modal.focus == ImportFocus::Path
                {
                    modal.path.insert_str(text);
                }
            }
            Tab::Run => {
                if let RunFocus::Field(field) = self.run_focus {
                    if matches!(field, FieldId::Prompt | FieldId::Files) {
                        let cwd = self.effective_cwd();
                        let dropped = extract_dropped_file_paths(text, &cwd);
                        if !dropped.is_empty() {
                            self.attach_files(&dropped);
                            self.file_picker = None;
                            return;
                        }
                    }
                    if field == FieldId::Prompt {
                        self.prompt.insert_str(text);
                        self.sync_file_picker();
                    } else if let Some(input) = self.text_field_mut(field) {
                        input.insert_str(text);
                        if field == FieldId::Files {
                            self.sync_file_picker();
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn clear_active_selection(&mut self) {
        if let Some(draft) = self.role_draft.as_mut() {
            draft.system_prompt.clear_selection();
            if let Some(input) = draft.text_field_mut(draft.focus) {
                input.clear_selection();
            }
        }
        if let Some(modal) = self.import_modal.as_mut() {
            modal.path.clear_selection();
        }
        self.prompt.clear_selection();
        if let RunFocus::Field(field) = self.run_focus
            && let Some(input) = self.text_field_mut(field)
        {
            input.clear_selection();
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        self.selection = None;
        if key.code != KeyCode::Esc {
            self.esc_interrupt_at = None;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        // On Windows international/Turkish keyboards, AltGr sends CONTROL | ALT
        // along with a printable character (such as `@`, `\`, `[`, `]`, `{`, `}`).
        let is_altgr_char = ctrl && alt && matches!(key.code, KeyCode::Char(c) if !c.is_control());

        // An open question owns the keyboard; only quit/cancel shortcuts get through.
        if self.question.is_some()
            && !(ctrl
                && !alt
                && matches!(
                    key.code,
                    KeyCode::Char('q' | 'Q' | 'c' | 'C' | 'x' | 'X')
                ))
        {
            self.handle_question_key(key);
            return;
        }

        if ctrl && !alt {
            match key.code {
                KeyCode::Char('q') | KeyCode::Char('Q') => {
                    self.quit();
                    return;
                }
                KeyCode::Char('c') | KeyCode::Char('C') => {
                    if self.active.is_some() {
                        self.request_cancel();
                    } else {
                        self.quit();
                    }
                    return;
                }
                KeyCode::Char('r') | KeyCode::Char('R') if self.session_picker.is_none() => {
                    self.start_run();
                    return;
                }
                KeyCode::Char('x') | KeyCode::Char('X') => {
                    self.request_cancel();
                    return;
                }
                KeyCode::Char('l') | KeyCode::Char('L') => {
                    self.clear_output();
                    return;
                }
                KeyCode::Char('s') | KeyCode::Char('S') => {
                    self.save_role_draft();
                    return;
                }
                KeyCode::Char('g') | KeyCode::Char('G') => {
                    self.open_session_picker();
                    return;
                }
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    self.copy_worktree_path();
                    return;
                }
                KeyCode::Char('t') | KeyCode::Char('T') => {
                    if self.theme_modal.is_some() {
                        self.step_theme_modal(1);
                    } else {
                        self.open_theme_modal();
                    }
                    return;
                }
                KeyCode::Char('n') | KeyCode::Char('N')
                    if self.session_picker.is_none() && self.diff_modal.is_none() =>
                {
                    self.start_new_thread();
                    return;
                }
                KeyCode::Char('v') | KeyCode::Char('V')
                    if self.tab == Tab::Run && self.session_picker.is_none() =>
                {
                    self.paste_clipboard_image_or_text();
                    return;
                }
                _ => {}
            }
        }

        if !ctrl && !alt && key.code == KeyCode::F(9) {
            self.mascot.cycle_size();
            self.mascot_size_changed();
            return;
        }
        if !ctrl && !alt && key.code == KeyCode::F(10) {
            self.change_transparency(!key.modifiers.contains(KeyModifiers::SHIFT));
            return;
        }
        if !ctrl && !alt && key.code == KeyCode::F(8) {
            self.show_thinking = !self.show_thinking;
            self.activity_back = 0;
            self.set_status(
                if self.show_thinking {
                    "Thinking: shown"
                } else {
                    "Thinking: hidden"
                },
                MsgKind::Info,
            );
            return;
        }

        if self.theme_modal.is_some() {
            self.handle_theme_modal_key(key);
            return;
        }

        if !ctrl && !alt && key.code == KeyCode::F(7) {
            self.open_theme_modal();
            return;
        }

        if self.skill_modal.is_some() {
            self.handle_skill_modal_key(key);
            return;
        }

        if self.diff_modal.is_some() {
            self.handle_diff_modal_key(key);
            return;
        }

        if self.session_picker.is_some() {
            self.handle_session_picker_key(key);
            return;
        }

        if !ctrl && !alt && key.code == KeyCode::Esc && self.active.is_some() && !self.has_local_esc_target() {
            self.handle_active_run_esc();
            return;
        }

        if !ctrl && !alt && key.code == KeyCode::F(6) {
            self.open_diff_modal();
            return;
        }

        if alt && !ctrl && !is_altgr_char && self.tab == Tab::Run {
            if matches!(key.code, KeyCode::Char('v') | KeyCode::Char('V')) {
                self.paste_clipboard_image_or_text();
                return;
            }
            if key.code == KeyCode::Up && !self.last_prompt.is_empty() {
                self.prompt = TextArea::from_text(&self.last_prompt);
                self.run_focus = RunFocus::Field(FieldId::Prompt);
                self.set_status("Recalled last prompt.", MsgKind::Info);
                return;
            }
        }

        if !ctrl && !alt
            && let KeyCode::F(n) = key.code
                && (1..=4).contains(&n) {
                    self.file_picker = None;
                    self.tab = Tab::all()[n as usize - 1];
                    return;
                }

        if alt && !ctrl
            && let KeyCode::Char(c) = key.code
                && ('1'..='4').contains(&c) {
                    self.file_picker = None;
                    self.tab = Tab::all()[c as usize - '1' as usize];
                    return;
                }

        match key.code {
            KeyCode::Tab => {
                if self.tab == Tab::Run
                    && matches!(
                        self.run_focus,
                        RunFocus::Field(FieldId::Files | FieldId::Prompt)
                    )
                    && self.file_picker.is_some()
                {
                    self.accept_file_picker_selection();
                    return;
                }
                self.file_picker = None;
                self.focus_next();
                return;
            }
            KeyCode::BackTab => {
                self.file_picker = None;
                self.focus_prev();
                return;
            }
            _ => {}
        }

        match self.tab {
            Tab::Backends => self.handle_backends_key(key),
            Tab::Roles => self.handle_roles_key(key),
            Tab::Run => self.handle_run_key(key),
            Tab::History => self.handle_history_key(key),
        }
    }

    fn focus_next(&mut self) {
        self.clear_active_selection();
        match self.tab {
            Tab::Run => self.run_focus = self.run_focus.next(),
            Tab::Roles => {
                if let Some(draft) = self.role_draft.as_mut() {
                    draft.focus = draft.focus.step(1);
                } else if let Some(picker) = self.template_picker.as_mut() {
                    picker.detail_focus = !picker.detail_focus;
                } else if let Some(modal) = self.import_modal.as_mut() {
                    modal.focus = modal.focus.next();
                } else {
                    self.roles_detail_focus = !self.roles_detail_focus;
                }
            }
            Tab::History => self.history_detail_focus = !self.history_detail_focus,
            Tab::Backends => self.tab = Tab::Roles,
        }
    }

    fn focus_prev(&mut self) {
        self.clear_active_selection();
        match self.tab {
            Tab::Run => self.run_focus = self.run_focus.prev(),
            Tab::Roles => {
                if let Some(draft) = self.role_draft.as_mut() {
                    draft.focus = draft.focus.step(-1);
                } else if let Some(picker) = self.template_picker.as_mut() {
                    picker.detail_focus = !picker.detail_focus;
                } else if let Some(modal) = self.import_modal.as_mut() {
                    modal.focus = modal.focus.prev();
                } else {
                    self.roles_detail_focus = !self.roles_detail_focus;
                }
            }
            Tab::History => self.history_detail_focus = !self.history_detail_focus,
            Tab::Backends => self.tab = Tab::History,
        }
    }

    fn handle_backends_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.backend_sel = self.backend_sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                if self.backend_sel + 1 < self.backends.len() {
                    self.backend_sel += 1;
                }
            }
            KeyCode::Char('r') => {
                crate::quota::STORE.clear_marks();
                self.refresh_backends();
                self.start_quota_refresh();
                self.set_status("Backends re-detected; refreshing quota…", MsgKind::Info);
            }
            KeyCode::Char('s') => self.open_skill_modal(),
            KeyCode::Enter => self.use_selected_backend(),
            KeyCode::Char('q') | KeyCode::Esc => self.quit(),
            _ => {}
        }
    }

    fn handle_roles_key(&mut self, key: KeyEvent) {
        if self.role_draft.is_some() {
            self.handle_role_editor_key(key);
            return;
        }
        if self.template_picker.is_some() {
            self.handle_template_picker_key(key);
            return;
        }
        if self.import_modal.is_some() {
            self.handle_import_modal_key(key);
            return;
        }

        if self.confirm_delete.is_some() {
            match key.code {
                KeyCode::Char('d') => self.request_delete_role(),
                KeyCode::Esc | KeyCode::Char('n') => {
                    self.confirm_delete = None;
                    self.set_status("Delete cancelled.", MsgKind::Info);
                }
                _ => {}
            }
            return;
        }

        if self.roles_detail_focus {
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    self.roles_detail_scroll = self.roles_detail_scroll.saturating_sub(1)
                }
                KeyCode::Down | KeyCode::Char('j') => self.roles_detail_scroll += 1,
                KeyCode::PageUp => self.roles_detail_scroll = self.roles_detail_scroll.saturating_sub(10),
                KeyCode::PageDown => self.roles_detail_scroll += 10,
                KeyCode::Home => self.roles_detail_scroll = 0,
                KeyCode::End => self.roles_detail_scroll = 100_000,
                KeyCode::Char('q') | KeyCode::Esc => self.quit(),
                _ => {}
            }
            return;
        }

        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.role_sel = self.role_sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                if self.role_sel + 1 < self.roles.len() {
                    self.role_sel += 1;
                }
            }
            KeyCode::Enter => self.use_selected_role(),
            KeyCode::Char('n') => self.open_new_role(),
            KeyCode::Char('t') => self.open_template_picker(),
            KeyCode::Char('i') => self.open_import_modal(),
            KeyCode::Char('e') => self.open_edit_role(),
            KeyCode::Char('d') => self.request_delete_role(),
            KeyCode::Char('q') | KeyCode::Esc => self.quit(),
            _ => {}
        }
    }

    fn handle_template_picker_key(&mut self, key: KeyEvent) {
        let len = BackendKind::all().len();
        enum Action {
            None,
            Close,
            QuickAdd,
            EditCopy,
        }
        let mut action = Action::None;

        if let Some(picker) = self.template_picker.as_mut() {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => action = Action::Close,
                KeyCode::Left => {
                    picker.backend_idx = (picker.backend_idx + len - 1) % len;
                }
                KeyCode::Right | KeyCode::Char(' ') => {
                    picker.backend_idx = (picker.backend_idx + 1) % len;
                }
                KeyCode::Char('a') => action = Action::QuickAdd,
                KeyCode::Enter => action = Action::EditCopy,
                _ if picker.detail_focus => match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        picker.detail_scroll = picker.detail_scroll.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => picker.detail_scroll += 1,
                    KeyCode::PageUp => {
                        picker.detail_scroll = picker.detail_scroll.saturating_sub(10);
                    }
                    KeyCode::PageDown => picker.detail_scroll += 10,
                    KeyCode::Home => picker.detail_scroll = 0,
                    KeyCode::End => picker.detail_scroll = 100_000,
                    _ => {}
                },
                KeyCode::Up | KeyCode::Char('k') => {
                    picker.selected = picker.selected.saturating_sub(1);
                    picker.detail_scroll = 0;
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if picker.selected + 1 < picker.templates.len() {
                        picker.selected += 1;
                        picker.detail_scroll = 0;
                    }
                }
                _ => {}
            }
        }

        match action {
            Action::None => {}
            Action::Close => {
                self.template_picker = None;
                self.set_status("Closed built-in templates.", MsgKind::Info);
            }
            Action::QuickAdd => self.add_selected_template(),
            Action::EditCopy => self.edit_selected_template(),
        }
    }

    fn handle_import_modal_key(&mut self, key: KeyEvent) {
        let len = BackendKind::all().len();
        enum Action {
            None,
            Close,
            Scan,
            ImportOne,
            ImportAll,
            EditOne,
        }
        let mut action = Action::None;

        if let Some(modal) = self.import_modal.as_mut() {
            if key.code == KeyCode::Esc {
                action = Action::Close;
            } else {
                match modal.focus {
                    ImportFocus::Path => match key.code {
                        KeyCode::Enter => action = Action::Scan,
                        KeyCode::Down => {
                            modal.path.clear_selection();
                            modal.focus = ImportFocus::Backend;
                        }
                        _ => handle_textinput_key(&mut modal.path, key),
                    },
                    ImportFocus::Backend => match key.code {
                        KeyCode::Left => {
                            modal.backend_idx = (modal.backend_idx + len - 1) % len;
                            let backend = modal.backend();
                            for cand in &mut modal.candidates {
                                if !cand.explicit_backend {
                                    cand.role.backend = backend;
                                }
                            }
                        }
                        KeyCode::Right | KeyCode::Char(' ') => {
                            modal.backend_idx = (modal.backend_idx + 1) % len;
                            let backend = modal.backend();
                            for cand in &mut modal.candidates {
                                if !cand.explicit_backend {
                                    cand.role.backend = backend;
                                }
                            }
                        }
                        KeyCode::Up => modal.focus = ImportFocus::Path,
                        KeyCode::Down => modal.focus = ImportFocus::List,
                        KeyCode::Enter => {
                            if modal.candidates.is_empty() {
                                action = Action::Scan;
                            } else {
                                modal.focus = ImportFocus::List;
                            }
                        }
                        _ => {}
                    },
                    ImportFocus::List => match key.code {
                        KeyCode::Up | KeyCode::Char('k') => {
                            modal.selected = modal.selected.saturating_sub(1);
                            modal.preview_scroll = 0;
                        }
                        KeyCode::Down | KeyCode::Char('j') => {
                            if modal.selected + 1 < modal.candidates.len() {
                                modal.selected += 1;
                                modal.preview_scroll = 0;
                            }
                        }
                        KeyCode::Left => {
                            modal.backend_idx = (modal.backend_idx + len - 1) % len;
                            let backend = modal.backend();
                            for cand in &mut modal.candidates {
                                if !cand.explicit_backend {
                                    cand.role.backend = backend;
                                }
                            }
                        }
                        KeyCode::Right => {
                            modal.backend_idx = (modal.backend_idx + 1) % len;
                            let backend = modal.backend();
                            for cand in &mut modal.candidates {
                                if !cand.explicit_backend {
                                    cand.role.backend = backend;
                                }
                            }
                        }
                        KeyCode::Char('r') => action = Action::Scan,
                        KeyCode::Char('a') => action = Action::ImportOne,
                        KeyCode::Char('A') => action = Action::ImportAll,
                        KeyCode::Enter => action = Action::EditOne,
                        KeyCode::Char('q') => action = Action::Close,
                        _ => {}
                    },
                    ImportFocus::Preview => match key.code {
                        KeyCode::Up | KeyCode::Char('k') => {
                            modal.preview_scroll = modal.preview_scroll.saturating_sub(1);
                        }
                        KeyCode::Down | KeyCode::Char('j') => modal.preview_scroll += 1,
                        KeyCode::PageUp => {
                            modal.preview_scroll = modal.preview_scroll.saturating_sub(10);
                        }
                        KeyCode::PageDown => modal.preview_scroll += 10,
                        KeyCode::Home => modal.preview_scroll = 0,
                        KeyCode::End => modal.preview_scroll = 100_000,
                        KeyCode::Char('a') => action = Action::ImportOne,
                        KeyCode::Char('A') => action = Action::ImportAll,
                        KeyCode::Enter => action = Action::EditOne,
                        KeyCode::Char('q') => action = Action::Close,
                        _ => {}
                    },
                }
            }
        }

        match action {
            Action::None => {}
            Action::Close => {
                self.import_modal = None;
                self.set_status("Closed role import.", MsgKind::Info);
            }
            Action::Scan => self.scan_import_path(),
            Action::ImportOne => self.import_selected_candidate(),
            Action::ImportAll => self.import_all_candidates(),
            Action::EditOne => self.edit_selected_candidate(),
        }
    }

    fn handle_role_editor_key(&mut self, key: KeyEvent) {
        let mut cancel = false;

        {
            let Some(draft) = self.role_draft.as_mut() else {
                return;
            };
            let field = draft.focus;

            match key.code {
                KeyCode::Esc => cancel = true,
                KeyCode::Tab => {
                    draft.system_prompt.clear_selection();
                    if let Some(input) = draft.text_field_mut(field) {
                        input.clear_selection();
                    }
                    draft.focus = field.step(1);
                }
                KeyCode::BackTab => {
                    draft.system_prompt.clear_selection();
                    if let Some(input) = draft.text_field_mut(field) {
                        input.clear_selection();
                    }
                    draft.focus = field.step(-1);
                }
                _ => {
                    if field.is_selector() {
                        match key.code {
                            KeyCode::Left => draft.cycle_selector(field, -1),
                            KeyCode::Right | KeyCode::Char(' ') => {
                                draft.cycle_selector(field, 1)
                            }
                            KeyCode::Up => draft.focus = field.step(-1),
                            KeyCode::Down | KeyCode::Enter => draft.focus = field.step(1),
                            _ => {}
                        }
                    } else if field == RoleField::SystemPrompt {
                        handle_textarea_key(&mut draft.system_prompt, key);
                    } else {
                        match key.code {
                            KeyCode::Enter | KeyCode::Down => {
                                if let Some(input) = draft.text_field_mut(field) {
                                    input.clear_selection();
                                }
                                draft.focus = field.step(1);
                            }
                            KeyCode::Up => {
                                if let Some(input) = draft.text_field_mut(field) {
                                    input.clear_selection();
                                }
                                draft.focus = field.step(-1);
                            }
                            _ => {
                                if let Some(input) = draft.text_field_mut(field) {
                                    handle_textinput_key(input, key);
                                }
                            }
                        }
                    }
                }
            }
        }

        if cancel {
            self.role_draft = None;
            self.set_status("Role editing cancelled.", MsgKind::Info);
        }
    }

    fn handle_history_key(&mut self, key: KeyEvent) {
        if self.history_detail_focus {
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    self.history_detail_scroll = self.history_detail_scroll.saturating_sub(1)
                }
                KeyCode::Down | KeyCode::Char('j') => self.history_detail_scroll += 1,
                KeyCode::PageUp => {
                    self.history_detail_scroll = self.history_detail_scroll.saturating_sub(10)
                }
                KeyCode::PageDown => self.history_detail_scroll += 10,
                KeyCode::Home => self.history_detail_scroll = 0,
                KeyCode::End => self.history_detail_scroll = 100_000,
                KeyCode::Char('q') | KeyCode::Esc => self.quit(),
                _ => {}
            }
            return;
        }

        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.history_sel = self.history_sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                if self.history_sel + 1 < self.history.len() {
                    self.history_sel += 1;
                }
            }
            KeyCode::Char('s') => self.continue_selected_session(),
            KeyCode::Char('w') => self.write_selected_result(),
            KeyCode::Char('q') | KeyCode::Esc => self.quit(),
            _ => {}
        }
    }

    fn handle_run_key(&mut self, key: KeyEvent) {
        match self.run_focus {
            RunFocus::Field(field) => self.handle_field_key(field, key),
            RunFocus::Activity => self.handle_activity_key(key),
            RunFocus::Result => self.handle_result_key(key),
        }
    }

    fn handle_field_key(&mut self, field: FieldId, key: KeyEvent) {
        if field.is_selector() {
            match key.code {
                KeyCode::Left => self.cycle_selector(field, -1),
                KeyCode::Right | KeyCode::Char(' ') => self.cycle_selector(field, 1),
                KeyCode::Up => self.run_focus = self.run_focus.prev(),
                KeyCode::Down | KeyCode::Enter => self.run_focus = self.run_focus.next(),
                _ => {}
            }
            return;
        }

        if field == FieldId::IdeContext {
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            match key.code {
                KeyCode::Enter | KeyCode::Char(' ') => self.open_session_picker(),
                KeyCode::Backspace | KeyCode::Delete => {
                    if self.ide_context.take().is_some() {
                        self.set_status("IDE session context detached.", MsgKind::Info);
                    }
                }
                KeyCode::Char('d' | 'D') if ctrl => {
                    if self.ide_context.take().is_some() {
                        self.set_status("IDE session context detached.", MsgKind::Info);
                    }
                }
                KeyCode::Up => self.run_focus = self.run_focus.prev(),
                KeyCode::Down => self.run_focus = self.run_focus.next(),
                _ => {}
            }
            return;
        }

        if matches!(field, FieldId::Files | FieldId::Prompt) && self.file_picker.is_some() {
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            match key.code {
                KeyCode::Esc => {
                    self.close_file_picker();
                    return;
                }
                KeyCode::Enter => {
                    self.accept_file_picker_selection();
                    return;
                }
                KeyCode::Up => {
                    if let Some(p) = self.file_picker.as_mut() {
                        p.move_selection(-1);
                    }
                    return;
                }
                KeyCode::Down => {
                    if let Some(p) = self.file_picker.as_mut() {
                        p.move_selection(1);
                    }
                    return;
                }
                KeyCode::Char('p') if ctrl => {
                    if let Some(p) = self.file_picker.as_mut() {
                        p.move_selection(-1);
                    }
                    return;
                }
                KeyCode::Char('n') if ctrl => {
                    if let Some(p) = self.file_picker.as_mut() {
                        p.move_selection(1);
                    }
                    return;
                }
                KeyCode::PageUp => {
                    if let Some(p) = self.file_picker.as_mut() {
                        p.move_selection(-8);
                    }
                    return;
                }
                KeyCode::PageDown => {
                    if let Some(p) = self.file_picker.as_mut() {
                        p.move_selection(8);
                    }
                    return;
                }
                _ => {
                    if field == FieldId::Prompt {
                        handle_textarea_key(&mut self.prompt, key);
                    } else {
                        handle_textinput_key(&mut self.files, key);
                    }
                    self.sync_file_picker();
                    return;
                }
            }
        }

        if field == FieldId::Prompt {
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            let shift = key.modifiers.contains(KeyModifiers::SHIFT);
            let alt = key.modifiers.contains(KeyModifiers::ALT);
            if key.code == KeyCode::Enter && !shift && !ctrl && !alt {
                self.start_run();
                return;
            }
            handle_textarea_key(&mut self.prompt, key);
            self.sync_file_picker();
            return;
        }

        match key.code {
            KeyCode::Enter | KeyCode::Down => {
                self.clear_active_selection();
                self.file_picker = None;
                self.run_focus = self.run_focus.next();
            }
            KeyCode::Up => {
                self.clear_active_selection();
                self.file_picker = None;
                self.run_focus = self.run_focus.prev();
            }
            _ => {
                if let Some(input) = self.text_field_mut(field) {
                    handle_textinput_key(input, key);
                }
                if field == FieldId::Files {
                    self.sync_file_picker();
                }
            }
        }
    }

    fn handle_activity_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.activity_back = self.activity_back.saturating_add(1),
            KeyCode::Down | KeyCode::Char('j') => self.activity_back = self.activity_back.saturating_sub(1),
            KeyCode::PageUp => self.activity_back = self.activity_back.saturating_add(10),
            KeyCode::PageDown => self.activity_back = self.activity_back.saturating_sub(10),
            KeyCode::Home => self.activity_back = 100_000,
            KeyCode::End => self.activity_back = 0,
            KeyCode::Char('q') | KeyCode::Esc => self.quit(),
            _ => {}
        }
    }

    fn handle_result_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.result_scroll = self.result_scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.result_scroll += 1,
            KeyCode::PageUp => self.result_scroll = self.result_scroll.saturating_sub(10),
            KeyCode::PageDown => self.result_scroll += 10,
            KeyCode::Home => self.result_scroll = 0,
            KeyCode::End => self.result_scroll = 100_000,
            KeyCode::Char('q') | KeyCode::Esc => self.quit(),
            _ => {}
        }
    }

    fn find_selectable_pane(&self, col: u16, row: u16) -> Option<Rect> {
        self.hits
            .selectable_panes
            .iter()
            .copied()
            .filter(|r| {
                r.width > 0
                    && r.height > 0
                    && col >= r.x
                    && col < r.x.saturating_add(r.width)
                    && row >= r.y
                    && row < r.y.saturating_add(r.height)
            })
            .min_by_key(|r| u32::from(r.width) * u32::from(r.height))
    }

    pub(crate) fn handle_mouse(&mut self, mouse: MouseEvent) {
        let inside = |r: Option<Rect>| {
            r.map(|r| {
                mouse.column >= r.x
                    && mouse.column < r.x.saturating_add(r.width)
                    && mouse.row >= r.y
                    && mouse.row < r.y.saturating_add(r.height)
            })
            .unwrap_or(false)
        };

        match mouse.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                if self.mascot.contains(mouse.column, mouse.row) =>
            {
                let before = self.mascot.size();
                self.mascot
                    .step_size(mouse.kind == MouseEventKind::ScrollUp);
                if self.mascot.size() != before {
                    self.mascot_size_changed();
                }
                return;
            }
            MouseEventKind::Down(MouseButton::Left)
                if self.mascot.grab(mouse.column, mouse.row) =>
            {
                self.selection = None;
                return;
            }
            MouseEventKind::Drag(MouseButton::Left)
                if self.mascot.drag_to(mouse.column, mouse.row) =>
            {
                return;
            }
            MouseEventKind::Up(MouseButton::Left) if self.mascot.release() => return,
            _ => {}
        }

        if let MouseEventKind::Drag(MouseButton::Left) = mouse.kind {
            if let Some(sel) = self.selection.as_mut()
                && sel.active
                && sel.bounds.width > 0
                && sel.bounds.height > 0
            {
                let max_x = sel.bounds.x.saturating_add(sel.bounds.width - 1);
                let max_y = sel.bounds.y.saturating_add(sel.bounds.height - 1);
                sel.current = (
                    mouse.column.clamp(sel.bounds.x, max_x),
                    mouse.row.clamp(sel.bounds.y, max_y),
                );
                if sel.current != sel.anchor {
                    sel.dragging = true;
                }
            }
            return;
        }

        if let MouseEventKind::Up(MouseButton::Left) = mouse.kind {
            if let Some(mut sel) = self.selection {
                if sel.active && sel.dragging {
                    sel.active = false;
                    self.selection = Some(sel);
                    let text = sel.extract_text(&self.screen);
                    if !text.is_empty() {
                        self.last_copied_text = Some(text.clone());
                        let chars = text.chars().count();
                        let lines = text.lines().count();
                        let summary = if lines <= 1 {
                            format!("Copied {chars} chars to clipboard.")
                        } else {
                            format!("Copied {lines} lines ({chars} chars) to clipboard.")
                        };
                        if cfg!(test) {
                            self.set_status(summary, MsgKind::Ok);
                        } else {
                            match write_clipboard_text(&text) {
                                Ok(()) => self.set_status(summary, MsgKind::Ok),
                                Err(err) => self.set_status(
                                    format!("Clipboard copy failed: {err}"),
                                    MsgKind::Error,
                                ),
                            }
                        }
                    }
                } else {
                    self.selection = None;
                }
            }
            return;
        }

        // Handle clicks inside modals, pickers, and drag-to-select panes.
        if let MouseEventKind::Down(MouseButton::Left) = mouse.kind {
            if let Some(modal) = self.theme_modal.as_ref() {
                if let Some(rect) = self.hits.theme_list
                    && inside(Some(rect))
                {
                    let row_offset = (mouse.row - rect.y) as usize;
                    let idx = modal.list_scroll + row_offset;
                    if idx < ThemeKind::ALL.len() {
                        self.select_theme_modal_index(idx);
                    }
                }
                self.selection = None;
                return;
            }
            if let Some(modal) = self.skill_modal.as_mut() {
                if let Some(rect) = self.hits.skill_list
                    && inside(Some(rect))
                {
                    self.selection = None;
                    let row_offset = (mouse.row - rect.y) as usize;
                    if row_offset > 0 {
                        let idx = row_offset - 1;
                        if idx < modal.targets.len() {
                            modal.selected = idx;
                            modal.preview_focus = false;
                        }
                    }
                    return;
                }
                if inside(self.hits.skill_preview) {
                    modal.preview_focus = true;
                }
            } else if let Some(picker) = self.session_picker.as_mut() {
                if let Some(rect) = self.hits.session_list
                    && inside(Some(rect))
                {
                    self.selection = None;
                    let row_offset = (mouse.row - rect.y) as usize;
                    let line = picker.list_scroll + row_offset;
                    if let Some(&ListRow::Session(idx)) = picker.list_rows().get(line) {
                        picker.preview_focus = false;
                        picker.preview_scroll = 0;
                        picker.select(idx);
                    }
                    return;
                }
                if inside(self.hits.session_preview) {
                    picker.preview_focus = true;
                }
            } else if let Some(rect) = self.hits.file_picker
                && self.file_picker.is_some()
                && inside(Some(rect))
            {
                self.selection = None;
                let row_offset = (mouse.row - rect.y) as usize;
                let clicked_valid = if let Some(picker) = self.file_picker.as_mut() {
                    let idx = picker.scroll + row_offset;
                    if idx < picker.matches.len() {
                        picker.selected = idx;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if clicked_valid {
                    self.accept_file_picker_selection();
                }
                return;
            }

            if let Some(bounds) = self.find_selectable_pane(mouse.column, mouse.row) {
                self.selection = Some(MouseSelection {
                    anchor: (mouse.column, mouse.row),
                    current: (mouse.column, mouse.row),
                    bounds,
                    dragging: false,
                    active: true,
                });
            } else {
                self.selection = None;
            }
            return;
        }

        let up = match mouse.kind {
            MouseEventKind::ScrollUp => true,
            MouseEventKind::ScrollDown => false,
            _ => return,
        };
        self.selection = None;
        let delta: i32 = if up { -3 } else { 3 };

        if self.theme_modal.is_some() {
            self.step_theme_modal(if up { -1 } else { 1 });
            return;
        }

        if let Some(modal) = self.skill_modal.as_mut() {
            if inside(self.hits.skill_preview) {
                modal.preview_scroll = apply_delta(modal.preview_scroll, delta);
            } else if !modal.targets.is_empty() {
                if up {
                    modal.selected = modal.selected.saturating_sub(1);
                } else if modal.selected + 1 < modal.targets.len() {
                    modal.selected += 1;
                }
            }
            return;
        }

        if let Some(modal) = self.diff_modal.as_mut() {
            modal.scroll = apply_delta(modal.scroll, delta);
            return;
        }

        if let Some(picker) = self.session_picker.as_mut() {
            if inside(self.hits.session_preview) {
                picker.preview_scroll = apply_delta(picker.preview_scroll, delta);
            } else {
                picker.move_selection(if up { -1 } else { 1 });
            }
            return;
        }

        if let Some(picker) = self.file_picker.as_mut()
            && inside(self.hits.file_picker)
        {
            picker.move_selection(if up { -1 } else { 1 });
            return;
        }

        match self.tab {
            Tab::Run => {
                if inside(self.hits.result) {
                    self.scroll_result(delta);
                } else {
                    self.scroll_activity(-delta);
                }
            }
            Tab::Roles if inside(self.hits.roles_detail) => {
                self.roles_detail_scroll = apply_delta(self.roles_detail_scroll, delta);
            }
            Tab::History if inside(self.hits.history_detail) => {
                self.history_detail_scroll = apply_delta(self.history_detail_scroll, delta);
            }
            _ => {}
        }
    }

    pub fn copy_worktree_path(&mut self) {
        let path = self
            .diff_modal
            .as_ref()
            .map(|m| m.diff.worktree_path.clone())
            .or_else(|| {
                self.result
                    .as_ref()
                    .and_then(|r| r.worktree.as_ref())
                    .map(|w| w.worktree_path.clone())
            })
            .or_else(|| self.last_worktree_path.clone());
        let Some(path) = path else {
            self.set_status("No worktree path to copy yet.", MsgKind::Info);
            return;
        };
        match write_clipboard_text(&path) {
            Ok(()) => self.set_status(format!("Copied worktree path: {path}"), MsgKind::Ok),
            Err(err) => self.set_status(format!("Clipboard copy failed: {err}"), MsgKind::Error),
        }
    }

    fn open_diff_modal(&mut self) {
        let Some(diff) = self.result.as_ref().and_then(|r| r.worktree.clone()) else {
            self.set_status(
                "No worktree diff available. Enable 'Worktree: on' before running an edit task.",
                MsgKind::Info,
            );
            return;
        };
        self.file_picker = None;
        self.diff_modal = Some(DiffModal { diff, scroll: 0 });
    }

    fn handle_diff_modal_key(&mut self, key: KeyEvent) {
        enum Action {
            None,
            Close,
            Apply,
            Discard,
            CopyPath,
            OpenFolder,
        }
        let mut action = Action::None;
        if let Some(modal) = self.diff_modal.as_mut() {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::F(6) => action = Action::Close,
                KeyCode::Char('a') | KeyCode::Char('A') | KeyCode::Enter => action = Action::Apply,
                KeyCode::Char('x') | KeyCode::Char('X') | KeyCode::Char('d') => {
                    action = Action::Discard
                }
                KeyCode::Char('c') | KeyCode::Char('C') => action = Action::CopyPath,
                KeyCode::Char('o') | KeyCode::Char('O') => action = Action::OpenFolder,
                KeyCode::Up | KeyCode::Char('k') => {
                    modal.scroll = modal.scroll.saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j') => modal.scroll += 1,
                KeyCode::PageUp => modal.scroll = modal.scroll.saturating_sub(12),
                KeyCode::PageDown => modal.scroll += 12,
                KeyCode::Home => modal.scroll = 0,
                KeyCode::End => modal.scroll = 100_000,
                _ => {}
            }
        }
        match action {
            Action::None => {}
            Action::Close => {
                self.diff_modal = None;
            }
            Action::CopyPath => self.copy_worktree_path(),
            Action::OpenFolder => {
                if let Some(modal) = self.diff_modal.as_ref() {
                    let path = modal.diff.worktree_path.clone();
                    match open_folder_in_os(&path) {
                        Ok(()) => self.set_status(format!("Opened folder: {path}"), MsgKind::Ok),
                        Err(err) => {
                            self.set_status(format!("Open folder failed: {err}"), MsgKind::Error)
                        }
                    }
                }
            }
            Action::Apply => {
                if let Some(modal) = self.diff_modal.take() {
                    let repo = PathBuf::from(&modal.diff.repo_root);
                    let wt = PathBuf::from(&modal.diff.worktree_path);
                    match worktree::apply_worktree_changes(&repo, &wt) {
                        Ok(msg) => {
                            if let Some(res) = self.result.as_mut() {
                                res.worktree = None;
                            }
                            self.set_status(msg, MsgKind::Ok);
                        }
                        Err(err) => {
                            self.diff_modal = Some(modal);
                            self.set_status(format!("Apply failed: {err:#}"), MsgKind::Error);
                        }
                    }
                }
            }
            Action::Discard => {
                if let Some(modal) = self.diff_modal.take() {
                    let repo = PathBuf::from(&modal.diff.repo_root);
                    let wt = PathBuf::from(&modal.diff.worktree_path);
                    let _ = worktree::remove_worktree(&repo, &wt);
                    if let Some(res) = self.result.as_mut() {
                        res.worktree = None;
                    }
                    self.set_status("Discarded worktree changes.", MsgKind::Warn);
                }
            }
        }
    }

    fn open_session_picker(&mut self) {
        self.file_picker = None;
        // `start_session_scan` assigns the real load id.
        self.session_picker = Some(SessionPicker::loading(None, 0));
        self.start_session_scan();
    }

    /// Scan local IDE session folders on a worker thread so the UI keeps drawing (and the
    /// spinner keeps turning) while hundreds of transcripts are read from disk.
    fn start_session_scan(&mut self) {
        let Some(picker) = self.session_picker.as_mut() else {
            return;
        };
        self.session_load_seq += 1;
        let load_id = self.session_load_seq;
        picker.load_id = load_id;
        picker.loading_since = Some(Instant::now());
        // A rescan starts from an empty list; the sources fill it again as they finish.
        picker.all_sessions.clear();
        picker.rebuild_filtered();
        let tx = self.run_tx.clone();
        std::thread::spawn(move || {
            discover_per_source_each(250, |sessions| {
                let _ = tx.send(RunEvent::SessionsFound { load_id, sessions });
            });
            let _ = tx.send(RunEvent::SessionScanDone { load_id });
        });
    }

    fn handle_session_picker_key(&mut self, key: KeyEvent) {
        enum Action {
            None,
            Close,
            Attach,
        }
        let mut action = Action::None;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let mut rescan = false;

        if let Some(picker) = self.session_picker.as_mut() {
            match key.code {
                KeyCode::Esc => {
                    if !picker.search.value().is_empty() {
                        picker.search.clear();
                        picker.rebuild_filtered();
                    } else {
                        action = Action::Close;
                    }
                }
                KeyCode::Tab | KeyCode::BackTab => {
                    picker.preview_focus = !picker.preview_focus;
                }
                KeyCode::F(2) => picker.cycle_filter(1),
                KeyCode::F(3) => picker.toggle_mode(),
                KeyCode::F(4) => picker.toggle_grouping(),
                KeyCode::Char('o' | 'O') if ctrl => picker.toggle_mode(),
                KeyCode::Left if alt => picker.cycle_filter(-1),
                KeyCode::Right if alt => picker.cycle_filter(1),
                KeyCode::Char('r' | 'R') if ctrl => rescan = !picker.is_loading(),
                // Nothing to attach yet: wait for the sources instead of closing.
                KeyCode::Enter if picker.is_loading() && picker.selected_session().is_none() => {}
                KeyCode::Enter => action = Action::Attach,
                _ if picker.preview_focus => match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        picker.preview_scroll = picker.preview_scroll.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => picker.preview_scroll += 1,
                    KeyCode::PageUp => {
                        picker.preview_scroll = picker.preview_scroll.saturating_sub(10);
                    }
                    KeyCode::PageDown => picker.preview_scroll += 10,
                    KeyCode::Home => picker.preview_scroll = 0,
                    KeyCode::End => picker.preview_scroll = 100_000,
                    KeyCode::Char('q') => action = Action::Close,
                    _ => {}
                },
                KeyCode::Up => picker.move_selection(-1),
                KeyCode::Down => picker.move_selection(1),
                KeyCode::Char('p' | 'P') if ctrl => picker.move_selection(-1),
                KeyCode::Char('n' | 'N') if ctrl => picker.move_selection(1),
                KeyCode::PageUp => picker.move_selection(-8),
                KeyCode::PageDown => picker.move_selection(8),
                _ => {
                    let before = picker.search.value();
                    handle_textinput_key(&mut picker.search, key);
                    if picker.search.value() != before {
                        picker.rebuild_filtered();
                    }
                }
            }
        }

        if rescan {
            self.start_session_scan();
        }

        match action {
            Action::None => {}
            Action::Close => {
                self.session_picker = None;
            }
            Action::Attach => self.attach_selected_ide_session(),
        }
    }

    pub fn start_new_thread(&mut self) {
        let cwd = self.effective_cwd().to_string_lossy().into_owned();
        self.thread = FreemuxThread::new(Some(cwd));
        self.ide_context = None;
        self.session.clear();
        self.set_status(
            format!("Started fresh freemux thread ({}).", self.thread.id),
            MsgKind::Ok,
        );
    }

    fn attach_selected_ide_session(&mut self) {
        let Some((sess, mode)) = self
            .session_picker
            .as_ref()
            .and_then(|p| p.selected_session().cloned().map(|s| (s, p.mode)))
        else {
            self.session_picker = None;
            return;
        };

        // Selecting a saved [MUX] thread resumes it directly as the active cross-CLI freemux thread.
        if sess.ide == IdeKind::Freemux {
            match FreemuxThread::load_from_file(&sess.source_path) {
                Ok(mut loaded) => {
                    loaded.uncut = mode == ContextMode::FullHistory;
                    if let Some(cwd) = &loaded.cwd
                        && Path::new(cwd).is_dir()
                    {
                        self.cwd.set_value(cwd);
                    }
                    if let Some(last) = loaded.turns.last() {
                        self.last_prompt = last.prompt.clone();
                    }
                    let count = loaded.turns.len();
                    let tid = loaded.id.clone();
                    self.ide_context = loaded.base_session.as_ref().map(|b| AttachedIdeContext {
                        ide_label: b.ide_label.clone(),
                        short_id: b.short_id.clone(),
                        title: b.title.clone(),
                        mode_label: b.mode_label.clone(),
                        context_path: PathBuf::new(),
                        size_bytes: b.markdown.len() as u64,
                    });
                    let base_note = loaded
                        .base_session
                        .as_ref()
                        .map(|b| format!(" + {}", b.mode_label))
                        .unwrap_or_default();
                    self.thread = loaded;
                    if self.memory_mode == MemoryMode::Off {
                        self.memory_mode = MemoryMode::Thread;
                    }
                    let mem_bytes = memory::estimate_memory_bytes(
                        &self.thread,
                        Path::new(self.cwd.value().trim()),
                        self.memory_mode,
                    );
                    self.session_picker = None;
                    self.tab = Tab::Run;
                    self.run_focus = RunFocus::Field(FieldId::Prompt);
                    self.set_status(
                        format!(
                            "Resumed freemux thread {tid} ({count} turn(s){base_note} · {} · {} · unified memory active).",
                            format_size_kb(mem_bytes),
                            format_approx_tokens(mem_bytes),
                        ),
                        MsgKind::Ok,
                    );
                }
                Err(err) => {
                    self.set_status(format!("Failed to load thread: {err}"), MsgKind::Error);
                }
            }
            return;
        }

        match export_session_context(&sess, mode, false) {
            Ok(path) => {
                if let Some(cwd) = &sess.cwd
                    && Path::new(cwd).is_dir()
                {
                    self.cwd.set_value(cwd);
                }
                let size_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                if let Ok(markdown) = std::fs::read_to_string(&path) {
                    self.thread.attach_base_session(ImportedSessionSnapshot {
                        ide_label: sess.ide.label().to_string(),
                        short_id: sess.short_id.clone(),
                        title: sess.title.clone(),
                        mode_label: mode.label().to_string(),
                        markdown,
                    });
                }
                self.ide_context = Some(AttachedIdeContext {
                    ide_label: sess.ide.label().to_string(),
                    short_id: sess.short_id.clone(),
                    title: sess.title.clone(),
                    mode_label: mode.label().to_string(),
                    context_path: path,
                    size_bytes,
                });
                self.session_picker = None;
                self.tab = Tab::Run;
                self.run_focus = RunFocus::Field(FieldId::Prompt);
                self.set_status(
                    format!(
                        "Attached {} session {} ({} · {} · {} · fused into memory).",
                        sess.ide.label(),
                        sess.short_id,
                        mode.label(),
                        format_size_kb(size_bytes),
                        format_approx_tokens(size_bytes),
                    ),
                    MsgKind::Ok,
                );
            }
            Err(err) => {
                self.set_status(format!("Attach failed: {err}"), MsgKind::Error);
            }
        }
    }

    fn effective_cwd(&self) -> PathBuf {
        let raw = self.cwd.value();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        } else {
            PathBuf::from(trimmed)
        }
    }

    pub fn attached_file_count(&self) -> usize {
        parse_attached_files(&self.files.value()).len()
    }

    pub fn attach_files(&mut self, paths: &[String]) {
        let mut added = 0usize;
        let mut last_label = String::new();
        let mut last_is_img = false;
        for path in paths {
            if append_attached_file(&mut self.files, path) {
                added += 1;
                last_is_img = is_image_path(path);
                last_label = Path::new(path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.clone());
            }
        }
        let total = self.attached_file_count();
        if added == 0 {
            self.set_status(format!("Already attached ({total} total)."), MsgKind::Info);
        } else if added == 1 {
            let kind = if last_is_img { "image" } else { "file" };
            self.set_status(
                format!("Attached {kind}: {last_label} ({total} total)"),
                MsgKind::Ok,
            );
        } else {
            self.set_status(
                format!("Attached {added} files ({total} total)"),
                MsgKind::Ok,
            );
        }
    }

    fn paste_clipboard_image_or_text(&mut self) {
        let cwd = self.effective_cwd();
        // 1. Check Windows Explorer copied files (`Ctrl+C` on any file/image in Explorer).
        if let Ok(files) = read_clipboard_file_drop_list(&cwd)
            && !files.is_empty()
        {
            self.attach_files(&files);
            return;
        }
        // 2. Check screenshot / bitmap image (`Win+Shift+S` / PrintScreen).
        match read_clipboard_image_to_temp_png() {
            Ok(Some(png_path)) => {
                let s = png_path.to_string_lossy().replace('\\', "/");
                self.attach_files(&[s]);
            }
            Ok(None) => {
                // 3. Fall back to clipboard text (also auto-attaches copied file paths!).
                if let Some(text) = read_clipboard_text()
                    && !text.is_empty()
                {
                    self.handle_paste(&text);
                    return;
                }
                self.set_status(
                    "Clipboard empty (copy a file/image in Explorer or Win+Shift+S, then Alt+V / Ctrl+V).",
                    MsgKind::Warn,
                );
            }
            Err(err) => {
                self.set_status(format!("Clipboard image error: {err}"), MsgKind::Error);
            }
        }
    }

    fn sync_file_picker(&mut self) {
        if self.tab != Tab::Run {
            self.file_picker = None;
            return;
        }
        let token = match self.run_focus {
            RunFocus::Field(FieldId::Files) => {
                active_at_token(&self.files).map(|(at, q)| (PickerTarget::Files, at, q))
            }
            RunFocus::Field(FieldId::Prompt) => self
                .prompt
                .active_at_token()
                .map(|(row, at, q)| (PickerTarget::Prompt { row }, at, q)),
            _ => None,
        };
        let Some((target, at_pos, query)) = token else {
            self.file_picker = None;
            return;
        };
        let root = self.effective_cwd();
        if let Some(picker) = self.file_picker.as_mut()
            && picker.root == root
        {
            picker.update_query(target, at_pos, query);
            return;
        }
        self.file_picker = Some(FilePicker::new(target, root, at_pos, query));
    }

    fn accept_file_picker_selection(&mut self) {
        let picked = self.file_picker.as_ref().and_then(|p| {
            p.selected_file()
                .map(|s| (p.target, p.at_pos, s.to_string()))
        });
        if let Some((target, at_pos, path)) = picked {
            match target {
                PickerTarget::Files => {
                    let cursor = self.files.cursor();
                    let formatted = format_file_token(&path);
                    self.files.replace_range(at_pos, cursor, &formatted);
                }
                PickerTarget::Prompt { row } => {
                    let end_col = self.prompt.col();
                    let mention = format!("@{path}");
                    self.prompt.replace_in_row(row, at_pos, end_col, &mention);
                    self.attach_files(&[path]);
                }
            }
        }
        self.file_picker = None;
    }

    fn close_file_picker(&mut self) {
        if let Some(picker) = self.file_picker.take() {
            match picker.target {
                PickerTarget::Files => {
                    let cursor = self.files.cursor();
                    if picker.query.is_empty() && cursor == picker.at_pos + 1 {
                        self.files.replace_range(picker.at_pos, cursor, "");
                    }
                }
                PickerTarget::Prompt { row } => {
                    let col = self.prompt.col();
                    if picker.query.is_empty()
                        && self.prompt.row() == row
                        && col == picker.at_pos + 1
                    {
                        self.prompt.replace_in_row(row, picker.at_pos, col, "");
                    }
                }
            }
        }
    }

    fn scroll_activity(&mut self, delta: i32) {
        self.activity_back = apply_delta(self.activity_back, -delta);
    }

    fn scroll_result(&mut self, delta: i32) {
        self.result_scroll = apply_delta(self.result_scroll, delta);
    }

    // ----- actions ----------------------------------------------------------

    pub fn apply_quota(&mut self, backend: BackendKind, status: crate::quota::QuotaStatus) {
        if let Some(info) = self.backends.iter_mut().find(|b| b.backend == backend) {
            info.quota = Some(status);
        }
    }

    /// Fetch quota for every installed backend in the background.
    pub fn start_quota_refresh(&self) {
        if cfg!(test) {
            return;
        }
        let ready: Vec<BackendKind> =
            self.backends.iter().filter(|b| b.available).map(|b| b.backend).collect();
        tokio::spawn(async move {
            crate::quota::refresh_many(&ready).await;
        });
    }

    pub fn refresh_backends(&mut self) {
        self.backends = detect_all_backends();
        self.deepseek_default_model = crate::backends::deepseek::detect_active_model_label();
        if !cfg!(test) {
            self.skill_targets = discover_all_skill_targets(&self.backends);
        }
        if self.backend_sel >= self.backends.len() {
            self.backend_sel = self.backends.len().saturating_sub(1);
        }
    }

    pub fn open_skill_modal(&mut self) {
        let targets = if cfg!(test) && !self.skill_targets.is_empty() {
            self.skill_targets.clone()
        } else {
            discover_all_skill_targets(&self.backends)
        };
        let preferred = self
            .backends
            .get(self.backend_sel)
            .map(|b| SkillTargetKind::from_backend(b.backend));
        let selected = preferred
            .and_then(|kind| targets.iter().position(|t| t.target == kind))
            .unwrap_or(0);
        self.skill_modal = Some(SkillModal {
            targets,
            selected,
            preview_focus: false,
            preview_scroll: 0,
        });
    }

    pub fn install_selected_skill(&mut self) {
        let Some(modal) = self.skill_modal.as_mut() else {
            return;
        };
        let Some(target) = modal.targets.get_mut(modal.selected) else {
            return;
        };
        match install_skill_to(&target.skill_path) {
            Ok(()) => {
                target.status = status_for_path(&target.skill_path);
                let msg = format!(
                    "Installed freemux skill for {} ({})",
                    target.label,
                    target.skill_path.display()
                );
                self.skill_targets = modal.targets.clone();
                self.set_status(msg, MsgKind::Ok);
            }
            Err(e) => self.set_status(format!("Skill install failed: {e}"), MsgKind::Error),
        }
    }

    pub fn install_all_detected_skills(&mut self) {
        let Some(modal) = self.skill_modal.as_mut() else {
            return;
        };
        let mut count = 0usize;
        let mut first_err: Option<String> = None;
        for target in &mut modal.targets {
            if !target.detected {
                continue;
            }
            if let Err(e) = install_skill_to(&target.skill_path) {
                first_err = Some(format!("Skill install failed ({}): {e}", target.label));
                break;
            }
            target.status = status_for_path(&target.skill_path);
            count += 1;
        }
        let updated = modal.targets.clone();
        self.skill_targets = updated;
        if let Some(err) = first_err {
            self.set_status(err, MsgKind::Error);
        } else {
            self.set_status(
                format!("Installed/updated freemux skill for {count} detected CLI/IDE target(s)."),
                MsgKind::Ok,
            );
        }
    }

    pub fn remove_selected_skill(&mut self) {
        let Some(modal) = self.skill_modal.as_mut() else {
            return;
        };
        let Some(target) = modal.targets.get_mut(modal.selected) else {
            return;
        };
        match remove_skill_at(&target.skill_path) {
            Ok(true) => {
                target.status = SkillInstallStatus::NotInstalled;
                let label = target.label;
                self.skill_targets = modal.targets.clone();
                self.set_status(format!("Removed freemux skill from {label}."), MsgKind::Ok);
            }
            Ok(false) => {
                let label = target.label;
                self.set_status(
                    format!("Skill is not installed for {label}."),
                    MsgKind::Info,
                );
            }
            Err(e) => self.set_status(format!("Skill remove failed: {e}"), MsgKind::Error),
        }
    }

    fn handle_skill_modal_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.skill_modal = None;
            }
            KeyCode::Tab => {
                if let Some(m) = self.skill_modal.as_mut() {
                    m.preview_focus = !m.preview_focus;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(m) = self.skill_modal.as_mut() {
                    if m.preview_focus {
                        m.preview_scroll = m.preview_scroll.saturating_sub(1);
                    } else {
                        m.selected = m.selected.saturating_sub(1);
                    }
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(m) = self.skill_modal.as_mut() {
                    if m.preview_focus {
                        m.preview_scroll += 1;
                    } else if m.selected + 1 < m.targets.len() {
                        m.selected += 1;
                    }
                }
            }
            KeyCode::PageUp => {
                if let Some(m) = self.skill_modal.as_mut() {
                    m.preview_scroll = m.preview_scroll.saturating_sub(10);
                }
            }
            KeyCode::PageDown => {
                if let Some(m) = self.skill_modal.as_mut() {
                    m.preview_scroll += 10;
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Char('i') => {
                self.install_selected_skill();
            }
            KeyCode::Char('a') | KeyCode::Char('A') => {
                self.install_all_detected_skills();
            }
            KeyCode::Char('x') | KeyCode::Char('d') => {
                self.remove_selected_skill();
            }
            KeyCode::Char('r') => {
                self.refresh_backends();
                self.open_skill_modal();
                self.set_status("Refreshed CLI & skill detection.", MsgKind::Info);
            }
            _ => {}
        }
    }

    pub fn clear_output(&mut self) {
        self.activity.clear();
        self.activity_back = 0;
        self.result = None;
        self.result_prompt.clear();
        self.result_scroll = 0;
        self.partial_out.clear();
        self.partial_err.clear();
        self.set_status("Output cleared.", MsgKind::Info);
    }

    fn use_selected_role(&mut self) {
        let selected = self
            .roles
            .get(self.role_sel)
            .map(|(name, _)| name.clone());
        let Some(name) = selected else {
            self.set_status(
                "No roles configured — add [agents.<name>] to freemux.toml.",
                MsgKind::Warn,
            );
            return;
        };
        self.set_selector_index(FieldId::Role, self.role_sel + 1);
        self.backend_idx = 0;
        self.tab = Tab::Run;
        self.run_focus = RunFocus::Field(FieldId::Prompt);
        self.set_status(
            format!("Role '{name}' selected — write a prompt, then Ctrl+R."),
            MsgKind::Info,
        );
    }

    fn use_selected_backend(&mut self) {
        let Some(info) = self.backends.get(self.backend_sel) else {
            return;
        };
        let backend = info.backend;
        let available = info.available;
        self.backend_idx = BackendKind::all()
            .iter()
            .position(|b| *b == backend)
            .map(|i| i + 1)
            .unwrap_or(0);
        self.tab = Tab::Run;
        self.run_focus = RunFocus::Field(FieldId::Prompt);
        if available {
            self.set_status(
                format!("Backend '{backend}' selected — write a prompt, then Ctrl+R."),
                MsgKind::Info,
            );
        } else {
            self.set_status(
                format!("Backend '{backend}' is not installed on PATH."),
                MsgKind::Warn,
            );
        }
    }

    // ----- role editor, templates & markdown import -------------------------

    fn default_backend_idx(&self) -> usize {
        self.backends
            .iter()
            .find(|b| b.available)
            .and_then(|info| BackendKind::all().iter().position(|b| *b == info.backend))
            .unwrap_or(0)
    }

    fn open_draft_from_role(
        &mut self,
        original: Option<String>,
        name: &str,
        role: &AgentRoleConfig,
    ) {
        self.roles_detail_focus = false;
        self.confirm_delete = None;
        self.template_picker = None;
        self.import_modal = None;
        self.role_draft = Some(RoleDraft {
            original,
            name: TextInput::new(name),
            description: TextInput::new(role.description.as_deref().unwrap_or("")),
            backend_idx: BackendKind::all()
                .iter()
                .position(|b| *b == role.backend)
                .unwrap_or(0),
            model: TextInput::new(role.model.as_deref().unwrap_or("")),
            cli_agent: TextInput::new(role.cli_agent.as_deref().unwrap_or("")),
            variant: TextInput::new(role.variant.as_deref().unwrap_or("")),
            perm_idx: role
                .permission
                .and_then(|p| PERMISSIONS.iter().position(|x| *x == p))
                .map(|i| i + 1)
                .unwrap_or(0),
            timeout: TextInput::new(&role.timeout_sec.map(|t| t.to_string()).unwrap_or_default()),
            isolate_idx: match role.isolate_state {
                None => 0,
                Some(true) => 1,
                Some(false) => 2,
            },
            prompt_file: TextInput::new(
                &role
                    .prompt_file
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
            ),
            system_prompt: TextArea::from_text(role.system_prompt.as_deref().unwrap_or("")),
            focus: RoleField::Name,
        });
    }

    /// Open the built-in role templates picker.
    pub fn open_template_picker(&mut self) {
        self.roles_detail_focus = false;
        self.confirm_delete = None;
        self.role_draft = None;
        self.import_modal = None;
        let backend_idx = self.default_backend_idx();
        self.template_picker = Some(TemplatePicker {
            templates: builtin_templates(),
            selected: 0,
            backend_idx,
            detail_focus: false,
            detail_scroll: 0,
        });
        self.set_status(
            "Built-in templates — ←→ backend · a add directly · Enter edit before saving · Esc close.",
            MsgKind::Info,
        );
    }

    pub fn add_selected_template(&mut self) {
        let Some(picker) = self.template_picker.as_ref() else {
            return;
        };
        let Some(tpl) = picker.templates.get(picker.selected) else {
            return;
        };
        let backend = picker.backend();
        let name = unique_role_name(tpl.name, &self.cfg.agents);
        let role = tpl.to_role_config(backend);
        self.cfg.agents.insert(name.clone(), role);
        self.rebuild_roles();
        self.template_picker = None;
        match self.persist_config() {
            Ok(path) => {
                self.select_role(&name);
                self.set_status(
                    format!(
                        "Added built-in role '{name}' ({backend}) to {}",
                        path.display()
                    ),
                    MsgKind::Ok,
                );
            }
            Err(err) => self.set_status(format!("Could not write config: {err}"), MsgKind::Error),
        }
    }

    pub fn edit_selected_template(&mut self) {
        let Some(picker) = self.template_picker.as_ref() else {
            return;
        };
        let Some(tpl) = picker.templates.get(picker.selected) else {
            return;
        };
        let backend = picker.backend();
        let suggested = unique_role_name(tpl.name, &self.cfg.agents);
        let role = tpl.to_role_config(backend);
        self.open_draft_from_role(None, &suggested, &role);
        self.set_status(
            format!("Template '{suggested}' loaded into editor — Ctrl+S saves, Esc cancels."),
            MsgKind::Info,
        );
    }

    /// Open the Markdown (`.md` file or folder) role importer.
    pub fn open_import_modal(&mut self) {
        self.roles_detail_focus = false;
        self.confirm_delete = None;
        self.role_draft = None;
        self.template_picker = None;
        let backend_idx = self.default_backend_idx();
        self.import_modal = Some(ImportModal {
            path: TextInput::default(),
            backend_idx,
            focus: ImportFocus::Path,
            candidates: Vec::new(),
            selected: 0,
            preview_scroll: 0,
            error: None,
        });
        self.set_status(
            "Import .md role(s) — paste or type a .md file/folder path and press Enter to scan.",
            MsgKind::Info,
        );
    }

    pub fn scan_import_path(&mut self) {
        let (raw_path, default_backend) = match self.import_modal.as_ref() {
            Some(modal) => (modal.path.value(), modal.backend()),
            None => return,
        };

        match load_roles_from_path(&raw_path, default_backend) {
            Ok(found) => {
                let count = found.len();
                if let Some(modal) = self.import_modal.as_mut() {
                    modal.candidates = found;
                    modal.selected = 0;
                    modal.preview_scroll = 0;
                    modal.error = None;
                    modal.focus = ImportFocus::List;
                }
                self.set_status(
                    format!(
                        "Found {count} Markdown role(s) — a import selected · A import all · Enter edit."
                    ),
                    MsgKind::Ok,
                );
            }
            Err(err) => {
                let msg = err.to_string();
                if let Some(modal) = self.import_modal.as_mut() {
                    modal.candidates.clear();
                    modal.selected = 0;
                    modal.error = Some(msg.clone());
                }
                self.set_status(msg, MsgKind::Error);
            }
        }
    }

    pub fn import_selected_candidate(&mut self) {
        let (cand, remaining) = match self.import_modal.as_ref() {
            Some(modal) => match modal.candidates.get(modal.selected) {
                Some(c) => (c.clone(), modal.candidates.len()),
                None => {
                    self.set_status("No scanned role selected — scan a path first.", MsgKind::Warn);
                    return;
                }
            },
            None => return,
        };

        let name = unique_role_name(&cand.name, &self.cfg.agents);
        self.cfg.agents.insert(name.clone(), cand.role);
        self.rebuild_roles();
        if remaining <= 1 {
            self.import_modal = None;
        }
        match self.persist_config() {
            Ok(path) => {
                self.select_role(&name);
                self.set_status(
                    format!("Imported role '{name}' to {}", path.display()),
                    MsgKind::Ok,
                );
            }
            Err(err) => self.set_status(format!("Could not write config: {err}"), MsgKind::Error),
        }
    }

    pub fn import_all_candidates(&mut self) {
        let candidates = match self.import_modal.as_ref() {
            Some(modal) if !modal.candidates.is_empty() => modal.candidates.clone(),
            _ => {
                self.set_status("No scanned roles to import — scan a path first.", MsgKind::Warn);
                return;
            }
        };

        let mut added_names = Vec::with_capacity(candidates.len());
        for cand in candidates {
            let name = unique_role_name(&cand.name, &self.cfg.agents);
            self.cfg.agents.insert(name.clone(), cand.role);
            added_names.push(name);
        }
        self.rebuild_roles();
        self.import_modal = None;

        match self.persist_config() {
            Ok(path) => {
                if let Some(first) = added_names.first() {
                    self.select_role(first);
                }
                self.set_status(
                    format!(
                        "Imported {} role(s) ({}) to {}",
                        added_names.len(),
                        added_names.join(", "),
                        path.display()
                    ),
                    MsgKind::Ok,
                );
            }
            Err(err) => self.set_status(format!("Could not write config: {err}"), MsgKind::Error),
        }
    }

    pub fn edit_selected_candidate(&mut self) {
        let cand = match self.import_modal.as_ref() {
            Some(modal) => modal.candidates.get(modal.selected).cloned(),
            None => None,
        };
        let Some(cand) = cand else {
            self.set_status("No scanned role selected — scan a path first.", MsgKind::Warn);
            return;
        };
        let suggested = unique_role_name(&cand.name, &self.cfg.agents);
        self.open_draft_from_role(None, &suggested, &cand.role);
        self.set_status(
            format!("Imported role '{suggested}' loaded into editor — Ctrl+S saves, Esc cancels."),
            MsgKind::Info,
        );
    }

    /// Open an empty role form.
    pub fn open_new_role(&mut self) {
        self.roles_detail_focus = false;
        self.confirm_delete = None;
        self.template_picker = None;
        self.import_modal = None;
        let backend_idx = self.default_backend_idx();
        self.role_draft = Some(RoleDraft {
            original: None,
            name: TextInput::default(),
            description: TextInput::default(),
            backend_idx,
            model: TextInput::default(),
            cli_agent: TextInput::default(),
            variant: TextInput::default(),
            perm_idx: 0,
            timeout: TextInput::default(),
            isolate_idx: 0,
            prompt_file: TextInput::default(),
            system_prompt: TextArea::default(),
            focus: RoleField::Name,
        });
        self.set_status(
            "New role — Tab to move between fields, Ctrl+S saves, Esc cancels.",
            MsgKind::Info,
        );
    }

    /// Load the selected role into the editor.
    pub fn open_edit_role(&mut self) {
        let selected = self.roles.get(self.role_sel).cloned();
        let Some((name, role)) = selected else {
            self.set_status("No role selected — press n to create one.", MsgKind::Warn);
            return;
        };
        self.open_draft_from_role(Some(name.clone()), &name, &role);
        self.set_status(
            format!("Editing role '{name}' — Ctrl+S saves, Esc cancels."),
            MsgKind::Info,
        );
    }

    /// Validate the open draft and write it to the config file.
    pub fn save_role_draft(&mut self) {
        let Some(draft) = self.role_draft.take() else {
            return;
        };

        let (name, role) = match self.build_role(&draft) {
            Ok(built) => built,
            Err(msg) => {
                self.role_draft = Some(draft);
                self.set_status(msg, MsgKind::Error);
                return;
            }
        };

        if let Some(original) = draft
            .original
            .as_ref()
            .filter(|original| original.as_str() != name)
        {
            self.cfg.agents.remove(original);
        }
        self.cfg.agents.insert(name.clone(), role);
        self.rebuild_roles();

        match self.persist_config() {
            Ok(path) => {
                self.select_role(&name);
                match self.prompt_file_warning(&name) {
                    Some(warning) => self.set_status(
                        format!("Saved '{name}' to {} — {warning}", path.display()),
                        MsgKind::Warn,
                    ),
                    None => self.set_status(
                        format!("Saved role '{name}' to {}", path.display()),
                        MsgKind::Ok,
                    ),
                }
            }
            Err(err) => self.set_status(format!("Could not write config: {err}"), MsgKind::Error),
        }
    }

    fn build_role(&self, draft: &RoleDraft) -> Result<(String, AgentRoleConfig), String> {
        let name = draft.name.value().trim().to_string();
        if name.is_empty() {
            return Err("Role name cannot be empty.".to_string());
        }
        if !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err("Role name may only contain letters, digits, '-' and '_'.".to_string());
        }
        if draft.original.as_deref() != Some(name.as_str()) && self.cfg.agents.contains_key(&name) {
            return Err(format!("A role named '{name}' already exists."));
        }

        let timeout = match draft.timeout.value().trim() {
            "" => None,
            raw => match raw.parse::<u64>() {
                Ok(v) if v >= 5 => Some(v),
                Ok(_) => return Err("Timeout must be at least 5 seconds.".to_string()),
                Err(_) => return Err("Timeout must be a whole number of seconds.".to_string()),
            },
        };

        let system_prompt = draft.system_prompt.text();
        let backends = BackendKind::all();
        let role = AgentRoleConfig {
            description: non_empty(draft.description.value()),
            backend: backends[draft.backend_idx.min(backends.len() - 1)],
            model: non_empty(draft.model.value()),
            cli_agent: non_empty(draft.cli_agent.value()),
            variant: non_empty(draft.variant.value()),
            permission: draft
                .perm_idx
                .checked_sub(1)
                .and_then(|i| PERMISSIONS.get(i).copied()),
            prompt_file: non_empty(draft.prompt_file.value()).map(PathBuf::from),
            system_prompt: if system_prompt.trim().is_empty() {
                None
            } else {
                Some(system_prompt)
            },
            timeout_sec: timeout,
            isolate_state: match draft.isolate_idx {
                1 => Some(true),
                2 => Some(false),
                _ => None,
            },
            fallback: draft
                .original
                .as_deref()
                .and_then(|orig| self.cfg.agents.get(orig))
                .map(|existing| existing.fallback.clone())
                .unwrap_or_default(),
        };
        Ok((name, role))
    }

    /// Delete the selected role; the first press only arms the confirmation.
    pub fn request_delete_role(&mut self) {
        let selected = self.roles.get(self.role_sel).map(|(name, _)| name.clone());
        let Some(name) = selected else {
            self.set_status("No role to delete — press n to create one.", MsgKind::Warn);
            return;
        };

        if self.confirm_delete.as_deref() != Some(name.as_str()) {
            self.confirm_delete = Some(name.clone());
            self.set_status(
                format!("Press d again to delete '{name}' — Esc cancels."),
                MsgKind::Warn,
            );
            return;
        }

        self.confirm_delete = None;
        self.cfg.agents.remove(&name);
        self.rebuild_roles();
        match self.persist_config() {
            Ok(path) => self.set_status(
                format!("Deleted role '{name}' ({})", path.display()),
                MsgKind::Ok,
            ),
            Err(err) => self.set_status(format!("Could not write config: {err}"), MsgKind::Error),
        }
    }

    fn prompt_file_warning(&self, name: &str) -> Option<String> {
        let role = self.cfg.agents.get(name)?;
        self.cfg
            .resolve_role_prompt(role)
            .err()
            .map(|e| format!("prompt file problem: {e}"))
    }

    fn config_save_path(&self) -> PathBuf {
        if let Some(path) = &self.cfg.loaded_from {
            return path.clone();
        }
        if let Ok(env) = std::env::var("FREEMUX_CONFIG") {
            let trimmed = env.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("freemux.toml")
    }

    /// Write the configuration to disk and reload it so the in-memory config
    /// path and prompt base directory match the file.
    fn persist_config(&mut self) -> Result<PathBuf, String> {
        let path = self.config_save_path();
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let text = toml::to_string_pretty(&self.cfg).map_err(|e| e.to_string())?;
        std::fs::write(&path, text).map_err(|e| e.to_string())?;
        if let Ok(reloaded) = AppConfig::load(Some(&path)) {
            self.cfg = reloaded;
            self.rebuild_roles();
        }
        Ok(path)
    }

    fn rebuild_roles(&mut self) {
        self.roles = self
            .cfg
            .agents
            .iter()
            .map(|(name, role)| (name.clone(), role.clone()))
            .collect();
        self.role_sel = self.role_sel.min(self.roles.len().saturating_sub(1));
        if self.role_idx > self.roles.len() {
            self.set_selector_index(FieldId::Role, 0);
        }
        self.roles_detail_scroll = 0;
    }

    fn select_role(&mut self, name: &str) {
        if let Some(idx) = self.roles.iter().position(|(n, _)| n == name) {
            self.role_sel = idx;
            self.roles_detail_scroll = 0;
        }
    }

    fn continue_selected_session(&mut self) {
        let selected = self.history.get(self.history_sel).map(|entry| {
            (
                entry.label.clone(),
                entry.backend,
                entry.session_id.clone(),
            )
        });
        let Some((label, backend, session_id)) = selected else {
            self.set_status("No runs yet.", MsgKind::Warn);
            return;
        };
        let Some(session_id) = session_id else {
            self.set_status("Selected run has no session id.", MsgKind::Warn);
            return;
        };

        self.session.set_value(&session_id);
        let role_idx = self
            .roles
            .iter()
            .position(|(name, _)| *name == label)
            .map(|i| i + 1)
            .unwrap_or(0);
        self.set_selector_index(FieldId::Role, role_idx);
        if self.role_idx == 0 {
            self.backend_idx = BackendKind::all()
                .iter()
                .position(|b| *b == backend)
                .map(|i| i + 1)
                .unwrap_or(0);
        }
        self.tab = Tab::Run;
        self.run_focus = RunFocus::Field(FieldId::Prompt);
        self.set_status(
            format!("Session {session_id} loaded — write a follow-up prompt, then Ctrl+R."),
            MsgKind::Info,
        );
    }

    fn write_selected_result(&mut self) {
        let entry = self.history.get(self.history_sel).cloned();
        let Some(entry) = entry else {
            self.set_status("No runs yet.", MsgKind::Warn);
            return;
        };
        let cwd = self.cwd.value();
        let dir = if cwd.trim().is_empty() {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        } else {
            PathBuf::from(cwd.trim())
        };
        let file_name = format!(
            "freemux-run-{:02}-{}.md",
            entry.index,
            sanitize_label(&entry.label)
        );
        let path = dir.join(file_name);
        let body = format!(
            "# freemux run #{}\n\n- label: {}\n- backend: {}\n- model: {}\n- status: {}\n- elapsed_ms: {}\n- session_id: {}\n\n## Prompt\n\n{}\n\n## Result\n\n{}\n",
            entry.index,
            entry.label,
            entry.backend,
            entry.model.as_deref().unwrap_or("(default)"),
            entry.status,
            entry.elapsed_ms,
            entry.session_id.as_deref().unwrap_or("-"),
            entry.prompt,
            entry.result
        );
        match std::fs::write(&path, body) {
            Ok(()) => self.set_status(format!("Wrote {}", path.display()), MsgKind::Ok),
            Err(e) => self.set_status(format!("Write failed: {e}"), MsgKind::Error),
        }
    }

    /// Validate the form and spawn the selected backend as a background task.
    pub fn start_run(&mut self) {
        if self.active.is_some() {
            self.set_status(
                "A run is already active (Esc×2 or Ctrl+X to interrupt).",
                MsgKind::Warn,
            );
            return;
        }

        let prompt = self.prompt.text();
        if prompt.trim().is_empty() {
            self.set_status("Prompt is empty.", MsgKind::Warn);
            self.tab = Tab::Run;
            self.run_focus = RunFocus::Field(FieldId::Prompt);
            return;
        }

        let cwd = self.run_cwd();

        let mut files = parse_attached_files(&self.files.value());
        let mut memory_attached = false;
        // Read fresh for the run: the cached copy is only for the Memory row.
        let claude = self.read_claude_context();
        if let Ok(Some(mem_path)) = memory::export_memory_context(
            &self.thread,
            Path::new(&cwd),
            Some(&claude),
            self.memory_mode,
        ) {
            let mem_str = mem_path.to_string_lossy().replace('\\', "/");
            if !mem_str.is_empty() && !files.iter().any(|f| f == &mem_str) {
                files.insert(0, mem_str);
            }
            memory_attached = true;
        }
        let attached = self.attached_summary(&claude, memory_attached, Path::new(&cwd));
        // Only attach standalone IDE context file when Memory is Off or base_session isn't fused yet.
        let fused_in_memory = memory_attached && self.thread.base_session.is_some();
        if !fused_in_memory && let Some(ctx) = &self.ide_context {
            let ctx_path = ctx.context_path.to_string_lossy().replace('\\', "/");
            if !ctx_path.is_empty() && !files.iter().any(|f| f == &ctx_path) {
                files.insert(0, ctx_path);
            }
        }

        let chain_spec = self.chain.value();
        let chain_trimmed = chain_spec.trim();
        if !chain_trimmed.is_empty() {
            let (pipeline_name, pipe_cfg) =
                match crate::pipeline::resolve_pipeline_spec(&self.cfg, chain_trimmed) {
                    Ok(resolved) => resolved,
                    Err(msg) => {
                        self.set_status(msg, MsgKind::Error);
                        return;
                    }
                };
            let cwd_path = PathBuf::from(&cwd);
            if !cwd_path.is_dir() {
                self.set_status(
                    format!("Working directory does not exist or is not a directory: {cwd}"),
                    MsgKind::Error,
                );
                return;
            }
            let first_backend = pipe_cfg
                .steps
                .first()
                .and_then(|s| s.backend)
                .or_else(|| {
                    pipe_cfg
                        .steps
                        .first()
                        .and_then(|s| s.agent.as_deref())
                        .and_then(|a| self.cfg.agents.get(a))
                        .map(|r| r.backend)
                })
                .unwrap_or(BackendKind::Opencode);
            let label = format!("chain: {chain_trimmed}");
            let step_count = pipe_cfg.steps.len();

            let (event_tx, mut event_rx) = mpsc::unbounded_channel::<ProcessEvent>();
            let (cancel_tx, cancel_rx) = watch::channel(false);

            let forward_tx = self.run_tx.clone();
            tokio::spawn(async move {
                while let Some(ev) = event_rx.recv().await {
                    if forward_tx.send(RunEvent::Output(ev)).is_err() {
                        break;
                    }
                }
            });

            let cfg_clone = self.cfg.clone();
            let req = crate::pipeline::PipelineRequest {
                pipeline_name,
                steps: pipe_cfg.steps,
                initial_prompt: prompt.clone(),
                cwd: cwd_path,
                files,
                stop_on_error: pipe_cfg.stop_on_error,
                default_worktree: self.worktree_enabled,
                default_verify: None,
                events: Some(event_tx),
                cancel: Some(cancel_rx),
                questions: Some(self.question_sink()),
            };
            let done_tx = self.run_tx.clone();
            tokio::spawn(async move {
                let result = crate::pipeline::execute_pipeline(&cfg_clone, req)
                    .await
                    .map(|p| p.into_run_result())
                    .map_err(|e| format!("{e:#}"));
                let _ = done_tx.send(RunEvent::Finished(result));
            });

            self.begin_active_run(
                label,
                first_backend,
                prompt,
                cancel_tx,
                format!("▶ chain: {chain_trimmed} ({step_count} steps) · cwd={cwd}"),
            );
            if let Some(note) = attached {
                self.push_activity(ActivityKind::Info, note);
            }
            return;
        }

        let model = self.model.value();
        let session = self.session.value();

        let args = RunAgentArgs {
            agent: self.role_name(),
            backend: self.backend_choice(),
            prompt: prompt.clone(),
            cwd: cwd.clone(),
            model: if model.trim().is_empty() {
                None
            } else {
                Some(model.trim().to_string())
            },
            cli_agent: None,
            variant: None,
            permission: self.permission_choice(),
            files,
            session_id: if session.trim().is_empty() {
                None
            } else {
                Some(session.trim().to_string())
            },
            timeout_sec: None,
            isolate_state: None,
            fallback: Vec::new(),
            worktree: self.worktree_enabled,
            verify: None,
        };

        let mut req = match resolve_run_request(&self.cfg, args) {
            Ok(req) => req,
            Err(msg) => {
                self.set_status(msg, MsgKind::Error);
                return;
            }
        };

        let label = req
            .agent_name
            .clone()
            .unwrap_or_else(|| req.backend.to_string());
        let backend = req.backend;
        let model_label = req.model.clone().unwrap_or_else(|| "(default)".to_string());

        let (event_tx, mut event_rx) = mpsc::unbounded_channel::<ProcessEvent>();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        req.events = Some(event_tx);
        req.cancel = Some(cancel_rx);
        req.questions = Some(self.question_sink());

        let forward_tx = self.run_tx.clone();
        tokio::spawn(async move {
            while let Some(ev) = event_rx.recv().await {
                if forward_tx.send(RunEvent::Output(ev)).is_err() {
                    break;
                }
            }
        });

        let done_tx = self.run_tx.clone();
        tokio::spawn(async move {
            let result = execute_backend(req).await.map_err(|e| format!("{e:#}"));
            let _ = done_tx.send(RunEvent::Finished(result));
        });

        self.begin_active_run(
            label,
            backend,
            prompt,
            cancel_tx,
            format!("▶ {backend} · {model_label} · cwd={cwd}"),
        );
        if let Some(note) = attached {
            self.push_activity(ActivityKind::Info, note);
        }
    }

    fn begin_active_run(
        &mut self,
        label: String,
        backend: BackendKind,
        prompt: String,
        cancel_tx: watch::Sender<bool>,
        banner: String,
    ) {
        self.last_prompt = prompt.clone();
        self.last_worktree_path = None;
        self.prompt.clear();
        self.file_picker = None;
        self.esc_interrupt_at = None;
        self.cancel_tx = Some(cancel_tx);
        // Step 1..len ahead, so any tip but the one just shown.
        let tips = super::ui::TIPS.len();
        self.tip_idx = (self.tip_idx + 1 + random_number() % (tips - 1)) % tips;
        self.active = Some(ActiveRun {
            label: label.clone(),
            backend,
            prompt: prompt.clone(),
            started: Instant::now(),
            cancel_requested: false,
        });

        self.activity.clear();
        self.activity_back = 0;
        self.result = None;
        self.result_prompt = prompt.clone();
        self.result_scroll = 0;
        self.partial_out.clear();
        self.partial_err.clear();
        self.push_activity(ActivityKind::Info, banner);
        let prompt_preview: String = prompt
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !prompt_preview.is_empty() {
            self.push_activity(ActivityKind::Info, format!("prompt: {prompt_preview}"));
        }
        self.tab = Tab::Run;
        self.set_status(format!("Running {label}…"), MsgKind::Info);
    }

    pub fn request_cancel(&mut self) {
        let Some(active) = self.active.as_mut() else {
            self.set_status("No active run.", MsgKind::Info);
            return;
        };
        if active.cancel_requested {
            return;
        }
        self.esc_interrupt_at = None;
        active.cancel_requested = true;
        if let Some(tx) = &self.cancel_tx {
            let _ = tx.send(true);
        }
        self.push_activity(ActivityKind::Warn, "cancel requested…");
        self.set_status("Cancelling run…", MsgKind::Warn);
    }

    /// Apply one event coming from a running subagent.
    pub fn handle_run_event(&mut self, event: RunEvent) {
        match event {
            RunEvent::Output(ProcessEvent::Stdout(chunk)) => self.ingest_stdout(&chunk),
            RunEvent::Output(ProcessEvent::Stderr(chunk)) => self.ingest_stderr(&chunk),
            RunEvent::Finished(result) => self.finish_run(result),
            RunEvent::QuotaUpdated(backend, status) => self.apply_quota(backend, status),
            RunEvent::Question(ask) => self.enqueue_question(ask),
            RunEvent::SessionsFound { load_id, sessions } => {
                if let Some(picker) = self.session_picker.as_mut()
                    && picker.load_id == load_id
                {
                    picker.add_sessions(sessions);
                }
            }
            RunEvent::SessionScanDone { load_id } => {
                if let Some(picker) = self.session_picker.as_mut()
                    && picker.load_id == load_id
                {
                    picker.finish_loading();
                }
            }
        }
    }

    fn ingest_stdout(&mut self, chunk: &str) {
        self.partial_out.push_str(chunk);
        while let Some(idx) = self.partial_out.find('\n') {
            let line: String = self.partial_out.drain(..=idx).collect();
            if let Some(rest) = line.trim().strip_prefix("[worktree] isolated at ") {
                let p = rest.trim();
                if !p.is_empty() {
                    self.last_worktree_path = Some(p.to_string());
                }
            }
            if let Some((kind, text)) = summarize_stdout_line(&line) {
                self.push_summarized(kind, text);
            }
        }
        if self.partial_out.len() > 64 * 1024 {
            self.partial_out.clear();
        }
    }

    /// Push a summarized event; reasoning text is word-wrapped into several dim lines.
    fn push_summarized(&mut self, kind: ActivityKind, text: String) {
        if kind != ActivityKind::Thinking {
            self.push_activity(kind, text);
            return;
        }
        for line in wrap_thinking(&text, 96, 12) {
            self.push_activity(ActivityKind::Thinking, line);
        }
    }

    fn ingest_stderr(&mut self, chunk: &str) {
        self.partial_err.push_str(chunk);
        while let Some(idx) = self.partial_err.find('\n') {
            let line: String = self.partial_err.drain(..=idx).collect();
            if let Some((kind, text)) = summarize_stderr_line(&line) {
                self.push_activity(kind, text);
            }
        }
        if self.partial_err.len() > 64 * 1024 {
            self.partial_err.clear();
        }
    }

    fn flush_partials(&mut self) {
        let out = std::mem::take(&mut self.partial_out);
        if let Some((kind, text)) = summarize_stdout_line(&out) {
            self.push_summarized(kind, text);
        }
        let err = std::mem::take(&mut self.partial_err);
        if let Some((kind, text)) = summarize_stderr_line(&err) {
            self.push_activity(kind, text);
        }
    }

    /// Questions waiting behind the one on screen.
    pub fn question_backlog(&self) -> usize {
        self.question_queue.len()
    }

    /// Channel a run uses to ask the user questions; they arrive as `RunEvent::Question`.
    fn question_sink(&self) -> QuestionSink {
        let (tx, mut rx) = mpsc::unbounded_channel::<QuestionAsk>();
        let forward = self.run_tx.clone();
        tokio::spawn(async move {
            while let Some(ask) = rx.recv().await {
                if forward.send(RunEvent::Question(ask)).is_err() {
                    break;
                }
            }
        });
        tx
    }

    fn enqueue_question(&mut self, ask: QuestionAsk) {
        if self.active.is_none() {
            // The run already ended; nobody is waiting any more.
            let _ = ask.reply.send(QuestionReply::Dismiss);
            return;
        }
        if ask.questions.is_empty() {
            let _ = ask.reply.send(QuestionReply::Answers(Vec::new()));
            return;
        }
        for q in &ask.questions {
            self.push_activity(ActivityKind::Warn, format!("? {} asks: {}", ask.backend, q.question));
        }
        if self.question.is_none() {
            self.question = Some(QuestionPanel::new(ask));
        } else {
            self.question_queue.push_back(ask);
        }
        self.set_status(
            "The agent is asking you a question — answer it in the panel (Esc dismisses).",
            MsgKind::Warn,
        );
    }

    fn handle_question_key(&mut self, key: KeyEvent) {
        let Some(panel) = self.question.as_mut() else {
            return;
        };
        match panel.handle_key(key) {
            QuestionOutcome::Pending => return,
            QuestionOutcome::Submit(answers) => {
                let summary: Vec<String> = panel
                    .questions
                    .iter()
                    .zip(&answers)
                    .map(|(q, a)| {
                        let label = if q.header.is_empty() { &q.question } else { &q.header };
                        let picked = if a.is_empty() { "(unanswered)".to_string() } else { a.join(", ") };
                        format!("{label}: {picked}")
                    })
                    .collect();
                panel.send(QuestionReply::Answers(answers));
                self.push_activity(ActivityKind::Info, format!("answered: {}", summary.join(" · ")));
                self.set_status("Answer sent — the agent continues.", MsgKind::Ok);
            }
            QuestionOutcome::Dismiss => {
                panel.send(QuestionReply::Dismiss);
                self.push_activity(ActivityKind::Warn, "question dismissed");
                self.set_status("Question dismissed.", MsgKind::Warn);
            }
        }
        self.question = self.question_queue.pop_front().map(QuestionPanel::new);
    }

    fn finish_run(&mut self, result: Result<RunResult, String>) {
        // Dropping the reply senders dismisses anything still unanswered.
        self.question = None;
        self.question_queue.clear();
        let active = self.active.take();
        let cancelled = active.as_ref().map(|a| a.cancel_requested).unwrap_or(false);
        let prompt = active.as_ref().map(|a| a.prompt.clone()).unwrap_or_default();
        let label = active
            .as_ref()
            .map(|a| a.label.clone())
            .unwrap_or_else(|| "run".to_string());
        self.cancel_tx = None;
        self.esc_interrupt_at = None;
        self.flush_partials();

        let (
            status,
            backend,
            model,
            session_id,
            elapsed_ms,
            text,
            fallback_from,
            attempted_backends,
            worktree_diff,
        ) = match result {
            Ok(mut res) => {
                if cancelled {
                    res.status = "cancelled".to_string();
                }
                (
                    res.status.clone(),
                    res.backend,
                    res.model.clone(),
                    res.session_id.clone(),
                    res.execution_time_ms,
                    res.result.clone(),
                    res.fallback_from,
                    res.attempted_backends.clone(),
                    res.worktree.clone(),
                )
            }
            Err(err) => (
                "error".to_string(),
                self.effective_backend().unwrap_or(BackendKind::Opencode),
                None,
                None,
                0,
                err,
                None,
                Vec::new(),
                None,
            ),
        };

        match status.as_str() {
            "success" => self.mascot.react(Reaction::Happy),
            "cancelled" => {}
            _ => self.mascot.react(Reaction::Hurt),
        }

        let kind = match status.as_str() {
            "success" => ActivityKind::Info,
            "timeout" | "cancelled" => ActivityKind::Warn,
            _ => ActivityKind::Error,
        };
        self.push_activity(
            kind,
            format!(
                "── {status} · {:.1}s{} ──",
                elapsed_ms as f64 / 1000.0,
                session_id
                    .as_deref()
                    .map(|s| format!(" · session {s}"))
                    .unwrap_or_default()
            ),
        );

        if let Some(wt) = &worktree_diff {
            self.last_worktree_path = Some(wt.worktree_path.clone());
        }
        let wt_notice = worktree_diff.as_ref().map(|wt| {
            format!(
                " · diff: {} file(s) (+{} -{}) [F6]",
                wt.files_changed, wt.insertions, wt.deletions
            )
        });
        let fb_notice = fallback_from.map(|orig| format!(" · fallback {orig}→{backend}"));

        self.result = Some(RunResult {
            status: status.clone(),
            backend,
            agent: None,
            model: model.clone(),
            result: text.clone(),
            session_id: session_id.clone(),
            exit_code: None,
            execution_time_ms: elapsed_ms,
            stderr_excerpt: None,
            fallback_from,
            attempted_backends,
            worktree: worktree_diff,
        });
        self.result_prompt = prompt.clone();
        self.result_scroll = 0;

        if memory::should_record_turn(self.memory_mode, &status, &prompt, &text) {
            let cwd_now = self.effective_cwd().to_string_lossy().into_owned();
            let _ = self.thread.record_turn(
                backend.as_str(),
                model.clone(),
                &status,
                &prompt,
                &text,
                Some(&cwd_now),
            );
        }

        self.history.push(HistoryEntry {
            index: self.history.len() + 1,
            label,
            backend,
            model,
            status: status.clone(),
            elapsed_ms,
            session_id,
            prompt,
            result: text,
        });
        self.history_sel = self.history.len() - 1;

        let msg_kind = match status.as_str() {
            "success" => MsgKind::Ok,
            "timeout" | "cancelled" => MsgKind::Warn,
            _ => MsgKind::Error,
        };
        self.set_status(
            format!(
                "Run finished: {status} ({:.1}s){}{}",
                elapsed_ms as f64 / 1000.0,
                fb_notice.unwrap_or_default(),
                wt_notice.unwrap_or_default(),
            ),
            msg_kind,
        );
    }
}

fn handle_textarea_key(area: &mut TextArea, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    // Windows AltGr (Turkish Q `@`, `\`, `[`, `]`, `{`, `}`, `|`, `~`) sends CONTROL | ALT.
    if ctrl && alt {
        if let KeyCode::Char(c) = key.code
            && !c.is_control()
        {
            area.insert_char(c);
        }
        return;
    }

    if ctrl {
        match key.code {
            KeyCode::Char('a' | 'A') => area.select_all(),
            KeyCode::Char('d' | 'D') => area.clear(),
            KeyCode::Char('j' | 'J') | KeyCode::Enter => area.insert_newline(),
            KeyCode::Char('w' | 'W' | 'h' | 'H') | KeyCode::Backspace => area.delete_word_back(),
            KeyCode::Delete => area.delete_word_forward(),
            KeyCode::Char('u' | 'U') => area.delete_to_line_start(),
            KeyCode::Char('k' | 'K') => area.delete_to_line_end(),
            KeyCode::Left => area.word_left(),
            KeyCode::Right => area.word_right(),
            KeyCode::Home => area.jump_top(),
            KeyCode::End => area.jump_bottom(),
            _ => {}
        }
        return;
    }

    if alt {
        match key.code {
            KeyCode::Backspace => area.delete_word_back(),
            KeyCode::Char('d' | 'D') | KeyCode::Delete => area.delete_word_forward(),
            KeyCode::Left | KeyCode::Char('b' | 'B') => area.word_left(),
            KeyCode::Right | KeyCode::Char('f' | 'F') => area.word_right(),
            _ => {}
        }
        return;
    }

    match key.code {
        KeyCode::Char(c) => area.insert_char(c),
        KeyCode::Enter => area.insert_newline(),
        KeyCode::Backspace => area.backspace(),
        KeyCode::Delete => area.delete(),
        KeyCode::Left => area.left(),
        KeyCode::Right => area.right(),
        KeyCode::Up => area.up(),
        KeyCode::Down => area.down(),
        KeyCode::PageUp => area.page_up(10),
        KeyCode::PageDown => area.page_down(10),
        KeyCode::Home => area.home(),
        KeyCode::End => area.end(),
        _ => {}
    }
}

fn handle_textinput_key(input: &mut TextInput, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    // Windows AltGr (Turkish Q `@`, `\`, `[`, `]`, `{`, `}`, `|`, `~`) sends CONTROL | ALT.
    if ctrl && alt {
        if let KeyCode::Char(c) = key.code
            && !c.is_control()
        {
            input.insert(c);
        }
        return;
    }

    if ctrl {
        match key.code {
            KeyCode::Char('a' | 'A') => input.select_all(),
            KeyCode::Char('d' | 'D') => input.clear(),
            KeyCode::Char('w' | 'W' | 'h' | 'H') | KeyCode::Backspace => input.delete_word_back(),
            KeyCode::Delete => input.delete_word_forward(),
            KeyCode::Char('u' | 'U') => input.delete_to_start(),
            KeyCode::Char('k' | 'K') => input.delete_to_end(),
            KeyCode::Left => input.word_left(),
            KeyCode::Right => input.word_right(),
            KeyCode::Home => input.home(),
            KeyCode::End => input.end(),
            _ => {}
        }
        return;
    }

    if alt {
        match key.code {
            KeyCode::Backspace => input.delete_word_back(),
            KeyCode::Char('d' | 'D') | KeyCode::Delete => input.delete_word_forward(),
            KeyCode::Left | KeyCode::Char('b' | 'B') => input.word_left(),
            KeyCode::Right | KeyCode::Char('f' | 'F') => input.word_right(),
            _ => {}
        }
        return;
    }

    match key.code {
        KeyCode::Char(c) => input.insert(c),
        KeyCode::Backspace => input.backspace(),
        KeyCode::Delete => input.delete(),
        KeyCode::Left => input.left(),
        KeyCode::Right => input.right(),
        KeyCode::Home => input.home(),
        KeyCode::End => input.end(),
        _ => {}
    }
}

fn apply_delta(value: usize, delta: i32) -> usize {
    if delta >= 0 {
        value.saturating_add(delta as usize)
    } else {
        value.saturating_sub(delta.unsigned_abs() as usize)
    }
}

fn non_empty(value: String) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn sanitize_label(label: &str) -> String {
    let cleaned: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "run".to_string()
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_event_updates_backend_row() {
        let mut app = test_app();
        let status = crate::quota::QuotaStatus::unknown("local", None, None);
        app.handle_run_event(RunEvent::QuotaUpdated(BackendKind::Codex, status.clone()));
        let row = app.backends.iter().find(|b| b.backend == BackendKind::Codex).unwrap();
        assert_eq!(row.quota.as_ref(), Some(&status));
    }

    fn test_app() -> App {
        let cfg = AppConfig::default();
        let (tx, _rx) = mpsc::unbounded_channel();
        App::new(cfg, tx)
    }

    #[test]
    fn memory_mode_is_remembered_across_launches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory_mode");

        let mut app = test_app();
        app.restore_memory_mode(path.clone());
        assert_eq!(app.memory_mode, MemoryMode::Thread);
        app.cycle_selector(FieldId::Memory, 1);
        assert_eq!(app.memory_mode, MemoryMode::ThreadAndProject);

        let mut next = test_app();
        next.restore_memory_mode(path);
        assert_eq!(next.memory_mode, MemoryMode::ThreadAndProject);
    }

    #[test]
    fn the_run_log_names_what_was_attached() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir(repo.path().join(".git")).unwrap();
        std::fs::write(repo.path().join("CLAUDE.md"), "rules").unwrap();
        let root = claude_context::repo_roots(repo.path()).main;
        let memory_dir = claude_context::memory_dir(home.path(), &root);
        std::fs::create_dir_all(&memory_dir).unwrap();
        std::fs::write(memory_dir.join("MEMORY.md"), "- index").unwrap();

        let mut app = test_app();
        app.claude_home = Some(home.path().to_path_buf());
        app.cwd = TextInput::new(&repo.path().display().to_string());
        let pick = |app: &mut App, kind: BackendKind| {
            app.backend_idx = 1 + BackendKind::all().iter().position(|b| *b == kind).unwrap();
        };
        let cwd = repo.path();

        pick(&mut app, BackendKind::Opencode);
        assert_eq!(app.attached_summary(&ClaudeContext::default(), false, cwd), None);
        app.memory_mode = MemoryMode::ThreadAndProject;
        let claude = app.read_claude_context();
        assert_eq!(
            app.attached_summary(&claude, true, cwd).unwrap(),
            "memory attached: CLAUDE.md · Claude memory (1 file)"
        );
        pick(&mut app, BackendKind::Claude);
        let claude = app.read_claude_context();
        assert_eq!(
            app.attached_summary(&claude, false, cwd).unwrap(),
            "memory: claude loads its own CLAUDE.md and memory"
        );
    }

    #[test]
    fn claude_context_follows_mode_and_backend() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir(repo.path().join(".git")).unwrap();
        std::fs::write(repo.path().join("CLAUDE.md"), "rules").unwrap();

        let mut app = test_app();
        app.claude_home = Some(home.path().to_path_buf());
        app.cwd = TextInput::new(&repo.path().display().to_string());
        let pick = |app: &mut App, kind: BackendKind| {
            app.backend_idx = 1 + BackendKind::all().iter().position(|b| *b == kind).unwrap();
        };

        pick(&mut app, BackendKind::Opencode);
        assert!(app.read_claude_context().is_empty(), "thread mode adds nothing");
        app.memory_mode = MemoryMode::ThreadAndProject;
        assert_eq!(app.read_claude_context().claude_md.as_deref(), Some("rules"));
        pick(&mut app, BackendKind::Claude);
        assert!(app.read_claude_context().is_empty());
        app.cfg.defaults.fallback = vec![BackendKind::Opencode];
        assert!(app.read_claude_context().claude_md.is_some(), "fallback needs it");
        app.cfg.defaults.fallback.clear();
        app.worktree_enabled = true;
        assert!(app.read_claude_context().claude_md.is_some(), "worktree needs it");
        app.worktree_enabled = false;
        app.chain = TextInput::new("opencode,claude");
        assert!(app.read_claude_context().claude_md.is_some(), "a chain carries all");
    }

    #[test]
    fn permission_choice_is_remembered_across_launches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("permission");

        let mut app = test_app();
        app.restore_permission(path.clone());
        assert_eq!(app.permission_choice(), None);
        app.cycle_selector(FieldId::Permission, 2);
        assert_eq!(app.permission_choice(), Some(PermissionMode::SafeEdit));

        let mut next = test_app();
        next.restore_permission(path.clone());
        assert_eq!(next.permission_choice(), Some(PermissionMode::SafeEdit));

        next.cycle_selector(FieldId::Permission, -2);
        let mut third = test_app();
        third.restore_permission(path);
        assert_eq!(third.permission_choice(), None);
    }

    #[test]
    fn remembered_permission_does_not_override_a_role() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("permission");
        std::fs::write(&path, "yolo\n").unwrap();
        let cfg: AppConfig = toml::from_str(
            "[agents.reviewer]\nbackend = \"opencode\"\npermission = \"read-only\"\n",
        )
        .unwrap();
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut app = App::new(cfg, tx);
        app.restore_permission(path);

        app.cycle_selector(FieldId::Role, 1);
        assert_eq!(app.permission_choice(), None);
        assert_eq!(app.effective_permission(), PermissionMode::ReadOnly);

        app.cycle_selector(FieldId::Role, -1);
        assert_eq!(app.permission_choice(), Some(PermissionMode::Yolo));

        // Picking the role from the Roles tab behaves the same way.
        app.role_sel = 0;
        app.use_selected_role();
        assert_eq!(app.permission_choice(), None);
    }

    #[test]
    fn each_run_picks_a_random_tip_other_than_the_last_one() {
        let tips = super::super::ui::TIPS.len();
        let mut app = test_app();
        let mut seen = std::collections::HashSet::new();
        let mut jumped = false;
        for _ in 0..300 {
            let previous = app.tip_idx;
            app.begin_active_run(
                "opencode".to_string(),
                BackendKind::Opencode,
                "do it".to_string(),
                watch::channel(false).0,
                "banner".to_string(),
            );
            assert!(app.tip_idx < tips);
            assert_ne!(app.tip_idx, previous);
            jumped |= app.tip_idx != (previous + 1) % tips;
            seen.insert(app.tip_idx);
        }
        assert!(jumped, "tips must not simply go in order");
        assert_eq!(seen.len(), tips);
    }

    #[test]
    fn selector_cycles_and_wraps() {
        let mut app = test_app();
        app.backend_idx = 1;
        app.cycle_selector(FieldId::Backend, 1);
        assert_eq!(app.backend_idx, 2);
        app.cycle_selector(FieldId::Backend, -3);
        assert_eq!(app.backend_idx, BackendKind::all().len());
        app.cycle_selector(FieldId::Permission, 1);
        assert_eq!(app.permission_choice(), Some(PermissionMode::ReadOnly));
        app.cycle_selector(FieldId::Permission, -1);
        assert_eq!(app.permission_choice(), None);
    }

    #[test]
    fn empty_prompt_does_not_start_a_run() {
        let mut app = test_app();
        app.start_run();
        assert!(app.active.is_none());
        assert_eq!(app.tab, Tab::Run);
        assert_eq!(app.run_focus, RunFocus::Field(FieldId::Prompt));
    }

    #[test]
    fn prompt_enter_runs_while_shift_enter_and_ctrl_j_insert_newlines() {
        let mut app = test_app();
        app.tab = Tab::Run;
        app.run_focus = RunFocus::Field(FieldId::Prompt);

        app.handle_key(key(KeyCode::Char('a')));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
        app.handle_key(key(KeyCode::Char('b')));
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL));
        app.handle_key(key(KeyCode::Char('c')));
        assert_eq!(app.prompt.text(), "a\nb\nc");

        // Plain Enter on empty prompt triggers start_run validation instead of inserting a newline.
        app.prompt.clear();
        app.handle_key(key(KeyCode::Enter));
        assert!(app.prompt.is_empty());
        assert_eq!(app.prompt.line_count(), 1);
    }

    #[test]
    fn thinking_is_wrapped_and_f8_toggles_visibility() {
        let mut app = test_app();
        app.push_summarized(
            ActivityKind::Thinking,
            "first line\nsecond ".to_string() + &"word ".repeat(60),
        );
        let n = app
            .activity
            .iter()
            .filter(|l| l.kind == ActivityKind::Thinking)
            .count();
        assert!(n >= 3, "expected wrapped thinking lines, got {n}");

        assert!(app.show_thinking);
        app.handle_key(key(KeyCode::F(8)));
        assert!(!app.show_thinking);
        app.handle_key(key(KeyCode::F(8)));
        assert!(app.show_thinking);
    }

    #[test]
    fn a_long_full_history_preview_is_cut_but_reports_its_real_size() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("long.jsonl");
        let line = serde_json::json!({"type":"user","message":{"content":"z".repeat(300_000)}});
        std::fs::write(&log, format!("{line}\n")).unwrap();
        let mut picker = SessionPicker::from_sessions(
            None,
            vec![IdeSession {
                ide: IdeKind::Claude,
                id: "long".into(),
                short_id: "long".into(),
                title: "Long".into(),
                cwd: None,
                source_path: log,
                modified_unix: 0,
                size_bytes: 0,
            }],
        );
        picker.toggle_mode();
        picker.toggle_mode();
        assert_eq!(picker.mode, ContextMode::FullHistory);
        assert!(picker.preview_bytes > 300_000, "{}", picker.preview_bytes);
        assert!(picker.preview_text.len() < 201_000, "{}", picker.preview_text.len());
        assert!(picker.preview_text.contains("Preview cut here"));
    }

    #[test]
    fn resuming_a_thread_in_full_history_stops_its_memory_being_cut() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mux_r.jsonl");
        let header = serde_json::json!({"type":"thread","id":"mux_r","title":"t","created_unix":1});
        std::fs::write(&path, format!("{header}\n")).unwrap();
        let session = IdeSession {
            ide: IdeKind::Freemux,
            id: "mux_r".into(),
            short_id: "mux_r".into(),
            title: "t".into(),
            cwd: None,
            source_path: path,
            modified_unix: 0,
            size_bytes: 0,
        };
        let mut app = test_app();
        for (mode, uncut) in [(ContextMode::FullHistory, true), (ContextMode::ChatOnly, false)] {
            let mut picker = SessionPicker::from_sessions(None, vec![session.clone()]);
            picker.mode = mode;
            app.session_picker = Some(picker);
            app.handle_key(key(KeyCode::Enter));
            assert_eq!(app.thread.id, "mux_r");
            assert_eq!(app.thread.uncut, uncut);
        }
    }

    #[test]
    fn unified_memory_fuses_session_clears_on_ctrl_n_and_resumes() {
        let dir = tempfile::tempdir().unwrap();
        let ctx_path = dir.path().join("ide-ctx.md");
        std::fs::write(&ctx_path, "### 1. User\nHello from IDE").unwrap();

        let mut app = test_app();
        app.apply_startup_attach(StartupAttach {
            ide_label: "Antigravity".to_string(),
            short_id: "0e27640e".to_string(),
            title: "Unified test".to_string(),
            mode_label: "Full trace".to_string(),
            context_file: ctx_path,
            cwd: None,
        });
        assert!(app.thread.base_session.is_some());
        assert_eq!(
            app.thread.base_session.as_ref().unwrap().mode_label,
            "Full trace"
        );
        assert!(
            app.status
                .as_ref()
                .unwrap()
                .text
                .contains("fused into memory")
        );

        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
        assert!(app.thread.base_session.is_none());
        assert!(app.ide_context.is_none());
    }

    #[test]
    fn skill_modal_installs_updates_all_detected_and_removes() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app();
        app.skill_targets = vec![
            SkillTargetInfo {
                target: SkillTargetKind::Opencode,
                id: "opencode",
                label: "OpenCode",
                detected: true,
                status: SkillInstallStatus::NotInstalled,
                skill_path: dir.path().join("opencode/skills/freemux/SKILL.md"),
            },
            SkillTargetInfo {
                target: SkillTargetKind::Kilo,
                id: "kilo",
                label: "Kilo CLI",
                detected: false,
                status: SkillInstallStatus::NotInstalled,
                skill_path: dir.path().join("kilo/skills/freemux/SKILL.md"),
            },
        ];

        app.tab = Tab::Backends;
        app.handle_key(key(KeyCode::Char('s')));
        assert!(app.skill_modal.is_some());

        // Enter installs selected target (opencode)
        app.handle_key(key(KeyCode::Enter));
        assert!(dir.path().join("opencode/skills/freemux/SKILL.md").is_file());
        assert_eq!(
            app.skill_modal.as_ref().unwrap().targets[0].status,
            SkillInstallStatus::Installed
        );

        // 'a' installs only detected targets (skips undetected kilo)
        std::fs::remove_file(dir.path().join("opencode/skills/freemux/SKILL.md")).unwrap();
        app.handle_key(key(KeyCode::Char('a')));
        assert!(dir.path().join("opencode/skills/freemux/SKILL.md").is_file());
        assert!(!dir.path().join("kilo/skills/freemux/SKILL.md").exists());

        // 'x' removes selected
        app.handle_key(key(KeyCode::Char('x')));
        assert!(!dir.path().join("opencode/skills/freemux/SKILL.md").exists());

        app.handle_key(key(KeyCode::Tab));
        assert!(app.skill_modal.as_ref().unwrap().preview_focus);

        app.handle_key(key(KeyCode::Esc));
        assert!(app.skill_modal.is_none());
    }

    #[test]
    fn chain_field_validates_spec_before_spawning() {
        let mut app = test_app();
        app.tab = Tab::Run;
        app.run_focus = RunFocus::Field(FieldId::Chain);
        for c in "bad-backend->opencode".chars() {
            app.handle_key(key(KeyCode::Char(c)));
        }
        assert_eq!(app.chain.value(), "bad-backend->opencode");

        app.prompt = TextArea::from_text("inspect codebase");
        app.start_run();
        assert!(app.active.is_none());
        let status = app.status.as_ref().expect("error status");
        assert_eq!(status.kind, MsgKind::Error);
        assert!(status.text.contains("bad-backend"));
    }

    #[test]
    fn f7_shift_f7_and_ctrl_t_cycle_themes() {
        let mut app = test_app();
        assert_eq!(app.theme, ThemeKind::TokyoNight);

        // First F7 opens the picker on the current theme without changing/committing yet.
        app.handle_key(key(KeyCode::F(7)));
        assert!(app.theme_modal.is_some());
        assert_eq!(app.theme, ThemeKind::TokyoNight);

        // Navigating updates live preview without losing original until Enter or Esc.
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.theme, ThemeKind::CatppuccinMocha);
        app.handle_key(key(KeyCode::F(7)));
        assert_eq!(app.theme, ThemeKind::GruvboxWarm);
        app.handle_key(KeyEvent::new(KeyCode::F(7), KeyModifiers::SHIFT));
        assert_eq!(app.theme, ThemeKind::CatppuccinMocha);

        // Esc reverts back to original theme and closes modal.
        app.handle_key(key(KeyCode::Esc));
        assert!(app.theme_modal.is_none());
        assert_eq!(app.theme, ThemeKind::TokyoNight);

        // Ctrl+T opens picker -> preview Catppuccin Latte via Up -> Enter saves & closes.
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
        app.handle_key(key(KeyCode::Up)); // wraps to GruvboxLight
        app.handle_key(key(KeyCode::Up)); // CatppuccinLatte
        assert_eq!(app.theme, ThemeKind::CatppuccinLatte);
        app.handle_key(key(KeyCode::Enter));
        assert!(app.theme_modal.is_none());
        assert_eq!(app.theme, ThemeKind::CatppuccinLatte);
        assert!(app.status.as_ref().unwrap().text.contains("Theme saved"));
    }

    #[test]
    fn focus_order_covers_fields_and_panes() {
        let mut focus = RunFocus::Field(FieldId::Role);
        for _ in 0..FieldId::ALL.len() {
            focus = focus.next();
        }
        assert_eq!(focus, RunFocus::Activity);
        focus = focus.next();
        assert_eq!(focus, RunFocus::Result);
        focus = focus.next();
        assert_eq!(focus, RunFocus::Field(FieldId::Role));
        assert_eq!(focus.prev(), RunFocus::Result);
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// Key events as the Windows console delivers pasted text.
    fn keystroke_paste(text: &str) -> Vec<Event> {
        text.chars()
            .map(|c| {
                let code = match c {
                    '\t' => KeyCode::Tab,
                    '\n' => KeyCode::Enter,
                    c => KeyCode::Char(c),
                };
                Event::Key(key(code))
            })
            .collect()
    }

    #[test]
    fn keystroke_paste_with_tabs_and_newlines_stays_in_prompt() {
        let mut app = test_app();
        app.tab = Tab::Run;
        app.run_focus = RunFocus::Field(FieldId::Prompt);
        let chain_before = app.chain.value();
        let model_before = app.model.value();

        app.handle_event_burst(keystroke_paste(
            "Sağlayıcı / model\tMesaj\nopencode / big-pickle\t112\nevren / glm-5.3\t21",
        ));

        assert_eq!(app.run_focus, RunFocus::Field(FieldId::Prompt));
        assert!(app.active.is_none(), "a pasted newline must not start a run");
        assert_eq!(
            app.prompt.text(),
            "Sağlayıcı / model    Mesaj\nopencode / big-pickle    112\nevren / glm-5.3    21"
        );
        assert_eq!(app.chain.value(), chain_before);
        assert_eq!(app.model.value(), model_before);
    }

    #[test]
    fn single_keys_and_mixed_bursts_still_act_as_keys() {
        let mut app = test_app();
        app.tab = Tab::Run;
        app.run_focus = RunFocus::Field(FieldId::Prompt);

        // A lone Tab is typing: it moves focus.
        app.handle_event_burst(vec![Event::Key(key(KeyCode::Tab))]);
        assert_ne!(app.run_focus, RunFocus::Field(FieldId::Prompt));

        // A burst with a non-typable key is replayed key by key.
        app.run_focus = RunFocus::Field(FieldId::Prompt);
        app.handle_event_burst(vec![
            Event::Key(key(KeyCode::Char('a'))),
            Event::Key(key(KeyCode::Left)),
            Event::Key(key(KeyCode::Tab)),
        ]);
        assert_eq!(app.prompt.text(), "a");
        assert_ne!(app.run_focus, RunFocus::Field(FieldId::Prompt));
    }

    #[test]
    fn keystroke_paste_is_not_taken_by_a_selector() {
        let mut app = test_app();
        app.tab = Tab::Run;
        app.run_focus = RunFocus::Field(FieldId::Backend);
        app.handle_event_burst(keystroke_paste("x\ty"));
        // Replayed as keys: the Tab moved focus off the selector.
        assert_ne!(app.run_focus, RunFocus::Field(FieldId::Backend));
    }

    #[test]
    fn arrows_navigate_fields_and_only_left_right_change_selectors() {
        let mut app = test_app();
        app.tab = Tab::Run;
        app.run_focus = RunFocus::Field(FieldId::Backend);
        let before = app.backend_idx;

        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.run_focus, RunFocus::Field(FieldId::Chain));
        assert_eq!(app.backend_idx, before, "Down must not change the selector");

        app.handle_key(key(KeyCode::Up));
        assert_eq!(app.run_focus, RunFocus::Field(FieldId::Backend));

        app.handle_key(key(KeyCode::Right));
        assert_ne!(app.backend_idx, before);

        app.handle_key(key(KeyCode::Left));
        assert_eq!(app.backend_idx, before);
    }

    #[test]
    fn role_editor_arrows_navigate_fields() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_config_path(dir.path().join("freemux.toml"));
        app.tab = Tab::Roles;
        app.open_new_role();
        app.role_draft.as_mut().unwrap().focus = RoleField::Backend;
        let before = app.role_draft.as_ref().unwrap().backend_idx;

        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.role_draft.as_ref().unwrap().focus, RoleField::Model);
        assert_eq!(
            app.role_draft.as_ref().unwrap().backend_idx,
            before,
            "Down must not change the selector"
        );

        app.handle_key(key(KeyCode::Up));
        assert_eq!(app.role_draft.as_ref().unwrap().focus, RoleField::Backend);

        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.role_draft.as_ref().unwrap().focus, RoleField::Model);

        app.handle_key(key(KeyCode::Up));
        app.handle_key(key(KeyCode::Right));
        assert_ne!(app.role_draft.as_ref().unwrap().backend_idx, before);
    }

    fn active_run(app: &mut App) {
        app.active = Some(ActiveRun {
            label: "opencode".to_string(),
            backend: BackendKind::Opencode,
            prompt: "do it".to_string(),
            started: Instant::now(),
            cancel_requested: false,
        });
    }

    fn ask(
        labels: &[&[&str]],
    ) -> (QuestionAsk, tokio::sync::oneshot::Receiver<QuestionReply>) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let questions = labels
            .iter()
            .enumerate()
            .map(|(i, opts)| crate::question::QuestionPrompt {
                question: format!("Question {i}?"),
                header: format!("H{i}"),
                options: opts
                    .iter()
                    .map(|l| crate::question::QuestionOption {
                        label: l.to_string(),
                        description: String::new(),
                    })
                    .collect(),
                multiple: false,
                custom: true,
            })
            .collect();
        (
            QuestionAsk {
                backend: BackendKind::Opencode,
                questions,
                reply: tx,
            },
            rx,
        )
    }

    #[test]
    fn question_panel_captures_keys_and_replies() {
        let mut app = test_app();
        active_run(&mut app);
        let (q, mut rx) = ask(&[&["Python", "Rust"], &["Red", "Blue"]]);
        app.handle_run_event(RunEvent::Question(q));
        assert!(app.question.is_some());

        // Tab and Enter go to the panel, not to the Run form.
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Enter));
        app.handle_key(key(KeyCode::Tab));
        assert!(app.question.as_ref().unwrap().on_confirm());
        assert!(app.prompt.text().is_empty());
        app.handle_key(key(KeyCode::Enter));

        assert!(app.question.is_none());
        assert_eq!(
            rx.try_recv().unwrap(),
            QuestionReply::Answers(vec![vec!["Rust".into()], vec![]])
        );
    }

    #[test]
    fn esc_dismisses_question_and_shows_the_next() {
        let mut app = test_app();
        active_run(&mut app);
        let (q1, mut rx1) = ask(&[&["a"]]);
        let (q2, mut rx2) = ask(&[&["b"]]);
        app.handle_run_event(RunEvent::Question(q1));
        app.handle_run_event(RunEvent::Question(q2));
        assert_eq!(app.question_backlog(), 1);

        app.handle_key(key(KeyCode::Esc));
        assert_eq!(rx1.try_recv().unwrap(), QuestionReply::Dismiss);
        assert!(app.active.is_some(), "Esc on a question must not interrupt the run");

        app.handle_key(key(KeyCode::Char('1')));
        assert_eq!(rx2.try_recv().unwrap(), QuestionReply::Answers(vec![vec!["b".into()]]));
        assert!(app.question.is_none());
    }

    #[test]
    fn question_after_run_end_is_dismissed() {
        let mut app = test_app();
        let (q, mut rx) = ask(&[&["a"]]);
        app.handle_run_event(RunEvent::Question(q));
        assert!(app.question.is_none());
        assert_eq!(rx.try_recv().unwrap(), QuestionReply::Dismiss);
    }

    #[test]
    fn finishing_run_drops_open_question() {
        let mut app = test_app();
        active_run(&mut app);
        let (q, mut rx) = ask(&[&["a"]]);
        app.handle_run_event(RunEvent::Question(q));
        app.handle_run_event(RunEvent::Finished(Err("boom".into())));
        assert!(app.question.is_none());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn finished_run_is_recorded_in_history() {
        let mut app = test_app();
        app.active = Some(ActiveRun {
            label: "reviewer".to_string(),
            backend: BackendKind::Opencode,
            prompt: "check this".to_string(),
            started: Instant::now(),
            cancel_requested: false,
        });
        let result = RunResult {
            status: "success".to_string(),
            backend: BackendKind::Opencode,
            agent: None,
            model: Some("opencode/big-pickle".to_string()),
            result: "all good".to_string(),
            session_id: Some("ses_1".to_string()),
            exit_code: Some(0),
            execution_time_ms: 1234,
            stderr_excerpt: None,
            fallback_from: None,
            attempted_backends: Vec::new(),
            worktree: None,
        };
        app.handle_run_event(RunEvent::Finished(Ok(result)));

        assert!(app.active.is_none());
        assert_eq!(app.history.len(), 1);
        let entry = &app.history[0];
        assert_eq!(entry.index, 1);
        assert_eq!(entry.label, "reviewer");
        assert_eq!(entry.status, "success");
        assert_eq!(entry.session_id.as_deref(), Some("ses_1"));
        assert_eq!(app.result.as_ref().unwrap().result, "all good");
    }

    #[test]
    fn cancelled_run_overrides_status() {
        let mut app = test_app();
        app.active = Some(ActiveRun {
            label: "run".to_string(),
            backend: BackendKind::Kilo,
            prompt: "p".to_string(),
            started: Instant::now(),
            cancel_requested: true,
        });
        let result = RunResult {
            status: "error".to_string(),
            backend: BackendKind::Kilo,
            agent: None,
            model: None,
            result: String::new(),
            session_id: None,
            exit_code: None,
            execution_time_ms: 10,
            stderr_excerpt: None,
            fallback_from: None,
            attempted_backends: Vec::new(),
            worktree: None,
        };
        app.handle_run_event(RunEvent::Finished(Ok(result)));
        assert_eq!(app.history[0].status, "cancelled");
    }

    #[test]
    fn stdout_chunks_are_split_into_activity_lines() {
        let mut app = test_app();
        app.handle_run_event(RunEvent::Output(ProcessEvent::Stdout(
            "{\"type\":\"text\",\"part\":{\"text\":\"hi\"}}\npartial".to_string(),
        )));
        assert_eq!(app.activity.len(), 1);
        assert_eq!(app.activity[0].text, "hi");
        app.handle_run_event(RunEvent::Output(ProcessEvent::Stdout(
            " line\n".to_string(),
        )));
        assert_eq!(app.activity.len(), 2);
        assert_eq!(app.activity[1].text, "partial line");
    }

    fn app_with_config_path(path: PathBuf) -> App {
        let cfg = AppConfig {
            loaded_from: Some(path),
            ..Default::default()
        };
        let (tx, _rx) = mpsc::unbounded_channel();
        App::new(cfg, tx)
    }

    #[test]
    fn saving_a_new_role_writes_the_config_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("freemux.toml");
        let mut app = app_with_config_path(path.clone());

        app.open_new_role();
        let draft = app.role_draft.as_mut().unwrap();
        draft.name.set_value("reviewer");
        draft.description.set_value("Read-only reviewer");
        draft.model.set_value("opencode/big-pickle");
        draft.perm_idx = 1;
        draft.timeout.set_value("90");
        app.save_role_draft();

        assert!(app.role_draft.is_none());
        assert_eq!(app.roles.len(), 1);
        assert!(path.is_file());

        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("[defaults]"), "got:\n{written}");
        assert!(written.contains("[agents.reviewer]"), "got:\n{written}");
        assert!(
            written.contains("model = \"opencode/big-pickle\""),
            "got:\n{written}"
        );

        let reloaded = AppConfig::load(Some(&path)).unwrap();
        let role = reloaded.agents.get("reviewer").unwrap();
        assert_eq!(role.backend, BackendKind::Opencode);
        assert_eq!(role.model.as_deref(), Some("opencode/big-pickle"));
        assert_eq!(role.description.as_deref(), Some("Read-only reviewer"));
        assert_eq!(role.permission, Some(PermissionMode::ReadOnly));
        assert_eq!(role.timeout_sec, Some(90));
        assert!(role.system_prompt.is_none());
        assert!(role.prompt_file.is_none());
    }

    #[test]
    fn duplicate_and_invalid_role_names_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("freemux.toml");
        let mut app = app_with_config_path(path);

        app.open_new_role();
        app.role_draft.as_mut().unwrap().name.set_value("reviewer");
        app.save_role_draft();
        assert_eq!(app.roles.len(), 1);

        app.open_new_role();
        app.role_draft.as_mut().unwrap().name.set_value("reviewer");
        app.save_role_draft();
        assert!(app.role_draft.is_some(), "draft must stay open on error");
        assert_eq!(app.roles.len(), 1);

        app.role_draft.as_mut().unwrap().name.set_value("bad name!");
        app.save_role_draft();
        assert!(app.role_draft.is_some());

        app.role_draft.as_mut().unwrap().name.set_value("");
        app.save_role_draft();
        assert!(app.role_draft.is_some());
    }

    #[test]
    fn invalid_timeout_keeps_the_draft_open() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_config_path(dir.path().join("freemux.toml"));

        app.open_new_role();
        let draft = app.role_draft.as_mut().unwrap();
        draft.name.set_value("fast");
        draft.timeout.set_value("2");
        app.save_role_draft();
        assert!(app.role_draft.is_some());

        app.role_draft.as_mut().unwrap().timeout.set_value("abc");
        app.save_role_draft();
        assert!(app.role_draft.is_some());

        app.role_draft.as_mut().unwrap().timeout.set_value("30");
        app.save_role_draft();
        assert!(app.role_draft.is_none());
        assert_eq!(app.roles[0].1.timeout_sec, Some(30));
    }

    #[test]
    fn editing_a_role_renames_and_updates_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("freemux.toml");
        let mut app = app_with_config_path(path);

        app.open_new_role();
        app.role_draft.as_mut().unwrap().name.set_value("old");
        app.save_role_draft();

        app.open_edit_role();
        let draft = app.role_draft.as_mut().unwrap();
        draft.name.set_value("new");
        draft.backend_idx = 1; // kilo
        draft.system_prompt = TextArea::from_text("You are a reviewer.");
        app.save_role_draft();

        assert_eq!(app.roles.len(), 1);
        assert_eq!(app.roles[0].0, "new");
        assert_eq!(app.roles[0].1.backend, BackendKind::Kilo);
        assert_eq!(
            app.roles[0].1.system_prompt.as_deref(),
            Some("You are a reviewer.")
        );
    }

    #[test]
    fn delete_requires_a_second_press() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("freemux.toml");
        let mut app = app_with_config_path(path.clone());

        app.open_new_role();
        app.role_draft.as_mut().unwrap().name.set_value("temp");
        app.save_role_draft();
        assert_eq!(app.roles.len(), 1);

        app.request_delete_role();
        assert_eq!(app.roles.len(), 1);
        assert!(app.confirm_delete.is_some());

        app.request_delete_role();
        assert!(app.roles.is_empty());
        assert!(app.confirm_delete.is_none());

        let reloaded = AppConfig::load(Some(&path)).unwrap();
        assert!(reloaded.agents.is_empty());
    }

    #[test]
    fn system_prompt_supports_bracketed_paste_select_all_and_fast_delete() {
        let mut app = test_app();
        app.tab = Tab::Roles;
        app.open_new_role();
        app.role_draft.as_mut().unwrap().focus = RoleField::SystemPrompt;

        // Bracketed paste inserts huge multi-line text in one event.
        app.handle_event(Event::Paste(
            "Line one alpha beta\r\nLine two gamma delta\nLine three epsilon".to_string(),
        ));
        let sp = &app.role_draft.as_ref().unwrap().system_prompt;
        assert_eq!(sp.line_count(), 3);
        assert!(sp.text().ends_with("epsilon"));

        // Ctrl+W deletes one word backward.
        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert!(app
            .role_draft
            .as_ref()
            .unwrap()
            .system_prompt
            .text()
            .ends_with("Line three "));

        // Ctrl+A selects all, Backspace wipes the whole system prompt instantly.
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        assert!(app.role_draft.as_ref().unwrap().system_prompt.is_all_selected());
        app.handle_key(key(KeyCode::Backspace));
        assert_eq!(app.role_draft.as_ref().unwrap().system_prompt.text(), "");

        // Paste again and clear in a single keystroke via Ctrl+D.
        app.handle_event(Event::Paste("another long prompt\nwith lines".to_string()));
        assert_eq!(app.role_draft.as_ref().unwrap().system_prompt.line_count(), 2);
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert_eq!(app.role_draft.as_ref().unwrap().system_prompt.text(), "");
    }

    #[test]
    fn run_prompt_and_role_editor_tab_navigation_work() {
        let mut app = test_app();
        app.tab = Tab::Run;
        app.run_focus = RunFocus::Field(FieldId::Prompt);

        app.handle_event(Event::Paste("hello world\nsecond line".to_string()));
        assert_eq!(app.prompt.line_count(), 2);
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::CONTROL));
        assert_eq!(app.prompt.text(), "hello world\nsecond ");
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        app.handle_key(key(KeyCode::Delete));
        assert_eq!(app.prompt.text(), "");

        app.tab = Tab::Roles;
        app.open_new_role();
        assert_eq!(app.role_draft.as_ref().unwrap().focus, RoleField::Name);
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.role_draft.as_ref().unwrap().focus, RoleField::Description);
        app.handle_key(key(KeyCode::BackTab));
        assert_eq!(app.role_draft.as_ref().unwrap().focus, RoleField::Name);
    }

    #[test]
    fn template_picker_can_quick_add_and_open_in_editor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("freemux.toml");
        let mut app = app_with_config_path(path.clone());
        app.tab = Tab::Roles;

        app.handle_key(key(KeyCode::Char('t')));
        assert!(app.template_picker.is_some());

        // Quick-add first built-in template ("reviewer")
        app.handle_key(key(KeyCode::Char('a')));
        assert!(app.template_picker.is_none());
        assert_eq!(app.roles.len(), 1);
        assert_eq!(app.roles[0].0, "reviewer");
        let reloaded = AppConfig::load(Some(&path)).unwrap();
        assert!(reloaded.agents.contains_key("reviewer"));

        // Open picker again and press Enter -> loads unique copy ("reviewer-2") into editor
        app.handle_key(key(KeyCode::Char('t')));
        app.handle_key(key(KeyCode::Enter));
        assert!(app.template_picker.is_none());
        let draft = app.role_draft.as_ref().unwrap();
        assert_eq!(draft.name.value(), "reviewer-2");
        assert!(!draft.system_prompt.is_empty());
    }

    #[test]
    fn import_modal_scans_md_folder_and_imports_roles() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("freemux.toml");
        let md_dir = dir.path().join("md_roles");
        std::fs::create_dir_all(&md_dir).unwrap();
        std::fs::write(
            md_dir.join("auditor.md"),
            "---\nname: auditor\ndescription: Security audit\npermission: read-only\n---\nAudit auth flows.\n",
        )
        .unwrap();
        std::fs::write(md_dir.join("helper.md"), "# Helper\nAssist quickly.\n").unwrap();

        let mut app = app_with_config_path(cfg_path.clone());
        app.tab = Tab::Roles;

        app.handle_key(key(KeyCode::Char('i')));
        assert!(app.import_modal.is_some());

        // Paste directory path and press Enter to scan.
        app.handle_event(Event::Paste(md_dir.to_string_lossy().into_owned()));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.import_modal.as_ref().unwrap().candidates.len(), 2);
        assert_eq!(app.import_modal.as_ref().unwrap().focus, ImportFocus::List);

        // Import all candidates with Shift+A.
        app.handle_key(key(KeyCode::Char('A')));
        assert!(app.import_modal.is_none());
        assert_eq!(app.roles.len(), 2);

        let reloaded = AppConfig::load(Some(&cfg_path)).unwrap();
        assert!(reloaded.agents.contains_key("auditor"));
        assert!(reloaded.agents.contains_key("helper"));
    }

    #[test]
    fn file_picker_opens_on_at_filters_and_inserts_multiple_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        std::fs::write(dir.path().join("README.md"), "# Demo\n").unwrap();
        std::fs::create_dir_all(dir.path().join("src/tui")).unwrap();
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(dir.path().join("src/tui/ui.rs"), "// ui\n").unwrap();
        std::fs::create_dir_all(dir.path().join("target/debug")).unwrap();
        std::fs::write(dir.path().join("target/debug/ignored.rs"), "// skip\n").unwrap();

        let (tx, _rx) = mpsc::unbounded_channel();
        let mut app = App::new(AppConfig::default(), tx);
        app.tab = Tab::Run;
        app.cwd.set_value(&dir.path().to_string_lossy());
        app.run_focus = RunFocus::Field(FieldId::Files);

        // Typing '@' opens the file picker and skips target/
        app.handle_key(key(KeyCode::Char('@')));
        let picker = app.file_picker.as_ref().expect("picker should open");
        assert!(picker.matches.iter().any(|f| f == "Cargo.toml"));
        assert!(picker.matches.iter().any(|f| f == "src/tui/ui.rs"));
        assert!(!picker.matches.iter().any(|f| f.contains("ignored.rs")));

        // Filter to ui.rs and accept with Enter
        app.handle_key(key(KeyCode::Char('u')));
        app.handle_key(key(KeyCode::Char('i')));
        assert_eq!(
            app.file_picker.as_ref().unwrap().selected_file(),
            Some("src/tui/ui.rs")
        );
        app.handle_key(key(KeyCode::Enter));
        assert!(app.file_picker.is_none());
        assert_eq!(app.files.value(), "src/tui/ui.rs");

        // Append a second file using comma + @car + Tab
        for c in [',', ' ', '@', 'c', 'a', 'r'] {
            app.handle_key(key(KeyCode::Char(c)));
        }
        assert_eq!(
            app.file_picker.as_ref().unwrap().selected_file(),
            Some("Cargo.toml")
        );
        app.handle_key(key(KeyCode::Tab));
        assert!(app.file_picker.is_none());
        assert_eq!(app.files.value(), "src/tui/ui.rs, Cargo.toml");

        // Typing bare '@' and pressing Esc closes picker and strips the lone '@'
        app.handle_key(key(KeyCode::Char(' ')));
        app.handle_key(key(KeyCode::Char('@')));
        assert!(app.file_picker.is_some());
        app.handle_key(key(KeyCode::Esc));
        assert!(app.file_picker.is_none());
        assert_eq!(app.files.value(), "src/tui/ui.rs, Cargo.toml ");
    }

    #[test]
    fn prompt_supports_at_file_picker_and_drag_drop_images() {
        let dir = tempfile::tempdir().unwrap();
        let shot = dir.path().join("My Screen Shot.png");
        let code = dir.path().join("notes.md");
        std::fs::write(&shot, b"fake-png").unwrap();
        std::fs::write(&code, "# Notes\n").unwrap();

        let (tx, _rx) = mpsc::unbounded_channel();
        let mut app = App::new(AppConfig::default(), tx);
        app.tab = Tab::Run;
        app.cwd.set_value(&dir.path().to_string_lossy());
        app.run_focus = RunFocus::Field(FieldId::Prompt);

        // Dragging a spaced image path into Prompt attaches it cleanly (quoted) to Files
        let dropped = format!("\"{}\"", shot.display());
        app.handle_event(Event::Paste(dropped));
        assert!(app.prompt.is_empty());
        assert_eq!(parse_attached_files(&app.files.value()), vec!["My Screen Shot.png"]);

        // Typing normal text + @not inside Prompt opens picker, inserts @notes.md AND attaches it
        app.handle_event(Event::Paste("Explain ".to_string()));
        for c in ['@', 'n', 'o', 't'] {
            app.handle_key(key(KeyCode::Char(c)));
        }
        assert!(app.file_picker.is_some());
        app.handle_key(key(KeyCode::Enter));
        assert!(app.file_picker.is_none());
        assert_eq!(app.prompt.text(), "Explain @notes.md");
        assert_eq!(
            parse_attached_files(&app.files.value()),
            vec!["My Screen Shot.png", "notes.md"]
        );
    }

    #[test]
    fn altgr_at_key_opens_file_picker_in_prompt_and_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("demo.png"), b"png").unwrap();

        let (tx, _rx) = mpsc::unbounded_channel();
        let mut app = App::new(AppConfig::default(), tx);
        app.tab = Tab::Run;
        app.cwd.set_value(&dir.path().to_string_lossy());
        app.run_focus = RunFocus::Field(FieldId::Prompt);

        // Windows Turkish Q keyboard sends AltGr+Q as '@' with CONTROL | ALT
        let altgr_at = KeyEvent::new(
            KeyCode::Char('@'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        );
        app.handle_key(altgr_at);
        assert!(app.file_picker.is_some());
        assert_eq!(
            app.file_picker.as_ref().unwrap().selected_file(),
            Some("demo.png")
        );
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.prompt.text(), "@demo.png");
        assert_eq!(parse_attached_files(&app.files.value()), vec!["demo.png"]);
    }

    fn fake_session(id: &str) -> IdeSession {
        IdeSession {
            ide: IdeKind::Claude,
            id: id.into(),
            short_id: id.into(),
            title: format!("Session {id}"),
            cwd: None,
            source_path: PathBuf::from(format!("C:/tmp/{id}.jsonl")),
            modified_unix: 1,
            size_bytes: 10,
        }
    }

    #[test]
    fn session_picker_opens_loading_and_applies_only_latest_scan() {
        let mut app = test_app();
        app.open_session_picker();
        let picker = app.session_picker.as_ref().unwrap();
        assert!(picker.is_loading(), "picker must open instantly in loading state");
        let first_id = picker.load_id;
        assert!(first_id > 0);

        // A rescan supersedes the first one; its late result must be ignored.
        app.start_session_scan();
        let second_id = app.session_picker.as_ref().unwrap().load_id;
        assert!(second_id > first_id);

        app.handle_run_event(RunEvent::SessionsFound {
            load_id: first_id,
            sessions: vec![fake_session("stale")],
        });
        app.handle_run_event(RunEvent::SessionScanDone { load_id: first_id });
        let picker = app.session_picker.as_ref().unwrap();
        assert!(picker.is_loading());
        assert!(picker.all_sessions.is_empty());

        app.handle_run_event(RunEvent::SessionsFound {
            load_id: second_id,
            sessions: vec![fake_session("fresh1"), fake_session("fresh2")],
        });
        app.handle_run_event(RunEvent::SessionScanDone { load_id: second_id });
        let picker = app.session_picker.as_ref().unwrap();
        assert!(!picker.is_loading());
        assert_eq!(picker.filtered.len(), 2);
        assert_eq!(picker.selected_session().unwrap().id, "fresh1");

        // Results arriving after the picker closed are dropped without panicking.
        app.session_picker = None;
        app.handle_run_event(RunEvent::SessionsFound {
            load_id: second_id,
            sessions: Vec::new(),
        });
        app.handle_run_event(RunEvent::SessionScanDone { load_id: second_id });
        assert!(app.session_picker.is_none());
    }

    #[test]
    fn session_picker_lists_each_source_as_soon_as_it_is_read() {
        let aged = |id: &str, modified_unix: u64| IdeSession { modified_unix, ..fake_session(id) };
        let mut app = test_app();
        app.session_picker = Some(SessionPicker::loading(None, 7));

        app.handle_run_event(RunEvent::SessionsFound {
            load_id: 7,
            sessions: vec![aged("middle", 20), aged("oldest", 10)],
        });
        let picker = app.session_picker.as_ref().unwrap();
        assert!(picker.is_loading(), "other sources are still being read");
        assert_eq!(picker.selected_session().map(|s| s.id.as_str()), Some("middle"));

        // Nothing picked yet: the selection stays on the newest row.
        app.handle_run_event(RunEvent::SessionsFound { load_id: 7, sessions: vec![aged("newer", 30)] });
        let picker = app.session_picker.as_ref().unwrap();
        assert_eq!(picker.selected_session().unwrap().id, "newer");

        // A row the user moved to stays selected when newer sessions arrive above it.
        app.handle_key(key(KeyCode::Down));
        app.handle_run_event(RunEvent::SessionsFound { load_id: 7, sessions: vec![aged("newest", 40)] });
        let picker = app.session_picker.as_ref().unwrap();
        assert_eq!(picker.selected_session().unwrap().id, "middle");
        assert_eq!(picker.filtered.len(), 4);

        app.handle_run_event(RunEvent::SessionScanDone { load_id: 7 });
        assert!(!app.session_picker.as_ref().unwrap().is_loading());
    }

    fn project_session(id: &str, cwd: &str, modified_unix: u64) -> IdeSession {
        IdeSession { cwd: Some(cwd.into()), modified_unix, ..fake_session(id) }
    }

    fn listed_ids(picker: &SessionPicker) -> Vec<&str> {
        picker.filtered.iter().map(|&i| picker.all_sessions[i].id.as_str()).collect()
    }

    fn heading(label: &str, count: usize) -> ListRow {
        ListRow::Project { label: label.into(), count }
    }

    /// Two projects whose sessions alternate in time, newest first.
    fn two_projects() -> Vec<IdeSession> {
        vec![
            project_session("a2", "E:/alpha", 40),
            project_session("b2", "E:/beta", 30),
            project_session("a1", "e:\\alpha\\.claude\\worktrees\\w1", 20),
            project_session("b1", "E:/beta/", 10),
        ]
    }

    #[test]
    fn session_picker_groups_sessions_by_project_newest_project_first() {
        let picker = SessionPicker::from_sessions(None, two_projects());
        assert_eq!(listed_ids(&picker), ["a2", "a1", "b2", "b1"]);
        assert_eq!(
            picker.list_rows(),
            [
                heading("alpha", 2),
                ListRow::Session(0),
                ListRow::Session(1),
                heading("beta", 2),
                ListRow::Session(2),
                ListRow::Session(3),
            ]
        );
    }

    #[test]
    fn same_named_folders_get_their_parent_in_the_heading() {
        let picker = SessionPicker::from_sessions(
            None,
            vec![project_session("x", "E:/one/web", 2), project_session("y", "E:/two/web", 1)],
        );
        let headings: Vec<ListRow> = picker.list_rows().into_iter().step_by(2).collect();
        assert_eq!(headings, [heading("one/web", 1), heading("two/web", 1)]);
    }

    #[test]
    fn f4_switches_between_project_and_time_order_keeping_the_selected_session() {
        let mut app = test_app();
        app.session_picker = Some(SessionPicker::from_sessions(None, two_projects()));
        app.handle_key(key(KeyCode::Down));

        app.handle_key(key(KeyCode::F(4)));
        let picker = app.session_picker.as_ref().unwrap();
        assert_eq!(listed_ids(picker), ["a2", "b2", "a1", "b1"]);
        assert_eq!(picker.list_rows(), (0..4).map(ListRow::Session).collect::<Vec<_>>());
        assert_eq!(picker.selected_session().unwrap().id, "a1");

        app.handle_key(key(KeyCode::F(4)));
        let picker = app.session_picker.as_ref().unwrap();
        assert_eq!(listed_ids(picker), ["a2", "a1", "b2", "b1"]);
        assert_eq!(picker.selected_session().unwrap().id, "a1");
    }

    #[test]
    fn moving_up_to_the_first_session_of_a_project_shows_its_heading() {
        let sessions = (0..10)
            .map(|i| {
                let cwd = if i < 5 { "E:/alpha" } else { "E:/beta" };
                project_session(&format!("s{i}"), cwd, 100 - i)
            })
            .collect();
        let mut picker = SessionPicker::from_sessions(None, sessions);
        picker.move_selection(9);
        picker.ensure_list_visible(4);
        // Lines: alpha, s0..s4, beta, s5..s9.
        assert_eq!(picker.list_scroll, 8);
        picker.move_selection(-4);
        picker.ensure_list_visible(4);
        assert_eq!(picker.list_scroll, 6);
    }

    #[test]
    fn a_picked_row_keeps_its_screen_line_when_a_project_arrives_above_it() {
        let mut picker = SessionPicker::loading(None, 1);
        picker.add_sessions(vec![
            project_session("b2", "E:/beta", 30),
            project_session("b1", "E:/beta", 10),
        ]);
        picker.move_selection(1);
        picker.add_sessions(vec![project_session("a1", "E:/alpha", 40)]);
        assert_eq!(picker.selected_session().unwrap().id, "b1");
        // b1 moved from line 2 to line 4, so the list scrolls by those two lines.
        assert_eq!(picker.list_scroll, 2);
    }

    #[test]
    fn enter_before_the_first_source_is_read_keeps_the_picker_open() {
        let mut app = test_app();
        app.session_picker = Some(SessionPicker::loading(None, 1));
        app.handle_key(key(KeyCode::Enter));
        assert!(app.session_picker.is_some());
    }

    #[test]
    fn session_picker_searches_and_attaches_to_ide_context_without_touching_files() {
        let dir = tempfile::tempdir().unwrap();
        let log_a = dir.path().join("a.jsonl");
        let log_b = dir.path().join("b.jsonl");
        std::fs::write(
            &log_a,
            "{\"type\":\"USER_INPUT\",\"content\":\"<USER_REQUEST>\\nBuild auth middleware\\n</USER_REQUEST>\"}\n",
        )
        .unwrap();
        std::fs::write(
            &log_b,
            "{\"type\":\"USER_INPUT\",\"content\":\"<USER_REQUEST>\\nDesign landing video\\n</USER_REQUEST>\"}\n",
        )
        .unwrap();

        let sessions = vec![
            IdeSession {
                ide: IdeKind::Antigravity,
                id: "aaaa1111-0000".into(),
                short_id: "aaaa1111".into(),
                title: "Build auth middleware".into(),
                cwd: None,
                source_path: log_a,
                modified_unix: 200,
                size_bytes: 100,
            },
            IdeSession {
                ide: IdeKind::Claude,
                id: "bbbb2222-0000".into(),
                short_id: "bbbb2222".into(),
                title: "Design landing video".into(),
                cwd: None,
                source_path: log_b,
                modified_unix: 100,
                size_bytes: 100,
            },
        ];

        let (tx, _rx) = mpsc::unbounded_channel();
        let mut app = App::new(AppConfig::default(), tx);
        app.session_picker = Some(SessionPicker::from_sessions(None, sessions));

        for c in ['v', 'i', 'd', 'e', 'o'] {
            app.handle_key(key(KeyCode::Char(c)));
        }
        assert_eq!(app.session_picker.as_ref().unwrap().filtered.len(), 1);
        app.handle_key(key(KeyCode::Enter));

        assert!(app.session_picker.is_none());
        assert!(app.files.value().is_empty(), "Files field must stay clean");
        let ctx = app.ide_context.as_ref().expect("ide_context should be set");
        assert_eq!(ctx.short_id, "bbbb2222");
        assert!(ctx.context_path.is_file());
    }

    #[test]
    fn session_filter_cycles_only_through_sources_that_have_sessions() {
        let session = |ide| IdeSession {
            ide,
            id: "s".into(),
            short_id: "s".into(),
            title: "t".into(),
            cwd: None,
            source_path: PathBuf::from("C:/tmp/none"),
            modified_unix: 1,
            size_bytes: 1,
        };
        let mut picker = SessionPicker::from_sessions(
            None,
            vec![session(IdeKind::Kilo), session(IdeKind::Claude), session(IdeKind::Kilo)],
        );
        assert_eq!(
            picker.filter_options(),
            [None, Some(IdeKind::Claude), Some(IdeKind::Kilo)]
        );
        let mut seen = Vec::new();
        for _ in 0..3 {
            picker.cycle_filter(1);
            seen.push(picker.filter);
        }
        assert_eq!(seen, [Some(IdeKind::Claude), Some(IdeKind::Kilo), None]);
        picker.cycle_filter(-1);
        assert_eq!(picker.filter, Some(IdeKind::Kilo));
        assert_eq!(picker.filtered.len(), 2);
    }

    #[test]
    fn double_esc_interrupts_active_run_from_prompt_and_activity() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut app = App::new(AppConfig::default(), tx);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        app.begin_active_run(
            "opencode".to_string(),
            BackendKind::Opencode,
            "do work".to_string(),
            cancel_tx,
            "banner".to_string(),
        );
        app.run_focus = RunFocus::Field(FieldId::Prompt);

        // First Esc arms interrupt without cancelling or quitting.
        app.handle_key(key(KeyCode::Esc));
        assert!(app.is_esc_interrupt_armed());
        assert!(!app.should_quit);
        assert!(!app.active.as_ref().unwrap().cancel_requested);
        assert!(!*cancel_rx.borrow());

        // Second Esc within window triggers cancel.
        app.handle_key(key(KeyCode::Esc));
        assert!(!app.is_esc_interrupt_armed());
        assert!(!app.should_quit);
        assert!(app.active.as_ref().unwrap().cancel_requested);
        assert!(*cancel_rx.borrow());

        // From Activity pane while active, Esc must NOT quit the app.
        let (cancel_tx2, cancel_rx2) = watch::channel(false);
        app.begin_active_run(
            "opencode".to_string(),
            BackendKind::Opencode,
            "more work".to_string(),
            cancel_tx2,
            "banner".to_string(),
        );
        app.run_focus = RunFocus::Activity;
        app.handle_key(key(KeyCode::Esc));
        assert!(app.is_esc_interrupt_armed());
        assert!(!app.should_quit);
        app.handle_key(key(KeyCode::Esc));
        assert!(!app.should_quit);
        assert!(app.active.as_ref().unwrap().cancel_requested);
        assert!(*cancel_rx2.borrow());
    }

    #[test]
    fn non_esc_key_clears_double_esc_arm() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut app = App::new(AppConfig::default(), tx);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        app.begin_active_run(
            "opencode".to_string(),
            BackendKind::Opencode,
            "do work".to_string(),
            cancel_tx,
            "banner".to_string(),
        );
        app.run_focus = RunFocus::Field(FieldId::Prompt);

        app.handle_key(key(KeyCode::Esc));
        assert!(app.is_esc_interrupt_armed());

        // Typing another key disarms the double-Esc window.
        app.handle_key(key(KeyCode::Char('a')));
        assert!(!app.is_esc_interrupt_armed());

        // Next Esc re-arms instead of cancelling immediately.
        app.handle_key(key(KeyCode::Esc));
        assert!(app.is_esc_interrupt_armed());
        assert!(!app.active.as_ref().unwrap().cancel_requested);
        assert!(!*cancel_rx.borrow());
    }

    #[test]
    fn esc_closes_file_picker_without_interrupting_active_run() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.md"), "# Notes\n").unwrap();

        let (tx, _rx) = mpsc::unbounded_channel();
        let mut app = App::new(AppConfig::default(), tx);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        app.begin_active_run(
            "opencode".to_string(),
            BackendKind::Opencode,
            "do work".to_string(),
            cancel_tx,
            "banner".to_string(),
        );
        app.cwd.set_value(&dir.path().to_string_lossy());
        app.run_focus = RunFocus::Field(FieldId::Prompt);
        app.handle_key(key(KeyCode::Char('@')));
        assert!(app.file_picker.is_some());

        app.handle_key(key(KeyCode::Esc));
        assert!(app.file_picker.is_none());
        assert!(!app.is_esc_interrupt_armed());
        assert!(!app.active.as_ref().unwrap().cancel_requested);
        assert!(!*cancel_rx.borrow());
    }
}

/// Parse comma/space/semicolon-separated attached file paths while preserving quoted paths with spaces.
pub fn parse_attached_files(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;

    let push_token = |tok: &mut String, out: &mut Vec<String>| {
        let trimmed = tok.trim().trim_matches('"').trim_matches('\'').trim();
        if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_string());
        }
        tok.clear();
    };

    for ch in raw.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if matches!(ch, ',' | ';' | ' ' | '\t' | '\n' | '\r') => {
                push_token(&mut cur, &mut out);
            }
            None => cur.push(ch),
        }
    }
    push_token(&mut cur, &mut out);
    out
}

fn format_file_token(path: &str) -> String {
    if path.contains([' ', ',', ';']) {
        format!("\"{path}\"")
    } else {
        path.to_string()
    }
}

/// Append `path` to a `Files` input without duplicating existing entries; returns true if added.
fn append_attached_file(input: &mut TextInput, path: &str) -> bool {
    let clean = path.trim().trim_matches('"').trim_matches('\'').trim();
    if clean.is_empty() {
        return false;
    }
    let existing = parse_attached_files(&input.value());
    if existing.iter().any(|e| e == clean) {
        return false;
    }
    let token = format_file_token(clean);
    let current = input.value();
    let trimmed = current.trim_end();
    let updated = if trimmed.is_empty() {
        token
    } else if trimmed.ends_with(',') || trimmed.ends_with(';') {
        format!("{trimmed} {token}")
    } else {
        format!("{trimmed}, {token}")
    };
    input.set_value(&updated);
    true
}

/// Detect whether pasted text consists exclusively of existing local file paths (drag-and-drop).
/// The text a burst of queued key events spells, when the burst looks like a
/// paste the terminal delivered as keystrokes: at least two typable keys
/// (chars, Tab, Enter), nothing else pressed, and a Tab or newline among them.
/// Key releases are ignored. Any other event in the burst means no paste.
fn paste_text_from_key_burst(events: &[Event]) -> Option<String> {
    let mut text = String::new();
    let mut keys = 0usize;
    for event in events {
        let Event::Key(key) = event else {
            return None;
        };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        // AltGr arrives as CONTROL | ALT with a printable char.
        let plain = (!ctrl && !alt) || (ctrl && alt);
        match key.code {
            KeyCode::Char(c) if plain && !c.is_control() => text.push(c),
            KeyCode::Char('\r' | '\n') if !ctrl && !alt => text.push('\n'),
            KeyCode::Tab if !ctrl && !alt => text.push('\t'),
            KeyCode::Enter if !ctrl && !alt => text.push('\n'),
            _ => return None,
        }
        keys += 1;
    }
    (keys >= 2 && text.contains(['\t', '\n'])).then_some(text)
}

fn extract_dropped_file_paths(text: &str, cwd: &Path) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    // Strip PowerShell drag-drop prefix (`& 'C:\path with spaces.png'`).
    let normalized = trimmed.strip_prefix("& ").unwrap_or(trimmed).trim();

    // Fast path: single raw path (even unquoted with spaces).
    let single = normalized.trim_matches('"').trim_matches('\'').trim();
    if !single.contains(['\n', '\r'])
        && let Some(resolved) = resolve_existing_file(single, cwd)
    {
        return vec![resolved];
    }

    // Multi-file path: split by newlines or shell-style quoted tokens; ALL tokens must be real files.
    let raw_tokens = split_shell_tokens(normalized);
    if raw_tokens.is_empty() {
        return Vec::new();
    }
    let mut resolved = Vec::new();
    for tok in raw_tokens {
        let Some(r) = resolve_existing_file(&tok, cwd) else {
            return Vec::new();
        };
        resolved.push(r);
    }
    resolved
}

fn split_shell_tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in s.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !cur.trim().is_empty() {
                    out.push(cur.trim().to_string());
                }
                cur.clear();
            }
            None => cur.push(ch),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

fn resolve_existing_file(raw: &str, cwd: &Path) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let cleaned = decode_file_uri(raw);
    let p = PathBuf::from(&cleaned);
    let candidate = if p.is_absolute() {
        p
    } else {
        cwd.join(&p)
    };
    if !candidate.is_file() {
        return None;
    }
    if let Ok(rel) = candidate.strip_prefix(cwd) {
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if !rel_str.is_empty() {
            return Some(rel_str);
        }
    }
    Some(candidate.to_string_lossy().replace('\\', "/"))
}

fn decode_file_uri(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'').trim();
    let without_scheme = if let Some(rest) = trimmed.strip_prefix("file:///") {
        rest
    } else if let Some(rest) = trimmed.strip_prefix("file://") {
        rest
    } else {
        return trimmed.to_string();
    };
    without_scheme.replace("%20", " ")
}

/// Read files copied via Ctrl+C in Windows Explorer (`Clipboard::GetFileDropList`).
fn read_clipboard_file_drop_list(cwd: &Path) -> Result<Vec<String>, String> {
    #[cfg(windows)]
    {
        let script = "Add-Type -AssemblyName System.Windows.Forms; \
                      $list = [System.Windows.Forms.Clipboard]::GetFileDropList(); \
                      if ($null -ne $list -and $list.Count -gt 0) { $list | ForEach-Object { Write-Output $_ } }";
        let output = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script])
            .output()
            .map_err(|e| format!("failed to read clipboard files: {e}"))?;
        if !output.status.success() {
            return Ok(Vec::new());
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut resolved = Vec::new();
        for line in stdout.lines() {
            let trimmed = line.trim();
            if let Some(r) = resolve_existing_file(trimmed, cwd) {
                resolved.push(r);
            }
        }
        Ok(resolved)
    }
    #[cfg(not(windows))]
    {
        let _ = cwd;
        Ok(Vec::new())
    }
}

/// Save a clipboard screenshot/image to a temporary PNG file without external dependencies.
fn read_clipboard_image_to_temp_png() -> Result<Option<PathBuf>, String> {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let out_path = std::env::temp_dir().join(format!("freemux-clip-{ts}.png"));

    #[cfg(windows)]
    {
        let escaped = out_path.to_string_lossy().replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             Add-Type -AssemblyName System.Drawing; \
             $img = [System.Windows.Forms.Clipboard]::GetImage(); \
             if ($null -ne $img) {{ $img.Save('{escaped}', [System.Drawing.Imaging.ImageFormat]::Png); Write-Output 'SAVED' }}"
        );
        let output = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", &script])
            .output()
            .map_err(|e| format!("failed to run powershell: {e}"))?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        if stdout.contains("SAVED") && out_path.is_file() {
            return Ok(Some(out_path));
        }
        Ok(None)
    }

    #[cfg(target_os = "macos")]
    {
        let escaped = out_path.to_string_lossy().replace('"', "\\\"");
        let script = format!(
            "try\n\
             set imgData to the clipboard as «class PNGf»\n\
             set f to open for access POSIX file \"{escaped}\" with write permission\n\
             write imgData to f\n\
             close access f\n\
             return \"SAVED\"\n\
             on error\n\
             return \"NONE\"\n\
             end try"
        );
        let output = std::process::Command::new("osascript")
            .args(["-e", &script])
            .output()
            .map_err(|e| format!("failed to run osascript: {e}"))?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        if stdout.contains("SAVED") && out_path.is_file() {
            return Ok(Some(out_path));
        }
        Ok(None)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for (prog, args) in [
            ("wl-paste", &["--type", "image/png"][..]),
            ("xclip", &["-selection", "clipboard", "-t", "image/png", "-o"][..]),
        ] {
            if let Ok(output) = std::process::Command::new(prog).args(args).output()
                && output.status.success()
                && !output.stdout.is_empty()
            {
                std::fs::write(&out_path, &output.stdout)
                    .map_err(|e| format!("failed to write clipboard PNG: {e}"))?;
                return Ok(Some(out_path));
            }
        }
        Ok(None)
    }
}

fn read_clipboard_text() -> Option<String> {
    #[cfg(windows)]
    {
        let output = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", "Get-Clipboard -Raw"])
            .output()
            .ok()?;
        if output.status.success() {
            let s = String::from_utf8_lossy(&output.stdout).into_owned();
            if !s.is_empty() {
                return Some(s);
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn write_clipboard_text(text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    #[cfg(windows)]
    {
        let mut child = Command::new("clip.exe")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to launch clip.exe: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            // Write UTF-16LE + BOM so Windows clip.exe preserves Turkish/Unicode text cleanly.
            let mut utf16_bytes = Vec::with_capacity(2 + text.len() * 2);
            utf16_bytes.extend_from_slice(&[0xFF, 0xFE]);
            for code_unit in text.encode_utf16() {
                utf16_bytes.extend_from_slice(&code_unit.to_le_bytes());
            }
            stdin
                .write_all(&utf16_bytes)
                .map_err(|e| format!("failed to write clipboard: {e}"))?;
        }
        let status = child
            .wait()
            .map_err(|e| format!("clip.exe wait failed: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("clip.exe exited with {:?}", status.code()))
        }
    }
    #[cfg(target_os = "macos")]
    {
        let mut child = Command::new("pbcopy")
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to launch pbcopy: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(text.as_bytes())
                .map_err(|e| format!("failed to write pbcopy: {e}"))?;
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("pbcopy exited with {:?}", status.code()))
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for (cmd, args) in [
            ("wl-copy", &[][..]),
            ("xclip", &["-selection", "clipboard"][..]),
            ("xsel", &["--clipboard", "--input"][..]),
        ] {
            if let Ok(mut child) = Command::new(cmd).args(args).stdin(Stdio::piped()).spawn() {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                }
                if child.wait().is_ok_and(|s| s.success()) {
                    return Ok(());
                }
            }
        }
        Err("no clipboard tool found (install wl-copy, xclip, or xsel)".to_string())
    }
}

fn open_folder_in_os(path: &str) -> Result<(), String> {
    use std::process::{Command, Stdio};

    #[cfg(windows)]
    let res = Command::new("explorer.exe")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    #[cfg(target_os = "macos")]
    let res = Command::new("open")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let res = Command::new("xdg-open")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();

    res.map(|_| ()).map_err(|e| e.to_string())
}

/// Extract the active `@query` token ending at the cursor in a comma/space-separated `Files` field.
fn active_at_token(input: &TextInput) -> Option<(usize, String)> {
    let val = input.value();
    let chars: Vec<char> = val.chars().collect();
    let cursor = input.cursor().min(chars.len());
    let mut start = cursor;
    while start > 0 && !matches!(chars[start - 1], ',' | ' ' | ';') {
        start -= 1;
    }
    if start < cursor && chars[start] == '@' {
        let query: String = chars[start + 1..cursor].iter().collect();
        Some((start, query))
    } else {
        None
    }
}

/// Scan `root` breadth-first for selectable files, skipping heavy build/VCS folders.
fn scan_cwd_files(root: &Path) -> Vec<String> {
    const MAX_DEPTH: usize = 5;
    const MAX_FILES: usize = 1500;
    const SKIP_DIRS: [&str; 10] = [
        ".git",
        "target",
        "node_modules",
        ".next",
        "dist",
        "build",
        ".venv",
        "__pycache__",
        ".hyperframes",
        ".freemux-sessions",
    ];

    let mut out = Vec::new();
    let mut queue = VecDeque::new();
    queue.push_back((root.to_path_buf(), 0usize));

    while let Some((dir, depth)) = queue.pop_front() {
        if out.len() >= MAX_FILES {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut files = Vec::new();
        let mut subdirs = Vec::new();
        for entry in rd.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if ft.is_dir() {
                if depth < MAX_DEPTH && !SKIP_DIRS.iter().any(|s| name_str.eq_ignore_ascii_case(s))
                {
                    subdirs.push(path);
                }
            } else if ft.is_file() {
                files.push(path);
            }
        }
        files.sort();
        subdirs.sort();
        for file in files {
            if out.len() >= MAX_FILES {
                break;
            }
            if let Ok(rel) = file.strip_prefix(root) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if !rel_str.is_empty() {
                    out.push(rel_str);
                }
            }
        }
        for sub in subdirs {
            queue.push_back((sub, depth + 1));
        }
    }
    out
}

/// Word-wrap reasoning text into at most `max_lines` lines of ~`width` chars.
fn wrap_thinking(text: &str, width: usize, max_lines: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    'outer: for para in text.lines() {
        let mut cur = String::new();
        for word in para.split_whitespace() {
            if !cur.is_empty() && cur.chars().count() + 1 + word.chars().count() > width {
                out.push(std::mem::take(&mut cur));
                if out.len() >= max_lines {
                    break 'outer;
                }
            }
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(word);
        }
        if !cur.is_empty() {
            out.push(cur);
            if out.len() >= max_lines {
                break;
            }
        }
    }
    out
}

/// Rank relative file paths against a case-insensitive query (filename prefix > substring > fuzzy).
fn filter_file_matches(all: &[String], query: &str) -> Vec<String> {
    let q = query.trim().replace('\\', "/").to_lowercase();
    if q.is_empty() {
        return all.to_vec();
    }
    let mut scored: Vec<(u8, usize, &str)> = Vec::new();
    for path in all {
        let lower = path.to_lowercase();
        let file_name = lower.rsplit('/').next().unwrap_or(&lower);
        let rank = if file_name.starts_with(&q) {
            Some(0)
        } else if file_name.contains(&q) {
            Some(1)
        } else if lower.contains(&q) {
            Some(2)
        } else if is_subsequence(&q, &lower) {
            Some(3)
        } else {
            None
        };
        if let Some(r) = rank {
            scored.push((r, path.len(), path.as_str()));
        }
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(b.2)));
    scored.into_iter().map(|(_, _, p)| p.to_string()).collect()
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut h = haystack.chars();
    for nc in needle.chars() {
        if !h.any(|hc| hc == nc) {
            return false;
        }
    }
    true
}
