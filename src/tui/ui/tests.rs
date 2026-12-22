use super::backends::*;
use super::run::*;
use super::widgets::*;
use super::*;

#[test]
fn long_activity_entry_wraps_to_at_most_three_rows() {
    assert_eq!(activity_rows("kısa  satır", 20), vec!["kısa  satır"]);
    assert_eq!(
        activity_rows("aaaa bbbb cccc", 10),
        vec!["aaaa", "  bbbb", "  cccc"]
    );
    let rows = activity_rows(&"uzun ".repeat(40), 12);
    assert_eq!(rows.len(), ACTIVITY_MAX_ROWS);
    assert!(rows[2].ends_with('…'), "{rows:?}");
    assert!(rows.iter().all(|r| r.chars().count() <= 12), "{rows:?}");
}

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tokio::sync::mpsc;

use crate::backends::{AttemptFailure, BackendKind, RunResult};
use crate::config::AppConfig;
use crate::tui::app::{DiffItem, DiffModal, RunEvent};

fn test_app() -> App {
    let (tx, _rx) = mpsc::unbounded_channel();
    App::new(AppConfig::default(), tx)
}

fn render(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| draw(frame, app)).unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

#[test]
fn run_form_widens_on_a_wide_terminal() {
    let mut app = test_app();
    app.tab = Tab::Run;
    app.run_options_open = true;
    let value = "E:/a/folder/whose/name/is/long/enough/END";
    app.cwd = TextInput::new(value);
    assert!(render(&mut app, 160, 45).contains(value));
    assert!(
        !render(&mut app, 80, 45).contains(value),
        "narrow stays narrow"
    );
}

#[test]
fn both_memory_modes_read_the_same_and_project_only_adds_sources() {
    let base = Some("+Chat only".to_string());
    assert_eq!(
        memory_label("thread", Vec::new(), base.clone(), 0, 37_478),
        "thread +Chat only · 36.6 KB"
    );
    assert_eq!(
        memory_label("proj", vec!["+Claude memory".to_string()], base, 0, 38_298),
        "proj +Claude memory · +Chat only · 37.4 KB"
    );
    assert_eq!(
        memory_label("thread", Vec::new(), None, 0, 0),
        "thread new · cross-CLI"
    );
}

fn question_app() -> App {
    use crate::question::{QuestionAsk, QuestionOption, QuestionPrompt};
    let mut app = test_app();
    let opt = |l: &str, d: &str| QuestionOption {
        label: l.into(),
        description: d.into(),
    };
    let (tx, _rx) = tokio::sync::oneshot::channel();
    app.question = Some(crate::tui::question::QuestionPanel::new(QuestionAsk {
        backend: BackendKind::Opencode,
        questions: vec![
            QuestionPrompt {
                question: "En sevdiğin programlama dili hangisi?".into(),
                header: "Programlama Dili".into(),
                options: vec![
                    opt("Python", "Veri bilimi, otomasyon"),
                    opt("Rust", "Performans ve bellek güvenliği"),
                ],
                multiple: false,
                custom: true,
            },
            QuestionPrompt {
                question: "Görev?".into(),
                header: "Görev".into(),
                options: vec![opt("Test", "")],
                multiple: false,
                custom: true,
            },
        ],
        reply: tx,
    }));
    app
}

fn rows(text: &str, width: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    chars
        .chunks(width)
        .map(|c| c.iter().collect::<String>().trim_end().to_string())
        .collect()
}

#[test]
fn question_panel_shows_tabs_options_and_hints() {
    let mut app = question_app();
    let text = render(&mut app, 100, 30);
    let screen = rows(&text, 100).join(
        "
",
    );
    println!("{screen}");
    assert!(screen.contains("Programlama Dili"));
    assert!(screen.contains("Confirm"));
    assert!(screen.contains("En sevdiğin programlama dili hangisi?"));
    assert!(screen.contains("1. Python"));
    assert!(screen.contains("Performans ve bellek güvenliği"));
    assert!(screen.contains("3. Type your own answer"));
    assert!(screen.contains("enter confirm"));
    assert!(screen.contains("esc dismiss"));
}

#[test]
fn run_form_explains_the_selected_permission() {
    let mut app = test_app();
    app.tab = Tab::Run;
    app.run_options_open = true;
    app.backend_idx = 1; // opencode
    let screen = rows(&render(&mut app, 120, 36), 120).join("\n");
    assert!(screen.contains("reads only"), "{screen}");

    app.perm_idx = 2; // safe-edit
    let screen = rows(&render(&mut app, 120, 36), 120).join("\n");
    assert!(screen.contains("edits + commands"), "{screen}");
}

fn running_app(tip_idx: usize) -> App {
    let mut app = test_app();
    app.tab = Tab::Run;
    app.tip_idx = tip_idx;
    app.active = Some(crate::tui::app::ActiveRun {
        label: "opencode".to_string(),
        backend: BackendKind::Opencode,
        prompt: "do it".to_string(),
        started: std::time::Instant::now(),
        cancel_requested: false,
    });
    app
}

#[test]
fn activity_shows_the_picked_tip() {
    for i in [0, 1, TIPS.len() - 1] {
        let screen = render(&mut running_app(i), 120, 36);
        assert!(screen.contains(&format!("Tip: {}", TIPS[i])));
    }
}

#[test]
fn tips_stay_readable_on_a_narrow_terminal() {
    for (i, tip) in TIPS.iter().enumerate() {
        let screen = render(&mut running_app(i), 80, 24);
        let last_word = tip.split_whitespace().last().unwrap();
        assert!(screen.contains("Tip: "), "{tip}");
        assert!(screen.contains(last_word), "cut off: {tip}");
    }
}

#[test]
fn no_tip_when_idle_or_when_the_panel_is_too_short() {
    let mut idle = test_app();
    idle.tab = Tab::Run;
    assert!(!render(&mut idle, 120, 36).contains("Tip: "));
    assert!(!render(&mut running_app(1), 80, 12).contains("Tip: "));
}

#[test]
fn welcome_screen_states_the_real_cli_count() {
    let mut app = test_app();
    app.tab = Tab::Run;
    let screen = render(&mut app, 140, 40);
    let expected = format!("on {} CLIs", BackendKind::all().len());
    assert!(screen.contains(&expected), "{screen}");
}

