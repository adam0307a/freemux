//! See-through background for the TUI.
//!
//! A terminal program cannot paint with alpha. freemux leaves its background
//! cells on the terminal default, and under Windows Terminal also writes the
//! matching `opacity` into the running profile.

use std::path::{Path, PathBuf};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

pub const STEP: u8 = 10;

/// Next level in 10% steps, wrapping between 0 and 100.
pub fn step(level: u8, forward: bool) -> u8 {
    let steps = 100 / STEP + 1;
    let delta = if forward { 1 } else { steps - 1 };
    (level.min(100) / STEP + delta) % steps * STEP
}

/// Reset the background of every cell in `area` painted with `color`.
///
/// Half blocks that draw `color` as their foreground are flipped, so that half
/// becomes see-through too.
pub fn clear_background(buf: &mut Buffer, area: Rect, color: Color) {
    let area = area.intersection(buf.area);
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let cell = &mut buf[(x, y)];
            if cell.fg == color {
                let flipped = match cell.symbol() {
                    "▀" => Some("▄"),
                    "▄" => Some("▀"),
                    _ => None,
                };
                if let Some(symbol) = flipped {
                    let ink = cell.bg;
                    cell.set_symbol(symbol).set_fg(ink).set_bg(color);
                }
            }
            if cell.bg == color {
                cell.set_bg(Color::Reset);
            }
        }
    }
}

/// A `"key": value` pair, as byte offsets.
#[derive(Debug, Clone, Copy)]
struct Member {
    key: usize,
    value: usize,
    end: usize,
}

/// Skip whitespace and `//` or `/* */` comments.
fn skip_trivia(text: &[u8], mut i: usize) -> usize {
    while i < text.len() {
        if text[i].is_ascii_whitespace() {
            i += 1;
        } else if text[i..].starts_with(b"//") {
            while i < text.len() && text[i] != b'\n' {
                i += 1;
            }
        } else if text[i..].starts_with(b"/*") {
            i += 2;
            while i < text.len() && !text[i..].starts_with(b"*/") {
                i += 1;
            }
            i = (i + 2).min(text.len());
        } else {
            break;
        }
    }
    i
}

/// Offset just past the string opening at `i`.
fn string_end(text: &[u8], mut i: usize) -> usize {
    i += 1;
    while i < text.len() && text[i] != b'"' {
        i += if text[i] == b'\\' { 2 } else { 1 };
    }
    (i + 1).min(text.len())
}

/// Every scalar member of every object, grouped by object with its `{` offset.
fn objects(text: &str) -> Vec<(usize, Vec<(&str, Member)>)> {
    let bytes = text.as_bytes();
    let mut open: Vec<(usize, Vec<(&str, Member)>)> = Vec::new();
    let mut done = Vec::new();
    let mut i = skip_trivia(bytes, 0);
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                open.push((i, Vec::new()));
                i += 1;
            }
            b'}' => {
                done.extend(open.pop());
                i += 1;
            }
            b'"' => {
                let end = string_end(bytes, i);
                let colon = skip_trivia(bytes, end);
                if bytes.get(colon) != Some(&b':') {
                    i = end;
                } else {
                    let value = skip_trivia(bytes, colon + 1);
                    let value_end = match bytes.get(value) {
                        Some(b'"') => string_end(bytes, value),
                        Some(b'{' | b'[') | None => value,
                        _ => bytes[value..]
                            .iter()
                            .position(|&b| b",}]/".contains(&b) || b.is_ascii_whitespace())
                            .map_or(bytes.len(), |n| value + n),
                    };
                    if let Some((_, members)) = open.last_mut() {
                        let name = text.get(i + 1..end.saturating_sub(1)).unwrap_or_default();
                        let member = Member {
                            key: i,
                            value,
                            end: value_end,
                        };
                        members.push((name, member));
                    }
                    i = value_end.max(colon + 1);
                }
            }
            _ => i += 1,
        }
        i = skip_trivia(bytes, i);
    }
    done
}

