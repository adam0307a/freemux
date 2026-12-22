use super::*;

impl App {
    /// Open the review window with what the last run left, if anything.
    pub(in crate::tui::app) fn open_diff_modal(&mut self) {
        let last_run = self.result.as_ref().and_then(|r| r.worktree.clone());
        self.file_picker = None;
        self.diff_modal = Some(DiffModal {
            items: last_run
                .into_iter()
                .map(|diff| DiffItem {
                    diff,
                    modified_unix: None,
                })
                .collect(),
            selected: 0,
            scroll: 0,
            busy: None,
            scan_id: self.diff_scan_seq,
            scanning: false,
            elsewhere: 0,
        });
    }

    /// Look for worktrees that earlier runs, or other freemux processes, left in this project.
    pub(in crate::tui::app) fn start_worktree_scan(&mut self) {
        let cwd = self.effective_cwd();
        let Some(modal) = self.diff_modal.as_mut() else {
            return;
        };
        self.diff_scan_seq += 1;
        let scan_id = self.diff_scan_seq;
        modal.scan_id = scan_id;
        modal.scanning = true;
        let mut known = self.finished_worktrees.clone();
        known.extend(
            modal
                .items
                .iter()
                .map(|item| item.diff.worktree_path.clone()),
        );
        let tx = self.run_tx.clone();
        tokio::spawn(async move {
            let result = worktree::scan_pending_worktrees(&cwd, &known, |worktree| {
                let _ = tx.send(RunEvent::WorktreeFound {
                    scan_id,
                    worktree: Box::new(worktree),
                });
            })
            .await
            .map_err(|err| err.to_string());
            let _ = tx.send(RunEvent::WorktreeScanDone { scan_id, result });
        });
    }

    pub(in crate::tui::app) fn add_found_worktree(&mut self, scan_id: u64, found: PendingWorktree) {
        let path = &found.diff.worktree_path;
        if self.finished_worktrees.contains(path) {
            return;
        }
        if let Some(modal) = self.diff_modal.as_mut()
            && modal.scan_id == scan_id
            && !modal
                .items
                .iter()
                .any(|item| &item.diff.worktree_path == path)
        {
            modal.items.push(DiffItem {
                modified_unix: Some(found.modified_unix),
                diff: found.diff,
            });
        }
    }

    pub(in crate::tui::app) fn finish_worktree_scan(
        &mut self,
        scan_id: u64,
        result: Result<usize, String>,
    ) {
        let Some(modal) = self.diff_modal.as_mut().filter(|m| m.scan_id == scan_id) else {
            return;
        };
        modal.scanning = false;
        modal.elsewhere = *result.as_ref().unwrap_or(&0);
        let nothing_waits = modal.items.is_empty();
        if nothing_waits {
            self.diff_modal = None;
        }
        match result {
            Ok(0) if nothing_waits => self.set_status(
                "No worktree changes waiting. Enable 'Worktree: on' before an edit task.",
                MsgKind::Info,
            ),
            Ok(elsewhere) if nothing_waits => self.set_status(
                format!(
                    "No worktree changes waiting here, {elsewhere} in other projects (`freemux worktree`)."
                ),
                MsgKind::Info,
            ),
            Ok(_) => {}
            Err(err) => self.set_status(err, MsgKind::Warn),
        }
    }

