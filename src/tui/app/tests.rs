use super::*;

#[test]
fn quota_event_updates_backend_row() {
    let mut app = test_app();
    let status = crate::quota::QuotaStatus::unknown("local", None, None);
    app.handle_run_event(RunEvent::QuotaUpdated(BackendKind::Codex, status.clone()));
    let row = app
        .backends
        .iter()
        .find(|b| b.backend == BackendKind::Codex)
        .unwrap();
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
    assert_eq!(
        app.attached_summary(&ClaudeContext::default(), false, cwd),
        None
    );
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
    assert!(
        app.read_claude_context().is_empty(),
        "thread mode adds nothing"
    );
    app.memory_mode = MemoryMode::ThreadAndProject;
    assert_eq!(
        app.read_claude_context().claude_md.as_deref(),
        Some("rules")
    );
    pick(&mut app, BackendKind::Claude);
    assert!(app.read_claude_context().is_empty());
    app.cfg.defaults.fallback = vec![BackendKind::Opencode];
    assert!(
        app.read_claude_context().claude_md.is_some(),
        "fallback needs it"
    );
    app.cfg.defaults.fallback.clear();
    app.worktree_enabled = true;
    assert!(
        app.read_claude_context().claude_md.is_some(),
        "worktree needs it"
    );
    app.worktree_enabled = false;
    app.chain = TextInput::new("opencode,claude");
    assert!(
        app.read_claude_context().claude_md.is_some(),
        "a chain carries all"
    );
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
    let cfg: AppConfig =
        toml::from_str("[agents.reviewer]\nbackend = \"opencode\"\npermission = \"read-only\"\n")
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
    let tips = crate::tui::ui::TIPS.len();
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
    assert!(
        picker.preview_text.len() < 201_000,
        "{}",
        picker.preview_text.len()
    );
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
    for (mode, uncut) in [
        (ContextMode::FullHistory, true),
        (ContextMode::ChatOnly, false),
    ] {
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
    assert!(
        dir.path()
            .join("opencode/skills/freemux/SKILL.md")
            .is_file()
    );
    assert_eq!(
        app.skill_modal.as_ref().unwrap().targets[0].status,
        SkillInstallStatus::Installed
    );

    // 'a' installs only detected targets (skips undetected kilo)
    std::fs::remove_file(dir.path().join("opencode/skills/freemux/SKILL.md")).unwrap();
    app.handle_key(key(KeyCode::Char('a')));
    assert!(
        dir.path()
            .join("opencode/skills/freemux/SKILL.md")
            .is_file()
    );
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
    assert!(
        app.active.is_none(),
        "a pasted newline must not start a run"
    );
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

fn ask(labels: &[&[&str]]) -> (QuestionAsk, tokio::sync::oneshot::Receiver<QuestionReply>) {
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
    assert!(
        app.active.is_some(),
        "Esc on a question must not interrupt the run"
    );

    app.handle_key(key(KeyCode::Char('1')));
    assert_eq!(
        rx2.try_recv().unwrap(),
        QuestionReply::Answers(vec![vec!["b".into()]])
    );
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
    app.handle_run_event(RunEvent::Finished(Box::new(Err("boom".into()))));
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
        attempt_failures: Vec::new(),
        worktree: None,
    };
    app.handle_run_event(RunEvent::Finished(Box::new(Ok(result))));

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
        attempt_failures: Vec::new(),
        worktree: None,
    };
    app.handle_run_event(RunEvent::Finished(Box::new(Ok(result))));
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
    draft.backend_idx = 0;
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
    assert!(
        app.role_draft
            .as_ref()
            .unwrap()
            .system_prompt
            .text()
            .ends_with("Line three ")
    );

    // Ctrl+A selects all, Backspace wipes the whole system prompt instantly.
    app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
    assert!(
        app.role_draft
            .as_ref()
            .unwrap()
            .system_prompt
            .is_all_selected()
    );
    app.handle_key(key(KeyCode::Backspace));
    assert_eq!(app.role_draft.as_ref().unwrap().system_prompt.text(), "");

    // Paste again and clear in a single keystroke via Ctrl+D.
    app.handle_event(Event::Paste("another long prompt\nwith lines".to_string()));
    assert_eq!(
        app.role_draft.as_ref().unwrap().system_prompt.line_count(),
        2
    );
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
    assert_eq!(
        app.role_draft.as_ref().unwrap().focus,
        RoleField::Description
    );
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
    assert_eq!(
        parse_attached_files(&app.files.value()),
        vec!["My Screen Shot.png"]
    );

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
    assert!(
        picker.is_loading(),
        "picker must open instantly in loading state"
    );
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
    let aged = |id: &str, modified_unix: u64| IdeSession {
        modified_unix,
        ..fake_session(id)
    };
    let mut app = test_app();
    app.session_picker = Some(SessionPicker::loading(None, 7));

    app.handle_run_event(RunEvent::SessionsFound {
        load_id: 7,
        sessions: vec![aged("middle", 20), aged("oldest", 10)],
    });
    let picker = app.session_picker.as_ref().unwrap();
    assert!(picker.is_loading(), "other sources are still being read");
    assert_eq!(
        picker.selected_session().map(|s| s.id.as_str()),
        Some("middle")
    );

    // Nothing picked yet: the selection stays on the newest row.
    app.handle_run_event(RunEvent::SessionsFound {
        load_id: 7,
        sessions: vec![aged("newer", 30)],
    });
    let picker = app.session_picker.as_ref().unwrap();
    assert_eq!(picker.selected_session().unwrap().id, "newer");

    // A row the user moved to stays selected when newer sessions arrive above it.
    app.handle_key(key(KeyCode::Down));
    app.handle_run_event(RunEvent::SessionsFound {
        load_id: 7,
        sessions: vec![aged("newest", 40)],
    });
    let picker = app.session_picker.as_ref().unwrap();
    assert_eq!(picker.selected_session().unwrap().id, "middle");
    assert_eq!(picker.filtered.len(), 4);

    app.handle_run_event(RunEvent::SessionScanDone { load_id: 7 });
    assert!(!app.session_picker.as_ref().unwrap().is_loading());
}

