//! Rendering for the freemux TUI.

use std::cell::Cell;

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph, Wrap};

use crate::backends::{BackendKind, PermissionMode, is_image_path};
use super::mascot;
use crate::sessions::{
    ContextMode, IdeKind, format_approx_tokens, format_relative_age, format_size_kb,
};
use crate::skills::{EMBEDDED_SKILL_MD, SkillInstallStatus, SkillTargetKind};
use super::activity::ActivityKind;
use super::app::{
    App, FieldId, ImportFocus, ListRow, MsgKind, PickerTarget, RoleField, RunFocus, Tab,
};
use super::project::project_of;
use super::text::TextInput;
use super::theme::{Theme, ThemeKind};

thread_local! {
    static ACTIVE_THEME: Cell<Theme> = Cell::new(ThemeKind::default().palette());
}

fn set_active_theme(kind: ThemeKind) {
    ACTIVE_THEME.with(|cell| cell.set(kind.palette()));
}

#[inline]
fn th() -> Theme {
    ACTIVE_THEME.with(|cell| cell.get())
}

const LABEL_W: usize = 14;
const SPINNER: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];

pub fn draw(frame: &mut Frame, app: &mut App) {
    set_active_theme(app.theme);
    app.hits.selectable_panes.clear();
    app.mascot.hide();
    let area = frame.area();
    // Fill entire canvas with cohesive theme background.
    frame.render_widget(
        Block::default().style(Style::default().bg(th().bg_canvas).fg(th().text)),
        area,
    );

    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(4),
        Constraint::Length(1),
    ])
    .split(area);

    draw_header(frame, rows[0], app);
    draw_tabs(frame, rows[1], app);
    if app.theme_modal.is_some() {
        draw_theme_modal(frame, rows[2], app);
    } else if app.skill_modal.is_some() {
        draw_skill_modal(frame, rows[2], app);
    } else if app.diff_modal.is_some() {
        draw_diff_modal(frame, rows[2], app);
    } else if app.session_picker.is_some() {
        draw_session_picker(frame, rows[2], app);
    } else {
        match app.tab {
            Tab::Backends => draw_backends(frame, rows[2], app),
            Tab::Roles => {
                if app.role_draft.is_some() {
                    draw_role_editor(frame, rows[2], app);
                } else if app.template_picker.is_some() {
                    draw_template_picker(frame, rows[2], app);
                } else if app.import_modal.is_some() {
                    draw_import_modal(frame, rows[2], app);
                } else {
                    draw_roles(frame, rows[2], app);
                }
            }
            Tab::Run => draw_run(frame, rows[2], app),
            Tab::History => draw_history(frame, rows[2], app),
        }
    }
    if app.question.is_some() {
        draw_question_panel(frame, rows[2], app);
    }
    draw_footer(frame, rows[3], app);

    capture_screen_buffer(frame.buffer_mut(), &mut app.screen);
    // Drawn after the capture so it never ends up in copied text. `place` only
    // ran if the Run tab drew its Activity panel; popups take precedence.
    if app.question.is_none() && app.hits.file_picker.is_none() {
        let working = app.active.is_some();
        app.mascot
            .render(frame.buffer_mut(), rows[2], working, mascot_palette());
    }
    if app.transparency > 0 {
        let buf = frame.buffer_mut();
        super::transparency::clear_background(buf, area, th().bg_canvas);
        // Only the bars: popups also use the surface colour and stay solid.
        super::transparency::clear_background(buf, rows[0], th().bg_surface);
        super::transparency::clear_background(buf, rows[3], th().bg_surface);
    }
    if let Some(sel) = app.selection
        && sel.dragging
    {
        apply_selection_highlight(frame.buffer_mut(), sel);
    }
}

fn draw_header(frame: &mut Frame, area: Rect, app: &App) {
    if area.width == 0 {
        return;
    }
    frame.render_widget(
        Block::default().style(Style::default().bg(th().bg_surface)),
        area,
    );
    let cols = Layout::horizontal([Constraint::Min(10), Constraint::Length(60)]).split(area);

    let title = Line::from(vec![
        Span::styled(
            " ◆ freemux ",
            Style::default()
                .fg(th().ink_dark)
                .bg(th().accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ", Style::default().bg(th().bg_surface)),
        Span::styled(
            format!("v{}", env!("CARGO_PKG_VERSION")),
            Style::default()
                .fg(th().accent_alt)
                .bg(th().bg_surface)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "  ·  external subagent orchestrator",
            Style::default().fg(th().text_muted).bg(th().bg_surface),
        ),
        Span::styled("  ·  ", Style::default().fg(th().dim).bg(th().bg_surface)),
        Span::styled(
            "F10",
            Style::default()
                .fg(th().accent_alt)
                .bg(th().bg_surface)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" transparency {}%", app.transparency),
            Style::default().fg(th().text_muted).bg(th().bg_surface),
        ),
    ]);
    frame.render_widget(Paragraph::new(title).style(Style::default().bg(th().bg_surface)), cols[0]);

    let ready_count = app.backends.iter().filter(|b| b.available).count();
    let total_count = app.backends.len();
    let cfg = app
        .cfg
        .loaded_from
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "no config (defaults)".to_string());
    let theme_badge = format!("◇ {}  ", app.theme.display_name());
    let badge = format!("● {ready_count}/{total_count} CLIs  ");
    let cfg_budget = (cols[1].width as usize)
        .saturating_sub(theme_badge.chars().count() + badge.chars().count() + 1);
    let right_line = Line::from(vec![
        Span::styled(
            theme_badge,
            Style::default().fg(th().accent_cyan).bg(th().bg_surface),
        ),
        Span::styled(
            badge,
            Style::default()
                .fg(if ready_count > 0 { th().ok } else { th().warn })
                .bg(th().bg_surface)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            truncate_end(&cfg, cfg_budget),
            Style::default().fg(th().dim).bg(th().bg_surface),
        ),
        Span::styled(" ", Style::default().bg(th().bg_surface)),
    ]);
    frame.render_widget(
        Paragraph::new(right_line)
            .alignment(Alignment::Right)
            .style(Style::default().bg(th().bg_surface)),
        cols[1],
    );
}

fn draw_tabs(frame: &mut Frame, area: Rect, app: &App) {
    if area.width == 0 {
        return;
    }
    let cols = Layout::horizontal([Constraint::Min(48), Constraint::Percentage(50)]).split(area);

    let mut spans = vec![Span::raw(" ")];
    for (i, tab) in Tab::all().iter().enumerate() {
        let active = *tab == app.tab;
        if active {
            spans.push(Span::styled(
                format!(" F{} {} ", i + 1, tab.title()),
                Style::default()
                    .fg(th().ink_dark)
                    .bg(th().accent)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            spans.push(Span::styled(
                format!(" F{}", i + 1),
                Style::default()
                    .fg(th().accent_alt)
                    .bg(th().bg_elevated)
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(
                format!(" {} ", tab.title()),
                Style::default().fg(th().text_muted).bg(th().bg_elevated),
            ));
        }
        spans.push(Span::raw(" "));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), cols[0]);

    let width = cols[1].width as usize;
    let line = if let Some(active) = &app.active {
        let secs = active.started.elapsed().as_secs_f32();
        let text = format!(
            "{} running {} ({}) {:.1}s ",
            SPINNER[app.tick % SPINNER.len()],
            active.label,
            active.backend,
            secs
        );
        Line::from(Span::styled(
            truncate_end(&text, width),
            Style::default().fg(th().warn).add_modifier(Modifier::BOLD),
        ))
    } else if let Some(msg) = &app.status {
        let (icon, color) = match msg.kind {
            MsgKind::Info => ("● ", th().accent_cyan),
            MsgKind::Ok => ("✓ ", th().ok),
            MsgKind::Warn => ("▲ ", th().warn),
            MsgKind::Error => ("✗ ", th().err),
        };
        let text = format!("{icon}{} ", msg.text);
        Line::from(Span::styled(
            truncate_end(&text, width),
            Style::default().fg(color),
        ))
    } else {
        Line::from(Span::styled("", Style::default()))
    };
    frame.render_widget(Paragraph::new(line).alignment(Alignment::Right), cols[1]);
}

fn draw_footer(frame: &mut Frame, area: Rect, app: &App) {
    if area.width == 0 {
        return;
    }
    frame.render_widget(
        Block::default().style(Style::default().bg(th().bg_surface)),
        area,
    );
    let pairs: &[(&str, &str)] = if app.question.is_some() {
        &[
            ("Tab/←→", "questions"),
            ("↑↓", "select"),
            ("1-9", "pick"),
            ("Enter", "confirm"),
            ("Esc", "dismiss"),
            ("Ctrl+X", "cancel run"),
        ]
    } else if app.theme_modal.is_some() {
        &[
            ("↑↓/F7", "preview live"),
            ("Enter", "apply & save"),
            ("Esc", "cancel & revert"),
        ]
    } else if app.skill_modal.is_some() {
        &[
            ("↑↓", "select"),
            ("Enter/i", "install"),
            ("a", "install all detected"),
            ("x", "remove"),
            ("Tab", "preview"),
            ("Esc", "close"),
        ]
    } else if app.diff_modal.is_some() {
        &[
            ("↑↓/wheel", "scroll"),
            ("a/Enter", "apply"),
            ("x", "discard"),
            ("c", "copy path"),
            ("o", "open folder"),
            ("Esc", "close"),
        ]
    } else if app.session_picker.is_some() {
        &[
            ("type", "search"),
            ("↑↓", "select"),
            ("F2", "IDE filter"),
            ("F3", "Mode"),
            ("F4", "project/time"),
            ("Enter", "attach"),
            ("Tab", "preview"),
            ("Esc", "close"),
        ]
    } else {
        match app.tab {
            Tab::Backends => &[
                ("↑↓", "select"),
                ("r", "re-detect + quota"),
                ("s", "skills"),
                ("Enter", "use backend"),
                ("Ctrl+G", "IDE session"),
                ("F7", "theme"),
                ("F1-F4", "tabs"),
                ("q", "quit"),
            ],
            Tab::Roles => {
                if app.role_draft.is_some() {
                    &[
                        ("Tab/↑↓", "field"),
                        ("Ctrl+A", "select all"),
                        ("Ctrl+D", "clear"),
                        ("Ctrl+S", "save"),
                        ("Esc", "cancel"),
                    ]
                } else if app.template_picker.is_some() {
                    &[
                        ("↑↓", "select"),
                        ("←→", "backend"),
                        ("a", "add now"),
                        ("Enter", "customize"),
                        ("Tab", "preview"),
                        ("Esc", "close"),
                    ]
                } else if app.import_modal.is_some() {
                    &[
                        ("Tab", "section"),
                        ("Enter", "scan/edit"),
                        ("←→", "backend"),
                        ("a", "import"),
                        ("A", "import all"),
                        ("Esc", "close"),
                    ]
                } else if app.confirm_delete.is_some() {
                    &[("d", "confirm delete"), ("Esc", "cancel")]
                } else {
                    &[
                        ("Tab", "list/detail"),
                        ("n", "new"),
                        ("t", "templates"),
                        ("i", "import .md"),
                        ("e", "edit"),
                        ("d", "delete"),
                        ("Ctrl+G", "session"),
                        ("F7", "theme"),
                        ("q", "quit"),
                    ]
                }
            }
            Tab::Run => {
                if app.file_picker.is_some() {
                    &[
                        ("↑↓", "select"),
                        ("Enter/Tab", "insert"),
                        ("type", "filter"),
                        ("Esc", "close"),
                    ]
                } else if app.active.is_some() {
                    if app.is_esc_interrupt_armed() {
                        &[
                            ("Esc", "press again to interrupt"),
                            ("Ctrl+X", "cancel"),
                            ("↑↓/wheel", "scroll"),
                            ("F8", "thinking"),
                            ("F9", "mascot"),
                        ]
                    } else {
                        &[
                            ("Esc×2 / Ctrl+X", "interrupt"),
                            ("↑↓/wheel", "scroll"),
                            ("F8", "thinking"),
                            ("F9", "mascot"),
                            ("F7", "theme"),
                        ]
                    }
                } else if app
                    .result
                    .as_ref()
                    .and_then(|r| r.worktree.as_ref())
                    .is_some()
                {
                    &[
                        ("Enter", "run"),
                        ("F6", "review diff"),
                        ("Ctrl+Y", "copy path"),
                        ("Alt+↑", "last prompt"),
                        ("Ctrl+N", "new thread"),
                        ("F7", "theme"),
                    ]
                } else if matches!(
                    app.run_focus,
                    RunFocus::Field(FieldId::Files | FieldId::Prompt)
                ) {
                    &[
                        ("Enter", "run"),
                        ("Shift+Enter/Ctrl+J", "newline"),
                        ("@", "file"),
                        ("Alt+↑", "last"),
                        ("Ctrl+G", "session"),
                        ("Ctrl+N", "new thread"),
                        ("F8", "thinking"),
                        ("F9", "mascot"),
                        ("F7", "theme"),
                    ]
                } else {
                    &[
                        ("Tab/↑↓", "field"),
                        ("←→", "cycle"),
                        ("Ctrl+G", "session"),
                        ("Ctrl+N", "new thread"),
                        ("F7", "theme"),
                        ("Ctrl+R", "run"),
                        ("Ctrl+Q", "quit"),
                    ]
                }
            }
            Tab::History => &[
                ("↑↓", "select"),
                ("Tab", "list/detail"),
                ("s", "continue session"),
                ("w", "export .md"),
                ("Ctrl+G", "session"),
                ("F7", "theme"),
                ("q", "quit"),
            ],
        }
    };

    let mut spans = vec![Span::styled(" ", Style::default().bg(th().bg_surface))];
    let mut used = 1usize;
    let max_w = area.width as usize;
    for (idx, (key, desc)) in pairs.iter().enumerate() {
        let sep = if idx == 0 { "" } else { "   " };
        let piece_len = sep.chars().count() + key.chars().count() + 1 + desc.chars().count();
        if used + piece_len + 1 > max_w {
            break;
        }
        if !sep.is_empty() {
            spans.push(Span::styled(sep, Style::default().bg(th().bg_surface)));
        }
        spans.push(Span::styled(
            (*key).to_string(),
            Style::default()
                .fg(th().text)
                .bg(th().bg_surface)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!(" {desc}"),
            Style::default().fg(th().text_muted).bg(th().bg_surface),
        ));
        used += piece_len;
    }

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(th().bg_surface)),
        area,
    );
}

