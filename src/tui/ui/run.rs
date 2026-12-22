use super::backends::wrap_words;
use super::widgets::*;
use super::*;

// ----- Run ------------------------------------------------------------------

/// The form grows with a wide terminal so its values stay readable; 46 columns is the floor.
pub(super) fn run_form_width(total: u16) -> u16 {
    (total / 5 * 2).clamp(46, 72)
}

fn chat_prompt_height(app: &App, total_h: u16) -> u16 {
    let prompt_lines = app.prompt.line_count().clamp(1, 5) as u16;
    let desired = prompt_lines.saturating_add(5);
    desired.min(total_h.saturating_sub(4).max(4)).min(total_h)
}

pub(super) fn draw_run(frame: &mut Frame, area: Rect, app: &mut App) {
    app.hits.run_options_toggle = None;
    let prompt_rect = if app.run_options_open {
        let cols = Layout::horizontal([
            Constraint::Length(run_form_width(area.width)),
            Constraint::Min(20),
        ])
        .split(area);
        let p_rect = draw_form(frame, cols[0], app);
        let panes = Layout::vertical([Constraint::Percentage(45), Constraint::Percentage(55)])
            .split(cols[1]);
        draw_activity(frame, panes[0], app);
        draw_result(frame, panes[1], app);
        p_rect
    } else {
        let prompt_h = chat_prompt_height(app, area.height);
        if app.active.is_some() {
            let avail = area.height.saturating_sub(prompt_h);
            let act_h = if avail >= 14 {
                (avail / 2).clamp(8, 14)
            } else {
                (avail / 2).max(2)
            }
            .min(avail.saturating_sub(3).max(2));
            let rows = Layout::vertical([
                Constraint::Min(3),
                Constraint::Length(act_h),
                Constraint::Length(prompt_h),
            ])
            .split(area);
            draw_result(frame, rows[0], app);
            draw_activity(frame, rows[1], app);
            render_prompt(frame, rows[2], app);
            rows[2]
        } else {
            app.hits.activity = None;
            let rows =
                Layout::vertical([Constraint::Min(4), Constraint::Length(prompt_h)]).split(area);
            draw_result(frame, rows[0], app);
            render_prompt(frame, rows[1], app);
            rows[1]
        }
    };
    if matches!(
        app.run_focus,
        RunFocus::Field(FieldId::Files | FieldId::Prompt)
    ) && app.file_picker.is_some()
    {
        draw_file_picker(frame, area, app);
        app.hits.slash_menu = None;
    } else {
        app.hits.file_picker = None;
        if app.run_focus == RunFocus::Field(FieldId::Prompt) && app.slash_menu.is_some() {
            draw_slash_menu(frame, area, prompt_rect, app);
        } else {
            app.hits.slash_menu = None;
        }
    }
}