fn project_session(id: &str, cwd: &str, modified_unix: u64) -> IdeSession {
    IdeSession {
        cwd: Some(cwd.into()),
        modified_unix,
        ..fake_session(id)
    }
}

fn listed_ids(picker: &SessionPicker) -> Vec<&str> {
    picker
        .filtered
        .iter()
        .map(|&i| picker.all_sessions[i].id.as_str())
        .collect()
}

fn heading(label: &str, count: usize) -> ListRow {
    ListRow::Project {
        label: label.into(),
        count,
    }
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
        vec![
            project_session("x", "E:/one/web", 2),
            project_session("y", "E:/two/web", 1),
        ],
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
    assert_eq!(
        picker.list_rows(),
        (0..4).map(ListRow::Session).collect::<Vec<_>>()
    );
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
        vec![
            session(IdeKind::Kilo),
            session(IdeKind::Claude),
            session(IdeKind::Kilo),
        ],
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

#[test]
fn default_backend_idx_prefers_first_available_backend() {
    let mut app = test_app();
    app.open_new_role();
    assert_eq!(app.role_draft.as_ref().unwrap().backend_idx, 0);

    let claude_idx = app
        .backends
        .iter()
        .position(|b| b.backend == BackendKind::Claude)
        .unwrap();
    app.backends[claude_idx].available = true;
    app.open_new_role();
    let draft = app.role_draft.as_ref().unwrap();
    assert_eq!(BackendKind::all()[draft.backend_idx], BackendKind::Claude);
}

#[test]
fn persist_config_excludes_untrusted_project_roles_and_pipelines() {
    use crate::config::PipelineConfig;

    let dir = tempfile::tempdir().unwrap();
    let save_path = dir.path().join("global.toml");
    let mut app = app_with_config_path(save_path.clone());
    app.cfg.agents.insert(
        "repo_role".to_string(),
        crate::config::AgentRoleConfig {
            description: None,
            backend: BackendKind::Opencode,
            model: None,
            cli_agent: None,
            variant: None,
            permission: Some(PermissionMode::ReadOnly),
            prompt_file: None,
            system_prompt: Some("untrusted".to_string()),
            timeout_sec: None,
            idle_timeout_sec: None,
            isolate_state: None,
            fallback: Vec::new(),
            source_dir: None,
            from_untrusted_project: true,
        },
    );
    app.cfg.pipelines.insert(
        "repo_pipe".to_string(),
        PipelineConfig {
            description: None,
            stop_on_error: true,
            share_worktree: true,
            steps: Vec::new(),
            from_untrusted_project: true,
        },
    );

    // Save a trusted role via template quick-add -> triggers persist_config().
    app.tab = Tab::Roles;
    app.handle_key(key(KeyCode::Char('t')));
    app.handle_key(key(KeyCode::Char('a')));

    let written = std::fs::read_to_string(&save_path).unwrap();
    assert!(written.contains("reviewer"));
    assert!(!written.contains("repo_role"));
    assert!(!written.contains("repo_pipe"));
}

#[test]
fn diff_modal_apply_and_discard_events_update_state_and_status() {
    let mut app = test_app();
    let wt_path = "/tmp/wt-test-1".to_string();
    let diff = WorktreeDiff {
        repo_root: "/tmp/repo".to_string(),
        worktree_path: wt_path.clone(),
        stat: " 1 file changed, 1 insertion(+)".to_string(),
        files_changed: 1,
        insertions: 1,
        deletions: 0,
        diff: "+hello\n".to_string(),
        truncated: false,
        includes_uncommitted: false,
        base_commit: "abc1234".to_string(),
        verify: None,
    };
    app.result = Some(RunResult {
        status: "success".to_string(),
        backend: BackendKind::Opencode,
        agent: None,
        model: None,
        result: "done".to_string(),
        session_id: None,
        exit_code: Some(0),
        execution_time_ms: 10,
        stderr_excerpt: None,
        fallback_from: None,
        attempted_backends: Vec::new(),
        attempt_failures: Vec::new(),
        worktree: Some(diff),
    });

    app.open_diff_modal();
    app.diff_modal.as_mut().unwrap().busy = Some("Applying patch…");

    // While busy, close/apply/discard keys must not dismiss or re-trigger the modal.
    app.handle_key(key(KeyCode::Esc));
    assert!(app.diff_modal.is_some());

    // Error keeps modal open, clears `busy`, keeps `result.worktree`, and reports error.
    app.handle_run_event(RunEvent::WorktreeApplied {
        worktree_path: wt_path.clone(),
        result: Err("conflict".to_string()),
    });
    let modal = app.diff_modal.as_ref().expect("modal stays open on error");
    assert!(modal.busy.is_none());
    assert!(app.result.as_ref().unwrap().worktree.is_some());
    assert!(
        app.status
            .as_ref()
            .unwrap()
            .text
            .contains("Apply failed: conflict")
    );

    // Success closes modal, clears `result.worktree`, and reports applied summary.
    app.diff_modal.as_mut().unwrap().busy = Some("Applying patch…");
    app.handle_run_event(RunEvent::WorktreeApplied {
        worktree_path: wt_path.clone(),
        result: Ok("Applied 1 file(s) (+1 -0).".to_string()),
    });
    assert!(app.diff_modal.is_none());
    assert!(app.result.as_ref().unwrap().worktree.is_none());
    assert_eq!(
        app.status.as_ref().unwrap().text,
        "Applied 1 file(s) (+1 -0)."
    );

    // Discard event updates status both cleanly and on cleanup warning.
    app.handle_run_event(RunEvent::WorktreeDiscarded {
        worktree_path: wt_path.clone(),
        error: None,
    });
    assert_eq!(
        app.status.as_ref().unwrap().text,
        "Discarded worktree changes."
    );

    app.handle_run_event(RunEvent::WorktreeDiscarded {
        worktree_path: wt_path,
        error: Some("permission denied".to_string()),
    });
    assert!(
        app.status
            .as_ref()
            .unwrap()
            .text
            .contains("Worktree cleanup warning")
    );
}

fn waiting_diff(path: &str) -> WorktreeDiff {
    WorktreeDiff {
        repo_root: "/tmp/repo".to_string(),
        worktree_path: path.to_string(),
        stat: String::new(),
        files_changed: 1,
        insertions: 1,
        deletions: 0,
        diff: "+hello\n".to_string(),
        truncated: false,
        includes_uncommitted: false,
        base_commit: String::new(),
        verify: None,
    }
}

fn run_result_with(worktree: Option<WorktreeDiff>) -> RunResult {
    RunResult {
        status: "success".to_string(),
        backend: BackendKind::Opencode,
        agent: None,
        model: None,
        result: "done".to_string(),
        session_id: None,
        exit_code: Some(0),
        execution_time_ms: 10,
        stderr_excerpt: None,
        fallback_from: None,
        attempted_backends: Vec::new(),
        attempt_failures: Vec::new(),
        worktree,
    }
}

fn open_worktree(app: &App) -> Option<&str> {
    app.diff_modal
        .as_ref()
        .and_then(DiffModal::current)
        .map(|diff| diff.worktree_path.as_str())
}

#[test]
fn diff_window_walks_through_waiting_worktrees_and_closes_after_the_last() {
    let mut app = test_app();
    app.result = Some(run_result_with(Some(waiting_diff("/wt/a"))));
    app.open_diff_modal();
    let scan_id = app.diff_modal.as_ref().unwrap().scan_id;
    let found = |app: &mut App, scan_id, path: &str| {
        app.handle_run_event(RunEvent::WorktreeFound {
            scan_id,
            worktree: Box::new(PendingWorktree {
                modified_unix: 1,
                diff: waiting_diff(path),
            }),
        });
    };
    found(&mut app, scan_id, "/wt/b");
    found(&mut app, scan_id, "/wt/c");
    found(&mut app, scan_id, "/wt/a"); // already open
    found(&mut app, scan_id + 1, "/wt/from-another-scan");
    app.handle_run_event(RunEvent::WorktreeScanDone {
        scan_id,
        result: Ok(2),
    });
    let modal = app.diff_modal.as_ref().unwrap();
    assert_eq!((modal.items.len(), modal.elsewhere), (3, 2));
    assert!(!modal.scanning);

    // The last run's own changes open first; Tab goes around in both directions.
    assert_eq!(open_worktree(&app), Some("/wt/a"));
    app.diff_modal.as_mut().unwrap().scroll = 7;
    app.handle_key(key(KeyCode::Tab));
    assert_eq!(open_worktree(&app), Some("/wt/b"));
    assert_eq!(app.diff_modal.as_ref().unwrap().scroll, 0);
    app.handle_key(key(KeyCode::Right));
    assert_eq!(open_worktree(&app), Some("/wt/c"));
    app.handle_key(key(KeyCode::Tab));
    assert_eq!(open_worktree(&app), Some("/wt/a"));
    app.handle_key(key(KeyCode::Left));
    assert_eq!(open_worktree(&app), Some("/wt/c"));

    // Applying one leaves the others open, and the last run's result alone.
    let applied = |app: &mut App, path: &str| {
        app.diff_modal.as_mut().unwrap().busy = Some("Applying patch…");
        app.handle_run_event(RunEvent::WorktreeApplied {
            worktree_path: path.to_string(),
            result: Ok("Applied 1 file(s) (+1 -0).".to_string()),
        });
    };
    applied(&mut app, "/wt/c");
    assert_eq!(open_worktree(&app), Some("/wt/b"));
    assert!(app.diff_modal.as_ref().unwrap().busy.is_none());
    assert!(app.result.as_ref().unwrap().worktree.is_some());
    applied(&mut app, "/wt/b");
    applied(&mut app, "/wt/a");
    assert!(app.diff_modal.is_none());
    assert!(app.result.as_ref().unwrap().worktree.is_none());
}

#[test]
fn diff_window_closes_with_a_reason_when_nothing_waits() {
    for (result, expected) in [
        (Ok(0), "No worktree changes waiting"),
        (Ok(3), "3 in other projects"),
        (Err("not a git repo: /x".to_string()), "not a git repo: /x"),
    ] {
        let mut app = test_app();
        app.open_diff_modal();
        let modal = app.diff_modal.as_ref().expect("window opens for the scan");
        let scan_id = modal.scan_id;
        for code in [KeyCode::Tab, KeyCode::Char('a'), KeyCode::Char('x')] {
            app.handle_key(key(code));
        }
        app.handle_run_event(RunEvent::WorktreeScanDone { scan_id, result });
        assert!(app.diff_modal.is_none());
        let status = &app.status.as_ref().unwrap().text;
        assert!(status.contains(expected), "{status}");
    }
}

#[tokio::test]
async fn f6_finds_applies_and_discards_worktrees_of_earlier_runs() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@freemux.dev"])
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    git(&["init"]);
    std::fs::write(repo.join("hello.txt"), "line1\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "init"]);
    let leave_behind = |file: &'static str| async move {
        let handle = worktree::create_worktree(repo).await.unwrap();
        std::fs::write(handle.worktree_dir.join(file), "from a worker\n").unwrap();
        handle.worktree_dir.clone()
    };
    let kept = leave_behind("kept.txt").await;
    let dropped = leave_behind("dropped.txt").await;

    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut app = App::new(AppConfig::default(), tx);
    app.cwd = TextInput::new(&repo.to_string_lossy());
    async fn pump(
        app: &mut App,
        rx: &mut mpsc::UnboundedReceiver<RunEvent>,
        until: impl Fn(&RunEvent) -> bool,
    ) {
        loop {
            let event = tokio::time::timeout(std::time::Duration::from_secs(30), rx.recv())
                .await
                .expect("event arrives")
                .unwrap();
            let last = until(&event);
            app.handle_run_event(event);
            if last {
                return;
            }
        }
    }
    let scan_done = |e: &RunEvent| matches!(e, RunEvent::WorktreeScanDone { .. });
    let select = |app: &mut App, path: &Path| {
        let modal = app.diff_modal.as_mut().unwrap();
        modal.selected = modal
            .items
            .iter()
            .position(|item| Path::new(&item.diff.worktree_path) == path)
            .expect("worktree is listed");
    };

    app.handle_key(key(KeyCode::F(6)));
    pump(&mut app, &mut rx, scan_done).await;
    assert_eq!(app.diff_modal.as_ref().unwrap().items.len(), 2);

    select(&mut app, &dropped);
    app.handle_key(key(KeyCode::Char('x')));
    assert_eq!(open_worktree(&app).map(Path::new), Some(kept.as_path()));
    // Reopened while the removal is still going on: it must not come back.
    app.handle_key(key(KeyCode::Esc));
    app.handle_key(key(KeyCode::F(6)));
    pump(&mut app, &mut rx, scan_done).await;
    assert_eq!(app.diff_modal.as_ref().unwrap().items.len(), 1);

    app.handle_key(key(KeyCode::Char('a')));
    pump(&mut app, &mut rx, |e| {
        matches!(e, RunEvent::WorktreeApplied { .. })
    })
    .await;
    assert!(app.diff_modal.is_none(), "{:?}", app.status);
    assert!(repo.join("kept.txt").is_file());
    assert!(!repo.join("dropped.txt").exists());
    assert!(!kept.exists());
    for _ in 0..100 {
        if !dropped.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(!dropped.exists());
}

#[test]
fn wallpaper_modal_edits_previews_reverts_and_commits() {
    let mut app = test_app();
    assert!(!app.wallpaper.is_active());

    // F12 opens wallpaper modal; Esc reverts preview changes.
    app.handle_key(key(KeyCode::F(12)));
    assert!(app.wallpaper_modal.is_some());

    app.handle_paste("desktop");
    assert_eq!(app.wallpaper.path.as_deref(), Some("desktopWallpaper"));

    app.handle_key(key(KeyCode::Tab)); // Opacity
    app.handle_key(key(KeyCode::Right));
    assert_eq!(app.wallpaper.opacity, 30);

    app.handle_key(key(KeyCode::Tab)); // Stretch
    app.handle_key(key(KeyCode::Right));
    assert_eq!(app.wallpaper.stretch, StretchMode::Uniform);

    app.handle_key(key(KeyCode::Esc));
    assert!(app.wallpaper_modal.is_none());
    assert!(!app.wallpaper.is_active());
    assert_eq!(app.wallpaper.opacity, 25);

    // Ctrl+B opens wallpaper modal; Enter commits valid path/desktopWallpaper.
    app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
    assert!(app.wallpaper_modal.is_some());
    app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    app.handle_key(key(KeyCode::Tab)); // Opacity
    app.handle_key(key(KeyCode::Right));
    app.handle_key(key(KeyCode::Enter));

    assert!(app.wallpaper_modal.is_none());
    assert_eq!(app.wallpaper.path.as_deref(), Some("desktopWallpaper"));
    assert_eq!(app.wallpaper.opacity, 30);
}

#[test]
fn f5_ctrl_p_and_mouse_click_toggle_run_options_and_tab_focus() {
    let mut app = test_app();
    assert_eq!(app.tab, Tab::Run);
    assert!(!app.run_options_open);
    assert_eq!(app.run_focus, RunFocus::Field(FieldId::Prompt));

    // In focused Chat mode, Tab only cycles visible panes (Prompt <-> Chat).
    app.handle_key(key(KeyCode::Tab));
    assert_eq!(app.run_focus, RunFocus::Result);
    app.handle_key(key(KeyCode::Tab));
    assert_eq!(app.run_focus, RunFocus::Field(FieldId::Prompt));

    // F5 opens Run Options and moves focus from Prompt into the options drawer.
    app.handle_key(key(KeyCode::F(5)));
    assert!(app.run_options_open);
    assert_eq!(app.run_focus, RunFocus::Field(FieldId::Backend));

    // Esc inside an option field closes the drawer back to Prompt.
    app.handle_key(key(KeyCode::Esc));
    assert!(!app.run_options_open);
    assert_eq!(app.run_focus, RunFocus::Field(FieldId::Prompt));

    // Ctrl+P toggles Run Options on and off.
    app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    assert!(app.run_options_open);
    app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    assert!(!app.run_options_open);

    // Clicking hit rect toggles Run Options.
    app.hits.run_options_toggle = Some(Rect::new(100, 32, 14, 1));
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 102,
        row: 32,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.run_options_open);
}