fn draw_diff_modal(frame: &mut Frame, area: Rect, app: &mut App) {
    let Some(modal) = app.diff_modal.as_mut() else {
        return;
    };

    let rows = Layout::vertical([Constraint::Length(4), Constraint::Min(6)]).split(area);
    let header_block = panel_block(
        " Worktree Diff Review (isolated git worktree · main repo untouched) ",
        true,
    );
    let header_inner = header_block.inner(rows[0]);
    frame.render_widget(header_block, rows[0]);

    if header_inner.height >= 2 {
        let info_lines = vec![
            Line::from(vec![
                Span::styled(" Changes: ", Style::default().fg(th().dim)),
                Span::styled(
                    format!("{} file(s) ", modal.diff.files_changed),
                    Style::default()
                        .fg(th().text)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("+{} ", modal.diff.insertions),
                    Style::default().fg(th().ok).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("-{} ", modal.diff.deletions),
                    Style::default().fg(th().err).add_modifier(Modifier::BOLD),
                ),
                Span::styled("  Repo: ", Style::default().fg(th().dim)),
                Span::raw(modal.diff.repo_root.clone()),
            ]),
            Line::from(vec![
                Span::styled(" Actions: ", Style::default().fg(th().dim)),
                Span::styled(
                    " [a / Enter] Apply patch ",
                    Style::default()
                        .fg(th().ink_dark)
                        .bg(th().ok)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(
                    " [x] Discard ",
                    Style::default()
                        .fg(th().ink_dark)
                        .bg(th().err)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(
                    " [c] Copy path ",
                    Style::default()
                        .fg(th().ink_dark)
                        .bg(th().accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(
                    " [o] Open folder ",
                    Style::default().fg(th().accent).add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(" [Esc] Close ", Style::default().fg(th().dim)),
            ]),
        ];
        frame.render_widget(Paragraph::new(info_lines), header_inner);
    }

    let mut diff_lines: Vec<Line<'static>> = Vec::new();
    if !modal.diff.stat.is_empty() {
        for line in modal.diff.stat.lines() {
            diff_lines.push(Line::from(Span::styled(
                line.to_string(),
                Style::default().fg(th().dim),
            )));
        }
        diff_lines.push(Line::from(""));
    }
    for line in modal.diff.diff.lines() {
        let style = if line.starts_with("diff --git") || line.starts_with("+++") || line.starts_with("---") {
            Style::default().fg(th().warn).add_modifier(Modifier::BOLD)
        } else if line.starts_with("@@") {
            Style::default().fg(th().accent)
        } else if line.starts_with('+') {
            Style::default().fg(th().ok)
        } else if line.starts_with('-') {
            Style::default().fg(th().err)
        } else {
            Style::default().fg(th().text)
        };
        diff_lines.push(Line::from(Span::styled(line.to_string(), style)));
    }

    app.hits.diff_view = Some(rows[1]);
    let mut scroll = modal.scroll;
    let diff_inner = render_scrollable(
        frame,
        rows[1],
        format!(" Unified Diff ({}) ", modal.diff.worktree_path),
        diff_lines,
        &mut scroll,
        true,
    );
    modal.scroll = scroll;
    register_selectable(app, diff_inner);
}

/// Loading view for the `Ctrl+G` list while sessions are read from disk: spinner, elapsed
/// time, a sweeping bar, and which IDE folders are being scanned.
fn session_scan_placeholder(spinner: &str, secs: f32, tick: usize, width: usize) -> Vec<Line<'static>> {
    const BAR: usize = 24;
    const GLOW: usize = 6;
    let bar_w = BAR.min(width.saturating_sub(4)).max(GLOW + 1);
    let span = bar_w - GLOW;
    // Bounce the glow back and forth across the track.
    let phase = tick % (span * 2);
    let pos = if phase < span { phase } else { span * 2 - phase };
    let bar: String = (0..bar_w)
        .map(|i| if (pos..pos + GLOW).contains(&i) { '█' } else { '░' })
        .collect();

    vec![
        Line::from(""),
        Line::from(vec![
            Span::styled(format!(" {spinner} "), Style::default().fg(th().accent).add_modifier(Modifier::BOLD)),
            Span::styled("Scanning local IDE sessions… ", Style::default().fg(th().text).add_modifier(Modifier::BOLD)),
            Span::styled(format!("{secs:.1}s"), Style::default().fg(th().dim)),
        ]),
        Line::from(""),
        Line::from(Span::styled(format!("   {bar}"), Style::default().fg(th().accent_cyan))),
        Line::from(""),
        Line::from(Span::styled(
            "   IDE, freemux and agent CLI sessions on this machine",
            Style::default().fg(th().dim),
        )),
        Line::from(Span::styled(
            "   Esc closes · typing filters as soon as results arrive",
            Style::default().fg(th().dim),
        )),
    ]
}

/// First and one-past-last filter pill to draw so that `active` fits in `room` columns.
fn pill_window(widths: &[usize], active: usize, room: usize) -> (usize, usize) {
    if widths.iter().sum::<usize>() <= room {
        return (0, widths.len());
    }
    // Leave room for the `‹` and `›` markers.
    let room = room.saturating_sub(4);
    let mut start = 0;
    while start < active && widths[start..=active].iter().sum::<usize>() > room {
        start += 1;
    }
    let mut end = active + 1;
    while end < widths.len() && widths[start..=end].iter().sum::<usize>() <= room {
        end += 1;
    }
    (start, end)
}

/// `name ───── 12` line above the sessions of one project.
fn project_heading(label: &str, count: usize, width: usize) -> Line<'static> {
    let tail = format!(" {count} ");
    let label = truncate_end(label, width.saturating_sub(tail.chars().count() + 4));
    let rule = width.saturating_sub(label.chars().count() + tail.chars().count() + 2);
    Line::from(vec![
        Span::styled(
            format!(" {label} "),
            Style::default().fg(th().accent_alt).add_modifier(Modifier::BOLD),
        ),
        Span::styled("─".repeat(rule), Style::default().fg(th().dim)),
        Span::styled(tail, Style::default().fg(th().dim)),
    ])
}

fn draw_session_picker(frame: &mut Frame, area: Rect, app: &mut App) {
    let spinner = SPINNER[app.tick % SPINNER.len()];
    let Some(picker) = app.session_picker.as_mut() else {
        return;
    };
    let loading_secs = picker
        .loading_since
        .map(|since| since.elapsed().as_secs_f32());

    let rows = Layout::vertical([Constraint::Length(5), Constraint::Min(6)]).split(area);

    // Top bar: source filter pills, extraction mode, live search input
    let filter_block = panel_block(
        " Attach IDE Session Context (0 IDE credits · local parse & secret redaction) ",
        true,
    );
    let filter_inner = filter_block.inner(rows[0]);
    frame.render_widget(filter_block, rows[0]);

    let top_rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(filter_inner);

    let options = picker.filter_options();
    let labels: Vec<String> = options
        .iter()
        .map(|opt| format!(" {} ", opt.map_or("All", |kind| kind.label())))
        .collect();
    // Each pill is followed by one space.
    let widths: Vec<usize> = labels.iter().map(|l| l.chars().count() + 1).collect();
    let prefix = " Filter (F2 / Alt+←→): ";
    let current = options.iter().position(|o| *o == picker.filter).unwrap_or(0);
    let room = (top_rows[0].width as usize).saturating_sub(prefix.chars().count());
    let (start, end) = pill_window(&widths, current, room);

    let mut filter_spans = vec![Span::styled(prefix, Style::default().fg(th().dim))];
    if start > 0 {
        filter_spans.push(Span::styled("‹ ", Style::default().fg(th().accent)));
    }
    for (opt, label) in options.iter().zip(labels).take(end).skip(start) {
        let active = picker.filter == *opt;
        let style = if active {
            Style::default()
                .fg(th().ink_dark)
                .bg(th().accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(th().dim)
        };
        filter_spans.push(Span::styled(label, style));
        filter_spans.push(Span::raw(" "));
    }
    if end < options.len() {
        filter_spans.push(Span::styled("›", Style::default().fg(th().accent)));
    }
    frame.render_widget(Paragraph::new(Line::from(filter_spans)), top_rows[0]);

    // Narrow screens keep every choice by naming just the keys.
    let (mode_head, view_head) = if top_rows[1].width < 96 {
        (" F3: ", " F4: ")
    } else {
        (" Mode (F3): ", " View (F4): ")
    };
    let mut mode_spans = vec![Span::styled(mode_head, Style::default().fg(th().dim))];
    for mode in [
        ContextMode::ChatOnly,
        ContextMode::FullTrace,
        ContextMode::FullHistory,
    ] {
        let active = picker.mode == mode;
        let style = if active {
            Style::default()
                .fg(th().ink_dark)
                .bg(th().ok)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(th().dim)
        };
        mode_spans.push(Span::styled(format!(" {} ", mode.label()), style));
        mode_spans.push(Span::raw(" "));
    }
    mode_spans.push(Span::styled(view_head, Style::default().fg(th().dim)));
    for (grouped, label) in [(true, " By project "), (false, " By time ")] {
        let style = if picker.grouped == grouped {
            Style::default()
                .fg(th().ink_dark)
                .bg(th().ok)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(th().dim)
        };
        mode_spans.push(Span::styled(label, style));
        mode_spans.push(Span::raw(" "));
    }
    // Sources arrive one by one, so the count and the spinner can both show.
    if loading_secs.is_none() || !picker.all_sessions.is_empty() {
        mode_spans.push(Span::styled(
            format!(" ({}/{})", picker.filtered.len(), picker.all_sessions.len()),
            Style::default().fg(th().dim),
        ));
    }
    if loading_secs.is_some() {
        mode_spans.push(Span::styled(
            format!(" {spinner} scanning…"),
            Style::default().fg(th().warn).add_modifier(Modifier::BOLD),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(mode_spans)), top_rows[1]);

    // Live search bar
    render_text_row(
        frame,
        top_rows[2],
        " Search",
        &picker.search,
        !picker.preview_focus,
        Some("(filter by title, id, or cwd)"),
    );

    // Split: left session list, right clean context preview
    let cols = Layout::horizontal([Constraint::Percentage(48), Constraint::Percentage(52)])
        .split(rows[1]);

    let mut list_title = " Recent Sessions ".to_string();
    // Names the project even when its heading has scrolled out of view.
    if picker.grouped
        && let Some(sess) = picker.selected_session()
    {
        list_title.push_str(&format!("· {} ", project_of(sess.cwd.as_deref()).name));
    }
    if loading_secs.is_some() {
        list_title.push_str(&format!("{spinner} "));
    }
    let list_block = panel_block(&list_title, !picker.preview_focus);
    let list_inner = list_block.inner(cols[0]);
    frame.render_widget(list_block, cols[0]);
    let preview_rect = cols[1];

    if list_inner.width > 0 && list_inner.height > 0 {
        let visible = list_inner.height as usize;
        picker.ensure_list_visible(visible);
        let width = list_inner.width as usize;

        let list_lines: Vec<Line> = if let Some(secs) = loading_secs
            && picker.filtered.is_empty()
        {
            session_scan_placeholder(spinner, secs, app.tick, width)
        } else if picker.filtered.is_empty() {
            vec![Line::from(Span::styled(
                " No local IDE sessions found. Press Ctrl+R to refresh or ←/→ to change filter.",
                Style::default().fg(th().dim),
            ))]
        } else {
            // Without headings each row names its project, in a column as wide as the longest.
            let names: Vec<String> = if picker.grouped {
                Vec::new()
            } else {
                picker
                    .filtered
                    .iter()
                    .map(|&i| {
                        let project = project_of(picker.all_sessions[i].cwd.as_deref());
                        if project.key.is_empty() { "-".to_string() } else { project.name }
                    })
                    .collect()
            };
            let name_w = names.iter().map(|n| n.chars().count()).max().unwrap_or(0).min(14);
            picker
                .list_rows()
                .iter()
                .skip(picker.list_scroll)
                .take(visible)
                .filter_map(|row| {
                    let row_i = match row {
                        ListRow::Project { label, count } => {
                            return Some(project_heading(label, *count, width));
                        }
                        ListRow::Session(row_i) => *row_i,
                    };
                    let s = picker.all_sessions.get(*picker.filtered.get(row_i)?)?;
                    let selected = row_i == picker.selected;
                    let prefix = if selected { "▸ " } else { "  " };
                    let age = format_relative_age(s.modified_unix);
                    let raw_kb = format_size_kb(s.size_bytes);
                    let tag = s.ide.tag();
                    // The project column takes the place of the session id.
                    let (who, who_fg) = match names.get(row_i) {
                        Some(name) => (
                            format!("{:<name_w$}", truncate_end(name, name_w)),
                            th().accent_alt,
                        ),
                        None => (s.short_id.clone(), th().text),
                    };
                    let meta = format!("{prefix}[{tag}] {who} {:>7} {:>8}  ", age, raw_kb);
                    let title_w = width.saturating_sub(meta.chars().count());
                    let title = truncate_end(&s.title, title_w);
                    let row_bg = if selected {
                        Style::default().bg(th().select_bg)
                    } else {
                        Style::default()
                    };
                    let tag_fg = match s.ide {
                        IdeKind::Antigravity => th().accent_cyan,
                        IdeKind::Claude => th().warn,
                        IdeKind::Codex => th().ok,
                        IdeKind::Freemux => th().accent_alt,
                        _ => th().accent,
                    };
                    Some(Line::from(vec![
                        Span::styled(prefix, row_bg.fg(th().accent)),
                        Span::styled(format!("[{tag}] "), row_bg.fg(tag_fg).add_modifier(Modifier::BOLD)),
                        Span::styled(format!("{who} "), row_bg.fg(who_fg)),
                        Span::styled(format!("{age:>7} "), row_bg.fg(th().dim)),
                        Span::styled(format!("{raw_kb:>8}  "), row_bg.fg(th().accent_cyan)),
                        Span::styled(
                            title,
                            if selected {
                                row_bg.fg(th().text).add_modifier(Modifier::BOLD)
                            } else {
                                row_bg.fg(th().text_muted)
                            },
                        ),
                    ]))
                })
                .collect()
        };
        frame.render_widget(Paragraph::new(list_lines), list_inner);
    }

    // Right: clean extracted context preview
    let mut scroll = picker.preview_scroll;
    let preview_lines: Vec<Line> = picker
        .preview_text
        .lines()
        .map(|l| {
            let style = if l.starts_with("## ") && l.ends_with(". User") {
                Style::default().fg(th().accent).add_modifier(Modifier::BOLD)
            } else if l.starts_with("## ") && l.ends_with(". Assistant") {
                Style::default().fg(th().ok).add_modifier(Modifier::BOLD)
            } else if l.starts_with("## ") && (l.ends_with(". Tool") || l.ends_with(". Tool Output")) {
                Style::default().fg(th().warn).add_modifier(Modifier::BOLD)
            } else if l.starts_with("# ") {
                Style::default().fg(th().text).add_modifier(Modifier::BOLD)
            } else if l.starts_with("- ") || l == "---" || l.starts_with("_(") {
                Style::default().fg(th().dim)
            } else {
                Style::default().fg(th().text_muted)
            };
            Line::from(Span::styled(l.to_string(), style))
        })
        .collect();
    let export_bytes = picker.preview_bytes;
    let preview_title = match picker.selected_session() {
        Some(sess) => format!(
            " Preview · {} · {} ({}) · raw {} (F3/Enter) ",
            picker.mode.label(),
            format_size_kb(export_bytes),
            format_approx_tokens(export_bytes),
            format_size_kb(sess.size_bytes),
        ),
        None => format!(" Preview · {} (F3 switch · Enter attach) ", picker.mode.label()),
    };
    let preview_inner = render_scrollable(
        frame,
        cols[1],
        preview_title,
        preview_lines,
        &mut scroll,
        picker.preview_focus,
    );
    picker.preview_scroll = scroll;
    app.hits.session_list = Some(list_inner);
    app.hits.session_preview = Some(preview_rect);
    register_selectable(app, preview_inner);
}

// ----- Backends -------------------------------------------------------------

fn draw_backends(frame: &mut Frame, area: Rect, app: &mut App) {
    let show_hero = area.height >= 21 && area.width >= 64;
    // The quota rows make Detail taller; give it that room only when every backend row
    // (plus header and borders) still fits, otherwise fall back to the compact panel.
    let hero_h: u16 = if show_hero { 6 } else { 0 };
    let list_needed = app.backends.len() as u16 + 3;
    let detail_h: u16 = if area.height >= hero_h + list_needed + 12 { 12 } else { 8 };
    let (list_area, detail_area) = if show_hero {
        let rows = Layout::vertical([
            Constraint::Length(6),
            Constraint::Min(8),
            Constraint::Length(detail_h),
        ])
        .split(area);
        draw_logo_hero(frame, rows[0], app);
        (rows[1], rows[2])
    } else {
        let rows =
            Layout::vertical([Constraint::Min(8), Constraint::Length(detail_h)]).split(area);
        (rows[0], rows[1])
    };

    let mut block = panel_block(" Backends ", true);
    let inner = block.inner(list_area);

    let width = inner.width as usize;
    let mut lines = vec![Line::from(Span::styled(
        format!(
            "  {:<11}{:<9}{:<22}{:<24}{}",
            "BACKEND", "STATUS", "QUOTA", "RESOLUTION", "COMMAND"
        ),
        Style::default().fg(th().text_muted).add_modifier(Modifier::BOLD),
    ))];

    let now = crate::quota::now_unix();
    for (i, b) in app.backends.iter().enumerate() {
        let selected = i == app.backend_sel;
        let status = if b.available { "ready" } else { "missing" };
        let status_color = if b.available { th().ok } else { th().err };
        let resolution = b
            .resolution_kind
            .map(|r| format!("{r:?}"))
            .unwrap_or_else(|| "-".to_string());
        let command = match (&b.program, b.prefix_args.is_empty()) {
            (Some(p), true) => p.clone(),
            (Some(p), false) => format!("{p} {}", b.prefix_args.join(" ")),
            (None, _) => "-".to_string(),
        };
        let (quota_text, quota_fg) = match &b.quota {
            Some(q) => (crate::quota::display::cell(q, now), quota_color(crate::quota::effective_level(q, now))),
            None if b.available => ("…".to_string(), th().dim),
            None => ("-".to_string(), th().dim),
        };
        let cmd_width = width.saturating_sub(1 + 2 + 11 + 9 + 22 + 24 + 1);
        lines.push(
            Line::from(vec![
                Span::styled(
                    format!(" {} ", if b.available { "●" } else { "○" }),
                    Style::default().fg(status_color),
                ),
                Span::styled(
                    format!("{:<11}", b.backend.as_str()),
                    Style::default()
                        .fg(if selected { th().text } else { th().text_muted })
                        .add_modifier(bold_if(selected)),
                ),
                Span::styled(
                    format!("{:<9}", status),
                    Style::default().fg(status_color),
                ),
                Span::styled(
                    format!("{:<22}", truncate_end(&quota_text, 21)),
                    Style::default().fg(quota_fg),
                ),
                Span::styled(
                    format!("{:<24}", resolution),
                    Style::default().fg(th().dim),
                ),
                Span::styled(truncate_end(&command, cmd_width), Style::default().fg(th().dim)),
            ])
            .style(row_style(selected)),
        );
    }

    // Keep the header fixed and scroll the rows so the selection stays visible.
    let visible = (inner.height as usize).saturating_sub(1).max(1);
    let total = lines.len() - 1;
    let offset = (app.backend_sel + 1).saturating_sub(visible).min(total.saturating_sub(visible));
    let above = offset;
    let below = total.saturating_sub(offset + visible);
    if above > 0 || below > 0 {
        let mut parts = Vec::new();
        if above > 0 {
            parts.push(format!("↑ {above} more"));
        }
        if below > 0 {
            parts.push(format!("↓ {below} more"));
        }
        block = block.title_bottom(Line::from(Span::styled(
            format!(" {} ", parts.join(" · ")),
            Style::default().fg(th().text_muted),
        )));
    }
    let header = lines.remove(0);
    let mut shown = vec![header];
    shown.extend(lines.into_iter().skip(offset).take(visible));
    frame.render_widget(block, list_area);
    frame.render_widget(Paragraph::new(shown), inner);
    register_selectable(app, inner);

    let detail = backend_detail_lines(app);
    let mut scroll = 0usize;
    let detail_inner =
        render_scrollable(frame, detail_area, " Detail ".to_string(), detail, &mut scroll, false);
    register_selectable(app, detail_inner);
}

fn draw_logo_hero(frame: &mut Frame, area: Rect, app: &App) {
    let mut lines = render_freemux_logo(th().bg_canvas);
    // Sit the octopus left of the centred logo when there is room.
    let logo_w = lines.first().map_or(0, |l| l.width()) as u16;
    let margin = area.width.saturating_sub(logo_w) / 2;
    let portrait_x = (margin >= mascot::WIDTH + 3).then(|| area.x + margin - mascot::WIDTH - 3);
    let ready = app.backends.iter().filter(|b| b.available).count();
    let total = app.backends.len();
    lines.push(Line::from(""));
    let limited = app
        .backends
        .iter()
        .filter(|b| {
            b.quota.as_ref().is_some_and(|q| {
                crate::quota::effective_level(q, crate::quota::now_unix()) == crate::quota::QuotaLevel::Exhausted
            })
        })
        .count();
    let mut spans = vec![
        Span::styled(
            "Save premium IDE credits",
            Style::default().fg(th().text).add_modifier(Modifier::BOLD),
        ),
        Span::styled("  ·  ", Style::default().fg(th().dim)),
        Span::styled(
            format!("● {ready}/{total} CLIs ready"),
            Style::default().fg(th().ok).add_modifier(Modifier::BOLD),
        ),
    ];
    if limited > 0 {
        spans.push(Span::styled("  ·  ", Style::default().fg(th().dim)));
        spans.push(Span::styled(
            format!("● {limited} limited"),
            Style::default().fg(th().err).add_modifier(Modifier::BOLD),
        ));
    }
    spans.push(Span::styled("  ·  ", Style::default().fg(th().dim)));
    spans.push(Span::styled("Ctrl+G ", Style::default().fg(th().accent_alt).add_modifier(Modifier::BOLD)));
    spans.push(Span::styled("shared IDE memory", Style::default().fg(th().text_muted)));
    lines.push(Line::from(spans));
    frame.render_widget(
        Paragraph::new(lines)
            .alignment(Alignment::Center)
            .style(Style::default().bg(th().bg_canvas)),
        area,
    );
    if let Some(x) = portrait_x {
        mascot::draw_portrait(frame.buffer_mut(), x, area.y, mascot_palette());
    }
}

fn backend_detail_lines(app: &App) -> Vec<Line<'static>> {
    let Some(b) = app.backends.get(app.backend_sel) else {
        return Vec::new();
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                format!("{} ", b.backend),
                Style::default().fg(th().accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if b.available { "ready" } else { "missing" },
                Style::default().fg(if b.available { th().ok } else { th().err }),
            ),
        ]),
        kv("resolution", b.resolution_kind.map(|r| format!("{r:?}")).unwrap_or_else(|| "-".to_string())),
        kv("program", b.program.clone().unwrap_or_else(|| "-".to_string())),
        kv(
            "prefix args",
            if b.prefix_args.is_empty() {
                "-".to_string()
            } else {
                b.prefix_args.join(" ")
            },
        ),
    ];
    if let Some(q) = &b.quota {
        let rows = crate::quota::display::detail(q, crate::quota::now_unix());
        for (offset, (k, v)) in rows.into_iter().enumerate() {
            lines.insert(1 + offset, kv(&k, v));
        }
    }
    if let Some(target) = app
        .skill_targets
        .iter()
        .find(|t| t.target == SkillTargetKind::from_backend(b.backend))
    {
        lines.push(kv(
            "skill",
            format!(
                "{} (press s) · {}",
                target.status.as_str(),
                target.skill_path.display()
            ),
        ));
    }
    if !b.available {
        lines.push(Line::from(Span::styled(
            format!("'{}' was not found on PATH.", b.backend),
            Style::default().fg(th().warn),
        )));
    }
    lines
}

/// Greedy word wrap to `width` columns (long words are split).
fn wrap_words(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for para in text.lines() {
        let mut line = String::new();
        let mut len = 0usize;
        for word in para.split_whitespace() {
            let mut chars: Vec<char> = word.chars().collect();
            while chars.len() > width {
                if len > 0 {
                    out.push(std::mem::take(&mut line));
                    len = 0;
                }
                out.push(chars.drain(..width).collect());
            }
            let wlen = chars.len();
            if len > 0 && len + 1 + wlen > width {
                out.push(std::mem::take(&mut line));
                len = 0;
            }
            if len > 0 {
                line.push(' ');
                len += 1;
            }
            line.extend(chars);
            len += wlen;
        }
        out.push(line);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// Question panel docked at the bottom of the body, styled after OpenCode's own.
fn draw_question_panel(frame: &mut Frame, area: Rect, app: &App) {
    use super::question::CUSTOM_LABEL;

    let Some(p) = app.question.as_ref() else {
        return;
    };
    if area.width < 24 || area.height < 7 {
        return;
    }
    let t = th();
    // Thick left bar, 2 cols padding left, 1 right.
    let text_w = area.width.saturating_sub(1 + 3) as usize;
    let bold = Modifier::BOLD;
    let mut lines: Vec<Line> = Vec::new();
    let mut focus = 0usize;

    let pending = app.question_backlog();
    let mut title = vec![Span::styled(
        format!("? {} is asking", p.backend),
        Style::default().fg(t.warn).add_modifier(bold),
    )];
    if pending > 0 {
        title.push(Span::styled(
            format!("  (+{pending} more waiting)"),
            Style::default().fg(t.dim),
        ));
    }
    lines.push(Line::from(title));
    lines.push(Line::raw(""));

    if !p.single() {
        let mut spans = Vec::new();
        let tab_span = |name: String, active: bool, done: bool| {
            let style = if active {
                Style::default().fg(t.ink_dark).bg(t.accent).add_modifier(bold)
            } else if done {
                Style::default().fg(t.ok)
            } else {
                Style::default().fg(t.text_muted)
            };
            Span::styled(format!(" {name} "), style)
        };
        for (i, q) in p.questions.iter().enumerate() {
            let name = if q.header.trim().is_empty() {
                format!("Q{}", i + 1)
            } else {
                q.header.trim().to_string()
            };
            spans.push(tab_span(name, i == p.tab, !p.answers[i].is_empty()));
            spans.push(Span::raw(" "));
        }
        spans.push(tab_span("Confirm".to_string(), p.on_confirm(), false));
        lines.push(Line::from(spans));
        lines.push(Line::raw(""));
    }

    if p.on_confirm() {
        lines.push(Line::styled("Review your answers", Style::default().fg(t.text).add_modifier(bold)));
        lines.push(Line::raw(""));
        for (i, q) in p.questions.iter().enumerate() {
            let label = if q.header.trim().is_empty() { q.question.trim() } else { q.header.trim() };
            let answer = &p.answers[i];
            let (value, style) = if answer.is_empty() {
                ("(unanswered)".to_string(), Style::default().fg(t.dim))
            } else {
                (answer.join(", "), Style::default().fg(t.ok))
            };
            lines.push(Line::from(vec![
                Span::styled(format!("{label}: "), Style::default().fg(t.text_muted)),
                Span::styled(truncate_end(&value, text_w.saturating_sub(label.chars().count() + 2)), style),
            ]));
        }
    } else if let Some(q) = p.current() {
        for row in wrap_words(&q.question, text_w) {
            lines.push(Line::styled(row, Style::default().fg(t.text).add_modifier(bold)));
        }
        if q.multiple {
            lines.push(Line::styled("(select all that apply)", Style::default().fg(t.dim)));
        }
        lines.push(Line::raw(""));

        let row = |n: usize, label: &str, selected: bool, picked: bool| -> Line<'static> {
            let marker = if q.multiple {
                if picked { "[x] " } else { "[ ] " }
            } else if picked {
                "✓ "
            } else {
                ""
            };
            let base = if selected {
                Style::default().bg(t.select_bg)
            } else {
                Style::default()
            };
            let fg = if selected {
                t.accent_cyan
            } else if picked {
                t.ok
            } else {
                t.text
            };
            let num = format!("{n}. ");
            let avail = text_w.saturating_sub(num.chars().count() + marker.chars().count());
            Line::from(vec![
                Span::styled(num, base.fg(if selected { t.accent_cyan } else { t.text_muted })),
                Span::styled(marker.to_string(), base.fg(if picked { t.ok } else { t.text_muted })),
                Span::styled(truncate_end(label, avail), base.fg(fg).add_modifier(bold_if(selected))),
            ])
        };

        for (i, opt) in q.options.iter().enumerate() {
            let selected = i == p.selected;
            if selected {
                focus = lines.len();
            }
            lines.push(row(i + 1, &opt.label, selected, p.is_picked(p.tab, &opt.label)));
            let desc = opt.description.trim();
            if !desc.is_empty() && desc != opt.label.trim() {
                for d in wrap_words(desc, text_w.saturating_sub(3)) {
                    lines.push(Line::styled(format!("   {d}"), Style::default().fg(t.dim)));
                }
            }
        }
        if q.custom {
            let idx = q.options.len();
            let selected = idx == p.selected;
            if selected {
                focus = lines.len();
            }
            let saved = &p.custom[p.tab];
            let picked = !saved.is_empty() && p.is_picked(p.tab, saved);
            lines.push(row(idx + 1, CUSTOM_LABEL, selected, picked));
            if p.editing {
                focus = lines.len();
                let cursor = if (app.tick / 4) % 2 == 0 { "█" } else { " " };
                let shown: String = {
                    let chars: Vec<char> = p.input.chars().collect();
                    let keep = text_w.saturating_sub(6);
                    chars[chars.len().saturating_sub(keep)..].iter().collect()
                };
                lines.push(Line::from(vec![
                    Span::styled("   › ", Style::default().fg(t.accent)),
                    Span::styled(shown, Style::default().fg(t.text)),
                    Span::styled(cursor, Style::default().fg(t.accent)),
                ]));
            } else if !saved.is_empty() {
                lines.push(Line::styled(
                    format!("   {}", truncate_end(saved, text_w.saturating_sub(3))),
                    Style::default().fg(t.dim),
                ));
            }
        }
    }

    lines.push(Line::raw(""));
    let mut hint = Vec::new();
    for (i, piece) in p.hint().split("   ").enumerate() {
        if i > 0 {
            hint.push(Span::raw("  "));
        }
        let (key, desc) = piece.split_once(' ').unwrap_or((piece, ""));
        hint.push(Span::styled(key.to_string(), Style::default().fg(t.text).add_modifier(bold)));
        hint.push(Span::styled(format!(" {desc}"), Style::default().fg(t.dim)));
    }
    lines.push(Line::from(hint));

    let max_h = area.height.saturating_sub(1);
    let height = (lines.len() as u16 + 2).min(max_h);
    let rect = Rect {
        x: area.x,
        y: area.y + area.height - height,
        width: area.width,
        height,
    };
    let visible = height.saturating_sub(2) as usize;
    let offset = if lines.len() > visible && focus >= visible.saturating_sub(2) {
        (focus + 3).saturating_sub(visible).min(lines.len() - visible)
    } else {
        0
    };

    let block = Block::default()
        .borders(Borders::LEFT)
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(t.accent))
        .style(Style::default().bg(t.bg_elevated).fg(t.text))
        .padding(Padding::new(2, 1, 1, 1));
    frame.render_widget(Clear, rect);
    frame.render_widget(
        Paragraph::new(lines).block(block).scroll((offset as u16, 0)),
        rect,
    );
}

fn draw_theme_modal(frame: &mut Frame, area: Rect, app: &mut App) {
    let Some(modal) = app.theme_modal.as_mut() else {
        return;
    };
    let preview_kind = ThemeKind::ALL
        .get(modal.selected)
        .copied()
        .unwrap_or(app.theme);
    let saved_original = modal.original;

    let outer = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(th().border_focus))
        .style(Style::default().bg(th().bg_canvas))
        .title(Span::styled(
            format!(
                " Theme Picker ({} themes) — Live Preview (Enter save · Esc revert) ",
                ThemeKind::ALL.len()
            ),
            Style::default()
                .fg(th().accent)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = outer.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(outer, area);
    if inner.width < 12 || inner.height < 6 {
        return;
    }

    let cols = Layout::horizontal([Constraint::Percentage(52), Constraint::Percentage(48)])
        .split(inner);

    let list_block = panel_block(
        &format!(
            " All Themes ({}/{}) ",
            modal.selected + 1,
            ThemeKind::ALL.len()
        ),
        true,
    );
    let list_inner = list_block.inner(cols[0]);
    frame.render_widget(list_block, cols[0]);
    app.hits.theme_list = Some(list_inner);

    if list_inner.width > 4 && list_inner.height > 0 {
        let visible = list_inner.height as usize;
        if modal.selected < modal.list_scroll {
            modal.list_scroll = modal.selected;
        } else if modal.selected >= modal.list_scroll + visible {
            modal.list_scroll = modal.selected + 1 - visible;
        }
        let w = list_inner.width as usize;
        let list_lines: Vec<Line> = ThemeKind::ALL
            .iter()
            .enumerate()
            .skip(modal.list_scroll)
            .take(visible)
            .map(|(i, &kind)| {
                let p = kind.palette();
                let selected = i == modal.selected;
                let saved_tag = if kind == saved_original { " ✓" } else { "  " };
                let pointer = if selected { "▸ " } else { "  " };
                let bg_style = if selected {
                    Style::default().bg(th().select_bg)
                } else {
                    Style::default().bg(th().bg_canvas)
                };
                let prefix_len = 2 + 2 + 8 + 1 + 19 + 1;
                let tag_w = w.saturating_sub(prefix_len);
                Line::from(vec![
                    Span::styled(pointer, bg_style.fg(th().accent).add_modifier(Modifier::BOLD)),
                    Span::styled(saved_tag, bg_style.fg(th().ok).add_modifier(Modifier::BOLD)),
                    Span::styled("██", bg_style.fg(p.accent)),
                    Span::styled("██", bg_style.fg(p.accent_alt)),
                    Span::styled("██", bg_style.fg(p.ok)),
                    Span::styled("██ ", bg_style.fg(p.warn)),
                    Span::styled(
                        format!("{:<19}", kind.display_name()),
                        bg_style
                            .fg(if selected { th().text } else { th().text_muted })
                            .add_modifier(bold_if(selected)),
                    ),
                    Span::styled(
                        truncate_end(kind.tagline(), tag_w),
                        bg_style.fg(th().dim),
                    ),
                ])
            })
            .collect();
        frame.render_widget(Paragraph::new(list_lines), list_inner);
    }

    let preview_block = panel_block(
        &format!(" Live Preview · {} ", preview_kind.display_name()),
        false,
    );
    let preview_inner = preview_block.inner(cols[1]);
    frame.render_widget(preview_block, cols[1]);
    if preview_inner.width > 4 && preview_inner.height > 2 {
        let mut plines = Vec::new();
        plines.push(Line::from(""));
        plines.extend(render_freemux_logo(th().bg_canvas));
        plines.push(Line::from(""));
        plines.push(Line::from(vec![
            Span::styled(
                format!(" {} ", preview_kind.display_name()),
                Style::default()
                    .fg(th().ink_dark)
                    .bg(th().accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  ", Style::default()),
            Span::styled(preview_kind.tagline(), Style::default().fg(th().text_muted)),
        ]));
        plines.push(Line::from(""));
        plines.push(Line::from(vec![
            Span::styled(" Palette  ", Style::default().fg(th().dim)),
            Span::styled(" ██ ", Style::default().fg(th().accent)),
            Span::styled("Accent ", Style::default().fg(th().text_muted)),
            Span::styled(" ██ ", Style::default().fg(th().accent_alt)),
            Span::styled("Alt ", Style::default().fg(th().text_muted)),
            Span::styled(" ██ ", Style::default().fg(th().accent_cyan)),
            Span::styled("Cyan ", Style::default().fg(th().text_muted)),
            Span::styled(" ██ ", Style::default().fg(th().ok)),
            Span::styled("Ok ", Style::default().fg(th().text_muted)),
            Span::styled(" ██ ", Style::default().fg(th().warn)),
            Span::styled("Warn ", Style::default().fg(th().text_muted)),
            Span::styled(" ██ ", Style::default().fg(th().err)),
            Span::styled("Err", Style::default().fg(th().text_muted)),
        ]));
        plines.push(Line::from(""));
        plines.push(Line::from(vec![
            Span::styled(" ▶ ", Style::default().fg(th().accent).add_modifier(Modifier::BOLD)),
            Span::styled("opencode · deepseek  ", Style::default().fg(th().text)),
            Span::styled("✓ ready", Style::default().fg(th().ok)),
        ]));
        plines.push(Line::from(Span::styled(
            "   ∴ thinking: inspecting pipeline & diff cleanly…",
            Style::default().fg(th().dim).add_modifier(Modifier::ITALIC),
        )));
        plines.push(Line::from(Span::styled(
            "   tool: read [completed] src/tui/theme.rs",
            Style::default().fg(th().warn),
        )));
        plines.push(Line::from(""));
        plines.push(Line::from(vec![
            Span::styled(" Enter ", Style::default().fg(th().ink_dark).bg(th().ok).add_modifier(Modifier::BOLD)),
            Span::styled(" apply & save   ", Style::default().fg(th().text_muted)),
            Span::styled(" Esc ", Style::default().fg(th().ink_dark).bg(th().accent_alt).add_modifier(Modifier::BOLD)),
            Span::styled(" cancel & revert", Style::default().fg(th().text_muted)),
        ]));
        frame.render_widget(Paragraph::new(plines), preview_inner);
    }
}

fn draw_skill_modal(frame: &mut Frame, area: Rect, app: &mut App) {
    let Some(modal) = app.skill_modal.as_mut() else {
        return;
    };

    let outer = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(th().border_focus))
        .style(Style::default().bg(th().bg_canvas))
        .title(Span::styled(
            " freemux Skill Manager — Install SKILL.md to CLIs & IDEs ",
            Style::default()
                .fg(th().accent)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = outer.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(outer, area);
    if inner.width < 12 || inner.height < 6 {
        return;
    }

    let installed_n = modal
        .targets
        .iter()
        .filter(|t| t.status == SkillInstallStatus::Installed)
        .count();
    let detected_n = modal.targets.iter().filter(|t| t.detected).count();

    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(5),
    ])
    .split(inner);

    let bar = Line::from(vec![
        Span::styled(" Status: ", Style::default().fg(th().dim)),
        Span::styled(
            format!("{installed_n}/{} installed", modal.targets.len()),
            Style::default().fg(th().ok).add_modifier(Modifier::BOLD),
        ),
        Span::styled("  ·  ", Style::default().fg(th().dim)),
        Span::styled(
            format!("{detected_n} detected on this machine"),
            Style::default().fg(th().text_muted),
        ),
        Span::styled("  ·  ", Style::default().fg(th().dim)),
        Span::styled("Enter/i", Style::default().fg(th().accent).add_modifier(Modifier::BOLD)),
        Span::styled(" install  ", Style::default().fg(th().dim)),
        Span::styled("a", Style::default().fg(th().accent).add_modifier(Modifier::BOLD)),
        Span::styled(" install all detected  ", Style::default().fg(th().dim)),
        Span::styled("x", Style::default().fg(th().warn).add_modifier(Modifier::BOLD)),
        Span::styled(" remove", Style::default().fg(th().dim)),
    ]);
    frame.render_widget(Paragraph::new(bar), rows[0]);

    let cols = Layout::horizontal([Constraint::Percentage(54), Constraint::Percentage(46)])
        .split(rows[1]);

    let list_block = panel_block(" Targets ", !modal.preview_focus);
    let list_inner = list_block.inner(cols[0]);
    frame.render_widget(list_block, cols[0]);
    app.hits.skill_list = Some(list_inner);

    if list_inner.width > 4 && list_inner.height > 1 {
        let w = list_inner.width as usize;
        let path_w = w.saturating_sub(3 + 18 + 10 + 15);
        let mut tlines = vec![Line::from(Span::styled(
            format!("  {:<18}{:<10}{:<15}{}", "TARGET", "ENV", "SKILL", "PATH"),
            Style::default()
                .fg(th().text_muted)
                .add_modifier(Modifier::BOLD),
        ))];

        for (i, t) in modal.targets.iter().enumerate() {
            if tlines.len() >= list_inner.height as usize {
                break;
            }
            let selected = i == modal.selected;
            let (dot, st_color) = match t.status {
                SkillInstallStatus::Installed => ("●", th().ok),
                SkillInstallStatus::Outdated => ("▲", th().warn),
                SkillInstallStatus::NotInstalled => ("○", th().dim),
            };
            let env_str = if t.detected { "detected" } else { "-" };
            let path_str = t.skill_path.to_string_lossy();
            tlines.push(
                Line::from(vec![
                    Span::styled(format!(" {dot} "), Style::default().fg(st_color)),
                    Span::styled(
                        format!("{:<18}", t.label),
                        Style::default()
                            .fg(if selected { th().text } else { th().text_muted })
                            .add_modifier(bold_if(selected)),
                    ),
                    Span::styled(
                        format!("{:<10}", env_str),
                        Style::default().fg(if t.detected { th().accent_cyan } else { th().dim }),
                    ),
                    Span::styled(
                        format!("{:<15}", t.status.as_str()),
                        Style::default().fg(st_color),
                    ),
                    Span::styled(
                        truncate_end(&path_str, path_w),
                        Style::default().fg(th().dim),
                    ),
                ])
                .style(row_style(selected)),
            );
        }
        frame.render_widget(Paragraph::new(tlines), list_inner);
    }

    let preview_lines: Vec<Line<'static>> = EMBEDDED_SKILL_MD
        .lines()
        .map(|l| Line::from(Span::styled(l.to_string(), Style::default().fg(th().text_muted))))
        .collect();
    app.hits.skill_preview = Some(cols[1]);
    let preview_inner = render_scrollable(
        frame,
        cols[1],
        " SKILL.md Preview (Tab/PgDn) ".to_string(),
        preview_lines,
        &mut modal.preview_scroll,
        modal.preview_focus,
    );
    register_selectable(app, preview_inner);
}

// ----- Roles ----------------------------------------------------------------

fn draw_roles(frame: &mut Frame, area: Rect, app: &mut App) {
    let cols = Layout::horizontal([Constraint::Length(32), Constraint::Min(20)]).split(area);
    app.hits.roles_detail = Some(cols[1]);

    let block = panel_block(" Roles ", !app.roles_detail_focus);
    let inner = block.inner(cols[0]);
    frame.render_widget(block, cols[0]);

    let height = inner.height as usize;
    let mut lines = Vec::new();
    if app.roles.is_empty() {
        lines.push(Line::from(Span::styled(
            " (none configured)",
            Style::default().fg(th().dim),
        )));
    }
    for (i, (name, role)) in app.roles.iter().enumerate() {
        let selected = i == app.role_sel;
        lines.push(
            Line::from(vec![
                Span::styled(
                    format!(" {:<17}", truncate_end(name, 16)),
                    Style::default().add_modifier(bold_if(selected)),
                ),
                Span::styled(role.backend.to_string(), Style::default().fg(th().dim)),
            ])
            .style(row_style(selected)),
        );
    }
    let start = if height > 0 && app.role_sel >= height {
        app.role_sel + 1 - height
    } else {
        0
    };
    let visible: Vec<Line> = lines.into_iter().skip(start).take(height).collect();
    frame.render_widget(Paragraph::new(visible), inner);

    let detail = role_detail_lines(app);
    let mut scroll = app.roles_detail_scroll;
    let detail_inner = render_scrollable(
        frame,
        cols[1],
        " Role detail ".to_string(),
        detail,
        &mut scroll,
        app.roles_detail_focus,
    );
    register_selectable(app, detail_inner);
    app.roles_detail_scroll = scroll;
}

fn role_detail_lines(app: &App) -> Vec<Line<'static>> {
    let Some((name, role)) = app.roles.get(app.role_sel) else {
        return vec![
            Line::from(Span::styled(
                "No agent roles configured.",
                Style::default().fg(th().warn),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "Press t for built-in templates, i to import .md roles, or n to create one.",
                Style::default().fg(th().accent),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "Or add them to freemux.toml:",
                Style::default().fg(th().dim),
            )),
            Line::from(Span::styled(
                "[agents.reviewer]",
                Style::default().fg(th().accent),
            )),
            Line::from(Span::styled(
                "backend = \"opencode\"",
                Style::default().fg(th().accent),
            )),
            Line::from(Span::styled(
                "model = \"opencode/big-pickle\"",
                Style::default().fg(th().accent),
            )),
            Line::from(Span::styled(
                "prompt_file = \"agents/reviewer.md\"",
                Style::default().fg(th().accent),
            )),
        ];
    };

    let mut lines = vec![Line::from(Span::styled(
        name.clone(),
        Style::default().fg(th().accent).add_modifier(Modifier::BOLD),
    ))];
    if let Some(desc) = &role.description {
        lines.push(Line::from(Span::raw(desc.clone())));
    }
    lines.push(Line::from(""));
    lines.push(kv("backend", role.backend.to_string()));
    lines.push(kv(
        "model",
        role.model.clone().unwrap_or_else(|| "(default)".to_string()),
    ));
    lines.push(kv(
        "permission",
        role.permission
            .map(|p| p.to_string())
            .unwrap_or_else(|| format!("(default: {})", app.cfg.defaults.permission)),
    ));
    lines.push(kv(
        "timeout",
        role.timeout_sec
            .map(|t| format!("{t}s"))
            .unwrap_or_else(|| format!("(default: {}s)", app.cfg.defaults.timeout_sec)),
    ));
    lines.push(kv(
        "isolate_state",
        role.isolate_state
            .map(|b| b.to_string())
            .unwrap_or_else(|| format!("(default: {})", app.cfg.defaults.isolate_state)),
    ));
    if let Some(cli_agent) = &role.cli_agent {
        lines.push(kv("cli_agent", cli_agent.clone()));
    }
    if let Some(variant) = &role.variant {
        lines.push(kv("variant", variant.clone()));
    }
    if let Some(prompt_file) = &role.prompt_file {
        lines.push(kv("prompt_file", prompt_file.display().to_string()));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "system prompt",
        Style::default().fg(th().accent).add_modifier(Modifier::BOLD),
    )));
    match app.cfg.resolve_role_prompt(role) {
        Ok(Some(prompt)) => {
            for line in prompt.lines() {
                lines.push(Line::from(Span::raw(line.to_string())));
            }
        }
        Ok(None) => lines.push(Line::from(Span::styled(
            "(none)",
            Style::default().fg(th().dim),
        ))),
        Err(e) => lines.push(Line::from(Span::styled(
            format!("failed to load prompt: {e}"),
            Style::default().fg(th().err),
        ))),
    }
    lines
}

fn draw_role_editor(frame: &mut Frame, area: Rect, app: &mut App) {
    let Some(draft) = app.role_draft.as_mut() else {
        return;
    };

    let title = match &draft.original {
        Some(name) => format!(" Edit role: {name} "),
        None => " New role ".to_string(),
    };
    let block = panel_block(&title, true);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let field_count = RoleField::ALL.len();
    let mut constraints = vec![Constraint::Length(1); field_count - 1];
    constraints.push(Constraint::Min(3));
    let rows = Layout::vertical(constraints).split(inner);

    for (i, field) in RoleField::ALL.iter().enumerate() {
        if *field == RoleField::SystemPrompt {
            continue;
        }
        let row = rows[i];
        if row.height == 0 {
            continue;
        }
        let focused = draft.focus == *field;
        if field.is_selector() {
            let value = draft.selector_value(*field);
            render_selector_row(frame, row, field.label(), &value, focused);
        } else if let Some(input) = draft.text_field(*field) {
            let placeholder = match field {
                RoleField::Model => Some("(auto · CLI default)"),
                RoleField::CliAgent | RoleField::Variant | RoleField::PromptFile => {
                    Some("(optional)")
                }
                _ => None,
            };
            render_text_row(frame, row, field.label(), input, focused, placeholder);
        }
    }

    let prompt_area = rows[field_count - 1];
    let focused = draft.focus == RoleField::SystemPrompt;
    let selected_all = focused && draft.system_prompt.is_all_selected();
    let prompt_title = match (draft.system_prompt.line_count(), selected_all) {
        (1, false) => " System prompt ".to_string(),
        (n, false) => format!(" System prompt · {n} lines "),
        (1, true) => " System prompt · ALL SELECTED ".to_string(),
        (n, true) => format!(" System prompt · {n} lines · ALL SELECTED "),
    };
    let prompt_block = surface_block(&prompt_title, focused);
    let prompt_inner = prompt_block.inner(prompt_area);
    frame.render_widget(prompt_block, prompt_area);
    if prompt_inner.width == 0 || prompt_inner.height == 0 {
        return;
    }

    let height = prompt_inner.height as usize;
    let width = prompt_inner.width as usize;
    let (wrapped, cur_y, cur_x) = draft.system_prompt.wrapped_view(width, height);
    let text_style = if selected_all {
        Style::default().bg(th().accent).fg(th().ink_dark)
    } else {
        Style::default()
    };
    let lines: Vec<Line> = wrapped
        .into_iter()
        .map(|l| Line::from(Span::styled(l, text_style)))
        .collect();
    frame.render_widget(Paragraph::new(lines), prompt_inner);

    if focused {
        let cy = prompt_inner.y + cur_y as u16;
        let cx = prompt_inner.x + cur_x as u16;
        frame.set_cursor_position((cx, cy));
    }
}

fn draw_template_picker(frame: &mut Frame, area: Rect, app: &mut App) {
    app.hits.roles_detail = None;
    let Some(picker) = app.template_picker.as_mut() else {
        return;
    };

    let rows = Layout::vertical([Constraint::Length(3), Constraint::Min(4)]).split(area);

    // Top backend selector strip.
    let backend = picker.backend();
    let header_block = panel_block(" Built-in Role Templates ", true);
    let header_inner = header_block.inner(rows[0]);
    frame.render_widget(header_block, rows[0]);
    if header_inner.height > 0 {
        let line = Line::from(vec![
            Span::styled(" Target backend: ", Style::default().fg(th().dim)),
            Span::styled(
                format!("{backend}"),
                Style::default().fg(th().accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ◂ ▸   ", Style::default().fg(th().accent)),
            Span::styled(
                "(a: add immediately · Enter: customize in editor)",
                Style::default().fg(th().dim),
            ),
        ]);
        frame.render_widget(Paragraph::new(line), header_inner);
    }

    let cols = Layout::horizontal([Constraint::Length(34), Constraint::Min(20)]).split(rows[1]);
    let list_block = panel_block(
        &format!(" Templates ({}) ", picker.templates.len()),
        !picker.detail_focus,
    );
    let list_inner = list_block.inner(cols[0]);
    frame.render_widget(list_block, cols[0]);

    let height = list_inner.height as usize;
    let lines: Vec<Line> = picker
        .templates
        .iter()
        .enumerate()
        .map(|(i, tpl)| {
            let selected = i == picker.selected;
            let exists = app.cfg.agents.contains_key(tpl.name);
            let mut spans = vec![
                Span::styled(
                    format!(" {:<19}", truncate_end(tpl.name, 18)),
                    Style::default().add_modifier(bold_if(selected)),
                ),
                Span::styled(
                    format!("{}", tpl.permission),
                    Style::default().fg(if matches!(
                        tpl.permission,
                        crate::backends::PermissionMode::ReadOnly
                    ) {
                        th().ok
                    } else {
                        th().warn
                    }),
                ),
            ];
            if exists {
                spans.push(Span::styled(" *", Style::default().fg(th().dim)));
            }
            Line::from(spans).style(row_style(selected))
        })
        .collect();
    let start = if height > 0 && picker.selected >= height {
        picker.selected + 1 - height
    } else {
        0
    };
    let visible: Vec<Line> = lines.into_iter().skip(start).take(height).collect();
    frame.render_widget(Paragraph::new(visible), list_inner);

    let mut preview = Vec::new();
    if let Some(tpl) = picker.templates.get(picker.selected) {
        preview.push(Line::from(Span::styled(
            tpl.name.to_string(),
            Style::default().fg(th().accent).add_modifier(Modifier::BOLD),
        )));
        preview.push(Line::from(Span::raw(tpl.description.to_string())));
        preview.push(Line::from(""));
        preview.push(kv("backend", backend.to_string()));
        preview.push(kv("permission", tpl.permission.to_string()));
        if app.cfg.agents.contains_key(tpl.name) {
            preview.push(Line::from(Span::styled(
                format!(
                    "Note: '{}' already exists — adding will create a unique copy.",
                    tpl.name
                ),
                Style::default().fg(th().warn),
            )));
        }
        preview.push(Line::from(""));
        preview.push(Line::from(Span::styled(
            "System prompt preview:",
            Style::default().fg(th().dim),
        )));
        for line in tpl.system_prompt.lines() {
            preview.push(Line::from(Span::raw(line.to_string())));
        }
    }

    let mut scroll = picker.detail_scroll;
    let preview_inner = render_scrollable(
        frame,
        cols[1],
        " Template preview ".to_string(),
        preview,
        &mut scroll,
        picker.detail_focus,
    );
    picker.detail_scroll = scroll;
    register_selectable(app, preview_inner);
}

fn draw_import_modal(frame: &mut Frame, area: Rect, app: &mut App) {
    app.hits.roles_detail = None;
    let Some(modal) = app.import_modal.as_mut() else {
        return;
    };

    let rows = Layout::vertical([Constraint::Length(5), Constraint::Min(4)]).split(area);

    // Top controls: Path input + Default backend selector + optional error/hint line.
    let top_block = panel_block(
        " Import Roles from Markdown (.md file or folder) ",
        matches!(modal.focus, ImportFocus::Path | ImportFocus::Backend),
    );
    let top_inner = top_block.inner(rows[0]);
    frame.render_widget(top_block, rows[0]);

    if top_inner.height >= 3 {
        let top_rows = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(top_inner);

        render_text_row(
            frame,
            top_rows[0],
            "Path (.md/dir)",
            &modal.path,
            modal.focus == ImportFocus::Path,
            Some("(file.md or directory)"),
        );
        let backend_label = modal.backend().to_string();
        render_selector_row(
            frame,
            top_rows[1],
            "Default backend",
            &backend_label,
            modal.focus == ImportFocus::Backend,
        );

        let info_line = if let Some(err) = &modal.error {
            Line::from(Span::styled(
                truncate_end(err, top_rows[2].width as usize),
                Style::default().fg(th().err),
            ))
        } else {
            Line::from(Span::styled(
                "Paste/type a .md file or directory path and press Enter to scan.",
                Style::default().fg(th().dim),
            ))
        };
        frame.render_widget(Paragraph::new(info_line), top_rows[2]);
    }

    let cols = Layout::horizontal([Constraint::Length(34), Constraint::Min(20)]).split(rows[1]);
    let list_block = panel_block(
        &format!(" Discovered ({}) ", modal.candidates.len()),
        modal.focus == ImportFocus::List,
    );
    let list_inner = list_block.inner(cols[0]);
    frame.render_widget(list_block, cols[0]);

    let height = list_inner.height as usize;
    let mut list_lines = Vec::new();
    if modal.candidates.is_empty() {
        list_lines.push(Line::from(Span::styled(
            " (no files scanned yet)",
            Style::default().fg(th().dim),
        )));
    }
    for (i, cand) in modal.candidates.iter().enumerate() {
        let selected = i == modal.selected;
        let exists = app.cfg.agents.contains_key(&cand.name);
        let mut spans = vec![
            Span::styled(
                format!(" {:<18}", truncate_end(&cand.name, 17)),
                Style::default().add_modifier(bold_if(selected)),
            ),
            Span::styled(cand.role.backend.to_string(), Style::default().fg(th().dim)),
        ];
        if exists {
            spans.push(Span::styled(" *", Style::default().fg(th().warn)));
        }
        list_lines.push(Line::from(spans).style(row_style(selected)));
    }
    let start = if height > 0 && modal.selected >= height {
        modal.selected + 1 - height
    } else {
        0
    };
    let visible: Vec<Line> = list_lines.into_iter().skip(start).take(height).collect();
    frame.render_widget(Paragraph::new(visible), list_inner);

    let mut preview = Vec::new();
    if let Some(cand) = modal.candidates.get(modal.selected) {
        preview.push(Line::from(Span::styled(
            cand.name.clone(),
            Style::default().fg(th().accent).add_modifier(Modifier::BOLD),
        )));
        if let Some(desc) = &cand.role.description {
            preview.push(Line::from(Span::raw(desc.clone())));
        }
        preview.push(Line::from(""));
        preview.push(kv("source", cand.source_path.display().to_string()));
        preview.push(kv("backend", cand.role.backend.to_string()));
        preview.push(kv(
            "model",
            cand.role
                .model
                .clone()
                .unwrap_or_else(|| "(default)".to_string()),
        ));
        preview.push(kv(
            "permission",
            cand.role
                .permission
                .map(|p| p.to_string())
                .unwrap_or_else(|| "(default)".to_string()),
        ));
        if app.cfg.agents.contains_key(&cand.name) {
            preview.push(Line::from(Span::styled(
                format!(
                    "Note: '{}' already exists — importing will create a unique copy.",
                    cand.name
                ),
                Style::default().fg(th().warn),
            )));
        }
        if let Some(prompt) = &cand.role.system_prompt {
            preview.push(Line::from(""));
            preview.push(Line::from(Span::styled(
                "System prompt preview:",
                Style::default().fg(th().dim),
            )));
            for line in prompt.lines() {
                preview.push(Line::from(Span::raw(line.to_string())));
            }
        }
    } else {
        preview.push(Line::from(Span::styled(
            "Supported formats:",
            Style::default().fg(th().accent),
        )));
        preview.push(Line::from("• Single .md file or directory of .md files"));
        preview.push(Line::from(
            "• Optional YAML frontmatter (name, description, backend, model, permission, tools)",
        ));
        preview.push(Line::from(
            "• Plain Markdown files (filename becomes role name, body becomes system prompt)",
        ));
    }

    let mut scroll = modal.preview_scroll;
    let preview_inner = render_scrollable(
        frame,
        cols[1],
        " Import preview ".to_string(),
        preview,
        &mut scroll,
        modal.focus == ImportFocus::Preview,
    );
    modal.preview_scroll = scroll;
    register_selectable(app, preview_inner);
}

// ----- Run ------------------------------------------------------------------

/// The form grows with a wide terminal so its values stay readable; 46 columns is the floor.
fn run_form_width(total: u16) -> u16 {
    (total / 5 * 2).clamp(46, 72)
}

fn draw_run(frame: &mut Frame, area: Rect, app: &mut App) {
    let cols = Layout::horizontal([
        Constraint::Length(run_form_width(area.width)),
        Constraint::Min(20),
    ])
    .split(area);
    draw_form(frame, cols[0], app);
    let panes = Layout::vertical([Constraint::Percentage(45), Constraint::Percentage(55)])
        .split(cols[1]);
    draw_activity(frame, panes[0], app);
    draw_result(frame, panes[1], app);
    if matches!(
        app.run_focus,
        RunFocus::Field(FieldId::Files | FieldId::Prompt)
    ) && app.file_picker.is_some()
    {
        draw_file_picker(frame, area, app);
    } else {
        app.hits.file_picker = None;
    }
}

fn draw_file_picker(frame: &mut Frame, area: Rect, app: &mut App) {
    let target = match app.file_picker.as_ref() {
        Some(p) => p.target,
        None => return,
    };
    let top_y = match target {
        PickerTarget::Files => area.y.saturating_add(7),
        PickerTarget::Prompt { .. } => area.y.saturating_add(10),
    };
    let avail_h = area.bottom().saturating_sub(top_y);
    if avail_h < 3 || area.width < 20 {
        return;
    }
    let popup_w = area.width.saturating_sub(2).min(76);
    let popup_h = avail_h.min(14);
    let popup = Rect {
        x: area.x.saturating_add(1),
        y: top_y,
        width: popup_w,
        height: popup_h,
    };

    frame.render_widget(Clear, popup);

    let Some(picker) = app.file_picker.as_mut() else {
        return;
    };
    let title = if picker.query.is_empty() {
        format!(" @ Files & Images · {} ", picker.matches.len())
    } else {
        format!(" @{} · {} ", picker.query, picker.matches.len())
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(title)
        .border_style(Style::default().fg(th().accent))
        .style(Style::default().bg(th().bg_surface).fg(th().text));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let visible_rows = inner.height as usize;
    picker.ensure_visible(visible_rows);

    let width = inner.width as usize;
    let lines: Vec<Line> = if picker.matches.is_empty() {
        vec![Line::from(Span::styled(
            truncate_end(
                &format!(" No files matching \"{}\" in {}", picker.query, picker.root.display()),
                width,
            ),
            Style::default().fg(th().dim),
        ))]
    } else {
        picker
            .matches
            .iter()
            .enumerate()
            .skip(picker.scroll)
            .take(visible_rows)
            .map(|(i, path)| {
                let selected = i == picker.selected;
                let prefix = if selected { "▸ " } else { "  " };
                let badge = if is_image_path(path) { "[IMG] " } else { "" };
                let text = truncate_end(&format!("{prefix}{badge}{path}"), width);
                let style = if selected {
                    Style::default()
                        .fg(th().accent)
                        .bg(th().select_bg)
                        .add_modifier(Modifier::BOLD)
                } else if is_image_path(path) {
                    Style::default().fg(th().warn)
                } else {
                    Style::default().fg(th().text)
                };
                Line::from(Span::styled(text, style))
            })
            .collect()
    };

    frame.render_widget(Paragraph::new(lines), inner);
    app.hits.file_picker = Some(inner);
}

fn draw_form(frame: &mut Frame, area: Rect, app: &mut App) {
    let block = panel_block(" Run ", true);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    register_selectable(app, inner);

    let header_fields = FieldId::ALL.len() - 1;
    let mut constraints = vec![Constraint::Length(1); header_fields];
    constraints.push(Constraint::Min(3));
    let rows = Layout::vertical(constraints).split(inner);

    for (i, field) in FieldId::ALL.iter().take(header_fields).enumerate() {
        let row = rows[i];
        if row.height == 0 {
            continue;
        }
        let focused = app.run_focus == RunFocus::Field(*field);
        if field.is_selector() {
            let value = selector_value(app, *field);
            render_selector_row(frame, row, field.label(), &value, focused);
            if *field == FieldId::Permission {
                render_permission_hint(frame, row, app, &value, focused);
            }
        } else if *field == FieldId::IdeContext {
            render_ide_context_row(frame, row, field.label(), app.ide_context.as_ref(), focused);
        } else {
            let chain_ph = if *field == FieldId::Chain {
                Some(app.chain_placeholder())
            } else {
                None
            };
            let model_ph = if *field == FieldId::Model {
                Some(app.model_placeholder())
            } else {
                None
            };
            let (input, placeholder) = match field {
                FieldId::Chain => (&app.chain, chain_ph.as_deref()),
                FieldId::Model => (&app.model, model_ph.as_deref()),
                FieldId::Cwd => (&app.cwd, None),
                FieldId::Files => (&app.files, Some("(optional · @ pick)")),
                FieldId::Session => (&app.session, Some("(optional · new)")),
                _ => continue,
            };
            render_text_row(frame, row, field.label(), input, focused, placeholder);
        }
    }

    render_prompt(frame, rows[header_fields], app);
}

fn render_ide_context_row(
    frame: &mut Frame,
    row: Rect,
    label: &str,
    ctx: Option<&super::app::AttachedIdeContext>,
    focused: bool,
) {
    let width = (row.width as usize).saturating_sub(LABEL_W);
    let (text, style) = match ctx {
        Some(c) => {
            let line = if c.size_bytes > 0 {
                format!(
                    "[{}] {} ({}) · {} ({}) · {}",
                    c.ide_label,
                    format_size_kb(c.size_bytes),
                    format_approx_tokens(c.size_bytes),
                    c.short_id,
                    c.mode_label,
                    c.title
                )
            } else {
                format!("[{}] {} ({}) · {}", c.ide_label, c.short_id, c.mode_label, c.title)
            };
            (
                line,
                if focused {
                    Style::default().fg(th().accent).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(th().ok)
                },
            )
        }
        None => (
            "(none · Ctrl+G)".to_string(),
            if focused {
                Style::default().fg(th().accent)
            } else {
                Style::default().fg(th().dim)
            },
        ),
    };
    let line = Line::from(vec![
        Span::styled(format!("{label:<LABEL_W$}"), label_style(focused)),
        Span::styled(truncate_end(&text, width), style),
    ]);
    frame.render_widget(Paragraph::new(line).style(row_style(focused)), row);
}

fn selector_value(app: &App, field: FieldId) -> String {
    match field {
        FieldId::Role => app
            .role_options()
            .get(app.role_idx)
            .cloned()
            .unwrap_or_default(),
        FieldId::Backend => app
            .backend_options()
            .get(app.backend_idx)
            .cloned()
            .unwrap_or_default(),
        FieldId::Permission => app
            .perm_options()
            .get(app.perm_idx)
            .cloned()
            .unwrap_or_default(),
        FieldId::Worktree => if app.worktree_enabled {
            "on (isolated diff)".to_string()
        } else {
            "off".to_string()
        },
        FieldId::Memory => {
            let n = app.thread.turns.iter().filter(|t| t.status == "success").count();
            let mem_bytes = crate::memory::estimate_memory_bytes(
                &app.thread,
                std::path::Path::new(app.cwd.value().trim()),
                app.memory_mode,
            );
            let base_tag = app
                .thread
                .base_session
                .as_ref()
                .map(|b| format!("+{}", b.mode_label));
            match app.memory_mode {
                crate::memory::MemoryMode::Off => "off".to_string(),
                crate::memory::MemoryMode::Thread => {
                    memory_label("thread", Vec::new(), base_tag, n, mem_bytes)
                }
                crate::memory::MemoryMode::ThreadAndProject => {
                    let claude = app.claude_context_preview();
                    let mut sources = Vec::new();
                    if crate::memory::project_memory_path(std::path::Path::new(&app.run_cwd()))
                        .is_file()
                    {
                        sources.push("+notes".to_string());
                    }
                    sources.extend(claude.tags());
                    if app.claude_reads_own_memory() {
                        sources.push("claude reads its own".to_string());
                    }
                    if sources.is_empty() {
                        sources.push("no notes".to_string());
                    }
                    let total = mem_bytes + claude.len_bytes();
                    memory_label("proj", sources, base_tag, n, total)
                }
            }
        }
        _ => String::new(),
    }
}

/// Both memory modes read the same way: mode, what goes along, size. Project mode only adds
/// sources at the front, where a narrow row still shows them.
fn memory_label(
    mode: &str,
    sources: Vec<String>,
    base: Option<String>,
    turns: usize,
    bytes: u64,
) -> String {
    let mut parts = Vec::new();
    if !sources.is_empty() {
        parts.push(sources.join(" "));
    }
    parts.extend(base);
    if turns > 0 {
        parts.push(format!("{turns}t"));
    }
    if bytes > 0 {
        parts.push(format_size_kb(bytes));
    }
    if parts.is_empty() {
        parts.push("new · cross-CLI".to_string());
    }
    format!("{mode} {}", parts.join(" · "))
}

/// What the effective permission lets the selected backend do.
fn permission_hint(backend: Option<BackendKind>, mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::ReadOnly => "reads only · try safe-edit",
        PermissionMode::SafeEdit => match backend {
            Some(
                BackendKind::Opencode
                | BackendKind::Kilo
                | BackendKind::Codex
                | BackendKind::Cline
                | BackendKind::Deepseek,
            ) => "edits + commands",
            _ => "edits · commands may need yolo",
        },
        PermissionMode::Yolo => "no limits · careful",
    }
}

/// Dim explanation in the free space to the right of the Permission value.
fn render_permission_hint(frame: &mut Frame, row: Rect, app: &App, value: &str, focused: bool) {
    let arrows = if focused { 4 } else { 0 };
    let used = LABEL_W + value.chars().count() + arrows + 2;
    let width = (row.width as usize).saturating_sub(used);
    if width < 10 {
        return;
    }
    let hint = permission_hint(app.effective_backend(), app.effective_permission());
    let area = Rect {
        x: row.x + used as u16,
        width: width as u16,
        ..row
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_end(hint, width),
            Style::default().fg(th().dim),
        ))
        .style(row_style(focused)),
        area,
    );
}

fn render_selector_row(frame: &mut Frame, row: Rect, label: &str, value: &str, focused: bool) {
    let width = (row.width as usize).saturating_sub(LABEL_W);
    let arrow = if focused { " ◂ ▸" } else { "" };
    let value_width = width.saturating_sub(arrow.chars().count());
    let line = Line::from(vec![
        Span::styled(format!("{label:<LABEL_W$}"), label_style(focused)),
        Span::styled(truncate_end(value, value_width), value_style(focused)),
        Span::styled(arrow.to_string(), Style::default().fg(th().accent)),
    ]);
    frame.render_widget(Paragraph::new(line).style(row_style(focused)), row);
}

fn render_text_row(
    frame: &mut Frame,
    row: Rect,
    label: &str,
    input: &TextInput,
    focused: bool,
    placeholder: Option<&str>,
) {
    let width = (row.width as usize).saturating_sub(LABEL_W);
    let offset = if focused { input.scroll_offset(width) } else { 0 };
    let is_empty = input.value().is_empty();
    let (display_text, val_style) = if is_empty && let Some(ph) = placeholder {
        (truncate_end(ph, width), Style::default().fg(th().dim))
    } else {
        let style = if focused && input.is_all_selected() {
            Style::default().bg(th().accent).fg(th().ink_dark)
        } else {
            value_style(focused)
        };
        (input.visible(offset, width), style)
    };
    let line = Line::from(vec![
        Span::styled(format!("{label:<LABEL_W$}"), label_style(focused)),
        Span::styled(display_text, val_style),
    ]);
    frame.render_widget(Paragraph::new(line).style(row_style(focused)), row);
    if focused {
        let cx = row.x + LABEL_W as u16 + (input.cursor() - offset) as u16;
        frame.set_cursor_position((cx, row.y));
    }
}

fn render_prompt(frame: &mut Frame, area: Rect, app: &mut App) {
    let focused = app.run_focus == RunFocus::Field(FieldId::Prompt);
    let selected_all = focused && app.prompt.is_all_selected();
    let attached = app.attached_file_count();
    let mut parts = vec!["Prompt".to_string()];
    let lines = app.prompt.line_count();
    if lines > 1 {
        parts.push(format!("{lines} lines"));
    }
    if attached > 0 {
        parts.push(if attached == 1 {
            "1 attached".to_string()
        } else {
            format!("{attached} attached")
        });
    }
    if selected_all {
        parts.push("ALL SELECTED".to_string());
    }
    let title = format!(" {} ", parts.join(" · "));

    // Kilo-inspired recessed dark command bar with a glowing lavender left rail.
    let rail_color = if focused { th().accent_alt } else { th().border_dim };
    let block = Block::default()
        .borders(Borders::LEFT | Borders::TOP | Borders::BOTTOM)
        .border_type(if focused {
            BorderType::Thick
        } else {
            BorderType::Rounded
        })
        .padding(Padding::horizontal(1))
        .title(Span::styled(
            title,
            Style::default()
                .fg(if focused { th().accent_alt } else { th().text_muted })
                .add_modifier(bold_if(focused)),
        ))
        .border_style(Style::default().fg(rail_color))
        .style(Style::default().bg(th().bg_surface).fg(th().text));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    // Reserve a sleek 1-line metadata strip at the bottom of the Prompt card when tall enough.
    let (input_area, meta_area) = if inner.height >= 4 {
        let chunks = Layout::vertical([Constraint::Min(2), Constraint::Length(1)]).split(inner);
        (chunks[0], Some(chunks[1]))
    } else {
        (inner, None)
    };
    register_selectable(app, input_area);

    let height = input_area.height as usize;
    let width = input_area.width as usize;
    let (wrapped, cur_y, cur_x) = app.prompt.wrapped_view(width, height);
    if app.prompt.is_empty() {
        let hint_lines = if !app.last_prompt.is_empty() {
            let mut h = vec![Line::from(Span::styled(
                truncate_end("Last prompt (Alt+↑ to recall):", width),
                Style::default()
                    .fg(th().dim)
                    .bg(th().bg_surface)
                    .add_modifier(Modifier::ITALIC),
            ))];
            for l in app.last_prompt.lines().take(height.saturating_sub(1)) {
                h.push(Line::from(Span::styled(
                    truncate_end(l, width),
                    Style::default().fg(th().text_muted).bg(th().bg_surface),
                )));
            }
            h
        } else {
            vec![Line::from(Span::styled(
                truncate_end("Ask anything…  (Enter to run · @ files · Ctrl+G IDE session)", width),
                Style::default().fg(th().dim).bg(th().bg_surface),
            ))]
        };
        frame.render_widget(
            Paragraph::new(hint_lines).style(Style::default().bg(th().bg_surface)),
            input_area,
        );
    } else {
        let text_style = if selected_all {
            Style::default().bg(th().accent).fg(th().ink_dark)
        } else {
            Style::default().fg(th().text).bg(th().bg_surface)
        };
        let lines: Vec<Line> = wrapped
            .into_iter()
            .map(|l| Line::from(Span::styled(l, text_style)))
            .collect();
        frame.render_widget(
            Paragraph::new(lines).style(Style::default().bg(th().bg_surface)),
            input_area,
        );
    }

    if let Some(meta_rect) = meta_area {
        let backend_lbl = app
            .effective_backend()
            .map(|b| b.to_string())
            .unwrap_or_else(|| "auto".to_string());
        let model_lbl = {
            let raw = app.model.value();
            if raw.trim().is_empty() {
                app.model_placeholder()
            } else {
                raw.trim().to_string()
            }
        };
        let perm_lbl = app
            .permission_choice()
            .map(|p| p.to_string())
            .unwrap_or_else(|| "default".to_string());
        let w = meta_rect.width as usize;
        let used_fixed = backend_lbl.chars().count() + perm_lbl.chars().count() + 6;
        let model_budget = w.saturating_sub(used_fixed);
        let meta_line = Line::from(vec![
            Span::styled(
                backend_lbl,
                Style::default()
                    .fg(th().accent_alt)
                    .bg(th().bg_surface)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" · ", Style::default().fg(th().dim).bg(th().bg_surface)),
            Span::styled(
                truncate_end(&model_lbl, model_budget),
                Style::default().fg(th().text_muted).bg(th().bg_surface),
            ),
            Span::styled(" · ", Style::default().fg(th().dim).bg(th().bg_surface)),
            Span::styled(perm_lbl, Style::default().fg(th().ok).bg(th().bg_surface)),
        ]);
        frame.render_widget(
            Paragraph::new(meta_line).style(Style::default().bg(th().bg_surface)),
            meta_rect,
        );
    }

    if focused {
        let cy = input_area.y + cur_y as u16;
        let cx = input_area.x + cur_x as u16;
        frame.set_cursor_position((cx, cy));
    }
}

/// Shown one per run under the activity log. Keep each short enough for two narrow lines.
pub(super) const TIPS: &[&str] = &[
    "Worktree: on isolates edits until you press F6",
    "Type @ in Prompt or Files to attach files",
    "Alt+↑ recalls your last prompt",
    "Ctrl+G attaches your IDE chat, no IDE credits",
    "Chain deepseek->claude passes output along",
    "F8 shows or hides agent thinking",
    "F7 opens the theme picker",
    "F10 makes the background see-through",
    "Esc twice or Ctrl+X interrupts a run",
];

/// Splits the tip off the bottom of the activity panel while a run is active.
fn draw_tip(frame: &mut Frame, inner: Rect, app: &App) -> Rect {
    if app.active.is_none() || inner.height < 5 {
        return inner;
    }
    let tip = TIPS[app.tip_idx % TIPS.len()];
    let text = format!("Tip: {tip}");
    let rows = if text.chars().count() > inner.width as usize { 2 } else { 1 };
    let [log, tip_area] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(rows)]).areas(inner);
    frame.render_widget(
        Paragraph::new(Span::styled(text, Style::default().fg(th().dim)))
            .wrap(Wrap { trim: true }),
        tip_area,
    );
    log
}

