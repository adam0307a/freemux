use super::*;

pub(super) fn handle_textarea_key(area: &mut TextArea, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    // Windows AltGr (Turkish Q `@`, `\`, `[`, `]`, `{`, `}`, `|`, `~`) sends CONTROL | ALT.
    if ctrl && alt {
        if let KeyCode::Char(c) = key.code
            && !c.is_control()
        {
            area.insert_char(c);
        }
        return;
    }

    if ctrl {
        match key.code {
            KeyCode::Char('a' | 'A') => area.select_all(),
            KeyCode::Char('d' | 'D') => area.clear(),
            KeyCode::Char('j' | 'J') | KeyCode::Enter => area.insert_newline(),
            KeyCode::Char('w' | 'W' | 'h' | 'H') | KeyCode::Backspace => area.delete_word_back(),
            KeyCode::Delete => area.delete_word_forward(),
            KeyCode::Char('u' | 'U') => area.delete_to_line_start(),
            KeyCode::Char('k' | 'K') => area.delete_to_line_end(),
            KeyCode::Left => area.word_left(),
            KeyCode::Right => area.word_right(),
            KeyCode::Home => area.jump_top(),
            KeyCode::End => area.jump_bottom(),
            _ => {}
        }
        return;
    }

    if alt {
        match key.code {
            KeyCode::Backspace => area.delete_word_back(),
            KeyCode::Char('d' | 'D') | KeyCode::Delete => area.delete_word_forward(),
            KeyCode::Left | KeyCode::Char('b' | 'B') => area.word_left(),
            KeyCode::Right | KeyCode::Char('f' | 'F') => area.word_right(),
            _ => {}
        }
        return;
    }

    match key.code {
        KeyCode::Char(c) => area.insert_char(c),
        KeyCode::Enter => area.insert_newline(),
        KeyCode::Backspace => area.backspace(),
        KeyCode::Delete => area.delete(),
        KeyCode::Left => area.left(),
        KeyCode::Right => area.right(),
        KeyCode::Up => area.up(),
        KeyCode::Down => area.down(),
        KeyCode::PageUp => area.page_up(10),
        KeyCode::PageDown => area.page_down(10),
        KeyCode::Home => area.home(),
        KeyCode::End => area.end(),
        _ => {}
    }
}

pub(super) fn handle_textinput_key(input: &mut TextInput, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    // Windows AltGr (Turkish Q `@`, `\`, `[`, `]`, `{`, `}`, `|`, `~`) sends CONTROL | ALT.
    if ctrl && alt {
        if let KeyCode::Char(c) = key.code
            && !c.is_control()
        {
            input.insert(c);
        }
        return;
    }

    if ctrl {
        match key.code {
            KeyCode::Char('a' | 'A') => input.select_all(),
            KeyCode::Char('d' | 'D') => input.clear(),
            KeyCode::Char('w' | 'W' | 'h' | 'H') | KeyCode::Backspace => input.delete_word_back(),
            KeyCode::Delete => input.delete_word_forward(),
            KeyCode::Char('u' | 'U') => input.delete_to_start(),
            KeyCode::Char('k' | 'K') => input.delete_to_end(),
            KeyCode::Left => input.word_left(),
            KeyCode::Right => input.word_right(),
            KeyCode::Home => input.home(),
            KeyCode::End => input.end(),
            _ => {}
        }
        return;
    }

    if alt {
        match key.code {
            KeyCode::Backspace => input.delete_word_back(),
            KeyCode::Char('d' | 'D') | KeyCode::Delete => input.delete_word_forward(),
            KeyCode::Left | KeyCode::Char('b' | 'B') => input.word_left(),
            KeyCode::Right | KeyCode::Char('f' | 'F') => input.word_right(),
            _ => {}
        }
        return;
    }

    match key.code {
        KeyCode::Char(c) => input.insert(c),
        KeyCode::Backspace => input.backspace(),
        KeyCode::Delete => input.delete(),
        KeyCode::Left => input.left(),
        KeyCode::Right => input.right(),
        KeyCode::Home => input.home(),
        KeyCode::End => input.end(),
        _ => {}
    }
}

pub(super) fn apply_delta(value: usize, delta: i32) -> usize {
    if delta >= 0 {
        value.saturating_add(delta as usize)
    } else {
        value.saturating_sub(delta.unsigned_abs() as usize)
    }
}

pub(super) fn non_empty(value: String) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub(super) fn sanitize_label(label: &str) -> String {
    let cleaned: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "run".to_string()
    } else {
        trimmed
    }
}

