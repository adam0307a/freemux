//! Native terminal background wallpaper configuration and Windows Terminal sync.
//!
//! Similar to [`super::transparency`], freemux clears its canvas background
//! cells to `Color::Reset` when a wallpaper is active so the terminal emulator's
//! background image renders crisply at full resolution behind the UI, and under
//! Windows Terminal updates the active profile's `backgroundImage`,
//! `backgroundImageOpacity`, and `backgroundImageStretchMode`.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use super::transparency::{
    self, Outcome, get_profile_key, locate_wt_profile, set_profile_key, state_path,
    write_settings_atomic,
};

pub const DEFAULT_OPACITY: u8 = 25;
pub const OPACITY_STEP: u8 = 5;
pub const MIN_OPACITY: u8 = 5;
pub const MAX_OPACITY: u8 = 100;
const MAX_CANDIDATES: usize = 30;

/// How Windows Terminal scales the background image within the pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum StretchMode {
    #[default]
    UniformToFill,
    Uniform,
    Fill,
    None,
}

impl StretchMode {
    const ALL: [Self; 4] = [Self::UniformToFill, Self::Uniform, Self::Fill, Self::None];

    /// Value expected by Windows Terminal `backgroundImageStretchMode`.
    pub const fn wt_value(self) -> &'static str {
        match self {
            Self::UniformToFill => "uniformToFill",
            Self::Uniform => "uniform",
            Self::Fill => "fill",
            Self::None => "none",
        }
    }

    /// Human-readable label shown in the Wallpaper modal.
    pub const fn label(self) -> &'static str {
        match self {
            Self::UniformToFill => "Cover (fill)",
            Self::Uniform => "Contain (fit)",
            Self::Fill => "Stretch",
            Self::None => "Original",
        }
    }

    /// Cycle to the next or previous stretch mode.
    pub fn cycle(self, forward: bool) -> Self {
        let idx = Self::ALL.iter().position(|&m| m == self).unwrap_or(0);
        let len = Self::ALL.len();
        let next = if forward {
            (idx + 1) % len
        } else {
            (idx + len - 1) % len
        };
        Self::ALL[next]
    }
}

/// Saved background wallpaper preferences (`~/.freemux/wallpaper`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WallpaperConfig {
    /// Image file path or `"desktopWallpaper"`; `None` means disabled.
    pub path: Option<String>,
    /// Background image opacity percentage (`5..=100`).
    pub opacity: u8,
    /// Image stretch / scaling mode.
    pub stretch: StretchMode,
}

impl Default for WallpaperConfig {
    fn default() -> Self {
        Self {
            path: None,
            opacity: DEFAULT_OPACITY,
            stretch: StretchMode::UniformToFill,
        }
    }
}

impl WallpaperConfig {
    /// Whether a wallpaper path (or `"desktopWallpaper"`) is configured.
    pub fn is_active(&self) -> bool {
        self.path.as_deref().is_some_and(|p| !p.trim().is_empty())
    }

    /// Step opacity up or down within `MIN_OPACITY..=MAX_OPACITY`.
    pub fn step_opacity(&mut self, forward: bool) {
        let clamped = self.opacity.clamp(MIN_OPACITY, MAX_OPACITY);
        self.opacity = if forward {
            clamped.saturating_add(OPACITY_STEP).min(MAX_OPACITY)
        } else {
            clamped.saturating_sub(OPACITY_STEP).max(MIN_OPACITY)
        };
    }

    /// Concise display name for headers and status bars.
    pub fn display_name(&self) -> String {
        match self.path.as_deref().map(str::trim) {
            None | Some("") => "None".to_string(),
            Some(p) if p.eq_ignore_ascii_case("desktopWallpaper") => {
                "Desktop Wallpaper".to_string()
            }
            Some(p) => Path::new(p)
                .file_name()
                .and_then(|n| n.to_str())
                .map(ToString::to_string)
                .unwrap_or_else(|| p.to_string()),
        }
    }

    fn normalized(mut self) -> Self {
        self.opacity = self.opacity.clamp(MIN_OPACITY, MAX_OPACITY);
        self.path = self
            .path
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty());
        self
    }
}

