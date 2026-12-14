use ratatui::buffer::CellWidth;

use super::run::mascot_palette;
use super::widgets::*;
use super::*;

// ----- Backends -------------------------------------------------------------

pub(super) fn draw_backends(frame: &mut Frame, area: Rect, app: &mut App) {
    let show_hero = area.height >= 21 && area.width >= 64;
    // The quota rows make Detail taller; give it that room only when every backend row
    // (plus header and borders) still fits, otherwise fall back to the compact panel.
    let hero_h: u16 = if show_hero { 6 } else { 0 };
    let list_needed = app.backends.len() as u16 + 3;
    let detail_h: u16 = if area.height >= hero_h + list_needed + 12 {
        12
    } else {
        8
    };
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
        let rows = Layout::vertical([Constraint::Min(8), Constraint::Length(detail_h)]).split(area);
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
        Style::default()
            .fg(th().text_muted)
            .add_modifier(Modifier::BOLD),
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
            Some(q) => (
                crate::quota::display::cell(q, now),
                quota_color(crate::quota::effective_level(q, now)),
            ),
            None if !crate::quota::is_enabled() && b.available => ("off (Q)".to_string(), th().dim),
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
                Span::styled(format!("{:<9}", status), Style::default().fg(status_color)),
                Span::styled(
                    format!("{:<22}", truncate_end(&quota_text, 21)),
                    Style::default().fg(quota_fg),
                ),
                Span::styled(format!("{:<24}", resolution), Style::default().fg(th().dim)),
                Span::styled(
                    truncate_end(&command, cmd_width),
                    Style::default().fg(th().dim),
                ),
            ])
            .style(row_style(selected)),
        );
    }

    // Keep the header fixed and scroll the rows so the selection stays visible.
    let visible = (inner.height as usize).saturating_sub(1).max(1);
    let total = lines.len() - 1;
    let offset = (app.backend_sel + 1)
        .saturating_sub(visible)
        .min(total.saturating_sub(visible));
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
    let detail_inner = render_scrollable(
        frame,
        detail_area,
        " Detail ".to_string(),
        detail,
        &mut scroll,
        false,
    );
    register_selectable(app, detail_inner);
}

pub(super) fn draw_logo_hero(frame: &mut Frame, area: Rect, app: &App) {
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
                crate::quota::effective_level(q, crate::quota::now_unix())
                    == crate::quota::QuotaLevel::Exhausted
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
    spans.push(Span::styled(
        "Ctrl+G ",
        Style::default()
            .fg(th().accent_alt)
            .add_modifier(Modifier::BOLD),
    ));
    spans.push(Span::styled(
        "shared IDE memory",
        Style::default().fg(th().text_muted),
    ));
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

pub(super) fn backend_detail_lines(app: &App) -> Vec<Line<'static>> {
    let Some(b) = app.backends.get(app.backend_sel) else {
        return Vec::new();
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                format!("{} ", b.backend),
                Style::default()
                    .fg(th().accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if b.available { "ready" } else { "missing" },
                Style::default().fg(if b.available { th().ok } else { th().err }),
            ),
        ]),
        kv(
            "resolution",
            b.resolution_kind
                .map(|r| format!("{r:?}"))
                .unwrap_or_else(|| "-".to_string()),
        ),
        kv(
            "program",
            b.program.clone().unwrap_or_else(|| "-".to_string()),
        ),
        kv(
            "prefix args",
            if b.prefix_args.is_empty() {
                "-".to_string()
            } else {
                b.prefix_args.join(" ")
            },
        ),
        kv("capabilities", b.capabilities.summary_tags().join(" · ")),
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

/// Greedy word wrap to `width` terminal cells (long words are split).
pub(super) fn wrap_words(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for para in text.lines() {
        let mut line = String::new();
        let mut len = 0usize;
        for word in para.split_whitespace() {
            let word_span = Span::raw(word);
            let graphemes: Vec<(&str, usize)> = word_span
                .styled_graphemes(Style::default())
                .map(|g| (g.symbol, g.symbol.cell_width() as usize))
                .collect();
            let mut idx = 0usize;
            while idx < graphemes.len() {
                let rem_w: usize = graphemes[idx..].iter().map(|&(_, w)| w).sum();
                if rem_w <= width {
                    break;
                }
                if len > 0 {
                    out.push(std::mem::take(&mut line));
                    len = 0;
                }
                let mut chunk = String::new();
                let mut chunk_w = 0usize;
                while idx < graphemes.len() {
                    let (sym, w) = graphemes[idx];
                    if chunk_w > 0 && chunk_w + w > width {
                        break;
                    }
                    chunk.push_str(sym);
                    chunk_w += w;
                    idx += 1;
                    if chunk_w >= width {
                        break;
                    }
                }
                out.push(chunk);
            }
            if idx >= graphemes.len() {
                continue;
            }
            let wlen: usize = graphemes[idx..].iter().map(|&(_, w)| w).sum();
            if len > 0 && len + 1 + wlen > width {
                out.push(std::mem::take(&mut line));
                len = 0;
            }
            if len > 0 {
                line.push(' ');
                len += 1;
            }
            for &(sym, _) in &graphemes[idx..] {
                line.push_str(sym);
            }
            len += wlen;
        }
        out.push(line);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}