#[test]
fn question_panel_survives_tiny_terminals() {
    for (w, h) in [(20, 5), (30, 8), (40, 10), (24, 7)] {
        let mut app = question_app();
        let _ = render(&mut app, w, h);
    }
}

#[test]
fn backends_tab_shows_quota_column_and_detail() {
    let mut app = test_app();
    app.tab = Tab::Backends;
    let idx = app
        .backends
        .iter()
        .position(|b| b.backend == BackendKind::Claude)
        .unwrap();
    app.backend_sel = idx;
    app.backends[idx].available = true;
    let mut status =
        crate::quota::QuotaStatus::unknown("oauth/usage", None, Some(crate::quota::now_unix()));
    status.level = crate::quota::QuotaLevel::Ok;
    status.windows.push(crate::quota::QuotaWindow {
        label: "5h".into(),
        used_percent: Some(62.0),
        resets_at_unix: None,
    });
    app.apply_quota(BackendKind::Claude, status);
    let text = render(&mut app, 140, 40);
    assert!(text.contains("QUOTA"));
    assert!(text.contains("62%"));

    let detail: String = backend_detail_lines(&app)
        .iter()
        .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
        .collect();
    assert!(detail.contains("62% used"));
    assert!(detail.contains("oauth/usage"));
    assert!(detail.contains("capabilities"));
    assert!(detail.contains("raw-attach"));

    let codex_idx = app
        .backends
        .iter()
        .position(|b| b.backend == BackendKind::Codex)
        .unwrap();
    app.backend_sel = codex_idx;
    let codex_detail: String = backend_detail_lines(&app)
        .iter()
        .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
        .collect();
    assert!(codex_detail.contains("images(-i)"));
}

#[test]
fn backends_list_scrolls_to_selection_and_marks_hidden_rows() {
    let mut app = test_app();
    app.tab = Tab::Backends;
    let last = app.backends.len() - 1;
    let last_name = app.backends[last].backend.as_str().to_string();

    app.backend_sel = 0;
    let top = render(&mut app, 120, 26);
    assert!(
        top.contains("more"),
        "short terminal must flag hidden rows:
{top}"
    );
    assert!(top.contains('↓'));

    app.backend_sel = last;
    let bottom = render(&mut app, 120, 26);
    assert!(
        bottom.contains(&format!("● {last_name}")) || bottom.contains(&format!("○ {last_name}")),
        "selected last row must be scrolled into view:
{bottom}"
    );
    assert!(bottom.contains('↑'));

    let tall = render(&mut app, 120, 60);
    assert!(
        !tall.contains(" more "),
        "no indicator when every row fits:
{tall}"
    );
}

#[test]
fn renders_every_tab() {
    let mut app = test_app();
    for tab in Tab::all() {
        app.tab = *tab;
        let text = render(&mut app, 120, 40);
        assert!(text.contains(tab.title()), "missing title for {tab:?}");
    }
}

#[test]
fn run_tab_shows_form_and_panes() {
    let mut app = test_app();
    app.tab = Tab::Run;
    app.run_options_open = true;
    let text = render(&mut app, 120, 40);
    for needle in [
        "Role",
        "Backend",
        "Model",
        "Permission",
        "Cwd",
        "Files",
        "Session",
        "Prompt",
        "Activity",
        "Chat",
    ] {
        assert!(text.contains(needle), "missing {needle}");
    }
}

#[test]
fn focused_chat_is_default_shows_options_badge_and_renders_multiple_turns() {
    let mut app = test_app();
    assert_eq!(app.tab, Tab::Run);
    assert!(!app.run_options_open);

    let welcome = render(&mut app, 120, 36);
    assert!(welcome.contains("F5 Options"), "{welcome}");
    assert!(welcome.contains("Run Options"), "{welcome}");
    assert!(!welcome.contains("Worktree        off"));

    for (prompt, answer, backend, sid) in [
        (
            "first question",
            "first answer",
            BackendKind::Opencode,
            "s1",
        ),
        (
            "second question",
            "second answer",
            BackendKind::Deepseek,
            "s2",
        ),
    ] {
        app.active = Some(crate::tui::app::ActiveRun {
            label: backend.to_string(),
            backend,
            prompt: prompt.to_string(),
            started: std::time::Instant::now(),
            cancel_requested: false,
        });
        app.handle_run_event(RunEvent::Finished(Box::new(Ok(RunResult {
            status: "success".to_string(),
            backend,
            agent: None,
            model: None,
            result: answer.to_string(),
            session_id: Some(sid.to_string()),
            exit_code: Some(0),
            execution_time_ms: 900,
            stderr_excerpt: None,
            fallback_from: None,
            attempted_backends: Vec::new(),
            attempt_failures: Vec::new(),
            worktree: None,
        }))));
    }

    let chat = render(&mut app, 120, 36);
    for needle in [
        "Chat · 2 turns",
        "first question",
        "first answer",
        "second question",
        "second answer",
    ] {
        assert!(chat.contains(needle), "missing {needle} in:\n{chat}");
    }
}

