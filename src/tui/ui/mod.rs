//! Rendering for the freemux TUI.

mod backends;
mod history;
mod modals;
mod roles;
mod run;
#[cfg(test)]
mod tests;
mod widgets;

use backends::draw_backends;
use history::draw_history;
use modals::{
    draw_backend_picker, draw_diff_modal, draw_question_panel, draw_session_picker,
    draw_skill_modal, draw_theme_modal, draw_wallpaper_modal,
};
use roles::{draw_import_modal, draw_role_editor, draw_roles, draw_template_picker};
pub(crate) use run::TIPS;
use run::{draw_run, mascot_palette};
use widgets::{apply_selection_highlight, capture_screen_buffer, truncate_end};

pub(in crate::tui::ui) use std::cell::Cell;

pub(in crate::tui::ui) use ratatui::Frame;
pub(in crate::tui::ui) use ratatui::layout::{Alignment, Constraint, Layout, Rect};
pub(in crate::tui::ui) use ratatui::style::{Color, Modifier, Style};
pub(in crate::tui::ui) use ratatui::text::{Line, Span};
pub(in crate::tui::ui) use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Padding, Paragraph, Wrap,
};

pub(in crate::tui::ui) use super::activity::ActivityKind;
pub(in crate::tui::ui) use super::app::{
    App, BackendPickerRow, DiffItem, FieldId, ImportFocus, ListRow, MsgKind, PickerTarget,
    RoleField, RunFocus, Tab, WallpaperFocus, build_backend_picker_rows,
};
pub(in crate::tui::ui) use super::mascot;
pub(in crate::tui::ui) use super::project::project_of;
pub(in crate::tui::ui) use super::text::TextInput;
pub(in crate::tui::ui) use super::theme::{Theme, ThemeKind};
pub(in crate::tui::ui) use crate::backends::{BackendKind, PermissionMode, is_image_path};
pub(in crate::tui::ui) use crate::sessions::{
    ContextMode, IdeKind, format_approx_tokens, format_relative_age, format_size_kb,
};
pub(in crate::tui::ui) use crate::skills::{
    EMBEDDED_SKILL_MD, SkillInstallStatus, SkillTargetKind,
};

thread_local! {
    static ACTIVE_THEME: Cell<Theme> = Cell::new(ThemeKind::default().palette());
}

pub(in crate::tui::ui) fn set_active_theme(kind: ThemeKind) {
    ACTIVE_THEME.with(|cell| cell.set(kind.palette()));
}

#[inline]
pub(in crate::tui::ui) fn th() -> Theme {
    ACTIVE_THEME.with(|cell| cell.get())
}

