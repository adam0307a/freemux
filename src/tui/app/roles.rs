use super::*;

impl App {
    // ----- role editor, templates & markdown import -------------------------

    pub(in crate::tui::app) fn default_backend_idx(&self) -> usize {
        self.backends
            .iter()
            .find(|b| b.available)
            .and_then(|info| BackendKind::all().iter().position(|b| *b == info.backend))
            .unwrap_or(0)
    }

    pub(in crate::tui::app) fn open_draft_from_role(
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
                    self.set_status(
                        "No scanned role selected — scan a path first.",
                        MsgKind::Warn,
                    );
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
                self.set_status(
                    "No scanned roles to import — scan a path first.",
                    MsgKind::Warn,
                );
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
            self.set_status(
                "No scanned role selected — scan a path first.",
                MsgKind::Warn,
            );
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

    pub(in crate::tui::app) fn build_role(
        &self,
        draft: &RoleDraft,
    ) -> Result<(String, AgentRoleConfig), String> {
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
            idle_timeout_sec: draft
                .original
                .as_deref()
                .and_then(|orig| self.cfg.agents.get(orig))
                .and_then(|existing| existing.idle_timeout_sec),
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
            source_dir: draft
                .original
                .as_deref()
                .and_then(|orig| self.cfg.agents.get(orig))
                .and_then(|existing| existing.source_dir.clone()),
            from_untrusted_project: false,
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

    pub(in crate::tui::app) fn prompt_file_warning(&self, name: &str) -> Option<String> {
        let role = self.cfg.agents.get(name)?;
        self.cfg
            .resolve_role_prompt(role)
            .err()
            .map(|e| format!("prompt file problem: {e}"))
    }

    pub(in crate::tui::app) fn config_save_path(&self) -> PathBuf {
        if let Some(path) = &self.cfg.loaded_from {
            return path.clone();
        }
        if let Ok(env) = std::env::var("FREEMUX_CONFIG") {
            let trimmed = env.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
        if let Some(global) = crate::config::default_global_config_path() {
            return global;
        }
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("freemux.toml")
    }

    /// Write the configuration atomically to disk (excluding untrusted project-local roles and
    /// pipelines) and reload it so the in-memory config path and prompt base directory match.
    pub(in crate::tui::app) fn persist_config(&mut self) -> Result<PathBuf, String> {
        let path = self.config_save_path();
        let mut to_save = self.cfg.clone();
        to_save
            .agents
            .retain(|_, role| !role.from_untrusted_project);
        to_save
            .pipelines
            .retain(|_, pipe| !pipe.from_untrusted_project);
        let text = toml::to_string_pretty(&to_save).map_err(|e| e.to_string())?;
        crate::config::write_file_atomic(&path, text.as_bytes(), false)
            .map_err(|e| e.to_string())?;
        if let Ok(reloaded) = AppConfig::load(Some(&path)) {
            self.cfg = reloaded;
            self.rebuild_roles();
        }
        Ok(path)
    }

    pub(in crate::tui::app) fn rebuild_roles(&mut self) {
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

    pub(in crate::tui::app) fn select_role(&mut self, name: &str) {
        if let Some(idx) = self.roles.iter().position(|(n, _)| n == name) {
            self.role_sel = idx;
            self.roles_detail_scroll = 0;
        }
    }

    pub(in crate::tui::app) fn continue_selected_session(&mut self) {
        let selected = self
            .history
            .get(self.history_sel)
            .map(|entry| (entry.label.clone(), entry.backend, entry.session_id.clone()));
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

    pub(in crate::tui::app) fn write_selected_result(&mut self) {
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
}