#[test]
fn mascot_stays_visible_after_run_and_resizes_with_f9() {
    use crossterm::event::KeyCode;

    let mut app = test_app();
    // Test on a standard 120x25 terminal height where the old clamp broke F9 Large.
    let s_normal = render(&mut app, 120, 25);
    assert!(s_normal.contains("F9 mascot"), "{s_normal}");
    assert!(s_normal.contains("/ cmd"), "{s_normal}");
    assert!(app.mascot.size_fits(), "Normal mascot should fit at 120x25");

    app.handle_key(crossterm::event::KeyEvent::from(KeyCode::F(9))); // Normal -> Large
    let s_large = render(&mut app, 120, 25);
    assert!(app.mascot.size_fits(), "Large mascot should fit on Welcome");
    assert_ne!(s_normal, s_large, "F9 should visibly resize the mascot");

    app.handle_key(crossterm::event::KeyEvent::from(KeyCode::F(9))); // Large -> Small
    let s_small = render(&mut app, 120, 25);
    assert!(app.mascot.size_fits(), "Small mascot should fit on Welcome");
    assert_ne!(s_large, s_small);

    // After an AI turn finishes, the mascot remains placed in the Chat panel and still resizes.
    app.handle_key(crossterm::event::KeyEvent::from(KeyCode::F(9))); // Small -> Normal
    app.active = Some(crate::tui::app::ActiveRun {
        label: "opencode".to_string(),
        backend: BackendKind::Opencode,
        prompt: "hi".to_string(),
        started: std::time::Instant::now(),
        cancel_requested: false,
    });
    app.handle_run_event(RunEvent::Finished(Box::new(Ok(RunResult {
        status: "success".to_string(),
        backend: BackendKind::Opencode,
        agent: None,
        model: None,
        result: "hello!".to_string(),
        session_id: None,
        exit_code: Some(0),
        execution_time_ms: 250,
        stderr_excerpt: None,
        fallback_from: None,
        attempted_backends: Vec::new(),
        attempt_failures: Vec::new(),
        worktree: None,
    }))));

    let after_normal = render(&mut app, 120, 25);
    assert!(after_normal.contains("hello!"));
    assert!(
        app.mascot.size_fits(),
        "Mascot should remain placed after run finishes"
    );

    app.handle_key(crossterm::event::KeyEvent::from(KeyCode::F(9))); // Normal -> Large
    let after_large = render(&mut app, 120, 25);
    assert!(app.mascot.size_fits());
    assert_ne!(after_normal, after_large);
}

#[test]
fn finished_run_renders_result_and_history() {
    let mut app = test_app();
    let result = RunResult {
        status: "success".to_string(),
        backend: BackendKind::Opencode,
        agent: None,
        model: Some("opencode/big-pickle".to_string()),
        result: "all good".to_string(),
        session_id: Some("ses_1".to_string()),
        exit_code: Some(0),
        execution_time_ms: 1500,
        stderr_excerpt: None,
        fallback_from: None,
        attempted_backends: Vec::new(),
        attempt_failures: Vec::new(),
        worktree: None,
    };
    app.handle_run_event(RunEvent::Finished(Box::new(Ok(result))));

    app.tab = Tab::Run;
    let text = render(&mut app, 120, 40);
    assert!(text.contains("all good"));
    assert!(text.contains("ses_1"));

    app.tab = Tab::History;
    let text = render(&mut app, 120, 40);
    assert!(text.contains("all good"));
    assert!(text.contains("success"));
}

#[test]
fn chat_says_why_a_backend_was_given_up() {
    let failure = |backend, status: &str, reason: &str, elapsed_ms| AttemptFailure {
        backend,
        status: status.to_string(),
        reason: reason.to_string(),
        elapsed_ms,
    };
    let mut run = RunResult {
        status: "success".to_string(),
        backend: BackendKind::Opencode,
        agent: None,
        model: None,
        result: "all good".to_string(),
        session_id: None,
        exit_code: Some(0),
        execution_time_ms: 10,
        stderr_excerpt: None,
        fallback_from: Some(BackendKind::Codex),
        attempted_backends: vec![BackendKind::Codex, BackendKind::Opencode],
        attempt_failures: vec![failure(
            BackendKind::Codex,
            "error",
            "usage limit reached",
            3_200,
        )],
        worktree: None,
    };

    let mut app = test_app();
    app.handle_run_event(RunEvent::Finished(Box::new(Ok(run.clone()))));
    let text = render(&mut app, 160, 40);
    assert!(
        text.contains("fallback: codex -> opencode (auto-recovered)"),
        "{text}"
    );
    assert!(
        text.contains("codex (error, 3.2s): usage limit reached"),
        "{text}"
    );

    // The replacement failed as well, so nothing was recovered. A backend skipped for its quota
    // never ran, so it has no duration.
    run.status = "timeout".to_string();
    run.attempt_failures = vec![
        failure(BackendKind::Codex, "quota_exhausted", "weekly limit", 0),
        failure(
            BackendKind::Opencode,
            "timeout",
            "no output for 90s",
            90_000,
        ),
    ];
    let mut app = test_app();
    app.handle_run_event(RunEvent::Finished(Box::new(Ok(run))));
    let text = render(&mut app, 160, 40);
    assert!(!text.contains("auto-recovered"), "{text}");
    assert!(
        text.contains("codex (quota_exhausted): weekly limit"),
        "{text}"
    );
    assert!(
        text.contains("opencode (timeout, 90.0s): no output for 90s"),
        "{text}"
    );
}

#[test]
fn role_editor_renders_all_fields() {
    let mut app = test_app();
    app.open_new_role();
    app.tab = Tab::Roles;
    let text = render(&mut app, 120, 40);
    for needle in [
        "New role",
        "Name",
        "Description",
        "Backend",
        "Model",
        "CLI agent",
        "Variant",
        "Permission",
        "Timeout",
        "Isolate state",
        "Prompt file",
        "System prompt",
    ] {
        assert!(text.contains(needle), "missing {needle}");
    }
}

#[test]
fn small_terminal_does_not_panic() {
    let mut app = test_app();
    for tab in Tab::all() {
        app.tab = *tab;
        render(&mut app, 40, 12);
    }
}

#[test]
fn pixel_logo_renders_two_tone_half_blocks() {
    set_active_theme(ThemeKind::TokyoNight);
    let lines = render_freemux_logo(th().bg_canvas);
    assert_eq!(lines.len(), 3);
    let joined: String = lines
        .iter()
        .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
        .collect();
    assert!(joined.contains('█'));
    assert!(joined.contains('▀') || joined.contains('▄'));
}

#[test]
fn all_themes_render_cleanly_and_backends_pad() {
    let mut app = test_app();
    app.tab = Tab::Backends;
    let backends_text = render(&mut app, 120, 40);
    assert!(
        backends_text.contains("opencode   "),
        "backend column should be padded"
    );
    assert!(!backends_text.contains("opencodeready"));

    for &theme in &ThemeKind::ALL {
        app.theme = theme;
        for &tab in Tab::all() {
            app.tab = tab;
            let text = render(&mut app, 120, 40);
            assert!(
                text.contains(theme.display_name()),
                "missing theme label for {theme:?}"
            );
            assert!(text.contains(tab.title()), "missing title for {tab:?}");
        }
    }
}

