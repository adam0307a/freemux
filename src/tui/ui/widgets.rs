use super::*;

// ----- helpers --------------------------------------------------------------

pub(super) fn panel_block(title: impl Into<String>, focused: bool) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(Span::styled(
            title.into(),
            Style::default()
                .fg(if focused {
                    th().accent
                } else {
                    th().text_muted
                })
                .add_modifier(bold_if(focused)),
        ))
        .border_style(border_style(focused))
        .style(Style::default().bg(th().bg_canvas).fg(th().text))
}

pub(super) fn surface_block(title: impl Into<String>, focused: bool) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(Span::styled(
            title.into(),
            Style::default()
                .fg(if focused {
                    th().accent_alt
                } else {
                    th().text_muted
                })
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
pub(super) fn render_freemux_logo(bg: Color) -> Vec<Line<'static>> {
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
    let empty_row = vec![0u8; w + 1];
    let mut r = 0usize;
    while r < h {
        let top_row = &grid[r];
        let bot_row = if r + 1 < h { &grid[r + 1] } else { &empty_row };
        let mut spans: Vec<Span<'static>> = Vec::with_capacity(w + 1);
        for (&top, &bot) in top_row.iter().zip(bot_row.iter()) {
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

pub(super) fn quota_color(level: crate::quota::QuotaLevel) -> Color {
    match level {
        crate::quota::QuotaLevel::Ok => th().ok,
        crate::quota::QuotaLevel::Low => th().warn,
        crate::quota::QuotaLevel::Exhausted => th().err,
        crate::quota::QuotaLevel::Unknown => th().dim,
    }
}

pub(super) fn kv(key: &str, value: String) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{key:<13}"), Style::default().fg(th().text_muted)),
        Span::styled(value, Style::default().fg(th().text)),
    ])
}

pub(super) fn register_selectable(app: &mut App, rect: Rect) {
    if rect.width > 0 && rect.height > 0 {
        app.hits.selectable_panes.push(rect);
    }
}

pub(super) fn capture_screen_buffer(
    buf: &ratatui::buffer::Buffer,
    out: &mut crate::tui::app::ScreenBuffer,
) {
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

pub(super) fn apply_selection_highlight(
    buf: &mut ratatui::buffer::Buffer,
    sel: crate::tui::app::MouseSelection,
) {
    let area = buf.area;
    let (start, end) = sel.normalized();
    let min_y = start.1.max(sel.bounds.y).max(area.y);
    let max_y = end
        .1
        .min(
            sel.bounds
                .y
                .saturating_add(sel.bounds.height.saturating_sub(1)),
        )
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

pub(super) fn render_scrollable(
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

pub(super) fn wrapped_rows(line: &Line, width: usize) -> usize {
    if width == 0 {
        return 1;
    }
    let len: usize = line.spans.iter().map(|s| s.content.chars().count()).sum();
    len.div_ceil(width).max(1)
}

pub(super) fn truncate_end(s: &str, width: usize) -> String {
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

pub(super) fn border_style(focused: bool) -> Style {
    if focused {
        Style::default().fg(th().border_focus)
    } else {
        Style::default().fg(th().border_dim)
    }
}

pub(super) fn row_style(selected: bool) -> Style {
    if selected {
        Style::default().bg(th().select_bg)
    } else {
        Style::default().bg(th().bg_canvas)
    }
}

pub(super) fn label_style(focused: bool) -> Style {
    if focused {
        Style::default()
            .fg(th().accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(th().text_muted)
    }
}

pub(super) fn value_style(focused: bool) -> Style {
    if focused {
        Style::default().fg(th().text).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(th().text)
    }
}

pub(super) fn bold_if(cond: bool) -> Modifier {
    if cond {
        Modifier::BOLD
    } else {
        Modifier::empty()
    }
}

pub(super) fn kind_style(kind: ActivityKind) -> Style {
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
