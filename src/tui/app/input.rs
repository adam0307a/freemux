use super::*;

impl App {
    // ----- input ------------------------------------------------------------

    pub fn handle_event(&mut self, event: Event) {
        match event {
            Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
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
    pub(in crate::tui::app) fn accepts_paste(&self) -> bool {
        if let Some(panel) = self.question.as_ref() {
            return panel.editing;
        }
        if self.theme_modal.is_some()
            || self.wallpaper_modal.is_some()
            || self.skill_modal.is_some()
            || self.diff_modal.is_some()
        {
            return self.wallpaper_modal.is_some();
        }
        if self.session_picker.is_some() || self.backend_picker.is_some() {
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
        if self.wallpaper_modal.is_some() {
            self.paste_into_wallpaper_modal(text);
            return;
        }
        if let Some(modal) = self.backend_picker.as_mut() {
            let line = text.lines().next().unwrap_or("");
            if !line.is_empty() {
                modal.search.insert_str(line);
                modal.selected = 0;
                modal.scroll = 0;
            }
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
                        self.sync_slash_menu();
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

    pub(in crate::tui::app) fn clear_active_selection(&mut self) {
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
                && matches!(key.code, KeyCode::Char('q' | 'Q' | 'c' | 'C' | 'x' | 'X')))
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
                KeyCode::Char('r') | KeyCode::Char('R')
                    if self.session_picker.is_none()
                        && self.wallpaper_modal.is_none()
                        && self.backend_picker.is_none() =>
                {
                    self.start_run();
                    return;
                }
                KeyCode::Char('p') | KeyCode::Char('P')
                    if self.tab == Tab::Run
                        && self.session_picker.is_none()
                        && self.diff_modal.is_none()
                        && self.skill_modal.is_none()
                        && self.theme_modal.is_none()
                        && self.wallpaper_modal.is_none()
                        && self.backend_picker.is_none()
                        && self.slash_menu.is_none() =>
                {
                    self.toggle_run_options();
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
                KeyCode::Char('b') | KeyCode::Char('B') if self.wallpaper_modal.is_none() => {
                    self.open_wallpaper_modal();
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
                    if self.session_picker.is_none()
                        && self.diff_modal.is_none()
                        && self.wallpaper_modal.is_none()
                        && self.backend_picker.is_none()
                        && self.slash_menu.is_none() =>
                {
                    self.start_new_thread();
                    return;
                }
                KeyCode::Char('v') | KeyCode::Char('V')
                    if self.tab == Tab::Run
                        && self.session_picker.is_none()
                        && self.wallpaper_modal.is_none()
                        && self.backend_picker.is_none() =>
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

        if self.wallpaper_modal.is_some() {
            self.handle_wallpaper_modal_key(key);
            return;
        }

        if !ctrl && !alt && matches!(key.code, KeyCode::F(12) | KeyCode::F(11)) {
            self.open_wallpaper_modal();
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

        if self.backend_picker.is_some() {
            self.handle_backend_picker_key(key);
            return;
        }

        if !ctrl
            && !alt
            && key.code == KeyCode::Esc
            && self.active.is_some()
            && !self.has_local_esc_target()
        {
            self.handle_active_run_esc();
            return;
        }

        if !ctrl && !alt && key.code == KeyCode::F(6) {
            self.open_diff_modal();
            self.start_worktree_scan();
            return;
        }
        if !ctrl && !alt && key.code == KeyCode::F(5) {
            if self.tab != Tab::Run {
                self.tab = Tab::Run;
                if !self.run_options_open {
                    self.toggle_run_options();
                }
            } else {
                self.toggle_run_options();
            }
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

        if !ctrl
            && !alt
            && let KeyCode::F(n) = key.code
            && (1..=4).contains(&n)
        {
            self.file_picker = None;
            self.slash_menu = None;
            self.tab = Tab::all()[n as usize - 1];
            return;
        }

        if alt
            && !ctrl
            && let KeyCode::Char(c) = key.code
            && ('1'..='4').contains(&c)
        {
            self.file_picker = None;
            self.slash_menu = None;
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
                if self.tab == Tab::Run
                    && self.run_focus == RunFocus::Field(FieldId::Prompt)
                    && self.slash_menu.is_some()
                {
                    self.accept_slash_menu_selection();
                    return;
                }
                self.file_picker = None;
                self.slash_menu = None;
                self.focus_next();
                return;
            }
            KeyCode::BackTab => {
                self.file_picker = None;
                self.slash_menu = None;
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

    pub(in crate::tui::app) fn focus_next(&mut self) {
        self.clear_active_selection();
        match self.tab {
            Tab::Run => {
                if self.run_options_open {
                    self.run_focus = self.run_focus.next();
                } else {
                    self.run_focus = match self.run_focus {
                        RunFocus::Field(_) => {
                            if self.active.is_some() {
                                RunFocus::Activity
                            } else {
                                RunFocus::Result
                            }
                        }
                        RunFocus::Activity => RunFocus::Result,
                        RunFocus::Result => RunFocus::Field(FieldId::Prompt),
                    };
                }
            }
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

    pub(in crate::tui::app) fn focus_prev(&mut self) {
        self.clear_active_selection();
        match self.tab {
            Tab::Run => {
                if self.run_options_open {
                    self.run_focus = self.run_focus.prev();
                } else {
                    self.run_focus = match self.run_focus {
                        RunFocus::Field(_) => RunFocus::Result,
                        RunFocus::Result => {
                            if self.active.is_some() {
                                RunFocus::Activity
                            } else {
                                RunFocus::Field(FieldId::Prompt)
                            }
                        }
                        RunFocus::Activity => RunFocus::Field(FieldId::Prompt),
                    };
                }
            }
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

    pub(in crate::tui::app) fn handle_backends_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.backend_sel = self.backend_sel.saturating_sub(1)
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.backend_sel + 1 < self.backends.len() {
                    self.backend_sel += 1;
                }
            }
            KeyCode::Char('r') => {
                crate::quota::STORE.clear_marks();
                self.refresh_backends();
                if crate::quota::is_enabled() {
                    self.start_quota_refresh();
                    self.set_status("Backends re-detected; refreshing quota…", MsgKind::Info);
                } else {
                    self.set_status(
                        "Backends re-detected (quota off — press Q to enable).",
                        MsgKind::Info,
                    );
                }
            }
            KeyCode::Char('Q') => {
                if crate::quota::env_forces_disabled() {
                    self.set_status(
                        "Quota lookups are disabled by FREEMUX_NO_QUOTA.",
                        MsgKind::Warn,
                    );
                } else {
                    let next = !crate::quota::is_enabled();
                    crate::quota::set_enabled(next);
                    crate::quota::save_quota_pref(next);
                    if next {
                        crate::quota::enable_background_refresh();
                        self.start_quota_refresh();
                        self.set_status(
                            "Quota lookups enabled (saved to ~/.freemux/quota).",
                            MsgKind::Info,
                        );
                    } else {
                        for b in &mut self.backends {
                            b.quota = None;
                        }
                        self.set_status(
                            "Quota lookups disabled (saved to ~/.freemux/quota). Press Q to re-enable.",
                            MsgKind::Info,
                        );
                    }
                }
            }
            KeyCode::Char('s') => self.open_skill_modal(),
            KeyCode::Enter => self.use_selected_backend(),
            KeyCode::Char('q') | KeyCode::Esc => self.quit(),
            _ => {}
        }
    }

    pub(in crate::tui::app) fn handle_roles_key(&mut self, key: KeyEvent) {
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
                KeyCode::Down | KeyCode::Char('j') => {
                    self.roles_detail_scroll = self.roles_detail_scroll.saturating_add(1)
                }
                KeyCode::PageUp => {
                    self.roles_detail_scroll = self.roles_detail_scroll.saturating_sub(10)
                }
                KeyCode::PageDown => {
                    self.roles_detail_scroll = self.roles_detail_scroll.saturating_add(10)
                }
                KeyCode::Home => self.roles_detail_scroll = 0,
                KeyCode::End => self.roles_detail_scroll = usize::MAX,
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

    pub(in crate::tui::app) fn handle_template_picker_key(&mut self, key: KeyEvent) {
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
                    KeyCode::Down | KeyCode::Char('j') => {
                        picker.detail_scroll = picker.detail_scroll.saturating_add(1);
                    }
                    KeyCode::PageUp => {
                        picker.detail_scroll = picker.detail_scroll.saturating_sub(10);
                    }
                    KeyCode::PageDown => {
                        picker.detail_scroll = picker.detail_scroll.saturating_add(10);
                    }
                    KeyCode::Home => picker.detail_scroll = 0,
                    KeyCode::End => picker.detail_scroll = usize::MAX,
                    _ => {}
                },
                KeyCode::Up | KeyCode::Char('k') => {
                    picker.selected = picker.selected.saturating_sub(1);
                    picker.detail_scroll = 0;
                }
                KeyCode::Down | KeyCode::Char('j')
                    if picker.selected + 1 < picker.templates.len() =>
                {
                    picker.selected += 1;
                    picker.detail_scroll = 0;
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

    pub(in crate::tui::app) fn handle_import_modal_key(&mut self, key: KeyEvent) {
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
                        KeyCode::Down | KeyCode::Char('j') => {
                            modal.preview_scroll = modal.preview_scroll.saturating_add(1);
                        }
                        KeyCode::PageUp => {
                            modal.preview_scroll = modal.preview_scroll.saturating_sub(10);
                        }
                        KeyCode::PageDown => {
                            modal.preview_scroll = modal.preview_scroll.saturating_add(10);
                        }
                        KeyCode::Home => modal.preview_scroll = 0,
                        KeyCode::End => modal.preview_scroll = usize::MAX,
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

    pub(in crate::tui::app) fn handle_role_editor_key(&mut self, key: KeyEvent) {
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
                            KeyCode::Right | KeyCode::Char(' ') => draft.cycle_selector(field, 1),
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

    pub(in crate::tui::app) fn handle_history_key(&mut self, key: KeyEvent) {
        if self.history_detail_focus {
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    self.history_detail_scroll = self.history_detail_scroll.saturating_sub(1)
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.history_detail_scroll = self.history_detail_scroll.saturating_add(1)
                }
                KeyCode::PageUp => {
                    self.history_detail_scroll = self.history_detail_scroll.saturating_sub(10)
                }
                KeyCode::PageDown => {
                    self.history_detail_scroll = self.history_detail_scroll.saturating_add(10)
                }
                KeyCode::Home => self.history_detail_scroll = 0,
                KeyCode::End => self.history_detail_scroll = usize::MAX,
                KeyCode::Char('q') | KeyCode::Esc => self.quit(),
                _ => {}
            }
            return;
        }

        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.history_sel = self.history_sel.saturating_sub(1)
            }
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

    pub(in crate::tui::app) fn handle_run_key(&mut self, key: KeyEvent) {
        match self.run_focus {
            RunFocus::Field(field) => self.handle_field_key(field, key),
            RunFocus::Activity => self.handle_activity_key(key),
            RunFocus::Result => self.handle_result_key(key),
        }
    }

    pub(in crate::tui::app) fn handle_field_key(&mut self, field: FieldId, key: KeyEvent) {
        if self.file_picker.is_none()
            && self.run_options_open
            && field != FieldId::Prompt
            && key.code == KeyCode::Esc
        {
            self.clear_active_selection();
            self.toggle_run_options();
            return;
        }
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
                    if field == FieldId::Prompt {
                        self.sync_slash_menu();
                    }
                    return;
                }
            }
        }

        if field == FieldId::Prompt {
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            let shift = key.modifiers.contains(KeyModifiers::SHIFT);
            let alt = key.modifiers.contains(KeyModifiers::ALT);
            if let Some(menu) = self.slash_menu.as_mut() {
                match key.code {
                    KeyCode::Esc => {
                        self.slash_menu = None;
                        return;
                    }
                    KeyCode::Up => {
                        menu.selected = menu.selected.saturating_sub(1);
                        return;
                    }
                    KeyCode::Down => {
                        if !menu.matches.is_empty() {
                            menu.selected = (menu.selected + 1).min(menu.matches.len() - 1);
                        }
                        return;
                    }
                    KeyCode::Char('p' | 'P') if ctrl => {
                        menu.selected = menu.selected.saturating_sub(1);
                        return;
                    }
                    KeyCode::Char('n' | 'N') if ctrl => {
                        if !menu.matches.is_empty() {
                            menu.selected = (menu.selected + 1).min(menu.matches.len() - 1);
                        }
                        return;
                    }
                    KeyCode::Enter if !shift && !ctrl && !alt => {
                        self.accept_slash_menu_selection();
                        return;
                    }
                    _ => {}
                }
            }
            if key.code == KeyCode::Enter && !shift && !ctrl && !alt {
                if self.try_execute_prompt_slash_command() {
                    return;
                }
                self.start_run();
                return;
            }
            handle_textarea_key(&mut self.prompt, key);
            self.sync_file_picker();
            self.sync_slash_menu();
            return;
        }

        match key.code {
            KeyCode::Esc if self.run_options_open => {
                self.clear_active_selection();
                self.file_picker = None;
                self.toggle_run_options();
            }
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

    pub(in crate::tui::app) fn handle_activity_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.activity_back = self.activity_back.saturating_add(1)
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.activity_back = self.activity_back.saturating_sub(1)
            }
            KeyCode::PageUp => self.activity_back = self.activity_back.saturating_add(10),
            KeyCode::PageDown => self.activity_back = self.activity_back.saturating_sub(10),
            KeyCode::Home => self.activity_back = usize::MAX,
            KeyCode::End => self.activity_back = 0,
            KeyCode::Char('q') | KeyCode::Esc => self.quit(),
            _ => {}
        }
    }

    pub(in crate::tui::app) fn handle_result_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.result_scroll = self.result_scroll.saturating_sub(1)
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.result_scroll = self.result_scroll.saturating_add(1)
            }
            KeyCode::PageUp => self.result_scroll = self.result_scroll.saturating_sub(10),
            KeyCode::PageDown => self.result_scroll = self.result_scroll.saturating_add(10),
            KeyCode::Home => self.result_scroll = 0,
            KeyCode::End => self.result_scroll = usize::MAX,
            KeyCode::Char('q') | KeyCode::Esc => self.quit(),
            _ => {}
        }
    }

    pub(in crate::tui::app) fn find_selectable_pane(&self, col: u16, row: u16) -> Option<Rect> {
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
            if self.backend_picker.is_some() {
                if let Some(rect) = self.hits.backend_picker
                    && inside(Some(rect))
                {
                    let scroll = self.backend_picker.as_ref().map(|m| m.scroll).unwrap_or(0);
                    let row_line = scroll + (mouse.row - rect.y) as usize;
                    if let Some(&BackendPickerRow::Backend {
                        backend_idx,
                        item_idx,
                    }) = self.backend_picker_rows().get(row_line)
                    {
                        if let Some(modal) = self.backend_picker.as_mut() {
                            modal.selected = item_idx;
                        }
                        if let Some(backend) = self.backends.get(backend_idx).map(|b| b.backend) {
                            self.backend_picker = None;
                            self.switch_backend(backend);
                        }
                    }
                } else if !inside(self.hits.backend_picker_box) {
                    self.backend_picker = None;
                }
                self.selection = None;
                return;
            }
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
            } else if let Some(modal) = self.diff_modal.as_mut() {
                if let Some(rect) = self.hits.diff_list
                    && inside(Some(rect))
                {
                    self.selection = None;
                    if modal.busy.is_none() {
                        let first = modal.list_start(rect.height as usize);
                        modal.select(first + (mouse.row - rect.y) as usize);
                    }
                    return;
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
            } else if self.tab == Tab::Run && inside(self.hits.run_options_toggle) {
                self.selection = None;
                self.toggle_run_options();
                return;
            } else if let Some(rect) = self.hits.slash_menu
                && self.slash_menu.is_some()
                && inside(Some(rect))
            {
                self.selection = None;
                let row_offset = (mouse.row - rect.y) as usize;
                let clicked_valid = if let Some(menu) = self.slash_menu.as_mut()
                    && row_offset < menu.matches.len()
                {
                    menu.selected = row_offset;
                    true
                } else {
                    false
                };
                if clicked_valid {
                    self.accept_slash_menu_selection();
                }
                return;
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

        if self.backend_picker.is_some() {
            self.step_backend_picker(if up { -1 } else { 1 });
            return;
        }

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
            .and_then(DiffModal::current)
            .map(|diff| diff.worktree_path.clone())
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
}