/// Parse comma/space/semicolon-separated attached file paths while preserving quoted paths with spaces.
pub fn parse_attached_files(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;

    let push_token = |tok: &mut String, out: &mut Vec<String>| {
        let trimmed = tok.trim().trim_matches('"').trim_matches('\'').trim();
        if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_string());
        }
        tok.clear();
    };

    for ch in raw.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if matches!(ch, ',' | ';' | ' ' | '\t' | '\n' | '\r') => {
                push_token(&mut cur, &mut out);
            }
            None => cur.push(ch),
        }
    }
    push_token(&mut cur, &mut out);
    out
}

pub(super) fn format_file_token(path: &str) -> String {
    if path.contains([' ', ',', ';']) {
        format!("\"{path}\"")
    } else {
        path.to_string()
    }
}

/// Append `path` to a `Files` input without duplicating existing entries; returns true if added.
pub(super) fn append_attached_file(input: &mut TextInput, path: &str) -> bool {
    let clean = path.trim().trim_matches('"').trim_matches('\'').trim();
    if clean.is_empty() {
        return false;
    }
    let existing = parse_attached_files(&input.value());
    if existing.iter().any(|e| e == clean) {
        return false;
    }
    let token = format_file_token(clean);
    let current = input.value();
    let trimmed = current.trim_end();
    let updated = if trimmed.is_empty() {
        token
    } else if trimmed.ends_with(',') || trimmed.ends_with(';') {
        format!("{trimmed} {token}")
    } else {
        format!("{trimmed}, {token}")
    };
    input.set_value(&updated);
    true
}

/// Detect whether pasted text consists exclusively of existing local file paths (drag-and-drop).
/// The text a burst of queued key events spells, when the burst looks like a
/// paste the terminal delivered as keystrokes: at least two typable keys
/// (chars, Tab, Enter), nothing else pressed, and a Tab or newline among them.
/// Key releases are ignored. Any other event in the burst means no paste.
pub(super) fn paste_text_from_key_burst(events: &[Event]) -> Option<String> {
    let mut text = String::new();
    let mut keys = 0usize;
    for event in events {
        let Event::Key(key) = event else {
            return None;
        };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        // AltGr arrives as CONTROL | ALT with a printable char.
        let plain = (!ctrl && !alt) || (ctrl && alt);
        match key.code {
            KeyCode::Char(c) if plain && !c.is_control() => text.push(c),
            KeyCode::Char('\r' | '\n') if !ctrl && !alt => text.push('\n'),
            KeyCode::Tab if !ctrl && !alt => text.push('\t'),
            KeyCode::Enter if !ctrl && !alt => text.push('\n'),
            _ => return None,
        }
        keys += 1;
    }
    (keys >= 2 && text.contains(['\t', '\n'])).then_some(text)
}

pub(super) fn extract_dropped_file_paths(text: &str, cwd: &Path) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    // Strip PowerShell drag-drop prefix (`& 'C:\path with spaces.png'`).
    let normalized = trimmed.strip_prefix("& ").unwrap_or(trimmed).trim();

    // Fast path: single raw path (even unquoted with spaces).
    let single = normalized.trim_matches('"').trim_matches('\'').trim();
    if !single.contains(['\n', '\r'])
        && let Some(resolved) = resolve_existing_file(single, cwd)
    {
        return vec![resolved];
    }

    // Multi-file path: split by newlines or shell-style quoted tokens; ALL tokens must be real files.
    let raw_tokens = split_shell_tokens(normalized);
    if raw_tokens.is_empty() {
        return Vec::new();
    }
    let mut resolved = Vec::new();
    for tok in raw_tokens {
        let Some(r) = resolve_existing_file(&tok, cwd) else {
            return Vec::new();
        };
        resolved.push(r);
    }
    resolved
}

pub(super) fn split_shell_tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in s.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !cur.trim().is_empty() {
                    out.push(cur.trim().to_string());
                }
                cur.clear();
            }
            None => cur.push(ch),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

pub(super) fn resolve_existing_file(raw: &str, cwd: &Path) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let cleaned = decode_file_uri(raw);
    let p = PathBuf::from(&cleaned);
    let candidate = if p.is_absolute() { p } else { cwd.join(&p) };
    if !candidate.is_file() {
        return None;
    }
    if let Ok(rel) = candidate.strip_prefix(cwd) {
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if !rel_str.is_empty() {
            return Some(rel_str);
        }
    }
    Some(candidate.to_string_lossy().replace('\\', "/"))
}

pub(super) fn decode_file_uri(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'').trim();
    let without_scheme = if let Some(rest) = trimmed.strip_prefix("file:///") {
        rest
    } else if let Some(rest) = trimmed.strip_prefix("file://") {
        rest
    } else {
        return trimmed.to_string();
    };
    without_scheme.replace("%20", " ")
}