/// Load persisted wallpaper config from `path`, falling back to defaults.
pub fn load_from(path: &Path) -> WallpaperConfig {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return WallpaperConfig::default();
    };
    serde_json::from_str::<WallpaperConfig>(&raw)
        .map(WallpaperConfig::normalized)
        .unwrap_or_default()
}

/// Persist `cfg` as JSON to `path`.
pub fn save_to(path: &Path, cfg: &WallpaperConfig) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let normalized = cfg.clone().normalized();
    let json = serde_json::to_string_pretty(&normalized).map_err(std::io::Error::other)?;
    std::fs::write(path, format!("{json}\n"))
}

/// Load saved wallpaper config from `~/.freemux/wallpaper`.
pub fn load_saved() -> WallpaperConfig {
    state_path("wallpaper")
        .map(|p| load_from(&p))
        .unwrap_or_default()
}

/// Save wallpaper config to `~/.freemux/wallpaper`, ignoring I/O errors.
pub fn save(cfg: &WallpaperConfig) {
    if let Some(path) = state_path("wallpaper") {
        let _ = save_to(&path, cfg);
    }
}

fn strip_outer_quotes(mut s: &str) -> &str {
    s = s.trim();
    if let Some(rest) = s.strip_prefix("& ") {
        s = rest.trim();
    }
    loop {
        let trimmed = s.trim();
        if trimmed.len() >= 2
            && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
                || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
        {
            s = &trimmed[1..trimmed.len() - 1];
        } else {
            return trimmed;
        }
    }
}

fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
        && let Some(home) = crate::config::home_dir()
    {
        return home.join(rest);
    }
    if raw == "~"
        && let Some(home) = crate::config::home_dir()
    {
        return home;
    }
    PathBuf::from(raw)
}

fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    if let Some(local) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(local);
    }
    path
}

/// Normalize and validate a user-entered wallpaper path, `"desktop"`, or `"none"`.
pub fn resolve_wallpaper_input(raw: &str, cwd: &Path) -> Result<Option<String>, String> {
    let cleaned = strip_outer_quotes(raw);
    if cleaned.is_empty()
        || cleaned.eq_ignore_ascii_case("none")
        || cleaned.eq_ignore_ascii_case("off")
        || cleaned.eq_ignore_ascii_case("clear")
    {
        return Ok(None);
    }
    if cleaned.eq_ignore_ascii_case("desktop") || cleaned.eq_ignore_ascii_case("desktopWallpaper") {
        return Ok(Some("desktopWallpaper".to_string()));
    }

    let expanded = expand_tilde(cleaned);
    let candidate = if expanded.is_absolute() {
        expanded
    } else {
        cwd.join(expanded)
    };
    if !candidate.is_file() {
        return Err(format!("Image file not found: {}", candidate.display()));
    }
    let candidate_str = candidate.to_string_lossy();
    if !crate::backends::is_image_path(&candidate_str) {
        return Err(format!(
            "Unsupported image format (use png, jpg, gif, webp, bmp): {}",
            candidate.display()
        ));
    }

    let canonical = std::fs::canonicalize(&candidate).unwrap_or(candidate);
    let clean = strip_verbatim_prefix(canonical);
    Ok(Some(clean.to_string_lossy().into_owned()))
}

/// Discover image files across common wallpaper folders and `cwd`.
pub fn scan_candidate_images(cwd: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = crate::config::home_dir() {
        dirs.push(home.join("Pictures").join("Wallpapers"));
        dirs.push(home.join("Pictures"));
        dirs.push(home.join("Desktop"));
        dirs.push(home.join("Downloads"));
    }
    dirs.push(cwd.to_path_buf());
    scan_images_in_dirs(&dirs, MAX_CANDIDATES)
}

/// Non-recursively scan `dirs` for image files, deduplicated and newest-first.
pub fn scan_images_in_dirs(dirs: &[PathBuf], limit: usize) -> Vec<PathBuf> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut found: Vec<(SystemTime, PathBuf)> = Vec::new();

    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let clean = strip_verbatim_prefix(std::fs::canonicalize(&path).unwrap_or(path));
            let clean_str = clean.to_string_lossy();
            if !crate::backends::is_image_path(&clean_str) {
                continue;
            }
            let dedup_key = if cfg!(windows) {
                clean_str.to_lowercase()
            } else {
                clean_str.into_owned()
            };
            if !seen.insert(dedup_key) {
                continue;
            }
            let mtime = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            found.push((mtime, clean));
        }
    }

    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found.truncate(limit);
    found.into_iter().map(|(_, p)| p).collect()
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct OriginalProfile {
    background_image: Option<String>,
    background_image_opacity: Option<String>,
    background_image_stretch_mode: Option<String>,
}

