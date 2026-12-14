use std::collections::VecDeque;

use ratatui::buffer::CellWidth;
use ratatui::text::StyledGrapheme;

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

    let row_offsets = wrapped_row_offsets(&lines, inner.width as usize);
    render_wrapped_viewport(frame, inner, &lines, &row_offsets, scroll);
    inner
}

/// Renders a scrollable panel using `cache` so `Line` construction and row wrapping are skipped
/// across scroll-only frames.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_cached_scrollable<K: PartialEq>(
    frame: &mut Frame,
    area: Rect,
    title: String,
    cache: &mut crate::tui::app::ScrollLinesCache<K>,
    key: K,
    build_lines: impl FnOnce() -> Vec<Line<'static>>,
    scroll: &mut usize,
    focused: bool,
) -> Rect {
    let block = panel_block(&title, focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return Rect::default();
    }

    if cache.key.as_ref() != Some(&key) {
        cache.lines = build_lines();
        cache.key = Some(key);
        cache.wrapped_width = 0;
        cache.row_offsets.clear();
        #[cfg(test)]
        {
            cache.build_count += 1;
        }
    }

    let width = inner.width as usize;
    if cache.wrapped_width != width || cache.row_offsets.len() != cache.lines.len() + 1 {
        cache.row_offsets = wrapped_row_offsets(&cache.lines, width);
        cache.wrapped_width = width;
        #[cfg(test)]
        {
            cache.wrap_count += 1;
        }
    }

    render_wrapped_viewport(frame, inner, &cache.lines, &cache.row_offsets, scroll);
    inner
}