fn mascot_palette() -> mascot::Palette {
    mascot::Palette {
        body: th().logo_mux,
        ok: th().ok,
        err: th().err,
        canvas: th().bg_canvas,
        bubble: th().accent,
        text: th().text,
        wand: mascot_accent(th()),
    }
}

/// The colour of the wand and the book cover: whichever theme colour stands
/// out most from both the octopus and the white of the pages.
fn mascot_accent(theme: Theme) -> Color {
    let rgb = |c: Color| match c {
        Color::Rgb(r, g, b) => [r, g, b],
        _ => [0; 3],
    };
    let distance = |a: Color, b: Color| -> u32 {
        let (a, b) = (rgb(a), rgb(b));
        (0..3).map(|i| u32::from(a[i].abs_diff(b[i])).pow(2)).sum()
    };
    [theme.warn, theme.err, theme.accent_cyan, theme.accent]
        .into_iter()
        .max_by_key(|&c| distance(c, theme.logo_mux).min(distance(c, theme.text)))
        .unwrap_or(theme.warn)
}

/// Most screen rows one log entry may take; the Result panel has the full text.
const ACTIVITY_MAX_ROWS: usize = 3;

/// Wrap a log entry, indenting continuation rows so entries stay apart.
fn activity_rows(text: &str, width: usize) -> Vec<String> {
    if text.chars().count() <= width {
        return vec![text.to_string()];
    }
    let mut rows = wrap_words(text, width.saturating_sub(2));
    let cut = rows.len() > ACTIVITY_MAX_ROWS;
    rows.truncate(ACTIVITY_MAX_ROWS);
    for row in rows.iter_mut().skip(1) {
        row.insert_str(0, "  ");
    }
    if cut && let Some(last) = rows.last_mut() {
        let kept: String = last.chars().take(width.saturating_sub(1)).collect();
        *last = format!("{kept}…");
    }
    rows
}