/// Apply `cfg` to the running Windows Terminal profile, or restore originals when cleared.
pub fn apply(cfg: &WallpaperConfig) -> Outcome {
    let (path, guid) = match locate_wt_profile() {
        Ok(found) => found,
        Err(outcome) => return outcome,
    };
    let Some(state) = state_path("wallpaper_original") else {
        return Outcome::Failed("no home directory".into());
    };
    match apply_to(&path, &state, &guid, cfg) {
        Ok(()) => Outcome::Applied,
        Err(err) => Outcome::Failed(err.to_string()),
    }
}

/// Restore Windows Terminal wallpaper keys only if freemux previously modified them.
pub fn restore_profile_if_needed() -> Outcome {
    if !state_path("wallpaper_original").is_some_and(|p| p.exists()) {
        return Outcome::Manual;
    }
    apply(&WallpaperConfig::default())
}

/// Discard captured pre-freemux wallpaper baseline so the next launch snapshots the kept state.
pub fn discard_saved_originals() {
    if let Some(path) = state_path("wallpaper_original")
        && path.exists()
    {
        let _ = std::fs::remove_file(path);
    }
}

/// Apply or restore wallpaper keys in `settings` for `guid`, persisting originals in `state`.
pub fn apply_to(
    settings: &Path,
    state: &Path,
    guid: &str,
    cfg: &WallpaperConfig,
) -> std::io::Result<()> {
    let original = std::fs::read_to_string(settings)?;
    let mut saved: BTreeMap<String, OriginalProfile> = std::fs::read_to_string(state)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let mut text = original.clone();

    if let Some(image_path) = cfg.path.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        if get_profile_key(&text, guid, "guid").is_none() {
            return Ok(());
        }
        if !saved.contains_key(guid) {
            let captured = OriginalProfile {
                background_image: get_profile_key(&text, guid, "backgroundImage").flatten(),
                background_image_opacity: get_profile_key(&text, guid, "backgroundImageOpacity")
                    .flatten(),
                background_image_stretch_mode: get_profile_key(
                    &text,
                    guid,
                    "backgroundImageStretchMode",
                )
                .flatten(),
            };
            saved.insert(guid.to_string(), captured);
            if let Some(parent) = state.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let state_json = serde_json::to_string_pretty(&saved).map_err(std::io::Error::other)?;
            std::fs::write(state, format!("{state_json}\n"))?;
        }

        let img_json = serde_json::to_string(image_path).map_err(std::io::Error::other)?;
        let opacity_json = format!(
            "{:.2}",
            cfg.opacity.clamp(MIN_OPACITY, MAX_OPACITY) as f32 / 100.0
        );
        let stretch_json =
            serde_json::to_string(cfg.stretch.wt_value()).map_err(std::io::Error::other)?;

        text = set_profile_key(&text, guid, "backgroundImage", Some(&img_json)).unwrap_or(text);
        text = set_profile_key(&text, guid, "backgroundImageOpacity", Some(&opacity_json))
            .unwrap_or(text);
        text = set_profile_key(
            &text,
            guid,
            "backgroundImageStretchMode",
            Some(&stretch_json),
        )
        .unwrap_or(text);
        write_settings_atomic(settings, &original, &text)?;
    } else {
        for (saved_guid, orig) in &saved {
            text = set_profile_key(
                &text,
                saved_guid,
                "backgroundImage",
                orig.background_image.as_deref(),
            )
            .unwrap_or(text);
            text = set_profile_key(
                &text,
                saved_guid,
                "backgroundImageOpacity",
                orig.background_image_opacity.as_deref(),
            )
            .unwrap_or(text);
            text = set_profile_key(
                &text,
                saved_guid,
                "backgroundImageStretchMode",
                orig.background_image_stretch_mode.as_deref(),
            )
            .unwrap_or(text);
        }
        write_settings_atomic(settings, &original, &text)?;
        if state.exists() {
            std::fs::remove_file(state)?;
        }
    }

    Ok(())
}

