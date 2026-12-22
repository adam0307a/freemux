use super::backends::wrap_words;
use super::run::render_text_row;
use super::widgets::*;
use super::*;

/// Rows of the `F6` list before it scrolls.
const DIFF_LIST_MAX_ROWS: usize = 5;

pub(super) fn draw_diff_modal(frame: &mut Frame, area: Rect, app: &mut App) {
    let theme = app.theme;
    let Some(modal) = app.diff_modal.as_mut() else {
        return;
    };

    app.hits.diff_list = None;
    let Some(current) = modal.current() else {
        let block = panel_block(" Worktree Diff Review ", true);
        let inner = block.inner(area);
        frame.render_widget(block, area);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                " Looking for worktree changes…",
                Style::default().fg(th().dim),
            ))),
            inner,
        );
        return;
    };

    // The list only takes room when there is something to choose from.
    let list_height = match modal.items.len() {
        0 | 1 => 0,
        n => n.min(DIFF_LIST_MAX_ROWS) as u16 + 2,
    };
    let rows = Layout::vertical([
        Constraint::Length(4),
        Constraint::Length(list_height),
        Constraint::Min(6),
    ])
    .split(area);
    let title = if current.includes_uncommitted {
        " Worktree Diff Review (isolated git worktree · includes uncommitted changes · main repo untouched) "
    } else {
        " Worktree Diff Review (isolated git worktree · main repo untouched) "
    };
    let header_block = panel_block(title, true);
    let header_inner = header_block.inner(rows[0]);
    frame.render_widget(header_block, rows[0]);

    if header_inner.height >= 2 {
        let actions_line = if let Some(busy_msg) = modal.busy {
            Line::from(vec![
                Span::styled(" Status: ", Style::default().fg(th().dim)),
                Span::styled(
                    format!(" {busy_msg} "),
                    Style::default()
                        .fg(th().ink_dark)
                        .bg(th().warn)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(" [↑/↓] Scroll ", Style::default().fg(th().dim)),
                Span::raw("  "),
                Span::styled(" [c] Copy path ", Style::default().fg(th().accent)),
                Span::raw("  "),
                Span::styled(" [o] Open folder ", Style::default().fg(th().accent)),
            ])
        } else {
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
                    Style::default()
                        .fg(th().accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(" [Esc] Close ", Style::default().fg(th().dim)),
            ])
        };
        let info_lines = vec![
            Line::from(vec![
                Span::styled(" Changes: ", Style::default().fg(th().dim)),
                Span::styled(
                    format!("{} file(s) ", current.files_changed),
                    Style::default().fg(th().text).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("+{} ", current.insertions),
                    Style::default().fg(th().ok).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("-{} ", current.deletions),
                    Style::default().fg(th().err).add_modifier(Modifier::BOLD),
                ),
                Span::styled("  Repo: ", Style::default().fg(th().dim)),
                Span::raw(current.repo_root.clone()),
                Span::styled(
                    if modal.scanning {
                        "  looking for more…".to_string()
                    } else if modal.elsewhere > 0 {
                        format!("  {} more in other projects", modal.elsewhere)
                    } else {
                        String::new()
                    },
                    Style::default().fg(th().dim),
                ),
            ]),
            actions_line,
        ];
        frame.render_widget(Paragraph::new(info_lines), header_inner);
    }

    if list_height > 0 {
        let block = panel_block(
            format!(" Waiting for review ({}) ", modal.items.len()),
            false,
        );
        let inner = block.inner(rows[1]);
        frame.render_widget(block, rows[1]);
        let lines: Vec<Line> = modal
            .items
            .iter()
            .enumerate()
            .skip(modal.list_start(inner.height as usize))
            .take(inner.height as usize)
            .map(|(i, item)| diff_list_row(item, i == modal.selected))
            .collect();
        frame.render_widget(Paragraph::new(lines), inner);
        app.hits.diff_list = Some(inner);
    }

    let diff_key = crate::tui::app::DiffCacheKey {
        theme,
        stat_ptr: current.stat.as_ptr() as usize,
        stat_len: current.stat.len(),
        diff_ptr: current.diff.as_ptr() as usize,
        diff_len: current.diff.len(),
        worktree_path_len: current.worktree_path.len(),
    };
    let diff = current;
    let title = format!(" Unified Diff ({}) ", diff.worktree_path);

    app.hits.diff_view = Some(rows[2]);
    let mut scroll = modal.scroll;
    let diff_inner = render_cached_scrollable(
        frame,
        rows[2],
        title,
        &mut app.diff_cache,
        diff_key,
        || {
            let mut diff_lines: Vec<Line<'static>> = Vec::new();
            if !diff.stat.is_empty() {
                for line in diff.stat.lines() {
                    diff_lines.push(Line::from(Span::styled(
                        line.to_string(),
                        Style::default().fg(th().dim),
                    )));
                }
                diff_lines.push(Line::from(""));
            }
            for line in diff.diff.lines() {
                let style = if line.starts_with("diff --git")
                    || line.starts_with("+++")
                    || line.starts_with("---")
                {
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
            diff_lines
        },
        &mut scroll,
        true,
    );
    modal.scroll = scroll;
    register_selectable(app, diff_inner);
}

fn diff_list_row(item: &DiffItem, selected: bool) -> Line<'static> {
    let diff = &item.diff;
    let id = std::path::Path::new(&diff.worktree_path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let age = item
        .modified_unix
        .map_or_else(|| "last run".to_string(), format_relative_age);
    // Stat lines read `<path> | <count> <bar>`. Without changes, the text says why.
    let mut files = diff.stat.lines().filter_map(|line| line.split_once('|'));
    let what = match (files.next(), files.next()) {
        (Some((path, _)), None) => path.trim().to_string(),
        (Some((path, _)), Some(_)) => format!("{}, …", path.trim()),
        (None, _) => diff.diff.lines().next().unwrap_or_default().to_string(),
    };
    let changes = if diff.files_changed > 0 {
        format!(
            "{} file(s) +{} -{}",
            diff.files_changed, diff.insertions, diff.deletions
        )
    } else {
        "-".to_string()
    };
    Line::from(vec![
        Span::styled(
            format!(" {id:<14}"),
            Style::default().add_modifier(bold_if(selected)),
        ),
        Span::styled(format!("{age:<10}"), Style::default().fg(th().dim)),
        Span::styled(format!("{changes:<24}"), Style::default().fg(th().ok)),
        Span::styled(what, Style::default().fg(th().text)),
    ])
    .style(row_style(selected))
}

/// Loading view for the `Ctrl+G` list while sessions are read from disk: spinner, elapsed
/// time, a sweeping bar, and which IDE folders are being scanned.
pub(super) fn session_scan_placeholder(
    spinner: &str,
    secs: f32,
    tick: usize,
    width: usize,
) -> Vec<Line<'static>> {
    const BAR: usize = 24;
    const GLOW: usize = 6;
    let bar_w = BAR.min(width.saturating_sub(4)).max(GLOW + 1);
    let span = bar_w - GLOW;
    // Bounce the glow back and forth across the track.
    let phase = tick % (span * 2);
    let pos = if phase < span {
        phase
    } else {
        span * 2 - phase
    };
    let bar: String = (0..bar_w)
        .map(|i| {
            if (pos..pos + GLOW).contains(&i) {
                '█'
            } else {
                '░'
            }
        })
        .collect();

    vec![
        Line::from(""),
        Line::from(vec![
            Span::styled(
                format!(" {spinner} "),
                Style::default()
                    .fg(th().accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "Scanning local IDE sessions… ",
                Style::default().fg(th().text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("{secs:.1}s"), Style::default().fg(th().dim)),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            format!("   {bar}"),
            Style::default().fg(th().accent_cyan),
        )),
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
pub(super) fn pill_window(widths: &[usize], active: usize, room: usize) -> (usize, usize) {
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
pub(super) fn project_heading(label: &str, count: usize, width: usize) -> Line<'static> {
    let tail = format!(" {count} ");
    let label = truncate_end(label, width.saturating_sub(tail.chars().count() + 4));
    let rule = width.saturating_sub(label.chars().count() + tail.chars().count() + 2);
    Line::from(vec![
        Span::styled(
            format!(" {label} "),
            Style::default()
                .fg(th().accent_alt)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("─".repeat(rule), Style::default().fg(th().dim)),
        Span::styled(tail, Style::default().fg(th().dim)),
    ])
}

pub(super) fn draw_session_picker(frame: &mut Frame, area: Rect, app: &mut App) {
    let spinner = SPINNER[app.tick % SPINNER.len()];
    let theme = app.theme;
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
    let current = options
        .iter()
        .position(|o| *o == picker.filter)
        .unwrap_or(0);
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
    let cols =
        Layout::horizontal([Constraint::Percentage(48), Constraint::Percentage(52)]).split(rows[1]);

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
                        if project.key.is_empty() {
                            "-".to_string()
                        } else {
                            project.name
                        }
                    })
                    .collect()
            };
            let name_w = names
                .iter()
                .map(|n| n.chars().count())
                .max()
                .unwrap_or(0)
                .min(14);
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
                        Span::styled(
                            format!("[{tag}] "),
                            row_bg.fg(tag_fg).add_modifier(Modifier::BOLD),
                        ),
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
    let export_bytes = picker.preview_bytes;
    let preview_key = crate::tui::app::SessionPreviewCacheKey {
        theme,
        preview_ptr: picker.preview_text.as_ptr() as usize,
        preview_len: picker.preview_text.len(),
        preview_bytes: export_bytes,
    };
    let preview_text = &picker.preview_text;
    let preview_title = match picker.selected_session() {
        Some(sess) => format!(
            " Preview · {} · {} ({}) · raw {} (F3/Enter) ",
            picker.mode.label(),
            format_size_kb(export_bytes),
            format_approx_tokens(export_bytes),
            format_size_kb(sess.size_bytes),
        ),
        None => format!(
            " Preview · {} (F3 switch · Enter attach) ",
            picker.mode.label()
        ),
    };
    let preview_inner = render_cached_scrollable(
        frame,
        cols[1],
        preview_title,
        &mut app.session_preview_cache,
        preview_key,
        || {
            preview_text
                .lines()
                .map(|l| {
                    let style = if l.starts_with("## ") && l.ends_with(". User") {
                        Style::default()
                            .fg(th().accent)
                            .add_modifier(Modifier::BOLD)
                    } else if l.starts_with("## ") && l.ends_with(". Assistant") {
                        Style::default().fg(th().ok).add_modifier(Modifier::BOLD)
                    } else if l.starts_with("## ")
                        && (l.ends_with(". Tool") || l.ends_with(". Tool Output"))
                    {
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
                .collect()
        },
        &mut scroll,
        picker.preview_focus,
    );
    picker.preview_scroll = scroll;
    app.hits.session_list = Some(list_inner);
    app.hits.session_preview = Some(preview_rect);
    register_selectable(app, preview_inner);
}

/// Question panel docked at the bottom of the body, styled after OpenCode's own.
pub(super) fn draw_question_panel(frame: &mut Frame, area: Rect, app: &App) {
    use crate::tui::question::CUSTOM_LABEL;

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
                Style::default()
                    .fg(t.ink_dark)
                    .bg(t.accent)
                    .add_modifier(bold)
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
        lines.push(Line::styled(
            "Review your answers",
            Style::default().fg(t.text).add_modifier(bold),
        ));
        lines.push(Line::raw(""));
        for (i, q) in p.questions.iter().enumerate() {
            let label = if q.header.trim().is_empty() {
                q.question.trim()
            } else {
                q.header.trim()
            };
            let answer = &p.answers[i];
            let (value, style) = if answer.is_empty() {
                ("(unanswered)".to_string(), Style::default().fg(t.dim))
            } else {
                (answer.join(", "), Style::default().fg(t.ok))
            };
            lines.push(Line::from(vec![
                Span::styled(format!("{label}: "), Style::default().fg(t.text_muted)),
                Span::styled(
                    truncate_end(&value, text_w.saturating_sub(label.chars().count() + 2)),
                    style,
                ),
            ]));
        }
    } else if let Some(q) = p.current() {
        for row in wrap_words(&q.question, text_w) {
            lines.push(Line::styled(
                row,
                Style::default().fg(t.text).add_modifier(bold),
            ));
        }
        if q.multiple {
            lines.push(Line::styled(
                "(select all that apply)",
                Style::default().fg(t.dim),
            ));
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
                Span::styled(
                    num,
                    base.fg(if selected {
                        t.accent_cyan
                    } else {
                        t.text_muted
                    }),
                ),
                Span::styled(
                    marker.to_string(),
                    base.fg(if picked { t.ok } else { t.text_muted }),
                ),
                Span::styled(
                    truncate_end(label, avail),
                    base.fg(fg).add_modifier(bold_if(selected)),
                ),
            ])
        };

        for (i, opt) in q.options.iter().enumerate() {
            let selected = i == p.selected;
            if selected {
                focus = lines.len();
            }
            lines.push(row(
                i + 1,
                &opt.label,
                selected,
                p.is_picked(p.tab, &opt.label),
            ));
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
                let cursor = if (app.tick / 4).is_multiple_of(2) {
                    "█"
                } else {
                    " "
                };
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
        hint.push(Span::styled(
            key.to_string(),
            Style::default().fg(t.text).add_modifier(bold),
        ));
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
        (focus + 3)
            .saturating_sub(visible)
            .min(lines.len() - visible)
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
        Paragraph::new(lines)
            .block(block)
            .scroll((u16::try_from(offset).unwrap_or(u16::MAX), 0)),
        rect,
    );
}

pub(super) fn draw_theme_modal(frame: &mut Frame, area: Rect, app: &mut App) {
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

    let cols =
        Layout::horizontal([Constraint::Percentage(52), Constraint::Percentage(48)]).split(inner);

    let list_block = panel_block(
        format!(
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
                    Span::styled(
                        pointer,
                        bg_style.fg(th().accent).add_modifier(Modifier::BOLD),
                    ),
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
                    Span::styled(truncate_end(kind.tagline(), tag_w), bg_style.fg(th().dim)),
                ])
            })
            .collect();
        frame.render_widget(Paragraph::new(list_lines), list_inner);
    }

    let preview_block = panel_block(
        format!(" Live Preview · {} ", preview_kind.display_name()),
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
            Span::styled(
                " ▶ ",
                Style::default()
                    .fg(th().accent)
                    .add_modifier(Modifier::BOLD),
            ),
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
            Span::styled(
                " Enter ",
                Style::default()
                    .fg(th().ink_dark)
                    .bg(th().ok)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" apply & save   ", Style::default().fg(th().text_muted)),
            Span::styled(
                " Esc ",
                Style::default()
                    .fg(th().ink_dark)
                    .bg(th().accent_alt)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" cancel & revert", Style::default().fg(th().text_muted)),
        ]));
        frame.render_widget(Paragraph::new(plines), preview_inner);
    }
}