    /// Take an applied or discarded worktree out of the window and out of the last result.
    pub(in crate::tui::app) fn forget_worktree(&mut self, worktree_path: &str) {
        if let Some(modal) = self.diff_modal.as_mut() {
            modal.busy = None;
            modal.remove(worktree_path);
            if modal.items.is_empty() {
                self.diff_modal = None;
            }
        }
        if let Some(res) = self.result.as_mut()
            && res
                .worktree
                .as_ref()
                .is_some_and(|w| w.worktree_path == worktree_path)
        {
            res.worktree = None;
        }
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
            let is_busy = modal.busy.is_some();
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::F(6) if !is_busy => {
                    action = Action::Close
                }
                KeyCode::Char('a') | KeyCode::Char('A') | KeyCode::Enter if !is_busy => {
                    action = Action::Apply
                }
                KeyCode::Char('x') | KeyCode::Char('X') | KeyCode::Char('d') if !is_busy => {
                    action = Action::Discard
                }
                KeyCode::Tab | KeyCode::Right if !is_busy => modal.step(true),
                KeyCode::BackTab | KeyCode::Left if !is_busy => modal.step(false),
                KeyCode::Char('c') | KeyCode::Char('C') => action = Action::CopyPath,
                KeyCode::Char('o') | KeyCode::Char('O') => action = Action::OpenFolder,
                KeyCode::Up | KeyCode::Char('k') => {
                    modal.scroll = modal.scroll.saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    modal.scroll = modal.scroll.saturating_add(1);
                }
                KeyCode::PageUp => modal.scroll = modal.scroll.saturating_sub(12),
                KeyCode::PageDown => modal.scroll = modal.scroll.saturating_add(12),
                KeyCode::Home => modal.scroll = 0,
                KeyCode::End => modal.scroll = usize::MAX,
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
                if let Some(diff) = self.diff_modal.as_ref().and_then(DiffModal::current) {
                    let path = diff.worktree_path.clone();
                    match open_folder_in_os(&path) {
                        Ok(()) => self.set_status(format!("Opened folder: {path}"), MsgKind::Ok),
                        Err(err) => {
                            self.set_status(format!("Open folder failed: {err}"), MsgKind::Error)
                        }
                    }
                }
            }
            Action::Apply => {
                if let Some(modal) = self.diff_modal.as_mut()
                    && let Some(diff) = modal.current()
                {
                    let repo = PathBuf::from(&diff.repo_root);
                    let worktree_path = diff.worktree_path.clone();
                    modal.busy = Some("Applying patch…");
                    self.finished_worktrees.push(worktree_path.clone());
                    self.set_status("Applying worktree patch…", MsgKind::Info);
                    let tx = self.run_tx.clone();
                    tokio::spawn(async move {
                        let result =
                            worktree::apply_worktree_changes(&repo, Path::new(&worktree_path))
                                .await
                                .map_err(|err| format!("{err:#}"));
                        let _ = tx.send(RunEvent::WorktreeApplied {
                            worktree_path,
                            result,
                        });
                    });
                }
            }
            Action::Discard => {
                if let Some(diff) = self.diff_modal.as_ref().and_then(DiffModal::current) {
                    let repo = PathBuf::from(&diff.repo_root);
                    let worktree_path = diff.worktree_path.clone();
                    self.finished_worktrees.push(worktree_path.clone());
                    self.forget_worktree(&worktree_path);
                    self.set_status("Discarding worktree…", MsgKind::Warn);
                    let tx = self.run_tx.clone();
                    tokio::spawn(async move {
                        let error = worktree::discard_worktree(&repo, Path::new(&worktree_path))
                            .await
                            .err()
                            .map(|err| format!("{err:#}"));
                        let _ = tx.send(RunEvent::WorktreeDiscarded {
                            worktree_path,
                            error,
                        });
                    });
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
            let tx_found = tx.clone();
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                discover_per_source_each(250, |sessions| {
                    let _ = tx_found.send(RunEvent::SessionsFound { load_id, sessions });
                });
            }));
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
                    KeyCode::Down | KeyCode::Char('j') => {
                        picker.preview_scroll = picker.preview_scroll.saturating_add(1);
                    }
                    KeyCode::PageUp => {
                        picker.preview_scroll = picker.preview_scroll.saturating_sub(10);
                    }
                    KeyCode::PageDown => {
                        picker.preview_scroll = picker.preview_scroll.saturating_add(10);
                    }
                    KeyCode::Home => picker.preview_scroll = 0,
                    KeyCode::End => picker.preview_scroll = usize::MAX,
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
        self.chat_turns.clear();
        self.result = None;
        self.result_prompt.clear();
        self.result_scroll = 0;
        self.invalidate_result_cache();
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
                    self.sync_chat_turns_from_thread();
                    let mem_bytes = memory::estimate_memory_bytes(
                        &self.thread,
                        Path::new(self.cwd.value().trim()),
                        self.memory_mode,
                    );
                    self.session_picker = None;
                    self.tab = Tab::Run;
                    self.run_focus = RunFocus::Field(FieldId::Prompt);
                    self.result_scroll = usize::MAX;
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
                    self.invalidate_result_cache();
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
                        m.preview_scroll = m.preview_scroll.saturating_add(1);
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
                    m.preview_scroll = m.preview_scroll.saturating_add(10);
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

    pub fn open_wallpaper_modal(&mut self) {
        let cwd = self.effective_cwd();
        let candidates = if cfg!(test) {
            Vec::new()
        } else {
            wallpaper::scan_candidate_images(&cwd)
        };
        let current = self.wallpaper.path.as_deref().unwrap_or("");
        let selected = candidates
            .iter()
            .position(|p| p.to_string_lossy() == current)
            .unwrap_or(0);
        self.wallpaper_modal = Some(WallpaperModal {
            original: self.wallpaper.clone(),
            draft: self.wallpaper.clone(),
            draft_keep_on_exit: self.keep_terminal_on_exit,
            path_input: TextInput::new(current),
            focus: WallpaperFocus::Path,
            candidates,
            selected,
            scroll: 0,
            error: None,
        });
        self.set_status(
            "Wallpaper (F12 / Ctrl+B) — Tab section, Ctrl+K keep/restore on exit, Enter save, Esc revert.",
            MsgKind::Info,
        );
    }

    fn apply_wallpaper_preview(&mut self, cfg: WallpaperConfig) {
        self.wallpaper = cfg;
        if !cfg!(test) {
            let _ = wallpaper::apply(&self.wallpaper);
        }
    }

    pub(in crate::tui::app) fn paste_into_wallpaper_modal(&mut self, text: &str) {
        let first_line = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("");
        let cwd = self.effective_cwd();
        let resolved = wallpaper::resolve_wallpaper_input(first_line, &cwd);
        let Some(modal) = self.wallpaper_modal.as_mut() else {
            return;
        };
        let cleaned = match &resolved {
            Ok(Some(path)) => path.clone(),
            Ok(None) => String::new(),
            Err(_) => first_line.to_string(),
        };
        modal.path_input.set_value(&cleaned);
        modal.focus = WallpaperFocus::Path;
        match resolved {
            Ok(opt) => {
                modal.error = None;
                modal.draft.path = opt;
                let preview = modal.draft.clone();
                self.apply_wallpaper_preview(preview);
            }
            Err(err) => {
                modal.error = Some(err);
            }
        }
    }

    fn commit_wallpaper_modal(&mut self) {
        let cwd = self.effective_cwd();
        let raw = self
            .wallpaper_modal
            .as_ref()
            .map(|m| m.path_input.value())
            .unwrap_or_default();
        match wallpaper::resolve_wallpaper_input(&raw, &cwd) {
            Ok(resolved) => {
                let mut modal = self.wallpaper_modal.take().expect("modal checked");
                modal.draft.path = resolved;
                let keep_changed = modal.draft_keep_on_exit != self.keep_terminal_on_exit;
                self.wallpaper = modal.draft;
                self.keep_terminal_on_exit = modal.draft_keep_on_exit;
                let outcome = if cfg!(test) {
                    Outcome::Manual
                } else {
                    wallpaper::save(&self.wallpaper);
                    crate::tui::transparency::save_keep_on_exit(self.keep_terminal_on_exit);
                    wallpaper::apply(&self.wallpaper)
                };
                let (msg, kind) = if !self.wallpaper.is_active() && keep_changed {
                    if self.keep_terminal_on_exit {
                        (
                            "Terminal look set to permanent (kept in Windows Terminal after exit)."
                                .to_string(),
                            MsgKind::Ok,
                        )
                    } else {
                        (
                            "Terminal look set to temporary (Windows Terminal restores when fmx exits)."
                                .to_string(),
                            MsgKind::Info,
                        )
                    }
                } else {
                    let base = if cfg!(test) && self.wallpaper.is_active() {
                        format!(
                            "Wallpaper saved: {} ({}%).",
                            self.wallpaper.display_name(),
                            self.wallpaper.opacity
                        )
                    } else if self.wallpaper.is_active() && matches!(outcome, Outcome::Applied) {
                        let suffix = if self.keep_terminal_on_exit {
                            " (kept in terminal on exit)"
                        } else {
                            " (fmx only · restores on exit)"
                        };
                        format!(
                            "{}{suffix}",
                            wallpaper::status_from_outcome(&self.wallpaper, &outcome)
                        )
                    } else {
                        wallpaper::status_from_outcome(&self.wallpaper, &outcome)
                    };
                    let kind = match outcome {
                        Outcome::Applied => MsgKind::Ok,
                        Outcome::Manual => {
                            if self.wallpaper.is_active() {
                                MsgKind::Ok
                            } else {
                                MsgKind::Info
                            }
                        }
                        Outcome::Failed(_) => MsgKind::Warn,
                    };
                    (base, kind)
                };
                self.set_status(msg, kind);
            }
            Err(err) => {
                if let Some(modal) = self.wallpaper_modal.as_mut() {
                    modal.error = Some(err.clone());
                    modal.focus = WallpaperFocus::Path;
                }
                self.set_status(err, MsgKind::Warn);
            }
        }
    }

    fn cancel_wallpaper_modal(&mut self) {
        let Some(modal) = self.wallpaper_modal.take() else {
            return;
        };
        self.apply_wallpaper_preview(modal.original);
        self.set_status("Wallpaper unchanged.", MsgKind::Info);
    }

    pub(in crate::tui::app) fn handle_wallpaper_modal_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);

        if key.code == KeyCode::Esc {
            self.cancel_wallpaper_modal();
            return;
        }
        if key.code == KeyCode::Enter {
            self.commit_wallpaper_modal();
            return;
        }

        let mut preview_to_apply: Option<WallpaperConfig> = None;
        let has_gallery = self
            .wallpaper_modal
            .as_ref()
            .is_some_and(|m| !m.candidates.is_empty());

        if let Some(modal) = self.wallpaper_modal.as_mut() {
            if key.code == KeyCode::Tab {
                modal.path_input.clear_selection();
                modal.focus = modal.focus.cycle(!shift, has_gallery);
                return;
            }
            if key.code == KeyCode::BackTab {
                modal.path_input.clear_selection();
                modal.focus = modal.focus.cycle(false, has_gallery);
                return;
            }
            if (ctrl && matches!(key.code, KeyCode::Char('d' | 'D')))
                || (modal.focus != WallpaperFocus::Path
                    && matches!(key.code, KeyCode::Char('d' | 'D')))
            {
                modal.path_input.set_value("desktopWallpaper");
                modal.draft.path = Some("desktopWallpaper".to_string());
                modal.error = None;
                preview_to_apply = Some(modal.draft.clone());
            } else if (ctrl && matches!(key.code, KeyCode::Char('k' | 'K')))
                || (!matches!(modal.focus, WallpaperFocus::Path | WallpaperFocus::Gallery)
                    && matches!(key.code, KeyCode::Char('k' | 'K')))
            {
                modal.draft_keep_on_exit = !modal.draft_keep_on_exit;
            } else if modal.focus != WallpaperFocus::Path
                && matches!(key.code, KeyCode::Char('x' | 'X'))
            {
                modal.path_input.clear();
                modal.draft.path = None;
                modal.error = None;
                preview_to_apply = Some(modal.draft.clone());
            } else {
                match modal.focus {
                    WallpaperFocus::Path => match key.code {
                        KeyCode::Down => {
                            modal.path_input.clear_selection();
                            modal.focus = WallpaperFocus::Opacity;
                        }
                        KeyCode::Char('u' | 'U') if ctrl => {
                            modal.path_input.clear();
                            modal.error = None;
                        }
                        _ => {
                            handle_textinput_key(&mut modal.path_input, key);
                            modal.error = None;
                        }
                    },
                    WallpaperFocus::Opacity => match key.code {
                        KeyCode::Left | KeyCode::Char('-') => {
                            modal.draft.step_opacity(false);
                            preview_to_apply = Some(modal.draft.clone());
                        }
                        KeyCode::Right | KeyCode::Char('+' | '=') => {
                            modal.draft.step_opacity(true);
                            preview_to_apply = Some(modal.draft.clone());
                        }
                        KeyCode::Up => modal.focus = WallpaperFocus::Path,
                        KeyCode::Down => modal.focus = WallpaperFocus::Stretch,
                        _ => {}
                    },
                    WallpaperFocus::Stretch => match key.code {
                        KeyCode::Left => {
                            modal.draft.stretch = modal.draft.stretch.cycle(false);
                            preview_to_apply = Some(modal.draft.clone());
                        }
                        KeyCode::Right | KeyCode::Char(' ') => {
                            modal.draft.stretch = modal.draft.stretch.cycle(true);
                            preview_to_apply = Some(modal.draft.clone());
                        }
                        KeyCode::Up => modal.focus = WallpaperFocus::Opacity,
                        KeyCode::Down => modal.focus = WallpaperFocus::KeepOnExit,
                        _ => {}
                    },
                    WallpaperFocus::KeepOnExit => match key.code {
                        KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') => {
                            modal.draft_keep_on_exit = !modal.draft_keep_on_exit;
                        }
                        KeyCode::Up => modal.focus = WallpaperFocus::Stretch,
                        KeyCode::Down => {
                            modal.focus = if has_gallery {
                                WallpaperFocus::Gallery
                            } else {
                                WallpaperFocus::Path
                            };
                        }
                        _ => {}
                    },
                    WallpaperFocus::Gallery => match key.code {
                        KeyCode::Up | KeyCode::Char('k') => {
                            if !modal.candidates.is_empty() && modal.selected > 0 {
                                modal.selected -= 1;
                                let chosen = modal.candidates[modal.selected]
                                    .to_string_lossy()
                                    .into_owned();
                                modal.path_input.set_value(&chosen);
                                modal.draft.path = Some(chosen);
                                modal.error = None;
                                preview_to_apply = Some(modal.draft.clone());
                            }
                        }
                        KeyCode::Down | KeyCode::Char('j') => {
                            if modal.selected + 1 < modal.candidates.len() {
                                modal.selected += 1;
                                let chosen = modal.candidates[modal.selected]
                                    .to_string_lossy()
                                    .into_owned();
                                modal.path_input.set_value(&chosen);
                                modal.draft.path = Some(chosen);
                                modal.error = None;
                                preview_to_apply = Some(modal.draft.clone());
                            }
                        }
                        KeyCode::Left | KeyCode::Char('-') => {
                            modal.draft.step_opacity(false);
                            preview_to_apply = Some(modal.draft.clone());
                        }
                        KeyCode::Right | KeyCode::Char('+' | '=') => {
                            modal.draft.step_opacity(true);
                            preview_to_apply = Some(modal.draft.clone());
                        }
                        _ => {}
                    },
                }
            }
        }

        if let Some(cfg) = preview_to_apply {
            self.apply_wallpaper_preview(cfg);
        }
    }

    pub fn clear_output(&mut self) {
        self.activity.clear();
        self.activity_back = 0;
        self.result = None;
        self.result_prompt.clear();
        self.result_scroll = 0;
        self.chat_turns.clear();
        self.invalidate_result_cache();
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

    pub fn switch_backend(&mut self, backend: BackendKind) {
        self.backend_idx = BackendKind::all()
            .iter()
            .position(|b| *b == backend)
            .map(|i| i + 1)
            .unwrap_or(0);
        if let Some(sel) = self.backends.iter().position(|b| b.backend == backend) {
            self.backend_sel = sel;
        }
        self.tab = Tab::Run;
        self.run_focus = RunFocus::Field(FieldId::Prompt);
        let available = self
            .backends
            .iter()
            .find(|b| b.backend == backend)
            .is_some_and(|b| b.available);
        if available {
            self.set_status(format!("Backend switched to '{backend}'."), MsgKind::Ok);
        } else {
            self.set_status(
                format!("Backend switched to '{backend}' (not installed on PATH)."),
                MsgKind::Warn,
            );
        }
    }

    pub fn backend_picker_rows(&self) -> Vec<BackendPickerRow> {
        let query = self
            .backend_picker
            .as_ref()
            .map(|m| m.search.value())
            .unwrap_or_default();
        build_backend_picker_rows(&self.backends, &query)
    }

    pub(in crate::tui::app) fn backend_picker_selectable_count(&self) -> usize {
        self.backend_picker_rows()
            .iter()
            .filter(|r| matches!(r, BackendPickerRow::Backend { .. }))
            .count()
    }

    pub(in crate::tui::app) fn backend_picker_selected_backend(&self) -> Option<BackendKind> {
        let selected = self.backend_picker.as_ref()?.selected;
        let rows = self.backend_picker_rows();
        rows.into_iter().find_map(|row| match row {
            BackendPickerRow::Backend {
                backend_idx,
                item_idx,
            } if item_idx == selected => self.backends.get(backend_idx).map(|b| b.backend),
            _ => None,
        })
    }

    pub fn open_backend_picker(&mut self) {
        self.open_backend_picker_with_query("");
    }

    pub fn open_backend_picker_with_query(&mut self, initial_query: &str) {
        self.slash_menu = None;
        let active = self.effective_backend();
        let rows = build_backend_picker_rows(&self.backends, initial_query);
        let initial_sel = if initial_query.trim().is_empty() {
            rows.iter()
                .find_map(|row| match row {
                    BackendPickerRow::Backend {
                        backend_idx,
                        item_idx,
                    } if self
                        .backends
                        .get(*backend_idx)
                        .is_some_and(|b| Some(b.backend) == active) =>
                    {
                        Some(*item_idx)
                    }
                    _ => None,
                })
                .unwrap_or(0)
        } else {
            0
        };
        self.backend_picker = Some(BackendPickerModal {
            search: TextInput::new(initial_query),
            selected: initial_sel,
            scroll: 0,
        });
        self.set_status(
            "Select backend — type to search, ↑↓ navigate, Enter switch, Esc close.",
            MsgKind::Info,
        );
    }

    pub(in crate::tui::app) fn step_backend_picker(&mut self, delta: isize) {
        let count = self.backend_picker_selectable_count();
        let Some(modal) = self.backend_picker.as_mut() else {
            return;
        };
        if count == 0 {
            modal.selected = 0;
            modal.scroll = 0;
            return;
        }
        let max_idx = (count - 1) as isize;
        modal.selected = (modal.selected as isize + delta).clamp(0, max_idx) as usize;
    }

    pub(in crate::tui::app) fn commit_backend_picker(&mut self) {
        let picked = self.backend_picker_selected_backend();
        self.backend_picker = None;
        if let Some(backend) = picked {
            self.switch_backend(backend);
        } else {
            self.set_status("No matching backend selected.", MsgKind::Warn);
        }
    }

    pub(in crate::tui::app) fn handle_backend_picker_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                self.backend_picker = None;
                self.set_status("Cancelled backend selection.", MsgKind::Info);
            }
            KeyCode::Enter => self.commit_backend_picker(),
            KeyCode::Up => self.step_backend_picker(-1),
            KeyCode::Down => self.step_backend_picker(1),
            KeyCode::Char('p' | 'P') if ctrl => self.step_backend_picker(-1),
            KeyCode::Char('n' | 'N') if ctrl => self.step_backend_picker(1),
            KeyCode::PageUp => self.step_backend_picker(-5),
            KeyCode::PageDown => self.step_backend_picker(5),
            _ => {
                let mut changed = false;
                if let Some(modal) = self.backend_picker.as_mut() {
                    let before = modal.search.value().to_string();
                    handle_textinput_key(&mut modal.search, key);
                    if modal.search.value() != before {
                        modal.selected = 0;
                        modal.scroll = 0;
                        changed = true;
                    }
                }
                let _ = changed;
            }
        }
    }

    pub(in crate::tui::app) fn sync_slash_menu(&mut self) {
        if self.tab != Tab::Run
            || self.run_focus != RunFocus::Field(FieldId::Prompt)
            || self.file_picker.is_some()
        {
            self.slash_menu = None;
            return;
        }
        let text = self.prompt.text();
        if text.contains('\n') || !text.starts_with('/') || text.chars().any(char::is_whitespace) {
            self.slash_menu = None;
            return;
        }
        let query = text[1..].to_string();
        let matches = SlashCommand::matching(&query);
        if matches.is_empty() {
            self.slash_menu = None;
            return;
        }
        let selected = match &self.slash_menu {
            Some(prev) if prev.query == query => prev.selected.min(matches.len() - 1),
            _ => 0,
        };
        self.slash_menu = Some(SlashMenu {
            query,
            matches,
            selected,
        });
    }

    pub(in crate::tui::app) fn accept_slash_menu_selection(&mut self) -> bool {
        let Some(menu) = self.slash_menu.take() else {
            return false;
        };
        let Some(&cmd) = menu.matches.get(menu.selected) else {
            return false;
        };
        self.prompt.clear();
        self.execute_slash_command(cmd, None);
        true
    }

    pub(in crate::tui::app) fn try_execute_prompt_slash_command(&mut self) -> bool {
        let text = self.prompt.text();
        let trimmed = text.trim();
        if trimmed.contains('\n') || !trimmed.starts_with('/') {
            return false;
        }
        let body = &trimmed[1..];
        let mut parts = body.splitn(2, char::is_whitespace);
        let token = parts.next().unwrap_or("");
        let Some(cmd) = SlashCommand::parse_exact(token) else {
            return false;
        };
        let arg = parts.next().map(str::trim).filter(|s| !s.is_empty());
        self.prompt.clear();
        self.slash_menu = None;
        self.execute_slash_command(cmd, arg);
        true
    }

    pub(in crate::tui::app) fn execute_slash_command(
        &mut self,
        cmd: SlashCommand,
        arg: Option<&str>,
    ) {
        match cmd {
            SlashCommand::Backend => {
                if let Some(raw) = arg.map(str::trim).filter(|s| !s.is_empty()) {
                    if let Ok(kind) = raw.parse::<BackendKind>() {
                        self.switch_backend(kind);
                    } else {
                        let q = raw.to_ascii_lowercase();
                        let prefix_hits: Vec<BackendKind> = BackendKind::all()
                            .iter()
                            .copied()
                            .filter(|b| b.as_str().starts_with(&q))
                            .collect();
                        if prefix_hits.len() == 1 {
                            self.switch_backend(prefix_hits[0]);
                        } else {
                            self.open_backend_picker_with_query(raw);
                            self.set_status(
                                format!("No exact backend '{raw}' — filter & pick below."),
                                MsgKind::Warn,
                            );
                        }
                    }
                } else {
                    self.open_backend_picker();
                }
            }
            SlashCommand::Options => self.toggle_run_options(),
            SlashCommand::Session => self.open_session_picker(),
            SlashCommand::Theme => self.open_theme_modal(),
            SlashCommand::Wallpaper => self.open_wallpaper_modal(),
            SlashCommand::Worktree => {
                self.worktree_enabled = !self.worktree_enabled;
                self.set_status(
                    if self.worktree_enabled {
                        "Worktree isolation: on"
                    } else {
                        "Worktree isolation: off"
                    },
                    MsgKind::Info,
                );
            }
            SlashCommand::NewThread => self.start_new_thread(),
            SlashCommand::Clear => self.clear_output(),
        }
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