fn string_value(text: &str, member: Member) -> &str {
    text[member.value..member.end].trim_matches('"')
}

/// The `{` offset and named member of the profile `guid`.
fn find_profile_key(text: &str, guid: &str, key: &str) -> Option<(usize, Option<Member>)> {
    objects(text).into_iter().find_map(|(brace, members)| {
        members
            .iter()
            .any(|&(k, m)| k == "guid" && string_value(text, m).eq_ignore_ascii_case(guid))
            .then(|| {
                let member = members.iter().find(|(k, _)| *k == key);
                (brace, member.map(|&(_, m)| m))
            })
    })
}

/// The top-level `defaultProfile`.
pub fn default_profile(text: &str) -> Option<String> {
    objects(text).into_iter().find_map(|(_, members)| {
        members
            .iter()
            .find(|(k, _)| *k == "defaultProfile")
            .map(|&(_, m)| string_value(text, m).to_string())
    })
}

/// Raw JSON value of `key` in profile `guid`: `None` if there is no such profile.
pub(super) fn get_profile_key(text: &str, guid: &str, key: &str) -> Option<Option<String>> {
    find_profile_key(text, guid, key)
        .map(|(_, member)| member.map(|m| text[m.value..m.end].to_string()))
}

/// Settings text with profile `guid`'s `key` set to raw JSON `value` (or removed),
/// keeping comments and every other setting. `None` if there is no such profile.
pub(super) fn set_profile_key(
    text: &str,
    guid: &str,
    key: &str,
    value: Option<&str>,
) -> Option<String> {
    let (brace, member) = find_profile_key(text, guid, key)?;
    let mut out = text.to_string();
    match (member, value) {
        (Some(m), Some(v)) => out.replace_range(m.value..m.end, v),
        (None, Some(v)) => {
            let rest = &text[brace + 1..];
            let space = &rest[..rest.len() - rest.trim_start().len()];
            let space = if space.contains('\n') { space } else { " " };
            out.insert_str(brace + 1, &format!("{space}\"{key}\": {v},"));
        }
        (Some(m), None) => {
            let before = text[..m.key].trim_end();
            let after = skip_trivia(text.as_bytes(), m.end);
            if text.as_bytes().get(after) == Some(&b',') {
                out.replace_range(before.len()..after + 1, "");
            } else if let Some(kept) = before.strip_suffix(',') {
                out.replace_range(kept.len()..m.end, "");
            } else {
                out.replace_range(m.key..m.end, "");
            }
        }
        (None, None) => {}
    }
    Some(out)
}

/// `opacity` of the profile `guid`: `None` if there is no such profile.
pub fn get_opacity(text: &str, guid: &str) -> Option<Option<String>> {
    get_profile_key(text, guid, "opacity")
}

/// Settings text with that profile's `opacity` set (or removed), keeping
/// comments and every other setting. `None` if there is no such profile.
pub fn set_opacity(text: &str, guid: &str, value: Option<&str>) -> Option<String> {
    set_profile_key(text, guid, "opacity", value)
}

/// What happened to the terminal's own setting.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Written to the Windows Terminal profile (or nothing needed changing).
    Applied,
    /// Not Windows Terminal: the user sets the option in the terminal.
    Manual,
    Failed(String),
}

/// Locate the active Windows Terminal `settings.json` and running profile GUID.
pub(super) fn locate_wt_profile() -> Result<(PathBuf, String), Outcome> {
    if std::env::var_os("WT_SESSION").is_none() {
        return Err(Outcome::Manual);
    }
    let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) else {
        return Err(Outcome::Manual);
    };
    let profile = std::env::var("WT_PROFILE_ID").ok();
    for dir in [
        "Packages/Microsoft.WindowsTerminal_8wekyb3d8bbwe/LocalState",
        "Packages/Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe/LocalState",
        "Microsoft/Windows Terminal",
    ] {
        let path = local.join(dir).join("settings.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Some(guid) = profile.clone().or_else(|| default_profile(&text)) else {
            continue;
        };
        if get_profile_key(&text, &guid, "guid").is_some() {
            return Ok((path, guid));
        }
    }
    Err(Outcome::Failed(
        "profile not found in Windows Terminal settings".into(),
    ))
}