pub(in crate::tui::ui) const LABEL_W: usize = 14;
pub(in crate::tui::ui) const SPINNER: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];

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
    } else if app.wallpaper_modal.is_some() {
        draw_wallpaper_modal(frame, rows[2], app);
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
    if app.backend_picker.is_some() {
        draw_backend_picker(frame, rows[2], app);
    } else {
        app.hits.backend_picker = None;
        app.hits.backend_picker_box = None;
    }
    if app.question.is_some() {
        draw_question_panel(frame, rows[2], app);
    }
    draw_footer(frame, rows[3], app);

    capture_screen_buffer(frame.buffer_mut(), &mut app.screen);
    // Drawn after the capture so it never ends up in copied text. `place` only
    // ran if the Run tab drew its Activity panel; popups take precedence.
    if app.question.is_none()
        && app.backend_picker.is_none()
        && app.hits.file_picker.is_none()
        && app.hits.slash_menu.is_none()
    {
        let working = app.active.is_some();
        app.mascot
            .render(frame.buffer_mut(), rows[2], working, mascot_palette());
    }
    if app.transparency > 0 || app.wallpaper.is_active() {
        let buf = frame.buffer_mut();
        crate::tui::transparency::clear_background(buf, area, th().bg_canvas);
        // Only the bars: popups also use the surface colour and stay solid.
        crate::tui::transparency::clear_background(buf, rows[0], th().bg_surface);
        crate::tui::transparency::clear_background(buf, rows[3], th().bg_surface);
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
    frame.render_widget(
        Paragraph::new(title).style(Style::default().bg(th().bg_surface)),
        cols[0],
    );

    let ready_count = app.backends.iter().filter(|b| b.available).count();
    let total_count = app.backends.len();
    let cfg = app
        .cfg
        .loaded_from
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "no config (defaults)".to_string());
    let wp_badge = if app.wallpaper.is_active() {
        format!("▣ bg {}%  ", app.wallpaper.opacity)
    } else {
        String::new()
    };
    let theme_badge = format!("◇ {}  ", app.theme.display_name());
    let badge = format!("● {ready_count}/{total_count} CLIs  ");
    let cfg_budget = (cols[1].width as usize).saturating_sub(
        wp_badge.chars().count() + theme_badge.chars().count() + badge.chars().count() + 1,
    );
    let mut right_spans = Vec::with_capacity(5);
    if !wp_badge.is_empty() {
        right_spans.push(Span::styled(
            wp_badge,
            Style::default().fg(th().accent_alt).bg(th().bg_surface),
        ));
    }
    right_spans.push(Span::styled(
        theme_badge,
        Style::default().fg(th().accent_cyan).bg(th().bg_surface),
    ));
    right_spans.push(Span::styled(
        badge,
        Style::default()
            .fg(if ready_count > 0 { th().ok } else { th().warn })
            .bg(th().bg_surface)
            .add_modifier(Modifier::BOLD),
    ));
    right_spans.push(Span::styled(
        truncate_end(&cfg, cfg_budget),
        Style::default().fg(th().dim).bg(th().bg_surface),
    ));
    right_spans.push(Span::styled(" ", Style::default().bg(th().bg_surface)));
    let right_line = Line::from(right_spans);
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
    } else if app.wallpaper_modal.is_some() {
        &[
            ("Tab", "section"),
            ("↑↓", "gallery"),
            ("←→", "opacity/fit"),
            ("Ctrl+K", "on exit"),
            ("Ctrl+D", "desktop"),
            ("x", "clear"),
            ("Enter", "save"),
            ("Esc", "revert"),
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
    } else if app.diff_modal.as_ref().is_some_and(|m| m.items.len() > 1) {
        &[
            ("Tab/←→", "next worktree"),
            ("↑↓/wheel", "scroll"),
            ("a/Enter", "apply"),
            ("x", "discard"),
            ("c", "copy path"),
            ("o", "open folder"),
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
    } else if app.backend_picker.is_some() {
        &[
            ("type", "search"),
            ("↑↓", "select"),
            ("Enter", "switch"),
            ("Esc", "close"),
        ]
    } else {
        match app.tab {
            Tab::Backends => &[
                ("↑↓", "select"),
                ("r", "re-detect"),
                ("Q", "quota on/off"),
                ("s", "skills"),
                ("Enter", "use backend"),
                ("Ctrl+G", "IDE session"),
                ("F7", "theme"),
                ("F12", "wallpaper"),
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
                        ("F12", "wallpaper"),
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
                } else if app.slash_menu.is_some() {
                    &[
                        ("↑↓", "select"),
                        ("Enter/Tab", "run command"),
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
                        ("Ctrl+N", "new"),
                        ("F9", "mascot"),
                        ("F7", "theme"),
                        ("F12", "wallpaper"),
                    ]
                } else if matches!(
                    app.run_focus,
                    RunFocus::Field(FieldId::Files | FieldId::Prompt)
                ) {
                    if app.run_options_open {
                        &[
                            ("Enter", "run"),
                            ("/", "cmd"),
                            ("F5", "hide options"),
                            ("@", "file"),
                            ("Ctrl+G", "session"),
                            ("Ctrl+N", "new"),
                            ("F8", "thinking"),
                            ("F9", "mascot"),
                            ("F7", "theme"),
                            ("F12", "wallpaper"),
                        ]
                    } else {
                        &[
                            ("Enter", "run"),
                            ("/", "cmd"),
                            ("F5", "options"),
                            ("@", "file"),
                            ("Ctrl+G", "session"),
                            ("Ctrl+N", "new"),
                            ("F8", "thinking"),
                            ("F9", "mascot"),
                            ("F7", "theme"),
                            ("F12", "wallpaper"),
                            ("Alt+↑", "last"),
                        ]
                    }
                } else {
                    &[
                        ("Tab/↑↓", "field"),
                        ("←→", "cycle"),
                        ("F5/Esc", "hide options"),
                        ("Ctrl+G", "session"),
                        ("F9", "mascot"),
                        ("F7", "theme"),
                        ("F12", "wallpaper"),
                        ("Ctrl+R", "run"),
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
                ("F12", "wallpaper"),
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