/// Renders the visible window of wrapped `lines` using precomputed prefix-sum `row_offsets`,
/// avoiding `u16` scroll overflow even when total wrapped rows exceed `u16::MAX`.
pub(super) fn render_wrapped_viewport(
    frame: &mut Frame,
    inner: Rect,
    lines: &[Line<'static>],
    row_offsets: &[usize],
    scroll: &mut usize,
) {
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let width = inner.width as usize;
    let height = inner.height as usize;
    let total_rows = row_offsets.last().copied().unwrap_or(0);
    let max = total_rows.saturating_sub(height);
    if *scroll > max {
        *scroll = max;
    }

    let base_style = Style::default().bg(th().bg_canvas).fg(th().text);
    if lines.is_empty() || total_rows == 0 {
        frame.render_widget(
            Paragraph::new(Vec::<Line<'static>>::new()).style(base_style),
            inner,
        );
        return;
    }

    let start_idx = row_offsets
        .partition_point(|&off| off <= *scroll)
        .saturating_sub(1)
        .min(lines.len().saturating_sub(1));
    let intra_line_skip = scroll.saturating_sub(row_offsets[start_idx]);
    let end_row = scroll.saturating_add(height);
    let end_idx = row_offsets
        .partition_point(|&off| off < end_row)
        .clamp(start_idx + 1, lines.len());

    if let Ok(skip_u16) = u16::try_from(intra_line_skip) {
        let paragraph = Paragraph::new(lines[start_idx..end_idx].to_vec())
            .wrap(Wrap { trim: false })
            .scroll((skip_u16, 0))
            .style(base_style);
        frame.render_widget(paragraph, inner);
        return;
    }

    let head = wrap_line_window(&lines[start_idx], width, intra_line_skip, height);
    let head_h = head.len().min(height) as u16;
    if head_h > 0 {
        let head_area = Rect {
            height: head_h,
            ..inner
        };
        frame.render_widget(Paragraph::new(head).style(base_style), head_area);
    }

    let rem_h = inner.height.saturating_sub(head_h);
    if rem_h > 0 {
        let tail_area = Rect {
            y: inner.y.saturating_add(head_h),
            height: rem_h,
            ..inner
        };
        let tail_lines = if start_idx + 1 < end_idx {
            lines[start_idx + 1..end_idx].to_vec()
        } else {
            Vec::new()
        };
        frame.render_widget(
            Paragraph::new(tail_lines)
                .wrap(Wrap { trim: false })
                .style(base_style),
            tail_area,
        );
    }
}

/// Computes cumulative wrapped row offsets (`offsets.len() == lines.len() + 1`) for `Wrap { trim: false }`.
pub(super) fn wrapped_row_offsets(lines: &[Line<'_>], width: usize) -> Vec<usize> {
    let mut offsets = Vec::with_capacity(lines.len() + 1);
    offsets.push(0);
    let mut total = 0usize;
    let mut pending_ws = VecDeque::new();
    for line in lines {
        total = total.saturating_add(wrapped_rows_with_buf(line, width, &mut pending_ws));
        offsets.push(total);
    }
    offsets
}

#[cfg(test)]
pub(super) fn wrapped_rows(line: &Line<'_>, width: usize) -> usize {
    wrapped_rows_with_buf(line, width, &mut VecDeque::new())
}

/// Counts how many rows `Paragraph::wrap(Wrap { trim: false })` produces for `line` at `width`.
fn wrapped_rows_with_buf(
    line: &Line<'_>,
    width: usize,
    pending_ws: &mut VecDeque<usize>,
) -> usize {
    if width == 0 {
        return 1;
    }
    pending_ws.clear();

    let mut rows = 0usize;
    let mut pending_line_empty = true;
    let mut line_width = 0usize;
    let mut word_empty = true;
    let mut word_width = 0usize;
    let mut whitespace_width = 0usize;
    let mut non_whitespace_previous = false;

    for grapheme in line.styled_graphemes(Style::default()) {
        let is_whitespace = grapheme.is_whitespace();
        let symbol_width = grapheme.symbol.cell_width() as usize;
        if symbol_width > width {
            continue;
        }

        let word_found = non_whitespace_previous && is_whitespace;
        let untrimmed_overflow = pending_line_empty
            && word_width
                .saturating_add(whitespace_width)
                .saturating_add(symbol_width)
                > width;

        if word_found || untrimmed_overflow {
            if !pending_ws.is_empty() {
                pending_line_empty = false;
                pending_ws.clear();
            }
            line_width = line_width.saturating_add(whitespace_width);
            if !word_empty {
                pending_line_empty = false;
                word_empty = true;
            }
            line_width = line_width.saturating_add(word_width);
            whitespace_width = 0;
            word_width = 0;
        }

        let line_full = line_width >= width;
        let pending_word_overflow = symbol_width > 0
            && line_width
                .saturating_add(whitespace_width)
                .saturating_add(word_width)
                >= width;

        if line_full || pending_word_overflow {
            let mut remaining_width = width.saturating_sub(line_width);
            rows = rows.saturating_add(1);
            pending_line_empty = true;
            line_width = 0;

            while let Some(&w) = pending_ws.front() {
                if w > remaining_width {
                    break;
                }
                whitespace_width -= w;
                remaining_width -= w;
                pending_ws.pop_front();
            }

            if is_whitespace && pending_ws.is_empty() {
                continue;
            }
        }

        if is_whitespace {
            whitespace_width = whitespace_width.saturating_add(symbol_width);
            pending_ws.push_back(symbol_width);
        } else {
            word_width = word_width.saturating_add(symbol_width);
            word_empty = false;
        }

        non_whitespace_previous = !is_whitespace;
    }

    if !pending_ws.is_empty() || !word_empty {
        pending_line_empty = false;
    }
    if !pending_line_empty {
        rows = rows.saturating_add(1);
    }

    rows.max(1)
}

/// Wraps a single `Line` under `Wrap { trim: false }` rules and returns only rows `[skip .. skip + take)`.
fn wrap_line_window(
    line: &Line<'_>,
    width: usize,
    skip: usize,
    take: usize,
) -> Vec<Line<'static>> {
    if width == 0 || take == 0 {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(take);
    let mut row_idx = 0usize;
    let alignment = line.alignment;

    let mut push_row = |row_idx: &mut usize, graphemes: &[StyledGrapheme<'_>]| -> bool {
        if *row_idx >= skip && out.len() < take {
            let mut spans: Vec<Span<'static>> = Vec::new();
            let mut cur_style: Option<Style> = None;
            let mut cur_text = String::new();
            for g in graphemes {
                if cur_style == Some(g.style) {
                    cur_text.push_str(g.symbol);
                } else {
                    if let Some(style) = cur_style.replace(g.style) {
                        spans.push(Span::styled(std::mem::take(&mut cur_text), style));
                    }
                    cur_text.push_str(g.symbol);
                }
            }
            if let Some(style) = cur_style {
                spans.push(Span::styled(cur_text, style));
            }
            let mut wrapped = Line::from(spans);
            if let Some(align) = alignment {
                wrapped = wrapped.alignment(align);
            }
            out.push(wrapped);
        }
        *row_idx = row_idx.saturating_add(1);
        out.len() >= take
    };

    let mut pending_line: Vec<StyledGrapheme<'_>> = Vec::new();
    let mut pending_word: Vec<StyledGrapheme<'_>> = Vec::new();
    let mut pending_ws: VecDeque<StyledGrapheme<'_>> = VecDeque::new();
    let mut line_width = 0usize;
    let mut word_width = 0usize;
    let mut whitespace_width = 0usize;
    let mut non_whitespace_previous = false;
    let mut stopped_early = false;

    for grapheme in line.styled_graphemes(Style::default()) {
        let is_whitespace = grapheme.is_whitespace();
        let symbol_width = grapheme.symbol.cell_width() as usize;
        if symbol_width > width {
            continue;
        }

        let word_found = non_whitespace_previous && is_whitespace;
        let untrimmed_overflow = pending_line.is_empty()
            && word_width
                .saturating_add(whitespace_width)
                .saturating_add(symbol_width)
                > width;

        if word_found || untrimmed_overflow {
            pending_line.extend(pending_ws.drain(..));
            line_width = line_width.saturating_add(whitespace_width);
            pending_line.append(&mut pending_word);
            line_width = line_width.saturating_add(word_width);
            whitespace_width = 0;
            word_width = 0;
        }

        let line_full = line_width >= width;
        let pending_word_overflow = symbol_width > 0
            && line_width
                .saturating_add(whitespace_width)
                .saturating_add(word_width)
                >= width;

        if line_full || pending_word_overflow {
            let mut remaining_width = width.saturating_sub(line_width);
            let done = push_row(&mut row_idx, &pending_line);
            pending_line.clear();
            line_width = 0;
            if done {
                stopped_early = true;
                break;
            }

            while let Some(g) = pending_ws.front() {
                let w = g.symbol.cell_width() as usize;
                if w > remaining_width {
                    break;
                }
                whitespace_width -= w;
                remaining_width -= w;
                pending_ws.pop_front();
            }

            if is_whitespace && pending_ws.is_empty() {
                continue;
            }
        }

        if is_whitespace {
            whitespace_width = whitespace_width.saturating_add(symbol_width);
            pending_ws.push_back(grapheme);
        } else {
            word_width = word_width.saturating_add(symbol_width);
            pending_word.push(grapheme);
        }

        non_whitespace_previous = !is_whitespace;
    }

    if !stopped_early {
        pending_line.extend(pending_ws.drain(..));
        pending_line.append(&mut pending_word);
        if !pending_line.is_empty() || row_idx == 0 {
            let _ = push_row(&mut row_idx, &pending_line);
        }
    }

    out
}

pub(super) fn display_width(s: &str) -> usize {
    Span::raw(s)
        .styled_graphemes(Style::default())
        .map(|g| g.symbol.cell_width() as usize)
        .sum()
}

pub(super) fn truncate_with_ellipsis(s: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let budget = width.saturating_sub(1);
    let mut out = String::new();
    let mut used = 0usize;
    for g in Span::raw(s).styled_graphemes(Style::default()) {
        let w = g.symbol.cell_width() as usize;
        if used + w > budget {
            break;
        }
        out.push_str(g.symbol);
        used += w;
    }
    out.push('…');
    out
}

pub(super) fn truncate_end(s: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if display_width(s) <= width {
        return s.to_string();
    }
    truncate_with_ellipsis(s, width)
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