#[test]
fn slash_backend_opens_picker_filters_and_switches_backend() {
    let mut app = test_app();
    assert_eq!(app.tab, Tab::Run);
    assert_eq!(app.run_focus, RunFocus::Field(FieldId::Prompt));

    app.handle_key(key(KeyCode::Char('/')));
    app.handle_key(key(KeyCode::Char('b')));
    let menu = app
        .slash_menu
        .as_ref()
        .expect("slash menu should open on /b");
    assert_eq!(menu.matches.first().copied(), Some(SlashCommand::Backend));

    // Ctrl+P / Ctrl+N inside slash_menu must NOT toggle Run Options or start new thread.
    app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    assert!(!app.run_options_open);

    app.handle_key(key(KeyCode::Enter));
    assert!(app.prompt.is_empty());
    assert!(app.slash_menu.is_none());
    assert!(app.backend_picker.is_some());

    for c in ['d', 'e', 'e', 'p'] {
        app.handle_key(key(KeyCode::Char(c)));
    }
    let rows = app.backend_picker_rows();
    assert!(rows.iter().any(|r| matches!(
        r,
        BackendPickerRow::Backend { backend_idx, .. }
            if app.backends[*backend_idx].backend == BackendKind::Deepseek
    )));

    app.handle_key(key(KeyCode::Enter));
    assert!(app.backend_picker.is_none());
    assert_eq!(app.effective_backend(), Some(BackendKind::Deepseek));
}