#[test]
fn template_picker_and_import_modal_render() {
    let mut app = test_app();
    app.tab = Tab::Roles;
    app.open_template_picker();
    let text = render(&mut app, 120, 40);
    assert!(text.contains("Built-in Role Templates"));
    assert!(text.contains("reviewer"));
    assert!(text.contains("security-auditor"));

    app.open_import_modal();
    let text = render(&mut app, 120, 40);
    assert!(text.contains("Import Roles from Markdown"));
    assert!(text.contains("Path (.md/dir)"));
}

#[test]
fn skill_modal_renders_targets_and_preview() {
    let mut app = test_app();
    app.tab = Tab::Backends;
    app.skill_targets = vec![crate::skills::SkillTargetInfo {
        target: crate::skills::SkillTargetKind::Opencode,
        id: "opencode",
        label: "OpenCode",
        detected: true,
        status: crate::skills::SkillInstallStatus::Installed,
        skill_path: std::path::PathBuf::from("C:/tmp/opencode/skills/freemux/SKILL.md"),
    }];
    app.open_skill_modal();
    let text = render(&mut app, 120, 40);
    assert!(text.contains("freemux Skill Manager"));
    assert!(text.contains("OpenCode"));
    assert!(text.contains("SKILL.md Preview"));
}

#[test]
fn session_picker_shows_scanning_animation_while_loading() {
    let mut app = test_app();
    app.session_picker = Some(crate::tui::app::SessionPicker::loading(None, 1));
    let first = render(&mut app, 130, 40);
    assert!(
        first.contains("Scanning local IDE sessions"),
        "missing loader: {first}"
    );
    assert!(
        first.contains("scanning…"),
        "missing header spinner: {first}"
    );

    // The spinner frame and sweeping bar advance with the UI tick.
    app.on_tick();
    let second = render(&mut app, 130, 40);
    assert_ne!(first, second, "loading view should animate between ticks");

    app.session_picker.as_mut().unwrap().finish_loading();
    let done = render(&mut app, 130, 40);
    assert!(!done.contains("Scanning local IDE sessions"));
    assert!(done.contains("No local IDE sessions found"));
}

#[test]
fn session_picker_shows_arrived_sessions_while_still_scanning() {
    let mut app = test_app();
    let mut picker = crate::tui::app::SessionPicker::loading(None, 1);
    picker.add_sessions(vec![picker_session(IdeKind::Kilo, "bb22")]);
    app.session_picker = Some(picker);
    let text = render(&mut app, 150, 40);
    assert!(text.contains("[KLO]"), "{text}");
    assert!(
        text.contains("(1/1)") && text.contains("scanning…"),
        "{text}"
    );
    assert!(!text.contains("Scanning local IDE sessions"), "{text}");

    // A source filter with nothing yet shows the loader, not "no sessions".
    let picker = app.session_picker.as_mut().unwrap();
    picker.filter = Some(IdeKind::Codex);
    picker.rebuild_filtered();
    let text = render(&mut app, 150, 40);
    assert!(text.contains("Scanning local IDE sessions"), "{text}");
    assert!(!text.contains("No local IDE sessions found"), "{text}");
}

fn picker_session(ide: IdeKind, id: &str) -> crate::sessions::IdeSession {
    crate::sessions::IdeSession {
        ide,
        id: id.to_string(),
        short_id: id.to_string(),
        title: format!("title {id}"),
        cwd: None,
        source_path: std::path::PathBuf::from("C:/tmp/none.jsonl"),
        modified_unix: u64::MAX / 2,
        size_bytes: 10,
    }
}

fn project_picker_app() -> App {
    let in_folder = |id: &str, cwd: Option<&str>| crate::sessions::IdeSession {
        cwd: cwd.map(str::to_string),
        ..picker_session(IdeKind::Claude, id)
    };
    let mut app = test_app();
    app.session_picker = Some(crate::tui::app::SessionPicker::from_sessions(
        None,
        vec![
            in_folder("aa11", Some("E:/work/shop")),
            in_folder("bb22", Some("E:/work/agentmux")),
            in_folder("cc33", None),
        ],
    ));
    app
}

#[test]
fn session_picker_heads_each_project_and_the_time_view_names_it_on_the_row() {
    let mut app = project_picker_app();
    let text = render(&mut app, 150, 40);
    for name in ["shop", "agentmux", "No project"] {
        assert!(
            text.lines().any(|l| l.contains(&format!(" {name} ─"))),
            "no heading for {name}: {text}"
        );
    }
    assert!(
        text.contains("View (F4)") && text.contains("Recent Sessions · shop"),
        "{text}"
    );

    app.session_picker.as_mut().unwrap().toggle_grouping();
    let text = render(&mut app, 150, 40);
    assert!(!text.contains(" shop ─"), "{text}");
    for (title, name) in [("title aa11", "shop"), ("title bb22", "agentmux")] {
        // The left half of the line is the list; the right half is the preview.
        let row = text.lines().find(|l| l.contains(title)).unwrap();
        assert!(row.contains("[CLD]") && row.contains(name), "{row}");
    }
}

#[test]
fn clicking_a_project_heading_keeps_the_selection_and_a_row_below_it_selects() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let mut app = project_picker_app();
    render(&mut app, 150, 40);
    let rect = app.hits.session_list.expect("session list hit box");
    let click = |app: &mut App, line: u16| {
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x + 2,
            row: rect.y + line,
            modifiers: KeyModifiers::NONE,
        });
    };
    let selected = |app: &App| {
        app.session_picker
            .as_ref()
            .unwrap()
            .selected_session()
            .unwrap()
            .id
            .clone()
    };
    // Lines: shop, aa11, agentmux, bb22, No project, cc33.
    click(&mut app, 3);
    assert_eq!(selected(&app), "bb22");
    click(&mut app, 4);
    assert_eq!(selected(&app), "bb22");
    click(&mut app, 1);
    assert_eq!(selected(&app), "aa11");
}