/// Write updated settings atomically after ensuring a first-touch backup exists.
pub(super) fn write_settings_atomic(
    settings: &Path,
    original: &str,
    text: &str,
) -> std::io::Result<()> {
    if text != original {
        let backup = settings.with_extension("json.freemux-backup");
        if !backup.exists() {
            std::fs::write(backup, original)?;
        }
        // Rename over the file so Windows Terminal never reads half of it.
        let temp = settings.with_extension("json.freemux-tmp");
        std::fs::write(&temp, text)?;
        std::fs::rename(&temp, settings)?;
    }
    Ok(())
}

/// Write `100 - level` as the opacity of the profile freemux runs in.
pub fn apply(level: u8) -> Outcome {
    let (path, guid) = match locate_wt_profile() {
        Ok(found) => found,
        Err(outcome) => return outcome,
    };
    let Some(state) = state_path("transparency_original") else {
        return Outcome::Failed("no home directory".into());
    };
    match apply_to(&path, &state, &guid, level) {
        Ok(()) => Outcome::Applied,
        Err(err) => Outcome::Failed(err.to_string()),
    }
}

/// `state` remembers each touched profile's opacity from before freemux, one
/// `<guid> <value|none>` line each; level 0 puts them back.
fn apply_to(settings: &Path, state: &Path, guid: &str, level: u8) -> std::io::Result<()> {
    let original = std::fs::read_to_string(settings)?;
    let mut saved = std::fs::read_to_string(state).unwrap_or_default();
    let mut text = original.clone();
    if level == 0 {
        for (guid, value) in saved.lines().filter_map(|l| l.split_once(' ')) {
            let value = (value != "none").then_some(value);
            if let Some(next) = set_opacity(&text, guid, value) {
                text = next;
            }
        }
    } else {
        let Some(current) = get_opacity(&text, guid) else {
            return Ok(());
        };
        if !saved
            .lines()
            .any(|l| l.split_once(' ').is_some_and(|(g, _)| g == guid))
        {
            saved.push_str(&format!(
                "{guid} {}\n",
                current.as_deref().unwrap_or("none")
            ));
            if let Some(parent) = state.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(state, &saved)?;
        }
        let opacity = (100 - level.min(100)).to_string();
        text = set_opacity(&text, guid, Some(&opacity)).unwrap_or(text);
    }
    write_settings_atomic(settings, &original, &text)?;
    if level == 0 && state.exists() {
        std::fs::remove_file(state)?;
    }
    Ok(())
}

pub(super) fn state_path(name: &str) -> Option<PathBuf> {
    super::theme::theme_file_path().map(|p| p.with_file_name(name))
}

/// The saved level, 0 (solid) when there is none.
pub fn load_saved() -> u8 {
    state_path("transparency")
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|raw| raw.trim().parse::<u8>().ok())
        .map_or(0, |level| level.min(100) / STEP * STEP)
}