/// Read files copied via Ctrl+C in Windows Explorer (`Clipboard::GetFileDropList`).
pub(super) fn read_clipboard_file_drop_list(cwd: &Path) -> Result<Vec<String>, String> {
    #[cfg(windows)]
    {
        let script = "Add-Type -AssemblyName System.Windows.Forms; \
                      $list = [System.Windows.Forms.Clipboard]::GetFileDropList(); \
                      if ($null -ne $list -and $list.Count -gt 0) { $list | ForEach-Object { Write-Output $_ } }";
        let output = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script])
            .output()
            .map_err(|e| format!("failed to read clipboard files: {e}"))?;
        if !output.status.success() {
            return Ok(Vec::new());
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut resolved = Vec::new();
        for line in stdout.lines() {
            let trimmed = line.trim();
            if let Some(r) = resolve_existing_file(trimmed, cwd) {
                resolved.push(r);
            }
        }
        Ok(resolved)
    }
    #[cfg(not(windows))]
    {
        let _ = cwd;
        Ok(Vec::new())
    }
}

/// Save a clipboard screenshot/image to a temporary PNG file without external dependencies.
pub(super) fn read_clipboard_image_to_temp_png() -> Result<Option<PathBuf>, String> {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let out_dir =
        crate::config::private_temp_dir("clipboard").unwrap_or_else(|_| std::env::temp_dir());
    let out_path = out_dir.join(format!("freemux-clip-{ts}.png"));

    #[cfg(windows)]
    {
        let escaped = out_path.to_string_lossy().replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             Add-Type -AssemblyName System.Drawing; \
             $img = [System.Windows.Forms.Clipboard]::GetImage(); \
             if ($null -ne $img) {{ $img.Save('{escaped}', [System.Drawing.Imaging.ImageFormat]::Png); Write-Output 'SAVED' }}"
        );
        let output = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", &script])
            .output()
            .map_err(|e| format!("failed to run powershell: {e}"))?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        if stdout.contains("SAVED") && out_path.is_file() {
            return Ok(Some(out_path));
        }
        Ok(None)
    }

    #[cfg(target_os = "macos")]
    {
        let escaped = out_path.to_string_lossy().replace('"', "\\\"");
        let script = format!(
            "try\n\
             set imgData to the clipboard as «class PNGf»\n\
             set f to open for access POSIX file \"{escaped}\" with write permission\n\
             write imgData to f\n\
             close access f\n\
             return \"SAVED\"\n\
             on error\n\
             return \"NONE\"\n\
             end try"
        );
        let output = std::process::Command::new("osascript")
            .args(["-e", &script])
            .output()
            .map_err(|e| format!("failed to run osascript: {e}"))?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        if stdout.contains("SAVED") && out_path.is_file() {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&out_path, std::fs::Permissions::from_mode(0o600));
            return Ok(Some(out_path));
        }
        Ok(None)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for (prog, args) in [
            ("wl-paste", &["--type", "image/png"][..]),
            (
                "xclip",
                &["-selection", "clipboard", "-t", "image/png", "-o"][..],
            ),
        ] {
            if let Ok(output) = std::process::Command::new(prog).args(args).output()
                && output.status.success()
                && !output.stdout.is_empty()
            {
                crate::config::write_private_file(&out_path, &output.stdout)
                    .map_err(|e| format!("failed to write clipboard PNG: {e}"))?;
                return Ok(Some(out_path));
            }
        }
        Ok(None)
    }
}

pub(super) fn read_clipboard_text() -> Option<String> {
    #[cfg(windows)]
    {
        let output = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-STA",
                "-Command",
                "Get-Clipboard -Raw",
            ])
            .output()
            .ok()?;
        if output.status.success() {
            let s = String::from_utf8_lossy(&output.stdout).into_owned();
            if !s.is_empty() {
                return Some(s);
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub(super) fn write_clipboard_text(text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    #[cfg(windows)]
    {
        let mut child = Command::new("clip.exe")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to launch clip.exe: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            // Write UTF-16LE + BOM so Windows clip.exe preserves Turkish/Unicode text cleanly.
            let mut utf16_bytes = Vec::with_capacity(2 + text.len() * 2);
            utf16_bytes.extend_from_slice(&[0xFF, 0xFE]);
            for code_unit in text.encode_utf16() {
                utf16_bytes.extend_from_slice(&code_unit.to_le_bytes());
            }
            stdin
                .write_all(&utf16_bytes)
                .map_err(|e| format!("failed to write clipboard: {e}"))?;
        }
        let status = child
            .wait()
            .map_err(|e| format!("clip.exe wait failed: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("clip.exe exited with {:?}", status.code()))
        }
    }
    #[cfg(target_os = "macos")]
    {
        let mut child = Command::new("pbcopy")
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to launch pbcopy: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(text.as_bytes())
                .map_err(|e| format!("failed to write pbcopy: {e}"))?;
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("pbcopy exited with {:?}", status.code()))
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for (cmd, args) in [
            ("wl-copy", &[][..]),
            ("xclip", &["-selection", "clipboard"][..]),
            ("xsel", &["--clipboard", "--input"][..]),
        ] {
            if let Ok(mut child) = Command::new(cmd).args(args).stdin(Stdio::piped()).spawn() {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                }
                if child.wait().is_ok_and(|s| s.success()) {
                    return Ok(());
                }
            }
        }
        Err("no clipboard tool found (install wl-copy, xclip, or xsel)".to_string())
    }
}

