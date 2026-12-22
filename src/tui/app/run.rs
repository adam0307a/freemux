use super::*;

impl App {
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
                share_worktree: pipe_cfg.share_worktree,
                default_verify: None,
                events: Some(event_tx),
                cancel: Some(cancel_rx),
                questions: Some(self.question_sink()),
            };
            let done_tx = self.run_tx.clone();
            tokio::spawn(async move {
                let result = crate::pipeline::execute_pipeline(&cfg_clone, req)
                    .await
                    .map(|p| p.to_run_result())
                    .map_err(|e| format!("{e:#}"));
                let _ = done_tx.send(RunEvent::Finished(Box::new(result)));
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
            idle_timeout_sec: None,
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
            let _ = done_tx.send(RunEvent::Finished(Box::new(result)));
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

    pub(in crate::tui::app) fn begin_active_run(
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
        let tips = crate::tui::ui::TIPS.len();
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
        self.result_scroll = usize::MAX;
        self.invalidate_result_cache();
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
            RunEvent::Finished(result) => self.finish_run(*result),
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
            RunEvent::WorktreeFound { scan_id, worktree } => {
                self.add_found_worktree(scan_id, *worktree);
            }
            RunEvent::WorktreeScanDone { scan_id, result } => {
                self.finish_worktree_scan(scan_id, result);
            }
            RunEvent::WorktreeApplied {
                worktree_path,
                result,
            } => match result {
                Ok(msg) => {
                    self.forget_worktree(&worktree_path);
                    self.set_status(msg, MsgKind::Ok);
                }
                Err(err) => {
                    self.finished_worktrees.retain(|p| p != &worktree_path);
                    if let Some(modal) = self.diff_modal.as_mut() {
                        modal.busy = None;
                    }
                    self.set_status(format!("Apply failed: {err}"), MsgKind::Error);
                }
            },
            RunEvent::WorktreeDiscarded {
                worktree_path,
                error,
            } => match error {
                None => self.set_status("Discarded worktree changes.", MsgKind::Warn),
                Some(err) => {
                    // Whatever is left of it shows up again the next time the window opens.
                    self.finished_worktrees.retain(|p| p != &worktree_path);
                    self.set_status(format!("Worktree cleanup warning: {err}"), MsgKind::Warn)
                }
            },
        }
    }

    pub(in crate::tui::app) fn ingest_stdout(&mut self, chunk: &str) {
        self.partial_out.push_str(chunk);
        while let Some(idx) = self.partial_out.find('\n') {
            let line: String = self.partial_out.drain(..=idx).collect();
            if let Some(rest) = line.trim().strip_prefix("[worktree] isolated at ") {
                let p = rest.split(" (").next().unwrap_or(rest).trim();
                if !p.is_empty() {
                    self.last_worktree_path = Some(p.to_string());
                    self.invalidate_result_cache();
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
    pub(in crate::tui::app) fn push_summarized(&mut self, kind: ActivityKind, text: String) {
        if kind != ActivityKind::Thinking {
            self.push_activity(kind, text);
            return;
        }
        for line in wrap_thinking(&text, 96, 12) {
            self.push_activity(ActivityKind::Thinking, line);
        }
    }

    pub(in crate::tui::app) fn ingest_stderr(&mut self, chunk: &str) {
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

    pub(in crate::tui::app) fn flush_partials(&mut self) {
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
    pub(in crate::tui::app) fn question_sink(&self) -> QuestionSink {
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

    pub(in crate::tui::app) fn enqueue_question(&mut self, ask: QuestionAsk) {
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
            self.push_activity(
                ActivityKind::Warn,
                format!("? {} asks: {}", ask.backend, q.question),
            );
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

    pub(in crate::tui::app) fn handle_question_key(&mut self, key: KeyEvent) {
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
                        let label = if q.header.is_empty() {
                            &q.question
                        } else {
                            &q.header
                        };
                        let picked = if a.is_empty() {
                            "(unanswered)".to_string()
                        } else {
                            a.join(", ")
                        };
                        format!("{label}: {picked}")
                    })
                    .collect();
                panel.send(QuestionReply::Answers(answers));
                self.push_activity(
                    ActivityKind::Info,
                    format!("answered: {}", summary.join(" · ")),
                );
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

    pub(in crate::tui::app) fn finish_run(&mut self, result: Result<RunResult, String>) {
        // Dropping the reply senders dismisses anything still unanswered.
        self.question = None;
        self.question_queue.clear();
        let active = self.active.take();
        let cancelled = active.as_ref().map(|a| a.cancel_requested).unwrap_or(false);
        let prompt = active
            .as_ref()
            .map(|a| a.prompt.clone())
            .unwrap_or_default();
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
            attempt_failures,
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
                    res.attempt_failures.clone(),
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

        let wt_summary = worktree_diff.as_ref().map(|wt| {
            format!(
                "{} file(s) (+{} -{}) · F6 review & Apply",
                wt.files_changed, wt.insertions, wt.deletions
            )
        });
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
            attempt_failures: attempt_failures.clone(),
            worktree: worktree_diff,
        });
        self.result_prompt = prompt.clone();
        self.chat_turns.push(ChatTurn {
            prompt: prompt.clone(),
            backend: backend.to_string(),
            model: model.clone(),
            status: status.clone(),
            elapsed_ms: Some(elapsed_ms),
            session_id: session_id.clone(),
            fallback_from,
            attempt_failures,
            worktree_summary: wt_summary,
            result: text.clone(),
        });
        self.result_scroll = usize::MAX;
        self.invalidate_result_cache();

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
