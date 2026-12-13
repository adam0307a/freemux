use super::*;

impl App {
    pub(in crate::tui::app) fn open_diff_modal(&mut self) {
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

    pub(in crate::tui::app) fn handle_diff_modal_key(&mut self, key: KeyEvent) {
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

    pub(in crate::tui::app) fn open_session_picker(&mut self) {
        self.file_picker = None;
        // `start_session_scan` assigns the real load id.
        self.session_picker = Some(SessionPicker::loading(None, 0));
        self.start_session_scan();
    }

    /// Scan local IDE session folders on a worker thread so the UI keeps drawing (and the
    /// spinner keeps turning) while hundreds of transcripts are read from disk.
    pub(in crate::tui::app) fn start_session_scan(&mut self) {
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

    pub(in crate::tui::app) fn handle_session_picker_key(&mut self, key: KeyEvent) {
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

    pub(in crate::tui::app) fn attach_selected_ide_session(&mut self) {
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

    pub(in crate::tui::app) fn effective_cwd(&self) -> PathBuf {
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

    pub(in crate::tui::app) fn paste_clipboard_image_or_text(&mut self) {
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

    pub(in crate::tui::app) fn sync_file_picker(&mut self) {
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

    pub(in crate::tui::app) fn accept_file_picker_selection(&mut self) {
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

    pub(in crate::tui::app) fn close_file_picker(&mut self) {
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

    pub(in crate::tui::app) fn scroll_activity(&mut self, delta: i32) {
        self.activity_back = apply_delta(self.activity_back, -delta);
    }

    pub(in crate::tui::app) fn scroll_result(&mut self, delta: i32) {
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
        if cfg!(test) || !crate::quota::is_enabled() {
            return;
        }
        let ready: Vec<BackendKind> = self
            .backends
            .iter()
            .filter(|b| b.available)
            .map(|b| b.backend)
            .collect();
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

    pub(in crate::tui::app) fn handle_skill_modal_key(&mut self, key: KeyEvent) {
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

    pub(in crate::tui::app) fn use_selected_role(&mut self) {
        let selected = self.roles.get(self.role_sel).map(|(name, _)| name.clone());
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

    pub(in crate::tui::app) fn use_selected_backend(&mut self) {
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
}