pub(super) fn open_folder_in_os(path: &str) -> Result<(), String> {
    use std::process::{Command, Stdio};

    #[cfg(windows)]
    let res = Command::new("explorer.exe")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    #[cfg(target_os = "macos")]
    let res = Command::new("open")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let res = Command::new("xdg-open")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();

    res.map(|_| ()).map_err(|e| e.to_string())
}

/// Extract the active `@query` token ending at the cursor in a comma/space-separated `Files` field.
pub(super) fn active_at_token(input: &TextInput) -> Option<(usize, String)> {
    let val = input.value();
    let chars: Vec<char> = val.chars().collect();
    let cursor = input.cursor().min(chars.len());
    let mut start = cursor;
    while start > 0 && !matches!(chars[start - 1], ',' | ' ' | ';') {
        start -= 1;
    }
    if start < cursor && chars[start] == '@' {
        let query: String = chars[start + 1..cursor].iter().collect();
        Some((start, query))
    } else {
        None
    }
}

/// Scan `root` breadth-first for selectable files, skipping heavy build/VCS folders.
pub(super) fn scan_cwd_files(root: &Path) -> Vec<String> {
    const MAX_DEPTH: usize = 5;
    const MAX_FILES: usize = 1500;
    const SKIP_DIRS: [&str; 10] = [
        ".git",
        "target",
        "node_modules",
        ".next",
        "dist",
        "build",
        ".venv",
        "__pycache__",
        ".hyperframes",
        ".freemux-sessions",
    ];

    let mut out = Vec::new();
    let mut queue = VecDeque::new();
    queue.push_back((root.to_path_buf(), 0usize));

    while let Some((dir, depth)) = queue.pop_front() {
        if out.len() >= MAX_FILES {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut files = Vec::new();
        let mut subdirs = Vec::new();
        for entry in rd.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if ft.is_dir() {
                if depth < MAX_DEPTH && !SKIP_DIRS.iter().any(|s| name_str.eq_ignore_ascii_case(s))
                {
                    subdirs.push(path);
                }
            } else if ft.is_file() {
                files.push(path);
            }
        }
        files.sort();
        subdirs.sort();
        for file in files {
            if out.len() >= MAX_FILES {
                break;
            }
            if let Ok(rel) = file.strip_prefix(root) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if !rel_str.is_empty() {
                    out.push(rel_str);
                }
            }
        }
        for sub in subdirs {
            queue.push_back((sub, depth + 1));
        }
    }
    out
}

/// Word-wrap reasoning text into at most `max_lines` lines of ~`width` chars.
pub(super) fn wrap_thinking(text: &str, width: usize, max_lines: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    'outer: for para in text.lines() {
        let mut cur = String::new();
        for word in para.split_whitespace() {
            if !cur.is_empty() && cur.chars().count() + 1 + word.chars().count() > width {
                out.push(std::mem::take(&mut cur));
                if out.len() >= max_lines {
                    break 'outer;
                }
            }
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(word);
        }
        if !cur.is_empty() {
            out.push(cur);
            if out.len() >= max_lines {
                break;
            }
        }
    }
    out
}

/// Rank relative file paths against a case-insensitive query (filename prefix > substring > fuzzy).
pub(super) fn filter_file_matches(all: &[String], query: &str) -> Vec<String> {
    let q = query.trim().replace('\\', "/").to_lowercase();
    if q.is_empty() {
        return all.to_vec();
    }
    let mut scored: Vec<(u8, usize, &str)> = Vec::new();
    for path in all {
        let lower = path.to_lowercase();
        let file_name = lower.rsplit('/').next().unwrap_or(&lower);
        let rank = if file_name.starts_with(&q) {
            Some(0)
        } else if file_name.contains(&q) {
            Some(1)
        } else if lower.contains(&q) {
            Some(2)
        } else if is_subsequence(&q, &lower) {
            Some(3)
        } else {
            None
        };
        if let Some(r) = rank {
            scored.push((r, path.len(), path.as_str()));
        }
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(b.2)));
    scored.into_iter().map(|(_, _, p)| p.to_string()).collect()
}

pub(super) fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut h = haystack.chars();
    for nc in needle.chars() {
        if !h.any(|hc| hc == nc) {
            return false;
        }
    }
    true
}
