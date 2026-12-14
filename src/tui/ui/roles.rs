use super::run::{render_selector_row, render_text_row};
use super::widgets::*;
use super::*;

// ----- Roles ----------------------------------------------------------------

pub(super) fn draw_roles(frame: &mut Frame, area: Rect, app: &mut App) {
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

pub(super) fn role_detail_lines(app: &App) -> Vec<Line<'static>> {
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
        Style::default()
            .fg(th().accent)
            .add_modifier(Modifier::BOLD),
    ))];
    if let Some(desc) = &role.description {
        lines.push(Line::from(Span::raw(desc.clone())));
    }
    lines.push(Line::from(""));
    lines.push(kv("backend", role.backend.to_string()));
    lines.push(kv(
        "model",
        role.model
            .clone()
            .unwrap_or_else(|| "(default)".to_string()),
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
        Style::default()
            .fg(th().accent)
            .add_modifier(Modifier::BOLD),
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

pub(super) fn draw_role_editor(frame: &mut Frame, area: Rect, app: &mut App) {
    let see_through = app.transparency > 0 || app.wallpaper.is_active();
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
    let mut prompt_block = surface_block(&prompt_title, focused);
    if see_through {
        prompt_block = prompt_block.style(Style::default().bg(th().bg_canvas).fg(th().text));
    }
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

pub(super) fn draw_template_picker(frame: &mut Frame, area: Rect, app: &mut App) {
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
                Style::default()
                    .fg(th().accent)
                    .add_modifier(Modifier::BOLD),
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
        format!(" Templates ({}) ", picker.templates.len()),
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
                    Style::default().fg(
                        if matches!(tpl.permission, crate::backends::PermissionMode::ReadOnly) {
                            th().ok
                        } else {
                            th().warn
                        },
                    ),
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
            Style::default()
                .fg(th().accent)
                .add_modifier(Modifier::BOLD),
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

pub(super) fn draw_import_modal(frame: &mut Frame, area: Rect, app: &mut App) {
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
        format!(" Discovered ({}) ", modal.candidates.len()),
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
            Style::default()
                .fg(th().accent)
                .add_modifier(Modifier::BOLD),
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