fn draw_activity(frame: &mut Frame, area: Rect, app: &mut App) {
    let focused = app.run_focus == RunFocus::Activity;
    app.hits.activity = Some(area);

    let block = panel_block(" Activity ", focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut inner = draw_tip(frame, inner, app);
    // Give the mascot its own lane so it never sits on log text.
    if let Some(lane_h) = app.mascot.fit(inner.width, inner.height) {
        let [log, lane] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(lane_h)]).areas(inner);
        app.mascot.place(Some(lane));
        inner = log;
    }

    let height = inner.height as usize;
    let width = inner.width as usize;
    if height == 0 || width == 0 {
        return;
    }

    let show_thinking = app.show_thinking;
    let is_visible = |k: ActivityKind| show_thinking || k != ActivityKind::Thinking;
    // Newest first, wrapping only as many entries as the scroll position needs.
    let needed = height.saturating_add(app.activity_back);
    let mut rows: Vec<Line> = Vec::new();
    for entry in app.activity.iter().rev().filter(|l| is_visible(l.kind)) {
        if rows.len() >= needed {
            break;
        }
        let text = if entry.kind == ActivityKind::Thinking {
            format!("∴ {}", entry.text)
        } else {
            entry.text.clone()
        };
        rows.extend(
            activity_rows(&text, width)
                .into_iter()
                .rev()
                .map(|row| Line::from(Span::styled(row, kind_style(entry.kind)))),
        );
    }
    app.activity_back = app.activity_back.min(rows.len().saturating_sub(height));
    let mut lines: Vec<Line> = rows
        .into_iter()
        .skip(app.activity_back)
        .take(height)
        .collect();
    lines.reverse();
    frame.render_widget(Paragraph::new(lines), inner);
    register_selectable(app, inner);
}

