use super::backends::wrap_words;
use super::run::render_text_row;
use super::widgets::*;
use super::*;

pub(super) fn draw_diff_modal(frame: &mut Frame, area: Rect, app: &mut App) {
    let Some(modal) = app.diff_modal.as_mut() else {
        return;
    };

    let rows = Layout::vertical([Constraint::Length(4), Constraint::Min(6)]).split(area);
    let title = if modal.diff.includes_uncommitted {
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
                    format!("{} file(s) ", modal.diff.files_changed),
                    Style::default().fg(th().text).add_modifier(Modifier::BOLD),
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
            actions_line,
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
        let style =
            if line.starts_with("diff --git") || line.starts_with("+++") || line.starts_with("---")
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
    let preview_lines: Vec<Line> = picker
        .preview_text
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
        None => format!(
            " Preview · {} (F3 switch · Enter attach) ",
            picker.mode.label()
        ),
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
            .scroll((offset as u16, 0)),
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
            Span::styled(
                "  ·  Windows Terminal live sync",
                Style::default().fg(th().ok),
            )
        } else {
            Span::styled(
                "  ·  WT_SESSION not set (saves pref & clears TUI bg)",
                Style::default().fg(th().text_muted),
            )
        },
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
            Constraint::Length(1), // Path
            Constraint::Length(1), // Spacer
            Constraint::Length(1), // Opacity
            Constraint::Length(1), // Stretch
            Constraint::Length(1), // Spacer
            Constraint::Length(2), // Hints
            Constraint::Min(1),    // Error / help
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

        let hints = vec![
            Line::from(vec![
                Span::styled(
                    " Ctrl+D / d ",
                    Style::default()
                        .fg(th().ink_dark)
                        .bg(th().accent_cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    " Desktop Wallpaper   ",
                    Style::default().fg(th().text_muted),
                ),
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
        frame.render_widget(Paragraph::new(hints), form_rows[5]);

        let footer_msg = if let Some(err) = &modal.error {
            Line::from(vec![
                Span::styled(
                    " Error: ",
                    Style::default().fg(th().err).add_modifier(Modifier::BOLD),
                ),
                Span::styled(err.clone(), Style::default().fg(th().err)),
            ])
        } else {
            Line::from(Span::styled(
                " Supported: .png, .jpg, .jpeg, .webp, .gif, .bmp",
                Style::default().fg(th().dim),
            ))
        };
        frame.render_widget(
            Paragraph::new(footer_msg).wrap(Wrap { trim: true }),
            form_rows[6],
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
