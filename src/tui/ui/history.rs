use super::widgets::*;
use super::*;

// ----- History --------------------------------------------------------------

pub(super) fn draw_history(frame: &mut Frame, area: Rect, app: &mut App) {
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

    let entry = app.history.get(app.history_sel);
    let key = crate::tui::app::HistoryCacheKey::new(
        app.theme,
        app.history.len(),
        app.history_sel,
        entry,
    );
    let mut scroll = app.history_detail_scroll;
    let detail_inner = render_cached_scrollable(
        frame,
        cols[1],
        " Run detail ".to_string(),
        &mut app.history_cache,
        key,
        || history_detail_lines_for(entry),
        &mut scroll,
        app.history_detail_focus,
    );
    app.history_detail_scroll = scroll;
    register_selectable(app, detail_inner);
}

fn history_detail_lines_for(entry: Option<&crate::tui::app::HistoryEntry>) -> Vec<Line<'static>> {
    let Some(entry) = entry else {
        return vec![Line::from(Span::styled(
            "No runs yet — start one in the Run tab with Ctrl+R.",
            Style::default().fg(th().dim),
        ))];
    };

    let mut lines = vec![
        Line::from(Span::styled(
            format!("#{} {}", entry.index, entry.label),
            Style::default()
                .fg(th().accent)
                .add_modifier(Modifier::BOLD),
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
            entry.session_id.clone().unwrap_or_else(|| "-".to_string()),
        ),
        Line::from(""),
        Line::from(Span::styled(
            "prompt",
            Style::default()
                .fg(th().accent)
                .add_modifier(Modifier::BOLD),
        )),
    ];
    for line in entry.prompt.lines() {
        lines.push(Line::from(Span::raw(line.to_string())));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "result",
        Style::default()
            .fg(th().accent)
            .add_modifier(Modifier::BOLD),
    )));
    for line in entry.result.lines() {
        lines.push(Line::from(Span::raw(line.to_string())));
    }
    lines
}