fn draw_result(frame: &mut Frame, area: Rect, app: &mut App) {
    let focused = app.run_focus == RunFocus::Result;
    app.hits.result = Some(area);

    // Before the first run, render a sleek centered FREEMUX pixel-logo welcome canvas.
    if app.result.is_none() && app.active.is_none() {
        let block = panel_block(" Result ", focused);
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        register_selectable(app, inner);
        if inner.height >= 10 && inner.width >= 56 {
            let mut lines = Vec::new();
            let content_h = 10usize;
            let top_pad = (inner.height as usize).saturating_sub(content_h) / 2;
            for _ in 0..top_pad {
                lines.push(Line::from(""));
            }
            lines.extend(render_freemux_logo(th().bg_canvas));
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled("● ", Style::default().fg(th().ok)),
                Span::styled("Ctrl+G ", Style::default().fg(th().text).add_modifier(Modifier::BOLD)),
                Span::styled(
                    "Attach IDE / [MUX] session (0 credits)",
                    Style::default().fg(th().text_muted),
                ),
            ]));
            lines.push(Line::from(vec![
                Span::styled("● ", Style::default().fg(th().accent_alt)),
                Span::styled("Enter  ", Style::default().fg(th().text).add_modifier(Modifier::BOLD)),
                Span::styled(
                    format!("Run prompt on {} CLIs · Shift+Enter newline", BackendKind::all().len()),
                    Style::default().fg(th().text_muted),
                ),
            ]));
            lines.push(Line::from(vec![
                Span::styled("● ", Style::default().fg(th().warn)),
                Span::styled("F6     ", Style::default().fg(th().text).add_modifier(Modifier::BOLD)),
                Span::styled(
                    "Review isolated git worktree diff & Apply",
                    Style::default().fg(th().text_muted),
                ),
            ]));
            frame.render_widget(Paragraph::new(lines).alignment(Alignment::Center), inner);
        } else {
            let msg = Line::from(Span::styled(
                "No result yet — press Enter in Prompt (or Ctrl+R) to run.",
                Style::default().fg(th().dim),
            ));
            frame.render_widget(Paragraph::new(msg), inner);
        }
        return;
    }

    let title = match &app.result {
        Some(r) => format!(
            " Result · {} · {:.1}s ",
            r.status,
            r.execution_time_ms as f64 / 1000.0
        ),
        None => " Result · running ".to_string(),
    };
    let lines = result_lines(app);
    let mut scroll = app.result_scroll;
    let res_inner = render_scrollable(frame, area, title, lines, &mut scroll, focused);
    register_selectable(app, res_inner);
    app.result_scroll = scroll;
}