#[test]
fn session_picker_filter_row_shows_only_sources_with_sessions() {
    let mut app = test_app();
    app.session_picker = Some(crate::tui::app::SessionPicker::from_sessions(
        None,
        vec![
            picker_session(IdeKind::Opencode, "aa11"),
            picker_session(IdeKind::Kilo, "bb22"),
        ],
    ));
    let text = render(&mut app, 150, 40);
    let filter = text.lines().find(|l| l.contains("Filter (F2")).unwrap();
    assert!(
        filter.contains("All") && filter.contains("OpenCode") && filter.contains("Kilo"),
        "{filter}"
    );
    assert!(
        !filter.contains("Antigravity") && !filter.contains("Cline"),
        "{filter}"
    );
    assert!(text.contains("[OPC]") && text.contains("[KLO]"), "{text}");
    assert!(
        text.contains("Mode (F3)") && text.contains("(2/2)"),
        "{text}"
    );
    assert!(text.contains("Full history"), "{text}");
}

#[test]
fn session_picker_mode_row_keeps_every_choice_on_a_narrow_terminal() {
    let mut app = test_app();
    app.session_picker = Some(crate::tui::app::SessionPicker::from_sessions(
        None,
        vec![picker_session(IdeKind::Kilo, "bb22")],
    ));
    let text = render(&mut app, 80, 30);
    for choice in [
        "Chat only",
        "Full trace",
        "Full history",
        "By project",
        "By time",
    ] {
        assert!(text.contains(choice), "{choice} is cut off: {text}");
    }
}

#[test]
fn session_picker_scrolls_the_filter_row_to_the_active_source() {
    let mut app = test_app();
    let all = IdeKind::all()
        .iter()
        .enumerate()
        .map(|(i, &ide)| picker_session(ide, &format!("s{i}")))
        .collect();
    app.session_picker = Some(crate::tui::app::SessionPicker::from_sessions(
        Some(IdeKind::Deepseek),
        all,
    ));
    let text = render(&mut app, 100, 40);
    let filter = text.lines().find(|l| l.contains("Filter (F2")).unwrap();
    assert!(
        filter.contains("DeepSeek"),
        "active source scrolled out of view: {filter}"
    );
    assert!(
        filter.contains('‹'),
        "no marker for the hidden sources: {filter}"
    );
}

#[test]
fn session_picker_and_ide_ctx_show_kb_and_token_sizes() {
    let dir = tempfile::tempdir().unwrap();
    let raw_path = dir.path().join("sess.jsonl");
    let raw_line = r#"{"type":"user","isSidechain":false,"message":{"role":"user","content":"Check auth.rs carefully"}}"#;
    std::fs::write(&raw_path, format!("{raw_line}\n")).unwrap();

    let mut app = test_app();
    let sess = crate::sessions::IdeSession {
        ide: IdeKind::Claude,
        id: "abcd1234".to_string(),
        short_id: "abcd1234".to_string(),
        title: "Auth review".to_string(),
        cwd: None,
        source_path: raw_path,
        modified_unix: u64::MAX / 2,
        size_bytes: 24_576,
    };
    app.session_picker = Some(crate::tui::app::SessionPicker::from_sessions(
        None,
        vec![sess],
    ));
    let picker_text = render(&mut app, 130, 40);
    assert!(
        picker_text.contains("24.0 KB"),
        "missing list size: {picker_text}"
    );
    assert!(
        picker_text.contains("raw 24.0 KB"),
        "missing preview raw size: {picker_text}"
    );
    assert!(
        picker_text.contains("tok)"),
        "missing approx token count: {picker_text}"
    );

    app.session_picker = None;
    app.tab = Tab::Run;
    app.run_options_open = true;
    app.ide_context = Some(crate::tui::app::AttachedIdeContext {
        ide_label: "Claude".to_string(),
        short_id: "abcd1234".to_string(),
        title: "Auth review".to_string(),
        mode_label: "Chat only".to_string(),
        context_path: std::path::PathBuf::from("C:/tmp/ctx.md"),
        size_bytes: 8_192,
    });
    let run_text = render(&mut app, 130, 40);
    assert!(
        run_text.contains("8.0 KB"),
        "missing IDE Ctx KB: {run_text}"
    );
    assert!(
        run_text.contains("~2.0k tok"),
        "missing IDE Ctx tok: {run_text}"
    );
}

#[test]
fn mouse_drag_selects_within_pane_and_auto_copies_on_release() {
    use crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };

    let mut app = test_app();
    app.tab = Tab::Run;
    app.run_options_open = true;
    app.activity.push(crate::tui::app::ActivityLine {
        kind: ActivityKind::Text,
        text: "Turkish ok: şğüöçıİ hello world".to_string(),
    });
    let _ = render(&mut app, 130, 40);

    let act_outer = app.hits.activity.expect("activity pane rect");
    let start_x = act_outer.x + 1;
    let start_y = act_outer.y + 1;
    let end_x = act_outer.x + 28;
    let end_y = act_outer.y + 2; // cross pane boundary downwards to verify clamping

    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: start_x,
        row: start_y,
        modifiers: KeyModifiers::NONE,
    });
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: end_x,
        row: end_y,
        modifiers: KeyModifiers::NONE,
    });
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: end_x,
        row: end_y,
        modifiers: KeyModifiers::NONE,
    });

    let copied = app
        .last_copied_text
        .as_ref()
        .expect("selection should auto-copy on mouse release");
    assert!(copied.contains("Turkish ok: şğüöçıİ"), "copied={copied}");
    assert!(
        !copied.contains('│') && !copied.contains('─'),
        "borders leaked: {copied}"
    );
    assert!(app.status.as_ref().unwrap().text.contains("Copied"));

    // Any keypress clears the active highlight cleanly.
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.selection.is_none());
}

#[test]
fn transparency_unpaints_the_background_only() {
    let mut app = App::new(
        AppConfig::default(),
        tokio::sync::mpsc::unbounded_channel().0,
    );
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
    let mut corners = |app: &mut App| {
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let buf = terminal.backend().buffer();
        [buf[(119, 0)].bg, buf[(0, 1)].bg, buf[(119, 39)].bg]
    };

    assert!(!corners(&mut app).contains(&Color::Reset));
    app.handle_key(crossterm::event::KeyEvent::from(
        crossterm::event::KeyCode::F(10),
    ));
    assert_eq!(app.transparency, 10);
    assert_eq!(corners(&mut app), [Color::Reset; 3]);
}

