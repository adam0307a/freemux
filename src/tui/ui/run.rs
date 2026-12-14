use super::backends::wrap_words;
use super::widgets::*;
use super::*;

// ----- Run ------------------------------------------------------------------

/// The form grows with a wide terminal so its values stay readable; 46 columns is the floor.
pub(super) fn run_form_width(total: u16) -> u16 {
    (total / 5 * 2).clamp(46, 72)
}

pub(super) fn draw_run(frame: &mut Frame, area: Rect, app: &mut App) {
    let cols = Layout::horizontal([
        Constraint::Length(run_form_width(area.width)),
        Constraint::Min(20),
    ])
    .split(area);
    draw_form(frame, cols[0], app);
    let panes =
        Layout::vertical([Constraint::Percentage(45), Constraint::Percentage(55)]).split(cols[1]);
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

pub(super) fn draw_file_picker(frame: &mut Frame, area: Rect, app: &mut App) {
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

pub(super) fn draw_form(frame: &mut Frame, area: Rect, app: &mut App) {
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
                    "Ask anything…  (Enter to run · @ files · Ctrl+G IDE session)",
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
        let w = meta_rect.width as usize;
        let used_fixed = backend_lbl.chars().count() + perm_lbl.chars().count() + 6;
        let model_budget = w.saturating_sub(used_fixed);
        let meta_line = Line::from(vec![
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
        ]);
        frame.render_widget(
            Paragraph::new(meta_line).style(Style::default().bg(card_bg)),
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

pub(super) fn draw_result(frame: &mut Frame, area: Rect, app: &mut App) {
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
                Span::styled(
                    "Ctrl+G ",
                    Style::default().fg(th().text).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    "Attach IDE / [MUX] session (0 credits)",
                    Style::default().fg(th().text_muted),
                ),
            ]));
            lines.push(Line::from(vec![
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
            ]));
            lines.push(Line::from(vec![
                Span::styled("● ", Style::default().fg(th().warn)),
                Span::styled(
                    "F6     ",
                    Style::default().fg(th().text).add_modifier(Modifier::BOLD),
                ),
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

pub(super) fn result_lines(app: &App) -> Vec<Line<'static>> {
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
                    Style::default()
                        .fg(th().accent)
                        .add_modifier(Modifier::BOLD),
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
            Style::default()
                .fg(th().accent)
                .add_modifier(Modifier::BOLD),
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
        Style::default()
            .fg(th().accent)
            .add_modifier(Modifier::BOLD),
    )));
    for line in res.result.lines() {
        lines.push(Line::from(Span::raw(line.to_string())));
    }
    lines
}