fn result_lines(app: &App) -> Vec<Line<'static>> {
    let Some(res) = &app.result else {
        if let Some(active) = &app.active {
            let mut lines = vec![
                kv("status", format!("running {}…", active.label)),
                kv("backend", active.backend.to_string()),
            ];
            if let Some(wt) = &app.last_worktree_path {
                lines.push(kv("worktree", format!("{wt} (Ctrl+Y copy)")));
            }
            lines.push(Line::from(""));
            if !app.result_prompt.is_empty() {
                lines.push(Line::from(Span::styled(
                    "prompt",
                    Style::default().fg(th().accent).add_modifier(Modifier::BOLD),
                )));
                for line in app.result_prompt.lines().take(8) {
                    lines.push(Line::from(Span::styled(
                        line.to_string(),
                        Style::default().fg(th().text),
                    )));
                }
            }
            return lines;
        }
        return vec![Line::from(Span::styled(
            "No result yet — press Enter in Prompt (or Ctrl+R) to run.",
            Style::default().fg(th().dim),
        ))];
    };

    let mut lines = vec![
        kv("status", res.status.clone()),
        kv("backend", res.backend.to_string()),
        kv(
            "model",
            res.model.clone().unwrap_or_else(|| "(default)".to_string()),
        ),
        kv(
            "elapsed",
            format!("{:.1}s", res.execution_time_ms as f64 / 1000.0),
        ),
        kv(
            "session",
            res.session_id.clone().unwrap_or_else(|| "-".to_string()),
        ),
    ];

    if let Some(orig) = res.fallback_from {
        lines.push(Line::from(vec![
            Span::styled(format!("{:<12}", "fallback"), Style::default().fg(th().dim)),
            Span::styled(
                format!("{orig} -> {} (auto-recovered)", res.backend),
                Style::default().fg(th().warn).add_modifier(Modifier::BOLD),
            ),
        ]));
    }

    if let Some(wt) = &res.worktree {
        lines.push(Line::from(vec![
            Span::styled(format!("{:<12}", "worktree"), Style::default().fg(th().dim)),
            Span::styled(
                format!(
                    "{} file(s) (+{} -{}) · F6 review & Apply/Discard · Ctrl+Y copy path",
                    wt.files_changed, wt.insertions, wt.deletions
                ),
                Style::default().fg(th().ok).add_modifier(Modifier::BOLD),
            ),
        ]));
        lines.push(kv("wt path", wt.worktree_path.clone()));
    }

    lines.push(Line::from(""));

    if !app.result_prompt.is_empty() {
        lines.push(Line::from(Span::styled(
            "prompt",
            Style::default().fg(th().accent).add_modifier(Modifier::BOLD),
        )));
        for line in app.result_prompt.lines().take(8) {
            lines.push(Line::from(Span::styled(
                line.to_string(),
                Style::default().fg(th().dim),
            )));
        }
        lines.push(Line::from(""));
    }

    lines.push(Line::from(Span::styled(
        "result",
        Style::default().fg(th().accent).add_modifier(Modifier::BOLD),
    )));
    for line in res.result.lines() {
        lines.push(Line::from(Span::raw(line.to_string())));
    }
    lines
}