#[test]
fn header_advertises_the_transparency_key_with_its_level() {
    let mut app = App::new(
        AppConfig::default(),
        tokio::sync::mpsc::unbounded_channel().0,
    );
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 40)).unwrap();
    app.transparency = 30;
    for tab in Tab::all() {
        app.tab = *tab;
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let buf = terminal.backend().buffer();
        let header: String = (0..140).map(|x| buf[(x, 0)].symbol()).collect();
        assert!(header.contains("F10 transparency 30%"), "{header}");
    }
}

#[test]
fn theme_modal_renders_all_themes_and_preview() {
    let mut app = test_app();
    app.open_theme_modal();
    let text = render(&mut app, 130, 40);
    assert!(text.contains("Theme Picker (22 themes)"));
    assert!(text.contains("Tokyo Night"));
    assert!(text.contains("Dracula Vivid"));
    assert!(text.contains("Matrix Phosphor"));
    assert!(text.contains("Live Preview"));
}

#[test]
fn wallpaper_unpaints_canvas_even_at_zero_transparency() {
    let mut app = test_app();
    assert_eq!(app.transparency, 0);
    app.wallpaper.path = Some("desktopWallpaper".to_string());
    app.wallpaper.opacity = 25;

    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 36)).unwrap();
    terminal.draw(|frame| draw(frame, &mut app)).unwrap();
    let buf = terminal.backend().buffer();
    assert_eq!(buf[(139, 0)].bg, Color::Reset);
    assert_eq!(buf[(0, 1)].bg, Color::Reset);
    assert_eq!(buf[(139, 35)].bg, Color::Reset);

    let header: String = (0..140).map(|x| buf[(x, 0)].symbol()).collect();
    assert!(header.contains("F10 transparency 0%"), "{header}");
    assert!(header.contains("▣ bg 25%"), "{header}");
}

#[test]
fn wallpaper_modal_renders_controls() {
    let mut app = test_app();
    app.open_wallpaper_modal();
    let text = render(&mut app, 130, 36);
    assert!(text.contains("Wallpaper (F12 / Ctrl+B)"), "{text}");
    assert!(text.contains("Image Path"), "{text}");
    assert!(text.contains("Opacity"), "{text}");
    assert!(text.contains("Stretch Mode"), "{text}");
    assert!(text.contains("On Exit"), "{text}");
    assert!(text.contains("Restore terminal"), "{text}");
    assert!(text.contains("Quick Pick"), "{text}");
}

#[test]
fn prompt_box_is_transparent_with_wallpaper_and_opacity() {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 36)).unwrap();

    for (transparency, wallpaper_path) in [(0, Some("desktopWallpaper")), (20, None)] {
        let mut app = test_app();
        app.tab = Tab::Run;
        app.transparency = transparency;
        app.wallpaper.path = wallpaper_path.map(str::to_string);

        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let buf = terminal.backend().buffer();

        let prompt_y = (0..36)
            .find(|&y| {
                let row: String = (0..140).map(|x| buf[(x, y)].symbol()).collect();
                row.contains("Ask anything")
            })
            .expect("Prompt placeholder row should render on Run tab");
        assert_eq!(buf[(4, prompt_y)].bg, Color::Reset);
        assert_eq!(buf[(30, prompt_y + 2)].bg, Color::Reset);
    }
}

#[test]
fn slash_menu_and_backend_picker_render_cleanly() {
    let mut app = test_app();
    app.tab = Tab::Run;
    app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));

    let slash_text = render(&mut app, 120, 34);
    assert!(slash_text.contains("/backend"), "{slash_text}");
    assert!(slash_text.contains("Switch backend"), "{slash_text}");
    assert!(app.hits.slash_menu.is_some());

    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let modal_text = render(&mut app, 120, 34);
    assert!(modal_text.contains("Select backend"), "{modal_text}");
    assert!(modal_text.contains("Search"), "{modal_text}");
    assert!(
        modal_text.contains("Ready") || modal_text.contains("Not installed"),
        "{modal_text}"
    );
    assert!(modal_text.contains("esc"), "{modal_text}");
    assert!(app.hits.backend_picker.is_some());
}

fn ratatui_wrapped_row_count(line: &Line<'static>, width: u16) -> usize {
    let h = 64u16;
    let mut terminal = Terminal::new(TestBackend::new(width, h)).unwrap();
    terminal
        .draw(|frame| {
            let p = Paragraph::new(vec![line.clone(), Line::from("Z")]).wrap(Wrap { trim: false });
            frame.render_widget(p, Rect::new(0, 0, width, h));
        })
        .unwrap();
    let buf = terminal.backend().buffer();
    (0..h)
        .find(|&y| {
            let row: String = (0..width).map(|x| buf[(x, y)].symbol()).collect();
            row.starts_with('Z')
        })
        .expect("marker line should render within 64 rows") as usize
}

#[test]
fn wrapped_rows_matches_ratatui_word_wrap_for_words_cjk_and_emoji() {
    let cases: Vec<(Line<'static>, u16)> = vec![
        (Line::from("12345 123456 123456"), 10),
        (
            Line::from(vec![
                Span::raw("12345 "),
                Span::styled("123456", Style::default().fg(Color::Yellow)),
                Span::raw(" 123456"),
            ]),
            10,
        ),
        (Line::from("你好世界你好世界"), 10),
        (Line::from("你好世界你好世界"), 9),
        (Line::from("e\u{0301} 🚀🔥✨ test"), 8),
        (Line::from(""), 10),
        (Line::from("            "), 5),
        (Line::from("   leading and trailing   "), 8),
        (Line::from("supercalifragilisticexpialidocious"), 10),
        (Line::from("1234567890 "), 10),
    ];

    for (line, width) in cases {
        let expected = ratatui_wrapped_row_count(&line, width);
        let actual = wrapped_rows(&line, width as usize);
        assert_eq!(actual, expected, "width={width}, line={line:?}");
    }
}