pub(super) fn draw_slash_menu(frame: &mut Frame, area: Rect, prompt_rect: Rect, app: &mut App) {
    let Some(menu) = app.slash_menu.as_ref() else {
        app.hits.slash_menu = None;
        return;
    };
    let avail_h = prompt_rect.y.saturating_sub(area.y);
    if avail_h < 3 || prompt_rect.width < 12 || menu.matches.is_empty() {
        app.hits.slash_menu = None;
        return;
    }
    let rows_needed = menu.matches.len().clamp(1, 8) as u16;
    let popup_h = (rows_needed + 2).min(avail_h);
    let max_w = area.right().saturating_sub(prompt_rect.x);
    let popup_w = prompt_rect.width.max(38).min(max_w).max(12);
    let popup = Rect {
        x: prompt_rect.x,
        y: prompt_rect.y.saturating_sub(popup_h),
        width: popup_w,
        height: popup_h,
    };

    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(th().border_dim))
        .style(Style::default().bg(th().bg_surface).fg(th().text));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.width == 0 || inner.height == 0 {
        app.hits.slash_menu = None;
        return;
    }
    app.hits.slash_menu = Some(inner);

    let w = inner.width as usize;
    let visible = inner.height as usize;
    let lines: Vec<Line> = menu
        .matches
        .iter()
        .take(visible)
        .enumerate()
        .map(|(i, cmd)| {
            let selected = i == menu.selected;
            let left = format!(" {:<13}", cmd.command());
            let left_len = left.chars().count();
            let desc_budget = w.saturating_sub(left_len + 1);
            let desc = truncate_end(cmd.description(), desc_budget);
            let desc_len = desc.chars().count();
            let pad = w.saturating_sub(left_len + desc_len);
            if selected {
                let row_style = Style::default()
                    .bg(th().accent)
                    .fg(th().ink_dark)
                    .add_modifier(Modifier::BOLD);
                Line::from(vec![
                    Span::styled(left, row_style),
                    Span::styled(desc, row_style),
                    Span::styled(" ".repeat(pad), row_style),
                ])
            } else {
                Line::from(vec![
                    Span::styled(
                        left,
                        Style::default()
                            .bg(th().bg_surface)
                            .fg(th().text)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        desc,
                        Style::default().bg(th().bg_surface).fg(th().text_muted),
                    ),
                    Span::styled(" ".repeat(pad), Style::default().bg(th().bg_surface)),
                ])
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

pub(super) fn draw_file_picker(frame: &mut Frame, area: Rect, app: &mut App) {
    let target = match app.file_picker.as_ref() {
        Some(p) => p.target,
        None => return,
    };
    let popup_w = area.width.saturating_sub(2).min(76);
    let (y, popup_h) = if !app.run_options_open && matches!(target, PickerTarget::Prompt { .. }) {
        let prompt_h = chat_prompt_height(app, area.height);
        let avail_h = area.height.saturating_sub(prompt_h);
        if avail_h < 3 || area.width < 20 {
            return;
        }
        let h = avail_h.min(14);
        (area.bottom().saturating_sub(prompt_h + h), h)
    } else {
        let top_y = match target {
            PickerTarget::Files => area.y.saturating_add(7),
            PickerTarget::Prompt { .. } => area.y.saturating_add(10),
        };
        let avail_h = area.bottom().saturating_sub(top_y);
        if avail_h < 3 || area.width < 20 {
            return;
        }
        (top_y, avail_h.min(14))
    };
    let popup = Rect {
        x: area.x.saturating_add(1),
        y,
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
                &format!(
                    " No files matching \"{}\" in {}",
                    picker.query,
                    picker.root.display()
                ),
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

pub(super) fn draw_form(frame: &mut Frame, area: Rect, app: &mut App) -> Rect {
    let block = panel_block(" Run Options (F5 hide) ", true);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return Rect::default();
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
    rows[header_fields]
}

pub(super) fn render_ide_context_row(
    frame: &mut Frame,
    row: Rect,
    label: &str,
    ctx: Option<&crate::tui::app::AttachedIdeContext>,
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
                format!(
                    "[{}] {} ({}) · {}",
                    c.ide_label, c.short_id, c.mode_label, c.title
                )
            };
            (
                line,
                if focused {
                    Style::default()
                        .fg(th().accent)
                        .add_modifier(Modifier::BOLD)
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

pub(super) fn selector_value(app: &App, field: FieldId) -> String {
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
        FieldId::Worktree => {
            if app.worktree_enabled {
                "on (isolated diff)".to_string()
            } else {
                "off".to_string()
            }
        }
        FieldId::Memory => {
            let n = app
                .thread
                .turns
                .iter()
                .filter(|t| t.status == "success")
                .count();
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
pub(super) fn memory_label(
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
pub(super) fn permission_hint(backend: Option<BackendKind>, mode: PermissionMode) -> &'static str {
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
pub(super) fn render_permission_hint(
    frame: &mut Frame,
    row: Rect,
    app: &App,
    value: &str,
    focused: bool,
) {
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

pub(super) fn render_selector_row(
    frame: &mut Frame,
    row: Rect,
    label: &str,
    value: &str,
    focused: bool,
) {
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

pub(super) fn render_text_row(
    frame: &mut Frame,
    row: Rect,
    label: &str,
    input: &TextInput,
    focused: bool,
    placeholder: Option<&str>,
) {
    let width = (row.width as usize).saturating_sub(LABEL_W);
    let offset = if focused {
        input.scroll_offset(width)
    } else {
        0
    };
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

pub(super) fn render_prompt(frame: &mut Frame, area: Rect, app: &mut App) {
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

    let card_bg = if app.transparency > 0 || app.wallpaper.is_active() {
        th().bg_canvas
    } else {
        th().bg_surface
    };

    // Kilo-inspired recessed dark command bar with a glowing lavender left rail.
    let rail_color = if focused {
        th().accent_alt
    } else {
        th().border_dim
    };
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
                .fg(if focused {
                    th().accent_alt
                } else {
                    th().text_muted
                })
                .add_modifier(bold_if(focused)),
        ))
        .border_style(Style::default().fg(rail_color))
        .style(Style::default().bg(card_bg).fg(th().text));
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
                    .bg(card_bg)
                    .add_modifier(Modifier::ITALIC),
            ))];
            for l in app.last_prompt.lines().take(height.saturating_sub(1)) {
                h.push(Line::from(Span::styled(
                    truncate_end(l, width),
                    Style::default().fg(th().text_muted).bg(card_bg),
                )));
            }
            h
        } else {
            vec![Line::from(Span::styled(
                truncate_end(
                    "Ask anything…  (Enter run · / commands · @ files · Ctrl+G session)",
                    width,
                ),
                Style::default().fg(th().dim).bg(card_bg),
            ))]
        };
        frame.render_widget(
            Paragraph::new(hint_lines).style(Style::default().bg(card_bg)),
            input_area,
        );
    } else {
        let text_style = if selected_all {
            Style::default().bg(th().accent).fg(th().ink_dark)
        } else {
            Style::default().fg(th().text).bg(card_bg)
        };
        let lines: Vec<Line> = wrapped
            .into_iter()
            .map(|l| Line::from(Span::styled(l, text_style)))
            .collect();
        frame.render_widget(
            Paragraph::new(lines).style(Style::default().bg(card_bg)),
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
        let mut extra_tags = Vec::new();
        if !app.run_options_open {
            if app.worktree_enabled {
                extra_tags.push("wt:on".to_string());
            }
            if !app.chain.value().trim().is_empty() {
                extra_tags.push("chain".to_string());
            }
            if app.ide_context.is_some() {
                extra_tags.push("ctx".to_string());
            }
            let nfiles = app.attached_file_count();
            if nfiles > 0 {
                extra_tags.push(format!("{nfiles} files"));
            }
        }
        let extra_str = if extra_tags.is_empty() {
            String::new()
        } else {
            format!(" · {}", extra_tags.join(" · "))
        };

        let pill_text = if app.run_options_open {
            " ▾ F5 Hide "
        } else {
            " F5 Options ▸ "
        };
        let pill_w = pill_text.chars().count() as u16;
        let (left_rect, pill_rect) = if meta_rect.width >= pill_w.saturating_add(14) {
            let parts = Layout::horizontal([Constraint::Min(10), Constraint::Length(pill_w)])
                .split(meta_rect);
            (parts[0], Some(parts[1]))
        } else {
            (meta_rect, None)
        };

        let w = left_rect.width as usize;
        let used_fixed =
            backend_lbl.chars().count() + perm_lbl.chars().count() + extra_str.chars().count() + 7;
        let model_budget = w.saturating_sub(used_fixed);
        let mut meta_spans = vec![
            Span::styled(
                backend_lbl,
                Style::default()
                    .fg(th().accent_alt)
                    .bg(card_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" · ", Style::default().fg(th().dim).bg(card_bg)),
            Span::styled(
                truncate_end(&model_lbl, model_budget),
                Style::default().fg(th().text_muted).bg(card_bg),
            ),
            Span::styled(" · ", Style::default().fg(th().dim).bg(card_bg)),
            Span::styled(perm_lbl, Style::default().fg(th().ok).bg(card_bg)),
        ];
        if !extra_str.is_empty() {
            meta_spans.push(Span::styled(
                extra_str,
                Style::default().fg(th().accent_cyan).bg(card_bg),
            ));
        }
        frame.render_widget(
            Paragraph::new(Line::from(meta_spans)).style(Style::default().bg(card_bg)),
            left_rect,
        );
        if let Some(pr) = pill_rect {
            app.hits.run_options_toggle = Some(pr);
            let pill = Span::styled(
                pill_text,
                Style::default()
                    .fg(th().ink_dark)
                    .bg(th().accent_alt)
                    .add_modifier(Modifier::BOLD),
            );
            frame.render_widget(Paragraph::new(Line::from(pill)), pr);
        }
    }

    if focused {
        let cy = input_area.y + cur_y as u16;
        let cx = input_area.x + cur_x as u16;
        frame.set_cursor_position((cx, cy));
    }
}

/// Shown one per run under the activity log. Keep each short enough for two narrow lines.
pub(crate) const TIPS: &[&str] = &[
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
pub(super) fn draw_tip(frame: &mut Frame, inner: Rect, app: &App) -> Rect {
    if app.active.is_none() || inner.height < 5 {
        return inner;
    }
    let tip = TIPS[app.tip_idx % TIPS.len()];
    let text = format!("Tip: {tip}");
    let rows = if text.chars().count() > inner.width as usize {
        2
    } else {
        1
    };
    let [log, tip_area] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(rows)]).areas(inner);
    frame.render_widget(
        Paragraph::new(Span::styled(text, Style::default().fg(th().dim))).wrap(Wrap { trim: true }),
        tip_area,
    );
    log
}

pub(super) fn mascot_palette() -> mascot::Palette {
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
pub(super) fn mascot_accent(theme: Theme) -> Color {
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
pub(super) const ACTIVITY_MAX_ROWS: usize = 3;

/// Wrap a log entry, indenting continuation rows so entries stay apart.
pub(super) fn activity_rows(text: &str, width: usize) -> Vec<String> {
    if display_width(text) <= width {
        return vec![text.to_string()];
    }
    let mut rows = wrap_words(text, width.saturating_sub(2));
    let cut = rows.len() > ACTIVITY_MAX_ROWS;
    rows.truncate(ACTIVITY_MAX_ROWS);
    for row in rows.iter_mut().skip(1) {
        row.insert_str(0, "  ");
    }
    if cut && let Some(last) = rows.last_mut() {
        *last = truncate_with_ellipsis(last, width);
    }
    rows
}

pub(super) fn draw_activity(frame: &mut Frame, area: Rect, app: &mut App) {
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

fn welcome_guide_lines() -> Vec<Line<'static>> {
    vec![
        Line::from(vec![
            Span::styled("● ", Style::default().fg(th().accent_alt)),
            Span::styled(
                "Enter  ",
                Style::default().fg(th().text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "Run prompt on {} CLIs · Shift+Enter newline",
                    BackendKind::all().len()
                ),
                Style::default().fg(th().text_muted),
            ),
        ]),
        Line::from(vec![
            Span::styled("● ", Style::default().fg(th().accent)),
            Span::styled(
                "F5     ",
                Style::default().fg(th().text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "Run Options (Backend, Model, Chain, Worktree, Cwd, Files)",
                Style::default().fg(th().text_muted),
            ),
        ]),
        Line::from(vec![
            Span::styled("● ", Style::default().fg(th().ok)),
            Span::styled(
                "Ctrl+G ",
                Style::default().fg(th().text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "Attach IDE / [MUX] session (0 credits)",
                Style::default().fg(th().text_muted),
            ),
        ]),
        Line::from(vec![
            Span::styled("● ", Style::default().fg(th().warn)),
            Span::styled(
                "F6     ",
                Style::default().fg(th().text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "Review isolated git worktree diff & Apply",
                Style::default().fg(th().text_muted),
            ),
        ]),
    ]
}

pub(super) fn draw_result(frame: &mut Frame, area: Rect, app: &mut App) {
    let focused = app.run_focus == RunFocus::Result;
    app.hits.result = Some(area);

    let is_empty_welcome = app.chat_turns.is_empty()
        && app.result.is_none()
        && app.active.is_none()
        && app.thread.base_session.is_none();

    if is_empty_welcome {
        let title = if app.run_options_open {
            " Chat "
        } else {
            " Chat · F5 Options "
        };
        let block = panel_block(title, focused);
        let mut inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        register_selectable(app, inner);

        // Give the octopus mascot its own bottom lane inside Chat so every F9 size fits.
        if !app.run_options_open
            && let Some(lane_h) = app.mascot.fit(inner.width, inner.height)
        {
            let [welcome_area, lane] =
                Layout::vertical([Constraint::Min(3), Constraint::Length(lane_h)]).areas(inner);
            app.mascot.place(Some(lane));
            inner = welcome_area;
        }

        if inner.height >= 10 && inner.width >= 56 {
            let mut lines = Vec::new();
            let content_h = 11usize;
            let top_pad = (inner.height as usize).saturating_sub(content_h) / 2;
            for _ in 0..top_pad {
                lines.push(Line::from(""));
            }
            lines.extend(render_freemux_logo(th().bg_canvas));
            lines.push(Line::from(""));
            lines.extend(welcome_guide_lines());
            frame.render_widget(Paragraph::new(lines).alignment(Alignment::Center), inner);
        } else if inner.height >= 4 && inner.width >= 56 {
            frame.render_widget(
                Paragraph::new(welcome_guide_lines()).alignment(Alignment::Center),
                inner,
            );
        } else {
            let msg = Line::from(Span::styled(
                "Ask anything below (Enter run · F5 options).",
                Style::default().fg(th().dim),
            ));
            frame.render_widget(Paragraph::new(msg), inner);
        }
        return;
    }

    let nturns = app.chat_turns.len();
    let title = {
        let mut parts = vec![if nturns > 0 {
            format!("Chat · {nturns} turn{}", if nturns == 1 { "" } else { "s" })
        } else {
            "Chat".to_string()
        }];
        if let Some(r) = &app.result {
            parts.push(format!(
                "{} · {:.1}s",
                r.status,
                r.execution_time_ms as f64 / 1000.0
            ));
        } else if app.active.is_some() {
            parts.push("running".to_string());
        }
        if !app.run_options_open {
            parts.push("F5 Options".to_string());
        }
        format!(" {} ", parts.join(" · "))
    };
    let block = panel_block(&title, focused);
    let mut inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    // When Activity is hidden after a run, keep the mascot in Chat so reactions & F9 stay visible.
    if !app.run_options_open
        && app.active.is_none()
        && let Some(lane_h) = app.mascot.fit(inner.width, inner.height)
    {
        let [chat_area, lane] =
            Layout::vertical([Constraint::Min(3), Constraint::Length(lane_h)]).areas(inner);
        app.mascot.place(Some(lane));
        inner = chat_area;
    }
    let key = crate::tui::app::ResultCacheKey::from_app(app);
    if app.result_cache.key.as_ref() != Some(&key) {
        let lines = result_lines(app);
        app.result_cache.lines = lines;
        app.result_cache.key = Some(key);
        app.result_cache.wrapped_width = 0;
        app.result_cache.row_offsets.clear();
        #[cfg(test)]
        {
            app.result_cache.build_count += 1;
        }
    }
    let width = inner.width as usize;
    if app.result_cache.wrapped_width != width
        || app.result_cache.row_offsets.len() != app.result_cache.lines.len() + 1
    {
        app.result_cache.row_offsets = wrapped_row_offsets(&app.result_cache.lines, width);
        app.result_cache.wrapped_width = width;
        #[cfg(test)]
        {
            app.result_cache.wrap_count += 1;
        }
    }
    render_wrapped_viewport(
        frame,
        inner,
        &app.result_cache.lines,
        &app.result_cache.row_offsets,
        &mut app.result_scroll,
    );
    register_selectable(app, inner);
}

fn push_chat_turn_lines(lines: &mut Vec<Line<'static>>, turn: &crate::tui::app::ChatTurn) {
    if !turn.prompt.trim().is_empty() {
        lines.push(Line::from(Span::styled(
            "▸ You",
            Style::default()
                .fg(th().accent)
                .add_modifier(Modifier::BOLD),
        )));
        for line in turn.prompt.lines() {
            lines.push(Line::from(Span::styled(
                format!("  {line}"),
                Style::default().fg(th().text_muted),
            )));
        }
        lines.push(Line::from(""));
    }

    let status_color = match turn.status.as_str() {
        "success" => th().ok,
        "timeout" | "cancelled" | "verify_failed" => th().warn,
        _ => th().err,
    };
    let mut header = vec![
        Span::styled(
            format!("◆ {}", turn.backend),
            Style::default()
                .fg(th().accent_alt)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" · {}", turn.model.as_deref().unwrap_or("(default)")),
            Style::default().fg(th().dim),
        ),
    ];
    if let Some(ms) = turn.elapsed_ms {
        header.push(Span::styled(
            format!(" · {:.1}s", ms as f64 / 1000.0),
            Style::default().fg(th().dim),
        ));
    }
    header.push(Span::styled(
        format!(" · {}", turn.status),
        Style::default()
            .fg(status_color)
            .add_modifier(Modifier::BOLD),
    ));
    if let Some(sid) = &turn.session_id {
        header.push(Span::styled(
            format!(" · {sid}"),
            Style::default().fg(th().dim),
        ));
    }
    lines.push(Line::from(header));

    if let Some(orig) = turn.fallback_from {
        let outcome = if turn.status == "success" {
            " (auto-recovered)"
        } else {
            ""
        };
        lines.push(Line::from(Span::styled(
            format!("  fallback: {orig} -> {}{outcome}", turn.backend),
            Style::default().fg(th().warn),
        )));
    }
    for failure in &turn.attempt_failures {
        // Zero when the backend never ran, e.g. because its quota was used up.
        let elapsed = if failure.elapsed_ms > 0 {
            format!(", {:.1}s", failure.elapsed_ms as f64 / 1000.0)
        } else {
            String::new()
        };
        lines.push(Line::from(Span::styled(
            format!(
                "    {} ({}{elapsed}): {}",
                failure.backend, failure.status, failure.reason
            ),
            Style::default().fg(th().dim),
        )));
    }
    if let Some(wt) = &turn.worktree_summary {
        lines.push(Line::from(Span::styled(
            format!("  worktree: {wt}"),
            Style::default().fg(th().ok),
        )));
    }
    if !turn.result.trim().is_empty() {
        for line in turn.result.lines() {
            lines.push(Line::from(Span::styled(
                line.to_string(),
                Style::default().fg(th().text),
            )));
        }
    }
}

pub(super) fn result_lines(app: &App) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();

    if let Some(base) = &app.thread.base_session {
        lines.push(Line::from(vec![
            Span::styled(
                format!("⊕ [{} {}] ", base.ide_label, base.short_id),
                Style::default()
                    .fg(th().accent_cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{} ({})", base.title, base.mode_label),
                Style::default().fg(th().text_muted),
            ),
        ]));
        lines.push(Line::from(""));
    }

    if !app.chat_turns.is_empty() {
        for (idx, turn) in app.chat_turns.iter().enumerate() {
            if idx > 0 {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "────────────────────────────────────────",
                    Style::default().fg(th().border_dim),
                )));
                lines.push(Line::from(""));
            }
            push_chat_turn_lines(&mut lines, turn);
        }
        if let Some(wt) = app.result.as_ref().and_then(|r| r.worktree.as_ref()) {
            lines.push(Line::from(Span::styled(
                format!("  wt path: {} (Ctrl+Y copy)", wt.worktree_path),
                Style::default().fg(th().dim),
            )));
        }
    } else if let Some(res) = &app.result {
        let turn = crate::tui::app::ChatTurn {
            prompt: app.result_prompt.clone(),
            backend: res.backend.to_string(),
            model: res.model.clone(),
            status: res.status.clone(),
            elapsed_ms: Some(res.execution_time_ms),
            session_id: res.session_id.clone(),
            fallback_from: res.fallback_from,
            attempt_failures: res.attempt_failures.clone(),
            worktree_summary: res.worktree.as_ref().map(|wt| {
                format!(
                    "{} file(s) (+{} -{}) · F6 review & Apply",
                    wt.files_changed, wt.insertions, wt.deletions
                )
            }),
            result: res.result.clone(),
        };
        push_chat_turn_lines(&mut lines, &turn);
    }

    if let Some(active) = &app.active {
        if !lines.is_empty() {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "────────────────────────────────────────",
                Style::default().fg(th().border_dim),
            )));
            lines.push(Line::from(""));
        }
        if !app.result_prompt.trim().is_empty() {
            lines.push(Line::from(Span::styled(
                "▸ You",
                Style::default()
                    .fg(th().accent)
                    .add_modifier(Modifier::BOLD),
            )));
            for line in app.result_prompt.lines().take(8) {
                lines.push(Line::from(Span::styled(
                    format!("  {line}"),
                    Style::default().fg(th().text_muted),
                )));
            }
            lines.push(Line::from(""));
        }
        lines.push(Line::from(Span::styled(
            format!("◆ {} · running {}…", active.backend, active.label),
            Style::default().fg(th().warn).add_modifier(Modifier::BOLD),
        )));
        if let Some(wt) = &app.last_worktree_path {
            lines.push(Line::from(Span::styled(
                format!("  worktree: {wt} (Ctrl+Y copy)"),
                Style::default().fg(th().dim),
            )));
        }
    }

    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            "Ask anything below (Enter run · F5 options).",
            Style::default().fg(th().dim),
        )));
    }
    lines
}