pub(super) fn draw_skill_modal(frame: &mut Frame, area: Rect, app: &mut App) {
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

    let rows = Layout::vertical([Constraint::Length(1), Constraint::Min(5)]).split(inner);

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
        Span::styled(
            "Enter/i",
            Style::default()
                .fg(th().accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" install  ", Style::default().fg(th().dim)),
        Span::styled(
            "a",
            Style::default()
                .fg(th().accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" install all detected  ", Style::default().fg(th().dim)),
        Span::styled(
            "x",
            Style::default().fg(th().warn).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" remove", Style::default().fg(th().dim)),
    ]);
    frame.render_widget(Paragraph::new(bar), rows[0]);

    let cols =
        Layout::horizontal([Constraint::Percentage(54), Constraint::Percentage(46)]).split(rows[1]);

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
                        Style::default().fg(if t.detected {
                            th().accent_cyan
                        } else {
                            th().dim
                        }),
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
        .map(|l| {
            Line::from(Span::styled(
                l.to_string(),
                Style::default().fg(th().text_muted),
            ))
        })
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

pub(super) fn draw_wallpaper_modal(frame: &mut Frame, area: Rect, app: &mut App) {
    let Some(modal) = app.wallpaper_modal.as_mut() else {
        return;
    };

    let outer = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(th().border_focus))
        .style(Style::default().bg(th().bg_canvas))
        .title(Span::styled(
            " Wallpaper (F12 / Ctrl+B) — Background Image Settings ",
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

    let rows = Layout::vertical([Constraint::Length(1), Constraint::Min(5)]).split(inner);
    let in_wt = std::env::var_os("WT_SESSION").is_some();
    let active_name = modal.draft.display_name();
    let bar = Line::from(vec![
        Span::styled(" Active: ", Style::default().fg(th().dim)),
        Span::styled(
            active_name,
            Style::default()
                .fg(if modal.draft.is_active() {
                    th().ok
                } else {
                    th().text_muted
                })
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("  ·  ", Style::default().fg(th().dim)),
        Span::styled(
            format!("{}% opacity", modal.draft.opacity),
            Style::default().fg(th().accent_alt),
        ),
        Span::styled("  ·  ", Style::default().fg(th().dim)),
        Span::styled(
            modal.draft.stretch.label(),
            Style::default().fg(th().accent_cyan),
        ),
        if in_wt {
            Span::styled("  ·  Windows Terminal", Style::default().fg(th().ok))
        } else {
            Span::styled(
                "  ·  WT_SESSION not set",
                Style::default().fg(th().text_muted),
            )
        },
        Span::styled("  ·  On exit: ", Style::default().fg(th().dim)),
        Span::styled(
            if modal.draft_keep_on_exit {
                "Keep"
            } else {
                "Restore"
            },
            Style::default()
                .fg(if modal.draft_keep_on_exit {
                    th().warn
                } else {
                    th().accent_cyan
                })
                .add_modifier(Modifier::BOLD),
        ),
    ]);
    frame.render_widget(Paragraph::new(bar), rows[0]);

    let cols =
        Layout::horizontal([Constraint::Percentage(54), Constraint::Percentage(46)]).split(rows[1]);

    let left_focused = modal.focus != WallpaperFocus::Gallery;
    let left_block = panel_block(" Image & Fit (Tab to switch) ", left_focused);
    let left_inner = left_block.inner(cols[0]);
    frame.render_widget(left_block, cols[0]);

    if left_inner.width > 8 && left_inner.height >= 6 {
        let form_rows = Layout::vertical([
            Constraint::Length(1), // 0: Path
            Constraint::Length(1), // 1: Spacer
            Constraint::Length(1), // 2: Opacity
            Constraint::Length(1), // 3: Stretch
            Constraint::Length(1), // 4: On Exit
            Constraint::Length(1), // 5: Spacer
            Constraint::Length(2), // 6: Hints
            Constraint::Min(1),    // 7: Error / help
        ])
        .split(left_inner);

        render_text_row(
            frame,
            form_rows[0],
            "Image Path",
            &modal.path_input,
            modal.focus == WallpaperFocus::Path,
            Some("Paste/drop path, 'desktop', or empty to clear"),
        );

        let opacity_focused = modal.focus == WallpaperFocus::Opacity;
        let filled = ((modal.draft.opacity as usize).min(100) + 5) / 10;
        let bar_str = format!(
            "{}{}",
            "█".repeat(filled),
            "░".repeat(10usize.saturating_sub(filled))
        );
        let opacity_line = Line::from(vec![
            Span::styled(
                format!("{:<LABEL_W$}", "Opacity"),
                label_style(opacity_focused),
            ),
            Span::styled(format!("[{bar_str}] "), Style::default().fg(th().accent)),
            Span::styled(
                format!("{:>3}%", modal.draft.opacity),
                value_style(opacity_focused).add_modifier(Modifier::BOLD),
            ),
            Span::styled("  (←/→ ±5%)", Style::default().fg(th().dim)),
        ]);
        frame.render_widget(
            Paragraph::new(opacity_line).style(row_style(opacity_focused)),
            form_rows[2],
        );

        let stretch_focused = modal.focus == WallpaperFocus::Stretch;
        let stretch_line = Line::from(vec![
            Span::styled(
                format!("{:<LABEL_W$}", "Stretch Mode"),
                label_style(stretch_focused),
            ),
            Span::styled(
                format!("◀ {} ▶", modal.draft.stretch.label()),
                value_style(stretch_focused).add_modifier(Modifier::BOLD),
            ),
            Span::styled("  (←/→ cycle)", Style::default().fg(th().dim)),
        ]);
        frame.render_widget(
            Paragraph::new(stretch_line).style(row_style(stretch_focused)),
            form_rows[3],
        );

        let keep_focused = modal.focus == WallpaperFocus::KeepOnExit;
        let keep_label = if modal.draft_keep_on_exit {
            "◀ Keep in terminal ▶"
        } else {
            "◀ Restore terminal (fmx only) ▶"
        };
        let keep_line = Line::from(vec![
            Span::styled(
                format!("{:<LABEL_W$}", "On Exit"),
                label_style(keep_focused),
            ),
            Span::styled(
                keep_label,
                Style::default()
                    .fg(if modal.draft_keep_on_exit {
                        th().warn
                    } else {
                        th().accent_cyan
                    })
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  (←/→ · Ctrl+K)", Style::default().fg(th().dim)),
        ]);
        frame.render_widget(
            Paragraph::new(keep_line).style(row_style(keep_focused)),
            form_rows[4],
        );

        let hints = vec![
            Line::from(vec![
                Span::styled(
                    " Ctrl+D ",
                    Style::default()
                        .fg(th().ink_dark)
                        .bg(th().accent_cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" Desktop  ", Style::default().fg(th().text_muted)),
                Span::styled(
                    " Ctrl+K ",
                    Style::default()
                        .fg(th().ink_dark)
                        .bg(th().accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" On-exit  ", Style::default().fg(th().text_muted)),
                Span::styled(
                    " x ",
                    Style::default()
                        .fg(th().ink_dark)
                        .bg(th().warn)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" Clear", Style::default().fg(th().text_muted)),
            ]),
            Line::from(vec![
                Span::styled(
                    " Enter ",
                    Style::default()
                        .fg(th().ink_dark)
                        .bg(th().ok)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" apply & save   ", Style::default().fg(th().text_muted)),
                Span::styled(
                    " Esc ",
                    Style::default()
                        .fg(th().ink_dark)
                        .bg(th().accent_alt)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" revert", Style::default().fg(th().text_muted)),
            ]),
        ];
        frame.render_widget(Paragraph::new(hints), form_rows[6]);

        let footer_msg = if let Some(err) = &modal.error {
            Line::from(vec![
                Span::styled(
                    " Error: ",
                    Style::default().fg(th().err).add_modifier(Modifier::BOLD),
                ),
                Span::styled(err.clone(), Style::default().fg(th().err)),
            ])
        } else if modal.draft_keep_on_exit {
            Line::from(Span::styled(
                " Permanent: wallpaper & F10 opacity stay in Windows Terminal after fmx exits.",
                Style::default().fg(th().warn),
            ))
        } else {
            Line::from(Span::styled(
                " Temporary (default): Windows Terminal restores its original look when fmx exits.",
                Style::default().fg(th().dim),
            ))
        };
        frame.render_widget(
            Paragraph::new(footer_msg).wrap(Wrap { trim: true }),
            form_rows[7],
        );
    }

    let gallery_focused = modal.focus == WallpaperFocus::Gallery;
    let gallery_block = panel_block(
        format!(
            " Quick Pick ({}) — Pictures / Desktop / Downloads / Cwd ",
            modal.candidates.len()
        ),
        gallery_focused,
    );
    let gallery_inner = gallery_block.inner(cols[1]);
    frame.render_widget(gallery_block, cols[1]);

    if gallery_inner.width > 4 && gallery_inner.height > 0 {
        if modal.candidates.is_empty() {
            frame.render_widget(
                Paragraph::new(
                    "No image files found in standard folders.\nPaste or drag-and-drop an image path on the left, or press Ctrl+D for Windows Desktop wallpaper.",
                )
                .style(Style::default().fg(th().text_muted))
                .wrap(Wrap { trim: true }),
                gallery_inner,
            );
        } else {
            let visible = gallery_inner.height as usize;
            if modal.selected < modal.scroll {
                modal.scroll = modal.selected;
            } else if modal.selected >= modal.scroll + visible {
                modal.scroll = modal.selected + 1 - visible;
            }
            let w = gallery_inner.width as usize;
            let list_lines: Vec<Line> = modal
                .candidates
                .iter()
                .enumerate()
                .skip(modal.scroll)
                .take(visible)
                .map(|(i, path)| {
                    let selected = i == modal.selected;
                    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("image");
                    let parent = path
                        .parent()
                        .and_then(|p| p.file_name())
                        .and_then(|n| n.to_str())
                        .unwrap_or("");
                    let pointer = if selected { "▸ " } else { "  " };
                    let bg_style = if selected {
                        Style::default().bg(th().select_bg)
                    } else {
                        Style::default().bg(th().bg_canvas)
                    };
                    let folder_w = if parent.is_empty() {
                        0
                    } else {
                        parent.chars().count().min(14) + 2
                    };
                    let name_w = w.saturating_sub(2 + folder_w + 1);
                    let mut spans = vec![
                        Span::styled(
                            pointer,
                            bg_style.fg(th().accent).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("{:<name_w$}", truncate_end(file_name, name_w)),
                            bg_style
                                .fg(if selected { th().text } else { th().text_muted })
                                .add_modifier(bold_if(selected)),
                        ),
                    ];
                    if !parent.is_empty() {
                        spans.push(Span::styled(
                            format!(" {}", truncate_end(parent, 14)),
                            bg_style.fg(th().dim),
                        ));
                    }
                    Line::from(spans)
                })
                .collect();
            frame.render_widget(Paragraph::new(list_lines), gallery_inner);
        }
    }
}

pub(super) fn draw_backend_picker(frame: &mut Frame, area: Rect, app: &mut App) {
    if app.backend_picker.is_none() || area.width < 24 || area.height < 8 {
        app.hits.backend_picker = None;
        app.hits.backend_picker_box = None;
        return;
    }
    let w = area.width.saturating_sub(6).clamp(44, 70).min(area.width);
    let h = area.height.saturating_sub(4).clamp(13, 22).min(area.height);
    let popup = Rect {
        x: area.x + area.width.saturating_sub(w) / 2,
        y: area.y + area.height.saturating_sub(h) / 2,
        width: w,
        height: h,
    };
    app.hits.backend_picker_box = Some(popup);
    frame.render_widget(Clear, popup);

    let outer = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(th().border_dim))
        .padding(Padding::new(2, 2, 1, 1))
        .style(Style::default().bg(th().bg_surface).fg(th().text));
    let inner = outer.inner(popup);
    frame.render_widget(outer, popup);
    if inner.width < 12 || inner.height < 6 {
        app.hits.backend_picker = None;
        return;
    }

    let (header_rect, search_rect, list_rect, hint_rect) = if inner.height >= 9 {
        let chunks = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(inner);
        (chunks[0], chunks[2], chunks[4], Some(chunks[6]))
    } else {
        let chunks = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(2),
            Constraint::Length(1),
        ])
        .split(inner);
        (chunks[0], chunks[1], chunks[2], Some(chunks[3]))
    };

    // Header row: "Select backend" left, "esc" right.
    let hw = header_rect.width as usize;
    let title = "Select backend";
    let esc_label = "esc";
    let header_pad = hw.saturating_sub(title.chars().count() + esc_label.chars().count());
    let header_line = Line::from(vec![
        Span::styled(
            title,
            Style::default()
                .fg(th().text)
                .bg(th().bg_surface)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ".repeat(header_pad), Style::default().bg(th().bg_surface)),
        Span::styled(esc_label, Style::default().fg(th().dim).bg(th().bg_surface)),
    ]);
    frame.render_widget(Paragraph::new(header_line), header_rect);

    let (query, selected_idx, search_visible, cursor_col) = {
        let modal = app.backend_picker.as_ref().expect("checked");
        let sw = search_rect.width as usize;
        let q = modal.search.value().to_string();
        let offset = modal.search.scroll_offset(sw);
        let col = modal.search.cursor().saturating_sub(offset) as u16;
        let vis = modal.search.visible(offset, sw);
        (q, modal.selected, vis, col)
    };
    let search_line = if query.is_empty() {
        Line::from(Span::styled(
            truncate_end("Search", search_rect.width as usize),
            Style::default().fg(th().dim).bg(th().bg_surface),
        ))
    } else {
        Line::from(Span::styled(
            search_visible,
            Style::default().fg(th().text).bg(th().bg_surface),
        ))
    };
    frame.render_widget(
        Paragraph::new(search_line).style(Style::default().bg(th().bg_surface)),
        search_rect,
    );
    frame.set_cursor_position((
        search_rect
            .x
            .saturating_add(cursor_col.min(search_rect.width.saturating_sub(1))),
        search_rect.y,
    ));

    let rows = build_backend_picker_rows(&app.backends, &query);
    let selected_line = rows
        .iter()
        .position(|r| {
            matches!(
                r,
                BackendPickerRow::Backend { item_idx, .. } if *item_idx == selected_idx
            )
        })
        .unwrap_or(0);
    let visible = list_rect.height as usize;
    if visible > 0
        && let Some(modal) = app.backend_picker.as_mut()
    {
        if selected_line == 1 && matches!(rows.first(), Some(BackendPickerRow::Heading(_))) {
            modal.scroll = 0;
        } else if selected_line < modal.scroll {
            modal.scroll = selected_line;
        } else if selected_line >= modal.scroll + visible {
            modal.scroll = selected_line + 1 - visible;
        }
        modal.scroll = modal.scroll.min(rows.len().saturating_sub(visible));
    }
    let scroll = app.backend_picker.as_ref().map(|m| m.scroll).unwrap_or(0);
    app.hits.backend_picker = Some(list_rect);

    let list_w = list_rect.width as usize;
    let active_backend = app.effective_backend();
    let now = crate::quota::now_unix();
    let mut rendered: Vec<Line> = Vec::with_capacity(visible);

    if rows.is_empty() {
        rendered.push(Line::from(Span::styled(
            truncate_end("No backends match your search.", list_w),
            Style::default().fg(th().dim).bg(th().bg_surface),
        )));
    } else {
        for row in rows.iter().skip(scroll).take(visible) {
            match row {
                BackendPickerRow::Heading(heading) => {
                    let color = if *heading == "Ready" {
                        th().accent_alt
                    } else {
                        th().text_muted
                    };
                    let text = truncate_end(heading, list_w);
                    let pad = list_w.saturating_sub(text.chars().count());
                    rendered.push(Line::from(vec![
                        Span::styled(
                            text,
                            Style::default()
                                .fg(color)
                                .bg(th().bg_surface)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(" ".repeat(pad), Style::default().bg(th().bg_surface)),
                    ]));
                }
                BackendPickerRow::Spacer => {
                    rendered.push(Line::from(Span::styled(
                        " ".repeat(list_w),
                        Style::default().bg(th().bg_surface),
                    )));
                }
                BackendPickerRow::Backend {
                    backend_idx,
                    item_idx,
                } => {
                    let info = &app.backends[*backend_idx];
                    let is_selected = *item_idx == selected_idx;
                    let is_active = active_backend == Some(info.backend);
                    let dot = if is_active { "● " } else { "  " };
                    let (badge, badge_color) = if info.available {
                        match &info.quota {
                            Some(q) => (
                                crate::quota::display::cell(q, now),
                                quota_color(crate::quota::effective_level(q, now)),
                            ),
                            None => ("Ready".to_string(), th().ok),
                        }
                    } else {
                        ("Missing".to_string(), th().dim)
                    };
                    let badge_budget = list_w.saturating_sub(8);
                    let badge_trim = truncate_end(&badge, badge_budget);
                    let badge_len = badge_trim.chars().count();
                    let name_budget = list_w.saturating_sub(2 + badge_len + 2);
                    let name = truncate_end(info.backend.as_str(), name_budget);
                    let used = 2 + name.chars().count() + badge_len + 1;
                    let pad = list_w.saturating_sub(used);

                    if is_selected {
                        let sel_style = Style::default()
                            .bg(th().accent)
                            .fg(th().ink_dark)
                            .add_modifier(Modifier::BOLD);
                        rendered.push(Line::from(vec![
                            Span::styled(dot, sel_style),
                            Span::styled(name, sel_style),
                            Span::styled(" ".repeat(pad), Style::default().bg(th().accent)),
                            Span::styled(
                                badge_trim,
                                Style::default().bg(th().accent).fg(th().ink_dark),
                            ),
                            Span::styled(" ", Style::default().bg(th().accent)),
                        ]));
                    } else {
                        let name_fg = if is_active || info.available {
                            th().text
                        } else {
                            th().dim
                        };
                        let dot_fg = if is_active { th().ok } else { th().dim };
                        rendered.push(Line::from(vec![
                            Span::styled(dot, Style::default().fg(dot_fg).bg(th().bg_surface)),
                            Span::styled(
                                name,
                                Style::default()
                                    .fg(name_fg)
                                    .bg(th().bg_surface)
                                    .add_modifier(bold_if(is_active)),
                            ),
                            Span::styled(" ".repeat(pad), Style::default().bg(th().bg_surface)),
                            Span::styled(
                                badge_trim,
                                Style::default().fg(badge_color).bg(th().bg_surface),
                            ),
                            Span::styled(" ", Style::default().bg(th().bg_surface)),
                        ]));
                    }
                }
            }
        }
    }
    frame.render_widget(
        Paragraph::new(rendered).style(Style::default().bg(th().bg_surface)),
        list_rect,
    );

    if let Some(h_rect) = hint_rect {
        let hint = Line::from(vec![
            Span::styled(
                "↑↓ ",
                Style::default()
                    .fg(th().text)
                    .bg(th().bg_surface)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "select   ",
                Style::default().fg(th().dim).bg(th().bg_surface),
            ),
            Span::styled(
                "Enter ",
                Style::default()
                    .fg(th().text)
                    .bg(th().bg_surface)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "switch   ",
                Style::default().fg(th().dim).bg(th().bg_surface),
            ),
            Span::styled(
                "Esc ",
                Style::default()
                    .fg(th().text)
                    .bg(th().bg_surface)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("close", Style::default().fg(th().dim).bg(th().bg_surface)),
        ]);
        frame.render_widget(
            Paragraph::new(hint).style(Style::default().bg(th().bg_surface)),
            h_rect,
        );
    }
}