#[test]
fn result_scroll_beyond_u16_max_renders_bottom_without_wrapping() {
    let mut app = test_app();
    app.tab = Tab::Run;
    app.run_options_open = false;

    let mut body = String::with_capacity(70_010 * 10);
    for i in 0..70_000 {
        body.push_str("line ");
        body.push_str(&i.to_string());
        body.push('\n');
    }
    body.push_str("BOTTOM-MARKER-70000");

    app.chat_turns.push(crate::tui::app::ChatTurn {
        prompt: "first prompt".to_string(),
        backend: "claude".to_string(),
        model: None,
        status: "success".to_string(),
        elapsed_ms: Some(100),
        session_id: None,
        fallback_from: None,
        attempt_failures: Vec::new(),
        worktree_summary: None,
        result: body,
    });
    app.result_scroll = usize::MAX;

    let screen = render(&mut app, 100, 30);
    assert!(
        app.result_scroll > u16::MAX as usize,
        "scroll={}",
        app.result_scroll
    );
    assert!(screen.contains("BOTTOM-MARKER-70000"), "{screen}");
    assert!(!screen.contains("▸ You"), "{screen}");
    assert!(!screen.contains("line 0\n"), "{screen}");
}

#[test]
fn single_giant_line_scrolls_beyond_u16_max_without_truncation() {
    let mut text = "abcdefghij ".repeat(66_000);
    text.push_str("GIANT-TAIL");
    let lines = vec![Line::from(text)];
    let width = 10u16;
    let height = 6u16;
    let offsets = wrapped_row_offsets(&lines, width as usize);
    let mut scroll = usize::MAX;

    set_active_theme(ThemeKind::TokyoNight);
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| {
            render_wrapped_viewport(
                frame,
                Rect::new(0, 0, width, height),
                &lines,
                &offsets,
                &mut scroll,
            );
        })
        .unwrap();

    assert!(scroll > u16::MAX as usize, "scroll={scroll}");
    let screen: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(screen.contains("GIANT-TAIL"), "{screen}");
}

#[test]
fn result_lines_cache_reuses_lines_across_scrolls_and_only_rewraps_on_resize() {
    let mut app = test_app();
    app.tab = Tab::Run;
    app.run_options_open = false;
    app.chat_turns.push(crate::tui::app::ChatTurn {
        prompt: "p1".to_string(),
        backend: "codex".to_string(),
        model: None,
        status: "success".to_string(),
        elapsed_ms: Some(50),
        session_id: None,
        fallback_from: None,
        attempt_failures: Vec::new(),
        worktree_summary: None,
        result: "alpha beta gamma delta epsilon\n".repeat(40),
    });

    app.result_scroll = 0;
    let _ = render(&mut app, 100, 30);
    assert_eq!(app.result_cache.build_count, 1);
    assert_eq!(app.result_cache.wrap_count, 1);

    app.result_scroll = 5;
    let _ = render(&mut app, 100, 30);
    assert_eq!(app.result_cache.build_count, 1);
    assert_eq!(app.result_cache.wrap_count, 1);

    let _ = render(&mut app, 80, 30);
    assert_eq!(app.result_cache.build_count, 1);
    assert_eq!(app.result_cache.wrap_count, 2);

    app.theme = ThemeKind::CatppuccinMocha;
    let _ = render(&mut app, 80, 30);
    assert_eq!(app.result_cache.build_count, 2);
    assert_eq!(app.result_cache.wrap_count, 3);

    app.chat_turns.push(crate::tui::app::ChatTurn {
        prompt: "p2".to_string(),
        backend: "claude".to_string(),
        model: None,
        status: "success".to_string(),
        elapsed_ms: Some(25),
        session_id: None,
        fallback_from: None,
        attempt_failures: Vec::new(),
        worktree_summary: None,
        result: "SECOND-TURN-MARKER".to_string(),
    });
    app.result_scroll = usize::MAX;
    let screen = render(&mut app, 80, 30);
    assert_eq!(app.result_cache.build_count, 3);
    assert!(screen.contains("SECOND-TURN-MARKER"), "{screen}");
}

#[test]
fn truncate_end_and_activity_rows_respect_unicode_display_width() {
    let truncated = truncate_end("你好世界你好世界", 7);
    assert!(display_width(&truncated) <= 7, "{truncated}");
    assert!(truncated.ends_with('…'), "{truncated}");
    assert_eq!(truncate_end("你好世界", 8), "你好世界");

    let text = "你好世界 ".repeat(20);
    let rows = activity_rows(&text, 12);
    assert_eq!(rows.len(), ACTIVITY_MAX_ROWS, "{rows:?}");
    assert!(rows[ACTIVITY_MAX_ROWS - 1].ends_with('…'), "{rows:?}");
    assert!(
        rows.iter().all(|r| display_width(r) <= 12),
        "exceeded width 12: {rows:?}"
    );
}

fn diff_window(items: Vec<(crate::worktree::WorktreeDiff, Option<u64>)>) -> DiffModal {
    DiffModal {
        items: items
            .into_iter()
            .map(|(diff, modified_unix)| DiffItem {
                diff,
                modified_unix,
            })
            .collect(),
        selected: 0,
        scroll: 0,
        busy: None,
        scan_id: 0,
        scanning: false,
        elsewhere: 0,
    }
}