#[test]
fn slash_backend_direct_arg_switches_without_running() {
    let mut app = test_app();
    for c in "/backend claude".chars() {
        app.handle_key(key(KeyCode::Char(c)));
    }
    assert!(app.slash_menu.is_none());
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.effective_backend(), Some(BackendKind::Claude));
    assert!(app.prompt.is_empty());
    assert!(app.active.is_none());
}

#[test]
fn slash_unknown_path_does_not_open_menu_and_esc_closes_picker() {
    let mut app = test_app();
    for c in "/etc/hosts".chars() {
        app.handle_key(key(KeyCode::Char(c)));
    }
    assert!(app.slash_menu.is_none());

    app.open_backend_picker();
    assert!(app.backend_picker.is_some());
    assert!(app.has_local_esc_target());
    app.handle_key(key(KeyCode::Esc));
    assert!(app.backend_picker.is_none());
}

#[test]
fn wallpaper_modal_toggles_keep_terminal_on_exit_and_reverts_on_esc() {
    let mut app = test_app();
    assert!(!app.keep_terminal_on_exit);

    // Ctrl+K inside F12 toggles draft, Esc reverts it.
    app.handle_key(key(KeyCode::F(12)));
    app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert!(app.wallpaper_modal.as_ref().unwrap().draft_keep_on_exit);
    app.handle_key(key(KeyCode::Esc));
    assert!(!app.keep_terminal_on_exit);

    // Tab 3x reaches KeepOnExit; Right toggles it and Enter saves.
    app.handle_key(key(KeyCode::F(12)));
    app.handle_key(key(KeyCode::Tab)); // Opacity
    app.handle_key(key(KeyCode::Tab)); // Stretch
    app.handle_key(key(KeyCode::Tab)); // KeepOnExit
    assert_eq!(
        app.wallpaper_modal.as_ref().unwrap().focus,
        WallpaperFocus::KeepOnExit
    );
    app.handle_key(key(KeyCode::Right));
    app.handle_key(key(KeyCode::Enter));
    assert!(app.wallpaper_modal.is_none());
    assert!(app.keep_terminal_on_exit);
}

#[test]
fn result_scroll_keys_saturate_instead_of_overflowing() {
    let mut app = test_app();
    app.tab = Tab::Run;
    app.run_focus = RunFocus::Result;

    app.handle_key(key(KeyCode::End));
    assert_eq!(app.result_scroll, usize::MAX);

    app.handle_key(key(KeyCode::Down));
    app.handle_key(key(KeyCode::PageDown));
    assert_eq!(app.result_scroll, usize::MAX);

    app.handle_key(key(KeyCode::Up));
    assert_eq!(app.result_scroll, usize::MAX - 1);

    app.handle_key(key(KeyCode::Home));
    assert_eq!(app.result_scroll, 0);
}