// ----- History --------------------------------------------------------------

fn draw_history(frame: &mut Frame, area: Rect, app: &mut App) {
    let cols = Layout::horizontal([Constraint::Length(44), Constraint::Min(20)]).split(area);
    app.hits.history_detail = Some(cols[1]);

    let block = panel_block(" History ", !app.history_detail_focus);
    let inner = block.inner(cols[0]);
    frame.render_widget(block, cols[0]);

    let height = inner.height as usize;
    let mut lines = Vec::new();
    if app.history.is_empty() {
        lines.push(Line::from(Span::styled(
            " no runs yet",
            Style::default().fg(th().dim),
        )));
    }
    for (i, entry) in app.history.iter().enumerate() {
        let selected = i == app.history_sel;
        let status_color = match entry.status.as_str() {
            "success" => th().ok,
            "timeout" | "cancelled" => th().warn,
            _ => th().err,
        };
        lines.push(
            Line::from(vec![
                Span::styled(
                    format!(" #{:<3}", entry.index),
                    Style::default().fg(th().dim),
                ),
                Span::styled(
                    format!("{:<15}", truncate_end(&entry.label, 14)),
                    Style::default().add_modifier(bold_if(selected)),
                ),
                Span::styled(
                    format!("{:<10}", entry.status),
                    Style::default().fg(status_color),
                ),
                Span::styled(
                    format!("{:>7.1}s", entry.elapsed_ms as f64 / 1000.0),
                    Style::default().fg(th().dim),
                ),
            ])
            .style(row_style(selected)),
        );
    }
    let start = if height > 0 && app.history_sel >= height {
        app.history_sel + 1 - height
    } else {
        0
    };
    let visible: Vec<Line> = lines.into_iter().skip(start).take(height).collect();
    frame.render_widget(Paragraph::new(visible), inner);

    let detail = history_detail_lines(app);
    let mut scroll = app.history_detail_scroll;
    let detail_inner = render_scrollable(
        frame,
        cols[1],
        " Run detail ".to_string(),
        detail,
        &mut scroll,
        app.history_detail_focus,
    );
    register_selectable(app, detail_inner);
    app.history_detail_scroll = scroll;
}

fn history_detail_lines(app: &App) -> Vec<Line<'static>> {
    let Some(entry) = app.history.get(app.history_sel) else {
        return vec![Line::from(Span::styled(
            "No runs yet — start one in the Run tab with Ctrl+R.",
            Style::default().fg(th().dim),
        ))];
    };

    let mut lines = vec![
        Line::from(Span::styled(
            format!("#{} {}", entry.index, entry.label),
            Style::default().fg(th().accent).add_modifier(Modifier::BOLD),
        )),
        kv("backend", entry.backend.to_string()),
        kv(
            "model",
            entry
                .model
                .clone()
                .unwrap_or_else(|| "(default)".to_string()),
        ),
        kv("status", entry.status.clone()),
        kv(
            "elapsed",
            format!("{:.1}s", entry.elapsed_ms as f64 / 1000.0),
        ),
        kv(
            "session",
            entry
                .session_id
                .clone()
                .unwrap_or_else(|| "-".to_string()),
        ),
        Line::from(""),
        Line::from(Span::styled(
            "prompt",
            Style::default().fg(th().accent).add_modifier(Modifier::BOLD),
        )),
    ];
    for line in entry.prompt.lines() {
        lines.push(Line::from(Span::raw(line.to_string())));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "result",
        Style::default().fg(th().accent).add_modifier(Modifier::BOLD),
    )));
    for line in entry.result.lines() {
        lines.push(Line::from(Span::raw(line.to_string())));
    }
    lines
}

// ----- helpers --------------------------------------------------------------

fn panel_block(title: impl Into<String>, focused: bool) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(Span::styled(
            title.into(),
            Style::default()
                .fg(if focused { th().accent } else { th().text_muted })
                .add_modifier(bold_if(focused)),
        ))
        .border_style(border_style(focused))
        .style(Style::default().bg(th().bg_canvas).fg(th().text))
}

fn surface_block(title: impl Into<String>, focused: bool) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(Span::styled(
            title.into(),
            Style::default()
                .fg(if focused { th().accent_alt } else { th().text_muted })
                .add_modifier(bold_if(focused)),
        ))
        .border_style(if focused {
            Style::default().fg(th().accent_alt)
        } else {
            Style::default().fg(th().border_dim)
        })
        .style(Style::default().bg(th().bg_surface).fg(th().text))
}