#[test]
fn diff_window_lists_the_waiting_worktrees_only_when_there_is_a_choice() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let diff = |id: &str, stat: &str, files_changed, text: &str| crate::worktree::WorktreeDiff {
        repo_root: "/tmp/repo".to_string(),
        worktree_path: format!("/tmp/worktrees/{id}"),
        stat: stat.to_string(),
        files_changed,
        insertions: 7,
        deletions: 2,
        diff: text.to_string(),
        truncated: false,
        includes_uncommitted: false,
        base_commit: String::new(),
        verify: None,
    };
    let last_run = diff("wt-aaaaaaaaaa", " src/a.rs | 9 ++", 1, "+first change");
    let older = diff(
        "wt-bbbbbbbbbb",
        " src/b.rs | 5 ++\n src/c.rs | 4 ++",
        2,
        "+second change",
    );
    let empty = diff("wt-cccccccccc", "", 0, "No changes in this worktree.");
    let two_hours_ago = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - 2 * 3600;

    let mut app = test_app();
    app.diff_modal = Some(diff_window(vec![(last_run.clone(), None)]));
    app.diff_modal.as_mut().unwrap().elsewhere = 3;
    let text = render(&mut app, 150, 40);
    assert!(text.contains("+first change"), "{text}");
    assert!(text.contains("3 more in other projects"), "{text}");
    assert!(!text.contains("last run"), "{text}");
    assert!(!text.contains("next worktree"), "{text}");
    assert!(app.hits.diff_list.is_none());

    app.diff_modal = Some(diff_window(vec![
        (last_run, None),
        (older, Some(two_hours_ago)),
        (empty, Some(two_hours_ago)),
    ]));
    let text = render(&mut app, 150, 40);
    for expected in [
        "Waiting for review (3)",
        "wt-aaaaaaaaaa",
        "last run",
        "src/a.rs",
        "wt-bbbbbbbbbb",
        "2h ago",
        "2 file(s) +7 -2",
        "src/b.rs, …",
        "No changes in this worktree.",
        "+first change",
        "next worktree",
    ] {
        assert!(text.contains(expected), "missing {expected}: {text}");
    }

    let rect = app.hits.diff_list.expect("list hit box");
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: rect.x + 2,
        row: rect.y + 1,
        modifiers: KeyModifiers::NONE,
    });
    let text = render(&mut app, 150, 40);
    assert!(text.contains("+second change"), "{text}");
    assert!(!text.contains("+first change"), "{text}");

    // More rows than fit: the selected one stays visible.
    let many = (0..12)
        .map(|i| {
            (
                diff(&format!("wt-00000000{i:02}"), "", 0, "x"),
                Some(two_hours_ago),
            )
        })
        .collect();
    app.diff_modal = Some(diff_window(many));
    app.diff_modal.as_mut().unwrap().selected = 9;
    let text = render(&mut app, 150, 40);
    let rect = app.hits.diff_list.expect("list hit box");
    assert!(text.contains(" wt-0000000009 "), "{text}");
    assert!(!text.contains(" wt-0000000000 "), "{text}");
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: rect.x + 2,
        row: rect.y,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.diff_modal.as_ref().unwrap().selected, 5);

    // Nothing found yet.
    app.diff_modal = Some(diff_window(Vec::new()));
    app.diff_modal.as_mut().unwrap().scanning = true;
    let text = render(&mut app, 150, 40);
    assert!(text.contains("Looking for worktree changes"), "{text}");
    for size in [(40, 10), (20, 6), (1, 1)] {
        let _ = render(&mut app, size.0, size.1);
    }
}

#[test]
fn diff_history_and_session_preview_caches_reuse_lines_across_scrolls() {
    // 1. Diff modal
    let mut app = test_app();
    app.diff_modal = Some(diff_window(vec![(
        crate::worktree::WorktreeDiff {
            repo_root: "/tmp/repo".to_string(),
            worktree_path: "/tmp/wt".to_string(),
            stat: " 1 file changed".to_string(),
            files_changed: 1,
            insertions: 1,
            deletions: 0,
            diff: "+alpha beta gamma\n-delta epsilon\n".repeat(30),
            truncated: false,
            includes_uncommitted: false,
            base_commit: "abc1234".to_string(),
            verify: None,
        },
        None,
    )]));
    let _ = render(&mut app, 110, 32);
    assert_eq!(app.diff_cache.build_count, 1);
    assert_eq!(app.diff_cache.wrap_count, 1);
    app.diff_modal.as_mut().unwrap().scroll = 3;
    let _ = render(&mut app, 110, 32);
    assert_eq!(app.diff_cache.build_count, 1);
    assert_eq!(app.diff_cache.wrap_count, 1);
    let _ = render(&mut app, 90, 32);
    assert_eq!(app.diff_cache.build_count, 1);
    assert_eq!(app.diff_cache.wrap_count, 2);
    app.theme = ThemeKind::CatppuccinMocha;
    let _ = render(&mut app, 90, 32);
    assert_eq!(app.diff_cache.build_count, 2);

    // 2. History detail
    let mut app = test_app();
    app.tab = Tab::History;
    app.history.push(crate::tui::app::HistoryEntry {
        index: 1,
        label: "opencode".to_string(),
        backend: BackendKind::Opencode,
        model: None,
        status: "success".to_string(),
        elapsed_ms: 100,
        session_id: None,
        prompt: "hello".to_string(),
        result: "world line content\n".repeat(40),
    });
    let _ = render(&mut app, 110, 32);
    assert_eq!(app.history_cache.build_count, 1);
    assert_eq!(app.history_cache.wrap_count, 1);
    app.history_detail_scroll = 4;
    let _ = render(&mut app, 110, 32);
    assert_eq!(app.history_cache.build_count, 1);
    assert_eq!(app.history_cache.wrap_count, 1);
    let _ = render(&mut app, 90, 32);
    assert_eq!(app.history_cache.build_count, 1);
    assert_eq!(app.history_cache.wrap_count, 2);
    app.theme = ThemeKind::CatppuccinMocha;
    let _ = render(&mut app, 90, 32);
    assert_eq!(app.history_cache.build_count, 2);

    // 3. Session preview
    let mut app = test_app();
    let mut picker = crate::tui::app::SessionPicker::from_sessions(None, Vec::new());
    picker.preview_text = "# Heading\n\nline of preview text\n".repeat(30);
    picker.preview_bytes = 512;
    app.session_picker = Some(picker);
    let _ = render(&mut app, 110, 32);
    assert_eq!(app.session_preview_cache.build_count, 1);
    assert_eq!(app.session_preview_cache.wrap_count, 1);
    app.session_picker.as_mut().unwrap().preview_scroll = 2;
    let _ = render(&mut app, 110, 32);
    assert_eq!(app.session_preview_cache.build_count, 1);
    assert_eq!(app.session_preview_cache.wrap_count, 1);
    let _ = render(&mut app, 90, 32);
    assert_eq!(app.session_preview_cache.build_count, 1);
    assert_eq!(app.session_preview_cache.wrap_count, 2);
    app.theme = ThemeKind::CatppuccinMocha;
    let _ = render(&mut app, 90, 32);
    assert_eq!(app.session_preview_cache.build_count, 2);
}