/// Format an outcome concisely for status messages.
pub(crate) fn status_from_outcome(
    cfg: &WallpaperConfig,
    outcome: &transparency::Outcome,
) -> String {
    if !cfg.is_active() {
        return match outcome {
            Outcome::Applied => "Wallpaper cleared (Windows Terminal profile restored).".into(),
            Outcome::Manual => "Wallpaper cleared.".into(),
            Outcome::Failed(err) => format!("Wallpaper cleared (WT restore failed: {err})"),
        };
    }
    let name = cfg.display_name();
    match outcome {
        Outcome::Applied => {
            format!(
                "Wallpaper: {name} · {}% · {}",
                cfg.opacity,
                cfg.stretch.label()
            )
        }
        Outcome::Manual => {
            format!("Wallpaper saved ({name}) — not in Windows Terminal; canvas bg cleared.")
        }
        Outcome::Failed(err) => format!("Wallpaper saved ({name}), WT update failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUID: &str = "{11111111-2222-3333-4444-555555555555}";

    fn sample_settings(extra: &str) -> String {
        format!(
            r#"// keep comment
{{
    "defaultProfile": "{GUID}",
    "profiles": {{
        "list": [
            {{ "guid": "{{other}}", "opacity": 90 }},
            {{
                "name": "PowerShell",
                "guid": "{GUID}"{extra}
            }}
        ]
    }}
}}"#
        )
    }

    #[test]
    fn persistence_roundtrip_loads_and_saves_config() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("state").join("wallpaper");

        assert_eq!(load_from(&file), WallpaperConfig::default());

        let cfg = WallpaperConfig {
            path: Some(r"C:\Wallpapers\nebula.png".to_string()),
            opacity: 40,
            stretch: StretchMode::Uniform,
        };
        save_to(&file, &cfg).unwrap();

        assert_eq!(load_from(&file), cfg);

        // Corrupted or out-of-range files normalize cleanly.
        let high = WallpaperConfig {
            path: Some("  desktopWallpaper  ".into()),
            opacity: 200,
            stretch: StretchMode::Fill,
        };
        save_to(&file, &high).unwrap();
        let loaded = load_from(&file);
        assert_eq!(loaded.path.as_deref(), Some("desktopWallpaper"));
        assert_eq!(loaded.opacity, MAX_OPACITY);
    }

    #[test]
    fn resolve_input_handles_clear_desktop_quotes_and_validation() {
        let dir = tempfile::tempdir().unwrap();
        let img = dir.path().join("space.png");
        let txt = dir.path().join("notes.txt");
        std::fs::write(&img, b"fake png").unwrap();
        std::fs::write(&txt, b"hello").unwrap();

        assert_eq!(resolve_wallpaper_input("", dir.path()), Ok(None));
        assert_eq!(resolve_wallpaper_input("  none  ", dir.path()), Ok(None));
        assert_eq!(
            resolve_wallpaper_input("desktop", dir.path()),
            Ok(Some("desktopWallpaper".to_string()))
        );
        assert_eq!(
            resolve_wallpaper_input("'desktopWallpaper'", dir.path()),
            Ok(Some("desktopWallpaper".to_string()))
        );

        let quoted = format!("& \"{}\"", img.display());
        let resolved = resolve_wallpaper_input(&quoted, dir.path())
            .unwrap()
            .expect("image path");
        assert!(resolved.ends_with("space.png"), "resolved={resolved}");
        assert!(!resolved.starts_with(r"\\?\"));

        let missing = resolve_wallpaper_input("missing.png", dir.path());
        assert!(missing.is_err());

        let non_img = resolve_wallpaper_input("notes.txt", dir.path());
        assert!(non_img.is_err());
    }

    #[test]
    fn apply_to_sets_escaped_path_opacity_stretch_and_restores_originals_on_clear() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let state = dir.path().join("wallpaper_original");
        let original = sample_settings(",\n                \"backgroundImage\": \"C:\\\\old.jpg\"");
        std::fs::write(&file, &original).unwrap();
        let read = || std::fs::read_to_string(&file).unwrap();

        let cfg = WallpaperConfig {
            path: Some(r"C:\Users\aerda\Pictures\bg nebula.png".to_string()),
            opacity: 35,
            stretch: StretchMode::UniformToFill,
        };
        apply_to(&file, &state, GUID, &cfg).unwrap();

        let updated = read();
        assert!(updated.contains("// keep comment"));
        assert_eq!(
            get_profile_key(&updated, GUID, "backgroundImage"),
            Some(Some(
                r#""C:\\Users\\aerda\\Pictures\\bg nebula.png""#.into()
            ))
        );
        assert_eq!(
            get_profile_key(&updated, GUID, "backgroundImageOpacity"),
            Some(Some("0.35".into()))
        );
        assert_eq!(
            get_profile_key(&updated, GUID, "backgroundImageStretchMode"),
            Some(Some(r#""uniformToFill""#.into()))
        );
        // Untouched sibling profile remains intact.
        assert_eq!(
            get_profile_key(&updated, "{other}", "backgroundImage"),
            Some(None)
        );

        // Clearing restores original backgroundImage and drops added keys cleanly.
        let cleared = WallpaperConfig { path: None, ..cfg };
        apply_to(&file, &state, GUID, &cleared).unwrap();
        let restored = read();
        assert_eq!(
            get_profile_key(&restored, GUID, "backgroundImage"),
            Some(Some(r#""C:\\old.jpg""#.into()))
        );
        assert_eq!(
            get_profile_key(&restored, GUID, "backgroundImageOpacity"),
            Some(None)
        );
        assert_eq!(
            get_profile_key(&restored, GUID, "backgroundImageStretchMode"),
            Some(None)
        );
        assert!(!state.exists());
    }

    #[test]
    fn scan_images_in_dirs_filters_deduplicates_and_sorts_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();

        let first = dir.path().join("a.png");
        let second = sub.join("b.webp");
        let ignored_hidden = dir.path().join(".hidden.jpg");
        let ignored_txt = dir.path().join("readme.md");

        std::fs::write(&first, b"1").unwrap();
        std::fs::write(&ignored_hidden, b"x").unwrap();
        std::fs::write(&ignored_txt, b"md").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&second, b"2").unwrap();

        let dirs = vec![dir.path().to_path_buf(), sub, dir.path().to_path_buf()];
        let found = scan_images_in_dirs(&dirs, 10);
        assert_eq!(found.len(), 2);
        assert!(found[0].ends_with("b.webp"));
        assert!(found[1].ends_with("a.png"));
    }

    #[test]
    fn keep_exit_commits_new_baseline_so_later_temporary_session_restores_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let state = dir.path().join("wallpaper_original");
        let original = sample_settings("");
        std::fs::write(&file, &original).unwrap();
        let read = || std::fs::read_to_string(&file).unwrap();

        // Session 1: set bg1.png, then exit in Keep mode -> discard baseline.
        let bg1 = WallpaperConfig {
            path: Some(r"C:\bg1.png".to_string()),
            opacity: 40,
            stretch: StretchMode::UniformToFill,
        };
        apply_to(&file, &state, GUID, &bg1).unwrap();
        assert_eq!(
            get_profile_key(&read(), GUID, "backgroundImage"),
            Some(Some(r#""C:\\bg1.png""#.into()))
        );
        std::fs::remove_file(&state).unwrap();

        // Session 2: terminal starts with bg1.png; apply bg2.png, then exit in Temporary mode.
        let bg2 = WallpaperConfig {
            path: Some(r"C:\bg2.png".to_string()),
            opacity: 25,
            stretch: StretchMode::Uniform,
        };
        apply_to(&file, &state, GUID, &bg2).unwrap();
        assert_eq!(
            get_profile_key(&read(), GUID, "backgroundImage"),
            Some(Some(r#""C:\\bg2.png""#.into()))
        );
        apply_to(&file, &state, GUID, &WallpaperConfig::default()).unwrap();
        assert_eq!(
            get_profile_key(&read(), GUID, "backgroundImage"),
            Some(Some(r#""C:\\bg1.png""#.into()))
        );
        assert!(!state.exists());
    }
}