/// Render a crisp 4-row 2-tone half-block pixel `FREEMUX` wordmark with a 1px drop shadow,
/// inspired by modern OpenTUI / Kilo CLI headers.
fn render_freemux_logo(bg: Color) -> Vec<Line<'static>> {
    // 6-row chunky bitmap for "FREE MUX" (5x6 per letter + 1px gap; 2px gap between FREE and MUX).
    // '#' = FREE main pixel, '@' = MUX main pixel.
    const BITMAP: [&str; 6] = [
        "#####. ####.. #####. #####.   #...#. #...#. #...#.",
        "#..... #...#. #..... #.....   ##.##. #...#. .#.#..",
        "####.. ####.. ####.. ####..   #.#.#. #...#. ..#...",
        "#..... #..#.. #..... #.....   #...#. #...#. .#.#..",
        "#..... #...#. #####. #####.   #...#. .###.. #...#.",
        "...... ...... ...... ......   ...... ...... ......",
    ];
    let split_col = 28usize; // columns >= split_col belong to "MUX"
    let h = BITMAP.len();
    let w = BITMAP[0].len();
    let mut grid = vec![vec![0u8; w + 1]; h + 1];

    // 1 = FREE fg, 2 = FREE shadow, 3 = MUX fg, 4 = MUX shadow.
    for (r, row) in BITMAP.iter().enumerate() {
        for (c, ch) in row.bytes().enumerate() {
            if ch == b'#' {
                let is_mux = c >= split_col;
                grid[r][c] = if is_mux { 3 } else { 1 };
                if grid[r + 1][c + 1] == 0 {
                    grid[r + 1][c + 1] = if is_mux { 4 } else { 2 };
                }
            }
        }
    }

    let color_of = |code: u8| -> Color {
        match code {
            1 => th().logo_agent,
            2 => th().logo_agent_sh,
            3 => th().logo_mux,
            4 => th().logo_mux_sh,
            _ => bg,
        }
    };

    // Pack 2 pixel rows into 1 terminal row via `▀` (upper half) and `█` (full block).
    let mut lines = Vec::new();
    let mut r = 0usize;
    while r < h {
        let mut spans: Vec<Span<'static>> = Vec::with_capacity(w + 1);
        for c in 0..=w {
            let top = grid[r][c];
            let bot = if r + 1 < h { grid[r + 1][c] } else { 0 };
            let span = match (top, bot) {
                (0, 0) => Span::styled(" ", Style::default().bg(bg)),
                (t, b) if t == b => Span::styled("█", Style::default().fg(color_of(t)).bg(bg)),
                (t, 0) => Span::styled("▀", Style::default().fg(color_of(t)).bg(bg)),
                (0, b) => Span::styled("▄", Style::default().fg(color_of(b)).bg(bg)),
                (t, b) => Span::styled("▀", Style::default().fg(color_of(t)).bg(color_of(b))),
            };
            spans.push(span);
        }
        lines.push(Line::from(spans));
        r += 2;
    }
    lines
}

fn quota_color(level: crate::quota::QuotaLevel) -> Color {
    match level {
        crate::quota::QuotaLevel::Ok => th().ok,
        crate::quota::QuotaLevel::Low => th().warn,
        crate::quota::QuotaLevel::Exhausted => th().err,
        crate::quota::QuotaLevel::Unknown => th().dim,
    }
}

fn kv(key: &str, value: String) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{key:<13}"), Style::default().fg(th().text_muted)),
        Span::styled(value, Style::default().fg(th().text)),
    ])
}

fn register_selectable(app: &mut App, rect: Rect) {
    if rect.width > 0 && rect.height > 0 {
        app.hits.selectable_panes.push(rect);
    }
}

fn capture_screen_buffer(buf: &ratatui::buffer::Buffer, out: &mut super::app::ScreenBuffer) {
    let area = buf.area;
    out.width = area.width;
    out.height = area.height;
    let total = area.width as usize * area.height as usize;
    out.cells.clear();
    out.cells.reserve(total);
    for y in area.y..area.y.saturating_add(area.height) {
        for x in area.x..area.x.saturating_add(area.width) {
            let sym = buf.cell((x, y)).map(|c| c.symbol()).unwrap_or("");
            out.cells.push(sym.to_string());
        }
    }
}

fn apply_selection_highlight(buf: &mut ratatui::buffer::Buffer, sel: super::app::MouseSelection) {
    let area = buf.area;
    let (start, end) = sel.normalized();
    let min_y = start.1.max(sel.bounds.y).max(area.y);
    let max_y = end
        .1
        .min(sel.bounds.y.saturating_add(sel.bounds.height.saturating_sub(1)))
        .min(area.y.saturating_add(area.height.saturating_sub(1)));
    let max_x = sel
        .bounds
        .x
        .saturating_add(sel.bounds.width.saturating_sub(1))
        .min(area.x.saturating_add(area.width.saturating_sub(1)));
    let accent = th().accent;
    let ink = th().ink_dark;
    for y in min_y..=max_y {
        for x in sel.bounds.x.max(area.x)..=max_x {
            if sel.contains(x, y)
                && let Some(cell) = buf.cell_mut((x, y))
            {
                cell.set_bg(accent).set_fg(ink);
            }
        }
    }
}

fn render_scrollable(
    frame: &mut Frame,
    area: Rect,
    title: String,
    lines: Vec<Line<'static>>,
    scroll: &mut usize,
    focused: bool,
) -> Rect {
    let block = panel_block(&title, focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return Rect::default();
    }

    let width = inner.width as usize;
    let height = inner.height as usize;
    let rows: usize = lines.iter().map(|l| wrapped_rows(l, width)).sum();
    let max = rows.saturating_sub(height);
    if *scroll > max {
        *scroll = max;
    }
    let paragraph = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((*scroll as u16, 0))
        .style(Style::default().bg(th().bg_canvas).fg(th().text));
    frame.render_widget(paragraph, inner);
    inner
}

fn wrapped_rows(line: &Line, width: usize) -> usize {
    if width == 0 {
        return 1;
    }
    let len: usize = line.spans.iter().map(|s| s.content.chars().count()).sum();
    len.div_ceil(width).max(1)
}

fn truncate_end(s: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if s.chars().count() <= width {
        return s.to_string();
    }
    let mut out: String = s.chars().take(width.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn border_style(focused: bool) -> Style {
    if focused {
        Style::default().fg(th().border_focus)
    } else {
        Style::default().fg(th().border_dim)
    }
}

fn row_style(selected: bool) -> Style {
    if selected {
        Style::default().bg(th().select_bg)
    } else {
        Style::default().bg(th().bg_canvas)
    }
}

fn label_style(focused: bool) -> Style {
    if focused {
        Style::default().fg(th().accent).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(th().text_muted)
    }
}

fn value_style(focused: bool) -> Style {
    if focused {
        Style::default().fg(th().text).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(th().text)
    }
}

fn bold_if(cond: bool) -> Modifier {
    if cond {
        Modifier::BOLD
    } else {
        Modifier::empty()
    }
}

fn kind_style(kind: ActivityKind) -> Style {
    let color = match kind {
        ActivityKind::Info => th().text_muted,
        ActivityKind::Event => th().text_muted,
        ActivityKind::Text => th().text,
        ActivityKind::Thinking => th().dim,
        ActivityKind::Tool => th().warn,
        ActivityKind::Warn => th().warn,
        ActivityKind::Error => th().err,
    };
    if kind == ActivityKind::Thinking {
        return Style::default().fg(color).add_modifier(Modifier::ITALIC);
    }
    Style::default().fg(color)
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_activity_entry_wraps_to_at_most_three_rows() {
        assert_eq!(activity_rows("kısa  satır", 20), vec!["kısa  satır"]);
        assert_eq!(activity_rows("aaaa bbbb cccc", 10), vec!["aaaa", "  bbbb", "  cccc"]);
        let rows = activity_rows(&"uzun ".repeat(40), 12);
        assert_eq!(rows.len(), ACTIVITY_MAX_ROWS);
        assert!(rows[2].ends_with('…'), "{rows:?}");
        assert!(rows.iter().all(|r| r.chars().count() <= 12), "{rows:?}");
    }

    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use tokio::sync::mpsc;

    use crate::backends::{BackendKind, RunResult};
    use crate::config::AppConfig;
    use crate::tui::app::RunEvent;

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
        let value = "E:/a/folder/whose/name/is/long/enough/END";
        app.cwd = TextInput::new(value);
        assert!(render(&mut app, 160, 45).contains(value));
        assert!(!render(&mut app, 80, 45).contains(value), "narrow stays narrow");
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
        assert_eq!(memory_label("thread", Vec::new(), None, 0, 0), "thread new · cross-CLI");
    }

    fn question_app() -> App {
        use crate::question::{QuestionAsk, QuestionOption, QuestionPrompt};
        let mut app = test_app();
        let opt = |l: &str, d: &str| QuestionOption { label: l.into(), description: d.into() };
        let (tx, _rx) = tokio::sync::oneshot::channel();
        app.question = Some(super::super::question::QuestionPanel::new(QuestionAsk {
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
        chars.chunks(width).map(|c| c.iter().collect::<String>().trim_end().to_string()).collect()
    }

    #[test]
    fn question_panel_shows_tabs_options_and_hints() {
        let mut app = question_app();
        let text = render(&mut app, 100, 30);
        let screen = rows(&text, 100).join("
");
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
        let idx = app.backends.iter().position(|b| b.backend == BackendKind::Claude).unwrap();
        app.backend_sel = idx;
        app.backends[idx].available = true;
        let mut status = crate::quota::QuotaStatus::unknown("oauth/usage", None, Some(crate::quota::now_unix()));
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
    }

    #[test]
    fn backends_list_scrolls_to_selection_and_marks_hidden_rows() {
        let mut app = test_app();
        app.tab = Tab::Backends;
        let last = app.backends.len() - 1;
        let last_name = app.backends[last].backend.as_str().to_string();

        app.backend_sel = 0;
        let top = render(&mut app, 120, 26);
        assert!(top.contains("more"), "short terminal must flag hidden rows:
{top}");
        assert!(top.contains('↓'));

        app.backend_sel = last;
        let bottom = render(&mut app, 120, 26);
        assert!(bottom.contains(&format!("● {last_name}")) || bottom.contains(&format!("○ {last_name}")),
            "selected last row must be scrolled into view:
{bottom}");
        assert!(bottom.contains('↑'));

        let tall = render(&mut app, 120, 60);
        assert!(!tall.contains(" more "), "no indicator when every row fits:
{tall}");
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
            "Result",
        ] {
            assert!(text.contains(needle), "missing {needle}");
        }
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
            worktree: None,
        };
        app.handle_run_event(RunEvent::Finished(Ok(result)));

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
        assert!(backends_text.contains("opencode   "), "backend column should be padded");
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
        app.session_picker = Some(super::super::app::SessionPicker::loading(None, 1));
        let first = render(&mut app, 130, 40);
        assert!(first.contains("Scanning local IDE sessions"), "missing loader: {first}");
        assert!(first.contains("scanning…"), "missing header spinner: {first}");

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
        let mut picker = super::super::app::SessionPicker::loading(None, 1);
        picker.add_sessions(vec![picker_session(IdeKind::Kilo, "bb22")]);
        app.session_picker = Some(picker);
        let text = render(&mut app, 150, 40);
        assert!(text.contains("[KLO]"), "{text}");
        assert!(text.contains("(1/1)") && text.contains("scanning…"), "{text}");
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
        app.session_picker = Some(super::super::app::SessionPicker::from_sessions(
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
        assert!(text.contains("View (F4)") && text.contains("Recent Sessions · shop"), "{text}");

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
            app.session_picker.as_ref().unwrap().selected_session().unwrap().id.clone()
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
        app.session_picker = Some(super::super::app::SessionPicker::from_sessions(
            None,
            vec![picker_session(IdeKind::Opencode, "aa11"), picker_session(IdeKind::Kilo, "bb22")],
        ));
        let text = render(&mut app, 150, 40);
        let filter = text.lines().find(|l| l.contains("Filter (F2")).unwrap();
        assert!(filter.contains("All") && filter.contains("OpenCode") && filter.contains("Kilo"), "{filter}");
        assert!(!filter.contains("Antigravity") && !filter.contains("Cline"), "{filter}");
        assert!(text.contains("[OPC]") && text.contains("[KLO]"), "{text}");
        assert!(text.contains("Mode (F3)") && text.contains("(2/2)"), "{text}");
        assert!(text.contains("Full history"), "{text}");
    }

    #[test]
    fn session_picker_mode_row_keeps_every_choice_on_a_narrow_terminal() {
        let mut app = test_app();
        app.session_picker = Some(super::super::app::SessionPicker::from_sessions(
            None,
            vec![picker_session(IdeKind::Kilo, "bb22")],
        ));
        let text = render(&mut app, 80, 30);
        for choice in ["Chat only", "Full trace", "Full history", "By project", "By time"] {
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
        app.session_picker = Some(super::super::app::SessionPicker::from_sessions(
            Some(IdeKind::Deepseek),
            all,
        ));
        let text = render(&mut app, 100, 40);
        let filter = text.lines().find(|l| l.contains("Filter (F2")).unwrap();
        assert!(filter.contains("DeepSeek"), "active source scrolled out of view: {filter}");
        assert!(filter.contains('‹'), "no marker for the hidden sources: {filter}");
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
        app.session_picker = Some(super::super::app::SessionPicker::from_sessions(None, vec![sess]));
        let picker_text = render(&mut app, 130, 40);
        assert!(picker_text.contains("24.0 KB"), "missing list size: {picker_text}");
        assert!(picker_text.contains("raw 24.0 KB"), "missing preview raw size: {picker_text}");
        assert!(picker_text.contains("tok)"), "missing approx token count: {picker_text}");

        app.session_picker = None;
        app.tab = Tab::Run;
        app.ide_context = Some(super::super::app::AttachedIdeContext {
            ide_label: "Claude".to_string(),
            short_id: "abcd1234".to_string(),
            title: "Auth review".to_string(),
            mode_label: "Chat only".to_string(),
            context_path: std::path::PathBuf::from("C:/tmp/ctx.md"),
            size_bytes: 8_192,
        });
        let run_text = render(&mut app, 130, 40);
        assert!(run_text.contains("8.0 KB"), "missing IDE Ctx KB: {run_text}");
        assert!(run_text.contains("~2.0k tok"), "missing IDE Ctx tok: {run_text}");
    }

    #[test]
    fn mouse_drag_selects_within_pane_and_auto_copies_on_release() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

        let mut app = test_app();
        app.tab = Tab::Run;
        app.activity.push(super::super::app::ActivityLine {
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
        assert!(!copied.contains('│') && !copied.contains('─'), "borders leaked: {copied}");
        assert!(app.status.as_ref().unwrap().text.contains("Copied"));

        // Any keypress clears the active highlight cleanly.
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.selection.is_none());
    }

    #[test]
    fn transparency_unpaints_the_background_only() {
        let mut app = App::new(AppConfig::default(), tokio::sync::mpsc::unbounded_channel().0);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
        let mut corners = |app: &mut App| {
            terminal.draw(|frame| draw(frame, app)).unwrap();
            let buf = terminal.backend().buffer();
            [buf[(119, 0)].bg, buf[(0, 1)].bg, buf[(119, 39)].bg]
        };

        assert!(!corners(&mut app).contains(&Color::Reset));
        app.handle_key(crossterm::event::KeyEvent::from(crossterm::event::KeyCode::F(10)));
        assert_eq!(app.transparency, 10);
        assert_eq!(corners(&mut app), [Color::Reset; 3]);
    }

    #[test]
    fn header_advertises_the_transparency_key_with_its_level() {
        let mut app = App::new(AppConfig::default(), tokio::sync::mpsc::unbounded_channel().0);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 40)).unwrap();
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
}