/// Errors are ignored, as for the theme.
pub fn save(level: u8) {
    if let Some(path) = state_path("transparency") {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, format!("{level}\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Style;

    const GUID: &str = "{11111111-2222-3333-4444-555555555555}";

    fn settings(extra: &str) -> String {
        format!(
            r#"// keep me
{{
    "defaultProfile": "{GUID}",
    "profiles": {{
        "defaults": {{ "opacity": 42 }},
        "list": [
            {{ "guid": "{{other}}", "opacity": 5 }},
            {{
                /* "opacity": 1, */
                "name": "a {{ brace",
                "guid": "{GUID}"{extra}
            }}
        ]
    }}
}}"#
        )
    }

    #[test]
    fn steps_by_ten_and_wraps() {
        assert_eq!(step(0, true), 10);
        assert_eq!(step(100, true), 0);
        assert_eq!(step(0, false), 100);
        assert_eq!(step(30, false), 20);
    }

    #[test]
    fn inserts_replaces_and_removes_only_that_profiles_opacity() {
        let original = settings("");
        assert_eq!(get_opacity(&original, GUID), Some(None));

        let added = set_opacity(&original, GUID, Some("70")).unwrap();
        assert_eq!(get_opacity(&added, GUID), Some(Some("70".into())));
        assert_eq!(get_opacity(&added, "{other}"), Some(Some("5".into())));
        assert!(added.contains("// keep me") && added.contains(r#"/* "opacity": 1, */"#));
        assert!(added.contains(r#""defaults": { "opacity": 42 }"#));

        let changed = set_opacity(&added, GUID, Some("20")).unwrap();
        assert_eq!(get_opacity(&changed, GUID), Some(Some("20".into())));
        assert_eq!(set_opacity(&changed, GUID, None).unwrap(), original);
    }

    #[test]
    fn removes_a_last_key_without_leaving_a_trailing_comma() {
        let text = settings(",\n                \"opacity\": 80");
        let removed = set_opacity(&text, GUID, None).unwrap();
        assert_eq!(removed, settings(""));
    }

    #[test]
    fn unknown_profile_is_left_alone() {
        assert_eq!(get_opacity(&settings(""), "{nope}"), None);
        assert_eq!(set_opacity(&settings(""), "{nope}", Some("50")), None);
    }

    #[test]
    fn clears_canvas_background_including_half_blocks() {
        let canvas = Color::Rgb(1, 2, 3);
        let red = Color::Rgb(200, 0, 0);
        let area = Rect::new(0, 0, 4, 1);
        let mut buf = Buffer::empty(area);
        buf[(0, 0)]
            .set_char('a')
            .set_style(Style::default().fg(red).bg(canvas));
        buf[(1, 0)]
            .set_char('▀')
            .set_style(Style::default().fg(canvas).bg(red));
        buf[(2, 0)]
            .set_char('▄')
            .set_style(Style::default().fg(canvas).bg(red));
        buf[(3, 0)]
            .set_char('x')
            .set_style(Style::default().bg(red));

        clear_background(&mut buf, area, canvas);

        let cell = |x: u16| {
            (
                buf[(x, 0)].symbol().to_string(),
                buf[(x, 0)].fg,
                buf[(x, 0)].bg,
            )
        };
        assert_eq!(cell(0), ("a".into(), red, Color::Reset));
        assert_eq!(cell(1), ("▄".into(), red, Color::Reset));
        assert_eq!(cell(2), ("▀".into(), red, Color::Reset));
        assert_eq!(buf[(3, 0)].bg, red);
    }

    #[test]
    fn writes_opacity_with_a_backup_and_restores_it_at_zero() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let state = dir.path().join("state").join("original");
        let original = settings("");
        std::fs::write(&file, &original).unwrap();
        let read = || std::fs::read_to_string(&file).unwrap();

        apply_to(&file, &state, GUID, 30).unwrap();
        assert_eq!(get_opacity(&read(), GUID), Some(Some("70".into())));
        apply_to(&file, &state, GUID, 40).unwrap();
        assert_eq!(get_opacity(&read(), GUID), Some(Some("60".into())));
        let backup = dir.path().join("settings.json.freemux-backup");
        assert_eq!(std::fs::read_to_string(backup).unwrap(), original);

        apply_to(&file, &state, GUID, 0).unwrap();
        assert_eq!(read(), original);
        assert!(!state.exists());
    }

    #[test]
    fn reads_the_default_profile() {
        assert_eq!(default_profile(&settings("")).as_deref(), Some(GUID));
    }
}
